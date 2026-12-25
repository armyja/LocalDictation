"""Protocol, post-final detection, and safety checks for the MyGo floating correction bar."""

from dataclasses import dataclass
from typing import Callable

from .phonetic import PhoneticIndex


def find_post_final_suggestion(
    typed: str,
    context: str,
    personalization,
    *,
    max_tail_units: int = 24,
) -> dict | None:
    """Detect one high-confidence near-homophone span near the end of finalized text."""
    text = (typed or "").strip()
    if len(text) < 2:
        return None
    full_context = (context or "") + " " + text
    candidate_terms = tuple(dict.fromkeys((
        *personalization.terms_for(full_context),
        *personalization.personal_terms,
        *personalization.learned_hotwords,
    )))
    index = PhoneticIndex(extra_terms=candidate_terms, learned=dict(personalization.learned))
    hits = index.scan_sentence(text, candidate_terms=candidate_terms, min_score=0.78, limit=8)
    for hit in hits:
        wrong = hit.wrong_span.strip()
        if len(wrong) < 2 or text.count(wrong) != 1:
            continue
        idx = text.index(wrong)
        tail = text[idx:]
        tail_units = len(tail.encode("utf-16-le")) // 2
        if tail_units > max_tail_units:
            continue
        candidates = list(personalization.suggestions(wrong, full_context))
        if not candidates or candidates[0] == wrong:
            continue
        top = candidates[0]
        known_pair = (
            wrong in personalization.alias_candidates
            or wrong in personalization.learned
            or top.casefold() in (context or "").casefold()
        )
        if not known_pair and hit.score < 0.85:
            continue
        return {
            "wrong": wrong,
            "candidates": candidates,
            "idx": idx,
            "tail_units": tail_units,
            "tail_suffix": text[idx + len(wrong):],
            "typed": text,
        }
    return None


def build_correction_init(
    selection,
    personalization,
    *,
    candidates_override: list[str] | None = None,
    title_prefix: str = "",
    hide_expand: bool = False,
    auto_dismiss_ms: int = 0,
) -> dict:
    """Build the initial stdin JSON payload for `LocalDictationSettings.exe --correction`."""
    wrong = (selection.text or "").strip()
    candidates = (
        list(candidates_override)
        if candidates_override is not None
        else (list(personalization.suggestions(wrong, selection.nearby)) if wrong else [])
    )
    personal_terms = sorted(personalization.personal_terms, key=str.casefold)
    if selection.native_guard is not None and wrong:
        replace_mode = "native"
    elif wrong and selection.target is not None:
        replace_mode = "sendinput"
    else:
        replace_mode = "none"
    rect = list(selection.rect) if selection.rect else [0, 0, 0, 0]
    return {
        "action": "init",
        "wrong": wrong,
        "right": selection.replacement or "",
        "candidates": candidates,
        "personal_terms": personal_terms,
        "notice": selection.notice or "",
        "replace_mode": replace_mode,
        "title_prefix": title_prefix,
        "hide_expand": hide_expand,
        "auto_dismiss_ms": auto_dismiss_ms,
        "rect": rect,
        "has_rect": selection.rect is not None,
    }


@dataclass
class CorrectionSession:
    """Coordinate live requests from the MyGo floating correction bar with focus guards."""

    selection: object
    personalization: object
    apply_native: Callable[[object, str, str], None]
    apply_sendinput: Callable[[int, str, Callable[[], bool]], None]
    is_target_focused: Callable[[], bool]
    is_dialog_focused: Callable[[], bool]
    post_final: dict | None = None
    apply_native_tail: Callable[[str, str, Callable[[], bool]], None] | None = None
    activated: bool = False

    def handle_request(self, request: dict) -> tuple[dict | None, str | None]:
        action = request.get("action")
        if action == "expand":
            self.activated = True
            return None, None
        if action == "cancel":
            return {"action": "close", "close": True}, "ready"
        if action == "suggest":
            wrong = str(request.get("wrong") or "").strip()
            candidates = list(self.personalization.suggestions(wrong, self.selection.nearby)) if wrong else []
            return {"action": "suggest_reply", "candidates": candidates}, None

        wrong = str(request.get("wrong") or "").strip()
        right = str(request.get("right") or "").strip()
        if not wrong or not right or wrong == right:
            return {"action": "apply_result", "error": "原词和正确词都要填写，且内容不能相同。"}, None

        if action == "remember_only":
            try:
                self._remember(wrong, right)
            except (OSError, ValueError) as error:
                return {"action": "apply_result", "error": str(error)}, None
            return {"action": "apply_result", "close": True}, "已记入个人词库；未修改原文"

        if action != "apply":
            return None, None

        remember = bool(request.get("remember"))
        activated = bool(request.get("activated")) or self.activated
        applied = False
        try:
            if self.post_final is not None:
                applied = self._apply_post_final(wrong, right, activated)
            elif self.selection.native_guard is not None:
                if activated:
                    if not self.is_dialog_focused():
                        raise RuntimeError("焦点已离开纠错窗口，已取消替换")
                elif not self.is_target_focused():
                    raise RuntimeError("目标输入框焦点已变化，已取消替换")
                self.apply_native(self.selection, wrong, right)
                applied = True
            elif self.selection.target is not None and wrong == (self.selection.text or "").strip():
                if activated:
                    raise RuntimeError("手动编辑会切走原窗口焦点，无法安全回写；请点“记住供以后使用”")
                if not self.is_target_focused():
                    raise RuntimeError("目标输入框焦点已变化，已取消替换")
                self.apply_sendinput(0, right, self.is_target_focused)
                applied = True
            else:
                raise RuntimeError("当前输入框不支持直接替换；请点“记住供以后使用”")

            if remember:
                self._remember(wrong, right)
        except (OSError, ValueError) as error:
            if applied:
                return {"action": "apply_result", "close": True}, "本次已改正；保存词库失败"
            return {"action": "apply_result", "error": str(error)}, None
        except RuntimeError as error:
            return {"action": "apply_result", "error": str(error)}, None

        status = "本次已改正，并记入个人词库" if remember else "本次已改正；没有写入个人词库"
        return {"action": "apply_result", "close": True}, status

    def _apply_post_final(self, wrong: str, right: str, activated: bool) -> bool:
        info = self.post_final
        if wrong != info["wrong"] or activated:
            raise RuntimeError("已切换编辑状态，请点“记住供以后使用”")
        if not self.is_target_focused():
            raise RuntimeError("目标输入框焦点已变化，已取消替换")
        if self.selection.native_guard is not None and self.apply_native_tail is not None:
            typed = info["typed"]
            idx = info["idx"]
            updated = typed[:idx] + right + info["tail_suffix"]
            self.apply_native_tail(typed, updated, self.is_target_focused)
            return True
        self.apply_sendinput(info["tail_units"], right + info["tail_suffix"], self.is_target_focused)
        return True

    def _remember(self, wrong: str, right: str) -> None:
        if self.post_final is not None:
            typed = self.post_final["typed"]
            idx = self.post_final["idx"]
            original_text = typed
            revised_text = typed[:idx] + right + self.post_final["tail_suffix"]
        else:
            left = (self.selection.left_context or "")[-256:]
            right_ctx = (self.selection.right_context or "")[:256]
            original_text = left + wrong + right_ctx
            revised_text = left + right + right_ctx
        self.personalization.remember(
            wrong,
            right,
            source="windows-correction",
            original_text=original_text,
            revised_text=revised_text,
        )
