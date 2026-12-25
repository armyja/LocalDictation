//! Shared settings and template matching for the Windows listener and editor.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use icu_casemap::CaseMapper;
use serde::Deserialize;
use serde_json::{json, Value};
use toml_edit::{DocumentMut, Item, Table};
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;

use crate::config_migration::{
    initialize_settings, json_to_toml_item, read_text_utf8_sig, replace_settings, uses_json,
};
use crate::hotkey_binding::{DictationBinding, DEFAULT_HOTKEY};
use crate::lexicon_store::StoreError;

const MIN_SILENCE_MS: u32 = 800;
const MAX_SILENCE_MS: u32 = 10_000;
const MIN_OPACITY: f64 = 0.30;
const MAX_OPACITY: f64 = 1.0;

/// Default port for the built-in realtime ASR WebSocket server. This matches
/// the Python bridge (`asr_realtime_server.py --port 8766`) so the Rust and
/// Python servers are drop-in replacements for the same clients.
pub const DEFAULT_SERVER_PORT: u16 = 8766;
pub const DEFAULT_SERVER_IDLE_SECONDS: u64 = 300;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DictationMode {
    #[default]
    Hold,
    Toggle,
}

/// Wire values are the existing Python and Rust runtime number_style keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NumberStyle {
    Off,
    Arabic,
    #[default]
    Math,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VoiceSettings {
    pub hotkey: DictationBinding,
    pub snippet_hotkey: Option<DictationBinding>,
    pub mode: DictationMode,
    pub toggle_silence_auto_stop: bool,
    pub toggle_silence_ms: u32,
    pub speech_stop: bool,
    pub word_shortcuts: bool,
    pub long_dictation: bool,
    pub recording_indicator: bool,
    pub recording_indicator_opacity: f64,
    pub join_spaced_uppercase: bool,
    pub number_style: NumberStyle,
    /// Built-in WebSocket ASR server (ld-windows). Off unless the user opts in.
    pub server_enabled: bool,
    /// TCP port the WebSocket server listens on (loopback only).
    pub server_port: u16,
    pub server_idle_seconds: u64,
    pub snippets: BTreeMap<String, String>,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            hotkey: DictationBinding::default(),
            snippet_hotkey: None,
            mode: DictationMode::Hold,
            toggle_silence_auto_stop: false,
            toggle_silence_ms: 3000,
            speech_stop: false,
            word_shortcuts: false,
            long_dictation: false,
            recording_indicator: true,
            recording_indicator_opacity: 0.70,
            join_spaced_uppercase: false,
            number_style: NumberStyle::default(),
            server_enabled: false,
            server_port: DEFAULT_SERVER_PORT,
            server_idle_seconds: DEFAULT_SERVER_IDLE_SECONDS,
            snippets: BTreeMap::new(),
        }
    }
}

impl VoiceSettings {
    /// Match a whole utterance after normalization, allowing punctuation,
    /// spacing, and case differences from the spoken trigger.
    pub fn match_template(&self, transcript: &str) -> Option<&str> {
        let normalized = normalize_trigger(transcript);
        self.snippets
            .iter()
            .find(|(trigger, _)| normalize_trigger(trigger) == normalized)
            .map(|(_, body)| body.as_str())
    }
}

