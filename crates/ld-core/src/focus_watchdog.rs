//! Focus-stability watchdog (gate30, candidate 3).
//!
//! After an injection the target focus is checked once today; a transient
//! mismatch (the bar process or the target thread still settling) fails the
//! whole commit. The watchdog keeps the loud refusal but bounds the retries:
//! observe immediately, retry inside a deadline with a per-retry diagnostic,
//! and fail only when the deadline expires with the focus still wrong. Pure
//! verdict so the retry policy is Mac-testable; the Windows side owns the
//! clock and the focus reads.
use std::time::Duration;

/// Total window for post-write focus re-observations.
pub const FOCUS_WATCHDOG_DEADLINE: Duration = Duration::from_millis(300);
/// Pause between re-observations; matches the readback retry interval so a
/// settling thread gets the same bounded courtesy.
pub const FOCUS_WATCHDOG_INTERVAL: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchdogVerdict {
    /// The captured focus pair owns focus and its top-level window the
    /// foreground: proceed.
    Stable,
    /// Mismatch inside the deadline: observe again.
    Retry,
    /// Mismatch at the deadline: the commit stops loudly.
    Unstable,
}

pub fn watchdog_verdict(stable_now: bool, deadline_reached: bool) -> WatchdogVerdict {
    match (stable_now, deadline_reached) {
        (true, _) => WatchdogVerdict::Stable,
        (false, false) => WatchdogVerdict::Retry,
        (false, true) => WatchdogVerdict::Unstable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_focus_proceeds_whatever_the_clock_says() {
        assert_eq!(watchdog_verdict(true, false), WatchdogVerdict::Stable);
        assert_eq!(watchdog_verdict(true, true), WatchdogVerdict::Stable);
    }

    #[test]
    fn transient_mismatch_retries_inside_the_deadline() {
        assert_eq!(watchdog_verdict(false, false), WatchdogVerdict::Retry);
    }

    #[test]
    fn mismatch_at_the_deadline_fails_loudly() {
        assert_eq!(watchdog_verdict(false, true), WatchdogVerdict::Unstable);
    }

    #[test]
    fn retry_window_is_bounded_and_short() {
        assert!(FOCUS_WATCHDOG_DEADLINE <= Duration::from_millis(500));
        assert!(FOCUS_WATCHDOG_INTERVAL < FOCUS_WATCHDOG_DEADLINE);
    }
}
