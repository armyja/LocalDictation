//! sherpa-onnx CPU adapter for the X-ASR streaming Transducer.
//!
//! Mirrors `local_dictation/sherpa_cpu.py` (XasrEngine / _XasrStream) on the
//! sherpa-onnx Rust API, pinned to the same engine release as the Windows
//! Python baseline (`sherpa-onnx==1.13.8` in requirements-windows.txt).
//!
//! Decode configuration parity with the Python reference:
//!
//! | setting                | Python (sherpa_cpu.py)          | this adapter                  |
//! |------------------------|---------------------------------|-------------------------------|
//! | model_type             | `"zipformer2"`                  | same                          |
//! | provider / threads     | `"cpu"` / caller (default 2)    | same                          |
//! | sample_rate            | 16000                           | same (ld_core::SAMPLE_RATE)   |
//! | endpoint detection     | enabled, library default rules  | enabled; C API maps the 0.0   |
//! |                        | (2.4s / 1.2s / 20s)             | Rust defaults to 2.4/1.2/20   |
//! | baseline decoding      | `greedy_search`                 | same                          |
//! | hotword decoding       | `modified_beam_search`,         | same                          |
//! |                        | `max_active_paths=4`,           |                               |
//! |                        | `modeling_unit="bpe"`,          |                               |
//! |                        | `bpe_vocab=<file>`,             |                               |
//! |                        | `hotwords_score=1.5`            |                               |
//! | PCM scaling            | `int16 / 32768 -> f32`          | same                          |
//! | final silence          | 3000 ms of zeros at finish      | same, desktop opt-in 2400 ms  |
//! | endpoint segment reset | commit + reset on endpoint      | same                          |
//! | ASCII boundary spacing | `_combine` space insertion      | same                          |
//!
//! Known gaps versus the Python reference (documented, not faked):
//!
//! 1. **Full SentencePiece pre-validation.** Python encodes every hotword
//!    with SentencePiece, checks every resulting piece against tokens.txt,
//!    and drops invalid terms individually. This adapter mirrors CJK
//!    character splitting and validates each Han character's `▁<char>` token;
//!    ASCII words are passed through without a Rust SentencePiece encoder.
//!    Rare non-Han scripts and exact ASCII subword validation remain a gap.
//!    Invalid Han characters are removed before calling
//!    `create_stream_with_hotwords` ("/"-separated, the C API's separator),
//!    so a bad CJK term cannot invalidate otherwise usable terms.
//!    Baseline (no-hotword) runs are unaffected.
//! 2. **bpe.vocab generation.** Python rebuilds `bpe.vocab` from `bpe.model`
//!    with SentencePiece at startup. Here `ld_core::bpe_vocab` parses the
//!    serialized SentencePiece model directly; output is byte-identical to
//!    the Python-generated file for the pinned X-ASR model (verified
//!    2026-12-08 against sentencepiece via the repo venv).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

// Re-exported so downstream crates (the replay CLI) can report the exact
// runtime versions without taking their own dependency on sherpa-onnx.
pub use sherpa_onnx;
pub mod speech;

use ld_core::{
    AsrError, EndpointEvent, RecognizerStream, StreamUpdate, FINAL_SILENCE_SAMPLES, SAMPLE_RATE,
};
use sherpa_onnx::{OnlineModelConfig, OnlineRecognizer, OnlineRecognizerConfig};

/// Files the streaming Transducer release needs, mirroring sherpa_cpu.py.
const MODEL_FILES: [&str; 4] = [
    "tokens.txt",
    "encoder.int8.onnx",
    "decoder.onnx",
    "joiner.int8.onnx",
];

#[derive(Debug)]
pub enum EngineError {
    MissingModelFiles(Vec<PathBuf>),
    MissingBpeVocab(PathBuf),
    /// `OnlineRecognizer::create` returned null (invalid config or corrupt model).
    RecognizerInit,
    Io {
        path: String,
        source: std::io::Error,
    },
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::MissingModelFiles(paths) => {
                let names: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                write!(f, "Missing model files: {}", names.join(", "))
            }
            EngineError::MissingBpeVocab(path) => {
                write!(
                    f,
                    "Missing bpe.vocab required for hotwords: {}",
                    path.display()
                )
            }
            EngineError::RecognizerInit => {
                write!(f, "sherpa-onnx failed to create the online recognizer")
            }
            EngineError::Io { path, source } => write!(f, "cannot access {path}: {source}"),
        }
    }
}

