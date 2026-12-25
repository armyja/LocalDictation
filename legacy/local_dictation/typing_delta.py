"""Plan suffix-only edits to text already emitted by this dictation."""

from os.path import commonprefix
from unicodedata import category, normalize


def typing_delta(previous: str, transcript: str) -> tuple[int, str, str]:
    text = normalize("NFC", "".join(" " if category(char) in {"Cc", "Cs", "Zl", "Zp"} else char
                                    for char in transcript))
    prefix = len(commonprefix((previous, text)))
    removed = previous[prefix:]
    # Editors disagree about how many Backspaces erase complex Unicode.
    # Keep the text as typed if the correction would cross such a boundary.
    if any(
        ord(char) > 0xFFFF or category(char)[0] in "CM" or 0x1100 <= ord(char) <= 0x11FF
        for char in removed
    ):
        raise ValueError("无法安全修订这段字符，已保留现有文字")
    return len(removed), text[prefix:], text
