# PhononTTS for 4D
## Developer Design and Implementation Specification

**Repository:** `phonon-tts-4d`  
**4D component:** `PhononTTS.4dbase`  
**4D namespace / public class:** `cs.Phonon.TTS`  
**Native executable:** `phonon-tts`  
**Backend:** Gradium `xn-ptts` Rust inference library  
**Default checkpoint:** `gradium/phonon-31m-en`  
**Specification status:** Implementation baseline; upstream API and platform details must be verified against the exact pinned `xn-ptts` revision before coding.

---

# 1. Purpose

Build a production-quality 4D component that provides local text-to-speech using Gradium Phonon and the `gradium-ai/xn-ptts` inference runtime.

The component must support:

1. Synthesizing speech to a WAV file.
2. Playing generated speech through a selected local audio output device.
3. Playing and recording the same generated audio simultaneously.
4. Asynchronous jobs with progress, completion, errors and cancellation.
5. Voice, model, language, rate and device configuration.
6. Model caching and explicit offline operation.
7. macOS universal (Apple Silicon and Intel) and Windows x64.

The component should follow the project structure, packaging conventions, class organization and CI/CD philosophy of `miyako/4d-component-template`. It is a CLI-backed 4D component, not a native 4D plug-in.

The host application should interact with a small, stable 4D class API. All inference, streaming audio, WAV encoding and device output are owned by the native Rust process.

# 2. Design principles

- **Rust-first:** use the upstream Rust inference library directly where its public API supports the required operations.
- **No Python runtime:** Python must not be required at installation or runtime.
- **One synthesis, multiple destinations:** `both` mode must distribute one PCM stream to playback and WAV recording. Never synthesize twice.
- **True streaming:** playback should begin as soon as the first usable PCM frames are generated, not after a complete WAV is written.
- **Persistent model option:** support a long-lived worker/server process so the model can remain loaded between requests.
- **Stable 4D API:** hide CLI arguments, process details and audio implementation from the host application.
- **Structured communication:** stdout is a versioned JSON Lines protocol; stderr is diagnostic text only.
- **Safe lifecycle:** every job can be observed and cancelled; shutdown must release processes, audio devices and temporary files.
- **Offline-capable:** after model and voice assets are cached or bundled, synthesis must work without network access.
- **Explicit licensing:** never silently substitute a checkpoint with different licensing terms.

# 3. Architecture decision

## 3.1 Selected architecture

Build a dedicated Rust executable named `phonon-tts`. It should use the `xn-ptts` Rust library as the inference engine and add the orchestration required by this component.

```text
4D host database
  |
  +-- cs.Phonon.TTS
        |
        +-- _CLI / _Process
        |     |
        |     +-- 4D.SystemWorker
        |            |
        |            +-- Resources/bin/<platform>/phonon-tts
        |                    |
        |                    +-- xn-ptts inference engine
        |                    |      |
        |                    |      +-- Phonon model
        |                    |      +-- voice / conditioning
        |                    |      +-- streaming PCM frames
        |                    |
        |                    +-- PCM distributor
        |                           +-- bounded playback queue
        |                           |      +-- CPAL output device
        |                           +-- WAV writer
        |
        +-- _Job / _WorkerController
        +-- model and voice management
```

The Rust process owns audio output. Do not rely on 4D's `PLAY` command or an external media player for the primary output implementation. Those approaches are acceptable only as optional fallback utilities for playing an already-existing audio file.

## 3.2 Why not wrap the stock `ptts` CLI alone?

The upstream CLI is useful for validating model installation and basic WAV synthesis. However, a process-per-utterance WAV workflow does not by itself provide:

- PCM delivery to a device while inference is still running.
- A shared PCM stream for playback and recording.
- Fine-grained cancellation.
- A persistent loaded model.
- Consistent job and progress events.

The stock CLI may be bundled as a diagnostic or fallback tool, but it must not be mistaken for the complete runtime architecture.

## 3.3 Backend modes

Implement two backend modes behind the same 4D API:

**Embedded one-shot mode**
- Starts a process for one synthesis request.
- Loads the model, synthesizes and exits.
- Simpler to debug and useful for file-only operation.
- Model reload cost is paid for each request.

