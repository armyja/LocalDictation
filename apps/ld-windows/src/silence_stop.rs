//! Continuous silence is counted from the start of a toggle recording.

pub(crate) fn load_detector() -> Option<ld_asr_sherpa::speech::Speech> {
    use ld_asr_sherpa::speech::Speech;
    if let Some(path) = std::env::var_os("LD_VAD_MODEL") {
        return Speech::load(std::path::Path::new(&path));
    }
    let exe = std::env::current_exe().ok()?;
    exe.parent()?
        .ancestors()
        .take(7)
        .map(|d| d.join("models/silero_vad.onnx"))
        .find(|p| p.is_file())
        .and_then(|p| Speech::load(&p))
}

const BLOCK_SAMPLES: usize = 640; // 40 ms at the recognizer's 16 kHz rate.
const BLOCK_MS: u32 = 40;

pub(crate) struct SilenceAutoStop {
    threshold_ms: u32,
    speech: Option<ld_asr_sherpa::speech::Speech>,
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
            speech: None,
            samples: 0,
            squares: 0,
            speech_seen: false,
            peak: 0.0,
            quiet_ms: 0,
        }
    }

    pub(crate) fn with_speech(mut self, speech: ld_asr_sherpa::speech::Speech) -> Self {
        self.speech = Some(speech);
        self
    }

    pub(crate) fn push(&mut self, mut audio: &[i16]) -> bool {
        if let Some(vad) = &mut self.speech {
            vad.push(audio);
            self.speech_seen = vad.seen;
            let limit = if vad.seen {
                self.threshold_ms
            } else {
                self.threshold_ms.max(3000)
            };
            return vad.quiet_ms >= limit;
        }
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

#[cfg(test)]
#[test]
#[ignore = "CPU replay with LD_MODEL_DIR and a verified LD_VAD_MODEL"]
fn replay_silero_and_rms() {
    use std::time::Instant;
    let model = std::path::PathBuf::from(std::env::var_os("LD_MODEL_DIR").unwrap());
    let measure = |pcm: &[i16], speech: bool, step: usize, threshold: u32| {
        let start = Instant::now();
        let mut detector = SilenceAutoStop::new(threshold);
        if speech {
            detector = detector.with_speech(load_detector().expect("valid Silero model"));
        }
        let init = start.elapsed().as_micros();
        let start = Instant::now();
        let mut pos = 0;
        let mut stop = None;
        for block in pcm.chunks(step) {
            pos += block.len();
            if detector.push(block) {
                stop = Some(pos as i64 / 16);
                break;
            }
        }
        (
            stop,
            detector.speech_seen(),
            init,
            start.elapsed().as_micros(),
        )
    };
    let mut noise = vec![0i16; 64000];
    let mut seed = 131u32;
    for n in &mut noise {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        *n = ((seed >> 21) as i16) - 1024;
    }
    for (kind, pcm) in [("silent", vec![0; 64000]), ("noise", noise.clone())] {
        let rms = measure(&pcm, false, 320, 1200);
        let vad = measure(&pcm, true, 320, 1200);
        println!("nonvoice={kind} rms={rms:?} silero={vad:?}");
        assert!(!vad.1 && vad.0.is_some());
    }
    for index in 0..4 {
        let wav = ld_core::load_wav(&model.join(format!("test_wavs/{index}.wav"))).unwrap();
        let len = wav.samples.len();
        for (kind, tail) in [("silent", vec![0; 64000]), ("noise", noise.clone())] {
            let mut pcm = wav.samples.clone();
            pcm.extend_from_slice(&tail);
            let rms = measure(&pcm, false, 320, 1200);
            let vad = measure(&pcm, true, 320, 1200);
            let split = measure(&pcm, true, 173, 1200);
            let longer = measure(&pcm, true, 320, 3000);
            let mut remaining = load_detector().unwrap();
            remaining.push(&wav.samples[(vad.0.unwrap_or(0) as usize * 16).min(len)..]);
            println!(
                "clip={index} tail={kind} after_short_stop_speech={} longer={longer:?}",
                remaining.seen
            );
            assert!(longer.1 && longer.0.is_some());
            println!(
                "clip={index} tail={kind} end_ms={} rms={rms:?} silero={vad:?}",
                len / 16
            );
            assert!(vad.1 && split.1);
            assert!(vad.0.zip(split.0).is_some_and(|(a, b)| (a - b).abs() <= 21));
        }
    }
}
