use super::*;

/// Offer the post-final correction bar (Python `show_correction` with
/// `post_final`): scan the finalized text for one unique near-homophone
/// span and, when found, spawn `ld-settings --correction` with the init
/// payload. Replies are handled by [`spawn_correction_session`].
#[cfg(windows)]
fn offer_post_final_correction(
    live: &mut LiveSession,
    text: &str,
    settings_path: &Path,
) -> Option<crate::input::PendingFixtureApply> {
    let profile = match load_runtime_profile(settings_path) {
        Ok(profile) => profile,
        Err(_) => return None,
    };
    let target = live.target.as_mut()?;
    let nearby = target
        .verified_nearby_context(live.session_id)
        .unwrap_or_default();
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_nanos() as i64)
        .unwrap_or_default();
    let suggestion = match ld_core::correction_protocol::find_post_final_suggestion(
        text, &nearby, &profile, now_ns, 24,
    ) {
        Some(suggestion) => suggestion,
        None => return None,
    };
    let (rel_start, rel_end) = ld_core::correction_protocol::wrong_span_utf16(text, &suggestion);
    // gate38: document coordinates via the target's write offset; a
    // relative span against a residual document rejected every correction.
    let Some((start, end)) = target.absolute_correction_span(rel_start, rel_end) else {
        note("diag correction bar: span unmappable (no write offset recorded)");
        return None;
    };
    let (active, control) = target.target_ids();
    // gate35: the keyboard tier's apply state is captured once, after the
    // commit write, and travels owned into the correction-bar thread.
    let apply_state = target.capture_apply_state();
    let rect = win32::correction_anchor(active, control);
    let init = ld_core::correction_protocol::CorrectionInit {
        wrong: suggestion.wrong.clone(),
        right: String::new(),
        candidates: suggestion.candidates.clone(),
        personal_terms: suggestion
            .candidates
            .iter()
            .filter(|term| profile.personal_terms().contains(term))
            .cloned()
            .collect(),
        notice: String::new(),
        replace_mode: "native".into(),
        title_prefix: "刚才".into(),
        hide_expand: true,
        auto_dismiss_ms: 4500,
        rect,
        has_rect: rect.is_some(),
    };
    let channel = spawn_correction_session(
        settings_path.to_path_buf(),
        init,
        control,
        start,
        end,
        suggestion.wrong.clone(),
        apply_state,
        win32::foreground_process_name(active).unwrap_or_default(),
        suggestion.nearby_tokens(),
        None,
    )?;
    note(&format!(
        "diag correction bar: offered wrong_len={} candidates={}",
        suggestion.wrong.chars().count(),
        suggestion.candidates.len()
    ));
    // gate61: only the fixture offer path registers this as pending;
    // real ASR callers discard the return value.
    Some(crate::input::PendingFixtureApply {
        view: ld_core::correction_protocol::FixturePendingApply {
            wrong: suggestion.wrong.clone(),
            preset_right: suggestion.candidates.first().cloned(),
        },
        inject_tx: channel.inject_tx,
        alive: channel.alive,
    })
}

