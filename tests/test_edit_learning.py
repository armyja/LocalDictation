import unittest

from local_dictation.edit_learning import correction_candidate
from local_dictation.lexicon import pronunciation_index


class EditLearningTests(unittest.TestCase):
    def test_only_the_revised_word_becomes_a_candidate(self):
        self.assertEqual(correction_candidate("用瑞迪斯缓存。", "用Redis缓存。", {}),
                         ("瑞迪斯", "Redis"))
        self.assertEqual(correction_candidate("静态重边译。", "静态重编译。", {}),
                         ("边", "编"))
        learned = pronunciation_index({"奈金克斯": "Nginx"})
        self.assertEqual(correction_candidate("使用奈金克思代理", "使用Nginx代理", learned),
                         ("奈金克思", "Nginx"))

    def test_changes_in_meaning_and_unrelated_edits_are_ignored(self):
        pairs = [
            ("下午三点开会", "下午四点开会"),
            ("时间是5点", "时间是6点"),
            ("我觉得很好", "我觉得不好"),
            ("我喜欢苹果", "我喜欢Microsoft"),
            ("这句要删除", ""),
            ("前往北京", "明天前往北京"),
        ]
        for original, revised in pairs:
            with self.subTest(original=original, revised=revised):
                self.assertIsNone(correction_candidate(original, revised, {}))
