"""Windows input hooks and guarded editing of native text controls."""

import ctypes as c
from ctypes import wintypes as w


user32 = c.WinDLL("user32", use_last_error=True)
kernel32 = c.WinDLL("kernel32", use_last_error=True)
_hook_proc = c.WINFUNCTYPE(w.LPARAM, c.c_int, w.WPARAM, w.LPARAM)

user32.SetWindowsHookExW.argtypes = (c.c_int, _hook_proc, w.HINSTANCE, w.DWORD)
user32.SetWindowsHookExW.restype = w.HHOOK
user32.CallNextHookEx.argtypes = (w.HHOOK, c.c_int, w.WPARAM, w.LPARAM)
user32.CallNextHookEx.restype = w.LPARAM
user32.UnhookWindowsHookEx.argtypes = (w.HHOOK,)
kernel32.GetModuleHandleW.argtypes = (w.LPCWSTR,)
kernel32.GetModuleHandleW.restype = w.HMODULE
user32.GetClassNameW.argtypes = (w.HWND, w.LPWSTR, c.c_int)
user32.IsWindowUnicode.argtypes = (w.HWND,)
user32.GetWindowLongW.argtypes = (w.HWND, c.c_int)
user32.GetAncestor.argtypes = (w.HWND, w.UINT)
user32.GetAncestor.restype = w.HWND
user32.SendMessageTimeoutW.argtypes = (w.HWND, w.UINT, w.WPARAM, w.LPARAM, w.UINT, w.UINT,
                                     c.POINTER(c.c_size_t))
user32.SendMessageTimeoutW.restype = w.LPARAM


class _MouseEvent(c.Structure):
    _fields_ = [("point", w.POINT), ("mouse_data", w.DWORD), ("flags", w.DWORD),
                ("time", w.DWORD), ("extra", c.c_size_t)]


class _KeyboardEvent(c.Structure):
    _fields_ = [("vk", w.DWORD), ("scan", w.DWORD), ("flags", w.DWORD),
                ("time", w.DWORD), ("extra", c.c_size_t)]


class _GuiThreadInfo(c.Structure):
    _fields_ = [("cbSize", w.DWORD), ("flags", w.DWORD), ("hwndActive", w.HWND),
                ("hwndFocus", w.HWND), ("hwndCapture", w.HWND), ("hwndMenuOwner", w.HWND),
                ("hwndMoveSize", w.HWND), ("hwndCaret", w.HWND), ("rcCaret", w.RECT)]


user32.GetGUIThreadInfo.argtypes = (w.DWORD, c.POINTER(_GuiThreadInfo))


def _gui_info():
    info = _GuiThreadInfo()
    info.cbSize = c.sizeof(info)
    if user32.GetGUIThreadInfo(0, c.byref(info)) and info.hwndFocus:
        return info
    return None


def focused_target():
    if info := _gui_info():
        return info.hwndActive, info.hwndFocus
    return None


def root_window(hwnd):
    return user32.GetAncestor(hwnd, 2)  # GA_ROOT


user32.GetClientRect.argtypes = (w.HWND, c.POINTER(w.RECT))
user32.ClientToScreen.argtypes = (w.HWND, c.POINTER(w.POINT))
user32.CreateWindowExW.argtypes = (w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD, c.c_int, c.c_int,
                                  c.c_int, c.c_int, w.HWND, w.HMENU, w.HINSTANCE, c.c_void_p)
user32.CreateWindowExW.restype = w.HWND
user32.DestroyWindow.argtypes = (w.HWND,)
user32.ShowWindow.argtypes = (w.HWND, c.c_int)
user32.SetWindowTextW.argtypes = (w.HWND, w.LPCWSTR)
user32.SetWindowPos.argtypes = (w.HWND, w.HWND, c.c_int, c.c_int, c.c_int, c.c_int, w.UINT)
user32.SetLayeredWindowAttributes.argtypes = (w.HWND, w.DWORD, w.BYTE, w.DWORD)
user32.GetDpiForWindow.argtypes = (w.HWND,)
user32.GetDpiForWindow.restype = w.UINT


def _screen_rect(hwnd, rect):
    start = w.POINT(rect.left, rect.top)
    end = w.POINT(rect.right, rect.bottom)
    if user32.ClientToScreen(hwnd, c.byref(start)) and user32.ClientToScreen(hwnd, c.byref(end)):
        return start.x, start.y, end.x, end.y
    return None


