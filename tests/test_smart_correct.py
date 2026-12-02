import json
import unittest
from unittest.mock import patch

from local_dictation.phonetic import PhoneticIndex
from local_dictation.smart_correct import LlmConfig, extract_context_queries, smart_correct


class _FakeHttpResponse:
    def __init__(self, payload: dict):
        self._raw = json.dumps(payload, ensure_ascii=False).encode("utf-8")

    def read(self) -> bytes:
        return self._raw

    def __enter__(self):
        return self

    def __exit__(self, exc_type, exc, tb):
        return False


class PhoneticAndSmartCorrectTests(unittest.TestCase):
    def test_phonetic_index_matches_chinese_and_english_dev_terms(self):
        index = PhoneticIndex()
        cases = [
            ("我用瑞迪斯做缓存", "Redis"),
            ("我用idea写Java", "IDEA"),
            ("我用open code写代码", "OpenCode"),
            ("我用克劳德口德调试", "Claude Code"),
            ("我用杰米尼查资料", "Gemini"),
        ]
        for sentence, expected_term in cases:
            hits = index.scan_sentence(sentence, min_score=0.78, limit=6)
            self.assertTrue(
                any(hit.replacement == expected_term for hit in hits),
                f"Expected {expected_term} for {sentence!r}, got {hits!r}",
            )

    def test_extract_context_queries_isolates_anchor_from_misspelled_name(self):
        queries = extract_context_queries("董鹿老师是中国足球小将的一员")
        self.assertIn("中国足球小将", queries)

    def test_smart_correct_fixes_misspelled_name_using_wikipedia_and_pinyin(self):
        def fake_search(query: str) -> list[dict]:
            if "中国足球小将" in query:
                return [
                    {"title": "中国足球小将", "snippet": "由知名足球评论员董路发起的青训项目。"},
                    {"title": "董路", "snippet": "董路（1969年8月5日—），中国体育解说员。"},
                ]
            return []

        result = smart_correct("董鹿老师是中国足球小将", search_fn=fake_search)
        candidates = result["candidates"]
        self.assertTrue(candidates)
        self.assertEqual(candidates[0]["revised"], "董路老师是中国足球小将")
        self.assertEqual(candidates[0]["wrong"], "董鹿")
        self.assertEqual(candidates[0]["right"], "董路")

    def test_llm_config_resolves_gemini_and_opencode_defaults(self):
        gem = LlmConfig(provider="gemini", api_key="test-key")
        self.assertTrue(gem.enabled)
        self.assertEqual(gem.resolved_provider, "gemini")
        self.assertEqual(gem.resolved_model, "gemini-2.5-flash-lite")
        self.assertIn("generativelanguage.googleapis.com", gem.resolved_base_url)

        zen = LlmConfig(provider="opencode-zen", api_key="test-key")
        self.assertEqual(zen.resolved_provider, "opencode-zen")
        self.assertEqual(zen.resolved_base_url, "https://opencode.ai/zen/v1")
        self.assertEqual(zen.resolved_model, "deepseek-v4.1-flash-free")

        go = LlmConfig(provider="opencode-go", api_key="test-key")
        self.assertEqual(go.resolved_provider, "opencode-go")
        self.assertEqual(go.resolved_base_url, "https://opencode.ai/zen/go/v1")
        self.assertEqual(go.resolved_model, "deepseek-v4.1-flash")

    def test_smart_correct_calls_gemini_with_google_search_grounding(self):
        captured = {}

        def fake_urlopen(req, timeout=0, context=None):
            captured["url"] = req.full_url
            captured["headers"] = dict(req.header_items())
            captured["body"] = json.loads(req.data.decode("utf-8"))
            return _FakeHttpResponse(
                {
                    "candidates": [
                        {
                            "content": {
                                "parts": [
                                    {
                                        "text": json.dumps(
                                            [
                                                {
                                                    "revised": "我平时用 OpenCode 和 Gemini",
                                                    "wrong": "open code",
                                                    "right": "OpenCode",
                                                    "reason": "Gemini 联网核对",
                                                }
                                            ],
                                            ensure_ascii=False,
                                        )
                                    }
                                ]
                            }
                        }
                    ]
                }
            )

        cfg = LlmConfig(provider="gemini", api_key="dummy-gem-key")
        with patch("local_dictation.smart_correct.urlopen", side_effect=fake_urlopen):
            res = smart_correct(
                "我平时用 open code 和 杰米尼",
                llm_config=cfg,
                search_fn=lambda _: [],
            )

        self.assertEqual(
            captured["url"],
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash-lite:generateContent",
        )
        self.assertEqual(captured["headers"].get("X-goog-api-key"), "dummy-gem-key")
        self.assertEqual(captured["body"]["tools"], [{"google_search": {}}])
        self.assertTrue(any(c["revised"] == "我平时用 OpenCode 和 Gemini" for c in res["candidates"]))

    def test_smart_correct_calls_opencode_go_with_expected_headers(self):
        captured = {}

        def fake_urlopen(req, timeout=0, context=None):
            captured["url"] = req.full_url
            captured["headers"] = dict(req.header_items())
            captured["body"] = json.loads(req.data.decode("utf-8"))
            return _FakeHttpResponse(
                {
                    "choices": [
                        {
                            "message": {
                                "content": json.dumps(
                                    [
                                        {
                                            "revised": "董路老师是中国足球小将",
                                            "wrong": "董鹿",
                                            "right": "董路",
                                            "reason": "OpenCode Go 联网纠错",
                                        }
                                    ],
                                    ensure_ascii=False,
                                )
                            }
                        }
                    ]
                }
            )

        cfg = LlmConfig(provider="opencode-go", api_key="dummy-oc-key", model="glm-5.3-flash")
        with patch("local_dictation.smart_correct.urlopen", side_effect=fake_urlopen):
            res = smart_correct(
                "董鹿老师",
                hint="中国足球小将",
                llm_config=cfg,
                search_fn=lambda _: [],
            )

        self.assertEqual(captured["url"], "https://opencode.ai/zen/go/v1/chat/completions")
        self.assertEqual(captured["headers"].get("Authorization"), "Bearer dummy-oc-key")
        self.assertEqual(captured["headers"].get("X-opencode-client"), "cli")
        self.assertEqual(captured["body"]["model"], "glm-5.3-flash")
        self.assertTrue(any(c["revised"] == "董路老师是中国足球小将" for c in res["candidates"]))


if __name__ == "__main__":
    unittest.main()
