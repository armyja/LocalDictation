"""A small, per-pixel-alpha recording animation positioned beside the mouse."""

from __future__ import annotations

import ctypes
import logging
from pathlib import Path
import struct
import sys
import tkinter as tk
from time import monotonic
import zlib

from .settings import (
    DEFAULT_RECORDING_INDICATOR_OPACITY,
    MAX_RECORDING_INDICATOR_OPACITY,
    MIN_RECORDING_INDICATOR_OPACITY,
)


_WIDTH = 72
_HEIGHT = 72
_TICK_MS = 60
_FRAME_MS = 120
_FRAME_COUNT = 6
_PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
_LOGGER = logging.getLogger(__name__)


def _decode_rgba_png(path: Path) -> tuple[int, int, bytes]:
    """Decode the bundled 8-bit, non-interlaced RGBA PNGs using only the stdlib."""
    data = path.read_bytes()
    if not data.startswith(_PNG_SIGNATURE):
        raise ValueError(f"Not a PNG image: {path}")

    width = height = bit_depth = color_type = interlace = None
    compressed = bytearray()
    offset = len(_PNG_SIGNATURE)
    while offset + 12 <= len(data):
        length = struct.unpack_from(">I", data, offset)[0]
        kind = data[offset + 4:offset + 8]
        start, end = offset + 8, offset + 8 + length
        if end + 4 > len(data):
            raise ValueError(f"Truncated PNG chunk: {path}")
        chunk = data[start:end]
        if kind == b"IHDR":
            if length != 13:
                raise ValueError(f"Invalid PNG header: {path}")
            width, height, bit_depth, color_type, compression, filtering, interlace = struct.unpack(
                ">IIBBBBB", chunk
            )
            if compression != 0 or filtering != 0:
                raise ValueError(f"Unsupported PNG compression or filter: {path}")
        elif kind == b"IDAT":
            compressed.extend(chunk)
        elif kind == b"IEND":
            break
        offset = end + 4

    if (width is None or height is None or bit_depth != 8 or color_type != 6 or
            interlace != 0 or width <= 0 or height <= 0):
        raise ValueError(f"Expected an 8-bit non-interlaced RGBA PNG: {path}")

    stride = width * 4
    decoded = zlib.decompress(compressed)
    if len(decoded) != height * (stride + 1):
        raise ValueError(f"Unexpected PNG pixel data size: {path}")

    pixels = bytearray(height * stride)
    previous = bytearray(stride)
    source_offset = 0
    for row in range(height):
        filter_type = decoded[source_offset]
        source_offset += 1
        filtered = decoded[source_offset:source_offset + stride]
        source_offset += stride
        current = bytearray(stride)
        for index, value in enumerate(filtered):
            left = current[index - 4] if index >= 4 else 0
            above = previous[index]
            upper_left = previous[index - 4] if index >= 4 else 0
            if filter_type == 0:
                predictor = 0
            elif filter_type == 1:
                predictor = left
            elif filter_type == 2:
                predictor = above
            elif filter_type == 3:
                predictor = (left + above) // 2
            elif filter_type == 4:
                base = left + above - upper_left
                left_distance = abs(base - left)
                above_distance = abs(base - above)
                upper_left_distance = abs(base - upper_left)
                predictor = (left if left_distance <= above_distance and left_distance <= upper_left_distance
                             else above if above_distance <= upper_left_distance else upper_left)
            else:
                raise ValueError(f"Unsupported PNG row filter {filter_type}: {path}")
            current[index] = (value + predictor) & 0xFF
        row_offset = row * stride
        pixels[row_offset:row_offset + stride] = current
        previous = current
    return width, height, bytes(pixels)


def _premultiplied_bgra(rgba: bytes, opacity: float) -> bytes:
    """Convert straight-alpha RGBA pixels to premultiplied BGRA for UpdateLayeredWindow."""
    opacity = max(0.0, min(1.0, float(opacity)))
    bgra = bytearray(len(rgba))
    for index in range(0, len(rgba), 4):
        alpha = int(rgba[index + 3] * opacity + 0.5)
        bgra[index] = (rgba[index + 2] * alpha + 127) // 255
        bgra[index + 1] = (rgba[index + 1] * alpha + 127) // 255
        bgra[index + 2] = (rgba[index] * alpha + 127) // 255
        bgra[index + 3] = alpha
    return bytes(bgra)