impl std::error::Error for EngineError {}

/// Engine configuration for one replay run.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    /// Directory holding tokens.txt / encoder.int8.onnx / decoder.onnx /
    /// joiner.int8.onnx (and bpe.model when the caller generates the vocab).
    pub model_dir: PathBuf,
    /// CPU threads; the Python reference defaults to 2.
    pub threads: i32,
    /// Hotword boost score; the reference configuration uses 1.5.
    pub hotwords_score: f32,
    /// Path to a bpe.vocab file. Required (and only meaningful) when hotword
    /// terms will be used; generate it with `ld_core::bpe_vocab::generate`.
    pub bpe_vocab: Option<PathBuf>,
}

/// A loaded X-ASR streaming Transducer, ready to open sessions.
pub struct XasrEngine {
    recognizer: OnlineRecognizer,
    hotword_mode: bool,
    hotword_tokens: Option<HashSet<String>>,
}

impl std::fmt::Debug for XasrEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XasrEngine")
            .field("hotword_mode", &self.hotword_mode)
            .finish_non_exhaustive()
    }
}

impl XasrEngine {
    /// Validate model files and build the recognizer with the reference
    /// decode configuration.
    pub fn new(config: &EngineConfig) -> Result<Self, EngineError> {
        let mut missing = Vec::new();
        let mut paths = Vec::new();
        for name in MODEL_FILES {
            let path = config.model_dir.join(name);
            if path.is_file() {
                paths.push(path);
            } else {
                missing.push(path);
            }
        }
        if !missing.is_empty() {
            return Err(EngineError::MissingModelFiles(missing));
        }
        let hotword_mode = config.bpe_vocab.is_some();
        if let Some(vocab) = &config.bpe_vocab {
            if !vocab.is_file() {
                return Err(EngineError::MissingBpeVocab(vocab.clone()));
            }
        }

        let (tokens, encoder, decoder, joiner) = {
            let mut it = paths.into_iter();
            (
                it.next().expect("checked above"),
                it.next().expect("checked above"),
                it.next().expect("checked above"),
                it.next().expect("checked above"),
            )
        };

        let mut model_config = OnlineModelConfig::default();
        model_config.transducer.encoder = Some(path_string(&encoder));
        model_config.transducer.decoder = Some(path_string(&decoder));
        model_config.transducer.joiner = Some(path_string(&joiner));
        model_config.tokens = Some(path_string(&tokens));
        model_config.num_threads = config.threads;
        model_config.provider = Some("cpu".to_string());
        model_config.debug = false;
        model_config.model_type = Some("zipformer2".to_string());
        // Python's from_transducer default is modeling_unit="cjkchar"; the
        // hotword path overrides it to "bpe" (sherpa_cpu.py).
        model_config.modeling_unit = Some(if hotword_mode { "bpe" } else { "cjkchar" }.to_string());
        if let Some(vocab) = &config.bpe_vocab {
            model_config.bpe_vocab = Some(path_string(vocab));
        }

        let mut recognizer_config = OnlineRecognizerConfig::default();
        recognizer_config.feat_config.sample_rate = SAMPLE_RATE;
        recognizer_config.model_config = model_config;
        recognizer_config.decoding_method = Some(
            if hotword_mode {
                "modified_beam_search"
            } else {
                "greedy_search"
            }
            .to_string(),
        );
        // Python's from_transducer default (and the reference config's
        // explicit value) is 4; greedy search ignores it, modified beam
        // search requires it.
        recognizer_config.max_active_paths = ld_core::MAX_ACTIVE_PATHS;
        recognizer_config.enable_endpoint = true;
        // Endpoint rule values stay at the Rust wrapper's 0.0 defaults; the
        // C API maps those to the library defaults 2.4s / 1.2s / 20s, which
        // is what Python gets when it only enables endpoint detection.
        recognizer_config.hotwords_score = config.hotwords_score;

        let recognizer =
            OnlineRecognizer::create(&recognizer_config).ok_or(EngineError::RecognizerInit)?;
        let hotword_tokens = if hotword_mode {
            Some(read_token_set(&tokens)?)
        } else {
            None
        };
        Ok(Self {
            recognizer,
            hotword_mode,
            hotword_tokens,
        })
    }

