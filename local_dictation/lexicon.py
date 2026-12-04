"""Portable personal language database (Issue #3) and pronunciation index."""

from contextlib import closing, contextmanager
import json
import sqlite3
from time import time_ns
from unicodedata import normalize


SCHEMA_VERSION = 2


def lexicon_path(settings_path):
    return settings_path.with_suffix(".lexicon.sqlite3")


def _ensure_schema(database):
    database.execute("""
        CREATE TABLE IF NOT EXISTS schema_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        )
    """)
    database.execute("""
        CREATE TABLE IF NOT EXISTS corrections (
            original TEXT PRIMARY KEY,
            replacement TEXT NOT NULL,
            confirmed_at INTEGER NOT NULL
        )
    """)
    database.execute("""
        CREATE TABLE IF NOT EXISTS personal_entries (
            term TEXT PRIMARY KEY,
            aliases_json TEXT NOT NULL DEFAULT '[]',
            domain TEXT NOT NULL DEFAULT '',
            source TEXT NOT NULL DEFAULT 'manual',
            frequency INTEGER NOT NULL DEFAULT 1,
            last_used_at INTEGER NOT NULL,
            created_at INTEGER NOT NULL,
            disabled INTEGER NOT NULL DEFAULT 0
        )
    """)
    database.execute("""
        CREATE TABLE IF NOT EXISTS correction_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            event_type TEXT NOT NULL,
            original TEXT NOT NULL,
            revised TEXT NOT NULL,
            wrong_span TEXT NOT NULL DEFAULT '',
            right_span TEXT NOT NULL DEFAULT '',
            app_id TEXT NOT NULL DEFAULT '',
            source TEXT NOT NULL DEFAULT 'manual',
            asr_provider TEXT NOT NULL DEFAULT '',
            audio_ms INTEGER NOT NULL DEFAULT 0,
            decode_ms INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL
        )
    """)
    database.execute("""
        CREATE TABLE IF NOT EXISTS ignored_apps (
            app_id TEXT PRIMARY KEY,
            disabled_at INTEGER NOT NULL
        )
    """)
    database.execute(
        "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?)",
        (str(SCHEMA_VERSION),),
    )


def _has_table(database, name):
    return database.execute(
        "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?",
        (name,),
    ).fetchone() is not None


@contextmanager
def _connect(path, *, write=False):
    if write:
        path.parent.mkdir(parents=True, exist_ok=True)
    try:
        uri = path.resolve().as_uri() + ("?mode=rwc" if write else "?mode=ro")
        with closing(sqlite3.connect(uri, uri=True, timeout=0.5)) as database, database:
            if write:
                _ensure_schema(database)
            yield database
    except sqlite3.Error as error:
        raise OSError(f"本地词库：{error}") from error


def load_corrections(path):
    if not path.is_file():
        return {}
    with _connect(path) as database:
        if not _has_table(database, "corrections"):
            return {}
        return dict(database.execute(
            "SELECT original, replacement FROM corrections ORDER BY confirmed_at DESC, original"
        ))


def list_rules(path):
    if not path.is_file():
        return []
    with _connect(path) as database:
        if not _has_table(database, "corrections"):
            return []
        rows = database.execute(
            "SELECT original, replacement, confirmed_at FROM corrections ORDER BY confirmed_at DESC, original"
        ).fetchall()
        return [{"original": r[0], "replacement": r[1], "confirmed_at": r[2]} for r in rows]


def _upsert_entry(database, term, alias, *, source="manual", domain="", timestamp=None):
    now = time_ns() if timestamp is None else timestamp
    row = database.execute(
        "SELECT aliases_json, frequency FROM personal_entries WHERE term = ?",
        (term,),
    ).fetchone()
    aliases = []
    frequency = 1
    if row is not None:
        try:
            aliases = list(json.loads(row[0] or "[]"))
        except ValueError:
            aliases = []
        frequency = int(row[1] or 0) + 1
    if alias and alias != term and alias not in aliases:
        aliases.append(alias)
    database.execute(
        """
        INSERT INTO personal_entries (term, aliases_json, domain, source, frequency, last_used_at, created_at, disabled)
        VALUES (?, ?, ?, ?, ?, ?, ?, 0)
        ON CONFLICT(term) DO UPDATE SET
            aliases_json = excluded.aliases_json,
            domain = CASE WHEN excluded.domain != '' THEN excluded.domain ELSE personal_entries.domain END,
            source = excluded.source,
            frequency = excluded.frequency,
            last_used_at = excluded.last_used_at,
            disabled = 0
        """,
        (term, json.dumps(aliases, ensure_ascii=False), domain, source, frequency, now, now),
    )