def _top_level_hwnd(tk_client_hwnd: int) -> int:
    """Resolve Tk's client-area HWND to the Toplevel wrapper used by layered windows."""
    from .win32 import root_window

    hwnd = root_window(tk_client_hwnd)
    if not hwnd:
        raise OSError("Could not resolve the Tk Toplevel wrapper window handle")
    return int(hwnd)


class _Point(ctypes.Structure):
    _fields_ = (("x", ctypes.c_int32), ("y", ctypes.c_int32))


class _Size(ctypes.Structure):
    _fields_ = (("cx", ctypes.c_int32), ("cy", ctypes.c_int32))


class _BlendFunction(ctypes.Structure):
    _fields_ = (("BlendOp", ctypes.c_ubyte), ("BlendFlags", ctypes.c_ubyte),
                ("SourceConstantAlpha", ctypes.c_ubyte), ("AlphaFormat", ctypes.c_ubyte))


class _BitmapInfoHeader(ctypes.Structure):
    _fields_ = (
        ("biSize", ctypes.c_uint32), ("biWidth", ctypes.c_int32), ("biHeight", ctypes.c_int32),
        ("biPlanes", ctypes.c_uint16), ("biBitCount", ctypes.c_uint16),
        ("biCompression", ctypes.c_uint32), ("biSizeImage", ctypes.c_uint32),
        ("biXPelsPerMeter", ctypes.c_int32), ("biYPelsPerMeter", ctypes.c_int32),
        ("biClrUsed", ctypes.c_uint32), ("biClrImportant", ctypes.c_uint32),
    )


class _RGBQuad(ctypes.Structure):
    _fields_ = (("rgbBlue", ctypes.c_ubyte), ("rgbGreen", ctypes.c_ubyte),
                ("rgbRed", ctypes.c_ubyte), ("rgbReserved", ctypes.c_ubyte))


class _BitmapInfo(ctypes.Structure):
    _fields_ = (("bmiHeader", _BitmapInfoHeader), ("bmiColors", _RGBQuad * 1))


