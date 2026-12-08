"""A small, click-through recording animation positioned beside the mouse."""

from __future__ import annotations

import ctypes
from pathlib import Path
import sys
import tkinter as tk
from time import monotonic

from .settings import (
    DEFAULT_RECORDING_INDICATOR_OPACITY,
    MAX_RECORDING_INDICATOR_OPACITY,
    MIN_RECORDING_INDICATOR_OPACITY,
)
from .win32 import cursor_pos


_KEY = "#010203"
_WIDTH = 72
_HEIGHT = 72
_TICK_MS = 60
_FRAME_MS = 120
_FRAME_COUNT = 6


class RecordingIndicator:
    def __init__(self, root: tk.Tk, *, enabled: bool = True,
                 opacity: float = DEFAULT_RECORDING_INDICATOR_OPACITY):
        self.root = root
        self.enabled = enabled
        self.opacity = self._bounded_opacity(opacity)
        self.recording = False
        self.window: tk.Toplevel | None = None
        self.image_label: tk.Label | None = None
        self.frames: list[tk.PhotoImage] = []
        self.frame_index = -1
        self.timer: str | None = None
        self.started_at = 0.0

    @staticmethod
    def _bounded_opacity(opacity: float) -> float:
        return max(MIN_RECORDING_INDICATOR_OPACITY,
                   min(MAX_RECORDING_INDICATOR_OPACITY, float(opacity)))

    def set_opacity(self, opacity: float) -> None:
        self.opacity = self._bounded_opacity(opacity)
        if self.window is not None:
            try:
                self.window.attributes("-alpha", self.opacity)
            except tk.TclError:
                pass

    def set_enabled(self, enabled: bool) -> None:
        self.enabled = bool(enabled)
        if self.enabled and self.recording:
            self._show()
        else:
            self._hide()

    def set_recording(self, recording: bool) -> None:
        self.recording = bool(recording)
        if self.enabled and self.recording:
            self._show()
        else:
            self._hide()

    def _create_window(self) -> None:
        if self.window is not None:
            return
        window = None
        try:
            window = tk.Toplevel(self.root)
            window.withdraw()
            window.overrideredirect(True)
            window.attributes("-topmost", True)
            window.attributes("-alpha", self.opacity)
            window.configure(background=_KEY)
            try:
                window.attributes("-transparentcolor", _KEY)
            except tk.TclError:
                pass
            bundle_root = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parents[1]))
            asset_dir = bundle_root / "local_dictation" / "assets" / "recording_indicator"
            frames = [
                tk.PhotoImage(master=window, file=str(asset_dir / f"frame-{index:02d}.png"))
                for index in range(_FRAME_COUNT)
            ]
            image_label = tk.Label(
                window, image=frames[0], background=_KEY,
                borderwidth=0, highlightthickness=0, padx=0, pady=0,
            )
            image_label.pack()
            self.window, self.image_label, self.frames = window, image_label, frames
        except (OSError, tk.TclError):
            if window is not None:
                try:
                    window.destroy()
                except tk.TclError:
                    pass
            self.window = self.image_label = None
            self.frames = []

    @staticmethod
    def _make_clickthrough(hwnd: int) -> None:
        user32 = ctypes.WinDLL("user32", use_last_error=True)
        get_style = user32.GetWindowLongPtrW
        get_style.argtypes = (ctypes.c_void_p, ctypes.c_int)
        get_style.restype = ctypes.c_ssize_t
        set_style = user32.SetWindowLongPtrW
        set_style.argtypes = (ctypes.c_void_p, ctypes.c_int, ctypes.c_ssize_t)
        set_style.restype = ctypes.c_ssize_t
        style = get_style(hwnd, -20)
        style |= 0x00000020 | 0x00000080 | 0x08000000  # TRANSPARENT | TOOLWINDOW | NOACTIVATE
        set_style(hwnd, -20, style)
        set_pos = user32.SetWindowPos
        set_pos.argtypes = (ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int, ctypes.c_int,
                            ctypes.c_int, ctypes.c_int, ctypes.c_uint)
        set_pos.restype = ctypes.c_int
        set_pos(hwnd, ctypes.c_void_p(-1), 0, 0, 0, 0,
                0x0001 | 0x0002 | 0x0010 | 0x0020 | 0x0040)

    def _show(self) -> None:
        if self.timer is not None:
            try:
                if self.window is not None and self.window.winfo_viewable():
                    return
                self.root.after_cancel(self.timer)
            except tk.TclError:
                pass
            self.timer = None
        self._create_window()
        if self.window is None or self.image_label is None or not self.frames:
            return
        try:
            if not self.window.winfo_viewable():
                self.started_at = monotonic()
                self.frame_index = -1
                self.window.deiconify()
                self.window.update_idletasks()
                self._make_clickthrough(self.window.winfo_id())
            self._tick()
        except (OSError, tk.TclError, AttributeError):
            self._hide()

    def _hide(self) -> None:
        if self.timer is not None:
            try:
                self.root.after_cancel(self.timer)
            except tk.TclError:
                pass
            self.timer = None
        if self.window is not None:
            try:
                self.window.withdraw()
            except tk.TclError:
                pass

    def _position(self) -> None:
        if self.window is None:
            return
        point = cursor_pos()
        if point is None:
            return
        x, y = point[0] + 24, point[1] + 20
        virtual_x, virtual_y = self.window.winfo_vrootx(), self.window.winfo_vrooty()
        virtual_w, virtual_h = self.window.winfo_vrootwidth(), self.window.winfo_vrootheight()
        if x + _WIDTH > virtual_x + virtual_w:
            x = point[0] - _WIDTH - 10
        if y + _HEIGHT > virtual_y + virtual_h:
            y = point[1] - _HEIGHT - 10
        x = max(virtual_x, min(x, virtual_x + virtual_w - _WIDTH))
        y = max(virtual_y, min(y, virtual_y + virtual_h - _HEIGHT))
        self.window.geometry(f"{_WIDTH}x{_HEIGHT}{x:+d}{y:+d}")

    def _tick(self) -> None:
        self.timer = None
        if not (self.enabled and self.recording and self.window is not None and
                self.image_label is not None and self.frames):
            return
        try:
            self._position()
            frame_index = int((monotonic() - self.started_at) * 1000 / _FRAME_MS) % len(self.frames)
            if frame_index != self.frame_index:
                self.image_label.configure(image=self.frames[frame_index])
                self.frame_index = frame_index
            self.timer = self.root.after(_TICK_MS, self._tick)
        except tk.TclError:
            self._hide()

    def close(self) -> None:
        self._hide()
        if self.window is not None:
            try:
                self.window.destroy()
            except tk.TclError:
                pass
        self.window = self.image_label = None
        self.frames = []
        self.frame_index = -1