**Persistent worker mode (recommended default for interactive use)**
- Starts one long-lived `phonon-tts serve` process.
- Loads the model once.
- Accepts multiple requests over stdin or a local IPC transport.
- Emits JSONL lifecycle events and streams PCM through a dedicated binary channel or shared-memory/pipe transport.
- Supports cancellation by job ID.
- Keeps model state warm between requests.

The implementation must choose and document one transport. Recommended initial design: JSON Lines over stdin/stdout for control and events, with a separate per-job PCM pipe/file descriptor or other binary-safe channel for audio. Do not base64-encode continuous PCM into JSONL. If 4D's `SystemWorker` cannot expose a suitable binary channel reliably, use a localhost loopback IPC endpoint with an ephemeral port, authentication token and strict loopback binding. Do not expose an unauthenticated network service.

# 4. Technology stack

| Layer | Required / preferred technology |
|---|---|
| 4D component | 4D project/component structure from `4d-component-template` |
| Process integration | `4D.SystemWorker` |
| Native language | Rust |
| Inference | `gradium-ai/xn-ptts` Rust library |
| Audio device | CPAL |
| WAV encoding | `hound` or a suitable encoder already used by the upstream runtime |
| CLI parsing | `clap` |
| Protocol | `serde` + `serde_json` |
| Error handling | `thiserror` or `anyhow` internally; stable public error codes |
| Logging | stderr; structured events on stdout |
| macOS packaging | arm64 + x86_64 builds combined with `lipo` |
| Windows packaging | native x86_64 MSVC build |

Use exact dependency versions and a committed `Cargo.lock`. Pin the upstream `xn-ptts` dependency to a reviewed release or commit. Do not track a moving branch in release builds.

Before implementation, verify the current upstream Rust API, feature flags, model resolution, streaming iterator/callback behavior, voice registration and supported target triples. Do not copy unverified method names from proposal snippets.

# 5. Model and licensing

## 5.1 Default model

Use:

- Repository: `gradium/phonon-31m-en`
- Default quantization: `q8`
- Expected output: 24,000 Hz, mono, float32 PCM from the inference stage
- Initial language: English (`en`)

The 31M English checkpoint is the default because the supplied proposals identify it as the commercially suitable baseline under Apache 2.0. The component must include the required license and attribution notices and must verify the exact model repository revision and files at release time.

## 5.2 Model selection and restrictions

The API may accept a local model directory or Hugging Face model identifier. However:

- Do not silently change the default model.
- Do not assume every Phonon checkpoint has the same license.
- The supplied proposals identify the Phonon 40M family as CC BY-NC 4.0; it must not be presented as commercially usable without a separate license review.
- Display or expose model license metadata where it is known.
- For unknown model IDs, warn that the integrator is responsible for reviewing model terms.

## 5.3 Model storage

Default cache directory should be component-specific and configurable, for example:

- macOS: user application-support/cache location.
- Windows: user local application-data/cache location.

Use an explicit `cacheFolder` setting. Set `HF_HOME` for the child process so the component does not unexpectedly alter or depend on a global cache.

Support:
- Download on first use.
- Explicit model prefetch/download operation.
- Cache inspection.
- Offline mode.
- Optional bundled model folder under `Resources/models/phonon-31m-en/`.

Do not bundle the model by default unless distribution size and release policy explicitly require it. A bundled model is useful for air-gapped deployments. Verify all required assets (weights, config, tokenizer and voice assets) and their hashes.

For offline mode, fail early with a clear `model_not_cached` error instead of attempting network access. Set the appropriate Hugging Face offline environment variable for the child process.

## 5.4 Security

- Never log access tokens.
- Do not include tokens in command-line arguments if environment variables can be used.
- Restrict cache and temporary directories to the current user.
- Validate local model and voice paths.
- Do not accept arbitrary shell command fragments from API options.

# 6. Audio design

## 6.1 Canonical internal audio format

Treat inference output as mono float32 PCM at 24 kHz unless the pinned upstream API explicitly documents a different format. Verify this at runtime or from the model/runtime contract; do not rely on an undocumented assumption.