def add_hotword(path, term, *, alias="", domain="", app_id="", source="doubao-mac",
                asr_provider="", original_text="", revised_text=""):
    """Persist a personal hotword entry without creating an unconditional text replacement."""
    now = time_ns()
    with _connect(path, write=True) as database:
        _upsert_entry(database, term, alias, source=source, domain=domain, timestamp=now)
        if not _is_app_ignored(database, app_id):
            database.execute(
                """
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, asr_provider, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                ("hotword", original_text or alias or term, revised_text or term,
                 alias, term, app_id, source, asr_provider, now),
            )


def confirm(path, original, replacement, *, app_id="", source="manual", asr_provider="",
            original_text="", revised_text=""):
    now = time_ns()
    with _connect(path, write=True) as database:
        database.execute(
            """
            INSERT INTO corrections VALUES (?, ?, ?)
            ON CONFLICT(original) DO UPDATE SET
                replacement = excluded.replacement, confirmed_at = excluded.confirmed_at
            """,
            (original, replacement, now),
        )
        _upsert_entry(database, replacement, original, source=source, timestamp=now)
        if not _is_app_ignored(database, app_id):
            database.execute(
                """
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, asr_provider, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                ("confirm", original_text or original, revised_text or replacement,
                 original, replacement, app_id, source, asr_provider, now),
            )


_AUTO_HOTWORD_SOURCES = (
    "cyime-commit-watch",
    "cyime-field-edit",
    "doubao-mac",
    "windows-edit-watch",
    "edit-watch",
)
_DAY_NS = 86_400 * 1_000_000_000