class _LayeredSurface:
    """Own a top-down 32-bit DIB and present it with per-pixel alpha."""

    def __init__(self, hwnd: int, width: int, height: int):
        if sys.platform != "win32":
            raise OSError("Per-pixel recording overlays are available on Windows only")
        self.user32 = ctypes.WinDLL("user32", use_last_error=True)
        self.gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
        self.width, self.height = width, height
        self.memory_dc = None
        self.bitmap = None
        self.previous_bitmap = None
        self.bits = None

        get_dc = self.user32.GetDC
        get_dc.argtypes = (ctypes.c_void_p,)
        get_dc.restype = ctypes.c_void_p
        release_dc = self.user32.ReleaseDC
        release_dc.argtypes = (ctypes.c_void_p, ctypes.c_void_p)
        release_dc.restype = ctypes.c_int
        create_dc = self.gdi32.CreateCompatibleDC
        create_dc.argtypes = (ctypes.c_void_p,)
        create_dc.restype = ctypes.c_void_p
        create_bitmap = self.gdi32.CreateDIBSection
        create_bitmap.argtypes = (
            ctypes.c_void_p, ctypes.POINTER(_BitmapInfo), ctypes.c_uint32,
            ctypes.POINTER(ctypes.c_void_p), ctypes.c_void_p, ctypes.c_uint32,
        )
        create_bitmap.restype = ctypes.c_void_p
        select_object = self.gdi32.SelectObject
        select_object.argtypes = (ctypes.c_void_p, ctypes.c_void_p)
        select_object.restype = ctypes.c_void_p
        delete_object = self.gdi32.DeleteObject
        delete_object.argtypes = (ctypes.c_void_p,)
        delete_object.restype = ctypes.c_int
        delete_dc = self.gdi32.DeleteDC
        delete_dc.argtypes = (ctypes.c_void_p,)
        delete_dc.restype = ctypes.c_int

        screen_dc = get_dc(None)
        if not screen_dc:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            self.memory_dc = create_dc(screen_dc)
            if not self.memory_dc:
                raise ctypes.WinError(ctypes.get_last_error())
            info = _BitmapInfo(
                _BitmapInfoHeader(
                    ctypes.sizeof(_BitmapInfoHeader), width, -height, 1, 32, 0,
                    width * height * 4, 0, 0, 0, 0,
                ),
                (_RGBQuad * 1)(),
            )
            bits = ctypes.c_void_p()
            self.bitmap = create_bitmap(screen_dc, ctypes.byref(info), 0, ctypes.byref(bits), None, 0)
            if not self.bitmap or not bits:
                raise ctypes.WinError(ctypes.get_last_error())
            self.bits = bits
            self.previous_bitmap = select_object(self.memory_dc, self.bitmap)
            if not self.previous_bitmap:
                raise ctypes.WinError(ctypes.get_last_error())
        except BaseException:
            self.close()
            raise
        finally:
            release_dc(None, screen_dc)

        update = self.user32.UpdateLayeredWindow
        update.argtypes = (
            ctypes.c_void_p, ctypes.c_void_p, ctypes.POINTER(_Point), ctypes.POINTER(_Size),
            ctypes.c_void_p, ctypes.POINTER(_Point), ctypes.c_uint32,
            ctypes.POINTER(_BlendFunction), ctypes.c_uint32,
        )
        update.restype = ctypes.c_int
        self._update = update

    def present(self, hwnd: int, x: int, y: int, premultiplied_bgra: bytes) -> None:
        ctypes.memmove(self.bits, premultiplied_bgra, len(premultiplied_bgra))
        destination = _Point(x, y)
        size = _Size(self.width, self.height)
        source = _Point(0, 0)
        blend = _BlendFunction(0, 0, 255, 1)  # AC_SRC_OVER + AC_SRC_ALPHA
        if not self._update(
            hwnd, None, ctypes.byref(destination), ctypes.byref(size), self.memory_dc,
            ctypes.byref(source), 0, ctypes.byref(blend), 0x00000002,  # ULW_ALPHA
        ):
            raise ctypes.WinError(ctypes.get_last_error())

    def close(self) -> None:
        if getattr(self, "gdi32", None) is None:
            return
        if self.memory_dc and self.previous_bitmap:
            self.gdi32.SelectObject(self.memory_dc, self.previous_bitmap)
        if self.bitmap:
            self.gdi32.DeleteObject(self.bitmap)
        if self.memory_dc:
            self.gdi32.DeleteDC(self.memory_dc)
        self.memory_dc = self.bitmap = self.previous_bitmap = self.bits = None


