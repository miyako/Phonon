//! The persistent worker: one loaded model, a bounded job queue, cancellation by job ID.
//!
//! Control: JSON Lines on stdin, plus `control/` files in the state folder so that a client
//! without a handle to the process (a fresh 4D instance) can cancel jobs or shut it down.
//! Status: JSONL events on stdout, plus `jobs/<id>.json` written atomically per event.
//! The worker exits when stdin closes, so it cannot outlive its parent.

use crate::engine::Engine;
use crate::job::{self, write_atomic, Tracker};
use crate::protocol::{Code, Events, Failure, PROTOCOL};
use crate::request;
use serde_json::{json, Value};
use std::collections::{HashSet, VecDeque};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Most jobs waiting behind the active one.
pub const MAX_QUEUE: usize = 32;

pub enum Message {
    Submit(Value),
    Cancel(String),
    CancelAll,
    Ping(Option<Value>),
    Shutdown(&'static str),
}

#[derive(Default)]
struct Control {
    active: Option<(String, Arc<AtomicBool>)>,
    cancelled: HashSet<String>,
    shutting_down: bool,
}

impl Control {
    fn cancel(&mut self, id: &str) {
        self.cancelled.insert(id.to_string());
        if let Some((active, flag)) = &self.active {
            if active == id {
                flag.store(true, Ordering::Release);
            }
        }
    }
    fn cancel_all(&mut self) {
        if let Some((_, flag)) = &self.active {
            flag.store(true, Ordering::Release);
        }
    }
}

pub struct Options {
    pub state_dir: PathBuf,
    pub offline: bool,
    /// No stdout events; status files only.
    pub quiet: bool,
}

/// Parse one stdin line into a message. Malformed lines are reported, never fatal.
pub fn parse_line(line: &str) -> Result<Message, Failure> {
    let value: Value = serde_json::from_str(line).map_err(|e| Failure::new(Code::InvalidArgument, format!("malformed control line: {e}")))?;
    let Some(obj) = value.as_object() else {
        return Err(Failure::new(Code::InvalidArgument, "a control line must be a JSON object"));
    };
    request::check_protocol(obj.get("protocol").unwrap_or(&Value::Null))?;
    let op = obj.get("operation").or_else(|| obj.get("op")).and_then(Value::as_str).unwrap_or("");
    let job_id = || {
        obj.get("job_id")
            .and_then(Value::as_str)
            .filter(|id| request::valid_job_id(id))
            .map(str::to_string)
            .ok_or_else(|| Failure::new(Code::InvalidArgument, "job_id is required").with("field", "job_id").with("value", obj.get("job_id").cloned().unwrap_or(Value::Null)))
    };
    match op {
        "synthesize" => Ok(Message::Submit(value)),
        "cancel" => Ok(Message::Cancel(job_id()?)),
        "cancel_all" => Ok(Message::CancelAll),
        "ping" => Ok(Message::Ping(obj.get("token").cloned())),
        "shutdown" => Ok(Message::Shutdown("requested")),
        other => Err(Failure::new(Code::InvalidArgument, format!("unknown operation '{other}'")).with("field", "operation").with("value", other)),
    }
}

fn spawn_stdin(tx: Sender<Message>, events: Arc<Events>) {
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            let Ok(line) = line else { break };
            let line = line.trim_end_matches('\r');
            if line.trim().is_empty() {
                continue;
            }
            match parse_line(line) {
                Ok(msg) => {
                    if tx.send(msg).is_err() {
                        return;
                    }
                }
                Err(f) => events.emit("error", None, json!({"error": f.to_json()})),
            }
        }
        let _ = tx.send(Message::Shutdown("stdin_closed"));
    });
}

fn spawn_control_dir(dir: PathBuf, tx: Sender<Message>) {
    std::thread::spawn(move || loop {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let msg = if name == "shutdown" {
                    Some(Message::Shutdown("requested"))
                } else if name == "cancel-all" {
                    Some(Message::CancelAll)
                } else {
                    name.strip_prefix("cancel-").filter(|id| request::valid_job_id(id)).map(|id| Message::Cancel(id.to_string()))
                };
                let _ = std::fs::remove_file(entry.path());
                if let Some(msg) = msg {
                    if tx.send(msg).is_err() {
                        return;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    });
}

fn reset_dir(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        for entry in std::fs::read_dir(dir)?.flatten() {
            if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
                std::fs::remove_file(entry.path())?;
            }
        }
    }
    std::fs::create_dir_all(dir)
}