/// Debug-only deterministic correction-bar acceptance entry (gate23,
/// `--test-corr-fixture` over the control pipe). It bypasses ASR and the
/// physical hotkey only: a standard Edit is focused, the fixed
/// post-format fixture is committed through the production final-commit
/// path (`offer_preview`), and the identical
/// suggestion → spawn correction UI → IPC → apply/remember/cancel chain
/// runs. It validates the correction pipeline and UI only, not ASR.
/// Release builds never receive this event (the control channel itself is
/// Debug-only), so release behaviour is unchanged.
#[cfg(windows)]
/// gate54: dry verification entry - runs the intended-target preflight
/// and the child-focus verdicts without writing anything.
pub(super) fn run_insert_dry(
    window: &mut NativeWindow,
    expected_pid: Option<u32>,
    expected_class: Option<String>,
    expected_focus_id: Option<String>,
) {
    let foreground = win32::foreground_window();
    let observed_class = win32::window_class(foreground).ok();
    let observed_pid = win32::window_process_id(foreground);
    let preflight = ld_core::text_commit_plan::fixture_preflight_verdict(
        expected_class.as_deref(),
        expected_pid,
        foreground == 0,
        observed_class.as_deref(),
        observed_pid,
    );
    note(&format!(
        "diag insert dry preflight: foreground={} class_match={} pid_match={} verdict={:?}",
        foreground != 0,
        match (&expected_class, &observed_class) {
            (Some(expected), Some(observed)) => expected == observed,
            (None, _) => true,
            _ => false,
        },
        match (expected_pid, observed_pid) {
            (Some(expected), Some(observed)) => expected == observed,
            (None, _) => true,
            _ => false,
        },
        preflight
    ));
    if preflight != ld_core::text_commit_plan::FixturePreflight::Proceed {
        note_error("diag insert dry: preflight stop");
        window.set_status("只读预检 · 前台目标与期望不符或不可确认", false);
        return;
    }
    let focused_identity = ld_windows::uia_metadata::focused_identity(foreground as isize);
    note(&ld_windows::uia_metadata::format_focus_probe(
        &focused_identity.probe,
    ));
    let child_verdict = ld_core::text_commit_plan::child_focus_verdict(
        expected_focus_id.as_deref(),
        focused_identity.automation_id.as_deref(),
    );
    note(&format!(
        "diag insert dry child focus: expected_present={} actual_present={} verdict={:?}",
        expected_focus_id.is_some(),
        focused_identity.automation_id.is_some(),
        child_verdict
    ));
    window.set_status(
        match child_verdict {
            ld_core::text_commit_plan::ChildFocusVerdict::Proceed => {
                "只读预检 · 目标与子控件焦点均与期望相符（未写入）"
            }
            ld_core::text_commit_plan::ChildFocusVerdict::Skip => {
                "只读预检 · 目标相符（无子控件期望）"
            }
            ld_core::text_commit_plan::ChildFocusVerdict::Mismatch => {
                "只读预检 · 子控件焦点与期望不符（未写入）"
            }
        },
        false,
    );
}

/// gate61: Debug-only deterministic apply for the pending synthetic
/// fixture correction. The client verb carries no payload; the preset
/// candidate and wrong text come from the pending entry registered at
/// fixture-offer time, and the request line enters the same bar-session
/// channel a UI click uses, so target/focus/selection proof, lexicon
/// ordering (remember=false here), reply and close are unchanged.
/// Every outcome consumes the pending entry: a duplicate request or a
/// request after the bar session ended is refused loudly.
pub(super) fn run_corr_apply_fixture(
    state: &mut crate::input::CorrFixtureApplyState,
    window: &mut NativeWindow,
) {
    use ld_core::correction_protocol::FixtureApplyOutcome;
    let outcome = state.take_apply_line();
    note(&format!(
        "diag corr fixture apply: received outcome={}",
        outcome.name()
    ));
    match outcome {
        FixtureApplyOutcome::Forward(_) => {
            note("diag corr fixture apply: forwarded preset apply remember=false");
            window.set_status("纠错夹具确定性 Apply 已转发（仅应用）", false);
        }
        FixtureApplyOutcome::RefuseExpired => {
            note_error("diag corr fixture apply: refused expired (bar session ended)");
            window.set_status("纠错夹具 Apply 拒绝 · 纠错条会话已结束（过期请求）", false);
        }
        FixtureApplyOutcome::RefuseNoActiveFixture => {
            note_error("diag corr fixture apply: refused no active fixture");
            window.set_status("纠错夹具 Apply 拒绝 · 无活动纠错夹具", false);
        }
        FixtureApplyOutcome::RefuseNoPresetCandidate => {
            note_error("diag corr fixture apply: refused no preset candidate");
            window.set_status("纠错夹具 Apply 拒绝 · 无预置候选", false);
        }
    }
}