    /// Open one recognition session. Han terms are split into characters
    /// and checked against the recognizer's token vocabulary, matching the
    /// Python adapter's CJK hotword handling.
    pub fn open(&self, hotwords: &[String]) -> XasrSession<'_> {
        let prepared = if let Some(tokens) = &self.hotword_tokens {
            prepare_hotwords(hotwords, tokens)
        } else {
            Vec::new()
        };
        let hotword_count = prepared.len();
        let stream = if self.hotword_mode && !prepared.is_empty() {
            self.recognizer
                .create_stream_with_hotwords(&prepared.join("/"))
        } else {
            self.recognizer.create_stream()
        };
        XasrSession {
            recognizer: &self.recognizer,
            stream,
            committed: String::new(),
            previous_tail: String::new(),
            fed_samples: 0,
            desktop_tail: false,
            pauses: None,
            segment_start: 0,
            hotword_count,
        }
    }
}

fn read_token_set(path: &Path) -> Result<HashSet<String>, EngineError> {
    let contents = std::fs::read_to_string(path).map_err(|source| EngineError::Io {
        path: path.display().to_string(),
        source,
    })?;
    Ok(contents
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect())
}

fn tokenize_hotword(term: &str) -> Vec<String> {
    let chars: Vec<char> = term.chars().collect();
    let mut words = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        if chars[i].is_ascii_alphanumeric() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                i += 1;
            }
            while i + 1 < chars.len()
                && matches!(chars[i], '.' | '\'' | '-')
                && chars[i + 1].is_ascii_alphanumeric()
            {
                i += 1;
                while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                    i += 1;
                }
            }
            words.push(chars[start..i].iter().collect());
        } else {
            words.push(chars[i].to_string());
            i += 1;
        }
    }
    words
}

fn prepare_hotwords(hotwords: &[String], tokens: &HashSet<String>) -> Vec<String> {
    hotwords
        .iter()
        .filter_map(|term| {
            let words = tokenize_hotword(term);
            if words.is_empty() {
                return None;
            }
            let contains_missing_han = words
                .iter()
                .flat_map(|word| word.chars())
                .any(|ch| is_han(ch) && !tokens.contains(&format!("▁{ch}")));
            if contains_missing_han {
                return None;
            }
            Some(words.join(" "))
        })
        .collect()
}

fn is_han(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
            | 0x2EBF0..=0x2EE5F
            | 0x2F800..=0x2FA1F
            | 0x30000..=0x3134F
            | 0x31350..=0x323AF
    )
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// One streaming session over the shared recognizer, mirroring
/// `sherpa_cpu.py::_XasrStream`.
pub struct XasrSession<'a> {
    recognizer: &'a OnlineRecognizer,
    stream: sherpa_onnx::OnlineStream,
    committed: String,
    previous_tail: String,
    fed_samples: usize,
    desktop_tail: bool,
    pauses: Option<speech::Speech>,
    segment_start: usize,
    hotword_count: usize,
}

impl<'a> XasrSession<'a> {
    /// For the tested desktop 480 ms model only. A stream without a live
    /// hypothesis (short speech or immediately after reset) stays conservative.
    pub fn with_desktop_tail(mut self) -> Self {
        self.desktop_tail = true;
        self
    }

    /// Long dictation only. A VAD pause is permission to honor a native
    /// endpoint, never a reason to drop PCM, pad a live stream or deliver text.
    pub fn with_natural_pauses(mut self, detector: speech::Speech) -> Self {
        self.pauses = Some(detector);
        self
    }

    /// Decode everything currently available and return the trimmed
    /// hypothesis, mirroring `_XasrStream._decode`.
    fn decode(&mut self) -> String {
        while self.recognizer.is_ready(&self.stream) {
            self.recognizer.decode(&self.stream);
        }
        self.recognizer
            .get_result(&self.stream)
            .map(|result| result.text.trim().to_string())
            .unwrap_or_default()
    }

    fn combine(&self, text: &str) -> Result<String, AsrError> {
        let mut preview = self.committed.clone();
        append_segment(&mut preview, text)?;
        Ok(preview)
    }

