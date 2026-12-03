"""Shared macOS Doubao IME TextEdit + BlackHole replay bridge with file locking."""

from contextlib import contextmanager
import fcntl
import json
import os
from pathlib import Path
import queue
import struct
import subprocess
import sys
import tempfile
import threading
import time
from typing import Callable
import wave


REPO_ROOT = Path(__file__).resolve().parent.parent
DIAG_DIR = REPO_ROOT / "build" / "doubao-diagnostics"
SWIFT_SRC = REPO_ROOT / "scripts" / "doubao_textedit_batch.swift"
SWIFT_BIN = DIAG_DIR / "textedit-batch"
STREAM_SRC = REPO_ROOT / "scripts" / "doubao_stream_feeder.swift"
STREAM_BIN = DIAG_DIR / "doubao-stream"
SWITCH_AUDIO_CANDIDATES = (
    "/opt/homebrew/bin/SwitchAudioSource",
    "/usr/local/bin/SwitchAudioSource",
    "SwitchAudioSource",
)


def find_switch_audio() -> str:
    for candidate in SWITCH_AUDIO_CANDIDATES:
        if Path(candidate).is_file() or candidate == "SwitchAudioSource":
            return candidate
    return "SwitchAudioSource"


def current_audio_device(tool: str, kind: str) -> str:
    return subprocess.check_output([tool, "-t", kind, "-c"], text=True, timeout=5).strip()


def set_audio_device(tool: str, kind: str, name: str) -> None:
    if name:
        subprocess.run([tool, "-t", kind, "-s", name], check=False, timeout=5)


def ensure_batch_binary() -> Path:
    if sys.platform != "darwin":
        raise RuntimeError("Doubao Mac bridge is only supported on macOS.")
    DIAG_DIR.mkdir(parents=True, exist_ok=True)
    if not SWIFT_BIN.exists() or (SWIFT_SRC.is_file() and SWIFT_SRC.stat().st_mtime > SWIFT_BIN.stat().st_mtime):
        subprocess.run(["swiftc", "-O", str(SWIFT_SRC), "-o", str(SWIFT_BIN)], check=True)
    return SWIFT_BIN


def ensure_stream_binary() -> Path:
    if sys.platform != "darwin":
        raise RuntimeError("Doubao Mac bridge is only supported on macOS.")
    DIAG_DIR.mkdir(parents=True, exist_ok=True)
    if not STREAM_BIN.exists() or (STREAM_SRC.is_file() and STREAM_SRC.stat().st_mtime > STREAM_BIN.stat().st_mtime):
        subprocess.run(["swiftc", "-O", str(STREAM_SRC), "-o", str(STREAM_BIN)], check=True)
    return STREAM_BIN


def wav_duration_seconds(wav_path: Path) -> float:
    with wave.open(str(wav_path), "rb") as wf:
        rate = wf.getframerate() or 16000
        return wf.getnframes() / float(rate)


def check_mac_idle(binary: Path, output_device: str) -> dict:
    raw = subprocess.check_output(
        [str(binary), "--check-idle", "--output-device", output_device],
        text=True,
        timeout=5,
    ).strip()
    return json.loads(raw)


DEFAULT_SCRATCH_DOC = Path.home() / ".config" / "LocalDictation" / "doubao-scratch.txt"


def scratch_doc_path(lock_path: Path | None = None) -> Path:
    if lock_path is not None:
        return lock_path.with_name("doubao-scratch.txt")
    return DEFAULT_SCRATCH_DOC


def _focus_existing_window_script(doc_name: str) -> str:
    return f'''tell application "System Events"
if not (exists process "TextEdit") then return "no_process"
tell application process "TextEdit"
set staleCount to 0
repeat with w in windows
set wn to ""
try
set wn to (name of w as text)
end try
if wn is "{doc_name}" then
if (count of sheets of w) > 0 then return "dirty_sheet"
else if wn starts with "doubao-" or wn starts with "LocalDictation-Doubao-" then
set staleCount to staleCount + 1
end if
end repeat
if staleCount > 0 then return "has_stale"
set matchCount to count of (windows whose name is "{doc_name}")
if matchCount = 0 then return "missing"
if matchCount > 1 then return "duplicate"
if visible is false then set visible to true
set w to window "{doc_name}"
try
if (value of attribute "AXMinimized" of w) is true then set value of attribute "AXMinimized" of w to false
end try
set frontmost to true
perform action "AXRaise" of w
set ta to text area 1 of scroll area 1 of w
set value of attribute "AXFocused" of ta to true
set value of attribute "AXValue" of ta to ""
return "ok"
end tell
end tell'''