pub(super) fn run_corr_fixture(
    session: &mut Option<LiveSession>,
    settings_path: &Path,
    window: &mut NativeWindow,
    corr_counter: &mut u64,
    expected_pid: Option<u32>,
    expected_class: Option<String>,
    expected_focus_id: Option<String>,
    pending_fixture: &mut crate::input::CorrFixtureApplyState,
    offer_correction: bool,
) {
    if session.is_some() {
        note_error("diag corr fixture: busy");
        window.set_status("纠错夹具未注入 · 上一会话未结束", false);
        window.notify("纠错夹具未注入", "上一会话尚未结束，请先完成或取消");
        return;
    }
    // gate63: a new fixture run supersedes any earlier pending entry,
    // even if this run then fails preflight - the old registration
    // must not remain actionable across fixture runs.
    pending_fixture.clear();
    // gate35: intended-target preflight before any SendInput. The
    // intended target must be confirmable: foreground zero or a pid/class
    // mismatch stops the fixture loudly instead of typing the test string
    // into whatever happens to hold the foreground (gate34 W3 round:
    // the text landed in the test terminal).
    let foreground = win32::foreground_window();
    let observed_class = win32::window_class(foreground).ok();
    let observed_pid = win32::window_process_id(foreground);
    let preflight = ld_core::text_commit_plan::fixture_preflight_verdict(
        expected_class.as_deref(),
        expected_pid,
        foreground == 0,
        observed_class.as_deref(),
        observed_pid,
    );
    note(&format!(
        "diag fixture preflight: foreground={} class_match={} pid_match={} verdict={:?}",
        foreground != 0,
        match (&expected_class, &observed_class) {
            (Some(expected), Some(observed)) => expected == observed,
            (None, _) => true,
            _ => false,
        },
        match (expected_pid, observed_pid) {
            (Some(expected), Some(observed)) => expected == observed,
            (None, _) => true,
            _ => false,
        },
        preflight
    ));
    match preflight {
        ld_core::text_commit_plan::FixturePreflight::Proceed => {}
        ld_core::text_commit_plan::FixturePreflight::StopForegroundUnavailable => {
            note_error("diag corr fixture: preflight stop foreground unavailable");
            window.set_status("纠错夹具未注入 · 前台窗口不可确认", false);
            window.notify("纠错夹具未注入", "前台窗口不可确认（foreground=0），已停止");
            return;
        }
        ld_core::text_commit_plan::FixturePreflight::StopTargetMismatch => {
            note_error("diag corr fixture: preflight stop target mismatch");
            window.set_status("纠错夹具未注入 · 前台目标与期望不符", false);
            window.notify("纠错夹具未注入", "前台目标与期望 HWND/PID/类不符，已停止");
            return;
        }
    }
    // gate49: child-focus precheck. The synthetic fixture compares the
    // intended sub-control (UIA AutomationId) against the real focused
    // element before any SendInput; a Chrome top-level class/pid cannot
    // tell an omnibox from a web field. Production dictation keeps
    // following the user's actual focus and is untouched.
    let focused_identity = ld_windows::uia_metadata::focused_identity(foreground as isize);
    note(&ld_windows::uia_metadata::format_focus_probe(
        &focused_identity.probe,
    ));
    let actual_focus_id = focused_identity.automation_id;
    let child_verdict = ld_core::text_commit_plan::child_focus_verdict(
        expected_focus_id.as_deref(),
        actual_focus_id.as_deref(),
    );
    note(&format!(
            "diag fixture child focus: expected_present={} actual_present={} id_matches_expected={} verdict={:?}",
            expected_focus_id.is_some(),
            actual_focus_id.is_some(),
            match (expected_focus_id.as_deref(), actual_focus_id.as_deref()) {
                (Some(expected), Some(actual)) => expected == actual,
                _ => false,
            },
            child_verdict
        ));
    if child_verdict == ld_core::text_commit_plan::ChildFocusVerdict::Mismatch {
        note_error("diag corr fixture: child focus mismatch");
        window.set_status("纠错夹具未注入 · 焦点子控件与期望不符", false);
        window.notify(
            "纠错夹具未注入",
            "焦点子控件（UIA AutomationId）与期望不符或不可核验，已停止",
        );
        return;
    }
    *corr_counter += 1;
    let target = match EditTarget::open(*corr_counter) {
        Ok(target) => target,
        Err(error) => {
            // Own pid in the line: with several ld-* instances alive the
            // control pipe is owned by the oldest one, and a stale
            // instance answering the fixture is otherwise indistinguishable
            // from the current build refusing the target (gate28b W3 round).
            note_error(&format!(
                "diag corr fixture target: pid={} {error}",
                std::process::id()
            ));
            window.set_status(&format!("纠错夹具未上屏 · {error}"), false);
            window.notify("纠错夹具未上屏", &error);
            return;
        }
    };
    let mut live = LiveSession {
        live_output: false,
        template: false,
        recording_indicator: None,
        session_id: *corr_counter,
        target: Some(target),
        template_job: None,
        delivered_chars: 0,
        latest_text: String::new(),
        output_focus: None,
        written: String::new(),
        written_units: 0,
        retry_preview: false,
        preview_blocked: false,
        finalizing: true,
        preview: StablePreview::new(),
        started_at: Instant::now(),
    };
    let text = ld_core::correction_protocol::CORR_FIXTURE_TEXT;
    if let Err(error) = offer_preview(&mut live, text, true) {
        note_error(&format!("diag corr fixture commit: {error}"));
        window.set_status(&format!("纠错夹具未上屏 · {error}"), false);
        window.notify("纠错夹具未上屏", &error);
        return;
    }
    // Length only: the fixture text itself never reaches the log.
    // gate35: `injected_len` is the requested/injected length; the
    // read-back provenance states whether the document was verified, so
    // an injected length never reads as a verified success.
    note(&format!(
        "diag corr fixture: injected_len={} readback={}",
        text.chars().count(),
        live.target
            .as_ref()
            .expect("fixture target")
            .readback_provenance()
    ));
    if offer_correction {
        if let Some(registered) = offer_post_final_correction(&mut live, text, settings_path) {
            note("diag corr fixture: pending preset apply registered");
            pending_fixture.register(registered);
        }
        *session = None;
        window.set_status("待命 · 纠错夹具已注入（仅验证纠错管线，非 ASR）", false);
    } else {
        *session = None;
        window.set_status("待命 · 仅插入夹具已注入（无纠错条、无播种）", false);
    }
}

