import base64
import json
import os
from pathlib import Path
import socket
import struct
from tempfile import TemporaryDirectory
from threading import Thread
import unittest
from urllib.error import HTTPError
from urllib.request import Request, urlopen
import zipfile

from local_dictation.provider import AsrCapabilities, AsrTranscript, encode_wav_bytes
from local_dictation.server import GatewayRuntime, create_server, ws_recv_frame
from local_dictation.smart_correct import ContextualDisambiguatorConfig
from unittest.mock import patch
from scripts.build_cyime_plugins import build_plugins


class _MockSession:
    def __init__(self, hotwords):
        self.hotword_count = len(hotwords)
        self._chunks = 0

    def feed(self, pcm: bytes) -> str:
        self._chunks += 1
        return "我觉得瑞迪斯" if self._chunks == 1 else "我觉得瑞迪斯的性能"

    def finish(self) -> str:
        return "我觉得瑞迪斯的性能很好"


class _MockProvider:
    name = "mock-asr"
    model_id = "mock-v1"
    capabilities = AsrCapabilities(streaming=True, dynamic_hotwords=True)

    def __init__(self, transcript_text="我觉得瑞迪斯的性能很好"):
        self.transcript_text = transcript_text
        self.seen_hotwords = ()

    def open_session(self, hotwords=(), language="zh"):
        self.seen_hotwords = hotwords
        return _MockSession(hotwords)

    def transcribe_pcm(self, pcm: bytes, hotwords=(), language="zh") -> AsrTranscript:
        self.seen_hotwords = hotwords
        return AsrTranscript(
            text=self.transcript_text,
            final=True,
            audio_seconds=len(pcm) / 32000,
            decode_seconds=0.01,
            provider_name=self.name,
            model_id=self.model_id,
            hotword_count=len(hotwords),
        )


