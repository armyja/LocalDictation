"""Phoneme/pinyin fuzzy retrieval and built-in English-Chinese term index (Issue #2)."""

from dataclasses import dataclass
import re
from unicodedata import normalize


_HAN = re.compile(r"[\u3400-\u9fff]+")
_NON_ALNUM = re.compile(r"[^a-z0-9]+")

# Built-in high-frequency tech/product terms and their common Chinese ASR homophones / transliterations.
BUILTIN_GLOSSARY: dict[str, tuple[str, ...]] = {
    "Redis": ("rui di si", "rui di shi", "lei di si"),
    "IDEA": ("ai di er", "ai di ya", "yi di ya", "i d e a"),
    "OpenCode": ("ou pen kou de", "ou ben kou de", "ou peng kou de", "open code"),
    "Claude Code": ("ke lao de kou de", "ke lao de kao de", "ke luo de kou de", "claude code"),
    "Claude": ("ke lao de", "ke luo de", "ke lao di"),
    "Gemini": ("jie mi ni", "ji mi ni", "jie mi nai", "zhe mi ni", "gemini"),
    "GitHub": ("ji te ha bu", "gi te ha bu", "git hub"),
    "Docker": ("dao ke", "duo ke", "du ke"),
    "Kubernetes": ("ku bo nei ti si", "k8s"),
    "Python": ("pai sen", "pai song"),
    "TypeScript": ("tai pu si ke rui pu te",),
    "Tailscale": ("tai er si ke er", "tei er si ke er"),
    "SQLite": ("s q lite", "si kuai lai te"),
    "Linux": ("li na ke si", "li niu ke si"),
    "Android": ("an zhuo", "an de luo yi"),
    "Windows": ("wen dao si",),
    "macOS": ("mai ke o s",),
    "Nginx": ("nai jin ke si", "en jin ke si"),
    "CyIME": ("c y i m e",),
    "LocalDictation": ("local dictation",),
}

# Approximate English-syllable to pinyin-like tokens so arbitrary English terms can match Chinese phonetic runs.
_EN_SYLLABLE_REPLACEMENTS: tuple[tuple[str, str], ...] = (
    ("tion", "shen"),
    ("sion", "shen"),
    ("ch", "q"),
    ("sh", "sh"),
    ("th", "s"),
    ("ph", "f"),
    ("qu", "ku"),
    ("oo", "u"),
    ("ee", "i"),
    ("ea", "i"),
    ("ai", "ai"),
    ("ay", "ei"),
    ("ou", "ou"),
    ("ow", "ao"),
    ("au", "ao"),
    ("c", "k"),
)


@dataclass(frozen=True)
class PhoneticMatch:
    wrong_span: str
    replacement: str
    score: float
    reason: str


def han_pinyin(text: str) -> tuple[str, ...]:
    from pypinyin import Style, lazy_pinyin

    cleaned = normalize("NFKC", text).casefold().strip()
    if not cleaned:
        return ()
    tokens: list[str] = []
    for part in cleaned.split():
        tokens.extend(tok for tok in lazy_pinyin(part, style=Style.NORMAL) if tok)
    return tuple(tokens)


def _pinyin_similarity(a: tuple[str, ...], b: tuple[str, ...]) -> float:
    if not a or not b:
        return 0.0
    if a == b:
        return 1.0
    if len(a) != len(b):
        # Allow minor syllable split differences by comparing joined strings.
        sa, sb = "".join(a), "".join(b)
        dist = _edit_distance(sa, sb)
        return max(0.0, 1.0 - dist / max(len(sa), len(sb)))
    exact = sum(1 for x, y in zip(a, b) if x == y)
    char_scores = [
        1.0 if x == y else max(0.0, 1.0 - _edit_distance(x, y) / max(len(x), len(y)))
        for x, y in zip(a, b)
    ]
    return 0.4 * (exact / len(a)) + 0.6 * (sum(char_scores) / len(a))


def _edit_distance(a: str, b: str) -> int:
    if a == b:
        return 0
    if len(a) < len(b):
        a, b = b, a
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        curr = [i]
        for j, cb in enumerate(b, 1):
            cost = 0 if ca == cb else 1
            curr.append(min(prev[j] + 1, curr[j - 1] + 1, prev[j - 1] + cost))
        prev = curr
    return prev[-1]


