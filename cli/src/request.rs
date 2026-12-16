//! Synthesis requests: strict parsing and validation before any model work starts.

use crate::protocol::{Code, Failure, PROTOCOL};
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;

/// Longest accepted text, in characters. Long text is chunked by the backend, but an
/// unbounded request is a mistake, not a feature.
pub const MAX_TEXT_CHARS: usize = 100_000;
/// Speaking-rate multiplier bounds. See [`rate_to_duration_delta`].
pub const MIN_RATE: f64 = 0.75;
pub const MAX_RATE: f64 = 1.5;
/// The languages `ptts` normalizes (`none` disables normalization).
pub const LANGUAGES: &[&str] = &[
    "en", "fr", "de", "es", "pt", "ar", "hi", "ko", "pl", "sv", "fi", "no", "it", "nl", "ja", "none",
];
/// Weight formats this component exposes.
pub const QUANTIZATIONS: &[&str] = &["q8", "f32"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    File,
    Device,
    Both,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::File => "file",
            Mode::Device => "device",
            Mode::Both => "both",
        }
    }
    pub fn writes_file(self) -> bool {
        matches!(self, Mode::File | Mode::Both)
    }
    pub fn plays(self) -> bool {
        matches!(self, Mode::Device | Mode::Both)
    }
}

/// What happens to the destination when a job does not complete.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartialFilePolicy {
    /// Remove the temporary file; the destination is left exactly as it was.
    #[default]
    Delete,
    /// Finalize a valid WAV of what was generated and move it to the destination.
    Keep,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawOutput {
    pub mode: Mode,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default, rename = "createFolders", alias = "create_folders")]
    pub create_folders: bool,
    #[serde(default, rename = "partialFilePolicy", alias = "partial_file_policy")]
    pub partial_file_policy: PartialFilePolicy,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawRequest {
    pub protocol: Value,
    #[serde(default)]
    pub operation: Option<String>,
    #[serde(default)]
    pub job_id: Option<String>,
    #[serde(default)]
    pub request_id: Option<String>,
    pub text: Value,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub quantization: Option<String>,
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub rate: Option<f64>,
    #[serde(default)]
    pub seed: Option<u64>,
    pub output: RawOutput,
}

/// A validated synthesis job.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub job_id: String,
    pub text: String,
    pub model: String,
    pub language: String,
    pub quantization: String,
    pub voice: Option<String>,
    pub rate: f64,
    pub seed: Option<u64>,
    pub mode: Mode,
    pub file: Option<PathBuf>,
    pub device: String,
    pub overwrite: bool,
    pub create_folders: bool,
    pub partial_file_policy: PartialFilePolicy,
}

/// Job IDs become file names in the state folder, so they are restricted.
pub fn valid_job_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn invalid(field: &str, value: impl Into<Value>, message: impl Into<String>) -> Failure {
    Failure::new(Code::InvalidArgument, message).with("field", field).with("value", value)
}

/// Check the `protocol` member of any request object.
pub fn check_protocol(protocol: &Value) -> Result<(), Failure> {
    match protocol.as_u64() {
        Some(PROTOCOL) => Ok(()),
        _ => Err(Failure::new(
            Code::ProtocolMismatch,
            format!("unsupported protocol {protocol}; this executable speaks protocol {PROTOCOL}"),
        )
        .with("field", "protocol")
        .with("value", protocol.clone())),
    }
}

