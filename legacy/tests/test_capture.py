"""The capture loop must stay open after an early release, and only that long."""

from array import array
import sys
import threading
from time import sleep
import types
import unittest
from unittest.mock import patch

if sys.platform != "win32":
    raise unittest.SkipTest("the capture loop needs the Windows audio and text stack")

from local_dictation import windows
from local_dictation.tail import TailGate


def block(amplitude, samples=640):
    return array("h", [amplitude if index % 2 else -amplitude for index in range(samples)]).tobytes()


class FakeClock:
    """One call per loop iteration, 40 ms of audio time each."""

    def __init__(self, step=0.04, release_at=None, stop=None):
        self.time = 0.0
        self.step = step
        self.release_at = release_at
        self.stop = stop
        self.ticks = 0

    def __call__(self):
        self.ticks += 1
        if self.release_at is not None and self.ticks == self.release_at:
            self.stop.set()
        current = self.time
        self.time += self.step
        return current

    @property
    def elapsed(self):
        return (self.ticks - 1) * self.step


class FakeRecognizerStream:
    def __init__(self):
        self.fed = 0

    def feed(self, pcm):
        self.fed += len(pcm)
        return f"已听 {self.fed}"

    def finish(self):
        return f"定稿 {self.fed}"


class FakeEngine:
    def __init__(self):
        self.streams = []

    def open(self, hotwords=()):
        stream = FakeRecognizerStream()
        self.streams.append(stream)
        return stream


class FakeRawInputStream:
    """Hand over one block every 2 ms so the queue never builds a backlog."""

    blocks = []
    stop_feeding = threading.Event()

    def __init__(self, *_args, callback, **_kwargs):
        self.callback = callback

    def __enter__(self):
        def feed():
            status = types.SimpleNamespace(input_overflow=False)
            for data in type(self).blocks:
                if type(self).stop_feeding.is_set():
                    return
                self.callback(data, len(data) // 2, None, status)
                sleep(0.002)
        self.thread = threading.Thread(target=feed, daemon=True)
        self.thread.start()
        return self

    def __exit__(self, *_exception):
        type(self).stop_feeding.set()
        self.thread.join(timeout=2)
        return False


def sounddevice_module():
    return types.SimpleNamespace(RawInputStream=FakeRawInputStream, PortAudioError=OSError)


class CaptureTailTests(unittest.TestCase):
    def listen(self, blocks, release_at, **gate_options):
        events = []
        stop = threading.Event()
        clock = FakeClock(release_at=release_at, stop=stop)
        FakeRawInputStream.blocks = blocks
        FakeRawInputStream.stop_feeding = threading.Event()
        gate = TailGate(**gate_options)
        decided = gate.keep

        def keep(pcm, now):
            result = decided(pcm, now)
            if not result:
                FakeRawInputStream.stop_feeding.set()
            return result

        gate.keep = keep
        with patch.dict(sys.modules, {"sounddevice": sounddevice_module()}):
            windows._listen(FakeEngine(), (), stop, events.append, gate, clock)
        final = [event for event in events if getattr(event, "final", False)]
        self.assertEqual(len(final), 1)
        self.assertGreater(int(final[0].text.rsplit(" ", 1)[-1]), 0)
        return clock, events

    def test_microphone_routes_only_the_latest_preroll_blocks_to_new_turn(self):
        microphone = windows._Microphone()
        status = types.SimpleNamespace(input_overflow=False)
        frames = [block(amplitude) for amplitude in range(1, 13)]
        for pcm in frames:
            microphone._capture(pcm, 640, None, status)

        turn = windows._CaptureTurn()
        self.assertTrue(microphone.route(turn))
        routed = [turn.chunks.get_nowait() for _ in range(10)]
        self.assertEqual(routed, frames[-10:])
        self.assertEqual(turn.recorded_bytes, 0)  # pre-roll does not lengthen the key hold

    def test_microphone_clears_preroll_after_idle_overflow(self):
        microphone = windows._Microphone()
        microphone._capture(block(100), 640, None, types.SimpleNamespace(input_overflow=False))
        latest = block(200)
        microphone._capture(latest, 640, None, types.SimpleNamespace(input_overflow=True))

        turn = windows._CaptureTurn()
        self.assertTrue(microphone.route(turn))
        self.assertEqual(turn.chunks.get_nowait(), latest)
        self.assertTrue(turn.chunks.empty())

    def test_short_hold_keeps_recording_after_the_release(self):
        clock, events = self.listen([block(6000)] * 60, release_at=5, short_hold_ms=1500, grace_ms=800)
        self.assertAlmostEqual(clock.elapsed, 0.96, delta=0.12)  # 160 ms held + the 800 ms tail
        self.assertIn(("note", "松手太快，正在补录尾音"), events)

    def test_short_hold_stops_when_the_speaker_is_silent(self):
        blocks = [block(6000)] * 6 + [block(0)] * 60
        clock, _ = self.listen(blocks, release_at=5, short_hold_ms=1500, grace_ms=800)
        self.assertAlmostEqual(clock.elapsed, 0.46, delta=0.12)  # quiet ends the tail early

    def test_long_hold_stops_as_soon_as_the_device_goes_quiet(self):
        clock, events = self.listen([block(6000)] * 40, release_at=40, short_hold_ms=1500, grace_ms=800)
        self.assertAlmostEqual(clock.elapsed, 1.56 + 0.16, delta=0.12)
        self.assertNotIn(("note", "松手太快，正在补录尾音"), events)

    def test_zero_grace_never_extends_a_short_hold(self):
        clock, events = self.listen([block(6000)] * 60, release_at=5, short_hold_ms=1500, grace_ms=0)
        self.assertAlmostEqual(clock.elapsed, 0.32, delta=0.12)
        self.assertNotIn(("note", "松手太快，正在补录尾音"), events)

    def test_zero_short_hold_threshold_uses_only_the_device_drain(self):
        clock, events = self.listen([block(6000)] * 60, release_at=5, short_hold_ms=0)
        self.assertAlmostEqual(clock.elapsed, 0.16 + 0.16, delta=0.12)
        self.assertNotIn(("note", "松手太快，正在补录尾音"), events)

    def test_low_energy_first_200ms_are_not_removed_from_asr_input(self):
        blocks = [block(60)] * 5 + [block(6000)] * 25
        _, events = self.listen(blocks, release_at=35)
        final = next(event for event in events if getattr(event, "final", False))
        self.assertEqual(final.text, f"定稿 {sum(len(pcm) for pcm in blocks)}")


if __name__ == "__main__":
    unittest.main()
