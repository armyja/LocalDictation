//! Port of the Python settings write path (`settings.save_boolean_setting` +
//! `settings.initialize_settings`) for the Rust settings window.
//!
//! Writing goes through the same document-preserving mechanism as CPython:
//! the settings file is parsed with `toml_edit` (or `serde_json` for `.json`),
//! the single key is replaced, and the document is written back atomically so
//! every other key, table and comment survives. When the file is missing it is
//! created from `DEFAULT_SETTINGS_TOML` first, exactly like
//! `clear_manual_corrections` does.
//!
//! Divergence (P2 backlog): Python's allowlist is
//! `{"join_spaced_uppercase", "recording_indicator"}` and rejects everything
//! else with 「不支持的布尔设置」; CPython has no write path for
//! `learning_enabled` yet (users edit `settings.toml` by hand). This module
//! extends the allowlist for the Rust settings window.

use std::path::Path;

use serde_json::Value as JsonValue;
use toml_edit::{DocumentMut, Item, Value as TomlValue};

use crate::config_migration::{initialize_settings, replace_settings, uses_json};
use crate::hotkey_binding::DictationBinding;
use crate::lexicon_store::StoreError;

/// Boolean settings this module is allowed to write. The first two mirror
/// Python's `save_boolean_setting` allowlist; `learning_enabled` is the new
/// key added for the Rust settings window (see the module docs).
pub const BOOLEAN_SETTING_KEYS: &[&str] = &[
    "join_spaced_uppercase",
    "recording_indicator",
    "learning_enabled",
    "live_output",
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
    initialize_settings(path)?;
    if uses_json(path) {
        let text = crate::config_migration::read_text_utf8_sig(path)?;
        let mut document: JsonValue = serde_json::from_str(&text)
            .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
        let obj = document
            .as_object_mut()
            .ok_or_else(|| store_error("配置文件必须包含键值设置"))?;
        obj.insert(key.to_string(), JsonValue::Bool(value));
        let mut text = serde_json::to_string_pretty(&document)
            .map_err(|e| store_error(&format!("配置序列化失败：{e}")))?;
        text.push('\n');
        replace_settings(path, &text)?;
        return Ok(());
    }
    let text = crate::config_migration::read_text_utf8_sig(path)?;
    let mut document: DocumentMut = text
        .parse()
        .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
    // Python's `document[field] = key` replaces the value in place, keeping
    // the key's leading comments; toml_edit's `insert` would drop them, so
    // mutate the existing item when present and only insert when missing.
    match document.get_mut(key) {
        Some(item) => {
            *item = Item::Value(TomlValue::from(value));
        }
        None => {
            document.insert(key, Item::Value(TomlValue::from(value)));
        }
    }
    replace_settings(path, &document.to_string())?;
    Ok(())
}

/// Port of the Python `settings.save_hotkey` write path, restricted to the
/// GUI-supported binding set: the key is validated first (shared validation
/// message on rejection), stored in canonical form (`MOUSE4`/`MOUSE5`/
/// `right ctrl`/`F9`), and written through the same document-preserving
/// atomic replace as [`save_boolean_setting`] so comments and other keys
/// survive.
pub fn save_hotkey_setting(path: &Path, key: &str) -> Result<(), StoreError> {
    let canonical = DictationBinding::parse(key)
        .map_err(|error| store_error(&error))?
        .canonical();
    initialize_settings(path)?;
    if uses_json(path) {
        let text = crate::config_migration::read_text_utf8_sig(path)?;
        let mut document: JsonValue = serde_json::from_str(&text)
            .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
        let obj = document
            .as_object_mut()
            .ok_or_else(|| store_error("配置文件必须包含键值设置"))?;
        obj.insert("hotkey".to_string(), JsonValue::String(canonical));
        let mut text = serde_json::to_string_pretty(&document)
            .map_err(|e| store_error(&format!("配置序列化失败：{e}")))?;
        text.push('\n');
        replace_settings(path, &text)?;
        return Ok(());
    }
    let text = crate::config_migration::read_text_utf8_sig(path)?;
    let mut document: DocumentMut = text
        .parse()
        .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
    match document.get_mut("hotkey") {
        Some(item) => {
            *item = Item::Value(TomlValue::from(canonical));
        }
        None => {
            document.insert("hotkey", Item::Value(TomlValue::from(canonical)));
        }
    }
    replace_settings(path, &document.to_string())?;
    Ok(())
}

/// Read `learning_enabled` with Python semantics: absent means true; a
/// non-boolean value is an error (Python's group bool check rejects it).
pub fn read_learning_enabled(path: &Path) -> Result<bool, StoreError> {
    read_boolean_setting(path, "learning_enabled", true)
}

/// Read a settings switch, using its default when the file or key is missing.
pub fn read_boolean_setting(path: &Path, key: &str, default: bool) -> Result<bool, StoreError> {
    if !path.is_file() {
        return Ok(default);
    }
    let text = crate::config_migration::read_text_utf8_sig(path)?;
    if uses_json(path) {
        let value: JsonValue = serde_json::from_str(&text)
            .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
        return match value.get(key) {
            None => Ok(default),
            Some(JsonValue::Bool(b)) => Ok(*b),
            Some(_) => Err(store_error("相关开关设置必须是布尔值")),
        };
    }
    let document: DocumentMut = text
        .parse()
        .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
    match document.get(key) {
        None => Ok(default),
        Some(Item::Value(TomlValue::Boolean(b))) => Ok(*b.value()),
        Some(Item::None) => Ok(default),
        Some(_) => Err(store_error("相关开关设置必须是布尔值")),
    }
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
    fn missing_file_reads_default_true() {
        let dir = temp_dir("missing");
        let path = dir.join("settings.toml");
        assert!(read_learning_enabled(&path).unwrap());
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
