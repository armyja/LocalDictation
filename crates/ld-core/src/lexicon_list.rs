//! Windowed list specification and live edit-card validation for the
//! settings lexicon page (large-lexicon node, 2026-12-09).
//!
//! The settings window renders only a page of entry cards at a time so a
//! several-thousand-term lexicon does not build thousands of widgets per
//! frame. The page window is pure arithmetic (Mac-testable); the edit card
//! validates its fields live with the same messages `save_entry` would
//! return, so the user sees a problem before pressing 保存编辑 instead of
//! after it.

/// Cards rendered per page of the lexicon list.
pub const LEXICON_PAGE_SIZE: usize = 60;

/// Half-open page slice `[start, end)` over `total` entries.
pub fn page_slice(total: usize, page: usize) -> (usize, usize) {
    let start = (page.saturating_mul(LEXICON_PAGE_SIZE)).min(total);
    let end = start.saturating_add(LEXICON_PAGE_SIZE).min(total);
    (start, end)
}

/// Clamp a page index into the range that exists for `total` entries.
pub fn clamp_page(total: usize, page: usize) -> usize {
    if total == 0 {
        return 0;
    }
    page.min((total - 1) / LEXICON_PAGE_SIZE)
}

/// Live problems of the open edit card, per field. Empty means the card is
/// saveable; the messages mirror the errors `lexicon_editor::save_entry`
/// returns so the live text and the save result agree.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EditCardIssues {
    pub term: Vec<String>,
    pub automatic: Vec<String>,
    pub candidates: Vec<String>,
    pub abbreviation: Vec<String>,
}

impl EditCardIssues {
    pub fn is_empty(&self) -> bool {
        self.term.is_empty()
            && self.automatic.is_empty()
            && self.candidates.is_empty()
            && self.abbreviation.is_empty()
    }

    /// The first problem, for a status line.
    pub fn first(&self) -> Option<&str> {
        self.term
            .first()
            .or_else(|| self.abbreviation.first())
            .or_else(|| self.automatic.first())
            .or_else(|| self.candidates.first())
            .map(String::as_str)
    }
}

/// Validate one open edit card without touching the database.
///
/// `existing_terms` are the other entries' terms (duplicate detection);
/// `term` is the raw term field of the card.
pub fn validate_edit_card(
    term: &str,
    automatic: &str,
    candidates: &str,
    abbreviation: bool,
    existing_terms: &[String],
) -> EditCardIssues {
    let mut issues = EditCardIssues::default();
    let trimmed = term.trim();
    if !crate::lexicon_editor::valid_alias(trimmed) {
        issues
            .term
            .push("正确写法不能为空，最多 64 字。".to_string());
    } else if existing_terms.iter().any(|existing| existing == trimmed) {
        issues.term.push("该正确写法已存在于词库。".to_string());
    }
    if abbreviation && !crate::lexicon_editor::abbreviation_term_valid(trimmed) {
        issues
            .abbreviation
            .push("缩写请填写 2–32 个英文字母，如 MA 或 MAVE。".to_string());
    }
    let auto_lines = crate::lexicon_editor::lines(automatic, false);
    let cand_lines = crate::lexicon_editor::lines(candidates, false);
    for line in &auto_lines {
        if !crate::lexicon_editor::valid_alias(line) {
            issues
                .automatic
                .push(format!("变体「{line}」无效：最多 64 字且不含控制字符。"));
        } else if line == trimmed {
            issues
                .automatic
                .push(format!("变体「{line}」与正确写法相同。"));
        }
    }
    for line in &cand_lines {
        if !crate::lexicon_editor::valid_alias(line) {
            issues
                .candidates
                .push(format!("候选「{line}」无效：最多 64 字且不含控制字符。"));
        } else if line == trimmed {
            issues
                .candidates
                .push(format!("候选「{line}」与正确写法相同。"));
        } else if auto_lines.contains(line) {
            issues
                .candidates
                .push(format!("候选「{line}」同时出现在整句替换列表。"));
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_window_is_half_open_and_clamped() {
        assert_eq!(page_slice(0, 0), (0, 0));
        assert_eq!(page_slice(10, 0), (0, 10));
        assert_eq!(page_slice(10, 5), (10, 10));
        assert_eq!(page_slice(130, 0), (0, 60));
        assert_eq!(page_slice(130, 1), (60, 120));
        assert_eq!(page_slice(130, 2), (120, 130));
        assert_eq!(page_slice(130, 9), (130, 130));
        assert_eq!(clamp_page(0, 3), 0);
        assert_eq!(clamp_page(10, 3), 0);
        assert_eq!(clamp_page(130, 9), 2);
        assert_eq!(clamp_page(120, 9), 1);
    }

    #[test]
    fn edit_card_validation_reports_each_field_live() {
        let existing = vec!["礼拜二".to_string()];
        let issues = validate_edit_card("礼拜二", "", "", false, &existing);
        assert_eq!(issues.term, vec!["该正确写法已存在于词库。".to_string()]);
        let issues = validate_edit_card("", "", "", false, &existing);
        assert_eq!(issues.first(), Some("正确写法不能为空，最多 64 字。"));
        let issues = validate_edit_card("MA", "MA S\n", "MAS\nMAS\n", false, &existing);
        // duplicate candidate lines collapse (lines() dedups), so no issue
        assert!(issues.is_empty(), "{issues:?}");
        let issues = validate_edit_card("MA", "M A", "M A", false, &existing);
        assert_eq!(
            issues.candidates,
            vec!["候选「M A」同时出现在整句替换列表。".to_string()]
        );
        let issues = validate_edit_card("MA", "", "", true, &existing);
        assert!(
            issues.abbreviation.is_empty(),
            "valid abbreviation has no issue"
        );
        let issues = validate_edit_card("M1", "", "", true, &existing);
        assert_eq!(
            issues.abbreviation,
            vec!["缩写请填写 2–32 个英文字母，如 MA 或 MAVE。".to_string()]
        );
    }

    #[test]
    fn control_characters_and_64_char_cap_are_flagged() {
        let long = "x".repeat(65);
        let issues = validate_edit_card(&long, "", "", false, &[]);
        assert_eq!(issues.term.len(), 1);
        let issues = validate_edit_card("ok", "a\n\u{7}\n", "", false, &[]);
        // splitlines drops nothing for \a inside a line; valid_alias rejects Cc
        assert!(!issues.automatic.is_empty());
    }
}
