"""Utterance audio archiving, ASR error taxonomy classification, and teacher comparison store."""

from collections import Counter
from contextlib import closing, contextmanager
from datetime import datetime
from difflib import SequenceMatcher
import json
from pathlib import Path
import re
import sqlite3
from time import time_ns
from unicodedata import normalize
from uuid import uuid4

from .provider import encode_wav_bytes

_PUNCT_SPACE_RE = re.compile(r"[\s\.,!?;:\"'`~\-—_()（）【】\[\]{}<>《》、。，！？；：“”‘’]+")
_HAN_CHAR_RE = re.compile(r"[\u3400-\u9fff]")
_ASCII_WORD_RE = re.compile(r"[A-Za-z]{2,}")

ERROR_CATEGORY_LABELS: dict[str, str] = {
    "matched": "完全一致",
    "flat_retroflex": "平翘舌混淆",
    "nasal_front_back": "前后鼻音混淆",
    "n_l_confusion": "鼻边音(n/l)混淆",
    "f_h_confusion": "唇齿音(f/h)混淆",
    "homophone_char": "同音错字/专名",
    "en_tech_term": "英文术语/音译",
    "missing_or_extra_char": "漏字/吞字/多字",
    "punctuation_or_number": "标点/数字格式",
    "tone_or_near_syllable": "近音/声调偏差",
    "other_mismatch": "其他/语义改写",
}

_RETROFLEX_PAIRS = {
    ("z", "zh"),
    ("zh", "z"),
    ("c", "ch"),
    ("ch", "c"),
    ("s", "sh"),
    ("sh", "s"),
}
_NASAL_BASES = {
    "an": "an",
    "ang": "ang",
    "en": "en",
    "eng": "eng",
    "in": "in",
    "ing": "ing",
    "ian": "an",
    "iang": "ang",
    "uan": "an",
    "uang": "ang",
    "uen": "en",
    "un": "en",
    "ueng": "eng",
    "ong": "eng",
}
_NASAL_CONFUSION_PAIRS = {
    ("an", "ang"),
    ("ang", "an"),
    ("en", "eng"),
    ("eng", "en"),
    ("in", "ing"),
    ("ing", "in"),
}


def utterance_db_path(settings_path: Path) -> Path:
    return settings_path.with_suffix(".utterances.sqlite3")


def utterance_audio_root(settings_path: Path, custom_dir: Path | None = None) -> Path:
    return custom_dir if custom_dir is not None else settings_path.parent / "utterances"


def _ensure_schema(database: sqlite3.Connection) -> None:
    database.execute("""
        CREATE TABLE IF NOT EXISTS utterances (
            id TEXT PRIMARY KEY,
            audio_relpath TEXT NOT NULL DEFAULT '',
            raw_text TEXT NOT NULL DEFAULT '',
            final_text TEXT NOT NULL DEFAULT '',
            revised_text TEXT NOT NULL DEFAULT '',
            teacher_text TEXT NOT NULL DEFAULT '',
            teacher_source TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT 'unreviewed',
            error_category TEXT NOT NULL DEFAULT '',
            error_tags_json TEXT NOT NULL DEFAULT '[]',
            wrong_span TEXT NOT NULL DEFAULT '',
            right_span TEXT NOT NULL DEFAULT '',
            cer REAL NOT NULL DEFAULT 0.0,
            app_id TEXT NOT NULL DEFAULT '',
            provider TEXT NOT NULL DEFAULT '',
            model TEXT NOT NULL DEFAULT '',
            hotword_count INTEGER NOT NULL DEFAULT 0,
            audio_ms INTEGER NOT NULL DEFAULT 0,
            decode_ms INTEGER NOT NULL DEFAULT 0,
            audio_bytes INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL,
            reviewed_at INTEGER NOT NULL DEFAULT 0
        )
    """)
    database.execute(
        "CREATE INDEX IF NOT EXISTS idx_utterances_created ON utterances(created_at DESC)"
    )
    database.execute(
        "CREATE INDEX IF NOT EXISTS idx_utterances_status_cat ON utterances(status, error_category)"
    )


@contextmanager
def _connect(db_path: Path, *, write: bool = False):
    if write:
        db_path.parent.mkdir(parents=True, exist_ok=True)
    try:
        uri = db_path.resolve().as_uri() + ("?mode=rwc" if write else "?mode=ro")
        with closing(sqlite3.connect(uri, uri=True, timeout=0.5)) as database, database:
            if write:
                _ensure_schema(database)
            yield database
    except sqlite3.Error as error:
        raise OSError(f"语音语料库：{error}") from error


