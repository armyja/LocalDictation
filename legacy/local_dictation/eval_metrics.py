"""Shared code-switching MER, utterance subseting, and paced streaming replay helpers."""

from __future__ import annotations

from dataclasses import dataclass
import re
import sys
from time import perf_counter, sleep
from typing import Iterable, Sequence
from unicodedata import category, normalize

from .core import Dictation, SAMPLE_RATE

_CJK_CHAR = re.compile(r"[\u3400-\u9fff]")
_LATIN_CHAR = re.compile(r"[A-Za-z]")
_MIXED_TOKEN = re.compile(r"[\u3400-\u9fff]|[a-z0-9]+(?:'[a-z0-9]+)*")
_BRACKET_TAG = re.compile(r"\[[^\]]+\]|<[^>]+>")


@dataclass(frozen=True)
class EditCounts:
    subs: int
    dels: int
    ins: int
    ref_len: int

    @property
    def edits(self) -> int:
        return self.subs + self.dels + self.ins

    @property
    def mer(self) -> float:
        return self.edits / max(1, self.ref_len)


@dataclass(frozen=True)
class PacedTranscript:
    text: str
    audio_seconds: float
    decode_ms: float
    first_partial_audio_ms: float | None
    first_partial_wall_ms: float | None
    final_after_release_ms: float
    total_wall_ms: float


def process_max_rss_mb() -> float | None:
    """Return peak resident memory, using the Win32 peak working set on Windows."""
    try:
        import resource
    except ImportError:
        if sys.platform == "win32":
            return _windows_peak_working_set_mb()
        return None
    peak = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    divisor = 1024 * 1024 if sys.platform == "darwin" else 1024
    return round(peak / divisor, 1)


def _windows_peak_working_set_mb() -> float | None:
    """Read PROCESS_MEMORY_COUNTERS_EX.PeakWorkingSetSize for this process."""
    try:
        import ctypes
        from ctypes import wintypes

        class ProcessMemoryCountersEx(ctypes.Structure):
            _fields_ = [
                ("cb", wintypes.DWORD),
                ("PageFaultCount", wintypes.DWORD),
                ("PeakWorkingSetSize", ctypes.c_size_t),
                ("WorkingSetSize", ctypes.c_size_t),
                ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                ("PagefileUsage", ctypes.c_size_t),
                ("PeakPagefileUsage", ctypes.c_size_t),
                ("PrivateUsage", ctypes.c_size_t),
            ]

        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        psapi = ctypes.WinDLL("psapi", use_last_error=True)
        kernel32.GetCurrentProcess.restype = wintypes.HANDLE
        psapi.GetProcessMemoryInfo.argtypes = [
            wintypes.HANDLE,
            ctypes.POINTER(ProcessMemoryCountersEx),
            wintypes.DWORD,
        ]
        psapi.GetProcessMemoryInfo.restype = wintypes.BOOL
        counters = ProcessMemoryCountersEx()
        counters.cb = ctypes.sizeof(counters)
        if not psapi.GetProcessMemoryInfo(
            kernel32.GetCurrentProcess(), ctypes.byref(counters), counters.cb
        ):
            return None
        return round(counters.PeakWorkingSetSize / (1024 * 1024), 1)
    except (AttributeError, OSError, TypeError, ValueError):
        return None


def normalize_for_mer(
    text: str,
    *,
    t2s_map: dict[str, str] | None = None,
    strip_tags: bool = True,
) -> str:
    """Normalize NFKC, strip annotation tags/punctuation, preserve intra-word apostrophes, and casefold."""
    raw = text or ""
    if strip_tags:
        raw = _BRACKET_TAG.sub(" ", raw)
    s = normalize("NFKC", raw)
    if t2s_map:
        s = "".join(t2s_map.get(ch, ch) for ch in s)
    out: list[str] = []
    n = len(s)
    for idx, ch in enumerate(s):
        if ch in {"'", "’"}:
            prev_latin = idx > 0 and s[idx - 1].isascii() and s[idx - 1].isalpha()
            next_latin = idx + 1 < n and s[idx + 1].isascii() and s[idx + 1].isalpha()
            if prev_latin and next_latin:
                out.append("'")
            else:
                out.append(" ")
            continue
        cat = category(ch)
        if cat[0] in {"P", "S", "C", "Z"}:
            out.append(" ")
        else:
            out.append(ch)
    return "".join(out).casefold().strip()


def tokenize_mixed(text: str, *, t2s_map: dict[str, str] | None = None) -> list[str]:
    """Tokenize Mandarin–English code-switching text: CJK char-level, English/digits word-level."""
    cleaned = normalize_for_mer(text, t2s_map=t2s_map)
    if not cleaned:
        return []
    return _MIXED_TOKEN.findall(cleaned)


def classify_code_switch(text: str) -> str:
    """Classify utterance reference into 'mixed', 'zh', 'en', or 'other'."""
    has_zh = bool(_CJK_CHAR.search(text or ""))
    has_en = bool(_LATIN_CHAR.search(text or ""))
    if has_zh and has_en:
        return "mixed"
    if has_zh:
        return "zh"
    if has_en:
        return "en"
    return "other"


