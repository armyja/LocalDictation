use super::*;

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

    pub(super) fn from_initial_snapshot(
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

    pub(super) fn replace_text(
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

    pub(super) fn expected_before(&self) -> Vec<u16> {
        if self.has_written {
            self.expected_document(&self.previous)
        } else {
            self.initial.clone()
        }
    }

    pub(super) fn replacement_range(&self) -> (usize, usize) {
        if self.has_written {
            (self.prefix_len, self.prefix_len + self.previous.len())
        } else {
            (self.prefix_len, self.initial_selection_end)
        }
    }

    pub(super) fn snapshot_matches_current(&self, text: &[u16], start: usize, end: usize) -> bool {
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
