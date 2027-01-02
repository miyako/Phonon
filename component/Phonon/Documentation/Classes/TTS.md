# TTS

`cs.Phonon.TTS` speaks text locally with Gradium Phonon. Inference, audio output and WAV
writing run in the bundled `phonon-tts` process; this class configures it, starts jobs and
reports their status. No Python, network service or external player is involved.

```4d
var $tts : cs.Phonon.TTS
var $result : Object
var $job : cs._Job
$tts:=cs.Phonon.TTS.new(New object("voice"; "Easton"; "rate"; 1.1))  // add "target"; "Windows-x64" on Windows
$result:=$tts.synthesize("Hello from Phonon."; Folder(fk desktop folder).file("speech.wav"); New object("overwrite"; True))
If (Not($result.ok))
	ALERT($result.error.code+": "+$result.error.message)
End if
$job:=$tts.speakAndRecord("Played and recorded at once."; Folder(fk desktop folder).file("both.wav"))
$result:=$job.wait()
$tts.terminate()
```

## Constructor

`cs.Phonon.TTS.new({options})` — every option is optional and validated; an invalid one is
kept in `configurationError` and returned by every later call.

| Option | Default | Meaning |
| --- | --- | --- |
| `backend` | `"server"` | `"server"`: one persistent worker keeps the model loaded. `"cli"`: one process per job. |
| `model` | `""` | `""` = Phonon 31m English pinned by the runtime (`hf://gradium/phonon-31m-en@92741c5…`). Or `hf://owner/name[@revision]` or a local checkpoint folder. |
| `language` | `"en"` | Text normalization: `en fr de es pt ar hi ko pl sv fi no it nl ja none`. |
| `quantization` | `"q8"` | `"q8"` or `"f32"`. CPU inference. |
| `voice` | `""` | Model default voice, a catalog voice name (downloaded on first use), or an absolute `.safetensors` path. |
| `rate` | `1` | Speaking rate, 0.75 (slower) – 1.5 (faster). Mapped to the `duration_delta` conditioner as `1/rate − 1`: monotonic, neutral at 1, not a linear duration guarantee. |
| `threads` | `0` | CPU threads; 0 = one per core. |
| `device` | `"default"` | Output device id from `listDevices()`. A missing device is an error, never a silent fallback. |
| `cacheFolder` | macOS `~/Library/Caches/Phonon`, Windows `%LOCALAPPDATA%\Phonon\cache` | Model cache (`HF_HOME` of the process only). |
| `stateFolder` | `Temporary folder/Phonon/<host key>` | Job status and control files. |
| `offline` | `False` | Never use the network; an uncached model fails with `model_not_cached`. |
| `timeout` | `300` | Seconds for synchronous calls and one-shot processes. |
| `target` | `"macOS-universal"` on macOS | Required as `"Windows-x64"` on Windows (ARM64 Windows is unsupported). |

A Text parameter is accepted as `target` alone.

## Configuration

`configure(options)`, `setModel()`, `setLanguage()`, `setVoice()`, `setRate()`,
`setQuantization()`, `setThreads()`, `setDevice()`, `setCacheFolder()`, `setOffline()`,
`setBackend()` validate and return `{ok; value: settings; error}`. Changing `cacheFolder`,
`offline` or `threads` restarts the worker at the next job.

## Synthesis

| Function | Output | Returns |
| --- | --- | --- |
| `synthesize(text; file; options)` | WAV only, waits | result envelope |
| `speak(text; options)` | device | `cs._Job` (or the result with `wait:True`) |
| `speakToFile(text; file; options)` | WAV | `cs._Job` |
| `speakAndRecord(text; file; options)` | device **and** WAV from the same PCM stream | `cs._Job` |
| `validate(text; options)` | nothing; returns the job the runtime would run | result envelope |

Per-call `options` may override `model language quantization voice rate device`, and add
`overwrite` (default `False`), `createFolders` (`False`), `partialFilePolicy` (`"delete"`
removes the incomplete file; `"keep"` finalizes a valid partial WAV), `seed` and, for
`synthesize`, `timeout`. WAV output is RIFF PCM signed 16-bit, 24 kHz, mono, written to a
temporary sibling and renamed on success; an existing destination is never deleted by cleanup.

Playback starts with the first generated audio, before the utterance is complete. In `both`
mode each chunk is written to the file and queued for the device, so the file holds exactly
the samples played; inference runs once.

## Jobs

A `cs._Job` has `id`, `mode`, `ok`, `value`, `error` and:
`status()`, `isFinished()`, `wait(seconds)`, `cancel()` / `stop()`, `result()`.
States: `queued → initializing → loading_model → running → playing → completed`, or
`cancelled` / `failed`; they only move forward. `status()` also has `first_audio_ms`,
`audio_duration_ms`, `elapsed_ms`, `output_file`, `device_id`, `error`.
`wait` returns error `timeout` when time runs out; the job keeps running.

The instance also offers `getStatus(jobID)`, `stop(jobID)` and `stopAll()`.

## Discovery and maintenance

`version()`, `listDevices()`, `listModels()`, `listVoices({catalogOnly})`,
`downloadModel(model; options)`, `isModelCached(model)`, `clearModelCache(model?)`
(destructive), `doctor()`, `terminate()`.

`terminate()` cancels jobs and stops the worker; it is idempotent and works from a fresh
instance through the state folder's control file, so `On Exit` can call
`cs.Phonon.TTS.new().terminate()`. The worker also exits when its stdin closes.

## Results

Every function returns `{ok; value; error}`; `error` is `{code; message; details}` with a
stable `code`: `invalid_argument empty_text unsupported_platform unsupported_architecture
missing_executable launch_failed protocol_mismatch invalid_protocol model_not_found
model_not_cached model_download_failed model_load_failed voice_not_found unsupported_format
output_file_error audio_device_not_found audio_device_error audio_backpressure cancelled
timeout queue_full process_terminated backend_error internal_error not_finished`.
Rejected values are named in `details.field` and `details.value`.

A completed job's `value` holds `file` (4D.File), `output_file`, `sample_rate`, `channels`,
`encoding`, `samples`, `duration_ms`, `synthesis_ms`, `first_audio_ms`, `model`, `voice`,
`rate`, `device_id`, `underruns` and `job_id`.

## Runtime protocol

`phonon-tts --version` prints `{"protocol":1,"version":"21.0.2"}`. Other commands:
`version synthesize serve voices devices models download-model status doctor`. stdout is
JSON Lines (protocol 1); stderr is diagnostics, or one error object for a failed command.
Exit status: 0 success, 1 failure, 2 invalid invocation or request, 3 cancelled.
