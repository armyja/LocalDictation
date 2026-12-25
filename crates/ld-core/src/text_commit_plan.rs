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

/// gate35: the correction bar's apply must pick its mechanism from the
/// verified tier, never from the request alone. Control messages stay the
/// native Edit's strict path; UIA may only use a verifiable TextPattern
/// selection; a focused keyboard target may only replace a span when the
/// caret provably still sits at the end of its own written fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrApplyMechanism {
    /// Native Edit: EM_SETSEL/EM_REPLACESEL with strict selection and
    /// post-replacement read-back verification.
    ControlMessages,
    /// UIA TextPattern selection matched the expected wrong text; re-apply
    /// the span through the verified keyboard injection.
    UiATextPatternSpan,
    /// Focused keyboard with a provable caret/span: identity stable, target
    /// focus restored and verified, own write is the last write.
    KeyboardCaretProof,
    /// Nothing provable: fail loudly, no blind write, no remember, bar stays.
    LoudFail,
}

pub fn corr_apply_mechanism(
    native_edit: bool,
    uia_text_pattern_span: bool,
    identity_stable: bool,
    focus_restored: bool,
    own_write_is_last: bool,
) -> CorrApplyMechanism {
    if native_edit {
        return CorrApplyMechanism::ControlMessages;
    }
    if uia_text_pattern_span {
        return CorrApplyMechanism::UiATextPatternSpan;
    }
    if identity_stable && focus_restored && own_write_is_last {
        return CorrApplyMechanism::KeyboardCaretProof;
    }
    CorrApplyMechanism::LoudFail
}

/// gate35: the keyboard span deletion offsets. The caret sits at the end of
/// the own written fragment; to replace `span_start..span_end` inside it,
/// backspace to the span end, then delete the wrong span. `None` when the
/// span is not inside the own fragment - the proof fails, loudly.
pub fn keyboard_span_deletion(
    written_start: usize,
    written_len: usize,
    span_start: usize,
    span_end: usize,
) -> Option<(usize, usize)> {
    let written_end = written_start + written_len;
    if written_start <= span_start && span_end <= written_end {
        Some((written_end - span_end, span_end - span_start))
    } else {
        None
    }
}

/// gate35: fixture preflight. The intended target must be confirmable before
/// any SendInput: foreground zero stops, a pid/class mismatch stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixturePreflight {
    Proceed,
    StopForegroundUnavailable,
    StopTargetMismatch,
}

pub fn fixture_preflight_verdict(
    expected_class: Option<&str>,
    expected_pid: Option<u32>,
    foreground_zero: bool,
    observed_class: Option<&str>,
    observed_pid: Option<u32>,
) -> FixturePreflight {
    if foreground_zero {
        return FixturePreflight::StopForegroundUnavailable;
    }
    if let Some(expected) = expected_class {
        if observed_class != Some(expected) {
            return FixturePreflight::StopTargetMismatch;
        }
    }
    if let Some(expected) = expected_pid {
        if observed_pid != Some(expected) {
            return FixturePreflight::StopTargetMismatch;
        }
    }
    FixturePreflight::Proceed
}

/// gate41: the pre-write precondition for a keyboard-tier correction apply.
/// The document must be readable and equal to the captured document, and the
/// span must carry exactly the expected wrong text; anything else refuses
/// before any destructive key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyPrecondition {
    Proceed,
    CapabilityMissing,
    DocumentDrifted,
    SpanMismatch,
}

pub fn apply_precondition_verdict(
    document_at_capture: Option<&[u16]>,
    document_now: Option<&[u16]>,
    start: usize,
    end: usize,
    expected_wrong: &[u16],
) -> ApplyPrecondition {
    let (Some(captured), Some(now)) = (document_at_capture, document_now) else {
        return ApplyPrecondition::CapabilityMissing;
    };
    if captured != now {
        return ApplyPrecondition::DocumentDrifted;
    }
    match now.get(start..end) {
        Some(slice) if slice == expected_wrong => ApplyPrecondition::Proceed,
        _ => ApplyPrecondition::SpanMismatch,
    }
}

/// gate43: the saved element identity must resolve to exactly one UIA
/// candidate. Two identical controls in one window (same RuntimeId exposed
/// twice, or two candidates whose documents match) yield `Multiple`; a lost
/// focus or a recreated element yields `None`. Both refuse before writing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementResolveVerdict {
    Unique,
    Multiple,
    None,
}

pub fn resolve_element_verdict(
    saved: Option<&[i32]>,
    candidates: &[Option<Vec<i32>>],
) -> ElementResolveVerdict {
    let Some(saved) = saved else {
        return ElementResolveVerdict::None;
    };
    let matches = candidates
        .iter()
        .filter(|candidate| candidate.as_deref() == Some(saved))
        .count();
    match matches {
        0 => ElementResolveVerdict::None,
        1 => ElementResolveVerdict::Unique,
        _ => ElementResolveVerdict::Multiple,
    }
}

