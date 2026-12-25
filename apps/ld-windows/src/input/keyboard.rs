use super::*;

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

    pub(super) fn check_first_write_context(&self, session_id: u64) -> Result<(), String> {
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

    pub(super) fn replace_omnibox(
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
    pub(super) fn write_with_delete(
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
