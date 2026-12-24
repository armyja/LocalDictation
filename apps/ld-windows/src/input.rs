use std::ffi::c_void;
use std::time::Instant;

use ld_core::{CommitDecision, CommitDenial, CommitGuard, FocusState, TargetSnapshot};

use crate::win32;

const ES_MULTILINE: u32 = 0x0004;
const MAX_SAFE_EDIT_UNITS: usize = u16::MAX as usize - 1;
const ES_PASSWORD: u32 = 0x20;
const ES_READONLY: u32 = 0x800;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusTarget {
    pub active: isize,
    pub focus: isize,
}

/// gate18+ edit-watch helpers: expose the committed target's identifiers and
/// a document read the idle worker tick can use without owning a session.
impl SafeEditTarget {
    pub fn target_ids(&self) -> (isize, isize) {
        (self.target.active, self.target.focus)
    }
}

/// Read the whole current document of `control` with the bounded transport
/// retry; used by the post-voice-edit learning watch.
/// Post-final correction: replace one UTF-16 span through the raw control
/// handle once the correction bar replies (the live `SafeEditTarget` may be
/// gone by then). Verifies the selection against the expected wrong slice and
/// fails loudly otherwise.
pub fn replace_span_via_control(
    control: isize,
    start: usize,
    end: usize,
    replacement: &str,
    expected_selected: &str,
) -> Result<(), String> {
    // gate26: EM_REPLACESEL through the target Edit's own message queue, so
    // the replacement no longer depends on which window holds the
    // foreground (the correction bar and any overlay can hold it safely).
    let before = read_document(control)?;
    if !before
        .get(start..end)
        .is_some_and(|slice| slice.iter().copied().eq(expected_selected.encode_utf16()))
    {
        return Err("纠错原文已变化，已停止替换".into());
    }
    win32::set_selection(control, start, end)?;
    let (document, observed_start, observed_end) = snapshot_bounded(control)?;
    let expected_slice: Vec<u16> = expected_selected.encode_utf16().collect();
    // gate34: the read-back carries the whole document plus observed
    // selection offsets; verify the SLICE at the offsets (the gate26 defect
    // compared the whole document to the slice and always mismatched).
    // Bounded fixed diagnostics only: lengths, offsets, no text.
    let verified = ld_core::win32_ops::replace_span_selection_verified(
        &document,
        observed_start,
        observed_end,
        start,
        end,
        &expected_slice,
    );
    if !verified {
        crate::app::note(&format!(
            "diag replace span check: span={}..{} observed={}..{} expected_len={} observed_doc_len={} observed_slice_len={}",
            start,
            end,
            observed_start,
            observed_end,
            expected_slice.len(),
            document.len(),
            observed_end.saturating_sub(observed_start),
        ));
        return Err("无法核对纠错选区，已停止替换".into());
    }
    let next: Vec<u16> = replacement.encode_utf16().collect();
    win32::replace_selection_em_replace(control, &next)?;
    // Post-replacement read-back: the document must equal the expected
    // splice; any mismatch fails loudly and the caller skips the remember.
    let after: Vec<u16> = snapshot_bounded(control)?.0;
    let expected_after = ld_core::win32_ops::expected_replaced_document(&before, start, end, &next);
    if after != expected_after {
        // gate39: fixed numeric diagnostics for the post-replacement check -
        // lengths and span offsets only, no text.
        crate::app::note(&format!(
            "diag replace readback: before_len={} after_len={} expected_len={} span={}..{} replacement_len={}",
            before.len(),
            after.len(),
            expected_after.len(),
            start,
            end,
            next.len(),
        ));
        return Err("替换后读回核对失败，已停止确认".into());
    }
    Ok(())
}

pub fn selected_word(control: isize, pid: u32) -> Option<String> {
    let class = win32::window_class(control).ok()?;
    if !ld_core::text_target::is_native_edit_class(&class) {
        return crate::uia_metadata::selected_short_word(pid);
    }
    if win32::window_style(control) & ES_PASSWORD != 0 {
        return None;
    }
    let (start, end) = win32::get_selection(control).ok()?;
    if !(2..=64).contains(&end.checked_sub(start)?) {
        return None;
    }
    let (text, a, b) = snapshot_bounded(control).ok()?;
    if (a, b) != (start, end) {
        return None;
    }
    String::from_utf16(text.get(a..b)?).ok()
}

pub fn delivered_span(control: isize, text: &str) -> Option<ld_core::edit_watch::DictatedSpan> {
    let class = win32::window_class(control).ok()?;
    with_readable_edit_snapshot(&class, win32::window_style(control), || {
        snapshot_bounded(control).and_then(|(doc, start, end)| {
            ld_core::edit_watch::DictatedSpan::locate(&doc, start, end, text)
                .ok_or_else(|| "未能确认刚写入的片段".to_owned())
        })
    })
    .ok()
}

pub fn read_document(control: isize) -> Result<Vec<u16>, String> {
    let class = win32::window_class(control)?;
    with_readable_edit_snapshot(&class, win32::window_style(control), || {
        snapshot_bounded(control).map(|(text, _start, _end)| text)
    })
}

pub struct SafeEditTarget {
    target: FocusTarget,
    guard: CommitGuard,
    document_version: u64,
    document_drifted: bool,
    initial: Vec<u16>,
    prefix_len: usize,
    initial_selection_end: usize,
    suffix: Vec<u16>,
    previous: Vec<u16>,
    has_written: bool,
}

impl SafeEditTarget {
    pub fn open(session_id: u64) -> Result<Self, String> {
        let target = focused_target().ok_or_else(|| "先把光标放到标准输入框中".to_string())?;
        if target.active != win32::foreground_window() {
            return Err("当前前台窗口无法确认，已停止听写".into());
        }
        let class = win32::window_class(target.focus)?;
        Self::open_with_class(session_id, target, &class)
    }

    /// Native-verified slice entry used by [`EditTarget::open`] after the
    /// tier decision; the focus/foreground/class checks and the gate27
    /// diagnostic already happened there.
    pub fn from_focus(session_id: u64, target: FocusTarget) -> Result<Self, String> {
        let class = win32::window_class(target.focus)?;
        Self::open_with_class(session_id, target, &class)
    }

    fn open_with_class(session_id: u64, target: FocusTarget, class: &str) -> Result<Self, String> {
        // Bounded rejection diagnostic (gate27): focused and foreground
        // HWND/PID/class at refusal time. A missing focus would have
        // returned above, so `focused_hwnd` is nonzero here; the formatter
        // still records 0 explicitly when a caller passes none.
        crate::app::note(&ld_core::win32_ops::format_focus_diag(
            target.focus,
            win32::window_process_id(target.focus),
            class,
            win32::foreground_window(),
            win32::window_process_id(win32::foreground_window()),
            win32::window_class(win32::foreground_window())
                .unwrap_or_default()
                .as_str(),
        ));
        let style = win32::window_style(target.focus);
        let (initial, start, end) = with_readable_edit_snapshot(&class, style, || {
            if win32::ime_composition_active(target.focus)? {
                return Err("请先完成输入法组合或候选选择，再开始听写".into());
            }
            snapshot(target.focus)
        })?;

        Self::from_initial_snapshot(session_id, target, style, initial, start, end)
    }

