from contextlib import closing
from pathlib import Path
import sqlite3
from tempfile import TemporaryDirectory
import unittest

from local_dictation import lexicon


class LexiconV2Tests(unittest.TestCase):
    def setUp(self):
        self.folder = TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.db_path = Path(self.folder.name) / "settings.lexicon.sqlite3"

    def test_v1_database_migrates_cleanly_and_rebuilds_from_events(self):
        with closing(sqlite3.connect(self.db_path)) as db:
            db.execute("CREATE TABLE corrections (original TEXT PRIMARY KEY, replacement TEXT NOT NULL, confirmed_at INTEGER NOT NULL)")
            db.execute("INSERT INTO corrections VALUES ('旧词', '新词', 123)")
            db.commit()

        self.assertEqual(lexicon.load_corrections(self.db_path), {"旧词": "新词"})
        lexicon.confirm(self.db_path, "瑞迪斯", "Redis", app_id="com.tencent.mm", source="cyime-lua")
        lexicon.confirm(self.db_path, "奈金克斯", "Nginx", app_id="com.tencent.mm", source="cyime-lua")
        lexicon.forget(self.db_path, "奈金克斯", source="cyime-lua")

        self.assertEqual(lexicon.load_corrections(self.db_path), {"瑞迪斯": "Redis", "旧词": "新词"})
        rebuilt = lexicon.rebuild_from_events(self.db_path)
        self.assertEqual(rebuilt, {"瑞迪斯": "Redis"})

    def test_export_import_and_privacy_controls(self):
        lexicon.confirm(self.db_path, "瑞迪斯", "Redis", app_id="app.a")
        lexicon.set_app_history_enabled(self.db_path, "app.secret", False)
        self.assertTrue(lexicon.is_app_history_disabled(self.db_path, "app.secret"))
        self.assertFalse(lexicon.record_event(self.db_path, "transcribe", "秘密", "秘密", app_id="app.secret"))

        bundle = lexicon.export_bundle(self.db_path)
        target = Path(self.folder.name) / "restored.lexicon.sqlite3"
        lexicon.import_bundle(target, bundle, replace=True)
        self.assertEqual(lexicon.load_corrections(target), {"瑞迪斯": "Redis"})
        self.assertTrue(lexicon.is_app_history_disabled(target, "app.secret"))

        deleted = lexicon.delete_app_history(target, "app.a")
        self.assertGreaterEqual(deleted, 1)

    def test_teacher_observations_count_distinct_examples_and_respect_forget(self):
        args = {"source": "doubao-mac", "original_text": "盗拔模式效果很好", "revised_text": "豆包模式效果很好"}
        self.assertEqual(lexicon.observe_teacher_pair(self.db_path, "盗拔模式", "豆包模式", **args), 1)
        # Replaying the same labeled utterance does not count twice.
        self.assertEqual(lexicon.observe_teacher_pair(self.db_path, "盗拔模式", "豆包模式", **args), 1)
        second = {**args, "original_text": "盗拔模式延迟很低", "revised_text": "豆包模式延迟很低"}
        self.assertEqual(lexicon.observe_teacher_pair(self.db_path, "盗拔模式", "豆包模式", **second), 2)
        lexicon.confirm(self.db_path, "盗拔模式", "豆包模式")
        self.assertTrue(lexicon.forget(self.db_path, "盗拔模式", "豆包模式"))
        third = {**args, "original_text": "盗拔模式再次启动", "revised_text": "豆包模式再次启动"}
        self.assertEqual(lexicon.observe_teacher_pair(self.db_path, "盗拔模式", "豆包模式", **third), 0)
