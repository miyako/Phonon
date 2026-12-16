//! One synthesis job: the state machine, its status file and the PCM fan-out.
//!
//! Each chunk from the backend is written to the WAV file and queued for playback in turn, so
//! `both` mode records exactly the samples it plays, from a single synthesis.

use crate::audio::Playback;
use crate::engine::{Engine, EngineKey};
use crate::protocol::{Code, Events, Failure};
use crate::request::{Job, Mode};
use crate::wav::WavSink;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Audio milliseconds between `progress` events.
const PROGRESS_EVERY_MS: u64 = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Queued,
    Initializing,
    LoadingModel,
    Running,
    Playing,
    Completed,
    Cancelled,
    Failed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Queued => "queued",
            State::Initializing => "initializing",
            State::LoadingModel => "loading_model",
            State::Running => "running",
            State::Playing => "playing",
            State::Completed => "completed",
            State::Cancelled => "cancelled",
            State::Failed => "failed",
        }
    }
    pub fn is_terminal(self) -> bool {
        self >= State::Completed
    }
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or_default()
}

/// Write `value` to `path` through a temporary sibling and a rename, so readers never see a
/// partial document.
///
/// On Windows a reader holding the file open makes the rename fail briefly, so it is retried.
pub fn write_atomic(path: &Path, value: &Value) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, value.to_string())?;
    let mut attempt = 0;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(_) if attempt < 50 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
}

/// A job's observable status, mirrored to JSONL events and an optional status file.
pub struct Tracker<'a> {
    events: &'a Events,
    file: Option<PathBuf>,
    pub job_id: String,
    state: State,
    stage: String,
    created_at: u64,
    started_at: Option<u64>,
    clock: Instant,
    first_audio_ms: Option<u64>,
    audio_duration_ms: u64,
    output_file: Option<String>,
    device_id: Option<String>,
    error: Option<Value>,
    result: Option<Value>,
}

