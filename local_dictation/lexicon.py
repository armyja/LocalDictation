"""Confirmed local corrections and their pronunciation index."""

from contextlib import closing, contextmanager
import sqlite3
from time import time_ns
from unicodedata import normalize


def lexicon_path(settings_path):
    return settings_path.with_suffix(".lexicon.sqlite3")


@contextmanager
def _connect(path, *, write=False):
    if write:
        path.parent.mkdir(parents=True, exist_ok=True)
    try:
        uri = path.resolve().as_uri() + ("?mode=rwc" if write else "?mode=ro")
        with closing(sqlite3.connect(uri, uri=True, timeout=0.5)) as database, database:
            if write:
                database.execute("""
                    CREATE TABLE IF NOT EXISTS corrections (
                        original TEXT PRIMARY KEY,
                        replacement TEXT NOT NULL,
                        confirmed_at INTEGER NOT NULL
                    )
                """)
            yield database
    except sqlite3.Error as error:
        raise OSError(f"本地词库：{error}") from error


def load_corrections(path):
    if not path.is_file():
        return {}
    with _connect(path) as database:
        if not database.execute("SELECT 1 FROM sqlite_schema WHERE name = 'corrections'").fetchone():
            return {}
        return dict(database.execute(
            "SELECT original, replacement FROM corrections ORDER BY confirmed_at DESC, original"
        ))


def confirm(path, original, replacement):
    with _connect(path, write=True) as database:
        database.execute("""
            INSERT INTO corrections VALUES (?, ?, ?)
            ON CONFLICT(original) DO UPDATE SET
                replacement = excluded.replacement, confirmed_at = excluded.confirmed_at
        """, (original, replacement, time_ns()))


def forget(path, original, expected=None):
    if not path.is_file():
        return False
    with _connect(path, write=True) as database:
        return database.execute(
            "DELETE FROM corrections WHERE original = ? AND (? IS NULL OR replacement = ?)",
            (original, expected, expected),
        ).rowcount > 0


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