The canonical stream is the single source for all output destinations.

## 6.2 Output modes

Expose three explicit modes:

| Mode | Required behavior |
|---|---|
| `file` | Generate audio and write a WAV file; do not open an output device |
| `device` | Play through the selected device; no output file required |
| `both` | Play and write a WAV file from the same PCM frames |

In `both` mode, the saved file must contain the same generated PCM samples delivered to the playback pipeline. It is not acceptable to run inference twice.

## 6.3 PCM fan-out

```text
xn-ptts streaming PCM
        |
        v
  PCM distributor
      /       \
     /         \
WAV writer   bounded playback queue
                  |
             resample / channel map
                  |
                 CPAL
                  |
             selected device
```

Requirements:
- Use bounded queues to prevent unbounded memory growth.
- The CPAL callback must not perform inference, disk I/O, allocation-heavy work or blocking waits.
- Handle underruns without crashing; emit a diagnostic event/counter.
- The inference producer must not block indefinitely because the audio device is slow.
- Define an explicit back-pressure policy. For real-time playback, avoid silently dropping audio; if the queue remains saturated, pause production where safe or fail the job with a clear `audio_backpressure` error.
- Keep file writing off the audio callback.
- Ensure WAV finalization is correct on success and cancellation.

## 6.4 Device format conversion

The model stream is expected to be 24 kHz mono. Devices may require 44.1 kHz, 48 kHz or another supported format, and may expose stereo or multichannel output.

Implement:
- Sample-rate conversion using a maintained Rust resampler.
- Mono-to-output-channel mapping (mono duplication to left/right for stereo).
- Conversion to the device sample format requested by CPAL.
- Device selection by enumerated device ID, with a human-readable name.
- A clear fallback policy if the requested device disappears.

Do not assume the default device supports 24 kHz mono float32.

## 6.5 WAV output

Version 1 required format:

| Property | Value |
|---|---|
| Container | RIFF/WAVE |
| Encoding | PCM signed 16-bit |
| Sample rate | 24,000 Hz |
| Channels | 1 |
| Source | Canonical inference PCM converted to PCM16 |

Optional later format: float32 WAV. Do not add MP3/Opus to the initial acceptance scope unless a verified upstream/server capability makes it low-risk and the API can preserve a stable format contract.

The writer must:
- Create parent directories only when the caller's options permit it.
- Respect `overwrite`.
- Write to a temporary sibling file and atomically rename on successful completion where practical.
- Finalize a valid WAV header on completion.
- On cancellation, either finalize a valid partial WAV or delete the incomplete output according to a documented `partialFilePolicy`.
- Never delete a caller-owned destination file as part of cleanup.

## 6.6 Latency and streaming

The primary streaming acceptance requirement is that device playback begins before the complete utterance has been synthesized.

Report:
- `started`
- `model_loaded` (when relevant)
- `synthesis_started`
- `first_audio`
- `playing`
- periodic `progress`
- `completed`, `cancelled` or `failed`

Measure time-to-first-audio and total synthesis duration. Do not promise a fixed latency; hardware, model loading and text length affect it.

# 7. Native executable contract

## 7.1 Executable identity

`phonon-tts` (Windows: `phonon-tts.exe`).

## 7.2 Commands

Provide these commands:

| Command | Purpose |
|---|---|
| `version` | Executable, protocol and backend versions |
| `synthesize` | One-shot synthesis |
| `serve` | Start persistent worker |
| `voices` | List voices available for selected model/language |
| `devices` | Enumerate output devices |
| `models` | List cached/installed models |
| `download-model` | Download and validate a model |
| `status` | Report process/job status where applicable |
| `doctor` | Validate runtime, model assets and audio subsystem |

Exact flags may evolve internally, but the protocol and 4D public API must remain stable.

## 7.3 Request format

Prefer a request file or JSONL control request over putting long text on the command line. This avoids shell quoting and command-line length problems.

Example request:

