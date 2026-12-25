"""Feed a private macOS input window and BlackHole for Doubao transcription."""

from io import BytesIO
import json
import os
from pathlib import Path
import plistlib
import queue
import struct
import subprocess
import sys
import tempfile
import threading
import time
from typing import Callable
import wave

if sys.platform == "darwin":
    import fcntl


REPO_ROOT = Path(__file__).resolve().parent.parent
DIAG_DIR = REPO_ROOT / "build" / "doubao-diagnostics"
STREAM_SRC = REPO_ROOT / "scripts" / "doubao_stream_feeder.swift"
APP_CONTENTS = DIAG_DIR / "LocalDictationReceiver.app" / "Contents"
STREAM_BIN = APP_CONTENTS / "MacOS" / "doubao-stream"


def ensure_stream_binary() -> Path:
    if sys.platform != "darwin":
        raise RuntimeError("Doubao Mac bridge is only supported on macOS.")
    STREAM_BIN.parent.mkdir(parents=True, exist_ok=True)
    info = APP_CONTENTS / "Info.plist"
    if not info.exists():
        info.write_bytes(plistlib.dumps({
            "CFBundleIdentifier": "local.localdictation.receiver",
            "CFBundleName": "LocalDictation Receiver",
            "CFBundlePackageType": "APPL",
            "CFBundleExecutable": STREAM_BIN.name,
            "LSUIElement": True,
        }))
    if not STREAM_BIN.exists() or STREAM_SRC.stat().st_mtime > STREAM_BIN.stat().st_mtime:
        with tempfile.TemporaryDirectory(dir=STREAM_BIN.parent) as build:
            binary = Path(build) / STREAM_BIN.name
            subprocess.run(["swiftc", "-O", str(STREAM_SRC), "-o", str(binary)], check=True)
            binary.replace(STREAM_BIN)
    return STREAM_BIN


def replay_wav_with_doubao(
    wav_bytes: bytes,
    *,
    utt_id: str = "clip",
    lock_path: Path,
    hotkey: str = "ralt",
    idle_abort: bool = True,
    min_idle_s: float = 0.0,
    wait_lock_seconds: float = 0.0,
) -> tuple[str | None, str]:
    with wave.open(BytesIO(wav_bytes), "rb") as audio:
        if (audio.getframerate(), audio.getnchannels(), audio.getsampwidth()) != (16000, 1, 2):
            return None, "expected_16khz_mono_pcm16"
        session = DoubaoLiveSession(lock_path=lock_path, hotkey=hotkey, min_idle_s=min_idle_s,
                                   idle_abort=idle_abort)
        deadline = time.monotonic() + max(0.0, wait_lock_seconds)
        while not session.start():
            if session.error != "doubao_busy" or time.monotonic() >= deadline:
                return None, session.error
            time.sleep(0.1)
        try:
            while chunk := audio.readframes(1600):
                session.feed(chunk)
            session.finish(utt_id)
            if not session.done_event.wait(audio.getnframes() / 16000 + 12):
                return None, "doubao_replay_timeout"
            if not session.final_text:
                return None, session.error or "empty_doubao_output"
            return session.final_text, "ok"
        finally:
            if not session.done_event.is_set():
                session.cancel()