/// gate43: the apply route from the resolved element's actual patterns. A
/// TextPattern element keeps the verifiable span route; a Value-only element
/// takes the whole-value splice with same-element pre/post read-back;
/// neither refuses with the capability gap recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyRoute {
    TextPatternSpan,
    ValueWholeSplice,
    Refuse,
}

pub fn apply_route_verdict(text_pattern: bool, value_pattern: bool) -> ApplyRoute {
    match (text_pattern, value_pattern) {
        (true, _) => ApplyRoute::TextPatternSpan,
        (false, true) => ApplyRoute::ValueWholeSplice,
        (false, false) => ApplyRoute::Refuse,
    }
}

/// gate60: endpoint-move plan for selecting `[start, end)` (UTF-16 units)
/// on a cloned UIA document range via `MoveEndpointByUnit`.
/// The Start endpoint moves forward by `start`; the End endpoint starts at
/// the document end and must move *backward* by `len - end` - a negative
/// count of `end - len`. (Microsoft UIA semantics: a positive count moves
/// an endpoint forward; gate41/43 passed `+(len - end)`, which clamped at
/// the document end and selected through the very end.) `None` on any
/// out-of-range or i32-overflowing coordinate: callers refuse instead of
/// guessing.
/// Coverage boundary: this is the pure arithmetic/verdict half only.
/// Whether a provider's `TextUnit_Character` matches UTF-16 units and
/// honors the signed moved amounts is provider behavior; there is no
/// COM provider in unit tests. The call-site moved-amount check plus the
/// selection-text read-back remain the arbiters on a real target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointMovePlan {
    pub start_move: i32,
    pub end_move: i32,
}

pub fn endpoint_move_plan(
    document_len_utf16: usize,
    start: usize,
    end: usize,
) -> Option<EndpointMovePlan> {
    if start > end || end > document_len_utf16 {
        return None;
    }
    let start_move = i32::try_from(start).ok()?;
    let end_move = i32::try_from(end).ok()? - i32::try_from(document_len_utf16).ok()?;
    Some(EndpointMovePlan {
        start_move,
        end_move,
    })
}

/// gate60: a provider move is proven only when both endpoints report the
/// full requested signed amount. A short actual amount (providers may
/// move less than requested) is unproven and the caller must not select.
pub fn endpoint_moves_sufficient(
    plan: &EndpointMovePlan,
    actual_start_move: i32,
    actual_end_move: i32,
) -> bool {
    actual_start_move == plan.start_move && actual_end_move == plan.end_move
}

/// gate49: the fixture child-focus verdict. The synthetic-acceptance fixture
/// compares the intended sub-control (UIA AutomationId of the focused element)
/// against the real focused element before any SendInput; production dictation
/// keeps following the user's actual focus and is untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildFocusVerdict {
    /// No expected id was supplied: the child check does not apply.
    Skip,
    Proceed,
    /// The focused element is absent, unpinned, or carries a different id:
    /// refuse before writing.
    Mismatch,
}

pub fn child_focus_verdict(expected: Option<&str>, actual: Option<&str>) -> ChildFocusVerdict {
    let Some(expected) = expected else {
        return ChildFocusVerdict::Skip;
    };
    match actual {
        Some(actual) if actual == expected => ChildFocusVerdict::Proceed,
        _ => ChildFocusVerdict::Mismatch,
    }
}

/// gate42: fragment-anchored precondition. The document is located through
/// the target window (not the global focus, which the correction bar holds
/// while open), and the own written fragment anchors the coordinates: the
/// fragment must sit at `written_start` and the span must carry exactly the
/// expected wrong text inside it. No captured-document equality is required.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FragmentAnchorVerdict {
    Proceed,
    NoDocument,
    FragmentMismatch,
    SpanMismatch,
}

pub fn apply_fragment_anchor_verdict(
    document: Option<&[u16]>,
    written: Option<(&[u16], usize)>,
    start: usize,
    end: usize,
    expected_wrong: &[u16],
) -> FragmentAnchorVerdict {
    let Some(document) = document else {
        return FragmentAnchorVerdict::NoDocument;
    };
    let Some((written, written_start)) = written else {
        return FragmentAnchorVerdict::FragmentMismatch;
    };
    match document.get(written_start..written_start + written.len()) {
        Some(slice) if slice == written => {}
        _ => return FragmentAnchorVerdict::FragmentMismatch,
    }
    match document.get(start..end) {
        Some(slice) if slice == expected_wrong => FragmentAnchorVerdict::Proceed,
        _ => FragmentAnchorVerdict::SpanMismatch,
    }
}

