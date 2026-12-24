//! Streaming session boundary, mirroring `local_dictation/core.py::Dictation`
//! and the recognizer-stream contract of `local_dictation/sherpa_cpu.py`.
//!
//! One session owns one recognizer stream. `feed` accepts 16 kHz mono PCM16
//! and yields a cumulative preview only when it changes; `finish` flushes and
//! produces the final transcript.

use std::fmt;

/// One recognition update coming out of the backend.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamUpdate {
    /// Cumulative preview text after consuming the fed audio.
    pub preview: String,
    /// Set when the backend detected an endpoint and reset the stream, so
    /// callers can record the segment boundary. `text` is the segment that
    /// was committed before the reset.
    pub endpoint: Option<EndpointEvent>,
}

/// An endpoint-triggered segment commit (backend detail surfaced for logging).
#[derive(Debug, Clone, PartialEq)]
pub struct EndpointEvent {
    /// Text committed as a segment before the stream reset.
    pub text: String,
    /// Audio time (seconds) at which the endpoint fired, per the backend.
    pub audio_time_s: f64,
}

/// Backend contract implemented by the sherpa-onnx adapter (and test doubles).
pub trait RecognizerStream {
    /// Accept one block of 16 kHz mono PCM16 samples and return the update.
    fn feed(&mut self, pcm: &[i16]) -> Result<StreamUpdate, AsrError>;

    /// Return None when an unchanged hypothesis can be recognized before
    /// constructing the cumulative preview. Endpoints must still be emitted.
    fn feed_changed(&mut self, pcm: &[i16]) -> Result<Option<StreamUpdate>, AsrError> {
        self.feed(pcm).map(Some)
    }

    /// Flush trailing context (including final silence) and return the
    /// complete cumulative transcript.
    fn finish(&mut self) -> Result<String, AsrError>;

    /// Number of hotwords attached to this session, if any.
    fn hotword_count(&self) -> usize {
        0
    }
}

#[derive(Debug)]
pub enum AsrError {
    Backend(String),
    /// `chunk_bytes` was zero or not a whole number of PCM16 samples.
    InvalidChunkSize(usize),
}

// Allow passing `&mut S` wherever `S: RecognizerStream` is expected.
impl<S: RecognizerStream + ?Sized> RecognizerStream for &mut S {
    fn feed(&mut self, pcm: &[i16]) -> Result<StreamUpdate, AsrError> {
        (**self).feed(pcm)
    }

    fn feed_changed(&mut self, pcm: &[i16]) -> Result<Option<StreamUpdate>, AsrError> {
        (**self).feed_changed(pcm)
    }

    fn finish(&mut self) -> Result<String, AsrError> {
        (**self).finish()
    }

    fn hotword_count(&self) -> usize {
        (**self).hotword_count()
    }
}

impl fmt::Display for AsrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AsrError::Backend(message) => write!(f, "ASR backend error: {message}"),
            AsrError::InvalidChunkSize(size) => write!(
                f,
                "chunk_bytes must be a positive even number (whole PCM16 samples), got {size}"
            ),
        }
    }
}

impl std::error::Error for AsrError {}

/// A final or partial transcript, mirroring `core.py::Transcript`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Transcript {
    pub text: String,
    #[serde(rename = "final")]
    pub is_final: bool,
}

/// Single-owner streaming session with the Python partial-dedup semantics:
/// an update is emitted only when the preview text actually changed.
pub struct Dictation<S: RecognizerStream> {
    stream: S,
    preview: String,
    closed: bool,
    pending_endpoint: Option<EndpointEvent>,
}

impl<S: RecognizerStream> Dictation<S> {
    pub fn new(stream: S) -> Self {
        Self {
            stream,
            preview: String::new(),
            closed: false,
            pending_endpoint: None,
        }
    }