def _levenshtein(a: str, b: str) -> int:
    if a == b:
        return 0
    if len(a) < len(b):
        a, b = b, a
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        curr = [i]
        for j, cb in enumerate(b, 1):
            curr.append(min(prev[j] + 1, curr[j - 1] + 1, prev[j - 1] + (0 if ca == cb else 1)))
        prev = curr
    return prev[-1]


def _classify_han_pair(wrong_char: str, right_char: str) -> str:
    from pypinyin import Style, lazy_pinyin

    init_w = (lazy_pinyin(wrong_char, style=Style.INITIALS, strict=False) or [""])[0]
    init_r = (lazy_pinyin(right_char, style=Style.INITIALS, strict=False) or [""])[0]
    fin_w = (lazy_pinyin(wrong_char, style=Style.FINALS, strict=False) or [""])[0]
    fin_r = (lazy_pinyin(right_char, style=Style.FINALS, strict=False) or [""])[0]
    norm_w = (lazy_pinyin(wrong_char, style=Style.NORMAL) or [""])[0]
    norm_r = (lazy_pinyin(right_char, style=Style.NORMAL) or [""])[0]

    if (init_w, init_r) in _RETROFLEX_PAIRS:
        return "flat_retroflex"
    if {init_w, init_r} == {"n", "l"}:
        return "n_l_confusion"
    if {init_w, init_r} == {"f", "h"}:
        return "f_h_confusion"
    base_fw = _NASAL_BASES.get(fin_w, "")
    base_fr = _NASAL_BASES.get(fin_r, "")
    if base_fw and base_fr and (base_fw, base_fr) in _NASAL_CONFUSION_PAIRS:
        return "nasal_front_back"
    if norm_w and norm_w == norm_r:
        return "homophone_char"
    if init_w == init_r or fin_w == fin_r or _levenshtein(norm_w, norm_r) <= 1:
        return "tone_or_near_syllable"
    return "other_mismatch"


def classify_error(actual: str, expected: str) -> dict:
    """Classify differences between ASR output (`actual`) and reference text (`expected`)."""
    actual_norm = normalize("NFKC", actual).strip()
    expected_norm = normalize("NFKC", expected).strip()
    if actual_norm == expected_norm:
        return {
            "error_category": "matched",
            "error_tags": [],
            "wrong_span": "",
            "right_span": "",
            "cer": 0.0,
        }

    clean_actual = _PUNCT_SPACE_RE.sub("", actual_norm)
    clean_expected = _PUNCT_SPACE_RE.sub("", expected_norm)
    cer = _levenshtein(clean_actual.casefold(), clean_expected.casefold()) / max(len(clean_expected), 1)

    if clean_actual.casefold() == clean_expected.casefold():
        return {
            "error_category": "punctuation_or_number",
            "error_tags": ["punctuation_or_number"],
            "wrong_span": actual_norm,
            "right_span": expected_norm,
            "cer": round(cer, 4),
        }

    tags: list[str] = []
    wrong_spans: list[str] = []
    right_spans: list[str] = []

    matcher = SequenceMatcher(a=actual_norm, b=expected_norm)
    for tag, i1, i2, j1, j2 in matcher.get_opcodes():
        if tag == "equal":
            continue
        w = actual_norm[i1:i2].strip()
        r = expected_norm[j1:j2].strip()
        if w:
            wrong_spans.append(w)
        if r:
            right_spans.append(r)

        if not _PUNCT_SPACE_RE.sub("", w) and not _PUNCT_SPACE_RE.sub("", r):
            tags.append("punctuation_or_number")
            continue
        if _ASCII_WORD_RE.search(r) or (_ASCII_WORD_RE.search(w) and r):
            tags.append("en_tech_term")
            continue
        if tag in ("insert", "delete") or not w or not r:
            tags.append("missing_or_extra_char")
            continue
        if len(w) == len(r) and all(_HAN_CHAR_RE.fullmatch(ch) for ch in w + r):
            for wc, rc in zip(w, r):
                if wc != rc:
                    tags.append(_classify_han_pair(wc, rc))
            continue
        if abs(len(w) - len(r)) >= 1 and len(w) != len(r):
            # Still check if shorter/longer diff hides only missing chars vs phonetic mismatch
            tags.append("missing_or_extra_char")
            continue
        tags.append("other_mismatch")

    ordered_tags = list(dict.fromkeys(tags)) or ["other_mismatch"]
    priority = (
        "en_tech_term",
        "flat_retroflex",
        "nasal_front_back",
        "n_l_confusion",
        "f_h_confusion",
        "homophone_char",
        "missing_or_extra_char",
        "tone_or_near_syllable",
        "other_mismatch",
        "punctuation_or_number",
    )
    primary = next((cat for cat in priority if cat in ordered_tags), ordered_tags[0])
    return {
        "error_category": primary,
        "error_tags": ordered_tags,
        "wrong_span": " / ".join(wrong_spans[:3]),
        "right_span": " / ".join(right_spans[:3]),
        "cer": round(cer, 4),
    }