def forget(path, original, expected=None, *, app_id="", source="manual", event_type="forget",
           remove_alias=False, original_text="", revised_text=""):
    if not path.is_file():
        return False
    now = time_ns()
    with _connect(path, write=True) as database:
        row = database.execute(
            "SELECT replacement FROM corrections WHERE original = ?",
            (original,),
        ).fetchone()
        deleted = database.execute(
            "DELETE FROM corrections WHERE original = ? AND (? IS NULL OR replacement = ?)",
            (original, expected, expected),
        ).rowcount > 0
        if deleted:
            target = expected or (row[0] if row else "")
            action = "undo" if event_type == "undo" else "forget"
            database.execute(
                """
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (action, original_text or original, revised_text or target,
                 original, target, app_id, source, now),
            )
            if remove_alias and target:
                _remove_alias(database, target, original)
                database.execute(
                    """
                    INSERT INTO correction_events (
                        event_type, original, revised, wrong_span, right_span,
                        app_id, source, created_at
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    ("remove_alias", original, target, original, target, app_id, source, now),
                )
        return deleted


def remove_entry(path, term, *, alias="", app_id="", source="cyime-review"):
    """Remove a personal_entries hotword and forget/block any associated auto-rule."""
    term = (term or "").strip()
    alias = (alias or "").strip()
    if not term or not path.is_file():
        return False
    now = time_ns()
    with _connect(path, write=True) as database:
        matched_rules = database.execute(
            "SELECT original, replacement FROM corrections WHERE replacement = ? OR original = ?",
            (term, alias or term),
        ).fetchall()
        deleted = database.execute("DELETE FROM personal_entries WHERE term = ?", (term,)).rowcount > 0
        for orig, repl in matched_rules:
            database.execute("DELETE FROM corrections WHERE original = ? AND replacement = ?", (orig, repl))
            database.execute(
                """
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                ("forget", orig, repl, orig, repl, app_id, source, now),
            )
        if alias and not any(orig == alias for orig, _ in matched_rules):
            database.execute(
                """
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                ("forget", alias, term, alias, term, app_id, source, now),
            )
        if deleted:
            database.execute(
                """
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                ("remove_term", term, term, "", term, app_id, source, now),
            )
        return deleted or bool(matched_rules)


def touch_used_hotwords(path, terms, *, now_ns=None):
    """Bump frequency and last_used_at when learned hotwords appear in final output."""
    unique = [t for t in dict.fromkeys(terms or ()) if t]
    if not unique or not path.is_file():
        return 0
    now = time_ns() if now_ns is None else int(now_ns)
    updated = 0
    with _connect(path, write=True) as database:
        if not _has_table(database, "personal_entries"):
            return 0
        for term in unique:
            updated += database.execute(
                """
                UPDATE personal_entries
                SET frequency = frequency + 1, last_used_at = ?
                WHERE term = ? AND disabled = 0
                """,
                (now, term),
            ).rowcount
    return updated


def prune_stale_auto_hotwords(path, *, ttl_days=30, now_ns=None):
    """Remove only unverified 1-shot auto-guessed hotwords unused for ttl_days."""
    if ttl_days <= 0 or not path.is_file():
        return []
    now = time_ns() if now_ns is None else int(now_ns)
    cutoff = now - int(ttl_days) * _DAY_NS
    placeholders = ",".join("?" for _ in _AUTO_HOTWORD_SOURCES)
    with _connect(path, write=True) as database:
        if not _has_table(database, "personal_entries"):
            return []
        rows = database.execute(
            f"""
            SELECT term FROM personal_entries
            WHERE disabled = 0
              AND frequency <= 1
              AND source IN ({placeholders})
              AND last_used_at < ?
              AND term NOT IN (SELECT replacement FROM corrections)
            """,
            (*_AUTO_HOTWORD_SOURCES, cutoff),
        ).fetchall()
        terms = [row[0] for row in rows]
        for term in terms:
            database.execute("DELETE FROM personal_entries WHERE term = ?", (term,))
            database.execute(
                """
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    source, created_at
                ) VALUES (?, ?, ?, ?, ?, 'ttl-prune', ?)
                """,
                ("remove_term", term, term, "", term, now),
            )
        return terms


def _observe_pair(path, event_type, wrong_span, right_span, *, observation_key="", app_id="",
                  source="doubao-mac", asr_provider="", original_text="", revised_text=""):
    """Record one observation of (wrong_span, right_span) and return distinct observation count."""
    now = time_ns()
    obs_key = (observation_key or original_text or wrong_span).strip()
    with _connect(path, write=True) as database:
        if _is_app_ignored(database, app_id):
            return 0
        blocked = database.execute(
            """
            SELECT 1 FROM correction_events
            WHERE wrong_span = ? AND event_type IN ('forget', 'undo')
            LIMIT 1
            """,
            (wrong_span,),
        ).fetchone()
        if blocked:
            return 0
        dup = database.execute(
            """
            SELECT 1 FROM correction_events
            WHERE event_type = ? AND wrong_span = ? AND right_span = ? AND asr_provider = ?
            LIMIT 1
            """,
            (event_type, wrong_span, right_span, obs_key),
        ).fetchone()
        if dup is None:
            database.execute(
                """
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, asr_provider, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (event_type, original_text or wrong_span, revised_text or right_span,
                 wrong_span, right_span, app_id, source, obs_key, now),
            )
        count, choices = database.execute(
            """
            SELECT COUNT(DISTINCT asr_provider), COUNT(DISTINCT right_span)
            FROM correction_events
            WHERE event_type = ? AND wrong_span = ?
            """,
            (event_type, wrong_span),
        ).fetchone()
        return count if choices == 1 else 0


def observe_teacher_pair(path, wrong_span, right_span, *, app_id="", source="doubao-mac",
                         asr_provider="", original_text="", revised_text=""):
    """Record a teacher observation and return distinct-utterance count for (wrong_span, right_span)."""
    return _observe_pair(
        path,
        "teacher_observe",
        wrong_span,
        right_span,
        observation_key=original_text or wrong_span,
        app_id=app_id,
        source=source,
        asr_provider=asr_provider,
        original_text=original_text,
        revised_text=revised_text,
    )


