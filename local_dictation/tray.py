"""A Windows notification icon driven by the existing Tk message loop."""

import ctypes as c
from ctypes import wintypes as w

from .tray_visual import icon_resource, tray_is_listening
from .win32 import kernel32, user32


_procedure = c.WINFUNCTYPE(w.LPARAM, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
_notify_message = 0x8001
_version = 4


class _NotifyIcon(c.Structure):
    _fields_ = [("size", w.DWORD), ("window", w.HWND), ("identifier", w.UINT),
                ("flags", w.UINT), ("callback", w.UINT), ("icon", w.HICON),
                ("tip", w.WCHAR * 128), ("state", w.DWORD), ("state_mask", w.DWORD),
                ("info", w.WCHAR * 256), ("version", w.UINT), ("title", w.WCHAR * 64),
                ("info_flags", w.DWORD), ("guid", w.BYTE * 16), ("balloon_icon", w.HICON)]


_notify = c.WinDLL("shell32", use_last_error=True).Shell_NotifyIconW
_notify.argtypes = (w.DWORD, c.POINTER(_NotifyIcon))
_notify.restype = w.BOOL
user32.CreateWindowExW.argtypes = (w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD, c.c_int, c.c_int,
                                  c.c_int, c.c_int, w.HWND, w.HMENU, w.HINSTANCE, c.c_void_p)
user32.CreateWindowExW.restype = w.HWND
user32.DestroyWindow.argtypes = (w.HWND,)
user32.SetWindowLongPtrW.argtypes = (w.HWND, c.c_int, c.c_void_p)
user32.SetWindowLongPtrW.restype = c.c_void_p
user32.CallWindowProcW.argtypes = (c.c_void_p, w.HWND, w.UINT, w.WPARAM, w.LPARAM)
user32.CallWindowProcW.restype = w.LPARAM
user32.RegisterWindowMessageW.argtypes = (w.LPCWSTR,)
user32.LoadIconW.argtypes = (w.HINSTANCE, c.c_void_p)
user32.LoadIconW.restype = w.HICON
user32.CreateIconFromResourceEx.argtypes = (c.c_void_p, w.DWORD, w.BOOL, w.DWORD,
                                            c.c_int, c.c_int, w.UINT)
user32.CreateIconFromResourceEx.restype = w.HICON
user32.DestroyIcon.argtypes = (w.HICON,)
user32.CreatePopupMenu.restype = w.HMENU
user32.DestroyMenu.argtypes = (w.HMENU,)
user32.AppendMenuW.argtypes = (w.HMENU, w.UINT, c.c_size_t, w.LPCWSTR)
user32.TrackPopupMenu.argtypes = (w.HMENU, w.UINT, c.c_int, c.c_int, c.c_int, w.HWND, c.c_void_p)
user32.SetForegroundWindow.argtypes = (w.HWND,)
user32.GetCursorPos.argtypes = (c.POINTER(w.POINT),)
user32.PostMessageW.argtypes = (w.HWND, w.UINT, w.WPARAM, w.LPARAM)


class TrayIcon:
    def __init__(self, publish):
        self.publish = publish
        self.idle_icon = self._create_icon(False)
        self.listening_icon = self._create_icon(True)
        if not self.idle_icon or not self.listening_icon:
            if self.idle_icon:
                user32.DestroyIcon(self.idle_icon)
            if self.listening_icon:
                user32.DestroyIcon(self.listening_icon)
            raise c.WinError(c.get_last_error())
        self.listening = False
        self.window = user32.CreateWindowExW(0, "STATIC", "LocalDictation Tray", 0x80000000,
                                              0, 0, 0, 0, None, None, kernel32.GetModuleHandleW(None), None)
        if not self.window:
            user32.DestroyIcon(self.idle_icon)
            user32.DestroyIcon(self.listening_icon)
            raise c.WinError(c.get_last_error())
        self.taskbar_created = user32.RegisterWindowMessageW("TaskbarCreated")
        self.modern_callbacks = False
        self.callback = _procedure(self._dispatch)
        self.previous_proc = user32.SetWindowLongPtrW(self.window, -4, c.cast(self.callback, c.c_void_p))
        self.data = _NotifyIcon(size=c.sizeof(_NotifyIcon), window=self.window, identifier=1,
                                flags=0x87, callback=_notify_message,
                                icon=self.idle_icon, tip="LocalDictation")
        if not self.previous_proc or not self._add():
            self.close()
            raise RuntimeError("无法创建 LocalDictation 托盘图标")

    @staticmethod
    def _create_icon(listening):
        resource = icon_resource(listening)
        buffer = c.create_string_buffer(resource)
        return user32.CreateIconFromResourceEx(c.cast(buffer, c.c_void_p), len(resource), True,
                                                0x00030000, 32, 32, 0)

    def _add(self):
        if not _notify(0, c.byref(self.data)):  # NIM_ADD
            return False
        self.data.version = _version
        self.modern_callbacks = bool(_notify(4, c.byref(self.data)))  # NIM_SETVERSION
        return True

    def _dispatch(self, hwnd, message, first, second):
        if message == _notify_message:
            expected = 0x007B if self.modern_callbacks else 0x0205  # WM_CONTEXTMENU / WM_RBUTTONUP
            if second & 0xFFFF == expected:
                self.publish("traymenu")
            return 0
        if message == self.taskbar_created:
            self._add()
            return 0
        return user32.CallWindowProcW(self.previous_proc, hwnd, message, first, second)

    def status(self, text):
        self.data.tip = ("LocalDictation · " + text)[:63]
        listening = tray_is_listening(text)
        if listening != self.listening:
            self.listening = listening
            self.data.icon = self.listening_icon if listening else self.idle_icon
        _notify(1, c.byref(self.data))  # NIM_MODIFY

    def menu(self, status, *, elevated=False):
        menu = user32.CreatePopupMenu()
        if not menu:
            return None
        entries = {
            1: "设置",
            2: "管理员模式已启用（退出后正常启动）" if elevated else "以管理员身份重新启动",
            3: "退出 LocalDictation",
        }
        try:
            user32.AppendMenuW(menu, 0x0001, 0, status[:100])  # disabled status line
            user32.AppendMenuW(menu, 0x0800, 0, None)
            for number, label in entries.items():
                flags = 0x0003 if elevated and number == 2 else 0  # MF_GRAYED | MF_DISABLED
                user32.AppendMenuW(menu, flags, number, label)
            point = w.POINT()
            user32.GetCursorPos(c.byref(point))
            user32.SetForegroundWindow(self.window)
            return user32.TrackPopupMenu(menu, 0x0182, point.x, point.y, 0, self.window, None)
        finally:
            user32.PostMessageW(self.window, 0, 0, 0)  # WM_NULL lets the menu dismiss normally.
            user32.DestroyMenu(menu)

    def notify(self, title, message):
        previous_flags = self.data.flags
        try:
            self.data.title = title[:63]
            self.data.info = message[:255]
            self.data.info_flags = 1  # NIIF_INFO
            self.data.flags = previous_flags | 0x10  # NIF_INFO
            _notify(1, c.byref(self.data))  # NIM_MODIFY
        finally:
            self.data.flags = previous_flags

    def close(self):
        if self.window:
            _notify(2, c.byref(self.data))  # NIM_DELETE
            if self.previous_proc:
                user32.SetWindowLongPtrW(self.window, -4, self.previous_proc)
            user32.DestroyWindow(self.window)
            self.window = None
            if self.idle_icon:
                user32.DestroyIcon(self.idle_icon)
                self.idle_icon = None
            if self.listening_icon:
                user32.DestroyIcon(self.listening_icon)
                self.listening_icon = None
