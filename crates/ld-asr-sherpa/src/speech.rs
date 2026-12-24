//! Optional 16 kHz CPU-only Silero VAD. Observation only, never filters PCM.
use sha2::{Digest, Sha256};
use sherpa_onnx::{SileroVadModelConfig, VadModelConfig, VoiceActivityDetector};
use std::path::Path;

pub const FRAME: usize = 512;
pub const FRAME_MS: u32 = 32;
pub const MODEL_SHA256: &str = "f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31";

pub struct Speech {
    detector: VoiceActivityDetector,
    pending: [f32; FRAME],
    used: usize,
    pub seen: bool,
    pub quiet_ms: u32,
}
impl Speech {
    pub fn load(path: &Path) -> Option<Self> {
        if std::fs::metadata(path).ok()?.len() != 2_204_103 {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        if format!("{:x}", Sha256::digest(bytes)) != MODEL_SHA256 {
            return None;
        }
        let cfg = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(path.to_str()?.to_owned()),
                threshold: 0.5,
                min_silence_duration: 0.096,
                min_speech_duration: 0.096,
                window_size: FRAME as i32,
                max_speech_duration: 30.0,
            },
            sample_rate: 16000,
            num_threads: 1,
            provider: Some("cpu".into()),
            ..Default::default()
        };
        Some(Self {
            detector: VoiceActivityDetector::create(&cfg, 40.)?,
            pending: [0.; FRAME],
            used: 0,
            seen: false,
            quiet_ms: 0,
        })
    }
    pub fn push(&mut self, mut input: &[i16]) {
        while !input.is_empty() {
            let n = input.len().min(FRAME - self.used);
            for (dst, src) in self.pending[self.used..][..n].iter_mut().zip(input) {
                *dst = *src as f32 / 32768.;
            }
            self.used += n;
            input = &input[n..];
            if self.used < FRAME {
                break;
            }
            self.used = 0;
            self.detector.accept_waveform(&self.pending);
            if self.detector.detected() {
                self.seen = true;
                self.quiet_ms = 0;
            } else {
                self.quiet_ms = self.quiet_ms.saturating_add(FRAME_MS);
            }
            // We need a decision, not a second copy of the recording.
            while !self.detector.is_empty() {
                self.detector.pop();
            }
        }
    }
}

#[test]
fn missing_or_untrusted_model_is_not_loaded() {
    assert!(Speech::load(Path::new("no-vad-here.onnx")).is_none());
    assert!(Speech::load(Path::new("Cargo.toml")).is_none());
}