    fn advance(
        &mut self,
        pcm: &[i16],
        changes_only: bool,
    ) -> Result<Option<StreamUpdate>, AsrError> {
        // Python: np.frombuffer(pcm, "<i2").astype(np.float32) / 32768
        let samples: Vec<f32> = pcm.iter().map(|sample| *sample as f32 / 32768.0).collect();
        self.stream.accept_waveform(SAMPLE_RATE, &samples);
        self.fed_samples += pcm.len();
        if let Some(detector) = &mut self.pauses {
            detector.push(pcm);
        }

        // A hypothesis only changes after a decode step. Keep endpoint
        // checks on a nonempty tail, and never skip an unconditional read.
        if changes_only
            && !self.recognizer.is_ready(&self.stream)
            && (self.previous_tail.is_empty() || !self.recognizer.is_endpoint(&self.stream))
        {
            return Ok(None);
        }
        let mut text = self.decode();
        let mut endpoint = None;
        if self.recognizer.is_endpoint(&self.stream)
            && !text.is_empty()
            && self.pauses.as_ref().is_none_or(|vad| {
                accept_pause(
                    self.fed_samples - self.segment_start,
                    vad.seen,
                    vad.quiet_ms,
                )
            })
        {
            self.segment_start = self.fed_samples;
            // Commit the segment and reset, mirroring _XasrStream.feed.
            endpoint = Some(EndpointEvent {
                audio_time_s: self.fed_samples as f64 / SAMPLE_RATE as f64,
                text: text.clone(),
            });
            append_segment(&mut self.committed, &text)?;
            self.recognizer.reset(&self.stream);
            text = String::new();
        }
        build_update(
            &self.committed,
            &mut self.previous_tail,
            text,
            endpoint,
            changes_only,
        )
    }
}

fn accept_pause(samples: usize, seen: bool, quiet_ms: u32) -> bool {
    // Permit the recognizer's usual long-segment bound even in steady noise.
    samples >= 20 * SAMPLE_RATE as usize
        || (samples >= 8 * SAMPLE_RATE as usize && seen && quiet_ms >= 480)
}

#[test]
fn natural_pause_policy_needs_both_conditions_and_a_length_guard() {
    let sec = SAMPLE_RATE as usize;
    assert!(!accept_pause(7 * sec, true, 1600));
    assert!(!accept_pause(8 * sec, true, 479));
    assert!(!accept_pause(8 * sec, false, 1200));
    assert!(accept_pause(8 * sec, true, 480));
    assert!(accept_pause(20 * sec, false, 0));
}

fn build_update(
    committed: &str,
    previous_tail: &mut String,
    text: String,
    endpoint: Option<EndpointEvent>,
    changes_only: bool,
) -> Result<Option<StreamUpdate>, AsrError> {
    // The committed prefix only changes on an endpoint. Compare the live
    // decoder tail before allocating or copying that prefix on every block.
    if changes_only && endpoint.is_none() && text == *previous_tail {
        return Ok(None);
    }
    let mut preview = String::with_capacity(committed.len() + text.len() + 1);
    preview.push_str(committed);
    append_segment(&mut preview, &text)?;
    *previous_tail = text;
    Ok(Some(StreamUpdate { preview, endpoint }))
}

impl RecognizerStream for XasrSession<'_> {
    fn feed(&mut self, pcm: &[i16]) -> Result<StreamUpdate, AsrError> {
        self.advance(pcm, false)
            .map(|update| update.expect("unconditional update"))
    }

    fn feed_changed(&mut self, pcm: &[i16]) -> Result<Option<StreamUpdate>, AsrError> {
        self.advance(pcm, true)
    }

    fn finish(&mut self) -> Result<String, AsrError> {
        let padding = if self.desktop_tail && !self.previous_tail.is_empty() {
            // Five model strides of silence. Do not trim captured PCM.
            SAMPLE_RATE as usize * 2400 / 1000
        } else {
            FINAL_SILENCE_SAMPLES
        };
        self.stream
            .accept_waveform(SAMPLE_RATE, &vec![0.0; padding]);
        self.stream.input_finished();
        let text = self.decode();
        self.combine(&text)
    }

    fn hotword_count(&self) -> usize {
        self.hotword_count
    }
}

