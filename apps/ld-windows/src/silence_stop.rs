//! Toggle recording ends only after recognized speech activity and sustained quiet.

const BLOCK_SAMPLES: usize = 640; // 40 ms at the recognizer's 16 kHz rate.
const BLOCK_MS: u32 = 40;

pub(crate) struct SilenceAutoStop {
    threshold_ms: u32,
    samples: usize,
    squares: u64,
    recent_activity: [bool; 3],
    next_activity: usize,
    speech_seen: bool,
    peak: f64,
    quiet_ms: u32,
}

impl SilenceAutoStop {
    pub(crate) fn new(threshold_ms: u32) -> Self {
        Self {
            threshold_ms,
            samples: 0,
            squares: 0,
            recent_activity: [false; 3],
            next_activity: 0,
            speech_seen: false,
            peak: 0.0,
            quiet_ms: 0,
        }
    }

    pub(crate) fn push(&mut self, mut audio: &[i16]) -> bool {
        while !audio.is_empty() {
            let count = audio.len().min(BLOCK_SAMPLES - self.samples);
            let (block, remaining) = audio.split_at(count);
            audio = remaining;
            self.samples += count;
            self.squares += block
                .iter()
                .map(|&sample| {
                    let sample = i64::from(sample);
                    (sample * sample) as u64
                })
                .sum::<u64>();
            if self.samples != BLOCK_SAMPLES {
                continue;
            }
            let rms = (self.squares as f64 / BLOCK_SAMPLES as f64).sqrt();
            self.samples = 0;
            self.squares = 0;
            if self.observe_block(rms) {
                return true;
            }
        }
        false
    }

    fn observe_block(&mut self, rms: f64) -> bool {
        if !self.speech_seen {
            self.recent_activity[self.next_activity] = rms >= 50.0;
            self.next_activity = (self.next_activity + 1) % self.recent_activity.len();
            self.speech_seen = self
                .recent_activity
                .iter()
                .filter(|&&active| active)
                .count()
                >= 2;
            if !self.speech_seen {
                return false;
            }
        }
        self.peak = self.peak.max(rms);
        if rms <= 120.0_f64.max(self.peak * 0.08) {
            self.quiet_ms = self.quiet_ms.saturating_add(BLOCK_MS);
        } else {
            self.quiet_ms = 0;
        }
        self.quiet_ms >= self.threshold_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_starts_only_after_speech_and_survives_split_packets() {
        let mut gate = SilenceAutoStop::new(800);
        assert!(!gate.push(&vec![0; BLOCK_SAMPLES * 25]));
        assert!(!gate.push(&vec![1000; BLOCK_SAMPLES * 2]));
        for _ in 0..79 {
            assert!(!gate.push(&[0; BLOCK_SAMPLES / 4]));
        }
        assert!(gate.push(&[0; BLOCK_SAMPLES / 4]));
    }

    #[test]
    fn resumed_speech_restarts_the_quiet_interval() {
        let mut gate = SilenceAutoStop::new(800);
        assert!(!gate.push(&vec![1000; BLOCK_SAMPLES * 2]));
        assert!(!gate.push(&vec![0; BLOCK_SAMPLES * 19]));
        assert!(!gate.push(&[1000; BLOCK_SAMPLES]));
        assert!(!gate.push(&vec![0; BLOCK_SAMPLES * 19]));
        assert!(gate.push(&[0; BLOCK_SAMPLES]));
    }
}