    fn from_initial_snapshot(
        session_id: u64,
        target: FocusTarget,
        style: u32,
        initial: Vec<u16>,
        start: usize,
        end: usize,
    ) -> Result<Self, String> {
        if start > end || end > initial.len() {
            return Err("无法核对目标输入框的选区".into());
        }
        let document_version = 0;
        let guard = CommitGuard::arm(
            session_id,
            TargetSnapshot {
                window: target.active,
                control: target.focus,
                editable: style & ES_READONLY == 0,
                password: style & ES_PASSWORD != 0,
            },
            document_version,
        );
        let initial_focus = FocusState {
            window: target.active,
            control: target.focus,
            document_version,
        };
        if let CommitDecision::Denied(reason) = guard.allow_commit(session_id, &initial_focus) {
            return Err(denial_message(reason).into());
        }
        let suffix = initial[end..].to_vec();
        Ok(Self {
            target,
            guard,
            document_version,
            document_drifted: false,
            prefix_len: start,
            initial_selection_end: end,
            suffix,
            initial,
            previous: Vec::new(),
            has_written: false,
        })
    }

    pub fn matches(&mut self, session_id: u64) -> Result<bool, String> {
        self.check_guard(session_id)?;
        if win32::ime_composition_active(self.target.focus)? {
            return Err("输入法正处于组合或候选状态；已停止上屏".into());
        }
        let (text, start, end) = snapshot_bounded(self.target.focus)?;
        self.note_document_drift(&text);
        self.check_guard(session_id)?;
        Ok(self.snapshot_matches_current(&text, start, end))
    }

    /// Return the text surrounding the initial selection, but only after the
    /// standard Edit target still matches the captured focus/document state.
    /// This mirrors Python's bounded nearby context without reading beyond
    /// the already validated snapshot.
    pub fn verified_nearby_context(&mut self, session_id: u64) -> Result<String, String> {
        if !self.matches(session_id)? {
            return Err("输入焦点或目标文字发生变化；无法安全读取上下文".into());
        }
        nearby_context_from_snapshot(&self.initial, self.prefix_len, self.initial_selection_end)
    }

    pub fn cancel(&mut self) {
        self.guard.cancel();
    }

    pub fn active_window(&self) -> isize {
        self.target.active
    }

    /// Replace only the text last inserted by this session after exact text,
    /// focus, document and caret checks. An initial selection is replaced on
    /// the first write; later writes replace only this session's preview.
    pub fn replace_own_text(&mut self, session_id: u64, replacement: &str) -> Result<(), String> {
        self.replace_text(session_id, replacement, false, &|| Ok(()))
    }

    fn replace_text(
        &mut self,
        session_id: u64,
        replacement: &str,
        template: bool,
        permit: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        if !self.matches(session_id)? {
            return Err("输入焦点、文字或光标已变化，已停止上屏".into());
        }
        if win32::modifier_key_down() {
            return Err("检测到 Shift/Ctrl/Alt/Win 组合键，已停止上屏".into());
        }
        if replacement
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
        {
            return Err("识别文本包含当前输入切片不安全的控制字符".into());
        }
        if template
            && replacement.contains('\n')
            && win32::window_style(self.target.focus) & ES_MULTILINE == 0
        {
            return Err("当前输入框只接受单行文字".into());
        }
        if !template && replacement.encode_utf16().count() > 4096 {
            return Err("本次识别文本过长，已停止上屏".into());
        }
        if replacement.is_empty() && !self.has_written {
            // Python's suffix-only delta emits no input for an empty first
            // result, so leave any original selection untouched.
            return Ok(());
        }

        let expected_before = self.expected_before();
        let expected_version = self.document_version;
        let (selection_start, selection_end) = self.replacement_range();
        win32::set_selection(self.target.focus, selection_start, selection_end)?;
        let (selected_text, observed_start, observed_end) = snapshot_bounded(self.target.focus)?;
        self.note_document_drift(&selected_text);
        if selected_text != expected_before
            || observed_start != selection_start
            || observed_end != selection_end
        {
            return Err("无法再次核对听写文字的选区，已停止上屏".into());
        }
        self.check_guard(session_id)?;
        if win32::modifier_key_down() {
            return Err("输入焦点或修饰键状态已变化，已停止上屏".into());
        }
        if win32::ime_composition_active(self.target.focus)? {
            return Err("输入法正处于组合或候选状态；已停止上屏".into());
        }

        // Re-read text, selection and focus immediately before injecting.
        // This narrows the unavoidable cross-process time-of-check race.
        let (pre_send_text, pre_send_start, pre_send_end) = snapshot_bounded(self.target.focus)?;
        self.note_document_drift(&pre_send_text);
        if pre_send_text != expected_before
            || pre_send_start != selection_start
            || pre_send_end != selection_end
        {
            return Err("输入框在写入前发生变化；已停止上屏".into());
        }
        self.check_guard(session_id)?;
        if win32::modifier_key_down() {
            return Err("检测到 Shift/Ctrl/Alt/Win 组合键，已停止上屏".into());
        }
        if win32::ime_composition_active(self.target.focus)? {
            return Err("输入法正处于组合或候选状态；已停止上屏".into());
        }

        let windows_newlines;
        let replacement = if template {
            windows_newlines = replacement.replace('\n', "\r\n");
            windows_newlines.as_str()
        } else {
            replacement
        };
        let next: Vec<u16> = replacement.encode_utf16().collect();
        let expected_after = self.expected_document(&next);
        let expected_caret = self.prefix_len + next.len();
        permit()?;
        let write = if template {
            win32::replace_selection_em_replace(self.target.focus, &next)
        } else {
            win32::send_unicode_replacement(selection_start != selection_end, &next)
        };
        write.map_err(|error| {
                if error == win32::INPUT_REJECTED {
                    "Windows 未接受输入。SendInput 不会绕过 UIPI；如果目标程序以管理员权限运行，请从托盘选择“以管理员身份重新启动”后再试。".to_string()
                } else {
                    error
                }
            })?;
        focus_watchdog_wait(&self.target)?;

        // The target thread dispatches the synthetic keystrokes after our
        // SendInput returns; an immediate cross-process read can still
        // observe the pre-send document (gate14: first commit cancelled on a
        // stale read with only the first character on screen). Retry the
        // verification read inside a bounded window before declaring a true
        // mismatch; a genuine difference still fails loudly.
        let deadline = Instant::now() + ld_core::readback::READBACK_RETRY_DEADLINE;
        let mut observed = snapshot_bounded(self.target.focus)?;
        let (observed_text, _observed_start, _observed_end) = loop {
            let matches = observed.0 == expected_after
                && observed.1 == expected_caret
                && observed.2 == expected_caret;
            match ld_core::readback::readback_verdict(matches, Instant::now() >= deadline) {
                ld_core::readback::ReadbackVerdict::Match => break observed,
                ld_core::readback::ReadbackVerdict::Mismatch => {
                    return Err(
                        "Windows 输入结果与预期不一致；已停止后续上屏，请检查当前文字".into(),
                    )
                }
                ld_core::readback::ReadbackVerdict::Retry => {
                    std::thread::sleep(ld_core::readback::READBACK_RETRY_INTERVAL);
                    observed = snapshot_bounded(self.target.focus)?;
                }
            }
        };
        let observed_version = if observed_text == expected_before {
            expected_version
        } else {
            expected_version
                .checked_add(1)
                .ok_or_else(|| "目标文档版本计数已耗尽；已停止上屏".to_string())?
        };
        self.guard
            .confirm_own_write(expected_version, observed_version)
            .map_err(|reason| denial_message(reason).to_string())?;
        self.previous = next;
        self.document_version = observed_version;
        self.document_drifted = false;
        self.has_written = true;
        if !self.matches(session_id)? {
            return Err("Windows 输入结果与预期不一致；已停止后续上屏，请检查当前文字".into());
        }
        Ok(())
    }

    fn expected_document(&self, previous: &[u16]) -> Vec<u16> {
        let mut expected = self.initial[..self.prefix_len].to_vec();
        expected.extend_from_slice(previous);
        expected.extend_from_slice(&self.suffix);
        expected
    }

