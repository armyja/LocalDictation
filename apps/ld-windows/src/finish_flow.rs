//! Pure decision logic for the controlled-finish vs unexpected-disconnect
//! race (gate13b lifecycle round 1).
//!
//! The main thread stops the capture on `TriggerUp` **before** the queued
//! `WorkerCommand::Finish` reaches the recognizer thread, so the thread's
//! blocked `recv_timeout` can wake with `Disconnected` while `Finish` is
//! still queued. The worker then drains buffered audio and gives the pending
//! command a bounded grace window: a matching `Finish` finalises as normal
//! EOF (no full-text loss), a matching `Cancel` tears down silently, and a
//! genuinely missing command stays a loud unexpected-disconnect failure.

use std::time::Duration;

/// How long a disconnecting worker waits for the queued Finish/Cancel command
/// before declaring the stream genuinely broken.
pub const DISCONNECT_FINISH_GRACE: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingCommand {
    Finish(u64),
    Cancel(u64),
    /// An unrelated command arrived; it neither finalises nor cancels.
    Other,
    /// Nothing queued yet.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectResolution {
    /// A queued Finish for this session: finalise as normal EOF.
    FinalizeNow,
    /// A queued Cancel for this session: tear down without a failure.
    CancelSilently,
    /// The grace window expired with no command: loud unexpected disconnect.
    LoudFailure,
    /// Keep polling the command queue.
    WaitMore,
}

pub fn resolve_pending(
    pending: PendingCommand,
    session_id: u64,
    deadline_passed: bool,
) -> DisconnectResolution {
    match pending {
        PendingCommand::Finish(id) if id == session_id => DisconnectResolution::FinalizeNow,
        PendingCommand::Cancel(id) if id == session_id => DisconnectResolution::CancelSilently,
        PendingCommand::None if deadline_passed => DisconnectResolution::LoudFailure,
        _ => DisconnectResolution::WaitMore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_finish_and_cancel_resolve_the_disconnect() {
        assert_eq!(
            resolve_pending(PendingCommand::Finish(7), 7, false),
            DisconnectResolution::FinalizeNow
        );
        assert_eq!(
            resolve_pending(PendingCommand::Cancel(7), 7, false),
            DisconnectResolution::CancelSilently
        );
        // A deadline must not shortcut a command that did arrive.
        assert_eq!(
            resolve_pending(PendingCommand::Finish(7), 7, true),
            DisconnectResolution::FinalizeNow
        );
    }

    #[test]
    fn mismatched_session_commands_keep_polling_until_the_grace_expires() {
        assert_eq!(
            resolve_pending(PendingCommand::Finish(8), 7, false),
            DisconnectResolution::WaitMore
        );
        assert_eq!(
            resolve_pending(PendingCommand::Cancel(8), 7, false),
            DisconnectResolution::WaitMore
        );
        assert_eq!(
            resolve_pending(PendingCommand::Other, 7, false),
            DisconnectResolution::WaitMore
        );
        assert_eq!(
            resolve_pending(PendingCommand::None, 7, false),
            DisconnectResolution::WaitMore
        );
        assert_eq!(
            resolve_pending(PendingCommand::None, 7, true),
            DisconnectResolution::LoudFailure
        );
    }
}