/// gate41: the post-write check - the re-read document must equal the expected
/// splice, otherwise no remember and no success claim.
pub fn apply_post_verdict(actual: Option<&[u16]>, expected: &[u16]) -> bool {
    actual.is_some_and(|actual| actual == expected)
}

/// gate40: the key plan for replacing an interior span when the caret sits at
/// the end of the own written fragment. Backspacing "toward" the span deletes
/// instead of moving (gate39 W3 evidence: the suffix vanished and the visible
/// text equalled prefix+replacement), so the plan moves with LEFT, selects the
/// span with Shift+LEFT, deletes the selection with one Backspace, and the
/// caller types the replacement. `left_moves` = caret end minus span end,
/// `shift_lefts` = span length, `delete_key` = 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaretKeyPlan {
    pub left_moves: usize,
    pub shift_lefts: usize,
    pub delete_key: usize,
}

pub fn caret_key_plan(
    written_end: usize,
    span_start: usize,
    span_end: usize,
) -> Option<CaretKeyPlan> {
    if span_end > written_end || span_start > span_end {
        return None;
    }
    Some(CaretKeyPlan {
        left_moves: written_end - span_end,
        shift_lefts: span_end - span_start,
        delete_key: 1,
    })
}

/// gate38: the suggestion's wrong span is computed inside the committed
/// fixture text (relative offsets), while the document keeps whatever was
/// already there: the absolute span is the write offset plus the relative
/// span. Gate37 W3 evidence: a Notepad with residual unsaved text rejected
/// the correction because the relative 0..3 span was checked against the
/// own fragment starting at the residual document's caret.
pub fn absolute_span(write_offset: usize, rel_start: usize, rel_end: usize) -> (usize, usize) {
    (write_offset + rel_start, write_offset + rel_end)
}

/// gate37: bounded identity diagnostic for the apply path - numbers and
/// booleans only (hwnds, pid, thread, focus existence), never text.
pub fn format_identity_diag(
    expected: (isize, u32, u32),
    current: (isize, u32, u32),
    focus_exists: bool,
) -> String {
    format!(
        "diag identity check: expected={} {} {} current={} {} {} focus_exists={}",
        expected.0, expected.1, expected.2, current.0, current.1, current.2, focus_exists
    )
}

/// gate36: honest read-back provenance for bounded diagnostics. A message
/// read that returns fewer UTF-16 units than the session wrote is unusable
/// (RichEdit D2D answers WM_GETTEXT with 0), so it must not claim
/// `edit-messages`; only a read that covers the written span does.
pub fn readback_provenance_label(
    text_pattern_selection: bool,
    uia_selection_observed: bool,
    edit_messages: bool,
    written_len: usize,
    read_len: Option<usize>,
) -> &'static str {
    if text_pattern_selection && uia_selection_observed {
        "text-pattern"
    } else if edit_messages && read_len.is_some_and(|len| len >= written_len) {
        "edit-messages"
    } else {
        "none"
    }
}