impl<'a> Tracker<'a> {
    pub fn new(events: &'a Events, job_id: &str, file: Option<PathBuf>) -> Self {
        Self {
            events,
            file,
            job_id: job_id.to_string(),
            state: State::Queued,
            stage: "queued".into(),
            created_at: now_ms(),
            started_at: None,
            clock: Instant::now(),
            first_audio_ms: None,
            audio_duration_ms: 0,
            output_file: None,
            device_id: None,
            error: None,
            result: None,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.clock.elapsed().as_millis() as u64
    }

    pub fn status(&self) -> Value {
        json!({
            "protocol": crate::protocol::PROTOCOL,
            "job_id": self.job_id,
            "state": self.state.as_str(),
            "stage": self.stage,
            "finished": self.state.is_terminal(),
            "created_at": self.created_at,
            "started_at": self.started_at,
            "first_audio_ms": self.first_audio_ms,
            "audio_duration_ms": self.audio_duration_ms,
            "elapsed_ms": self.started_at.map(|_| self.elapsed_ms()),
            "output_file": self.output_file,
            "device_id": self.device_id,
            "error": self.error,
            "result": self.result,
        })
    }

    fn persist(&self) {
        if let Some(path) = &self.file {
            if let Err(e) = write_atomic(path, &self.status()) {
                eprintln!("phonon-tts: cannot write status {}: {e}", path.display());
            }
        }
    }

    /// Emit `event` and move to `state`. States only move forward; a terminal state is final.
    pub fn event(&mut self, event: &str, state: Option<State>, fields: Value) {
        if self.state.is_terminal() {
            return;
        }
        if let Some(next) = state {
            if next > self.state || next.is_terminal() {
                if self.started_at.is_none() && next >= State::Initializing {
                    self.started_at = Some(now_ms());
                    self.clock = Instant::now();
                }
                self.state = next;
            }
        }
        self.stage = event.to_string();
        self.events.emit(event, Some(&self.job_id), fields);
        self.persist();
    }

    pub fn fail(&mut self, failure: &Failure) {
        if failure.code == Code::Cancelled {
            self.event("cancelled", Some(State::Cancelled), json!({"elapsed_ms": self.elapsed_ms(), "output_file": self.output_file}));
            return;
        }
        self.error = Some(failure.to_json());
        self.event("failed", Some(State::Failed), json!({"error": failure.to_json()}));
    }

    pub fn complete(&mut self, result: Value) {
        self.result = Some(result.clone());
        self.event("completed", Some(State::Completed), result);
    }
}

/// Keep the loaded engine when the key matches; otherwise drop it first (bounding memory) and
/// load the requested model.
pub fn ensure_engine(slot: &mut Option<Engine>, key: EngineKey, offline: bool, tracker: &mut Tracker) -> Result<(), Failure> {
    if slot.as_ref().is_some_and(|e| e.key == key) {
        return Ok(());
    }
    *slot = None;
    tracker.event("loading_model", Some(State::LoadingModel), json!({"model": key.model}));
    let started = Instant::now();
    let engine = Engine::load(key.clone(), offline)?;
    tracker.event(
        "model_loaded",
        None,
        json!({
            "model": key.model,
            "quantization": key.quantization,
            "sample_rate": engine.sample_rate(),
            "load_ms": started.elapsed().as_millis() as u64,
            "license": crate::engine::model_license(&key.model),
        }),
    );
    *slot = Some(engine);
    Ok(())
}

/// Run `job` to a terminal state. Every outcome is reported through `tracker`.
pub fn run(slot: &mut Option<Engine>, job: &Job, offline: bool, cancelled: &dyn Fn() -> bool, tracker: &mut Tracker) {
    if let Err(failure) = run_inner(slot, job, offline, cancelled, tracker) {
        tracker.fail(&failure);
    }
}

fn run_inner(slot: &mut Option<Engine>, job: &Job, offline: bool, cancelled: &dyn Fn() -> bool, tracker: &mut Tracker) -> Result<(), Failure> {
    let check = || if cancelled() { Err(Failure::new(Code::Cancelled, "cancelled")) } else { Ok(()) };
    tracker.event("started", Some(State::Initializing), json!({"mode": job.mode.as_str()}));
    check()?;
    let key = EngineKey { model: job.model.clone(), quantization: job.quantization.clone(), language: job.language.clone() };
    ensure_engine(slot, key, offline, tracker)?;
    check()?;
    let engine = slot.as_mut().ok_or_else(|| Failure::new(Code::InternalError, "no engine"))?;
    let voice = engine.resolve_voice(job.voice.as_deref())?;
    engine.set_rate(job.rate)?;
    let sample_rate = engine.sample_rate();

    // Open both destinations before generating anything, so a bad path or device fails fast.
    let mut sink = match (&job.file, job.mode.writes_file()) {
        (Some(path), true) => Some(WavSink::create(path, sample_rate, job.overwrite, job.create_folders)?),
        _ => None,
    };
    let mut playback = if job.mode.plays() { Some(Playback::open(&job.device, sample_rate)?) } else { None };
    if let Some(p) = &playback {
        tracker.device_id = Some(p.device_id.clone());
    }

    let started = Instant::now();
    let stream = engine.stream(&job.text, voice.as_deref(), job.seed)?;
    tracker.event("synthesis_started", Some(State::Running), json!({"voice": voice, "sample_rate": sample_rate}));

    let outcome = (|| -> Result<u64, Failure> {
        let mut samples = 0u64;
        let mut next_progress = PROGRESS_EVERY_MS;
        let mut announced_playing = false;
        for chunk in stream {
            check()?;
            let chunk = chunk.map_err(|e| Failure::new(Code::BackendError, e.to_string()))?;
            if chunk.is_empty() {
                continue;
            }
            if tracker.first_audio_ms.is_none() {
                let ms = started.elapsed().as_millis() as u64;
                tracker.first_audio_ms = Some(ms);
                tracker.event("first_audio", None, json!({"elapsed_ms": ms}));
            }
            // One chunk, two destinations: the file gets exactly what the device gets.
            if let Some(s) = sink.as_mut() {
                s.write(&chunk)?;
            }
            if let Some(p) = playback.as_mut() {
                p.push(&chunk, cancelled)?;
                if !announced_playing && p.played_samples() > 0 {
                    announced_playing = true;
                    tracker.event("playing", Some(State::Playing), json!({"device_id": p.device_id, "device_name": p.device_name}));
                }
            }
            samples += chunk.len() as u64;
            tracker.audio_duration_ms = samples * 1000 / sample_rate as u64;
            if tracker.audio_duration_ms >= next_progress {
                next_progress = tracker.audio_duration_ms + PROGRESS_EVERY_MS;
                let played_ms = playback.as_ref().map(|p| p.played_samples() * 1000 / p.device_rate.max(1) as u64);
                tracker.event("progress", None, json!({"audio_duration_ms": tracker.audio_duration_ms, "played_ms": played_ms}));
            }
        }
        check()?;
        if let Some(p) = playback.as_mut() {
            if !announced_playing && samples > 0 {
                tracker.event("playing", Some(State::Playing), json!({"device_id": p.device_id, "device_name": p.device_name}));
            }
            p.drain(cancelled)?;
        }
        Ok(samples)
    })();

    let synthesis_ms = started.elapsed().as_millis() as u64;
    match outcome {
        Ok(samples) => {
            let output = match sink.take() {
                Some(s) => Some(s.finish()?.to_string_lossy().into_owned()),
                None => None,
            };
            tracker.output_file = output.clone();
            let mut result = Map::new();
            result.insert("mode".into(), json!(job.mode.as_str()));
            result.insert("output_file".into(), json!(output));
            result.insert("sample_rate".into(), json!(sample_rate));
            result.insert("channels".into(), json!(1));
            result.insert("encoding".into(), json!(if job.mode == Mode::Device { Value::Null } else { json!("pcm_s16le") }));
            result.insert("samples".into(), json!(samples));
            result.insert("duration_ms".into(), json!(samples * 1000 / sample_rate as u64));
            result.insert("synthesis_ms".into(), json!(synthesis_ms));
            result.insert("first_audio_ms".into(), json!(tracker.first_audio_ms));
            result.insert("model".into(), json!(job.model));
            result.insert("voice".into(), json!(voice));
            result.insert("rate".into(), json!(job.rate));
            result.insert("device_id".into(), json!(playback.as_ref().map(|p| p.device_id.clone())));
            result.insert("device_channels".into(), json!(playback.as_ref().map(|p| p.channels)));
            result.insert("underruns".into(), json!(playback.as_ref().map(|p| p.underruns())));
            if let Some(p) = playback.as_mut() {
                p.stop();
            }
            tracker.complete(Value::Object(result));
            Ok(())
        }
        Err(failure) => {
            if let Some(p) = playback.as_mut() {
                p.stop();
            }
            if let Some(s) = sink.take() {
                tracker.output_file = s.abandon(job.partial_file_policy).map(|p| p.to_string_lossy().into_owned());
            }
            Err(failure)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_are_monotonic_and_terminal_is_final() {
        let events = Events::new();
        let dir = std::env::temp_dir().join(format!("phonon-job-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("j.json");
        let mut t = Tracker::new(&events, "j", Some(file.clone()));
        t.event("started", Some(State::Initializing), json!({}));
        t.event("synthesis_started", Some(State::Running), json!({}));
        t.event("loading_model", Some(State::LoadingModel), json!({}));
        assert_eq!(t.state(), State::Running, "no going back");
        t.fail(&Failure::new(Code::Cancelled, "x"));
        assert_eq!(t.state(), State::Cancelled);
        t.complete(json!({}));
        assert_eq!(t.state(), State::Cancelled, "terminal is final");
        let status: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(status["state"], "cancelled");
        assert_eq!(status["finished"], true);
        assert!(status["started_at"].is_u64());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failures_carry_their_code() {
        let events = Events::new();
        let mut t = Tracker::new(&events, "j", None);
        t.fail(&Failure::new(Code::ModelNotCached, "offline"));
        assert_eq!(t.status()["error"]["code"], "model_not_cached");
        assert_eq!(t.status()["state"], "failed");
    }
}
