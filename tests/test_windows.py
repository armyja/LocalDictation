import ctypes as c
from ctypes import wintypes as w
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

if sys.platform == "win32":
    from local_dictation import win32


@unittest.skipUnless(sys.platform == "win32", "requires Windows controls")
class WindowsTests(unittest.TestCase):
    def make_edit(self, kind, text):
        create = win32.user32.CreateWindowExW
        create.argtypes = (w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD, c.c_int, c.c_int,
                           c.c_int, c.c_int, w.HWND, w.HMENU, w.HINSTANCE, c.c_void_p)
        create.restype = w.HWND
        win32.user32.DestroyWindow.argtypes = (w.HWND,)
        hwnd = create(0, kind, text, 0x0004, 0, 0, 400, 100, None, None, None, None)
        self.assertTrue(hwnd, c.get_last_error())
        self.addCleanup(win32.user32.DestroyWindow, hwnd)
        return hwnd

    def test_edit_replaces_only_preview_at_utf16_caret(self):
        hwnd = self.make_edit("Edit", "😀尾")
        win32._send(hwnd, 0x00B1, 2, 2)
        edit = win32.InlineEdit.open(hwnd)
        self.assertIsNotNone(edit)
        self.assertTrue(edit.update("中", lambda: True))
        self.assertTrue(edit.update("中文。", lambda: True))
        text, selection = edit._snapshot()
        self.assertEqual(text.decode("utf-16-le"), "😀中文。尾")
        self.assertEqual(selection, (5, 5))

    def test_rich_edit_after_line_break_and_changed_selection(self):
        # Use a separate message loop and process as a real target app would.
        command = "import runpy; runpy.run_path(" + repr(str(Path(__file__).resolve())) + ")['edit_host']()"
        with subprocess.Popen([sys.executable, "-c", command], stdout=subprocess.PIPE, text=True) as host:
            try:
                hwnd = int(host.stdout.readline())
                self.check_rich_edit(hwnd)
            finally:
                host.terminate()

    def check_rich_edit(self, hwnd):
        win32._send(hwnd, 0x00B1, 6, 6)
        edit = win32.InlineEdit.open(hwnd)
        self.assertIsNotNone(edit)
        self.assertTrue(edit.update("预览", lambda: True))
        win32._send(hwnd, 0x00B1, 0, 0)
        self.assertFalse(edit.update("不能覆盖", lambda: True))
        self.assertEqual(edit._snapshot()[0].decode("utf-16-le"), "first\r预览last")

    def test_focus_loss_blocks_an_update(self):
        hwnd = self.make_edit("Edit", "original")
        edit = win32.InlineEdit.open(hwnd)
        self.assertIsNotNone(edit)
        self.assertFalse(edit.update("blocked", lambda: False))
        self.assertEqual(edit._snapshot()[0].decode("utf-16-le"), "original")

    def test_ctrl_and_mouse5_publish_press_and_release(self):
        events = []
        with patch.object(win32, "_install_hook", side_effect=lambda kind, callback: (kind, callback)):
            kind, ctrl = win32.install_hotkey("CTRL", events.append)
            self.assertEqual(kind, 13)
            left = win32._KeyboardEvent(vk=0xA2)
            right = win32._KeyboardEvent(vk=0xA3)
            ctrl(0, 0x0100, c.addressof(left))
            ctrl(0, 0x0100, c.addressof(right))
            ctrl(0, 0x0101, c.addressof(left))
            ctrl(0, 0x0101, c.addressof(right))
            kind, mouse = win32.install_hotkey("MOUSE5", events.append)
            self.assertEqual(kind, 14)
            side = win32._MouseEvent(mouse_data=2 << 16)
            self.assertEqual(mouse(0, 0x020B, c.addressof(side)), 1)
            self.assertEqual(mouse(0, 0x020C, c.addressof(side)), 1)
        self.assertEqual(events, ["down", "up", "down", "up"])


def edit_host():
    c.WinDLL("Msftedit.dll")
    hwnd = WindowsTests().make_edit("RICHEDIT50W", "first\r\nlast")
    print(hwnd, flush=True)
    message = w.MSG()
    user32 = win32.user32
    while user32.GetMessageW(c.byref(message), None, 0, 0) > 0:
        user32.TranslateMessage(c.byref(message))
        user32.DispatchMessageW(c.byref(message))
