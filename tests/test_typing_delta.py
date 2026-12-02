import unittest

from local_dictation.typing_delta import typing_delta


class TypingDeltaTests(unittest.TestCase):
    def test_initial_append_and_revision(self):
        self.assertEqual(typing_delta("", "我去北经"), (0, "我去北经", "我去北经"))
        self.assertEqual(typing_delta("我去北经", "我去北京。"), (1, "京。", "我去北京。"))
        self.assertEqual(typing_delta("我去北京。", "我去北京。然后回家"),
                         (0, "然后回家", "我去北京。然后回家"))

    def test_identical_final_and_shorter_transcript(self):
        self.assertEqual(typing_delta("星期三", "星期三"), (0, "", "星期三"))
        self.assertEqual(typing_delta("星期三了", "星期三"), (1, "", "星期三"))

    def test_text_keys_do_not_include_enter_or_tab(self):
        self.assertEqual(typing_delta("", "a\nb\tc"), (0, "a b c", "a b c"))

    def test_complex_unicode_can_be_typed_but_not_blindly_erased(self):
        self.assertEqual(typing_delta("😀", "😀A"), (0, "A", "😀A"))
        with self.assertRaises(ValueError):
            typing_delta("😀", "好")
