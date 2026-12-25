"""Recognize a possible ASR correction inside one verified recent dictation."""

from difflib import SequenceMatcher
from os.path import commonprefix
import re

from .lexicon import pronunciation


_HAN = re.compile(r"[\u3400-\u9fff]+")
_MEANING_WORDS = re.compile(r"[0-9零〇一二三四五六七八九十百千万亿两幺不没未无]")
_PARTICLE_EDGE = frozenset("的得地着了过吗呢吧啊呀哦嗯嘛")
_FUNCTION_CHARS = _PARTICLE_EDGE | frozenset(
    "我你他它她这那在再也都是有和与及或把被将从向为就才又却之其此每各该谁啥怎哪么还并即若虽但而因故且既"
)
_BOUNDARY_HAN = _FUNCTION_CHARS | frozenset(
    "说打去来有没不很也都要会能想看听做给用未无写请跟个份条种件次位真"
)
_TITLE_SUFFIXES = frozenset({"老师", "先生", "女士", "教授", "医生"})
_COMMON_WORD_FREQ = 100
_JIEBA_MODULE = None
_JIEBA_CHECKED = False
_LATIN_TERM = re.compile(r"[A-Za-z][A-Za-z0-9.+-]{1,23}")
_PUNCT_SPACE = re.compile(r"[\s\.,!?;:\"'`~\-—_()（）【】\[\]{}<>《》、。，！？；：“”‘’]+")
_TRANSCRIPT_ALIASES = {"瑞迪斯": "redis", "瑞迪思": "redis"}


def correction_candidate(original, revised, known_pronunciations):
    if original == revised or not revised or max(len(original), len(revised)) > 512:
        return None
    prefix = len(commonprefix((original, revised)))
    tail = len(commonprefix((original[prefix:][::-1], revised[prefix:][::-1])))
    wrong = original[prefix:len(original) - tail].strip()
    right = revised[prefix:len(revised) - tail].strip()
    if not wrong or not right or max(len(wrong), len(right)) > 24 or not _HAN.fullmatch(wrong):
        return None
    if _MEANING_WORDS.search(wrong + right):
        return None
    reading = pronunciation(wrong)
    if _HAN.fullmatch(right) and reading == pronunciation(right):
        return wrong, right
    if _LATIN_TERM.fullmatch(right) and (
        _TRANSCRIPT_ALIASES.get(wrong) == right.casefold() or
        any(term.casefold() == right.casefold() for term in known_pronunciations.get(reading, ()))
    ):
        return wrong, right
    return None


def _pinyin_similarity(wrong: str, right: str) -> float:
    p1 = "".join(pronunciation(wrong))
    p2 = "".join(pronunciation(right))
    if not p1 or not p2:
        return 0.0
    return SequenceMatcher(None, p1, p2).ratio()


def _min_syllable_similarity(wrong: str, right: str) -> float:
    s1 = pronunciation(wrong)
    s2 = pronunciation(right)
    if not s1 or len(s1) != len(s2):
        return 0.0
    return min(SequenceMatcher(None, a, b).ratio() for a, b in zip(s1, s2))


def _merged_teacher_diffs(baseline: str, teacher: str) -> tuple[str, str, list[tuple[int, int, int, int]]]:
    if not baseline or not teacher or baseline == teacher:
        return "", "", []
    clean_a = _PUNCT_SPACE.sub("", baseline)
    clean_b = _PUNCT_SPACE.sub("", teacher)
    if not clean_a or not clean_b or clean_a == clean_b:
        return "", "", []
    matcher = SequenceMatcher(None, clean_a, clean_b)
    opcodes = [op for op in matcher.get_opcodes() if op[0] != "equal"]
    if not opcodes:
        return "", "", []
    merged: list[list[int]] = []
    for _, i1, i2, j1, j2 in opcodes:
        if merged and i1 - merged[-1][1] <= 2 and j1 - merged[-1][3] <= 2:
            merged[-1][1] = i2
            merged[-1][3] = j2
        else:
            merged.append([i1, i2, j1, j2])
    return clean_a, clean_b, [(a, b, c, d) for a, b, c, d in merged]


def _is_content_han(ch: str) -> bool:
    return bool(_HAN.fullmatch(ch)) and ch not in _FUNCTION_CHARS and not _MEANING_WORDS.search(ch)


