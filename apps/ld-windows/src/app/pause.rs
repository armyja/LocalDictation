//! Session-local, disposable text work. Never flush or clone the acoustic
//! stream, call a service, update learning state or send a speculative event.
use super::{finalize_text, scene_hint_for, RuntimeProfile};

const QUIET: usize = 480 * 16;
const STABLE: usize = 160 * 16;
const LIMIT: usize = 1024;

#[derive(Default)]
pub(super) struct Draft {
    pub text: String,
    pub repair: super::repair::Decision,
}

impl Draft {
    pub fn build(
        profile: &RuntimeProfile,
        raw: &str,
        app: &str,
        context: &[String],
        repair: bool,
    ) -> Self {
        let scene = scene_hint_for(true, Some(app));
        let (text, _) = finalize_text(profile, raw, true, None, None, context, &scene);
        let repair = super::repair::decide(repair, raw, &text);
        Self { text, repair }
    }
}

struct Candidate {
    raw: String,
    history: usize,
    draft: Draft,
}

/// Owned by a single ActiveDecode. Its profile, application, and history
/// cannot change during a decode, except that old context can expire.
#[derive(Default)]
pub(super) struct Pause {
    quiet: usize,
    stable: usize,
    candidate: Option<Candidate>,
    #[cfg(test)]
    pub work: std::time::Duration,
    #[cfg(test)]
    pub counts: [usize; 3], // prepared, discarded, reused
}

impl Pause {
    fn discard(&mut self) {
        if self.candidate.take().is_some() {
            #[cfg(test)]
            {
                self.counts[1] += 1;
            }
        }
    }

    pub fn observe(
        &mut self,
        pcm: &[i16],
        change: bool,
        raw: &str,
        history: usize,
        finishing: bool,
        build: impl FnOnce() -> Draft,
    ) {
        if change {
            self.discard();
            self.stable = 0;
        } else {
            self.stable = self.stable.saturating_add(pcm.len());
        }
        // A conservative energy test is only a scheduling hint. Fail closed
        // on a loud 10 ms subframe, even when ASR has not changed its text yet.
        for frame in pcm.chunks(160) {
            let energy: i64 = frame.iter().map(|&v| i64::from(v).pow(2)).sum();
            if energy > frame.len() as i64 * 120 * 120 {
                self.discard();
                self.quiet = 0;
            } else {
                self.quiet = self.quiet.saturating_add(frame.len());
            }
        }
        if !finishing
            && self.quiet >= QUIET
            && self.stable >= STABLE
            && !raw.is_empty()
            && raw.len() <= LIMIT
            && self.candidate.is_none()
        {
            #[cfg(test)]
            let started = std::time::Instant::now();
            self.candidate = Some(Candidate {
                raw: raw.into(),
                history,
                draft: build(),
            });
            #[cfg(test)]
            {
                self.work += started.elapsed();
                self.counts[0] += 1;
            }
        }
    }

    pub fn take(&mut self, raw: &str, history: usize) -> Option<Draft> {
        if self
            .candidate
            .as_ref()
            .is_some_and(|c| c.raw == raw && c.history == history)
        {
            #[cfg(test)]
            {
                self.counts[2] += 1;
            }
            self.candidate.take().map(|c| c.draft)
        } else {
            self.discard();
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> Pause {
        let mut state = Pause::default();
        for i in 0..20 {
            state.observe(&[0; 640], i == 0, "原稿", 2, false, || Draft {
                text: "定稿".into(),
                ..Draft::default()
            });
        }
        assert_eq!(state.counts, [1, 0, 0]);
        state
    }

    #[test]
    fn pause_reuse_is_exact_once_and_context_bound() {
        let mut state = ready();
        assert_eq!(state.take("原稿", 2).unwrap().text, "定稿");
        assert!(state.take("原稿", 2).is_none());
        assert_eq!(state.counts, [1, 0, 1]);
        assert!(ready().take("原稿。", 2).is_none());
        assert!(ready().take("原稿", 1).is_none());
        assert!(Pause::default().take("原稿", 2).is_none());
    }

    #[test]
    fn resumption_tail_or_revision_revokes_before_reuse() {
        for (pcm, changed, finishing) in [
            (vec![130; 160], false, false),
            (vec![4000], false, true),
            (vec![0; 640], true, false),
        ] {
            let mut state = ready();
            state.observe(&pcm, changed, "原稿", 2, finishing, || {
                panic!("premature")
            });
            assert!(state.take("原稿", 2).is_none());
            assert_eq!(state.counts, [1, 1, 0]);
        }
        let mut state = ready();
        state.observe(&[1000; 640], false, "原稿", 2, false, || unreachable!());
        for i in 0..12 {
            state.observe(&[0; 640], i == 0, "新稿", 2, false, || Draft {
                text: "新稿。".into(),
                ..Draft::default()
            });
        }
        assert_eq!(state.take("新稿", 2).unwrap().text, "新稿。");
        assert_eq!(state.counts, [2, 1, 1]);
    }

    #[test]
    fn cached_retraction_is_never_used_for_a_late_negation() {
        let path = std::env::temp_dir().join(ld_core::utterance_store::next_uuid_hex());
        let profile = super::super::load_runtime_profile(&path).unwrap();
        let raw = "周三，不对，周五见";
        let mut state = Pause::default();
        let build = || Draft::build(&profile, raw, "editor", &[], true);
        state.observe(&[0; QUIET], false, raw, 0, false, build);
        let cached = state.take(raw, 0).unwrap();
        assert_eq!(cached.repair, build().repair);
        assert!(matches!(
            cached.repair,
            super::super::repair::Decision::Remove(_)
        ));
        state.observe(&[0; QUIET], false, raw, 0, false, build);
        let next = "周三，不对，周五见，别发给王明";
        assert!(state.take(next, 0).is_none());
        assert_eq!(
            Draft::build(&profile, next, "editor", &[], true).repair,
            super::super::repair::Decision::Preserve
        );
        assert_eq!(
            Draft::build(&profile, raw, "editor", &[], false).repair,
            super::super::repair::Decision::Unchanged
        );
    }

    #[test]
    fn no_empty_oversized_or_after_finish_work() {
        for (raw, ending) in [
            (String::new(), false),
            ("文".repeat(342), false),
            ("短句".into(), true),
        ] {
            Pause::default().observe(&[0; QUIET], false, &raw, 0, ending, || {
                panic!("unexpected work")
            });
        }
    }
}
