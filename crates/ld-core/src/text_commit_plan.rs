//! Commit planning for admitted text targets (gate29, order item 1).
//!
//! Pure facts in, plan out; the Windows side executes the plan and reads the
//! result back. The design follows the expert correction: UIA TextPattern is
//! a read-only text/selection API (no `SetText` in the 0.62.2 bindings) -
//! selection and caret are verified through `GetSelection`/`GetCaretRange` +
//! `TextRange::GetText`, the selection is applied with `TextRange::Select`,
//! and the replacement itself is executed by the focused-keyboard injection
//! path. `ValuePattern::SetValue` is reserved for whole-value replacement
//! where the semantics allow it; it must never masquerade as an insert or a
//! span replacement. A missing span mechanism is a loud refusal, never a
//! silent downgrade to whole-value or caret-append.

/// Observed, text-free capabilities of one admitted target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetCommitFacts {
    /// The target answers the Edit messages (WM_GETTEXT/EM_SETSEL/
    /// EM_REPLACESEL): the standard-edit safe slice.
    pub edit_messages: bool,
    /// UIA TextPattern is present and `SupportedTextSelection` is not `None`,
    /// so the current selection/caret can be read and re-applied.
    pub text_pattern_selection: bool,
    /// ValuePattern is present with a readable, writable value: whole-value
    /// semantics only.
    pub value_pattern_whole: bool,
}

/// The commit mechanism chosen for one replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitPlan {
    /// Standard edit: set the selection, `EM_REPLACESEL`, compare readback.
    EditSpan,
    /// Verify the span through UIA TextPattern (`GetSelection` +
    /// `TextRange::GetText`), apply it with `TextRange::Select`, then commit
    /// through the focused-keyboard injection; read the result back through
    /// the same read-only pattern.
    TextPatternSpan,
    /// Whole-value replacement through `ValuePattern::SetValue`; only when
    /// the replacement really replaces the entire value.
    WholeValue,
    /// Focused-keyboard insertion only: no span or whole-value claim. The
    /// first write over a live selection still replaces it through typing
    /// semantics; subsequent writes without any span mechanism are refused by
    /// [`plan_commit`] rather than appended blindly.
    KeyboardInsertOnly,
}

impl CommitPlan {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::EditSpan => "edit-span",
            Self::TextPatternSpan => "text-pattern-span",
            Self::WholeValue => "whole-value",
            Self::KeyboardInsertOnly => "keyboard-insert-only",
        }
    }
}

/// Why a requested replacement could not be planned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanRefusal {
    /// A span replacement was requested but no span-capable mechanism exists.
    NoSpanMechanism,
    /// A whole-value replacement was requested but ValuePattern cannot carry
    /// it.
    NoWholeValueMechanism,
}

impl PlanRefusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::NoSpanMechanism => "no-span-mechanism",
            Self::NoWholeValueMechanism => "no-whole-value-mechanism",
        }
    }
}

/// What the caller wants this replacement to do: replace an existing span
/// (correction flow, own-preview replacement) or replace the entire value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplacementKind {
    Span,
    WholeValue,
    /// The session's first write: over a live selection, typing semantics
    /// replace it on every target; the plan only records the verification
    /// mechanism, there is no span claim to make.
    FirstWrite,
}

/// Choose the commit plan. Pure: no window handles, no text, no I/O.
pub fn plan_commit(
    facts: &TargetCommitFacts,
    kind: ReplacementKind,
) -> Result<CommitPlan, PlanRefusal> {
    if facts.edit_messages {
        return Ok(CommitPlan::EditSpan);
    }
    match kind {
        ReplacementKind::Span => {
            if facts.text_pattern_selection {
                Ok(CommitPlan::TextPatternSpan)
            } else {
                Err(PlanRefusal::NoSpanMechanism)
            }
        }
        ReplacementKind::WholeValue => {
            if facts.value_pattern_whole {
                Ok(CommitPlan::WholeValue)
            } else {
                Err(PlanRefusal::NoWholeValueMechanism)
            }
        }
        ReplacementKind::FirstWrite => {
            if facts.edit_messages {
                Ok(CommitPlan::EditSpan)
            } else {
                Ok(CommitPlan::KeyboardInsertOnly)
            }
        }
    }
}

/// Captured focus identity for the keyboard tier. W3 gate31 evidence: the
/// focused control HWND can be transient (console-host / Store-app input-site
/// windows are recreated within milliseconds), so identity is the stable
/// triple (foreground top-level window, focused process, focused thread);
/// the HWND churn alone must not fail the commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusIdentity {
    pub foreground: isize,
    pub pid: u32,
    pub thread: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityComparison {
    pub captured: FocusIdentity,
    pub current: FocusIdentity,
    pub hwnd_stable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityVerdict {
    Stable,
    Changed,
}

pub fn identity_verdict(comparison: &IdentityComparison) -> IdentityVerdict {
    if comparison.captured == comparison.current {
        IdentityVerdict::Stable
    } else {
        IdentityVerdict::Changed
    }
}

/// How a keyboard-tier replacement deletes its own previous text when the
/// captured control HWND no longer answers messages: span re-selection needs
/// window messages, so fall back to the keyboard's own delete keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanStrategy {
    /// The window answers messages: re-select the span and verify.
    SelectSpan,
    /// The window is dead: send `backspaces` delete keys first.
    BackspaceSpan(usize),
    /// First write over a live selection: typing replaces it.
    CaretInsert,
}

