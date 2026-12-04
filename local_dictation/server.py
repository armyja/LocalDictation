"""OpenAI-compatible personal speech gateway and correction feedback HTTP server."""

import base64
from collections import deque
from dataclasses import dataclass
from difflib import SequenceMatcher
from email.parser import BytesParser
from email.policy import default as email_default_policy
import hashlib
import html
from ipaddress import ip_address
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from os.path import commonprefix
from pathlib import Path
import re
import struct
from threading import Lock
from time import perf_counter, time_ns
from typing import Callable
from urllib.parse import parse_qs, urlparse

from . import doubao_bridge, edit_learning, eval_cases, lexicon, lexicon_transfer, utterances
from .core import Dictation, SAMPLE_RATE
from .correction_bar import find_post_final_suggestion
from .personalization import Personalization
from .phonetic import PhoneticIndex
from .provider import AsrProvider, decode_wav_bytes
from .settings import SettingsWatcher
from .smart_correct import ContextualDisambiguatorConfig, LlmConfig, disambiguate_context, smart_correct

_WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
_OUTER_PUNCT = " \t\r\n。，！？；：、,.!?;:\"“”'‘’（）()"
_HAN_CHAR = re.compile(r"[\u3400-\u9fff]")
_PHRASE_BOUNDARY_HAN = frozenset("的了着过在是我你他她它们这那和与及把被给用说打去来有没不很也都要会能想看听做")


def _span_diff(original: str, revised: str) -> tuple[str, str]:
    prefix = len(commonprefix((original, revised)))
    tail = len(commonprefix((original[prefix:][::-1], revised[prefix:][::-1])))
    wrong = original[prefix : len(original) - tail].strip()
    right = revised[prefix : len(revised) - tail].strip()
    return wrong, right


def _expand_single_han_phrase(
    original: str,
    revised: str,
    span_wrong: str,
    span_right: str,
) -> tuple[str, str]:
    """Expand a 1-char Han replacement inside an explicit correction to its enclosing name/term."""
    if len(span_wrong) != 1 or len(span_right) != 1:
        return span_wrong, span_right
    if not (_HAN_CHAR.fullmatch(span_wrong) and _HAN_CHAR.fullmatch(span_right)):
        return span_wrong, span_right
    if span_wrong in "他她它" and span_right in "他她它":
        return span_wrong, span_right

    clean_orig = original.strip(_OUTER_PUNCT)
    clean_rev = revised.strip(_OUTER_PUNCT)
    if len(clean_orig) != len(clean_rev) or not (2 <= len(clean_orig) <= 64):
        return span_wrong, span_right
    diffs = [i for i, (a, b) in enumerate(zip(clean_orig, clean_rev)) if a != b]
    if len(diffs) != 1:
        return span_wrong, span_right
    if len(clean_orig) <= 6 and all(_HAN_CHAR.fullmatch(c) for c in clean_orig):
        return clean_orig, clean_rev

    idx = diffs[0]
    left = idx
    while left > 0 and idx - left < 2:
        ch = clean_orig[left - 1]
        if not _HAN_CHAR.fullmatch(ch) or ch in _PHRASE_BOUNDARY_HAN:
            break
        left -= 1
    right = idx + 1
    while right < len(clean_orig) and right - left < 4:
        ch = clean_orig[right]
        if not _HAN_CHAR.fullmatch(ch) or ch in _PHRASE_BOUNDARY_HAN:
            break
        right += 1
    if right - left >= 2:
        return clean_orig[left:right], clean_rev[left:right]
    return span_wrong, span_right


DEFAULT_SERVER_HOST = "127.0.0.1"
DEFAULT_SERVER_PORT = 8765
MAX_AUDIO_BYTES = 25 * 1024 * 1024
MAX_JSON_BYTES = 32 * 1024 * 1024


def parse_multipart_form(content_type: str, body: bytes) -> tuple[dict[str, str], dict[str, bytes]]:
    """Parse multipart/form-data without deprecated cgi using stdlib email parser."""
    if "multipart/form-data" not in content_type.lower():
        raise ValueError("Expected multipart/form-data Content-Type.")
    header = f"Content-Type: {content_type}\r\nMIME-Version: 1.0\r\n\r\n".encode("utf-8")
    message = BytesParser(policy=email_default_policy).parsebytes(header + body)
    if not message.is_multipart():
        raise ValueError("Malformed multipart/form-data body.")
    fields: dict[str, str] = {}
    files: dict[str, bytes] = {}
    for part in message.iter_parts():
        name = part.get_param("name", header="content-disposition")
        if not name:
            continue
        payload = part.get_payload(decode=True)
        if payload is None:
            payload = b""
        filename = part.get_filename()
        if filename is not None:
            files[name] = payload
        else:
            fields[name] = payload.decode("utf-8", errors="replace")
    return fields, files


