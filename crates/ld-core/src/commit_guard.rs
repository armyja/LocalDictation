//! Platform-independent commit gate for live text injection (P2).
//!
//! Mirrors the safety rules the Python client enforces around
//! `send_typing_delta` / `EditWatch` (`local_dictation/windows.py`): a
//! partial or final transcript may only be committed while it still belongs
//! to the active, non-cancelled session, the focus is still on the exact
//! window and control captured at session start, the document has not been
//! edited underneath us, and the control is a plain editable field (not
//! read-only, not a password box).
//!
//! Fail-closed: an unknown identity (zero handles, e.g. a failed focus
//! query) denies the commit instead of guessing. This module owns no Win32
//! types; the integration layer maps handles and document versions onto
//! [`TargetSnapshot`] and [`FocusState`].

/// Identity and capabilities of the injection target, captured when the
/// session starts. Handle values are platform-neutral (`isize`); `0` means
/// unknown. `editable`/`password` come from the control inspection at arm
/// time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetSnapshot {
    /// Top-level window handle (HWND on Windows).
    pub window: isize,
    /// Focused control handle inside the window; a different control in the
    /// same window must not be treated as the same target.
    pub control: isize,
    /// The control accepts text input.
    pub editable: bool,
    /// The control is a password box.
    pub password: bool,
}

/// Live focus/document observation taken right before a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusState {
    /// Window currently holding focus; `0` = unknown/failed query.
    pub window: isize,
    /// Control currently focused inside that window; `0` = unknown.
    pub control: isize,
    /// Monotonic document version; the integration layer bumps it whenever
    /// the document text changes (user edits included).
    pub document_version: u64,
}

/// Why a commit was denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitDenial {
    /// The event belongs to an older session than the armed guard.
    LateSession,
    /// The session was cancelled; nothing may be written any more.
    Cancelled,
    /// The target (or the current focus) identity is unknown: fail closed.
    UnknownTarget,
    /// Focus moved to a different window.
    WindowChanged,
    /// Focus moved to a different control inside the same window.
    ControlChanged,
    /// The document changed since the session started (user edited).
    DocumentVersionChanged,
    /// The control is read-only.
    NotEditable,
    /// The control is a password box.
    PasswordField,
}

/// Outcome of [`CommitGuard::allow_commit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitDecision {
    Allow,
    Denied(CommitDenial),
}

/// Commit gate armed for exactly one session. Create one per started
/// session (from `HoldHotkeyMachine`'s session id); a cancelled guard stays
/// cancelled until a new guard is armed for the next session.
///
/// Deliberately **not** `Clone`: cloning would fork two independently
/// committable copies of the same session (each with its own baseline and
/// cancellation state), which the single-threaded integration loop never
/// wants. The guard lives and dies with its session.
#[derive(Debug)]
pub struct CommitGuard {
    session_id: u64,
    target: TargetSnapshot,
    baseline_version: u64,
    cancelled: bool,
}

impl CommitGuard {
    /// Arm a guard for `session_id`. `document_version` is the version the
    /// document had when the session started; later changes deny commits.
    pub fn arm(session_id: u64, target: TargetSnapshot, document_version: u64) -> Self {
        Self {
            session_id,
            target,
            baseline_version: document_version,
            cancelled: false,
        }
    }

