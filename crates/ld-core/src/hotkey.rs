//! Pure-Rust hold-to-talk (push-to-talk) state machine for the Windows live
//! client. The machine decides *when* capture sessions start, finish, and get
//! cancelled; it owns no audio and no threads. The integration worker feeds
//! raw trigger events in and acts on the returned [`HotkeyAction`]s.
//!
//! State model:
//!
//! - `Idle` — nothing captured; a trigger down starts a new session.
//! - `Recording` — a session is capturing; trigger up finishes it.
//! - `Finalizing` — finish was requested and the recognizer has not yet
//!   reported [`HotkeyEvent::Finalized`]; a new trigger down is ignored until
//!   then so two sessions never overlap.
//!
//! Every started session gets a distinct, non-zero id taken from a monotonic
//! counter, so late or duplicated completion events can be matched (or
//! discarded) by id.

/// Raw trigger events delivered by the OS hook layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// The dictation key was pressed.
    TriggerDown,
    /// The dictation key was released.
    TriggerUp,
    /// Abort the current session (user cancel, error path, or app shutdown).
    Cancel,
    /// The recognizer finished finalizing the session with this id.
    Finalized { session_id: u64 },
    /// Debug-only deterministic correction-bar acceptance entry: injects a
    /// fixed post-format fixture through the production final-commit path
    /// without ASR or a physical hotkey. The machine deliberately ignores it;
    /// the integration layer intercepts it before `handle` (see main.rs).
    /// gate35: the fixture's intended-target expectation (pid, class) from
    /// the control client; `None` entries skip the corresponding check.
    CorrFixture(Option<u32>, Option<String>, Option<String>),
    /// gate52: insert-only synthetic entry (pid/class/focus-id expectations).
    InsertFixture(Option<u32>, Option<String>, Option<String>),
    /// gate54: dry verification entry (no write).
    InsertDry(Option<u32>, Option<String>, Option<String>),
    /// gate61: Debug-only deterministic fixture apply. Forwards the preset
    /// candidate `Apply { remember: false }` for the currently pending
    /// synthetic fixture correction through the same request chain as a
    /// correction-bar click. Carries no payload by design: the client
    /// cannot name a wrong/right pair or a window. Ignored by the machine
    /// like the fixture entries above.
    CorrApplyFixture,
}

