//! `phonon-tts`: the native runtime of the Phonon 4D component.
//!
//! Local text-to-speech on Gradium's `ptts` runtime, with streaming device playback, WAV
//! recording from the same PCM stream, and a persistent worker. stdout is a versioned JSON
//! Lines protocol; stderr is diagnostics only.

mod audio;
mod engine;
mod job;
mod protocol;
mod request;
mod serve;
mod wav;

use clap::{Parser, Subcommand};
use protocol::{print_object, Code, Events, Failure, PROTOCOL};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Parser, Debug)]
#[command(name = "phonon-tts", disable_version_flag = true, about = "Local text-to-speech for the Phonon 4D component")]
struct Cli {
    /// Print {"protocol":1,"version":...} and exit.
    #[arg(long = "version", global = false)]
    version: bool,
    /// Model cache folder; sets HF_HOME for this process.
    #[arg(long = "cache-dir", global = true)]
    cache_dir: Option<PathBuf>,
    /// Never contact the network; fail with model_not_cached instead.
    #[arg(long, global = true)]
    offline: bool,
    /// CPU threads for inference (0 = one per logical core).
    #[arg(long, global = true, default_value_t = 0)]
    threads: usize,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Executable, protocol and backend versions.
    Version,
    /// One-shot synthesis from a JSON request file; streams JSONL events.
    Synthesize {
        /// Request file (JSON object); `-` reads it from stdin.
        #[arg(long)]
        request: String,
        /// Write the job status here atomically after every event.
        #[arg(long = "status-file")]
        status_file: Option<PathBuf>,
        /// Cancel the job when this file appears.
        #[arg(long = "cancel-file")]
        cancel_file: Option<PathBuf>,
        /// Validate the request and print the resolved job without synthesizing.
        #[arg(long = "dry-run")]
        dry_run: bool,
    },
    /// Persistent worker: JSONL control on stdin, events on stdout.
    Serve {
        /// Folder for server.json, jobs/<id>.json status files and control/ requests.
        #[arg(long = "state-dir")]
        state_dir: PathBuf,
        /// stdout events: `all`, or `none` when the client reads the status files only.
        #[arg(long, default_value = "all", value_parser = ["all", "none"])]
        events: String,
    },
    /// Voices of a model and of the voice catalog.
    Voices {
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value = "en")]
        language: String,
        #[arg(long, default_value = "q8")]
        quantization: String,
        /// List the catalog only, without loading the model.
        #[arg(long = "catalog-only")]
        catalog_only: bool,
    },
    /// Output devices of the default audio host.
    Devices,
    /// Models in the cache.
    Models,
    /// Download (or verify the cache of) a model and the voice catalog.
    DownloadModel {
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value = "q8")]
        quantization: String,
    },
    /// Status of a persistent worker's state folder.
    Status {
        #[arg(long = "state-dir")]
        state_dir: PathBuf,
        #[arg(long = "job-id")]
        job_id: Option<String>,
    },
    /// Check the runtime, model cache and audio subsystem.
    Doctor {
        #[arg(long)]
        model: Option<String>,
    },
}

/// Exit statuses: 0 success, 1 runtime failure, 2 invalid invocation, 3 cancelled.
const EXIT_FAILED: i32 = 1;
const EXIT_USAGE: i32 = 2;
const EXIT_CANCELLED: i32 = 3;

fn fail(failure: Failure, status: i32) -> ! {
    eprintln!("{}", failure.envelope());
    std::process::exit(status);
}

fn usage(message: impl Into<String>) -> ! {
    fail(Failure::new(Code::InvalidArgument, message), EXIT_USAGE)
}

fn configure(cli: &Cli) {
    if let Some(dir) = &cli.cache_dir {
        if !dir.is_absolute() {
            usage("--cache-dir must be an absolute path");
        }
        // Single-threaded here: nothing else reads the environment yet.
        std::env::set_var("HF_HOME", dir);
        std::env::remove_var("HF_HUB_CACHE");
    }
    if cli.offline {
        std::env::set_var("HF_HUB_OFFLINE", "1");
    }
    if cli.threads > 0 {
        // Must precede the first tensor operation: it sizes the global pool.
        xn::set_num_threads(cli.threads);
    }
}