def _prune_audio_if_needed(
    db: sqlite3.Connection,
    audio_root: Path,
    max_audio_mb: int,
    *,
    keep_id: str = "",
) -> None:
    if max_audio_mb <= 0:
        return
    limit_bytes = max_audio_mb * 1024 * 1024
    total = int(
        db.execute(
            "SELECT COALESCE(SUM(audio_bytes), 0) FROM utterances WHERE audio_relpath != ''"
        ).fetchone()[0]
        or 0
    )
    if total <= limit_bytes:
        return
    # Evict oldest exact-match / punctuation-only (cer=0) clips first, then unreviewed,
    # while preserving real teacher_diff & user-corrected clips longest.
    rows = db.execute(
        """
        SELECT id, audio_relpath, audio_bytes
        FROM utterances
        WHERE audio_relpath != '' AND id != ?
        ORDER BY
            CASE
                WHEN status = 'matched'
                     OR (error_category = 'punctuation_or_number' AND cer = 0.0) THEN 0
                WHEN status = 'unreviewed' THEN 1
                WHEN status = 'teacher_diff' THEN 2
                ELSE 3
            END ASC,
            created_at ASC
        """,
        (keep_id,),
    ).fetchall()
    for utt_id, relpath, size in rows:
        if total <= limit_bytes:
            break
        target = audio_root / relpath
        if target.is_file():
            try:
                target.unlink()
            except OSError:
                pass
        db.execute(
            "UPDATE utterances SET audio_relpath = '', audio_bytes = 0 WHERE id = ?",
            (utt_id,),
        )
        total -= int(size or 0)


def save_utterance(
    db_path: Path,
    audio_root: Path,
    *,
    pcm: bytes,
    raw_text: str,
    final_text: str,
    app_id: str = "",
    provider: str = "",
    model: str = "",
    hotword_count: int = 0,
    audio_ms: int = 0,
    decode_ms: int = 0,
    save_audio: bool = True,
    max_audio_mb: int = 500,
) -> str:
    """Persist an ASR utterance (audio WAV + transcript) and enforce retention budget."""
    utt_id = uuid4().hex
    now = time_ns()
    relpath = ""
    audio_bytes_len = 0
    if save_audio and pcm:
        wav_bytes = encode_wav_bytes(pcm)
        day_dir = datetime.now().strftime("%Y-%m-%d")
        relpath = f"{day_dir}/{utt_id}.wav"
        dest = audio_root / relpath
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(wav_bytes)
        audio_bytes_len = len(wav_bytes)

    with _connect(db_path, write=True) as db:
        db.execute(
            """
            INSERT INTO utterances (
                id, audio_relpath, raw_text, final_text, status,
                app_id, provider, model, hotword_count,
                audio_ms, decode_ms, audio_bytes, created_at
            ) VALUES (?, ?, ?, ?, 'unreviewed', ?, ?, ?, ?, ?, ?, ?, ?)
            """,
            (
                utt_id,
                relpath,
                raw_text,
                final_text,
                app_id,
                provider,
                model,
                int(hotword_count),
                int(audio_ms),
                int(decode_ms),
                audio_bytes_len,
                now,
            ),
        )
        if save_audio and max_audio_mb > 0:
            _prune_audio_if_needed(db, audio_root, max_audio_mb, keep_id=utt_id)
    return utt_id


