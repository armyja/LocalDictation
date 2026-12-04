from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from local_dictation.correction_bar import CorrectionSession, build_correction_init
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
            apply_sendinput=lambda text, _still: applied.append(text),
            is_target_focused=lambda: focused[0],
            is_dialog_focused=lambda: False,
        )

        # If target loses focus before user clicks candidate, replacement is refused safely.
        focused[0] = False
        reply, status = session.handle_request({"action": "apply", "wrong": "事物", "right": "事务", "remember": False})
        self.assertIn("焦点", reply["error"])
        self.assertIsNone(status)
        self.assertEqual(applied, [])

        # When target stays focused, 1-click apply replaces via SendInput without writing SQLite.
        focused[0] = True
        reply, status = session.handle_request({"action": "apply", "wrong": "事物", "right": "事务", "remember": False})
        self.assertEqual(reply, {"action": "apply_result", "close": True})
        self.assertEqual(status, "本次已改正；没有写入个人词库")
        self.assertEqual(applied, ["事务"])
        self.assertNotIn("事物", Personalization(self.profile.path).corrections)

    def test_expanded_manual_edit_forbids_non_native_overwrite_but_allows_remember_only(self):
        applied = []
        sel = Selection(text="欧喷口得", target=(10, 20))
        session = CorrectionSession(
            selection=sel,
            personalization=self.profile,
            apply_native=lambda *_: self.fail("should not use native"),
            apply_sendinput=lambda text, _still: applied.append(text),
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


if __name__ == "__main__":
    unittest.main()