```json
{
  "protocol": 1,
  "request_id": "request-uuid",
  "operation": "synthesize",
  "text": "Hello from 4D.",
  "model": "hf://gradium/phonon-31m-en",
  "language": "en",
  "quantization": "q8",
  "voice": "Easton",
  "rate": 1.0,
  "output": {
    "mode": "both",
    "file": "/absolute/path/speech.wav",
    "device": "default"
  }
}
```

The `rate` field is a user-facing multiplier. The Rust layer maps it to the upstream conditioning parameter only after verifying the upstream semantics. If the upstream API uses `duration_delta`, document the mapping and validate its range. Never claim the mapping is linear unless verified.

## 7.4 JSON Lines event protocol

stdout is reserved for one JSON object per line. stderr is for human-readable diagnostics and optional logs.

Example:

```json
{"protocol":1,"event":"accepted","job_id":"..."}
{"protocol":1,"event":"model_loaded","job_id":"...","model":"gradium/phonon-31m-en"}
{"protocol":1,"event":"synthesis_started","job_id":"..."}
{"protocol":1,"event":"first_audio","job_id":"...","elapsed_ms":185}
{"protocol":1,"event":"playing","job_id":"...","device_id":"default"}
{"protocol":1,"event":"progress","job_id":"...","audio_duration_ms":1200}
{"protocol":1,"event":"completed","job_id":"...","duration_ms":3400,"output_file":"..."}
```

These are component-defined protocol examples, not claims about the upstream CLI's current output.

Rules:
- Every event includes `protocol`, `event` and `job_id` when job-scoped.
- Use stable field names and documented types.
- Never write progress prose to stdout.
- Escape all text through a JSON serializer.
- Unknown event names must be safely ignored by older clients.
- Include a protocol compatibility check during startup.
- Keep stderr separate from stdout in the 4D adapter.

## 7.5 Cancellation

Cancellation must be an explicit control message or command associated with a job ID. The persistent worker should stop generating new frames, stop/flush playback according to policy, finalize or remove partial output, release per-job resources and emit `cancelled`.

Do not rely solely on killing the entire process for normal job cancellation. Process termination is the emergency fallback.

# 8. Public 4D API

Public API should be small, consistent and documented. Use one public class: `cs.Phonon.TTS`.

The examples below define the intended shape. Adapt syntax to the actual 4D version and template conventions; verify all 4D APIs at compile time.

## 8.1 Constructor and defaults

```4d
var $tts : cs.Phonon.TTS
$tts:=cs.Phonon.TTS.new({
    backend: "server";
    model: "hf://gradium/phonon-31m-en";
    language: "en";
    quantization: "q8";
    voice: "default";
    rate: 1.0;
    threads: 0;
    cacheFolder: Folder(fk user preferences folder).folder("PhononTTS");
    offline: False;
    timeout: 300
})
```

Defaults:
- backend: `server` for interactive use; allow `cli` for one-shot operation.
- model: `hf://gradium/phonon-31m-en`
- language: `en`
- quantization: `q8`
- voice: model default
- rate: `1.0`
- threads: automatic (`0`)
- offline: `False`
- output mode: explicit per call; no ambiguous implicit default.

## 8.2 Configuration methods

Provide:
- `setModel(model)`
- `setLanguage(language)`
- `setVoice(voice)`
- `setRate(rate)`
- `setQuantization(value)`
- `setThreads(count)`
- `setDevice(deviceID)`
- `setCacheFolder(folder)`
- `setOffline(boolean)`
- `setBackend("cli" | "server")`

Configuration methods should validate values and return a standard result object or raise documented 4D errors consistently. Do not silently accept invalid values.

## 8.3 Synthesis methods

### `synthesize(text; file; options)`

Generate a WAV file without playback.

```4d
var $result : Object
var $file : 4D.File
$file:=Folder(fk desktop folder).file("speech.wav")
$result:=$tts.synthesize("Hello from Phonon."; $file; {overwrite: True})
If (Not($result.ok))
    ALERT($result.error.code+": "+$result.error.message)
End if
```

### `speak(text; options)`

Start asynchronous device playback and return a job handle immediately.