/// Parse and validate one request object. `fallback_id` names the job when the request does not.
pub fn parse(value: Value, fallback_id: &str, default_model: &str) -> Result<Job, Failure> {
    if let Some(protocol) = value.get("protocol") {
        check_protocol(protocol)?;
    }
    let raw: RawRequest = serde_json::from_value(value).map_err(|e| {
        Failure::new(Code::InvalidArgument, format!("malformed request: {e}"))
    })?;
    check_protocol(&raw.protocol)?;
    if let Some(op) = raw.operation.as_deref() {
        if op != "synthesize" {
            return Err(invalid("operation", op, format!("unsupported operation '{op}'; expected synthesize")));
        }
    }
    let job_id = raw.job_id.or(raw.request_id).unwrap_or_else(|| fallback_id.to_string());
    if !valid_job_id(&job_id) {
        return Err(invalid("job_id", job_id, "job_id must be 1-64 ASCII letters, digits, '-' or '_'"));
    }
    let text = match raw.text {
        Value::String(s) => s,
        other => return Err(invalid("text", other, "text must be a string")),
    };
    if text.contains('\0') {
        return Err(invalid("text", "<contains NUL>", "text must not contain NUL"));
    }
    if text.trim().is_empty() {
        return Err(Failure::new(Code::EmptyText, "text is empty or whitespace only").with("field", "text"));
    }
    let chars = text.chars().count();
    if chars > MAX_TEXT_CHARS {
        return Err(invalid("text", chars, format!("text has {chars} characters; the limit is {MAX_TEXT_CHARS}")));
    }
    let model = raw.model.unwrap_or_else(|| default_model.to_string());
    if model.trim().is_empty() {
        return Err(invalid("model", model, "model must not be empty"));
    }
    let language = raw.language.unwrap_or_else(|| "en".into()).to_lowercase();
    if !LANGUAGES.contains(&language.as_str()) {
        return Err(invalid("language", language, format!("unsupported language; expected one of {}", LANGUAGES.join(", "))));
    }
    let quantization = raw.quantization.unwrap_or_else(|| "q8".into()).to_lowercase();
    if !QUANTIZATIONS.contains(&quantization.as_str()) {
        return Err(invalid("quantization", quantization, "unsupported quantization; expected q8 or f32"));
    }
    let voice = match raw.voice {
        None => None,
        Some(v) if v.is_empty() || v == "default" => None,
        Some(v) if v.trim().is_empty() || v.contains('\0') => return Err(invalid("voice", v, "voice must be a name or an absolute .safetensors path")),
        Some(v) => Some(v),
    };
    let rate = raw.rate.unwrap_or(1.0);
    if !rate.is_finite() || !(MIN_RATE..=MAX_RATE).contains(&rate) {
        return Err(invalid("rate", rate, format!("rate must be between {MIN_RATE} and {MAX_RATE}")));
    }
    let out = raw.output;
    let file = match (out.mode.writes_file(), out.file) {
        (true, None) => return Err(invalid("output.file", Value::Null, format!("output.file is required in {} mode", out.mode.as_str()))),
        (false, Some(f)) => return Err(invalid("output.file", f, "output.file is not allowed in device mode")),
        (false, None) => None,
        (true, Some(f)) => {
            let path = PathBuf::from(&f);
            if f.contains('\0') || !path.is_absolute() {
                return Err(invalid("output.file", f, "output.file must be an absolute path"));
            }
            match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()) {
                Some(e) if e == "wav" => {}
                _ => return Err(Failure::new(Code::UnsupportedFormat, "only .wav output is supported").with("field", "output.file").with("value", f)),
            }
            Some(path)
        }
    };
    let device = out.device.unwrap_or_else(|| "default".into());
    if !out.mode.plays() && device != "default" {
        return Err(invalid("output.device", device, "output.device is not allowed in file mode"));
    }
    if device.is_empty() || device.contains('\0') {
        return Err(invalid("output.device", device, "output.device must be 'default' or a device id from devices"));
    }
    Ok(Job {
        job_id,
        text,
        model,
        language,
        quantization,
        voice,
        rate,
        seed: raw.seed,
        mode: out.mode,
        file,
        device,
        overwrite: out.overwrite,
        create_folders: out.create_folders,
        partial_file_policy: out.partial_file_policy,
    })
}

/// The resolved job as JSON, for dry runs and status.
pub fn describe(job: &Job) -> Value {
    serde_json::json!({
        "job_id": job.job_id,
        "text": job.text,
        "model": job.model,
        "language": job.language,
        "quantization": job.quantization,
        "voice": job.voice,
        "rate": job.rate,
        "duration_delta": rate_to_duration_delta(job.rate),
        "seed": job.seed,
        "mode": job.mode.as_str(),
        "file": job.file.as_ref().map(|f| f.to_string_lossy().into_owned()),
        "device": job.device,
        "overwrite": job.overwrite,
        "createFolders": job.create_folders,
        "partialFilePolicy": match job.partial_file_policy { PartialFilePolicy::Delete => "delete", PartialFilePolicy::Keep => "keep" },
    })
}

