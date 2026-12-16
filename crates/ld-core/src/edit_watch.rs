//! Post-voice-edit learning watch: the pure decision layer behind the
//! Windows "user edited the committed text" learning trigger.
//!
//! Mirrors Python `windows.py` `observe_edit`: after a session finalizes, the
//! committed text is watched for a bounded window; if the target is still
//! focused and the document changed, the edit is fed to
//! `RuntimeProfile::learn_from_post_voice_edit`; an expired watch or a lost
//! focus clears or ignores the watch without learning.

use std::time::{Duration, Instant};

/// A deletion and an IME composition are often visible before the actual
/// replacement. Require two matching samples, separated by a quiet interval.
/// A rejected candidate may be superseded until the original watch expires.
#[derive(Clone, Default)]
pub struct StableEdit {
    candidate: Vec<u16>,
    since: Option<Instant>,
}

impl StableEdit {
    pub fn ready(&mut self, original: &[u16], observed: &[u16], now: Instant) -> bool {
        if observed == original || observed.is_empty() {
            self.candidate.clear();
            self.since = None;
        } else if self.candidate != observed {
            self.candidate = observed.to_owned();
            self.since = Some(now);
        } else if self
            .since
            .is_some_and(|start| now.saturating_duration_since(start) >= Duration::from_millis(500))
        {
            self.since = None;
            return true;
        }
        false
    }
}

/// Python arms `edit_watch` with `monotonic() + 12`.
pub const EDIT_WATCH_TTL: Duration = Duration::from_secs(12);

/// What the idle worker tick should do with the armed watch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchAction {
    /// Watch consumed (expired or learned): drop it.
    Clear,
    /// Target focus or a failed document read: keep watching, learn nothing.
    Ignore,
    /// The document changed under a still-focused target: learn from it.
    Learn,
}

/// Pure gate for the edit-watch tick.
pub fn watch_action(
    observed_matches_final: bool,
    target_still_focused: bool,
    expired: bool,
    watch_active: bool,
) -> WatchAction {
    if !watch_active || expired {
        return WatchAction::Clear;
    }
    if !target_still_focused || observed_matches_final {
        return WatchAction::Ignore;
    }
    WatchAction::Learn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_needs_two_matching_samples_not_a_deletion_or_composition() {
        let mut change = StableEdit::default();
        let start = Instant::now();
        let mut observe =
            |ms, text: &[u16]| change.ready(&[1, 2], text, start + Duration::from_millis(ms));
        assert!(!observe(0, &[]));
        assert!(!observe(500, &[1]));
        assert!(!observe(700, &[1, 3]));
        assert!(!observe(1100, &[1, 3]));
        assert!(!observe(1200, &[1, 2]));
        assert!(!observe(1700, &[1, 3]));
        assert!(observe(2200, &[1, 3]));
        assert!(!observe(3000, &[1, 3]));
        assert!(!observe(3100, &[1, 4]));
        assert!(observe(3700, &[1, 4]));
    }

    #[test]
    fn expired_or_inactive_watch_is_cleared() {
        assert_eq!(watch_action(true, true, true, true), WatchAction::Clear);
        assert_eq!(watch_action(false, true, false, false), WatchAction::Clear);
    }

    #[test]
    fn lost_focus_or_unchanged_document_keeps_the_watch_quiet() {
        assert_eq!(watch_action(false, false, false, true), WatchAction::Ignore);
        assert_eq!(watch_action(true, true, false, true), WatchAction::Ignore);
    }

    #[test]
    fn a_changed_document_under_a_focused_target_triggers_learning() {
        assert_eq!(watch_action(false, true, false, true), WatchAction::Learn);
    }
}
