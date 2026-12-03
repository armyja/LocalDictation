"""Read F9's selected text before LocalDictation takes focus."""

from base64 import b64encode
from dataclasses import dataclass
import os
from pathlib import Path
import subprocess

from .clipboard_selection import copy_selected_text
from .win32 import NativeEditGuard, PasswordControl, focused_target


@dataclass(frozen=True)
class Selection:
    text: str = ""
    nearby: str = ""
    notice: str = ""
    replacement: str = ""
    native_guard: object | None = None
    left_context: str = ""
    right_context: str = ""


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
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
[Console]::Write($text)
"""
_encoded_query = b64encode(_uia_query.encode("utf-16-le")).decode("ascii")


def read_selection(target, clipboard_owner=None):
    if not target or focused_target() != target:
        return Selection()
    try:
        native = NativeEditGuard.open(target[1])
        if native and (text := native.selected_text()).strip():
            left, right = native.nearby_parts()
            return Selection(
                text[:512], left + right, native_guard=native,
                left_context=left, right_context=right,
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
        return Selection(result.stdout[:512])
    selected, notice = copy_selected_text(target, clipboard_owner)
    return Selection(selected if selected.strip() else "", notice=notice)
