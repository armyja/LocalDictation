import unittest

from local_dictation.letters import GLOSSARY, hotwords, join


class JoinTests(unittest.TestCase):
    def test_letters_spelled_one_by_one_are_joined(self):
        self.assertEqual(join("我用 H T M L 写页面"), "我用 HTML 写页面")
        self.assertEqual(join("调用 A P I 返回 S N"), "调用 API 返回 S N")
        self.assertEqual(join("打开 P D F 文件"), "打开 PDF 文件")

    def test_written_forms_keep_their_own_capitalisation(self):
        self.assertEqual(join("连接 W I F I"), "连接 WiFi")
        self.assertEqual(join("用 G I T H U B"), "用 GitHub")

    def test_unknown_runs_are_left_alone(self):
        self.assertEqual(join("X Y Z 三个未知"), "X Y Z 三个未知")
        self.assertEqual(join("A B 选项"), "A B 选项")

    def test_always_joins_every_run(self):
        self.assertEqual(join("X Y Z 三个未知", "always"), "XYZ 三个未知")
        self.assertEqual(join("A B 选项", "always"), "AB 选项")

    def test_off_changes_nothing(self):
        self.assertEqual(join("我用 H T M L 写页面", "off"), "我用 H T M L 写页面")

    def test_words_and_dotted_letters_are_not_touched(self):
        self.assertEqual(join("Please open the HTML file"), "Please open the HTML file")
        self.assertEqual(join("H.T.M.L"), "H.T.M.L")

    def test_extra_words_extend_the_table(self):
        self.assertEqual(join("用 K V M 跑虚拟机", extra=("KVM",)), "用 KVM 跑虚拟机")

    def test_glossary_is_offered_as_hotwords(self):
        self.assertIn("HTML", hotwords())
        self.assertIn("KVM", hotwords(("KVM",)))
        self.assertTrue(all(len(word) > 1 for word in GLOSSARY))


if __name__ == "__main__":
    unittest.main()
