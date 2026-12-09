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

pub fn send_message_op_name(message: u32) -> String {
    match message {
        0x000C => "WM_SETTEXT".into(),
        0x000D => "WM_GETTEXT".into(),
        0x000E => "WM_GETTEXTLENGTH".into(),
        0x00B0 => "EM_GETSEL".into(),
        0x00B1 => "EM_SETSEL".into(),
        0x00C2 => "EM_REPLACESEL".into(),
        other => format!("message-{other:04X}"),
    }
}

#[cfg(test)]
mod tests {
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
