"""Protocol and safety checks for the MyGo floating F9 correction bar."""

from dataclasses import dataclass
from typing import Callable


def build_correction_init(selection, personalization) -> dict:
    """Build the initial stdin JSON payload for `LocalDictationSettings.exe --correction`."""
    wrong = (selection.text or "").strip()
    candidates = list(personalization.suggestions(wrong, selection.nearby)) if wrong else []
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
        "rect": rect,
        "has_rect": selection.rect is not None,
    }


@dataclass
class CorrectionSession:
    """Coordinate live requests from the MyGo floating correction bar with focus guards."""

    selection: object
    personalization: object
    apply_native: Callable[[object, str, str], None]
    apply_sendinput: Callable[[str, Callable[[], bool]], None]
    is_target_focused: Callable[[], bool]
    is_dialog_focused: Callable[[], bool]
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
            if self.selection.native_guard is not None:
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
                self.apply_sendinput(right, self.is_target_focused)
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

    def _remember(self, wrong: str, right: str) -> None:
        left = (self.selection.left_context or "")[-256:]
        right_ctx = (self.selection.right_context or "")[:256]
        self.personalization.remember(
            wrong,
            right,
            source="windows-f9",
            original_text=left + wrong + right_ctx,
            revised_text=left + right + right_ctx,
        )
