"""Windows push-to-talk hooks and keyboard-based dictation output."""

import ctypes as c
from ctypes import wintypes as w


user32 = c.WinDLL("user32", use_last_error=True)
kernel32 = c.WinDLL("kernel32", use_last_error=True)
advapi32 = c.WinDLL("advapi32", use_last_error=True)
_hook_proc = c.WINFUNCTYPE(w.LPARAM, c.c_int, w.WPARAM, w.LPARAM)
_input_tag = 0x4C444943  # Identify this app's own injected keyboard events.


class _MouseEvent(c.Structure):
    _fields_ = [("point", w.POINT), ("data", w.DWORD), ("flags", w.DWORD),
                ("time", w.DWORD), ("extra", c.c_size_t)]


class _KeyboardEvent(c.Structure):
    _fields_ = [("vk", w.DWORD), ("scan", w.DWORD), ("flags", w.DWORD),
                ("time", w.DWORD), ("extra", c.c_size_t)]


class _MouseInput(c.Structure):
    _fields_ = [("dx", w.LONG), ("dy", w.LONG), ("data", w.DWORD), ("flags", w.DWORD),
                ("time", w.DWORD), ("extra", c.c_size_t)]


class _KeyInput(c.Structure):
    _fields_ = [("vk", w.WORD), ("scan", w.WORD), ("flags", w.DWORD),
                ("time", w.DWORD), ("extra", c.c_size_t)]


class _InputUnion(c.Union):
    # MOUSEINPUT determines the union size on Windows x64.
    _fields_ = [("key", _KeyInput), ("mouse", _MouseInput)]


class _Input(c.Structure):
    _anonymous_ = ("value",)
    _fields_ = [("kind", w.DWORD), ("value", _InputUnion)]


class _GuiThreadInfo(c.Structure):
    _fields_ = [("cbSize", w.DWORD), ("flags", w.DWORD), ("hwndActive", w.HWND),
                ("hwndFocus", w.HWND), ("hwndCapture", w.HWND), ("hwndMenuOwner", w.HWND),
                ("hwndMoveSize", w.HWND), ("hwndCaret", w.HWND), ("rcCaret", w.RECT)]


class _SidAndAttributes(c.Structure):
    _fields_ = [("sid", c.c_void_p), ("attributes", w.DWORD)]


class _TokenMandatoryLabel(c.Structure):
    _fields_ = [("label", _SidAndAttributes)]


user32.GetGUIThreadInfo.argtypes = (w.DWORD, c.POINTER(_GuiThreadInfo))
user32.GetAncestor.argtypes = (w.HWND, w.UINT)
user32.GetAncestor.restype = w.HWND
user32.GetAsyncKeyState.argtypes = (c.c_int,)
user32.GetAsyncKeyState.restype = c.c_short
user32.SendInput.argtypes = (w.UINT, c.POINTER(_Input), c.c_int)
user32.SendInput.restype = w.UINT
user32.GetClassNameW.argtypes = (w.HWND, w.LPWSTR, c.c_int)
user32.IsWindowUnicode.argtypes = (w.HWND,)
user32.GetWindowLongW.argtypes = (w.HWND, c.c_int)
user32.SendMessageTimeoutW.argtypes = (w.HWND, w.UINT, w.WPARAM, w.LPARAM, w.UINT, w.UINT,
                                     c.POINTER(c.c_size_t))
user32.SendMessageTimeoutW.restype = w.LPARAM
user32.SetWindowsHookExW.argtypes = (c.c_int, _hook_proc, w.HINSTANCE, w.DWORD)
user32.SetWindowsHookExW.restype = w.HHOOK
user32.CallNextHookEx.argtypes = (w.HHOOK, c.c_int, w.WPARAM, w.LPARAM)
user32.CallNextHookEx.restype = w.LPARAM
user32.UnhookWindowsHookEx.argtypes = (w.HHOOK,)
user32.GetForegroundWindow.restype = w.HWND
user32.GetWindowThreadProcessId.argtypes = (w.HWND, c.POINTER(w.DWORD))
user32.GetCursorPos.argtypes = (c.POINTER(w.POINT),)
user32.ClientToScreen.argtypes = (w.HWND, c.POINTER(w.POINT))
user32.GetWindowRect.argtypes = (w.HWND, c.POINTER(w.RECT))
kernel32.GetModuleHandleW.argtypes = (w.LPCWSTR,)
kernel32.GetModuleHandleW.restype = w.HMODULE
kernel32.OpenProcess.argtypes = (w.DWORD, w.BOOL, w.DWORD)
kernel32.OpenProcess.restype = w.HANDLE
kernel32.CloseHandle.argtypes = (w.HANDLE,)
kernel32.QueryFullProcessImageNameW.argtypes = (w.HANDLE, w.DWORD, w.LPWSTR, c.POINTER(w.DWORD))
kernel32.QueryFullProcessImageNameW.restype = w.BOOL
kernel32.GetCurrentProcess.restype = w.HANDLE
advapi32.OpenProcessToken.argtypes = (w.HANDLE, w.DWORD, c.POINTER(w.HANDLE))
advapi32.OpenProcessToken.restype = w.BOOL
advapi32.GetTokenInformation.argtypes = (w.HANDLE, c.c_int, c.c_void_p, w.DWORD,
                                          c.POINTER(w.DWORD))