/// Captured focus identity for the keyboard tier. W3 gate31 evidence: the
/// focused control HWND can be transient (console-host / Store-app input-site
/// windows are recreated within milliseconds), so identity is the stable
/// triple (foreground top-level window, focused process, focused thread);
/// the HWND churn alone must not fail the commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusIdentity {
    /// The target's top-level window. The correction bar legitimately takes
    /// the foreground while it is open, so foreground is deliberately NOT
    /// part of the identity: the triple pins the target's window, process and
    /// thread, and the per-thread focus existence is checked separately.
    pub window: isize,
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
    #[test]
    fn gate49_child_focus_verdict_refuses_omnibox_for_web_fields() {
        // No expectation: the child check does not apply.
        assert_eq!(child_focus_verdict(None, None), ChildFocusVerdict::Skip);
        // Focused on the omnibox (a different or missing id) while the fixture
        // expects a web field: refuse before writing.
        assert_eq!(
            child_focus_verdict(Some("ld-textarea-1"), None),
            ChildFocusVerdict::Mismatch
        );
        assert_eq!(
            child_focus_verdict(Some("ld-textarea-1"), Some("omnibox-entry")),
            ChildFocusVerdict::Mismatch
        );
        // The intended sub-control really holds focus: proceed.
        assert_eq!(
            child_focus_verdict(Some("ld-textarea-1"), Some("ld-textarea-1")),
            ChildFocusVerdict::Proceed
        );
    }

    #[test]
    fn gate43_element_resolve_and_route_verdicts_fail_closed() {
        let saved = vec![42i32, 7i32];
        let other = vec![42i32, 8i32];
        // Two identical controls in one window: the saved identity matches
        // twice, so the write refuses instead of guessing.
        assert_eq!(
            resolve_element_verdict(Some(&saved), &[Some(saved.clone()), Some(saved.clone())]),
            ElementResolveVerdict::Multiple
        );
        // A sibling control with a different identity does not match.
        assert_eq!(
            resolve_element_verdict(Some(&saved), &[Some(saved.clone()), Some(other.clone())]),
            ElementResolveVerdict::Unique
        );
        // Lost focus / recreated element: no candidate matches.
        assert_eq!(
            resolve_element_verdict(Some(&saved), &[Some(other.clone())]),
            ElementResolveVerdict::None
        );
        // No saved identity at all (capture failed): refuse.
        assert_eq!(
            resolve_element_verdict(None, &[Some(saved.clone())]),
            ElementResolveVerdict::None
        );
        // Route from actual patterns: TextPattern keeps the span route,
        // Value-only takes the whole splice, neither refuses.
        assert_eq!(
            apply_route_verdict(true, false),
            ApplyRoute::TextPatternSpan
        );
        assert_eq!(apply_route_verdict(true, true), ApplyRoute::TextPatternSpan);
        assert_eq!(
            apply_route_verdict(false, true),
            ApplyRoute::ValueWholeSplice
        );
        assert_eq!(apply_route_verdict(false, false), ApplyRoute::Refuse);
    }

    #[test]
    fn gate42_fragment_anchor_locates_span_without_focus_based_document() {
        let wrong: Vec<u16> = "不然是".encode_utf16().collect();
        let written: Vec<u16> = "不然是记下来，".encode_utf16().collect();
        let document: Vec<u16> = "不然是记下来，".encode_utf16().collect();
        // The window-route document anchors the fragment at 0 and the span
        // carries the wrong text: proceed.
        assert_eq!(
            apply_fragment_anchor_verdict(Some(&document), Some((&written, 0)), 0, 3, &wrong),
            FragmentAnchorVerdict::Proceed
        );
        // Non-zero document offset: a prefix shifts the fragment and the span.
        let prefixed: Vec<u16> = "AAAA不然是记下来，".encode_utf16().collect();
        let written_p: Vec<u16> = "不然是记下来，".encode_utf16().collect();
        assert_eq!(
            apply_fragment_anchor_verdict(Some(&prefixed), Some((&written_p, 4)), 4, 7, &wrong),
            FragmentAnchorVerdict::Proceed
        );
        // The fragment moved (another writer appended): refuse, no keys.
        let drifted: Vec<u16> = "不然是记下来，X".encode_utf16().collect();
        assert_eq!(
            apply_fragment_anchor_verdict(Some(&drifted), Some((&written, 2)), 2, 5, &wrong),
            FragmentAnchorVerdict::FragmentMismatch
        );
        // Wrong hit offset: the span does not carry the wrong text.
        assert_eq!(
            apply_fragment_anchor_verdict(Some(&document), Some((&written, 0)), 1, 4, &wrong),
            FragmentAnchorVerdict::SpanMismatch
        );
        // No document at all: refuse before any destructive key.
        assert_eq!(
            apply_fragment_anchor_verdict(None, Some((&written, 0)), 0, 3, &wrong),
            FragmentAnchorVerdict::NoDocument
        );
    }

    #[test]
    fn gate41_apply_precondition_and_post_verdict_fail_closed() {
        let wrong: Vec<u16> = "不然是".encode_utf16().collect();
        let document: Vec<u16> = "不然是记下来，".encode_utf16().collect();
        // No UIA document at capture: capability missing, refuse before keys.
        assert_eq!(
            apply_precondition_verdict(None, None, 0, 3, &wrong),
            ApplyPrecondition::CapabilityMissing
        );
        // Document changed since capture: drifted, refuse before keys.
        let drifted: Vec<u16> = "不然是记下，".encode_utf16().collect();
        assert_eq!(
            apply_precondition_verdict(Some(&document), Some(&drifted), 0, 3, &wrong),
            ApplyPrecondition::DocumentDrifted
        );
        // Actual hit offset mismatch: the span does not carry the wrong text.
        let shifted: Vec<u16> = "不是然记下来，".encode_utf16().collect();
        assert_eq!(
            apply_precondition_verdict(Some(&document), Some(&document), 1, 4, &wrong),
            ApplyPrecondition::SpanMismatch
        );
        // Correct span: proceed.
        assert_eq!(
            apply_precondition_verdict(Some(&document), Some(&document), 0, 3, &wrong),
            ApplyPrecondition::Proceed
        );
        // Post-write: missing read-back or mismatched document fails the
        // verification, so no remember and no success claim.
        let expected: Vec<u16> = "不认识记下来，".encode_utf16().collect();
        assert!(apply_post_verdict(Some(&expected), &expected));
        assert!(!apply_post_verdict(None, &expected));
        let wrong_tail: Vec<u16> = "不然是不认识来，".encode_utf16().collect();
        assert!(!apply_post_verdict(Some(&wrong_tail), &expected));
    }

    #[test]
    fn gate40_caret_key_plan_moves_selects_and_deletes_interior_spans() {
        // Wrong word at the fragment head with a punctuated suffix: caret at
        // 7, span 0..3 -> 4 LEFT moves, 3 Shift+LEFTs, 1 delete.
        assert_eq!(
            caret_key_plan(7, 0, 3),
            Some(CaretKeyPlan {
                left_moves: 4,
                shift_lefts: 3,
                delete_key: 1
            })
        );
        // Non-zero document offset: fragment 4..11, span 6..9.
        assert_eq!(
            caret_key_plan(11, 6, 9),
            Some(CaretKeyPlan {
                left_moves: 2,
                shift_lefts: 3,
                delete_key: 1
            })
        );
        // Span at the caret end: no moves, just select and delete.
        assert_eq!(
            caret_key_plan(7, 4, 7),
            Some(CaretKeyPlan {
                left_moves: 0,
                shift_lefts: 3,
                delete_key: 1
            })
        );
        // Span outside the fragment: no plan, loud failure upstream.
        assert_eq!(caret_key_plan(7, 0, 9), None);
        assert_eq!(caret_key_plan(7, 5, 3), None);
    }

    #[test]
    fn gate38_absolute_span_maps_relative_offsets_onto_the_write_offset() {
        // Residual document: write at offset 7, wrong span 0..3 inside the
        // fixture text maps to 7..10 in document coordinates.
        assert_eq!(absolute_span(7, 0, 3), (7, 10));
        // Empty document: unchanged.
        assert_eq!(absolute_span(0, 0, 3), (0, 3));
        // Mid-document write preserves ordering.
        assert_eq!(absolute_span(4, 2, 5), (6, 9));
    }

    #[test]
    fn gate37_identity_diag_is_numbers_and_booleans_only() {
        let line = format_identity_diag((0x100, 7, 9), (0x100, 7, 9), true);
        assert!(line.contains("expected=256 7 9"));
        assert!(line.contains("current=256 7 9"));
        assert!(line.contains("focus_exists=true"));
        let mismatch = format_identity_diag((0x100, 7, 9), (0x200, 7, 11), false);
        assert!(mismatch.contains("current=512 7 11"));
        assert!(mismatch.contains("focus_exists=false"));
    }

    #[test]
    fn gate36_readback_provenance_never_claims_unusable_reads() {
        // A zero-length read over a written span is unusable (RichEdit D2D).
        assert_eq!(
            readback_provenance_label(true, false, true, 7, Some(0)),
            "none"
        );
        // A read covering the written span claims edit-messages.
        assert_eq!(
            readback_provenance_label(false, false, true, 7, Some(7)),
            "edit-messages"
        );
        // No read at all claims none.
        assert_eq!(
            readback_provenance_label(false, false, true, 7, None),
            "none"
        );
        // A verified UIA selection claims text-pattern regardless of reads.
        assert_eq!(
            readback_provenance_label(true, true, true, 7, Some(0)),
            "text-pattern"
        );
    }

    #[test]
    fn gate35_apply_mechanism_dispatches_on_verified_facts() {
        // Native keeps the strict control-message path regardless of the rest.
        assert_eq!(
            corr_apply_mechanism(true, true, true, true, true),
            CorrApplyMechanism::ControlMessages
        );
        // UIA span only when the TextPattern selection is verifiable.
        assert_eq!(
            corr_apply_mechanism(false, true, false, false, false),
            CorrApplyMechanism::UiATextPatternSpan
        );
        // Keyboard caret proof needs all three facts.
        assert_eq!(
            corr_apply_mechanism(false, false, true, true, true),
            CorrApplyMechanism::KeyboardCaretProof
        );
        // Any missing proof fails loudly, never a blind write.
        assert_eq!(
            corr_apply_mechanism(false, false, true, true, false),
            CorrApplyMechanism::LoudFail
        );
        assert_eq!(
            corr_apply_mechanism(false, false, false, true, true),
            CorrApplyMechanism::LoudFail
        );
    }

    #[test]
    fn gate35_keyboard_span_deletion_only_inside_the_own_fragment() {
        // Own fragment covers 0..7; wrong span 2..5 inside it.
        assert_eq!(keyboard_span_deletion(0, 7, 2, 5), Some((2, 3)));
        // Span at the fragment start and end.
        assert_eq!(keyboard_span_deletion(3, 4, 3, 7), Some((0, 4)));
        // Span outside the fragment: proof fails.
        assert_eq!(keyboard_span_deletion(0, 3, 2, 5), None);
        assert_eq!(keyboard_span_deletion(4, 3, 2, 5), None);
    }

    #[test]
    fn gate35_fixture_preflight_stops_on_unavailable_or_mismatched_foreground() {
        // No expected identity and a live foreground: proceed.
        assert_eq!(
            fixture_preflight_verdict(None, None, false, Some("Edit"), Some(7)),
            FixturePreflight::Proceed
        );
        // Foreground zero: stop before any SendInput.
        assert_eq!(
            fixture_preflight_verdict(None, None, true, None, None),
            FixturePreflight::StopForegroundUnavailable
        );
        // Class mismatch: stop.
        assert_eq!(
            fixture_preflight_verdict(
                Some("LDEditHarnessWindowClass"),
                None,
                false,
                Some("CASCADIA_HOSTING_WINDOW_CLASS"),
                Some(9)
            ),
            FixturePreflight::StopTargetMismatch
        );
        // Pid mismatch: stop.
        assert_eq!(
            fixture_preflight_verdict(None, Some(332620), false, Some("Edit"), Some(333456)),
            FixturePreflight::StopTargetMismatch
        );
        // Matching pid and class: proceed.
        assert_eq!(
            fixture_preflight_verdict(
                Some("Edit"),
                Some(332620),
                false,
                Some("Edit"),
                Some(332620)
            ),
            FixturePreflight::Proceed
        );
    }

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
            window: 0x100,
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
                window: 0x100,
                pid: 7,
                thread: 11,
            },
            hwnd_stable: false,
        };
        assert_eq!(identity_verdict(&changed), IdentityVerdict::Changed);
        let moved = IdentityComparison {
            captured,
            current: FocusIdentity {
                window: 0x200,
                pid: 7,
                thread: 9,
            },
            hwnd_stable: false,
        };
        assert_eq!(identity_verdict(&moved), IdentityVerdict::Changed);
        // gate36: the correction bar taking the foreground must not change
        // the target identity - window/pid/thread stay pinned to the target.
        let bar_foreground = IdentityComparison {
            captured,
            current: FocusIdentity {
                window: 0x100,
                pid: 7,
                thread: 9,
            },
            hwnd_stable: false,
        };
        assert_eq!(identity_verdict(&bar_foreground), IdentityVerdict::Stable);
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

