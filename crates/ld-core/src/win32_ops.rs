//! Pure names for the Win32 messages the input path sends, so timeout
//! diagnostics can label the operation without any platform code.

/// Map a message id to the name used in diagnostic lines. Unknown ids get a
/// stable hex label so the line stays well formed.
/// Pure decision for the bounded correction-apply focus restore
/// (gate25): the correction bar takes the foreground when it is clicked, so
/// the apply path must put the target's **top-level** window back in front
/// and confirm the GUI focus returned to the target Edit child control
/// before any SendInput. `foreground`/`gui_focus` are observed hwnds;
/// `root` is the top-level ancestor of the Edit child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusRestoreVerdict {
    /// Foreground is the target's top-level window and the GUI focus is the
    /// target Edit: safe to inject.
    Restored,
    /// Not there yet; retry until the caller's deadline expires.
    Retry,
    /// The deadline expired: fail loudly, do not inject.
    Failed,
}

pub fn focus_restore_verdict(
    foreground: isize,
    root: isize,
    gui_focus: Option<isize>,
    control: isize,
    expired: bool,
) -> FocusRestoreVerdict {
    if expired {
        return FocusRestoreVerdict::Failed;
    }
    if foreground == root && gui_focus == Some(control) {
        FocusRestoreVerdict::Restored
    } else {
        FocusRestoreVerdict::Retry
    }
}

/// Pure formatting for the target-rejection diagnostic (gate27): the focused
/// HWND/PID/class and the foreground top-level HWND/PID/class at the moment
/// of the refusal. A missing focus is recorded as an explicit `0` instead of
/// being guessed via WindowFromPoint. No window title, document text or
/// lexicon content is included.
pub fn format_focus_diag(
    focused_hwnd: isize,
    focused_pid: Option<u32>,
    focused_class: &str,
    foreground_hwnd: isize,
    foreground_pid: Option<u32>,
    foreground_class: &str,
) -> String {
    let pid = |value: Option<u32>| value.map_or(0, |value| value);
    format!(
        "diag focus state: focused_hwnd={focused_hwnd} focused_pid={} focused_class={focused_class} foreground_hwnd={foreground_hwnd} foreground_pid={} foreground_class={foreground_class}",
        pid(focused_pid),
        pid(foreground_pid),
    )
}

/// The document expected after replacing UTF-16 range `[start, end)` with
/// `replacement` (the post-replacement read-back contract for the
/// correction apply path). Out-of-range bounds clamp instead of panicking so
/// a stale span fails the comparison loudly rather than crashing.
/// gate34: verify that the post-set_selection read-back actually shows the
/// expected slice at the expected span. The read-back tuple carries the
/// WHOLE document plus the observed selection offsets, so the selection text
/// must be taken as `document[observed]` - comparing the whole document to
/// the expected slice (the gate26 defect) mismatches for every non-trivial
/// document and fails the replacement closed forever.
pub fn replace_span_selection_verified(
    document: &[u16],
    observed_start: usize,
    observed_end: usize,
    expected_start: usize,
    expected_end: usize,
    expected_slice: &[u16],
) -> bool {
    if observed_start != expected_start || observed_end != expected_end {
        return false;
    }
    match document.get(observed_start..observed_end) {
        Some(slice) => slice == expected_slice,
        None => false,
    }
}

pub fn expected_replaced_document(
    before: &[u16],
    start: usize,
    end: usize,
    replacement: &[u16],
) -> Vec<u16> {
    let len = before.len();
    let start = start.min(len);
    let end = end.min(len).max(start);
    let mut out = Vec::with_capacity(len - (end - start) + replacement.len());
    out.extend_from_slice(&before[..start]);
    out.extend_from_slice(replacement);
    out.extend_from_slice(&before[end..]);
    out
}

/// gate39: the message constant the native replacement must send. 0x00B4 is
/// EM_SETRECTNP (no text change); EM_REPLACESEL is 0x00C2. Gate38 W3 evidence:
/// sending 0x00B4 left the document untouched and the post-replacement
/// read-back failed closed.
pub const EM_REPLACESEL: u32 = 0x00C2;
/// EM_SETRECTNP: the constant gate26..38 accidentally sent instead.
pub const EM_SETRECTNP: u32 = 0x00B4;

