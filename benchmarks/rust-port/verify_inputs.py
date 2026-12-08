#!/usr/bin/env python3
"""Verify model and public replay WAVs against the Rust-port input manifest."""

from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import wave


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def verify(manifest_path: Path, model_dir: Path) -> dict:
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    checks = []
    for item in [*manifest["model_files"], *manifest["fixtures"]]:
        path = model_dir / item["path"]
        check = {"path": item["path"], "exists": path.is_file()}
        if path.is_file():
            check["bytes"] = path.stat().st_size
            check["sha256"] = _sha256(path)
            check["ok"] = (
                check["bytes"] == item["bytes"]
                and check["sha256"] == item["sha256"]
            )
            if "sample_rate_hz" in item:
                try:
                    with wave.open(str(path), "rb") as wav:
                        actual = {
                            "sample_rate_hz": wav.getframerate(),
                            "channels": wav.getnchannels(),
                            "sample_width_bytes": wav.getsampwidth(),
                            "duration_s": round(wav.getnframes() / wav.getframerate(), 6),
                        }
                    check["wav"] = actual
                    check["ok"] = check["ok"] and all(
                        actual[key] == item[key]
                        for key in ("sample_rate_hz", "channels", "sample_width_bytes", "duration_s")
                    )
                except (OSError, wave.Error) as error:
                    check["ok"] = False
                    check["wav_error"] = str(error)
        else:
            check["ok"] = False
        checks.append(check)
    return {
        "schema_version": 1,
        "model_id": manifest["model_id"],
        "checked_files": len(checks),
        "ok": all(item["ok"] for item in checks),
        "files": checks,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=Path(__file__).with_name("inputs.json"))
    parser.add_argument("--model-dir", type=Path, required=True, help="Directory containing model files and test_wavs/")
    args = parser.parse_args()
    result = verify(args.manifest, args.model_dir)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
