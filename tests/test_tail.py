"""Audio blocks arrive every 40 ms, so the gates are driven at that cadence."""

from array import array
import unittest

from local_dictation.tail import BYTES_PER_MS, TailGate, level

STEP = 0.04


def block(amplitude, samples=640):
    return array("h", [amplitude if index % 2 else -amplitude for index in range(samples)]).tobytes()


LOUD = block(6000)
NOISE = block(400)
QUIET = block(0)


class TailGateTests(unittest.TestCase):
    def make(self, **options):
        settings = dict(short_hold_ms=1000, grace_ms=800, drain_ms=160, quiet_ms=300)
        settings.update(options)
        return TailGate(**settings)

    def run_after_release(self, gate, pcm, start, limit=2.0):
        """Keep asking the gate at 40 ms steps and return when it stops."""
        now = start
        while now < start + limit:
            now += STEP
            if not gate.keep(pcm, now):
                return now
        return None

    def test_level_separates_speech_from_silence(self):
        self.assertEqual(level(QUIET), 0)
        self.assertAlmostEqual(level(LOUD), 6000, places=3)
        self.assertEqual(level(b"\x01"), 0)  # an incomplete sample is ignored

    def test_bytes_per_millisecond_is_the_capture_format(self):
        self.assertEqual(BYTES_PER_MS, 32)  # 16 kHz, mono, 16-bit
        self.assertEqual(len(LOUD) // BYTES_PER_MS, 40)

    def test_long_hold_only_drains_recorded_frames(self):
        gate = self.make()
        self.assertEqual(gate.released(1500, 1.0), "long")
        self.assertAlmostEqual(self.run_after_release(gate, LOUD, 1.0), 1.16, delta=STEP)
        self.assertFalse(gate.keep(None, 1.5))

    def test_short_hold_keeps_listening_while_the_tail_is_spoken(self):
        gate = self.make()
        gate.observe(LOUD)
        self.assertEqual(gate.released(200, 0.2), "short")
        stopped = self.run_after_release(gate, LOUD, 0.2)
        self.assertAlmostEqual(stopped, 1.0, delta=STEP)  # 200 ms held + 800 ms tail

    def test_short_hold_stops_after_quiet(self):
        gate = self.make()
        gate.observe(LOUD)
        gate.released(200, 0.2)
        self.assertAlmostEqual(self.run_after_release(gate, QUIET, 0.2), 0.5, delta=STEP)

    def test_short_hold_ignores_room_noise(self):
        gate = self.make()
        gate.observe(LOUD)
        gate.released(200, 0.2)
        self.assertTrue(gate.quiet(NOISE))
        self.assertAlmostEqual(self.run_after_release(gate, NOISE, 0.2), 0.5, delta=STEP)

    def test_zero_grace_keeps_only_the_drain_window(self):
        gate = self.make(grace_ms=0)
        self.assertEqual(gate.released(200, 0.0), "long")
        self.assertAlmostEqual(self.run_after_release(gate, LOUD, 0.0), 0.16, delta=STEP)

    def test_long_hold_after_the_short_threshold(self):
        gate = self.make()
        self.assertEqual(gate.released(1000, 0.0), "long")
        self.assertAlmostEqual(self.run_after_release(gate, QUIET, 0.0), 0.16, delta=STEP)


if __name__ == "__main__":
    unittest.main()
