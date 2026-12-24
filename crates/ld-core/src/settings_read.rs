//! Shared runtime-settings reader (`settings.toml` → [`RuntimeSettings`]).
//!
//! The Rust settings preview and Windows dictation share these defaults.
//! The legacy parser validates the file and supplies hotwords and manual
//! corrections. Personal learning is opt-in when its key is absent.
//!
//! Reading is side-effect free; [`load_runtime_profile`] only opens the
//! sibling lexicon database (`lexicon_store::lexicon_path`).

use std::path::Path;
use toml_edit::DocumentMut;

use crate::config_migration::parse_old_config;
use crate::hotkey_binding::{DictationBinding, DEFAULT_HOTKEY};
use crate::lexicon_store::{lexicon_path, LexiconDb};
use crate::runtime_profile::{RuntimeProfile, RuntimeSettings};

fn toml_value<'a>(document: &'a DocumentMut, key: &str) -> Option<&'a toml_edit::Value> {
    document.get(key).and_then(|item| item.as_value())
}

fn toml_bool(document: &DocumentMut, key: &str, default: bool) -> Result<bool, String> {
    toml_value(document, key)
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| format!("settings.toml: '{key}' 必须是布尔值"))
        })
        .unwrap_or(Ok(default))
}

fn toml_string(document: &DocumentMut, key: &str, default: &str) -> Result<String, String> {
    toml_value(document, key)
        .map(|value| {
            value
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("settings.toml: '{key}' 必须是字符串"))
        })
        .unwrap_or_else(|| Ok(default.to_string()))
}

fn toml_string_list(
    document: &DocumentMut,
    key: &str,
    default: &[String],
) -> Result<Vec<String>, String> {
    let Some(value) = toml_value(document, key) else {
        return Ok(default.to_vec());
    };
    let Some(array) = value.as_array() else {
        return Err(format!("settings.toml: '{key}' 必须是字符串列表"));
    };
    let mut seen = std::collections::HashSet::new();
    let mut result = Vec::new();
    for entry in array.iter() {
        let term = entry
            .as_str()
            .ok_or_else(|| format!("settings.toml: '{key}' 必须是字符串列表"))?
            .trim()
            .to_string();
        if seen.insert(term.clone()) {
            result.push(term);
        }
    }
    Ok(result)
}

fn toml_number(document: &DocumentMut, key: &str, default: f64) -> Result<f64, String> {
    toml_value(document, key)
        .map(|value| {
            value
                .as_float()
                .or_else(|| value.as_integer().map(|integer| integer as f64))
                .ok_or_else(|| format!("settings.toml: '{key}' 必须是数字"))
        })
        .unwrap_or(Ok(default))
}

/// Read the runtime settings and manual corrections from `settings_path`.
/// Used by the Windows listener and the settings preview.
pub fn read_runtime_settings(
    settings_path: &Path,
) -> Result<(RuntimeSettings, Vec<(String, String)>), String> {
    let Some(old) = parse_old_config(settings_path).map_err(|error| error.to_string())? else {
        return Ok((
            RuntimeSettings {
                learning_enabled: false,
                ..RuntimeSettings::default()
            },
            Vec::new(),
        ));
    };
    let contents = std::fs::read_to_string(settings_path)
        .map_err(|error| format!("无法读取设置文件 {}：{error}", settings_path.display()))?;
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(&contents);
    let document: DocumentMut = contents
        .parse()
        .map_err(|error| format!("设置文件解析失败 {}：{error}", settings_path.display()))?;

    let mut settings = RuntimeSettings::default();
    settings.join_letters =
        RuntimeSettings::parse_join_letters(&toml_string(&document, "join_letters", "known")?)
            .map_err(|error| error.to_string())?;
    settings.letter_words = toml_string_list(&document, "letter_words", &[])?;
    settings.join_spaced_uppercase = toml_bool(
        &document,
        "join_spaced_uppercase",
        settings.join_spaced_uppercase,
    )?;
    settings.remove_fillers = toml_bool(&document, "remove_fillers", false)?;
    settings.number_style = toml_string(&document, "number_style", &settings.number_style)?;
    settings.final_punctuation =
        toml_bool(&document, "final_punctuation", settings.final_punctuation)?;
    // Optional desktop-only passes. A malformed opt-in must not authorize
    // text changes or stop the rest of dictation.
    settings.pause_precompute = toml_bool(&document, "pause_precompute", false).unwrap_or(false);
    settings.speech_repair = toml_bool(&document, "speech_repair", false).unwrap_or(false);
    settings.context_hotwords =
        toml_bool(&document, "context_hotwords", settings.context_hotwords)?;
    settings.context_terms = toml_string_list(&document, "context_terms", &[])?;
    settings.hotwords = old.hotwords;
    settings.letter_hotwords = toml_bool(&document, "letter_hotwords", settings.letter_hotwords)?;
    settings.literal_replacements =
        crate::literal_rules::read(settings_path).map_err(|error| error.to_string())?;
    settings.learning_enabled = toml_bool(&document, "learning_enabled", false)?;
    settings.hotword_score = toml_number(&document, "hotword_score", settings.hotword_score)?;
    Ok((settings, old.corrections))
}

