/// gate14 regression: two consecutive cumulative replacements must land
/// exactly once each (no duplicated prefix) and verify against the real
/// standard Edit control, including the bounded post-send read-back.
///
/// Interactive-only, following the project convention at
/// `main.rs`'s SendInput smoke test: `SetForegroundWindow`/`SendInput`
/// need a real desktop foreground, and session 0 (WMI/SSH) has none —
/// D3's gate15 showed error 1400 there. Run on an interactive session
/// with `cargo test -p ld-windows --bin ld-windows consecutive_cumulative
/// -- --ignored --nocapture`, or rely on the gate14 W3 Edit+ASR E2E.
#[test]
#[ignore = "requires an interactive Windows desktop; SendInput is denied in SSH sessions"]
fn consecutive_cumulative_replacements_land_once_and_verify() {
    // Session 0 has no interactive foreground: skip loudly rather than
    // failing a gate that can never pass there.
    let mut session_id = 0u32;
    let mapped = unsafe {
        windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(
            std::process::id(),
            &mut session_id,
        )
    };
    if mapped == 0 || session_id == 0 {
        eprintln!(
            "skipped: non-interactive session (id {session_id}); rerun with --ignored on an interactive desktop"
        );
        return;
    }
    win32::with_test_edit_control("", |hwnd| {
        win32::show_and_focus(hwnd)?;
        let mut target = SafeEditTarget::open(1)?;
        target.replace_own_text(1, "昨")?;
        target.replace_own_text(1, "昨天是 Monday")?;
        let document = snapshot(hwnd)?.0;
        let expected: Vec<u16> = "昨天是 Monday".encode_utf16().collect();
        assert_eq!(
            document, expected,
            "final document must equal the last replacement"
        );
        Ok(())
    })
    .expect("consecutive replacements")
}

use super::*;

#[test]
fn known_buttons_are_ineligible_without_rejecting_opaque_targets() {
    let mut focused = ld_core::text_target::store_notepad_uia_observation();
    focused.control_type = windows::Win32::UI::Accessibility::UIA_ButtonControlTypeId.0;
    assert!(is_known_non_text_target(false, Some(&focused)));
    assert!(!is_known_non_text_target(false, None));
    assert!(!is_known_non_text_target(true, Some(&focused)));
    focused.control_type = ld_core::text_target::CONTROL_TYPE_EDIT;
    assert!(!is_known_non_text_target(false, Some(&focused)));
}

#[test]
fn password_style_rejects_before_calling_text_reader() {
    let mut read_called = false;
    let result = with_readable_edit_snapshot("Edit", ES_PASSWORD, || {
        read_called = true;
        Ok(())
    });
    assert_eq!(result.unwrap_err(), "密码框不会读取选区或写入听写");
    assert!(!read_called);
}

#[test]
fn readonly_style_rejects_before_calling_text_reader() {
    let mut read_called = false;
    let result = with_readable_edit_snapshot("Edit", ES_READONLY, || {
        read_called = true;
        Ok(())
    });
    assert_eq!(result.unwrap_err(), "当前输入框是只读的");
    assert!(!read_called);
}

#[test]
fn hotword_context_uses_only_text_around_the_verified_selection() {
    let initial: Vec<u16> = "左侧上下文选中文字右侧上下文".encode_utf16().collect();
    let selection_start = "左侧上下文".encode_utf16().count();
    let selection_end = selection_start + "选中文字".encode_utf16().count();
    assert_eq!(
        nearby_context_from_snapshot(&initial, selection_start, selection_end).unwrap(),
        "左侧上下文右侧上下文"
    );
    assert!(nearby_context_from_snapshot(&initial, 9, 2).is_err());
    assert!(nearby_context_from_snapshot(&initial, 2, initial.len() + 1).is_err());
}

