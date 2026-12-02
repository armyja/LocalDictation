import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from local_dictation.personalization import Personalization
from local_dictation.stability import StablePreview


class PersonalizationTests(unittest.TestCase):
    def settings(self, data):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        path = Path(folder.name) / "settings.json"
        path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
        return Personalization(path)

    def test_preview_and_final_use_same_non_cascading_correction(self):
        settings = self.settings({"corrections": {"秦海洋": "覃海洋", "覃海洋": "其他", "秦": "钦"}})
        self.assertEqual(settings.format("秦海洋来了"), "覃海洋来了")
        self.assertEqual(settings.format("秦海洋来了", final=True), "覃海洋来了。")

    def test_numbers_follow_the_configured_style(self):
        spoken = "一百加三等于一百零三，增长了百分之七十六"
        self.assertEqual(self.settings({}).format(spoken),
                         "100+3=103，增长了76%")
        self.assertEqual(self.settings({"number_style": "arabic"}).format(spoken),
                         "100加三等于103，增长了76%")
        self.assertEqual(self.settings({"number_style": "off"}).format(spoken), spoken)

    def test_spelled_letters_follow_the_configured_join_mode(self):
        spoken = "我用 H T M L 写页面"
        self.assertEqual(self.settings({}).format(spoken), "我用 HTML 写页面")
        self.assertEqual(self.settings({"join_letters": "always"}).format("X Y Z 未知"), "XYZ 未知")
        self.assertEqual(self.settings({"join_letters": "off"}).format(spoken), spoken)
        self.assertEqual(self.settings({"letter_words": ["KVM"]}).format("用 K V M 跑"), "用 KVM 跑")

    def test_glossary_terms_join_the_session_hotwords(self):
        self.assertEqual(self.settings({}).session_terms("")[:0], ())
        self.assertIn("HTML", self.settings({}).session_terms(""))
        self.assertNotIn("HTML", self.settings({"letter_hotwords": False}).session_terms(""))
        with self.assertRaises(ValueError):
            self.settings({"join_letters": "maybe"})

    def test_invalid_number_style_is_rejected(self):
        with self.assertRaises(ValueError):
            self.settings({"number_style": "roman"})

    def test_remember_persists_and_keeps_other_settings(self):
        settings = self.settings({"snippets": {"插入日报": "模板"}})
        settings.remember("秦海洋", "覃海洋")
        reloaded = Personalization(settings.path)
        self.assertEqual(reloaded.format("秦海洋"), "覃海洋")
        self.assertEqual(reloaded.snippet("插入日报。"), "模板")
        self.assertIsNone(reloaded.snippet("我想插入日报"))

    def test_context_adds_only_observed_terms_with_known_names_first_for_correction(self):
        settings = self.settings({"context_hotwords": True, "context_terms": ["覃海洋", "马龙"],
                                  "hotwords": ["项目词"], "corrections": {"秦海洋": "覃海洋"}})
        self.assertEqual(settings.terms_for("覃海洋已到场，王小明老师随后发言"), ("项目词", "王小明", "覃海洋"))
        self.assertEqual(settings.suggestions("秦海洋", "覃海洋已到场")[0], "覃海洋")

    def test_context_can_suggest_homophone_before_learning(self):
        settings = self.settings({"context_hotwords": False, "context_terms": ["覃海洋"]})
        self.assertEqual(settings.suggestions("秦海洋", "覃海洋已到场"), ("覃海洋",))
        self.assertEqual(settings.terms_for("覃海洋已到场"), ())


class StabilityTests(unittest.TestCase):
    def test_first_text_is_immediate_and_fast_revisions_coalesce(self):
        preview = StablePreview()
        self.assertEqual(preview.offer("我去北经", 0), "我去北经")
        self.assertIsNone(preview.offer("我去北京", 0.5))
        self.assertIsNone(preview.offer("我去北京了", 1.0))
        self.assertEqual(preview.flush(1.06), "我去北京了")
        self.assertEqual((preview.rewrites, preview.max_backspaces), (1, 1))

    def test_final_bypasses_pending_delay(self):
        preview = StablePreview()
        preview.offer("第一句。第二居", 0)
        self.assertIsNone(preview.offer("第一句。第二句", 0.5))
        self.assertEqual(preview.offer("第一句。第二句。", 0.6, final=True), "第一句。第二句。")
        self.assertIsNone(preview.flush(2))