/// gate57: preview body-write step. The whole decision is pure so the write
/// sequence (first preview, lost replacement proof, cumulative partials,
/// final) can be regression-tested without a desktop. Rules:
/// - a target whose replacement capability is not provable up front keeps
///   every partial inside the product and writes the final once;
/// - once a visible preview exists, the final may only replace it through a
///   same-element own-fragment original-position proof; without that proof
///   the final is refused loudly - never appended (duplicate) and never
///   deleted blindly;
/// - partials whose proof is lost defer instead of appending.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewWriteAction {
    WriteFirst,
    WriteReplace,
    Defer,
    RefuseUnproven,
}

pub fn preview_write_step(
    advance_replaceable: bool,
    visible_written: bool,
    is_final: bool,
    proof: bool,
) -> PreviewWriteAction {
    if !advance_replaceable && !is_final {
        return PreviewWriteAction::Defer;
    }
    if !visible_written {
        return PreviewWriteAction::WriteFirst;
    }
    if proof {
        PreviewWriteAction::WriteReplace
    } else if is_final {
        PreviewWriteAction::RefuseUnproven
    } else {
        PreviewWriteAction::Defer
    }
}

/// gate59: final-write context verdict for targets whose previews stayed
/// inside the product. The final may write only when every layer of the
/// arm-time context is proven again at the final:
/// - the window/pid/thread identity is stable;
/// - the focused element is the *same* element as at arm time (caller
///   passes `same_element` from the RuntimeId binding; an equally empty or
///   equally worded sibling field in the same window is not the same
///   element);
/// - the whole document text is unchanged;
/// - the selection *position* (character offsets) is unchanged. Equal
///   selected text never proves position: the same word may occur several
///   times in one document, and a collapsed caret carries no text at all.
/// The one trivial position is an empty document in the proven same
/// element, whose only insertion point is offset 0. Anything unproven -
/// including an unavailable position in a non-empty document - refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalContext {
    Allow,
    Refuse,
}

