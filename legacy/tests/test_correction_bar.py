from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from local_dictation.correction_bar import (
    CorrectionSession,
    build_correction_init,
    find_post_final_suggestion,
)
from local_dictation.personalization import Personalization
from local_dictation.selection import Selection, parse_uia_selection


class CorrectionBarTests(unittest.TestCase):
    def setUp(self):
        self.folder = TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.profile = Personalization(Path(self.folder.name) / "settings.toml")
        self.profile.remember("瑞迪斯", "Redis")

    def test_parse_uia_selection_extracts_text_and_valid_rect(self):
        self.assertEqual(
            parse_uia_selection('{"text":"瑞迪斯","rect":[320,480,54,24]}'),
            ("瑞迪斯", (320, 480, 54, 24)),
        )
        self.assertEqual(
            parse_uia_selection('{"text":"瑞迪斯","rect":[0,0,0,0]}'),
            ("瑞迪斯", None),
        )
        self.assertEqual(parse_uia_selection("旧纯文本"), ("旧纯文本", None))

    def test_build_init_selects_replace_mode_and_candidates(self):
        native_sel = Selection(
            text="瑞迪斯",
            nearby="使用瑞迪斯缓存",
            native_guard=object(),
            rect=(100, 200, 48, 22),
            target=(1, 2),
        )
        init = build_correction_init(native_sel, self.profile)
        self.assertEqual(init["replace_mode"], "native")
        self.assertEqual(init["candidates"][0], "Redis")
        self.assertTrue(init["has_rect"])
        self.assertEqual(init["rect"], [100, 200, 48, 22])

        web_sel = Selection(text="瑞迪斯", nearby="使用瑞迪斯缓存", target=(10, 20))
        self.assertEqual(build_correction_init(web_sel, self.profile)["replace_mode"], "sendinput")

        empty_sel = Selection(text="")
        self.assertEqual(build_correction_init(empty_sel, self.profile)["replace_mode"], "none")

    def test_non_activating_sendinput_replaces_when_focused_and_rejects_after_focus_loss(self):
        applied = []
        focused = [True]
        sel = Selection(text="事物", nearby="提交事物", target=(10, 20))
        session = CorrectionSession(
            selection=sel,
            personalization=self.profile,
            apply_native=lambda *_: self.fail("should not use native"),
            apply_sendinput=lambda bs, text, _still: applied.append((bs, text)),
            is_target_focused=lambda: focused[0],
            is_dialog_focused=lambda: False,
        )

        focused[0] = False
        reply, status = session.handle_request({"action": "apply", "wrong": "事物", "right": "事务", "remember": False})
        self.assertIn("焦点", reply["error"])
        self.assertIsNone(status)
        self.assertEqual(applied, [])

        focused[0] = True
        reply, status = session.handle_request({"action": "apply", "wrong": "事物", "right": "事务", "remember": False})
        self.assertEqual(reply, {"action": "apply_result", "close": True})
        self.assertEqual(status, "本次已改正；没有写入个人词库")
        self.assertEqual(applied, [(0, "事务")])
        self.assertNotIn("事物", Personalization(self.profile.path).corrections)

    def test_expanded_manual_edit_forbids_non_native_overwrite_but_allows_remember_only(self):
        applied = []
        sel = Selection(text="欧喷口得", target=(10, 20))
        session = CorrectionSession(
            selection=sel,
            personalization=self.profile,
            apply_native=lambda *_: self.fail("should not use native"),
            apply_sendinput=lambda bs, text, _still: applied.append((bs, text)),
            is_target_focused=lambda: False,
            is_dialog_focused=lambda: True,
        )
        session.handle_request({"action": "expand"})
        reply, _ = session.handle_request({
            "action": "apply", "wrong": "欧喷口得", "right": "OpenCode", "remember": True, "activated": True,
        })
        self.assertIn("原窗口焦点", reply["error"])
        self.assertEqual(applied, [])

        reply, status = session.handle_request({
            "action": "remember_only", "wrong": "欧喷口得", "right": "OpenCode", "remember": True,
        })
        self.assertEqual(reply, {"action": "apply_result", "close": True})
        self.assertEqual(status, "已记入个人词库；未修改原文")
        self.assertEqual(Personalization(self.profile.path).corrections["欧喷口得"], "OpenCode")

    def test_native_edit_supports_both_non_activating_and_expanded_apply(self):
        applied = []
        sel = Selection(
            text="奈金克斯",
            native_guard=object(),
            left_context="使用",
            right_context="代理",
            target=(1, 2),
        )
        session = CorrectionSession(
            selection=sel,
            personalization=self.profile,
            apply_native=lambda _sel, wrong, right: applied.append((wrong, right)),
            apply_sendinput=lambda *_: self.fail("should not use sendinput"),
            is_target_focused=lambda: True,
            is_dialog_focused=lambda: True,
        )
        session.handle_request({"action": "expand"})
        reply, status = session.handle_request({
            "action": "apply", "wrong": "奈金克斯", "right": "Nginx", "remember": True, "activated": True,
        })
        self.assertEqual(reply, {"action": "apply_result", "close": True})
        self.assertEqual(status, "本次已改正，并记入个人词库")
        self.assertEqual(applied, [("奈金克斯", "Nginx")])
        self.assertEqual(Personalization(self.profile.path).corrections["奈金克斯"], "Nginx")

    def test_post_final_suggestion_detects_high_confidence_homophone_and_ignores_normal_text(self):
        self.profile.remember_hotword("事务")
        self.assertIsNone(find_post_final_suggestion("今天天气真不错。", "", self.profile))

        hit = find_post_final_suggestion("请先提交这个事物。", "", self.profile)
        self.assertIsNotNone(hit)
        self.assertEqual(hit["wrong"], "事物")
        self.assertIn("事务", hit["candidates"])
        self.assertEqual(hit["tail_units"], 3)
        self.assertEqual(hit["tail_suffix"], "。")

        # Too far from the end of the utterance -> skipped to avoid unsafe long backspaces.
        far = "请先提交这个事物" + "然后做很多很多后面的测试内容验证一下长度限制。"
        self.assertIsNone(find_post_final_suggestion(far, "", self.profile))

    def test_post_final_session_replaces_tail_in_sendinput_and_native_modes(self):
        self.profile.remember_hotword("事务")
        hit = find_post_final_suggestion("请先提交这个事物。", "", self.profile)
        sent = []
        web_session = CorrectionSession(
            selection=Selection(text=hit["wrong"], target=(10, 20)),
            personalization=self.profile,
            apply_native=lambda *_: self.fail("unused"),
            apply_sendinput=lambda bs, text, _still: sent.append((bs, text)),
            is_target_focused=lambda: True,
            is_dialog_focused=lambda: False,
            post_final=hit,
        )
        reply, status = web_session.handle_request({
            "action": "apply", "wrong": "事物", "right": "事务", "remember": False,
        })
        self.assertEqual(reply, {"action": "apply_result", "close": True})
        self.assertEqual(status, "本次已改正；没有写入个人词库")
        self.assertEqual(sent, [(3, "事务。")])

        native_updates = []
        native_session = CorrectionSession(
            selection=Selection(text=hit["wrong"], native_guard=object(), target=(1, 2)),
            personalization=self.profile,
            apply_native=lambda *_: self.fail("unused"),
            apply_sendinput=lambda *_: self.fail("unused"),
            is_target_focused=lambda: True,
            is_dialog_focused=lambda: False,
            post_final=hit,
            apply_native_tail=lambda prev, updated, _still: native_updates.append((prev, updated)),
        )
        reply, _ = native_session.handle_request({
            "action": "apply", "wrong": "事物", "right": "事务", "remember": True,
        })
        self.assertEqual(reply, {"action": "apply_result", "close": True})
        self.assertEqual(native_updates, [("请先提交这个事物。", "请先提交这个事务。")])
        self.assertEqual(Personalization(self.profile.path).learned["事物"], "事务")

    def test_session_terms_for_app_prioritizes_tech_terms_in_code_editors(self):
        self.profile.remember_hotword("FastAPI")
        self.profile.remember_hotword("TypeScript")
        for idx in range(10):
            self.profile.remember_hotword(f"张开元{idx}")

        chat_terms = self.profile.session_terms_for_app("", "wechat.exe")
        self.assertNotIn("FastAPI", chat_terms)

        ide_terms = self.profile.session_terms_for_app("", "code.exe")
        self.assertIn("FastAPI", ide_terms)
        self.assertIn("TypeScript", ide_terms)
        self.assertLess(ide_terms.index("FastAPI"), ide_terms.index("张开元9"))


if __name__ == "__main__":
    unittest.main()
