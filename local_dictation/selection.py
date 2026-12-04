"""Read F9's selected text and screen anchor before LocalDictation takes focus."""

from base64 import b64encode
from dataclasses import dataclass
import json
import os
from pathlib import Path
import subprocess
import sys

if sys.platform == "win32":
    from .clipboard_selection import copy_selected_text
    from .win32 import NativeEditGuard, PasswordControl, cursor_pos, focused_target


@dataclass(frozen=True)
class Selection:
    text: str = ""
    nearby: str = ""
    notice: str = ""
    replacement: str = ""
    native_guard: object | None = None
    left_context: str = ""
    right_context: str = ""
    rect: tuple[int, int, int, int] | None = None
    target: tuple | None = None


_uia_query = r"""
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$element = [System.Windows.Automation.AutomationElement]::FocusedElement
if ($null -eq $element) { exit 0 }
if ($element.Current.IsPassword) { exit 3 }
$pattern = $null
if (-not $element.TryGetCurrentPattern([System.Windows.Automation.TextPattern]::Pattern, [ref]$pattern)) {
    exit 0
}
$ranges = $pattern.GetSelection()
if ($ranges.Length -ne 1) { exit 0 }
$text = $ranges[0].GetText(512)
$rect = $null
try {
    $rects = $ranges[0].GetBoundingRectangles()
    if ($rects -and $rects.Length -ge 1) {
        $r = $rects[0]
        if (-not [double]::IsInfinity($r.Left) -and -not [double]::IsNaN($r.Left) -and ($r.Width -gt 0 -or $r.Height -gt 0)) {
            $rect = @([int][Math]::Round($r.Left), [int][Math]::Round($r.Top), [int][Math]::Round($r.Width), [int][Math]::Round($r.Height))
        }
    }
} catch {}
$payload = @{ text = $text; rect = $rect } | ConvertTo-Json -Compress
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
[Console]::Write($payload)
"""
_encoded_query = b64encode(_uia_query.encode("utf-16-le")).decode("ascii")


def parse_uia_selection(raw: str) -> tuple[str, tuple[int, int, int, int] | None]:
    """Parse JSON (or legacy plain text) emitted by the UIA PowerShell helper."""
    if not raw or not raw.strip():
        return "", None
    stripped = raw.strip()
    if stripped.startswith("{"):
        try:
            payload = json.loads(stripped)
            if isinstance(payload, dict):
                text = str(payload.get("text") or "")
                raw_rect = payload.get("rect")
                rect = None
                if isinstance(raw_rect, list) and len(raw_rect) == 4:
                    try:
                        x, y, w, h = (int(v) for v in raw_rect)
                        if w > 0 or h > 0:
                            rect = (x, y, max(1, w), max(1, h))
                    except (TypeError, ValueError):
                        rect = None
                return text[:512], rect
        except ValueError:
            pass
    return raw[:512], None


def _cursor_anchor() -> tuple[int, int, int, int] | None:
    if sys.platform != "win32":
        return None
    pos = cursor_pos()
    if pos is None:
        return None
    return (int(pos[0]), int(pos[1]), 1, 18)


def read_selection(target, clipboard_owner=None):
    if not target or focused_target() != target:
        return Selection()
    try:
        native = NativeEditGuard.open(target[1])
        if native and (text := native.selected_text()).strip():
            left, right = native.nearby_parts()
            rect = native.selection_rect() or _cursor_anchor()
            return Selection(
                text[:512], left + right, native_guard=native,
                left_context=left, right_context=right,
                rect=rect, target=target,
            )
    except PasswordControl:
        return Selection()
    except RuntimeError:
        pass

    # A bounded child process isolates an accessibility provider that hangs.
    powershell = Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32" / "WindowsPowerShell" / "v1.0" / "powershell.exe"
    try:
        result = subprocess.run([str(powershell), "-NoProfile", "-NonInteractive", "-EncodedCommand", _encoded_query],
                                capture_output=True, encoding="utf-8", errors="replace", timeout=1.6,
                                creationflags=subprocess.CREATE_NO_WINDOW)
    except (OSError, subprocess.TimeoutExpired):
        result = None
    if focused_target() != target or (result and result.returncode == 3):
        return Selection()
    if result and result.returncode == 0 and result.stdout.strip():
        text, rect = parse_uia_selection(result.stdout)
        if text.strip():
            return Selection(text[:512], rect=rect or _cursor_anchor(), target=target)
    selected, notice = copy_selected_text(target, clipboard_owner)
    return Selection(selected if selected.strip() else "", notice=notice,
                     rect=_cursor_anchor(), target=target)