    /// The session this guard belongs to.
    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Whether the session has been cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }

    /// Mark the session cancelled; every later commit is denied.
    pub fn cancel(&mut self) {
        self.cancelled = true;
    }

    /// Confirm that a committed write was this session's own ASR output and
    /// advance the document baseline to `observed_version`.
    ///
    /// The ASR itself changes the document version every time it writes or
    /// replaces a partial, so without this step the *next* `allow_commit`
    /// would see a version drift and wrongly deny. Callers must:
    ///
    /// 1. have passed `allow_commit` for the same session immediately before
    ///    writing (that verifies session, target identity and focus);
    /// 2. pass the baseline version that was current when the commit was
    ///    allowed as `expected_version`;
    /// 3. pass the document version observed *after* the write as
    ///    `observed_version`.
    ///
    /// If `expected_version` no longer matches the baseline (a stale or
    /// duplicated confirmation) the call fails with
    /// [`CommitDenial::DocumentVersionChanged`] and the baseline is left
    /// untouched; a cancelled guard fails with [`CommitDenial::Cancelled`].
    pub fn confirm_own_write(
        &mut self,
        expected_version: u64,
        observed_version: u64,
    ) -> Result<(), CommitDenial> {
        if self.cancelled {
            return Err(CommitDenial::Cancelled);
        }
        if expected_version != self.baseline_version {
            return Err(CommitDenial::DocumentVersionChanged);
        }
        self.baseline_version = observed_version;
        Ok(())
    }

    /// Decide whether a transcript event for `session_id` may be committed
    /// given the current focus/document observation. Denials are reported in
    /// a fixed priority order (session, cancellation, identity, window,
    /// control, document version, editability, password) so the same input
    /// always yields the same denial.
    pub fn allow_commit(&self, session_id: u64, current: &FocusState) -> CommitDecision {
        if session_id != self.session_id {
            return CommitDecision::Denied(CommitDenial::LateSession);
        }
        if self.cancelled {
            return CommitDecision::Denied(CommitDenial::Cancelled);
        }
        // Fail closed on unknown identity, target side first. A target
        // pinned by window alone (control == 0) is the keyboard tier's
        // transient-HWND contract: the stable identity triple is checked by
        // the caller, so the control component must not fail it unknown.
        if self.target.window == 0 {
            return CommitDecision::Denied(CommitDenial::UnknownTarget);
        }
        if current.window == 0 {
            return CommitDecision::Denied(CommitDenial::UnknownTarget);
        }
        if self.target.control == 0 {
            // Window-pinned target: control churn is expected, identity is
            // the caller's job; both-zero and mismatched windows still deny.
        } else if current.control == 0 {
            return CommitDecision::Denied(CommitDenial::UnknownTarget);
        } else if current.control != self.target.control {
            return CommitDecision::Denied(CommitDenial::ControlChanged);
        }
        if current.window != self.target.window {
            return CommitDecision::Denied(CommitDenial::WindowChanged);
        }
        if current.document_version != self.baseline_version {
            return CommitDecision::Denied(CommitDenial::DocumentVersionChanged);
        }
        if !self.target.editable {
            return CommitDecision::Denied(CommitDenial::NotEditable);
        }
        if self.target.password {
            return CommitDecision::Denied(CommitDenial::PasswordField);
        }
        CommitDecision::Allow
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn window_pinned_targets_are_not_unknown_and_stay_fail_closed() {
        let target = TargetSnapshot {
            window: 0x100,
            control: 0,
            editable: true,
            password: false,
        };
        let guard = CommitGuard::arm(1, target, 0);
        // Matching window with a churning control: allow (identity is the
        // caller's keyboard-tier job).
        assert!(matches!(
            guard.allow_commit(
                1,
                &FocusState {
                    window: 0x100,
                    control: 0x999,
                    document_version: 0
                }
            ),
            CommitDecision::Allow
        ));
        // Zero current window still denies unknown.
        assert!(matches!(
            guard.allow_commit(
                1,
                &FocusState {
                    window: 0,
                    control: 0,
                    document_version: 0
                }
            ),
            CommitDecision::Denied(CommitDenial::UnknownTarget)
        ));
        // Moved foreground window denies window-changed.
        assert!(matches!(
            guard.allow_commit(
                1,
                &FocusState {
                    window: 0x200,
                    control: 0x999,
                    document_version: 0
                }
            ),
            CommitDecision::Denied(CommitDenial::WindowChanged)
        ));
        // Control-pinned (native) targets keep the strict zero checks.
        let native = TargetSnapshot {
            window: 0x100,
            control: 0x50,
            editable: true,
            password: false,
        };
        let native_guard = CommitGuard::arm(2, native, 0);
        assert!(matches!(
            native_guard.allow_commit(
                2,
                &FocusState {
                    window: 0x100,
                    control: 0,
                    document_version: 0
                }
            ),
            CommitDecision::Denied(CommitDenial::UnknownTarget)
        ));
    }

    use super::*;

    fn edit_target() -> TargetSnapshot {
        TargetSnapshot {
            window: 100,
            control: 200,
            editable: true,
            password: false,
        }
    }

    fn focus(window: isize, control: isize, version: u64) -> FocusState {
        FocusState {
            window,
            control,
            document_version: version,
        }
    }

    #[test]
    fn normal_commit_is_allowed() {
        let guard = CommitGuard::arm(7, edit_target(), 5);
        assert_eq!(
            guard.allow_commit(7, &focus(100, 200, 5)),
            CommitDecision::Allow
        );
        assert_eq!(guard.session_id(), 7);
        assert!(!guard.is_cancelled());
    }

    #[test]
    fn late_session_event_is_denied() {
        // Guard armed for session 8; a partial that arrives late and still
        // belongs to session 7 must not commit.
        let guard = CommitGuard::arm(8, edit_target(), 5);
        assert_eq!(
            guard.allow_commit(7, &focus(100, 200, 5)),
            CommitDecision::Denied(CommitDenial::LateSession)
        );
        // A future session id is equally late/unknown to this guard.
        assert_eq!(
            guard.allow_commit(9, &focus(100, 200, 5)),
            CommitDecision::Denied(CommitDenial::LateSession)
        );
    }

    #[test]
    fn cancelled_guard_denies_everything_until_rearmed() {
        let mut guard = CommitGuard::arm(1, edit_target(), 5);
        guard.cancel();
        assert!(guard.is_cancelled());
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 5)),
            CommitDecision::Denied(CommitDenial::Cancelled)
        );
        // Cancellation outranks focus problems (fixed priority order).
        assert_eq!(
            guard.allow_commit(1, &focus(999, 200, 5)),
            CommitDecision::Denied(CommitDenial::Cancelled)
        );
        // The next session gets a fresh guard.
        let next = CommitGuard::arm(2, edit_target(), 5);
        assert_eq!(
            next.allow_commit(2, &focus(100, 200, 5)),
            CommitDecision::Allow
        );
    }

    #[test]
    fn focus_window_change_is_denied() {
        let guard = CommitGuard::arm(1, edit_target(), 5);
        assert_eq!(
            guard.allow_commit(1, &focus(999, 200, 5)),
            CommitDecision::Denied(CommitDenial::WindowChanged)
        );
    }

    #[test]
    fn control_change_inside_same_window_is_denied() {
        // Same HWND for the window, different focused control: still denied.
        let guard = CommitGuard::arm(1, edit_target(), 5);
        assert_eq!(
            guard.allow_commit(1, &focus(100, 201, 5)),
            CommitDecision::Denied(CommitDenial::ControlChanged)
        );
    }

    #[test]
    fn document_version_change_is_denied_in_both_directions() {
        let guard = CommitGuard::arm(1, edit_target(), 5);
        // User edited the document (version bumped).
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 6)),
            CommitDecision::Denied(CommitDenial::DocumentVersionChanged)
        );
        // A version that moved back is also a change.
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 4)),
            CommitDecision::Denied(CommitDenial::DocumentVersionChanged)
        );
    }

    #[test]
    fn read_only_and_password_targets_are_denied() {
        let read_only = TargetSnapshot {
            window: 100,
            control: 200,
            editable: false,
            password: false,
        };
        let guard = CommitGuard::arm(1, read_only, 5);
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 5)),
            CommitDecision::Denied(CommitDenial::NotEditable)
        );

        let password = TargetSnapshot {
            window: 100,
            control: 200,
            editable: true,
            password: true,
        };
        let guard = CommitGuard::arm(1, password, 5);
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 5)),
            CommitDecision::Denied(CommitDenial::PasswordField)
        );
    }

    #[test]
    fn unknown_target_identity_fails_closed() {
        // Target captured with an unknown window handle.
        let unknown_window = TargetSnapshot {
            window: 0,
            control: 200,
            editable: true,
            password: false,
        };
        let guard = CommitGuard::arm(1, unknown_window, 5);
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 5)),
            CommitDecision::Denied(CommitDenial::UnknownTarget)
        );

        // Target captured with a window-pinned control handle (control == 0):
        // the keyboard tier's transient-HWND contract. The guard pins the
        // window; a churning or zero current control no longer denies unknown.
        let window_pinned = TargetSnapshot {
            window: 100,
            control: 0,
            editable: true,
            password: false,
        };
        let guard = CommitGuard::arm(1, window_pinned, 5);
        assert_eq!(
            guard.allow_commit(1, &focus(100, 0, 5)),
            CommitDecision::Allow
        );
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 5)),
            CommitDecision::Allow
        );
    }

    #[test]
    fn failed_focus_query_fails_closed() {
        // The live focus query returned zero handles: deny instead of
        // assuming the original target is still there.
        let guard = CommitGuard::arm(1, edit_target(), 5);
        assert_eq!(
            guard.allow_commit(1, &focus(0, 0, 5)),
            CommitDecision::Denied(CommitDenial::UnknownTarget)
        );
        // Even a matching window with an unknown control denies.
        assert_eq!(
            guard.allow_commit(1, &focus(100, 0, 5)),
            CommitDecision::Denied(CommitDenial::UnknownTarget)
        );
    }

    #[test]
    fn denial_priority_is_stable() {
        // Late session outranks everything else.
        let guard = CommitGuard::arm(2, edit_target(), 5);
        assert_eq!(
            guard.allow_commit(1, &focus(0, 0, 9)),
            CommitDecision::Denied(CommitDenial::LateSession)
        );
        // Cancellation outranks identity/window problems.
        let mut guard = CommitGuard::arm(
            2,
            TargetSnapshot {
                window: 0,
                control: 0,
                editable: false,
                password: true,
            },
            5,
        );
        guard.cancel();
        assert_eq!(
            guard.allow_commit(2, &focus(0, 0, 9)),
            CommitDecision::Denied(CommitDenial::Cancelled)
        );
    }

    #[test]
    fn asr_self_write_then_next_partial_is_still_allowed() {
        // The ASR writes its own partial: version 5 -> 6. Confirming the
        // write must advance the baseline so the next partial still commits.
        let mut guard = CommitGuard::arm(1, edit_target(), 5);
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 5)),
            CommitDecision::Allow
        );
        assert_eq!(guard.confirm_own_write(5, 6), Ok(()));
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 6)),
            CommitDecision::Allow
        );
        // And again for the following partials.
        assert_eq!(guard.confirm_own_write(6, 7), Ok(()));
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 7)),
            CommitDecision::Allow
        );
    }

    #[test]
    fn user_drift_after_confirmed_write_is_still_rejected() {
        let mut guard = CommitGuard::arm(1, edit_target(), 5);
        // ASR writes once, confirmed.
        assert_eq!(guard.confirm_own_write(5, 6), Ok(()));
        // The user then types: version drifts to 7 without a confirmation.
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 7)),
            CommitDecision::Denied(CommitDenial::DocumentVersionChanged)
        );
        // A later partial at an even higher version is denied the same way.
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 8)),
            CommitDecision::Denied(CommitDenial::DocumentVersionChanged)
        );
    }

    #[test]
    fn stale_or_duplicated_confirmation_leaves_baseline_untouched() {
        let mut guard = CommitGuard::arm(1, edit_target(), 5);
        // Wrong expected version: rejected, baseline stays at 5.
        assert_eq!(
            guard.confirm_own_write(4, 6),
            Err(CommitDenial::DocumentVersionChanged)
        );
        assert_eq!(
            guard.confirm_own_write(6, 9),
            Err(CommitDenial::DocumentVersionChanged)
        );
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 5)),
            CommitDecision::Allow
        );
        // Duplicated confirmation of the same transition is stale the second
        // time (baseline already moved to 6).
        assert_eq!(guard.confirm_own_write(5, 6), Ok(()));
        assert_eq!(
            guard.confirm_own_write(5, 7),
            Err(CommitDenial::DocumentVersionChanged)
        );
    }

    #[test]
    fn confirmation_after_cancel_is_rejected() {
        let mut guard = CommitGuard::arm(1, edit_target(), 5);
        guard.cancel();
        assert_eq!(guard.confirm_own_write(5, 6), Err(CommitDenial::Cancelled));
        // Baseline unchanged, and commits stay denied.
        assert_eq!(guard.confirm_own_write(5, 6), Err(CommitDenial::Cancelled));
        assert_eq!(
            guard.allow_commit(1, &focus(100, 200, 5)),
            CommitDecision::Denied(CommitDenial::Cancelled)
        );
    }
}
