//! Which observation supplies the current selection/context for a target
//! (gate29, candidate 2: the platform half of `read_selection`).
//!
//! Pure provenance choice: the Edit messages give exact caret offsets and are
//! preferred; targets that do not answer them fall back to the read-only UIA
//! TextPattern selection (text only, offsets unknown). A target with neither
//! yields `None` - callers surface that loudly instead of guessing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionReading {
    EditMessages {
        start: usize,
        end: usize,
        text: String,
    },
    TextPattern {
        text: String,
    },
    None,
}

impl SelectionReading {
    /// Stable, text-free provenance tag for diagnostics.
    pub fn provenance(&self) -> &'static str {
        match self {
            Self::EditMessages { .. } => "edit-messages",
            Self::TextPattern { .. } => "text-pattern",
            Self::None => "none",
        }
    }

    pub fn text(&self) -> Option<&str> {
        match self {
            Self::EditMessages { text, .. } => Some(text),
            Self::TextPattern { text } => Some(text),
            Self::None => None,
        }
    }
}

/// Prefer the Edit-message observation (exact offsets); fall back to the
/// TextPattern selection; otherwise none.
pub fn select_reading(
    edit: Option<(usize, usize, String)>,
    text_pattern: Option<String>,
) -> SelectionReading {
    if let Some((start, end, text)) = edit {
        return SelectionReading::EditMessages { start, end, text };
    }
    if let Some(text) = text_pattern {
        return SelectionReading::TextPattern { text };
    }
    SelectionReading::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_messages_prefer_over_text_pattern_and_keep_offsets() {
        let reading = select_reading(Some((3, 7, "hello".into())), Some("sel".into()));
        assert_eq!(reading.provenance(), "edit-messages");
        assert_eq!(
            reading,
            SelectionReading::EditMessages {
                start: 3,
                end: 7,
                text: "hello".into()
            }
        );
    }

    #[test]
    fn text_pattern_is_the_platform_half_when_edit_messages_are_silent() {
        let reading = select_reading(None, Some("selected text".into()));
        assert_eq!(reading.provenance(), "text-pattern");
        assert_eq!(reading.text(), Some("selected text"));
    }

    #[test]
    fn neither_source_yields_none_not_a_guess() {
        let reading = select_reading(None, None);
        assert_eq!(reading.provenance(), "none");
        assert_eq!(reading.text(), None);
    }

    #[test]
    fn provenance_tags_are_stable_for_diagnostics() {
        assert_eq!(SelectionReading::None.provenance(), "none");
    }
}
