//! Dictation key binding: the configurable push-to-talk trigger.
//!
//! Product contract taken from the Python mainline:
//! * `settings.py` `DEFAULT_HOTKEY = "MOUSE5"` and the `hotkey` TOML key;
//! * `windows.py` GUI validation set `{MOUSE4, MOUSE5, right ctrl, F1..F12}`
//!   with the message 「支持鼠标侧键 MOUSE4/MOUSE5、F1–F12 和 right ctrl。」;
//! * `win32.py::install_hotkey` button mapping `mouse4/xbutton1 -> 1`,
//!   `mouse5/xbutton2 -> 2` (MOUSE5 is XBUTTON2).
//!
//! Deliberately minimal scope (no combo/modifier manager): exactly the
//! GUI-supported set, parsed case-insensitively, canonicalised for storage.
//! Kept in `ld-core` (pure, no Win32) so the settings window, the Windows
//! binary and the Mac regression tests all share one specification.

/// Default binding, matching Python `DEFAULT_HOTKEY`.
pub const DEFAULT_HOTKEY: &str = "MOUSE5";

/// Validation message shared with the settings UI (Python `windows.py`).
pub const INVALID_HOTKEY_MESSAGE: &str = "支持鼠标侧键 MOUSE4/MOUSE5、F1–F12 和 right ctrl。";

/// One supported dictation key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DictationBinding {
    /// Mouse side button 4 (XBUTTON1).
    Mouse4,
    /// Mouse side button 5 (XBUTTON2) — the default.
    Mouse5,
    /// Right Ctrl (VK_RCONTROL).
    RightCtrl,
    /// F1–F12 (VK_F1–VK_F12).
    FunctionKey(u8),
}

impl Default for DictationBinding {
    fn default() -> Self {
        Self::Mouse5
    }
}

/// Lowest/highest function key accepted, for the parse bounds.
const FUNCTION_KEY_MIN: u8 = 1;
const FUNCTION_KEY_MAX: u8 = 12;

impl DictationBinding {
    /// Parse a user-supplied binding string (settings UI input or TOML value).
    /// Case-insensitive; accepts the `xbutton1`/`xbutton2` runtime aliases the
    /// Python hook installer understands. Anything else yields the shared
    /// validation message.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let key = raw.trim().to_lowercase();
        match key.as_str() {
            "mouse4" | "xbutton1" => Ok(Self::Mouse4),
            "mouse5" | "xbutton2" => Ok(Self::Mouse5),
            "right ctrl" => Ok(Self::RightCtrl),
            _ => parse_function_key(&key).ok_or_else(|| INVALID_HOTKEY_MESSAGE.to_string()),
        }
    }

    /// Canonical storage form (what `save_hotkey_setting` writes and the
    /// settings UI displays).
    pub fn canonical(&self) -> String {
        match self {
            Self::Mouse4 => "MOUSE4".to_string(),
            Self::Mouse5 => "MOUSE5".to_string(),
            Self::RightCtrl => "right ctrl".to_string(),
            Self::FunctionKey(number) => format!("F{number}"),
        }
    }

    /// True when the binding is a mouse side button (WH_MOUSE_LL XBUTTON).
    pub fn is_mouse(&self) -> bool {
        matches!(self, Self::Mouse4 | Self::Mouse5)
    }

    /// XBUTTON index for mouse bindings (`mouseData >> 16` in `win32.py`).
    pub fn xbutton_code(&self) -> Option<u32> {
        match self {
            Self::Mouse4 => Some(1),
            Self::Mouse5 => Some(2),
            _ => None,
        }
    }

    /// Virtual-key code for keyboard bindings (WH_KEYBOARD_LL `vkCode`).
    pub fn vk_code(&self) -> Option<u32> {
        match self {
            Self::RightCtrl => Some(0xA3),
            Self::FunctionKey(number) => Some(0x6F + u32::from(*number)),
            _ => None,
        }
    }
}