/// Canonical dictation-config location, shared by the main process and the
/// settings window so both read and write the same file. Python parity:
/// `LOCALAPPDATA/LocalDictation/settings.toml` (`settings.py::settings_path`);
/// `LD_SETTINGS_DIR` is a Rust-side test seam; `USERPROFILE`/`HOME` mirrors
/// the Python `Path.home()/".config"` fallback.
///
/// The settings window previously defaulted to `APPDATA/…/settings.json`, a
/// file no other component watched: saving a dictation key in the GUI wrote
/// there while the main process kept watching `LOCALAPPDATA/…/settings.toml`
/// (missing ⇒ mtime `None` ⇒ never reloaded), so the live hook kept the old
/// binding — gate6 acceptance, 2026-12-09.
pub fn settings_path_from(
    ld_settings_dir: Option<&std::path::Path>,
    local_app_data: Option<&std::path::Path>,
    user_profile: Option<&std::path::Path>,
) -> std::path::PathBuf {
    fn non_empty(value: Option<&std::path::Path>) -> Option<&std::path::Path> {
        value.filter(|path| !path.as_os_str().is_empty())
    }
    if let Some(dir) = non_empty(ld_settings_dir) {
        return dir.join("settings.toml");
    }
    if let Some(local) = non_empty(local_app_data) {
        return local.join("LocalDictation").join("settings.toml");
    }
    if let Some(home) = non_empty(user_profile) {
        return home
            .join(".config")
            .join("LocalDictation")
            .join("settings.toml");
    }
    std::path::PathBuf::from("settings.toml")
}

/// Environment-backed wrapper around [`settings_path_from`].
pub fn default_settings_path() -> std::path::PathBuf {
    fn as_path(value: Option<&std::ffi::OsStr>) -> Option<&std::path::Path> {
        value.map(|value| std::path::Path::new(value))
    }
    settings_path_from(
        as_path(std::env::var_os("LD_SETTINGS_DIR").as_deref()),
        as_path(std::env::var_os("LOCALAPPDATA").as_deref()),
        as_path(
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .as_deref(),
        ),
    )
}

/// Read the dictation key binding from `settings.toml` (Python `hotkey` key).
/// A missing file or missing key yields [`DEFAULT_HOTKEY`] (the runtime
/// default, not a fabricated value); a present-but-invalid value yields the
/// shared validation message so the caller can surface it verbatim.
pub fn read_hotkey_binding(settings_path: &Path) -> Result<DictationBinding, String> {
    let Some(_old) = parse_old_config(settings_path).map_err(|error| error.to_string())? else {
        return DictationBinding::parse(DEFAULT_HOTKEY);
    };
    let contents = std::fs::read_to_string(settings_path)
        .map_err(|error| format!("无法读取设置文件 {}：{error}", settings_path.display()))?;
    let contents = contents.strip_prefix('\u{feff}').unwrap_or(&contents);
    let document: DocumentMut = contents
        .parse()
        .map_err(|error| format!("设置文件解析失败 {}：{error}", settings_path.display()))?;
    let raw = toml_string(&document, "hotkey", DEFAULT_HOTKEY)?;
    DictationBinding::parse(&raw)
}