fn append_segment(out: &mut String, part: &str) -> Result<(), AsrError> {
    let space = out.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
        && part
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric);
    if out.len() + part.len() + usize::from(space) > 64 * 1024 {
        return Err(AsrError::Backend("会话已达文本上限，请分段听写".into()));
    }
    if space {
        out.push(' ');
    }
    out.push_str(part);
    Ok(())
}
#[test]
fn changed_tail_keeps_endpoints_and_whole_preview_semantics() {
    let mut tail = String::new();
    let mut prefix = String::new();
    for (text, endpoint) in [
        ("a", false),
        ("a", false),
        ("a", true),
        ("", false),
        ("x", false),
        ("字", true),
        ("b", false),
    ] {
        let event = endpoint.then(|| EndpointEvent {
            text: text.into(),
            audio_time_s: 1.0,
        });
        let text = if endpoint {
            append_segment(&mut prefix, text).unwrap();
            ""
        } else {
            text
        };
        let same = tail == text && !endpoint;
        let actual = build_update(&prefix, &mut tail, text.into(), event.clone(), true).unwrap();
        if same {
            assert!(actual.is_none());
            continue;
        }
        let update = actual.unwrap();
        assert_eq!(update.endpoint, event);
        assert_eq!(update.preview, combine_segments(&[prefix.clone()], text));
    }
}

#[test]
#[ignore = "standalone release microbenchmark"]
fn compare_repeated_decoder_tail() {
    use std::{hint::black_box, time::Instant};
    for bytes in [1024, 16384, 61440] {
        let prefix = "a".repeat(bytes);
        let mut values = [vec![], vec![]];
        for repeat in 0..7 {
            for mode in [repeat % 2, 1 - repeat % 2] {
                let mut last = "tail".to_owned();
                let start = Instant::now();
                for _ in 0..10000 {
                    let incoming = black_box("tail").to_owned();
                    if mode == 0 {
                        let mut out = black_box(&prefix).clone();
                        append_segment(&mut out, &incoming).unwrap();
                        black_box(out);
                    } else {
                        let item =
                            build_update(black_box(&prefix), &mut last, incoming, None, true)
                                .unwrap();
                        assert!(black_box(item).is_none());
                    }
                }
                values[mode].push(start.elapsed().as_nanos());
            }
        }
        for v in &mut values {
            v.sort_unstable();
        }
        eprintln!("unchanged prefix_bytes={bytes} blocks=10000 runs=7 previous_median_ns={} filtered_median_ns={}",values[0][3],values[1][3]);
    }
}

#[test]
fn endpoint_accumulator_is_bounded_without_partial_writes() {
    let mut out = "A".repeat(65534);
    append_segment(&mut out, "B").unwrap();
    assert!(out.ends_with("A B"));
    assert!(append_segment(&mut out, "中").is_err());
    assert_eq!(out.len(), 65536);
}

