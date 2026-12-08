#!/usr/bin/env python3
"""Compare ld-replay JSONL output with bench_rust_port_python.py output."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import statistics


def read_jsonl(path: Path) -> list[dict]:
    return [json.loads(line) for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def _close(left: float | None, right: float | None, tolerance: float = 1e-9) -> bool:
    return left is None and right is None or (
        left is not None and right is not None and abs(left - right) <= tolerance
    )


def compare(rust_path: Path, python_path: Path, *, include_text: bool = False) -> dict:
    rust_events = read_jsonl(rust_path)
    python_reference = json.loads(python_path.read_text(encoding="utf-8"))
    rust_sessions: dict[str, dict] = {}
    rust_run = next((item for item in rust_events if item.get("type") == "run_start"), {})

    for event in rust_events:
        kind = event.get("type")
        if kind == "session_start":
            audio = event.get("audio", {})
            rust_sessions[event["session_id"]] = {
                "sha256": audio.get("sha256", ""),
                "partials": [],
                "endpoints": [],
                "final": None,
            }
        elif kind == "partial" and event.get("session_id") in rust_sessions:
            rust_sessions[event["session_id"]]["partials"].append(event)
        elif kind == "endpoint" and event.get("session_id") in rust_sessions:
            rust_sessions[event["session_id"]]["endpoints"].append(event)
        elif kind == "final" and event.get("session_id") in rust_sessions:
            rust_sessions[event["session_id"]]["final"] = event

    by_hash = {item.get("sha256"): item for item in python_reference.get("files", [])}
    results = []
    for session_id, rust_item in rust_sessions.items():
        python_item = by_hash.get(rust_item["sha256"])
        if python_item is None:
            results.append({
                "session_id": session_id,
                "input_hash_match": False,
                "error": "No Python reference has this WAV SHA-256",
            })
            continue

        rust_final = rust_item["final"] or {}
        rust_partials = rust_item["partials"]
        python_partials = python_item.get("partials", [])
        partials_match = len(rust_partials) == len(python_partials) and all(
            left.get("chunk_index") == right.get("chunk_index")
            and left.get("text") == right.get("text")
            and _close(left.get("audio_time_s"), right.get("audio_time_s"))
            for left, right in zip(rust_partials, python_partials)
        )
        rust_first = rust_final.get("first_partial_audio_seconds")
        python_first = python_item.get("first_partial_audio_seconds")
        rust_endpoints = rust_item["endpoints"]
        python_endpoints = python_item.get("endpoint_events", [])
        endpoint_sequence_match = len(rust_endpoints) == len(python_endpoints) and all(
            _close(left.get("audio_time_s"), right.get("audio_time_s"))
            and left.get("text") == right.get("text")
            for left, right in zip(rust_endpoints, python_endpoints)
        )
        result = {
            "file": python_item.get("file"),
            "sha256": rust_item["sha256"],
            "input_hash_match": True,
            "final_text_match": rust_final.get("text") == python_item.get("final_text"),
            "partial_event_sequence_match": partials_match,
            "rust_partial_count": len(rust_partials),
            "python_partial_count": len(python_partials),
            "first_partial_audio_time_match": _close(rust_first, python_first),
            "rust_first_partial_audio_seconds": rust_first,
            "python_first_partial_audio_seconds": python_first,
            "rust_endpoint_count": len(rust_endpoints),
            "python_endpoint_count": len(python_endpoints),
            "endpoint_count_match": len(rust_endpoints) == len(python_endpoints),
            "endpoint_event_sequence_match": endpoint_sequence_match,
            "hotword_count_match": rust_final.get("hotword_count") == python_item.get("hotword_count"),
            "audio_duration_match": _close(
                rust_final.get("audio_seconds"), python_item.get("audio_seconds")
            ),
            "rust_decode_seconds": rust_final.get("decode_seconds"),
            "python_decode_seconds": python_item.get("decode_seconds"),
        }
        if include_text:
            result["rust_final_text"] = rust_final.get("text")
            result["python_final_text"] = python_item.get("final_text")
            result["rust_endpoints"] = rust_endpoints
            result["python_endpoints"] = python_endpoints
        results.append(result)

    rust_times = [item.get("rust_decode_seconds") for item in results if item.get("rust_decode_seconds") is not None]
    python_times = [item.get("python_decode_seconds") for item in results if item.get("python_decode_seconds") is not None]
    rust_runtime = rust_run.get("runtime", {})
    rust_sherpa = str(rust_runtime.get("sherpa_onnx_version", "")).removeprefix("v")
    python_sherpa = str(python_reference.get("sherpa_onnx_version", "")).removeprefix("v")
    checks = {
        "input_hashes_match": bool(results) and all(item.get("input_hash_match") for item in results),
        "final_texts_match": bool(results) and all(item.get("final_text_match") for item in results),
        "partial_event_sequences_match": bool(results) and all(item.get("partial_event_sequence_match") for item in results),
        "first_partial_times_match": bool(results) and all(item.get("first_partial_audio_time_match") for item in results),
        "endpoint_counts_match": bool(results) and all(item.get("endpoint_count_match") for item in results),
        "endpoint_event_sequences_match": bool(results)
        and all(item.get("endpoint_event_sequence_match") for item in results),
        "hotword_counts_match": bool(results) and all(item.get("hotword_count_match") for item in results),
        "audio_durations_match": bool(results) and all(item.get("audio_duration_match") for item in results),
        "sherpa_versions_match": bool(rust_sherpa and python_sherpa) and rust_sherpa == python_sherpa,
    }
    return {
        "schema_version": 1,
        "rust_runtime": rust_runtime,
        "python_runtime": {
            "python_version": python_reference.get("python_version"),
            "sherpa_onnx_version": python_reference.get("sherpa_onnx_version"),
        },
        "model_id": python_reference.get("model_id"),
        "files_compared": len(results),
        "checks": checks,
        "decode_seconds_median": {
            "rust": statistics.median(rust_times) if rust_times else None,
            "python": statistics.median(python_times) if python_times else None,
        },
        "files": results,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rust-jsonl", type=Path, required=True)
    parser.add_argument("--python-json", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument(
        "--include-text",
        action="store_true",
        help="include final transcripts for local debugging (omitted by default)",
    )
    args = parser.parse_args()
    report = compare(args.rust_jsonl, args.python_json, include_text=args.include_text)
    rendered = json.dumps(report, ensure_ascii=False, indent=2) + "\n"
    if args.output:
        args.output.write_text(rendered, encoding="utf-8")
    else:
        print(rendered, end="")
    return 0 if all(report["checks"].values()) else 1


if __name__ == "__main__":
    raise SystemExit(main())