    fn expected_before(&self) -> Vec<u16> {
        if self.has_written {
            self.expected_document(&self.previous)
        } else {
            self.initial.clone()
        }
    }

    fn replacement_range(&self) -> (usize, usize) {
        if self.has_written {
            (self.prefix_len, self.prefix_len + self.previous.len())
        } else {
            (self.prefix_len, self.initial_selection_end)
        }
    }

    fn snapshot_matches_current(&self, text: &[u16], start: usize, end: usize) -> bool {
        if self.has_written {
            let caret = self.prefix_len + self.previous.len();
            text == self.expected_document(&self.previous) && start == caret && end == caret
        } else {
            text == self.initial && start == self.prefix_len && end == self.initial_selection_end
        }
    }

    fn note_document_drift(&mut self, observed: &[u16]) {
        if !self.document_drifted && observed != self.expected_before() {
            if let Some(version) = self.document_version.checked_add(1) {
                self.document_version = version;
            } else {
                self.guard.cancel();
            }
            self.document_drifted = true;
        }
    }

    fn check_guard(&self, session_id: u64) -> Result<(), String> {
        let current_target = focused_target();
        let current = FocusState {
            window: current_target.map_or(0, |target| target.active),
            control: current_target.map_or(0, |target| target.focus),
            document_version: self.document_version,
        };
        match self.guard.allow_commit(session_id, &current) {
            CommitDecision::Denied(reason) => Err(denial_message(reason).into()),
            CommitDecision::Allow if win32::foreground_window() == self.target.active => Ok(()),
            CommitDecision::Allow => Err("当前前台窗口已变化；已停止上屏".into()),
        }
    }
}

/// gate28: the focused-window + Unicode keyboard-injection commit path for
/// targets that are not the native-verified standard Edit. The captured
/// focused active/focus HWND pair is the identity guard: it must still be the
/// focused pair and its top-level window the foreground window at every
/// write. No document/selection verification is claimed where the target does
/// not answer the Edit messages; the tier diagnostic says so.
/// gate30 candidate 3: bounded post-write focus observation. A transient
/// mismatch retries inside [`ld_core::focus_watchdog::FOCUS_WATCHDOG_DEADLINE`]
/// with a per-retry diagnostic; expiry with the focus still wrong fails
/// loudly. Observation only: re-forcing foreground while the bar process owns
/// it proved unreliable (gate25), so the watchdog never steals foreground.
fn focus_watchdog_wait(target: &FocusTarget) -> Result<(), String> {
    let deadline = Instant::now() + ld_core::focus_watchdog::FOCUS_WATCHDOG_DEADLINE;
    let mut attempt = 0usize;
    loop {
        let stable =
            focused_target() == Some(*target) && win32::foreground_window() == target.active;
        match ld_core::focus_watchdog::watchdog_verdict(stable, Instant::now() >= deadline) {
            ld_core::focus_watchdog::WatchdogVerdict::Stable => return Ok(()),
            ld_core::focus_watchdog::WatchdogVerdict::Retry => {
                attempt += 1;
                crate::app::note(&format!("diag focus watchdog retry: attempt={attempt}"));
                std::thread::sleep(ld_core::focus_watchdog::FOCUS_WATCHDOG_INTERVAL);
            }
            ld_core::focus_watchdog::WatchdogVerdict::Unstable => {
                return Err("输入焦点在写入期间变化；已停止后续上屏，请检查刚才文字".into())
            }
        }
    }
}

pub struct KeyboardTarget {
    target: FocusTarget,
    tier: ld_core::text_target::CapabilityTier,
    guard: CommitGuard,
    written: Vec<u16>,
    written_start: Option<usize>,
    facts: ld_core::text_commit_plan::TargetCommitFacts,
    identity: Option<ld_core::text_commit_plan::FocusIdentity>,
    /// gate35: the UIA TextPattern selection text observed at arm time, kept
    /// for the apply-time span proof. Names/lengths only in diagnostics.
    uia_selection: Option<String>,
    /// gate43: the focused element's RuntimeId + window attribution captured
    /// at arm time, while the target still holds focus. Every later read,
    /// selection and write resolves through this identity.
    element_identity: Option<crate::uia_metadata::ElementIdentity>,
    advance_replaceable: bool,
    live_delta: bool,
    /// gate59: arm-time final-context proof, all from the one attributed
    /// observation sample: document text, the element's RuntimeId and the
    /// selection character offsets. The final re-samples through the same
    /// path and must match all three.
    initial_document: Option<String>,
    initial_runtime_id: Option<Vec<i32>>,
    initial_position: Option<(usize, usize)>,
    omnibox: Option<OmniboxContext>,
}

struct OmniboxContext {
    runtime_id: Vec<i32>,
    prefix: String,
    suffix: String,
    expected_document: String,
    expected_selection: (usize, usize),
    written: String,
}

impl OmniboxContext {
    fn arm(window: isize) -> Option<Self> {
        let (_, observation) = crate::uia_metadata::focused_omnibox(window)?;
        let (start, end) = observation.selection_position?;
        if !observation.text_pattern_selection
            || end < start
            || end > observation.document.chars().count()
        {
            return None;
        }
        let prefix = observation.document.chars().take(start).collect();
        let suffix = observation.document.chars().skip(end).collect();
        Some(Self {
            runtime_id: observation.runtime_id?,
            prefix,
            suffix,
            expected_document: observation.document,
            expected_selection: (start, end),
            written: String::new(),
        })
    }

    fn matches(&self, observed: &crate::uia_metadata::FocusedDocumentObservation) -> bool {
        observed.runtime_id.as_ref() == Some(&self.runtime_id)
            && observed.document == self.expected_document
            && observed.selection_position == Some(self.expected_selection)
    }
}

