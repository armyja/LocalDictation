"""Audio blocks arrive every 40 ms, so the gates are driven at that cadence."""

from array import array
import unittest

from local_dictation.tail import (
    AudioPreRoll,
    BYTES_PER_MS,
    START_PREROLL_BLOCKS,
    SilenceAutoStopGate,
    SpeechActivityGate,
    TailGate,
    level,
)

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


class SpeechActivityGateTests(unittest.TestCase):
    def test_every_block_reaches_decoder_while_activity_is_tracked(self):
        gate = SpeechActivityGate()
        self.assertEqual(gate.feed(QUIET), (QUIET,))
        self.assertFalse(gate.active)
        quiet_speech = block(60)
        self.assertEqual(gate.feed(quiet_speech), (quiet_speech,))
        self.assertFalse(gate.active)
        self.assertEqual(gate.feed(quiet_speech), (quiet_speech,))
        self.assertTrue(gate.active)
        self.assertEqual(gate.feed(QUIET), (QUIET,))

    def test_quiet_200ms_onset_is_forwarded_before_activity_confirmation(self):
        gate = SpeechActivityGate()
        onset = block(60)
        forwarded = []
        for _ in range(5):  # 200 ms of low-energy speech
            forwarded.extend(gate.feed(onset))
        self.assertEqual(forwarded, [onset] * 5)
        self.assertTrue(gate.active)

    def test_audio_preroll_keeps_the_latest_400ms_and_clears_when_taken(self):
        self.assertEqual(START_PREROLL_BLOCKS, 10)
        preroll = AudioPreRoll(max_blocks=3)
        blocks = [block(value) for value in (1, 2, 3, 4)]
        for pcm in blocks:
            preroll.append(pcm)
        self.assertEqual(preroll.take(), tuple(blocks[-3:]))
        self.assertEqual(preroll.take(), ())

    def test_audio_preroll_rejects_invalid_capacity(self):
        for capacity in (0, -1, True):
            with self.subTest(capacity=capacity), self.assertRaises(ValueError):
                AudioPreRoll(max_blocks=capacity)

    def test_single_transient_does_not_open_gate(self):
        gate = SpeechActivityGate()
        self.assertEqual(gate.feed(LOUD), (LOUD,))
        self.assertEqual(gate.feed(QUIET), (QUIET,))
        self.assertEqual(gate.feed(QUIET), (QUIET,))
        self.assertFalse(gate.active)

    def test_invalid_activity_window_is_rejected(self):
        with self.assertRaises(ValueError):
            SpeechActivityGate(window_blocks=2, required_blocks=3)


class SilenceAutoStopGateTests(unittest.TestCase):
    def test_silence_timer_starts_only_after_speech_and_uses_configured_duration(self):
        gate = SilenceAutoStopGate(800)
        self.assertFalse(gate.observe(QUIET, 0.0, speech_active=False))
        self.assertFalse(gate.observe(QUIET, 1.0, speech_active=False))
        self.assertFalse(gate.observe(LOUD, 1.1, speech_active=True))
        self.assertFalse(gate.observe(QUIET, 1.2, speech_active=True))
        self.assertFalse(gate.observe(QUIET, 1.99, speech_active=True))
        self.assertTrue(gate.observe(QUIET, 2.01, speech_active=True))

    def test_new_speech_resets_the_silence_timer(self):
        gate = SilenceAutoStopGate(800)
        self.assertFalse(gate.observe(LOUD, 0.0, speech_active=True))
        self.assertFalse(gate.observe(QUIET, 0.1, speech_active=True))
        self.assertFalse(gate.observe(QUIET, 0.7, speech_active=True))
        self.assertFalse(gate.observe(LOUD, 0.8, speech_active=True))
        self.assertFalse(gate.observe(QUIET, 0.9, speech_active=True))
        self.assertFalse(gate.observe(QUIET, 1.69, speech_active=True))
        self.assertTrue(gate.observe(QUIET, 1.71, speech_active=True))

    def test_invalid_silence_duration_is_rejected(self):
        for silence_ms in (799, 10001, True):
            with self.subTest(silence_ms=silence_ms), self.assertRaises(ValueError):
                SilenceAutoStopGate(silence_ms)

    def test_silence_duration_upper_boundary_is_accepted(self):
        gate = SilenceAutoStopGate(10000)
        self.assertEqual(gate.silence_seconds, 10.0)


class TailGateAutomaticReleaseTests(unittest.TestCase):
    def test_automatic_release_skips_short_hold_grace_and_only_drains_queued_frames(self):
        gate = TailGate(short_hold_ms=1500, grace_ms=800, drain_ms=160)
        self.assertEqual(gate.released(200, 0.2, force_drain=True), "long")
        self.assertTrue(gate.keep(LOUD, 0.35))
        self.assertFalse(gate.keep(LOUD, 0.36))


if __name__ == "__main__":
    unittest.main()