def _expand_context_phrase(
    clean_a: str,
    clean_b: str,
    i1: int,
    i2: int,
    j1: int,
    j2: int,
) -> tuple[str, str]:
    """Expand a 2-char diff with up to 2 adjacent matching content Han chars to avoid ambiguity."""
    left = 0
    while (
        left < 2
        and i1 - left - 1 >= 0
        and j1 - left - 1 >= 0
        and clean_a[i1 - left - 1] == clean_b[j1 - left - 1]
        and _is_content_han(clean_a[i1 - left - 1])
    ):
        left += 1
    right = 0
    while (
        right < 2
        and i2 + right < len(clean_a)
        and j2 + right < len(clean_b)
        and clean_a[i2 + right] == clean_b[j2 + right]
        and _is_content_han(clean_a[i2 + right])
    ):
        right += 1
    # Prefer a full 2-char suffix or 2-char prefix (4 chars total) over taking 1 char on each side.
    if right >= 2:
        use_left, use_right = 0, 2
    elif left >= 2:
        use_left, use_right = 2, 0
    elif right >= 1:
        use_left, use_right = 0, right
    else:
        use_left, use_right = left, 0
    return clean_a[i1 - use_left:i2 + use_right], clean_b[j1 - use_left:j2 + use_right]


def extract_teacher_hotwords(
    baseline: str,
    teacher: str,
    *,
    protected_terms: set[str] | frozenset[str] = (),
) -> list[tuple[str, str]]:
    """Extract safe hotword candidates (English terms and near-homophone Chinese words) from a teacher diff."""
    clean_a, clean_b, merged = _merged_teacher_diffs(baseline, teacher)
    if not merged:
        return []

    results: list[tuple[str, str]] = []
    seen_terms: set[str] = set()
    protected = {t for t in protected_terms if t}
    for i1, i2, j1, j2 in merged:
        wrong = clean_a[i1:i2]
        right = clean_b[j1:j2]
        if not wrong or not right or len(right) > 24 or len(wrong) > 24:
            continue
        if any(term in wrong for term in protected):
            continue
        if wrong.casefold() == right.casefold():
            continue
        if _LATIN_TERM.fullmatch(right):
            if (j1 > 0 and clean_b[j1 - 1].isascii() and clean_b[j1 - 1].isalpha()) or (
                j2 < len(clean_b) and clean_b[j2].isascii() and clean_b[j2].isalpha()
            ):
                continue
            key = right.casefold()
            if key not in seen_terms:
                seen_terms.add(key)
                results.append((wrong, right))
            continue
        if _HAN.fullmatch(right) and _HAN.fullmatch(wrong):
            if not (2 <= len(right) <= 8) or abs(len(wrong) - len(right)) > 1:
                continue
            if right[0] in _PARTICLE_EDGE or right[-1] in _PARTICLE_EDGE:
                continue
            if _MEANING_WORDS.search(wrong + right):
                continue
            if _pinyin_similarity(wrong, right) >= 0.68:
                if right not in seen_terms:
                    seen_terms.add(right)
                    results.append((wrong, right))
    return results


def extract_teacher_safe_corrections(
    baseline: str,
    teacher: str,
    *,
    protected_terms: set[str] | frozenset[str] = (),
) -> list[tuple[str, str]]:
    """Extract near-sound phrases with a shared context anchor for repeated observation."""
    clean_a, clean_b, merged = _merged_teacher_diffs(baseline, teacher)
    if not merged:
        return []

    results: list[tuple[str, str]] = []
    seen: set[str] = set()
    protected = {t for t in protected_terms if t}
    for i1, i2, j1, j2 in merged:
        wrong = clean_a[i1:i2]
        right = clean_b[j1:j2]
        if not wrong or not right or wrong == right or len(wrong) != len(right):
            continue
        if not (2 <= len(wrong) <= 6) or not _HAN.fullmatch(wrong) or not _HAN.fullmatch(right):
            continue
        if any(term in wrong for term in protected):
            continue
        if _MEANING_WORDS.search(wrong + right):
            continue
        if wrong[0] in _FUNCTION_CHARS or wrong[-1] in _FUNCTION_CHARS:
            continue
        if right[0] in _FUNCTION_CHARS or right[-1] in _FUNCTION_CHARS:
            continue

        cand_wrong, cand_right = _expand_context_phrase(clean_a, clean_b, i1, i2, j1, j2)
        if not len(wrong) < len(cand_wrong) <= 8:
            continue
        if cand_wrong not in baseline or cand_right not in teacher:
            continue
        if any(term in cand_wrong for term in protected):
            continue
        # Score only the changed syllables, excluding the shared context.
        if _min_syllable_similarity(wrong, right) < 2 / 3:
            continue
        if cand_wrong not in seen:
            seen.add(cand_wrong)
            results.append((cand_wrong, cand_right))
    return results