pub fn send_message_op_name(message: u32) -> String {
    match message {
        0x000C => "WM_SETTEXT".into(),
        0x000D => "WM_GETTEXT".into(),
        0x000E => "WM_GETTEXTLENGTH".into(),
        0x00B0 => "EM_GETSEL".into(),
        0x00B1 => "EM_SETSEL".into(),
        0x00C2 => "EM_REPLACESEL".into(),
        0x00B4 => "EM_SETRECTNP".into(),
        other => format!("message-{other:04X}"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn gate39_em_replace_sel_constant_is_pinned() {
        assert_eq!(EM_REPLACESEL, 0x00C2);
        assert_eq!(EM_SETRECTNP, 0x00B4);
        assert_ne!(EM_REPLACESEL, EM_SETRECTNP);
        assert_eq!(send_message_op_name(EM_REPLACESEL), "EM_REPLACESEL");
        assert_eq!(send_message_op_name(EM_SETRECTNP), "EM_SETRECTNP");
    }

    #[test]
    fn selection_verification_uses_the_slice_not_the_whole_document() {
        // Document "不然是记下来，" (7 UTF-16 units), expected slice "不然是".
        let document: Vec<u16> = "不然是记下来，".encode_utf16().collect();
        let slice: Vec<u16> = "不然是".encode_utf16().collect();
        // Correct offsets: verified through the slice.
        assert!(replace_span_selection_verified(
            &document, 0, 3, 0, 3, &slice
        ));
        // The gate26 defect compared the whole document to the slice; make
        // sure that shape of comparison would have failed (regression pin).
        assert!(document != slice);
        // Wrong observed offsets fail closed.
        assert!(!replace_span_selection_verified(
            &document, 1, 4, 0, 3, &slice
        ));
        // Out-of-range observed span fails closed.
        assert!(!replace_span_selection_verified(
            &document, 0, 99, 0, 3, &slice
        ));
        // Mismatching slice content fails closed.
        let other: Vec<u16> = "记下来".encode_utf16().collect();
        assert!(!replace_span_selection_verified(
            &document, 0, 3, 0, 3, &other
        ));
    }

    use super::*;

    #[test]
    fn known_messages_have_stable_names() {
        assert_eq!(send_message_op_name(0x000C), "WM_SETTEXT");
        assert_eq!(send_message_op_name(0x000D), "WM_GETTEXT");
        assert_eq!(send_message_op_name(0x000E), "WM_GETTEXTLENGTH");
        assert_eq!(send_message_op_name(0x00B0), "EM_GETSEL");
        assert_eq!(send_message_op_name(0x00B1), "EM_SETSEL");
        assert_eq!(send_message_op_name(0x00C2), "EM_REPLACESEL");
    }

    #[test]
    fn unknown_messages_get_a_stable_hex_label() {
        assert_eq!(send_message_op_name(0x0123), "message-0123");
    }

    #[test]
    fn focus_diag_records_zero_focus_explicitly_and_no_text() {
        let line = format_focus_diag(0, None, "", 0x1D90A42, Some(300576), "LDEditHarnessWindow");
        assert!(line.contains("focused_hwnd=0"), "{line}");
        assert!(line.contains("focused_pid=0"), "{line}");
        assert!(
            line.contains(&format!("foreground_hwnd={}", 0x1D90A42)),
            "{line}"
        );
        assert!(
            line.contains("foreground_class=LDEditHarnessWindow"),
            "{line}"
        );
        // A present focus is recorded verbatim, still without titles/text.
        let line = format_focus_diag(
            0x200,
            Some(7),
            "Edit",
            0x100,
            Some(300576),
            "LDEditHarnessWindow",
        );
        assert!(
            line.contains("focused_hwnd=512 focused_pid=7 focused_class=Edit"),
            "{line}"
        );
    }

    #[test]
    fn expected_replaced_document_splices_the_replacement_into_the_span() {
        let before: Vec<u16> = "不然是记下来，".encode_utf16().collect();
        let replacement: Vec<u16> = "不认识".encode_utf16().collect();
        let after = expected_replaced_document(&before, 0, 3, &replacement);
        assert_eq!(String::from_utf16_lossy(&after), "不认识记下来，");
        // Empty replacement deletes the span; full-range replacement
        // overwrites everything; out-of-range bounds clamp.
        let deleted = expected_replaced_document(&before, 0, 3, &[]);
        assert_eq!(String::from_utf16_lossy(&deleted), "记下来，");
        let overwritten = expected_replaced_document(&before, 0, before.len(), &replacement);
        assert_eq!(String::from_utf16_lossy(&overwritten), "不认识");
        let clamped = expected_replaced_document(&before, 0, 99, &replacement);
        assert_eq!(String::from_utf16_lossy(&clamped), "不认识");
    }

    #[test]
    fn focus_restore_requires_top_level_foreground_and_edit_child_focus() {
        use super::FocusRestoreVerdict::*;
        // Foreground == Edit child hwnd alone is NOT success: GetForegroundWindow
        // returns a top-level window, so a child-only match must retry.
        assert_eq!(
            focus_restore_verdict(0x100, 0x100, Some(0x200), 0x200, false),
            Restored
        );
        assert_eq!(
            focus_restore_verdict(0x300, 0x100, Some(0x200), 0x200, false),
            Retry
        );
        assert_eq!(
            focus_restore_verdict(0x100, 0x100, Some(0x300), 0x200, false),
            Retry
        );
        assert_eq!(
            focus_restore_verdict(0x100, 0x100, None, 0x200, false),
            Retry
        );
        // Expired always fails loudly regardless of observed state.
        assert_eq!(
            focus_restore_verdict(0x100, 0x100, Some(0x200), 0x200, true),
            Failed
        );
    }
}