def observe_edit_pair(path, wrong_span, right_span, *, utterance_key="", app_id="",
                      source="cyime-commit-watch", original_text="", revised_text=""):
    """Record a keyboard post-voice edit observation across distinct utterances."""
    obs_key = f"utt:{utterance_key}" if utterance_key else f"text:{original_text or wrong_span}"
    return _observe_pair(
        path,
        "edit_observe",
        wrong_span,
        right_span,
        observation_key=obs_key,
        app_id=app_id,
        source=source,
        original_text=original_text,
        revised_text=revised_text,
    )


def _is_app_ignored(database, app_id):
    if not app_id or not _has_table(database, "ignored_apps"):
        return False
    return database.execute(
        "SELECT 1 FROM ignored_apps WHERE app_id = ?",
        (app_id,),
    ).fetchone() is not None


def is_app_history_disabled(path, app_id):
    if not app_id or not path.is_file():
        return False
    with _connect(path) as database:
        return _is_app_ignored(database, app_id)


def set_app_history_enabled(path, app_id, enabled):
    app_id = app_id.strip()
    if not app_id:
        raise ValueError("app_id cannot be empty")
    with _connect(path, write=True) as database:
        if enabled:
            database.execute("DELETE FROM ignored_apps WHERE app_id = ?", (app_id,))
        else:
            database.execute(
                "INSERT OR REPLACE INTO ignored_apps (app_id, disabled_at) VALUES (?, ?)",
                (app_id, time_ns()),
            )


def delete_app_history(path, app_id):
    if not app_id or not path.is_file():
        return 0
    with _connect(path, write=True) as database:
        if not _has_table(database, "correction_events"):
            return 0
        return database.execute(
            "DELETE FROM correction_events WHERE app_id = ?",
            (app_id,),
        ).rowcount


def record_event(path, event_type, original, revised, *, wrong_span="", right_span="",
                 app_id="", source="manual", asr_provider="", audio_ms=0, decode_ms=0):
    now = time_ns()
    with _connect(path, write=True) as database:
        if _is_app_ignored(database, app_id):
            return False
        database.execute(
            """
            INSERT INTO correction_events (
                event_type, original, revised, wrong_span, right_span,
                app_id, source, asr_provider, audio_ms, decode_ms, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            """,
            (event_type, original, revised, wrong_span, right_span,
             app_id, source, asr_provider, int(audio_ms), int(decode_ms), now),
        )
        return True


def list_events(path, limit=100):
    if not path.is_file():
        return []
    with _connect(path) as database:
        if not _has_table(database, "correction_events"):
            return []
        database.row_factory = sqlite3.Row
        rows = database.execute(
            "SELECT * FROM correction_events ORDER BY id DESC LIMIT ?",
            (int(limit),),
        ).fetchall()
        return [dict(row) for row in rows]


def confirmed_examples(path, original, replacement=None, limit=200):
    """Return confirmed context examples for one original spelling, optionally filtered by target."""
    if not path.is_file() or not original:
        return []
    with _connect(path) as database:
        if not _has_table(database, "correction_events"):
            return []
        if replacement:
            rows = database.execute(
                """
                SELECT wrong_span, right_span, original, revised, created_at FROM correction_events
                WHERE event_type = 'confirm' AND wrong_span = ? AND right_span = ?
                ORDER BY created_at DESC LIMIT ?
                """,
                (original, replacement, max(1, min(int(limit), 500))),
            ).fetchall()
        else:
            rows = database.execute(
                """
                SELECT wrong_span, right_span, original, revised, created_at FROM correction_events
                WHERE event_type = 'confirm' AND wrong_span = ?
                ORDER BY created_at DESC LIMIT ?
                """,
                (original, max(1, min(int(limit), 500))),
            ).fetchall()
        return [
            {"wrong": row[0], "right": row[1], "original_text": row[2],
             "revised_text": row[3], "created_at": row[4]}
            for row in rows
        ]