/// Apply a control message. Returns a job to queue, if any.
fn handle(msg: Message, control: &Arc<Mutex<Control>>, queue: &mut VecDeque<(String, request::Job)>, opts: &Options, events: &Events, counter: &mut u64) {
    match msg {
        Message::Submit(value) => {
            *counter += 1;
            let fallback = format!("job-{}-{}", std::process::id(), counter);
            let id = value.get("job_id").and_then(Value::as_str).filter(|id| request::valid_job_id(id)).map(str::to_string);
            let status_file = id.as_ref().map(|id| opts.state_dir.join("jobs").join(format!("{id}.json")));
            match request::parse(value, &fallback, crate::engine::default_model()) {
                Ok(job) => {
                    let shutting_down = control.lock().map(|c| c.shutting_down).unwrap_or(true);
                    let mut tracker = Tracker::new(events, &job.job_id, Some(opts.state_dir.join("jobs").join(format!("{}.json", job.job_id))));
                    if shutting_down {
                        tracker.fail(&Failure::new(Code::Cancelled, "the worker is shutting down"));
                    } else if queue.len() >= MAX_QUEUE {
                        tracker.fail(&Failure::new(Code::QueueFull, format!("at most {MAX_QUEUE} jobs may wait")));
                    } else if queue.iter().any(|(id, _)| id == &job.job_id) || control.lock().map(|c| c.active.as_ref().is_some_and(|(a, _)| a == &job.job_id)).unwrap_or(false) {
                        events.emit("error", Some(&job.job_id), json!({"error": Failure::new(Code::InvalidArgument, "duplicate job_id").with("field", "job_id").to_json()}));
                    } else {
                        tracker.event("accepted", None, json!({"queue_position": queue.len()}));
                        queue.push_back((job.job_id.clone(), job));
                    }
                }
                Err(f) => {
                    // Without a usable job_id the failure can only be an event.
                    match id {
                        Some(id) => {
                            let mut t = Tracker::new(events, &id, status_file);
                            t.fail(&f);
                        }
                        None => events.emit("error", None, json!({"error": f.to_json()})),
                    }
                }
            }
        }
        Message::Cancel(id) => {
            if let Some(pos) = queue.iter().position(|(q, _)| q == &id) {
                queue.remove(pos);
                let mut t = Tracker::new(events, &id, Some(opts.state_dir.join("jobs").join(format!("{id}.json"))));
                t.fail(&Failure::new(Code::Cancelled, "cancelled while queued"));
            } else if let Ok(mut c) = control.lock() {
                c.cancel(&id);
            }
        }
        Message::CancelAll => {
            for (id, _) in queue.drain(..) {
                let mut t = Tracker::new(events, &id, Some(opts.state_dir.join("jobs").join(format!("{id}.json"))));
                t.fail(&Failure::new(Code::Cancelled, "cancelled while queued"));
            }
            if let Ok(mut c) = control.lock() {
                c.cancel_all();
            }
        }
        Message::Ping(token) => events.emit("pong", None, json!({"token": token})),
        Message::Shutdown(reason) => {
            if let Ok(mut c) = control.lock() {
                c.shutting_down = true;
                c.cancel_all();
            }
            for (id, _) in queue.drain(..) {
                let mut t = Tracker::new(events, &id, Some(opts.state_dir.join("jobs").join(format!("{id}.json"))));
                t.fail(&Failure::new(Code::Cancelled, format!("worker shutdown: {reason}")));
            }
            events.emit("shutting_down", None, json!({"reason": reason}));
        }
    }
}

fn drain(rx: &Receiver<Message>, control: &Arc<Mutex<Control>>, queue: &mut VecDeque<(String, request::Job)>, opts: &Options, events: &Events, counter: &mut u64) {
    while let Ok(msg) = rx.try_recv() {
        handle(msg, control, queue, opts, events, counter);
    }
}