def _row_to_dict(row: tuple) -> dict:
    (
        utt_id,
        relpath,
        raw_text,
        final_text,
        revised_text,
        teacher_text,
        teacher_source,
        status,
        error_category,
        tags_json,
        wrong_span,
        right_span,
        cer,
        app_id,
        provider,
        model,
        hotword_count,
        audio_ms,
        decode_ms,
        audio_bytes,
        created_at,
        reviewed_at,
    ) = row
    try:
        tags = json.loads(tags_json or "[]")
    except ValueError:
        tags = []
    return {
        "id": utt_id,
        "has_audio": bool(relpath),
        "audio_relpath": relpath,
        "raw_text": raw_text,
        "final_text": final_text,
        "revised_text": revised_text,
        "teacher_text": teacher_text,
        "teacher_source": teacher_source,
        "status": status,
        "error_category": error_category,
        "error_category_label": ERROR_CATEGORY_LABELS.get(error_category, error_category),
        "error_tags": tags,
        "wrong_span": wrong_span,
        "right_span": right_span,
        "cer": cer,
        "app_id": app_id,
        "provider": provider,
        "model": model,
        "hotword_count": hotword_count,
        "audio_ms": audio_ms,
        "decode_ms": decode_ms,
        "audio_bytes": audio_bytes,
        "created_at": created_at,
        "reviewed_at": reviewed_at,
    }


_SELECT_COLS = """
    id, audio_relpath, raw_text, final_text, revised_text, teacher_text, teacher_source,
    status, error_category, error_tags_json, wrong_span, right_span, cer,
    app_id, provider, model, hotword_count, audio_ms, decode_ms, audio_bytes,
    created_at, reviewed_at
"""


def get_utterance(db_path: Path, utt_id: str) -> dict | None:
    if not db_path.is_file():
        return None
    with _connect(db_path) as db:
        row = db.execute(f"SELECT {_SELECT_COLS} FROM utterances WHERE id = ?", (utt_id,)).fetchone()
        return _row_to_dict(row) if row else None


def list_utterances(
    db_path: Path,
    *,
    status: str = "",
    error_category: str = "",
    limit: int = 50,
) -> list[dict]:
    if not db_path.is_file():
        return []
    clauses: list[str] = []
    params: list[object] = []
    if status == "errors":
        clauses.append("status IN ('corrected', 'teacher_diff')")
    elif status:
        clauses.append("status = ?")
        params.append(status)
    if error_category:
        clauses.append("error_category = ?")
        params.append(error_category)
    where = ("WHERE " + " AND ".join(clauses)) if clauses else ""
    params.append(max(1, min(int(limit), 500)))
    with _connect(db_path) as db:
        rows = db.execute(
            f"SELECT {_SELECT_COLS} FROM utterances {where} ORDER BY created_at DESC LIMIT ?",
            params,
        ).fetchall()
        return [_row_to_dict(r) for r in rows]


def label_utterance(
    db_path: Path,
    utt_id: str,
    *,
    revised_text: str | None = None,
    teacher_text: str | None = None,
    teacher_source: str = "manual",
) -> dict:
    """Attach user correction or teacher transcript (e.g. Doubao) and classify any ASR error."""
    if not db_path.is_file():
        raise ValueError(f"Unknown utterance: {utt_id}")
    with _connect(db_path, write=True) as db:
        row = db.execute(f"SELECT {_SELECT_COLS} FROM utterances WHERE id = ?", (utt_id,)).fetchone()
        if row is None:
            raise ValueError(f"Unknown utterance: {utt_id}")
        current = _row_to_dict(row)
        baseline = current["final_text"] or current["raw_text"]

        new_revised = current["revised_text"] if revised_text is None else revised_text.strip()
        new_teacher = current["teacher_text"] if teacher_text is None else teacher_text.strip()
        new_source = current["teacher_source"] if teacher_text is None else (teacher_source.strip() or "manual")

        target = new_revised or new_teacher
        if not target:
            raise ValueError("Provide revised_text or teacher_text.")

        analysis = classify_error(baseline, target)
        if analysis["error_category"] == "matched":
            status = "matched"
        elif new_revised and revised_text is not None:
            status = "corrected"
        else:
            status = "teacher_diff"

        now = time_ns()
        db.execute(
            """
            UPDATE utterances
            SET revised_text = ?, teacher_text = ?, teacher_source = ?,
                status = ?, error_category = ?, error_tags_json = ?,
                wrong_span = ?, right_span = ?, cer = ?, reviewed_at = ?
            WHERE id = ?
            """,
            (
                new_revised,
                new_teacher,
                new_source,
                status,
                analysis["error_category"],
                json.dumps(analysis["error_tags"], ensure_ascii=False),
                analysis["wrong_span"],
                analysis["right_span"],
                analysis["cer"],
                now,
                utt_id,
            ),
        )
        updated = db.execute(f"SELECT {_SELECT_COLS} FROM utterances WHERE id = ?", (utt_id,)).fetchone()
        return _row_to_dict(updated)