impl KeyboardTarget {
    pub fn arm(
        session_id: u64,
        target: FocusTarget,
        tier: ld_core::text_target::CapabilityTier,
        observed_uia: Option<ld_core::text_target::UiaObservation>,
    ) -> Result<Self, String> {
        let (document_readable, written_start) = match snapshot_bounded(target.focus) {
            Ok((_, start, end)) => (true, Some(start.min(end.max(start)))),
            Err(_) => (false, None),
        };
        // gate59: one attributed sample of the real focused element for the
        // initial context; the final gate re-reads through the same
        // single-sample path. No unattributed global focused-element
        // fallback is merged in.
        let initial_observation = crate::uia_metadata::focused_document_observation(target.active);
        let initial_document = initial_observation
            .as_ref()
            .map(|observation| observation.document.clone());
        let initial_runtime_id = initial_observation
            .as_ref()
            .and_then(|observation| observation.runtime_id.clone())
            .or_else(|| crate::uia_metadata::focused_attributed_runtime_id(target.active));
        let initial_position = initial_observation
            .as_ref()
            .and_then(|observation| observation.selection_position);
        let uia_selection = initial_observation
            .as_ref()
            .and_then(|observation| observation.selection_text.clone());
        let text_pattern_selection = initial_observation
            .as_ref()
            .map_or(false, |observation| observation.text_pattern_selection);
        // Only UIA selection support promotes the normal keyboard preview
        // route. An opaque target can still stream through keyboard deltas.
        let advance_replaceable = text_pattern_selection;
        let live_delta = text_pattern_selection || initial_document.is_none();
        let route = if live_delta {
            "keyboard-live"
        } else {
            "keyboard-final-only"
        };
        crate::app::note(&format!(
            "diag preview eligibility: tier={} route={} snapshot_readable={} advance={}",
            tier.as_str(),
            route,
            document_readable,
            advance_replaceable
        ));
        crate::app::note(&format!(
            "diag final context arm: runtime={} position={} document={}",
            initial_runtime_id.is_some(),
            initial_position.is_some(),
            initial_document.is_some()
        ));
        let value_pattern_whole = observed_uia.as_ref().map_or(false, |observation| {
            observation.has_value_pattern
                && observation.value_readable
                && observation.value_read_only != Some(true)
        });
        let facts = ld_core::text_commit_plan::TargetCommitFacts {
            // gate59: never the accidental snapshot answer (see above): the
            // final-only keyboard plan is KeyboardInsertOnly/TextPatternSpan.
            edit_messages: false,
            text_pattern_selection,
            value_pattern_whole,
        };
        crate::app::note(&format!(
            "diag commit facts: edit={} text-pattern={}",
            facts.edit_messages, facts.text_pattern_selection
        ));
        // gate46: record the arm-time element identity capture with every
        // stage, so a later `verdict=None` can be attributed to the failing
        // stage instead of guessed at.
        let capture = crate::uia_metadata::capture_element_identity(target.active, target.focus);
        crate::app::note(&capture.diagnostic());
        let element_identity = capture.identity;
        // gate31: the keyboard tier's control HWND is transient, so the guard
        // pins the stable top-level window and identity is checked separately.
        let guard = CommitGuard::arm(
            session_id,
            TargetSnapshot {
                window: target.active,
                control: 0,
                editable: true,
                password: false,
            },
            0,
        );
        let initial_focus = FocusState {
            window: target.active,
            control: target.focus,
            document_version: 0,
        };
        if let CommitDecision::Denied(reason) = guard.allow_commit(session_id, &initial_focus) {
            return Err(denial_message(reason).into());
        }
        // gate36: the identity pins the target's own window/pid/thread; the
        // correction bar taking the foreground later must not break it.
        let identity = win32::target_identity(target.active).map(|(window, pid, thread)| {
            ld_core::text_commit_plan::FocusIdentity {
                window,
                pid,
                thread,
            }
        });
        let omnibox = OmniboxContext::arm(target.active);
        if omnibox.is_some() {
            crate::app::note("diag preview eligibility: route=chromium-omnibox");
        }
        Ok(Self {
            target,
            tier,
            guard,
            written: Vec::new(),
            written_start,
            facts,
            identity,
            uia_selection,
            element_identity,
            advance_replaceable,
            live_delta,
            initial_document,
            initial_runtime_id,
            initial_position,
            omnibox,
        })
    }

    pub fn target_ids(&self) -> (isize, isize) {
        (self.target.active, self.target.focus)
    }

    pub fn active_window(&self) -> isize {
        self.target.active
    }

    pub fn tier(&self) -> ld_core::text_target::CapabilityTier {
        self.tier
    }

    pub fn cancel(&mut self) {
        self.guard.cancel();
    }

    /// Nearby context with explicit provenance (gate29 candidate 2): the
    /// bounded Edit-message read when the target answers it, otherwise the
    /// read-only UIA TextPattern selection, otherwise empty. The provenance
    /// tag is logged so a context-less suggestion is diagnosable.
    pub fn verified_nearby_context(&mut self, _session_id: u64) -> Result<String, String> {
        let edit = snapshot_bounded(self.target.focus)
            .ok()
            .map(|(text, start, end)| (start, end, String::from_utf16_lossy(&text)));
        let text_pattern = if self.facts.text_pattern_selection {
            crate::uia_metadata::observe_text_pattern()
                .and_then(|observation| observation.selection_text)
        } else {
            None
        };
        let reading = ld_core::selection_read::select_reading(edit, text_pattern);
        crate::app::note(&format!("diag selection source: {}", reading.provenance()));
        Ok(reading
            .text()
            .unwrap_or_default()
            .chars()
            .take(512)
            .collect())
    }

    /// gate31: the focused child HWND is transient on console-host/Store
    /// targets; identity is the stable (foreground, pid, thread) triple and
    /// HWND churn alone must not fail the commit.
    fn identity_stable(&self) -> bool {
        let Some(captured) = self.identity else {
            return false;
        };
        let Some((window, pid, thread)) = win32::target_identity(captured.window) else {
            return false;
        };
        let comparison = ld_core::text_commit_plan::IdentityComparison {
            captured,
            current: ld_core::text_commit_plan::FocusIdentity {
                window,
                pid,
                thread,
            },
            // The focused child HWND churns on console-host/Store targets;
            // per-thread focus existence is the liveness check instead.
            hwnd_stable: win32::thread_focus_exists(thread),
        };
        matches!(
            ld_core::text_commit_plan::identity_verdict(&comparison),
            ld_core::text_commit_plan::IdentityVerdict::Stable
        )
    }

    pub fn replace_own_text(
        &mut self,
        session_id: u64,
        replacement: &str,
        is_final: bool,
    ) -> Result<(), String> {
        // Focus-identity guard first: the stable (foreground, pid, thread)
        // triple must still match the captured identity.
        if !self.identity_stable() {
            return Err("输入焦点身份已变化，已停止上屏".into());
        }
        if win32::modifier_key_down() {
            return Err("检测到 Shift/Ctrl/Alt/Win 组合键，已停止上屏".into());
        }
        if replacement
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
        {
            return Err("识别文本包含当前输入切片不安全的控制字符".into());
        }
        if replacement.encode_utf16().count() > 4096 {
            return Err("本次识别文本过长，已停止上屏".into());
        }
        if replacement.is_empty() && self.written.is_empty() {
            return Ok(());
        }
        if let Some(mut context) = self.omnibox.take() {
            let result = self.replace_omnibox(session_id, &mut context, replacement, &|| Ok(()));
            self.omnibox = Some(context);
            return result;
        }
        self.check_guard(session_id)?;
        let first_write = self.written.is_empty();
        if self.live_delta && !first_write {
            return self.type_delta(session_id, replacement, is_final);
        }
        if self.initial_document.is_none() && !is_final {
            crate::app::note("diag final context: blind write (no readable UIA document at arm)");
            return self.type_delta(session_id, replacement, false);
        }

        use ld_core::text_commit_plan::PreviewWriteAction;
        let step = ld_core::text_commit_plan::preview_write_step(
            self.advance_replaceable,
            !first_write,
            is_final,
            first_write || self.proof_own_span(),
        );
        crate::app::note(&format!("diag preview step: {step:?}"));
        match step {
            PreviewWriteAction::Defer => return Ok(()),
            PreviewWriteAction::RefuseUnproven => {
                crate::app::note("diag final refused: preview written and span unproven");
                return Err("已写入预览且替换证明丢失，final 未追加也未误删".to_string());
            }
            PreviewWriteAction::WriteFirst => self.check_first_write_context(session_id)?,
            PreviewWriteAction::WriteReplace => {}
        }

        let kind = if self.written.is_empty() {
            ld_core::text_commit_plan::ReplacementKind::FirstWrite
        } else {
            ld_core::text_commit_plan::ReplacementKind::Span
        };
        let plan =
            ld_core::text_commit_plan::plan_commit(&self.facts, kind).map_err(|refusal| {
                crate::app::note(&format!("diag commit plan refused: {}", refusal.code()));
                format!("无法核对目标选区，已停止上屏（{}）", refusal.code())
            })?;
        crate::app::note(&format!("diag commit plan: {}", plan.as_str()));
        let delete = match plan {
            ld_core::text_commit_plan::CommitPlan::WholeValue => {
                return Err("整值替换语义不适用于聚焦键盘目标，已停止上屏".into());
            }
            // The preview plan already selected and verified our written span.
            // A first write uses the user's existing selection.
            ld_core::text_commit_plan::CommitPlan::TextPatternSpan => !first_write,
            _ => false,
        };
        self.write_with_delete(session_id, replacement, delete, &|| Ok(()))
    }

