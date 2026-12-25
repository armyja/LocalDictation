//! WAV loading with strict input-format validation.
//!
//! The Python pipeline records and replays 16 kHz mono PCM16LE only
//! (`local_dictation/core.py::SAMPLE_RATE`, requirements chunking). This
//! module refuses anything else instead of silently resampling, so replay
//! comparisons stay apples-to-apples.

use std::fmt;
use std::fs;
use std::path::Path;

use crate::SAMPLE_RATE;

#[derive(Debug)]
pub enum AudioError {
    Io {
        path: String,
        source: std::io::Error,
    },
    /// File is not a RIFF/WAVE container.
    NotWave,
    /// `fmt ` chunk missing or malformed.
    MissingFormatChunk,
    /// Compressed format other than WAVE_FORMAT_PCM (1).
    NotPcm(u16),
    /// Channel count differs from 1.
    Channels(u16),
    /// Sample rate differs from 16 kHz.
    SampleRate(u32),
    /// Bits per sample differs from 16.
    BitsPerSample(u16),
    /// `data` chunk missing.
    MissingDataChunk,
    /// Odd byte count: PCM16LE requires whole samples.
    TrailingByte,
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AudioError::Io { path, source } => write!(f, "cannot read {path}: {source}"),
            AudioError::NotWave => write!(f, "not a RIFF/WAVE file"),
            AudioError::MissingFormatChunk => write!(f, "WAVE file has no fmt chunk"),
            AudioError::NotPcm(tag) => {
                write!(f, "compressed WAV format tag {tag}, expected PCM (1)")
            }
            AudioError::Channels(n) => write!(f, "expected mono WAV, got {n} channel(s)"),
            AudioError::SampleRate(hz) => write!(f, "expected {} Hz WAV, got {hz} Hz", SAMPLE_RATE),
            AudioError::BitsPerSample(n) => write!(f, "expected 16-bit WAV, got {n}-bit"),
            AudioError::MissingDataChunk => write!(f, "WAVE file has no data chunk"),
            AudioError::TrailingByte => {
                write!(f, "PCM16LE requires whole samples (odd byte count)")
            }
        }
    }
}

impl std::error::Error for AudioError {}

/// Decoded audio: interleaved-free mono samples at [`crate::SAMPLE_RATE`].
#[derive(Debug, Clone)]
pub struct WavAudio {
    /// Signed PCM16LE samples, already normalized to the 16 kHz mono layout.
    pub samples: Vec<i16>,
    /// Duration in seconds derived from the sample count.
    pub duration_s: f64,
}

/// Load a WAV file and validate 16 kHz / mono / PCM16 / little-endian.
pub fn load_wav(path: &Path) -> Result<WavAudio, AudioError> {
    let bytes = fs::read(path).map_err(|source| AudioError::Io {
        path: path.display().to_string(),
        source,
    })?;
    decode_wav(&bytes)
}

/// Decode an in-memory RIFF/WAVE buffer. Exposed for unit tests and for
/// callers that already hold the bytes.
pub fn decode_wav(bytes: &[u8]) -> Result<WavAudio, AudioError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(AudioError::NotWave);
    }
    let mut pos = 12usize;
    let mut format_seen = false;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits = 0u16;
    let mut pcm_tag = 0u16;
    let mut data: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = read_u32_le(bytes, pos + 4) as usize;
        let body_start = pos + 8;
        let body_end = body_start.checked_add(size).ok_or(AudioError::NotWave)?;
        if body_end > bytes.len() {
            // Truncated chunk: treat as end of container.
            break;
        }
        match id {
            b"fmt " => {
                if size < 16 {
                    return Err(AudioError::MissingFormatChunk);
                }
                pcm_tag = read_u16_le(bytes, body_start);
                channels = read_u16_le(bytes, body_start + 2);
                sample_rate = read_u32_le(bytes, body_start + 4);
                bits = read_u16_le(bytes, body_start + 14);
                format_seen = true;
            }
            b"data" => {
                data = Some(&bytes[body_start..body_end]);
            }
            _ => {}
        }
        pos = body_end + (size & 1); // chunks are word-aligned
    }

    if !format_seen {
        return Err(AudioError::MissingFormatChunk);
    }
    if pcm_tag != 1 {
        return Err(AudioError::NotPcm(pcm_tag));
    }
    if channels != 1 {
        return Err(AudioError::Channels(channels));
    }
    if sample_rate != SAMPLE_RATE as u32 {
        return Err(AudioError::SampleRate(sample_rate));
    }
    if bits != 16 {
        return Err(AudioError::BitsPerSample(bits));
    }
    let data = data.ok_or(AudioError::MissingDataChunk)?;
    if data.len() % 2 != 0 {
        return Err(AudioError::TrailingByte);
    }
    let mut samples = Vec::with_capacity(data.len() / 2);
    for pair in data.chunks_exact(2) {
        samples.push(i16::from_le_bytes([pair[0], pair[1]]));
    }
    let duration_s = samples.len() as f64 / SAMPLE_RATE as f64;
    Ok(WavAudio {
        samples,
        duration_s,
    })
}

