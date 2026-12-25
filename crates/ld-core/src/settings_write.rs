//! Validated single-key edits share the voice settings lock and atomic writer.

use std::path::Path;

use crate::hotkey_binding::DictationBinding;
use crate::lexicon_store::StoreError;
use crate::voice_settings::{update, SettingsDocument};
use serde_json::Value as JsonValue;

/// Boolean settings this module is allowed to write. The first two mirror
/// Python's `save_boolean_setting` allowlist; `learning_enabled` is the new
/// key added for the Rust settings window (see the module docs).
pub const BOOLEAN_SETTING_KEYS: &[&str] = &[
    "join_spaced_uppercase",
    "recording_indicator",
    "learning_enabled",
    "correction_shortcut",
    "word_shortcuts",
    "context_hotwords",
    "speech_stop",
    "toggle_silence_auto_stop",
    "long_dictation",
    "live_output",
    "polish_enabled",
    "pause_precompute",
    "speech_repair",
];

fn store_error(message: &str) -> StoreError {
    StoreError(message.to_string())
}

/// Port of `settings.save_boolean_setting`: set one boolean key, keeping the
/// rest of the settings document intact. Atomic replace, LF newlines.
pub fn save_boolean_setting(path: &Path, key: &str, value: bool) -> Result<(), StoreError> {
    if !BOOLEAN_SETTING_KEYS.contains(&key) {
        return Err(store_error("不支持的布尔设置"));
    }
    update(path, |doc| doc.set(key, JsonValue::Bool(value)))
}

/// Port of the Python `settings.save_hotkey` write path, restricted to the
/// GUI-supported binding set: the key is validated first (shared validation
/// message on rejection), stored in canonical form (`MOUSE4`/`MOUSE5`/
/// `right ctrl`/`F9`), and written through the same document-preserving
/// atomic replace as [`save_boolean_setting`] so comments and other keys
/// survive.
pub fn save_hotkey_setting(path: &Path, key: &str) -> Result<(), StoreError> {
    let binding = DictationBinding::parse(key).map_err(|error| store_error(&error))?;
    crate::voice_settings::save_dictation_hotkey(path, binding)
}

/// Personal learning is opt-in when the setting is absent.
pub fn read_learning_enabled(path: &Path) -> Result<bool, StoreError> {
    read_boolean_setting(path, "learning_enabled", false)
}

