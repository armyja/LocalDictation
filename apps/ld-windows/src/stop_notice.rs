//! Policy gate for the "听写已停止" tray bubble.
//!
//! Windows field report (2026-12-08): the bubble popped repeatedly. Source
//! audit showed `cancel_session` pops it on *every* call with a non-empty
//! message — including calls where no session was live at all. The dominant
//! single-instance repeat source is the tray: `win32`'s WM_TRAY handler posts
//! `UiEvent::Cancel` on every right-click (to cancel an in-flight dictation
//! and to show the menu), so each idle right-click produced a "听写已停止"
//! bubble, and a right-click followed by the 取消听写 menu item produced two.
//!
//! The policy locked here:
//!
//! * a stop bubble pops only when a session was actually live at stop time
//!   (`had_session`) — idle cancels, repeated tray clicks and post-stop ticks
//!   are silent, while every real stop/fault keeps its bubble;
//! * an empty message never pops (Exit/Admin pass `""`);
//! * the same message never pops twice inside one session epoch — the epoch
//!   re-arms on every new session start, so a repeated identical failure in a
//!   later dictation still pops (the app calls `session_started` when it
//!   creates a session).
//!
//! Multi-instance stacking (one physical MOUSE5 press starting one session per
//! running instance, hence one bubble per instance) is out of scope for this
//! in-process gate and is tracked separately.
//!
//! The gate is pure (no Win32) so the regression tests run on Mac.

#[derive(Debug, Default)]
pub struct StopNoticeGate {
    notified: Option<String>,
}

impl StopNoticeGate {
    /// Re-arm the gate: call when the app starts a new dictation session.
    pub fn session_started(&mut self) {
        self.notified = None;
    }

    /// Decide whether the stop event with `message` should pop the
    /// "听写已停止" bubble. `had_session` is true when a live session was torn
    /// down by this stop event.
    pub fn stop(&mut self, had_session: bool, message: &str) -> bool {
        if !had_session || message.is_empty() {
            return false;
        }
        if self.notified.as_deref() == Some(message) {
            return false;
        }
        self.notified = Some(message.to_string());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_stop_with_live_session_pops() {
        let mut gate = StopNoticeGate::default();
        assert!(gate.stop(true, "输入焦点或目标文字发生变化；已停止上屏"));
    }

    #[test]
    fn repeated_identical_stop_within_one_epoch_pops_once() {
        let mut gate = StopNoticeGate::default();
        assert!(gate.stop(true, "WASAPI 麦克风错误：boom"));
        assert!(!gate.stop(true, "WASAPI 麦克风错误：boom"));
    }

    #[test]
    fn new_session_rearms_so_identical_failure_pops_again() {
        let mut gate = StopNoticeGate::default();
        assert!(gate.stop(
            true,
            "识别线程已退出；当前听写已停止，但会话状态异常，请重启应用"
        ));
        gate.session_started();
        assert!(gate.stop(
            true,
            "识别线程已退出；当前听写已停止，但会话状态异常，请重启应用"
        ));
    }

    #[test]
    fn idle_cancel_and_repeated_tray_clicks_never_pop() {
        // WM_TRAY posts UiEvent::Cancel on every right-click, including while
        // idle; none of those may bubble.
        let mut gate = StopNoticeGate::default();
        for _ in 0..5 {
            assert!(!gate.stop(false, "听写已取消；已输入的预览文字保留"));
        }
    }

    #[test]
    fn empty_message_never_pops_even_with_session() {
        let mut gate = StopNoticeGate::default();
        assert!(!gate.stop(true, ""));
        assert!(!gate.stop(false, ""));
    }

    #[test]
    fn different_message_in_same_epoch_pops() {
        let mut gate = StopNoticeGate::default();
        assert!(gate.stop(true, "麦克风缓冲已满；已取消以避免静默丢音"));
        assert!(gate.stop(true, "WASAPI 麦克风错误：boom"));
    }
}
