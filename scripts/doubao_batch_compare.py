#!/usr/bin/env python3
"""Batch-compare archived LocalDictation utterances against Mac Doubao IME via LocalDictation Receiver and BlackHole."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import sys
from urllib.error import HTTPError
from urllib.parse import urlencode
from urllib.request import Request, urlopen


REPO_ROOT = Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from local_dictation.doubao_bridge import replay_wav_with_doubao
from local_dictation.settings import settings_path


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

    counts = Counter()
    learned_pairs = []
    lock_path = settings_path().parent / "doubao-replay.lock"
    for index, item in enumerate(selected, 1):
        utt_id = item["id"]
        wav_bytes = _api_request(args.base_url, f"/v1/utterances/{utt_id}/audio", api_key=args.api_key)
        teacher_text, error = replay_wav_with_doubao(
            wav_bytes, utt_id=utt_id, lock_path=lock_path, hotkey=args.hotkey,
            wait_lock_seconds=3,
        )
        prefix = f"[{index}/{len(selected)}] {utt_id[:8]}"
        if not teacher_text:
            counts["empty_or_error"] += 1
            print(f"{prefix} ERROR={error}")
            continue
        try:
            raw = _api_request(
                args.base_url, f"/v1/utterances/{utt_id}/label", api_key=args.api_key,
                method="POST", payload={
                    "teacher_text": teacher_text, "teacher_source": "doubao-mac",
                    "auto_learn": args.auto_learn,
                },
            )
        except HTTPError as exc:
            counts["label_http_error"] += 1
            print(f"{prefix} HTTP {exc.code}: {exc.read().decode('utf-8', 'replace')}")
            continue
        labeled = json.loads(raw)
        utterance = labeled["utterance"]
        category = utterance.get("error_category", "")
        counts[category] += 1
        learned = (labeled.get("learn_result") or {}).get("learned")
        if learned:
            learned_pairs.append(learned)
        label = utterance.get("error_category_label") or category
        print(f"{prefix} [{label}] X-ASR={item['final_text']} || Doubao={teacher_text}")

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