/// Join committed segments with the trailing text, inserting a space at
/// ASCII alphanumeric boundaries. Mirrors `sherpa_cpu.py::_XasrStream._combine`.
pub fn combine_segments(segments: &[String], text: &str) -> String {
    let mut out = String::new();
    for part in segments.iter().chain(std::iter::once(&text.to_string())) {
        if part.is_empty() {
            continue;
        }
        let boundary = match (out.chars().last(), part.chars().next()) {
            (Some(last), Some(first)) => {
                last.is_ascii_alphanumeric() && first.is_ascii_alphanumeric()
            }
            _ => false,
        };
        if boundary {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn combine_inserts_space_at_ascii_boundaries() {
        let segments = vec!["hello".to_string()];
        assert_eq!(combine_segments(&segments, "world"), "hello world");
    }

    #[test]
    fn combine_keeps_cjk_without_space() {
        let segments = vec!["你好".to_string()];
        assert_eq!(combine_segments(&segments, "世界"), "你好世界");
    }

    #[test]
    fn combine_skips_empty_parts() {
        let segments = vec![String::new(), "a".to_string(), String::new()];
        assert_eq!(combine_segments(&segments, "b"), "a b");
    }

    #[test]
    fn hotword_tokenization_splits_han_and_keeps_ascii_words() {
        assert_eq!(
            tokenize_hotword("Redis缓存 A-B/中文"),
            ["Redis", "缓", "存", "A-B", "/", "中", "文"]
        );
    }

    #[test]
    fn hotword_preparation_keeps_valid_han_and_drops_invalid_term_only() {
        let tokens: HashSet<String> = ["▁豆", "▁包", "▁赵", "▁松", "▁源"]
            .iter()
            .map(|token| token.to_string())
            .collect();
        let hotwords: Vec<String> = ["豆包", "赵松源", "蒸馏", "Redis", "  "]
            .iter()
            .map(|term| term.to_string())
            .collect();

        assert_eq!(
            prepare_hotwords(&hotwords, &tokens),
            ["豆 包", "赵 松 源", "Redis"]
        );
    }

    #[test]
    fn hotword_validation_includes_han_extension_b() {
        let han_extension_b = '\u{20000}';
        let term = han_extension_b.to_string();
        let valid_tokens = HashSet::from([format!("▁{han_extension_b}")]);
        let missing_tokens = HashSet::new();

        assert_eq!(
            prepare_hotwords(&[term.clone()], &valid_tokens),
            [term.clone()]
        );
        assert!(prepare_hotwords(&[term], &missing_tokens).is_empty());
    }

    #[test]
    fn missing_model_files_are_reported_together() {
        let err = XasrEngine::new(&EngineConfig {
            model_dir: PathBuf::from("/nonexistent-model-dir"),
            threads: 2,
            hotwords_score: 1.5,
            bpe_vocab: None,
        })
        .unwrap_err();
        match err {
            EngineError::MissingModelFiles(paths) => assert_eq!(paths.len(), 4),
            other => panic!("expected missing files, got {other}"),
        }
    }

    /// Model-gated smoke test. Set LD_MODEL_DIR to a directory containing the
    /// X-ASR release (encoder.int8.onnx, decoder.onnx, joiner.int8.onnx,
    /// tokens.txt) to enable; skipped otherwise.
    #[test]
    fn baseline_replay_produces_text() {
        let Ok(model_dir) = std::env::var("LD_MODEL_DIR") else {
            return;
        };
        let engine = XasrEngine::new(&EngineConfig {
            model_dir: PathBuf::from(&model_dir),
            threads: 2,
            hotwords_score: 1.5,
            bpe_vocab: None,
        })
        .expect("engine loads");
        let wav_path = Path::new(&model_dir).join("test_wavs").join("0.wav");
        if !wav_path.is_file() {
            return;
        }
        let audio = ld_core::load_wav(&wav_path).expect("valid wav");
        let mut session = engine.open(&[]);
        let outcome =
            ld_core::replay::replay_session_default(&mut session, &audio.samples, &mut |_event| {})
                .expect("replay");
        assert!(
            !outcome.final_text.is_empty(),
            "expected non-empty transcript"
        );
    }

    #[test]
    #[ignore = "requires LD_MODEL_DIR and reference WAVs"]
    fn changed_only_matches_full_read_on_every_packet() {
        let dir = PathBuf::from(std::env::var("LD_MODEL_DIR").unwrap());
        let engine = XasrEngine::new(&EngineConfig {
            model_dir: dir.clone(),
            threads: ld_core::DEFAULT_THREADS,
            hotwords_score: ld_core::DEFAULT_HOTWORD_SCORE,
            bpe_vocab: None,
        })
        .unwrap();
        let mut endpoints = 0;
        let mut skipped = 0;
        for i in 0..4 {
            let wav = ld_core::load_wav(&dir.join(format!("test_wavs/{i}.wav"))).unwrap();
            let mut full = engine.open(&[]);
            let mut delta = engine.open(&[]);
            let mut last = String::new();
            for block in wav.samples.chunks(ld_core::CHUNK_BYTES / 2) {
                let want = full.feed(block).unwrap();
                let next = delta.feed_changed(block).unwrap();
                if let Some(update) = next {
                    assert!(update.endpoint == want.endpoint);
                    endpoints += usize::from(update.endpoint.is_some());
                    last = update.preview;
                } else {
                    assert!(want.endpoint.is_none());
                    skipped += 1;
                }
                assert!(last == want.preview);
            }
            assert!(full.finish().unwrap() == delta.finish().unwrap());
        }
        assert!(endpoints > 0 && skipped > 0);
    }

    /// Paired replay on the model's reference clips. Hold BPE, beam,
    /// recognizer, chunking and samples fixed. These targets are not a
    /// held-out accuracy benchmark. Never print the transcript.
    #[test]
    #[ignore = "requires the X-ASR model with the three documented sample WAVs"]
    fn compare_hotwords_on_fixed_samples() {
        let dir = PathBuf::from(std::env::var("LD_MODEL_DIR").unwrap());
        let vocab =
            ld_core::bpe_vocab::generate(&fs::read(dir.join("bpe.model")).unwrap()).unwrap();
        let path = std::env::temp_dir().join(format!("ld-paired-{}.vocab", std::process::id()));
        fs::write(&path, vocab).unwrap();
        let engine = XasrEngine::new(&EngineConfig {
            model_dir: dir.clone(),
            threads: ld_core::DEFAULT_THREADS,
            hotwords_score: ld_core::DEFAULT_HOTWORD_SCORE,
            bpe_vocab: Some(path.clone()),
        })
        .unwrap();
        fs::remove_file(path).unwrap();
        let targets = [
            vec!["Monday", "礼拜二"],
            vec!["always"],
            vec!["不认识", "frequently"],
        ];
        let words: Vec<String> = targets.iter().flatten().map(|s| s.to_string()).collect();
        for (index, terms) in targets.iter().enumerate() {
            let audio =
                ld_core::load_wav(&dir.join("test_wavs").join(format!("{index}.wav"))).unwrap();
            let mut baseline = None;
            for enabled in [false, true, true, false] {
                let stream = engine.open(if enabled { &words } else { &[] });
                let start = std::time::Instant::now();
                let result =
                    ld_core::replay::replay_session_default(stream, &audio.samples, &mut |_| {})
                        .unwrap();
                assert_eq!(result.hotword_count, if enabled { words.len() } else { 0 });
                assert!(!result.final_text.trim().is_empty());
                let text = result.final_text.to_lowercase();
                let hits = terms
                    .iter()
                    .filter(|term| text.contains(&term.to_lowercase()))
                    .count();
                let first = baseline.get_or_insert_with(|| text.clone());
                eprintln!("paired clip={index} enabled={enabled} prepared={} hits={hits}/{} same_as_first={} decode_ms={}",
                    result.hotword_count,terms.len(), *first==text,start.elapsed().as_millis());
            }
        }
    }

    /// Model-gated hotword smoke test: generates bpe.vocab from bpe.model,
    /// builds the modified-beam-search recognizer, and replays one clip.
    /// Requires LD_MODEL_DIR with bpe.model and test_wavs.
    #[test]
    fn hotword_engine_builds_and_replays() {
        let Ok(model_dir) = std::env::var("LD_MODEL_DIR") else {
            return;
        };
        let model_dir = PathBuf::from(&model_dir);
        let bpe_model = model_dir.join("bpe.model");
        if !bpe_model.is_file() {
            return;
        }
        let vocab = ld_core::bpe_vocab::generate(&fs::read(&bpe_model).expect("read bpe.model"))
            .expect("generate vocab");
        let vocab_path =
            std::env::temp_dir().join(format!("ld-asr-sherpa-test-{}.vocab", std::process::id()));
        fs::write(&vocab_path, &vocab).expect("write vocab");

        let engine = XasrEngine::new(&EngineConfig {
            model_dir: model_dir.clone(),
            threads: 2,
            hotwords_score: 1.5,
            bpe_vocab: Some(vocab_path.clone()),
        })
        .expect("hotword engine loads");
        fs::remove_file(&vocab_path).ok();

        let wav_path = model_dir.join("test_wavs").join("0.wav");
        if !wav_path.is_file() {
            return;
        }
        let audio = ld_core::load_wav(&wav_path).expect("valid wav");
        let hotwords: Vec<String> = ["Monday", "OpenCode", "Redis"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let session = engine.open(&hotwords);
        assert_eq!(session.hotword_count(), 3);
        let outcome = ld_core::replay::replay_session_default(session, &audio.samples, &mut |_| {})
            .expect("replay");
        assert!(
            !outcome.final_text.is_empty(),
            "expected non-empty transcript"
        );
        assert_eq!(outcome.hotword_count, 3);
    }

    /// Model-gated check against the CJK hotword validation in sherpa_cpu.py.
    #[test]
    fn cjk_hotwords_match_python_valid_term_count() {
        let Ok(model_dir) = std::env::var("LD_MODEL_DIR") else {
            return;
        };
        let model_dir = PathBuf::from(&model_dir);
        let bpe_model = model_dir.join("bpe.model");
        if !bpe_model.is_file() {
            return;
        }
        let vocab = ld_core::bpe_vocab::generate(&fs::read(&bpe_model).expect("read bpe.model"))
            .expect("generate vocab");
        let vocab_path = std::env::temp_dir().join(format!(
            "ld-asr-sherpa-cjk-test-{}.vocab",
            std::process::id()
        ));
        fs::write(&vocab_path, &vocab).expect("write vocab");
        let engine = XasrEngine::new(&EngineConfig {
            model_dir,
            threads: 2,
            hotwords_score: 1.5,
            bpe_vocab: Some(vocab_path.clone()),
        })
        .expect("hotword engine loads");
        fs::remove_file(&vocab_path).ok();

        let hotwords: Vec<String> = ["豆包", "赵松源", "蒸馏"]
            .iter()
            .map(|term| term.to_string())
            .collect();
        assert_eq!(engine.open(&hotwords).hotword_count(), 2);
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires LD_MODEL_DIR and LD_VAD_MODEL"]
fn natural_pause_replay_preserves_input_and_tail() {
    let dir = PathBuf::from(std::env::var_os("LD_MODEL_DIR").unwrap());
    let vad = PathBuf::from(std::env::var_os("LD_VAD_MODEL").unwrap());
    let bpe = ld_core::bpe_vocab::generate(&std::fs::read(dir.join("bpe.model")).unwrap()).unwrap();
    let path = std::env::temp_dir().join(format!("ld-pauses-{}.vocab", std::process::id()));
    std::fs::write(&path, bpe).unwrap();
    let engine = XasrEngine::new(&EngineConfig {
        model_dir: dir.clone(),
        threads: ld_core::DEFAULT_THREADS,
        hotwords_score: ld_core::DEFAULT_HOTWORD_SCORE,
        bpe_vocab: Some(path.clone()),
    })
    .unwrap();
    std::fs::remove_file(path).unwrap();
    let mut pcm = Vec::new();
    for i in [1, 2, 0, 3, 1] {
        if !pcm.is_empty() {
            pcm.extend(std::iter::repeat_n(0, 32000));
        }
        pcm.extend(
            ld_core::load_wav(&dir.join(format!("test_wavs/{i}.wav")))
                .unwrap()
                .samples,
        );
    }
    let mut reference: Option<String> = None;
    for long in [false, true] {
        let mut stream = engine.open(&[]).with_desktop_tail();
        if long {
            stream = stream.with_natural_pauses(speech::Speech::load(&vad).unwrap());
        }
        let mut times = vec![];
        let start = std::time::Instant::now();
        for block in pcm.chunks(ld_core::CHUNK_BYTES / 2) {
            if let Some(evt) = stream.feed_changed(block).unwrap().and_then(|u| u.endpoint) {
                times.push(evt.audio_time_s);
            }
        }
        assert_eq!(stream.fed_samples, pcm.len());
        let stop = std::time::Instant::now();
        let result = stream.finish().unwrap();
        let finish_ms = stop.elapsed().as_millis();
        let normalized: String = result.chars().filter(|c| c.is_alphanumeric()).collect();
        println!("long={long} samples={} endpoints={times:?} chars={} elapsed_ms={} finish_ms={finish_ms} same_as_stock={}",pcm.len(),normalized.chars().count(),start.elapsed().as_millis(),reference.as_ref().is_none_or(|x|x==&normalized));
        assert!(!times.is_empty() && !normalized.is_empty());
        if let Some(baseline) = reference {
            assert!(times[0] >= 8.);
            assert!(normalized
                .chars()
                .rev()
                .take(6)
                .eq(baseline.chars().rev().take(6)));
        }
        reference = Some(normalized);
    }
}
