//! A read-only Windows window property. Never carry text, paths, handles to
//! dereference, credentials, or a command channel in the property value.
use crate::{hotkey_binding::DictationBinding, voice_settings::DictationMode};
use std::path::Path;

pub const WINDOW_CLASS: &str = "LocalDictationP2Window";

/// Namespace by local settings identity, not by the executable build. This
/// is a routing hint for a display, not authentication or access control.
pub fn property_key(path: &Path) -> Vec<u16> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    std::path::absolute(path)
        .unwrap_or_else(|_| path.to_owned())
        .hash(&mut h);
    format!("LocalDictation.ReadOnly.v1.{:016x}", h.finish())
        .encode_utf16()
        .chain(Some(0))
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Loading,
    Ready,
    Recording,
    Finishing,
    Unavailable,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Loading => "模型加载中",
            Self::Ready => "听写就绪",
            Self::Recording => "录音中",
            Self::Finishing => "正在定稿",
            Self::Unavailable => "听写暂不可用",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Status {
    pub phase: Phase,
    pub binding: DictationBinding,
    pub mode: DictationMode,
    /// None when off, retrying a failed bind, or the listener has stopped.
    pub listening: Option<u16>,
}

impl Status {
    pub fn pack(self) -> usize {
        let key = match self.binding {
            DictationBinding::FunctionKey(n @ 1..=12) => n,
            DictationBinding::FunctionKey(_) => return 0,
            DictationBinding::Mouse4 => 13,
            DictationBinding::Mouse5 => 14,
            DictationBinding::RightCtrl => 15,
        };
        0x4c00_0000
            | ((self.phase as usize) << 21)
            | ((self.mode == DictationMode::Toggle) as usize) << 20
            | ((key as usize) << 16)
            | usize::from(self.listening.unwrap_or(0))
    }
    pub fn unpack(bits: usize) -> Option<Self> {
        if bits >> 24 != 0x4c {
            return None;
        }
        let phase = match (bits >> 21) & 7 {
            0 => Phase::Loading,
            1 => Phase::Ready,
            2 => Phase::Recording,
            3 => Phase::Finishing,
            4 => Phase::Unavailable,
            _ => return None,
        };
        let binding = match ((bits >> 16) & 15) as u8 {
            n @ 1..=12 => DictationBinding::FunctionKey(n),
            13 => DictationBinding::Mouse4,
            14 => DictationBinding::Mouse5,
            15 => DictationBinding::RightCtrl,
            _ => return None,
        };
        let mode = if bits & (1 << 20) == 0 {
            DictationMode::Hold
        } else {
            DictationMode::Toggle
        };
        let listening = (bits as u16 != 0).then_some(bits as u16);
        Some(Self {
            phase,
            binding,
            mode,
            listening,
        })
    }
    pub fn summary(self) -> String {
        let mode = if self.mode == DictationMode::Hold {
            "按住"
        } else {
            "按次"
        };
        format!(
            "{} · {mode} {}",
            self.phase.label(),
            self.binding.canonical()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn status_roundtrip_rejects_unknown_versions_and_wrong_profile() {
        assert_ne!(
            property_key(Path::new("a/settings.toml")),
            property_key(Path::new("b/settings.toml"))
        );
        for phase in [
            Phase::Loading,
            Phase::Ready,
            Phase::Recording,
            Phase::Finishing,
            Phase::Unavailable,
        ] {
            for mode in [DictationMode::Hold, DictationMode::Toggle] {
                for binding in [
                    DictationBinding::Mouse4,
                    DictationBinding::Mouse5,
                    DictationBinding::FunctionKey(12),
                    DictationBinding::RightCtrl,
                ] {
                    for listening in [None, Some(65535)] {
                        let s = Status {
                            phase,
                            mode,
                            binding,
                            listening,
                        };
                        assert_eq!(Status::unpack(s.pack()), Some(s));
                    }
                }
            }
        }
        for bits in [0, usize::MAX, 0x4c00_0000, 0x4ce1_0001, 0x4f01_1111] {
            assert_eq!(Status::unpack(bits), None);
        }
    }
}
