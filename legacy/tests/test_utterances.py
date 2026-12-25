import json
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
import unittest
from urllib.request import Request, urlopen

from local_dictation.provider import AsrCapabilities, AsrProvider, AsrSession, AsrTranscript, decode_wav_bytes, encode_wav_bytes
from local_dictation.server import GatewayRuntime, create_server
from local_dictation.utterances import (
    classify_error,
    get_utterance,
    label_utterance,
    list_utterances,
    save_utterance,
    utterance_stats,
)


class _DummySession(AsrSession):
    def __init__(self, text: str):
        self.text = text

    def accept(self, pcm: bytes) -> str:
        return self.text

    def finish(self) -> str:
        return self.text


class _DummyProvider(AsrProvider):
    name = "dummy-asr"
    model_id = "dummy-model"
    capabilities = AsrCapabilities(streaming=True, dynamic_hotwords=True)

    def open_session(self, *, hotwords: tuple[str, ...] = (), language: str = "zh") -> AsrSession:
        return _DummySession("董鹿老师是中国足球小将")

    def transcribe_pcm(self, pcm: bytes, *, hotwords: tuple[str, ...] = (), language: str = "zh") -> AsrTranscript:
        return AsrTranscript(
            text="我用瑞迪斯",
            audio_seconds=len(pcm) / 32000.0,
            decode_seconds=0.01,
            hotword_count=len(hotwords),
            provider_name=self.name,
            model_id=self.model_id,
        )