pub fn keyboard_span_strategy(
    window_alive: bool,
    has_written: bool,
    written_len: usize,
) -> SpanStrategy {
    if !window_alive {
        if has_written {
            SpanStrategy::BackspaceSpan(written_len)
        } else {
            SpanStrategy::CaretInsert
        }
    } else {
        SpanStrategy::SelectSpan
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(edit: bool, pattern: bool, value: bool) -> TargetCommitFacts {
        TargetCommitFacts {
            edit_messages: edit,
            text_pattern_selection: pattern,
            value_pattern_whole: value,
        }
    }

    #[test]
    fn edit_messages_win_for_span_replacements() {
        assert_eq!(
            plan_commit(&facts(true, false, false), ReplacementKind::Span),
            Ok(CommitPlan::EditSpan)
        );
        assert_eq!(
            plan_commit(&facts(true, true, true), ReplacementKind::Span),
            Ok(CommitPlan::EditSpan)
        );
    }

    #[test]
    fn span_replacement_without_a_span_mechanism_is_loud_not_downgraded() {
        // ValuePattern must not masquerade as a span replacement, and a bare
        // keyboard path must not silently append either.
        assert_eq!(
            plan_commit(&facts(false, false, true), ReplacementKind::Span),
            Err(PlanRefusal::NoSpanMechanism)
        );
        assert_eq!(
            plan_commit(&facts(false, false, false), ReplacementKind::Span),
            Err(PlanRefusal::NoSpanMechanism)
        );
        assert_eq!(PlanRefusal::NoSpanMechanism.code(), "no-span-mechanism");
    }

    #[test]
    fn text_pattern_selection_carries_span_replacements() {
        assert_eq!(
            plan_commit(&facts(false, true, false), ReplacementKind::Span),
            Ok(CommitPlan::TextPatternSpan)
        );
        assert_eq!(CommitPlan::TextPatternSpan.as_str(), "text-pattern-span");
    }

    #[test]
    fn whole_value_needs_value_pattern_and_span_replacements_never_use_it() {
        assert_eq!(
            plan_commit(&facts(false, false, true), ReplacementKind::WholeValue),
            Ok(CommitPlan::WholeValue)
        );
        assert_eq!(
            plan_commit(&facts(false, false, false), ReplacementKind::WholeValue),
            Err(PlanRefusal::NoWholeValueMechanism)
        );
        assert_eq!(
            PlanRefusal::NoWholeValueMechanism.code(),
            "no-whole-value-mechanism"
        );
    }

    #[test]
    fn first_write_uses_keyboard_semantics_where_no_edit_messages_exist() {
        assert_eq!(
            plan_commit(&facts(true, false, false), ReplacementKind::FirstWrite),
            Ok(CommitPlan::EditSpan)
        );
        assert_eq!(
            plan_commit(&facts(false, true, false), ReplacementKind::FirstWrite),
            Ok(CommitPlan::KeyboardInsertOnly)
        );
        assert_eq!(
            plan_commit(&facts(false, false, true), ReplacementKind::FirstWrite),
            Ok(CommitPlan::KeyboardInsertOnly)
        );
    }

    #[test]
    fn hwnd_churn_alone_does_not_change_identity() {
        let captured = FocusIdentity {
            foreground: 0x100,
            pid: 7,
            thread: 9,
        };
        let comparison = IdentityComparison {
            captured,
            current: captured,
            hwnd_stable: false,
        };
        assert_eq!(identity_verdict(&comparison), IdentityVerdict::Stable);
        let changed = IdentityComparison {
            captured,
            current: FocusIdentity {
                foreground: 0x100,
                pid: 7,
                thread: 11,
            },
            hwnd_stable: false,
        };
        assert_eq!(identity_verdict(&changed), IdentityVerdict::Changed);
        let moved = IdentityComparison {
            captured,
            current: FocusIdentity {
                foreground: 0x200,
                pid: 7,
                thread: 9,
            },
            hwnd_stable: false,
        };
        assert_eq!(identity_verdict(&moved), IdentityVerdict::Changed);
    }

    #[test]
    fn dead_windows_fall_back_to_keyboard_span_deletion() {
        assert_eq!(
            keyboard_span_strategy(false, true, 4),
            SpanStrategy::BackspaceSpan(4)
        );
        assert_eq!(
            keyboard_span_strategy(false, false, 0),
            SpanStrategy::CaretInsert
        );
        assert_eq!(
            keyboard_span_strategy(true, true, 4),
            SpanStrategy::SelectSpan
        );
    }

    #[test]
    fn plan_names_are_stable_for_diagnostics() {
        assert_eq!(CommitPlan::EditSpan.as_str(), "edit-span");
        assert_eq!(CommitPlan::WholeValue.as_str(), "whole-value");
        assert_eq!(
            CommitPlan::KeyboardInsertOnly.as_str(),
            "keyboard-insert-only"
        );
    }
}
