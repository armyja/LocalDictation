"""Local spelling rules, per-session hotwords and explicit voice snippets."""

from pathlib import Path
import re
from unicodedata import category, normalize

from . import letters, lexicon, numbers
from .settings import (
    DEFAULT_HOTKEY,
    DEFAULT_RECORDING_INDICATOR_OPACITY,
    MAX_RECORDING_INDICATOR_OPACITY,
    MIN_RECORDING_INDICATOR_OPACITY,
    read_settings,
)


_cjk = r"[\u3400-\u9fff]"
_name = re.compile(rf"([王李张刘陈杨黄赵周吴徐孙马胡朱郭何高林郑梁谢唐许韩曹邓彭萧曾覃秦]{_cjk}{{1,2}})(?=先生|女士|老师|医生|教授|说[：:])")
_allowed_hotword = re.compile(r"[\w .'-]{2,64}\Z")
_CODE_PROCESSES = frozenset({
    "code.exe", "cursor.exe", "windsurf.exe", "idea64.exe", "pycharm64.exe",
    "goland64.exe", "webstorm64.exe", "clion64.exe", "rider64.exe", "devenv.exe",
    "windowsterminal.exe", "wt.exe", "powershell.exe", "pwsh.exe", "cmd.exe",
    "mintty.exe", "wezterm-gui.exe", "alacritty.exe",
})


def _trigger(text):
    return "".join(ch for ch in normalize("NFKC", text).casefold() if ch.isalnum())


