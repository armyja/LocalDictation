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

mod correction;
mod fixture;
mod keyboard;
mod native;
pub use correction::apply_keyboard_span;
pub use fixture::{CorrFixtureApplyState, CorrInjectChannel, PendingFixtureApply};
#[cfg(test)]
mod tests;