def close_textedit_doc(doc_name: str = "") -> None:
    """Close stale doubao-* / matching TextEdit windows via AX without blocking AppleEvents."""
    match_clause = (
        f'(wName is "{doc_name}")'
        if doc_name
        else '(wName starts with "doubao-" or wName starts with "LocalDictation-Doubao-")'
    )
    script = f'''tell application "System Events"
if not (exists process "TextEdit") then return
tell process "TextEdit"
repeat 40 times
set targetWin to missing value
repeat with w in windows
set wName to name of w
if {match_clause} then
set targetWin to w
exit repeat
end if
end repeat
if targetWin is missing value then exit repeat
if (count of sheets of targetWin) > 0 then
set sh to sheet 1 of targetWin
if exists button "放弃" of sh then
click button "放弃" of sh
else if exists button "不保存" of sh then
click button "不保存" of sh
else if exists button "删除" of sh then
click button "删除" of sh
else if (name of targetWin is "doubao-scratch.txt") and (exists button "复原" of sh) then
click button "复原" of sh
else if (name of targetWin is "doubao-scratch.txt") and (exists button "Revert" of sh) then
click button "Revert" of sh
else if exists button "Discard Changes" of sh then
click button "Discard Changes" of sh
else if exists button "Delete" of sh then
click button "Delete" of sh
end if
else
try
click (first button of targetWin whose subrole is "AXCloseButton")
end try
delay 0.06
if exists targetWin then
if (count of sheets of targetWin) > 0 then
set sh to sheet 1 of targetWin
if exists button "放弃" of sh then
click button "放弃" of sh
else if exists button "不保存" of sh then
click button "不保存" of sh
else if exists button "删除" of sh then
click button "删除" of sh
else if (name of targetWin is "doubao-scratch.txt") and (exists button "复原" of sh) then
click button "复原" of sh
else if (name of targetWin is "doubao-scratch.txt") and (exists button "Revert" of sh) then
click button "Revert" of sh
else if exists button "Discard Changes" of sh then
click button "Discard Changes" of sh
else if exists button "Delete" of sh then
click button "Delete" of sh
end if
end if
end if
end if
delay 0.04
end repeat
end tell
end tell'''
    try:
        subprocess.run(["osascript", "-e", script], capture_output=True, text=True, timeout=8)
    except Exception:
        pass


def focus_textedit_doc(doc_path: Path) -> None:
    doc_path.parent.mkdir(parents=True, exist_ok=True)
    doc_name = doc_path.name
    fast = subprocess.run(
        ["osascript", "-e", _focus_existing_window_script(doc_name)],
        capture_output=True,
        text=True,
        timeout=5,
    )
    status = fast.stdout.strip() if fast.returncode == 0 else ""
    if status == "ok":
        return

    if status in {"dirty_sheet", "duplicate"}:
        close_textedit_doc(doc_name)
    elif status == "has_stale":
        close_textedit_doc("")

    # TextEdit owns the open file. A concurrent disk write raises an autosave conflict sheet.
    try:
        doc_path.touch(exist_ok=False)
    except FileExistsError:
        pass

    subprocess.run(["open", "-a", "TextEdit", str(doc_path)], check=True, timeout=6)
    last_err = ""
    for _ in range(10):
        res = subprocess.run(
            ["osascript", "-e", _focus_existing_window_script(doc_name)],
            capture_output=True,
            text=True,
            timeout=5,
        )
        if res.returncode == 0 and res.stdout.strip() == "ok":
            return
        last_err = res.stderr.strip() or res.stdout.strip()
        time.sleep(0.2)
    raise RuntimeError(f"Failed to focus TextEdit window '{doc_name}': {last_err}")


def release_scratch_textedit(doc_name: str) -> None:
    """Clear the reusable scratch window and hide TextEdit when no other windows exist."""
    script = f'''tell application "System Events"
if not (exists process "TextEdit") then return
tell process "TextEdit"
if exists window "{doc_name}" then
try
set ta to text area 1 of scroll area 1 of window "{doc_name}"
set value of attribute "AXValue" of ta to ""
end try
end if
set otherCount to 0
repeat with w in windows
try
set wn to (name of w as text)
if wn is not "{doc_name}" and wn is not "" then set otherCount to otherCount + 1
end try
end repeat
if otherCount = 0 then
try
set visible to false
end try
else if exists window "{doc_name}" then
try
set value of attribute "AXMinimized" of window "{doc_name}" to true
end try
end if
end tell
end tell'''
    try:
        subprocess.run(["osascript", "-e", script], capture_output=True, text=True, timeout=4)
    except Exception:
        pass


@contextmanager
def _replay_lock(lock_path: Path, *, wait_seconds: float = 0.0):
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(str(lock_path), os.O_CREAT | os.O_RDWR, 0o644)
    deadline = time.monotonic() + max(0.0, wait_seconds)
    acquired = False
    try:
        while True:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                acquired = True
                break
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    yield False
                    return
                time.sleep(0.15)
        yield True
    finally:
        if acquired:
            fcntl.flock(fd, fcntl.LOCK_UN)
        os.close(fd)


