"""Pluggable ASR provider contract (Issue #1) and built-in adapters."""

from dataclasses import dataclass
from io import BytesIO
import json
import os
from pathlib import Path
import ssl
from time import perf_counter
from typing import Protocol
from urllib.error import HTTPError, URLError
from urllib.request import Request, urlopen
import uuid
import wave

from .core import Dictation, SAMPLE_RATE


@dataclass(frozen=True)
class AsrCapabilities:
    """Feature flags declared by an ASR provider."""

    streaming: bool = False
    dynamic_hotwords: bool = False
    nbest: bool = False
    token_scores: bool = False
    timestamps: bool = False
    phonemes: bool = False


@dataclass(frozen=True)
class AsrTranscript:
    """Normalized recognition output and timing metadata."""

    text: str
    final: bool = True
    audio_seconds: float = 0.0
    decode_seconds: float = 0.0
    first_partial_audio_seconds: float | None = None
    provider_name: str = ""
    model_id: str = ""
    hotword_count: int = 0

    @property
    def rtf(self) -> float:
        return self.decode_seconds / max(self.audio_seconds, 1e-6)


class AsrSession(Protocol):
    hotword_count: int

    def feed(self, pcm: bytes) -> str:
        """Accept 16 kHz mono PCM16LE bytes and return cumulative partial text."""
        ...

    def finish(self) -> str:
        """Flush buffered audio and return the final transcript."""
        ...


class AsrProvider(Protocol):
    name: str
    model_id: str
    capabilities: AsrCapabilities

    def open_session(self, hotwords: tuple[str, ...] = (), language: str = "zh") -> AsrSession:
        ...

    def transcribe_pcm(
        self,
        pcm: bytes,
        hotwords: tuple[str, ...] = (),
        language: str = "zh",
    ) -> AsrTranscript:
        ...


def decode_wav_bytes(wav_bytes: bytes) -> tuple[bytes, float]:
    """Validate WAV container and return (pcm16le_16k_mono_bytes, duration_seconds)."""
    if not wav_bytes:
        raise ValueError("Audio payload is empty.")
    try:
        with wave.open(BytesIO(wav_bytes), "rb") as audio:
            params = (audio.getframerate(), audio.getnchannels(), audio.getsampwidth())
            if params != (SAMPLE_RATE, 1, 2):
                raise ValueError(
                    f"WAV must be 16 kHz mono 16-bit PCM, got rate={params[0]} ch={params[1]} width={params[2]}."
                )
            frames = audio.readframes(audio.getnframes())
            duration = audio.getnframes() / SAMPLE_RATE
    except wave.Error as error:
        raise ValueError(f"Invalid WAV audio: {error}") from error
    return frames, duration


def encode_wav_bytes(pcm: bytes, sample_rate: int = SAMPLE_RATE) -> bytes:
    """Wrap 16 kHz mono PCM16LE bytes in a standard RIFF WAV container."""
    if len(pcm) % 2:
        raise ValueError("PCM16LE requires whole samples.")
    buffer = BytesIO()
    with wave.open(buffer, "wb") as audio:
        audio.setnchannels(1)
        audio.setsampwidth(2)
        audio.setframerate(sample_rate)
        audio.writeframes(pcm)
    return buffer.getvalue()


def _transcribe_with_session(
    provider_name: str,
    model_id: str,
    session: AsrSession,
    pcm: bytes,
    chunk_bytes: int = 1280,
) -> AsrTranscript:
    if len(pcm) % 2:
        raise ValueError("PCM16LE requires whole samples.")
    duration = len(pcm) / (SAMPLE_RATE * 2)
    dictation = Dictation(session)
    started = perf_counter()
    first_partial_s: float | None = None
    for offset in range(0, len(pcm), chunk_bytes):
        update = dictation.feed(pcm[offset : offset + chunk_bytes])
        if update and update.text and first_partial_s is None:
            first_partial_s = min(duration, (offset + chunk_bytes) / (SAMPLE_RATE * 2))
    final = dictation.finish()
    elapsed = perf_counter() - started
    return AsrTranscript(
        text=final.text,
        final=True,
        audio_seconds=duration,
        decode_seconds=elapsed,
        first_partial_audio_seconds=first_partial_s,
        provider_name=provider_name,
        model_id=model_id,
        hotword_count=getattr(session, "hotword_count", 0),
    )


class XasrProvider:
    """AsrProvider adapter over the local CPU X-ASR streaming engine."""

    name = "x-asr-cpu"

    def __init__(
        self,
        model_dir: Path,
        threads: int = 2,
        enable_hotwords: bool = False,
        hotword_score: float = 1.5,
    ):
        from .sherpa_cpu import XasrEngine

        self.model_id = model_dir.name
        self._engine = XasrEngine(
            model_dir,
            threads=threads,
            enable_hotwords=enable_hotwords,
            hotword_score=hotword_score,
        )
        self.capabilities = AsrCapabilities(
            streaming=True,
            dynamic_hotwords=bool(enable_hotwords),
        )

    def open_session(self, hotwords: tuple[str, ...] = (), language: str = "zh") -> AsrSession:
        return self._engine.open(hotwords)

    def transcribe_pcm(
        self,
        pcm: bytes,
        hotwords: tuple[str, ...] = (),
        language: str = "zh",
    ) -> AsrTranscript:
        session = self.open_session(hotwords=hotwords, language=language)
        return _transcribe_with_session(self.name, self.model_id, session, pcm)


