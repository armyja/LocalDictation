import unittest

from local_dictation.edit_learning import (correction_candidate, detect_reverted_rule,
                                           extract_teacher_hotwords,
                                           extract_teacher_safe_corrections,
                                           infer_commit_correction,
                                           is_safe_auto_promote_pair)
from local_dictation.lexicon import pronunciation_index


class EditLearningTests(unittest.TestCase):
    def test_only_the_revised_word_becomes_a_candidate(self):
        self.assertEqual(correction_candidate("用瑞迪斯缓存。", "用Redis缓存。", {}),
                         ("瑞迪斯", "Redis"))
        self.assertEqual(correction_candidate("我觉得瑞迪斯的性能很好", "我觉得 Redis 的性能很好", {}),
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

    def test_extract_teacher_hotwords_handles_punctuation_near_homophones_and_english(self):
        self.assertEqual(
            extract_teacher_hotwords(
                "本场比赛介绍王教练林景辰求援。",
                "本场比赛介绍，王教练、林景辰球员。",
            ),
            [("求援", "球员")],
        )
        self.assertEqual(
            extract_teacher_hotwords("请安装张开元虚拟声卡。", "请安装装开源虚拟声卡。"),
            [("张开元", "装开源")],
        )
        self.assertEqual(
            extract_teacher_hotwords("传统工艺生疑成功，准备多年。", "传统工艺申遗成功，准备多年。"),
            [("生疑", "申遗")],
        )
        self.assertEqual(
            extract_teacher_hotwords("现在可以让心底播放声音。", "现在可以让Cindy播放声音。"),
            [("心底", "Cindy")],
        )
        self.assertEqual(extract_teacher_hotwords("下午三点开会", "下午四点开会"), [])
        self.assertEqual(
            extract_teacher_hotwords("呃，要不是为了这个练习。", "是啊，要不是为了这个练习。"),
            [],
        )
        self.assertEqual(
            extract_teacher_hotwords("林景辰。", "临景陈呢", protected_terms={"林景辰"}),
            [],
        )
        self.assertEqual(
            extract_teacher_hotwords("结结巴巴的书。", "结结巴巴地说。"),
            [],
        )
        self.assertEqual(
            extract_teacher_hotwords("我用 MAC 电脑处理图片。", "我用Mac电脑处理图片。"),
            [],
        )

    def test_safe_teacher_rule_needs_a_multi_character_phonetic_phrase(self):
        self.assertEqual(
            extract_teacher_safe_corrections("盗拔模式效果很好", "豆包模式效果很好"),
            [("盗拔模式", "豆包模式")],
        )
        for baseline, teacher in (
            ("下午三点开会", "下午四点开会"),
            ("我觉得他在说话", "我觉得它在说话"),
            ("维护权利很重要", "维护权力很重要"),
        ):
            with self.subTest(baseline=baseline):
                self.assertEqual(extract_teacher_safe_corrections(baseline, teacher), [])

    def test_infer_commit_correction_matches_retyped_and_edited_phrases(self):
        self.assertEqual(
            infer_commit_correction("干饭三剑客。", "干饭三健客。"),
            ("干饭三剑客", "干饭三健客"),
        )
        self.assertEqual(
            infer_commit_correction("我说干饭三剑客。", "健客"),
            ("干饭三剑客", "干饭三健客"),
        )
        self.assertEqual(
            infer_commit_correction("干饭三剑客", "健"),
            ("干饭三剑客", "干饭三健客"),
        )
        self.assertEqual(
            infer_commit_correction("我说干饭三剑客。", "健"),
            ("干饭三剑客", "干饭三健客"),
        )
        self.assertEqual(
            infer_commit_correction("说过干饭三剑客的视频。", "健"),
            ("干饭三剑客", "干饭三健客"),
        )
        self.assertEqual(
            infer_commit_correction("你需要写一份转侧文档。", "测"),
            ("转侧", "转测"),
        )
        self.assertEqual(
            infer_commit_correction("这个需求转侧了没有？", "测"),
            ("转侧", "转测"),
        )
        self.assertEqual(
            infer_commit_correction("韦玉帅马海荣帮忙看一下。", "蓉"),
            ("马海荣", "马海蓉"),
        )
        self.assertEqual(
            infer_commit_correction("使用瑞迪斯。", "Redis"),
            ("瑞迪斯", "Redis"),
        )
        self.assertTrue(is_safe_auto_promote_pair("干饭三剑客", "干饭三健客"))
        self.assertFalse(is_safe_auto_promote_pair("下午三点", "下午四点"))
        self.assertFalse(is_safe_auto_promote_pair("剑客", "健客"))
        for voice, commit in (
            ("下午三点开会", "四点"),
            ("下午三点开会", "四"),
            ("我觉得他在说话", "她"),
            ("说见", "健"),
            ("今天天气很好", "去吃饭"),
            ("干饭三剑客", "的"),
            ("干饭三剑客", "剑"),
            ("干饭三剑客", "三剑客"),
        ):
            with self.subTest(voice=voice, commit=commit):
                self.assertIsNone(infer_commit_correction(voice, commit))

    def test_detect_reverted_rule(self):
        rules = {"马海荣": "马海蓉", "干饭三剑客": "干饭三健客"}
        for edit in ("荣", "海荣", "马海荣来了。"):
            with self.subTest(edit=edit):
                self.assertEqual(
                    detect_reverted_rule("马海荣来了", "马海蓉来了。", edit, rules),
                    ("马海荣", "马海蓉"),
                )
        self.assertEqual(
            detect_reverted_rule("干饭三剑客", "干饭三健客。", "剑", rules),
            ("干饭三剑客", "干饭三健客"),
        )
        self.assertIsNone(detect_reverted_rule("马海蓉来了", "马海蓉来了。", "荣", rules))
