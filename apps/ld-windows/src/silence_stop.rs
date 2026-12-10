//! Continuous silence is counted from the start of a toggle recording.

const BLOCK_SAMPLES: usize = 640; // 40 ms at the recognizer's 16 kHz rate.
const BLOCK_MS: u32 = 40;

pub(crate) struct SilenceAutoStop {
    threshold_ms: u32,
    samples: usize,
    squares: u64,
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

    pub(crate) fn speech_seen(&self) -> bool {
        self.speech_seen
    }

    fn observe_block(&mut self, rms: f64) -> bool {
        self.peak = self.peak.max(rms);
        if rms <= 120.0_f64.max(self.peak * 0.08) {
            self.quiet_ms = self.quiet_ms.saturating_add(BLOCK_MS);
        } else {
            self.speech_seen = true;
            self.quiet_ms = 0;
        }
        self.quiet_ms >= self.threshold_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_silence_ends_at_three_seconds_and_survives_split_packets() {
        let mut gate = SilenceAutoStop::new(3000);
        for _ in 0..299 {
            assert!(!gate.push(&[0; BLOCK_SAMPLES / 4]));
        }
        assert!(gate.push(&[0; BLOCK_SAMPLES / 4]));
        assert!(!gate.speech_seen());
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