advapi32.GetTokenInformation.restype = w.BOOL
advapi32.GetSidSubAuthorityCount.argtypes = (c.c_void_p,)
advapi32.GetSidSubAuthorityCount.restype = c.POINTER(w.BYTE)
advapi32.GetSidSubAuthority.argtypes = (c.c_void_p, w.DWORD)
advapi32.GetSidSubAuthority.restype = c.POINTER(w.DWORD)


def focused_target():
    info = _GuiThreadInfo(cbSize=c.sizeof(_GuiThreadInfo))
    if user32.GetGUIThreadInfo(0, c.byref(info)) and info.hwndActive and info.hwndFocus:
        return info.hwndActive, info.hwndFocus
    return None


def root_window(hwnd):
    return user32.GetAncestor(hwnd, 2)  # GA_ROOT


def foreground_process_id():
    process = w.DWORD()
    if window := user32.GetForegroundWindow():
        user32.GetWindowThreadProcessId(window, c.byref(process))
    return process.value


def foreground_process_name():
    """Return lowercase executable basename of the foreground window, or ''."""
    pid = foreground_process_id()
    if not pid:
        return ""
    handle = kernel32.OpenProcess(0x1000, False, pid)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not handle:
        return ""
    try:
        size = w.DWORD(260)
        buf = c.create_unicode_buffer(size.value)
        if kernel32.QueryFullProcessImageNameW(handle, 0, buf, c.byref(size)):
            path = buf.value.replace("/", "\\")
            return path.rsplit("\\", 1)[-1].lower()
    finally:
        kernel32.CloseHandle(handle)
    return ""


def _token_integrity_level(token):
    required = w.DWORD()
    advapi32.GetTokenInformation(token, 25, None, 0, c.byref(required))  # TokenIntegrityLevel
    if not required.value:
        return None
    buffer = c.create_string_buffer(required.value)
    if not advapi32.GetTokenInformation(token, 25, buffer, required.value, c.byref(required)):
        return None
    label = c.cast(buffer, c.POINTER(_TokenMandatoryLabel)).contents
    if not label.label.sid:
        return None
    count = advapi32.GetSidSubAuthorityCount(label.label.sid)
    if not count or not count.contents.value:
        return None
    rid = advapi32.GetSidSubAuthority(label.label.sid, count.contents.value - 1)
    return int(rid.contents.value) if rid else None


def current_integrity_level():
    """Return this process' mandatory integrity RID, or None if Windows denies the query."""
    token = w.HANDLE()
    if not advapi32.OpenProcessToken(kernel32.GetCurrentProcess(), 0x0008, c.byref(token)):
        return None
    try:
        return _token_integrity_level(token)
    finally:
        kernel32.CloseHandle(token)


def window_integrity_level(hwnd):
    """Return a window owner's integrity RID, or None if it cannot be queried."""
    process = w.DWORD()
    if not hwnd or not user32.GetWindowThreadProcessId(hwnd, c.byref(process)) or not process.value:
        return None
    handle = kernel32.OpenProcess(0x1000, False, process.value)  # PROCESS_QUERY_LIMITED_INFORMATION
    if not handle:
        return None
    token = w.HANDLE()
    try:
        if not advapi32.OpenProcessToken(handle, 0x0008, c.byref(token)):
            return None
        try:
            return _token_integrity_level(token)
        finally:
            kernel32.CloseHandle(token)
    finally:
        kernel32.CloseHandle(handle)


class UIPIBlocked(RuntimeError):
    """SendInput was rejected because the foreground app has a higher integrity level."""


def _target_is_higher_integrity():
    target = focused_target()
    if target is None:
        return False
    own_level = current_integrity_level()
    target_level = window_integrity_level(target[0])
    # System/secure-desktop targets must not be presented as fixable by normal elevation.
    return (own_level is not None and target_level is not None
            and 0x3000 <= target_level < 0x4000 and target_level > own_level)


