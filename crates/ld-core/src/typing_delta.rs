//! Port of `local_dictation/typing_delta.py` (`typing_delta`).
//!
//! Plan suffix-only edits to text already emitted by this dictation.
//!
//! Parity notes:
//! * `unicodedata.normalize("NFC", ...)` uses the `unicode-normalization`
//!   crate (exact NFC).
//! * `unicodedata.category` uses `unicode-general-category` (Unicode 16.0
//!   tables; the venv's `unicodedata` may target an older version — a
//!   documented, negligible divergence for dictation text).
//! * Python's `Cs` (surrogate) category is unreachable for Rust `char`
//!   (lone surrogates cannot exist), so the replacement set `Cc/Cs/Zl/Zp`
//!   reduces to control chars plus U+2028/U+2029.
//! * Python `ValueError` maps to `TypingDeltaError`.

use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;

/// `ValueError("无法安全修订这段字符，已保留现有文字")`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsafeRevision;

impl core::fmt::Display for UnsafeRevision {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("无法安全修订这段字符，已保留现有文字")
    }
}

impl std::error::Error for UnsafeRevision {}

/// `typing_delta(previous, transcript) -> (removed_count, inserted, text)`.
///
/// Control/format/space separators in the transcript become single spaces,
/// the result is NFC-normalized, and the edit is planned as a suffix-only
/// revision of `previous`. Removing characters that editors may not erase
/// blindly (astral, category C*/M*, or Hangul Jamo) is refused.
pub fn typing_delta(
    previous: &str,
    transcript: &str,
) -> Result<(usize, String, String), UnsafeRevision> {
    let text: String = transcript
        .chars()
        .map(|c| {
            if c.is_control() || c == '\u{2028}' || c == '\u{2029}' {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .nfc()
        .collect();
    let prefix = common_prefix_chars(previous, &text);
    let removed: String = previous.chars().skip(prefix).collect();
    // Editors disagree about how many Backspaces erase complex Unicode.
    // Keep the text as typed if the correction would cross such a boundary.
    if removed.chars().any(|c| {
        (c as u32) > 0xFFFF
            || matches!(
                get_general_category(c),
                // Python `category(char)[0] in "CM"`: C* or M* categories.
                GeneralCategory::Control
                    | GeneralCategory::Format
                    | GeneralCategory::Surrogate
                    | GeneralCategory::PrivateUse
                    | GeneralCategory::Unassigned
                    | GeneralCategory::NonspacingMark
                    | GeneralCategory::SpacingMark
                    | GeneralCategory::EnclosingMark
            )
            || (0x1100..=0x11FF).contains(&(c as u32))
    }) {
        return Err(UnsafeRevision);
    }
    let inserted: String = text.chars().skip(prefix).collect();
    Ok((removed.chars().count(), inserted, text))
}

fn common_prefix_chars(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_append_and_revision() {
        assert_eq!(
            typing_delta("", "我去北经").unwrap(),
            (0, "我去北经".to_string(), "我去北经".to_string())
        );
        assert_eq!(
            typing_delta("我去北经", "我去北京。").unwrap(),
            (1, "京。".to_string(), "我去北京。".to_string())
        );
        assert_eq!(
            typing_delta("我去北京。", "我去北京。然后回家").unwrap(),
            (0, "然后回家".to_string(), "我去北京。然后回家".to_string())
        );
    }

    #[test]
    fn identical_final_and_shorter_transcript() {
        assert_eq!(
            typing_delta("星期三", "星期三").unwrap(),
            (0, String::new(), "星期三".to_string())
        );
        assert_eq!(
            typing_delta("星期三了", "星期三").unwrap(),
            (1, String::new(), "星期三".to_string())
        );
    }

    #[test]
    fn text_keys_do_not_include_enter_or_tab() {
        assert_eq!(
            typing_delta("", "a\nb\tc").unwrap(),
            (0, "a b c".to_string(), "a b c".to_string())
        );
    }

    #[test]
    fn complex_unicode_can_be_typed_but_not_blindly_erased() {
        assert_eq!(
            typing_delta("\u{1F600}", "\u{1F600}A").unwrap(),
            (0, "A".to_string(), "\u{1F600}A".to_string())
        );
        assert_eq!(typing_delta("\u{1F600}", "好"), Err(UnsafeRevision));
    }

    #[test]
    fn combining_marks_and_formats_refuse_removal() {
        // Removing a Cf (ZWSP) or Mn is refused.
        assert!(typing_delta("a\u{200B}", "a").is_err()); // Cf removed
        assert!(typing_delta("a\u{0301}", "a").is_err()); // Mn removed
                                                          // A decomposed previous text diverges from the NFC text at index 0,
                                                          // so the mark counts as removed and is unsafe (Python same).
        assert!(typing_delta("a\u{0301}", "a\u{0301}b").is_err());
        // When both sides are already composed, nothing is removed.
        assert_eq!(
            typing_delta("\u{00E9}b", "\u{00E9}b").unwrap(),
            (0, String::new(), "\u{00E9}b".to_string())
        );
    }

    #[test]
    fn hangul_jamo_refuses_removal() {
        assert!(typing_delta("\u{1100}", "x").is_err());
        assert!(typing_delta("\u{11FF}", "x").is_err());
    }

    #[test]
    fn nfc_composition_matches_python() {
        // The transcript "e"+U+0301+"x" NFC-composes to "\u{00E9}x", so it
        // shares the full prefix with the composed previous text.
        let (removed, inserted, text) = typing_delta("\u{00E9}x", "e\u{0301}x").unwrap();
        assert_eq!(removed, 0);
        assert_eq!(inserted, String::new());
        assert_eq!(text, "\u{00E9}x".to_string());
        // Suffix change after the composed prefix is planned normally.
        let (removed, inserted, text) = typing_delta("\u{00E9}x", "e\u{0301}y").unwrap();
        assert_eq!(removed, 1);
        assert_eq!(inserted, "y");
        assert_eq!(text, "\u{00E9}y".to_string());
    }

    #[test]
    fn line_separators_become_spaces() {
        let (_, _, text) = typing_delta("", "a\u{2028}b\u{2029}c").unwrap();
        assert_eq!(text, "a b c");
    }
}