def _get_jieba():
    """Lazy-load optional jieba tokenizer once without slowing CLI startup."""
    global _JIEBA_MODULE, _JIEBA_CHECKED
    if not _JIEBA_CHECKED:
        _JIEBA_CHECKED = True
        try:
            import jieba

            jieba.initialize()
            _JIEBA_MODULE = jieba
        except ImportError:
            _JIEBA_MODULE = None
    return _JIEBA_MODULE


def _can_merge_neighbor(jb, tok: str, cur_len: int, *, side: str) -> bool:
    """Exclude common independent words while merging OOV/name fragments."""
    if not tok or not _HAN.fullmatch(tok):
        return False
    if len(tok) == 1:
        return tok not in _BOUNDARY_HAN
    if side == "right" and tok in _TITLE_SUFFIXES and cur_len <= 4:
        return True
    freq = jb.dt.FREQ.get(tok)
    if freq is not None and freq >= _COMMON_WORD_FREQ:
        return False
    if len(tok) >= 3 and cur_len >= 3:
        return False
    if tok[0] in _BOUNDARY_HAN or tok[-1] in _BOUNDARY_HAN:
        return False
    return True


def _expand_span_in_sentence(clean_v: str, start: int, end: int, replacement: str, *, max_len: int = 8) -> tuple[str, str]:
    """Narrow edit scope by excluding clear segmented words while keeping OOV/name fragments."""
    jb = _get_jieba()
    if jb is not None:
        tokens = list(jb.tokenize(clean_v, HMM=True))
        hit_indices = [idx for idx, (_, s, e) in enumerate(tokens) if s < end and e > start]
        if hit_indices:
            tok_l = hit_indices[0]
            tok_r = hit_indices[-1]
            left, right = tokens[tok_l][1], tokens[tok_r][2]
            while left < start and clean_v[left] in _BOUNDARY_HAN:
                left += 1
            while right > end and clean_v[right - 1] in _BOUNDARY_HAN:
                right -= 1
            if all(_HAN.fullmatch(tokens[i][0]) for i in range(tok_l, tok_r + 1)):
                while tok_l > 0:
                    prev_tok, prev_s, _ = tokens[tok_l - 1]
                    if (right - prev_s) > max_len or not _can_merge_neighbor(jb, prev_tok, right - left, side="left"):
                        break
                    tok_l -= 1
                    left = prev_s
                while tok_r + 1 < len(tokens):
                    next_tok, _, next_e = tokens[tok_r + 1]
                    if (next_e - left) > max_len or not _can_merge_neighbor(jb, next_tok, right - left, side="right"):
                        break
                    tok_r += 1
                    right = next_e
                return clean_v[left:right], clean_v[left:start] + replacement + clean_v[end:right]

    left = start
    while left > 0 and (end - left + 1) <= max_len:
        ch = clean_v[left - 1]
        if not _HAN.fullmatch(ch) or ch in _BOUNDARY_HAN:
            break
        left -= 1
    right = end
    while right < len(clean_v) and (right - left + 1) <= max_len:
        ch = clean_v[right]
        if not _HAN.fullmatch(ch) or ch in _BOUNDARY_HAN:
            break
        right += 1
    return clean_v[left:right], clean_v[left:start] + replacement + clean_v[end:right]


