//! Fixed replay harness mirroring `provider.py::_transcribe_with_session`.
//!
//! Feeds PCM in fixed 1280-byte (40 ms) blocks, records partial events and
//! endpoint resets, measures wall-clock decode time, and reports the raw
//! final text. No post-processing: P1 compares raw ASR output.

use std::time::Instant;

use serde::Serialize;

use crate::session::{AsrError, Dictation, RecognizerStream};
use crate::{CHUNK_BYTES, SAMPLE_RATE};

/// Machine-readable replay event stream.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ReplayEvent {
    /// A partial preview changed. `audio_time_s` is the audio position after
    /// the block was fed, mirroring the Python first-partial bookkeeping.
    Partial {
        chunk_index: usize,
        audio_time_s: f64,
        text: String,
    },
    /// The backend hit an endpoint and committed a segment.
    Endpoint { audio_time_s: f64, text: String },
}

/// Aggregate outcome of one replayed session.
#[derive(Debug, Clone, Serialize)]
pub struct ReplayOutcome {
    /// Raw final transcript, untouched by any formatter.
    pub final_text: String,
    /// Audio duration in seconds.
    pub audio_seconds: f64,
    /// Wall-clock seconds for the feed loop + finish, mirroring
    /// `decode_seconds` in the Python harness.
    pub decode_seconds: f64,
    /// Audio position of the first non-empty partial, or null. Mirrors
    /// `first_partial_audio_seconds` (clamped to the audio duration).
    pub first_partial_audio_seconds: Option<f64>,
    /// Number of partial events emitted.
    pub partial_count: usize,
    /// Number of endpoint resets observed.
    pub endpoint_count: usize,
    /// Hotwords attached to the session.
    pub hotword_count: usize,
}

/// Replay one session over `pcm` with the fixed Python chunking.
///
/// `on_event` receives partial/endpoint events in order. Timing starts right
/// before the first feed and stops after `finish`, exactly like the Python
/// `_transcribe_with_session`.
pub fn replay_session<S: RecognizerStream>(
    stream: S,
    pcm: &[i16],
    chunk_bytes: usize,
    on_event: &mut impl FnMut(ReplayEvent),
) -> Result<ReplayOutcome, AsrError> {
    // `chunks(0)` panics and an odd size would silently drop the trailing
    // byte of each block; reject both up front instead.
    if chunk_bytes == 0 || chunk_bytes % 2 != 0 {
        return Err(AsrError::InvalidChunkSize(chunk_bytes));
    }
    let chunk_samples = chunk_bytes / 2;
    let duration = pcm.len() as f64 / SAMPLE_RATE as f64;
    let mut dictation = Dictation::new(stream);
    let started = Instant::now();
    let mut first_partial_audio_s: Option<f64> = None;
    let mut partial_count = 0usize;
    let mut endpoint_count = 0usize;

    for (index, block) in pcm.chunks(chunk_samples).enumerate() {
        if let Some(update) = dictation.feed(block)? {
            // Audio position after feeding this block, clamped to the total
            // duration so a trailing block shorter than one chunk cannot
            // report a timestamp past the end of the audio (matching the
            // Python first-partial bookkeeping).
            let audio_time =
                ((((index + 1) * chunk_samples) as f64) / SAMPLE_RATE as f64).min(duration);
            if !update.text.is_empty() && first_partial_audio_s.is_none() {
                first_partial_audio_s = Some(audio_time);
            }
            partial_count += 1;
            on_event(ReplayEvent::Partial {
                chunk_index: index,
                audio_time_s: audio_time,
                text: update.text,
            });
        }
        if let Some(endpoint) = dictation.drain_endpoint() {
            endpoint_count += 1;
            on_event(ReplayEvent::Endpoint {
                audio_time_s: endpoint.audio_time_s,
                text: endpoint.text,
            });
        }
    }

    let final_ = dictation.finish()?;
    let decode_seconds = started.elapsed().as_secs_f64();
    Ok(ReplayOutcome {
        final_text: final_.text,
        audio_seconds: duration,
        decode_seconds,
        first_partial_audio_seconds: first_partial_audio_s,
        partial_count,
        endpoint_count,
        hotword_count: dictation.hotword_count(),
    })
}