def _preview_geometry(bounds, caret, scale):
    left, top, right, bottom = bounds
    margin = round(8 * scale)
    width = min(round(480 * scale), right - left - 2 * margin)
    height = min(round(72 * scale), bottom - top - 2 * margin)
    if width < 80 or height < 24:
        return None
    x, y = left + margin, bottom - margin - height
    if caret:
        caret_x, caret_top, _, caret_bottom = caret
        if left <= caret_x < right and top <= caret_top < bottom:
            x = max(left + margin, min(caret_x, right - margin - width))
            below = caret_bottom + margin
            above = caret_top - margin - height
            if below + height <= bottom - margin:
                y = below
            elif above >= top + margin:
                y = above
    return x, y, width, height


class TargetPreview:
    """Show temporary text inside the destination window without taking focus."""

    def __init__(self):
        self.hwnd = None
        self.geometry = None
        self.text = ""
        self.unavailable = False

    def show(self, target, text):
        if self.unavailable:
            return
        info = _gui_info()
        if not info or target != (info.hwndActive, info.hwndFocus):
            self.hide()
            return
        rect = w.RECT()
        if not user32.GetClientRect(info.hwndActive, c.byref(rect)):
            self.hide()
            return
        bounds = _screen_rect(info.hwndActive, rect)
        caret = _screen_rect(info.hwndCaret, info.rcCaret) if info.hwndCaret else None
        scale = (user32.GetDpiForWindow(info.hwndActive) or 96) / 96
        geometry = _preview_geometry(bounds, caret, scale) if bounds else None
        if not geometry:
            self.hide()
            return
        if not self.hwnd:
            # NOACTIVATE | LAYERED | TOOLWINDOW | TRANSPARENT
            extended_style = 0x080800A0
            # WS_POPUP | WS_BORDER | SS_NOPREFIX
            self.hwnd = user32.CreateWindowExW(extended_style, "STATIC", "", 0x80800080,
                                                *geometry, None, None, kernel32.GetModuleHandleW(None), None)
            if not self.hwnd or not user32.SetLayeredWindowAttributes(self.hwnd, 0, 245, 2):  # LWA_ALPHA
                self.close()
                self.unavailable = True
                return
        _, _, width, height = geometry
        capacity = max(8, ((width - 4) // round(15 * scale)) * ((height - 4) // round(20 * scale)))
        suffix = text[-capacity:]
        display = "…" + suffix[1:] if suffix != text else suffix
        if display != self.text and user32.SetWindowTextW(self.hwnd, display):
            self.text = display
        if geometry != self.geometry:
            # HWND_TOPMOST and SWP_NOACTIVATE | SWP_SHOWWINDOW.
            if user32.SetWindowPos(self.hwnd, -1, *geometry, 0x50):
                self.geometry = geometry

    def hide(self):
        if self.geometry is not None:
            user32.ShowWindow(self.hwnd, 0)  # SW_HIDE
            self.geometry = None

    def close(self):
        if self.hwnd:
            user32.DestroyWindow(self.hwnd)
            self.hwnd = None
            self.geometry = None
            self.text = ""


def _install_hook(kind, callback):
    handle = user32.SetWindowsHookExW(kind, callback, kernel32.GetModuleHandleW(None), 0)
    if not handle:
        raise c.WinError(c.get_last_error())

    # The default argument owns the callback until the hook is removed.
    def unhook(_keepalive=callback):
        user32.UnhookWindowsHookEx(handle)

    return unhook


def install_hotkey(name, publish):
    import keyboard

    key = name.strip().lower()
    ctrl_keys = {"ctrl": (0xA2, 0xA3), "left ctrl": (0xA2,), "right ctrl": (0xA3,)}.get(key)
    if ctrl_keys:
        held = set()

        @_hook_proc
        def on_ctrl(code, message, address):
            if code == 0 and message in (0x0100, 0x0101, 0x0104, 0x0105):
                event = c.cast(address, c.POINTER(_KeyboardEvent)).contents
                if event.vk in ctrl_keys and not event.flags & 0x10:  # LLKHF_INJECTED
                    was_held = bool(held)
                    if message in (0x0100, 0x0104):
                        held.add(event.vk)
                    else:
                        held.discard(event.vk)
                    if was_held != bool(held):
                        publish("down" if held else "up")
                    return 1
            return user32.CallNextHookEx(None, code, message, address)

        return _install_hook(13, on_ctrl)  # WH_KEYBOARD_LL

    mouse_button = {"mouse4": 1, "xbutton1": 1, "mouse5": 2, "xbutton2": 2}.get(key)
    if mouse_button is None:
        try:
            handle = keyboard.hook_key(key, lambda event: publish(event.event_type), suppress=True)
        except (ValueError, KeyError) as error:
            raise ValueError(f"Invalid hotkey {name!r}. Use one key such as F8, right ctrl or MOUSE5.") from error
        return lambda: keyboard.unhook(handle)

    @_hook_proc
    def on_mouse(code, message, address):
        if code == 0 and message in (0x020B, 0x020C):  # WM_XBUTTONDOWN / UP
            event = c.cast(address, c.POINTER(_MouseEvent)).contents
            if event.mouse_data >> 16 == mouse_button:
                publish("down" if message == 0x020B else "up")
                return 1
        return user32.CallNextHookEx(None, code, message, address)

    return _install_hook(14, on_mouse)  # WH_MOUSE_LL


def _send(hwnd, message, first=0, second=0):
    result = c.c_size_t()
    # SMTO_ABORTIFHUNG | SMTO_BLOCK | SMTO_ERRORONEXIT
    if not user32.SendMessageTimeoutW(hwnd, message, first, second, 0x23, 75, c.byref(result)):
        raise RuntimeError("The text control did not respond")
    return result.value


class InlineEdit:
    """Update only the range inserted at the original caret in a supported control."""

    def __init__(self, hwnd, rich):
        self.hwnd = hwnd
        self.rich = rich
        self.text, (start, end) = self._snapshot()
        if start != end or start * 2 > len(self.text):
            raise ValueError("Inline preview requires a caret without a selection")
        self.start = self.end = start

    @classmethod
    def open(cls, hwnd):
        name = c.create_unicode_buffer(64)
        user32.GetClassNameW(hwnd, name, len(name))
        kind = name.value.lower()
        rich = kind in ("richedit20w", "richedit50w", "richeditd2dpt")
        style = user32.GetWindowLongW(hwnd, -16)  # GWL_STYLE
        if (kind != "edit" and not rich) or not user32.IsWindowUnicode(hwnd) or style & 0x820:
            # ES_PASSWORD | ES_READONLY
            return None
        try:
            return cls(hwnd, rich)
        except (ValueError, RuntimeError):
            return None

    def _selection(self):
        start, end = w.DWORD(), w.DWORD()
        _send(self.hwnd, 0x00B0, c.addressof(start), c.addressof(end))  # EM_GETSEL
        return start.value, end.value

    def _snapshot(self):
        length = _send(self.hwnd, 0x000E)  # WM_GETTEXTLENGTH
        if length > 65535:
            raise ValueError("Text is too long for inline preview")
        buffer = c.create_unicode_buffer(length + 1)
        _send(self.hwnd, 0x000D, len(buffer), c.addressof(buffer))  # WM_GETTEXT
        text = buffer.value
        if self.rich:
            # Rich Edit exports CRLF while selection offsets count one unit per newline.
            text = text.replace("\r\n", "\r")
        return text.encode("utf-16-le", errors="surrogatepass"), self._selection()

    def update(self, text, still_focused):
        previous, selection = self._snapshot()
        if previous != self.text or selection != (self.end, self.end) or not still_focused():
            return False
        replacement = text.encode("utf-16-le")
        start, end = self.start * 2, self.end * 2
        expected = previous[:start] + replacement + previous[end:]
        if expected == previous:
            return True
        if len(expected) > 65535 * 2 or any(mark in text for mark in ("\r", "\n", "\0")):
            return False
        if self.start != self.end:
            _send(self.hwnd, 0x00B1, self.start, self.end)  # EM_SETSEL
            if self._snapshot() != (previous, (self.start, self.end)) or not still_focused():
                return False
        buffer = c.create_unicode_buffer(text)
        _send(self.hwnd, 0x00C2, 1, c.addressof(buffer))  # EM_REPLACESEL, undoable
        new_end = self.start + len(replacement) // 2
        actual, selection = self._snapshot()
        if actual != expected or selection != (new_end, new_end):
            return False
        self.text, self.end = actual, new_end
        return True