def detect_reverted_rule(
    raw_text: str,
    final_text: str,
    edited_text: str,
    active_rules: dict[str, str],
) -> tuple[str, str] | None:
    """Return (wrong, right) if edited_text reverts an auto-applied rule on this utterance."""
    clean_raw = _PUNCT_SPACE.sub("", raw_text or "")
    clean_final = _PUNCT_SPACE.sub("", final_text or "")
    clean_edit = _PUNCT_SPACE.sub("", edited_text or "")
    if not clean_raw or not clean_final or not clean_edit or clean_raw == clean_final or not active_rules:
        return None

    fired = [
        (wrong, right)
        for wrong, right in active_rules.items()
        if wrong and right and wrong != right and wrong in clean_raw and right in clean_final and wrong not in clean_final
    ]
    if not fired:
        return None

    inferred = infer_commit_correction(clean_final, clean_edit)
    if inferred is not None:
        rev_wrong, rev_right = inferred
        for wrong, right in fired:
            if rev_wrong == right and rev_right == wrong:
                return wrong, right

    for wrong, right in fired:
        if wrong in clean_edit and right not in clean_edit:
            return wrong, right
        if len(clean_edit) == 1 and len(wrong) == len(right):
            diffs = [(a, b) for a, b in zip(wrong, right) if a != b]
            if len(diffs) == 1 and diffs[0][0] == clean_edit:
                return wrong, right
    return None


def is_safe_auto_promote_pair(wrong: str, right: str) -> bool:
    """Return True when a multi-utterance observed Han pair is safe to promote to auto-correction."""
    if not wrong or not right or wrong == right or len(wrong) != len(right):
        return False
    if not (3 <= len(wrong) <= 10) or not _HAN.fullmatch(wrong) or not _HAN.fullmatch(right):
        return False
    if wrong[0] in _FUNCTION_CHARS or wrong[-1] in _FUNCTION_CHARS:
        return False
    if right[0] in _FUNCTION_CHARS or right[-1] in _FUNCTION_CHARS:
        return False
    if any(_MEANING_WORDS.search(a + b) for a, b in zip(wrong, right) if a != b):
        return False
    return _min_syllable_similarity(wrong, right) >= 0.75


def infer_commit_correction(
    voice_text: str,
    committed_text: str,
    known_pronunciations: dict | None = None,
) -> tuple[str, str] | None:
    """Infer a safe phonetic correction when a short keyboard commit amends a recent voice utterance."""
    clean_v = _PUNCT_SPACE.sub("", voice_text or "")
    clean_c = _PUNCT_SPACE.sub("", committed_text or "")
    if not clean_v or not clean_c or len(clean_c) > 512:
        return None
    if clean_c in clean_v:
        return None

    # 1. Whole/edited field comparison (e.g. "干饭三剑客" -> "干饭三健客")
    if len(clean_c) >= 2:
        cand = correction_candidate(clean_v, clean_c, known_pronunciations or {})
        if cand is not None:
            wrong, right = cand
            if _HAN.fullmatch(wrong) and _HAN.fullmatch(right) and len(right) <= 4:
                prefix = len(commonprefix((clean_v, clean_c)))
                tail = len(commonprefix((clean_v[prefix:][::-1], clean_c[prefix:][::-1])))
                wrong_end = len(clean_v) - tail
                if wrong_end > prefix:
                    wrong, right = _expand_span_in_sentence(clean_v, prefix, wrong_end, right)
            if len(right) >= 2 and wrong != right:
                return wrong, right

    # 2. Sub-phrase or single-char re-typing (e.g. voice "干饭三剑客", committed "健" / "健客" / "三健客")
    if _HAN.fullmatch(clean_c) and 1 <= len(clean_c) <= 8:
        n = len(clean_c)
        if n == 1:
            if clean_c in _BOUNDARY_HAN or _MEANING_WORDS.search(clean_c):
                return None
        elif clean_c[0] in _FUNCTION_CHARS or clean_c[-1] in _FUNCTION_CHARS:
            return None
        min_sim = 0.80 if n == 1 else 0.75
        for i in range(len(clean_v) - n, -1, -1):
            span = clean_v[i : i + n]
            if span == clean_c or not _HAN.fullmatch(span):
                continue
            if n == 1 and span in _BOUNDARY_HAN:
                continue
            if n > 1 and (span[0] in _FUNCTION_CHARS or span[-1] in _FUNCTION_CHARS):
                continue
            if any(_MEANING_WORDS.search(a + b) for a, b in zip(span, clean_c) if a != b):
                continue
            if _min_syllable_similarity(span, clean_c) >= min_sim:
                wrong_p, right_p = _expand_span_in_sentence(clean_v, i, i + n, clean_c)
                if len(right_p) <= 10 and wrong_p != right_p and len(right_p) >= 2:
                    return wrong_p, right_p
                if n > 1:
                    return span, clean_c

    # 3. English term re-typing over a Han phonetic span (e.g. "用瑞迪斯" + "Redis")
    if _LATIN_TERM.fullmatch(clean_c):
        from .phonetic import PhoneticIndex

        probe = PhoneticIndex(extra_terms=(clean_c,))
        for n in range(min(6, len(clean_v)), 1, -1):
            for i in range(len(clean_v) - n, -1, -1):
                span = clean_v[i : i + n]
                if not _HAN.fullmatch(span):
                    continue
                if span[0] in _FUNCTION_CHARS or span[-1] in _FUNCTION_CHARS:
                    continue
                if probe.suggest_for_word(span, min_score=0.72, limit=1):
                    return span, clean_c
    return None