def list_entries(path):
    if not path.is_file():
        return []
    with _connect(path) as database:
        if not _has_table(database, "personal_entries"):
            return []
        database.row_factory = sqlite3.Row
        rows = database.execute(
            "SELECT * FROM personal_entries ORDER BY frequency DESC, last_used_at DESC, term"
        ).fetchall()
        items = []
        for row in rows:
            item = dict(row)
            try:
                item["aliases"] = json.loads(item.pop("aliases_json", "[]") or "[]")
            except ValueError:
                item["aliases"] = []
            items.append(item)
        return items


def _remove_alias(db, term, alias):
    row = db.execute("SELECT aliases_json FROM personal_entries WHERE term = ?", (term,)).fetchone()
    if row:
        aliases = [item for item in json.loads(row[0]) if item != alias]
        db.execute("UPDATE personal_entries SET aliases_json = ? WHERE term = ?",
                   (json.dumps(aliases, ensure_ascii=False), term))


def edit_term(path, term, automatic, candidates, *, previous=None, move=False,
              remove=False, read_group, find_conflicts):
    """Apply a complete editor change and its history in one transaction."""
    now = time_ns()
    with _connect(path, write=True) as db:
        # Lock before comparing the editor snapshot with the current database.
        db.execute("UPDATE schema_meta SET value = value WHERE key = 'schema_version'")
        rules = dict(db.execute("SELECT original, replacement FROM corrections"))
        entries = {word: (json.loads(aliases), disabled) for word, aliases, disabled in
                   db.execute("SELECT term, aliases_json, disabled FROM personal_entries")}
        group = read_group(rules, entries, term)
        if group != previous:
            raise ValueError("词条已变化，请重新载入后再编辑。")
        conflicts = find_conflicts(rules, entries, term, (*automatic, *candidates))
        if conflicts and conflicts != [tuple(item) for item in (move or ())]:
            return conflicts

        def event(action, alias, target):
            db.execute("""
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span, source, created_at
                ) VALUES (?, ?, ?, ?, ?, 'mygo', ?)
            """, (action, alias or target, target, alias, target, now))

        def remove_rule(alias, target):
            db.execute("DELETE FROM corrections WHERE original = ? AND replacement = ?", (alias, target))
            event("forget", alias, target)

        for alias, target in conflicts:
            if rules.get(alias) == target:
                remove_rule(alias, target)
            _remove_alias(db, target, alias)
            event("remove_alias", alias, target)

        old_automatic = group["automatic"] if group else []
        old_candidates = group["candidates"] if group else []
        for alias in old_automatic:
            if alias not in automatic:
                remove_rule(alias, term)
        for alias in (*old_automatic, *old_candidates):
            if alias not in automatic and alias not in candidates:
                _remove_alias(db, term, alias)
                event("remove_alias", alias, term)
        if not remove and (term not in entries or entries[term][1]):
            _upsert_entry(db, term, "", source="mygo", timestamp=now)
            event("hotword", "", term)
        for alias in automatic:
            if alias not in old_automatic:
                db.execute("INSERT INTO corrections VALUES (?, ?, ?)", (alias, term, now))
                _upsert_entry(db, term, alias, source="mygo", timestamp=now)
                event("confirm", alias, term)
        for alias in candidates:
            if term not in entries or alias not in entries[term][0]:
                _upsert_entry(db, term, alias, source="mygo", timestamp=now)
                event("hotword", alias, term)
        if remove:
            db.execute("DELETE FROM personal_entries WHERE term = ?", (term,))
            event("remove_term", "", term)
        return []


