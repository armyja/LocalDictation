"""Windows prototype for push-to-talk, microphone capture and text insertion."""

from collections import deque
from contextlib import suppress
from dataclasses import dataclass, field
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import threading
import tkinter as tk
from tkinter import filedialog, messagebox
from time import monotonic, time_ns
from uuid import uuid4

from . import lexicon, lexicon_transfer
from .core import Dictation, SAMPLE_RATE, Transcript
from .correction_bar import CorrectionSession, build_correction_init, find_post_final_suggestion
from .correction_dialog import CorrectionDialog
from .edit_learning import learn_from_post_voice_edit, touch_matched_hotwords
from .lexicon_editor import LexiconEditor
from .personalization import Personalization
from .selection import Selection, read_selection
from .settings import (SettingsWatcher, initialize_settings, save_boolean_setting,
                       save_dictation_mode, save_hotkey, save_recording_indicator_opacity, save_snippets,
                       save_toggle_silence)
from .finalize import finalize_text
from .stability import StablePreview
from .tail import (AudioPreRoll, BYTES_PER_MS, CAPTURE_BLOCK_MS, SilenceAutoStopGate,
                   SpeechActivityGate, TailGate)
from .tray import TrayIcon
from .tray_visual import tray_is_listening
from .typing_delta import typing_delta
from .win32 import (NativeEditGuard, UIPIBlocked, current_integrity_level, cursor_pos,
                    focused_target, foreground_process_id, foreground_process_name,
                    install_hotkey, root_window, send_typing_delta, window_integrity_level)
from .recording_indicator import RecordingIndicator
from .windows_privileges import ElevationLaunchError, restart_as_admin


@dataclass
class _EditWatch:
    target: tuple
    guard: NativeEditGuard
    text: str
    expires: float
    raw_text: str = ""
    utterance_id: str = ""
    verified: bool = False
    check_at: float | None = None


@dataclass
class _CaptureTurn:
    stop: threading.Event = field(default_factory=threading.Event)
    cut: threading.Event = field(default_factory=threading.Event)
    dropped: threading.Event = field(default_factory=threading.Event)
    chunks: queue.Queue = field(default_factory=lambda: queue.Queue(maxsize=128))
    recorded_bytes: int = 0
    released_bytes: int | None = None
    toggle: bool = False


@dataclass
class _Press:
    mode: str
    target: tuple
    turn: _CaptureTurn


class _Microphone:
    """Keep one input stream across adjacent presses and route each PCM block once."""

    def __init__(self):
        self._lock = threading.Lock()
        self._turn = None
        self._stream = None
        self._pre_roll = AudioPreRoll()

    def route(self, turn):
        with self._lock:
            if self._turn is not None:
                if not self._turn.stop.is_set():
                    return False
                self._turn.cut.set()
            self._turn = turn
            for pcm in self._pre_roll.take():
                try:
                    turn.chunks.put_nowait(pcm)
                except queue.Full:
                    turn.dropped.set()
                    break
            return True

    def release(self, turn):
        with self._lock:
            turn.released_bytes = turn.recorded_bytes
            turn.stop.set()

    def detach(self, turn):
        with self._lock:
            if self._turn is turn:
                self._turn = None
            turn.cut.set()

    def _capture(self, data, _frames, _time, status):
        with self._lock:
            turn = self._turn
            if turn is None:
                if status.input_overflow:
                    self._pre_roll.clear()
                self._pre_roll.append(data)
                return
            if status.input_overflow:
                turn.dropped.set()
            try:
                turn.chunks.put_nowait(bytes(data))
                turn.recorded_bytes += len(data)
            except queue.Full:
                turn.dropped.set()

    def open(self):
        if self._stream is None:
            import sounddevice as sd

            stream = sd.RawInputStream(samplerate=SAMPLE_RATE, channels=1, dtype="int16",
                                       blocksize=SAMPLE_RATE * CAPTURE_BLOCK_MS // 1000,
                                       callback=self._capture)
            try:
                stream.__enter__()
            except BaseException:
                stream.close()
                raise
            self._stream = stream

    def close(self):
        if self._stream is not None:
            stream, self._stream = self._stream, None
            stream.__exit__(None, None, None)
        with self._lock:
            self._pre_roll.clear()


def _listen(engine, hotwords, stop: threading.Event, publish, gate=None, clock=monotonic,
            *, microphone=None, turn=None, auto_stop_ms=0):
    import sounddevice as sd

    gate = gate if gate is not None else TailGate()
    owns_microphone = microphone is None
    if owns_microphone:
        microphone = _Microphone()
        turn = _CaptureTurn(stop=stop)
        microphone.route(turn)

    try:
        session = Dictation(engine.open(hotwords))
        activity = SpeechActivityGate()
        auto_stop = SilenceAutoStopGate(auto_stop_ms) if auto_stop_ms else None
        captured = 0
        released = False
        auto_stopped = False

        def decode(pcm: bytes) -> None:
            if update := session.feed(pcm):
                if activity.active:
                    publish(update)

        microphone.open()
        try:
            while not turn.dropped.is_set() and not turn.cut.is_set():
                try:
                    pcm = turn.chunks.get(timeout=0.01 if released else 0.05)
                except queue.Empty:
                    pcm = None
                now = clock()
                if pcm is not None:
                    gate.observe(pcm)
                    captured += len(pcm)
                if stop.is_set() and not released:
                    released = True
                    held_bytes = captured if turn.released_bytes is None else turn.released_bytes
                    tail_kind = gate.released(
                        held_bytes / BYTES_PER_MS, now, force_drain=auto_stopped
                    )
                    if tail_kind == "short" and not turn.cut.is_set():
                        publish(("note", "松手太快，正在补录尾音"))
                if released and not turn.cut.is_set() and not gate.keep(pcm, now):
                    break
                if pcm is not None:
                    for block in activity.feed(pcm):
                        decode(block)
                    if (auto_stop is not None and not released and not stop.is_set()
                            and auto_stop.observe(pcm, now, activity.active)):
                        auto_stopped = True
                        microphone.release(turn)
                        publish(("note", "检测到设定时长的静音，正在定稿"))
        finally:
            microphone.detach(turn)
            if owns_microphone:
                microphone.close()

        if turn.dropped.is_set():
            raise RuntimeError("Audio was dropped. Try again with fewer CPU-intensive apps.")
        while not turn.chunks.empty():
            pcm = turn.chunks.get_nowait()
            captured += len(pcm)
            gate.observe(pcm)
            for block in activity.feed(pcm):
                decode(block)
        publish(session.finish() if activity.active else Transcript("", final=True))
    except (OSError, ValueError, RuntimeError, sd.PortAudioError) as error:
        microphone.detach(turn)
        publish(error)


