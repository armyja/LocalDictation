"""Recognize a possible ASR correction inside one verified recent dictation."""

from os.path import commonprefix
import re

from .lexicon import pronunciation


_HAN = re.compile(r"[\u3400-\u9fff]+")
_MEANING_WORDS = re.compile(r"[0-9零〇一二三四五六七八九十百千万亿两幺不没未无]")
_LATIN_TERM = re.compile(r"[A-Za-z][A-Za-z.-]{1,23}")
_TRANSCRIPT_ALIASES = {"瑞迪斯": "redis", "瑞迪思": "redis"}


def correction_candidate(original, revised, known_pronunciations):
    if original == revised or not revised or max(len(original), len(revised)) > 512:
        return None
    prefix = len(commonprefix((original, revised)))
    tail = len(commonprefix((original[prefix:][::-1], revised[prefix:][::-1])))
    wrong = original[prefix:len(original) - tail]
    right = revised[prefix:len(revised) - tail]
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
