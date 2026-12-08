import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from local_dictation.personalization import Personalization
from local_dictation.settings import (
    SettingsWatcher,
    initialize_settings,
    save_hotkey,
    save_recording_indicator_opacity,
    save_toggle_silence,
)


class SettingsTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.path = Path(folder.name) / "settings.toml"

    def test_defaults_are_annotated_and_user_comments_survive(self):
        initialize_settings(self.path)
        with self.path.open("a", encoding="utf-8") as file:
            file.write("# 我的注释\n")
        profile = Personalization(self.path)
        self.assertEqual(profile.hotkey, "MOUSE5")
        self.assertEqual(profile.recording_indicator_opacity, 0.7)
        self.assertEqual(profile.correct_hotkey, "")
        original = self.path.read_bytes()
        watcher = SettingsWatcher(self.path, profile.lexicon_path)
        profile.remember("秦海洋", "覃海洋")
        text = self.path.read_text(encoding="utf-8")
        self.assertIn("# 普通听写键", text)
        self.assertIn("# 我的注释", text)
        self.assertEqual(self.path.read_bytes(), original)
        self.assertTrue(watcher.changed())
        self.assertEqual(Personalization(self.path).corrections, {"秦海洋": "覃海洋"})

    def test_legacy_json_is_migrated_with_original_kept(self):
        legacy = self.path.with_suffix(".json")
        original = json.dumps({"corrections": {"秦海洋": "覃海洋"}, "context_hotwords": True,
                               "snippets": {"测试模板": "甲\n乙"}}, ensure_ascii=False)
        legacy.write_text(original, encoding="utf-8")
        initialize_settings(self.path)
        profile = Personalization(self.path)
        self.assertEqual(legacy.read_text(encoding="utf-8"), original)
        self.assertEqual(profile.corrections["秦海洋"], "覃海洋")
        self.assertTrue(profile.context_enabled)
        self.assertEqual(profile.snippet("测试模板"), "甲\n乙")
        self.assertIn("# 每行写一条", self.path.read_text(encoding="utf-8"))

    def test_watcher_detects_in_place_edit_and_atomic_replacement(self):
        initialize_settings(self.path)
        watcher = SettingsWatcher(self.path)
        self.assertFalse(watcher.changed())
        self.path.write_text('hotkey = "MOUSE5"\n', encoding="utf-8")
        self.assertTrue(watcher.changed())
        self.assertFalse(watcher.changed())
        other = self.path.with_suffix(".tmp")
        other.write_text('hotkey = "MOUSE4"\n', encoding="utf-8")
        other.replace(self.path)
        self.assertTrue(watcher.changed())

    def test_trigger_settings_preserve_comments_and_existing_choice(self):
        self.assertEqual(Personalization(self.path).hotkey, "MOUSE5")
        self.path.write_text('hotkey = "F8" # 保留我的键\n[corrections]\n"甲" = "乙"\n', encoding="utf-8")
        initialize_settings(self.path)
        self.assertEqual(Personalization(self.path).hotkey, "F8")
        save_hotkey(self.path, "MOUSE4")
        updated = Personalization(self.path)
        self.assertEqual(updated.hotkey, "MOUSE4")
        self.assertEqual(updated.corrections, {"甲": "乙"})
        self.assertIn("# 保留我的键", self.path.read_text(encoding="utf-8"))

    def test_toggle_silence_settings_save_and_reload_immediately(self):
        initialize_settings(self.path)
        save_toggle_silence(self.path, True, 1600)
        updated = Personalization(self.path)
        self.assertTrue(updated.toggle_silence_auto_stop)
        self.assertEqual(updated.toggle_silence_ms, 1600)

        with self.assertRaises(ValueError):
            save_toggle_silence(self.path, True, 799)
        self.assertEqual(Personalization(self.path).toggle_silence_ms, 1600)

    def test_toggle_silence_upper_boundary_saves_loads_and_rejects_above(self):
        initialize_settings(self.path)
        save_toggle_silence(self.path, True, 10000)
        self.assertEqual(Personalization(self.path).toggle_silence_ms, 10000)

        with self.assertRaises(ValueError):
            save_toggle_silence(self.path, True, 10001)
        self.assertEqual(Personalization(self.path).toggle_silence_ms, 10000)

        self.path.write_text("toggle_silence_ms = 10001\n", encoding="utf-8")
        with self.assertRaises(ValueError):
            Personalization(self.path)

    def test_recording_indicator_opacity_is_validated_saved_and_reloaded(self):
        initialize_settings(self.path)
        save_recording_indicator_opacity(self.path, 0.85)
        self.assertEqual(Personalization(self.path).recording_indicator_opacity, 0.85)
        self.assertIn("recording_indicator_opacity = 0.85", self.path.read_text(encoding="utf-8"))

        for opacity in (0.29, 1.01, True):
            with self.subTest(opacity=opacity), self.assertRaises(ValueError):
                save_recording_indicator_opacity(self.path, opacity)

    def test_personalization_rejects_invalid_indicator_opacity(self):
        self.path.write_text("recording_indicator_opacity = 0.2\n", encoding="utf-8")
        with self.assertRaises(ValueError):
            Personalization(self.path)
