import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from local_dictation.personalization import Personalization
from local_dictation.lexicon import forget, load_corrections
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

    def test_learned_terms_offer_pronunciation_candidates_without_replacing_them(self):
        settings = self.settings({"letter_hotwords": False})
        self.assertFalse(settings.uses_hotwords)
        self.assertFalse(settings.lexicon_path.exists())
        settings.remember("瑞迪斯", "Redis")
        settings = Personalization(settings.path)
        self.assertEqual(settings.format("用瑞迪斯缓存"), "用Redis缓存")
        self.assertEqual(settings.suggestions("瑞迪思", ""), ("Redis",))
        self.assertEqual(settings.format("用瑞迪思缓存"), "用瑞迪思缓存")
        self.assertEqual(settings.session_terms(""), ("Redis",))
        self.assertTrue(settings.uses_hotwords)

    def test_single_character_corrections_remain_candidates(self):
        settings = self.settings({"letter_hotwords": False})
        settings.remember("他", "她")
        self.assertEqual(settings.suggestions("他", ""), ("她",))
        self.assertEqual(settings.format("他和她"), "他和她")
        self.assertFalse(settings.uses_hotwords)

    def test_pause_and_forget_do_not_alter_legacy_rules(self):
        settings = self.settings({"corrections": {"瑞迪斯": "Redis旧写法", "秦海洋": "覃海洋"}})
        settings.remember("瑞迪斯", "Redis")
        settings.remember("瑞迪斯", "REDIS")
        database = settings.lexicon_path
        self.assertEqual(load_corrections(database), {"瑞迪斯": "REDIS"})
        self.assertFalse(forget(database, "瑞迪斯", expected="Redis"))
        self.assertEqual(Personalization(settings.path).format("瑞迪斯"), "REDIS")
        body = json.loads(settings.path.read_text(encoding="utf-8"))
        settings.path.write_text(json.dumps({**body, "learning_enabled": False}), encoding="utf-8")
        paused = Personalization(settings.path)
        self.assertEqual(paused.format("瑞迪斯"), "Redis旧写法")
        self.assertEqual(paused.format("秦海洋"), "覃海洋")
        with self.assertRaises(ValueError):
            paused.remember("瑞迪斯", "Redis")
        self.assertTrue(forget(database, "瑞迪斯"))
        self.assertFalse(forget(database, "瑞迪斯"))
        self.assertEqual(load_corrections(database), {})

    def test_context_adds_only_observed_terms_with_known_names_first_for_correction(self):
        settings = self.settings({"context_hotwords": True, "context_terms": ["覃海洋", "马龙"],
                                  "hotwords": ["项目词"], "corrections": {"秦海洋": "覃海洋"}})
        self.assertEqual(settings.terms_for("覃海洋已到场，王小明老师随后发言"), ("项目词", "王小明", "覃海洋"))
        self.assertEqual(settings.suggestions("秦海洋", "覃海洋已到场")[0], "覃海洋")

    def test_context_can_suggest_homophone_before_learning(self):
        settings = self.settings({"context_hotwords": False, "context_terms": ["覃海洋"]})
        self.assertEqual(settings.suggestions("秦海洋", "覃海洋已到场"), ("覃海洋",))
        self.assertEqual(settings.terms_for("覃海洋已到场"), ())

    def test_confirmed_context_reorders_same_pinyin_candidates(self):
        settings = self.settings({"letter_hotwords": False})
        settings.remember(
            "世物", "事务", source="test",
            original_text="办理世物后回滚", revised_text="办理事务后回滚",
        )
        settings.remember(
            "世物", "事物", source="test",
            original_text="自然世物保护", revised_text="自然事物保护",
        )
        self.assertEqual(settings.suggestions("世物", "请办理事务后回滚")[0], "事务")
        self.assertEqual(settings.suggestions("世物", "关注自然事物保护")[0], "事物")

    def test_single_hotword_correction_generalizes_to_unseen_homophone_and_collocation(self):
        from local_dictation import lexicon

        settings = self.settings({"letter_hotwords": False})
        # Issue #11 closed-loop acceptance: teach "瑞迪斯 -> CustomRedis" once, then encounter unseen "瑞迪思".
        settings.remember_hotword("CustomRedis", alias="瑞迪斯", source="manual")
        settings.remember_hotword("Armyja", alias="阿米佳", source="manual")
        lexicon.record_context_evidence(settings.lexicon_path, "CustomRedis", ("缓存", "集群"), polarity=1)
        settings._load_lexicon()

        self.assertEqual(settings.suggestions("瑞迪思", "换个新句式把瑞迪思当做缓存")[0], "CustomRedis")
        self.assertEqual(settings.suggestions("阿米家", "提交到阿米家仓库")[0], "Armyja")

        ranked = settings.suggestions_with_scores("瑞迪思", "把瑞迪思当做缓存")
        self.assertEqual(ranked[0]["term"], "CustomRedis")
        self.assertEqual(ranked[0]["tier"], "auto_replace")
        self.assertTrue(any("collocation" in r for r in ranked[0]["reasons"]))

        # Negative context + repeated ignores demote confidence instead of deleting term.
        lexicon.record_context_evidence(settings.lexicon_path, "Cindy", ("发自",), polarity=-1)
        settings.remember_hotword("Cindy", alias="心底", source="manual")
        settings._load_lexicon()
        neg_ranked = settings.suggestions_with_scores("心底", "我发自心底感谢你")
        cindy_entry = next((r for r in neg_ranked if r["term"] == "Cindy"), None)
        if cindy_entry is not None:
            self.assertNotEqual(cindy_entry["tier"], "auto_replace")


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