/// Python normalizes with NFKC, Unicode default case folding, and isalnum.
/// Python's alphanumeric predicate selects letter and number categories.
pub fn normalize_trigger(text: &str) -> String {
    let compatible: String = text.nfkc().collect();
    CaseMapper::new()
        .fold_string(&compatible)
        .chars()
        .filter(|&character| {
            matches!(
                get_general_category(character),
                GeneralCategory::UppercaseLetter
                    | GeneralCategory::LowercaseLetter
                    | GeneralCategory::TitlecaseLetter
                    | GeneralCategory::ModifierLetter
                    | GeneralCategory::OtherLetter
                    | GeneralCategory::DecimalNumber
                    | GeneralCategory::LetterNumber
                    | GeneralCategory::OtherNumber
            )
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(default)]
struct StoredVoiceSettings {
    hotkey: String,
    correct_hotkey: String,
    snippet_hotkey: String,
    dictation_mode: DictationMode,
    toggle_silence_auto_stop: bool,
    toggle_silence_ms: u32,
    speech_stop: bool,
    word_shortcuts: bool,
    long_dictation: bool,
    recording_indicator: bool,
    recording_indicator_opacity: f64,
    join_spaced_uppercase: bool,
    number_style: NumberStyle,
    server_enabled: bool,
    server_port: u16,
    server_idle_seconds: u64,
    snippets: BTreeMap<String, String>,
}

impl Default for StoredVoiceSettings {
    fn default() -> Self {
        let defaults = VoiceSettings::default();
        Self {
            hotkey: DEFAULT_HOTKEY.to_string(),
            correct_hotkey: String::new(),
            snippet_hotkey: String::new(),
            dictation_mode: defaults.mode,
            toggle_silence_auto_stop: defaults.toggle_silence_auto_stop,
            toggle_silence_ms: defaults.toggle_silence_ms,
            speech_stop: defaults.speech_stop,
            word_shortcuts: defaults.word_shortcuts,
            long_dictation: defaults.long_dictation,
            recording_indicator: defaults.recording_indicator,
            recording_indicator_opacity: defaults.recording_indicator_opacity,
            join_spaced_uppercase: defaults.join_spaced_uppercase,
            number_style: defaults.number_style,
            server_enabled: defaults.server_enabled,
            server_port: defaults.server_port,
            server_idle_seconds: defaults.server_idle_seconds,
            snippets: BTreeMap::new(),
        }
    }
}

/// One parsed view for a settings refresh. Writes re-read under the file lock.
pub enum SettingsDocument {
    Toml(DocumentMut),
    Json(Value),
}

impl SettingsDocument {
    pub fn read(path: &Path) -> Result<Self, StoreError> {
        if !path.try_exists().map_err(parse_error)? {
            return Ok(Self::Toml(DocumentMut::new()));
        }
        Self::load(path)
    }

    pub fn boolean(&self, key: &str, default: bool) -> Result<bool, StoreError> {
        let value = match self {
            Self::Toml(doc) => doc.get(key).filter(|v| !v.is_none()).map(Item::as_bool),
            Self::Json(doc) => doc.get(key).map(Value::as_bool),
        };
        value
            .unwrap_or(Some(default))
            .ok_or_else(|| StoreError("相关开关设置必须是布尔值".into()))
    }

    pub fn binding(&self) -> Result<DictationBinding, StoreError> {
        let raw = match self {
            Self::Toml(doc) => doc.get("hotkey").map(Item::as_str),
            Self::Json(doc) => doc.get("hotkey").map(Value::as_str),
        };
        parse_binding(
            raw.unwrap_or(Some(DEFAULT_HOTKEY))
                .ok_or_else(|| StoreError("听写键必须是字符串".into()))?,
        )
    }

    fn load(path: &Path) -> Result<Self, StoreError> {
        let text = read_text_utf8_sig(path)?;
        if uses_json(path) {
            let json: Value = serde_json::from_str(&text).map_err(parse_error)?;
            if !json.is_object() {
                return Err(StoreError("配置文件必须包含键值设置".into()));
            }
            Ok(Self::Json(json))
        } else {
            text.parse().map(Self::Toml).map_err(parse_error)
        }
    }

    fn settings(&self) -> Result<StoredVoiceSettings, StoreError> {
        match self {
            Self::Toml(document) => {
                toml_edit::de::from_document(document.clone()).map_err(parse_error)
            }
            Self::Json(document) => serde_json::from_value(document.clone()).map_err(parse_error),
        }
    }

    pub(crate) fn set(&mut self, key: &str, value: Value) -> Result<(), StoreError> {
        match self {
            Self::Toml(document) => {
                let mut item = json_to_toml_item(&value)?;
                if let Some(existing) = document.get_mut(key) {
                    if let (Some(new), Some(old)) = (item.as_value_mut(), existing.as_value()) {
                        *new.decor_mut() = old.decor().clone();
                    }
                    *existing = item;
                } else {
                    document.insert(key, item);
                }
            }
            Self::Json(document) => {
                document[key] = value;
            }
        }
        Ok(())
    }

    fn update_template(
        &mut self,
        previous: Option<&str>,
        trigger: &str,
        body: &str,
    ) -> Result<(), StoreError> {
        match self {
            Self::Toml(document) => {
                if !document.contains_key("snippets") {
                    document.insert("snippets", Item::Table(Table::new()));
                }
                let table = document["snippets"]
                    .as_table_like_mut()
                    .ok_or_else(|| StoreError("语音模板必须是口令到文本的映射".into()))?;
                if let Some(previous) = previous.filter(|previous| *previous != trigger) {
                    table.remove(previous);
                }
                if body.is_empty() {
                    table.remove(trigger);
                } else if let Some(item) = table.get_mut(trigger) {
                    let mut value = toml_edit::Value::from(body);
                    if let Some(existing) = item.as_value() {
                        *value.decor_mut() = existing.decor().clone();
                    }
                    *item = Item::Value(value);
                } else {
                    table.insert(trigger, toml_edit::value(body));
                }
            }
            Self::Json(document) => {
                if document.get("snippets").is_none() {
                    document["snippets"] = json!({});
                }
                let table = document["snippets"]
                    .as_object_mut()
                    .ok_or_else(|| StoreError("语音模板必须是口令到文本的映射".into()))?;
                if let Some(previous) = previous.filter(|previous| *previous != trigger) {
                    table.remove(previous);
                }
                if body.is_empty() {
                    table.remove(trigger);
                } else {
                    table.insert(trigger.to_string(), json!(body));
                }
            }
        }
        Ok(())
    }

    fn write(&self, path: &Path) -> Result<(), StoreError> {
        let text = match self {
            Self::Toml(document) => document.to_string(),
            Self::Json(document) => {
                let mut text = serde_json::to_string_pretty(document).map_err(parse_error)?;
                text.push('\n');
                text
            }
        };
        replace_settings(path, &text)
    }
}

fn parse_error(error: impl std::fmt::Display) -> StoreError {
    StoreError(format!("配置文件解析失败：{error}"))
}

fn parse_binding(value: &str) -> Result<DictationBinding, StoreError> {
    DictationBinding::parse(value).map_err(StoreError)
}

fn optional_binding(value: &str) -> Result<Option<DictationBinding>, StoreError> {
    if value.trim().is_empty() {
        Ok(None)
    } else {
        parse_binding(value).map(Some)
    }
}

fn validate_silence_ms(milliseconds: u32) -> Result<(), StoreError> {
    if (MIN_SILENCE_MS..=MAX_SILENCE_MS).contains(&milliseconds) {
        Ok(())
    } else {
        Err(StoreError(
            "静音时长必须是 800 到 10000 毫秒之间的整数".into(),
        ))
    }
}

fn validate_opacity(opacity: f64) -> Result<(), StoreError> {
    if (MIN_OPACITY..=MAX_OPACITY).contains(&opacity) {
        Ok(())
    } else {
        Err(StoreError(
            "录音提示图标不透明度必须在 30% 到 100% 之间".into(),
        ))
    }
}

pub(crate) fn valid_template_body(body: &str) -> bool {
    !body.is_empty()
        && body
            .chars()
            .all(|character| !character.is_control() || matches!(character, '\n' | '\t'))
}

fn validate_server_port(port: u16) -> Result<(), StoreError> {
    if port == 0 {
        Err(StoreError("服务器端口必须是 1 到 65535 之间的整数".into()))
    } else {
        Ok(())
    }
}

fn validate_templates(templates: &BTreeMap<String, String>) -> Result<(), StoreError> {
    let mut seen = HashSet::new();
    for (trigger, body) in templates {
        let trigger = normalize_trigger(trigger);
        if trigger.is_empty() || !seen.insert(trigger) {
            return Err(StoreError(
                "语音模板口令必须包含文字或数字，且不能重复".into(),
            ));
        }
        if !valid_template_body(body) {
            return Err(StoreError(
                "模板内容不能为空，仅允许普通字符、空格、换行和制表符".into(),
            ));
        }
    }
    Ok(())
}

pub fn read_voice_settings(path: &Path) -> Result<VoiceSettings, StoreError> {
    SettingsDocument::read(path)?.voice()
}

impl SettingsDocument {
    pub fn voice(&self) -> Result<VoiceSettings, StoreError> {
        let stored = self.settings()?;
        let hotkey = parse_binding(&stored.hotkey)?;
        let snippet_hotkey = optional_binding(&stored.snippet_hotkey)?;
        validate_silence_ms(stored.toggle_silence_ms)?;
        validate_opacity(stored.recording_indicator_opacity)?;
        validate_server_port(stored.server_port)?;
        validate_idle_seconds(stored.server_idle_seconds)?;
        validate_templates(&stored.snippets)?;
        Ok(VoiceSettings {
            hotkey,
            snippet_hotkey,
            mode: stored.dictation_mode,
            toggle_silence_auto_stop: stored.toggle_silence_auto_stop,
            toggle_silence_ms: stored.toggle_silence_ms,
            speech_stop: stored.speech_stop,
            word_shortcuts: stored.word_shortcuts,
            long_dictation: stored.long_dictation,
            recording_indicator: stored.recording_indicator,
            recording_indicator_opacity: stored.recording_indicator_opacity,
            join_spaced_uppercase: stored.join_spaced_uppercase,
            number_style: stored.number_style,
            server_enabled: stored.server_enabled,
            server_port: stored.server_port,
            server_idle_seconds: stored.server_idle_seconds,
            snippets: stored.snippets,
        })
    }
}

pub(crate) fn update(
    path: &Path,
    modify: impl FnOnce(&mut SettingsDocument) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let _lock = crate::config_migration::lock_settings(path)?;
    initialize_settings(path)?;
    let mut document = SettingsDocument::load(path)?;
    modify(&mut document)?;
    document.write(path)
}

pub(crate) fn save_dictation_hotkey(
    path: &Path,
    binding: DictationBinding,
) -> Result<(), StoreError> {
    update(path, |document| {
        let stored = document.settings()?;
        if [stored.snippet_hotkey, stored.correct_hotkey]
            .iter()
            .any(|key| DictationBinding::parse(key) == Ok(binding))
        {
            return Err(StoreError("听写键不能与模板快捷键或纠错键相同".into()));
        }
        document.set("hotkey", json!(binding.canonical()))
    })
}

pub fn save_snippet_hotkey(
    path: &Path,
    binding: Option<DictationBinding>,
) -> Result<(), StoreError> {
    update(path, |document| {
        if let Some(binding) = binding {
            let stored = document.settings()?;
            if [stored.hotkey, stored.correct_hotkey]
                .iter()
                .any(|key| DictationBinding::parse(key) == Ok(binding))
            {
                return Err(StoreError("模板快捷键不能与听写键或纠错键相同".into()));
            }
        }
        document.set(
            "snippet_hotkey",
            json!(binding.map(|key| key.canonical()).unwrap_or_default()),
        )
    })
}

pub fn save_dictation_mode(path: &Path, mode: DictationMode) -> Result<(), StoreError> {
    let value = match mode {
        DictationMode::Hold => "hold",
        DictationMode::Toggle => "toggle",
    };
    update(path, |document| {
        document.set("dictation_mode", json!(value))
    })
}

pub fn save_number_style(path: &Path, style: NumberStyle) -> Result<(), StoreError> {
    update(path, |document| document.set("number_style", json!(style)))
}

/// A duration edit must not replay a stale auto-stop checkbox from another window.
pub fn save_silence_duration(path: &Path, milliseconds: u32) -> Result<(), StoreError> {
    validate_silence_ms(milliseconds)?;
    update(path, |document| {
        document.set("toggle_silence_ms", json!(milliseconds))
    })
}

pub fn save_toggle_silence(
    path: &Path,
    enabled: bool,
    milliseconds: u32,
) -> Result<(), StoreError> {
    validate_silence_ms(milliseconds)?;
    update(path, |document| {
        document.set("toggle_silence_auto_stop", json!(enabled))?;
        document.set("toggle_silence_ms", json!(milliseconds))
    })
}

fn validate_idle_seconds(seconds: u64) -> Result<(), StoreError> {
    if !(1..=86400).contains(&seconds) {
        return Err(StoreError("空闲卸载时间应为 1 到 86400 秒".into()));
    }
    Ok(())
}

pub fn save_server_idle_seconds(path: &Path, seconds: u64) -> Result<(), StoreError> {
    validate_idle_seconds(seconds)?;
    update(path, |document| {
        document.set("server_idle_seconds", json!(seconds))
    })
}

/// Persist the built-in WebSocket ASR server toggle and port together.
pub fn save_server_settings(path: &Path, enabled: bool, port: u16) -> Result<(), StoreError> {
    update_server(path, Some(enabled), Some(port))
}

pub fn update_server(
    path: &Path,
    enabled: Option<bool>,
    port: Option<u16>,
) -> Result<(), StoreError> {
    let _lock = crate::config_migration::lock_settings(path)?;
    initialize_settings(path)?;
    let mut document = SettingsDocument::load(path)?;
    let current = document.settings()?;
    let enabled = enabled.unwrap_or(current.server_enabled);
    let port = port.unwrap_or(current.server_port);
    validate_server_port(port)?;
    document.set("server_enabled", json!(enabled))?;
    document.set("server_port", json!(port))?;
    document.write(path)?;
    crate::config_migration::remember_server(path, enabled, port)
}

pub fn save_indicator_opacity(path: &Path, opacity: f64) -> Result<(), StoreError> {
    validate_opacity(opacity)?;
    let rounded = (opacity * 100.0).round() / 100.0;
    update(path, |document| {
        document.set("recording_indicator_opacity", json!(rounded))
    })
}

/// Create or edit a voice template. An empty body deletes the template.
pub fn save_voice_template(
    path: &Path,
    previous: Option<&str>,
    trigger: &str,
    body: &str,
) -> Result<(), StoreError> {
    let trigger = trigger.trim();
    if trigger.is_empty() {
        return Err(StoreError("请填写语音模板口令".into()));
    }
    let body = body.replace("\r\n", "\n");
    update(path, |document| {
        let mut templates = document.settings()?.snippets;
        let previous = previous.unwrap_or(trigger);
        if body.is_empty() {
            templates.remove(previous);
            validate_templates(&templates)?;
            return document.update_template(None, previous, "");
        }
        if previous != trigger && templates.contains_key(trigger) {
            return Err(StoreError("已有模板使用这个口令".into()));
        }
        templates.remove(previous);
        templates.insert(trigger.to_string(), body.clone());
        validate_templates(&templates)?;
        document.update_template(Some(previous), trigger, &body)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("ld-voice-settings-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn number_style_uses_the_existing_key_and_preserves_other_options() {
        let scratch = Scratch::new();
        for name in ["settings.toml", "settings.json"] {
            let path = scratch.0.join(name);
            assert_eq!(
                read_voice_settings(&path).unwrap().number_style,
                NumberStyle::Math
            );
            let original = if uses_json(&path) {
                r#"{"join_spaced_uppercase":true,"number_style":"off","extra":"keep"}"#
            } else {
                "join_spaced_uppercase = true\nnumber_style = 'off' # keep this\n[snippets]\nhello = 'keep'\n"
            };
            std::fs::write(&path, original).unwrap();
            assert_eq!(
                read_voice_settings(&path).unwrap().number_style,
                NumberStyle::Off
            );
            for (style, key) in [
                (NumberStyle::Arabic, "arabic"),
                (NumberStyle::Math, "math"),
                (NumberStyle::Off, "off"),
            ] {
                save_number_style(&path, style).unwrap();
                let voice = read_voice_settings(&path).unwrap();
                assert!(voice.join_spaced_uppercase);
                assert_eq!(voice.number_style, style);
                let text = std::fs::read_to_string(&path).unwrap();
                if uses_json(&path) {
                    let data: Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(data["number_style"], key);
                    assert_eq!(data["extra"], "keep");
                } else {
                    assert_eq!(
                        crate::read_runtime_settings(&path).unwrap().0.number_style,
                        key
                    );
                    assert!(text.contains("# keep this"));
                    assert_eq!(voice.snippets["hello"], "keep");
                }
            }
        }
    }

    #[test]
    fn number_style_snapshots_are_consistent_across_preview_and_final() {
        let scratch = Scratch::new();
        let path = scratch.0.join("settings.toml");
        std::fs::write(&path, "final_punctuation = false\n").unwrap();
        let input = "百分之七点五，一百加二十";
        let default_profile = crate::load_runtime_profile(&path).unwrap();
        for (style, expected) in [
            (NumberStyle::Off, input),
            (NumberStyle::Arabic, "7.5%，100加20"),
            (NumberStyle::Math, "7.5%，100+20"),
        ] {
            save_number_style(&path, style).unwrap();
            let profile = crate::load_runtime_profile(&path).unwrap();
            for is_final in [false, true] {
                let (result, _) =
                    crate::finalize_text(&profile, input, is_final, None, None, &[], "");
                assert_eq!(result, expected);
            }
            assert_eq!(default_profile.format(input, true, None), "7.5%，100+20");
        }
        std::fs::write(&path, "number_style = 'roman'\n").unwrap();
        assert!(read_voice_settings(&path).is_err());
        assert!(crate::read_runtime_settings(&path).is_err());
    }

    #[test]
    fn silence_defaults_and_independent_edits_preserve_legacy_values() {
        let scratch = Scratch::new();
        for name in ["settings.toml", "settings.json"] {
            let p = scratch.0.join(name);
            let cfg = read_voice_settings(&p).unwrap();
            assert_eq!(cfg.toggle_silence_ms, 3000);
            assert!(!cfg.toggle_silence_auto_stop && cfg.mode == DictationMode::Hold);
            save_toggle_silence(&p, false, 1200).unwrap();
            crate::save_boolean_setting(&p, "toggle_silence_auto_stop", true).unwrap();
            assert_eq!(read_voice_settings(&p).unwrap().toggle_silence_ms, 1200);
            save_silence_duration(&p, 2500).unwrap();
            let updated = read_voice_settings(&p).unwrap();
            assert!(updated.toggle_silence_auto_stop);
            assert_eq!(updated.toggle_silence_ms, 2500);
        }
    }

    #[test]
    fn server_idle_seconds_default_and_round_trip() {
        let scratch = Scratch::new();
        for name in ["settings.toml", "settings.json"] {
            let p = scratch.0.join(name);
            assert_eq!(read_voice_settings(&p).unwrap().server_idle_seconds, 300);
            save_server_settings(&p, true, 8877).unwrap();
            save_server_idle_seconds(&p, 15).unwrap();
            for bad in [0, 86401] {
                assert!(save_server_idle_seconds(&p, bad).is_err());
            }
            let cfg = read_voice_settings(&p).unwrap();
            assert!(cfg.server_enabled);
            assert_eq!((cfg.server_port, cfg.server_idle_seconds), (8877, 15));
        }
    }

    #[test]
    fn hotkeys_modes_and_indicator_round_trip_without_removing_unknown_settings() {
        let scratch = Scratch::new();
        let path = scratch.0.join("settings.toml");
        assert_eq!(
            read_voice_settings(&path).unwrap(),
            VoiceSettings::default()
        );
        std::fs::write(
            &path,
            "# headline\nhotkey = \"MOUSE5\"\nrecording_indicator_opacity = 1 # keep me\ncorrect_hotkey = \"F8\"\n\n[other]\nuntouched = true\n",
        )
        .unwrap();
        let settings = read_voice_settings(&path).unwrap();
        assert_eq!(settings.recording_indicator_opacity, 1.0);
        // Server mode defaults off on the Python bridge's port (8766).
        assert!(!settings.server_enabled);
        assert_eq!(settings.server_port, DEFAULT_SERVER_PORT);
        save_dictation_mode(&path, DictationMode::Toggle).unwrap();
        save_toggle_silence(&path, true, 10_000).unwrap();
        assert!(!read_voice_settings(&path).unwrap().speech_stop);
        crate::save_boolean_setting(&path, "speech_stop", true).unwrap();
        assert!(read_voice_settings(&path).unwrap().speech_stop);
        crate::save_boolean_setting(&path, "long_dictation", true).unwrap();
        assert!(read_voice_settings(&path).unwrap().long_dictation);
        save_indicator_opacity(&path, 0.45).unwrap();
        save_snippet_hotkey(&path, Some(DictationBinding::Mouse4)).unwrap();
        assert!(save_snippet_hotkey(&path, Some(DictationBinding::Mouse5)).is_err());
        assert!(save_snippet_hotkey(&path, Some(DictationBinding::FunctionKey(8))).is_err());
        assert!(crate::save_hotkey_setting(&path, "xbutton1").is_err());
        assert!(save_toggle_silence(&path, false, 799).is_err());
        let settings = read_voice_settings(&path).unwrap();
        assert_eq!(settings.mode, DictationMode::Toggle);
        assert_eq!(settings.snippet_hotkey, Some(DictationBinding::Mouse4));
        assert!(settings.toggle_silence_auto_stop);
        assert_eq!(settings.toggle_silence_ms, 10_000);
        assert_eq!(settings.recording_indicator_opacity, 0.45);
        save_server_settings(&path, true, 8877).unwrap();
        assert!(save_server_settings(&path, true, 0).is_err());
        let settings = read_voice_settings(&path).unwrap();
        assert!(settings.server_enabled);
        assert_eq!(settings.server_port, 8877);
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("# headline"));
        assert!(raw.contains("0.45 # keep me"));
        assert!(raw.contains("[other]\nuntouched = true"));
        save_snippet_hotkey(&path, None).unwrap();
        assert!(read_voice_settings(&path).unwrap().snippet_hotkey.is_none());
    }

    #[test]
    fn template_preserves_one_ascii_space_and_only_empty_body_deletes() {
        let scratch = Scratch::new();
        for extension in ["toml", "json"] {
            let path = scratch.0.join(format!("settings.{extension}"));
            save_voice_template(&path, None, "空格", " ").unwrap();
            assert_eq!(
                read_voice_settings(&path).unwrap().match_template("空格。"),
                Some(" ")
            );
            assert!(crate::parse_old_config(&path).unwrap().is_some());
            save_voice_template(&path, Some("空格"), "空格", "").unwrap();
            assert_eq!(
                read_voice_settings(&path).unwrap().match_template("空格"),
                None
            );
        }
    }

    #[test]
    fn templates_round_trip_match_and_modify_without_losing_existing_entries() {
        let scratch = Scratch::new();
        for extension in ["toml", "json"] {
            let path = scratch.0.join(format!("settings.{extension}"));
            save_voice_template(&path, None, "日报 Ａ", "一\r\n\t二").unwrap();
            save_voice_template(&path, None, "Straße", "德语").unwrap();
            assert!(save_voice_template(&path, None, "日报、a", "重复").is_err());
            assert!(save_voice_template(&path, None, "无效", "不能\x07写入").is_err());
            let settings = read_voice_settings(&path).unwrap();
            assert_eq!(settings.match_template(" 日报。a！"), Some("一\n\t二"));
            assert_eq!(settings.match_template("STRASSE"), Some("德语"));
            assert_eq!(settings.match_template("请 日报 a"), None);
            assert!(crate::parse_old_config(&path).is_ok());
            save_voice_template(&path, Some("日报 Ａ"), "早报", "三").unwrap();
            save_voice_template(&path, None, "Straße", "").unwrap();
            let settings = read_voice_settings(&path).unwrap();
            assert_eq!(settings.match_template("日报a"), None);
            assert_eq!(settings.match_template("早报"), Some("三"));
            assert_eq!(settings.snippets.len(), 1);
        }
    }
}

#[test]
fn restore_explicit_server_pair_after_deletion() {
    for ext in ["toml", "json"] {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let file = dir.join(format!("settings.{ext}"));
        update_server(&file, None, Some(8877)).unwrap();
        update_server(&file, Some(true), None).unwrap();
        std::fs::remove_file(&file).unwrap();
        save_indicator_opacity(&file, 0.55).unwrap();
        let cfg = read_voice_settings(&file).unwrap();
        assert!(cfg.server_enabled);
        assert_eq!(cfg.server_port, 8877);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