/// Convenience wrapper using the fixed [`crate::CHUNK_BYTES`] block size.
pub fn replay_session_default<S: RecognizerStream>(
    stream: S,
    pcm: &[i16],
    on_event: &mut impl FnMut(ReplayEvent),
) -> Result<ReplayOutcome, AsrError> {
    replay_session(stream, pcm, CHUNK_BYTES, on_event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{EndpointEvent, StreamUpdate};
    use std::collections::VecDeque;

    struct ScriptedStream {
        responses: VecDeque<StreamUpdate>,
        final_text: String,
    }

    impl RecognizerStream for ScriptedStream {
        fn feed(&mut self, _pcm: &[i16]) -> Result<StreamUpdate, AsrError> {
            Ok(self.responses.pop_front().unwrap_or_default())
        }
        fn finish(&mut self) -> Result<String, AsrError> {
            Ok(self.final_text.clone())
        }
        fn hotword_count(&self) -> usize {
            2
        }
    }

    #[test]
    fn records_partials_endpoints_and_outcome() {
        // 3 blocks of 640 samples = 1920 samples = 0.12 s of audio.
        let stream = ScriptedStream {
            responses: vec![
                StreamUpdate::default(),
                StreamUpdate {
                    preview: "今天".into(),
                    endpoint: None,
                },
                StreamUpdate {
                    preview: "今天天气".into(),
                    endpoint: Some(EndpointEvent {
                        text: "今天天气".into(),
                        audio_time_s: 0.12,
                    }),
                },
            ]
            .into(),
            final_text: "今天天气好".into(),
        };
        let pcm = vec![0i16; 1920];
        let mut events = Vec::new();
        let outcome =
            replay_session_default(stream, &pcm, &mut |event| events.push(event)).unwrap();
        assert_eq!(outcome.partial_count, 2);
        assert_eq!(outcome.endpoint_count, 1);
        assert_eq!(outcome.final_text, "今天天气好");
        assert_eq!(outcome.hotword_count, 2);
        assert!((outcome.audio_seconds - 0.12).abs() < 1e-9);
        assert!(outcome.first_partial_audio_seconds.is_some());
        assert_eq!(events.len(), 3);
    }

    #[test]
    fn no_partials_yields_null_first_partial() {
        let stream = ScriptedStream {
            responses: VecDeque::new(),
            final_text: "完".into(),
        };
        let pcm = vec![0i16; 640];
        let outcome = replay_session_default(stream, &pcm, &mut |_| {}).unwrap();
        assert_eq!(outcome.partial_count, 0);
        assert!(outcome.first_partial_audio_seconds.is_none());
        assert_eq!(outcome.final_text, "完");
    }

    #[test]
    fn trailing_partial_timestamp_is_clamped_to_duration() {
        // 300 samples = 18.75 ms: one short trailing block under the
        // 40 ms chunk size. Its event timestamp must not exceed the audio.
        let stream = ScriptedStream {
            responses: vec![StreamUpdate {
                preview: "早".into(),
                endpoint: None,
            }]
            .into(),
            final_text: "早".into(),
        };
        let pcm = vec![0i16; 300];
        let duration = 300.0 / 16000.0;
        let mut events = Vec::new();
        let outcome =
            replay_session_default(stream, &pcm, &mut |event| events.push(event)).unwrap();
        assert!((outcome.audio_seconds - duration).abs() < 1e-12);
        match &events[0] {
            ReplayEvent::Partial { audio_time_s, .. } => {
                assert!(
                    (*audio_time_s - duration).abs() < 1e-12,
                    "partial timestamp {audio_time_s} must clamp to duration {duration}"
                );
            }
            other => panic!("expected partial, got {other:?}"),
        }
        assert!((outcome.first_partial_audio_seconds.unwrap() - duration).abs() < 1e-12);
    }

    #[test]
    fn invalid_chunk_sizes_error_instead_of_panicking() {
        let empty = || ScriptedStream {
            responses: VecDeque::new(),
            final_text: String::new(),
        };
        let pcm = vec![0i16; 10];
        assert!(matches!(
            replay_session(empty(), &pcm, 0, &mut |_| {}),
            Err(AsrError::InvalidChunkSize(0))
        ));
        assert!(matches!(
            replay_session(empty(), &pcm, 3, &mut |_| {}),
            Err(AsrError::InvalidChunkSize(3))
        ));
    }

    #[test]
    fn two_byte_chunks_feed_one_sample_per_block() {
        #[derive(Default)]
        struct CountingStream {
            fed_samples: Vec<usize>,
        }

        impl RecognizerStream for CountingStream {
            fn feed(&mut self, pcm: &[i16]) -> Result<StreamUpdate, AsrError> {
                self.fed_samples.push(pcm.len());
                Ok(StreamUpdate::default())
            }

            fn finish(&mut self) -> Result<String, AsrError> {
                Ok(String::new())
            }
        }

        let mut stream = CountingStream::default();
        let pcm = vec![0i16; 2];
        replay_session(&mut stream, &pcm, 2, &mut |_| {}).unwrap();
        assert_eq!(stream.fed_samples, vec![1, 1]);
    }
}