```4d
var $job : Object
$job:=$tts.speak("Hello. This is spoken on the output device."; {
    output: "device";
    wait: False
})
```

### `speakToFile(text; file; options)`

Start asynchronous synthesis to a file. Return a job handle and allow status polling/events.

### `speakAndRecord(text; file; options)`

Start playback and WAV recording from the same PCM stream.

```4d
var $job : Object
$job:=$tts.speakAndRecord(
    "This audio is played and recorded simultaneously.";
    Folder(fk desktop folder).file("speech.wav");
    {device: "default"}
)
```

### `play(file; options)`

Optional utility to play an existing supported audio file. This is not the primary synthesis path.

## 8.4 Job API

A returned job handle should expose:
- `id`
- `status()`
- `wait(timeout?)`
- `stop()` / `cancel()`
- `isFinished()`
- `result()`

The component may also provide:
- `getStatus(jobID)`
- `stop(jobID)`
- `stopAll()`

Do not expose raw `SystemWorker` instances as the public contract.

## 8.5 Discovery and maintenance API

Provide:
- `listVoices(options?)`
- `listDevices()`
- `listModels()`
- `downloadModel(model; options?)`
- `isModelCached(model)`
- `clearModelCache(model?)` (explicit destructive operation only)
- `version()`
- `doctor()`
- `terminate()`

`terminate()` must stop jobs and the persistent process cleanly. It must be safe to call more than once.

## 8.6 Result envelope

All public methods should return a consistent result envelope:

Success:

```json
{
  "ok": true,
  "value": {
    "job_id": "..."
  },
  "error": null
}
```

Failure:

```json
{
  "ok": false,
  "value": null,
  "error": {
    "code": "model_not_cached",
    "message": "The requested model is not available in offline mode.",
    "details": {}
  }
}
```

For completed file synthesis, `value` should include:
- file path / `4D.File`
- sample rate
- channels
- encoding
- duration in milliseconds
- model and voice used
- job ID

Use stable machine-readable error codes. Human-readable messages may change.

# 9. 4D component structure

Follow the template as closely as possible. Proposed structure:

```text
phonon-tts-4d/
  .github/
    workflows/
      ci.yml
      build.yml
      publish.yml
  Project/
    Sources/
      Classes/
        TTS.4dm
        _CLI.4dm
        _Process.4dm
        _WorkerController.4dm
        _Job.4dm
        _Settings.4dm
      Methods/
        _CaptureError.4dm
        TEST_TTS.4dm
    Resources/
      bin/
        macOS/
          phonon-tts
        Windows/
          phonon-tts.exe
      models/
        phonon-31m-en/       # optional; not required in default package
      voices/                # optional curated voice assets
      licenses/
      logo.png
      logo.svg
  rust/
    Cargo.toml
    Cargo.lock
    src/
      main.rs
      protocol/
      engine/
      audio/
      model/
      jobs/
  Documentation/
    Classes/
      TTS.md
    Architecture.md
    Troubleshooting.md
    Licensing.md
  tests/
    cli/
    host/
  template.json
  README.md
  LICENSE
```

Keep generic process and executable-resolution logic separate from TTS-specific logic. Use the template's scripts and naming conventions; do not invent a parallel project layout if the template already defines one.

# 10. Process management and lifecycle

## 10.1 Executable resolution

Resolve only the bundled executable under `Resources/bin/<platform>/`. Do not silently fall back to an arbitrary executable found on `PATH`.

Targets:
- macOS: `macOS-universal`
- Windows: `Windows-x64`

Validate actual host OS and architecture. Return `unsupported_platform` or `unsupported_architecture` instead of attempting an incompatible binary.

## 10.2 Command construction

- Pass arguments as a collection to the shared process helper.
- Correctly quote Windows and POSIX arguments.
- Reject NUL characters.
- Never concatenate user input into a shell script.
- Prefer request files / stdin JSON over command-line text.
- Set a controlled working directory and environment.

## 10.3 Worker lifecycle

