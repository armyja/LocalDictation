//! Port of `local_dictation/stability.py` (`StablePreview`).
//!
//! Let appends through immediately and briefly coalesce changing suffixes.
//!
//! Parity notes:
//! * Python `commonprefix` compares code points; the port counts `char`s.
//! * `delay`/`now` are Python floats (seconds); the port uses `f64`.
//! * Python's keyword `final` maps to the parameter `is_final`
//!   (`final` is a Rust reserved keyword).

/// `stability.REVISION_DELAY`.
pub const REVISION_DELAY: f64 = 0.55;

/// `stability.StablePreview`.
#[derive(Debug)]
pub struct StablePreview {
    delay: f64,
    visible: String,
    pending: Option<String>,
    deadline: Option<f64>,
    rewrites: usize,
    max_backspaces: usize,
}

impl StablePreview {
    /// `StablePreview(delay=REVISION_DELAY)`.
    pub fn new() -> Self {
        Self::with_delay(REVISION_DELAY)
    }

    /// `StablePreview(delay)`.
    pub fn with_delay(delay: f64) -> Self {
        Self {
            delay,
            visible: String::new(),
            pending: None,
            deadline: None,
            rewrites: 0,
            max_backspaces: 0,
        }
    }

    /// Current visible preview text (`StablePreview.visible`).
    pub fn visible(&self) -> &str {
        &self.visible
    }

    /// Number of rewrite events (`StablePreview.rewrites`).
    pub fn rewrites(&self) -> usize {
        self.rewrites
    }

    /// Largest backspace count seen so far (`StablePreview.max_backspaces`).
    pub fn max_backspaces(&self) -> usize {
        self.max_backspaces
    }

    /// `StablePreview.offer`: `pending = text`; appends (or `is_final`)
    /// release immediately, a changing suffix is held until
    /// `now >= deadline`; returns the flushed text when one is released.
    pub fn offer(&mut self, text: &str, now: f64, is_final: bool) -> Option<String> {
        self.pending = Some(text.to_string());
        if is_final || text.starts_with(&self.visible) {
            self.deadline = Some(now);
        } else if self.deadline.is_none() {
            self.deadline = Some(now + self.delay);
        }
        self.flush(now)
    }

    /// `StablePreview.flush`: release `pending` once the deadline passed.
    pub fn flush(&mut self, now: f64) -> Option<String> {
        let deadline = self.deadline?;
        if now < deadline {
            return None;
        }
        let text = self.pending.take()?;
        self.deadline = None;
        if text == self.visible {
            return None;
        }
        let removed = if text.starts_with(&self.visible) {
            0
        } else {
            self.visible.chars().count() - common_prefix_chars(&self.visible, &text)
        };
        if removed > 0 {
            self.rewrites += 1;
            self.max_backspaces = self.max_backspaces.max(removed);
        }
        self.visible = text.clone();
        Some(text)
    }
}

impl Default for StablePreview {
    fn default() -> Self {
        Self::new()
    }
}

/// `os.path.commonprefix` over two strings: shared leading code points.
fn common_prefix_chars(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

#[cfg(test)]
#[allow(clippy::approx_constant)]
mod tests {
    use super::*;

    #[test]
    fn appends_release_immediately() {
        let mut preview = StablePreview::new();
        assert_eq!(preview.offer("你好", 0.0, false).as_deref(), Some("你好"));
        assert_eq!(preview.visible(), "你好");
        // A pure append still starts with `visible` -> immediate.
        assert_eq!(
            preview.offer("你好世界", 0.1, false).as_deref(),
            Some("你好世界")
        );
        assert_eq!(preview.rewrites(), 0);
    }

    #[test]
    fn changing_suffix_is_coalesced_until_deadline() {
        let mut preview = StablePreview::with_delay(0.55);
        assert_eq!(
            preview.offer("我去北京", 0.0, false).as_deref(),
            Some("我去北京")
        );
        // Changing suffix: held until 0.55 + delay.
        assert_eq!(preview.offer("我去上海", 0.1, false), None);
        assert_eq!(preview.offer("我去上海", 0.6, false), None);
        assert_eq!(
            preview.offer("我去上海", 0.65, false).as_deref(),
            Some("我去上海")
        );
        assert_eq!(preview.rewrites(), 1);
        assert_eq!(preview.max_backspaces(), 2); // 北京 (2 chars) removed
    }

    #[test]
    fn final_releases_immediately_and_counts_backspaces() {
        let mut preview = StablePreview::new();
        preview.offer("一二三四", 0.0, false);
        // Final with a changed suffix releases at once; three chars removed.
        assert_eq!(preview.offer("一", 0.2, true).as_deref(), Some("一"));
        assert_eq!(preview.rewrites(), 1);
        assert_eq!(preview.max_backspaces(), 3);
    }

    #[test]
    fn existing_deadline_is_not_replaced_by_later_offers() {
        let mut preview = StablePreview::with_delay(1.0);
        preview.offer("甲", 0.0, false);
        preview.offer("乙", 0.2, false); // deadline = 0.2 + 1.0
        preview.offer("丙", 0.4, false); // deadline stays 1.2
        assert_eq!(preview.offer("丙", 1.19, false), None);
        assert_eq!(preview.offer("丙", 1.2, false).as_deref(), Some("丙"));
    }

    #[test]
    fn identical_text_after_deadline_returns_none() {
        let mut preview = StablePreview::with_delay(0.0);
        preview.offer("同文", 0.0, false);
        // deadline = 0.0 already passed; same text -> None, no rewrite.
        assert_eq!(preview.flush(1.0), None);
        assert_eq!(preview.rewrites(), 0);
        assert_eq!(preview.visible(), "同文");
    }

    #[test]
    fn flush_without_pending_is_none() {
        let mut preview = StablePreview::new();
        assert_eq!(preview.flush(10.0), None);
    }

    #[test]
    fn common_prefix_counts_characters_not_bytes() {
        assert_eq!(common_prefix_chars("你好世界", "你好"), 2);
        assert_eq!(common_prefix_chars("abc", "xyz"), 0);
        assert_eq!(common_prefix_chars("", "abc"), 0);
    }
}
