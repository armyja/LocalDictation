import ctypes as c
from ctypes import wintypes as w
from contextlib import nullcontext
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

    def test_preview_geometry_stays_inside_the_target(self):
        bounds = (-900, 20, -200, 400)
        self.assertEqual(win32._preview_geometry(bounds, (-250, 90, -249, 110), 1), (-688, 118, 480, 72))
        self.assertEqual(win32._preview_geometry(bounds, (-860, 370, -859, 390), 1), (-860, 290, 480, 72))
        self.assertEqual(win32._preview_geometry(bounds, None, 1), (-892, 320, 480, 72))

    def test_fallback_preview_does_not_activate_and_hides_when_focus_changes(self):
        hwnd = self.make_edit("Edit", "")
        preview = win32.TargetPreview()
        self.addCleanup(preview.close)
        visible = win32.user32.IsWindowVisible
        visible.argtypes = (w.HWND,)
        foreground = win32.user32.GetForegroundWindow
        foreground.restype = w.HWND
        previous = foreground()
        info = win32._GuiThreadInfo(hwndActive=hwnd, hwndFocus=hwnd)
        # SSH's noninteractive window station cannot enable layered-window composition.
        layer = nullcontext() if previous else patch.object(win32.user32, "SetLayeredWindowAttributes", return_value=1)
        with layer, patch.object(win32, "_gui_info", return_value=info):
            preview.show((hwnd, hwnd), "正在识别")
            self.assertTrue(preview.hwnd)
            if previous:
                self.assertTrue(visible(preview.hwnd))
            self.assertTrue(win32.user32.GetWindowLongW(preview.hwnd, -16) & 0x10000000)
            self.assertEqual(preview.text, "正在识别")
            self.assertEqual(foreground(), previous)
            self.assertEqual(win32.user32.GetWindowLongW(preview.hwnd, -20) & 0x08080020, 0x08080020)
            preview.show((hwnd, None), "不应出现")
            self.assertFalse(visible(preview.hwnd))
            self.assertFalse(win32.user32.GetWindowLongW(preview.hwnd, -16) & 0x10000000)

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
