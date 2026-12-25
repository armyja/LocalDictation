import sys
import unittest
from unittest.mock import patch

from local_dictation.eval_metrics import (
    aggregate_mer,
    classify_code_switch,
    process_max_rss_mb,
    score_mer,
    tokenize_mixed,
    transcribe_paced,
)


class _DummySession:
    hotword_count = 0

    def __init__(self):
        self._bytes = 0

    def feed(self, pcm: bytes) -> str:
        self._bytes += len(pcm)
        if self._bytes >= 2560:
            return "用 Redis"
        return ""

    def finish(self) -> str:
        return "用 Redis 做缓存"


class _DummyProvider:
    def open_session(self, hotwords=(), language="zh"):
        return _DummySession()


class EvalMetricsTests(unittest.TestCase):
    def test_tokenize_mixed_char_and_word_units(self):
        self.assertEqual(tokenize_mixed("用 Redis 做缓存！"), ["用", "redis", "做", "缓", "存"])
        self.assertEqual(tokenize_mixed("I'm checking QueryDSL."), ["i'm", "checking", "querydsl"])
        self.assertEqual(tokenize_mixed("we are [UNK] right now"), ["we", "are", "right", "now"])

    def test_score_mer_user_example(self):
        counts = score_mer("用 Redis 做缓存", "用 RabbitMQ 做缓存")
        self.assertEqual(counts.ref_len, 5)
        self.assertEqual((counts.subs, counts.dels, counts.ins), (1, 0, 0))
        self.assertAlmostEqual(counts.mer, 0.2)

    def test_classify_code_switch(self):
        self.assertEqual(classify_code_switch("我今天要用 Redis"), "mixed")
        self.assertEqual(classify_code_switch("今天天气不错"), "zh")
        self.assertEqual(classify_code_switch("hello world"), "en")

    def test_aggregate_mer_by_subset(self):
        recs = [
            {"subset": "mixed", "subs": 1, "dels": 0, "ins": 0, "ref_len": 5},
            {"subset": "zh", "subs": 0, "dels": 1, "ins": 0, "ref_len": 4},
        ]
        summary = aggregate_mer(recs)
        self.assertEqual(summary["all"]["utterances"], 2)
        self.assertEqual(summary["all"]["edits"], 2)
        self.assertEqual(summary["all"]["ref_tokens"], 9)
        self.assertAlmostEqual(summary["all"]["mer"], round(2 / 9, 4))
        self.assertAlmostEqual(summary["mixed"]["mer"], 0.2)
        self.assertAlmostEqual(summary["zh"]["mer"], 0.25)

    def test_transcribe_paced_measures_wall_and_release_latency(self):
        pcm = b"\x00\x00" * 3200  # 0.2s @ 16kHz
        paced = transcribe_paced(_DummyProvider(), pcm, chunk_bytes=1280, pacing=20.0)
        self.assertEqual(paced.text, "用 Redis 做缓存")
        self.assertIsNotNone(paced.first_partial_wall_ms)
        self.assertGreaterEqual(paced.final_after_release_ms, 0.0)

    def test_rss_metric_handles_platform_without_resource_module(self):
        with patch.dict("sys.modules", {"resource": None}):
            value = process_max_rss_mb()
        if sys.platform == "win32":
            self.assertIsNotNone(value)
            self.assertGreater(value, 0)
        else:
            self.assertIsNone(value)


if __name__ == "__main__":
    unittest.main()