def edit_ops(ref_tokens: Sequence[str], hyp_tokens: Sequence[str]) -> EditCounts:
    """Compute minimum Levenshtein edit counts (subs, dels, ins) from ref to hyp."""
    n = len(ref_tokens)
    m = len(hyp_tokens)
    # dp cell = (total_edits, subs, dels, ins)
    prev = [(j, 0, 0, j) for j in range(m + 1)]
    for i in range(1, n + 1):
        rc = ref_tokens[i - 1]
        curr = [(i, 0, i, 0)]
        for j in range(1, m + 1):
            hc = hyp_tokens[j - 1]
            # Substitution / match
            sub_cost = 0 if rc == hc else 1
            c_sub = (
                prev[j - 1][0] + sub_cost,
                prev[j - 1][1] + sub_cost,
                prev[j - 1][2],
                prev[j - 1][3],
            )
            # Deletion from ref
            c_del = (prev[j][0] + 1, prev[j][1], prev[j][2] + 1, prev[j][3])
            # Insertion into hyp
            c_ins = (curr[j - 1][0] + 1, curr[j - 1][1], curr[j - 1][2], curr[j - 1][3] + 1)
            best = c_sub
            if c_del[0] < best[0]:
                best = c_del
            if c_ins[0] < best[0]:
                best = c_ins
            curr.append(best)
        prev = curr
    _, subs, dels, ins = prev[m]
    return EditCounts(subs=subs, dels=dels, ins=ins, ref_len=n)


def score_mer(
    ref_text: str,
    hyp_text: str,
    *,
    t2s_map: dict[str, str] | None = None,
) -> EditCounts:
    """Compute Mixed Error Rate edit counts between reference and hypothesis strings."""
    return edit_ops(
        tokenize_mixed(ref_text, t2s_map=t2s_map),
        tokenize_mixed(hyp_text, t2s_map=t2s_map),
    )


def aggregate_mer(records: Iterable[dict]) -> dict:
    """Aggregate corpus micro-MER and subset breakdown ('all', 'mixed', 'zh', 'en')."""
    buckets: dict[str, dict[str, int | float]] = {}

    def _ensure(name: str) -> dict[str, int | float]:
        return buckets.setdefault(
            name,
            {"count": 0, "ref_tokens": 0, "edits": 0, "subs": 0, "dels": 0, "ins": 0, "mer_sum": 0.0},
        )

    for rec in records:
        subset = str(rec.get("subset") or classify_code_switch(str(rec.get("ref", ""))))
        subs = int(rec["subs"])
        dels = int(rec["dels"])
        ins = int(rec["ins"])
        ref_len = int(rec["ref_len"])
        edits = subs + dels + ins
        utt_mer = edits / max(1, ref_len)
        for key in ("all", subset):
            b = _ensure(key)
            b["count"] += 1
            b["ref_tokens"] += ref_len
            b["edits"] += edits
            b["subs"] += subs
            b["dels"] += dels
            b["ins"] += ins
            b["mer_sum"] += utt_mer

    summary: dict[str, dict] = {}
    for key, b in buckets.items():
        ref_tokens = max(1, int(b["ref_tokens"]))
        count = max(1, int(b["count"]))
        summary[key] = {
            "utterances": int(b["count"]),
            "ref_tokens": int(b["ref_tokens"]),
            "edits": int(b["edits"]),
            "subs": int(b["subs"]),
            "dels": int(b["dels"]),
            "ins": int(b["ins"]),
            "mer": round(int(b["edits"]) / ref_tokens, 4),
            "sub_rate": round(int(b["subs"]) / ref_tokens, 4),
            "del_rate": round(int(b["dels"]) / ref_tokens, 4),
            "ins_rate": round(int(b["ins"]) / ref_tokens, 4),
            "mean_utt_mer": round(float(b["mer_sum"]) / count, 4),
        }
    return summary


def transcribe_paced(
    provider,
    pcm: bytes,
    *,
    hotwords: tuple[str, ...] = (),
    language: str = "zh",
    chunk_bytes: int = 1280,
    pacing: float = 1.0,
) -> PacedTranscript:
    """Replay PCM16LE 16kHz audio in paced chunks to measure real streaming partial/final latencies."""
    if len(pcm) % 2:
        raise ValueError("PCM16LE requires whole samples.")
    duration = len(pcm) / (SAMPLE_RATE * 2)
    session = provider.open_session(hotwords=hotwords, language=language)
    dictation = Dictation(session)
    stream_start = perf_counter()
    first_partial_audio_ms: float | None = None
    first_partial_wall_ms: float | None = None
    decode_time = 0.0

    for offset in range(0, len(pcm), chunk_bytes):
        chunk = pcm[offset : offset + chunk_bytes]
        if pacing > 0:
            target_audio_t = (offset + len(chunk)) / (SAMPLE_RATE * 2) / pacing
            now = perf_counter() - stream_start
            if target_audio_t > now:
                sleep(target_audio_t - now)
        t_chunk = perf_counter()
        update = dictation.feed(chunk)
        decode_time += perf_counter() - t_chunk
        if update and update.text and first_partial_wall_ms is None:
            first_partial_wall_ms = (perf_counter() - stream_start) * 1000
            first_partial_audio_ms = min(duration, (offset + len(chunk)) / (SAMPLE_RATE * 2)) * 1000

    release_t0 = perf_counter()
    final = dictation.finish()
    final_after_release_ms = (perf_counter() - release_t0) * 1000
    decode_time += final_after_release_ms / 1000.0
    total_wall_ms = (perf_counter() - stream_start) * 1000

    return PacedTranscript(
        text=final.text,
        audio_seconds=duration,
        decode_ms=round(decode_time * 1000, 2),
        first_partial_audio_ms=round(first_partial_audio_ms, 2) if first_partial_audio_ms is not None else None,
        first_partial_wall_ms=round(first_partial_wall_ms, 2) if first_partial_wall_ms is not None else None,
        final_after_release_ms=round(final_after_release_ms, 2),
        total_wall_ms=round(total_wall_ms, 2),
    )