def delete_app_utterances(db_path: Path, audio_root: Path, app_id: str) -> int:
    """Delete archived utterance rows and WAV clips recorded under a specific app_id."""
    clean_app = (app_id or "").strip()
    if not clean_app or not db_path.is_file():
        return 0
    with _connect(db_path, write=True) as db:
        rows = db.execute(
            "SELECT audio_relpath FROM utterances WHERE app_id = ?",
            (clean_app,),
        ).fetchall()
        for (relpath,) in rows:
            if relpath:
                (audio_root / relpath).unlink(missing_ok=True)
        return int(db.execute("DELETE FROM utterances WHERE app_id = ?", (clean_app,)).rowcount or 0)


def attach_correction_to_recent_utterance(
    db_path: Path,
    original: str,
    revised: str,
    *,
    utterance_id: str = "",
) -> dict | None:
    """Link a /v1/corrections submission back to its utterance by ID or recent matching text."""
    if not db_path.is_file():
        return None
    if utterance_id:
        try:
            return label_utterance(db_path, utterance_id, revised_text=revised)
        except ValueError:
            return None

    clean_orig = original.strip()
    if not clean_orig:
        return None
    cutoff_ns = time_ns() - 15 * 60 * 1_000_000_000  # last 15 minutes
    with _connect(db_path) as db:
        row = db.execute(
            """
            SELECT id FROM utterances
            WHERE created_at >= ? AND (final_text = ? OR raw_text = ?)
            ORDER BY created_at DESC LIMIT 1
            """,
            (cutoff_ns, clean_orig, clean_orig),
        ).fetchone()
    if row is None:
        return None
    return label_utterance(db_path, str(row[0]), revised_text=revised)


def _pronunciation_channels(comparisons) -> list[dict]:
    from pypinyin import Style, lazy_pinyin

    counts = Counter()
    for actual, reference in comparisons:
        actual = _PUNCT_SPACE_RE.sub("", normalize("NFKC", actual))
        reference = _PUNCT_SPACE_RE.sub("", normalize("NFKC", reference))
        for tag, i1, i2, j1, j2 in SequenceMatcher(None, actual, reference).get_opcodes():
            if tag != "replace" or i2 - i1 != j2 - j1:
                continue
            for wrong, right in zip(actual[i1:i2], reference[j1:j2]):
                if not (_HAN_CHAR_RE.fullmatch(wrong) and _HAN_CHAR_RE.fullmatch(right)):
                    continue
                category = _classify_han_pair(wrong, right)
                if category in ("homophone_char", "other_mismatch"):
                    continue
                heard = lazy_pinyin(wrong, style=Style.NORMAL)[0]
                expected = lazy_pinyin(right, style=Style.NORMAL)[0]
                counts[category, heard, expected] += 1
    return [
        {"category": category, "label": ERROR_CATEGORY_LABELS[category],
         "recognized": heard, "reference": expected, "count": count}
        for (category, heard, expected), count in sorted(counts.items(), key=lambda item: (-item[1], item[0]))
    ]


def utterance_stats(db_path: Path) -> dict:
    if not db_path.is_file():
        return {
            "total": 0,
            "by_status": {},
            "by_error_category": [],
            "pronunciation_channels": [],
            "audio_mb": 0.0,
        }
    with _connect(db_path) as db:
        total = int(db.execute("SELECT COUNT(*) FROM utterances").fetchone()[0] or 0)
        by_status = {
            str(k): int(v)
            for k, v in db.execute("SELECT status, COUNT(*) FROM utterances GROUP BY status").fetchall()
        }
        cats = [
            {
                "category": str(cat),
                "label": ERROR_CATEGORY_LABELS.get(str(cat), str(cat)),
                "count": int(cnt),
            }
            for cat, cnt in db.execute(
                """
                SELECT error_category, COUNT(*) AS cnt
                FROM utterances
                WHERE error_category != '' AND error_category != 'matched'
                GROUP BY error_category
                ORDER BY cnt DESC
                """
            ).fetchall()
        ]
        total_bytes = int(
            db.execute("SELECT COALESCE(SUM(audio_bytes), 0) FROM utterances").fetchone()[0] or 0
        )
        comparisons = db.execute("""
            SELECT COALESCE(NULLIF(final_text, ''), raw_text),
                   COALESCE(NULLIF(revised_text, ''), teacher_text)
            FROM utterances
            WHERE cer > 0 AND (revised_text != '' OR teacher_text != '')
        """).fetchall()
    return {
        "total": total,
        "by_status": by_status,
        "by_error_category": cats,
        "pronunciation_channels": _pronunciation_channels(comparisons),
        "audio_mb": round(total_bytes / (1024 * 1024), 2),
    }