/// Run one correction bar process: write the init payload to its stdin,
/// read request lines from its stdout and answer with apply/remember/
/// suggest replies. The document replacement goes through the raw control
/// handle. Remembering stores a reading and local context tokens.
#[cfg(windows)]
pub(super) fn spawn_correction_session(
    settings_path: PathBuf,
    init: ld_core::correction_protocol::CorrectionInit,
    control: isize,
    start: usize,
    end: usize,
    expected_wrong: String,
    apply_state: Option<crate::input::KeyboardApplyState>,
    app_id: String,
    nearby: Vec<String>,
    verified_document: Option<(u32, String)>,
) -> Option<crate::input::CorrInjectChannel> {
    use std::io::{BufRead, Write};
    use std::process::{Command, Stdio};

    let settings_exe = match win32::settings_executable() {
        Ok(path) => path,
        Err(error) => {
            note(&format!("diag correction bar: spawn failed {error}"));
            return None;
        }
    };
    let Ok(mut child) = Command::new(&settings_exe)
        .arg("--correction")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        note("diag correction bar: spawn failed (process)");
        return None;
    };
    let Some(mut stdin) = child.stdin.take() else {
        note("diag correction bar: spawn failed (stdin)");
        return None;
    };
    let offered = init.candidates.first().cloned();
    let owner = win32::window_process_id(control);
    let Ok(payload) = serde_json::to_string(&init) else {
        return None;
    };
    if writeln!(stdin, "{payload}").is_err() {
        note("diag correction bar: init write failed");
        return None;
    }
    let Some(stdout) = child.stdout.take() else {
        return None;
    };
    let reader = std::io::BufReader::new(stdout);
    // The bar is a child process: its pid identifies the foreground
    // window while the bar is open, for the bounded diagnostics below.
    let bar_pid = child.id();
    // gate61: the bar's stdout lines and synthetic fixture-apply lines
    // converge on one channel consumed by the same request loop below,
    // so a deterministic apply takes the identical parse/apply/reply
    // chain as a bar click. EOF on the bar stdout clears liveness.
    let (line_tx, line_rx) = std::sync::mpsc::channel::<String>();
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let forward_alive = std::sync::Arc::clone(&alive);
    let forward_tx = line_tx.clone();
    std::thread::spawn(move || {
        for line in reader.lines() {
            let Ok(line) = line else { break };
            if forward_tx.send(line).is_err() {
                break;
            }
        }
        forward_alive.store(false, std::sync::atomic::Ordering::SeqCst);
        // Wake even if another debug sender still owns a channel clone.
        // EOF is not a user rejection and must not train the dictionary.
        let _ = forward_tx.send(String::new());
    });
    let thread_alive = std::sync::Arc::clone(&alive);
    std::thread::spawn(move || {
        let profile = load_runtime_profile(&settings_path).ok();
        let db = ld_core::lexicon_store::LexiconDb::new(ld_core::lexicon_store::lexicon_path(
            &settings_path,
        ));
        let can_learn = || {
            ld_core::settings_write::read_learning_enabled(&settings_path).unwrap_or(false)
                && !db.is_app_history_disabled(&app_id).unwrap_or(true)
        };
        let remember_pair = |wrong: &str, right: &str| {
            let tokens = if wrong == expected_wrong {
                nearby.as_slice()
            } else {
                &[]
            };
            db.remember_reading(wrong, right, &app_id, tokens)
        };
        while let Ok(line) = line_rx.recv() {
            if line.is_empty() && !thread_alive.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            let request = match ld_core::correction_protocol::parse_correction_request(line.trim())
            {
                Ok(request) => request,
                Err(_) => continue,
            };
            use ld_core::correction_protocol::CorrectionRequest;
            let action_name = match &request {
                CorrectionRequest::Expand => "expand",
                CorrectionRequest::Cancel => "cancel",
                CorrectionRequest::Suggest { .. } => "suggest",
                CorrectionRequest::RememberOnly { .. } => "remember_only",
                CorrectionRequest::Apply { .. } => "apply",
                CorrectionRequest::InvalidPair { .. } => "invalid_pair",
                CorrectionRequest::Unknown => "unknown",
            };
            // Bounded diagnostics: action name, who holds the foreground
            // (the target's top-level window, the correction bar, or
            // something else such as an overlay), and the outcome of each
            // side effect. Names, booleans and fixed messages only - no
            // fixture text, transcript or lexicon content reaches the log.
            // `target_foreground` compares the target's top-level root,
            // because GetForegroundWindow is top-level while the target is
            // an Edit child control.
            let target_root = win32::top_level_root(control);
            let foreground = win32::foreground_window();
            let foreground_pid = win32::window_process_id(foreground);
            note(&format!(
                    "diag corr action: {action_name} target_foreground={} foreground_is_bar={} foreground_is_other={}",
                    foreground == target_root,
                    foreground_pid == Some(bar_pid),
                    foreground != target_root && foreground_pid != Some(bar_pid),
                ));
            let reply = match request {
                CorrectionRequest::Apply {
                    wrong,
                    right,
                    remember,
                } => {
                    // gate35: the mechanism follows the verified tier.
                    // Native keeps the strict control-message path; the
                    // keyboard tier proves the span through identity,
                    // focus restore and the own written fragment, and
                    // never sends EM_* messages to the opaque handle.
                    let applied: Result<(), String> = match &apply_state {
                        Some(state) => crate::input::apply_keyboard_span(
                            state,
                            start,
                            end,
                            &right,
                            &expected_wrong,
                        )
                        .map(|_provenance| ()),
                        None if owner.is_none()
                            || win32::window_process_id(control) != owner
                            || wrong != expected_wrong
                            || verified_document.as_ref().is_some_and(|(pid, text)| {
                                owner != Some(*pid)
                                    || !can_learn()
                                    || crate::input::is_native_password_edit(control)
                                    || !crate::input::read_document(control).is_ok_and(|document| {
                                        document.iter().copied().eq(text.encode_utf16())
                                    })
                            }) =>
                        {
                            Err("纠错目标已变化".into())
                        }
                        None => crate::input::replace_span_via_control(
                            control,
                            start,
                            end,
                            &right,
                            &expected_wrong,
                        ),
                    };
                    note(&format!(
                        "diag corr replace: {}",
                        match &applied {
                            Ok(()) => "ok".to_string(),
                            Err(error) => format!("failed {error}"),
                        }
                    ));
                    // Python `personalization.remember` raises when
                    // personal learning is paused; mirror that as an
                    // error reply instead of a silent skip. Python also
                    // writes the lexicon only after the replacement
                    // succeeded; [`ld_core::correction_protocol::
                    // apply_decision`] pins that ordering.
                    let learning_on = can_learn();
                    let confirmed = if remember && applied.is_ok() && learning_on {
                        match remember_pair(&wrong, &right) {
                            Ok(()) => Ok(()),
                            Err(error) => Err(error.to_string()),
                        }
                    } else {
                        Ok(())
                    };
                    note(&format!(
                        "diag corr remember: {}",
                        if !remember {
                            "not requested"
                        } else if !applied.is_ok() {
                            "skipped (replace failed)"
                        } else if !learning_on {
                            "paused"
                        } else if confirmed.is_ok() {
                            "ok"
                        } else {
                            "failed"
                        }
                    ));
                    let (error, close) = ld_core::correction_protocol::apply_decision(
                        remember,
                        applied,
                        learning_on,
                        confirmed,
                    );
                    note(&format!(
                        "diag corr reply: action=apply_result close={close}"
                    ));
                    serde_json::json!({"action": "apply_result", "error": error, "close": close})
                        .to_string()
                }
                CorrectionRequest::InvalidPair { .. } => {
                    note("diag corr reply: action=apply_result close=false");
                    serde_json::json!({
                        "action": "apply_result",
                        "error": "原词和正确词都要填写，且内容不能相同。",
                        "close": false,
                    })
                    .to_string()
                }
                CorrectionRequest::RememberOnly { wrong, right } => {
                    let learning_on = can_learn();
                    let error = if learning_on {
                        match remember_pair(&wrong, &right) {
                            Ok(()) => String::new(),
                            Err(error) => error.to_string(),
                        }
                    } else {
                        "本地学习已暂停，未写入个人词库".to_string()
                    };
                    serde_json::json!({"action": "apply_result", "error": error, "close": true})
                        .to_string()
                }
                CorrectionRequest::Suggest { wrong } => {
                    let candidates = profile
                        .as_ref()
                        .map(|profile| profile.suggestions(&wrong, "", now_ns_for_bar()))
                        .unwrap_or_default();
                    serde_json::json!({"action": "suggest_reply", "candidates": candidates})
                        .to_string()
                }
                CorrectionRequest::Cancel | CorrectionRequest::Expand => {
                    if matches!(request, CorrectionRequest::Cancel) && can_learn() {
                        if let Some(term) = &offered {
                            let _ =
                                db.record_candidate_ignore(term, &app_id, "correction-bar", None);
                        }
                    }
                    serde_json::json!({"action":"apply_result","error":"","close":true}).to_string()
                }
                CorrectionRequest::Unknown => continue,
            };
            if writeln!(stdin, "{reply}").is_err() {
                break;
            }
            let _ = stdin.flush();
        }
        thread_alive.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = child.wait();
    });
    Some(crate::input::CorrInjectChannel {
        inject_tx: line_tx,
        alive,
    })
}

#[cfg(windows)]
pub(super) fn now_ns_for_bar() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_nanos() as i64)
        .unwrap_or_default()
}
