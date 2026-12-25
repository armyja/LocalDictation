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

    def test_ttl_prune_keeps_confirmed_reused_and_manual_hotwords(self):
        lexicon.add_hotword(self.db_path, "噪声单次", alias="早声", source="cyime-commit-watch")
        lexicon.add_hotword(self.db_path, "高频自动", alias="高拼", source="cyime-commit-watch")
        lexicon.touch_used_hotwords(self.db_path, ["高频自动"])
        lexicon.add_hotword(self.db_path, "手动记住", alias="受动", source="manual")
        lexicon.confirm(self.db_path, "错词表", "规则目标", source="cyime-commit-watch")

        stale_ns = 1_000_000_000_000_000_000
        with closing(sqlite3.connect(self.db_path)) as db:
            db.execute("UPDATE personal_entries SET last_used_at = ?, created_at = ?", (stale_ns, stale_ns))
            db.commit()

        lexicon.add_hotword(self.db_path, "新鲜热词", alias="心先", source="cyime-commit-watch")
        fresh_ts = stale_ns + 31 * 86_400 * 1_000_000_000
        with closing(sqlite3.connect(self.db_path)) as db:
            db.execute("UPDATE personal_entries SET last_used_at = ? WHERE term = '新鲜热词'", (fresh_ts,))
            db.commit()

        pruned = lexicon.prune_stale_auto_hotwords(self.db_path, ttl_days=30, now_ns=fresh_ts)
        self.assertEqual(pruned, ["噪声单次"])
        remaining = {entry["term"] for entry in lexicon.list_entries(self.db_path)}
        self.assertEqual(remaining, {"高频自动", "手动记住", "规则目标", "新鲜热词"})

        rebuilt = lexicon.rebuild_from_events(self.db_path)
        self.assertEqual(rebuilt, {"错词表": "规则目标"})
        rebuilt_terms = {entry["term"] for entry in lexicon.list_entries(self.db_path)}
        self.assertNotIn("噪声单次", rebuilt_terms)
        self.assertIn("规则目标", rebuilt_terms)

    def test_context_evidence_ignore_suppression_180d_demotion_and_stats(self):
        self.assertEqual(lexicon.personal_stats(self.db_path)["total_terms"], 0)
        lexicon.confirm(self.db_path, "瑞迪斯", "Redis", app_id="com.tencent.mm")
        lexicon.record_context_evidence(self.db_path, "Redis", ("缓存", "集群"), polarity=1)
        lexicon.record_context_evidence(self.db_path, "Cindy", ("发自",), polarity=-1)
        self.assertEqual(lexicon.record_candidate_ignore(self.db_path, "误判热词"), 1)
        self.assertEqual(lexicon.record_candidate_ignore(self.db_path, "误判热词"), 2)
        self.assertEqual(lexicon.record_candidate_ignore(self.db_path, "误判热词"), 3)

        ev = lexicon.context_scores(self.db_path, ["Redis", "Cindy"])
        self.assertIn("缓存", ev["Redis"]["pos"])
        self.assertIn("发自", ev["Cindy"]["neg"])
        self.assertEqual(lexicon.load_suppressed_counts(self.db_path)["误判热词"], 3)

        stale_ns = 1_000_000_000_000_000_000
        with closing(sqlite3.connect(self.db_path)) as db:
            db.execute("UPDATE corrections SET confirmed_at = ?", (stale_ns,))
            db.execute("UPDATE personal_entries SET last_used_at = ?, created_at = ?", (stale_ns, stale_ns))
            db.commit()
        now_181d = stale_ns + 181 * 86_400 * 1_000_000_000
        demoted = lexicon.demote_stale_rules(self.db_path, ttl_days=180, now_ns=now_181d)
        self.assertEqual(demoted, [{"original": "瑞迪斯", "replacement": "Redis"}])
        self.assertEqual(lexicon.load_corrections(self.db_path), {})
        # Demoted rule preserves its personal entry for future recall.
        self.assertIn("Redis", {e["term"] for e in lexicon.list_entries(self.db_path)})

        stats = lexicon.personal_stats(self.db_path)
        self.assertEqual(stats["suppressed_count"], 1)
        self.assertEqual(stats["context_pos_count"], 2)
        self.assertEqual(stats["context_neg_count"], 1)

        bundle = lexicon.export_bundle(self.db_path)
        restored = Path(self.folder.name) / "restored_v3.lexicon.sqlite3"
        lexicon.import_bundle(restored, bundle, replace=True)
        self.assertIn("缓存", lexicon.context_scores(restored)["Redis"]["pos"])
        self.assertEqual(lexicon.load_suppressed_counts(restored)["误判热词"], 3)