/// Build the live [`RuntimeProfile`] from a settings file and its sibling
/// lexicon database. Same wiring as the Windows binary: settings + manual
/// corrections + `LexiconDb::new(lexicon_path(settings_path))`.
pub fn load_runtime_profile(settings_path: &Path) -> Result<RuntimeProfile, String> {
    let (settings, manual_corrections) = read_runtime_settings(settings_path)?;
    let lexicon = LexiconDb::new(lexicon_path(settings_path));
    RuntimeProfile::build(settings, &lexicon, &manual_corrections)
        .map_err(|error| format!("无法打开本地词库或建立识别配置：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formatting::LetterMode;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct Scratch(std::path::PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let id = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "ld-settings-read-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("scratch root");
            Self(path)
        }

        fn settings(&self, contents: &str) -> std::path::PathBuf {
            let path = self.0.join("settings.toml");
            fs::write(&path, contents).expect("write settings");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn settings_path_is_shared_and_follows_the_python_contract() {
        use super::settings_path_from;
        // LD_SETTINGS_DIR wins and always names settings.toml (test seam).
        assert_eq!(
            settings_path_from(
                Some(Path::new("/tmp/seam")),
                Some(Path::new("/local")),
                None
            ),
            Path::new("/tmp/seam/settings.toml")
        );
        // Otherwise LOCALAPPDATA/LocalDictation/settings.toml (Python parity).
        assert_eq!(
            settings_path_from(None, Some(Path::new("C:/Users/bb/AppData/Local")), None),
            Path::new("C:/Users/bb/AppData/Local/LocalDictation/settings.toml")
        );
        // Then the home fallback, and finally a bare relative name.
        assert_eq!(
            settings_path_from(None, None, Some(Path::new("/home/bb"))),
            Path::new("/home/bb/.config/LocalDictation/settings.toml")
        );
        assert_eq!(
            settings_path_from(None, None, None),
            Path::new("settings.toml")
        );
        // Empty overrides are ignored, never turned into bare names.
        assert_eq!(
            settings_path_from(Some(Path::new("")), Some(Path::new("/local")), None),
            Path::new("/local/LocalDictation/settings.toml")
        );
    }

    #[test]
    fn missing_file_yields_runtime_defaults() {
        let scratch = Scratch::new("missing");
        let path = scratch.0.join("settings.toml");
        let (settings, corrections) = read_runtime_settings(&path).expect("missing ok");
        assert_eq!(
            settings,
            RuntimeSettings {
                learning_enabled: false,
                ..RuntimeSettings::default()
            }
        );
        assert!(corrections.is_empty());
    }

    #[test]
    fn real_nondefault_settings_are_read_key_by_key() {
        let scratch = Scratch::new("nondefault");
        let path = scratch.settings(
            "\
join_letters = \"always\"
letter_words = [\"MAS\", \"MAS\", \"ABC\"]
join_spaced_uppercase = true
number_style = \"arabic\"
final_punctuation = false
context_hotwords = true
pause_precompute = true
speech_repair = true
context_terms = [\"云端\", \"天梯\"]
hotwords = [\"云梯\", \"云梯\"]
letter_hotwords = false
learning_enabled = false
hotword_score = 0.25

[corrections]
\"瑞迪斯\" = \"Redis\"
",
        );
        let (settings, corrections) = read_runtime_settings(&path).expect("read");
        assert_eq!(settings.join_letters, LetterMode::Always);
        // Lists are trimmed and de-duplicated, first occurrence kept.
        assert_eq!(
            settings.letter_words,
            vec!["MAS".to_string(), "ABC".to_string()]
        );
        assert!(settings.join_spaced_uppercase);
        assert_eq!(settings.number_style, "arabic");
        assert!(!settings.final_punctuation);
        assert!(settings.context_hotwords);
        assert!(settings.pause_precompute && settings.speech_repair);
        assert_eq!(
            settings.context_terms,
            vec!["云端".to_string(), "天梯".to_string()]
        );
        assert_eq!(settings.hotwords, vec!["云梯".to_string()]);
        assert!(!settings.letter_hotwords);
        assert!(!settings.learning_enabled);
        assert_eq!(settings.hotword_score, 0.25);
        assert_eq!(
            corrections,
            vec![("瑞迪斯".to_string(), "Redis".to_string())]
        );
    }

    #[test]
    fn absent_keys_keep_their_defaults() {
        let scratch = Scratch::new("absent-keys");
        let path = scratch.settings("hotwords = [\"云梯\"]\n");
        let (settings, corrections) = read_runtime_settings(&path).expect("read");
        assert_eq!(settings.join_letters, LetterMode::Known);
        assert!(settings.letter_words.is_empty());
        assert!(!settings.join_spaced_uppercase);
        assert_eq!(settings.number_style, "math");
        assert!(settings.final_punctuation);
        assert!(!settings.context_hotwords);
        assert!(!settings.pause_precompute && !settings.speech_repair);
        assert!(settings.context_terms.is_empty());
        assert!(settings.letter_hotwords);
        assert!(!settings.learning_enabled);
        assert_eq!(settings.hotword_score, 1.5);
        assert!(corrections.is_empty());
        assert_eq!(settings.hotwords, vec!["云梯".to_string()]);
    }

    #[test]
    fn invalid_values_report_the_validation_message() {
        let scratch = Scratch::new("invalid");
        // `parse_old_config` validates first; its message wins.
        let path = scratch.settings("join_letters = 123\n");
        let error = read_runtime_settings(&path).expect_err("invalid join_letters");
        assert!(
            error.contains("'join_letters' 只能是 off、known 或 always"),
            "unexpected error: {error}"
        );
        let path = scratch.settings("hotword_score = 99.0\n");
        let error = read_runtime_settings(&path).expect_err("out-of-range score");
        assert!(error.contains("hotword_score"), "unexpected error: {error}");
    }

    #[test]
    fn malformed_toml_reports_parse_failure() {
        let scratch = Scratch::new("malformed");
        let path = scratch.settings("join_letters = \n[[broken\n");
        let error = read_runtime_settings(&path).expect_err("malformed");
        assert!(
            error.contains("配置文件解析失败"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn load_runtime_profile_wires_settings_and_lexicon() {
        let scratch = Scratch::new("profile-wiring");
        let path = scratch.settings(
            "\
learning_enabled = true
hotwords = [\"云梯\"]

[corrections]
\"瑞迪斯\" = \"Redis\"
",
        );
        // Seed the sibling lexicon database the way the apps do.
        let db = LexiconDb::new(lexicon_path(&path));
        db.add_hotword("覃海洋", "秦海洋", "", "", "manual", "", "覃海洋", "覃海洋")
            .expect("add entry");
        let profile = load_runtime_profile(&path).expect("build profile");
        // Manual corrections apply through the shared runtime path.
        let formatted = profile.format("用瑞迪斯测试", true, None);
        assert!(
            formatted.contains("Redis"),
            "manual correction not applied: {formatted}"
        );
        // The configured hotwords reach the ASR session terms (code process).
        let terms = profile.session_terms_for_app("用云梯测试", "code.exe");
        assert!(
            terms.iter().any(|term| term == "云梯"),
            "settings hotword missing from session terms: {terms:?}"
        );
    }

    #[test]
    fn load_runtime_profile_without_file_uses_defaults() {
        let scratch = Scratch::new("profile-missing");
        let path = scratch.0.join("settings.toml");
        let profile = load_runtime_profile(&path).expect("default profile");
        // No corrections and no lexicon: only the default final punctuation.
        let formatted = profile.format("用瑞迪斯测试", true, None);
        assert_eq!(formatted, "用瑞迪斯测试。");
    }

    #[test]
    fn read_hotkey_binding_defaults_and_validates() {
        use crate::hotkey_binding::{DictationBinding, INVALID_HOTKEY_MESSAGE};
        let scratch = Scratch::new("hotkey-binding");
        // Missing file: the runtime default, not a fabrication.
        let missing = scratch.0.join("settings.toml");
        assert_eq!(
            read_hotkey_binding(&missing).unwrap(),
            DictationBinding::Mouse5
        );
        // Present file without the key: same default.
        let path = scratch.settings("# comment only\n");
        assert_eq!(
            read_hotkey_binding(&path).unwrap(),
            DictationBinding::Mouse5
        );
        // Canonical and aliased values parse; case-insensitive.
        let path = scratch.settings("hotkey = \"f9\"\n");
        assert_eq!(
            read_hotkey_binding(&path).unwrap(),
            DictationBinding::FunctionKey(9)
        );
        let path = scratch.settings("hotkey = \"right ctrl\"\n");
        assert_eq!(
            read_hotkey_binding(&path).unwrap(),
            DictationBinding::RightCtrl
        );
        // Invalid value: the shared validation message, verbatim.
        let path = scratch.settings("hotkey = \"F13\"\n");
        assert_eq!(
            read_hotkey_binding(&path).unwrap_err(),
            INVALID_HOTKEY_MESSAGE
        );
        // Non-string value: the typed-key error.
        let path = scratch.settings("hotkey = 5\n");
        assert!(read_hotkey_binding(&path)
            .unwrap_err()
            .contains("必须是字符串"));
    }
}
