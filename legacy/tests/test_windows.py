import ctypes as c
from ctypes import wintypes as w
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from time import monotonic, sleep
import unittest
from unittest.mock import patch

if sys.platform == "win32":
    from local_dictation import win32


@unittest.skipUnless(sys.platform == "win32", "requires Windows controls")
class WindowsTests(unittest.TestCase):
    def focus_window(self, hwnd):
        user32 = win32.user32
        user32.SetForegroundWindow.argtypes = (w.HWND,)
        user32.AttachThreadInput.argtypes = (w.DWORD, w.DWORD, w.BOOL)
        previous = user32.GetForegroundWindow()
        if not previous or previous == hwnd:
            user32.SetForegroundWindow(hwnd)
            return
        self.addCleanup(user32.SetForegroundWindow, previous)
        if user32.SetForegroundWindow(hwnd):
            return
        foreground_thread = user32.GetWindowThreadProcessId(previous, None)
        current_thread = win32.kernel32.GetCurrentThreadId()
        if foreground_thread != current_thread and user32.AttachThreadInput(current_thread, foreground_thread, True):
            try:
                user32.SetForegroundWindow(hwnd)
            finally:
                user32.AttachThreadInput(current_thread, foreground_thread, False)

    def make_edit(self, text, visible=False):
        create = win32.user32.CreateWindowExW
        create.argtypes = (w.DWORD, w.LPCWSTR, w.LPCWSTR, w.DWORD, c.c_int, c.c_int,
                           c.c_int, c.c_int, w.HWND, w.HMENU, w.HINSTANCE, c.c_void_p)
        create.restype = w.HWND
        win32.user32.DestroyWindow.argtypes = (w.HWND,)
        style = 0x10800000 if visible else 0
        hwnd = create(0, "Edit", text, style, 40, 40, 400, 80, None, None, None, None)
        self.assertTrue(hwnd, c.get_last_error())
        self.addCleanup(win32.user32.DestroyWindow, hwnd)
        return hwnd

    def test_guard_checks_original_selection_and_detects_changes(self):
        hwnd = self.make_edit("😀选尾")
        win32._send(hwnd, 0xB1, 2, 3)  # Select only the character before the suffix.
        guard = win32.NativeEditGuard.open(hwnd)
        self.assertTrue(guard.matches(None))
        self.assertFalse(guard.matches(""))
        text = c.create_unicode_buffer("中文")
        win32._send(hwnd, 0xC2, 1, c.addressof(text))
        self.assertTrue(guard.matches("中文"))
        win32._send(hwnd, 0xB1, 1, 1)
        self.assertFalse(guard.matches("中文"))

    def test_password_control_is_rejected_before_reading_its_text(self):
        hwnd = self.make_edit("")
        win32.user32.SetWindowLongW(hwnd, -16, 0x20)  # ES_PASSWORD
        with patch.object(win32.NativeEditGuard, "_snapshot") as snapshot:
            with self.assertRaises(win32.PasswordControl):
                win32.NativeEditGuard.open(hwnd)
        snapshot.assert_not_called()

    def test_caret_context_is_bounded_to_nearby_text(self):
        hwnd = self.make_edit("前" * 2000 + "后" * 1000)
        win32._send(hwnd, 0xB1, 2000, 2000)
        guard = win32.NativeEditGuard.open(hwnd)
        left, right = guard.nearby_parts()
        self.assertEqual(left, "前" * 768)  # 1536 UTF-16 bytes
        self.assertEqual(right, "后" * 256)  # 512 UTF-16 bytes

    def test_keyboard_batch_contains_only_backspaces_and_utf16(self):
        captured = []

        def send(count, events, size):
            self.assertEqual(size, 40)
            for index in range(count):
                key = events[index].key
                self.assertEqual(key.extra, win32._input_tag)
                captured.append((key.vk, key.scan, key.flags))
            return count

        with patch.object(win32.user32, "SendInput", side_effect=send), \
             patch.object(win32.user32, "GetAsyncKeyState", return_value=0):
            win32.send_typing_delta(1, "中😀", lambda: True)
        self.assertEqual(captured, [(8, 0, 0), (8, 0, 2), (0, 0x4E2D, 4), (0, 0x4E2D, 6),
                                    (0, 0xD83D, 4), (0, 0xD83D, 6), (0, 0xDE00, 4), (0, 0xDE00, 6)])

    def test_focus_check_and_partial_key_release(self):
        with patch.object(win32.user32, "SendInput", return_value=1) as send, \
             patch.object(win32.user32, "GetAsyncKeyState", return_value=0):
            with self.assertRaises(RuntimeError):
                win32.send_typing_delta(1, "字", lambda: False)
            send.assert_not_called()
            with self.assertRaises(RuntimeError):
                win32.send_typing_delta(1, "字", lambda: True)
            self.assertEqual(send.call_count, 2)
            count, release, _ = send.call_args.args
            self.assertEqual(count, 1)
            self.assertEqual(c.cast(release, c.POINTER(win32._Input)).contents.key.flags, 2)

    def test_zero_sendinput_to_higher_integrity_target_reports_uipi(self):
        with patch.object(win32.user32, "SendInput", return_value=0), \
             patch.object(win32.user32, "GetAsyncKeyState", return_value=0), \
             patch.object(win32, "_target_is_higher_integrity", return_value=True):
            with self.assertRaisesRegex(win32.UIPIBlocked, "管理员权限"):
                win32.send_typing_delta(0, "测试", lambda: True)

    def test_ctrl_mouse_and_manual_input_hooks(self):
        events = []
        callbacks = {}

        def install(kind, callback):
            callbacks[kind] = callback
            return lambda: None

        with patch.object(win32, "_install_hook", side_effect=install), \
             patch.object(win32.user32, "CallNextHookEx", return_value=0):
            win32.install_hotkey("CTRL", events.append)
            ctrl = callbacks[13]
            left = win32._KeyboardEvent(vk=0xA2)
            right = win32._KeyboardEvent(vk=0xA3)
            ctrl(0, 0x0100, c.addressof(left))
            ctrl(0, 0x0100, c.addressof(right))
            ctrl(0, 0x0101, c.addressof(left))
            ctrl(0, 0x0101, c.addressof(right))
            own = win32._KeyboardEvent(vk=8, flags=0x10, extra=win32._input_tag)
            ctrl(0, 0x0100, c.addressof(own))
            ctrl(0, 0x0100, c.addressof(win32._KeyboardEvent(vk=8)))
            win32.install_hotkey("MOUSE5", events.append)
            mouse = callbacks[14]
            side = win32._MouseEvent(data=2 << 16)
            self.assertEqual(mouse(0, 0x020B, c.addressof(side)), 1)
            self.assertEqual(mouse(0, 0x020C, c.addressof(side)), 1)
            mouse(0, 0x0201, 0)
        self.assertEqual(events, ["down", "up", "interrupt", "down", "up", "interrupt"])

    def test_learning_and_snippet_have_distinct_hotkey_events(self):
        events, callbacks = [], {}

        def install(kind, callback):
            callbacks[kind] = callback
            return lambda: None

        with patch.object(win32, "_install_hook", side_effect=install):
            win32.install_hotkey("F8", events.append, {"learn": "right ctrl", "snippet": "MOUSE5"})
            ctrl = win32._KeyboardEvent(vk=0xA3)
            side = win32._MouseEvent(data=2 << 16)
            callbacks[13](0, 0x0100, c.addressof(ctrl))
            callbacks[13](0, 0x0101, c.addressof(ctrl))
            callbacks[14](0, 0x020B, c.addressof(side))
            callbacks[14](0, 0x020C, c.addressof(side))
            with self.assertRaises(ValueError):
                win32.install_hotkey("MOUSE5", events.append, {"snippet": "xbutton2"})
        self.assertEqual(events, ["learndown", "learnup", "snippetdown", "snippetup"])

    def test_trigger_settings_capture_a_side_press_and_its_release(self):
        events = []
        capture = unittest.mock.Mock(side_effect=[True, False, False])
        with patch.object(win32, "_install_hook") as install, \
             patch.object(win32.user32, "CallNextHookEx", return_value=0):
            win32.install_hotkey("MOUSE5", events.append, capture_side=capture)
            mouse = install.call_args.args[1]
            side4 = win32._MouseEvent(data=1 << 16)
            side5 = win32._MouseEvent(data=2 << 16)
            self.assertEqual(mouse(0, 0x020B, c.addressof(side4)), 1)
            self.assertEqual(mouse(0, 0x020C, c.addressof(side4)), 1)
            self.assertEqual(mouse(0, 0x020B, c.addressof(side4)), 0)
            self.assertEqual(mouse(0, 0x020C, c.addressof(side4)), 0)
            self.assertEqual(mouse(0, 0x020B, c.addressof(side5)), 1)
            self.assertEqual(mouse(0, 0x020C, c.addressof(side5)), 1)
        self.assertEqual([call.args[0] for call in capture.call_args_list], ["MOUSE4", "MOUSE4", "MOUSE5"])
        self.assertEqual(events, ["interrupt", "down", "up"])

    def test_shift_side_button_retry_keeps_its_release_when_shift_is_released_first(self):
        events = []
        with patch.object(win32, "_install_hook") as install, \
             patch.object(win32.user32, "GetAsyncKeyState", side_effect=lambda key: 0x8000 if key == 0x10 else 0) as state:
            win32.install_hotkey("MOUSE5", events.append)
            mouse = install.call_args.args[1]
            button = win32._MouseEvent(data=2 << 16)
            self.assertEqual(mouse(0, 0x020B, c.addressof(button)), 1)
            state.side_effect = None
            state.return_value = 0
            self.assertEqual(mouse(0, 0x020C, c.addressof(button)), 1)
            mouse(0, 0x020B, c.addressof(button))
            mouse(0, 0x020C, c.addressof(button))
        self.assertEqual(events, ["retrydown", "retryup", "down", "up"])

    def test_retry_replaces_only_the_verified_span_and_leaves_other_edits_alone(self):
        hwnd = self.make_edit("前旧后")
        win32._send(hwnd, 0xB1, 1, 2)
        guard = win32.NativeEditGuard.open(hwnd)
        original = c.create_unicode_buffer("原稿😀")
        win32._send(hwnd, 0xC2, 1, c.addressof(original))
        with self.assertRaises(RuntimeError):
            guard.replace_last("原稿😀", "新稿", lambda: False)
        self.assertTrue(guard.matches("原稿😀"))
        guard.replace_last("原稿😀", "新稿", lambda: True)
        self.assertEqual(guard._snapshot()[0].decode("utf-16-le"), "前新稿后")
        win32._send(hwnd, 0xB1, 0, 0)
        with self.assertRaises(RuntimeError):
            guard.replace_last("新稿", "无效", lambda: True)
        self.assertEqual(guard._snapshot()[0].decode("utf-16-le"), "前新稿后")
        win32._send(hwnd, 0x00B1, 1, 3)
        changed = c.create_unicode_buffer("手改")
        win32._send(hwnd, 0x00C2, 1, c.addressof(changed))
        with self.assertRaises(RuntimeError):
            guard.replace_last("新稿", "无效", lambda: True)
        self.assertEqual(guard._snapshot()[0].decode("utf-16-le"), "前手改后")

    @unittest.skipUnless(os.getenv("LOCAL_DICTATION_TEST_INPUT") == "1", "requires an interactive desktop")
    def test_rapid_repress_buffers_the_next_turn_without_mixing_audio(self):
        from array import array
        from types import SimpleNamespace
        import tkinter as tk
        from time import sleep
        from local_dictation import windows
        from local_dictation.personalization import Personalization
        from local_dictation.settings import initialize_settings

        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        path = Path(folder.name) / "settings.toml"
        initialize_settings(path)
        profile = Personalization(path)
        root = tk.Tk()
        hwnd = self.make_edit("")
        hooks, streams, final_audio, notices = [], [], [], []

        class InputStream:
            def __init__(self, *, callback, **_):
                self.callback = callback
                streams.append(self)

            def __enter__(self):
                return self

            def __exit__(self, *_):
                pass

        class Decoder:
            def __init__(self):
                self.samples = []

            def feed(self, pcm):
                values = array("h")
                values.frombytes(pcm)
                self.samples.extend(values[::640])
                return ""

            def finish(self):
                sleep(0.20)
                final_audio.append(self.samples)
                return ("第一段", "第二段", "第三段")[len(final_audio) - 1]

        def bind(_name, publish, *_args, **_kwargs):
            hooks.append(publish)
            return lambda: None

        def speak(sample):
            streams[0].callback(array("h", [sample] * 640).tobytes(), 640, None,
                                SimpleNamespace(input_overflow=False))

        def insert(backspaces, suffix, still_focused):
            self.assertEqual(backspaces, 0)
            self.assertTrue(still_focused())
            value = c.create_unicode_buffer(suffix)
            win32._send(hwnd, 0xC2, 1, c.addressof(value))

        def report(status):
            notices.append(status)
            if notices.count("已在输入框定稿") == 3:
                root.after_idle(root.quit)

        fake_audio = SimpleNamespace(RawInputStream=InputStream, PortAudioError=OSError)
        with patch.dict(sys.modules, {"sounddevice": fake_audio}), \
             patch.object(windows.tk, "Tk", return_value=root), \
             patch.object(windows, "install_hotkey", side_effect=bind), \
             patch.object(windows, "focused_target", return_value=(hwnd, hwnd)), \
             patch.object(windows, "send_typing_delta", side_effect=insert), \
             patch.object(windows, "TrayIcon") as tray:
            tray.return_value.status.side_effect = report
            for index in range(3):
                start = 100 + index * 180
                root.after(start, lambda: hooks[0]("down"))
                root.after(start + 55, lambda value=index + 1: speak(value))
                root.after(start + 80, lambda: hooks[0]("up"))
            for offset in range(480, 800, 40):
                root.after(offset, lambda: speak(0))
            root.after(3000, root.quit)
            windows.run(SimpleNamespace(open=lambda _hotwords: Decoder()), profile,
                        lambda _: None, (None, None, None))

        self.assertEqual(len(streams), 1)
        self.assertEqual([[value for value in samples if value] for samples in final_audio],
                         [[1], [2], [3]], notices)
        buf = c.create_unicode_buffer(128)
        win32._send(hwnd, 0x000D, len(buf), c.addressof(buf))
        self.assertEqual(buf.value, "第一段。第二段。第三段。")

    def test_manual_edit_requires_the_original_surrounding_text_and_range(self):
        hwnd = self.make_edit("前😀旧后")
        win32._send(hwnd, 0xB1, 3, 4)
        guard = win32.NativeEditGuard.open(hwnd)
        self.assertEqual(guard.revised_text(), "旧")
        replacement = c.create_unicode_buffer("改字")
        win32._send(hwnd, 0xC2, 1, c.addressof(replacement))
        self.assertEqual(guard.revised_text(), "改字")
        win32._send(hwnd, 0xB1, 0, 0)
        self.assertIsNone(guard.revised_text())

    def test_manual_edit_learns_candidate_alias_without_auto_replacement_rule(self):
        import tkinter as tk
        from local_dictation import windows
        from local_dictation.core import Transcript
        from local_dictation.personalization import Personalization
        from local_dictation.settings import initialize_settings

        hwnd = self.make_edit("前后")
        win32._send(hwnd, 0xB1, 1, 1)
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        path = Path(folder.name) / "settings.toml"
        initialize_settings(path)
        profile = Personalization(path)
        root = tk.Tk()
        actions, offered, confirmed = [], [], []
        notices = []
        started = False
        edit_scheduled = False
        tray_scheduled = False

        def bind(_name, publish, *_args, **_kwargs):
            actions.append(publish)
            return lambda: None

        def insert(_backspaces, suffix, _focused):
            value = c.create_unicode_buffer(suffix)
            win32._send(hwnd, 0xC2, 1, c.addressof(value))

        def manually_edit():
            win32._send(hwnd, 0xB1, 2, 5)
            insert(0, "Redis", None)
            actions[0]("interrupt")

        def tray_menu(_status, **visibility):
            offered.append((visibility, profile.lexicon_path.exists()))
            root.after_cancel(timeout)
            root.quit()
            return 7

        def confirm(_root, selection, settings):
            confirmed.append((selection.text, selection.replacement))
            settings.remember(selection.text, selection.replacement)
            root.after_cancel(timeout)
            root.quit()
            return type("DialogResult", (), {"result": True})()

        def report(status):
            nonlocal started, edit_scheduled, tray_scheduled
            notices.append(status)
            if status.startswith("待命") and not started:
                started = True
                root.after_idle(lambda: actions[0]("down"))
            elif status.startswith("已记入候选：") and not tray_scheduled:
                tray_scheduled = True
                root.after_idle(lambda: actions[0]("traymenu"))

        original_matches = win32.NativeEditGuard.matches

        def edit_after_verified_snapshot(guard, text):
            nonlocal edit_scheduled
            matched = original_matches(guard, text)
            if (matched and not edit_scheduled and notices and
                    notices[-1] == "已在输入框定稿"):
                edit_scheduled = True
                root.after_idle(manually_edit)
            return matched

        with patch.object(windows.tk, "Tk", return_value=root), \
             patch.object(windows, "install_hotkey", side_effect=bind), \
             patch.object(windows, "focused_target", return_value=(hwnd, hwnd)), \
             patch.object(windows, "send_typing_delta", side_effect=insert), \
             patch.object(windows.NativeEditGuard, "matches", new=edit_after_verified_snapshot), \
             patch.object(windows, "_listen", side_effect=lambda _, __, ___, publish, ____, **_kwargs:
                          publish(Transcript("用瑞迪斯缓存", True))), \
             patch.object(windows, "TrayIcon") as tray, \
             patch.object(windows, "CorrectionDialog", side_effect=confirm):
            tray.return_value.menu.side_effect = tray_menu
            tray.return_value.status.side_effect = report
            timeout = root.after(10000, root.quit)
            windows.run(object(), profile, lambda _: object(), (None, None, None))
        self.assertEqual(offered, [({}, True)], notices)
        self.assertEqual(confirmed, [])
        reloaded = Personalization(path)
        self.assertEqual(reloaded.learned, {})
        self.assertEqual(reloaded.alias_candidates.get("瑞迪斯"), "Redis")

    def test_manual_edit_rejects_surrounding_text_changes(self):
        hwnd = self.make_edit("前😀旧后")
        win32._send(hwnd, 0xB1, 3, 4)
        guard = win32.NativeEditGuard.open(hwnd)
        replacement = c.create_unicode_buffer("改字")
        win32._send(hwnd, 0xB1, 0, 1)
        win32._send(hwnd, 0xC2, 1, c.addressof(replacement))
        win32._send(hwnd, 0xB1, 4, 4)
        self.assertIsNone(guard.revised_text())

    @unittest.skipUnless(os.getenv("LOCAL_DICTATION_TEST_INPUT") == "1", "requires an interactive desktop")
    def test_actual_sendinput_revises_text_in_an_edit_control(self):
        hwnd = self.make_edit("前后", visible=True)
        user32 = win32.user32
        user32.GetForegroundWindow.restype = w.HWND
        user32.SetForegroundWindow.argtypes = (w.HWND,)
        user32.SetFocus.argtypes = (w.HWND,)
        user32.SetFocus.restype = w.HWND
        self.focus_window(hwnd)
        user32.SetFocus(hwnd)
        self.assertEqual(win32.focused_target(), (hwnd, hwnd))
        win32._send(hwnd, 0xB1, 1, 1)
        guard = win32.NativeEditGuard.open(hwnd)

        for erase, suffix, expected in [(0, "北经", "北经"), (1, "京。", "北京。")]:
            win32.send_typing_delta(erase, suffix, lambda: win32.focused_target() == (hwnd, hwnd))
            deadline = monotonic() + 1
            message = w.MSG()
            while not guard.matches(expected) and monotonic() < deadline:
                while user32.PeekMessageW(c.byref(message), None, 0, 0, 1):
                    user32.TranslateMessage(c.byref(message))
                    user32.DispatchMessageW(c.byref(message))
                sleep(0.01)
            self.assertTrue(guard.matches(expected))

    @unittest.skipUnless(os.getenv("LOCAL_DICTATION_TEST_INPUT") == "1", "requires an interactive desktop")
    def test_actual_sendinput_with_ctrl_in_a_custom_widget(self):
        import tkinter as tk
        from tkinter import ttk

        user32 = win32.user32
        user32.GetForegroundWindow.restype = w.HWND
        user32.SetForegroundWindow.argtypes = (w.HWND,)
        root = tk.Tk()
        self.addCleanup(root.destroy)
        entry = ttk.Entry(root)
        entry.pack()
        entry.insert(0, "前后")
        entry.icursor(1)
        root.update()
        hwnd = win32.root_window(root.winfo_id())
        self.focus_window(hwnd)
        entry.focus_force()
        root.update()
        target = win32.focused_target()
        self.assertEqual(target[0], hwnd)
        self.assertIsNone(win32.NativeEditGuard.open(target[1]))
        observed = []
        unhook = win32.install_hotkey("right ctrl", observed.append)

        def inject_ctrl(flags):
            item = win32._Input(1, win32._InputUnion(key=win32._KeyInput(0xA3, 0, flags, 0, 0)))
            self.assertEqual(user32.SendInput(1, c.byref(item), c.sizeof(item)), 1)

        def wait_for(condition):
            deadline = monotonic() + 1
            while not condition() and monotonic() < deadline:
                root.update()
                sleep(0.01)
            self.assertTrue(condition())

        try:
            inject_ctrl(1)
            wait_for(lambda: observed == ["down"])
            win32.send_typing_delta(0, "北经", lambda: win32.focused_target() == target)
            wait_for(lambda: entry.get() == "前北经后")
            win32.send_typing_delta(1, "京。", lambda: win32.focused_target() == target)
            wait_for(lambda: entry.get() == "前北京。后")
        finally:
            inject_ctrl(3)
            root.update()
            unhook()

    @unittest.skipUnless(os.getenv("LOCAL_DICTATION_TEST_INPUT") == "1", "requires an interactive desktop")
    def test_actual_sendinput_inserts_a_multiline_snippet(self):
        import tkinter as tk

        user32 = win32.user32
        user32.GetForegroundWindow.restype = w.HWND
        user32.SetForegroundWindow.argtypes = (w.HWND,)
        root = tk.Tk()
        self.addCleanup(root.destroy)
        widget = tk.Text(root, height=4)
        widget.pack()
        root.update()
        hwnd = win32.root_window(root.winfo_id())
        self.focus_window(hwnd)
        widget.focus_force()
        root.update()
        target = win32.focused_target()
        self.assertEqual(target[0], hwnd)
        template = "今日完成：\n明日计划："
        win32.send_typing_delta(0, template, lambda: win32.focused_target() == target)
        deadline = monotonic() + 1
        while widget.get("1.0", "end-1c") != template and monotonic() < deadline:
            root.update()
            sleep(0.01)
        self.assertEqual(widget.get("1.0", "end-1c"), template)

    @unittest.skipUnless(os.getenv("LOCAL_DICTATION_TEST_INPUT") == "1", "requires an interactive desktop")
    def test_selection_prefills_a_single_correction_form(self):
        import tkinter as tk
        from local_dictation.correction_dialog import CorrectionDialog
        from local_dictation.personalization import Personalization
        from local_dictation.selection import read_selection

        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        profile = Personalization(Path(folder.name) / "settings.toml")
        hwnd = self.make_edit("前言秦海洋后记", visible=True)
        user32 = win32.user32
        user32.SetFocus.argtypes = (w.HWND,)
        self.focus_window(hwnd)
        user32.SetFocus(hwnd)
        win32._send(hwnd, 0xB1, 2, 5)
        selection = read_selection((hwnd, hwnd))
        self.assertEqual(selection.text, "秦海洋")

        root = tk.Tk()
        root.withdraw()
        self.addCleanup(root.destroy)
        seen = []

        def interact():
            dialog = next(child for child in root.winfo_children() if isinstance(child, CorrectionDialog))
            seen.extend([dialog.wrong.get(), dialog.right.get()])
            dialog.right.set("覃海洋")
            dialog.ok()

        root.after(100, interact)
        dialog = CorrectionDialog(root, selection, profile)
        self.assertTrue(dialog.result)
        self.assertEqual(seen, ["秦海洋", ""])
        self.assertEqual(Personalization(profile.path).corrections["秦海洋"], "覃海洋")

    @unittest.skipUnless(os.getenv("LOCAL_DICTATION_TEST_INPUT") == "1", "requires an interactive desktop")
    def test_tray_and_live_settings_keep_last_valid_profile(self):
        import tkinter as tk
        from local_dictation import windows
        from local_dictation.personalization import Personalization
        from local_dictation.settings import initialize_settings
        from local_dictation.tray import TrayIcon, _notify_message

        events = []
        tray = TrayIcon(events.append)
        try:
            tray.status("测试")
            signal = 0x007B if tray.modern_callbacks else 0x0205
            tray._dispatch(tray.window, _notify_message, 0, signal)
            self.assertEqual(events, ["traymenu"])
        finally:
            tray.close()

        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        path = Path(folder.name) / "settings.toml"
        initialize_settings(path)
        path.write_text('letter_hotwords = false\n', encoding="utf-8")
        profile = Personalization(path)
        root = tk.Tk()
        bindings, reloaded, notices = [], [], []

        def install(name, *_, **_options):
            bindings.append(name)
            return lambda: None

        def build(settings):
            reloaded.append(settings.hotword_score)
            return object()

        with patch.object(windows.tk, "Tk", return_value=root), \
             patch.object(windows, "install_hotkey", side_effect=install), \
             patch.object(windows.TrayIcon, "status", side_effect=notices.append):
            root.after(100, lambda: path.write_text('hotkey = [', encoding="utf-8"))
            root.after(750, lambda: path.write_text(
                'hotkey = "F8"\nletter_hotwords = false\ncontext_hotwords = true\n', encoding="utf-8"))
            root.after(2000, root.quit)
            windows.run(object(), profile, build, (None, None, None))
        self.assertEqual(bindings, ["MOUSE5", "F8"])
        self.assertEqual(reloaded, [1.5])
        self.assertTrue(any("仍使用上次配置" in notice for notice in notices))
        self.assertTrue(any("配置已生效" in notice for notice in notices))