    /// Feed one block; returns `Ok(None)` when nothing changed, mirroring
    /// `Dictation.feed` in core.py.
    pub fn feed(&mut self, pcm: &[i16]) -> Result<Option<Transcript>, AsrError> {
        self.ensure_open()?;
        if pcm.is_empty() {
            return Ok(None);
        }
        let Some(update) = self.stream.feed_changed(pcm)? else {
            self.pending_endpoint = None;
            return Ok(None);
        };
        self.pending_endpoint = update.endpoint;
        let trimmed = update.preview.trim();
        if trimmed == self.preview {
            return Ok(None);
        }
        let text = if trimmed.len() == update.preview.len() {
            update.preview
        } else {
            trimmed.to_owned()
        };
        self.preview.clone_from(&text);
        Ok(Some(Transcript {
            text,
            is_final: false,
        }))
    }

    /// Borrow the current hypothesis without changing the final fallback.
    pub fn preview_text(&self) -> &str {
        &self.preview
    }

    /// Drain the endpoint event reported by the backend during the most
    /// recent `feed` call. Purely for logging; it never affects transcript
    /// semantics.
    pub fn drain_endpoint(&mut self) -> Option<EndpointEvent> {
        self.pending_endpoint.take()
    }

    /// Flush and return the final transcript; falls back to the last preview
    /// when the backend produces nothing, mirroring `Dictation.finish`.
    pub fn finish(&mut self) -> Result<Transcript, AsrError> {
        self.ensure_open()?;
        self.closed = true;
        let text = self.stream.finish()?.trim().to_string();
        Ok(Transcript {
            text: if text.is_empty() {
                std::mem::take(&mut self.preview)
            } else {
                text
            },
            is_final: true,
        })
    }

    fn ensure_open(&self) -> Result<(), AsrError> {
        if self.closed {
            Err(AsrError::Backend(
                "This dictation session is already finished.".into(),
            ))
        } else {
            Ok(())
        }
    }

    pub fn hotword_count(&self) -> usize {
        self.stream.hotword_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct FakeStream {
        responses: VecDeque<StreamUpdate>,
        final_text: String,
    }

    impl RecognizerStream for FakeStream {
        fn feed(&mut self, _pcm: &[i16]) -> Result<StreamUpdate, AsrError> {
            Ok(self.responses.pop_front().unwrap_or_default())
        }
        fn finish(&mut self) -> Result<String, AsrError> {
            Ok(self.final_text.clone())
        }
    }

    fn fake(responses: Vec<StreamUpdate>, final_text: &str) -> Dictation<FakeStream> {
        Dictation::new(FakeStream {
            responses: responses.into(),
            final_text: final_text.to_string(),
        })
    }

    #[test]
    fn emits_only_on_change() {
        let mut d = fake(
            vec![
                StreamUpdate {
                    preview: "你好".into(),
                    endpoint: None,
                },
                StreamUpdate {
                    preview: "你好".into(),
                    endpoint: None,
                },
                StreamUpdate {
                    preview: "你好世界".into(),
                    endpoint: None,
                },
            ],
            "你好世界",
        );
        let block = vec![0i16; 640];
        assert!(d.feed(&block).unwrap().is_some());
        assert!(d.feed(&block).unwrap().is_none());
        assert!(d.feed(&block).unwrap().is_some());
        let final_ = d.finish().unwrap();
        assert!(final_.is_final);
        assert_eq!(final_.text, "你好世界");
    }

    #[test]
    fn empty_block_is_ignored() {
        let mut d = fake(vec![], "");
        assert!(d.feed(&[]).unwrap().is_none());
    }

    #[test]
    fn finish_falls_back_to_preview() {
        let mut d = fake(
            vec![StreamUpdate {
                preview: "残留".into(),
                endpoint: None,
            }],
            "   ",
        );
        d.feed(&vec![0i16; 8]).unwrap();
        let final_ = d.finish().unwrap();
        assert_eq!(final_.text, "残留");
    }

    #[test]
    fn finish_after_close_errors() {
        let mut d = fake(vec![], "x");
        d.finish().unwrap();
        assert!(d.finish().is_err());
    }
}