def corpus_workbench_html() -> str:
    """Self-contained zero-dependency HTML workbench for audio playback & Doubao comparison."""
    return """<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>LocalDictation 语音语料对照台（豆包 / 人工复核）</title>
<style>
  body { font-family: -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif; max-width: 980px; margin: 20px auto; padding: 0 16px; color: #1d232a; background: #f6f8fa; }
  h1 { font-size: 20px; margin-bottom: 6px; }
  .sub { color: #57606a; font-size: 13px; margin-bottom: 16px; }
  .bar, .card { background: #fff; border: 1px solid #d0d7de; border-radius: 10px; padding: 14px; margin-bottom: 14px; }
  .row { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .pill { background: #eaeef2; border-radius: 999px; padding: 3px 10px; font-size: 12px; }
  .pill.err { background: #ffebe9; color: #cf222e; }
  .pill.ok { background: #dafbe1; color: #1a7f37; }
  button, select, input { font-size: 13px; padding: 6px 10px; border-radius: 6px; border: 1px solid #d0d7de; background: #fff; cursor: pointer; }
  button.primary { background: #0969da; color: #fff; border-color: #0969da; }
  button.good { background: #1a7f37; color: #fff; border-color: #1a7f37; }
  textarea { width: 100%; box-sizing: border-box; font-size: 14px; padding: 8px; border-radius: 6px; border: 1px solid #d0d7de; margin-top: 6px; }
  audio { width: 100%; height: 34px; margin: 8px 0; }
  .meta { font-size: 12px; color: #57606a; margin-bottom: 6px; }
  .mono { font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }
</style>
</head>
<body>
  <h1>LocalDictation 语音语料对照台</h1>
  <div class="sub">每条录音与 X-ASR 识别结果已存档。把光标点进下方「对照框」用 Mac 豆包输入法输入/口述正确文本，点击保存即可自动做平翘舌/前后鼻音/同音字分类并反哺离线热词。</div>
  <div class="bar">
    <div class="row">
      <select id="statusFilter">
        <option value="">全部记录</option>
        <option value="unreviewed">待复核</option>
        <option value="errors">仅识别有误 (已纠正/豆包差异)</option>
        <option value="matched">完全一致 (回归基线)</option>
      </select>
      <input id="apiKey" type="password" placeholder="可选 API Key">
      <button onclick="loadAll()">刷新</button>
      <a href="/v1/utterances?limit=200" target="_blank"><button type="button">导出 JSON</button></a>
    </div>
    <p><a href="/lexicon-transfer">下载个人词库到手机</a></p>
    <div id="stats" class="row" style="margin-top:10px"></div>
  </div>
  <div id="list"></div>
<script>
const keyEl = document.getElementById('apiKey');
localStorage.removeItem('ld_api_key');
keyEl.addEventListener('change', loadAll);
const baselineById = new Map();
const audioObjects = new Set();
function headers() {
  const h = {'Content-Type': 'application/json'};
  const k = keyEl.value.trim();
  if (k) h['Authorization'] = 'Bearer ' + k;
  return h;
}
function esc(s) {
  return String(s || '').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
}
async function loadAll() {
  const st = document.getElementById('statusFilter').value;
  const [statsResp, listResp] = await Promise.all([
    fetch('/v1/utterances/stats', {headers: headers()}),
    fetch('/v1/utterances?limit=50' + (st ? '&status=' + encodeURIComponent(st) : ''), {headers: headers()})
  ]);
  const sEl = document.getElementById('stats');
  if (!statsResp.ok || !listResp.ok) {
    sEl.textContent = '无法读取语料，请核对访问密钥';
    document.getElementById('list').replaceChildren();
    return;
  }
  const stats = await statsResp.json();
  const listData = await listResp.json();
  sEl.innerHTML = `<span class="pill">总数 ${stats.total || 0}</span>` +
    `<span class="pill">音频占用 ${stats.audio_mb || 0} MB</span>` +
    Object.entries(stats.by_status || {}).map(([k, v]) => `<span class="pill">${esc(k)}: ${v}</span>`).join('') +
    (stats.by_error_category || []).map(c => `<span class="pill err">${esc(c.label)}: ${c.count}</span>`).join('');

  const channels = stats.pronunciation_channels || [];
  if (channels.length) {
    sEl.innerHTML += '<details><summary>近音差异（本地识别 → 参考文本）</summary>' +
      channels.map(c => `<span class="pill">${esc(c.label)} ${esc(c.recognized)} → ${esc(c.reference)} · ${c.count}</span>`).join('') +
      '</details>';
  }

  const el = document.getElementById('list');
  for (const url of audioObjects) URL.revokeObjectURL(url);
  audioObjects.clear();
  baselineById.clear();
  el.innerHTML = (listData.utterances || []).map(u => {
    baselineById.set(u.id, u.final_text || u.raw_text);
    const t = new Date(Math.floor(u.created_at / 1e6)).toLocaleString();
    const ref = u.revised_text || u.teacher_text || u.final_text;
    const cat = u.error_category ? `<span class="pill ${u.error_category === 'matched' ? 'ok' : 'err'}">${esc(u.error_category_label || u.error_category)}</span>` : `<span class="pill">${esc(u.status)}</span>`;
    return `<div class="card">
      <div class="meta">${esc(t)} · ${esc(u.app_id || 'unknown')} · ${u.audio_ms}ms / decode ${u.decode_ms}ms · ${cat}</div>
      <div><b>X-ASR 输出：</b>${esc(u.final_text || u.raw_text)}</div>
      ${u.raw_text && u.raw_text !== u.final_text ? `<div class="meta">原始模型输出：${esc(u.raw_text)}</div>` : ''}
      ${u.wrong_span ? `<div class="meta err">差异：${esc(u.wrong_span)} → ${esc(u.right_span)} (CER ${(u.cer * 100).toFixed(1)}%)</div>` : ''}
      ${u.has_audio ? `<button onclick="playAudio('${u.id}')" id="play-${u.id}">播放录音</button><audio controls hidden id="audio-${u.id}"></audio>` : '<div class="meta">无音频文件</div>'}
      <textarea id="txt-${u.id}" rows="2" placeholder="光标点这里用豆包输入法输入或粘贴正确文本">${esc(ref)}</textarea>
      <div class="row" style="margin-top:8px">
        <button class="primary" onclick="saveLabel('${u.id}', 'doubao-mac', true)">保存豆包/人工对照并学习词库</button>
        <button onclick="saveLabel('${u.id}', 'doubao-mac', false)">仅记录对照与错因</button>
        <button class="good" onclick="markMatched('${u.id}')">标为完全正确</button>
      </div>
    </div>`;
  }).join('') || '<div class="card">暂无语音记录，先对着手机或本地服务说几句话。</div>';
}
async function saveLabel(id, src, autoLearn) {
  const val = document.getElementById('txt-' + id).value.trim();
  if (!val) return;
  await fetch(`/v1/utterances/${id}/label`, {
    method: 'POST', headers: headers(),
    body: JSON.stringify({teacher_text: val, teacher_source: src, auto_learn: autoLearn})
  });
  await loadAll();
}
async function playAudio(id) {
  const button = document.getElementById('play-' + id);
  const player = document.getElementById('audio-' + id);
  const response = await fetch(`/v1/utterances/${id}/audio`, {headers: headers(), cache: 'no-store'});
  if (!response.ok) {
    button.textContent = '无法读取录音，请核对访问密钥';
    return;
  }
  const blob = await response.blob();
  if (!player.isConnected) return;
  player.src = URL.createObjectURL(blob);
  audioObjects.add(player.src);
  button.hidden = true;
  player.hidden = false;
  await player.play().catch(() => {});
}
async function markMatched(id) {
  const text = baselineById.get(id);
  await fetch(`/v1/utterances/${id}/label`, {
    method: 'POST', headers: headers(),
    body: JSON.stringify({teacher_text: text, teacher_source: 'human-ok', auto_learn: false})
  });
  await loadAll();
}
document.getElementById('statusFilter').addEventListener('change', loadAll);
loadAll();
</script>
</body>
</html>"""