class DoubaoLiveSession:
    """Non-blocking companion that streams live WebSocket PCM chunks into Mac Doubao IME."""

    def __init__(
        self,
        *,
        lock_path: Path,
        hotkey: str = "ralt",
        min_idle_s: float = 3.0,
        idle_abort: bool = True,
    ):
        self.lock_path = lock_path
        self.live_marker = lock_path.with_name("doubao-live.active")
        self.hotkey = hotkey
        self.min_idle_s = min_idle_s
        self.idle_abort = idle_abort
        self.done_event = threading.Event()
        self.final_text = ""
        self.since_finish_ms = 0
        self.final_source = ""
        self.ready_ms: int | None = None
        self._started_at = 0.0
        self.error = ""
        self._queue: queue.Queue[bytes | None] = queue.Queue()
        self._cancelled = False
        self._started = False
        self._proc: subprocess.Popen | None = None
        self._utterance_id = ""
        self._on_final: Callable[[str, str, int], None] | None = None
        self._callback_lock = threading.Lock()
        self._callback_fired = False
        self._lock_fd: int | None = None

    def start(self) -> bool:
        if sys.platform != "darwin":
            self.error = "doubao_requires_macos"
            self.done_event.set()
            return False
        self.lock_path.parent.mkdir(parents=True, exist_ok=True)
        fd = os.open(str(self.lock_path), os.O_CREAT | os.O_RDWR, 0o644)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            os.close(fd)
            self.error = "doubao_busy"
            self.done_event.set()
            return False
        self._lock_fd = fd
        self.error = ""
        self.done_event.clear()
        self._started = True
        try:
            self.live_marker.write_text(str(os.getpid()), encoding="utf-8")
        except OSError:
            pass
        self._started_at = time.monotonic()
        threading.Thread(target=self._run, daemon=True).start()
        return True

    def feed(self, pcm: bytes) -> None:
        if self._started and not self._cancelled and not self.done_event.is_set() and pcm:
            self._queue.put(pcm)

    def finish(
        self,
        utterance_id: str,
        *,
        on_final: Callable[[str, str, int], None] | None = None,
    ) -> None:
        if not self._started:
            return
        with self._callback_lock:
            self._utterance_id = utterance_id
            self._on_final = on_final
            text = self.final_text
            ms = self.since_finish_ms
        self._queue.put(None)
        if text and not self._cancelled:
            self._fire_callback(utterance_id, text, ms)

    def cancel(self) -> None:
        self._cancelled = True
        if self._started:
            self._queue.put(None)
            proc = self._proc
            if proc is not None and proc.poll() is None:
                try:
                    proc.terminate()
                except OSError:
                    pass

    def _fire_callback(self, utterance_id: str, text: str, since_finish_ms: int) -> None:
        with self._callback_lock:
            if self._callback_fired or not utterance_id or not text or self._on_final is None:
                return
            self._callback_fired = True
            cb = self._on_final
        cb(utterance_id, text, since_finish_ms)

    def _run(self) -> None:
        previous_input = None
        proc = None
        try:
            binary = ensure_stream_binary()
            if self._cancelled:
                return
            command = [str(binary), "--hotkey", self.hotkey, "--min-idle", str(self.min_idle_s)]
            if not self.idle_abort:
                command.append("--no-idle-abort")
            proc = subprocess.Popen(
                command,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                bufsize=0,
            )
            self._proc = proc
            assert proc.stdin is not None and proc.stdout is not None

            def _pump_audio() -> None:
                try:
                    while not self._cancelled:
                        chunk = self._queue.get()
                        if chunk is None:
                            proc.stdin.write(struct.pack("<I", 0))
                            proc.stdin.flush()
                            break
                        proc.stdin.write(struct.pack("<I", len(chunk)) + chunk)
                        proc.stdin.flush()
                except (OSError, BrokenPipeError, ValueError):
                    pass

            pump = threading.Thread(target=_pump_audio, daemon=True)
            pump.start()

            for raw_line in proc.stdout:
                line = raw_line.decode("utf-8", "replace").strip()
                if not line:
                    continue
                try:
                    ev = json.loads(line)
                except json.JSONDecodeError:
                    continue
                etype = ev.get("event")
                if etype == "input_device":
                    previous_input = str(ev["id"])
                elif etype == "ready":
                    self.ready_ms = round((time.monotonic() - self._started_at) * 1000)
                    print(f"[doubao-live] capture_ready_ms={self.ready_ms}", flush=True)
                elif etype == "final":
                    with self._callback_lock:
                        self.final_text = str(ev.get("text") or "").strip()
                        self.since_finish_ms = int(ev.get("since_finish_ms") or 0)
                        self.final_source = str(ev.get("final_source") or "")
                        utt_id = self._utterance_id
                    if ev.get("error"):
                        self.error = str(ev["error"])
                    if not self._cancelled:
                        self._fire_callback(utt_id, self.final_text, self.since_finish_ms)
                elif etype == "error":
                    self.error = str(ev.get("error") or "stream_error")

            proc.wait(timeout=5)
            pump.join(timeout=1)
        except Exception as exc:
            self.error = str(exc)
        finally:
            if proc is not None:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                if proc.returncode < 0 and previous_input is not None:
                    try:
                        subprocess.run([str(binary), "--restore-input", previous_input], timeout=3, check=True)
                    except (OSError, subprocess.SubprocessError) as exc:
                        self.error = self.error or f"audio_restore_failed: {exc}"
            try:
                self.live_marker.unlink(missing_ok=True)
            except OSError:
                pass
            if self._lock_fd is not None:
                try:
                    fcntl.flock(self._lock_fd, fcntl.LOCK_UN)
                finally:
                    os.close(self._lock_fd)
                    self._lock_fd = None
            self.done_event.set()
            with self._callback_lock:
                utt_id = self._utterance_id
                text = self.final_text
                ms = self.since_finish_ms
            if utt_id and text and not self._cancelled:
                self._fire_callback(utt_id, text, ms)
            elif self.error and not self._cancelled:
                print(f"[doubao-live] deferred: {self.error}", flush=True)
