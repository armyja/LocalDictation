#!/usr/bin/env python3
"""Batch-compare archived LocalDictation utterances against Mac Doubao IME via TextEdit + BlackHole."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen
import wave


REPO_ROOT = Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from local_dictation.doubao_bridge import focus_textedit_doc, release_scratch_textedit, scratch_doc_path

DIAG_DIR = REPO_ROOT / "build" / "doubao-diagnostics"
SWIFT_SRC = REPO_ROOT / "scripts" / "doubao_textedit_batch.swift"
SWIFT_BIN = DIAG_DIR / "textedit-batch"
SWITCH_AUDIO_CANDIDATES = (
    "/opt/homebrew/bin/SwitchAudioSource",
    "/usr/local/bin/SwitchAudioSource",
    "SwitchAudioSource",
)


def _find_switch_audio() -> str:
    for candidate in SWITCH_AUDIO_CANDIDATES:
        if Path(candidate).is_file() or candidate == "SwitchAudioSource":
            return candidate
    return "SwitchAudioSource"


def _current_audio(tool: str, kind: str) -> str:
    return subprocess.check_output([tool, "-t", kind, "-c"], text=True, timeout=5).strip()


def _set_audio(tool: str, kind: str, name: str) -> None:
    if name:
        subprocess.run([tool, "-t", kind, "-s", name], check=False, timeout=5)


def _api_request(
    base_url: str,
    path: str,
    *,
    api_key: str = "",
    method: str = "GET",
    payload: dict | None = None,
) -> bytes:
    url = base_url.rstrip("/") + path
    headers = {}
    if api_key:
        headers["Authorization"] = f"Bearer {api_key}"
    data = None
    if payload is not None:
        headers["Content-Type"] = "application/json"
        data = json.dumps(payload, ensure_ascii=False).encode("utf-8")
    req = Request(url, data=data, headers=headers, method=method)
    with urlopen(req, timeout=20) as resp:
        return resp.read()


def _wav_duration_seconds(wav_path: Path) -> float:
    with wave.open(str(wav_path), "rb") as wf:
        rate = wf.getframerate() or 16000
        return wf.getnframes() / float(rate)


def _ensure_binary() -> Path:
    DIAG_DIR.mkdir(parents=True, exist_ok=True)
    if not SWIFT_BIN.exists() or SWIFT_SRC.stat().st_mtime > SWIFT_BIN.stat().st_mtime:
        subprocess.run(["swiftc", "-O", str(SWIFT_SRC), "-o", str(SWIFT_BIN)], check=True)
    return SWIFT_BIN


def main() -> int:
    parser = argparse.ArgumentParser(description="Batch-compare archived utterances using Mac Doubao IME.")
    parser.add_argument("--base-url", default="http://127.0.0.1:8775")
    parser.add_argument("--api-key", default=os.environ.get("LOCAL_DICTATION_API_KEY", ""))
    parser.add_argument("--status", default="unreviewed", choices=("unreviewed", "all", "reviewed"))
    parser.add_argument("--limit", type=int, default=50)
    parser.add_argument("--ids", default="", help="Comma-separated utterance IDs or prefixes to run.")
    parser.add_argument("--hotkey", default="ralt", choices=("ralt", "fn", "option"))
    parser.add_argument("--auto-learn", action="store_true", help="Also submit safe homophone diffs to lexicon.")
    parser.add_argument("--relabel", action="store_true", help="Re-run utterances that already have teacher_text.")
    parser.add_argument("--dry-run", action="store_true", help="Only list matching utterances.")
    args = parser.parse_args()

    query = {"limit": str(args.limit)}
    if args.status != "all":
        query["status"] = args.status
    raw = _api_request(args.base_url, "/v1/utterances?" + urlencode(query), api_key=args.api_key)
    items = json.loads(raw.decode("utf-8")).get("utterances", [])

    id_filters = [part.strip() for part in args.ids.split(",") if part.strip()]
    selected = []
    for item in items:
        if not item.get("has_audio"):
            continue
        if not args.relabel and item.get("teacher_text"):
            continue
        if id_filters and not any(item["id"].startswith(prefix) for prefix in id_filters):
            continue
        selected.append(item)

    if not selected:
        print("No matching utterances with audio to compare.")
        return 0

    # Process oldest-first so chronological context matches conversation order.
    selected.reverse()
    print(f"Matched {len(selected)} utterance(s):")
    for idx, item in enumerate(selected, 1):
        print(f"  {idx:2d}. {item['id'][:8]} ({item['audio_ms']}ms) {item['final_text']}")

    if args.dry_run:
        return 0

    binary = _ensure_binary()
    switch_tool = _find_switch_audio()
    prev_out = _current_audio(switch_tool, "output")
    prev_in = _current_audio(switch_tool, "input")

    by_id = {item["id"]: item for item in selected}
    counts = Counter()
    learned_pairs = []

    doc_path = scratch_doc_path()
    focused = False
    try:
        with tempfile.TemporaryDirectory(prefix="doubao-batch-") as tmp_dir:
            tmp_root = Path(tmp_dir)
            manifest = []
            for item in selected:
                utt_id = item["id"]
                wav_bytes = _api_request(
                    args.base_url, f"/v1/utterances/{utt_id}/audio", api_key=args.api_key
                )
                wav_path = tmp_root / f"{utt_id}.wav"
                wav_path.write_bytes(wav_bytes)
                manifest.append(
                    {
                        "id": utt_id,
                        "wav": str(wav_path),
                        "duration_s": round(_wav_duration_seconds(wav_path), 2),
                    }
                )
            manifest_path = tmp_root / "manifest.json"
            manifest_path.write_text(json.dumps(manifest, ensure_ascii=False), encoding="utf-8")

            focus_textedit_doc(doc_path)
            focused = True
            proc = subprocess.Popen(
                [
                    str(binary),
                    "--manifest",
                    str(manifest_path),
                    "--doc-name",
                    doc_path.name,
                    "--hotkey",
                    args.hotkey,
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                bufsize=1,
            )

            assert proc.stdout is not None
            done = 0
            for raw_line in proc.stdout:
                line = raw_line.strip()
                if not line:
                    continue
                done += 1
                res = json.loads(line)
                utt_id = res["id"]
                teacher_text = str(res.get("text") or "").strip()
                err = res.get("error")
                orig = by_id[utt_id]["final_text"]
                if not teacher_text:
                    counts["empty_or_error"] += 1
                    print(f"[{done}/{len(selected)}] {utt_id[:8]} ERROR={err} | X-ASR={orig}")
                    continue

                try:
                    labeled_raw = _api_request(
                        args.base_url,
                        f"/v1/utterances/{utt_id}/label",
                        api_key=args.api_key,
                        method="POST",
                        payload={
                            "teacher_text": teacher_text,
                            "teacher_source": "doubao-mac",
                            "auto_learn": args.auto_learn,
                        },
                    )
                    labeled = json.loads(labeled_raw.decode("utf-8"))
                    utt = labeled["utterance"]
                    cat = utt.get("error_category", "")
                    counts[cat] += 1
                    lr = labeled.get("learn_result") or {}
                    learned = lr.get("learned")
                    if learned:
                        learned_pairs.append(learned)
                    label = utt.get("error_category_label") or cat
                    print(
                        f"[{done}/{len(selected)}] {utt_id[:8]} [{label}] "
                        f"X-ASR={orig} || Doubao={teacher_text}"
                    )
                except HTTPError as exc:
                    counts["label_http_error"] += 1
                    print(f"[{done}/{len(selected)}] {utt_id[:8]} HTTP {exc.code}: {exc.read().decode('utf-8', 'replace')}")

            rc = proc.wait(timeout=15)
            stderr_text = proc.stderr.read().strip() if proc.stderr else ""
            if stderr_text:
                print("textedit-batch stderr:", stderr_text, file=sys.stderr)
            if rc != 0:
                print(f"textedit-batch exited with code {rc}", file=sys.stderr)
    finally:
        _set_audio(switch_tool, "output", prev_out)
        _set_audio(switch_tool, "input", prev_in)
        if focused:
            release_scratch_textedit(doc_path.name)

    print("\n=== Batch Summary ===")
    for k, v in counts.most_common():
        print(f"  {k}: {v}")
    if learned_pairs:
        print("  Auto-learned:", learned_pairs)
    stats = json.loads(
        _api_request(args.base_url, "/v1/utterances/stats", api_key=args.api_key).decode("utf-8")
    )
    print("Corpus stats:", json.dumps(stats, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
