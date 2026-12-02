"""Windows prototype for push-to-talk, microphone capture and text insertion."""

import queue
import threading
import tkinter as tk
from tkinter import ttk

from .core import Dictation, SAMPLE_RATE, Transcript
from .win32 import InlineEdit, focused_target, install_hotkey, root_window


def _listen(engine, stop: threading.Event, publish):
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
        session = Dictation(engine.open())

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


def run(engine, hotkey: str, inline_preview: bool = True):
    import keyboard

    root = tk.Tk()
    root.title("Local Dictation")
    root.minsize(380, 170)
    status = tk.StringVar(value=f"切换到输入框，按住 {hotkey.upper()} 说话")
    preview = tk.StringVar()
    ttk.Label(root, textvariable=status, padding=(12, 12)).pack(anchor="w")
    ttk.Label(root, textvariable=preview, padding=(12, 0), wraplength=500).pack(anchor="w", fill="both")

    events: queue.SimpleQueue = queue.SimpleQueue()
    stop = threading.Event()
    worker = None
    target = None
    inline = None
    target_changed = False
    pressed = False
    root.update_idletasks()
    own_window = root_window(root.winfo_id())

    def still_focused():
        return target == focused_target()

    def poll():
        nonlocal pressed, worker, target, inline, target_changed
        if worker is not None and not still_focused():
            target_changed = True
            stop.set()
        while not events.empty():
            event = events.get_nowait()
            if isinstance(event, str):
                down = event == "down"
                if down == pressed:
                    continue
                pressed = down
                if not down:
                    stop.set()
                elif worker is None:
                    target = focused_target()
                    if target is None or target[0] == own_window:
                        status.set("先将光标放进要输入的窗口")
                        continue
                    stop.clear()
                    preview.set("")
                    target_changed = False
                    inline = InlineEdit.open(target[1]) if inline_preview else None
                    status.set("正在听写 · 输入框预览" if inline else "正在听写 · 独立窗口预览")
                    worker = threading.Thread(target=_listen, args=(engine, stop, events.put), daemon=True)
                    worker.start()
            elif isinstance(event, Transcript):
                preview.set(event.text)
                if not target_changed and not still_focused():
                    target_changed = True
                    stop.set()
                if inline is not None and not target_changed:
                    try:
                        target_changed = not inline.update(event.text, still_focused)
                    except (RuntimeError, ValueError):
                        target_changed = True
                    if target_changed:
                        status.set("输入位置已变化，后续结果保留在此处")
                if event.final:
                    worker = None
                    if target_changed:
                        status.set("输入位置已变化，结果保留在此处")
                    elif not event.text:
                        status.set("没有识别到语音")
                    elif inline is not None:
                        status.set("已在输入框定稿")
                    else:
                        try:
                            keyboard.write(event.text, exact=True)
                            status.set("已发送最终稿")
                        except (OSError, ValueError, RuntimeError) as error:
                            status.set(f"上屏失败，结果留在此处 · {error}")
            else:
                worker = None
                status.set(str(event))
        root.after(35, poll)

    unhook = None
    try:
        unhook = install_hotkey(hotkey, events.put)
        root.after(35, poll)
        root.mainloop()
    finally:
        if unhook is not None:
            unhook()
        stop.set()
        if worker is not None:
            worker.join(timeout=2)
