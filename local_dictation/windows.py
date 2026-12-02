"""Windows prototype for push-to-talk, microphone capture and text insertion."""

import queue
import threading
import tkinter as tk
from tkinter import ttk

from .core import Dictation, SAMPLE_RATE, Transcript
from .typing_delta import typing_delta
from .win32 import NativeEditGuard, focused_target, install_hotkey, root_window, send_typing_delta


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
    pressed = False
    root.update_idletasks()
    own_window = root_window(root.winfo_id())

    def still_focused():
        return target == focused_target()

    def cancel(message):
        nonlocal interrupted
        interrupted = True
        stop.set()
        status.set(message)

    def poll():
        nonlocal pressed, worker, target, guard, typed, interrupted
        if worker is not None and not interrupted and not still_focused():
            cancel("输入焦点已变化，已停止上屏")
        latest = None
        while not events.empty():
            event = events.get_nowait()
            if isinstance(event, str):
                if event == "interrupt":
                    if worker is not None and not interrupted:
                        cancel("检测到键盘或鼠标操作，已停止上屏")
                    continue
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
                    try:
                        guard = NativeEditGuard.open(target[1])
                    except RuntimeError as error:
                        status.set(str(error))
                        continue
                    stop.clear()
                    typed = None
                    interrupted = False
                    status.set("正在听写")
                    worker = threading.Thread(target=_listen, args=(engine, stop, events.put), daemon=True)
                    worker.start()
            elif isinstance(event, Transcript):
                latest = event
            else:
                worker = None
                latest = None
                status.set(str(event))

        if latest is not None and not interrupted:
            try:
                backspaces, suffix, text = typing_delta(typed or "", latest.text)
                if not still_focused() or (guard and not guard.matches(typed)):
                    raise RuntimeError("输入位置或文字已变化，已停止上屏")
                if backspaces or suffix:
                    send_typing_delta(backspaces, suffix, still_focused)
                    typed = text
            except (OSError, RuntimeError, ValueError) as error:
                cancel(str(error))
        if latest is not None and latest.final:
            worker = None
            if not interrupted:
                status.set("已在输入框定稿" if typed else "没有识别到语音")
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
