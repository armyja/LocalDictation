"""Explicit F9 fallback for editors that expose selection only through Copy."""

from contextlib import contextmanager
import ctypes as c
from ctypes import wintypes as w
from time import monotonic, sleep

from .win32 import focused_target, kernel32, send_copy, user32


user32.OpenClipboard.argtypes = (w.HWND,)
user32.GetClipboardData.argtypes = (w.UINT,)
user32.GetClipboardData.restype = w.HANDLE
user32.SetClipboardData.argtypes = (w.UINT, w.HANDLE)
user32.SetClipboardData.restype = w.HANDLE
user32.EnumClipboardFormats.argtypes = (w.UINT,)
user32.EnumClipboardFormats.restype = w.UINT
user32.GetClipboardSequenceNumber.restype = w.DWORD
user32.GetClipboardOwner.restype = w.HWND
user32.GetClipboardFormatNameW.argtypes = (w.UINT, w.LPWSTR, c.c_int)
user32.GetWindowThreadProcessId.argtypes = (w.HWND, c.POINTER(w.DWORD))
kernel32.GlobalSize.argtypes = (w.HGLOBAL,)
kernel32.GlobalSize.restype = c.c_size_t
kernel32.GlobalLock.argtypes = (w.HGLOBAL,)
kernel32.GlobalLock.restype = c.c_void_p
kernel32.GlobalUnlock.argtypes = (w.HGLOBAL,)
kernel32.GlobalAlloc.argtypes = (w.UINT, c.c_size_t)
kernel32.GlobalAlloc.restype = w.HGLOBAL
kernel32.GlobalFree.argtypes = (w.HGLOBAL,)
kernel32.GlobalFree.restype = w.HGLOBAL

_text_format = 13  # CF_UNICODETEXT
_preserved_formats = {1, 7, _text_format, 16}  # CF_TEXT / CF_OEMTEXT / CF_LOCALE
_registered_text = {"HTML Format", "Rich Text Format", "Chromium internal source URL",
                    "UniformResourceLocator", "UniformResourceLocatorW"}


@contextmanager
def _clipboard(owner):
    opened = bool(user32.OpenClipboard(owner))
    try:
        yield opened
    finally:
        if opened:
            user32.CloseClipboard()


def _window_pid(hwnd):
    pid = w.DWORD()
    if hwnd:
        user32.GetWindowThreadProcessId(hwnd, c.byref(pid))
    return pid.value


def _read_format(format_id, limit, truncate=False):
    handle = user32.GetClipboardData(format_id)
    size = kernel32.GlobalSize(handle) if handle else 0
    if not size or (size > limit and not truncate):
        return None
    pointer = kernel32.GlobalLock(handle)
    if not pointer:
        return None
    try:
        return c.string_at(pointer, min(size, limit))
    finally:
        kernel32.GlobalUnlock(handle)


def _snapshot():
    formats = {}
    current = 0
    budget = 4 * 1024 * 1024
    while True:
        c.set_last_error(0)
        current = user32.EnumClipboardFormats(current)
        if not current:
            return None if c.get_last_error() else formats
        if current not in _preserved_formats:
            name = c.create_unicode_buffer(128)
            user32.GetClipboardFormatNameW(current, name, len(name))
            if name.value not in _registered_text:
                return None
        data = _read_format(current, budget)
        if data is None:
            return None
        formats[current] = data
        budget -= len(data)


def _allocate(formats):
    buffers = {}
    for format_id, data in formats.items():
        handle = kernel32.GlobalAlloc(2, len(data))  # GMEM_MOVEABLE
        if not handle:
            break
        pointer = kernel32.GlobalLock(handle)
        if not pointer:
            kernel32.GlobalFree(handle)
            break
        c.memmove(pointer, data, len(data))
        kernel32.GlobalUnlock(handle)
        buffers[format_id] = handle
    return buffers


def copy_selected_text(target, owner):
    """Copy once and restore the previous supported clipboard formats."""
    if not owner or not target or focused_target() != target:
        return "", ""
    target_pid = _window_pid(target[0])
    if not target_pid:
        return "", ""
    with _clipboard(owner) as opened:
        if not opened:
            return "", "剪贴板暂被占用。"
        previous = _snapshot()
        original_sequence = user32.GetClipboardSequenceNumber()
    if previous is None:
        return "", "剪贴板包含复杂格式，已保留原内容。"

    buffers = _allocate(previous)
    try:
        if len(buffers) != len(previous):
            return "", "无法备份剪贴板。"
        if user32.GetClipboardSequenceNumber() != original_sequence or not send_copy(target):
            return "", ""
        deadline = monotonic() + 0.55
        while monotonic() < deadline:
            if user32.GetClipboardSequenceNumber() != original_sequence:
                with _clipboard(owner) as opened:
                    if opened:
                        # A different application may have copied after the F9 request.
                        if _window_pid(user32.GetClipboardOwner()) != target_pid:
                            return "", ""
                        data = _read_format(_text_format, 1024, truncate=True)
                        text = data.decode("utf-16-le", errors="replace").split("\0", 1)[0] if data else ""
                        if not user32.EmptyClipboard():
                            return text, "未能恢复原剪贴板内容。"
                        for format_id, handle in tuple(buffers.items()):
                            if user32.SetClipboardData(format_id, handle):
                                del buffers[format_id]
                        notice = "部分剪贴板格式未能恢复。" if buffers else ""
                        return (text if focused_target() == target else ""), notice
            sleep(0.02)
        return "", ""
    finally:
        for handle in buffers.values():
            kernel32.GlobalFree(handle)
