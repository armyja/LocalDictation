use super::*;

/// gate35: bounded focus restore. The correction bar is an activating window,
/// so SendInput needs the target back in the foreground; the restore is
/// verified against GetForegroundWindow, never assumed.
fn restore_foreground_bounded(hwnd: isize) -> bool {
    for attempt in 0..10 {
        if win32::set_foreground_window(hwnd) {
            if win32::foreground_window() == hwnd {
                return true;
            }
        }
        if attempt == 9 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    win32::foreground_window() == hwnd
}

/// gate35: keyboard-tier correction apply. No EM_SETSEL/WM_GETTEXT/
/// EM_REPLACESEL against the opaque handle: the mechanism comes from the
/// pure [`ld_core::text_commit_plan::corr_apply_mechanism`] dispatch, the
/// span deletion from [`ld_core::text_commit_plan::keyboard_span_deletion`],
/// and anything unproven fails loudly without a blind write.
pub fn apply_keyboard_span(
    state: &KeyboardApplyState,
    start: usize,
    end: usize,
    replacement: &str,
    expected_wrong: &str,
) -> Result<&'static str, String> {
    let own = state.own_fragment;
    // gate37 ordering: restore the target's foreground FIRST, then evaluate
    // the identity. While the correction bar holds the foreground the target
    // thread's focus field can read 0, so evaluating identity before the
    // restore failed the proof on every target (gate35/36 W3 rounds:
    // identity_stable=false with focus_restored=true).
    let focus_restored = restore_foreground_bounded(state.active);
    let (identity_stable, identity_diag) = match state.identity {
        Some(captured) => match win32::target_identity(captured.window) {
            Some((window, pid, thread)) => {
                let focus_exists = win32::thread_focus_exists(thread);
                let stable = captured.window == window
                    && captured.pid == pid
                    && captured.thread == thread
                    && focus_exists;
                (
                    stable,
                    ld_core::text_commit_plan::format_identity_diag(
                        (captured.window, captured.pid, captured.thread),
                        (window, pid, thread),
                        focus_exists,
                    ),
                )
            }
            None => (
                false,
                ld_core::text_commit_plan::format_identity_diag(
                    (captured.window, captured.pid, captured.thread),
                    (0, 0, 0),
                    false,
                ),
            ),
        },
        None => (false, "diag identity check: expected=none".to_string()),
    };
    crate::app::note(&identity_diag);
    if !identity_stable {
        return Err("输入焦点身份已变化，已停止替换".into());
    }
    // gate41: the keyboard apply now runs on verified UIA TextPattern state
    // only. The document is read before and after; the span is selected by
    // moving range endpoints (no offset compensation); the selection and the
    // post-replacement document are both read back. Anything unproven refuses
    // before the body changes, and a mismatched post-read claims nothing.
    // gate43: every read, selection and write resolves through the saved
    // element identity (RuntimeId + window attribution), captured at arm
    // time while the target held focus. Two identical controls, a lost focus
    // or a recreated element refuse instead of guessing; the pre-write check
    // re-verifies that focus attribution points at that element, and the
    // post-read accepts same-element evidence only.
    let probe = crate::uia_metadata::tree_probe(state.active);
    crate::app::note(&crate::uia_metadata::format_tree_probe(&probe));
    crate::app::note(&crate::uia_metadata::staged_probe(state.active));
    let saved_runtime = state
        .element_identity
        .as_ref()
        .map(|identity| identity.runtime_id.clone());
    // gate47: one candidate snapshot feeds both the log and the decision.
    let raw_candidates = crate::uia_metadata::candidate_identities_raw(state.active);
    let candidates = crate::uia_metadata::candidate_identities(state.active);
    let match_count = candidates
        .iter()
        .filter(|candidate| {
            saved_runtime
                .as_deref()
                .is_some_and(|saved| saved == &candidate.runtime_id)
        })
        .count();
    crate::app::note(&crate::uia_metadata::format_candidate_diag(
        state.element_identity.as_ref(),
        &raw_candidates,
        &candidates,
        match_count,
    ));
    let candidate_ids: Vec<Option<Vec<i32>>> = candidates
        .into_iter()
        .map(|identity| Some(identity.runtime_id))
        .collect();
    let resolve = ld_core::text_commit_plan::resolve_element_verdict(
        saved_runtime.as_deref(),
        &candidate_ids,
    );
    crate::app::note(&format!(
        "diag corr apply resolve: candidates={} verdict={:?}",
        candidate_ids.len(),
        resolve
    ));
    let outcome = match resolve {
        ld_core::text_commit_plan::ElementResolveVerdict::Unique => {
            crate::uia_metadata::resolve_saved_element(
                state.active,
                saved_runtime.as_deref().unwrap_or(&[]),
            )
        }
        _ => crate::uia_metadata::ResolveOutcome {
            element: None,
            raw_matches: 0,
            distinct: 0,
            compare_conflicts: 0,
        },
    };
    crate::app::note(&format!(
        "diag corr apply resolve element: raw={} distinct={} compare_conflicts={}",
        outcome.raw_matches, outcome.distinct, outcome.compare_conflicts
    ));
    let element = match outcome.element {
        Some(element) => element,
        None => {
            return Err("元素身份不可唯一核验，apply 已在按键前停止".into());
        }
    };
    // gate47: the pre-write focus check is recorded, not inferred from the
    // Unique verdict or the identity match.
    let focus_precheck = crate::uia_metadata::focused_runtime_id(state.active).as_deref()
        == saved_runtime.as_deref();
    crate::app::note(&format!(
        "diag corr apply focus precheck: match={}",
        focus_precheck
    ));
    if !focus_precheck {
        return Err("焦点归属未指向已保存元素，apply 已在按键前停止".into());
    }
    let text_pattern = crate::uia_metadata::element_has_text_pattern(&element);
    let value_pattern = crate::uia_metadata::element_has_value(&element);
    // gate48: the anchor reads the document of the resolved element itself;
    // a window-route read could anchor on a different element's document.
    let document_now = crate::uia_metadata::element_document_text(&element);
    let now_doc: Option<Vec<u16>> = document_now
        .as_deref()
        .map(|text| text.encode_utf16().collect());
    let expected_wrong: Vec<u16> = expected_wrong.encode_utf16().collect();
    let written: Option<(Vec<u16>, usize)> = state
        .written_utf16
        .as_deref()
        .zip(state.own_fragment.map(|(written_start, _)| written_start))
        .map(|(text, written_start)| (text.to_vec(), written_start));
    let anchor = ld_core::text_commit_plan::apply_fragment_anchor_verdict(
        now_doc.as_deref(),
        written
            .as_ref()
            .map(|(written, written_start)| (written.as_slice(), *written_start)),
        start,
        end,
        &expected_wrong,
    );
    let route = ld_core::text_commit_plan::apply_route_verdict(text_pattern, value_pattern);
    crate::app::note(&format!(
        "diag corr apply precondition: identity_stable={} focus_restored={} anchor={:?} route={:?}",
        identity_stable, focus_restored, anchor, route
    ));
    match anchor {
        ld_core::text_commit_plan::FragmentAnchorVerdict::NoDocument => {
            Err("目标未提供可核验的 UIA 文档，apply 已在按键前停止".into())
        }
        ld_core::text_commit_plan::FragmentAnchorVerdict::FragmentMismatch => {
            Err("自有写入片段位置不符，apply 已停止".into())
        }
        ld_core::text_commit_plan::FragmentAnchorVerdict::SpanMismatch => {
            Err("纠错选区与错文不符，apply 已停止".into())
        }
        ld_core::text_commit_plan::FragmentAnchorVerdict::Proceed => match route {
            ld_core::text_commit_plan::ApplyRoute::Refuse => {
                Err("目标元素未提供 TextPattern 或 ValuePattern，apply 已在按键前停止".into())
            }
            ld_core::text_commit_plan::ApplyRoute::TextPatternSpan => {
                let (written_start, written_len) =
                    own.ok_or_else(|| "无可核对的自有写入片段，已停止替换".to_string())?;
                let _ = (written_start, written_len);
                let (selected, select_diag) =
                    crate::uia_metadata::select_span_on_element(&element, start, end);
                crate::app::note(&crate::uia_metadata::format_span_select_diag(
                    start,
                    end,
                    &select_diag,
                    selected.is_some(),
                ));
                let selected =
                    selected.ok_or_else(|| "UIA 选区不可核验，apply 已停止".to_string())?;
                if selected.encode_utf16().collect::<Vec<u16>>() != expected_wrong {
                    crate::app::note(&format!(
                        "diag corr select mismatch: span={}..{} expected_len_utf16={} observed_len_utf16={} doc_len_utf16={}",
                        start,
                        end,
                        expected_wrong.len(),
                        selected.encode_utf16().count(),
                        now_doc.as_deref().map_or(0, |doc| doc.len()),
                    ));
                    return Err("选区读回与错文不符，apply 已停止".into());
                }
                let replacement_utf16: Vec<u16> = replacement.encode_utf16().collect();
                let expected_after = ld_core::win32_ops::expected_replaced_document(
                    now_doc.as_deref().unwrap_or(&[]),
                    start,
                    end,
                    &replacement_utf16,
                );
                // SendInput queues the keystrokes. Retry only the read,
                // using the same element and document source as the anchor.
                win32::send_unicode_backspaces_then(0, &replacement_utf16)?;
                let deadline = Instant::now() + ld_core::readback::READBACK_RETRY_DEADLINE;
                let mut reads = 0;
                let (post_ok, observed_len) = loop {
                    reads += 1;
                    let after = crate::uia_metadata::element_document_text(&element)
                        .map(|text| text.encode_utf16().collect::<Vec<_>>());
                    let observed_len = after.as_ref().map(Vec::len);
                    let matches = ld_core::text_commit_plan::apply_post_verdict(
                        after.as_deref(),
                        &expected_after,
                    );
                    match ld_core::readback::readback_verdict(matches, Instant::now() >= deadline) {
                        ld_core::readback::ReadbackVerdict::Match => break (true, observed_len),
                        ld_core::readback::ReadbackVerdict::Mismatch => {
                            break (false, observed_len)
                        }
                        ld_core::readback::ReadbackVerdict::Retry => {
                            std::thread::sleep(ld_core::readback::READBACK_RETRY_INTERVAL);
                        }
                    }
                };
                crate::app::note(&format!(
                    "diag corr apply post: route=text-pattern replacement_len_utf16={} expected_len_utf16={} observed_len_utf16={observed_len:?} reads={reads} post_ok={post_ok}",
                    replacement_utf16.len(),
                    expected_after.len(),
                ));
                if !post_ok {
                    return Err("替换后读回核对失败，已停止确认".into());
                }
                crate::app::note(&format!(
                    "diag corr replace span: provenance=text-pattern-verified span={}..{} replacement_len={}",
                    start,
                    end,
                    replacement.chars().count(),
                ));
                Ok("text-pattern-verified")
            }
            ld_core::text_commit_plan::ApplyRoute::ValueWholeSplice => {
                let (written_start, written_len) =
                    own.ok_or_else(|| "无可核对的自有写入片段，已停止替换".to_string())?;
                let _ = (written_start, written_len);
                let before: Vec<u16> = now_doc.as_deref().unwrap_or(&[]).to_vec();
                let replacement_utf16: Vec<u16> = replacement.encode_utf16().collect();
                let expected_after = ld_core::win32_ops::expected_replaced_document(
                    &before,
                    start,
                    end,
                    &replacement_utf16,
                );
                let spliced: String = String::from_utf16_lossy(&expected_after);
                crate::uia_metadata::element_set_value(&element, &spliced)
                    .ok_or_else(|| "ValuePattern 整值写入不可核验，apply 已停止".to_string())?;
                let after: Option<Vec<u16>> = crate::uia_metadata::element_value(&element)
                    .as_deref()
                    .map(|text| text.encode_utf16().collect());
                let post_ok = ld_core::text_commit_plan::apply_post_verdict(
                    after.as_deref(),
                    &expected_after,
                );
                crate::app::note(&format!(
                    "diag corr apply post: route=value-whole replacement_len={} post_ok={}",
                    replacement.chars().count(),
                    post_ok
                ));
                if !post_ok {
                    return Err("替换后同元素读回核对失败，已停止确认".into());
                }
                crate::app::note(&format!(
                    "diag corr replace span: provenance=value-whole-verified span={}..{} replacement_len={}",
                    start,
                    end,
                    replacement.chars().count(),
                ));
                Ok("value-whole-verified")
            }
        },
    }
}