fn read_u16_le(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn read_u32_le(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(channels: u16, sample_rate: u32, bits: u16, tag: u16, pcm: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVE");
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&tag.to_le_bytes());
        body.extend_from_slice(&channels.to_le_bytes());
        body.extend_from_slice(&sample_rate.to_le_bytes());
        body.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate (mono 16-bit)
        body.extend_from_slice(&2u16.to_le_bytes()); // block align
        body.extend_from_slice(&bits.to_le_bytes());
        body.extend_from_slice(b"data");
        body.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        body.extend_from_slice(pcm);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn decodes_valid_mono_pcm16() {
        let pcm: Vec<u8> = vec![0xFD, 0xFF, 0x03, 0x00]; // -3, 3
        let audio = decode_wav(&wav(1, 16_000, 16, 1, &pcm)).expect("valid");
        assert_eq!(audio.samples, vec![-3, 3]);
        assert!((audio.duration_s - 2.0 / 16_000.0).abs() < 1e-12);
    }

    #[test]
    fn rejects_wrong_sample_rate() {
        let err = decode_wav(&wav(1, 48_000, 16, 1, &[0; 4])).unwrap_err();
        assert!(matches!(err, AudioError::SampleRate(48_000)));
    }

    #[test]
    fn rejects_stereo() {
        let err = decode_wav(&wav(2, 16_000, 16, 1, &[0; 4])).unwrap_err();
        assert!(matches!(err, AudioError::Channels(2)));
    }

    #[test]
    fn rejects_24bit() {
        let err = decode_wav(&wav(1, 16_000, 24, 1, &[0; 6])).unwrap_err();
        assert!(matches!(err, AudioError::BitsPerSample(24)));
    }

    #[test]
    fn rejects_float_format() {
        let err = decode_wav(&wav(1, 16_000, 32, 3, &[0; 4])).unwrap_err();
        assert!(matches!(err, AudioError::NotPcm(3)));
    }

    #[test]
    fn rejects_odd_pcm_length() {
        let err = decode_wav(&wav(1, 16_000, 16, 1, &[0, 0, 0])).unwrap_err();
        assert!(matches!(err, AudioError::TrailingByte));
    }

    #[test]
    fn rejects_non_wave() {
        assert!(matches!(decode_wav(b"RAAA...."), Err(AudioError::NotWave)));
    }

    #[test]
    fn skips_extra_chunks() {
        let mut bytes = wav(1, 16_000, 16, 1, &[1, 0, 2, 0]);
        // Append a LIST chunk after data; loader must still find data.
        bytes.extend_from_slice(b"LIST");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let audio = decode_wav(&bytes).expect("valid");
        assert_eq!(audio.samples, vec![1, 2]);
    }

    #[test]
    fn truncated_data_chunk_is_rejected() {
        // The data chunk claims 8 bytes but only 2 are present: the loader
        // must reject instead of silently returning short audio (stricter
        // than CPython wave, which would return the truncated frames).
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&36u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&16000u32.to_le_bytes());
        bytes.extend_from_slice(&32000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&8u32.to_le_bytes());
        bytes.extend_from_slice(&[0, 0]);
        let err = decode_wav(&bytes).unwrap_err();
        assert!(matches!(err, AudioError::MissingDataChunk));
    }

    #[test]
    fn riff_size_field_is_ignored_like_python_wave() {
        // CPython's wave module scans chunks by their own sizes and ignores
        // the RIFF container size; match that characterization so fixtures
        // with a stale RIFF size still decode.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&4u32.to_le_bytes()); // absurdly small
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&16000u32.to_le_bytes());
        bytes.extend_from_slice(&32000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 0, 2, 0]);
        let audio = decode_wav(&bytes).expect("valid despite lying RIFF size");
        assert_eq!(audio.samples, vec![1, 2]);
    }

    #[test]
    fn odd_sized_chunk_padding_is_skipped() {
        // RIFF word-aligns odd-sized chunks; a 3-byte LIST must not shift
        // the scan into the data chunk.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend_from_slice(b"fmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&16000u32.to_le_bytes());
        bytes.extend_from_slice(&32000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"LIST");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(b"abc");
        bytes.push(0); // alignment pad
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 0, 2, 0]);
        let audio = decode_wav(&bytes).expect("valid with odd chunk");
        assert_eq!(audio.samples, vec![1, 2]);
    }
}