pub fn run(opts: Options) -> Result<(), Failure> {
    let io = |e: std::io::Error| Failure::new(Code::InternalError, format!("state folder: {e}")).with("path", opts.state_dir.to_string_lossy().into_owned());
    std::fs::create_dir_all(&opts.state_dir).map_err(io)?;
    reset_dir(&opts.state_dir.join("jobs")).map_err(io)?;
    reset_dir(&opts.state_dir.join("control")).map_err(io)?;
    let server_file = opts.state_dir.join("server.json");
    write_atomic(
        &server_file,
        &json!({"protocol": PROTOCOL, "pid": std::process::id(), "version": env!("CARGO_PKG_VERSION"), "started_at": job::now_ms(), "offline": opts.offline}),
    )
    .map_err(io)?;

    let events = Arc::new(if opts.quiet { Events::quiet() } else { Events::new() });
    let (tx, rx) = channel();
    spawn_stdin(tx.clone(), events.clone());
    spawn_control_dir(opts.state_dir.join("control"), tx);
    events.emit("ready", None, json!({"pid": std::process::id(), "version": env!("CARGO_PKG_VERSION"), "backend": crate::engine::BACKEND_VERSION}));

    let control = Arc::new(Mutex::new(Control::default()));
    let mut queue: VecDeque<(String, request::Job)> = VecDeque::new();
    let mut engine: Option<Engine> = None;
    let mut counter = 0u64;

    loop {
        drain(&rx, &control, &mut queue, &opts, &events, &mut counter);
        let shutting_down = control.lock().map(|c| c.shutting_down).unwrap_or(true);
        if shutting_down && queue.is_empty() {
            break;
        }
        let Some((id, job)) = queue.pop_front() else {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(msg) => handle(msg, &control, &mut queue, &opts, &events, &mut counter),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            continue;
        };
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut c) = control.lock() {
            if c.cancelled.remove(&id) {
                flag.store(true, Ordering::Release);
            }
            c.active = Some((id.clone(), flag.clone()));
        }
        // The job runs on its own thread; this one keeps applying control messages, so a
        // cancel or shutdown reaches the active job between chunks.
        let mut tracker = Tracker::new(&events, &id, Some(opts.state_dir.join("jobs").join(format!("{id}.json"))));
        std::thread::scope(|scope| {
            let engine_ref = &mut engine;
            let tracker_ref = &mut tracker;
            let job_ref = &job;
            let flag_ref = &flag;
            let offline = opts.offline;
            let worker = scope.spawn(move || {
                let cancelled = || flag_ref.load(Ordering::Acquire);
                job::run(engine_ref, job_ref, offline, &cancelled, tracker_ref);
            });
            while !worker.is_finished() {
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(msg) => handle(msg, &control, &mut queue, &opts, &events, &mut counter),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
        if let Ok(mut c) = control.lock() {
            c.active = None;
            c.cancelled.remove(&id);
        }
    }
    drop(engine);
    let _ = std::fs::remove_file(&server_file);
    events.emit("stopped", None, json!({}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_lines() {
        assert!(matches!(parse_line(r#"{"protocol":1,"operation":"cancel","job_id":"a-1"}"#), Ok(Message::Cancel(id)) if id == "a-1"));
        assert!(matches!(parse_line(r#"{"protocol":1,"op":"shutdown"}"#), Ok(Message::Shutdown(_))));
        assert!(matches!(parse_line(r#"{"protocol":1,"operation":"ping","token":7}"#), Ok(Message::Ping(Some(_)))));
        assert!(matches!(parse_line(r#"{"protocol":1,"operation":"synthesize","text":"x"}"#), Ok(Message::Submit(_))));
        assert_eq!(parse_line(r#"{"protocol":2,"operation":"ping"}"#).err().unwrap().code, Code::ProtocolMismatch);
        assert_eq!(parse_line(r#"{"protocol":1,"operation":"cancel","job_id":"../x"}"#).err().unwrap().details["field"], "job_id");
        assert_eq!(parse_line("not json").err().unwrap().code, Code::InvalidArgument);
        assert_eq!(parse_line("[1]").err().unwrap().code, Code::InvalidArgument);
        assert_eq!(parse_line(r#"{"protocol":1,"operation":"dance"}"#).err().unwrap().details["value"], "dance");
    }

    #[test]
    fn queued_jobs_can_be_cancelled_and_are_bounded() {
        let dir = std::env::temp_dir().join(format!("phonon-serve-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("jobs")).unwrap();
        let opts = Options { state_dir: dir.clone(), offline: true, quiet: false };
        let events = Events::new();
        let control = Arc::new(Mutex::new(Control::default()));
        let mut queue = VecDeque::new();
        let mut counter = 0;
        let submit = |id: &str| Message::Submit(json!({"protocol":1,"operation":"synthesize","job_id":id,"text":"Hi","output":{"mode":"device"}}));
        for i in 0..MAX_QUEUE + 1 {
            handle(submit(&format!("j{i}")), &control, &mut queue, &opts, &events, &mut counter);
        }
        assert_eq!(queue.len(), MAX_QUEUE);
        let overflow: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(format!("jobs/j{MAX_QUEUE}.json"))).unwrap()).unwrap();
        assert_eq!(overflow["error"]["code"], "queue_full");
        handle(Message::Cancel("j3".into()), &control, &mut queue, &opts, &events, &mut counter);
        assert_eq!(queue.len(), MAX_QUEUE - 1);
        let cancelled: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("jobs/j3.json")).unwrap()).unwrap();
        assert_eq!(cancelled["state"], "cancelled");
        handle(Message::Shutdown("requested"), &control, &mut queue, &opts, &events, &mut counter);
        assert!(queue.is_empty());
        handle(submit("late"), &control, &mut queue, &opts, &events, &mut counter);
        assert!(queue.is_empty(), "no new work after shutdown");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
