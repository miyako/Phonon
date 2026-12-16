//! The loaded model: checkpoint resolution, cache and offline checks, voices and conditioning.

use crate::protocol::{Code, Failure};
use ptts::checkpoint::{Checkpoint, ResolveOptions};
use ptts::preprocess::Normalize;
use ptts::synth::{DeviceKind, Quant, SpeechOptions, Synth};
use ptts::voice_catalog::VoiceCatalog;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The `ptts` release this executable is built and tested against.
pub const BACKEND_VERSION: &str = "0.9.0";

/// The default model: Phonon 31m English, pinned by upstream to a commit.
pub fn default_model() -> &'static str {
    ptts::checkpoint::DEFAULT_MODEL
}

pub fn default_voice_catalog() -> &'static str {
    ptts::voice_catalog::DEFAULT_VOICE_CATALOG
}

/// Known license terms of model families. Anything else is the integrator's to review.
pub fn model_license(model: &str) -> Value {
    let repo = model.trim_start_matches("hf://").split('@').next().unwrap_or("").to_ascii_lowercase();
    if repo == "gradium/phonon-31m-en" {
        json!({"id": "Apache-2.0", "commercial": true, "source": "https://huggingface.co/gradium/phonon-31m-en"})
    } else if repo.starts_with("gradium/phonon-40m") {
        json!({"id": "CC-BY-NC-4.0", "commercial": false, "warning": "non-commercial terms; review before use"})
    } else {
        json!({"id": null, "commercial": null, "warning": "unknown model: the integrator is responsible for reviewing its terms"})
    }
}

/// `hf://owner/name[@revision]`, parsed for cache lookups.
#[derive(Debug, PartialEq, Eq)]
pub struct HubId {
    pub owner: String,
    pub name: String,
    pub revision: Option<String>,
}

pub fn parse_hub(model: &str) -> Option<HubId> {
    let rest = model.strip_prefix("hf://")?;
    let (repo, revision) = match rest.split_once('@') {
        Some((r, v)) => (r, Some(v.to_string())),
        None => (rest, None),
    };
    let (owner, name) = repo.split_once('/')?;
    let ok = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)) && s != "." && s != "..";
    if !ok(owner) || !ok(name) || revision.as_deref().is_some_and(|r| !ok(r)) {
        return None;
    }
    Some(HubId { owner: owner.into(), name: name.into(), revision })
}

/// The hub cache folder `huggingface_hub` and `hf-hub` share: `$HF_HOME/hub`.
pub fn hub_cache() -> Option<PathBuf> {
    if let Some(cache) = std::env::var_os("HF_HUB_CACHE") {
        return Some(PathBuf::from(cache));
    }
    if let Some(home) = std::env::var_os("HF_HOME") {
        return Some(PathBuf::from(home).join("hub"));
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    Some(PathBuf::from(home).join(".cache").join("huggingface").join("hub"))
}

/// The cached snapshot of `id` that holds a `config.json`, if any.
pub fn cached_snapshot(cache: &Path, id: &HubId) -> Option<PathBuf> {
    let repo = cache.join(format!("models--{}--{}", id.owner, id.name));
    let revision = match &id.revision {
        Some(r) => r.clone(),
        None => std::fs::read_to_string(repo.join("refs").join("main")).ok()?.trim().to_string(),
    };
    let snapshot = repo.join("snapshots").join(revision);
    snapshot.join("config.json").is_file().then_some(snapshot)
}

/// Cached models in `cache`, as structured data.
pub fn list_cached(cache: &Path) -> Value {
    let mut models = vec![];
    if let Ok(entries) = std::fs::read_dir(cache) {
        let mut names: Vec<String> = entries.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        names.sort();
        for dir in names {
            let Some(rest) = dir.strip_prefix("models--") else { continue };
            let Some((owner, name)) = rest.split_once("--") else { continue };
            let snapshots = cache.join(&dir).join("snapshots");
            let mut revisions: Vec<String> = std::fs::read_dir(&snapshots)
                .map(|it| it.flatten().filter(|e| e.path().join("config.json").is_file()).filter_map(|e| e.file_name().into_string().ok()).collect())
                .unwrap_or_default();
            if revisions.is_empty() {
                continue;
            }
            revisions.sort();
            let id = format!("hf://{owner}/{name}");
            models.push(json!({"model": id, "revisions": revisions, "license": model_license(&id)}));
        }
    }
    json!(models)
}

/// What identifies a loaded model: changing any of these reloads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineKey {
    pub model: String,
    pub quantization: String,
    pub language: String,
}