def touch_matched_hotwords(profile, text: str) -> int:
    """Refresh frequency and timestamp for learned hotwords present in text."""
    from . import lexicon

    if not text or not profile.learning_enabled or not profile.learned_hotwords:
        return 0
    folded = text.casefold()
    used_terms = [
        term
        for term in profile.learned_hotwords
        if len(term) >= 2 and (term in text or (term.isascii() and term.casefold() in folded))
    ]
    if not used_terms:
        return 0
    return lexicon.touch_used_hotwords(profile.lexicon_path, used_terms)


def learn_from_post_voice_edit(
    profile,
    *,
    raw_text: str,
    final_text: str,
    edited_text: str,
    utterance_id: str = "",
    app_id: str = "",
    source: str = "edit-watch",
    reload_profile=None,
) -> dict:
    """Undo a reverted auto-rule or record/promote a post-voice edit correction."""
    from . import lexicon
    from .phonetic import extract_context_tokens

    def _tokens_for(text_val: str, target_span: str) -> tuple[str, ...]:
        if not text_val or not target_span:
            return ()
        pos = text_val.find(target_span)
        if pos < 0:
            return ()
        return extract_context_tokens(text_val, pos, pos + len(target_span), window=3)

    reload_fn = reload_profile or profile._load_lexicon
    reverted = detect_reverted_rule(raw_text, final_text, edited_text, profile.learned)
    if reverted is not None:
        wrong, right = reverted
        if lexicon.forget(
            profile.lexicon_path,
            wrong,
            expected=right,
            app_id=app_id,
            source=source,
            event_type="undo",
            remove_alias=True,
            original_text=final_text,
            revised_text=edited_text,
        ):
            neg_tokens = _tokens_for(final_text, right)
            if neg_tokens:
                lexicon.record_context_evidence(
                    profile.lexicon_path, right, neg_tokens, polarity=-1, app_id=app_id
                )
            reload_fn()
            return {"undone": {"original": wrong, "replacement": right}, "learned": None, "promoted": None}

    reverted_alias = detect_reverted_rule(raw_text, final_text, edited_text, getattr(profile, "alias_candidates", {}))
    if reverted_alias is not None:
        _wrong, right = reverted_alias
        neg_tokens = _tokens_for(final_text, right)
        if neg_tokens:
            lexicon.record_context_evidence(
                profile.lexicon_path, right, neg_tokens, polarity=-1, app_id=app_id
            )
            reload_fn()
        return {"undone": None, "learned": None, "promoted": None}

    inferred = infer_commit_correction(final_text, edited_text, profile.pronunciations)
    if inferred is None:
        return {"undone": None, "learned": None, "promoted": None}

    wrong, right = inferred
    pos_tokens = _tokens_for(edited_text, right)
    if pos_tokens:
        lexicon.record_context_evidence(
            profile.lexicon_path, right, pos_tokens, polarity=1, app_id=app_id
        )
    profile.remember_hotword(
        right,
        alias=wrong,
        app_id=app_id,
        source=source,
        original_text=final_text,
        revised_text=edited_text,
    )
    promoted = None
    if is_safe_auto_promote_pair(wrong, right):
        count = lexicon.observe_edit_pair(
            profile.lexicon_path,
            wrong,
            right,
            utterance_key=utterance_id,
            app_id=app_id,
            source=source,
            original_text=final_text,
            revised_text=edited_text,
        )
        if count >= 2:
            profile.remember(
                wrong,
                right,
                app_id=app_id,
                source=source,
                original_text=final_text,
                revised_text=edited_text,
            )
            promoted = {"original": wrong, "replacement": right}
    return {
        "undone": None,
        "learned": {"alias": wrong, "term": right},
        "promoted": promoted,
    }
