#!/usr/bin/env python3
"""Idle-time background Doubao flywheel worker.

Watches LocalDictation's archived utterances and, only when the Mac is idle,
unlocked, on console, and not actively playing audio, replays one clip at a time
through Doubao IME in the LocalDictation receiver, labels the utterance, and
promotes safe hotwords back into the personal lexicon.
"""

import argparse
import json
import os
from pathlib import Path
import signal
import sys
import time
from urllib.error import URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

REPO_ROOT = Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from local_dictation import doubao_bridge


DEFAULT_LOCK_PATH = Path.home() / ".config" / "LocalDictation" / "doubao-replay.lock"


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


def _pick_next_utterance(
    base_url: str,
    api_key: str,
    *,
    min_age_seconds: float,
    failures: dict[str, int],
) -> dict | None:
    raw = _api_request(
        base_url,
        "/v1/utterances?" + urlencode({"status": "unreviewed", "limit": "30"}),
        api_key=api_key,
    )
    items = json.loads(raw.decode("utf-8")).get("utterances", [])
    now_ns = time.time_ns()
    cutoff_ns = now_ns - int(min_age_seconds * 1_000_000_000)
    # Process oldest eligible clip first.
    for item in reversed(items):
        utt_id = item.get("id", "")
        if not item.get("has_audio") or item.get("teacher_text"):
            continue
        if failures.get(utt_id, 0) >= 2:
            continue
        if int(item.get("created_at", 0) or 0) > cutoff_ns:
            continue
        return item
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description="Idle-time background Doubao flywheel worker.")
    parser.add_argument("--base-url", default="http://127.0.0.1:8775")
    parser.add_argument("--api-key", default=os.environ.get("LOCAL_DICTATION_API_KEY", ""))
    parser.add_argument("--min-idle", type=float, default=5.0, help="Min Mac HID idle seconds before running.")
    parser.add_argument("--min-age", type=float, default=2.0, help="Min utterance age seconds before comparing.")
    parser.add_argument("--poll", type=float, default=2.5, help="Seconds between idle checks.")
    parser.add_argument("--cooldown", type=float, default=2.5, help="Seconds to wait between clips.")
    parser.add_argument("--hotkey", default="ralt", choices=("ralt", "fn", "option"))
    parser.add_argument("--lock-path", default=str(DEFAULT_LOCK_PATH))
    parser.add_argument("--no-auto-learn", action="store_true", help="Disable automatic hotword promotion.")
    parser.add_argument("--once", action="store_true", help="Process at most one eligible clip and exit.")
    args = parser.parse_args()

    doubao_bridge.ensure_stream_binary()
    lock_path = Path(args.lock_path)
    live_marker = lock_path.with_name("doubao-live.active")
    failures: dict[str, int] = {}
    stop = False

    def _handle_sig(_signum, _frame):
        nonlocal stop
        stop = True

    signal.signal(signal.SIGINT, _handle_sig)
    signal.signal(signal.SIGTERM, _handle_sig)

    print(
        f"Doubao idle flywheel watching {args.base_url} "
        f"(min_idle={args.min_idle}s, min_age={args.min_age}s, poll={args.poll}s, cooldown={args.cooldown}s)",
        flush=True,
    )
    while not stop:
        try:
            if live_marker.exists():
                if args.once:
                    print("Deferred (live stream active)", flush=True)
                    break
                time.sleep(args.poll)
                continue
            item = _pick_next_utterance(
                args.base_url,
                args.api_key,
                min_age_seconds=args.min_age,
                failures=failures,
            )
            if item is None:
                if args.once:
                    print("No eligible unreviewed utterances.", flush=True)
                    break
                time.sleep(args.poll)
                continue

            utt_id = item["id"]
            wav_bytes = _api_request(args.base_url, f"/v1/utterances/{utt_id}/audio", api_key=args.api_key)
            teacher_text, status = doubao_bridge.replay_wav_with_doubao(
                wav_bytes,
                utt_id=utt_id,
                lock_path=lock_path,
                hotkey=args.hotkey,
                idle_abort=True,
                min_idle_s=args.min_idle,
                wait_lock_seconds=0.5,
            )
            if not teacher_text:
                if status in ("doubao_busy", "mac_user_active", "mac_audio_busy", "mac_screen_locked", "mac_off_console", "user_activity_detected"):
                    if args.once:
                        print(f"Deferred ({status})", flush=True)
                        break
                    time.sleep(args.poll)
                    continue
                failures[utt_id] = failures.get(utt_id, 0) + 1
                print(f"[skip/retry] {utt_id[:8]}: {status}", flush=True)
            else:
                labeled = json.loads(
                    _api_request(
                        args.base_url,
                        f"/v1/utterances/{utt_id}/label",
                        api_key=args.api_key,
                        method="POST",
                        payload={
                            "teacher_text": teacher_text,
                            "teacher_source": "doubao-mac",
                            "auto_learn": not args.no_auto_learn,
                        },
                    ).decode("utf-8")
                )
                utt = labeled["utterance"]
                lr = labeled.get("learn_result") or {}
                hotwords = [h.get("term") for h in (lr.get("learned_hotwords") or []) if h.get("term")]
                label = utt.get("error_category_label") or utt.get("error_category") or ""
                msg = f"[ok] {utt_id[:8]} [{label}] Doubao={teacher_text}"
                if hotwords:
                    msg += f" | +hotwords={hotwords}"
                print(msg, flush=True)

            if args.once:
                break
            time.sleep(args.cooldown)
        except URLError as exc:
            print(f"[wait] server unreachable: {exc}", flush=True)
            if args.once:
                return 1
            time.sleep(args.poll)
        except Exception as exc:
            print(f"[warn] {exc}", flush=True)
            if args.once:
                return 1
            time.sleep(args.poll)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