pub struct Engine {
    pub key: EngineKey,
    synth: Synth,
    catalog: VoiceCatalog,
    conditions: Option<String>,
}

fn quant(value: &str) -> Quant {
    if value == "f32" {
        Quant::F32
    } else {
        Quant::Q80
    }
}

fn map_load_error(e: ptts::Error, model: &str, downloading: bool) -> Failure {
    let message = e.to_string();
    let failure = match e {
        ptts::Error::NotFound(_) => Failure::new(Code::ModelNotFound, message),
        ptts::Error::InvalidArgument(_) => Failure::new(Code::InvalidArgument, message),
        _ if downloading => Failure::new(Code::ModelDownloadFailed, message),
        _ => Failure::new(Code::ModelLoadFailed, message),
    };
    failure.with("model", model)
}

/// Fail fast, before any network access, when offline and the model is not cached.
pub fn check_offline(model: &str, offline: bool) -> Result<(), Failure> {
    if !offline {
        return Ok(());
    }
    let Some(id) = parse_hub(model) else { return Ok(()) };
    let cached = hub_cache().and_then(|cache| cached_snapshot(&cache, &id));
    if cached.is_none() {
        return Err(Failure::new(Code::ModelNotCached, "the requested model is not available in offline mode").with("model", model));
    }
    Ok(())
}

/// Resolve (and, online, download) a checkpoint without loading it.
pub fn locate(model: &str, quantization: &str, offline: bool) -> Result<Checkpoint, Failure> {
    if model.starts_with("hf://") && parse_hub(model).is_none() {
        return Err(Failure::new(Code::ModelNotFound, "model must be hf://owner/name[@revision] or a local folder").with("model", model));
    }
    check_offline(model, offline)?;
    let downloading = model.starts_with("hf://")
        && hub_cache().zip(parse_hub(model)).and_then(|(c, id)| cached_snapshot(&c, &id)).is_none();
    Checkpoint::locate(model, ResolveOptions { quant: quant(quantization), weights: None })
        .map_err(|e| map_load_error(e, model, downloading))
}

impl Engine {
    pub fn load(key: EngineKey, offline: bool) -> Result<Self, Failure> {
        let normalize: Normalize = key.language.parse().map_err(|e: ptts::Error| {
            Failure::new(Code::InvalidArgument, e.to_string()).with("field", "language").with("value", key.language.clone())
        })?;
        let checkpoint = locate(&key.model, &key.quantization, offline)?;
        let mut synth = checkpoint
            .builder(normalize)
            .device(DeviceKind::Cpu)
            .build()
            .map_err(|e| map_load_error(e, &key.model, false))?;
        checkpoint.register_voices(&mut synth);
        let catalog = VoiceCatalog::new(default_voice_catalog())
            .map_err(|e| Failure::new(Code::BackendError, format!("voice catalog: {e}")))?;
        Ok(Self { key, synth, catalog, conditions: None })
    }

    pub fn sample_rate(&self) -> u32 {
        self.synth.sample_rate()
    }

    pub fn voices(&self) -> Vec<String> {
        self.synth.voices()
    }

    pub fn default_voice(&self) -> Option<String> {
        self.synth.default_voice()
    }

    pub fn languages(&self) -> Vec<String> {
        self.synth.languages().to_vec()
    }

    pub fn catalog_voices(&self) -> Result<Value, Failure> {
        catalog_json(&self.catalog)
    }

    /// The registered voice name for a request's voice: the model's own voices first, then the
    /// voice catalog (downloaded on first use), or an absolute `.safetensors` file.
    pub fn resolve_voice(&mut self, voice: Option<&str>) -> Result<Option<String>, Failure> {
        let Some(voice) = voice else { return Ok(self.synth.default_voice()) };
        let path = Path::new(voice);
        if path.is_absolute() {
            if path.extension().and_then(|e| e.to_str()) != Some("safetensors") || !path.is_file() {
                return Err(Failure::new(Code::VoiceNotFound, "a voice path must be an existing .safetensors file").with("voice", voice));
            }
            let name = format!("file:{voice}");
            if !self.synth.voices().contains(&name) {
                self.synth
                    .add_voice_file(&name, path)
                    .map_err(|e| Failure::new(Code::VoiceNotFound, e.to_string()).with("voice", voice))?;
            }
            return Ok(Some(name));
        }
        let name = self
            .catalog
            .register(&mut self.synth, voice)
            .map_err(|e| Failure::new(Code::VoiceNotFound, e.to_string()).with("voice", voice))?;
        if !self.synth.voices().contains(&name) {
            return Err(Failure::new(Code::VoiceNotFound, format!("no voice '{voice}'"))
                .with("voice", voice)
                .with("available", self.synth.voices()));
        }
        Ok(Some(name))
    }

