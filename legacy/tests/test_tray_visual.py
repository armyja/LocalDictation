import struct
import unittest

from local_dictation.tray_visual import icon_resource, tray_is_listening


class TrayVisualTests(unittest.TestCase):
    def test_listening_statuses_switch_icon_and_terminal_statuses_restore_idle(self):
        for text in (
            "正在听写",
            "正在重说 · 松手确认",
            "正在听取模板口令",
            "上一句正在定稿 · 已开始收音下一句",
            "松手太快，正在补录尾音",
        ):
            with self.subTest(text=text):
                self.assertTrue(tray_is_listening(text))
        for text in ("待命 · 按住 MOUSE5 说话", "已在输入框定稿", "没有识别到语音", "识别失败"):
            with self.subTest(text=text):
                self.assertFalse(tray_is_listening(text))

    def test_icons_are_distinct_valid_32_bit_windows_icon_resources(self):
        idle = icon_resource(False)
        active = icon_resource(True)
        header = struct.unpack("<IIIHHIIIIII", idle[:40])
        self.assertEqual((header[0], header[1], header[2], header[4]), (40, 32, 64, 32))
        self.assertEqual(len(idle), 40 + 32 * 32 * 4 + 32 * 4)
        self.assertNotEqual(idle, active)


if __name__ == "__main__":
    unittest.main()
