import unittest

from local_dictation.core import SAMPLE_RATE
from local_dictation.provider import (
    AsrCapabilities,
    _transcribe_with_session,
    decode_wav_bytes,
    encode_wav_bytes,
)


class _FakeSession:
    def __init__(self, hotwords):
        self.hotword_count = len(hotwords)
        self._bytes = 0

    def feed(self, pcm: bytes) -> str:
        self._bytes += len(pcm)
        return "瑞迪" if self._bytes >= 2560 else ""

    def finish(self) -> str:
        return "瑞迪斯"


class ProviderTests(unittest.TestCase):
    def test_wav_round_trip_and_validation(self):
        pcm = b"\x01\x00" * 1600
        wav = encode_wav_bytes(pcm)
        decoded, duration = decode_wav_bytes(wav)
        self.assertEqual(decoded, pcm)
        self.assertAlmostEqual(duration, 1600 / SAMPLE_RATE, places=4)
        with self.assertRaises(ValueError):
            decode_wav_bytes(b"not a wav")

    def test_transcribe_with_session_collects_timing_and_hotword_metrics(self):
        pcm = b"\x00\x00" * 3200
        transcript = _transcribe_with_session("fake", "fake-v1", _FakeSession(("Redis",)), pcm)
        self.assertEqual(transcript.text, "瑞迪斯")
        self.assertEqual(transcript.hotword_count, 1)
        self.assertAlmostEqual(transcript.audio_seconds, 0.2, places=3)
        self.assertIsNotNone(transcript.first_partial_audio_seconds)
        self.assertGreaterEqual(transcript.rtf, 0.0)
        caps = AsrCapabilities(streaming=True, dynamic_hotwords=True)
        self.assertTrue(caps.streaming)
        self.assertFalse(caps.nbest)
