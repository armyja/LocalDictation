"""Windows prototype for push-to-talk, microphone capture and text insertion."""

import ctypes
from ctypes import wintypes
import queue
import sys
import threading
import tkinter as tk
from tkinter import ttk

from .core import Dictation, SAMPLE_RATE, Transcript


class _GuiThreadInfo(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD), ("flags", wintypes.DWORD),
        ("hwndActive", wintypes.HWND), ("hwndFocus", wintypes.HWND),
        ("hwndCapture", wintypes.HWND), ("hwndMenuOwner", wintypes.HWND),
        ("hwndMoveSize", wintypes.HWND), ("hwndCaret", wintypes.HWND),
        ("rcCaret", wintypes.RECT),
    ]


def _focused_target():
    user32 = ctypes.windll.user32
    info = _GuiThreadInfo()
    info.cbSize = ctypes.sizeof(info)
    if user32.GetGUIThreadInfo(0, ctypes.byref(info)) and info.hwndFocus:
        return info.hwndActive, info.hwndFocus
    return None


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


def run(engine, hotkey: str):
    if sys.platform != "win32":
        raise RuntimeError("Live input is currently supported only on Windows.")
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
    pressed = False
    root.update_idletasks()
    ancestor = ctypes.windll.user32.GetAncestor
    ancestor.argtypes = (wintypes.HWND, wintypes.UINT)
    ancestor.restype = wintypes.HWND
    own_window = ancestor(root.winfo_id(), 2)

    def poll():
        nonlocal pressed, worker, target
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
                    target = _focused_target()
                    if target is None or target[0] == own_window:
                        status.set("先将光标放进要输入的窗口")
                        continue
                    stop.clear()
                    preview.set("")
                    status.set("正在听写")
                    worker = threading.Thread(target=_listen, args=(engine, stop, events.put), daemon=True)
                    worker.start()
            elif isinstance(event, Transcript):
                preview.set(event.text)
                if event.final:
                    worker = None
                    if not event.text:
                        status.set("没有识别到语音")
                    elif target != _focused_target():
                        status.set("输入窗口已变化，结果留在此处")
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

    hook = keyboard.hook_key(hotkey, lambda event: events.put(event.event_type), suppress=True)
    root.after(35, poll)
    try:
        root.mainloop()
    finally:
        keyboard.unhook(hook)
        stop.set()
        if worker is not None:
            worker.join(timeout=2)
