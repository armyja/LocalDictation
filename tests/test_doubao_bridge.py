from io import BytesIO
from pathlib import Path
import unittest
from unittest import mock
import wave

from local_dictation import doubao_bridge


def make_wav(pcm, rate=16000):
    buffer = BytesIO()
    with wave.open(buffer, "wb") as audio:
        audio.setparams((1, 2, rate, 0, "NONE", ""))
        audio.writeframes(pcm)
    return buffer.getvalue()


class TestDoubaoBridge(unittest.TestCase):
    def test_archived_audio_uses_same_pcm_receiver_as_live(self):
        pcm = b"\x01\x00" * 1760
        lock = Path("/tmp/example-config/doubao-replay.lock")
        with mock.patch.object(doubao_bridge, "DoubaoLiveSession") as receiver:
            session = receiver.return_value
            session.final_text = "测试"
            self.assertEqual(doubao_bridge.replay_wav_with_doubao(make_wav(pcm), lock_path=lock),
                             ("测试", "ok"))
            receiver.assert_called_once_with(lock_path=lock, hotkey="ralt", min_idle_s=0.0, idle_abort=True)
            self.assertEqual(session.feed.call_args_list, [
                mock.call(pcm[:3200]), mock.call(pcm[3200:]),
            ])
            session.finish.assert_called_once_with("clip")
            session.cancel.assert_not_called()

    def test_incompatible_audio_does_not_open_receiver(self):
        with mock.patch.object(doubao_bridge, "DoubaoLiveSession") as receiver:
            result = doubao_bridge.replay_wav_with_doubao(
                make_wav(b"\x00\x00", rate=48000), lock_path=Path("test.lock")
            )
            self.assertEqual(result, (None, "expected_16khz_mono_pcm16"))
            receiver.assert_not_called()