The 4D layer must:
- Start the worker asynchronously.
- Parse partial stdout chunks safely; retain incomplete trailing JSONL lines.
- Handle multiple events arriving in one chunk.
- Handle CRLF and UTF-8 correctly.
- Preserve stderr independently.
- Detect unexpected process exit.
- Enforce startup and operation timeouts.
- Stop the persistent worker during `terminate()` and component teardown.
- Avoid orphan processes after 4D exits.

## 10.4 Job state machine

Supported states:

`queued` → `initializing` → `loading_model` → `running` → `playing` → `completed`

Terminal alternatives: `cancelled`, `failed`.

Some stages may be skipped depending on cache state and output mode. State transitions must be monotonic; terminal states cannot transition back to running.

Status should include:
- `job_id`
- `state`
- `stage`
- `created_at`
- `started_at`
- `first_audio_ms`
- `audio_duration_ms`
- `elapsed_ms`
- `output_file`
- `device_id`
- `error`

Write status atomically if status files are used (temporary file + rename). Do not expose partially written JSON.

## 10.5 Concurrency

Initial policy:
- Multiple queued jobs per component instance.
- One active synthesis job per persistent model worker by default.
- Configurable global concurrency limit.
- No overlapping playback by default.
- Optional explicit playback mixing can be considered later.
- Multiple independent component instances must not corrupt one another's cache or temporary files.

Do not allow unbounded simultaneous model loads. Document whether model instances are shared across jobs and how GPU/CPU memory is managed.

# 11. Voice and speech controls

## 11.1 Voice selection

Support:
- model default voice;
- named voices exposed by the selected model/runtime;
- local voice files in the upstream supported format (the proposals mention `.safetensors`; verify exact runtime support).

Provide `listVoices()` with structured results, including name and language/model association when available.

Do not hard-code a voice list into the component. Query the pinned backend or ship a clearly versioned catalog.

## 11.2 Speaking rate

Expose a simple multiplier:
- `1.0`: normal
- less than `1.0`: slower
- greater than `1.0`: faster

Map this to the upstream conditioning mechanism (the proposals mention `duration_delta`) in a single Rust adapter function. Validate bounds and document the effective range. Treat example mappings in the source proposals as provisional, not authoritative.

## 11.3 Other controls

Expose only controls confirmed by the upstream API:
- thread count;
- quantization;
- voice;
- language/text normalization;
- supported conditioning values;
- optional deterministic seed, if truly supported.

Do not promise SSML, pronunciation dictionaries, phoneme injection or voice cloning in v1 unless implemented and tested.

# 12. Platform and packaging

## 12.1 macOS

- Build native arm64 and x86_64 binaries.
- Combine with `lipo` into a universal executable.
- Verify both architectures with `lipo -info`.
- Sign nested executable resources as part of packaging.
- Test on Apple Silicon and Intel hardware or runners.
- Confirm the minimum macOS version from the pinned upstream runtime. Do not assume the minimum host 4D version is the same as the runtime's minimum OS.
- Treat Metal acceleration as optional future optimization; CPU Q8 must be the reliable baseline.

## 12.2 Windows

- Build native x86_64 MSVC.
- Test on Windows 10+ as the supplied proposals suggest, but confirm upstream runtime requirements.
- Verify audio output through the selected CPAL backend.
- Do not require PowerShell or an external media player for the primary audio path.

## 12.3 Binary acquisition

If prebuilt upstream artifacts are used for auxiliary tools, pin release URLs and SHA-256 hashes. For the custom executable, build from source in CI. Do not commit generated native binaries unless the template's release process explicitly requires it.

## 12.4 Release package

The component package must include:
- 4D component project and documentation;
- native executable(s);
- license and attribution notices;
- version metadata;
- no model weights unless the release is explicitly a bundled/offline edition.

# 13. Error handling

Minimum stable error codes:

| Code | Meaning |
|---|---|
| `invalid_argument` | Invalid option or parameter |
| `empty_text` | Empty or whitespace-only input |
| `unsupported_platform` | OS not supported |
| `unsupported_architecture` | CPU architecture not supported |
| `missing_executable` | Bundled runtime not found |
| `launch_failed` | 4D could not start process |
| `protocol_mismatch` | Unsupported protocol version |
| `model_not_found` | Model identifier/path invalid |
| `model_not_cached` | Offline mode and model absent |
| `model_download_failed` | Download or validation failed |
| `model_load_failed` | Runtime could not load model |
| `voice_not_found` | Voice unavailable |
| `unsupported_format` | Requested output format unsupported |
| `output_file_error` | Cannot create/write/finalize destination |
| `audio_device_not_found` | Requested device unavailable |
| `audio_device_error` | Device initialization/runtime failure |
| `audio_backpressure` | Playback queue cannot keep up |
| `cancelled` | Job cancelled |
| `timeout` | Startup or job timed out |
| `process_terminated` | Worker exited unexpectedly |
| `backend_error` | Inference backend failure |
| `internal_error` | Unexpected component/runtime error |

Error details may include upstream error text, but must not leak tokens or sensitive paths unnecessarily.

# 14. Security and privacy

- All synthesis is local after model acquisition.
- Network access is limited to explicit model/voice downloads.
- Do not transmit user text to external services.
- Do not log full text by default; offer opt-in debug logging.
- Use per-user cache and temp directories.
- Validate output paths and voice/model paths.
- Bind any local IPC server only to loopback.
- Generate an unpredictable per-process IPC token if using localhost.
- Never store tokens in project files or logs.
- Clean up sockets, pipes, temporary files and stale job directories.

# 15. Testing strategy

Testing must cover the Rust executable, protocol, audio engine, 4D wrapper and actual compiled component.

## 15.1 Rust unit and integration tests

- Request schema validation.
- JSONL serialization and parser compatibility.
- Model path and cache resolution.
- Voice resolution.
- Rate mapping and bounds.
- WAV header and duration.
- PCM fan-out consistency.
- Resampling and channel conversion.
- Queue saturation/back-pressure.
- Cancellation during synthesis and playback.
- Device enumeration failure.
- Device removal during playback.
- Persistent worker startup and shutdown.
- Multiple sequential jobs without reloading the model where intended.

## 15.2 CLI contract tests

- `version` returns valid protocol/version information.
- `doctor` produces machine-readable results.
- `voices` and `devices` return valid structured data.
- Short text creates a valid WAV.
- Invalid arguments return non-zero exit and structured error.
- Offline missing-model case fails quickly and correctly.
- Cancellation produces a terminal cancelled event.
- Persistent worker can process multiple requests.

## 15.3 4D host tests

- Component loads in an actual 4D host.
- `cs.Phonon.TTS` is discoverable.
- Synchronous file synthesis returns a valid result.
- Asynchronous speak returns a job handle promptly.
- Event callbacks receive valid event objects.
- `both` mode creates a WAV and produces audible playback.
- `stop()` and `stopAll()` work.
- `terminate()` is idempotent and leaves no child process.
- Spaces, Unicode, punctuation, quotes and multiline text are handled.
- Paths containing spaces and non-ASCII characters work on both platforms.

## 15.4 Platform acceptance matrix

| Test | macOS ARM64 | macOS Intel | Windows x64 |
|---|---:|---:|---:|
| Component loads | Required | Required | Required |
| Runtime launches | Required | Required | Required |
| Model downloads | Required | Required | Required |
| Offline model load | Required | Required | Required |
| WAV synthesis | Required | Required | Required |
| Device playback | Required | Required | Required |
| Device selection | Required | Required | Required |
| Playback + recording | Required | Required | Required |
| Streaming begins before completion | Required | Required | Required |
| Cancellation | Required | Required | Required |
| Unicode text | Required | Required | Required |
| Long text / memory bounded | Required | Required | Required |
| Device disconnect handling | Required | Required | Required |
| Shutdown cleanup | Required | Required | Required |

## 15.5 Definition of done

The project is not complete merely because a command can create a WAV file.

It is complete when:
1. The component loads in the supported 4D host.
2. The public API is documented and stable.
3. File, device and simultaneous output modes work.
4. Device playback begins before the utterance is fully synthesized.
5. Both destinations receive the same PCM stream in `both` mode.
6. Cancellation and cleanup work under normal and error conditions.
7. Model caching and offline behavior are tested.
8. All platform acceptance tests pass.
9. License notices and release artifacts are complete.