/// `f1`..`f12` → [`DictationBinding::FunctionKey`]; anything else `None`.
fn parse_function_key(lowered: &str) -> Option<DictationBinding> {
    let digits = lowered.strip_prefix('f')?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number: u8 = digits.parse().ok()?;
    if !(FUNCTION_KEY_MIN..=FUNCTION_KEY_MAX).contains(&number) {
        return None;
    }
    Some(DictationBinding::FunctionKey(number))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_gui_supported_set_case_insensitively() {
        assert_eq!(
            DictationBinding::parse("MOUSE4").unwrap(),
            DictationBinding::Mouse4
        );
        assert_eq!(
            DictationBinding::parse("mouse5").unwrap(),
            DictationBinding::Mouse5
        );
        assert_eq!(
            DictationBinding::parse("  Mouse5  ").unwrap(),
            DictationBinding::Mouse5
        );
        assert_eq!(
            DictationBinding::parse("RIGHT CTRL").unwrap(),
            DictationBinding::RightCtrl
        );
        assert_eq!(
            DictationBinding::parse("f9").unwrap(),
            DictationBinding::FunctionKey(9)
        );
        assert_eq!(
            DictationBinding::parse("F1").unwrap(),
            DictationBinding::FunctionKey(1)
        );
        assert_eq!(
            DictationBinding::parse("F12").unwrap(),
            DictationBinding::FunctionKey(12)
        );
    }

    #[test]
    fn accepts_the_python_hook_alias_buttons() {
        assert_eq!(
            DictationBinding::parse("xbutton1").unwrap(),
            DictationBinding::Mouse4
        );
        assert_eq!(
            DictationBinding::parse("XBUTTON2").unwrap(),
            DictationBinding::Mouse5
        );
    }

    #[test]
    fn rejects_everything_outside_the_supported_set() {
        for raw in [
            "",
            "   ",
            "MOUSE6",
            "xbutton3",
            "left ctrl",
            "ctrl",
            "F0",
            "F13",
            "F9!",
            "MOUSE 5",
            "f",
            "ff",
            "enter",
            "space",
        ] {
            let error = DictationBinding::parse(raw).unwrap_err();
            assert_eq!(error, INVALID_HOTKEY_MESSAGE, "input {raw:?}");
        }
    }

    #[test]
    fn canonical_form_round_trips_through_parse() {
        for binding in [
            DictationBinding::Mouse4,
            DictationBinding::Mouse5,
            DictationBinding::RightCtrl,
            DictationBinding::FunctionKey(1),
            DictationBinding::FunctionKey(9),
            DictationBinding::FunctionKey(12),
        ] {
            let canonical = binding.canonical();
            assert_eq!(DictationBinding::parse(&canonical).unwrap(), binding);
        }
        assert_eq!(DictationBinding::default(), DictationBinding::Mouse5);
        assert_eq!(DictationBinding::Mouse5.canonical(), DEFAULT_HOTKEY);
    }

    #[test]
    fn hook_codes_match_the_python_mapping() {
        assert_eq!(DictationBinding::Mouse4.xbutton_code(), Some(1));
        assert_eq!(DictationBinding::Mouse5.xbutton_code(), Some(2));
        assert_eq!(DictationBinding::RightCtrl.xbutton_code(), None);
        assert_eq!(DictationBinding::FunctionKey(9).xbutton_code(), None);
        assert_eq!(DictationBinding::Mouse5.vk_code(), None);
        assert_eq!(DictationBinding::RightCtrl.vk_code(), Some(0xA3));
        assert_eq!(DictationBinding::FunctionKey(1).vk_code(), Some(0x70));
        assert_eq!(DictationBinding::FunctionKey(12).vk_code(), Some(0x7B));
        assert!(DictationBinding::Mouse5.is_mouse());
        assert!(!DictationBinding::RightCtrl.is_mouse());
        assert!(!DictationBinding::FunctionKey(9).is_mouse());
    }
}