class RecordingIndicator:
    def __init__(self, root: tk.Tk, *, enabled: bool = True,
                 opacity: float = DEFAULT_RECORDING_INDICATOR_OPACITY):
        self.root = root
        self.enabled = enabled
        self.opacity = self._bounded_opacity(opacity)
        self.recording = False
        self.window: tk.Toplevel | None = None
        self.hwnd: int | None = None
        self.frames: list[bytes] = []
        self.presented_frames: list[bytes] = []
        self.surface: _LayeredSurface | None = None
        self.frame_index = -1
        self.timer: str | None = None
        self.started_at = 0.0

    @staticmethod
    def _bounded_opacity(opacity: float) -> float:
        return max(MIN_RECORDING_INDICATOR_OPACITY,
                   min(MAX_RECORDING_INDICATOR_OPACITY, float(opacity)))

    def set_opacity(self, opacity: float) -> None:
        self.opacity = self._bounded_opacity(opacity)
        self.presented_frames = [_premultiplied_bgra(frame, self.opacity) for frame in self.frames]
        if self.window is not None and self.window.winfo_viewable():
            try:
                self._present_current_frame()
            except (OSError, tk.TclError):
                _LOGGER.warning("Could not redraw the recording indicator", exc_info=True)
                self._hide()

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
        surface = None
        try:
            bundle_root = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parents[1]))
            asset_dir = bundle_root / "local_dictation" / "assets" / "recording_indicator"
            frames = []
            for index in range(_FRAME_COUNT):
                width, height, rgba = _decode_rgba_png(asset_dir / f"frame-{index:02d}.png")
                if (width, height) != (_WIDTH, _HEIGHT):
                    raise ValueError("录音提示图标尺寸必须为 72×72")
                frames.append(rgba)

            window = tk.Toplevel(self.root)
            window.withdraw()
            window.overrideredirect(True)
            window.attributes("-topmost", True)
            window.geometry(f"{_WIDTH}x{_HEIGHT}+0+0")
            window.update_idletasks()
            hwnd = _top_level_hwnd(window.winfo_id())
            self._make_clickthrough(hwnd)
            surface = _LayeredSurface(hwnd, _WIDTH, _HEIGHT)
            self.window, self.hwnd, self.surface = window, hwnd, surface
            self.frames = frames
            self.presented_frames = [_premultiplied_bgra(frame, self.opacity) for frame in frames]
        except (OSError, ValueError, tk.TclError, AttributeError) as error:
            _LOGGER.warning("Could not initialize the recording indicator: %s", error, exc_info=True)
            if surface is not None:
                surface.close()
            if window is not None:
                try:
                    window.destroy()
                except tk.TclError:
                    pass
            self.window = None
            self.hwnd = None
            self.surface = None
            self.frames = []
            self.presented_frames = []

    @staticmethod
    def _make_clickthrough(hwnd: int) -> None:
        user32 = ctypes.WinDLL("user32", use_last_error=True)
        get_style = getattr(user32, "GetWindowLongPtrW", user32.GetWindowLongW)
        set_style = getattr(user32, "SetWindowLongPtrW", user32.SetWindowLongW)
        get_style.argtypes = (ctypes.c_void_p, ctypes.c_int)
        get_style.restype = ctypes.c_ssize_t
        set_style.argtypes = (ctypes.c_void_p, ctypes.c_int, ctypes.c_ssize_t)
        set_style.restype = ctypes.c_ssize_t
        style = get_style(hwnd, -20)
        style |= 0x00000020 | 0x00000080 | 0x08000000 | 0x00080000
        set_style(hwnd, -20, style)  # TRANSPARENT | TOOLWINDOW | NOACTIVATE | LAYERED
        set_pos = user32.SetWindowPos
        set_pos.argtypes = (ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int, ctypes.c_int,
                            ctypes.c_int, ctypes.c_int, ctypes.c_uint)
        set_pos.restype = ctypes.c_int
        if not set_pos(hwnd, ctypes.c_void_p(-1), 0, 0, 0, 0,
                       0x0001 | 0x0002 | 0x0010 | 0x0020):
            raise ctypes.WinError(ctypes.get_last_error())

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
        if self.window is None or self.surface is None or not self.frames:
            return
        try:
            if not self.window.winfo_viewable():
                self.started_at = monotonic()
                self.frame_index = -1
                self.window.deiconify()
                self.window.update_idletasks()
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

    def _position(self) -> tuple[int, int] | None:
        if self.window is None:
            return None
        from .win32 import cursor_pos

        point = cursor_pos()
        if point is None:
            return None
        x, y = point[0] + 24, point[1] + 20
        virtual_x, virtual_y = self.window.winfo_vrootx(), self.window.winfo_vrooty()
        virtual_w, virtual_h = self.window.winfo_vrootwidth(), self.window.winfo_vrootheight()
        if x + _WIDTH > virtual_x + virtual_w:
            x = point[0] - _WIDTH - 10
        if y + _HEIGHT > virtual_y + virtual_h:
            y = point[1] - _HEIGHT - 10
        x = max(virtual_x, min(x, virtual_x + virtual_w - _WIDTH))
        y = max(virtual_y, min(y, virtual_y + virtual_h - _HEIGHT))
        return x, y

    def _present_current_frame(self) -> None:
        if self.window is None or self.surface is None or self.frame_index < 0:
            return
        position = self._position()
        if position is None:
            return
        self.surface.present(
            self.hwnd, *position, self.presented_frames[self.frame_index]
        )

    def _tick(self) -> None:
        self.timer = None
        if not (self.enabled and self.recording and self.window is not None and
                self.surface is not None and self.frames):
            return
        try:
            frame_index = int((monotonic() - self.started_at) * 1000 / _FRAME_MS) % len(self.frames)
            self.frame_index = frame_index
            self._present_current_frame()
            self.timer = self.root.after(_TICK_MS, self._tick)
        except (OSError, tk.TclError):
            _LOGGER.warning("Could not present a recording indicator frame", exc_info=True)
            self._hide()

    def close(self) -> None:
        self._hide()
        if self.surface is not None:
            self.surface.close()
        if self.window is not None:
            try:
                self.window.destroy()
            except tk.TclError:
                pass
        self.window = None
        self.hwnd = None
        self.surface = None
        self.frames = []
        self.presented_frames = []
        self.frame_index = -1
