"""Local spelling rules, per-session hotwords and explicit voice snippets."""

import json
import os
from pathlib import Path
import re
from tempfile import NamedTemporaryFile
from unicodedata import category, normalize


_cjk = r"[\u3400-\u9fff]"
_name = re.compile(rf"([王李张刘陈杨黄赵周吴徐孙马胡朱郭何高林郑梁谢唐许韩曹邓彭萧曾覃秦]{_cjk}{{1,2}})(?=先生|女士|老师|医生|教授|说[：:])")
_allowed_hotword = re.compile(r"[\w .'-]{2,64}\Z")


def settings_path():
    return Path(os.environ.get("LOCALAPPDATA", Path.home() / ".config")) / "LocalDictation" / "settings.json"


def _trigger(text):
    return "".join(ch for ch in normalize("NFKC", text).casefold() if ch.isalnum())


class Personalization:
    def __init__(self, path: Path):
        self.path = path
        self.data = json.loads(path.read_text(encoding="utf-8-sig")) if path.is_file() else {}
        if not isinstance(self.data, dict):
            raise ValueError("Settings must contain a JSON object")
        self.context_enabled = self.data.get("context_hotwords", False)
        self.punctuation = self.data.get("final_punctuation", True)
        self.hotword_score = self.data.get("hotword_score", 1.5)
        if not isinstance(self.context_enabled, bool) or not isinstance(self.punctuation, bool):
            raise ValueError("'context_hotwords' and 'final_punctuation' must be true or false")
        if type(self.hotword_score) not in (int, float) or not 0.1 <= self.hotword_score <= 5:
            raise ValueError("'hotword_score' must be between 0.1 and 5")
        self.hotwords = self._terms("hotwords")
        self.context_terms = self._terms("context_terms")
        self.corrections = self._mapping("corrections")
        self.snippets = {}
        for key, text in self._mapping("snippets").items():
            key = _trigger(key)
            if not key or key in self.snippets or any(category(c) in {"Cc", "Cs"} and c != "\n" for c in text):
                raise ValueError("Snippet triggers must be unique and contents may contain only text and line breaks")
            self.snippets[key] = text
        self._compile_corrections()

    def _mapping(self, key):
        value = self.data.get(key, {})
        if (not isinstance(value, dict) or
                any(not isinstance(v, str) or not k.strip() or not v.strip() for k, v in value.items())):
            raise ValueError(f"'{key}' must map nonempty strings to nonempty strings")
        return value.copy()

    def _terms(self, key):
        value = self.data.get(key, [])
        if not isinstance(value, list) or any(not isinstance(v, str) or not _allowed_hotword.fullmatch(v.strip()) for v in value):
            raise ValueError(f"'{key}' must be a list of words or phrases")
        return tuple(dict.fromkeys(v.strip() for v in value))

    @property
    def uses_hotwords(self):
        return bool(self.context_enabled or self.hotwords)

    def _compile_corrections(self):
        alternatives = []
        for word in sorted(self.corrections, key=len, reverse=True):
            pattern = re.escape(word)
            if word[0].isascii() and word[0].isalnum():
                pattern = r"(?<![A-Za-z0-9_])" + pattern
            if word[-1].isascii() and word[-1].isalnum():
                pattern += r"(?![A-Za-z0-9_])"
            alternatives.append(pattern)
        self.pattern = re.compile("|".join(alternatives)) if alternatives else None

    def remember(self, wrong, right):
        wrong, right = wrong.strip(), right.strip()
        if not wrong or not right or wrong == right or "\n" in wrong + right or "\r" in wrong + right:
            raise ValueError("请填写不同的原词和正确词，且不要换行")
        # Keep edits to other settings made since this instance started.
        data = Personalization(self.path).data
        corrections = {**data.get("corrections", {}), wrong: right}
        data["corrections"] = corrections
        self.path.parent.mkdir(parents=True, exist_ok=True)
        f = NamedTemporaryFile(mode="w", dir=self.path.parent, encoding="utf-8", delete=False)
        temp = Path(f.name)
        try:
            with f:
                json.dump(data, f, ensure_ascii=False, indent=2)
                f.write("\n")
            temp.replace(self.path)
        finally:
            temp.unlink(missing_ok=True)
        self.data, self.corrections = data, corrections
        self._compile_corrections()

    def format(self, text, final=False):
        if self.pattern:
            text = self.pattern.sub(lambda match: self.corrections[match[0]], text)
        if self.punctuation:
            text = re.sub(rf"({_cjk}) +([，。！？；：、])", r"\1\2", text)
            text = re.sub(rf"([，。！？；：、]) +({_cjk})", r"\1\2", text)
            if final and re.search(rf"{_cjk}\Z", text):
                text += "。"
        return text

    def _nearby_terms(self, context):
        nearby = context[-1024:]
        folded = nearby.casefold()
        candidates = [term for term in (*self.context_terms, *self.hotwords, *self.corrections.values())
                      if term.casefold() in folded] + _name.findall(nearby)
        return sorted(set(candidates), key=lambda word: (-folded.rfind(word.casefold()), word))

    def terms_for(self, context):
        dynamic = self._nearby_terms(context)[:8] if self.context_enabled else []
        terms = dict.fromkeys([*self.hotwords, *dynamic])
        return tuple(term for term in terms if _allowed_hotword.fullmatch(term))[:24]

    def suggestions(self, wrong, context):
        from pypinyin import Style, pinyin

        def readings(word):
            return pinyin(word, style=Style.NORMAL, heteronym=True)

        source = readings(wrong)
        candidates = [self.corrections.get(wrong), *self._nearby_terms(context), *self.hotwords, *self.context_terms]
        return tuple(dict.fromkeys(term for term in candidates if term and term != wrong and (
            term == self.corrections.get(wrong) or (len(term) == len(wrong) and
            all(set(a) & set(b) for a, b in zip(source, readings(term), strict=False))))))[:5]

    def snippet(self, transcript):
        return self.snippets.get(_trigger(transcript))
