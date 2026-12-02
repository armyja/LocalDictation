"""Windows prototype for push-to-talk, microphone capture and text insertion."""

import queue
import threading
import tkinter as tk
from tkinter import messagebox, simpledialog, ttk
from time import monotonic

from .core import Dictation, SAMPLE_RATE, Transcript
from .stability import StablePreview
from .typing_delta import typing_delta
from .win32 import NativeEditGuard, focused_target, install_hotkey, root_window, send_typing_delta


def _listen(engine, hotwords, stop: threading.Event, publish):
    import sounddevice as sd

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

        def decode(pcm: bytes) -> None:
            if update := session.feed(pcm):
                publish(update)

        with sd.RawInputStream(samplerate=SAMPLE_RATE, channels=1, dtype="int16",
                               blocksize=640, callback=capture):
            while not stop.is_set() and not dropped.is_set():
                try:
                    pcm = chunks.get(timeout=0.05)
                except queue.Empty:
                    continue
                decode(pcm)
        if dropped.is_set():
            raise RuntimeError("Audio was dropped. Try again with fewer CPU-intensive apps.")
        while not chunks.empty():
            decode(chunks.get_nowait())
        publish(session.finish())
    except (OSError, ValueError, RuntimeError, sd.PortAudioError) as error:
        publish(error)


def run(engine, hotkey, personalization, extra_hotkeys):
    root = tk.Tk()
    root.title("Local Dictation")
    root.minsize(380, 64)
    status = tk.StringVar(value=f"切换到输入框，按住 {hotkey.upper()} 说话")
    ttk.Label(root, textvariable=status, padding=(12, 12)).pack(anchor="w")

    events: queue.SimpleQueue = queue.SimpleQueue()
    stop = threading.Event()
    worker = None
    target = None
    guard = None
    typed = None
    interrupted = False
    learning = False
    mode = None
    preview = StablePreview()
    root.update_idletasks()
    own_window = root_window(root.winfo_id())

    def still_focused():
        return target == focused_target()

    def cancel(message):
        nonlocal interrupted
        interrupted = True
        stop.set()
        status.set(message)

    def edit_rule(selection):
        selected = selection.selected_text()[:64] if selection is not None else ""
        context = selection.nearby_text() if selection is not None else ""
        wrong = simpledialog.askstring("本地纠错", "原词", initialvalue=selected, parent=root)
        if not wrong or not wrong.strip():
            return
        candidates = personalization.suggestions(wrong.strip(), context)
        label = "正确词" + ("\n候选：" + "、".join(candidates) if candidates else "")
        right = simpledialog.askstring("本地纠错", label, initialvalue=candidates[0] if candidates else "", parent=root)
        if right and messagebox.askyesno("记住这条纠错", f"{wrong.strip()} → {right.strip()}\n写入本地纠错词表？", parent=root):
            try:
                personalization.remember(wrong, right)
            except (OSError, ValueError) as error:
                status.set(str(error))
            else:
                status.set("已记住这条纠错，下次听写生效")

    def learn(selection=None):
        nonlocal learning
        if worker is None and not learning:
            learning = True
            try:
                edit_rule(selection)
            finally:
                learning = False

    ttk.Button(root, text="添加纠错", command=learn).pack(anchor="w", padx=12, pady=(0, 12))

    def type_text(text):
        nonlocal typed
        backspaces, suffix, normalized = typing_delta(typed or "", text)
        if not still_focused() or (guard and not guard.matches(typed)):
            raise RuntimeError("输入位置或文字已变化，已停止上屏")
        if backspaces or suffix:
            send_typing_delta(backspaces, suffix, still_focused)
            typed = normalized

    def poll():
        nonlocal worker, target, guard, typed, interrupted, mode, preview
        if worker is not None and not interrupted and not still_focused():
            cancel("输入焦点已变化，已停止上屏")
        latest = None
        while not events.empty():
            event = events.get_nowait()
            if isinstance(event, str):
                if learning:
                    continue
                if event == "interrupt":
                    if worker is not None and not interrupted:
                        cancel("检测到键盘或鼠标操作，已停止上屏")
                    continue
                if event == "learndown" and worker is None:
                    focus = focused_target()
                    try:
                        selection = NativeEditGuard.open(focus[1]) if focus and focus[0] != own_window else None
                    except RuntimeError:
                        selection = None
                    # Wait until the hook callback and this poll have returned.
                    root.after_idle(learn, selection)
                    continue
                if worker is not None and event == mode + "up":
                    stop.set()
                elif worker is None and event in ("down", "snippetdown"):
                    mode = "snippet" if event == "snippetdown" else ""
                    if mode == "snippet" and not personalization.snippets:
                        status.set("请先在本地设置中添加语音模板")
                        continue
                    target = focused_target()
                    if target is None or target[0] == own_window:
                        status.set("先将光标放进要输入的窗口")
                        continue
                    try:
                        guard = NativeEditGuard.open(target[1])
                    except RuntimeError as error:
                        status.set(str(error))
                        continue
                    stop.clear()
                    typed = None
                    preview = StablePreview()
                    interrupted = False
                    status.set("正在听取模板口令" if mode == "snippet" else "正在听写")
                    context = guard.nearby_text() if guard else ""
                    hotwords = personalization.terms_for(context) if mode != "snippet" else ()
                    worker = threading.Thread(target=_listen, args=(engine, hotwords, stop, events.put), daemon=True)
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
                status.set("已在输入框定稿" if typed else "没有识别到语音")
        root.after(35, poll)

    unhook = None
    try:
        unhook = install_hotkey(hotkey, events.put, extra_hotkeys)
        root.after(35, poll)
        root.mainloop()
    finally:
        if unhook is not None:
            unhook()
        stop.set()
        if worker is not None:
            worker.join(timeout=2)