def cursor_pos():
    point = w.POINT()
    if user32.GetCursorPos(c.byref(point)):
        return point.x, point.y
    return None


def _install_hook(kind, callback):
    handle = user32.SetWindowsHookExW(kind, callback, kernel32.GetModuleHandleW(None), 0)
    if not handle:
        raise c.WinError(c.get_last_error())

    def unhook(_keepalive=callback):
        user32.UnhookWindowsHookEx(handle)

    return unhook


def install_hotkey(name, publish, extra_hotkeys=None, *, capture_side=None, capture_key=None,
                   capture_correction=None):
    import keyboard

    mouse, ctrl, scans = {}, {}, {}
    held = {}
    captured = set()
    captured_keys = set()
    for action, key in {"": name, **(extra_hotkeys or {})}.items():
        key = key.strip().lower()
        button = {"mouse4": 1, "xbutton1": 1, "mouse5": 2, "xbutton2": 2}.get(key)
        ctrl_codes = {"ctrl": (0xA2, 0xA3), "left ctrl": (0xA2,), "right ctrl": (0xA3,)}.get(key)
        if button:
            mapping, codes = mouse, (button,)
        elif ctrl_codes:
            mapping, codes = ctrl, ctrl_codes
        else:
            try:
                mapping, codes = scans, keyboard.key_to_scan_codes(key)
            except (ValueError, KeyError) as error:
                raise ValueError(f"Invalid hotkey {key!r}. Use F8, right ctrl or MOUSE5.") from error
        if any(code in mapping for code in codes):
            raise ValueError("听写、纠错和模板需要不同的快捷键")
        mapping.update(dict.fromkeys(codes, action))
        held[action] = set()

    def transition(action, code, down):
        keys = held[action]
        was_held = bool(keys)
        if down:
            keys.add(code)
        else:
            keys.discard(code)
        if was_held != bool(keys):
            publish(action + ("down" if keys else "up"))

    @_hook_proc
    def on_key(code, message, address):
        if code == 0 and message in (0x100, 0x101, 0x104, 0x105):
            event = c.cast(address, c.POINTER(_KeyboardEvent)).contents
            down = message in (0x100, 0x104)
            if not down and event.vk in captured_keys:
                captured_keys.discard(event.vk)
                return 1
            if down and event.vk in captured_keys:
                return 1
            key_name = (f"F{event.vk - 0x6F}" if 0x70 <= event.vk <= 0x7B
                        else "right ctrl" if event.vk == 0xA3 else "")
            if down and key_name and capture_key and capture_key(key_name):
                captured_keys.add(event.vk)
                return 1
            if down and capture_correction and capture_correction(event.vk):
                captured_keys.add(event.vk)
                return 1
            if not (event.flags & 0x10 and event.extra == _input_tag):
                action = ctrl.get(event.vk, scans.get(event.scan or -event.vk))
                if action is not None:
                    transition(action, event.vk, down)
                    return 1
                if down:
                    publish("shift" if event.vk in (0x10, 0xA0, 0xA1) else "interrupt")
        return user32.CallNextHookEx(None, code, message, address)

    @_hook_proc
    def on_mouse(code, message, address):
        if code == 0:
            if message in (0x20B, 0x20C):  # WM_XBUTTONDOWN / UP
                event = c.cast(address, c.POINTER(_MouseEvent)).contents
                button = event.data >> 16
                down = message == 0x20B
                if not down and button in captured:
                    captured.discard(button)
                    return 1
                if down and capture_side and button in (1, 2) and capture_side(f"MOUSE{button + 3}"):
                    captured.add(button)
                    return 1
                if button in mouse:
                    if mouse[button] == "":
                        if down and button not in held[""] and button not in held.get("retry", ()):
                            if (user32.GetAsyncKeyState(0x10) & 0x8000 and not any(
                                user32.GetAsyncKeyState(vk) & 0x8000 for vk in (0x11, 0x12, 0x5B, 0x5C)
                            )):
                                held.setdefault("retry", set()).add(button)
                                publish("retrydown")
                                return 1
                        if button in held.get("retry", ()):
                            if not down:
                                transition("retry", button, False)
                            return 1
                    transition(mouse[button], button, down)
                    return 1
            if message in (0x201, 0x204, 0x207, 0x20B):  # Button down, including the other side key.
                publish("interrupt")
        return user32.CallNextHookEx(None, code, message, address)

    unhook_key = _install_hook(13, on_key)  # WH_KEYBOARD_LL
    try:
        unhook_mouse = _install_hook(14, on_mouse)  # WH_MOUSE_LL
    except OSError:
        unhook_key()
        raise

    def unhook():
        unhook_mouse()
        unhook_key()

    return unhook