fn read_request(source: &str) -> Value {
    let text = if source == "-" {
        let mut s = String::new();
        if let Err(e) = std::io::Read::read_to_string(&mut std::io::stdin(), &mut s) {
            usage(format!("cannot read the request from stdin: {e}"));
        }
        s
    } else {
        match std::fs::read_to_string(source) {
            Ok(s) => s,
            Err(e) => fail(Failure::new(Code::InvalidArgument, format!("cannot read the request file: {e}")).with("field", "request").with("value", source), EXIT_USAGE),
        }
    };
    // A BOM is not JSON; editors and some 4D text APIs write one.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    match serde_json::from_str::<Value>(text) {
        Ok(v) if v.is_object() => v,
        Ok(_) => usage("the request must be a JSON object"),
        Err(e) => usage(format!("the request is not valid JSON: {e}")),
    }
}

fn synthesize(cli: &Cli, request: &str, status_file: Option<PathBuf>, cancel_file: Option<PathBuf>, dry_run: bool) -> i32 {
    let value = read_request(request);
    if dry_run {
        let fallback = format!("job-{}", std::process::id());
        // Every rejected request is an invalid invocation (2), whatever its code.
        return match request::parse(value, &fallback, engine::default_model()) {
            Ok(job) => respond(Ok(json!({"protocol": PROTOCOL, "dry_run": true, "job": request::describe(&job)}))),
            Err(f) => {
                eprintln!("{}", f.envelope());
                EXIT_USAGE
            }
        };
    }
    let events = Events::new();
    // A request that fails validation is still reported under the caller's job_id if usable.
    let fallback = value
        .get("job_id")
        .and_then(Value::as_str)
        .filter(|id| request::valid_job_id(id))
        .map(str::to_string)
        .unwrap_or_else(|| format!("job-{}", std::process::id()));
    let job = match request::parse(value, &fallback, engine::default_model()) {
        Ok(job) => job,
        Err(f) => {
            let mut tracker = job::Tracker::new(&events, &fallback, status_file);
            tracker.fail(&f);
            return EXIT_USAGE;
        }
    };
    let mut tracker = job::Tracker::new(&events, &job.job_id, status_file);
    tracker.event("accepted", None, json!({"queue_position": 0}));
    let cancelled = Arc::new(AtomicBool::new(false));
    if let Some(file) = cancel_file {
        let flag = cancelled.clone();
        std::thread::spawn(move || loop {
            if file.exists() {
                flag.store(true, Ordering::Release);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        });
    }
    let mut engine = None;
    let check = || cancelled.load(Ordering::Acquire);
    job::run(&mut engine, &job, cli.offline, &check, &mut tracker);
    match tracker.state() {
        job::State::Completed => 0,
        job::State::Cancelled => EXIT_CANCELLED,
        _ => EXIT_FAILED,
    }
}

fn voices(model: Option<String>, language: &str, quantization: &str, catalog_only: bool, offline: bool) -> Result<Value, Failure> {
    let model = model.unwrap_or_else(|| engine::default_model().to_string());
    let catalog = ptts::voice_catalog::VoiceCatalog::new(engine::default_voice_catalog())
        .map_err(|e| Failure::new(Code::BackendError, e.to_string()))?;
    if catalog_only {
        return Ok(json!({"protocol": PROTOCOL, "catalog": engine::catalog_json(&catalog)?}));
    }
    if !request::LANGUAGES.contains(&language) {
        return Err(Failure::new(Code::InvalidArgument, "unsupported language").with("field", "language").with("value", language));
    }
    if !request::QUANTIZATIONS.contains(&quantization) {
        return Err(Failure::new(Code::InvalidArgument, "unsupported quantization").with("field", "quantization").with("value", quantization));
    }
    let key = engine::EngineKey { model: model.clone(), quantization: quantization.into(), language: language.into() };
    let engine = engine::Engine::load(key, offline)?;
    // The catalog needs the network unless cached; its absence does not hide the model's voices.
    let catalog = engine.catalog_voices().unwrap_or(Value::Null);
    Ok(json!({
        "protocol": PROTOCOL,
        "model": model,
        "voices": engine.voices(),
        "default_voice": engine.default_voice(),
        "languages": engine.languages(),
        "catalog": catalog,
    }))
}

fn download(model: Option<String>, quantization: &str, offline: bool) -> Result<Value, Failure> {
    let model = model.unwrap_or_else(|| engine::default_model().to_string());
    if !request::QUANTIZATIONS.contains(&quantization) {
        return Err(Failure::new(Code::InvalidArgument, "unsupported quantization").with("field", "quantization").with("value", quantization));
    }
    let checkpoint = engine::locate(&model, quantization, offline)?;
    let catalog = ptts::voice_catalog::VoiceCatalog::new(engine::default_voice_catalog())
        .map_err(|e| Failure::new(Code::BackendError, e.to_string()))?;
    let catalog_voices = catalog.voices().map(|v| v.len()).ok();
    Ok(json!({
        "protocol": PROTOCOL,
        "model": model,
        "quantization": quantization,
        "weights": checkpoint.weights.file_name().map(|n| n.to_string_lossy().into_owned()),
        "voices": checkpoint.voices.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(),
        "catalog_voices": catalog_voices,
        "license": engine::model_license(&model),
    }))
}

fn status(state_dir: PathBuf, job_id: Option<String>) -> Result<Value, Failure> {
    let read = |p: PathBuf| std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let server = read(state_dir.join("server.json"));
    match job_id {
        Some(id) if request::valid_job_id(&id) => Ok(json!({"protocol": PROTOCOL, "server": server, "job": read(state_dir.join("jobs").join(format!("{id}.json")))})),
        Some(id) => Err(Failure::new(Code::InvalidArgument, "invalid job id").with("field", "job_id").with("value", id)),
        None => {
            let mut jobs = vec![];
            if let Ok(entries) = std::fs::read_dir(state_dir.join("jobs")) {
                for e in entries.flatten() {
                    if e.path().extension().and_then(|x| x.to_str()) == Some("json") {
                        if let Some(v) = read(e.path()) {
                            jobs.push(v);
                        }
                    }
                }
            }
            jobs.sort_by_key(|j| j["created_at"].as_u64());
            Ok(json!({"protocol": PROTOCOL, "server": server, "jobs": jobs}))
        }
    }
}

fn doctor(model: Option<String>) -> Value {
    let model = model.unwrap_or_else(|| engine::default_model().to_string());
    let mut checks = vec![];
    let mut check = |name: &str, ok: bool, detail: Value| checks.push(json!({"name": name, "status": if ok { "passed" } else { "failed" }, "detail": detail}));
    check("executable", true, json!({"version": env!("CARGO_PKG_VERSION"), "backend": engine::BACKEND_VERSION, "os": std::env::consts::OS, "arch": std::env::consts::ARCH}));
    check("cpu", true, json!({"avx": xn::with_avx(), "neon": xn::with_neon(), "f16c": xn::with_f16c()}));
    let cache = engine::hub_cache();
    let writable = cache.as_ref().is_some_and(|c| std::fs::create_dir_all(c).is_ok() && tempfile_ok(c));
    check("cache", writable, json!({"available": cache.is_some()}));
    let cached = engine::parse_hub(&model).zip(cache.as_ref()).and_then(|(id, c)| engine::cached_snapshot(c, &id)).is_some();
    check("model_cached", cached, json!({"model": model, "license": engine::model_license(&model)}));
    match audio::list_devices() {
        Ok(d) => {
            let ok = !d["default"].is_null();
            check("audio", ok, json!({"host": d["host"], "default": d["default"], "devices": d["devices"].as_array().map(|a| a.len())}));
        }
        Err(f) => check("audio", false, f.to_json()),
    }
    let ok = checks.iter().all(|c| c["status"] == "passed");
    json!({"protocol": PROTOCOL, "ok": ok, "checks": checks})
}

fn tempfile_ok(dir: &std::path::Path) -> bool {
    let probe = dir.join(format!(".phonon-probe-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

fn respond(result: Result<Value, Failure>) -> i32 {
    match result {
        Ok(v) => {
            print_object(&v);
            0
        }
        Err(f) => {
            let status = if f.code == Code::InvalidArgument { EXIT_USAGE } else { EXIT_FAILED };
            eprintln!("{}", f.envelope());
            status
        }
    }
}

fn main() {
    let args: Vec<String> = match std::env::args_os().skip(1).map(|a| a.into_string()).collect() {
        Ok(a) => a,
        Err(_) => usage("arguments must be valid UTF-8"),
    };
    if args.len() == 1 && args[0] == "--version" {
        println!("{{\"protocol\":1,\"version\":\"{}\"}}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let cli = match Cli::try_parse_from(std::iter::once("phonon-tts".to_string()).chain(args)) {
        Ok(cli) => cli,
        Err(e) if matches!(e.kind(), clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand) => {
            let _ = e.print();
            std::process::exit(if e.kind() == clap::error::ErrorKind::DisplayHelp { 0 } else { EXIT_USAGE });
        }
        Err(e) => {
            // clap's first paragraph names the offending argument; usage and tips follow.
            let message = e.to_string();
            let first: Vec<&str> = message.lines().take_while(|l| !l.trim().is_empty()).map(str::trim).collect();
            let first = first.join(" ");
            usage(first.trim_start_matches("error: ").to_string())
        }
    };
    if cli.version {
        usage("--version takes no other arguments");
    }
    configure(&cli);
    let offline = cli.offline;
    let status = match cli.command {
        None => usage("a command is required: version, synthesize, serve, voices, devices, models, download-model, status or doctor"),
        Some(Command::Version) => respond(Ok(json!({
            "protocol": PROTOCOL,
            "version": env!("CARGO_PKG_VERSION"),
            "backend": {"name": "ptts", "version": engine::BACKEND_VERSION},
            "default_model": engine::default_model(),
            "default_voice_catalog": engine::default_voice_catalog(),
            "platform": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH},
        }))),
        Some(Command::Synthesize { ref request, ref status_file, ref cancel_file, dry_run }) => {
            synthesize(&cli, request, status_file.clone(), cancel_file.clone(), dry_run)
        }
        Some(Command::Serve { state_dir, events }) => {
            if !state_dir.is_absolute() {
                usage("--state-dir must be an absolute path");
            }
            match serve::run(serve::Options { state_dir, offline, quiet: events == "none" }) {
                Ok(()) => 0,
                Err(f) => {
                    eprintln!("{}", f.envelope());
                    EXIT_FAILED
                }
            }
        }
        Some(Command::Voices { model, language, quantization, catalog_only }) => {
            respond(voices(model, &language.to_lowercase(), &quantization.to_lowercase(), catalog_only, offline))
        }
        Some(Command::Devices) => respond(audio::list_devices().map(|mut d| {
            d["protocol"] = json!(PROTOCOL);
            d
        })),
        Some(Command::Models) => respond(match engine::hub_cache() {
            Some(cache) => Ok(json!({"protocol": PROTOCOL, "cache_dir": cache.parent().map(|p| p.to_string_lossy().into_owned()), "models": engine::list_cached(&cache)})),
            None => Err(Failure::new(Code::InternalError, "no cache folder; pass --cache-dir")),
        }),
        Some(Command::DownloadModel { model, quantization }) => respond(download(model, &quantization.to_lowercase(), offline)),
        Some(Command::Status { state_dir, job_id }) => respond(status(state_dir, job_id)),
        Some(Command::Doctor { model }) => respond(Ok(doctor(model))),
    };
    std::process::exit(status);
}