def run(engine, personalization, build_engine, overrides, *, first_run=False, disambiguator=None):
    rolling_context = deque(maxlen=5)

    def finalize_formatted(raw_text, *, final=False):
        scene_hint = ("代码/终端" if "code" in (foreground_process_name() or "").lower() else "") if final else ""
        formatted, _ = finalize_text(
            personalization,
            raw_text,
            final=final,
            disambiguator=disambiguator,
            rolling_context=tuple(rolling_context),
            scene_hint=scene_hint,
        )
        if final:
            if formatted and formatted.strip():
                rolling_context.append(formatted.strip())
        return formatted
    root = tk.Tk()
    root.withdraw()
    status = tk.StringVar()
    recording_indicator = RecordingIndicator(
        root, enabled=personalization.recording_indicator,
        opacity=personalization.recording_indicator_opacity,
    )

    events: queue.SimpleQueue = queue.SimpleQueue()
    reload_results: queue.SimpleQueue = queue.SimpleQueue()
    watcher = SettingsWatcher(personalization.path, personalization.lexicon_path)
    microphone = _Microphone()
    held = {}
    pending = deque()
    active_turn = None
    worker = None
    target = None
    guard = None
    typed = None
    last_raw_text = ""
    last_prune_ns = 0
    interrupted = False
    learning = False
    loading = False
    next_check = 0.0
    mode = None
    last_dictation = None
    retry_original = None
    edit_watch = None
    pending_correction = None
    pending_until = 0.0
    poll_timer = None
    privilege_check_at = 0.0
    notified_elevated_pids = set()
    preview = StablePreview()
    root.update_idletasks()
    own_window = root_window(root.winfo_id())
    tray = None
    process_integrity = current_integrity_level()
    elevated = process_integrity is not None and process_integrity >= 0x3000
    unhook = None
    binding = None
    settings_process = None
    correction_process = None
    correction_session = None
    detecting_hotkey = False
    detecting_hotkey_target = "dictation"
    gui_dir = (Path(sys.executable).resolve().parent if getattr(sys, "frozen", False)
               else Path(__file__).resolve().parents[1] / "gui")
    settings_exe = gui_dir / "LocalDictationSettings.exe"
    has_gui = settings_exe.is_file()
    has_trigger_settings = overrides[0] is None and has_gui
    active_engine_key = personalization.hotword_score if personalization.uses_hotwords else None

    def ready():
        if personalization.dictation_mode == "toggle":
            status.set(f"待命 · 按 {binding[0].upper()} 开始/停止")
        else:
            status.set(f"待命 · 按住 {binding[0].upper()} 说话")

    def sync_recording_indicator(*_):
        recording_indicator.set_opacity(personalization.recording_indicator_opacity)
        recording_indicator.set_enabled(personalization.recording_indicator)
        recording_indicator.set_recording(tray_is_listening(status.get()))

    def publish(event):
        if event == "learndown":
            events.put(("learn", focused_target()))
        elif event in ("down", "snippetdown", "retrydown"):
            if learning:
                return
            requested_mode = event.removesuffix("down")
            toggle = requested_mode == "" and personalization.dictation_mode == "toggle"
            if toggle and (turn := held.get("")) is not None and turn.toggle:
                held.pop("", None)
                microphone.release(turn)
                events.put(("note", "录音已停止，正在定稿"))
                return
            focus = focused_target()
            if focus is None or focus[0] == own_window:
                events.put(("note", "先将光标放进要输入的窗口"))
                return
            turn = _CaptureTurn(toggle=toggle)
            if not microphone.route(turn):
                events.put(("note", "请先松开当前听写键"))
                return
            held[requested_mode] = turn
            events.put(_Press(requested_mode, focus, turn))
        elif event in ("up", "snippetup", "retryup"):
            key = event.removesuffix("up")
            if held.get(key) is not None and held[key].toggle:
                return
            turn = held.pop(key, None)
            if turn is not None:
                microphone.release(turn)
        else:
            events.put(event)

    def capture_side(key):
        nonlocal detecting_hotkey
        if (detecting_hotkey and settings_process is not None
                and foreground_process_id() == settings_process.pid):
            detecting_hotkey = False
            events.put(("settings-side", key, detecting_hotkey_target))
            return True
        return False

    def capture_key(key):
        nonlocal detecting_hotkey
        if (detecting_hotkey and settings_process is not None
                and foreground_process_id() == settings_process.pid):
            detecting_hotkey = False
            events.put(("settings-key", key, detecting_hotkey_target))
            return True
        return False

    def capture_correction(vk):
        if correction_process is None or correction_session is None or correction_session.activated:
            return False
        if focused_target() != correction_session.selection.target:
            return False
        if 0x31 <= vk <= 0x35:
            events.put(("correction-digit", vk - 0x30))
            return True
        if 0x61 <= vk <= 0x65:
            events.put(("correction-digit", vk - 0x60))
            return True
        if vk == 0x1B:  # VK_ESCAPE
            events.put(("correction-escape",))
            return True
        if vk not in (0x10, 0x11, 0x12, 0x5B, 0x5C, 0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5):
            events.put(("correction-escape",))
        return False

    def bind_hotkeys(keys):
        primary, correct, snippet = keys
        extra = {name: key for name, key in (("learn", correct), ("snippet", snippet)) if key}
        if has_trigger_settings:
            return install_hotkey(primary, publish, extra, capture_side=capture_side,
                                  capture_key=capture_key, capture_correction=capture_correction)
        return install_hotkey(primary, publish, extra, capture_correction=capture_correction)

    def apply_settings(settings, recognizer):
        nonlocal unhook, binding, personalization, engine, active_engine_key
        primary, correct, snippet = (override if override is not None else value for override, value in zip(
            overrides, (settings.hotkey, settings.correct_hotkey, settings.snippet_hotkey), strict=True))
        requested = (primary, correct, snippet)
        if requested != binding:
            replacement = bind_hotkeys(requested)
            if unhook:
                unhook()
            unhook, binding = replacement, requested
        personalization, engine = settings, recognizer
        active_engine_key = engine_key(settings)

    def engine_key(settings):
        return settings.hotword_score if settings.uses_hotwords else None

    def maybe_prune_stale_hotwords(profile):
        nonlocal last_prune_ns
        now_ns = time_ns()
        if now_ns - last_prune_ns < 6 * 3600 * 1_000_000_000:
            return
        last_prune_ns = now_ns
        try:
            pruned = lexicon.prune_stale_auto_hotwords(profile.lexicon_path, ttl_days=30, now_ns=now_ns)
            demoted = lexicon.demote_stale_rules(profile.lexicon_path, ttl_days=180, now_ns=now_ns)
            if pruned or demoted:
                profile._load_lexicon()
        except OSError:
            pass

    def check_settings():
        nonlocal loading, next_check
        if worker is not None or learning or settings_process is not None or monotonic() < next_check:
            return
        next_check = monotonic() + 0.4
        maybe_prune_stale_hotwords(personalization)
        try:
            if loading:
                if reload_results.empty():
                    return
                loading = False
                updated, result = reload_results.get_nowait()
                if isinstance(result, Exception):
                    raise result
                if watcher.signature() == watcher.previous:
                    apply_settings(updated, result)
                    status.set(f"配置已生效 · {binding[0].upper()}")
            if not watcher.changed():
                return
            if not watcher.path.is_file():
                raise ValueError("配置文件暂不可读")
            updated = Personalization(watcher.path)
            if engine_key(updated) == active_engine_key:
                apply_settings(updated, engine)
                status.set(f"配置已生效 · {binding[0].upper()}")
                return

            def prepare(profile):
                try:
                    reload_results.put((profile, build_engine(profile)))
                except (ImportError, OSError, RuntimeError, ValueError) as error:
                    reload_results.put((profile, error))

            loading = True
            status.set("正在重载热词设置")
            threading.Thread(target=prepare, args=(updated,), daemon=True).start()
        except (ImportError, OSError, RuntimeError, ValueError) as error:
            status.set(f"仍使用上次配置 · {error}")

    def still_focused():
        return target == focused_target()

    def cancel(message):
        nonlocal interrupted
        interrupted = True
        if active_turn is not None:
            for key, turn in tuple(held.items()):
                if turn is active_turn:
                    held.pop(key, None)
            microphone.detach(active_turn)
        status.set(message)

    def show_correction(selection, *, post_final=None, candidates_override=None,
                        title_prefix="", hide_expand=False, auto_dismiss_ms=0):
        nonlocal learning, correction_process, correction_session

        def apply_native_selection(captured, wrong, right):
            guard = captured.native_guard
            if guard is None:
                raise RuntimeError("当前应用不支持安全的直接替换；请在可靠的原生输入框中选中文字")
            guard.replace_selection(wrong, right)

        if has_gui:
            native_guard = selection.native_guard
            session = CorrectionSession(
                selection=selection,
                personalization=personalization,
                apply_native=apply_native_selection,
                apply_sendinput=send_typing_delta,
                is_target_focused=lambda: (
                    selection.target is not None and focused_target() == selection.target
                ),
                is_dialog_focused=lambda: (
                    correction_process is not None and foreground_process_id() == correction_process.pid
                ),
                post_final=post_final,
                apply_native_tail=(native_guard.replace_last if native_guard is not None else None),
            )
            try:
                process = subprocess.Popen(
                    [str(settings_exe), "--correction"],
                    stdin=subprocess.PIPE,
                    stdout=subprocess.PIPE,
                    text=True,
                    encoding="utf-8",
                    creationflags=subprocess.CREATE_NO_WINDOW,
                )
            except OSError as error:
                if post_final is None:
                    learning = False
                status.set(str(error))
                return
            correction_process = process
            correction_session = session
            try:
                initial = build_correction_init(
                    selection,
                    personalization,
                    candidates_override=candidates_override,
                    title_prefix=title_prefix,
                    hide_expand=hide_expand,
                    auto_dismiss_ms=auto_dismiss_ms,
                )
                process.stdin.write(json.dumps(initial, ensure_ascii=False) + "\n")
                process.stdin.flush()
            except (OSError, ValueError) as error:
                process.terminate()
                correction_process = None
                correction_session = None
                if post_final is None:
                    learning = False
                status.set(f"无法打开纠错窗口：{error}")
                return

            def read_correction():
                with process.stdout:
                    for line in process.stdout:
                        try:
                            events.put(("correction-request", json.loads(line)))
                        except ValueError:
                            continue
                events.put(("correction-closed", process.wait()))

            threading.Thread(target=read_correction, daemon=True).start()
            return

        if post_final is not None:
            return

        def apply_selection(captured, wrong, right):
            if foreground_process_id() != os.getpid():
                raise RuntimeError("焦点已离开纠错窗口，已取消替换")
            apply_native_selection(captured, wrong, right)

        try:
            result = CorrectionDialog(root, selection, personalization, apply_selection).result
            if isinstance(result, dict) and result.get("applied"):
                if result.get("remembered"):
                    status.set("本次已改正，并记入个人词库")
                else:
                    status.set("本次已改正；没有写入个人词库")
            elif isinstance(result, dict) and result.get("remembered"):
                status.set("已记入个人词库；未修改原文")
            else:
                ready()
        finally:
            learning = False

    def capture_selection(focus, clipboard_owner):
        try:
            selected = read_selection(focus, clipboard_owner)
        except (OSError, RuntimeError, ValueError):
            selected = Selection()
        events.put(selected)

    def open_settings_window(page="keys"):
        nonlocal settings_process
        if settings_process is not None:
            try:
                settings_process.stdin.write(json.dumps(
                    {"action": "navigate", "page": page}, ensure_ascii=False
                ) + "\n")
                settings_process.stdin.flush()
            except OSError:
                pass
            return
        if worker is not None or learning or loading:
            return
        if correction_process is not None:
            if correction_session is not None and correction_session.post_final is not None:
                send_correction({"action": "close", "close": True})
            else:
                return
        try:
            editor = LexiconEditor(personalization.path)
            process = subprocess.Popen([str(settings_exe), "--settings"],
                                       stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, text=True, encoding="utf-8",
                                       creationflags=subprocess.CREATE_NO_WINDOW)
        except OSError as error:
            status.set(str(error))
            return
        settings_process = process

        try:
            initial = {
                "selected": binding[0],
                "page": page,
                "recording_indicator": personalization.recording_indicator,
                "recording_indicator_opacity": round(personalization.recording_indicator_opacity * 100),
                "dictation_mode": personalization.dictation_mode,
                "toggle_silence_auto_stop": personalization.toggle_silence_auto_stop,
                "toggle_silence_ms": personalization.toggle_silence_ms,
                "snippet_hotkey": personalization.snippet_hotkey,
                "join_spaced_uppercase": personalization.join_spaced_uppercase,
                "snippets": personalization.data.get("snippets", {}),
                "groups": editor.groups(),
                "candidate": ({"wrong": pending_correction[0], "right": pending_correction[1]}
                              if pending_correction else None),
            }
            process.stdin.write(json.dumps(initial, ensure_ascii=False) + "\n")
            process.stdin.flush()
        except (OSError, ValueError) as error:
            process.terminate()
            settings_process = None
            status.set(f"无法打开设置：{error}")
            return

        def read_requests():
            with process.stdout:
                for line in process.stdout:
                    try:
                        events.put(("settings-request", json.loads(line)))
                    except ValueError:
                        continue
            events.put(("settings-closed", process.wait()))

        threading.Thread(target=read_requests, daemon=True).start()

    def transfer_dictionary(undo):
        nonlocal learning, pending_correction
        learning = True
        try:
            if undo:
                restored = lexicon_transfer.undo_import(personalization.lexicon_path)
                result = "已撤销导入" if restored else "没有可以撤销的导入"
            else:
                filename = filedialog.askopenfilename(
                    parent=root, title="导入个人词库", filetypes=[("个人词库 JSON", "*.json")]
                )
                if not filename:
                    return
                with Path(filename).open("rb") as bundle:
                    entries, rules = lexicon_transfer.import_file(
                        personalization.lexicon_path, bundle.read(lexicon_transfer.MAX_BYTES + 1)
                    )
                result = f"已合并 {entries} 个词条、{rules} 条纠错规则"
            pending_correction = None
            return result
        except (OSError, ValueError) as error:
            return str(error)
        finally:
            learning = False

    def tray_command():
        command = tray.menu(status.get(), elevated=elevated)
        if command == 1:
            open_settings_window()
        elif command == 2 and not elevated:
            try:
                restart_as_admin(extra_args=("--settings", str(personalization.path)))
            except ElevationLaunchError as error:
                status.set("已取消管理员重启" if error.cancelled else str(error))
            else:
                root.quit()
        elif command == 3:
            root.quit()

    def handle_settings_request(request):
        nonlocal pending_correction, unhook, binding, detecting_hotkey, detecting_hotkey_target
        action = request.get("action")
        if action == "dictionary":
            try:
                result = LexiconEditor(personalization.path).request(request["request"])
                return {"dictionary": result}
            except (OSError, KeyError, TypeError, ValueError) as error:
                return {"error": str(error)}
        if action == "save_hotkey":
            key = request.get("key")
            if key not in {"MOUSE4", "MOUSE5", "right ctrl", *(f"F{i}" for i in range(1, 13))}:
                return {"error": "支持鼠标侧键 MOUSE4/MOUSE5、F1–F12 和 right ctrl。"}
            if key != binding[0]:
                replacement = None
                try:
                    replacement = bind_hotkeys((key, *binding[1:]))
                    save_hotkey(personalization.path, key)
                except (OSError, ValueError) as error:
                    if replacement is not None:
                        replacement()
                    return {"error": str(error), "selected": binding[0]}
                try:
                    if unhook is not None:
                        unhook()
                    unhook, binding = replacement, (key, *binding[1:])
                except (OSError, ValueError) as error:
                    replacement()
                    return {"error": str(error), "selected": binding[0]}
            return {"selected": key, "message": "听写键已保存"}
        if action == "save_snippet_hotkey":
            key = request.get("key", "")
            if key and key not in {"MOUSE4", "MOUSE5", "right ctrl", *(f"F{i}" for i in range(1, 13))}:
                return {"error": "模板快捷键支持鼠标侧键 MOUSE4/MOUSE5、F1–F12 和 right ctrl。",
                        "snippet_hotkey": personalization.snippet_hotkey}
            if key and key in binding[:2]:
                return {"error": "模板快捷键不能与听写键或纠错键相同。",
                        "snippet_hotkey": personalization.snippet_hotkey}
            try:
                replacement = bind_hotkeys((binding[0], binding[1], key))
                save_hotkey(personalization.path, key, field="snippet_hotkey")
                if unhook is not None:
                    unhook()
                unhook, binding = replacement, (binding[0], binding[1], key)
                updated = Personalization(personalization.path)
                apply_settings(updated, engine)
                watcher.previous = watcher.signature()
                return {"snippet_hotkey": key, "message": "模板快捷键已保存并生效" if key else "模板快捷键已关闭"}
            except (OSError, ValueError) as error:
                return {"error": str(error), "snippet_hotkey": personalization.snippet_hotkey}
        if action == "save_option":
            key = request.get("key")
            enabled = request.get("enabled")
            if key not in {"join_spaced_uppercase", "recording_indicator"} or not isinstance(enabled, bool):
                return {"error": "无效的设置选项"}
            try:
                save_boolean_setting(personalization.path, key, enabled)
                updated = Personalization(personalization.path)
                apply_settings(updated, engine)
                watcher.previous = watcher.signature()
                sync_recording_indicator()
                if key == "recording_indicator":
                    return {"recording_indicator": updated.recording_indicator,
                            "message": "鼠标录音提示已保存并生效"}
                return {"join_spaced_uppercase": updated.join_spaced_uppercase,
                        "message": "字母合并选项已保存并生效"}
            except (OSError, ValueError) as error:
                if key == "recording_indicator":
                    return {"error": str(error), "recording_indicator": personalization.recording_indicator}
                return {"error": str(error), "join_spaced_uppercase": personalization.join_spaced_uppercase}
        if action == "save_indicator_opacity":
            percent = request.get("opacity")
            if type(percent) is not int or not 30 <= percent <= 100:
                return {"error": "录音提示图标不透明度必须在 30% 到 100% 之间",
                        "recording_indicator_opacity": round(personalization.recording_indicator_opacity * 100)}
            try:
                save_recording_indicator_opacity(personalization.path, percent / 100)
                updated = Personalization(personalization.path)
                apply_settings(updated, engine)
                watcher.previous = watcher.signature()
                sync_recording_indicator()
                return {"recording_indicator_opacity": round(updated.recording_indicator_opacity * 100),
                        "message": "录音提示图标不透明度已保存并生效"}
            except (OSError, ValueError) as error:
                return {"error": str(error),
                        "recording_indicator_opacity": round(personalization.recording_indicator_opacity * 100)}
        if action == "save_dictation_mode":
            value = request.get("mode")
            if value not in {"hold", "toggle"}:
                return {"error": "请选择按住说话或按一下开始/停止。",
                        "dictation_mode": personalization.dictation_mode}
            try:
                save_dictation_mode(personalization.path, value)
                updated = Personalization(personalization.path)
                apply_settings(updated, engine)
                watcher.previous = watcher.signature()
                if worker is None:
                    ready()
                return {"dictation_mode": updated.dictation_mode, "message": "听写模式已保存并生效"}
            except (OSError, ValueError) as error:
                return {"error": str(error), "dictation_mode": personalization.dictation_mode}
        if action == "save_toggle_silence":
            enabled = request.get("enabled")
            silence_ms = request.get("silence_ms")
            try:
                save_toggle_silence(personalization.path, enabled, silence_ms)
                updated = Personalization(personalization.path)
                apply_settings(updated, engine)
                watcher.previous = watcher.signature()
                return {
                    "toggle_silence_auto_stop": updated.toggle_silence_auto_stop,
                    "toggle_silence_ms": updated.toggle_silence_ms,
                    "message": "静音自动结束设置已保存并生效",
                }
            except (OSError, ValueError) as error:
                return {
                    "error": str(error),
                    "toggle_silence_auto_stop": personalization.toggle_silence_auto_stop,
                    "toggle_silence_ms": personalization.toggle_silence_ms,
                }
        if action == "save_snippet":
            trigger = request.get("trigger", "").strip()
            text = request.get("text", "")
            if not trigger:
                return {"error": "请填写语音模板口令。", "snippets": personalization.data.get("snippets", {})}
            snippets = dict(personalization.data.get("snippets", {}))
            if text:
                snippets[trigger] = text
            else:
                snippets.pop(trigger, None)
            try:
                save_snippets(personalization.path, snippets)
                updated = Personalization(personalization.path)
                apply_settings(updated, engine)
                watcher.previous = watcher.signature()
                return {"snippets": personalization.data.get("snippets", {}),
                        "message": "语音模板已保存并生效" if text else "语音模板已删除"}
            except (OSError, ValueError) as error:
                return {"error": str(error), "snippets": personalization.data.get("snippets", {})}
        if action == "detect_hotkey":
            detecting_hotkey = bool(request.get("enabled"))
            detecting_hotkey_target = request.get("target", "dictation")
            if detecting_hotkey_target not in {"dictation", "snippet"}:
                detecting_hotkey_target = "dictation"
            message = "请按支持的按键或鼠标侧键" if detecting_hotkey else "已取消按键识别"
            return {"detecting_hotkey": detecting_hotkey, "detecting_target": detecting_hotkey_target,
                    "message": message}
        if action == "open_folder":
            try:
                personalization.path.parent.mkdir(parents=True, exist_ok=True)
                os.startfile(str(personalization.path.parent))
                return {"message": "已打开数据文件夹"}
            except OSError as error:
                return {"error": str(error)}
        if action == "open_config":
            try:
                initialize_settings(personalization.path)
                subprocess.Popen(["notepad.exe", str(personalization.path)])
                return {"message": "已打开 TOML 配置"}
            except OSError as error:
                return {"error": str(error)}
        if action in {"import_lexicon", "undo_import"}:
            return {"message": transfer_dictionary(undo=action == "undo_import")}
        if action == "candidate_refresh":
            candidate = ({"wrong": pending_correction[0], "right": pending_correction[1]}
                         if pending_correction else None)
            return {"action": "candidate", "candidate": candidate}
        if action == "candidate_ignore":
            pending_correction = None
            return {"action": "candidate", "candidate": None, "message": "已忽略"}
        if action == "candidate_learn":
            if pending_correction is None or not personalization.learning_enabled:
                return {"action": "candidate", "candidate": None,
                        "error": "没有待确认建议，或本地学习已暂停。"}
            wrong, right = pending_correction
            try:
                personalization.remember(
                    wrong, right, source="manual", original_text=wrong, revised_text=right
                )
            except (OSError, ValueError) as error:
                return {"action": "candidate", "candidate": {"wrong": wrong, "right": right},
                        "error": str(error)}
            pending_correction = None
            return {"action": "candidate", "candidate": None, "message": "已加入个人词库"}
        return {"error": "无法识别的设置操作"}

    def type_text(text):
        nonlocal typed
        backspaces, suffix, normalized = typing_delta(typed or "", text)
        if not still_focused() or (guard and not guard.matches(typed)):
            raise RuntimeError("输入位置或文字已变化，已停止上屏")
        if backspaces or suffix:
            send_typing_delta(backspaces, suffix, still_focused)
            typed = normalized

    def observe_edit(now, focus):
        nonlocal edit_watch, pending_correction, pending_until
        if pending_correction is not None and (not personalization.learning_enabled or now >= pending_until):
            pending_correction = None
            if status.get().startswith(("发现改字候选", "已记入候选：", "已自动学会：", "已自动撤销：")):
                ready()
        if edit_watch is None:
            return
        if (not personalization.learning_enabled or focus != edit_watch.target or
                now >= edit_watch.expires):
            edit_watch = None
            return
        try:
            if not edit_watch.verified:
                edit_watch.verified = edit_watch.guard.matches(edit_watch.text)
            if edit_watch.check_at is None or now < edit_watch.check_at:
                return
            edit_watch.check_at = None
            revised = edit_watch.guard.revised_text()
            if revised is None:
                edit_watch = None
                return
            original_text = edit_watch.text
            raw_text = edit_watch.raw_text or original_text
            utterance_id = edit_watch.utterance_id
            try:
                outcome = learn_from_post_voice_edit(
                    personalization,
                    raw_text=raw_text,
                    final_text=original_text,
                    edited_text=revised,
                    utterance_id=utterance_id,
                    app_id=foreground_process_name(),
                    source="windows-edit-watch",
                )
            except (OSError, ValueError):
                outcome = {"undone": None, "learned": None, "promoted": None}
            if outcome["undone"] is not None:
                undone = outcome["undone"]
                pending_correction = None
                edit_watch = None
                status.set(f"已自动撤销：{undone['original']} → {undone['replacement']}")
            elif outcome["promoted"] is not None:
                promoted = outcome["promoted"]
                pending_correction = None
                edit_watch = None
                status.set(f"已自动学会：{promoted['original']} → {promoted['replacement']}")
            elif outcome["learned"] is not None:
                learned = outcome["learned"]
                pending_correction = (learned["alias"], learned["term"])
                pending_until = now + 60
                edit_watch = None
                status.set(f"已记入候选：{learned['alias']} → {learned['term']}")
        except RuntimeError:
            edit_watch = None

    def discard_pending():
        while pending:
            microphone.detach(pending.popleft().turn)

    def start_pending():
        nonlocal active_turn, worker, target, guard, typed, interrupted, mode, preview
        nonlocal last_dictation, retry_original, edit_watch, pending_correction
        while pending and worker is None:
            request = pending.popleft()
            turn = request.turn
            if learning or request.target != focused_target():
                for key, held_turn in tuple(held.items()):
                    if held_turn is turn:
                        held.pop(key, None)
                microphone.detach(turn)
                status.set("输入位置已变化，已取消待处理听写")
                continue
            edit_watch = None
            pending_correction = None
            if correction_process is not None and correction_session is not None and correction_session.post_final is not None:
                send_correction({"action": "close", "close": True})
            mode, target = request.mode, request.target
            if mode == "snippet" and not personalization.snippets:
                for key, held_turn in tuple(held.items()):
                    if held_turn is turn:
                        held.pop(key, None)
                microphone.detach(turn)
                status.set("请先在本地设置中添加语音模板")
                continue
            try:
                retry_original = None
                if mode == "retry":
                    if last_dictation is None or last_dictation[0] != target:
                        raise RuntimeError("当前输入框没有可重说的上一段")
                    _, guard, retry_original = last_dictation
                    if not guard.matches(retry_original):
                        last_dictation = None
                        raise RuntimeError("上次文字或光标已变化，已取消重说")
                else:
                    last_dictation = None
                    guard = NativeEditGuard.open(target[1])
                context = guard.nearby_text() if guard else ""
                hotwords = (
                    personalization.session_terms_for_app(context, foreground_process_name())
                    if mode != "snippet" else ()
                )
            except (OSError, RuntimeError, ValueError) as error:
                for key, held_turn in tuple(held.items()):
                    if held_turn is turn:
                        held.pop(key, None)
                microphone.detach(turn)
                status.set(str(error))
                continue
            typed = None
            last_raw_text = ""
            preview = StablePreview()
            interrupted = False
            active_turn = turn
            status.set({"snippet": "正在听取模板口令", "retry": "正在重说 · 松手确认"}.get(mode, "正在听写"))
            gate = TailGate(personalization.short_hold_ms, personalization.tail_grace_ms)
            auto_stop_ms = (
                personalization.toggle_silence_ms
                if turn.toggle and personalization.toggle_silence_auto_stop else 0
            )
            worker = threading.Thread(
                target=_listen, args=(engine, hotwords, turn.stop, events.put, gate),
                kwargs={"microphone": microphone, "turn": turn, "auto_stop_ms": auto_stop_ms}, daemon=True,
            )
            worker.start()

    def send_correction(payload):
        if correction_process is not None:
            try:
                correction_process.stdin.write(json.dumps(payload, ensure_ascii=False) + "\n")
                correction_process.stdin.flush()
            except OSError:
                pass

    def poll():
        nonlocal active_turn, worker, typed, learning, settings_process, detecting_hotkey
        nonlocal correction_process, correction_session
        nonlocal last_dictation, retry_original, edit_watch, pending_correction, poll_timer
        nonlocal privilege_check_at
        focus = focused_target() if worker is not None or last_dictation is not None or edit_watch else None
        now = monotonic()
        if (not elevated and worker is None and not learning and settings_process is None
                and correction_process is None and now >= privilege_check_at):
            privilege_check_at = now + 1.0
            active = focused_target()
            level = (window_integrity_level(active[0]) if active is not None
                     and active[0] != own_window else None)
            if level is not None and 0x3000 <= level < 0x4000:
                if status.get() != "管理员窗口 · 托盘菜单可切换管理员模式":
                    status.set("管理员窗口 · 托盘菜单可切换管理员模式")
                pid = foreground_process_id()
                if pid not in notified_elevated_pids:
                    notified_elevated_pids.add(pid)
                    if tray is not None:
                        tray.notify(
                            "检测到管理员窗口",
                            "普通模式无法向此窗口输入。右击 LocalDictation 托盘图标，选择“以管理员身份重新启动”。",
                        )
            elif status.get().startswith("管理员窗口 ·"):
                ready()
        if worker is not None and not interrupted and not still_focused():
            cancel("输入焦点已变化，已停止上屏")
        if (correction_process is not None and correction_session is not None
                and not correction_session.activated
                and correction_session.selection.target is not None
                and focused_target() != correction_session.selection.target):
            send_correction({"action": "close", "close": True})
        if last_dictation is not None and last_dictation[0] != focus:
            last_dictation = None
        observe_edit(now, focus)
        latest = None
        while not events.empty():
            event = events.get_nowait()
            if event == "traymenu":
                last_dictation = None
                edit_watch = None
                discard_pending()
                tray_command()
                continue
            if isinstance(event, tuple) and event[0] == "correction-digit":
                send_correction({"action": "select_digit", "digit": event[1]})
                continue
            if isinstance(event, tuple) and event[0] == "correction-escape":
                send_correction({"action": "close", "close": True})
                continue
            if isinstance(event, tuple) and event[0] == "correction-request":
                if correction_process is not None and correction_session is not None:
                    reply, next_status = correction_session.handle_request(event[1])
                    if reply is not None:
                        send_correction(reply)
                    if next_status == "ready":
                        ready()
                    elif next_status:
                        status.set(next_status)
                continue
            if isinstance(event, tuple) and event[0] == "correction-closed":
                with suppress(OSError):
                    correction_process.stdin.close()
                correction_process = None
                correction_session = None
                learning = False
                if status.get() == "正在读取选区":
                    ready()
                continue
            if isinstance(event, tuple) and event[0] == "settings-side":
                if settings_process is not None:
                    try:
                        settings_process.stdin.write(json.dumps({
                            "action": "key_detected", "selected": event[1], "detecting_target": event[2]
                        }, ensure_ascii=False) + "\n")
                        settings_process.stdin.flush()
                    except OSError:
                        pass
                continue
            if isinstance(event, tuple) and event[0] == "settings-key":
                if settings_process is not None:
                    try:
                        settings_process.stdin.write(json.dumps({
                            "action": "key_detected", "selected": event[1], "detecting_target": event[2]
                        }, ensure_ascii=False) + "\n")
                        settings_process.stdin.flush()
                    except OSError:
                        pass
                continue
            if isinstance(event, tuple) and event[0] == "settings-request":
                if settings_process is not None:
                    response = handle_settings_request(event[1])
                    try:
                        settings_process.stdin.write(json.dumps(response, ensure_ascii=False) + "\n")
                        settings_process.stdin.flush()
                    except OSError:
                        pass
                continue
            if isinstance(event, tuple) and event[0] == "settings-closed":
                with suppress(OSError):
                    settings_process.stdin.close()
                settings_process = None
                detecting_hotkey = False
                if event[1]:
                    status.set("设置窗口已关闭")
                continue
            if isinstance(event, tuple) and event[0] == "note":
                if not interrupted and not learning:
                    status.set(event[1])
                continue
            if isinstance(event, Selection):
                root.after_idle(show_correction, event)
                continue
            if isinstance(event, tuple) and event[0] == "learn":
                if worker is None and not learning and settings_process is None and correction_process is None:
                    last_dictation = None
                    edit_watch = None
                    learning = True
                    status.set("正在读取选区")
                    clipboard_owner = tray.window if personalization.selection_clipboard else None
                    threading.Thread(target=capture_selection, args=(event[1], clipboard_owner), daemon=True).start()
                continue
            if isinstance(event, _Press):
                pending.append(event)
                if worker is None:
                    start_pending()
                else:
                    status.set("上一句正在定稿 · 已开始收音下一句")
            elif isinstance(event, str):
                if learning:
                    continue
                if event in ("interrupt", "shift"):
                    if event == "interrupt":
                        discard_pending()
                        last_dictation = None
                        if edit_watch is not None:
                            if edit_watch.verified:
                                edit_watch.check_at = now + 0.5
                            else:
                                edit_watch = None
                    if worker is not None and not interrupted:
                        cancel("检测到键盘或鼠标操作，已停止上屏")
            elif isinstance(event, Transcript):
                latest = event
            else:
                if active_turn is not None:
                    for key, turn in tuple(held.items()):
                        if turn is active_turn:
                            held.pop(key, None)
                    microphone.detach(active_turn)
                active_turn = None
                worker = None
                latest = None
                status.set(str(event))

        if worker is not None and not interrupted:
            try:
                if mode == "snippet":
                    if latest is not None and latest.final:
                        if template := personalization.snippet(latest.text):
                            if not still_focused() or (guard and not guard.matches(None)):
                                raise RuntimeError("输入位置或文字已变化，未插入模板")
                            send_typing_delta(0, template, still_focused)
                        status.set("已插入模板" if template else "没匹配到模板口令")
                elif mode == "retry":
                    if latest is not None and latest.final:
                        replacement = typing_delta("", finalize_formatted(latest.text, final=True))[2]
                        if replacement.strip():
                            last_dictation = None
                            guard.replace_last(retry_original, replacement, still_focused)
                            typed = replacement
                else:
                    now = monotonic()
                    text = (preview.offer(finalize_formatted(latest.text, final=latest.final), now, latest.final)
                            if latest is not None else preview.flush(now))
                    if text is not None:
                        type_text(text)
            except (OSError, RuntimeError, ValueError) as error:
                cancel(str(error))
                if isinstance(error, UIPIBlocked) and tray is not None:
                    tray.notify(
                        "目标窗口需要管理员权限",
                        "Windows 拦截了输入。请从托盘菜单选择“以管理员身份重新启动”，确认 UAC 后重试。",
                    )
        if latest is not None and latest.final:
            last_raw_text = (latest.text or "").strip()
            if active_turn is not None:
                for key, turn in tuple(held.items()):
                    if turn is active_turn:
                        held.pop(key, None)
                microphone.detach(active_turn)
            active_turn = None
            worker = None
            if not interrupted and mode != "snippet":
                if typed and guard is not None:
                    last_dictation = (target, guard, typed)
                    with suppress(OSError):
                        touch_matched_hotwords(personalization, typed)
                    if personalization.learning_enabled and len(typed) <= 512:
                        edit_watch = _EditWatch(
                            target,
                            guard,
                            typed,
                            monotonic() + 12,
                            raw_text=last_raw_text or typed,
                            utterance_id=uuid4().hex,
                        )
                if mode == "retry":
                    status.set("已替换上一段" if typed else "没有识别到语音，已保留上一段")
                else:
                    status.set("已在输入框定稿" if typed else "没有识别到语音")
                if (typed and has_gui and not pending
                        and correction_process is None and settings_process is None):
                    nearby = guard.nearby_text() if guard is not None else ""
                    if suggestion := find_post_final_suggestion(typed, nearby, personalization):
                        anchor_rect = guard.selection_rect() if guard is not None else None
                        if anchor_rect is None and (pos := cursor_pos()) is not None:
                            anchor_rect = (int(pos[0]), int(pos[1]), 1, 18)
                        post_sel = Selection(
                            text=suggestion["wrong"],
                            nearby=nearby,
                            native_guard=guard,
                            rect=anchor_rect,
                            target=target,
                        )
                        show_correction(
                            post_sel,
                            post_final=suggestion,
                            candidates_override=suggestion["candidates"],
                            title_prefix="刚才",
                            hide_expand=True,
                            auto_dismiss_ms=4500,
                        )
        if worker is None:
            start_pending()
            if worker is None:
                try:
                    microphone.close()
                except (OSError, RuntimeError) as error:
                    status.set(str(error))
        check_settings()
        poll_timer = root.after(35, poll)

    try:
        tray = TrayIcon(events.put)
        def status_changed(*_):
            tray.status(status.get())
            sync_recording_indicator()

        status.trace_add("write", status_changed)
        sync_recording_indicator()
        apply_settings(personalization, engine)
        maybe_prune_stale_hotwords(personalization)
        ready()
        if first_run and has_trigger_settings:
            root.after_idle(open_settings_window, "keys")
        poll_timer = root.after(35, poll)
        root.mainloop()
    finally:
        if poll_timer is not None:
            root.after_cancel(poll_timer)
        if unhook is not None:
            unhook()
        recording_indicator.close()
        if settings_process is not None:
            with suppress(OSError):
                settings_process.stdin.close()
        if correction_process is not None:
            with suppress(OSError):
                correction_process.stdin.close()
        if tray is not None:
            tray.close()
        discard_pending()
        if active_turn is not None:
            microphone.detach(active_turn)
        if worker is not None:
            worker.join(timeout=2)
        microphone.close()
        root.destroy()