def send_typing_delta(backspaces, suffix, still_focused):
    if not backspaces and not suffix:
        return
    if any(user32.GetAsyncKeyState(key) & 0x8000 for key in (0x10, 0x11, 0x12, 0x5B, 0x5C)):
        raise RuntimeError("检测到组合键，已停止上屏")
    utf16 = suffix.encode("utf-16-le")
    units = [int.from_bytes(utf16[index:index + 2], "little") for index in range(0, len(utf16), 2)]
    events = (_Input * (2 * (backspaces + len(units))))()
    for index in range(backspaces):
        events[index * 2] = _Input(1, _InputUnion(key=_KeyInput(0x08, 0, 0, 0, _input_tag)))
        events[index * 2 + 1] = _Input(1, _InputUnion(key=_KeyInput(0x08, 0, 2, 0, _input_tag)))
    for index, unit in enumerate(units, start=backspaces):
        events[index * 2] = _Input(1, _InputUnion(key=_KeyInput(0, unit, 4, 0, _input_tag)))
        events[index * 2 + 1] = _Input(1, _InputUnion(key=_KeyInput(0, unit, 6, 0, _input_tag)))
    if not still_focused():
        raise RuntimeError("输入焦点已变化，已停止上屏")
    accepted = user32.SendInput(len(events), events, c.sizeof(_Input))
    if accepted != len(events):
        if accepted < len(events) and accepted % 2:
            # Complete the interrupted key pair without retrying the edit.
            release = events[accepted]
            user32.SendInput(1, c.byref(release), c.sizeof(_Input))
        if accepted == 0 and _target_is_higher_integrity():
            raise UIPIBlocked(
                "目标输入框以管理员权限运行，Windows 阻止了普通权限版上屏。 "
                "请从 LocalDictation 托盘菜单选择“以管理员身份重新启动”后再试。"
            )
        raise RuntimeError("Windows 未接受完整的键盘输入，已停止上屏")


def send_copy(target):
    if any(user32.GetAsyncKeyState(key) & 0x8000 for key in (0x10, 0x11, 0x12, 0x5B, 0x5C)):
        return False
    pairs = ((0x11, 0), (0x43, 0), (0x43, 2), (0x11, 2))  # Ctrl+C
    events = (_Input * len(pairs))(*(_Input(1, _InputUnion(key=_KeyInput(key, 0, flags, 0, _input_tag)))
                                    for key, flags in pairs))
    if focused_target() != target:
        return False
    accepted = user32.SendInput(len(events), events, c.sizeof(_Input))
    if 0 < accepted < len(events):
        cleanup = (_Input * 2)(events[2], events[3])
        user32.SendInput(2, cleanup, c.sizeof(_Input))
    return accepted >= 2


def _send(hwnd, message, first=0, second=0):
    result = c.c_size_t()
    if not user32.SendMessageTimeoutW(hwnd, message, first, second, 0x23, 75, c.byref(result)):
        raise RuntimeError("无法读取目标输入框")
    return result.value


class PasswordControl(RuntimeError):
    pass