/// Map the user-facing speaking-rate multiplier onto the `duration_delta` conditioner.
///
/// Upstream documents only the direction: negative speaks faster, positive slower, 0 is the
/// default, and small values are more reliable. This mapping is `1/rate - 1`, which is monotonic,
/// exact at 1.0 and keeps the bounded range inside roughly +/-0.33. It does NOT promise that the
/// audio duration scales linearly with `rate`.
pub fn rate_to_duration_delta(rate: f64) -> f64 {
    1.0 / rate - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const M: &str = "hf://gradium/phonon-31m-en@x";

    fn base() -> Value {
        json!({"protocol": 1, "job_id": "j-1", "text": "Hello.", "output": {"mode": "file", "file": abs("a.wav")}})
    }

    fn abs(name: &str) -> String {
        if cfg!(windows) { format!("C:\\tmp\\{name}") } else { format!("/tmp/{name}") }
    }

    #[test]
    fn defaults_are_explicit() {
        let job = parse(base(), "x", M).unwrap();
        assert_eq!(job.job_id, "j-1");
        assert_eq!(job.model, M);
        assert_eq!(job.language, "en");
        assert_eq!(job.quantization, "q8");
        assert_eq!(job.voice, None);
        assert_eq!(job.rate, 1.0);
        assert_eq!(job.device, "default");
        assert_eq!(job.partial_file_policy, PartialFilePolicy::Delete);
        assert!(!job.overwrite);
    }

    fn code(v: Value) -> (Code, Value) {
        let f = parse(v, "x", M).unwrap_err();
        (f.code, f.details)
    }

    #[test]
    fn rejections_name_the_field_and_value() {
        let mut v = base();
        v["text"] = json!("  \n\t ");
        assert_eq!(code(v).0, Code::EmptyText);
        let mut v = base();
        v["rate"] = json!(3.0);
        let (c, d) = code(v);
        assert_eq!(c, Code::InvalidArgument);
        assert_eq!(d["field"], "rate");
        assert_eq!(d["value"], 3.0);
        let mut v = base();
        v["language"] = json!("xx");
        assert_eq!(code(v).1["field"], "language");
        let mut v = base();
        v["quantization"] = json!("q4");
        assert_eq!(code(v).1["value"], "q4");
        let mut v = base();
        v["output"]["file"] = json!("relative.wav");
        assert_eq!(code(v).1["field"], "output.file");
        let mut v = base();
        v["output"]["file"] = json!(abs("a.mp3"));
        assert_eq!(code(v).0, Code::UnsupportedFormat);
        let mut v = base();
        v["output"]["mode"] = json!("device");
        assert_eq!(code(v).1["field"], "output.file");
        let mut v = base();
        v["job_id"] = json!("../evil");
        assert_eq!(code(v).1["field"], "job_id");
        let mut v = base();
        v["unknown"] = json!(1);
        assert_eq!(code(v).0, Code::InvalidArgument);
        let mut v = base();
        v["text"] = json!(5);
        assert_eq!(code(v).1["field"], "text");
        let mut v = base();
        v["text"] = json!("a\u{0}b");
        assert_eq!(code(v).1["field"], "text");
    }

    #[test]
    fn protocol_is_checked_first() {
        let mut v = base();
        v["protocol"] = json!(2);
        assert_eq!(code(v).0, Code::ProtocolMismatch);
        let mut v = base();
        v["protocol"] = json!("1");
        assert_eq!(code(v).0, Code::ProtocolMismatch);
    }

    #[test]
    fn modes_and_devices() {
        let v = json!({"protocol": 1, "text": "Hi", "output": {"mode": "device", "device": "coreaudio:x"}});
        let job = parse(v, "fallback", M).unwrap();
        assert_eq!(job.job_id, "fallback");
        assert!(job.mode.plays() && !job.mode.writes_file());
        let v = json!({"protocol": 1, "text": "Hi", "output": {"mode": "file", "file": abs("x.WAV"), "device": "coreaudio:x"}});
        assert_eq!(code(v).1["field"], "output.device");
        let v = json!({"protocol": 1, "text": "Hi", "output": {"mode": "both", "file": abs("x.wav"), "partialFilePolicy": "keep", "createFolders": true}});
        let job = parse(v, "f", M).unwrap();
        assert_eq!(job.partial_file_policy, PartialFilePolicy::Keep);
        assert!(job.create_folders);
    }

    #[test]
    fn unicode_and_text_limits() {
        let mut v = base();
        v["text"] = json!("日本語 \"quotes\" \\ and\nnew lines");
        assert!(parse(v, "x", M).is_ok());
        let mut v = base();
        v["text"] = json!("a".repeat(MAX_TEXT_CHARS + 1));
        assert_eq!(code(v).1["field"], "text");
    }

    #[test]
    fn rate_mapping_is_monotonic_and_neutral_at_one() {
        assert_eq!(rate_to_duration_delta(1.0), 0.0);
        assert!(rate_to_duration_delta(MAX_RATE) < 0.0);
        assert!(rate_to_duration_delta(MIN_RATE) > 0.0);
        assert!(rate_to_duration_delta(MAX_RATE).abs() <= 0.34);
        assert!(rate_to_duration_delta(MIN_RATE).abs() <= 0.34);
        let mut last = f64::INFINITY;
        for i in 0..=75 {
            let d = rate_to_duration_delta(MIN_RATE + i as f64 * 0.01);
            assert!(d < last);
            last = d;
        }
    }
}
