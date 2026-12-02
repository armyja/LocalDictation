"""Windows prototype for push-to-talk, microphone capture and text insertion."""

from contextlib import suppress
from dataclasses import dataclass
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import threading
import tkinter as tk
from tkinter import filedialog, messagebox
from time import monotonic

from . import lexicon_transfer
from .core import Dictation, SAMPLE_RATE, Transcript
from .correction_dialog import CorrectionDialog
from .edit_learning import correction_candidate
from .lexicon import forget, load_corrections
from .personalization import Personalization
from .selection import Selection, read_selection
from .settings import SettingsWatcher, initialize_settings, save_hotkey
from .stability import StablePreview
from .tail import BYTES_PER_MS, TailGate
from .tray import TrayIcon
from .typing_delta import typing_delta
from .win32 import (NativeEditGuard, focused_target, foreground_process_id, install_hotkey,
                    root_window, send_typing_delta)


@dataclass
class _EditWatch:
    target: tuple
    guard: NativeEditGuard
    text: str
    expires: float
    verified: bool = False
    check_at: float | None = None


def _listen(engine, hotwords, stop: threading.Event, publish, gate=None, clock=monotonic):
    import sounddevice as sd

    gate = gate if gate is not None else TailGate()
    chunks: queue.Queue[bytes] = queue.Queue(maxsize=128)
    dropped = threading.Event()

    def capture(data, _frames, _time, status):
        if status.input_overflow:
            dropped.set()
        try:
            chunks.put_nowait(bytes(data))
        except queue.Full:
            dropped.set()

    try:
        session = Dictation(engine.open(hotwords))
        captured = 0
        released = False

        def decode(pcm: bytes) -> None:
            if update := session.feed(pcm):
                publish(update)

        def next_block(timeout):
            try:
                return chunks.get(timeout=timeout)
            except queue.Empty:
                return None

        with sd.RawInputStream(samplerate=SAMPLE_RATE, channels=1, dtype="int16",
                               blocksize=640, callback=capture):
            while not dropped.is_set():
                pcm = next_block(0.01 if released else 0.05)
                now = clock()
                if pcm is not None:
                    gate.observe(pcm)
                if stop.is_set() and not released:
                    released = True
                    if gate.released(captured / BYTES_PER_MS, now) == "short":
                        publish(("note", "松手太快，正在补录尾音"))
                if released and not gate.keep(pcm, now):
                    break
                if pcm is None:
                    continue
                captured += len(pcm)
                decode(pcm)
        if dropped.is_set():
            raise RuntimeError("Audio was dropped. Try again with fewer CPU-intensive apps.")
        while not chunks.empty():
            decode(chunks.get_nowait())
        publish(session.finish())
    except (OSError, ValueError, RuntimeError, sd.PortAudioError) as error:
        publish(error)


