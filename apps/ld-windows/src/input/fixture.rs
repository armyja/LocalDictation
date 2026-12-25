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
