//! Debug-only per-session WAV capture of the exact post-resampler samples
//! the product feeds the ASR (gate17).
//!
//! The capture is opt-in through `LD_CAPTURE_WAV` and writes one new file
//! per session: the 16 kHz mono PCM sequence after the Windows resampler and
//! before engine consumption, in original order, with no normalization,
//! denoising or truncation. An existing file is never overwritten. Only the
//! path, sample counts and errors reach the log — never audio bytes or
//! transcripts — and Release builds never enable it.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Opt-in path from `LD_CAPTURE_WAV`; absent, empty or whitespace means off.
pub fn capture_path_from(value: Option<&str>) -> Option<PathBuf> {
    let value = value?.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.into())
    }
}

/// RIFF/WAVE header for one PCM16 mono channel at 16 kHz.
pub fn wav_header(data_bytes: u32) -> Vec<u8> {
    let mut header = Vec::with_capacity(44);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    header.extend_from_slice(b"WAVE");
    header.extend_from_slice(b"fmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes()); // PCM
    header.extend_from_slice(&1u16.to_le_bytes()); // mono
    header.extend_from_slice(&16_000u32.to_le_bytes());
    header.extend_from_slice(&32_000u32.to_le_bytes()); // byte rate
    header.extend_from_slice(&2u16.to_le_bytes()); // block align
    header.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    header.extend_from_slice(b"data");
    header.extend_from_slice(&data_bytes.to_le_bytes());
    header
}

/// Incremental WAV writer for one session; the length prefix is patched by
/// [`WavCapture::finish`] when the session ends.
#[derive(Debug)]
pub struct WavCapture {
    file: File,
    samples: u64,
}

impl WavCapture {
    /// Create a new capture file; an existing file is refused, never replaced.
    pub fn create(path: &Path) -> Result<Self, String> {
        // Capture paths are caller-selected; never delete unrelated recordings.
        // Stop adding files once the debug directory reaches its budget.
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let count = std::fs::read_dir(dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .filter(|e| {
                e.path()
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("wav"))
            })
            .take(64)
            .count();
        if count >= 64 {
            return Err("调试目录已有 64 个 WAV 文件，请先归档或更换目录".into());
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|error| error.to_string())?;
        // Placeholder header first so sample bytes never overlap the header;
        // `finish` patches the data length in place.
        file.write_all(&wav_header(0))
            .map_err(|error| error.to_string())?;
        Ok(Self { file, samples: 0 })
    }

    /// Append samples in original order; nothing is rescaled or filtered.
    pub fn push_samples(&mut self, samples: &[i16]) -> io::Result<()> {
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        self.file.write_all(&bytes)?;
        self.samples += samples.len() as u64;
        Ok(())
    }

    pub fn samples(&self) -> u64 {
        self.samples
    }

    /// Patch the header with the real data length; returns the sample count.
    pub fn finish(&mut self) -> io::Result<u64> {
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&wav_header(
            u32::try_from(self.samples * 2).unwrap_or(u32::MAX),
        ))?;
        self.file.flush()?;
        Ok(self.samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ld-wav-capture-test-{name}"))
    }

    #[test]
    fn capture_budget_stops_at_64_and_preserves_existing_audio() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&root).unwrap();
        for n in 0..63 {
            std::fs::write(root.join(format!("{n}.WAV")), b"original").unwrap();
        }
        std::fs::write(root.join("unrelated.txt"), b"keep").unwrap();
        drop(WavCapture::create(&root.join("last.wav")).unwrap());
        assert!(WavCapture::create(&root.join("overflow.wav")).is_err());
        assert!(!root.join("overflow.wav").exists());
        assert_eq!(std::fs::read(root.join("0.WAV")).unwrap(), b"original");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn capture_path_from_treats_absent_empty_and_whitespace_as_off() {
        assert_eq!(capture_path_from(None), None);
        assert_eq!(capture_path_from(Some("")), None);
        assert_eq!(capture_path_from(Some("   ")), None);
        assert_eq!(
            capture_path_from(Some("C:\\tmp\\gate17-0.wav")),
            Some(PathBuf::from("C:\\tmp\\gate17-0.wav"))
        );
    }

    #[test]
    fn wav_header_describes_one_pcm16_mono_channel_at_sixteen_khz() {
        let header = wav_header(8);
        assert_eq!(&header[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(header[4..8].try_into().unwrap()), 44);
        assert_eq!(&header[8..12], b"WAVE");
        assert_eq!(&header[12..16], b"fmt ");
        assert_eq!(u32::from_le_bytes(header[16..20].try_into().unwrap()), 16);
        assert_eq!(u16::from_le_bytes(header[20..22].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(header[22..24].try_into().unwrap()), 1);
        assert_eq!(
            u32::from_le_bytes(header[24..28].try_into().unwrap()),
            16_000
        );
        assert_eq!(u16::from_le_bytes(header[34..36].try_into().unwrap()), 16);
        assert_eq!(&header[36..40], b"data");
        assert_eq!(u32::from_le_bytes(header[40..44].try_into().unwrap()), 8);
    }

    #[test]
    fn capture_writes_samples_in_order_and_never_overwrites() {
        let path = temp_path("roundtrip.wav");
        let _ = std::fs::remove_file(&path);
        let mut capture = WavCapture::create(&path).expect("first create");
        capture.push_samples(&[1, -2, 300]).expect("push one");
        capture.push_samples(&[i16::MIN, 0, 7]).expect("push two");
        assert_eq!(capture.samples(), 6);
        assert_eq!(capture.finish().expect("finish"), 6);
        // An existing file is refused, never replaced.
        let error = WavCapture::create(&path).expect_err("existing file refused");
        assert!(error.contains("exist") || error.contains("存在"), "{error}");
        // load_wav validates 16 kHz mono PCM16, so a successful load already
        // proves the header describes that layout.
        let audio = crate::load_wav(&path).expect("capture loads");
        assert!((audio.duration_s - 6.0 / 16_000.0).abs() < 1e-9);
        assert_eq!(audio.samples, vec![1, -2, 300, i16::MIN, 0, 7]);
        std::fs::remove_file(&path).ok();
    }
}
