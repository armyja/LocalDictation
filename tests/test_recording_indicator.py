import unittest
from pathlib import Path

from local_dictation.recording_indicator import _decode_rgba_png, _premultiplied_bgra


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


if __name__ == "__main__":
    unittest.main()
