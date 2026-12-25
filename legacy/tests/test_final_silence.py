"""The final flush must feed enough silence for the streaming model's right context."""

import unittest

from local_dictation.sherpa_cpu import FINAL_SILENCE_MS, _XasrStream

SAMPLE_RATE = 16_000


class FakeOnlineStream:
    def __init__(self):
        self.pending = 0
        self.text = ""
        self.accepted = 0
        self.finished = False

    def accept_waveform(self, sample_rate, samples):
        self.accepted += len(samples)
        self.pending += 1
        self.text = f"{self.accepted}"

    def input_finished(self):
        self.finished = True


class FakeOnlineRecognizer:
    def __init__(self):
        self.created = []

    def create_stream(self, hotwords):
        stream = FakeOnlineStream()
        self.created.append(stream)
        return stream

    def is_ready(self, stream):
        return stream.pending > 0

    def decode_stream(self, stream):
        stream.pending -= 1

    def get_result(self, stream):
        return stream.text

    def is_endpoint(self, stream):
        return False

    def reset(self, stream):
        pass


class FinalSilenceTests(unittest.TestCase):
    def test_final_flush_feeds_enough_silence_for_the_last_syllable(self):
        recognizer = FakeOnlineRecognizer()
        _XasrStream(recognizer, ()).finish()
        stream = recognizer.created[0]
        self.assertTrue(stream.finished)
        self.assertEqual(stream.accepted, SAMPLE_RATE * FINAL_SILENCE_MS // 1000)
        self.assertGreaterEqual(FINAL_SILENCE_MS, 1200, "0.96 s drops the final character")


if __name__ == "__main__":
    unittest.main()
