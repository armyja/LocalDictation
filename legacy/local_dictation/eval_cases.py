"""Opt-in hard-case JSONL recorder for post-voice edits and auto-undo regression replay."""

from __future__ import annotations

import json
from pathlib import Path
from time import time_ns


def eval_cases_path(settings_path: Path) -> Path:
    return settings_path.parent / "eval_cases.jsonl"


def record_hard_case(
    path: Path,
    *,
    kind: str,
    raw_text: str,
    final_text: str,
    edited_text: str = "",
    wrong: str = "",
    right: str = "",
    app_id: str = "",
    source: str = "",
    notes: str = "",
) -> bool:
    """Append one compact, redacted regression hard case to eval_cases.jsonl."""
    clean_raw = (raw_text or "").strip()
    clean_final = (final_text or "").strip()
    clean_edited = (edited_text or "").strip()
    if not clean_raw and not clean_final:
        return False
    entry = {
        "ts_ns": time_ns(),
        "kind": str(kind or "").strip(),
        "raw_text": clean_raw[:256],
        "final_text": clean_final[:256],
        "edited_text": clean_edited[:256],
        "wrong": (wrong or "").strip()[:64],
        "right": (right or "").strip()[:64],
        "app_id": (app_id or "").strip()[:64],
        "source": (source or "").strip()[:48],
        "notes": (notes or "").strip()[:120],
    }
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(entry, ensure_ascii=False) + "\n")
    return True


def load_hard_cases(path: Path, *, limit: int = 500) -> list[dict]:
    if not path.is_file():
        return []
    rows: list[dict] = []
    for line in path.read_text(encoding="utf-8").splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            item = json.loads(line)
        except ValueError:
            continue
        if isinstance(item, dict):
            rows.append(item)
    return rows[-limit:] if limit > 0 else rows