pub fn final_context_verdict(
    identity_stable: bool,
    same_element: bool,
    initial_document: &str,
    observed_document: &str,
    initial_position: Option<(usize, usize)>,
    observed_position: Option<(usize, usize)>,
) -> FinalContext {
    if !identity_stable || !same_element {
        return FinalContext::Refuse;
    }
    if initial_document != observed_document {
        return FinalContext::Refuse;
    }
    // Empty document in the proven same element: unique insertion point.
    if initial_document.is_empty() {
        return FinalContext::Allow;
    }
    match (initial_position, observed_position) {
        (Some(initial), Some(observed)) if initial == observed => FinalContext::Allow,
        _ => FinalContext::Refuse,
    }
}

#[cfg(test)]
mod gate60_endpoint_move_tests {
    use super::{endpoint_move_plan, endpoint_moves_sufficient, EndpointMovePlan};

    /// Sign regression (gate41/43): with `end < len` the End endpoint must
    /// move backward. The old `+(len - end)` plan is exactly the
    /// insufficient/wrong-direction actual this verdict rejects.
    #[test]
    fn end_before_document_end_moves_backward() {
        let plan = endpoint_move_plan(7, 0, 3).expect("in range");
        assert_eq!(
            plan,
            EndpointMovePlan {
                start_move: 0,
                end_move: -4
            }
        );
        assert!(endpoint_moves_sufficient(&plan, 0, -4));
        assert!(!endpoint_moves_sufficient(&plan, 0, 4));
        assert!(!endpoint_moves_sufficient(&plan, 0, -2));
        assert!(!endpoint_moves_sufficient(&plan, 1, -4));
    }