    fn check_first_write_context(&self, session_id: u64) -> Result<(), String> {
        self.check_guard(session_id)?;
        let Some(initial_document) = self.initial_document.as_deref() else {
            self.check_keyboard_focus()?;
            crate::app::note("diag final context: blind write (no readable UIA document at arm)");
            return Ok(());
        };
        let observed = crate::uia_metadata::focused_document_observation(self.target.active);
        let observed_document = observed.as_ref().map(|value| value.document.as_str());
        let observed_position = observed.as_ref().and_then(|value| value.selection_position);
        let same_element = self.initial_runtime_id.as_ref().is_some_and(|initial| {
            if let Some(actual) = observed
                .as_ref()
                .and_then(|value| value.runtime_id.as_ref())
            {
                return initial == actual;
            }
            crate::uia_metadata::focused_attributed_runtime_id(self.target.active).as_ref()
                == Some(initial)
        });
        let identity_stable = self.identity_stable();
        let context = observed_document.map_or(
            ld_core::text_commit_plan::FinalContext::Refuse,
            |document| {
                ld_core::text_commit_plan::final_context_verdict(
                    identity_stable,
                    same_element,
                    initial_document,
                    document,
                    self.initial_position,
                    observed_position,
                )
            },
        );
        crate::app::note(&format!(
            "diag final context: {context:?} same_element={same_element} identity_stable={identity_stable} init_len={} obs_len={:?} equal={} init_pos={:?} obs_pos={observed_position:?}",
            initial_document.chars().count(),
            observed_document.map(|text| text.chars().count()),
            observed_document == Some(initial_document),
            self.initial_position,
        ));
        if context == ld_core::text_commit_plan::FinalContext::Allow {
            return Ok(());
        }
        if identity_stable && same_element {
            crate::app::note("diag final context: blind write (identity stable, context unproven)");
            return Ok(());
        }
        Err("定稿目标身份无法核验，已停止上屏".into())
    }

    fn check_keyboard_focus(&self) -> Result<(), String> {
        let matches = match self.initial_runtime_id.as_ref() {
            Some(initial) => {
                crate::uia_metadata::focused_attributed_runtime_id(self.target.active).as_ref()
                    == Some(initial)
            }
            None => focused_target() == Some(self.target),
        };
        if matches {
            Ok(())
        } else {
            Err("输入焦点已变化，已停止上屏".into())
        }
    }

    fn type_delta(
        &mut self,
        session_id: u64,
        replacement: &str,
        is_final: bool,
    ) -> Result<(), String> {
        let previous = String::from_utf16_lossy(&self.written);
        let Ok((remove, inserted, normalized)) = ld_core::typing_delta(&previous, replacement)
        else {
            crate::app::note("diag live delta skipped: unsafe Unicode suffix revision");
            return Ok(());
        };
        if remove == 0 && inserted.is_empty() {
            return Ok(());
        }
        self.check_keyboard_focus()?;
        self.check_guard(session_id)?;
        let text = inserted.encode_utf16().collect::<Vec<_>>();
        self.confirm_keyboard_write(win32::send_unicode_backspaces_then(remove, &text))?;
        self.written = normalized.encode_utf16().collect();
        #[cfg(debug_assertions)]
        crate::app::note(&format!(
            "diag live {}: remove={} insert={:?} total={:?}",
            if is_final { "final" } else { "append" },
            remove,
            clip_for_log(&inserted),
            clip_for_log(&normalized),
        ));
        #[cfg(not(debug_assertions))]
        let _ = is_final;
        Ok(())
    }