def run(engine, personalization, build_engine, overrides, *, first_run=False):
    root = tk.Tk()
    root.withdraw()
    status = tk.StringVar()

    events: queue.SimpleQueue = queue.SimpleQueue()
    reload_results: queue.SimpleQueue = queue.SimpleQueue()
    watcher = SettingsWatcher(personalization.path, personalization.lexicon_path)
    stop = threading.Event()
    worker = None
    target = None
    guard = None
    typed = None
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
    preview = StablePreview()
    root.update_idletasks()
    own_window = root_window(root.winfo_id())
    tray = None
    unhook = None
    binding = None
    settings_process = None
    gui_dir = (Path(sys.executable).resolve().parent if getattr(sys, "frozen", False)
               else Path(__file__).resolve().parents[1] / "gui")
    settings_exe = gui_dir / "LocalDictationSettings.exe"
    has_gui = settings_exe.is_file()
    has_trigger_settings = overrides[0] is None and has_gui
    active_engine_key = personalization.hotword_score if personalization.uses_hotwords else None

    def ready():
        status.set(f"待命 · 按住 {binding[0].upper()} 说话")

    def publish(event):
        if event == "learndown":
            events.put(("learn", focused_target()))
        else:
            events.put(event)

    def capture_side(key):
        if (settings_process is not None and settings_process.args[-1] != "--lexicon"
                and foreground_process_id() == settings_process.pid):
            events.put(("settings-side", key))
            return True
        return False

    def bind_hotkeys(keys):
        primary, correct, snippet = keys
        extra = {name: key for name, key in (("learn", correct), ("snippet", snippet)) if key}
        if has_trigger_settings:
            return install_hotkey(primary, publish, extra, capture_side=capture_side)
        return install_hotkey(primary, publish, extra)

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

    def check_settings():
        nonlocal loading, next_check
        if worker is not None or learning or settings_process is not None or monotonic() < next_check:
            return
        next_check = monotonic() + 0.4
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
        stop.set()
        status.set(message)

    def show_correction(selection):
        nonlocal learning
        try:
            if CorrectionDialog(root, selection, personalization).result:
                status.set("已加入个人词库")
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

    def open_settings_window(dictionary=False):
        nonlocal settings_process
        if worker is not None or learning or loading or settings_process is not None:
            return
        try:
            entries = None
            if dictionary:
                entries = [{"Original": original, "Replacement": replacement} for original, replacement
                           in load_corrections(personalization.lexicon_path).items()]
            process = subprocess.Popen([str(settings_exe), "--lexicon" if dictionary else binding[0]],
                                       stdin=subprocess.PIPE,
                                       stdout=subprocess.PIPE, text=True, encoding="utf-8",
                                       creationflags=subprocess.CREATE_NO_WINDOW)
        except OSError as error:
            status.set(str(error))
            return
        settings_process = process

        def read_choice():
            if entries is not None:
                with suppress(OSError):
                    process.stdin.write(json.dumps(entries, ensure_ascii=False) + "\n")
                    process.stdin.flush()
            with process.stdout:
                choice = process.stdout.read()
            events.put(("settings-choice", (process.wait(), choice.strip(), dictionary)))

        threading.Thread(target=read_choice, daemon=True).start()

    def transfer_dictionary(undo):
        nonlocal learning, pending_correction
        learning = True
        try:
            if undo:
                if not messagebox.askyesno("个人词库", "撤销最近一次导入？", parent=root):
                    return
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
            messagebox.showinfo("个人词库", result, parent=root)
        except (OSError, ValueError) as error:
            messagebox.showerror("个人词库", str(error), parent=root)
        finally:
            learning = False

    def tray_command():
        nonlocal learning, pending_correction
        command = tray.menu(status.get(), has_trigger_settings=has_trigger_settings, has_lexicon=has_gui,
                            has_candidate=pending_correction is not None)
        try:
            if command == 1:
                personalization.path.parent.mkdir(parents=True, exist_ok=True)
                os.startfile(str(personalization.path.parent))
            elif command == 2:
                initialize_settings(personalization.path)
                subprocess.Popen(["notepad.exe", str(personalization.path)])
            elif command == 3 and worker is None and not learning and settings_process is None:
                learning = True
                root.after_idle(show_correction, Selection())
            elif command == 4:
                root.quit()
            elif command == 5:
                open_settings_window()
            elif command == 6:
                open_settings_window(dictionary=True)
            elif command in (8, 9) and worker is None and not learning and not loading and settings_process is None:
                transfer_dictionary(undo=command == 9)
            elif command == 7 and worker is None and not learning and settings_process is None:
                if pending_correction is not None and personalization.learning_enabled:
                    original, replacement = pending_correction
                    pending_correction = None
                    learning = True
                    root.after_idle(show_correction, Selection(text=original, replacement=replacement,
                                                               notice="来自上次听写后的手动改字"))
        except (OSError, ValueError) as error:
            status.set(str(error))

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
            if status.get() == "发现改字候选 · 右键托盘确认":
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
            elif match := correction_candidate(edit_watch.text, revised, personalization.pronunciations):
                pending_correction, pending_until = match, now + 60
                edit_watch = None
                status.set("发现改字候选 · 右键托盘确认")
        except RuntimeError:
            edit_watch = None

    def poll():
        nonlocal worker, target, guard, typed, interrupted, mode, preview, learning, settings_process
        nonlocal last_dictation, retry_original, edit_watch, pending_correction, poll_timer
        focus = focused_target() if worker is not None or last_dictation is not None or edit_watch else None
        now = monotonic()
        if worker is not None and not interrupted and not still_focused():
            cancel("输入焦点已变化，已停止上屏")
        if last_dictation is not None and last_dictation[0] != focus:
            last_dictation = None
        observe_edit(now, focus)
        latest = None
        while not events.empty():
            event = events.get_nowait()
            if event == "traymenu":
                last_dictation = None
                edit_watch = None
                tray_command()
                continue
            if isinstance(event, tuple) and event[0] == "settings-side":
                if settings_process is not None:
                    try:
                        settings_process.stdin.write(event[1] + "\n")
                        settings_process.stdin.flush()
                    except OSError:
                        pass
                continue
            if isinstance(event, tuple) and event[0] == "settings-choice":
                with suppress(OSError):
                    settings_process.stdin.close()
                settings_process = None
                code, choice, dictionary = event[1]
                if code:
                    status.set("无法打开个人词库" if dictionary else "无法打开听写键设置")
                elif dictionary and choice:
                    try:
                        item = json.loads(choice)
                        removed = forget(personalization.lexicon_path, item["Original"], item["Replacement"])
                        status.set("已移除纠错" if removed else "词条已变化，请重新打开词库")
                    except (OSError, KeyError, TypeError, ValueError) as error:
                        status.set(str(error))
                elif not dictionary and choice in {"MOUSE4", "MOUSE5", "F8", "right ctrl"} and choice != binding[0]:
                    try:
                        bind_hotkeys((choice, *binding[1:]))()  # Check collisions before saving.
                        save_hotkey(personalization.path, choice)
                    except (OSError, ValueError) as error:
                        status.set(str(error))
                continue
            if isinstance(event, tuple) and event[0] == "note":
                if not interrupted and not learning:
                    status.set(event[1])
                continue
            if isinstance(event, Selection):
                root.after_idle(show_correction, event)
                continue
            if isinstance(event, tuple) and event[0] == "learn":
                if worker is None and not learning and settings_process is None:
                    last_dictation = None
                    edit_watch = None
                    learning = True
                    status.set("正在读取选区")
                    clipboard_owner = tray.window if personalization.selection_clipboard else None
                    threading.Thread(target=capture_selection, args=(event[1], clipboard_owner), daemon=True).start()
                continue
            if isinstance(event, str):
                if learning or settings_process is not None:
                    continue
                if event in ("interrupt", "shift"):
                    if event == "interrupt":
                        last_dictation = None
                        if edit_watch is not None:
                            if edit_watch.verified:
                                edit_watch.check_at = now + 0.5
                            else:
                                edit_watch = None
                    if worker is not None and not interrupted:
                        cancel("检测到键盘或鼠标操作，已停止上屏")
                    continue
                if worker is not None and event == mode + "up":
                    stop.set()
                elif worker is None and event in ("down", "snippetdown", "retrydown"):
                    edit_watch = None
                    pending_correction = None
                    mode = event.removesuffix("down")
                    if mode == "snippet" and not personalization.snippets:
                        status.set("请先在本地设置中添加语音模板")
                        continue
                    target = focused_target()
                    if target is None or target[0] == own_window:
                        status.set("先将光标放进要输入的窗口")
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
                    except RuntimeError as error:
                        status.set(str(error))
                        continue
                    stop.clear()
                    typed = None
                    preview = StablePreview()
                    interrupted = False
                    status.set({"snippet": "正在听取模板口令", "retry": "正在重说 · 松手确认"}.get(mode, "正在听写"))
                    context = guard.nearby_text() if guard else ""
                    hotwords = personalization.session_terms(context) if mode != "snippet" else ()
                    gate = TailGate(personalization.short_hold_ms, personalization.tail_grace_ms)
                    worker = threading.Thread(target=_listen, args=(engine, hotwords, stop, events.put, gate),
                                              daemon=True)
                    worker.start()
            elif isinstance(event, Transcript):
                latest = event
            else:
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
                        replacement = typing_delta("", personalization.format(latest.text, final=True))[2]
                        if replacement.strip():
                            last_dictation = None
                            guard.replace_last(retry_original, replacement, still_focused)
                            typed = replacement
                else:
                    now = monotonic()
                    text = (preview.offer(personalization.format(latest.text, latest.final), now, latest.final)
                            if latest is not None else preview.flush(now))
                    if text is not None:
                        type_text(text)
            except (OSError, RuntimeError, ValueError) as error:
                cancel(str(error))
        if latest is not None and latest.final:
            worker = None
            if not interrupted and mode != "snippet":
                if typed and guard is not None:
                    last_dictation = (target, guard, typed)
                    if personalization.learning_enabled and len(typed) <= 512:
                        edit_watch = _EditWatch(target, guard, typed, monotonic() + 12)
                if mode == "retry":
                    status.set("已替换上一段" if typed else "没有识别到语音，已保留上一段")
                else:
                    status.set("已在输入框定稿" if typed else "没有识别到语音")
        check_settings()
        poll_timer = root.after(35, poll)

    try:
        tray = TrayIcon(events.put)
        status.trace_add("write", lambda *_: tray.status(status.get()))
        apply_settings(personalization, engine)
        ready()
        if first_run and has_trigger_settings:
            root.after_idle(open_settings_window)
        poll_timer = root.after(35, poll)
        root.mainloop()
    finally:
        if poll_timer is not None:
            root.after_cancel(poll_timer)
        if unhook is not None:
            unhook()
        if settings_process is not None:
            with suppress(OSError):
                settings_process.stdin.close()
        if tray is not None:
            tray.close()
        stop.set()
        if worker is not None:
            worker.join(timeout=2)
        root.destroy()