    /// Apply the speaking rate. Conditions are only reset when they change.
    pub fn set_rate(&mut self, rate: f64) -> Result<(), Failure> {
        let delta = crate::request::rate_to_duration_delta(rate);
        let value = format!("{delta:.6}");
        if self.conditions.as_deref() == Some(value.as_str()) {
            return Ok(());
        }
        let mut conditions = HashMap::new();
        conditions.insert("duration_delta".to_string(), value.clone());
        match self.synth.set_conditions(conditions) {
            Ok(()) => {}
            // A checkpoint without the conditioner can still speak at the normal rate.
            Err(_) if rate == 1.0 => {}
            Err(e) => {
                return Err(Failure::new(Code::InvalidArgument, format!("this model cannot change the speaking rate: {e}"))
                    .with("field", "rate")
                    .with("value", rate))
            }
        }
        self.conditions = Some(value);
        Ok(())
    }

    pub fn stream(&self, text: &str, voice: Option<&str>, seed: Option<u64>) -> Result<ptts::synth::SpeechStream, Failure> {
        let mut options = SpeechOptions::default();
        if let Some(v) = voice {
            options = options.voice(v);
        }
        if let Some(s) = seed {
            options = options.seed(s);
        }
        self.synth.stream_with(text, &options).map_err(|e| match e {
            ptts::Error::UnknownVoice { .. } => Failure::new(Code::VoiceNotFound, e.to_string()),
            ptts::Error::InvalidArgument(_) => Failure::new(Code::InvalidArgument, e.to_string()),
            _ => Failure::new(Code::BackendError, e.to_string()),
        })
    }
}

pub fn catalog_json(catalog: &VoiceCatalog) -> Result<Value, Failure> {
    let voices = catalog
        .voices()
        .map_err(|e| Failure::new(Code::BackendError, format!("the voice catalog could not be read: {e}")))?;
    Ok(json!(voices
        .iter()
        .map(|v| json!({"name": v.name, "language": v.language, "voice_id": v.voice_id, "description": v.description}))
        .collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hub_ids_are_strict() {
        assert_eq!(
            parse_hub("hf://gradium/phonon-31m-en@abc"),
            Some(HubId { owner: "gradium".into(), name: "phonon-31m-en".into(), revision: Some("abc".into()) })
        );
        assert!(parse_hub("hf://gradium/phonon-31m-en").unwrap().revision.is_none());
        for bad in ["hf://gradium", "hf://../x", "hf://a/../b", "hf://a/b@../c", "hf://a/b c", "/local/path"] {
            assert!(parse_hub(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_default_model_is_the_pinned_apache_checkpoint() {
        let id = parse_hub(default_model()).unwrap();
        assert_eq!((id.owner.as_str(), id.name.as_str()), ("gradium", "phonon-31m-en"));
        assert!(id.revision.is_some(), "the default is pinned to a commit");
        assert_eq!(model_license(default_model())["id"], "Apache-2.0");
        assert_eq!(model_license("hf://gradium/phonon-40m-fr")["commercial"], false);
        assert!(model_license("hf://someone/else")["warning"].is_string());
    }

    #[test]
    fn cache_layout_lookup_and_listing() {
        let cache = std::env::temp_dir().join(format!("phonon-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache);
        let id = parse_hub("hf://gradium/phonon-31m-en@rev1").unwrap();
        assert!(cached_snapshot(&cache, &id).is_none());
        assert_eq!(list_cached(&cache), json!([]));
        let repo = cache.join("models--gradium--phonon-31m-en");
        std::fs::create_dir_all(repo.join("snapshots/rev1")).unwrap();
        std::fs::create_dir_all(repo.join("refs")).unwrap();
        std::fs::write(repo.join("snapshots/rev1/config.json"), "{}").unwrap();
        std::fs::write(repo.join("refs/main"), "rev1\n").unwrap();
        assert!(cached_snapshot(&cache, &id).is_some());
        assert!(cached_snapshot(&cache, &parse_hub("hf://gradium/phonon-31m-en").unwrap()).is_some());
        assert!(cached_snapshot(&cache, &parse_hub("hf://gradium/phonon-31m-en@other").unwrap()).is_none());
        let listed = list_cached(&cache);
        assert_eq!(listed[0]["model"], "hf://gradium/phonon-31m-en");
        assert_eq!(listed[0]["revisions"], json!(["rev1"]));
        let _ = std::fs::remove_dir_all(&cache);
    }
}
