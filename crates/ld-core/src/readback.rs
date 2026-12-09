//! Bounded read-back retry semantics for the standard-Edit commit path.
//!
//! After `SendInput`, the target thread dispatches the synthetic keystrokes
//! before a cross-process `WM_GETTEXT`/`EM_GETSEL` read can observe them; an
//! immediate read can still return the pre-send document. The commit path
//! therefore retries the verification read inside a short bounded window and
//! only declares a true mismatch once the deadline passes.

use std::time::Duration;

/// Total window spent retrying the post-send verification read.
pub const READBACK_RETRY_DEADLINE: Duration = Duration::from_millis(300);

/// Pause between verification reads.
pub const READBACK_RETRY_INTERVAL: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadbackVerdict {
    /// The read matches the expected document and caret.
    Match,
    /// Keep retrying inside the bounded window.
    Retry,
    /// The deadline passed with a differing read: true mismatch.
    Mismatch,
}

pub fn readback_verdict(observed_matches_expected: bool, deadline_passed: bool) -> ReadbackVerdict {
    match (observed_matches_expected, deadline_passed) {
        (true, _) => ReadbackVerdict::Match,
        (false, false) => ReadbackVerdict::Retry,
        (false, true) => ReadbackVerdict::Mismatch,
    }
}

/// Outcome of a failed transport attempt (e.g. `SendMessageTimeoutW` 1460):
/// retry inside the bounded window, or fail loudly once it expires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportVerdict {
    Retry,
    Exhausted,
}

/// Pure gate18 policy: a transport error is retried until the deadline, then
/// stays loud — a genuine hang is never swallowed.
pub fn transport_verdict(failed: bool, deadline_reached: bool) -> TransportVerdict {
    match (failed, deadline_reached) {
        (true, false) => TransportVerdict::Retry,
        (true, true) => TransportVerdict::Exhausted,
        (false, _) => TransportVerdict::Exhausted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_read_wins_immediately_even_past_the_deadline() {
        assert_eq!(readback_verdict(true, false), ReadbackVerdict::Match);
        assert_eq!(readback_verdict(true, true), ReadbackVerdict::Match);
    }

    #[test]
    fn differing_read_retries_inside_the_window_and_mismatches_after_it() {
        assert_eq!(readback_verdict(false, false), ReadbackVerdict::Retry);
        assert_eq!(readback_verdict(false, true), ReadbackVerdict::Mismatch);
    }

    #[test]
    fn transport_verdict_retries_until_deadline_then_stays_loud() {
        assert_eq!(transport_verdict(true, false), TransportVerdict::Retry);
        assert_eq!(transport_verdict(true, true), TransportVerdict::Exhausted);
        assert_eq!(transport_verdict(false, false), TransportVerdict::Exhausted);
    }
}