class GatewayServerTests(unittest.TestCase):
    def setUp(self):
        self.folder = TemporaryDirectory()
        self.addCleanup(self.folder.cleanup)
        self.settings_path = Path(self.folder.name) / "settings.toml"
        self.settings_path.write_text('hotwords = []\nletter_hotwords = false\n', encoding="utf-8")
        self.provider = _MockProvider()
        self.runtime = GatewayRuntime(
            provider=self.provider,
            settings_path=self.settings_path,
            api_key="secret-token",
        )
        self.server = create_server("127.0.0.1", 0, self.runtime)
        self.port = self.server.server_address[1]
        self.thread = Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()
        self.addCleanup(self._stop_server)

    def _stop_server(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=2)

    def _request(self, method, path, *, body=None, headers=None):
        req_headers = {"Authorization": "Bearer secret-token"}
        if headers:
            req_headers.update(headers)
        req = Request(f"http://127.0.0.1:{self.port}{path}", data=body, headers=req_headers, method=method)
        with urlopen(req, timeout=5) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8"))

    def test_auth_health_and_multipart_transcription_with_correction_loop(self):
        status, health = self._request("GET", "/healthz")
        self.assertEqual(status, 200)
        self.assertTrue(health["ok"])

        unauthorized = Request(f"http://127.0.0.1:{self.port}/v1/lexicon", method="GET")
        with self.assertRaises(HTTPError) as ctx:
            urlopen(unauthorized, timeout=5)
        self.assertEqual(ctx.exception.code, 401)

        # 1. Submit semantic rewrite -> ignored
        _, semantic = self._request(
            "POST",
            "/v1/corrections",
            body=json.dumps({"original": "下午三点开会", "revised": "下午四点开会"}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertIsNone(semantic["learned"])

        # 2. Submit pronunciation correction -> learned
        _, learned = self._request(
            "POST",
            "/v1/corrections",
            body=json.dumps({
                "original": "我觉得瑞迪斯的性能很好",
                "revised": "我觉得 Redis 的性能很好",
                "app_id": "com.tencent.mm",
                "source": "cyime-lua-tool",
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(learned["learned"], {"original": "瑞迪斯", "replacement": "Redis"})

        # 3. Homophone suggestion works
        _, sugg = self._request(
            "POST",
            "/v1/suggestions",
            body=json.dumps({"word": "瑞迪思"}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertIn("Redis", sugg["suggestions"])

        # 4. Multipart /v1/audio/transcriptions (CyIME OnlineSpeechApi path) applies learned rule & hotword
        wav = encode_wav_bytes(b"\x00\x00" * 1600)
        boundary = "----TestBoundary123"
        multipart = (
            f"--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nx-asr\r\n"
            f"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\n"
            "Content-Type: audio/wav\r\n\r\n"
        ).encode("utf-8") + wav + f"\r\n--{boundary}--\r\n".encode("utf-8")
        _, transcribed = self._request(
            "POST",
            "/v1/audio/transcriptions",
            body=multipart,
            headers={"Content-Type": f"multipart/form-data; boundary={boundary}"},
        )
        self.assertEqual(transcribed["text"], "我觉得Redis的性能很好。")
        self.assertIn("Redis", self.provider.seen_hotwords)

        # 5. JSON base64 /v1/audio/transcriptions (CyIME Lua speech plugin path)
        b64 = base64.b64encode(wav).decode("ascii")
        _, transcribed_json = self._request(
            "POST",
            "/v1/audio/transcriptions",
            body=json.dumps({"audio_base64": b64, "language": "zh"}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(transcribed_json["text"], "我觉得Redis的性能很好。")

    def test_single_han_name_correction_expands_to_full_name_and_applies(self):
        _, short_name = self._request(
            "POST",
            "/v1/corrections",
            body=json.dumps({
                "original": "林景晨。",
                "revised": "林景辰。",
                "source": "cyime-lua-tool",
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(short_name["learned"], {"original": "林景晨", "replacement": "林景辰"})
        self.assertEqual(self.runtime.profile.format("林景晨", final=True), "林景辰。")
        self.assertIn("林景辰", self.runtime.profile.session_terms(""))

        _, sentence_name = self._request(
            "POST",
            "/v1/corrections",
            body=json.dumps({
                "original": "李明元打进了一粒关键进球。",
                "revised": "李明源打进了一粒关键进球。",
                "source": "cyime-lua-tool",
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(sentence_name["learned"], {"original": "李明元", "replacement": "李明源"})

        _, pronoun = self._request(
            "POST",
            "/v1/corrections",
            body=json.dumps({
                "original": "他很开心。",
                "revised": "她很开心。",
                "source": "cyime-lua-tool",
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(pronoun["learned"], {"original": "他", "replacement": "她"})
        self.assertEqual(self.runtime.profile.format("他很开心", final=True), "他很开心。")

    def test_repeated_teacher_phonetic_phrase_promotes_after_two_distinct_utterances(self):
        samples = (
            ("盗拔模式效果很好", "豆包模式效果很好"),
            ("盗拔模式延迟很低", "豆包模式延迟很低"),
        )
        for raw_text, teacher_text in samples:
            self.provider.transcript_text = raw_text
            result = self.runtime.transcribe_wav(encode_wav_bytes(b"\x01\x00" * 800))
            labeled = self.runtime.label_utterance(
                result["utterance_id"],
                {"teacher_text": teacher_text, "teacher_source": "doubao-mac", "auto_learn": True},
            )
        self.assertEqual(
            labeled["learn_result"]["learned_corrections"],
            [{"original": "盗拔模式", "replacement": "豆包模式"}],
        )
        self.assertEqual(self.runtime.profile.format("盗拔模式再次启动"), "豆包模式再次启动")

    def test_websocket_streaming_emits_partial_and_final(self):
        self.runtime.submit_correction({"wrong": "瑞迪斯", "right": "Redis"})

        def send_client_frame(sock, opcode, payload):
            mask = os.urandom(4)
            header = bytearray([0x80 | opcode])
            length = len(payload)
            if length < 126:
                header.append(0x80 | length)
            elif length < 65536:
                header.append(0x80 | 126)
                header.extend(struct.pack("!H", length))
            else:
                header.append(0x80 | 127)
                header.extend(struct.pack("!Q", length))
            header.extend(mask)
            masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
            sock.sendall(bytes(header) + masked)

        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as sock:
            key = base64.b64encode(os.urandom(16)).decode("ascii")
            handshake = (
                f"GET /v1/audio/stream?language=zh&app_id=cyime-android HTTP/1.1\r\n"
                f"Host: 127.0.0.1:{self.port}\r\n"
                f"Upgrade: websocket\r\n"
                f"Connection: Upgrade\r\n"
                f"Authorization: Bearer secret-token\r\n"
                f"Sec-WebSocket-Key: {key}\r\n"
                f"Sec-WebSocket-Version: 13\r\n\r\n"
            )
            sock.sendall(handshake.encode("ascii"))
            raw_resp = b""
            while b"\r\n\r\n" not in raw_resp:
                raw_resp += sock.recv(1024)
            self.assertIn(b"101 Switching Protocols", raw_resp)

            send_client_frame(sock, 0x2, b"\x00\x00" * 640)
            op1, p1 = ws_recv_frame(sock)
            self.assertEqual(op1, 0x1)
            self.assertEqual(json.loads(p1.decode("utf-8")), {"type": "partial", "text": "我觉得Redis"})

            send_client_frame(sock, 0x2, b"\x00\x00" * 640)
            op2, p2 = ws_recv_frame(sock)
            self.assertEqual(op2, 0x1)
            self.assertEqual(json.loads(p2.decode("utf-8")), {"type": "partial", "text": "我觉得Redis的性能"})

            send_client_frame(sock, 0x1, b'{"type":"finish"}')
            op3, p3 = ws_recv_frame(sock)
            self.assertEqual(op3, 0x1)
            final_msg = json.loads(p3.decode("utf-8"))
            self.assertEqual(final_msg["type"], "final")
            self.assertEqual(final_msg["text"], "我觉得Redis的性能很好。")

    def test_suggestions_include_builtin_phonetic_tech_terms(self):
        status, body = self._request(
            "POST",
            "/v1/suggestions",
            body=json.dumps({"word": "我用瑞迪斯和克劳德口德"}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        suggestions = body["suggestions"]
        self.assertTrue(any("Redis" in item for item in suggestions))
        self.assertTrue(any("Claude Code" in item for item in suggestions))

    def test_utterance_matching_rejects_duplicate_and_mismatched_text(self):
        first_id = self.runtime.record_utterance(
            pcm=b"\x00\x00" * 160,
            raw_text="第一句重复内容",
            final_text="第一句重复内容。",
        )
        second_id = self.runtime.record_utterance(
            pcm=b"\x00\x00" * 160,
            raw_text="第一句重复内容",
            final_text="第一句重复内容。",
        )
        db_path, _ = self.runtime._utterance_paths()
        match, status = self.runtime._find_matching_utterance(db_path, "第一句重复内容。")
        self.assertIsNone(match)
        self.assertEqual(status, "ambiguous")

        match, status = self.runtime._find_matching_utterance(
            db_path, "第二段完全不同", utterance_id=first_id
        )
        self.assertIsNone(match)
        self.assertEqual(status, "id_text_mismatch")
        with self.assertRaisesRegex(ValueError, "避免串到另一句话"):
            self.runtime.submit_correction({
                "original": "第二段完全不同",
                "revised": "第三段",
                "wrong": "错词",
                "right": "正确词",
                "utterance_id": second_id,
            })

    def test_privacy_defaults_make_recording_and_external_queries_opt_in(self):
        from unittest.mock import patch

        from local_dictation.provider import encode_wav_bytes
        from local_dictation import utterances

        self.assertFalse(self.runtime.save_audio)
        self.assertFalse(self.runtime.online_correction)
        result = self.runtime.transcribe_wav(encode_wav_bytes(b"\x01\x00" * 800))
        db_path, audio_root = self.runtime._utterance_paths()
        self.assertFalse(utterances.get_utterance(db_path, result["utterance_id"])["has_audio"])
        self.assertFalse(audio_root.exists())
        with patch("local_dictation.smart_correct.search_wikipedia", side_effect=AssertionError("network query")):
            self.runtime.ai_correct({"original": "我用瑞迪斯"})
            self.runtime.instant_candidates({"text": "我用瑞迪斯", "run_wiki": True})

    def test_nonloopback_needs_key_and_query_string_cannot_authorize(self):
        from urllib.error import HTTPError

        unkeyed = GatewayRuntime(provider=self.provider, settings_path=self.settings_path)
        with self.assertRaisesRegex(ValueError, "requires --api-key"):
            create_server("0.0.0.0", 0, unkeyed)
        local = create_server("127.0.0.1", 0, unkeyed)
        local.server_close()
        with self.assertRaises(HTTPError) as error:
            urlopen(f"http://127.0.0.1:{self.port}/v1/lexicon?api_key=secret-token", timeout=3)
        self.assertEqual(error.exception.code, 401)
        error.exception.close()

    def test_ai_correct_endpoint_resolves_search_and_phonetic_candidates(self):
        self.runtime.online_correction = True
        from unittest.mock import patch

        fake_wiki = lambda query, **kwargs: (
            [{"title": "董路", "snippet": "董路（1969年8月5日—），中国足球小将创始人。"}]
            if "中国足球小将" in query
            else []
        )
        with patch("local_dictation.smart_correct.search_wikipedia", side_effect=fake_wiki):
            status, body = self._request(
                "POST",
                "/v1/ai-correct",
                body=json.dumps({"original": "董鹿老师是中国足球小将"}).encode("utf-8"),
                headers={"Content-Type": "application/json"},
            )
        self.assertEqual(status, 200)
        candidates = body["candidates"]
        self.assertTrue(any(item["revised"] == "董路老师是中国足球小将" for item in candidates))
        top = next(item for item in candidates if item["revised"] == "董路老师是中国足球小将")
        self.assertEqual((top["wrong"], top["right"]), ("董鹿", "董路"))

    def test_corrections_split_multi_term_pairs_cleanly(self):
        status, body = self._request(
            "POST",
            "/v1/corrections",
            body=json.dumps(
                {
                    "original": "我用克劳德口德和瑞迪斯写代码",
                    "revised": "我用Claude Code和Redis写代码",
                    "wrong": "克劳德口德 / 瑞迪斯",
                    "right": "Claude Code / Redis",
                    "confirm": True,
                }
            ).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        self.assertEqual(
            body["learned_all"],
            [
                {"original": "克劳德口德", "replacement": "Claude Code"},
                {"original": "瑞迪斯", "replacement": "Redis"},
            ],
        )

    def test_instant_candidates_returns_word_span_and_ws_code_mode_prioritizes_tech_terms(self):
        self.runtime.profile.remember_hotword("事务")
        self.runtime.profile.remember_hotword("FastAPI")
        for idx in range(10):
            self.runtime.profile.remember_hotword(f"张开元{idx}")

        status, body = self._request(
            "POST",
            "/v1/instant-candidates",
            body=json.dumps({
                "text": "请先提交这个事物。",
                "run_doubao": False,
                "run_wiki": False,
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        self.assertTrue(body["candidates"])
        top = body["candidates"][0]
        self.assertEqual(top["revised"], "请先提交这个事务。")
        self.assertEqual(top["wrong"], "事物")
        self.assertEqual(top["right"], "事务")

        # Verify WebSocket mode=code uses app-aware tech hotwords.
        import socket
        import base64 as _b64
        key = _b64.b64encode(os.urandom(16)).decode("ascii")
        sock = socket.create_connection(("127.0.0.1", self.port), timeout=5)
        self.addCleanup(sock.close)
        req = (
            f"GET /v1/audio/stream?app_id=cyime-android&language=zh&mode=code HTTP/1.1\r\n"
            f"Host: 127.0.0.1:{self.port}\r\n"
            f"Upgrade: websocket\r\n"
            f"Connection: Upgrade\r\n"
            f"Authorization: Bearer secret-token\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n\r\n"
        )
        sock.sendall(req.encode("ascii"))
        sock.recv(4096)
        payload = b'{"type":"finish"}'
        mask = os.urandom(4)
        header = bytearray([0x81, 0x80 | len(payload)]) + mask
        sock.sendall(bytes(header) + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))
        sock.recv(4096)
        self.assertIn("FastAPI", self.provider.seen_hotwords)

    def test_observe_commit_and_field_edit_learn_candidate_without_auto_replacement(self):
        self.provider.transcript_text = "干饭三剑客"
        self.runtime.transcribe_wav(
            encode_wav_bytes(b"\x01\x00" * 800),
            app_id="cyime-android",
        )
        status, obs = self._request(
            "POST",
            "/v1/observe-commit",
            body=json.dumps({
                "committed_text": "健客",
                "app_id": "cyime-android",
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        self.assertEqual(obs["learned_hotword"], {"alias": "干饭三剑客", "term": "干饭三健客"})
        self.assertIsNone(obs["promoted"])
        self.assertIn("干饭三健客", self.runtime.profile.learned_hotwords)
        self.assertNotIn("干饭三剑客", self.runtime.profile.learned)

        # Subsequent instant-candidates query surfaces the learned candidate for the wrong utterance.
        _, cand = self._request(
            "POST",
            "/v1/instant-candidates",
            body=json.dumps({
                "text": "干饭三剑客。",
                "app_id": "cyime-android",
                "run_doubao": False,
                "run_wiki": False,
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertTrue(any(item["right"] == "干饭三健客" for item in cand["candidates"]))

        # Second distinct utterance with even a 1-char edit promotes to automatic correction.
        self.runtime.transcribe_wav(
            encode_wav_bytes(b"\x01\x00" * 800),
            app_id="cyime-android",
        )
        status2, obs2 = self._request(
            "POST",
            "/v1/observe-commit",
            body=json.dumps({
                "committed_text": "健",
                "app_id": "cyime-android",
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status2, 200)
        self.assertEqual(obs2["promoted"], {"original": "干饭三剑客", "replacement": "干饭三健客"})
        self.assertEqual(self.runtime.profile.learned.get("干饭三剑客"), "干饭三健客")

        third = self.runtime.transcribe_wav(
            encode_wav_bytes(b"\x01\x00" * 800),
            app_id="cyime-android",
        )
        self.assertEqual(third["text"], "干饭三健客。")

        # Reverting an auto-applied correction immediately undoes and blocks re-promotion.
        status3, obs3 = self._request(
            "POST",
            "/v1/observe-commit",
            body=json.dumps({
                "committed_text": "剑",
                "app_id": "cyime-android",
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status3, 200)
        self.assertEqual(obs3["undone_rule"], {"original": "干饭三剑客", "replacement": "干饭三健客"})
        self.assertIsNone(obs3["learned_hotword"])
        self.assertNotIn("干饭三剑客", self.runtime.profile.learned)

        fourth = self.runtime.transcribe_wav(
            encode_wav_bytes(b"\x01\x00" * 800),
            app_id="cyime-android",
        )
        self.assertEqual(fourth["text"], "干饭三剑客。")

    def test_lexicon_review_approve_reject_and_undo(self):
        self.runtime.profile.remember_hotword("韦玉帅", alias="韦御帅", source="cyime-commit-watch")
        self.runtime.profile.remember_hotword("个需求转测", alias="个需求转侧", source="cyime-commit-watch")

        status, rev = self._request("GET", "/v1/lexicon/review")
        self.assertEqual(status, 200)
        self.assertEqual(rev["stats"]["pending_count"], 2)
        self.assertEqual({item["term"] for item in rev["pending"]}, {"韦玉帅", "个需求转测"})

        status, rev2 = self._request(
            "POST",
            "/v1/lexicon/review",
            body=json.dumps({"action": "approve", "term": "韦玉帅", "alias": "韦御帅"}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        self.assertEqual(self.runtime.profile.learned.get("韦御帅"), "韦玉帅")
        self.assertEqual(rev2["stats"]["pending_count"], 1)
        self.assertEqual(rev2["stats"]["rules_count"], 1)

        status, rev3 = self._request(
            "POST",
            "/v1/lexicon/review",
            body=json.dumps({"action": "reject", "term": "个需求转测", "alias": "个需求转侧"}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        self.assertEqual(rev3["stats"]["pending_count"], 0)
        self.assertNotIn("个需求转测", self.runtime.profile.learned_hotwords)

        status, rev4 = self._request(
            "POST",
            "/v1/lexicon/review",
            body=json.dumps({"action": "undo", "original": "韦御帅", "replacement": "韦玉帅"}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(status, 200)
        self.assertEqual(rev4["stats"]["rules_count"], 0)
        self.assertNotIn("韦御帅", self.runtime.profile.learned)

    def test_cyime_plugin_packager_produces_valid_xipk_archives(self):
        repo_root = Path(__file__).resolve().parent.parent
        archives = build_plugins(repo_root)
        names = {path.name for path in archives}
        self.assertIn("local-dictation-tool-0.5.7.xipk", names)
        self.assertIn("local-dictation-asr-0.3.3.xipk", names)
        for archive in archives:
            with zipfile.ZipFile(archive, "r") as zf:
                entries = set(zf.namelist())
                self.assertIn("manifest.yaml", entries)
                self.assertIn("main.lua", entries)

    def test_contextual_disambiguator_replaces_only_when_selected_and_avoids_reverse_rule(self):
        # Store 心底 -> Cindy only as an ambiguous hotword candidate, never an unconditional rule.
        self.runtime.profile.remember_hotword("Cindy", alias="心底", source="cyime-commit-watch")
        self.assertNotIn("心底", self.runtime.profile.learned)
        self.assertIn("心底", self.runtime.profile.contextual_aliases)
        self.runtime.disambiguator = ContextualDisambiguatorConfig(
            base_url="http://127.0.0.1:11434", model="qwen2.5:3b"
        )

        # Case 1: sentence warrants Cindy
        self.provider.transcript_text = "刚才授权了心底使用麦克风"
        with patch("local_dictation.smart_correct._call_ollama_choice", return_value=1):
            res1 = self.runtime.transcribe_wav(encode_wav_bytes(b"\x01\x00" * 800), app_id="cyime-android")
        self.assertEqual(res1["text"], "刚才授权了Cindy使用麦克风。")

        # Reverting Cindy back to 心底 must NOT invent an unwanted Cindy -> 心底 reverse rule.
        _, obs = self._request(
            "POST",
            "/v1/observe-commit",
            body=json.dumps({
                "committed_text": "心底",
                "app_id": "cyime-android",
            }).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertIsNone(obs["learned_hotword"])
        self.assertNotIn("Cindy", self.runtime.profile.learned)
        self.assertIn("心底", self.runtime.profile.contextual_aliases)

        # Case 2: normal idiom keeps 心底
        self.provider.transcript_text = "我在心底里非常感谢你"
        with patch("local_dictation.smart_correct._call_ollama_choice", return_value=0):
            res2 = self.runtime.transcribe_wav(encode_wav_bytes(b"\x01\x00" * 800), app_id="cyime-android")
        self.assertEqual(res2["text"], "我在心底里非常感谢你。")

    def test_lexicon_stats_html_and_privacy_delete_per_app(self):
        # Record a sample utterance and rule under a specific app, then verify stats + deletion.
        self.provider.transcript_text = "测试隐私删除功能"
        self.runtime.transcribe_wav(encode_wav_bytes(b"\x01\x00" * 800), app_id="secret.app")
        self.runtime.profile.remember("错字集", "测试词", app_id="secret.app")

        st_code, stats = self._request("GET", "/v1/lexicon/stats")
        self.assertEqual(st_code, 200)
        self.assertFalse(stats["demo_data"])
        self.assertGreaterEqual(stats["total_terms"], 1)

        with urlopen(f"http://127.0.0.1:{self.port}/lexicon-stats", timeout=5) as resp:
            self.assertEqual(resp.status, 200)
            self.assertIn("个人语言统计与隐私", resp.read().decode("utf-8"))

        priv_code, priv = self._request(
            "POST",
            "/v1/privacy/app",
            body=json.dumps({"app_id": "secret.app", "history_enabled": False, "delete_history": True}).encode("utf-8"),
            headers={"Content-Type": "application/json"},
        )
        self.assertEqual(priv_code, 200)
        self.assertTrue(priv["history_disabled"])
        self.assertGreaterEqual(priv["deleted_events"], 1)
        self.assertEqual(priv["deleted_utterances"], 1)

        # Disabled app must not record subsequent utterances.
        self.runtime.transcribe_wav(encode_wav_bytes(b"\x01\x00" * 800), app_id="secret.app")
        _, utts = self._request("GET", "/v1/utterances?limit=10")
        self.assertFalse(any(u["app_id"] == "secret.app" for u in utts["utterances"]))

    def test_eval_replay_strict_fixture_passes(self):
        from scripts.eval_replay import run_text_regression

        report = run_text_regression(
            Path(__file__).resolve().parent.parent / "tests" / "fixtures" / "regression_cases.json"
        )
        self.assertGreaterEqual(report["personal_learned"]["top5"], 0.9)
        self.assertEqual(report["negatives"]["false_replace_count"], 0)
        self.assertEqual(report["negatives"]["format_mismatch_count"], 0)