    fn replace_omnibox(
        &mut self,
        session_id: u64,
        context: &mut OmniboxContext,
        replacement: &str,
        permit: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        use crate::uia_metadata::{focused_omnibox, select_span_on_element};

        if replacement.chars().any(char::is_control) {
            return Err("地址栏仅支持单行识别文字".into());
        }
        self.check_guard(session_id)?;
        let window = self.target.active;
        let (element, observed) = focused_omnibox(window)
            .filter(|(_, observed)| context.matches(observed))
            .ok_or("地址栏焦点、文字或选区已变化，已停止上屏")?;
        let edit_start = context.prefix.chars().count();
        let shared = context
            .written
            .chars()
            .zip(replacement.chars())
            .take_while(|(old, new)| old == new)
            .map(|(ch, _)| ch.len_utf8())
            .sum::<usize>();
        let (retained, old_tail) = context.written.split_at(shared);
        let delete = if context.written.is_empty() {
            observed
                .selection_position
                .is_some_and(|(start, end)| start != end)
        } else if !old_tail.is_empty() {
            let start = context.prefix.encode_utf16().count() + retained.encode_utf16().count();
            let end = start + old_tail.encode_utf16().count();
            permit()?;
            let (selected, _) = select_span_on_element(&element, start, end);
            let verified = selected.as_deref() == Some(old_tail)
                && focused_omnibox(window).is_some_and(|(_, current)| {
                    current.runtime_id.as_ref() == Some(&context.runtime_id)
                        && current.document == context.expected_document
                        && current.selection_position
                            == Some((
                                edit_start + retained.chars().count(),
                                edit_start + context.written.chars().count(),
                            ))
                });
            if !verified {
                return Err("无法核对地址栏中的听写片段，已停止上屏".into());
            }
            true
        } else {
            false
        };

        self.write_with_delete(session_id, &replacement[shared..], delete, permit)?;
        context.expected_document = format!("{}{}{}", context.prefix, replacement, context.suffix);
        let caret = edit_start + replacement.chars().count();
        context.expected_selection = (caret, caret);
        context.written = replacement.to_string();
        // SendInput queues events. Chromium can answer UIA before all queued
        // characters reach the field, so bound the readback without reinjecting.
        let deadline = Instant::now() + std::time::Duration::from_millis(300);
        let mut remaining = 3;
        loop {
            self.check_guard(session_id)?;
            let (_, observed) = focused_omnibox(window)
                .filter(|(_, observed)| observed.runtime_id.as_ref() == Some(&context.runtime_id))
                .ok_or("地址栏焦点已变化，已停止上屏")?;
            if context.matches(&observed) {
                self.written = replacement.encode_utf16().collect();
                self.written_start = Some(context.prefix.encode_utf16().count());
                crate::app::note("diag omnibox write verified");
                return Ok(());
            }
            remaining -= 1;
            if remaining == 0 || Instant::now() >= deadline {
                crate::app::note(&format!(
                    "diag omnibox readback mismatch: expected_chars={} observed_chars={} document_matches={} expected_selection={:?} observed_selection={:?}",
                    context.expected_document.chars().count(),
                    observed.document.chars().count(),
                    context.expected_document == observed.document,
                    context.expected_selection,
                    observed.selection_position,
                ));
                return Err("地址栏写入结果无法核对，已停止继续上屏".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }

    /// Use the same element's document before trying the arm-time offset.
    /// Both the selection API and the stored fragment are in UTF-16 units.
    fn own_span_start(
        &self,
        element: &windows::Win32::UI::Accessibility::IUIAutomationElement,
    ) -> Option<usize> {
        if let Some(document) = crate::uia_metadata::element_document_text(element) {
            let fragment = String::from_utf16_lossy(&self.written);
            if let Some(first) = document.find(fragment.as_str()) {
                let after_first_character = first + fragment.chars().next()?.len_utf8();
                if document[after_first_character..].contains(fragment.as_str()) {
                    return None;
                }
                return Some(document[..first].encode_utf16().count());
            }
        }
        self.written_start
    }

    fn proof_own_span(&self) -> bool {
        use crate::uia_metadata::{focused_element_matching_runtime_id, select_span_on_element};

        let Some(element) = self
            .initial_runtime_id
            .as_ref()
            .and_then(|id| focused_element_matching_runtime_id(self.target.active, id))
        else {
            return false;
        };
        let Some(start) = self.own_span_start(&element) else {
            return false;
        };
        let end = start + self.written.len();
        let (selected, select_diag) = select_span_on_element(&element, start, end);
        crate::app::note(&crate::uia_metadata::format_span_select_diag(
            start,
            end,
            &select_diag,
            selected.is_some(),
        ));
        selected.is_some_and(|value| value.encode_utf16().eq(self.written.iter().copied()))
    }

    /// gate56: shared injection tail (guard, SendInput, watchdog, confirm).
    fn write_with_delete(
        &mut self,
        session_id: u64,
        replacement: &str,
        delete: bool,
        permit: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        self.check_guard(session_id)?;
        let next: Vec<u16> = replacement.encode_utf16().collect();
        permit()?;
        self.confirm_keyboard_write(win32::send_unicode_replacement(delete, &next))?;
        self.written = next;
        Ok(())
    }

    fn confirm_keyboard_write(&mut self, injected: Result<(), String>) -> Result<(), String> {
        injected.map_err(|error| {
            if error == win32::INPUT_REJECTED {
                "Windows 未接受输入。SendInput 不会绕过 UIPI；如果目标程序以管理员权限运行，请从托盘选择“以管理员身份重新启动”后再试。".to_string()
            } else {
                error
            }
        })?;
        // Focus stability after injection (bounded watchdog, gate30).
        focus_watchdog_wait(&self.target)?;
        if !self.identity_stable() {
            return Err("输入焦点身份已变化，已停止上屏".into());
        }
        self.guard
            .confirm_own_write(0, 0)
            .map_err(|reason| denial_message(reason).to_string())?;
        Ok(())
    }

    fn check_guard(&self, session_id: u64) -> Result<(), String> {
        let current_target = focused_target();
        let current = FocusState {
            window: current_target.map_or(0, |target| target.active),
            control: 0,
            document_version: 0,
        };
        match self.guard.allow_commit(session_id, &current) {
            CommitDecision::Denied(reason) => Err(denial_message(reason).into()),
            CommitDecision::Allow
                if win32::foreground_window() == self.target.active && self.identity_stable() =>
            {
                Ok(())
            }
            CommitDecision::Allow => Err("当前前台窗口已变化；已停止上屏".into()),
        }
    }

    /// Identity-based match for the transient-HWND keyboard tier.
    pub fn matches(&mut self, _session_id: u64) -> Result<bool, String> {
        Ok(self.identity_stable()
            && win32::foreground_window() == self.target.active
            && self.check_keyboard_focus().is_ok())
    }
}

#[cfg(debug_assertions)]
fn clip_for_log(text: &str) -> String {
    text.chars().take(48).collect()
}

/// gate61/gate63: injection channel back into one correction-bar session
/// thread, plus its liveness flag (cleared when the bar process's stdout
/// reaches EOF). The deterministic fixture apply sends through the same
/// channel the bar's own stdout lines arrive on, so the request takes the
/// identical parse/apply/reply chain as a UI click.
pub struct CorrInjectChannel {
    pub inject_tx: std::sync::mpsc::Sender<String>,
    pub alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// gate61/gate63: the one pending synthetic-fixture correction the
/// Debug-only deterministic apply may act on. Registered only by the
/// `--test-corr-fixture` offer path; real ASR offers never register.
pub struct PendingFixtureApply {
    pub view: ld_core::correction_protocol::FixturePendingApply,
    pub inject_tx: std::sync::mpsc::Sender<String>,
    pub alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// gate63: resident-owner state for the Debug-only deterministic fixture
/// apply. The resident event loop owns this OUTSIDE its per-round pump
/// iteration: the fixture offer and the apply command normally arrive in
/// different pump batches, so declaring the pending entry inside the
/// iteration (the gate61 layout) silently dropped the registration
/// between rounds (gate62 W3: registered, then RefuseNoActiveFixture
/// seconds later with the bar still open). Semantics: registering
/// replaces any previous pending entry (a new fixture supersedes the old
/// bar); `clear()` invalidates without consuming (new fixture run started,
/// or a real correction offer superseded the fixture bar);
/// `take_apply_line` consumes on every terminal outcome, so duplicate
/// and post-close requests are refused. Expiry is the bar channel's
/// liveness flag: a still-open bar whose stdout ended refuses as expired
/// instead of forwarding into a dead session.
#[derive(Default)]
pub struct CorrFixtureApplyState {
    pending: Option<PendingFixtureApply>,
}

impl CorrFixtureApplyState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register (or replace) the pending fixture correction.
    pub fn register(&mut self, pending: PendingFixtureApply) {
        self.pending = Some(pending);
    }

    /// Invalidate any pending entry without consuming a request.
    pub fn clear(&mut self) {
        self.pending = None;
    }

    pub fn is_active(&self) -> bool {
        self.pending.is_some()
    }

    /// Consume the pending entry and produce the request line to inject
    /// into the bar session channel, or the refusal outcome. The pure
    /// `fixture_apply_decision` gate runs first; liveness and channel
    /// closure then refuse as expired. Nothing is sent on refusal.
    pub fn take_apply_line(&mut self) -> ld_core::correction_protocol::FixtureApplyOutcome {
        use ld_core::correction_protocol::{
            fixture_apply_decision, FixtureApplyDecision, FixtureApplyOutcome,
        };
        match fixture_apply_decision(self.pending.as_ref().map(|p| &p.view)) {
            FixtureApplyDecision::RefuseNoActiveFixture => {
                FixtureApplyOutcome::RefuseNoActiveFixture
            }
            FixtureApplyDecision::RefuseNoPresetCandidate => {
                self.pending = None;
                FixtureApplyOutcome::RefuseNoPresetCandidate
            }
            FixtureApplyDecision::SendPresetApply => {
                let p = self
                    .pending
                    .take()
                    .expect("SendPresetApply implies pending");
                if !p.alive.load(std::sync::atomic::Ordering::SeqCst) {
                    return FixtureApplyOutcome::RefuseExpired;
                }
                let right = p.view.preset_right.as_deref().unwrap_or_default();
                let line = ld_core::correction_protocol::format_request(
                    "apply",
                    &p.view.wrong,
                    right,
                    false,
                );
                match p.inject_tx.send(line.clone()) {
                    Ok(()) => FixtureApplyOutcome::Forward(line),
                    Err(_) => FixtureApplyOutcome::RefuseExpired,
                }
            }
        }
    }
}

#[cfg(test)]
mod gate63_corr_fixture_state_tests {
    use super::*;
    use ld_core::correction_protocol::FixtureApplyOutcome;
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::sync::Arc;

    fn pending(
        wrong: &str,
        preset: Option<&str>,
        alive: bool,
    ) -> (PendingFixtureApply, mpsc::Receiver<String>) {
        let (tx, rx) = mpsc::channel();
        (
            PendingFixtureApply {
                view: ld_core::correction_protocol::FixturePendingApply {
                    wrong: wrong.to_string(),
                    preset_right: preset.map(str::to_string),
                },
                inject_tx: tx,
                alive: Arc::new(AtomicBool::new(alive)),
            },
            rx,
        )
    }

    /// The gate62 lifecycle regression: a registration made in one pump
    /// batch must survive into a later batch. Boundary: this pins the
    /// exact state type the resident loop owns across rounds (handler
    /// calls in sequence); it cannot drive the Win32 message pump itself,
    /// which the gate62 real-device round covers.
    #[test]
    fn registration_survives_into_later_apply_and_duplicate_refuses() {
        let mut state = CorrFixtureApplyState::new();
        // Round 1: fixture offer registers.
        let (p, rx) = pending("不然是", Some("不认识"), true);
        state.register(p);
        assert!(state.is_active());
        // Round 2 (later pump batch, no re-registration): apply forwards.
        let outcome = state.take_apply_line();
        assert_eq!(outcome.name(), "send_preset_apply");
        let line = rx.try_recv().expect("forwarded into bar channel");
        assert!(line.contains("\"action\":\"apply\""), "{line}");
        assert!(line.contains("不认识"), "{line}");
        assert!(line.contains("\"remember\":false"), "{line}");
        assert!(!state.is_active());
        // Duplicate in a still later round: refused, nothing more sent.
        assert_eq!(state.take_apply_line().name(), "refuse_no_active_fixture");
        assert_eq!(rx.try_recv().unwrap_err(), mpsc::TryRecvError::Disconnected);
    }

    #[test]
    fn replacement_and_clear_invalidate_previous_pending() {
        let mut state = CorrFixtureApplyState::new();
        let (a, rx_a) = pending("错a", Some("正a"), true);
        state.register(a);
        let (b, rx_b) = pending("不然是", Some("不认识"), true);
        state.register(b);
        let outcome = state.take_apply_line();
        assert!(matches!(outcome, FixtureApplyOutcome::Forward(_)));
        let line = rx_b.try_recv().expect("new pending forwarded");
        assert!(line.contains("不认识"), "{line}");
        assert_eq!(
            rx_a.try_recv().unwrap_err(),
            mpsc::TryRecvError::Disconnected
        );
        // Superseded by clear (new fixture run / real offer): refused.
        let (c, _rx_c) = pending("不然是", Some("不认识"), true);
        state.register(c);
        state.clear();
        assert_eq!(state.take_apply_line().name(), "refuse_no_active_fixture");
    }

    #[test]
    fn expired_and_candidate_less_pending_are_consumed() {
        let mut state = CorrFixtureApplyState::new();
        let (dead, _rx) = pending("不然是", Some("不认识"), false);
        state.register(dead);
        assert_eq!(state.take_apply_line().name(), "refuse_expired");
        assert_eq!(state.take_apply_line().name(), "refuse_no_active_fixture");
        let (nopreset, _rx) = pending("不然是", None, true);
        state.register(nopreset);
        assert_eq!(state.take_apply_line().name(), "refuse_no_preset_candidate");
        assert_eq!(state.take_apply_line().name(), "refuse_no_active_fixture");
    }
}

/// gate35: owned, sendable snapshot of everything the correction bar's apply
/// needs to prove a keyboard-tier span replacement without touching the live
/// session: the stable identity, the own written fragment, the UIA selection
/// and the target's top-level window for the focus restore.
#[derive(Debug, Clone)]
pub struct KeyboardApplyState {
    pub active: isize,
    pub identity: Option<ld_core::text_commit_plan::FocusIdentity>,
    pub own_fragment: Option<(usize, usize)>,
    pub uia_selection: Option<String>,
    /// gate42: the own written fragment in UTF-16, anchoring the correction
    /// coordinates in the document read through the target window.
    pub written_utf16: Option<Vec<u16>>,
    /// gate43: the saved element identity the apply must resolve through.
    pub element_identity: Option<crate::uia_metadata::ElementIdentity>,
}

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

/// gate28: the commit backend chosen by [`ld_core::text_target::classify`].
/// `Native` keeps the existing safe slice untouched; `Keyboard` is the general
/// focused-window + Unicode injection path for every other admitted target.
pub enum EditTarget {
    Native(SafeEditTarget),
    Keyboard(KeyboardTarget),
}

fn is_known_non_text_target(
    native_edit: bool,
    uia: Option<&ld_core::text_target::UiaObservation>,
) -> bool {
    !native_edit
        && uia.is_some_and(|focused| {
            !ld_core::text_target::is_text_control_type(focused.control_type)
        })
}

impl EditTarget {
    pub fn open(session_id: u64) -> Result<Self, String> {
        let target = focused_target().ok_or_else(|| "先把光标放到标准输入框中".to_string())?;
        if target.active != win32::foreground_window() {
            return Err("当前前台窗口无法确认，已停止听写".into());
        }
        let class = win32::window_class(target.focus)?;
        crate::app::note(&ld_core::win32_ops::format_focus_diag(
            target.focus,
            win32::window_process_id(target.focus),
            &class,
            win32::foreground_window(),
            win32::window_process_id(win32::foreground_window()),
            win32::window_class(win32::foreground_window())
                .unwrap_or_default()
                .as_str(),
        ));
        let observed = ld_core::text_target::TargetObservation {
            focused_hwnd: target.focus,
            focused_pid: win32::window_process_id(target.focus).unwrap_or(0),
            focused_class: class.clone(),
            foreground_hwnd: win32::foreground_window(),
            foreground_pid: win32::window_process_id(win32::foreground_window()).unwrap_or(0),
            own_pid: std::process::id(),
            uia: (!ld_core::text_target::is_native_edit_class(&class))
                .then(crate::uia_metadata::observe_focused)
                .flatten(),
        };
        if is_known_non_text_target(
            ld_core::text_target::is_native_edit_class(&class),
            observed.uia.as_ref(),
        ) {
            return Err("当前焦点不是文本输入控件".into());
        }
        let tier = match ld_core::text_target::classify(&observed) {
            Ok(tier) => tier,
            Err(refusal) => {
                crate::app::note(&format!(
                    "diag target refusal: reason={} class={}",
                    refusal.code(),
                    class
                ));
                return Err(format!(
                    "安全垂直切片拒绝当前目标（理由：{}；目标控件类：{class}）",
                    refusal.code()
                ));
            }
        };
        crate::app::note(&format!(
            "diag target tier: {} class={}",
            tier.as_str(),
            class
        ));
        match tier {
            ld_core::text_target::CapabilityTier::NativeVerifiable => Ok(EditTarget::Native(
                SafeEditTarget::from_focus(session_id, target)?,
            )),
            other => Ok(EditTarget::Keyboard(KeyboardTarget::arm(
                session_id,
                target,
                other,
                observed.uia,
            )?)),
        }
    }

    pub fn target_ids(&self) -> (isize, isize) {
        match self {
            Self::Native(target) => target.target_ids(),
            Self::Keyboard(target) => target.target_ids(),
        }
    }

    pub fn active_window(&self) -> isize {
        match self {
            Self::Native(target) => target.active_window(),
            Self::Keyboard(target) => target.active_window(),
        }
    }

    pub fn tier(&self) -> ld_core::text_target::CapabilityTier {
        match self {
            Self::Native(_) => ld_core::text_target::CapabilityTier::NativeVerifiable,
            Self::Keyboard(target) => target.tier(),
        }
    }

    pub fn matches(&mut self, session_id: u64) -> Result<bool, String> {
        match self {
            Self::Native(target) => target.matches(session_id),
            // The keyboard tier claims no document verification; the stable
            // focus-identity guard is its safety check (gate31).
            Self::Keyboard(target) => target.matches(session_id),
        }
    }

    pub fn verified_nearby_context(&mut self, session_id: u64) -> Result<String, String> {
        match self {
            Self::Native(target) => target.verified_nearby_context(session_id),
            Self::Keyboard(target) => target.verified_nearby_context(session_id),
        }
    }

    pub fn cancel(&mut self) {
        match self {
            Self::Native(target) => target.cancel(),
            Self::Keyboard(target) => target.cancel(),
        }
    }

    pub fn replace_own_text(
        &mut self,
        session_id: u64,
        replacement: &str,
        is_final: bool,
    ) -> Result<(), String> {
        match self {
            Self::Native(target) => target.replace_own_text(session_id, replacement),
            Self::Keyboard(target) => target.replace_own_text(session_id, replacement, is_final),
        }
    }

    /// A template inserts its body once, preserving newlines and bypassing
    /// transcript formatting and live-preview revision.
    pub fn insert_template(
        &mut self,
        session_id: u64,
        body: &str,
        permit: &dyn Fn() -> Result<(), String>,
    ) -> Result<(), String> {
        let body = body.replace("\r\n", "\n").replace('\r', "\n");
        if body
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
        {
            return Err("模板包含无法插入的控制字符".into());
        }
        if win32::modifier_key_down() {
            return Err("检测到组合键，已停止插入模板".into());
        }
        match self {
            Self::Native(target) => target.replace_text(session_id, &body, true, permit),
            Self::Keyboard(target) => {
                if let Some(mut context) = target.omnibox.take() {
                    return target.replace_omnibox(session_id, &mut context, &body, permit);
                }
                target.check_first_write_context(session_id)?;
                target.write_with_delete(session_id, &body, false, permit)
            }
        }
    }

    /// gate38: map the suggestion's relative wrong span onto document
    /// coordinates using the target's own write offset. `None` when the
    /// target recorded no write offset (unreadable keyboard document).
    pub fn absolute_correction_span(
        &self,
        rel_start: usize,
        rel_end: usize,
    ) -> Option<(usize, usize)> {
        match self {
            Self::Native(target) => Some(ld_core::text_commit_plan::absolute_span(
                target.prefix_len,
                rel_start,
                rel_end,
            )),
            Self::Keyboard(target) => target
                .written_start
                .map(|offset| ld_core::text_commit_plan::absolute_span(offset, rel_start, rel_end)),
        }
    }

    /// gate35: owned apply-state snapshot for the correction bar thread.
    /// Native targets keep the control-message path and need no snapshot.
    pub fn capture_apply_state(&self) -> Option<KeyboardApplyState> {
        match self {
            Self::Native(_) => None,
            Self::Keyboard(target) => Some(KeyboardApplyState {
                active: target.target.active,
                identity: target.identity,
                own_fragment: match target.written_start {
                    Some(start) if !target.written.is_empty() => {
                        Some((start, target.written.len()))
                    }
                    _ => None,
                },
                uia_selection: target.uia_selection.clone(),
                written_utf16: (!target.written.is_empty()).then(|| target.written.clone()),
                element_identity: target.element_identity.clone(),
            }),
        }
    }

    /// gate35: read-back provenance for bounded diagnostics; `none` when no
    /// document read is possible, so an injected length must not read as a
    /// verified success.
    pub fn readback_provenance(&self) -> &'static str {
        match self {
            Self::Native(_) => {
                if snapshot_bounded(self.target_ids().1).is_ok() {
                    "edit-messages"
                } else {
                    "none"
                }
            }
            Self::Keyboard(target) => {
                let read_len = snapshot_bounded(target.target_ids().1)
                    .ok()
                    .map(|(text, _, _)| text.len());
                ld_core::text_commit_plan::readback_provenance_label(
                    target.facts.text_pattern_selection,
                    target.uia_selection.is_some(),
                    target.facts.edit_messages,
                    target.written.len(),
                    read_len,
                )
            }
        }
    }
}

fn denial_message(reason: CommitDenial) -> &'static str {
    match reason {
        CommitDenial::LateSession => "已丢弃过期听写结果",
        CommitDenial::Cancelled => "听写已取消；不再写入文字",
        CommitDenial::UnknownTarget => "无法确认目标输入框；已停止上屏",
        CommitDenial::WindowChanged | CommitDenial::ControlChanged => {
            "输入焦点或目标控件已变化；已停止上屏"
        }
        CommitDenial::DocumentVersionChanged => "目标文字已被修改；已停止上屏",
        CommitDenial::NotEditable => "当前输入框是只读的",
        CommitDenial::PasswordField => "密码框不会读取选区或写入听写",
    }
}

fn with_readable_edit_snapshot<T>(
    class: &str,
    style: u32,
    read: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    if let Some(rejection) = ld_core::selection::edit_class_rejection(class) {
        return Err(rejection);
    }
    if style & ES_PASSWORD != 0 {
        return Err("密码框不会读取选区或写入听写".into());
    }
    if style & ES_READONLY != 0 {
        return Err("当前输入框是只读的".into());
    }
    read()
}

fn nearby_context_from_snapshot(
    initial: &[u16],
    selection_start: usize,
    selection_end: usize,
) -> Result<String, String> {
    if selection_start > selection_end || selection_end > initial.len() {
        return Err("无法核对目标输入框的选区".into());
    }
    let left_start = selection_start.saturating_sub(1536);
    let right_end = selection_end.saturating_add(512).min(initial.len());
    let left = String::from_utf16_lossy(&initial[left_start..selection_start]);
    let right = String::from_utf16_lossy(&initial[selection_end..right_end]);
    Ok(format!("{left}{right}"))
}

pub fn is_native_password_edit(control: isize) -> bool {
    control != 0
        && win32::window_style(control) & ES_PASSWORD != 0
        && win32::window_class(control)
            .is_ok_and(|class| ld_core::text_target::is_native_edit_class(&class))
}

pub fn focused_target() -> Option<FocusTarget> {
    let (active, focus) = win32::gui_thread_focus()?;
    if active == 0 || focus == 0 {
        return None;
    }
    Some(FocusTarget { active, focus })
}

/// gate18: snapshot with a bounded transport retry. A single 75 ms miss must
/// not cancel the session; a genuine hang stays loud once the window expires.
fn snapshot_bounded(hwnd: isize) -> Result<(Vec<u16>, usize, usize), String> {
    let deadline = Instant::now() + ld_core::readback::READBACK_RETRY_DEADLINE;
    loop {
        match snapshot(hwnd) {
            Ok(observed) => return Ok(observed),
            Err(error) => {
                match ld_core::readback::transport_verdict(true, Instant::now() >= deadline) {
                    ld_core::readback::TransportVerdict::Retry => {
                        crate::app::note(&format!("diag readback transport retry: {error}"));
                        std::thread::sleep(ld_core::readback::READBACK_RETRY_INTERVAL);
                    }
                    ld_core::readback::TransportVerdict::Exhausted => {
                        return Err(format!(
                            "目标输入框在 {} ms 内未响应 Windows 消息：{error}",
                            ld_core::readback::READBACK_RETRY_DEADLINE.as_millis()
                        ));
                    }
                }
            }
        }
    }
}

fn snapshot(hwnd: isize) -> Result<(Vec<u16>, usize, usize), String> {
    let length = win32::send_message(hwnd, 0x000E, 0, 0)? as usize; // WM_GETTEXTLENGTH
    if length > MAX_SAFE_EDIT_UNITS {
        return Err("输入框超过 64K 字符，当前安全上屏切片不支持".into());
    }
    let mut text = vec![0u16; length + 1];
    let read = win32::send_message(
        hwnd,
        0x000D, // WM_GETTEXT
        text.len(),
        text.as_mut_ptr() as *mut c_void as isize,
    )? as usize;
    text.truncate(read.min(length));
    let (start, end) = win32::get_selection(hwnd)?;
    Ok((text, start, end))
}

#[cfg(test)]
mod tests {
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
}

// gate56 fingerprint bump
