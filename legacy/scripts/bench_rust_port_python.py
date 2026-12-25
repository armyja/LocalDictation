#!/usr/bin/env python3
"""Capture the Python streaming reference for the Rust P1 replay CLI.

This is an offline benchmark helper, not part of the Windows runtime. It feeds
the exact WAV bytes to the same XasrProvider/Dictation path as eval_replay and
records raw partial/final transcripts for per-file comparison with ld-replay.
"""

from __future__ import annotations

import argparse
import hashlib
import importlib.metadata
import json
from pathlib import Path
import platform
import sys
import time
import wave

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from local_dictation.core import Dictation, SAMPLE_RATE
from local_dictation.provider import XasrProvider


CHUNK_BYTES = 1280


def capture(model_dir: Path, audio_paths: list[Path], threads: int, hotwords: list[str], hotword_score: float) -> dict:
    provider = XasrProvider(
        model_dir,
        threads=threads,
        enable_hotwords=bool(hotwords),
        hotword_score=hotword_score,
    )
    results = []

    for audio_path in audio_paths:
        with wave.open(str(audio_path), "rb") as audio_file:
            if (audio_file.getframerate(), audio_file.getnchannels(), audio_file.getsampwidth()) != (
                SAMPLE_RATE,
                1,
                2,
            ):
                raise ValueError(f"{audio_path}: expected 16 kHz mono PCM16 WAV")
            pcm = audio_file.readframes(audio_file.getnframes())

        duration_s = len(pcm) / (SAMPLE_RATE * 2)
        session = provider.open_session(hotwords=tuple(hotwords))
        dictation = Dictation(session)
        partials = []
        endpoint_events = []
        started = time.perf_counter()
        first_partial_audio_s = None

        for chunk_index, offset in enumerate(range(0, len(pcm), CHUNK_BYTES)):
            chunk = pcm[offset:offset + CHUNK_BYTES]
            segments_before = len(session._segments)
            update = dictation.feed(chunk)
            audio_time_s = min(duration_s, (offset + len(chunk)) / (SAMPLE_RATE * 2))
            for segment in session._segments[segments_before:]:
                endpoint_events.append({"audio_time_s": audio_time_s, "text": segment})
            if update is None:
                continue
            if update.text and first_partial_audio_s is None:
                first_partial_audio_s = audio_time_s
            partials.append({
                "chunk_index": chunk_index,
                "audio_time_s": audio_time_s,
                "text": update.text,
            })

        final_text = dictation.finish().text
        decode_seconds = time.perf_counter() - started
        results.append({
            "file": audio_path.name,
            "sha256": hashlib.sha256(audio_path.read_bytes()).hexdigest(),
            "audio_seconds": duration_s,
            "decode_seconds": decode_seconds,
            "first_partial_audio_seconds": first_partial_audio_s,
            "partial_count": len(partials),
            "hotword_count": getattr(session, "hotword_count", 0),
            "endpoint_segments": list(getattr(session, "_segments", ())),
            "endpoint_events": endpoint_events,
            "partials": partials,
            "final_text": final_text,
        })

    return {
        "schema_version": 1,
        "purpose": "Python streaming reference for the Rust P1 replay CLI; raw ASR output only.",
        "model_id": model_dir.name,
        "python_version": platform.python_version(),
        "sherpa_onnx_version": importlib.metadata.version("sherpa-onnx"),
        "threads": threads,
        "chunk_bytes": CHUNK_BYTES,
        "final_silence_ms": 1200,
        "hotwords": hotwords,
        "hotword_score": hotword_score,
        "files": results,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--model-dir", type=Path, required=True)
    parser.add_argument("--audio", type=Path, action="append", required=True)
    parser.add_argument("--threads", type=int, default=2)
    parser.add_argument("--hotword", action="append", default=[])
    parser.add_argument("--hotword-score", type=float, default=1.5)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()

    result = capture(args.model_dir, args.audio, args.threads, args.hotword, args.hotword_score)
    rendered = json.dumps(result, ensure_ascii=False, indent=2) + "\n"
    if args.output:
        args.output.write_text(rendered, encoding="utf-8")
    else:
        print(rendered, end="")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
