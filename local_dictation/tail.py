"""Keep reading the microphone briefly after the hotkey is released.

Two different losses hide at key-up. The device still holds frames it has not
delivered yet, and a very short hold tends to end in the middle of the last
syllable. Both are repaired by reading real audio for a moment longer; no
amount of guessed silence can replace sound that was never captured.
"""

from array import array
from collections import deque
from sys import byteorder

BYTES_PER_MS = 32  # 16 kHz mono signed 16-bit
CAPTURE_BLOCK_MS = 40
START_PREROLL_MS = 400
START_PREROLL_BLOCKS = (START_PREROLL_MS + CAPTURE_BLOCK_MS - 1) // CAPTURE_BLOCK_MS

DRAIN_MS = 160  # collect frames the device had already recorded
SHORT_HOLD_MS = 1500  # holds below this length get a longer tail window
GRACE_MAX_MS = 800  # longest extra capture for a short hold
QUIET_MS = 300  # speech counts as finished after this much quiet
QUIET_RATIO = 0.08  # quiet is below this share of the loudest block
QUIET_FLOOR = 120.0  # ... and below this absolute level, whatever the peak
ACTIVITY_FLOOR = 50.0
ACTIVITY_WINDOW_BLOCKS = 3
ACTIVITY_REQUIRED_BLOCKS = 2


def level(pcm: bytes) -> float:
    """Return the root-mean-square level of 16-bit mono PCM."""
    samples = array("h")
    samples.frombytes(pcm[: len(pcm) // 2 * 2])
    if byteorder == "big":
        samples.byteswap()
    if not samples:
        return 0.0
    return (sum(value * value for value in samples) / len(samples)) ** 0.5


class SpeechActivityGate:
    """Track speech activity without dropping any captured audio block.

    The RMS threshold decides whether a transcript is meaningful; it must not
    decide which onset frames reach ASR. Two of three quiet blocks can confirm
    low-level speech, while every non-empty block is forwarded immediately.
    """

    def __init__(self, floor=ACTIVITY_FLOOR, window_blocks=ACTIVITY_WINDOW_BLOCKS,
                 required_blocks=ACTIVITY_REQUIRED_BLOCKS):
        if window_blocks < 1 or not 1 <= required_blocks <= window_blocks:
            raise ValueError("Invalid speech activity window")
        self.floor = float(floor)
        self.window_blocks = window_blocks
        self.required_blocks = required_blocks
        self._levels = deque(maxlen=window_blocks)
        self.active = False

    def feed(self, pcm: bytes) -> tuple[bytes, ...]:
        """Observe activity and return every captured block for the decoder."""
        if not pcm:
            return ()
        if not self.active:
            self._levels.append(level(pcm))
            if sum(value >= self.floor for value in self._levels) >= self.required_blocks:
                self.active = True
        return (pcm,)


class AudioPreRoll:
    """Keep a short rolling buffer for mic frames captured before turn routing."""

    def __init__(self, max_blocks=START_PREROLL_BLOCKS):
        if type(max_blocks) is not int or max_blocks < 1:
            raise ValueError("Pre-roll must keep at least one audio block")
        self._blocks = deque(maxlen=max_blocks)

    def append(self, pcm: bytes) -> None:
        if pcm:
            self._blocks.append(bytes(pcm))

    def take(self) -> tuple[bytes, ...]:
        blocks = tuple(self._blocks)
        self._blocks.clear()
        return blocks

    def clear(self) -> None:
        self._blocks.clear()


class SilenceAutoStopGate:
    """Stop toggle-mode capture after speech is followed by sustained quiet."""

    def __init__(self, silence_ms, quiet_floor=QUIET_FLOOR, quiet_ratio=QUIET_RATIO):
        if type(silence_ms) is not int or not 800 <= silence_ms <= 10000:
            raise ValueError("静音时长必须是 800 到 10000 毫秒之间的整数")
        self.silence_seconds = silence_ms / 1000
        self.quiet_floor = float(quiet_floor)
        self.quiet_ratio = float(quiet_ratio)
        self.peak = 0.0
        self.quiet_since = None

    def observe(self, pcm: bytes, now: float, speech_active: bool) -> bool:
        """Return true once active speech is followed by the configured quiet interval."""
        if not pcm or not speech_active:
            return False
        current = level(pcm)
        self.peak = max(self.peak, current)
        if current <= max(self.quiet_floor, self.peak * self.quiet_ratio):
            if self.quiet_since is None:
                self.quiet_since = now
            return now - self.quiet_since >= self.silence_seconds
        self.quiet_since = None
        return False


class TailGate:
    """Decide how long the microphone keeps running after a release.

    A long hold only needs the frames that were recorded before the release.
    A short hold also gets a real tail window, because the speaker usually
    releases the key before the last syllable has fully arrived.
    """

    def __init__(self, short_hold_ms=SHORT_HOLD_MS, grace_ms=GRACE_MAX_MS,
                 drain_ms=DRAIN_MS, quiet_ms=QUIET_MS):
        self.short_hold_ms = short_hold_ms
        self.grace_ms = grace_ms
        self.drain_ms = drain_ms
        self.quiet_ms = quiet_ms
        self.peak = 0.0
        self.released_at = None
        self.deadline = None
        self.quiet_at = None

    def observe(self, pcm: bytes) -> None:
        """Track the loudest block so room noise does not count as speech."""
        self.peak = max(self.peak, level(pcm))

    def released(self, captured_ms: float, now: float, *, force_drain=False) -> str:
        """Start the tail window; automatic silence stops only drain queued device frames."""
        self.released_at = now
        short = not force_drain and self.grace_ms > 0 and captured_ms < self.short_hold_ms
        self.deadline = now + (max(self.drain_ms, self.grace_ms) if short else self.drain_ms) / 1000
        self.quiet_at = now + self.quiet_ms / 1000 if short else None
        return "short" if short else "long"

    def keep(self, pcm: bytes | None, now: float) -> bool:
        """Return True while the stream should stay open; ``pcm`` is None when nothing arrived."""
        if self.released_at is None:
            return True
        if now >= self.deadline:
            return False
        if self.quiet_at is None:
            return True
        if now >= self.quiet_at:
            return False
        if pcm is not None and not self.quiet(pcm):
            self.quiet_at = now + self.quiet_ms / 1000
        return True

    def quiet(self, pcm: bytes) -> bool:
        return level(pcm) <= max(QUIET_FLOOR, self.peak * QUIET_RATIO)
