import json
import unittest
from unittest.mock import patch

from local_dictation.phonetic import PhoneticIndex
from local_dictation.smart_correct import (
    ContextualDisambiguatorConfig,
    LlmConfig,
    collect_contextual_candidates,
    disambiguate_context,
    extract_context_queries,
    probe_ollama_model,
    resolve_local_disambiguator,
    smart_correct,
)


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

    def test_contextual_disambiguator_gates_on_length_and_word_boundaries(self):
        aliases = {"心底": ("Cindy",), "麦克": ("Mac",)}
        self.assertEqual(collect_contextual_candidates("心底。", aliases), [])
        self.assertEqual(collect_contextual_candidates("她对着麦克风唱了一首歌。", aliases), [])

        # Does not match "麦克风", only the standalone second "麦克".
        hits = collect_contextual_candidates("我拿麦克风测了一下麦克的音量。", aliases)
        self.assertEqual(len(hits), 1)
        self.assertEqual(hits[0][2], "麦克")
        cfg = ContextualDisambiguatorConfig(model="qwen2.5:3b")
        out, swaps = disambiguate_context(
            "我拿麦克风测了一下麦克的音量。",
            aliases,
            cfg,
            chooser=lambda _c, _w, opts: 1 if "Mac的音量" in opts[1] else 0,
        )
        self.assertEqual(out, "我拿麦克风测了一下Mac的音量。")
        self.assertEqual(len(swaps), 1)

    def test_context_candidates_cannot_replace_spoken_version_numbers(self):
        sentence = "我测试 Gemini 1.5 Flash，屏幕上写着 Gemini 2.5。"
        for aliases in (
            {"Gemini 1.5": ("Gemini 2.5",)},
            {"Gemini": ("Gemini 2.5",)},
        ):
            self.assertEqual(collect_contextual_candidates(sentence, aliases), [])
            revised, swaps = disambiguate_context(
                sentence,
                aliases,
                ContextualDisambiguatorConfig(model="qwen2.5:3b"),
                chooser=lambda _cfg, _wrong, _options: 1,
            )
            self.assertEqual(revised, sentence)
            self.assertEqual(swaps, [])

    def test_disambiguate_context_calls_local_ollama_and_falls_back_safely(self):
        cfg = ContextualDisambiguatorConfig(base_url="http://127.0.0.1:11434", model="qwen2.5:3b")
        aliases = {"心底": ("Cindy",)}

        with patch(
            "local_dictation.smart_correct.urlopen",
            return_value=_FakeHttpResponse({"message": {"content": "1"}}),
        ):
            revised, swaps = disambiguate_context("刚才我后面才授权了心底使用麦克风。", aliases, cfg)
        self.assertEqual(revised, "刚才我后面才授权了Cindy使用麦克风。")
        self.assertEqual(swaps[0]["right"], "Cindy")

        with patch("local_dictation.smart_correct.urlopen", side_effect=TimeoutError("slow")):
            fallback, no_swaps = disambiguate_context("我在心底里非常感谢你。", aliases, cfg)
        self.assertEqual(fallback, "我在心底里非常感谢你。")
        self.assertEqual(no_swaps, [])

        with patch(
            "local_dictation.smart_correct.urlopen",
            return_value=_FakeHttpResponse({"models": [{"name": "mxbai-embed-large:latest"}, {"name": "qwen2.5:3b"}]}),
        ):
            self.assertEqual(probe_ollama_model(), "qwen2.5:3b")
            resolved = resolve_local_disambiguator("auto")
            self.assertIsNotNone(resolved)
            self.assertEqual(resolved.model, "qwen2.5:3b")
        self.assertIsNone(resolve_local_disambiguator("off"))

    def test_fuzzy_homophone_recall_rolling_context_and_negative_suppression(self):
        aliases = {"心底": ("Cindy",)}
        # Unseen homophone variant "新迪" (same pinyin xin di) recalls Cindy without explicit literal match.
        fuzzy_hits = collect_contextual_candidates("帮我给新迪发一条消息。", aliases)
        self.assertEqual(len(fuzzy_hits), 1)
        self.assertEqual(fuzzy_hits[0][2], "新迪")
        self.assertEqual(fuzzy_hits[0][3], ("Cindy",))

        cfg = ContextualDisambiguatorConfig(model="qwen2.5:3b")
        called = {"n": 0}

        def spy_chooser(_cfg, _w, opts):
            called["n"] += 1
            return 1

        # Negative collocation token ("发自") blocks replacement cleanly without calling LLM.
        blocked, no_swaps = disambiguate_context(
            "我发自心底感谢你。",
            aliases,
            cfg,
            chooser=spy_chooser,
            context_evidence={"Cindy": {"pos": {"消息": 1}, "neg": {"发自": 1}}},
        )
        self.assertEqual(blocked, "我发自心底感谢你。")
        self.assertEqual(no_swaps, [])
        self.assertEqual(called["n"], 0)

        # Positive collocation support (>= 2 tokens) + rolling context works reliably.
        auto_out, auto_swaps = disambiguate_context(
            "请给新迪发一条消息。",
            aliases,
            cfg,
            chooser=spy_chooser,
            context_evidence={"Cindy": {"pos": {"请": 1, "消息": 1}, "neg": {}}},
        )
        self.assertEqual(auto_out, "请给Cindy发一条消息。")
        self.assertEqual(auto_swaps[0]["source"], "collocation")

    def test_contextual_aliases_accept_single_string_values(self):
        hits = collect_contextual_candidates("他们觉得阿里佩很轻易的就能支付。", {"阿里配": "Alipay"})
        self.assertEqual(len(hits), 1)
        self.assertEqual(hits[0][2], "阿里佩")
        self.assertEqual(hits[0][3], ("Alipay",))

    def test_same_sentence_consistency_propagates_strong_collocation_winner(self):
        out, swaps = disambiguate_context(
            "他们之所以不用阿里配的原因就是因为他们觉得阿里佩很轻易的就能。",
            {"阿里配": ("Alipay",)},
            None,
            context_evidence={"Alipay": {"pos": {"不用": 1, "觉得": 1, "轻易": 1}, "neg": {}}},
        )
        self.assertEqual(out, "他们之所以不用Alipay的原因就是因为他们觉得Alipay很轻易的就能。")
        self.assertEqual(len(swaps), 2)
        self.assertEqual({s["source"] for s in swaps}, {"collocation", "sentence-consistency"})


if __name__ == "__main__":
    unittest.main()
