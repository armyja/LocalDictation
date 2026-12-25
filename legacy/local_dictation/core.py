"""A single-owner streaming session. No OS or model runtime imports."""

from dataclasses import dataclass
from typing import Protocol

SAMPLE_RATE = 16_000


class RecognizerStream(Protocol):
    def feed(self, pcm: bytes) -> str:
        """Accept 16 kHz mono signed PCM16LE and return the cumulative preview."""
        ...

    def finish(self) -> str:
        """Flush the audio and return the complete transcript."""
        ...


@dataclass(frozen=True)
class Transcript:
    text: str
    final: bool


class Dictation:
    def __init__(self, stream: RecognizerStream):
        self._stream = stream
        self._preview = ""
        self._closed = False

    def feed(self, pcm: bytes) -> Transcript | None:
        self._ensure_open()
        if len(pcm) % 2:
            raise ValueError("PCM16LE requires whole samples.")
        if not pcm:
            return None
        text = self._stream.feed(pcm).strip()
        if text == self._preview:
            return None
        self._preview = text
        return Transcript(text, final=False)

    def finish(self) -> Transcript:
        self._ensure_open()
        self._closed = True
        text = self._stream.finish().strip()
        return Transcript(text or self._preview, final=True)

    def _ensure_open(self) -> None:
        if self._closed:
            raise RuntimeError("This dictation session is already finished.")
