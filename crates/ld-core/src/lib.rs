//! Core boundaries of the LocalDictation Rust rewrite.
//!
//! Mirrors the Python single-owner streaming session (`local_dictation/core.py`):
//! audio validation, PCM16 chunking at the fixed 40 ms block, partial/final
//! transcript semantics, and the replay harness used by the P1 CLI.
//!
//! This crate intentionally imports no model runtime. The sherpa-onnx adapter
//! lives in `ld-asr-sherpa`.

pub mod audio;
pub mod bpe_vocab;
pub mod replay;
pub mod session;

pub use audio::{load_wav, AudioError, WavAudio};
pub use session::{AsrError, Dictation, EndpointEvent, RecognizerStream, StreamUpdate, Transcript};

/// Input sample rate, matching `local_dictation/core.py::SAMPLE_RATE`.
pub const SAMPLE_RATE: i32 = 16_000;

/// Fixed input block: 1280 bytes = 16 kHz mono PCM16 = 40 ms, matching the
/// Python replay/dictation chunking (`chunk_bytes=1280` in provider.py).
pub const CHUNK_BYTES: usize = 1280;

/// Trailing silence fed at key-up, matching `sherpa_cpu.py::FINAL_SILENCE_MS`.
/// The streaming model needs right context before it emits the last syllable.
pub const FINAL_SILENCE_MS: u32 = 1200;

/// Samples of trailing silence used at finish().
pub const FINAL_SILENCE_SAMPLES: usize = (SAMPLE_RATE as usize * FINAL_SILENCE_MS as usize) / 1000;

/// CPU threads used by the reference configuration (provider.py default).
pub const DEFAULT_THREADS: i32 = 2;

/// Hotword boost score used by the reference configuration (hotword_score=1.5).
pub const DEFAULT_HOTWORD_SCORE: f32 = 1.5;

/// Max active paths for modified beam search (sherpa_cpu.py: max_active_paths=4).
pub const MAX_ACTIVE_PATHS: i32 = 4;