def _ssl_context() -> ssl.SSLContext:
    cafile = os.environ.get("SSL_CERT_FILE")
    if not cafile:
        try:
            import certifi

            cafile = certifi.where()
        except ImportError:
            cafile = "/etc/ssl/cert.pem" if Path("/etc/ssl/cert.pem").is_file() else None
    return ssl.create_default_context(cafile=cafile) if cafile else ssl.create_default_context()


class _BatchUpstreamSession:
    """Collects streamed PCM chunks and dispatches once on finish()."""

    def __init__(self, provider: "UpstreamOpenAiAsrProvider", hotwords: tuple[str, ...], language: str):
        self._provider = provider
        self._hotwords = hotwords
        self._language = language
        self._chunks: list[bytes] = []
        self.hotword_count = len(hotwords)

    def feed(self, pcm: bytes) -> str:
        self._chunks.append(pcm)
        return ""

    def finish(self) -> str:
        pcm = b"".join(self._chunks)
        self._chunks.clear()
        return self._provider._post_wav(encode_wav_bytes(pcm), self._hotwords, self._language)


class UpstreamOpenAiAsrProvider:
    """Optional upstream OpenAI-compatible /audio/transcriptions provider."""

    name = "upstream-openai-asr"
    capabilities = AsrCapabilities(streaming=False, dynamic_hotwords=True)

    def __init__(
        self,
        base_url: str,
        api_key: str = "",
        model_id: str = "whisper-1",
        timeout_seconds: float = 30.0,
    ):
        clean = base_url.strip().rstrip("/")
        if not clean:
            raise ValueError("Upstream base_url cannot be empty.")
        self.endpoint = clean if clean.endswith("/audio/transcriptions") else f"{clean}/audio/transcriptions"
        self.api_key = api_key.strip()
        self.model_id = model_id.strip() or "whisper-1"
        self.timeout_seconds = timeout_seconds

    def open_session(self, hotwords: tuple[str, ...] = (), language: str = "zh") -> AsrSession:
        return _BatchUpstreamSession(self, hotwords, language)

    def _post_wav(self, wav_bytes: bytes, hotwords: tuple[str, ...], language: str) -> str:
        boundary = f"----LocalDictation{uuid.uuid4().hex}"
        parts: list[bytes] = []

        def add_field(name: str, value: str) -> None:
            parts.append(
                f"--{boundary}\r\n"
                f'Content-Disposition: form-data; name="{name}"\r\n\r\n'
                f"{value}\r\n".encode("utf-8")
            )

        if self.model_id:
            add_field("model", self.model_id)
        add_field("response_format", "json")
        if language and language != "unspecified":
            add_field("language", language)
        if hotwords:
            add_field("prompt", ", ".join(hotwords[:24]))

        parts.append(
            f"--{boundary}\r\n"
            'Content-Disposition: form-data; name="file"; filename="speech.wav"\r\n'
            "Content-Type: audio/wav\r\n\r\n".encode("utf-8")
            + wav_bytes
            + b"\r\n"
            + f"--{boundary}--\r\n".encode("utf-8")
        )
        body = b"".join(parts)
        headers = {"Content-Type": f"multipart/form-data; boundary={boundary}"}
        if self.api_key:
            headers["Authorization"] = f"Bearer {self.api_key}"
        request = Request(self.endpoint, data=body, headers=headers, method="POST")
        try:
            with urlopen(request, timeout=self.timeout_seconds, context=_ssl_context()) as response:
                payload = json.loads(response.read().decode("utf-8"))
        except HTTPError as error:
            detail = error.read().decode("utf-8", errors="replace")
            raise RuntimeError(f"Upstream ASR HTTP {error.code}: {detail[:200]}") from error
        except URLError as error:
            raise RuntimeError(f"Upstream ASR unreachable: {error.reason}") from error
        text = payload.get("text")
        if not isinstance(text, str):
            raise RuntimeError("Upstream ASR response missing 'text' field.")
        return text.strip()

    def transcribe_pcm(
        self,
        pcm: bytes,
        hotwords: tuple[str, ...] = (),
        language: str = "zh",
    ) -> AsrTranscript:
        if len(pcm) % 2:
            raise ValueError("PCM16LE requires whole samples.")
        duration = len(pcm) / (SAMPLE_RATE * 2)
        started = perf_counter()
        text = self._post_wav(encode_wav_bytes(pcm), hotwords, language) if pcm else ""
        elapsed = perf_counter() - started
        return AsrTranscript(
            text=text,
            final=True,
            audio_seconds=duration,
            decode_seconds=elapsed,
            provider_name=self.name,
            model_id=self.model_id,
            hotword_count=min(len(hotwords), 24),
        )
