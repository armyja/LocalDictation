import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from compare_rust_port import compare


class CompareRustPortTests(unittest.TestCase):
    def setUp(self):
        self.temp_dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp_dir.cleanup)
        root = Path(self.temp_dir.name)
        self.rust_path = root / "rust.jsonl"
        self.python_path = root / "python.json"
        self.sha256 = "a" * 64
        events = [
            {"type": "run_start", "runtime": {"sherpa_onnx_version": "1.13.8"}},
            {"type": "session_start", "session_id": "s1", "audio": {"sha256": self.sha256}},
            {
                "type": "partial",
                "session_id": "s1",
                "chunk_index": 0,
                "audio_time_s": 0.04,
                "text": "测试",
            },
            {
                "type": "endpoint",
                "session_id": "s1",
                "audio_time_s": 0.04,
                "text": "测试",
            },
            {
                "type": "final",
                "session_id": "s1",
                "text": "测试",
                "audio_seconds": 0.04,
                "decode_seconds": 0.1,
                "first_partial_audio_seconds": 0.04,
                "endpoint_count": 1,
                "hotword_count": 0,
            },
        ]
        self.rust_path.write_text(
            "\n".join(json.dumps(event) for event in events) + "\n", encoding="utf-8"
        )
        python = {
            "sherpa_onnx_version": "1.13.8",
            "model_id": "test-model",
            "files": [
                {
                    "file": "test.wav",
                    "sha256": self.sha256,
                    "partials": [{"chunk_index": 0, "audio_time_s": 0.04, "text": "测试"}],
                    "final_text": "测试",
                    "audio_seconds": 0.04,
                    "decode_seconds": 0.12,
                    "first_partial_audio_seconds": 0.04,
                    "hotword_count": 0,
                    "endpoint_segments": ["测试"],
                    "endpoint_events": [{"audio_time_s": 0.04, "text": "测试"}],
                }
            ],
        }
        self.python_path.write_text(json.dumps(python), encoding="utf-8")

    def test_matching_stream_and_engine_version_pass_all_checks(self):
        report = compare(self.rust_path, self.python_path)

        self.assertTrue(all(report["checks"].values()), report["checks"])
        self.assertEqual(report["files_compared"], 1)
        self.assertNotIn("rust_final_text", report["files"][0])
        self.assertNotIn("python_final_text", report["files"][0])

    def test_text_mismatch_is_reported_without_persisting_transcript(self):
        events = [json.loads(line) for line in self.rust_path.read_text(encoding="utf-8").splitlines()]
        events[-1]["text"] = "错误"
        self.rust_path.write_text(
            "\n".join(json.dumps(event) for event in events) + "\n", encoding="utf-8"
        )

        report = compare(self.rust_path, self.python_path)

        self.assertFalse(report["checks"]["final_texts_match"])
        self.assertNotIn("rust_final_text", report["files"][0])
        detailed = compare(self.rust_path, self.python_path, include_text=True)
        self.assertEqual(detailed["files"][0]["rust_final_text"], "错误")


if __name__ == "__main__":
    unittest.main()