@dataclass
class GatewayRuntime:
    """Shared thread-safe runtime holding ASR provider, personalization, and SQLite lexicon."""

    provider: AsrProvider
    settings_path: Path
    profile_factory: Callable[[Path], Personalization] = Personalization
    api_key: str = ""
    llm_config: LlmConfig | None = None
    save_audio: bool = False
    utterance_dir: Path | None = None
    max_audio_mb: int = 500
    online_correction: bool = False
    disambiguator: ContextualDisambiguatorConfig | None = None

    def __post_init__(self) -> None:
        self._lock = Lock()
        self.profile = self.profile_factory(self.settings_path)
        self._watcher = SettingsWatcher(self.settings_path, self.profile.lexicon_path)
        self._last_prune_ns = 0
        self._rolling_context: deque[tuple[int, str]] = deque(maxlen=5)
        self._maybe_prune_stale_hotwords()

    def _maybe_prune_stale_hotwords(self) -> None:
        now = time_ns()
        if now - self._last_prune_ns < 6 * 3600 * 1_000_000_000:
            return
        self._last_prune_ns = now
        pruned = lexicon.prune_stale_auto_hotwords(self.profile.lexicon_path, ttl_days=30, now_ns=now)
        demoted = lexicon.demote_stale_rules(self.profile.lexicon_path, ttl_days=180, now_ns=now)
        if pruned or demoted:
            self.profile = self.profile_factory(self.settings_path)
            if pruned:
                print(f"[ttl-prune] expired 1-shot hotwords: {len(pruned)}", flush=True)
            if demoted:
                print(f"[ttl-demote] dormant rules demoted to hotword: {len(demoted)}", flush=True)

    def _reload_if_needed(self) -> None:
        if self._watcher.changed():
            self.profile = self.profile_factory(self.settings_path)
        self._maybe_prune_stale_hotwords()

    def authorize(self, headers) -> bool:
        if not self.api_key:
            return True
        auth = headers.get("Authorization", "")
        if auth.startswith("Bearer ") and auth[7:].strip() == self.api_key:
            return True
        if headers.get("api-key", "").strip() == self.api_key:
            return True
        return False

    def health(self) -> dict:
        with self._lock:
            self._reload_if_needed()
            caps = self.provider.capabilities
            return {
                "ok": True,
                "provider": self.provider.name,
                "model": self.provider.model_id,
                "capabilities": {
                    "streaming": caps.streaming,
                    "dynamic_hotwords": caps.dynamic_hotwords,
                },
                "learning_enabled": self.profile.learning_enabled,
                "learned_count": len(self.profile.learned),
                "corrections_count": len(self.profile.corrections),
                "contextual_llm": {
                    "enabled": bool(self.disambiguator and self.disambiguator.enabled),
                    "model": self.disambiguator.model if self.disambiguator and self.disambiguator.enabled else "",
                },
            }

    @staticmethod
    def _scene_hint(app_id: str) -> str:
        low = (app_id or "").strip().lower()
        if not low:
            return ""
        if any(k in low for k in ("code", "cursor", "idea", "term", "iterm", "ssh", "wt.exe", "vim")):
            return "终端/代码"
        if any(k in low for k in ("mm", "wechat", "qq", "feishu", "lark", "slack", "discord", "tg")):
            return "聊天"
        return ""

    def _recent_rolling_context(self) -> tuple[str, ...]:
        cutoff = time_ns() - 300 * 1_000_000_000
        return tuple(txt for ts, txt in self._rolling_context if ts >= cutoff)

    def _finalize_text(self, raw_text: str, profile: Personalization, *, app_id: str = "") -> tuple[str, list[dict]]:
        formatted = profile.format(raw_text, final=True)
        rolling = self._recent_rolling_context()
        revised, swaps = disambiguate_context(
            formatted,
            getattr(profile, "contextual_aliases", {}),
            self.disambiguator,
            rolling_context=rolling,
            scene_hint=self._scene_hint(app_id),
            context_evidence=getattr(profile, "context_evidence", {}),
            suppressed_terms=getattr(profile, "suppressed_terms", {}),
        )
        for swap in swaps:
            print(f"[{swap.get('source', 'contextual-llm')}] {swap['wrong']} -> {swap['right']}", flush=True)
        if revised and revised.strip() and not lexicon.is_app_history_disabled(profile.lexicon_path, app_id):
            self._rolling_context.append((time_ns(), revised.strip()))
        return revised, swaps

    def _utterance_paths(self) -> tuple[Path, Path]:
        return (
            utterances.utterance_db_path(self.settings_path),
            utterances.utterance_audio_root(self.settings_path, self.utterance_dir),
        )

    def record_utterance(
        self,
        *,
        pcm: bytes,
        raw_text: str,
        final_text: str,
        app_id: str = "",
        asr_provider: str = "",
        asr_model: str = "",
        hotword_count: int = 0,
        audio_ms: int = 0,
        decode_ms: int = 0,
    ) -> str:
        if not raw_text and not final_text:
            return ""
        with self._lock:
            self._reload_if_needed()
            profile = self.profile
            if not profile.learning_enabled or lexicon.is_app_history_disabled(profile.lexicon_path, app_id):
                return ""
            db_path, audio_root = self._utterance_paths()
            save_audio = self.save_audio
            max_audio_mb = self.max_audio_mb
            check_text = final_text or raw_text
        utt_id = utterances.save_utterance(
            db_path,
            audio_root,
            pcm=pcm,
            raw_text=raw_text,
            final_text=final_text,
            app_id=app_id,
            provider=asr_provider or self.provider.name,
            model=asr_model or self.provider.model_id,
            hotword_count=hotword_count,
            audio_ms=audio_ms,
            decode_ms=decode_ms,
            save_audio=save_audio,
            max_audio_mb=max_audio_mb,
        )
        with self._lock:
            edit_learning.touch_matched_hotwords(self.profile, check_text)
        return utt_id

    def transcribe_wav(
        self,
        wav_bytes: bytes,
        *,
        language: str = "zh",
        context: str = "",
        app_id: str = "",
    ) -> dict:
        pcm, duration = decode_wav_bytes(wav_bytes)
        with self._lock:
            self._reload_if_needed()
            profile = self.profile
            hotwords = profile.session_terms(context)
        transcript = self.provider.transcribe_pcm(pcm, hotwords=hotwords, language=language)
        raw_text = transcript.text
        final_text, _swaps = self._finalize_text(raw_text, profile, app_id=app_id)
        audio_ms = round(duration * 1000)
        decode_ms = round(transcript.decode_seconds * 1000)
        if profile.learning_enabled and raw_text:
            lexicon.record_event(
                profile.lexicon_path,
                "transcribe",
                raw_text,
                final_text,
                app_id=app_id,
                source="gateway",
                asr_provider=transcript.provider_name or self.provider.name,
                audio_ms=audio_ms,
                decode_ms=decode_ms,
            )
        utt_id = self.record_utterance(
            pcm=pcm,
            raw_text=raw_text,
            final_text=final_text,
            app_id=app_id,
            asr_provider=transcript.provider_name or self.provider.name,
            asr_model=transcript.model_id or self.provider.model_id,
            hotword_count=transcript.hotword_count,
            audio_ms=audio_ms,
            decode_ms=decode_ms,
        )
        return {
            "utterance_id": utt_id,
            "text": final_text,
            "raw_text": raw_text,
            "provider": transcript.provider_name or self.provider.name,
            "model": transcript.model_id or self.provider.model_id,
            "hotwords": transcript.hotword_count,
            "audio_s": round(transcript.audio_seconds, 3),
            "decode_ms": round(transcript.decode_seconds * 1000, 1),
        }

    def submit_correction(self, payload: dict) -> dict:
        if not isinstance(payload, dict):
            raise ValueError("Correction payload must be a JSON object.")
        original = str(payload.get("original", "")).strip()
        revised = str(payload.get("revised", "")).strip()
        wrong = str(payload.get("wrong", "")).strip()
        right = str(payload.get("right", "")).strip()
        app_id = str(payload.get("app_id", "")).strip()
        source = str(payload.get("source", "api")).strip() or "api"
        asr_provider = str(payload.get("asr_provider", self.provider.name)).strip()
        confirm = bool(payload.get("confirm", True))
        force = bool(payload.get("force", False))
        utterance_id = str(payload.get("utterance_id", "")).strip()

        with self._lock:
            self._reload_if_needed()
            if not self.profile.learning_enabled:
                raise ValueError("本地学习已暂停")
            if utterance_id and original:
                db_path, _ = self._utterance_paths()
                bound, _ = self._find_matching_utterance(db_path, original, utterance_id=utterance_id)
                if bound is None:
                    raise ValueError(
                        "纠错文本与关联的听写记录不匹配，已拒绝保存，避免串到另一句话。"
                    )

            if wrong and right and " / " in wrong and " / " in right:
                wrong_parts = [p.strip() for p in wrong.split(" / ") if p.strip()]
                right_parts = [p.strip() for p in right.split(" / ") if p.strip()]
                if wrong_parts and len(wrong_parts) == len(right_parts):
                    learned_items = []
                    for w_part, r_part in zip(wrong_parts, right_parts):
                        if confirm:
                            self.profile.remember(
                                w_part,
                                r_part,
                                app_id=app_id,
                                source=source,
                                asr_provider=asr_provider,
                                original_text=original,
                                revised_text=revised,
                            )
                        learned_items.append({"original": w_part, "replacement": r_part})
                    if confirm and original and revised:
                        db_path, _ = self._utterance_paths()
                        try:
                            utterances.attach_correction_to_recent_utterance(
                                db_path, original, revised, utterance_id=utterance_id
                            )
                        except OSError:
                            pass
                    return {
                        "ok": True,
                        "learned": learned_items[0],
                        "learned_all": learned_items,
                        "status": "explicit_multi_pair" if confirm else "observed",
                        "learned_count": len(self.profile.learned),
                    }
            if wrong and right:
                candidate = (wrong, right)
                reason = "explicit_pair"
            elif original and revised:
                candidate = edit_learning.correction_candidate(
                    original, revised, self.profile.pronunciations
                )
                reason = "pronunciation_diff" if candidate else "ignored_semantic_or_unrelated"
                if candidate is None and force and original != revised:
                    span_wrong, span_right = _span_diff(original, revised)
                    if span_wrong and span_right and max(len(span_wrong), len(span_right)) <= 64:
                        candidate = (span_wrong, span_right)
                        reason = "forced_diff"
            else:
                raise ValueError("Provide either (wrong, right) or (original, revised).")

            if candidate is None:
                lexicon.record_event(
                    self.profile.lexicon_path,
                    "ignored_rewrite",
                    original,
                    revised,
                    app_id=app_id,
                    source=source,
                    asr_provider=asr_provider,
                )
                if original and revised and original != revised:
                    db_path, _ = self._utterance_paths()
                    try:
                        utterances.attach_correction_to_recent_utterance(
                            db_path, original, revised, utterance_id=utterance_id
                        )
                    except OSError:
                        pass
                return {"ok": True, "learned": None, "status": reason}

            span_wrong, span_right = candidate
            if confirm and original and revised:
                span_wrong, span_right = _expand_single_han_phrase(
                    original, revised, span_wrong, span_right
                )
            if not confirm:
                lexicon.record_event(
                    self.profile.lexicon_path,
                    "observe",
                    original or span_wrong,
                    revised or span_right,
                    wrong_span=span_wrong,
                    right_span=span_right,
                    app_id=app_id,
                    source=source,
                    asr_provider=asr_provider,
                )
                return {
                    "ok": True,
                    "learned": None,
                    "candidate": {"original": span_wrong, "replacement": span_right},
                    "status": "observed",
                }

            self.profile.remember(
                span_wrong,
                span_right,
                app_id=app_id,
                source=source,
                asr_provider=asr_provider,
                original_text=original,
                revised_text=revised,
            )
            if original and revised:
                db_path, _ = self._utterance_paths()
                try:
                    utterances.attach_correction_to_recent_utterance(
                        db_path, original, revised, utterance_id=utterance_id
                    )
                except OSError:
                    pass
            return {
                "ok": True,
                "learned": {"original": span_wrong, "replacement": span_right},
                "status": reason,
                "learned_count": len(self.profile.learned),
            }

    def list_utterances(self, *, status: str = "", error_category: str = "", limit: int = 50) -> dict:
        db_path, _ = self._utterance_paths()
        items = utterances.list_utterances(
            db_path, status=status, error_category=error_category, limit=limit
        )
        return {"utterances": items, "count": len(items)}

    def get_utterance_stats(self) -> dict:
        db_path, _ = self._utterance_paths()
        return utterances.utterance_stats(db_path)

    def get_utterance_audio_bytes(self, utt_id: str) -> bytes:
        db_path, audio_root = self._utterance_paths()
        item = utterances.get_utterance(db_path, utt_id)
        if item is None or not item["audio_relpath"]:
            raise FileNotFoundError(f"Audio not found for utterance: {utt_id}")
        target = audio_root / item["audio_relpath"]
        if not target.is_file():
            raise FileNotFoundError(f"Audio file missing on disk: {utt_id}")
        return target.read_bytes()

    def label_utterance(self, utt_id: str, payload: dict) -> dict:
        if not isinstance(payload, dict):
            raise ValueError("Label payload must be a JSON object.")
        db_path, _ = self._utterance_paths()
        revised = payload.get("revised_text")
        teacher = payload.get("teacher_text")
        teacher_source = str(payload.get("teacher_source", "manual")).strip() or "manual"
        updated = utterances.label_utterance(
            db_path,
            utt_id,
            revised_text=None if revised is None else str(revised),
            teacher_text=None if teacher is None else str(teacher),
            teacher_source=teacher_source,
        )
        auto_learn = bool(payload.get("auto_learn", False))
        learn_result = None
        baseline = updated["final_text"] or updated["raw_text"]
        target = str(revised if revised is not None else (teacher or "")).strip()
        if auto_learn and baseline and target and baseline != target:
            if revised is not None:
                learn_result = self.submit_correction(
                    {
                        "original": baseline,
                        "revised": target,
                        "utterance_id": utt_id,
                        "source": teacher_source,
                        "confirm": True,
                        "force": False,
                    }
                )
            else:
                with self._lock:
                    self._reload_if_needed()
                    profile = self.profile
                    protected = set(profile.corrections) | set(profile.corrections.values())
                    evidence = {
                        "app_id": updated.get("app_id", ""),
                        "source": teacher_source,
                        "asr_provider": updated.get("provider", ""),
                        "original_text": baseline,
                        "revised_text": target,
                    }
                    added = []
                    promoted = []
                    if profile.learning_enabled and not lexicon.is_app_history_disabled(
                        profile.lexicon_path, evidence["app_id"]
                    ):
                        for wrong_span, term in edit_learning.extract_teacher_hotwords(
                            baseline, target, protected_terms=protected
                        ):
                            try:
                                profile.remember_hotword(term, alias=wrong_span, **evidence)
                            except ValueError:
                                continue
                            added.append({"alias": wrong_span, "term": term})
                        if teacher_source == "doubao-mac" and not updated["revised_text"]:
                            for wrong, right in edit_learning.extract_teacher_safe_corrections(
                                baseline, target, protected_terms=protected
                            ):
                                count = lexicon.observe_teacher_pair(
                                    profile.lexicon_path, wrong, right, **evidence
                                )
                                if count >= 2:
                                    profile.remember(wrong, right, **evidence)
                                    promoted.append({"original": wrong, "replacement": right})
                learn_result = {
                    "ok": True,
                    "mode": "hotwords",
                    "learned": None,
                    "learned_hotwords": added,
                    "learned_corrections": promoted,
                    "hotwords_count": len(self.profile.learned_hotwords),
                }
        return {"ok": True, "utterance": updated, "learn_result": learn_result}

    def suggest(self, payload: dict) -> dict:
        word = str(payload.get("word", "")).strip()
        context = str(payload.get("context", "")).strip()
        with self._lock:
            self._reload_if_needed()
            if not word:
                return {"word": "", "suggestions": [], "formatted": ""}
            suggestions = list(self.profile.suggestions(word, context))
            formatted = self.profile.format(word, final=False)
            if formatted and formatted != word and formatted not in suggestions:
                suggestions.insert(0, formatted)
            candidate_terms = tuple(dict.fromkeys((
                *self.profile.terms_for(context), *self.profile.personal_terms,
            )))
            index = PhoneticIndex(extra_terms=candidate_terms, learned=dict(self.profile.learned))
            for hit in index.suggest_for_word(word, min_score=0.72, limit=5):
                if hit.replacement not in suggestions:
                    suggestions.append(hit.replacement)
            if len(word) >= 2:
                hits = index.scan_sentence(
                    word, candidate_terms=candidate_terms, min_score=0.78, limit=20
                )
                context_hits = []
                for hit in hits:
                    left = max(0, word.find(hit.wrong_span) - 3)
                    start = word.find(hit.wrong_span)
                    if start < 0:
                        continue
                    end = start + len(hit.wrong_span)
                    local_context = (
                        word[left:start] + word[end:end + 3] + context[-256:]
                    )
                    ranked = self.profile.suggestions(hit.wrong_span, local_context)
                    rank = ranked.index(hit.replacement) + 1 if hit.replacement in ranked else len(ranked) + 1
                    context_hits.append((
                        hit.score + (0.12 / rank if rank <= len(ranked) else 0.0),
                        -len(hit.wrong_span), hit,
                    ))
                context_hits.sort(key=lambda row: (-row[0], row[1], row[2].replacement))
                for _, _, hit in context_hits:
                    revised = word.replace(hit.wrong_span, hit.replacement, 1)
                    if revised != word and revised not in suggestions:
                        suggestions.append(revised)
            return {"word": word, "suggestions": suggestions[:8], "formatted": formatted}

    def ai_correct(self, payload: dict) -> dict:
        original = str(payload.get("original") or payload.get("text") or "").strip()
        hint = str(payload.get("hint") or payload.get("context") or "").strip()
        if not original:
            raise ValueError("'original' is required.")
        with self._lock:
            self._reload_if_needed()
            learned = dict(self.profile.learned)
            manual_terms = tuple(self.profile.manual_corrections.values())
        index = PhoneticIndex(extra_terms=manual_terms, learned=learned)
        return smart_correct(
            original, hint=hint, phonetic_index=index,
            llm_config=self.llm_config if self.online_correction else None,
            search_fn=None if self.online_correction else lambda _: [],
        )

    @staticmethod
    def _strip_punct(text: str) -> str:
        return re.sub(r"[\s。，！？；：、,.!?;:\"'`~\-—_()（）【】]+", "", text or "")

    @staticmethod
    def _align_teacher_slice(query_text: str, full_baseline: str, full_teacher: str) -> str:
        if not query_text or not full_teacher:
            return ""
        if GatewayRuntime._strip_punct(query_text) == GatewayRuntime._strip_punct(full_baseline):
            return full_teacher
        pos = full_baseline.find(query_text)
        if pos < 0:
            return full_teacher
        end = pos + len(query_text)
        matcher = SequenceMatcher(None, full_baseline, full_teacher)
        mapped_start: int | None = None
        mapped_end: int | None = None
        for tag, i1, i2, j1, j2 in matcher.get_opcodes():
            if i2 < pos or i1 > end:
                continue
            if tag == "equal":
                s_off = max(0, pos - i1)
                e_off = min(i2 - i1, end - i1)
                cand_s = j1 + s_off
                cand_e = j1 + e_off
            else:
                cand_s = j1
                cand_e = j2
            mapped_start = cand_s if mapped_start is None else min(mapped_start, cand_s)
            mapped_end = cand_e if mapped_end is None else max(mapped_end, cand_e)
        if mapped_start is None or mapped_end is None or mapped_end <= mapped_start:
            return full_teacher
        sliced = full_teacher[mapped_start:mapped_end].strip()
        if not query_text[0] in _OUTER_PUNCT:
            sliced = sliced.lstrip(_OUTER_PUNCT)
        if not query_text[-1] in _OUTER_PUNCT:
            sliced = sliced.rstrip(_OUTER_PUNCT)
        return sliced.strip() or full_teacher

    def _find_matching_utterance(
        self, db_path: Path, text: str, utterance_id: str = ""
    ) -> tuple[dict | None, str]:
        clean_query = self._strip_punct(text)
        if not clean_query:
            return None, "empty"
        recent = utterances.list_utterances(db_path, limit=80)
        cutoff_ns = time_ns() - 2 * 3600 * 1_000_000_000
        recent = [item for item in recent if int(item.get("created_at", 0) or 0) >= cutoff_ns]

        def matches(item: dict) -> tuple[bool, bool]:
            base = item.get("final_text") or item.get("raw_text") or ""
            teacher = item.get("teacher_text") or ""
            clean_base = self._strip_punct(base)
            clean_teacher = self._strip_punct(teacher)
            exact = clean_query in {clean_base, clean_teacher}
            # A selected span is safe only when it occurs once in the stored transcript.
            span = (
                len(clean_query) >= 2
                and any(clean_query in candidate and candidate.count(clean_query) == 1
                        for candidate in (clean_base, clean_teacher) if candidate)
            )
            return exact, span

        if utterance_id:
            item = utterances.get_utterance(db_path, utterance_id)
            if item is None:
                return None, "id_not_found"
            exact, span = matches(item)
            if exact:
                return item, "id_exact"
            if span:
                return item, "id_span"
            # Never fall back to another utterance when a supplied ID disagrees with text.
            return None, "id_text_mismatch"

        exact_matches: list[dict] = []
        span_matches: list[dict] = []
        for item in recent:
            exact, span = matches(item)
            if exact:
                exact_matches.append(item)
            elif span:
                span_matches.append(item)
        # Exact unique matches are safe. Repeated identical sentences and overlapping
        # partial matches remain unassociated instead of silently selecting the newest row.
        if len(exact_matches) == 1:
            return exact_matches[0], "text_exact"
        if len(exact_matches) > 1:
            return None, "ambiguous"
        if len(span_matches) == 1:
            return span_matches[0], "text_span"
        if len(span_matches) > 1:
            return None, "ambiguous"
        return None, "not_found"

    def instant_candidates(self, payload: dict) -> dict:
        """Return post-final local phonetic candidates; optional archive replay is explicit."""
        original = str(payload.get("text") or payload.get("original") or "").strip()
        context = str(payload.get("context") or payload.get("hint") or "").strip()
        utterance_id = str(payload.get("utterance_id") or "").strip()
        run_doubao = bool(payload.get("run_doubao", False))
        run_wiki = bool(payload.get("run_wiki", True))
        if not original:
            return {
                "ok": True,
                "original": "",
                "utterance_id": "",
                "doubao_text": "",
                "doubao_status": "empty",
                "candidates": [],
                "learned_from_field_edit": None,
            }

        recent_voice = str(payload.get("recent_voice") or "").strip()
        app_id = str(payload.get("app_id") or "cyime-android").strip()

        db_path, audio_root = self._utterance_paths()
        matched, match_status = self._find_matching_utterance(
            db_path, original, utterance_id=utterance_id
        )
        learned_from_field_edit = None
        promoted_from_field_edit = None
        undone_rule = None
        if matched is None:
            probe_pairs = self._recent_voice_candidates(
                db_path, app_id=app_id, exclude_text=original, extra_text=recent_voice
            )
            learned_from_field_edit, promoted_from_field_edit, undone_rule, _ = self._process_post_voice_edit(
                edited_text=original,
                probe_pairs=probe_pairs,
                app_id=app_id,
                source="cyime-field-edit",
            )
        matched_id = matched["id"] if matched else ""
        teacher_text = (matched.get("teacher_text") or "").strip() if matched else ""
        doubao_status = "ambiguous" if match_status == "ambiguous" else "none"

        if run_doubao and matched and teacher_text:
            doubao_status = "cached"
        elif run_doubao and matched and matched.get("has_audio"):
            lock_path = self.settings_path.parent / "doubao-replay.lock"
            if teacher_text:
                pass
            elif run_doubao and int(matched.get("audio_ms", 0) or 0) <= 20_000:
                audio_path = audio_root / matched["audio_relpath"]
                if audio_path.is_file():
                    live_text, status = doubao_bridge.replay_wav_with_doubao(
                        audio_path.read_bytes(),
                        utt_id=matched_id,
                        lock_path=lock_path,
                        idle_abort=False,
                        min_idle_s=0.0,
                        wait_lock_seconds=4.0,
                    )
                    if live_text:
                        teacher_text = live_text
                        doubao_status = "live"
                        self.label_utterance(
                            matched_id,
                            {
                                "teacher_text": live_text,
                                "teacher_source": "doubao-mac",
                                "auto_learn": True,
                            },
                        )
                    else:
                        doubao_status = status
            else:
                doubao_status = "pending"
        elif not run_doubao and match_status not in ("ambiguous", "id_text_mismatch", "id_not_found"):
            # A candidates are based only on the final X-ASR text. External/companion
            # transcripts remain available to corpus review, not this live correction path.
            teacher_text = ""
            doubao_status = "not_requested"

        candidates: list[dict] = []
        seen: set[str] = {original}

        def _add_candidate(revised: str, *, wrong: str = "", right: str = "", reason: str) -> None:
            clean = revised.strip()
            if not clean or clean in seen:
                return
            seen.add(clean)
            candidates.append(
                {
                    "revised": clean,
                    "wrong": wrong,
                    "right": right,
                    "reason": reason,
                }
            )

        if matched and teacher_text:
            full_base = matched.get("final_text") or matched.get("raw_text") or original
            aligned = self._align_teacher_slice(original, full_base, teacher_text)
            if aligned and aligned != original:
                span_w, span_r = _span_diff(original, aligned)
                _add_candidate(aligned, wrong=span_w, right=span_r, reason="豆包对照")
            if teacher_text != original and teacher_text != aligned:
                _add_candidate(teacher_text, reason="豆包整句")

        with self._lock:
            self._reload_if_needed()
            profile = self.profile
            post_hit = find_post_final_suggestion(
                original,
                context,
                profile,
                max_tail_units=max(64, len(original.encode("utf-16-le")) // 2 + 8),
            )
        if post_hit:
            stripped = post_hit["typed"]
            idx = post_hit["idx"]
            tail_suffix = post_hit["tail_suffix"]
            wrong_span = post_hit["wrong"]
            for cand in post_hit["candidates"]:
                _add_candidate(
                    stripped[:idx] + cand + tail_suffix,
                    wrong=wrong_span,
                    right=cand,
                    reason="拼音候选",
                )

        sug = self.suggest({"word": original, "context": context})
        for item in sug.get("suggestions", ()):
            revised = str(item)
            span_w, span_r = _span_diff(original, revised)
            _add_candidate(revised, wrong=span_w, right=span_r, reason="个人词库")

        if run_wiki and self.online_correction:
            with self._lock:
                self._reload_if_needed()
                learned = dict(self.profile.learned)
                manual_terms = tuple(self.profile.manual_corrections.values())
            index = PhoneticIndex(extra_terms=manual_terms, learned=learned)
            smart = smart_correct(original, hint=context, phonetic_index=index, llm_config=self.llm_config)
            for item in smart.get("candidates", ()):
                _add_candidate(
                    str(item.get("revised", "")),
                    wrong=str(item.get("wrong", "")),
                    right=str(item.get("right", "")),
                    reason=str(item.get("reason", "联网/音近")),
                )

        return {
            "ok": True,
            "original": original,
            "utterance_id": matched_id,
            "match_status": match_status,
            "doubao_text": teacher_text,
            "doubao_status": doubao_status,
            "candidates": candidates[:8],
            "learned_from_field_edit": learned_from_field_edit,
            "promoted_from_field_edit": promoted_from_field_edit,
            "undone_rule": undone_rule,
        }

    def _recent_voice_candidates(
        self,
        db_path: Path,
        *,
        app_id: str,
        exclude_text: str,
        extra_text: str = "",
    ) -> list[tuple[str, str, str]]:
        """Collect recent 45s (id, raw_text, final_text) tuples, falling back to extra_text."""
        cutoff_ns = time_ns() - 45 * 1_000_000_000
        pairs: list[tuple[str, str, str]] = []
        seen_texts: set[str] = set()
        for item in utterances.list_utterances(db_path, limit=5):
            if int(item.get("created_at", 0) or 0) < cutoff_ns:
                continue
            if app_id and item.get("app_id") not in ("", app_id):
                continue
            raw_txt = (item.get("raw_text") or "").strip()
            final_txt = (item.get("final_text") or raw_txt).strip()
            if final_txt and final_txt != exclude_text:
                pairs.append((str(item.get("id") or ""), raw_txt or final_txt, final_txt))
                seen_texts.add(final_txt)
        if extra_text and extra_text != exclude_text and extra_text not in seen_texts:
            pairs.append(("", extra_text, extra_text))
        return pairs

    def _process_post_voice_edit(
        self,
        *,
        edited_text: str,
        probe_pairs: list[tuple[str, str, str]],
        app_id: str,
        source: str,
    ) -> tuple[dict | None, dict | None, dict | None, str]:
        """Handle auto-undo first, otherwise infer and record hotword/promoted rule."""
        def _reload():
            self.profile = self.profile_factory(self.settings_path)

        with self._lock:
            self._reload_if_needed()
            if not self.profile.learning_enabled or lexicon.is_app_history_disabled(
                self.profile.lexicon_path, app_id
            ):
                return None, None, None, ""
            for utt_id, raw_text, final_text in probe_pairs:
                try:
                    outcome = edit_learning.learn_from_post_voice_edit(
                        self.profile,
                        raw_text=raw_text,
                        final_text=final_text,
                        edited_text=edited_text,
                        utterance_id=utt_id,
                        app_id=app_id,
                        source=source,
                        reload_profile=_reload,
                    )
                except ValueError:
                    continue
                if outcome["undone"] is not None:
                    u = outcome["undone"]
                    print(f"[auto-undo] {u['original']} -> {u['replacement']}", flush=True)
                    if self.save_audio:
                        eval_cases.record_hard_case(
                            eval_cases.eval_cases_path(self.settings_path),
                            kind="auto_undo",
                            raw_text=raw_text,
                            final_text=final_text,
                            edited_text=edited_text,
                            wrong=u["original"],
                            right=u["replacement"],
                            app_id=app_id,
                            source=source,
                        )
                    return None, None, u, final_text
                if outcome["learned"] is not None:
                    l = outcome["learned"]
                    p = outcome["promoted"]
                    note = " (promoted)" if p else ""
                    print(f"[{source}] {l['alias']} -> {l['term']}{note}", flush=True)
                    if self.save_audio:
                        eval_cases.record_hard_case(
                            eval_cases.eval_cases_path(self.settings_path),
                            kind="post_voice_edit",
                            raw_text=raw_text,
                            final_text=final_text,
                            edited_text=edited_text,
                            wrong=l["alias"],
                            right=l["term"],
                            app_id=app_id,
                            source=source,
                        )
                    return l, p, None, final_text
        return None, None, None, ""

    def observe_commit(self, payload: dict) -> dict:
        """Observe a recent keyboard commit, undoing reverted rules or learning edits."""
        if not isinstance(payload, dict):
            raise ValueError("Observe payload must be a JSON object.")
        committed = str(payload.get("committed_text") or "").strip()
        previous = str(payload.get("previous_text") or "").strip()
        app_id = str(payload.get("app_id") or "").strip()
        if not committed:
            return {"ok": True, "learned_hotword": None, "promoted": None, "undone_rule": None}

        db_path, _ = self._utterance_paths()
        probe_pairs = self._recent_voice_candidates(
            db_path, app_id=app_id, exclude_text=committed, extra_text=previous
        )
        learned_hotword, promoted, undone_rule, voice_text = self._process_post_voice_edit(
            edited_text=committed,
            probe_pairs=probe_pairs,
            app_id=app_id,
            source="cyime-commit-watch",
        )
        resp = {
            "ok": True,
            "learned_hotword": learned_hotword,
            "promoted": promoted,
            "undone_rule": undone_rule,
        }
        if voice_text:
            resp["voice_text"] = voice_text
        return resp

    def get_lexicon(self) -> dict:
        with self._lock:
            self._reload_if_needed()
            return {
                "corrections": self.profile.learned,
                "manual_corrections": self.profile.manual_corrections,
                "entries": lexicon.list_entries(self.profile.lexicon_path),
                "events": lexicon.list_events(self.profile.lexicon_path, limit=50),
            }

    def get_lexicon_review(self) -> dict:
        with self._lock:
            self._reload_if_needed()
            entries = [e for e in lexicon.list_entries(self.profile.lexicon_path) if not e.get("disabled")]
            entry_by_term = {e["term"]: e for e in entries}
            rules_raw = lexicon.list_rules(self.profile.lexicon_path)
            rule_targets = {r["replacement"] for r in rules_raw}

            pending = []
            for entry in sorted(entries, key=lambda e: (-int(e.get("last_used_at", 0) or 0), -int(e.get("frequency", 1) or 1))):
                term = str(entry.get("term") or "")
                if not term or term in rule_targets:
                    continue
                aliases = [str(a) for a in (entry.get("aliases") or []) if str(a).strip()]
                alias = aliases[0] if aliases else ""
                pending.append(
                    {
                        "term": term,
                        "alias": alias,
                        "aliases": aliases,
                        "frequency": int(entry.get("frequency", 1) or 1),
                        "source": str(entry.get("source") or ""),
                        "can_promote": bool(alias and alias != term and len(alias) >= 2),
                    }
                )

            rules = []
            for r in rules_raw:
                entry = entry_by_term.get(r["replacement"], {})
                rules.append(
                    {
                        "original": r["original"],
                        "replacement": r["replacement"],
                        "frequency": int(entry.get("frequency", 1) or 1),
                        "source": str(entry.get("source") or ""),
                    }
                )

            archive = []
            for entry in sorted(entries, key=lambda e: (-int(e.get("last_used_at", 0) or 0), -int(e.get("frequency", 1) or 1))):
                term = str(entry.get("term") or "")
                aliases = [str(a) for a in (entry.get("aliases") or []) if str(a).strip()]
                archive.append(
                    {
                        "term": term,
                        "alias": aliases[0] if aliases else "",
                        "frequency": int(entry.get("frequency", 1) or 1),
                        "source": str(entry.get("source") or ""),
                        "is_rule": term in rule_targets,
                    }
                )

            return {
                "ok": True,
                "stats": {
                    "pending_count": len(pending),
                    "rules_count": len(rules),
                    "hotwords_count": len(entries),
                },
                "pending": pending[:20],
                "rules": rules[:20],
                "archive": archive[:24],
            }

    def review_lexicon(self, payload: dict) -> dict:
        if not isinstance(payload, dict):
            raise ValueError("Review payload must be a JSON object.")
        action = str(payload.get("action") or "").strip().lower()
        app_id = str(payload.get("app_id") or "cyime-android").strip()
        source = str(payload.get("source") or "cyime-review").strip() or "cyime-review"
        message = ""

        with self._lock:
            self._reload_if_needed()
            if action == "approve":
                term = str(payload.get("term") or "").strip()
                alias = str(payload.get("alias") or "").strip()
                if not term:
                    raise ValueError("'term' is required.")
                if alias and alias != term:
                    self.profile.remember(alias, term, app_id=app_id, source=source)
                    message = f"已确认规则：{alias} → {term}"
                else:
                    self.profile.remember_hotword(term, app_id=app_id, source=source)
                    message = f"已记住热词：{term}"
            elif action == "reject":
                term = str(payload.get("term") or "").strip()
                alias = str(payload.get("alias") or "").strip()
                if not term:
                    raise ValueError("'term' is required.")
                lexicon.remove_entry(self.profile.lexicon_path, term, alias=alias, app_id=app_id, source=source)
                ignore_cnt = lexicon.record_candidate_ignore(
                    self.profile.lexicon_path, term, app_id=app_id, source=source
                )
                self.profile = self.profile_factory(self.settings_path)
                message = f"已删除并记录忽略({ignore_cnt})：{term}"
            elif action == "undo":
                original = str(payload.get("original") or "").strip()
                replacement = str(payload.get("replacement") or "").strip()
                if not original:
                    raise ValueError("'original' is required.")
                lexicon.forget(
                    self.profile.lexicon_path,
                    original,
                    expected=replacement or None,
                    app_id=app_id,
                    source=source,
                    event_type="undo",
                    remove_alias=True,
                )
                self.profile = self.profile_factory(self.settings_path)
                message = f"已撤销规则：{original} → {replacement or ''}".rstrip(" →")
            else:
                raise ValueError(f"Unsupported review action: {action}")

        review = self.get_lexicon_review()
        review["action"] = action
        review["message"] = message
        return review

    def forget_term(self, payload: dict) -> dict:
        original = str(payload.get("original", "")).strip()
        expected = payload.get("expected")
        if not original:
            raise ValueError("'original' is required.")
        with self._lock:
            self._reload_if_needed()
            removed = self.profile.forget(
                original,
                expected=expected.strip() if isinstance(expected, str) and expected.strip() else None,
                app_id=str(payload.get("app_id", "")).strip(),
                source=str(payload.get("source", "api")).strip() or "api",
            )
            return {"ok": True, "removed": removed, "learned_count": len(self.profile.learned)}

    def rebuild_lexicon(self) -> dict:
        with self._lock:
            rebuilt = lexicon.rebuild_from_events(self.profile.lexicon_path)
            self.profile = self.profile_factory(self.settings_path)
            return {"ok": True, "learned_count": len(rebuilt), "corrections": rebuilt}

    def export_lexicon(self) -> dict:
        with self._lock:
            self._reload_if_needed()
            return lexicon.export_bundle(self.profile.lexicon_path)

    def import_lexicon(self, payload: dict) -> dict:
        replace = bool(payload.get("replace", False))
        bundle = payload.get("bundle", payload)
        with self._lock:
            lexicon.import_bundle(self.profile.lexicon_path, bundle, replace=replace)
            self.profile = self.profile_factory(self.settings_path)
            return {"ok": True, "learned_count": len(self.profile.learned)}

    def get_lexicon_stats(self) -> dict:
        with self._lock:
            self._reload_if_needed()
            db_path, _ = self._utterance_paths()
            stats = lexicon.personal_stats(self.profile.lexicon_path)
            stats["utterances"] = utterances.utterance_stats(db_path)
            stats["demo_data"] = False
            return stats

    def update_app_privacy(self, payload: dict) -> dict:
        app_id = str(payload.get("app_id", "")).strip()
        if not app_id:
            raise ValueError("'app_id' is required.")
        with self._lock:
            deleted = 0
            deleted_utterances = 0
            if "history_enabled" in payload:
                lexicon.set_app_history_enabled(
                    self.profile.lexicon_path, app_id, bool(payload["history_enabled"])
                )
            if payload.get("delete_history"):
                deleted = lexicon.delete_app_history(self.profile.lexicon_path, app_id)
                db_path, audio_root = self._utterance_paths()
                deleted_utterances = utterances.delete_app_utterances(db_path, audio_root, app_id)
            return {
                "ok": True,
                "app_id": app_id,
                "history_disabled": lexicon.is_app_history_disabled(self.profile.lexicon_path, app_id),
                "deleted_events": deleted,
                "deleted_utterances": deleted_utterances,
            }


def _personal_stats_html() -> str:
    """Zero-dependency local HTML statistics and privacy overview backed by live SQLite data."""
    return """<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>LocalDictation 个人语言统计与隐私控制</title>
<style>
body{font:1rem/1.55 system-ui;max-width:44rem;margin:1.5rem auto;padding:0 1rem;color:#1f2328}
.grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(8.5rem,1fr));gap:.75rem;margin:1rem 0}
.card{border:1px solid #d0d7de;border-radius:10px;padding:.75rem;background:#f6f8fa}
.num{font-size:1.5rem;font-weight:700}
table{width:100%;border-collapse:collapse;margin-top:.75rem}
th,td{text-align:left;padding:.45rem .5rem;border-bottom:1px solid #e5e7eb;font-size:.92rem}
.muted{color:#57606a;font-size:.9rem}
</style></head><body>
<h1>个人语言统计与隐私</h1>
<p class="muted">仅展示本机 SQLite 真实统计数据（无任何模拟或演示数据）。</p>
<label>访问密钥 <input id="k" type="password" placeholder="如服务设了密钥请填写" style="padding:4px 8px"></label>
<button id="refresh">刷新</button>
<div id="status" class="muted" style="margin:.75rem 0">加载中…</div>
<div id="metrics" class="grid"></div>
<h2>高频个人词条</h2>
<table><thead><tr><th>词条</th><th>别名</th><th>频次</th><th>状态</th></tr></thead><tbody id="terms"></tbody></table>
<h2>已停用历史记录的应用</h2>
<div id="ignored" class="muted">无</div>
<script>
const keyEl=document.getElementById('k');
function esc(s){return String(s||'').replace(/[&<>"]/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));}
async function load(){
  const st=document.getElementById('status');
  const h=keyEl.value.trim()?{'Authorization':'Bearer '+keyEl.value.trim()}:{};
  const r=await fetch('/v1/lexicon/stats',{headers:h,cache:'no-store'});
  if(!r.ok){st.textContent='无法读取（请核对访问密钥）';return;}
  const d=await r.json();
  st.textContent=d.total_terms?`共记录语音 ${Math.round((d.speech_audio_ms||0)/1000)} 秒`:'暂无本地学习数据，听写并纠错后会在此统计。';
  const items=[['总词条',d.total_terms||0],['已升自动规则',d.rules_count||0],['待审/候选热词',d.pending_count||0],['正向搭配线索',d.context_pos_count||0],['拒改边界线索',d.context_neg_count||0],['撤销次数',(d.event_counts||{}).undo||0]];
  document.getElementById('metrics').innerHTML=items.map(([k,v])=>`<div class="card"><div class="num">${esc(v)}</div><div>${esc(k)}</div></div>`).join('');
  document.getElementById('terms').innerHTML=(d.top_terms||[]).map(t=>`<tr><td>${esc(t.term)}</td><td>${esc((t.aliases||[]).join(' / ')||'—')}</td><td>${esc(t.frequency)}</td><td>${t.is_rule?'规则':'候选'}</td></tr>`).join('')||'<tr><td colspan="4" class="muted">暂无词条</td></tr>';
  document.getElementById('ignored').textContent=(d.ignored_apps||[]).length?d.ignored_apps.join(', '):'无';
}
document.getElementById('refresh').onclick=load;
keyEl.onchange=load;
load();
</script></body></html>"""


def _read_exact(sock, count: int) -> bytes:
    buf = bytearray()
    while len(buf) < count:
        chunk = sock.recv(count - len(buf))
        if not chunk:
            raise EOFError("WebSocket closed prematurely")
        buf.extend(chunk)
    return bytes(buf)


def ws_recv_frame(sock) -> tuple[int, bytes]:
    """Read one RFC 6455 frame and return (opcode, unmasked_payload)."""
    head = _read_exact(sock, 2)
    opcode = head[0] & 0x0F
    masked = bool(head[1] & 0x80)
    length = head[1] & 0x7F
    if length == 126:
        length = struct.unpack("!H", _read_exact(sock, 2))[0]
    elif length == 127:
        length = struct.unpack("!Q", _read_exact(sock, 8))[0]
    if length > MAX_AUDIO_BYTES:
        raise ValueError("WebSocket frame too large")
    mask_key = _read_exact(sock, 4) if masked else b""
    payload = _read_exact(sock, length)
    if masked:
        payload = bytes(b ^ mask_key[i & 3] for i, b in enumerate(payload))
    return opcode, payload


def ws_send_frame(sock, opcode: int, payload: bytes = b"") -> None:
    """Send one unmasked server-to-client RFC 6455 frame."""
    header = bytearray([0x80 | (opcode & 0x0F)])
    length = len(payload)
    if length < 126:
        header.append(length)
    elif length < 65536:
        header.append(126)
        header.extend(struct.pack("!H", length))
    else:
        header.append(127)
        header.extend(struct.pack("!Q", length))
    sock.sendall(bytes(header) + payload)


def ws_send_json(sock, data: dict) -> None:
    ws_send_frame(sock, 0x1, json.dumps(data, ensure_ascii=False).encode("utf-8"))


def create_server(
    host: str,
    port: int,
    runtime: GatewayRuntime,
) -> ThreadingHTTPServer:
    """Create a ThreadingHTTPServer bound to (host, port) backed by runtime."""

    if not runtime.api_key.strip():
        try:
            loopback = ip_address(host).is_loopback
        except ValueError:
            loopback = host.lower() == "localhost"
        if not loopback:
            raise ValueError("Binding outside loopback requires --api-key or LOCAL_DICTATION_API_KEY.")

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, format: str, *args) -> None:  # noqa: A002
            return

        def _send_json(self, status: int, data: dict) -> None:
            raw = json.dumps(data, ensure_ascii=False).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(raw)

        def _send_text(self, status: int, text: str) -> None:
            raw = text.encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "text/plain; charset=utf-8")
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(raw)

        def _send_bytes(self, status: int, content_type: str, raw: bytes) -> None:
            self.send_response(status)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(raw)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            self.wfile.write(raw)

        def _read_body(self, limit: int) -> bytes:
            raw_len = self.headers.get("Content-Length")
            if raw_len is None:
                raise ValueError("Missing Content-Length header.")
            length = int(raw_len)
            if length < 0 or length > limit:
                raise ValueError(f"Request body too large ({length} bytes).")
            return self.rfile.read(length)

        def _read_json(self) -> dict:
            raw = self._read_body(MAX_JSON_BYTES)
            if not raw:
                return {}
            data = json.loads(raw.decode("utf-8"))
            if not isinstance(data, dict):
                raise ValueError("JSON body must be an object.")
            return data

        def _check_auth(self) -> bool:
            if runtime.authorize(self.headers):
                return True
            self._send_json(401, {"error": {"message": "Invalid API key", "code": "unauthorized"}})
            self.close_connection = True
            return False

        def _handle_ws_stream(self, query_params: dict) -> None:
            ws_key = self.headers.get("Sec-WebSocket-Key", "").strip()
            if not ws_key:
                self._send_json(400, {"error": {"message": "Missing Sec-WebSocket-Key"}})
                return
            accept = base64.b64encode(
                hashlib.sha1((ws_key + _WS_GUID).encode("ascii")).digest()
            ).decode("ascii")
            self.send_response(101, "Switching Protocols")
            self.send_header("Upgrade", "websocket")
            self.send_header("Connection", "Upgrade")
            self.send_header("Sec-WebSocket-Accept", accept)
            self.end_headers()
            self.close_connection = True

            language = (query_params.get("language") or ["zh"])[0]
            context = (query_params.get("context") or [""])[0]
            app_id = (query_params.get("app_id") or [""])[0]
            mode = (query_params.get("mode") or [""])[0].strip().lower()
            with runtime._lock:
                runtime._reload_if_needed()
                profile = runtime.profile
                hotwords = profile.session_terms_for_app(
                    context, "code.exe" if mode == "code" else ""
                )
            session = runtime.provider.open_session(hotwords=hotwords, language=language)
            dictation = Dictation(session)
            pcm_bytes = 0
            pcm_buffer = bytearray()
            chunks = 0
            first_signal_ms = None
            started = perf_counter()
            last_partial = ""
            finished = False
            sock = self.connection

            try:
                while True:
                    opcode, payload = ws_recv_frame(sock)
                    if opcode == 0x8:  # close
                        break
                    if opcode == 0x9:  # ping
                        ws_send_frame(sock, 0xA, payload)
                        continue
                    if opcode == 0x2:  # binary PCM16LE
                        if not payload:
                            continue
                        chunks += 1
                        if first_signal_ms is None and any(b != 0 for b in payload):
                            first_signal_ms = pcm_bytes * 1000 // (SAMPLE_RATE * 2)
                        pcm_bytes += len(payload)
                        if len(pcm_buffer) + len(payload) <= MAX_AUDIO_BYTES:
                            pcm_buffer.extend(payload)
                        update = dictation.feed(payload)
                        if update:
                            formatted = profile.format(update.text, final=False)
                            if formatted != last_partial:
                                last_partial = formatted
                                ws_send_json(sock, {"type": "partial", "text": formatted})
                    elif opcode == 0x1:  # text control JSON
                        msg = json.loads(payload.decode("utf-8")) if payload else {}
                        msg_type = msg.get("type") if isinstance(msg, dict) else ""
                        if msg_type == "cancel":
                            finished = True
                            break
                        if msg_type == "finish":
                            result = dictation.finish()
                            elapsed = perf_counter() - started
                            final_text, _swaps = runtime._finalize_text(result.text, profile, app_id=app_id)
                            duration = pcm_bytes / (SAMPLE_RATE * 2)
                            audio_ms = round(duration * 1000)
                            decode_ms = round(elapsed * 1000)
                            if profile.learning_enabled and result.text:
                                lexicon.record_event(
                                    profile.lexicon_path,
                                    "transcribe",
                                    result.text,
                                    final_text,
                                    app_id=app_id,
                                    source="gateway-ws",
                                    asr_provider=runtime.provider.name,
                                    audio_ms=audio_ms,
                                    decode_ms=decode_ms,
                                )
                            utt_id = runtime.record_utterance(
                                pcm=bytes(pcm_buffer),
                                raw_text=result.text,
                                final_text=final_text,
                                app_id=app_id,
                                asr_provider=runtime.provider.name,
                                asr_model=runtime.provider.model_id,
                                hotword_count=len(hotwords),
                                audio_ms=audio_ms,
                                decode_ms=decode_ms,
                            )
                            print(
                                f"[ws] chunks={chunks} audio_ms={audio_ms} "
                                f"first_nonzero_ms={first_signal_ms} decode_ms={round(elapsed * 1000, 1)}",
                                flush=True,
                            )
                            ws_send_json(
                                sock,
                                {
                                    "type": "final",
                                    "utterance_id": utt_id,
                                    "text": final_text,
                                    "raw_text": result.text,
                                    "audio_s": round(duration, 3),
                                    "decode_ms": round(elapsed * 1000, 1),
                                },
                            )
                            finished = True
                            break
                if not finished and pcm_bytes > 0:
                    result = dictation.finish()
                    final_text, _swaps = runtime._finalize_text(result.text, profile, app_id=app_id)
                    duration = pcm_bytes / (SAMPLE_RATE * 2)
                    utt_id = runtime.record_utterance(
                        pcm=bytes(pcm_buffer),
                        raw_text=result.text,
                        final_text=final_text,
                        app_id=app_id,
                        asr_provider=runtime.provider.name,
                        asr_model=runtime.provider.model_id,
                        hotword_count=len(hotwords),
                        audio_ms=round(duration * 1000),
                    )
                    ws_send_json(
                        sock,
                        {"type": "final", "utterance_id": utt_id, "text": final_text, "raw_text": result.text},
                    )
                ws_send_frame(sock, 0x8, b"")
            except (EOFError, OSError):
                return
            except (ValueError, json.JSONDecodeError, RuntimeError) as error:
                try:
                    ws_send_json(sock, {"type": "error", "message": str(error)})
                    ws_send_frame(sock, 0x8, b"")
                except OSError:
                    pass
        def do_GET(self) -> None:  # noqa: N802
            parsed = urlparse(self.path)
            path = parsed.path
            query_params = parse_qs(parsed.query)
            if path in ("/healthz", "/v1/health"):
                self._send_json(200, runtime.health() if runtime.authorize(self.headers) else {"ok": True})
                return
            if path == "/lexicon-transfer":
                self._send_bytes(200, "text/html; charset=utf-8", """<!doctype html>
<html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>下载 LocalDictation 个人词库</title>
<body style="font:1rem system-ui;max-width:32rem;margin:2rem auto;padding:0 1rem">
<h1>下载个人词库</h1>
<p>将下载热词、别名和纠错规则。可带到离线 Windows 导入。</p>
<form id="download">
<label>服务访问密钥（如已设置） <input id="key" type="password" autocomplete="off"></label>
<p><button>下载词库文件</button></p>
</form>
<p id="status" role="status"></p>
<script>
document.getElementById('download').addEventListener('submit', async (event) => {
  event.preventDefault();
  const key = document.getElementById('key').value.trim();
  const status = document.getElementById('status');
  status.textContent = '正在准备词库';
  try {
    const response = await fetch('/v1/lexicon/transfer', {
      headers: key ? {'Authorization': 'Bearer ' + key} : {}, cache: 'no-store'
    });
    if (response.status === 401) throw new Error('请检查服务访问密钥');
    if (!response.ok) throw new Error('下载失败，请检查家庭服务是否正常');
    const url = URL.createObjectURL(await response.blob());
    const link = document.createElement('a');
    link.href = url;
    link.download = 'localdictation-lexicon.json';
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60000);
    status.textContent = '词库文件已交给浏览器下载';
  } catch (error) {
    status.textContent = error.message;
  }
});
</script></body></html>""".encode("utf-8"))
                return
            if path == "/v1/lexicon/transfer":
                if not self._check_auth():
                    return
                with runtime._lock:
                    data = lexicon_transfer.export_file(runtime.profile.lexicon_path)
                self.send_response(200)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Content-Disposition", f'attachment; filename="{lexicon_transfer.FILENAME}"')
                self.send_header("Cache-Control", "no-store")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
                return
            if path in ("/lexicon-stats", "/lexicon-stats/"):
                self._send_bytes(
                    200,
                    "text/html; charset=utf-8",
                    _personal_stats_html().encode("utf-8"),
                )
                return
            if path in ("/corpus", "/corpus/"):
                self._send_bytes(
                    200,
                    "text/html; charset=utf-8",
                    utterances.corpus_workbench_html().encode("utf-8"),
                )
                return
            if path in ("/plugins", "/plugins/"):
                dist_dir = Path(__file__).resolve().parent.parent / "dist" / "cyime-plugins"
                files = sorted(dist_dir.glob("*.xipk")) if dist_dir.is_dir() else []
                links = "".join(
                    f'<li><a href="/plugins/{html.escape(f.name)}">{html.escape(f.name)}</a> '
                    f'({f.stat().st_size // 1024} KB)</li>'
                    for f in files
                ) or "<li>暂无打包文件</li>"
                page = (
                    "<!doctype html><meta charset='utf-8'><meta name='viewport' content='width=device-width,initial-scale=1'>"
                    "<h2>LocalDictation CyIME 插件下载</h2>"
                    f"<ul>{links}</ul>"
                    "<p>下载 .xipk 后直接在 CyIME 插件管理里导入覆盖即可。</p>"
                )
                self._send_bytes(200, "text/html; charset=utf-8", page.encode("utf-8"))
                return
            if path.startswith("/plugins/") and path.endswith(".xipk"):
                name = Path(path).name
                target = Path(__file__).resolve().parent.parent / "dist" / "cyime-plugins" / name
                if target.is_file():
                    self._send_bytes(200, "application/octet-stream", target.read_bytes())
                else:
                    self._send_json(404, {"error": {"message": f"Plugin not found: {name}"}})
                return
            if not self._check_auth():
                return
            if path == "/v1/audio/stream" and self.headers.get("Upgrade", "").lower() == "websocket":
                self._handle_ws_stream(query_params)
                return
            if path == "/v1/lexicon":
                self._send_json(200, runtime.get_lexicon())
            elif path == "/v1/lexicon/review":
                self._send_json(200, runtime.get_lexicon_review())
            elif path == "/v1/lexicon/stats":
                self._send_json(200, runtime.get_lexicon_stats())
            elif path == "/v1/lexicon/export":
                self._send_json(200, runtime.export_lexicon())
            elif path == "/v1/utterances":
                status_filter = (query_params.get("status") or [""])[0]
                cat_filter = (query_params.get("error_category") or [""])[0]
                raw_limit = (query_params.get("limit") or ["50"])[0]
                try:
                    limit = int(raw_limit)
                except ValueError:
                    limit = 50
                self._send_json(
                    200,
                    runtime.list_utterances(
                        status=status_filter,
                        error_category=cat_filter,
                        limit=limit,
                    ),
                )
            elif path == "/v1/utterances/stats":
                self._send_json(200, runtime.get_utterance_stats())
            elif path.startswith("/v1/utterances/") and path.endswith("/audio"):
                utt_id = path[len("/v1/utterances/") : -len("/audio")].strip("/")
                try:
                    self._send_bytes(200, "audio/wav", runtime.get_utterance_audio_bytes(utt_id))
                except FileNotFoundError as error:
                    self._send_json(404, {"error": {"message": str(error)}})
            else:
                self._send_json(404, {"error": {"message": f"Not found: {path}"}})

        def do_POST(self) -> None:  # noqa: N802
            path = self.path.split("?", 1)[0]
            if not self._check_auth():
                return
            try:
                if path in ("/v1/audio/transcriptions", "/audio/transcriptions"):
                    content_type = self.headers.get("Content-Type", "")
                    if "multipart/form-data" in content_type.lower():
                        fields, files = parse_multipart_form(content_type, self._read_body(MAX_AUDIO_BYTES))
                        wav_bytes = files.get("file")
                        if not wav_bytes:
                            raise ValueError("Missing multipart 'file' audio field.")
                        language = fields.get("language", "zh")
                        context = fields.get("prompt", "") or fields.get("context", "")
                        response_format = fields.get("response_format", "json")
                        app_id = fields.get("app_id", "")
                    else:
                        data = self._read_json()
                        audio_b64 = data.get("audio_base64") or data.get("audio") or ""
                        if not isinstance(audio_b64, str) or not audio_b64.strip():
                            raise ValueError("Missing 'audio_base64' or 'audio' field.")
                        if audio_b64.startswith("data:") and "," in audio_b64:
                            audio_b64 = audio_b64.split(",", 1)[1]
                        wav_bytes = base64.b64decode(audio_b64)
                        language = str(data.get("language", "zh"))
                        context = str(data.get("prompt", "") or data.get("context", ""))
                        response_format = str(data.get("response_format", "json"))
                        app_id = str(data.get("app_id", ""))
                    result = runtime.transcribe_wav(
                        wav_bytes,
                        language=language,
                        context=context,
                        app_id=app_id,
                    )
                    if response_format == "text":
                        self._send_text(200, result["text"])
                    else:
                        self._send_json(200, result)
                    return

                payload = self._read_json()
                if path == "/v1/corrections":
                    self._send_json(200, runtime.submit_correction(payload))
                elif path == "/v1/suggestions":
                    self._send_json(200, runtime.suggest(payload))
                elif path == "/v1/ai-correct":
                    self._send_json(200, runtime.ai_correct(payload))
                elif path == "/v1/instant-candidates":
                    self._send_json(200, runtime.instant_candidates(payload))
                elif path == "/v1/observe-commit":
                    self._send_json(200, runtime.observe_commit(payload))
                elif path == "/v1/lexicon/forget":
                    self._send_json(200, runtime.forget_term(payload))
                elif path == "/v1/lexicon/review":
                    self._send_json(200, runtime.review_lexicon(payload))
                elif path == "/v1/lexicon/rebuild":
                    self._send_json(200, runtime.rebuild_lexicon())
                elif path == "/v1/lexicon/import":
                    self._send_json(200, runtime.import_lexicon(payload))
                elif path == "/v1/privacy/app":
                    self._send_json(200, runtime.update_app_privacy(payload))
                elif path.startswith("/v1/utterances/") and path.endswith("/label"):
                    utt_id = path[len("/v1/utterances/") : -len("/label")].strip("/")
                    self._send_json(200, runtime.label_utterance(utt_id, payload))
                else:
                    self._send_json(404, {"error": {"message": f"Not found: {path}"}})
            except (ValueError, json.JSONDecodeError) as error:
                self._send_json(400, {"error": {"message": str(error)}})
            except (OSError, RuntimeError) as error:
                self._send_json(502, {"error": {"message": str(error)}})

    ThreadingHTTPServer.allow_reuse_address = True
    return ThreadingHTTPServer((host, port), Handler)