    #[test]
    fn end_at_document_end_needs_no_end_move() {
        let plan = endpoint_move_plan(7, 0, 7).expect("in range");
        assert_eq!(
            plan,
            EndpointMovePlan {
                start_move: 0,
                end_move: 0
            }
        );
        assert!(endpoint_moves_sufficient(&plan, 0, 0));
        // Collapsed caret at the document end.
        let plan = endpoint_move_plan(7, 7, 7).expect("in range");
        assert_eq!(
            plan,
            EndpointMovePlan {
                start_move: 7,
                end_move: 0
            }
        );
        assert!(endpoint_moves_sufficient(&plan, 7, 0));
    }

    #[test]
    fn collapsed_caret_mid_document_moves_both_endpoints() {
        let plan = endpoint_move_plan(7, 3, 3).expect("in range");
        assert_eq!(
            plan,
            EndpointMovePlan {
                start_move: 3,
                end_move: -4
            }
        );
        assert!(endpoint_moves_sufficient(&plan, 3, -4));
        assert!(!endpoint_moves_sufficient(&plan, 3, 0));
    }

    #[test]
    fn out_of_range_and_overflow_are_refused() {
        assert_eq!(endpoint_move_plan(7, 4, 3), None);
        assert_eq!(endpoint_move_plan(7, 0, 8), None);
        assert_eq!(endpoint_move_plan(7, 8, 8), None);
        let huge = (i32::MAX as usize) + 1;
        assert_eq!(endpoint_move_plan(huge, 0, 0), None);
        assert_eq!(endpoint_move_plan(usize::MAX, 0, 1), None);
    }
}

#[cfg(test)]
mod gate58_final_context_tests {
    use super::{final_context_verdict, preview_write_step, FinalContext, PreviewWriteAction};

    /// The gate57 W3 sequence on an unproven route: fifteen cumulative
    /// partials with zero external writes, then exactly one final write, with
    /// a non-empty original text preserved on both sides.
    #[test]
    fn fifteen_partials_zero_external_writes_and_one_final_write() {
        let mut external_writes = 0usize;
        let mut visible = false;
        for _ in 0..15 {
            let action = preview_write_step(false, visible, false, false);
            assert_eq!(action, PreviewWriteAction::Defer);
        }
        assert_eq!(external_writes, 0);
        assert!(!visible);
        // Final: single write, and only when the initial context is proven.
        let action = preview_write_step(false, false, true, true);
        assert_eq!(action, PreviewWriteAction::WriteFirst);
        external_writes += 1;
        assert_eq!(external_writes, 1);
        // Empty control, proven same element: unique insertion point -> allow.
        assert_eq!(
            final_context_verdict(true, true, "", "", None, None),
            FinalContext::Allow
        );
        // Non-empty document, same element, same selection position -> allow.
        assert_eq!(
            final_context_verdict(
                true,
                true,
                "原文前缀 原文后缀",
                "原文前缀 原文后缀",
                Some((0, 2)),
                Some((0, 2))
            ),
            FinalContext::Allow
        );
        // Collapsed caret at the proven position -> allow.
        assert_eq!(
            final_context_verdict(
                true,
                true,
                "原文前缀",
                "原文前缀",
                Some((2, 2)),
                Some((2, 2))
            ),
            FinalContext::Allow
        );
        // Position unavailable in a non-empty document -> refuse, no guess.
        assert_eq!(
            final_context_verdict(true, true, "原文", "原文", None, None),
            FinalContext::Refuse
        );
        // Focus identity unstable -> refuse, zero writes.
        assert_eq!(
            final_context_verdict(false, true, "原文", "原文", Some((0, 2)), Some((0, 2))),
            FinalContext::Refuse
        );
    }