def _english_phonetic_keys(term: str) -> tuple[tuple[str, ...], ...]:
    keys: list[tuple[str, ...]] = []
    if term in BUILTIN_GLOSSARY:
        for reading in BUILTIN_GLOSSARY[term]:
            keys.append(tuple(reading.split()))
    lowered = _NON_ALNUM.sub(" ", normalize("NFKC", term).casefold()).strip()
    if lowered:
        words = lowered.split()
        keys.append(tuple(words))
        if all(len(w) <= 10 for w in words):
            approx_words = []
            for w in words:
                out = w
                for src, dst in _EN_SYLLABLE_REPLACEMENTS:
                    out = out.replace(src, dst)
                approx_words.append(out)
            keys.append(tuple(approx_words))
    return tuple(dict.fromkeys(keys))


class PhoneticIndex:
    """In-memory pinyin/phonetic fuzzy index over personal terms and built-in glossary."""

    def __init__(self, extra_terms: tuple[str, ...] = (), learned: dict[str, str] | None = None):
        self._entries: dict[str, list[tuple[str, ...]]] = {}
        self._learned = dict(learned or {})
        for term in BUILTIN_GLOSSARY:
            self.add_term(term)
        for wrong, right in self._learned.items():
            self.add_term(right, alias_reading=han_pinyin(wrong))
        for term in extra_terms:
            self.add_term(term)

    def add_term(self, term: str, *, alias_reading: tuple[str, ...] | None = None) -> None:
        term = term.strip()
        if len(term) < 2:
            return
        readings = self._entries.setdefault(term, [])
        if alias_reading and alias_reading not in readings:
            readings.append(alias_reading)
        if _HAN.fullmatch(term):
            py = han_pinyin(term)
            if py and py not in readings:
                readings.append(py)
        else:
            for key in _english_phonetic_keys(term):
                if key and key not in readings:
                    readings.append(key)

    def suggest_for_word(self, wrong: str, *, min_score: float = 0.72, limit: int = 5) -> list[PhoneticMatch]:
        wrong = wrong.strip()
        if not wrong:
            return []
        query = han_pinyin(wrong)
        matches: list[PhoneticMatch] = []
        for term, readings in self._entries.items():
            if term == wrong:
                continue
            best = 0.0
            for reading in readings:
                score = _pinyin_similarity(query, reading)
                if score > best:
                    best = score
            if best >= min_score:
                matches.append(PhoneticMatch(wrong_span=wrong, replacement=term, score=best, reason="phonetic"))
        matches.sort(key=lambda m: (-m.score, len(m.replacement), m.replacement))
        return matches[:limit]

    def scan_sentence(
        self,
        sentence: str,
        *,
        candidate_terms: tuple[str, ...] = (),
        min_score: float = 0.78,
        limit: int = 5,
    ) -> list[PhoneticMatch]:
        """Find spans inside a sentence that phonetically match known or candidate terms."""
        local_index = self
        if candidate_terms:
            local_index = PhoneticIndex(extra_terms=candidate_terms, learned=self._learned)
            for term, readings in self._entries.items():
                for reading in readings:
                    local_index.add_term(term, alias_reading=reading)

        matches: list[PhoneticMatch] = []
        seen: set[tuple[str, str]] = set()
        # Scan Han runs of length 2..6 and ASCII spaced/unspaced runs.
        for run_match in re.finditer(r"[\u3400-\u9fff]{2,24}|[A-Za-z][A-Za-z0-9 ]{1,24}", sentence):
            run = run_match.group(0).strip()
            if _HAN.fullmatch(run):
                max_n = min(6, len(run))
                for n in range(max_n, 1, -1):
                    for i in range(0, len(run) - n + 1):
                        span = run[i : i + n]
                        span_py = han_pinyin(span)
                        for term, readings in local_index._entries.items():
                            if term == span:
                                continue
                            # For Chinese-to-Chinese replacement, require matching character length.
                            if _HAN.fullmatch(term) and len(term) != len(span):
                                continue
                            for reading in readings:
                                score = _pinyin_similarity(span_py, reading)
                                if score >= min_score and (span, term) not in seen:
                                    seen.add((span, term))
                                    matches.append(
                                        PhoneticMatch(
                                            wrong_span=span,
                                            replacement=term,
                                            score=score,
                                            reason="phonetic",
                                        )
                                    )
            else:
                for hit in local_index.suggest_for_word(run, min_score=min_score, limit=3):
                    if (hit.wrong_span, hit.replacement) not in seen:
                        seen.add((hit.wrong_span, hit.replacement))
                        matches.append(hit)

        matches.sort(key=lambda m: (-m.score, -len(m.wrong_span), m.replacement))
        return matches[:limit]
