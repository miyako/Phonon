"""Black-box tests of the phonon-tts executable.

Model-free by default. Set PHONON_TEST_HF_HOME to a cache folder holding the default model
(`phonon-tts --cache-dir DIR download-model`) to also run real synthesis, model reuse and
cancellation tests. No test opens an audio device.
"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
import wave


ROOT = Path(__file__).resolve().parents[1]
VERSION_LINE = b'{"protocol":1,"version":"21.0.1"}\n'
DEFAULT_MODEL = "hf://gradium/phonon-31m-en@92741c5b07d085ff840e26fea8ce43110b87852f"


def lines(data):
    return [json.loads(line) for line in data.decode("utf-8").splitlines() if line]


class RustCLI(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        selected = os.environ.get("TEST_CLI_LANGUAGE")
        if selected not in (None, "none", "go", "rust", "cpp"):
            raise RuntimeError("TEST_CLI_LANGUAGE must be none, go, rust, or cpp")
        if selected == "none":
            raise unittest.SkipTest("CLI toolchains disabled by TEST_CLI_LANGUAGE=none")
        config = json.loads((ROOT / "template.json").read_text(encoding="utf-8"))
        if config.get("language") != "rust":
            raise RuntimeError("template.json must configure the rust CLI")
        if selected not in (None, "rust"):
            raise RuntimeError("TEST_CLI_LANGUAGE selects " + selected + " but template.json configures rust")
        missing = [tool for tool in ("cargo", "rustc") if shutil.which(tool) is None]
        if missing:
            if selected is not None:
                raise RuntimeError("selected rust toolchain unavailable: " + ", ".join(missing))
            raise unittest.SkipTest("unavailable toolchain: " + ", ".join(missing))
        scratch = tempfile.TemporaryDirectory(prefix=".cli-test path ", dir=Path(__file__).parent)
        cls.addClassCleanup(scratch.cleanup)
        cls.root = Path(scratch.name)
        source = cls.root / "source"
        shutil.copytree(ROOT / "cli", source, ignore=shutil.ignore_patterns("target", "build"))
        environment = os.environ.copy()
        environment.pop("CARGO_BUILD_TARGET", None)
        # Shared, ignored target folder: dependencies build once across runs. In CI this is
        # build_cli.py's own folder for the job's target, with its deployment target, so the
        # native build step that follows reuses these compiled dependencies.
        ci_target = os.environ.get("CLI_TARGET")
        target = ROOT / "build" / (ci_target + "/cargo" if ci_target else "test-cli-target")
        environment["CARGO_TARGET_DIR"] = str(target)
        if sys.platform == "darwin":
            environment["MACOSX_DEPLOYMENT_TARGET"] = "11.0"
        name = config["cli"] + (".exe" if os.name == "nt" else "")
        result = subprocess.run(["cargo", "build", "--release", "--locked"], cwd=source,
                                env=environment, capture_output=True, timeout=1800)
        if result.returncode:
            raise RuntimeError("build failed:\n" + result.stderr.decode("utf-8", errors="replace"))
        folder = cls.root / "executables with spaces 日本語"
        folder.mkdir()
        cls.executable = folder / name
        shutil.copy2(target / "release" / name, cls.executable)

    def run_cli(self, arguments, stdin=b"", timeout=30, env=None):
        environment = os.environ.copy()
        for key in ("HF_HOME", "HF_HUB_CACHE", "HF_HUB_OFFLINE", "HF_TOKEN"):
            environment.pop(key, None)
        environment.update(env or {})
        return subprocess.run([os.fspath(self.executable), *arguments], input=stdin,
                              capture_output=True, timeout=timeout, env=environment)

    def folder(self, name):
        path = self.root / (name + " 日本語 ' quote")
        path.mkdir(parents=True, exist_ok=True)
        return path

    def error(self, result, status, code):
        self.assertEqual(result.returncode, status, result)
        self.assertEqual(result.stdout, b"")
        payload = json.loads(result.stderr)
        self.assertEqual(payload["protocol"], 1)
        self.assertEqual(payload["error"]["code"], code, payload)
        return payload["error"]

    # Version and invocation

    def test_version(self):
        result = self.run_cli(["--version"])
        self.assertEqual((result.returncode, result.stdout, result.stderr), (0, VERSION_LINE, b""))
        value = json.loads(self.run_cli(["version"]).stdout)
        self.assertEqual(value["protocol"], 1)
        # The executable reports the component version, which combined Build changes.
        version = json.loads((ROOT / "template.json").read_text(encoding="utf-8"))["version"]
        self.assertEqual(value["version"], version)
        self.assertEqual(value["backend"], {"name": "ptts", "version": "0.9.0"})
        self.assertEqual(value["default_model"], DEFAULT_MODEL)

    def test_invalid_invocations(self):
        relative = ["--cache-dir", "relative", "models"]
        for arguments in ([], ["unknown"], ["synthesize"], ["--version", "extra"], ["serve"],
                          ["serve", "--state-dir", "relative"], relative, ["GREET"],
                          ["synthesize", "--request"], ["serve", "--state-dir", "/x", "--events", "some"]):
            with self.subTest(arguments=arguments):
                self.error(self.run_cli(arguments), 2, "invalid_argument")

    @unittest.skipUnless(os.name == "posix", "raw byte arguments require POSIX")
    def test_malformed_utf8(self):
        for value in (b"\x80", b"\xff", b"\xc0\xaf", b"\xed\xa0\x80", b"valid\xfe"):
            for arguments in ([b"synthesize", b"--request", value], [value], [b"--cache-dir", value, b"models"]):
                with self.subTest(arguments=arguments):
                    result = subprocess.run([os.fspath(self.executable).encode(), *arguments], capture_output=True, timeout=10)
                    self.error(result, 2, "invalid_argument")

    # Requests

    def request_file(self, value, name="request"):
        path = self.folder("requests") / (name + ".json")
        path.write_text(json.dumps(value, ensure_ascii=False), encoding="utf-8")
        return path

    def test_dry_run_round_trips_text_and_paths(self):
        output = self.folder("out") / "speech é.wav"
        texts = ["World", '😀 "quoted" \\backslash; \'$()\'', "line\nbreak\ttab", "  <>&",
                 "".join(chr(c) for c in range(1, 32)), "--version", "日本語 café"]
        for text in texts:
            with self.subTest(text=text):
                request = {"protocol": 1, "job_id": "dry", "text": text, "voice": "Easton",
                           "rate": 0.8, "output": {"mode": "both", "file": str(output), "overwrite": True}}
                result = self.run_cli(["synthesize", "--request", str(self.request_file(request)), "--dry-run"])
                self.assertEqual(result.returncode, 0, result)
                job = json.loads(result.stdout)["job"]
                self.assertEqual(job["text"], text)
                self.assertEqual(job["file"], str(output))
                self.assertEqual(job["voice"], "Easton")
                self.assertEqual(job["model"], DEFAULT_MODEL)
                self.assertGreater(job["duration_delta"], 0)

    def test_bom_and_stdin_requests(self):
        request = {"protocol": 1, "job_id": "bom", "text": "Hi", "output": {"mode": "device"}}
        path = self.folder("requests") / "bom.json"
        path.write_bytes(b"\xef\xbb\xbf" + json.dumps(request).encode())
        self.assertEqual(self.run_cli(["synthesize", "--request", str(path), "--dry-run"]).returncode, 0)
        result = self.run_cli(["synthesize", "--request", "-", "--dry-run"], stdin=json.dumps(request).encode())
        self.assertEqual(json.loads(result.stdout)["job"]["job_id"], "bom")

    def test_rejections_name_field_and_value(self):
        base = {"protocol": 1, "job_id": "r", "text": "Hi", "output": {"mode": "device"}}
        cases = [
            ({"rate": 0.5}, "invalid_argument", "rate", 0.5),
            ({"language": "xx"}, "invalid_argument", "language", "xx"),
            ({"quantization": "q4"}, "invalid_argument", "quantization", "q4"),
            ({"job_id": "../x"}, "invalid_argument", "job_id", "../x"),
            ({"text": 7}, "invalid_argument", "text", 7),
            ({"output": {"mode": "file", "file": "relative.wav"}}, "invalid_argument", "output.file", "relative.wav"),
            ({"output": {"mode": "file"}}, "invalid_argument", "output.file", None),
            ({"output": {"mode": "device", "file": str(self.root / "a.wav")}}, "invalid_argument", "output.file", str(self.root / "a.wav")),
            ({"output": {"mode": "file", "file": str(self.root / "a.ogg")}}, "unsupported_format", "output.file", str(self.root / "a.ogg")),
            ({"protocol": 2}, "protocol_mismatch", "protocol", 2),
        ]
        for change, code, field, value in cases:
            with self.subTest(change=change):
                error = self.error(self.run_cli(["synthesize", "--request", "-", "--dry-run"],
                                                stdin=json.dumps(dict(base, **change)).encode()), 2, code)
                self.assertEqual(error["details"]["field"], field)
                self.assertEqual(error["details"]["value"], value)
        error = self.error(self.run_cli(["synthesize", "--request", "-", "--dry-run"],
                                        stdin=json.dumps(dict(base, extra=1)).encode()), 2, "invalid_argument")
        self.assertIn("extra", error["message"])

    def test_failed_request_is_a_terminal_event(self):
        status = self.folder("status") / "empty.json"
        request = {"protocol": 1, "job_id": "e1", "text": " \n\t", "output": {"mode": "device"}}
        result = self.run_cli(["synthesize", "--request", "-", "--status-file", str(status)], stdin=json.dumps(request).encode())
        self.assertEqual(result.returncode, 2)
        events = lines(result.stdout)
        self.assertEqual(events[-1]["event"], "failed")
        self.assertEqual(events[-1]["job_id"], "e1")
        self.assertEqual(events[-1]["error"]["code"], "empty_text")
        self.assertEqual(json.loads(status.read_text(encoding="utf-8"))["state"], "failed")

    # Cache and offline

    def test_offline_without_model_fails_fast(self):
        cache = self.folder("empty cache")
        output = self.folder("out") / "offline.wav"
        status = self.folder("status") / "offline.json"
        request = {"protocol": 1, "job_id": "o1", "text": "Hello.", "output": {"mode": "file", "file": str(output)}}
        started = time.monotonic()
        result = self.run_cli(["--cache-dir", str(cache), "--offline", "synthesize", "--request", "-",
                               "--status-file", str(status)], stdin=json.dumps(request).encode())
        self.assertLess(time.monotonic() - started, 10)
        self.assertEqual(result.returncode, 1, result)
        events = lines(result.stdout)
        self.assertEqual([e["event"] for e in events], ["accepted", "started", "loading_model", "failed"])
        self.assertEqual(events[-1]["error"]["code"], "model_not_cached")
        self.assertEqual(events[-1]["error"]["details"]["model"], DEFAULT_MODEL)
        self.assertFalse(output.exists())
        state = json.loads(status.read_text(encoding="utf-8"))
        self.assertEqual((state["state"], state["finished"]), ("failed", True))

    def test_models_lists_an_empty_cache(self):
        cache = self.folder("models cache")
        value = json.loads(self.run_cli(["--cache-dir", str(cache), "models"]).stdout)
        self.assertEqual(value, {"protocol": 1, "cache_dir": str(cache), "models": []})

    def test_status_of_an_unused_state_folder(self):
        value = json.loads(self.run_cli(["status", "--state-dir", str(self.folder("unused state"))]).stdout)
        self.assertEqual(value, {"protocol": 1, "server": None, "jobs": []})

    # Persistent worker

    def serve(self, state, cache, script, env=None):
        process = subprocess.Popen([os.fspath(self.executable), "--cache-dir", str(cache), "--offline",
                                    "serve", "--state-dir", str(state)],
                                   stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                   env={**os.environ, **(env or {})})
        try:
            script(process)
            if not process.stdin.closed:
                process.stdin.close()
            out = process.stdout.read()
            err = process.stderr.read()
            process.wait(timeout=60)
        finally:
            if process.poll() is None:
                process.kill()
            process.stdout.close()
            process.stderr.close()
        return process.returncode, lines(out), err

    def send(self, process, value):
        process.stdin.write((value if isinstance(value, str) else json.dumps(value)).encode() + b"\n")
        process.stdin.flush()

    def test_serve_control_lines_and_eof_shutdown(self):
        state = self.folder("serve state")
        cache = self.folder("serve cache")

        def script(process):
            self.send(process, {"protocol": 1, "operation": "ping", "token": "t1"})
            self.send(process, "garbage")
            self.send(process, {"protocol": 9, "operation": "ping"})
            self.send(process, {"protocol": 1, "operation": "synthesize", "job_id": "s1", "text": "Hi", "output": {"mode": "device"}})
            self.send(process, {"protocol": 1, "operation": "synthesize", "job_id": "s2", "text": " "})
            # EOF cancels whatever is still queued, so wait for s1 to finish first.
            deadline = time.monotonic() + 20
            status = state / "jobs" / "s1.json"
            while time.monotonic() < deadline:
                if status.exists() and json.loads(status.read_text(encoding="utf-8"))["finished"]:
                    break
                time.sleep(0.05)
            process.stdin.close()

        status, events, _ = self.serve(state, cache, script)
        self.assertEqual(status, 0)
        names = [e["event"] for e in events]
        self.assertEqual(names[0], "ready")
        self.assertEqual(names[-2:], ["shutting_down", "stopped"])
        self.assertIn({"protocol": 1, "event": "pong", "token": "t1"}, events)
        errors = [e["error"]["code"] for e in events if e["event"] == "error"]
        self.assertEqual(errors, ["invalid_argument", "protocol_mismatch"])
        s1 = json.loads((state / "jobs" / "s1.json").read_text(encoding="utf-8"))
        self.assertEqual((s1["state"], s1["error"]["code"]), ("failed", "model_not_cached"))
        s2 = json.loads((state / "jobs" / "s2.json").read_text(encoding="utf-8"))
        self.assertEqual(s2["error"]["code"], "invalid_argument")
        self.assertFalse((state / "server.json").exists())

    def test_serve_stops_through_a_control_file(self):
        state = self.folder("control state")

        def script(process):
            deadline = time.monotonic() + 10
            while not (state / "server.json").exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertTrue((state / "server.json").exists())
            (state / "control" / "shutdown").write_text("")
            process.wait(timeout=10)

        status, events, _ = self.serve(state, self.folder("control cache"), script)
        self.assertEqual(status, 0)
        self.assertEqual(events[-2], {"protocol": 1, "event": "shutting_down", "reason": "requested"})

    # Real model (opt-in)

    def model_env(self):
        cache = os.environ.get("PHONON_TEST_HF_HOME")
        if not cache:
            self.skipTest("set PHONON_TEST_HF_HOME to a cache holding the default model")
        return Path(cache)

    def test_model_file_synthesis(self):
        cache = self.model_env()
        output = self.folder("model out") / "speech 日本語.wav"
        request = {"protocol": 1, "job_id": "m1", "text": "Hello from 4D. This is Phonon.",
                   "output": {"mode": "file", "file": str(output), "overwrite": True}}
        result = self.run_cli(["--cache-dir", str(cache), "--offline", "synthesize", "--request", "-"],
                              stdin=json.dumps(request).encode(), timeout=300)
        self.assertEqual(result.returncode, 0, result.stderr)
        events = lines(result.stdout)
        names = [e["event"] for e in events]
        self.assertLess(names.index("first_audio"), names.index("completed"))
        done = events[-1]
        with wave.open(str(output), "rb") as wav:
            self.assertEqual((wav.getnchannels(), wav.getframerate(), wav.getsampwidth()), (1, 24000, 2))
            self.assertEqual(wav.getnframes(), done["samples"])
        self.assertGreater(done["duration_ms"], 500)
        self.assertEqual(done["encoding"], "pcm_s16le")

    def test_model_worker_reuses_the_model_and_cancels(self):
        cache = self.model_env()
        state = self.folder("model state")
        out = self.folder("model jobs")
        long_text = " ".join("Sentence number %d keeps the worker busy for a while." % i for i in range(60))

        def script(process):
            self.send(process, {"protocol": 1, "operation": "synthesize", "job_id": "a", "text": "First.",
                                "output": {"mode": "file", "file": str(out / "a.wav"), "overwrite": True}})
            self.send(process, {"protocol": 1, "operation": "synthesize", "job_id": "b", "text": "Second.",
                                "output": {"mode": "file", "file": str(out / "b.wav"), "overwrite": True}})
            self.send(process, {"protocol": 1, "operation": "synthesize", "job_id": "c", "text": long_text,
                                "output": {"mode": "file", "file": str(out / "c.wav"), "overwrite": True,
                                           "partialFilePolicy": "keep"}})
            deadline = time.monotonic() + 120
            while time.monotonic() < deadline:
                status = state / "jobs" / "c.json"
                if status.exists() and json.loads(status.read_text(encoding="utf-8")).get("audio_duration_ms", 0) > 0:
                    break
                time.sleep(0.01)
            self.send(process, {"protocol": 1, "operation": "cancel", "job_id": "c"})
            process.stdin.close()

        status, events, _ = self.serve(state, cache, script)
        self.assertEqual(status, 0)
        loads = [e for e in events if e["event"] == "loading_model"]
        self.assertEqual(len(loads), 1, "the model stays loaded between jobs")
        final = {e["job_id"]: e["event"] for e in events if e["event"] in ("completed", "failed", "cancelled")}
        self.assertEqual(final, {"a": "completed", "b": "completed", "c": "cancelled"})
        with wave.open(str(out / "c.wav"), "rb") as wav:
            self.assertGreater(wav.getnframes(), 0)


if __name__ == "__main__":
    unittest.main()