def replay_wav_with_doubao(
    wav_bytes: bytes,
    *,
    utt_id: str = "clip",
    lock_path: Path,
    hotkey: str = "ralt",
    idle_abort: bool = False,
    min_idle_s: float = 0.0,
    wait_lock_seconds: float = 2.0,
) -> tuple[str | None, str]:
    """Replay one WAV clip through Doubao IME in TextEdit under an exclusive lock."""
    try:
        binary = ensure_batch_binary()
    except Exception as exc:
        return None, str(exc)

    switch_tool = find_switch_audio()
    with _replay_lock(lock_path, wait_seconds=wait_lock_seconds) as locked:
        if not locked:
            return None, "doubao_busy"
        prev_out = current_audio_device(switch_tool, "output")
        prev_in = current_audio_device(switch_tool, "input")
        idle_info = check_mac_idle(binary, prev_out)
        if idle_info.get("screen_locked") or not idle_info.get("on_console", True):
            return None, "mac_screen_locked"
        if idle_info.get("output_running"):
            return None, "mac_audio_busy"
        if min_idle_s > 0 and float(idle_info.get("idle_s", 0.0)) < min_idle_s:
            return None, "mac_user_active"

        doc_path = scratch_doc_path(lock_path)
        focused = False
        try:
            with tempfile.TemporaryDirectory(prefix="doubao-one-") as tmp_dir:
                tmp_root = Path(tmp_dir)
                wav_path = tmp_root / f"{utt_id}.wav"
                wav_path.write_bytes(wav_bytes)
                dur = wav_duration_seconds(wav_path)
                manifest_path = tmp_root / "manifest.json"
                manifest_path.write_text(
                    json.dumps([{"id": utt_id, "wav": str(wav_path), "duration_s": round(dur, 2)}]),
                    encoding="utf-8",
                )
                focus_textedit_doc(doc_path)
                focused = True
                cmd = [
                    str(binary),
                    "--manifest",
                    str(manifest_path),
                    "--doc-name",
                    doc_path.name,
                    "--hotkey",
                    hotkey,
                ]
                if idle_abort:
                    cmd.append("--idle-abort")
                proc = subprocess.run(
                    cmd,
                    capture_output=True,
                    text=True,
                    timeout=max(30, int(dur) + 25),
                )
                lines = [ln.strip() for ln in proc.stdout.splitlines() if ln.strip()]
                if not lines:
                    return None, proc.stderr.strip() or f"exit={proc.returncode}"
                res = json.loads(lines[-1])
                teacher_text = str(res.get("text") or "").strip()
                if not teacher_text:
                    return None, str(res.get("error") or "empty")
                return teacher_text, "ok"
        finally:
            set_audio_device(switch_tool, "output", prev_out)
            set_audio_device(switch_tool, "input", prev_in)
            if focused:
                release_scratch_textedit(doc_path.name)


class DoubaoLiveSession:
    """Non-blocking companion that streams live WebSocket PCM chunks into Mac Doubao IME."""

    def __init__(
        self,
        *,
        lock_path: Path,
        hotkey: str = "ralt",
        min_idle_s: float = 3.0,
    ):
        self.lock_path = lock_path
        self.live_marker = lock_path.with_name("doubao-live.active")
        self.hotkey = hotkey
        self.min_idle_s = min_idle_s
        self.done_event = threading.Event()
        self.final_text = ""
        self.since_finish_ms = 0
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
            already_done = self.done_event.is_set()
            text = self.final_text
            ms = self.since_finish_ms
        self._queue.put(None)
        if already_done and text and not self._callback_fired:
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
        doc_path = scratch_doc_path(self.lock_path)
        focused = False
        devices = None
        proc = None
        try:
            binary = ensure_stream_binary()
            if self._cancelled:
                return
            probe = json.loads(subprocess.check_output(
                [str(binary), "--probe", "--min-idle", str(self.min_idle_s)], timeout=3
            ))
            if not probe.get("ready"):
                self.error = probe.get("error", "mac_not_idle")
                return
            devices = (str(probe["output"]), str(probe["input"]))
            focus_textedit_doc(doc_path)
            focused = True
            if self._cancelled:
                return
            proc = subprocess.Popen(
                [
                    str(binary),
                    "--doc-name",
                    doc_path.name,
                    "--hotkey",
                    self.hotkey,
                    "--min-idle",
                    str(self.min_idle_s),
                ],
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
                if etype == "ready":
                    self.ready_ms = round((time.monotonic() - self._started_at) * 1000)
                    print(f"[doubao-live] capture_ready_ms={self.ready_ms}", flush=True)
                elif etype == "final":
                    self.final_text = str(ev.get("text") or "").strip()
                    self.since_finish_ms = int(ev.get("since_finish_ms") or 0)
                    if ev.get("error"):
                        self.error = str(ev["error"])
                elif etype == "error":
                    self.error = str(ev.get("error") or "stream_error")

            proc.wait(timeout=5)
            pump.join(timeout=1)
        except Exception as exc:
            self.error = str(exc)
        finally:
            if proc is not None and devices is not None:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                if proc.returncode < 0:
                    try:
                        subprocess.run([str(binary), "--restore-devices", *devices], timeout=3, check=True)
                    except (OSError, subprocess.SubprocessError) as exc:
                        self.error = self.error or f"audio_restore_failed: {exc}"
            if focused:
                release_scratch_textedit(doc_path.name)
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