def rebuild_from_events(path):
    """Reconstruct active corrections and personal_entries from immutable events."""
    if not path.is_file():
        return {}
    with _connect(path, write=True) as database:
        rows = database.execute(
            "SELECT event_type, wrong_span, right_span, source, created_at "
            "FROM correction_events ORDER BY id ASC"
        ).fetchall()
        database.execute("DELETE FROM corrections")
        database.execute("DELETE FROM personal_entries")
        for event_type, wrong_span, right_span, source, created_at in rows:
            if event_type == "confirm" and wrong_span and right_span:
                database.execute(
                    """
                    INSERT INTO corrections VALUES (?, ?, ?)
                    ON CONFLICT(original) DO UPDATE SET
                        replacement = excluded.replacement, confirmed_at = excluded.confirmed_at
                    """,
                    (wrong_span, right_span, created_at),
                )
                _upsert_entry(database, right_span, wrong_span, source=source or "rebuild", timestamp=created_at)
            elif event_type == "hotword" and right_span:
                _upsert_entry(database, right_span, wrong_span, source=source or "rebuild", timestamp=created_at)
            elif event_type in ("forget", "undo") and wrong_span:
                database.execute("DELETE FROM corrections WHERE original = ?", (wrong_span,))
            elif event_type == "remove_alias":
                _remove_alias(database, right_span, wrong_span)
            elif event_type == "remove_term":
                database.execute("DELETE FROM personal_entries WHERE term = ?", (right_span,))
        return dict(database.execute(
            "SELECT original, replacement FROM corrections ORDER BY confirmed_at DESC, original"
        ))


def export_bundle(path):
    if not path.is_file():
        return {
            "schema_version": SCHEMA_VERSION,
            "corrections": {},
            "personal_entries": [],
            "correction_events": [],
            "ignored_apps": [],
        }
    with _connect(path) as database:
        corrections = load_corrections(path)
        entries = list_entries(path)
        events = list_events(path, limit=10_000)
        events.reverse()
        ignored = []
        if _has_table(database, "ignored_apps"):
            ignored = [row[0] for row in database.execute("SELECT app_id FROM ignored_apps ORDER BY app_id")]
        return {
            "schema_version": SCHEMA_VERSION,
            "corrections": corrections,
            "personal_entries": entries,
            "correction_events": events,
            "ignored_apps": ignored,
        }


def import_bundle(path, bundle, *, replace=False):
    if not isinstance(bundle, dict):
        raise ValueError("Bundle must be a JSON object")
    with _connect(path, write=True) as database:
        if replace:
            database.execute("DELETE FROM corrections")
            database.execute("DELETE FROM personal_entries")
            database.execute("DELETE FROM correction_events")
            database.execute("DELETE FROM ignored_apps")
        now = time_ns()
        for app_id in bundle.get("ignored_apps", ()):
            if isinstance(app_id, str) and app_id.strip():
                database.execute(
                    "INSERT OR REPLACE INTO ignored_apps (app_id, disabled_at) VALUES (?, ?)",
                    (app_id.strip(), now),
                )
        events = bundle.get("correction_events", ())
        for event in events:
            if not isinstance(event, dict):
                continue
            database.execute(
                """
                INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, asr_provider, audio_ms, decode_ms, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    str(event.get("event_type", "confirm")),
                    str(event.get("original", "")),
                    str(event.get("revised", "")),
                    str(event.get("wrong_span", "")),
                    str(event.get("right_span", "")),
                    str(event.get("app_id", "")),
                    str(event.get("source", "import")),
                    str(event.get("asr_provider", "")),
                    int(event.get("audio_ms", 0) or 0),
                    int(event.get("decode_ms", 0) or 0),
                    int(event.get("created_at", now) or now),
                ),
            )
        corrections = bundle.get("corrections", {})
        if isinstance(corrections, dict):
            for original, replacement in corrections.items():
                if isinstance(original, str) and isinstance(replacement, str) and original and replacement:
                    database.execute(
                        """
                        INSERT INTO corrections VALUES (?, ?, ?)
                        ON CONFLICT(original) DO UPDATE SET
                            replacement = excluded.replacement, confirmed_at = excluded.confirmed_at
                        """,
                        (original, replacement, now),
                    )
                    _upsert_entry(database, replacement, original, source="import", timestamp=now)


def pronunciation(word):
    from pypinyin import Style, lazy_pinyin

    word = normalize("NFKC", word).casefold()
    return tuple(lazy_pinyin(word, style=Style.NORMAL))


def pronunciation_index(corrections):
    index = {}
    for original, replacement in corrections.items():
        for key in {pronunciation(original), pronunciation(replacement)}:
            index.setdefault(key, []).append(replacement)
    return index
