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

    def test_live_final_is_published_before_process_cleanup_once(self):
        receiver = doubao_bridge.DoubaoLiveSession(lock_path=Path("test.lock"))
        receiver._started = True
        received = []
        receiver.finish("utterance", on_final=lambda *result: received.append(result))
        proc = mock.Mock()
        proc.stdout = [b'{"event":"final","text":"test","since_finish_ms":900,"final_source":"ime_commit"}']
        proc.poll.return_value = 0
        proc.returncode = 0

        def before_process_exit(*args, **kwargs):
            self.assertEqual(received, [("utterance", "test", 900)])
            self.assertFalse(receiver.done_event.is_set())

        proc.wait.side_effect = before_process_exit
        with (mock.patch.object(doubao_bridge, "ensure_stream_binary", return_value=Path("native")),
              mock.patch.object(doubao_bridge.subprocess, "Popen", return_value=proc)):
            receiver._run()
        self.assertTrue(receiver.done_event.is_set())
        self.assertEqual(receiver.error, "")
        self.assertEqual(received, [("utterance", "test", 900)])