# 16. Scope and version plan

## Version 1.0 — required

- Phonon 31M English default model.
- Q8 inference.
- macOS universal and Windows x64.
- WAV output.
- Device playback.
- Simultaneous playback and recording.
- True streaming playback.
- Asynchronous job API and cancellation.
- Voice enumeration and selection.
- Device enumeration and selection.
- Model cache/download/offline management.
- Persistent worker backend.
- Structured JSONL protocol.
- Documentation and automated tests.

## Later versions

- Additional model families after license and compatibility review.
- Additional audio encodings.
- Float32 WAV.
- SSML, if supported by the engine.
- Pronunciation dictionaries.
- Multiple simultaneous playback streams/mixing.
- More advanced voice management.
- Optional hardware acceleration.

Do not defer true streaming if the product requirement is live speech output. It is a defining v1 requirement, not a cosmetic enhancement.

# 17. Implementation sequence

1. **Inspect and pin upstream runtime.** Read the current `xn-ptts` Rust API, CLI docs, model docs, supported platforms and license files. Record exact commit and dependency features.
2. **Validate a minimal Rust prototype.** Load `phonon-31m-en`, synthesize a short phrase and inspect actual PCM format and streaming behavior on macOS and Windows.
3. **Prove audio fan-out.** Send the same PCM frames to a WAV writer and CPAL output. Verify sample identity at the canonical PCM stage.
4. **Implement native protocol.** Add versioned JSONL control/events, persistent worker lifecycle and cancellation.
5. **Implement one-shot mode.** Keep a simple command for diagnostics and deterministic file generation.
6. **Build 4D process helpers.** Adapt `_CLI`, `_Process` and worker event parsing from the template.
7. **Implement public `TTS.4dm`.** Add configuration, synthesis, speak, speak-and-record, jobs, devices, voices and model methods.
8. **Add platform CI.** Build and test macOS arm64/x86_64 and Windows x64.
9. **Test in 4D.** Validate actual component loading and host API behavior.
10. **Package and document.** Include licenses, troubleshooting, supported platforms, model setup and release instructions.

# 18. Important implementation cautions

- The proposals contain incompatible designs: direct wrapping of `ptts`, external OS playback, a custom Rust wrapper and a persistent OpenAI-compatible server. This specification selects the Rust-library-backed custom executable because true streaming and synchronized dual output are requirements.
- The proposals' sample Rust code and 4D snippets are sketches, not verified drop-in code. Confirm every upstream type, method, feature flag and 4D API against the pinned versions.
- Do not infer that the stock `ptts` CLI supports a playback flag or PCM stdout stream.
- Do not use `afplay` or PowerShell as the primary `both` mode architecture; it cannot guarantee that the saved WAV is the exact same stream being played in real time.
- Do not promise persistent model loading unless the server implementation actually retains the model object between jobs.
- Do not silently map unknown voice names or quantization values to defaults.
- Do not use unbounded queues or accumulate the entire utterance in memory for streaming mode.
- Keep model licensing distinct from runtime licensing and component licensing.

# 19. Reference materials

The source proposals identify these as the project references to consult during implementation:

- 4D component template: https://github.com/miyako/4d-component-template
- Gradium inference runtime: https://github.com/gradium-ai/xn-ptts
- Upstream CLI documentation: https://github.com/gradium-ai/xn-ptts/blob/main/docs/cli.md
- Upstream Rust documentation: https://github.com/gradium-ai/xn-ptts/blob/main/docs/rust.md
- Default model: https://huggingface.co/gradium/phonon-31m-en
- Phonon model collection: https://huggingface.co/collections/gradium/phonon

The developer must verify current repository contents, release assets, API signatures, target support and licensing before pinning dependencies or publishing binaries.

---

**Final instruction to the developer:** Implement the smallest reliable product that satisfies the complete v1 acceptance criteria. Prefer upstream Rust functionality over reimplementation, but do not compromise true streaming, synchronized playback/recording, process safety or cross-platform correctness merely to keep the wrapper thin.