class UtteranceArchiveTests(unittest.TestCase):
    def test_error_taxonomy_classifies_chinese_phonetic_and_english_errors(self):
        self.assertEqual(classify_error("今天天气好", "今天天气好")["error_category"], "matched")
        self.assertEqual(classify_error("司徒", "师徒")["error_category"], "flat_retroflex")
        self.assertEqual(classify_error("人民", "人名")["error_category"], "nasal_front_back")
        self.assertEqual(classify_error("南宁", "兰宁")["error_category"], "n_l_confusion")
        self.assertEqual(classify_error("发财", "花财")["error_category"], "f_h_confusion")
        self.assertEqual(classify_error("董鹿老师", "董路老师")["error_category"], "homophone_char")
        self.assertEqual(classify_error("我用瑞迪斯", "我用Redis")["error_category"], "en_tech_term")
        self.assertEqual(classify_error("国足球小将", "中国足球小将")["error_category"], "missing_or_extra_char")
        self.assertEqual(classify_error("你好世界", "你好，世界！")["error_category"], "punctuation_or_number")
        self.assertEqual(classify_error("我觉得你真的可以吗。", "你觉得你真的可以吗？")["error_category"], "other_mismatch")

    def test_retention_prunes_matched_before_preserving_errors(self):
        with TemporaryDirectory() as tmp:
            db_path = Path(tmp) / "utterances.sqlite3"
            audio_root = Path(tmp) / "audio"
            chunk = b"\x00\x00" * 210_000  # ~420 KB WAV (3 clips = 1.26 MB > 1 MB cap)

            matched_id = save_utterance(
                db_path, audio_root, pcm=chunk, raw_text="你好", final_text="你好", max_audio_mb=5
            )
            label_utterance(db_path, matched_id, teacher_text="你好", teacher_source="human-ok")

            punct_id = save_utterance(
                db_path, audio_root, pcm=chunk, raw_text="你好吗。", final_text="你好吗。", max_audio_mb=5
            )
            label_utterance(db_path, punct_id, teacher_text="你好吗？", teacher_source="doubao-mac")

            err_id = save_utterance(
                db_path, audio_root, pcm=chunk, raw_text="董鹿", final_text="董鹿", max_audio_mb=5
            )
            label_utterance(db_path, err_id, revised_text="董路")

            # Adding another clip with 1 MB limit forces eviction of matched + punct-only clips first.
            newest_id = save_utterance(
                db_path, audio_root, pcm=chunk, raw_text="第三句", final_text="第三句", max_audio_mb=1
            )

            self.assertFalse(get_utterance(db_path, matched_id)["has_audio"])
            self.assertFalse(get_utterance(db_path, punct_id)["has_audio"])
            self.assertTrue(get_utterance(db_path, err_id)["has_audio"])
            self.assertTrue(get_utterance(db_path, newest_id)["has_audio"])

    def test_teacher_replacement_requires_distinct_contexts_and_respects_forget(self):
        with TemporaryDirectory() as tmp:
            settings = Path(tmp) / "settings.toml"
            settings.write_text("", encoding="utf-8")
            runtime = GatewayRuntime(provider=_DummyProvider(), settings_path=settings)
            db, audio = runtime._utterance_paths()

            def compare(actual, expected):
                utt_id = save_utterance(
                    db, audio, pcm=b"", raw_text=actual, final_text=actual, save_audio=False
                )
                return runtime.label_utterance(utt_id, {
                    "teacher_text": expected, "teacher_source": "doubao-mac", "auto_learn": True,
                })["learn_result"]["learned_corrections"]

            self.assertEqual(compare("请切换盗拔模式。", "请切换豆包模式。"), [])
            self.assertEqual(compare("请切换盗拔模式。", "请切换豆包模式。"), [])
            self.assertEqual(compare("今天用盗拔模式。", "今天用豆包模式。"), [
                {"original": "盗拔模式", "replacement": "豆包模式"},
            ])
            self.assertIn("豆包模式", runtime.profile.format("试用盗拔模式"))
            self.assertEqual(runtime.profile.format("盗拔"), "盗拔")
            self.assertEqual(compare("张开元到了。", "装开源到了。"), [])
            self.assertEqual(compare("三点开始。", "四点开始。"), [])
            runtime.profile.forget("盗拔模式")
            self.assertEqual(compare("再次用盗拔模式。", "再次用豆包模式。"), [])
            self.assertEqual(runtime.profile.format("试用盗拔模式"), "试用盗拔模式")

            compare("申请生疑。", "申请申遗。")
            self.assertIn(
                {"category": "nasal_front_back", "label": "前后鼻音混淆",
                 "recognized": "sheng", "reference": "shen", "count": 1},
                runtime.get_utterance_stats()["pronunciation_channels"],
            )

    def test_server_archives_audio_links_correction_and_serves_workbench(self):
        with TemporaryDirectory() as tmp:
            settings_path = Path(tmp) / "settings.toml"
            settings_path.write_text("", encoding="utf-8")
            runtime = GatewayRuntime(
                provider=_DummyProvider(),
                settings_path=settings_path,
                api_key="tok",
                save_audio=True,
            )
            server = create_server("127.0.0.1", 0, runtime)
            port = server.server_address[1]
            thread = Thread(target=server.serve_forever, daemon=True)
            thread.start()
            self.addCleanup(lambda: (server.shutdown(), server.server_close(), thread.join(timeout=2)))

            # 1. HTTP transcription archives WAV and returns utterance_id
            wav = encode_wav_bytes(b"\x01\x00" * 1600)
            req = Request(
                f"http://127.0.0.1:{port}/v1/audio/transcriptions",
                data=json.dumps({"audio_base64": __import__("base64").b64encode(wav).decode("ascii")}).encode("utf-8"),
                headers={"Content-Type": "application/json", "Authorization": "Bearer tok"},
                method="POST",
            )
            with urlopen(req, timeout=5) as resp:
                tx = json.loads(resp.read().decode("utf-8"))
            utt_id = tx["utterance_id"]
            self.assertTrue(utt_id)

            # 2. Fetch archived WAV over HTTP
            with urlopen(
                Request(f"http://127.0.0.1:{port}/v1/utterances/{utt_id}/audio", headers={"Authorization": "Bearer tok"}),
                timeout=5,
            ) as resp:
                fetched_wav = resp.read()
            pcm, _ = decode_wav_bytes(fetched_wav)
            self.assertEqual(len(pcm), 3200)

            # 3. Label as Doubao teacher transcript with auto_learn=True -> classifies & remembers
            label_req = Request(
                f"http://127.0.0.1:{port}/v1/utterances/{utt_id}/label",
                data=json.dumps(
                    {
                        "teacher_text": "我用Redis。",
                        "teacher_source": "doubao-mac",
                        "auto_learn": True,
                    }
                ).encode("utf-8"),
                headers={"Content-Type": "application/json", "Authorization": "Bearer tok"},
                method="POST",
            )
            with urlopen(label_req, timeout=5) as resp:
                labeled = json.loads(resp.read().decode("utf-8"))
            self.assertEqual(labeled["utterance"]["status"], "teacher_diff")
            self.assertEqual(labeled["utterance"]["error_category"], "en_tech_term")
            self.assertEqual(
                labeled["learn_result"]["learned_hotwords"],
                [{"alias": "瑞迪斯", "term": "Redis"}],
            )
            self.assertIn("Redis", runtime.profile.learned_hotwords)
            self.assertNotIn("瑞迪斯", runtime.profile.corrections)

            with urlopen(
                Request(f"http://127.0.0.1:{port}/v1/lexicon/transfer", headers={"Authorization": "Bearer tok"}),
                timeout=5,
            ) as resp:
                self.assertIn("attachment", resp.headers["Content-Disposition"])
                transfer = json.load(resp)
            self.assertEqual(transfer["entries"], [{"term": "Redis", "aliases": ["瑞迪斯"]}])
            self.assertNotIn("correction_events", transfer)

            # 4. Stats & workbench HTML endpoints work
            with urlopen(
                Request(f"http://127.0.0.1:{port}/v1/utterances/stats", headers={"Authorization": "Bearer tok"}),
                timeout=5,
            ) as resp:
                stats = json.loads(resp.read().decode("utf-8"))
            self.assertEqual(stats["total"], 1)
            self.assertEqual(stats["by_error_category"][0]["category"], "en_tech_term")

            with urlopen(f"http://127.0.0.1:{port}/corpus", timeout=5) as resp:
                html_text = resp.read().decode("utf-8")
            self.assertIn("LocalDictation 语音语料对照台", html_text)

            # 5. Runtime A ignores a stored teacher transcript and uses only local evidence.
            save_utterance(
                runtime._utterance_paths()[0],
                runtime._utterance_paths()[1],
                pcm=b"\x01\x00" * 1600,
                raw_text="赛后采访王教练和林景辰求援",
                final_text="赛后采访王教练和林景辰求援。",
            )
            latest_id = list_utterances(runtime._utterance_paths()[0], limit=1)[0]["id"]
            label_utterance(
                runtime._utterance_paths()[0],
                latest_id,
                teacher_text="赛后采访王教练和林景辰球员。",
                teacher_source="doubao-mac",
            )
            cand_req = Request(
                f"http://127.0.0.1:{port}/v1/instant-candidates",
                data=json.dumps(
                    {
                        "text": "林景辰求援",
                        "run_doubao": False,
                        "run_wiki": False,
                    }
                ).encode("utf-8"),
                headers={"Content-Type": "application/json", "Authorization": "Bearer tok"},
                method="POST",
            )
            with urlopen(cand_req, timeout=5) as resp:
                cand_data = json.loads(resp.read().decode("utf-8"))
            self.assertEqual(cand_data["doubao_status"], "not_requested")
            self.assertEqual(cand_data["doubao_text"], "")
            self.assertFalse(any(item["reason"].startswith("豆包") for item in cand_data["candidates"]))


if __name__ == "__main__":
    unittest.main()