class Personalization:
    def __init__(self, path: Path):
        self.path = path
        self.data = read_settings(path)
        self.lexicon_path = lexicon.lexicon_path(path)
        if not isinstance(self.data, dict):
            raise ValueError("配置文件必须包含键值设置")
        self.hotkey = self._key("hotkey", DEFAULT_HOTKEY)
        self.recording_indicator = self.data.get("recording_indicator", True)
        if not isinstance(self.recording_indicator, bool):
            raise ValueError("'recording_indicator' 必须是布尔值")
        self.recording_indicator_opacity = self.data.get(
            "recording_indicator_opacity", DEFAULT_RECORDING_INDICATOR_OPACITY
        )
        if (type(self.recording_indicator_opacity) not in (int, float) or not
                MIN_RECORDING_INDICATOR_OPACITY <= self.recording_indicator_opacity <= MAX_RECORDING_INDICATOR_OPACITY):
            raise ValueError("'recording_indicator_opacity' 必须在 0.30 到 1.00 之间")
        self.dictation_mode = self.data.get("dictation_mode", "hold")
        if self.dictation_mode not in ("hold", "toggle"):
            raise ValueError("'dictation_mode' 只能是 hold 或 toggle")
        self.toggle_silence_auto_stop = self.data.get("toggle_silence_auto_stop", False)
        self.toggle_silence_ms = self.data.get("toggle_silence_ms", 1200)
        if not isinstance(self.toggle_silence_auto_stop, bool):
            raise ValueError("'toggle_silence_auto_stop' 必须是布尔值")
        if type(self.toggle_silence_ms) is not int or not 800 <= self.toggle_silence_ms <= 10000:
            raise ValueError("'toggle_silence_ms' 必须是 800 到 10000 之间的毫秒整数")
        self.correct_hotkey = self._key("correct_hotkey", "")
        self.snippet_hotkey = self._key("snippet_hotkey", "")
        if not self.hotkey:
            raise ValueError("普通听写热键不能为空")
        self.context_enabled = self.data.get("context_hotwords", False)
        self.learning_enabled = self.data.get("learning_enabled", True)
        self.punctuation = self.data.get("final_punctuation", True)
        self.number_style = self._style()
        self.join_letters = self._joined_letters()
        self.join_spaced_uppercase = self.data.get("join_spaced_uppercase", False)
        self.letter_words = self._terms("letter_words")
        self.letter_hotwords = self.data.get("letter_hotwords", True)
        self.selection_clipboard = self.data.get("selection_clipboard", True)
        self.short_hold_ms = self._milliseconds("short_hold_ms", 1500)
        self.tail_grace_ms = self._milliseconds("tail_grace_ms", 800)
        self.hotword_score = self.data.get("hotword_score", 1.5)
        if not all(isinstance(value, bool) for value in
                   (self.context_enabled, self.punctuation, self.selection_clipboard,
                    self.letter_hotwords, self.learning_enabled, self.join_spaced_uppercase)):
            raise ValueError("相关开关设置必须是布尔值")
        if type(self.hotword_score) not in (int, float) or not 0.1 <= self.hotword_score <= 5:
            raise ValueError("'hotword_score' must be between 0.1 and 5")
        self.hotwords = self._terms("hotwords")
        self.context_terms = self._terms("context_terms")
        self.manual_corrections = self._mapping("corrections")
        self.snippets = {}
        for key, text in self._mapping("snippets").items():
            key = _trigger(key)
            if not key or key in self.snippets or any(category(c) in {"Cc", "Cs"} and c != "\n" for c in text):
                raise ValueError("Snippet triggers must be unique and contents may contain only text and line breaks")
            self.snippets[key] = text
        self._load_lexicon()

    def _key(self, key, default):
        value = self.data.get(key, default)
        if not isinstance(value, str):
            raise ValueError(f"'{key}' 必须是字符串")
        return value.strip()

    def _milliseconds(self, key, default):
        value = self.data.get(key, default)
        if type(value) is not int or not 0 <= value <= 5000:
            raise ValueError(f"'{key}' 必须是 0 到 5000 之间的毫秒整数")
        return value

    def _joined_letters(self):
        value = self.data.get("join_letters", "known")
        if value not in ("off", "known", "always"):
            raise ValueError("'join_letters' 只能是 off、known 或 always")
        return value

    def _style(self):
        value = self.data.get("number_style", "math")
        if value not in ("off", "arabic", "math"):
            raise ValueError("'number_style' 只能是 off、arabic 或 math")
        return value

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
        return bool(self.context_enabled or self.hotwords or self.letter_hotwords or self.learned_hotwords)

    def _load_lexicon(self):
        self.learned = lexicon.load_corrections(self.lexicon_path) if self.learning_enabled else {}
        entries = lexicon.list_entries(self.lexicon_path) if self.learning_enabled else []
        pron_map = dict(self.learned)
        hotwords = [
            term for word, term in self.learned.items()
            if len(word) > 1 and _allowed_hotword.fullmatch(term) and any(ch.isalpha() for ch in term)
        ]
        for entry in entries:
            if entry.get("disabled"):
                continue
            term = str(entry.get("term", "")).strip()
            if len(term) >= 2 and _allowed_hotword.fullmatch(term) and any(ch.isalpha() for ch in term):
                hotwords.append(term)
            for alias in entry.get("aliases", ()):
                alias_str = str(alias).strip()
                if alias_str and alias_str not in pron_map:
                    pron_map[alias_str] = term
        self.pronunciations = lexicon.pronunciation_index(pron_map)
        self.alias_candidates = pron_map
        self.term_frequency = {entry["term"]: int(entry.get("frequency", 1)) for entry in entries
                              if not entry["disabled"]}
        self.term_last_used = {entry["term"]: int(entry.get("last_used_at", 0) or 0) for entry in entries
                               if not entry["disabled"]}
        self.personal_terms = set(self.learned.values()) | set(self.term_frequency)
        self.context_evidence = lexicon.context_scores(self.lexicon_path) if self.learning_enabled else {}
        self.suppressed_terms = lexicon.load_suppressed_counts(self.lexicon_path) if self.learning_enabled else {}
        self.learned_hotwords = tuple(dict.fromkeys(hotwords))
        self._set_corrections(self.learned)
        contextual: dict[str, list[str]] = {}
        for entry in entries:
            if entry.get("disabled"):
                continue
            term = str(entry.get("term", "")).strip()
            if not term:
                continue
            for alias in entry.get("aliases", ()):
                alias_str = str(alias).strip()
                if not alias_str or alias_str == term or alias_str in self.corrections:
                    continue
                bucket = contextual.setdefault(alias_str, [])
                if term not in bucket and len(bucket) < 3:
                    bucket.append(term)
        self.contextual_aliases = {alias: tuple(terms) for alias, terms in contextual.items()}

    def _set_corrections(self, learned):
        self.corrections = {word: term for word, term in self.manual_corrections.items()
                            if word not in learned}
        self.corrections.update((word, term) for word, term in learned.items() if len(word) > 1)
        self.abbreviations = {}
        for word, term in tuple(self.corrections.items()):
            if letters.abbreviation_pair(word, term):
                self.abbreviations.setdefault(term.casefold(), term)
                del self.corrections[word]
        self._compile_corrections()

    def _compile_corrections(self):
        alternatives = []
        space_padded = []
        for word in sorted(self.corrections, key=len, reverse=True):
            pattern = re.escape(word)
            if word[0].isascii() and word[0].isalnum():
                pattern = r"(?<![A-Za-z0-9_])" + pattern
            if word[-1].isascii() and word[-1].isalnum():
                pattern += r"(?![A-Za-z0-9_])"
            alternatives.append(pattern)
            target = self.corrections[word]
            core = word.strip()
            if (word != core and core and not any(ch.isspace() for ch in core)
                    and target and all(not ch.isalnum() and not ch.isspace() for ch in target)):
                # ASR spacing around a spoken separator is unstable (e.g. "A杠B"
                # vs. "A 杠 B"). Keep the user's padded alias literal in storage,
                # but accept whitespace variants only between ASCII letters/digits
                # and only when the configured replacement is punctuation.
                flexible = (
                    r"(?<=[A-Za-z0-9])[^\S\r\n]*"
                    + re.escape(core)
                    + r"[^\S\r\n]*(?=[A-Za-z0-9])"
                )
                space_padded.append((word, re.compile(flexible)))
        self.pattern = re.compile("|".join(alternatives)) if alternatives else None
        self.space_padded_alias_patterns = tuple(space_padded)

    def remember(self, wrong, right, *, app_id="", source="manual", asr_provider="",
                 original_text="", revised_text=""):
        wrong, right = wrong.strip(), right.strip()
        if not self.learning_enabled:
            raise ValueError("本地学习已暂停")
        if (not wrong or not right or wrong == right or max(len(wrong), len(right)) > 64
                or any(category(ch) in {"Cc", "Cs"} for ch in wrong + right)):
            raise ValueError("请填写不同的原词和正确词，每项最多 64 字，不含换行或控制字符")
        lexicon.confirm(
            self.lexicon_path,
            wrong,
            right,
            app_id=app_id,
            source=source,
            asr_provider=asr_provider,
            original_text=original_text,
            revised_text=revised_text,
        )
        self._load_lexicon()

    def remember_hotword(self, term, *, alias="", domain="", app_id="", source="doubao-mac",
                         asr_provider="", original_text="", revised_text=""):
        term = term.strip()
        alias = alias.strip()
        if not self.learning_enabled:
            raise ValueError("本地学习已暂停")
        if (len(term) < 2 or not _allowed_hotword.fullmatch(term) or not any(ch.isalpha() for ch in term)
                or any(category(ch) in {"Cc", "Cs"} for ch in term + alias)):
            raise ValueError("热词格式无效")
        lexicon.add_hotword(
            self.lexicon_path,
            term,
            alias=alias,
            domain=domain,
            app_id=app_id,
            source=source,
            asr_provider=asr_provider,
            original_text=original_text,
            revised_text=revised_text,
        )
        self._load_lexicon()

    def forget(self, wrong, expected=None, *, app_id="", source="manual"):
        wrong = wrong.strip()
        removed = lexicon.forget(self.lexicon_path, wrong, expected=expected, app_id=app_id, source=source)
        if removed:
            self._load_lexicon()
        return removed

    def format(self, text, final=False, *, on_match=None):
        for alias, pattern in self.space_padded_alias_patterns:
            text = pattern.sub(lambda _match, value=alias: value, text)
        if self.pattern:
            def replace(match):
                result = self.corrections[match[0]]
                if on_match is not None:
                    on_match(match[0], result)
                return result
            text = self.pattern.sub(replace, text)
        text = letters.join(text, self.join_letters, self.letter_words,
                            registered=self.abbreviations, final=final, on_join=on_match)
        if self.join_spaced_uppercase:
            text = letters.join_spaced_uppercase(text)
        if self.number_style != "off":
            text = numbers.to_arabic(text, self.number_style == "math")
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
        nearby = context[-1024:].casefold()
        learned = sorted(self.learned_hotwords, key=lambda word: -nearby.rfind(word.casefold()))
        terms = dict.fromkeys([*self.hotwords, *dynamic, *learned[:8]])
        return tuple(term for term in terms if _allowed_hotword.fullmatch(term))[:24]

    def session_terms(self, context):
        terms = self.terms_for(context)
        if not self.letter_hotwords:
            return terms
        return tuple(dict.fromkeys((*terms, *letters.hotwords(self.letter_words))))

    def session_terms_for_app(self, context, process_name=""):
        if (process_name or "").strip().lower() in _CODE_PROCESSES:
            dynamic = self._nearby_terms(context)[:8] if self.context_enabled else []
            tech = [
                term for term in (*self.personal_terms, *self.learned_hotwords)
                if any(ch.isascii() and ch.isalpha() for ch in term) and _allowed_hotword.fullmatch(term)
            ]
            base = self.terms_for(context)
            terms = tuple(dict.fromkeys((*self.hotwords, *dynamic, *tech, *base)))[:24]
        else:
            terms = self.terms_for(context)
        if not self.letter_hotwords:
            return terms
        return tuple(dict.fromkeys((*terms, *letters.hotwords(self.letter_words))))

    def suggestions_with_scores(self, wrong, context):
        """Return explainable, context- and suppression-aware candidate rankings for Issue #5/#11."""
        from time import time_ns
        from .phonetic import PhoneticIndex

        exact = self.corrections.get(wrong, self.alias_candidates.get(wrong))
        nearby = tuple(dict.fromkeys((
            *self._nearby_terms(context), *self.hotwords, *self.context_terms,
            *self.personal_terms,
        )))
        index = PhoneticIndex(
            extra_terms=nearby,
            learned=self.learned,
            aliases=self.alias_candidates if self.learning_enabled else None,
        )
        history = lexicon.confirmed_examples(self.lexicon_path, wrong, limit=200)
        scored: dict[str, dict] = {}
        now_ns = time_ns()

        def record_score(term, total, reasons, neg_hits=0, ignore_cnt=0):
            existing = scored.get(term)
            if existing is None or total > existing["score"]:
                tier = "keep"
                if total >= 0.98 and neg_hits == 0 and ignore_cnt < 3:
                    tier = "auto_replace"
                elif total >= 0.70 and ignore_cnt < 4:
                    tier = "suggest"
                scored[term] = {
                    "term": term,
                    "score": round(total, 4),
                    "tier": tier,
                    "reasons": tuple(reasons),
                }

        if exact and exact != wrong:
            record_score(exact, 0.12, ("exact-alias",))

        context_folded = context.casefold()
        for hit in index.suggest_for_word(wrong, min_score=0.68, limit=20):
            if hit.replacement == wrong:
                continue
            term = hit.replacement
            score = hit.score
            reasons = [f"phonetic:{hit.score:.2f}"]
            if term == exact:
                score += 0.12
                reasons.append("exact-alias:+0.12")
            if term.casefold() in context_folded:
                score += 0.18
                reasons.append("nearby:+0.18")
            # Apply frequency tie-breaker damped by >90-day inactivity decay.
            frequency = self.term_frequency.get(term, 0)
            last_used = self.term_last_used.get(term, 0)
            age_days = max(0.0, (now_ns - last_used) / (86_400 * 1_000_000_000)) if last_used else 0.0
            recency_factor = 0.25 if age_days > 90 else 1.0
            freq_bonus = min(0.12, max(0, frequency - 1) * 0.025) * recency_factor
            if freq_bonus > 0:
                score += freq_bonus
                reasons.append(f"freq:+{freq_bonus:.2f}")

            context_bonus = 0.0
            for example in history:
                if example.get("right") != term:
                    continue
                revised = str(example.get("revised_text") or "")
                position = revised.find(term)
                if position < 0:
                    continue
                left = revised[max(0, position - 3):position].strip()
                right = revised[position + len(term):position + len(term) + 3].strip()
                sides = int(bool(left and left.casefold() in context_folded)) + int(
                    bool(right and right.casefold() in context_folded)
                )
                context_bonus = max(context_bonus, 0.08 * sides)
            ev = self.context_evidence.get(term, {})
            pos_hits = sum(1 for tok in ev.get("pos", {}) if tok.casefold() in context_folded)
            neg_hits = sum(1 for tok in ev.get("neg", {}) if tok.casefold() in context_folded)
            if pos_hits:
                col_bonus = min(0.24, 0.08 * pos_hits)
                context_bonus = max(context_bonus, col_bonus)
                reasons.append(f"collocation:+{col_bonus:.2f}")
            elif context_bonus > 0:
                reasons.append(f"example:+{context_bonus:.2f}")
            score += context_bonus

            if neg_hits:
                penalty = min(0.44, 0.22 * neg_hits)
                score -= penalty
                reasons.append(f"rejected-context:-{penalty:.2f}")
            ignore_cnt = int(self.suppressed_terms.get(term, 0))
            if ignore_cnt >= 3:
                score -= 0.20
                reasons.append(f"suppressed({ignore_cnt}):-0.20")
            record_score(term, score, reasons, neg_hits=neg_hits, ignore_cnt=ignore_cnt)

        for term in self._nearby_terms(context):
            if term != wrong and term in self.personal_terms:
                ev = self.context_evidence.get(term, {})
                neg_hits = sum(1 for tok in ev.get("neg", {}) if tok.casefold() in context_folded)
                ignore_cnt = int(self.suppressed_terms.get(term, 0))
                base_score = 0.85 - (0.22 * neg_hits) - (0.20 if ignore_cnt >= 3 else 0.0)
                record_score(term, base_score, ("nearby-personal",), neg_hits=neg_hits, ignore_cnt=ignore_cnt)

        ranked = sorted(scored.values(), key=lambda item: (-item["score"], item["term"].casefold()))
        return ranked[:5]

    def suggestions(self, wrong, context):
        return tuple(item["term"] for item in self.suggestions_with_scores(wrong, context))

    def snippet(self, transcript):
        return self.snippets.get(_trigger(transcript))