class NativeEditGuard:
    """Read back text when the editor exposes ordinary Win32 edit messages."""

    def __init__(self, hwnd, rich):
        self.hwnd = hwnd
        self.rich = rich
        self.initial = self._snapshot()
        text, start, end = self.initial
        if not start <= end <= len(text) // 2:
            raise RuntimeError("无法核对目标输入框的光标")
        self.prefix = text[:start * 2]
        self.suffix = text[end * 2:]
        self.start = start

    @classmethod
    def open(cls, hwnd):
        name = c.create_unicode_buffer(64)
        user32.GetClassNameW(hwnd, name, len(name))
        kind = name.value.lower()
        rich = kind in ("richedit20w", "richedit50w", "richeditd2dpt")
        if (kind != "edit" and not rich) or not user32.IsWindowUnicode(hwnd):
            return None
        style = user32.GetWindowLongW(hwnd, -16)
        if style & 0x20:  # ES_PASSWORD
            raise PasswordControl("密码框不会读取选区或写入听写")
        if style & 0x800:  # ES_READONLY
            raise RuntimeError("当前输入框不接受听写")
        return cls(hwnd, rich)

    def _snapshot(self):
        length = _send(self.hwnd, 0x000E)  # WM_GETTEXTLENGTH
        if length > 1_000_000:
            raise RuntimeError("目标文本太长，无法核对上屏位置")
        buffer = c.create_unicode_buffer(length + 1)
        _send(self.hwnd, 0x000D, len(buffer), c.addressof(buffer))  # WM_GETTEXT
        text = buffer.value.replace("\r\n", "\r") if self.rich else buffer.value
        start, end = w.DWORD(), w.DWORD()
        _send(self.hwnd, 0x00B0, c.addressof(start), c.addressof(end))  # EM_GETSEL
        return text.encode("utf-16-le", errors="surrogatepass"), start.value, end.value

    def matches(self, typed):
        if typed is None:
            return self._snapshot() == self.initial
        emitted = typed.encode("utf-16-le")
        caret = self.start + len(emitted) // 2
        return self._snapshot() == (self.prefix + emitted + self.suffix, caret, caret)

    def replace_last(self, previous, replacement, still_focused):
        if not still_focused() or not self.matches(previous):
            raise RuntimeError("上次文字或光标已变化，已取消重说")
        end = self.start + len(previous.encode("utf-16-le")) // 2
        _send(self.hwnd, 0x00B1, self.start, end)  # EM_SETSEL
        selected = self.prefix + previous.encode("utf-16-le") + self.suffix
        if not still_focused() or self._snapshot() != (selected, self.start, end):
            raise RuntimeError("无法核对上次文字的选区，已取消重说")
        buffer = c.create_unicode_buffer(replacement)
        _send(self.hwnd, 0x00C2, 1, c.addressof(buffer))  # EM_REPLACESEL, allow undo
        if not self.matches(replacement):
            raise RuntimeError("输入框未接受完整的重说结果")

    def revised_text(self):
        text, start, end = self._snapshot()
        right = len(text) - len(self.suffix)
        if (right < len(self.prefix) or not text.startswith(self.prefix) or
                not text.endswith(self.suffix) or not self.start <= start <= end <= right // 2):
            return None
        return text[len(self.prefix):right].decode("utf-16-le", errors="replace")

    def selected_text(self):
        text, start, end = self.initial
        return text[start * 2:end * 2].decode("utf-16-le", errors="replace")

    def replace_selection(self, expected, replacement):
        """Replace only the selection captured at F9 if the target control is unchanged."""
        if not expected or not replacement:
            raise RuntimeError("原词和改正文本都不能为空")
        if self._snapshot() != self.initial:
            raise RuntimeError("目标文本在纠错期间已变化，已取消本次替换")
        current = self.selected_text()
        if current != expected:
            raise RuntimeError("选中的原词已变化，已取消本次替换")
        text, start, end = self.initial
        if end <= start:
            raise RuntimeError("没有可安全替换的选中文字")
        buffer = c.create_unicode_buffer(replacement)
        _send(self.hwnd, 0x00C2, 1, c.addressof(buffer))  # EM_REPLACESEL, allow undo
        updated = text[:start * 2] + replacement.encode("utf-16-le") + text[end * 2:]
        caret = start + len(replacement.encode("utf-16-le")) // 2
        if self._snapshot() != (updated, caret, caret):
            raise RuntimeError("输入框未接受完整的纠错文本")

    def nearby_text(self):
        left, right = self.nearby_parts()
        return left + right

    def nearby_parts(self):
        left = self.prefix[-1536:].decode("utf-16-le", errors="replace")
        right = self.suffix[:512].decode("utf-16-le", errors="replace")
        return left, right

    def selection_rect(self):
        """Return an approximate screen rectangle (x, y, w, h) for the captured selection."""
        try:
            _, start, end = self.initial
            pos = _send(self.hwnd, 0x00D6, max(0, start))  # EM_POSFROMCHAR
            x = c.c_short(pos & 0xFFFF).value
            y = c.c_short((pos >> 16) & 0xFFFF).value
            if x == -1 and y == -1:
                return None
            point = w.POINT(x, y)
            if not user32.ClientToScreen(self.hwnd, c.byref(point)):
                return None
            width = 40
            if end > start:
                end_pos = _send(self.hwnd, 0x00D6, end)
                ex = c.c_short(end_pos & 0xFFFF).value
                ey = c.c_short((end_pos >> 16) & 0xFFFF).value
                if (ex, ey) != (-1, -1) and ey == y and ex > x:
                    width = max(20, ex - x)
            return (int(point.x), int(point.y), int(width), 22)
        except RuntimeError:
            return None
