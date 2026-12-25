import sys
import tkinter as tk
import unittest
from types import ModuleType
from pathlib import Path
from unittest.mock import Mock, patch
from xml.etree import ElementTree as ET

from local_dictation.recording_indicator import (
    RecordingIndicator,
    _decode_rgba_png,
    _premultiplied_bgra,
    _top_level_hwnd,
)


class RecordingIndicatorImageTests(unittest.TestCase):
    def test_all_animation_frames_preserve_true_transparency_and_antialiasing(self):
        asset_dir = (Path(__file__).resolve().parents[1] / "local_dictation" / "assets" /
                     "recording_indicator")
        for index in range(6):
            with self.subTest(frame=index):
                width, height, rgba = _decode_rgba_png(asset_dir / f"frame-{index:02d}.png")
                self.assertEqual((width, height), (72, 72))
                self.assertEqual(len(rgba), width * height * 4)
                alphas = rgba[3::4]
                self.assertEqual(alphas[0], 0)
                self.assertIn(0, alphas)
                self.assertIn(255, alphas)
                self.assertTrue(any(0 < alpha < 255 for alpha in alphas))
                visible_colors = {
                    rgba[offset:offset + 3]
                    for offset in range(0, len(rgba), 4)
                    if rgba[offset + 3]
                }
                self.assertEqual(visible_colors, {bytes((255, 153, 104))})

    def test_svg_uses_one_color_without_per_shape_opacity(self):
        svg_path = (Path(__file__).resolve().parents[1] / "local_dictation" / "assets" /
                    "recording_indicator" / "recording_indicator.svg")
        root = ET.parse(svg_path).getroot()
        colors = set()
        for element in root.iter():
            for attribute in ("fill", "stroke"):
                color = element.attrib.get(attribute, "none").upper()
                if color != "NONE":
                    colors.add(color)
            self.assertNotIn("opacity", element.attrib)
            self.assertNotIn("fill-opacity", element.attrib)
            self.assertNotIn("stroke-opacity", element.attrib)
        self.assertEqual(colors, {"#FF9968"})

    def test_opacity_is_combined_with_antialiased_alpha_and_premultiplied(self):
        rgba = bytes((200, 100, 50, 128, 40, 80, 120, 0, 10, 20, 30, 255))

        self.assertEqual(
            _premultiplied_bgra(rgba, 0.5),
            bytes((13, 25, 50, 64, 0, 0, 0, 0, 15, 10, 5, 128)),
        )
        self.assertEqual(
            _premultiplied_bgra(rgba, 1.0),
            bytes((25, 50, 100, 128, 0, 0, 0, 0, 30, 20, 10, 255)),
        )

    def test_documented_opacity_levels_preserve_premultiplied_edge_alpha(self):
        rgba = bytes((255, 128, 64, 200))

        self.assertEqual(_premultiplied_bgra(rgba, 0.30), bytes((15, 30, 60, 60)))
        self.assertEqual(_premultiplied_bgra(rgba, 0.70), bytes((35, 70, 140, 140)))
        self.assertEqual(_premultiplied_bgra(rgba, 1.00), bytes((50, 100, 200, 200)))


class RecordingIndicatorWindowTests(unittest.TestCase):
    def test_tk_client_handle_resolves_to_root_window(self):
        win32 = ModuleType("local_dictation.win32")
        win32.root_window = Mock(return_value=0x2345)

        with patch.dict(sys.modules, {"local_dictation.win32": win32}):
            self.assertEqual(_top_level_hwnd(0x1234), 0x2345)

        win32.root_window.assert_called_once_with(0x1234)

    def test_layered_window_and_clickthrough_use_toplevel_wrapper_handle(self):
        client_hwnd = 0x1234
        root_hwnd = 0x2345
        win32 = ModuleType("local_dictation.win32")
        win32.root_window = Mock(return_value=root_hwnd)
        window = Mock()
        window.winfo_id.return_value = client_hwnd
        surface = Mock()
        indicator = RecordingIndicator(root=Mock())

        with (
            patch.dict(sys.modules, {"local_dictation.win32": win32}),
            patch("local_dictation.recording_indicator.tk.Toplevel", return_value=window),
            patch.object(RecordingIndicator, "_make_clickthrough") as clickthrough,
            patch("local_dictation.recording_indicator._LayeredSurface", return_value=surface) as layered,
        ):
            indicator._create_window()

        self.assertEqual(indicator.hwnd, root_hwnd)
        win32.root_window.assert_called_once_with(client_hwnd)
        clickthrough.assert_called_once_with(root_hwnd)
        layered.assert_called_once_with(root_hwnd, 72, 72)

    def test_missing_root_handle_fails_closed(self):
        win32 = ModuleType("local_dictation.win32")
        win32.root_window = Mock(return_value=None)

        with patch.dict(sys.modules, {"local_dictation.win32": win32}):
            with self.assertRaisesRegex(OSError, "Toplevel wrapper"):
                _top_level_hwnd(0x1234)

    def test_window_creation_logs_and_closes_if_root_handle_is_missing(self):
        win32 = ModuleType("local_dictation.win32")
        win32.root_window = Mock(return_value=None)
        window = Mock()
        window.winfo_id.return_value = 0x1234
        indicator = RecordingIndicator(root=Mock())

        with (
            patch.dict(sys.modules, {"local_dictation.win32": win32}),
            patch("local_dictation.recording_indicator.tk.Toplevel", return_value=window),
            patch("local_dictation.recording_indicator._LayeredSurface") as layered,
            self.assertLogs("local_dictation.recording_indicator", level="WARNING") as logs,
        ):
            indicator._create_window()

        self.assertIsNone(indicator.hwnd)
        window.destroy.assert_called_once()
        layered.assert_not_called()
        self.assertIn("Could not initialize the recording indicator", logs.output[0])

    @unittest.skipUnless(sys.platform == "win32", "Requires native Windows HWNDs")
    def test_native_tk_client_handle_resolves_to_distinct_toplevel_wrapper(self):
        root = tk.Tk()
        root.withdraw()
        self.addCleanup(root.destroy)
        window = tk.Toplevel(root)
        window.withdraw()
        window.update_idletasks()

        client_hwnd = window.winfo_id()
        root_hwnd = _top_level_hwnd(client_hwnd)

        self.assertTrue(client_hwnd)
        self.assertTrue(root_hwnd)
        self.assertNotEqual(client_hwnd, root_hwnd)


if __name__ == "__main__":
    unittest.main()
