"""Transfer active language entries without recording history or machine settings."""

import hashlib
import json
import re
from time import time_ns
from unicodedata import category

from .lexicon import _connect, list_entries, load_corrections

FORMAT = "localdictation-personal-lexicon"
FILENAME = "localdictation-lexicon.json"
MAX_BYTES = 1_048_576
_TABLES = ("corrections", "personal_entries")
_HOTWORD = re.compile(r"[\w .'-]{2,64}\Z")


def export_file(path):
    entries = [
        {key: entry[key] for key in ("term", "aliases")}
        for entry in list_entries(path)
        if not entry["disabled"] and _HOTWORD.fullmatch(entry["term"])
    ]
    bundle = {"format": FORMAT, "version": 1, "entries": entries,
              "corrections": load_corrections(path)}
    return json.dumps(bundle, ensure_ascii=False, indent=2).encode("utf-8")


def _valid_text(text):
    return (isinstance(text, str) and 0 < len(text.strip()) <= 64
            and not any(category(char) in {"Cc", "Cs"} for char in text))


def _decode(raw):
    if len(raw) > MAX_BYTES:
        raise ValueError("词库文件超过 1 MB")
    bundle = json.loads(raw.decode("utf-8-sig"))
    if (not isinstance(bundle, dict) or bundle.get("format") != FORMAT
            or bundle.get("version") != 1):
        raise ValueError("无法识别个人词库文件")
    entries, corrections = bundle.get("entries"), bundle.get("corrections")
    if not isinstance(entries, list) or not isinstance(corrections, dict):
        raise ValueError("个人词库文件缺少词条或规则")
    for entry in entries:
        if (not isinstance(entry, dict) or not isinstance(entry.get("term"), str)
                or not _HOTWORD.fullmatch(entry["term"])
                or not isinstance(entry.get("aliases"), list)
                or not all(_valid_text(alias) for alias in entry["aliases"])):
            raise ValueError("个人词库包含无效词条")
    if not all(_valid_text(wrong) and _valid_text(right) and wrong != right
               for wrong, right in corrections.items()):
        raise ValueError("个人词库包含无效纠错规则")
    return entries, corrections


def _snapshot(db):
    return {table: db.execute(f"SELECT * FROM {table} ORDER BY 1").fetchall()
            for table in _TABLES}


def _digest(snapshot):
    return hashlib.sha256(json.dumps(snapshot, ensure_ascii=False).encode("utf-8")).hexdigest()


def import_file(path, raw):
    entries, corrections = _decode(raw)
    now = time_ns()
    with _connect(path, write=True) as db:
        before = _snapshot(db)
        prior_event = db.execute("SELECT COALESCE(MAX(id), 0) FROM correction_events").fetchone()[0]
        entry_count = rule_count = 0
        for entry in entries:
            term = entry["term"]
            row = db.execute("SELECT aliases_json, disabled FROM personal_entries WHERE term = ?", (term,)).fetchone()
            if row and row[1]:
                continue
            aliases = json.loads(row[0]) if row else []
            merged = list(dict.fromkeys(aliases + entry["aliases"]))
            if row and aliases == merged:
                continue
            db.execute("""
                INSERT INTO personal_entries (term, aliases_json, source, last_used_at, created_at)
                VALUES (?, ?, 'portable-import', ?, ?)
                ON CONFLICT(term) DO UPDATE SET aliases_json = excluded.aliases_json
            """, (term, json.dumps(merged, ensure_ascii=False), now, now))
            for alias in ([item for item in merged if item not in aliases] or [""]):
                db.execute("""
                    INSERT INTO correction_events (event_type, original, revised, wrong_span, right_span, source, created_at)
                    VALUES ('hotword', ?, ?, ?, ?, 'portable-import', ?)
                """, (alias or term, term, alias, term, now))
            entry_count += 1
        for wrong, right in corrections.items():
            forgotten = db.execute("""
                SELECT 1 FROM correction_events
                WHERE wrong_span = ? AND event_type IN ('forget', 'undo') LIMIT 1
            """, (wrong,)).fetchone()
            if forgotten:
                continue
            added = db.execute("INSERT OR IGNORE INTO corrections VALUES (?, ?, ?)", (wrong, right, now)).rowcount
            if added:
                db.execute("""
                    INSERT INTO correction_events (event_type, original, revised, wrong_span, right_span, source, created_at)
                    VALUES ('confirm', ?, ?, ?, ?, 'portable-import', ?)
                """, (wrong, right, wrong, right, now))
            rule_count += added
        if entry_count or rule_count:
            db.execute("""
                CREATE TABLE IF NOT EXISTS portable_import_undo (
                    slot INTEGER PRIMARY KEY CHECK(slot = 1), previous TEXT NOT NULL,
                    after_hash TEXT NOT NULL, first_event INTEGER NOT NULL, last_event INTEGER NOT NULL
                )
            """)
            last_event = db.execute("SELECT MAX(id) FROM correction_events").fetchone()[0]
            db.execute("INSERT OR REPLACE INTO portable_import_undo VALUES (1, ?, ?, ?, ?)",
                       (json.dumps(before, ensure_ascii=False), _digest(_snapshot(db)), prior_event + 1, last_event))
        return entry_count, rule_count


def undo_import(path):
    with _connect(path, write=True) as db:
        table = db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'portable_import_undo'").fetchone()
        undo = db.execute("SELECT previous, after_hash, first_event, last_event FROM portable_import_undo").fetchone() if table else None
        if undo is None:
            return False
        previous, after_hash, first, last = undo
        if _digest(_snapshot(db)) != after_hash:
            raise ValueError("导入后词库已有新改动，无法整次撤销")
        for table, rows in json.loads(previous).items():
            if table not in _TABLES:
                raise ValueError("撤销记录无效")
            db.execute(f"DELETE FROM {table}")
            if rows:
                placeholders = ", ".join("?" for _ in rows[0])
                db.executemany(f"INSERT INTO {table} VALUES ({placeholders})", rows)
        db.execute("DELETE FROM correction_events WHERE id BETWEEN ? AND ?", (first, last))
        db.execute("DELETE FROM portable_import_undo")
        return True