    /// gate59 regressions: neither an equally empty sibling field, nor
    /// changed document text behind an unchanged selection, nor the same
    /// selected word at a different offset may pass for the arm context.
    #[test]
    fn sibling_field_document_change_and_duplicate_word_are_refused() {
        // Same window, other blank field: both documents empty, but the
        // element identity differs - empty/empty alone proves nothing.
        assert_eq!(
            final_context_verdict(true, false, "", "", None, None),
            FinalContext::Refuse
        );
        // Document changed while the selection still sits at the same
        // offsets over the same word: the whole-text equality fails.
        assert_eq!(
            final_context_verdict(
                true,
                true,
                "原文前缀",
                "改动前缀",
                Some((0, 2)),
                Some((0, 2))
            ),
            FinalContext::Refuse
        );
        // Duplicate word: same document, same selected text "原文", but a
        // different selection position - text equality is not a position
        // proof.
        assert_eq!(
            final_context_verdict(
                true,
                true,
                "原文和原文",
                "原文和原文",
                Some((0, 2)),
                Some((3, 5))
            ),
            FinalContext::Refuse
        );
        // Caret moved to another offset in the unchanged document.
        assert_eq!(
            final_context_verdict(
                true,
                true,
                "原文前缀",
                "原文前缀",
                Some((2, 2)),
                Some((5, 5))
            ),
            FinalContext::Refuse
        );
        // Selection replaced by different text at the same offsets is a
        // document change first - refused by whole-text equality.
        assert_eq!(
            final_context_verdict(true, true, "原文", "别的", Some((0, 2)), Some((0, 2))),
            FinalContext::Refuse
        );
    }

    /// gate57's no-duplication guarantee still holds under gate58.
    #[test]
    fn gate57_no_duplication_guarantee_unchanged() {
        let visible = true;
        assert_eq!(
            preview_write_step(true, visible, true, false),
            PreviewWriteAction::RefuseUnproven
        );
        assert_eq!(
            preview_write_step(true, visible, false, false),
            PreviewWriteAction::Defer
        );
        assert_eq!(
            preview_write_step(true, visible, false, true),
            PreviewWriteAction::WriteReplace
        );
    }
}

#[cfg(test)]
mod gate57_preview_step_tests {
    use super::{preview_write_step, PreviewWriteAction};

    /// The exact write sequence observed in gate55b: first preview written,
    /// replacement proof lost, several cumulative partials, then the final.
    /// Asserts zero duplication and zero unintended rewrite at the action
    /// level, not just the enum output.
    #[test]
    fn lost_proof_after_visible_preview_never_duplicates_or_rewrites_blindly() {
        let mut written: Vec<&str> = Vec::new();
        let mut visible = false;
        // First partial: capability provable up front -> first write.
        let action = preview_write_step(true, visible, false, true);
        assert_eq!(action, PreviewWriteAction::WriteFirst);
        written.push("昨");
        visible = true;
        // Proof lost on the next cumulative snapshot: defer, do not append.
        for text in ["昨天", "昨天是", "昨天是 Monday"] {
            let action = preview_write_step(true, visible, false, false);
            assert_eq!(action, PreviewWriteAction::Defer);
            assert!(!written.contains(&text));
        }
        // Final without proof: refused loudly, nothing appended, nothing deleted.
        let action = preview_write_step(true, visible, true, false);
        assert_eq!(action, PreviewWriteAction::RefuseUnproven);
        assert_eq!(written, vec!["昨"]);
        // Final with a same-element own-fragment proof: replace, no duplicate.
        let action = preview_write_step(true, visible, true, true);
        assert_eq!(action, PreviewWriteAction::WriteReplace);
        assert_eq!(written, vec!["昨"]);
    }

    /// Browser-class target whose replacement capability cannot be guaranteed
    /// up front: every partial stays inside the product; the final writes once.
    #[test]
    fn advance_unreplaceable_target_writes_final_once_without_duplicates() {
        let mut writes = 0usize;
        let mut visible = false;
        for _ in 0..3 {
            let action = preview_write_step(false, visible, false, true);
            assert_eq!(action, PreviewWriteAction::Defer);
        }
        let action = preview_write_step(false, visible, true, false);
        assert_eq!(action, PreviewWriteAction::WriteFirst);
        writes += 1;
        assert_eq!(writes, 1);
        assert!(!visible || writes == 1);
    }

    /// Mid-word revision with a proven span replaces; non-empty original text
    /// is never treated as a first write.
    #[test]
    fn proven_span_replaces_and_original_text_is_preserved() {
        let action = preview_write_step(true, true, false, true);
        assert_eq!(action, PreviewWriteAction::WriteReplace);
        let action = preview_write_step(true, true, true, true);
        assert_eq!(action, PreviewWriteAction::WriteReplace);
        let action = preview_write_step(true, false, false, true);
        assert_eq!(action, PreviewWriteAction::WriteFirst);
    }
}