/// Actions the integration layer must carry out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    /// Start capturing a new session.
    Start { session_id: u64 },
    /// Stop capturing and finalize the session.
    Finish { session_id: u64 },
    /// Discard the session without finalizing.
    Cancel { session_id: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyState {
    Idle,
    Recording,
    Finalizing,
}

/// Hold-to-talk state machine. `Default` and [`HoldHotkeyMachine::new`] both
/// start in the idle state with the next session id equal to 1.
///
/// Deliberately not `Clone`: a cloned machine would hand out the same
/// pending/next session ids as the original, and the integration layer could
/// mistake two sessions for one.
#[derive(Debug)]
pub struct HoldHotkeyMachine {
    state: HotkeyState,
    /// Session id currently in flight (recording or finalizing); unused in idle.
    pending: u64,
    /// Monotonic source of session ids, or `None` once `u64::MAX` has been
    /// handed out. Exhaustion is sticky: no id is ever reused or wrapped to 0.
    next_session_id: Option<u64>,
}

impl Default for HoldHotkeyMachine {
    fn default() -> Self {
        Self {
            state: HotkeyState::Idle,
            pending: 0,
            next_session_id: Some(1),
        }
    }
}

impl HoldHotkeyMachine {
    /// Create a machine in the idle state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one event; returns the action to perform, if any.
    pub fn handle(&mut self, event: HotkeyEvent) -> Option<HotkeyAction> {
        match event {
            HotkeyEvent::TriggerDown => match self.state {
                HotkeyState::Idle => {
                    let Some(session_id) = self.next_session_id else {
                        // Every u64 session id has been handed out; stay idle
                        // instead of wrapping to 0 or reusing an id.
                        return None;
                    };
                    self.next_session_id = session_id.checked_add(1);
                    self.pending = session_id;
                    self.state = HotkeyState::Recording;
                    Some(HotkeyAction::Start { session_id })
                }
                // Repeated down while recording, or a down while the previous
                // session is still finalizing: ignored on purpose.
                HotkeyState::Recording | HotkeyState::Finalizing => None,
            },
            HotkeyEvent::TriggerUp => match self.state {
                HotkeyState::Recording => {
                    self.state = HotkeyState::Finalizing;
                    Some(HotkeyAction::Finish {
                        session_id: self.pending,
                    })
                }
                // Release before any press, or a second release while the
                // first one is still finalizing: nothing to do.
                HotkeyState::Idle | HotkeyState::Finalizing => None,
            },
            HotkeyEvent::Cancel => match self.state {
                HotkeyState::Recording | HotkeyState::Finalizing => {
                    let session_id = self.pending;
                    self.pending = 0;
                    self.state = HotkeyState::Idle;
                    Some(HotkeyAction::Cancel { session_id })
                }
                HotkeyState::Idle => None,
            },
            HotkeyEvent::Finalized { session_id } => {
                // Only the completion of the session currently finalizing
                // releases the machine; stale ids (already cancelled, or from
                // an older session) are ignored.
                if self.state == HotkeyState::Finalizing && session_id == self.pending {
                    self.pending = 0;
                    self.state = HotkeyState::Idle;
                }
                None
            }
            // The fixture entry never enters the machine: it is intercepted
            // by the integration layer before `handle` is called.
            HotkeyEvent::CorrFixture(..)
            | HotkeyEvent::InsertFixture(..)
            | HotkeyEvent::InsertDry(..)
            | HotkeyEvent::CorrApplyFixture => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(machine: &mut HoldHotkeyMachine) -> Option<HotkeyAction> {
        machine.handle(HotkeyEvent::TriggerDown)
    }

    fn up(machine: &mut HoldHotkeyMachine) -> Option<HotkeyAction> {
        machine.handle(HotkeyEvent::TriggerUp)
    }

    #[test]
    fn corr_fixture_event_is_ignored_and_leaves_the_machine_idle() {
        let mut machine = HoldHotkeyMachine::new();
        assert_eq!(
            machine.handle(HotkeyEvent::CorrFixture(None, None, None)),
            None
        );
        // gate61: the deterministic fixture apply is likewise ignored and
        // leaves the machine idle (intercepted by the integration layer).
        assert_eq!(machine.handle(HotkeyEvent::CorrApplyFixture), None);
        // The fixture must not consume a session id or change state: the
        // next physical press still starts session 1.
        assert_eq!(
            machine.handle(HotkeyEvent::TriggerDown),
            Some(HotkeyAction::Start { session_id: 1 })
        );
    }

    #[test]
    fn idle_down_starts_a_session_and_up_finishes_it() {
        let mut machine = HoldHotkeyMachine::new();
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 1 })
        );
        assert_eq!(down(&mut machine), None); // repeated down must not restart
        assert_eq!(
            up(&mut machine),
            Some(HotkeyAction::Finish { session_id: 1 })
        );
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized { session_id: 1 }),
            None
        );
    }

    #[test]
    fn short_press_is_a_full_cycle() {
        let mut machine = HoldHotkeyMachine::new();
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 1 })
        );
        assert_eq!(
            up(&mut machine),
            Some(HotkeyAction::Finish { session_id: 1 })
        );
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized { session_id: 1 }),
            None
        );
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 2 })
        );
    }

    #[test]
    fn release_before_down_has_no_effect() {
        let mut machine = HoldHotkeyMachine::new();
        assert_eq!(up(&mut machine), None);
        assert_eq!(up(&mut machine), None);
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 1 })
        );
    }

    #[test]
    fn cancel_while_recording_returns_to_idle_with_current_id() {
        let mut machine = HoldHotkeyMachine::new();
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 1 })
        );
        assert_eq!(
            machine.handle(HotkeyEvent::Cancel),
            Some(HotkeyAction::Cancel { session_id: 1 })
        );
        assert_eq!(up(&mut machine), None); // idle: stray release is inert
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 2 })
        );
    }

    #[test]
    fn cancel_while_idle_is_inert() {
        let mut machine = HoldHotkeyMachine::new();
        assert_eq!(machine.handle(HotkeyEvent::Cancel), None);
    }

    #[test]
    fn cancel_during_finalizing_releases_and_late_completion_is_ignored() {
        let mut machine = HoldHotkeyMachine::new();
        down(&mut machine);
        up(&mut machine); // now finalizing session 1
        assert_eq!(
            machine.handle(HotkeyEvent::Cancel),
            Some(HotkeyAction::Cancel { session_id: 1 })
        );
        // The recognizer's late completion for the cancelled session must not
        // touch the machine.
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized { session_id: 1 }),
            None
        );
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 2 })
        );
    }

    #[test]
    fn down_during_finalizing_is_ignored_until_completion() {
        let mut machine = HoldHotkeyMachine::new();
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 1 })
        );
        assert_eq!(
            up(&mut machine),
            Some(HotkeyAction::Finish { session_id: 1 })
        );
        assert_eq!(down(&mut machine), None); // still finalizing
        assert_eq!(up(&mut machine), None); // second release is inert
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized { session_id: 1 }),
            None
        );
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 2 })
        );
        assert_eq!(
            up(&mut machine),
            Some(HotkeyAction::Finish { session_id: 2 })
        );
    }

    #[test]
    fn stale_finalized_ids_are_ignored() {
        let mut machine = HoldHotkeyMachine::new();
        down(&mut machine);
        up(&mut machine); // finalizing session 1
                          // Wrong id: machine stays finalizing, session 1 still pending.
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized { session_id: 99 }),
            None
        );
        assert_eq!(down(&mut machine), None);
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized { session_id: 1 }),
            None
        );
        // Fresh session; an old completion for session 1 must be ignored.
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start { session_id: 2 })
        );
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized { session_id: 1 }),
            None
        );
        assert_eq!(
            up(&mut machine),
            Some(HotkeyAction::Finish { session_id: 2 })
        );
    }

    #[test]
    fn finalized_while_recording_is_ignored() {
        let mut machine = HoldHotkeyMachine::new();
        down(&mut machine);
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized { session_id: 1 }),
            None
        );
        // Still recording: up must finish normally.
        assert_eq!(
            up(&mut machine),
            Some(HotkeyAction::Finish { session_id: 1 })
        );
    }

    #[test]
    fn session_ids_are_distinct_nonzero_and_monotonic() {
        let mut machine = HoldHotkeyMachine::default();
        let mut ids = Vec::new();
        for _ in 0..5 {
            match down(&mut machine) {
                Some(HotkeyAction::Start { session_id }) => ids.push(session_id),
                other => panic!("expected start, got {other:?}"),
            }
            up(&mut machine);
            let last = *ids.last().unwrap();
            match machine.handle(HotkeyEvent::Finalized { session_id: last }) {
                None => {}
                other => panic!("expected no action, got {other:?}"),
            }
        }
        assert_eq!(ids, vec![1, 2, 3, 4, 5]);
        assert!(ids.iter().all(|id| *id != 0));
    }

    #[test]
    fn session_ids_exhaust_at_u64_max_without_wrapping_or_reuse() {
        let mut machine = HoldHotkeyMachine::default();
        machine.next_session_id = Some(u64::MAX);
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start {
                session_id: u64::MAX
            })
        );
        assert_eq!(
            up(&mut machine),
            Some(HotkeyAction::Finish {
                session_id: u64::MAX
            })
        );
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized {
                session_id: u64::MAX
            }),
            None
        );
        // Exhausted: no further start, never 0, never a reused id.
        assert_eq!(down(&mut machine), None);
        assert_eq!(down(&mut machine), None);
        assert_eq!(up(&mut machine), None);
    }

    #[test]
    fn exhaustion_survives_cancel_and_late_events() {
        let mut machine = HoldHotkeyMachine::default();
        machine.next_session_id = Some(u64::MAX);
        assert_eq!(
            down(&mut machine),
            Some(HotkeyAction::Start {
                session_id: u64::MAX
            })
        );
        assert_eq!(
            machine.handle(HotkeyEvent::Cancel),
            Some(HotkeyAction::Cancel {
                session_id: u64::MAX
            })
        );
        // Late completion for the cancelled max-id session is ignored, and the
        // machine stays permanently exhausted.
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized {
                session_id: u64::MAX
            }),
            None
        );
        assert_eq!(down(&mut machine), None);
        assert_eq!(
            machine.handle(HotkeyEvent::Finalized {
                session_id: u64::MAX
            }),
            None
        );
        assert_eq!(machine.handle(HotkeyEvent::Cancel), None);
    }
}
