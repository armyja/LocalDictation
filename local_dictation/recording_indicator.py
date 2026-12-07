"""A small, click-through recording animation positioned beside the mouse."""

from __future__ import annotations

import ctypes
import math
import tkinter as tk
from time import monotonic

from .win32 import cursor_pos


_KEY = "#010203"
_WIDTH = 58
_HEIGHT = 58
_TICK_MS = 55


class RecordingIndicator:
    def __init__(self, root: tk.Tk, *, enabled: bool = True):
        self.root = root
        self.enabled = enabled
        self.recording = False
        self.window: tk.Toplevel | None = None
        self.canvas: tk.Canvas | None = None
        self.timer: str | None = None
        self.started_at = 0.0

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
        try:
            window = tk.Toplevel(self.root)
            window.withdraw()
            window.overrideredirect(True)
            window.attributes("-topmost", True)
            window.attributes("-alpha", 0.84)
            window.configure(background=_KEY)
            try:
                window.attributes("-transparentcolor", _KEY)
            except tk.TclError:
                pass
            canvas = tk.Canvas(
                window, width=_WIDTH, height=_HEIGHT, bg=_KEY,
                highlightthickness=0, borderwidth=0,
            )
            canvas.pack()
            self.window, self.canvas = window, canvas
        except tk.TclError:
            self.window = self.canvas = None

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
        if self.window is None or self.canvas is None:
            return
        try:
            if not self.window.winfo_viewable():
                self.started_at = monotonic()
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
        x, y = point[0] + 22, point[1] + 18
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
        if not (self.enabled and self.recording and self.window is not None and self.canvas is not None):
            return
        try:
            self._position()
            canvas = self.canvas
            canvas.delete("all")
            phase = monotonic() - self.started_at
            pulse = (math.sin(phase * 5.5) + 1) / 2
            radius = 21 + 5 * pulse
            cx = cy = _WIDTH / 2
            canvas.create_oval(cx - radius, cy - radius, cx + radius, cy + radius,
                               outline="#ffad70", width=2)
            canvas.create_oval(9, 9, 49, 49, fill="#261a16", outline="#f08a4b", width=1)
            canvas.create_oval(21, 14, 37, 34, fill="#ff9860", outline="")
            canvas.create_line(24, 20, 24, 29, fill="#fff0e5", width=2)
            canvas.create_line(29, 18, 29, 30, fill="#fff0e5", width=2)
            canvas.create_line(34, 21, 34, 29, fill="#fff0e5", width=2)
            canvas.create_arc(19, 22, 39, 41, start=200, extent=140,
                              style=tk.ARC, outline="#ffbd91", width=2)
            canvas.create_line(29, 39, 29, 44, fill="#ffbd91", width=2)
            canvas.create_line(23, 45, 35, 45, fill="#ffbd91", width=2)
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
        self.window = self.canvas = None
