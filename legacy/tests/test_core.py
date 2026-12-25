import unittest

from local_dictation.core import Dictation, Transcript


class Stream:
    def feed(self, pcm):
        return "你好"

    def finish(self):
        return "你好。"


class DictationTest(unittest.TestCase):
    def test_preview_deduplication_and_final_punctuation(self):
        session = Dictation(Stream())
        self.assertEqual(session.feed(b"\0\0"), Transcript("你好", False))
        self.assertIsNone(session.feed(b"\0\0"))
        self.assertEqual(session.finish(), Transcript("你好。", True))

    def test_incomplete_pcm_sample_is_rejected(self):
        with self.assertRaises(ValueError):
            Dictation(Stream()).feed(b"\0")

    def test_finalization_is_single_use(self):
        session = Dictation(Stream())
        session.finish()
        with self.assertRaises(RuntimeError):
            session.feed(b"\0\0")
