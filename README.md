# Phonon

On-device text-to-speech for 4D with [Gradium Phonon](https://github.com/gradium-ai/xn-ptts).
A real **CLI-backed 4D component**: the namespaced class `cs.Phonon.TTS` launches the
bundled native `phonon-tts` through `4D.SystemWorker`, which loads the model, streams
speech to an output device as it is generated, writes WAV files, or both at once from the
same audio. It is not a 4D plug-in, needs no Python, opens no network port and uses no
external player.

| | |
| --- | --- |
| Repository / component | `Phonon` (`Phonon.4dbase`, `Phonon.zip`) |
| Namespace / classes | `Phonon` → `cs.Phonon.TTS`, job handles `cs.Phonon._Job` |
| CLI | `phonon-tts` (Rust), `Resources/bin/{macOS,Windows}` |
| Engine | [`ptts`](https://crates.io/crates/ptts) 0.9.0 (xn-ptts), CPU; audio output through [CPAL](https://crates.io/crates/cpal) 0.18 |
| Targets | macOS universal (arm64 + x86_64), Windows x64; no Windows ARM64 |
| Default model | [Phonon 31m English](https://huggingface.co/gradium/phonon-31m-en) (Apache-2.0), pinned revision, downloaded on first use; not bundled |
| Output | WAV PCM 16-bit, 24 kHz, mono; any output device |

> **Status:** CI passes on macOS arm64, macOS x64 and Windows x64 (native CLI build and
> tests), and the compiled component ZIP passes the 4D host test in tool4d on macOS.
> Real synthesis, playback and play-and-record were checked on Apple Silicon only.
> Audible playback on Intel Macs and Windows, Windows 4D loading and Dependency manager
> installation are not yet verified. macOS releases are signed and notarized, and the Windows
> executable is Authenticode-signed.

## Use from 4D

```4d
var $tts : cs.Phonon.TTS
var $result : Object
var $job : cs.Phonon._Job
$tts:=cs.Phonon.TTS.new(New object("voice"; "Easton"; "rate"; 1.1))  // on Windows add "target"; "Windows-x64"

$result:=$tts.downloadModel()  // once; afterwards "offline"; True works without network

// A WAV file, synchronously
$result:=$tts.synthesize("Hello from Phonon."; Folder(fk desktop folder).file("speech.wav"); New object("overwrite"; True))
If (Not($result.ok))
  ALERT($result.error.code+": "+$result.error.message)
End if

// Speech on the output device, asynchronously
$job:=$tts.speak("This is spoken while it is being generated.")
// $job.status().state, $job.cancel(), $job.wait()

// Played and recorded at once, from a single synthesis
$job:=$tts.speakAndRecord("Played and recorded."; Folder(fk desktop folder).file("both.wav"))
$result:=$job.wait()

$tts.terminate()  // also safe from a fresh instance, e.g. in On Exit
```

Every function returns `{ok; value; error}`, with a stable `error.code` (`empty_text`,
`model_not_cached`, `voice_not_found`, `audio_device_not_found`, `cancelled`, …) and the
offending field and value in `error.details`. See
[TTS](component/Phonon/Documentation/Classes/TTS.md) for all options, methods, job states
and error codes, and [_Job](component/Phonon/Documentation/Classes/_Job.md) for job handles.

| Area | Functions |
| --- | --- |
| Synthesis | `synthesize`, `speak`, `speakToFile`, `speakAndRecord`, `validate` |
| Jobs | `cs._Job`: `status`, `wait`, `cancel`, `result`; `getStatus`, `stop`, `stopAll` |
| Settings | `configure`, `setModel`, `setLanguage`, `setVoice`, `setRate`, `setQuantization`, `setThreads`, `setDevice`, `setCacheFolder`, `setOffline`, `setBackend` |
| Discovery | `listDevices`, `listVoices`, `listModels`, `isModelCached`, `version`, `doctor` |
| Maintenance | `downloadModel`, `clearModelCache`, `terminate` |

## How it works

```text
cs.Phonon.TTS ── _CLI / _Process ── 4D.SystemWorker ── Resources/bin/<platform>/phonon-tts
     │                                                     ├─ ptts (model, voices, streaming PCM)
     └─ cs._Job ◀── jobs/<id>.json (atomic status)          ├─ WAV writer (PCM16, temp + rename)
           └──▶ control/cancel-<id>                         └─ bounded ring ─▶ CPAL device
```

* **Backends.** `server` (default) runs one `phonon-tts serve` worker that keeps the model
  loaded and runs queued jobs one at a time; `cli` runs one process per job.
* **No audio through 4D.** The native process owns the device and the file. Requests go to
  the worker as JSON lines on stdin; each job's status is written atomically to
  `jobs/<id>.json` after every event; cancellation and shutdown are control files, so a
  fresh instance can stop the worker without a handle. The worker exits when stdin closes.
* **One stream, two destinations.** Each chunk from `ptts` is written to the WAV file and
  queued for the device in turn, so `speakAndRecord` records exactly what it plays.
* **Real time.** Playback starts with the first chunk (about 20 ms after synthesis starts
  on Apple Silicon). The device callback only takes samples from a bounded lock-free ring;
  resampling and file I/O stay on the producer thread. A full ring pauses generation
  instead of dropping audio; a device that stops consuming fails the job with
  `audio_backpressure`.
* **Models.** Downloaded into a component-specific cache (`HF_HOME` of the process only).
  Offline mode never touches the network and fails fast with `model_not_cached`.
* **Speaking rate.** `rate` 0.75–1.5 maps to the model's `duration_delta` conditioner as
  `1/rate − 1`: neutral at 1, monotonic, not a promise that duration scales linearly.

### CLI contract

stdout is JSON Lines, protocol 1, LF on both systems; stderr is diagnostics, or one error
object for a failed command. Requests come from files or stdin, never the command line.

| Invocation | Status / stdout / stderr |
| --- | --- |
| `phonon-tts --version` | 0 / `{"protocol":1,"version":"21.0.2"}` + LF / empty |
| `phonon-tts synthesize --request FILE [--status-file F] [--cancel-file F]` | 0 completed, 1 failed, 2 invalid request, 3 cancelled / events / diagnostics |
| `phonon-tts synthesize --request FILE --dry-run` | 0 / the validated job / empty |
| `phonon-tts serve --state-dir DIR [--events all\|none]` | persistent worker |
| `phonon-tts version\|devices\|models\|voices\|download-model\|status\|doctor` | 0 / one object / empty |
| Invalid invocation or request | 2 / empty / `{"protocol":1,"error":{"code":…,"message":…,"details":{"field":…,"value":…}}}` |

Global options: `--cache-dir DIR`, `--offline`, `--threads N`. Job events: `accepted
started loading_model model_loaded synthesis_started first_audio playing progress
completed|cancelled|failed`; clients ignore unknown events.

## Development

| Path | Contents |
| --- | --- |
| `cli/` | `phonon-tts` sources, `Cargo.lock` |
| `component/Phonon/` | 4D project, class docs, Resources (icons, licenses, completion metadata) |
| `tests/` | CLI tests (`test_cli.py`), contract vectors (`cli-contract.json`), 4D host fixture (`host/`) |
| `tooling/` | `third_party_notices.py`, `make_logo.py`, 4D compiler project |
| [DESIGN.md](DESIGN.md) | Design specification (its working names `phonon-tts-4d` / `PhononTTS` became `Phonon`) |

```sh
cd cli && cargo test --release                      # unit tests
python3 -m unittest discover -s tests -v            # Python suite
PHONON_TEST_HF_HOME=/path/to/cache python3 -m unittest tests.test_cli   # + real-model tests
python3 scripts/build_cli.py --root . --target macos-arm64             # build + contract vectors
python3 scripts/ci_config.py download-tool4d --root .
python3 scripts/test_4d.py --root . --tool4d .tools/tool4d.app/Contents/MacOS/tool4d
python3 tooling/third_party_notices.py --root . --check
python3 tooling/make_logo.py                          # assets/logo-source.png → icon pair
```

Fill a model cache for the real-model tests with
`phonon-tts --cache-dir /path/to/cache download-model`. The host test needs the native
executable in `component/Phonon/Resources/bin/macOS/` (copy it from `build/<target>/`).

## Install

In the host's Dependency manager add the **GitHub** dependency `miyako/Phonon`, or declare
it in the host's `Project/Sources/dependencies.json`:

```json
{
  "version": 2100,
  "dependencies": {
    "Phonon": {"github": "miyako/Phonon", "tag": "0.1.0"}
  }
}
```

Manual installation: unzip `Phonon.zip` and copy `Phonon.4dbase` into the host's
`Components/` folder.

Release tags are **prefix-free** SemVer: `0.1.0`, not `v0.1.0`. They are ordinary
component versions, not the host-version-aligned tags of the
[Follow 4D version guide](https://blog.4d.com/follow-4d-version-a-smarter-way-to-manage-your-dependencies/)
(LTS `20.2.3`, R-release `20R3.2`), and do not imply compatibility with a 4D version.

## Release

The pipeline comes from the 4D component template; [AGENTS.md](AGENTS.md) is the full guide.

* **CI** (pull requests, pushes, manual) builds and tests the CLI natively on all three
  targets, assembles the universal resources and, with the Actions variable
  `FOURD_ENABLED=true`, compiles the component with tool4d and host-tests the packed ZIP.
* **Build** (manual, main only, mode patch/minor/major default patch) bumps and
  synchronizes version metadata, re-runs everything at the prepared commit and,
  only after the final package passes, creates the prefix-free tag and the release with
  `Phonon.zip`.

The workflows follow `workflow-contract.json`, validated by `scripts/workflow_contract.py`
(install `tooling/requirements-workflow.txt` first). `release-policy.json` signs and
notarizes every macOS release (`"apple_notarized_versions": ["*"]`): Build signs the CLI and
native libraries with Developer ID, notarizes a DMG and host-tests the final signed ZIP. The
signing secrets are set by the repository owner with `scripts/set-release-secrets.sh`, as
described in [user-owned credential setup](AGENTS.md#user-owned-credential-setup-and-reuse).
`"windows_authenticode_versions": ["*"]` signs `phonon-tts.exe` with Authenticode through the
central `miyako/4d-windows-signing` workflow, and the signed executable is what Build tests and
packages.

## Licensing

The component, `phonon-tts` and tests are **MIT**: [LICENSE](LICENSE). The executable
statically links `ptts` (MIT OR Apache-2.0), CPAL, hound (Apache-2.0) and the rest of a
348-crate dependency tree, inventoried with their license texts in
`component/Phonon/Resources/licenses/THIRD-PARTY-NOTICES.txt` (generated by
`tooling/third_party_notices.py`; an inventory, not a legal audit). macOS system frameworks
and Windows system DLLs are not bundled.

**Models and voices are licensed separately and are not redistributed.** Phonon 31m is
Apache-2.0. The Phonon 40m family is CC BY-NC 4.0 and is not commercially usable without a
separate license; job events and `listModels()` report known model terms, and unknown models
carry a warning that the integrator must review them. 4D and tool4d are separately licensed
vendor tools.

Initialized from [miyako/4d-component-template](https://github.com/miyako/4d-component-template)
(MIT). References: [xn-ptts](https://github.com/gradium-ai/xn-ptts),
[SystemWorker](https://developer.4d.com/docs/API/SystemWorkerClass),
[dependency naming](https://developer.4d.com/docs/Project/components).


## Component package layout and releases

The authoritative component version is stored in the root `Info.plist` and is
synchronized with `package.json`, `template.json`, CLI metadata, documentation
and host contracts. Release archives contain `<repository>.4dbase/Contents/`
with `Contents/Info.plist` and the component resources under `Contents/`.

For tool4d 20.8 host acceptance only, `scripts/test_4d.py` stages a temporary
exact-byte runtime view with the archived `.4DZ`, `Resources`, and `Libraries`
adjacent to one another. This view is test-only and is never substituted for the
strict `Contents/`-based release ZIP.

Run **Build** on `main` with the optional semantic `mode` input (patch is the
default). One dispatch bumps and synchronizes the plist and other version
surfaces, commits the prepared source, validates that exact commit, and uses
the bumped version as the prefix-free tag. The former standalone version-bump
workflow is no longer used. Existing tags, releases and signing policy entries
are not rewritten.