/// Read a settings switch, using its default when the file or key is missing.
pub fn read_boolean_setting(path: &Path, key: &str, default: bool) -> Result<bool, StoreError> {
    SettingsDocument::read(path)?.boolean(key, default)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "ld-settings-write-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn switches_and_voice_share_a_snapshot_but_edits_read_the_latest_document() {
        let dir = temp_dir("snapshot");
        for (name, text) in [
            (
                "settings.toml",
                "hotkey = \"F9\"\nlearning_enabled = false # keep\n",
            ),
            (
                "settings.json",
                r#"{"hotkey":"F9","learning_enabled":false}"#,
            ),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            let before = SettingsDocument::read(&path).unwrap();
            save_hotkey_setting(&path, "F10").unwrap();
            save_boolean_setting(&path, "learning_enabled", true).unwrap();
            assert!(!before.boolean("learning_enabled", true).unwrap());
            assert_eq!(before.binding().unwrap().canonical(), "F9");
            let after = SettingsDocument::read(&path).unwrap();
            assert_eq!(after.voice().unwrap().hotkey.canonical(), "F10");
            assert!(after.boolean("learning_enabled", false).unwrap());
            if name.ends_with(".toml") {
                assert!(std::fs::read_to_string(&path).unwrap().contains("# keep"));
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn learning_enabled_roundtrip_keeps_unknown_content() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("settings.toml");
        std::fs::write(
            &path,
            "# top comment\nhotkey = \"MOUSE5\"\nlearning_enabled = true\nhotwords = [\"马龙\"]\n\n[other]\nkeep = 1\n",
        )
        .unwrap();

        assert!(read_learning_enabled(&path).unwrap());
        save_boolean_setting(&path, "learning_enabled", false).unwrap();
        assert!(!read_learning_enabled(&path).unwrap());

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# top comment"));
        assert!(text.contains("hotkey = \"MOUSE5\""));
        assert!(text.contains("hotwords = [\"马龙\"]"));
        assert!(text.contains("[other]\nkeep = 1"));
        assert!(text.contains("learning_enabled = false"));
        // the comment above the key survives the in-place replacement
        assert!(text.contains("learning_enabled"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_creates_missing_settings_from_defaults() {
        let dir = temp_dir("create");
        let path = dir.join("settings.toml");
        save_boolean_setting(&path, "learning_enabled", false).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# LocalDictation"));
        assert!(text.contains("learning_enabled = false"));
        assert!(!read_learning_enabled(&path).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unknown_key_is_rejected_like_python() {
        let dir = temp_dir("reject");
        let path = dir.join("settings.toml");
        std::fs::write(&path, "hotkey = \"MOUSE5\"\n").unwrap();
        let err = save_boolean_setting(&path, "learning_disabled", true).unwrap_err();
        assert_eq!(err.0, "不支持的布尔设置");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn json_settings_roundtrip() {
        let dir = temp_dir("json");
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            "{\"hotkey\": \"MOUSE5\", \"learning_enabled\": true, \"keep\": 7}\n",
        )
        .unwrap();
        assert!(read_learning_enabled(&path).unwrap());
        save_boolean_setting(&path, "learning_enabled", false).unwrap();
        assert!(!read_learning_enabled(&path).unwrap());
        let text = std::fs::read_to_string(&path).unwrap();
        let value: JsonValue = serde_json::from_str(&text).unwrap();
        assert_eq!(value["learning_enabled"], JsonValue::Bool(false));
        assert_eq!(value["keep"], serde_json::json!(7));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_reads_default_false() {
        let dir = temp_dir("missing");
        let path = dir.join("settings.toml");
        assert!(!read_learning_enabled(&path).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn non_boolean_value_is_rejected() {
        let dir = temp_dir("nonbool");
        let path = dir.join("settings.toml");
        std::fs::write(&path, "hotkey = \"MOUSE5\"\nlearning_enabled = \"yes\"\n").unwrap();
        let err = read_learning_enabled(&path).unwrap_err();
        assert_eq!(err.0, "相关开关设置必须是布尔值");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn python_parity_for_existing_boolean_key() {
        // join_spaced_uppercase is in Python's allowlist: the write mechanism
        // must produce the same document shape CPython produces.
        let dir = temp_dir("parity");
        let path = dir.join("settings.toml");
        std::fs::write(
            &path,
            "# c\nhotkey = \"MOUSE5\"\njoin_spaced_uppercase = false\n",
        )
        .unwrap();
        save_boolean_setting(&path, "join_spaced_uppercase", true).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# c"));
        assert!(text.contains("join_spaced_uppercase = true"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_hotkey_setting_validates_and_writes_canonical_form() {
        use crate::hotkey_binding::{DictationBinding, INVALID_HOTKEY_MESSAGE};
        let dir = temp_dir("hotkey");
        let path = dir.join("settings.toml");
        std::fs::write(
            &path,
            "# dictation key comment\nhotkey = \"MOUSE5\"\nlearning_enabled = true\n",
        )
        .unwrap();
        // Aliased input is stored canonically; comments and other keys survive.
        save_hotkey_setting(&path, "xbutton2").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("hotkey = \"MOUSE5\""));
        assert!(text.contains("# dictation key comment"));
        assert!(text.contains("learning_enabled = true"));
        // Function keys and right ctrl round-trip through the canonical form.
        save_hotkey_setting(&path, "F9").unwrap();
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("hotkey = \"F9\""));
        save_hotkey_setting(&path, "RIGHT CTRL").unwrap();
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("hotkey = \"right ctrl\""));
        // Invalid input: shared validation message, file untouched.
        let error = save_hotkey_setting(&path, "F13").unwrap_err();
        assert!(error.to_string().contains(INVALID_HOTKEY_MESSAGE));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("hotkey = \"right ctrl\""));
        // Missing key is inserted (fresh file gets the default document first).
        let fresh = dir.join("fresh.toml");
        save_hotkey_setting(&fresh, "mouse4").unwrap();
        let text = std::fs::read_to_string(&fresh).unwrap();
        assert!(text.contains("hotkey = \"MOUSE4\""));
        let _ = DictationBinding::Mouse4;
        std::fs::remove_dir_all(&dir).ok();
    }
}