#[test]
fn standard_edit_selection_is_replaced_then_only_own_preview_is_revised() {
    win32::with_test_edit_control("🙂前缀选词后缀🚀", |hwnd| {
        win32::set_selection(hwnd, 4, 6)?;
        let class = win32::window_class(hwnd)?;
        let style = win32::window_style(hwnd);
        let (initial, start, end) =
            with_readable_edit_snapshot(&class, style, || snapshot(hwnd))?;
        assert_eq!(String::from_utf16_lossy(&initial), "🙂前缀选词后缀🚀");
        assert_eq!((start, end), (4, 6));

        let mut target = SafeEditTarget::from_initial_snapshot(
            7,
            FocusTarget {
                active: hwnd,
                focus: hwnd,
            },
            style,
            initial,
            start,
            end,
        )?;
        assert!(target.snapshot_matches_current(&target.initial, start, end));
        assert_eq!(
            target.expected_before(),
            "🙂前缀选词后缀🚀".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(target.replacement_range(), (4, 6));

        replace_edit_selection(hwnd, "临时识别")?;
        let (first_text, first_start, first_end) = snapshot(hwnd)?;
        target.previous = "临时识别".encode_utf16().collect();
        target.has_written = true;
        assert_eq!(
            String::from_utf16_lossy(&first_text),
            "🙂前缀临时识别后缀🚀"
        );
        assert_eq!((first_start, first_end), (8, 8));
        assert!(target.snapshot_matches_current(&first_text, first_start, first_end));
        assert_eq!(target.replacement_range(), (4, 8));

        win32::set_selection(hwnd, 4, 8)?;
        replace_edit_selection(hwnd, "最终")?;
        let (final_text, final_start, final_end) = snapshot(hwnd)?;
        target.previous = "最终".encode_utf16().collect();
        assert_eq!(String::from_utf16_lossy(&final_text), "🙂前缀最终后缀🚀");
        assert_eq!((final_start, final_end), (6, 6));
        assert!(target.snapshot_matches_current(&final_text, final_start, final_end));
        Ok(())
    })
    .unwrap();
}

#[test]
fn native_edit_accepts_multiline_template_text_as_one_replacement() {
    win32::with_test_edit_control("头选区尾", |hwnd| {
        win32::set_selection(hwnd, 1, 3)?;
        let body: Vec<u16> = "第一行\r\n第二行".encode_utf16().collect();
        win32::replace_selection_em_replace(hwnd, &body)?;
        let (text, start, end) = snapshot(hwnd)?;
        assert_eq!(String::from_utf16_lossy(&text), "头第一行\r\n第二行尾");
        assert_eq!((start, end), (1 + body.len(), 1 + body.len()));
        Ok(())
    })
    .unwrap();
}

#[test]
fn standard_edit_empty_selection_inserts_at_caret_and_preserves_suffix() {
    win32::with_test_edit_control("左侧右侧", |hwnd| {
        win32::set_selection(hwnd, 2, 2)?;
        let class = win32::window_class(hwnd)?;
        let style = win32::window_style(hwnd);
        let (initial, start, end) =
            with_readable_edit_snapshot(&class, style, || snapshot(hwnd))?;
        assert_eq!((start, end), (2, 2));

        let mut target = SafeEditTarget::from_initial_snapshot(
            8,
            FocusTarget {
                active: hwnd,
                focus: hwnd,
            },
            style,
            initial,
            start,
            end,
        )?;
        assert!(target.snapshot_matches_current(&target.initial, start, end));
        assert_eq!(
            target.expected_before(),
            "左侧右侧".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!(target.replacement_range(), (2, 2));

        replace_edit_selection(hwnd, "临时内容")?;
        let (first_text, first_start, first_end) = snapshot(hwnd)?;
        target.previous = "临时内容".encode_utf16().collect();
        target.has_written = true;
        assert_eq!(String::from_utf16_lossy(&first_text), "左侧临时内容右侧");
        assert_eq!((first_start, first_end), (6, 6));
        assert!(target.snapshot_matches_current(&first_text, first_start, first_end));
        assert_eq!(target.replacement_range(), (2, 6));

        win32::set_selection(hwnd, 2, 6)?;
        replace_edit_selection(hwnd, "最终")?;
        let (final_text, final_start, final_end) = snapshot(hwnd)?;
        target.previous = "最终".encode_utf16().collect();
        assert_eq!(String::from_utf16_lossy(&final_text), "左侧最终右侧");
        assert_eq!((final_start, final_end), (4, 4));
        assert!(target.snapshot_matches_current(&final_text, final_start, final_end));
        Ok(())
    })
    .unwrap();
}

fn replace_edit_selection(hwnd: isize, replacement: &str) -> Result<(), String> {
    let units: Vec<u16> = replacement.encode_utf16().chain([0]).collect();
    win32::send_message(hwnd, 0x00C2, 1, units.as_ptr() as isize)?; // EM_REPLACESEL
    Ok(())
}
