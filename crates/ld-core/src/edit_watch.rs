//! Post-voice-edit learning watch: the pure decision layer behind the
//! Windows "user edited the committed text" learning trigger.
//!
//! Mirrors Python `windows.py` `observe_edit`: after a session finalizes, the
//! committed text is watched for a bounded window; if the target is still
//! focused and the document changed, the edit is fed to
//! `RuntimeProfile::learn_from_post_voice_edit`; an expired watch or a lost
//! focus clears or ignores the watch without learning.

use std::time::{Duration, Instant};

/// Preserve only lengths and per-watch keyed fingerprints of the surrounding
/// document. Never feed those characters to the learner or to the database.
#[derive(Clone, Default)]
pub struct DictatedSpan {
    key: std::collections::hash_map::RandomState,
    edges: Option<(usize, u64, usize, u64)>,
}
impl DictatedSpan {
    pub fn locate(doc: &[u16], start: usize, end: usize, text: &str) -> Option<Self> {
        use std::hash::BuildHasher;
        let word: Vec<_> = text.encode_utf16().collect();
        if word.is_empty() || end != start || end > doc.len() {
            return None;
        }
        let offset = end.checked_sub(word.len())?;
        if doc[offset..end] != word
            || doc
                .windows(word.len())
                .filter(|w| *w == word)
                .take(2)
                .count()
                != 1
        {
            return None;
        }
        let mut span = Self::default();
        if offset != 0 || end != doc.len() {
            span.edges = Some((
                offset,
                span.key.hash_one(&doc[..offset]),
                doc.len() - end,
                span.key.hash_one(&doc[end..]),
            ));
        }
        Some(span)
    }
    pub fn entire(&self) -> bool {
        self.edges.is_none()
    }
    pub fn extract<'a>(&self, doc: &'a [u16]) -> Option<&'a [u16]> {
        use std::hash::BuildHasher;
        let Some((left, a, right, b)) = self.edges else {
            return Some(doc);
        };
        let end = doc.len().checked_sub(right)?;
        let middle = doc.get(left..end)?;
        if self.key.hash_one(&doc[..left]) != a || self.key.hash_one(&doc[end..]) != b {
            return None;
        }
        Some(middle)
    }
}
#[test]
fn dictated_span_rejects_drift_duplicates_and_selected_text() {
    let units = |s: &str| s.encode_utf16().collect::<Vec<_>>();
    let doc = units("🙂前剑客模式后");
    let span = DictatedSpan::locate(&doc, 7, 7, "剑客模式").unwrap();
    assert!(!span.entire());
    assert_eq!(span.extract(&units("🙂前Redis后")).unwrap(), units("Redis"));
    assert_eq!(span.extract(&units("🙂前后")).unwrap(), &[] as &[u16]);
    for s in ["🙂换剑客模式后", "🙂前剑客模式改", "短"] {
        assert!(span.extract(&units(s)).is_none());
    }
    assert!(DictatedSpan::locate(&doc, 6, 6, "剑客模式").is_none());
    assert!(DictatedSpan::locate(&doc, 3, 7, "剑客模式").is_none());
    assert!(DictatedSpan::locate(&units("剑客剑客"), 4, 4, "剑客").is_none());
}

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
