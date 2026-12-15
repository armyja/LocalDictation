//! Port of the Python legacy-config migration:
//! `personalization.Personalization.__init__` validation +
//! `lexicon_editor.request("migrate_config")` +
//! `settings.clear_manual_corrections` + `settings.initialize_settings`.
//!
//! The old settings file is `settings.toml` (or `settings.json` when the
//! suffix says so). Migration copies `[corrections]` and `hotwords` into the
//! SQLite lexicon, then clears those two keys from the settings file while
//! preserving every other key, table and comment (toml_edit keeps the document
//! model; comments attached to a removed key-value are dropped, exactly like
//! Python's tomlkit `del corrections[key]`).
//!
//! Semantics preserved from CPython:
//! * full `Personalization.__init__` field validation runs BEFORE any write,
//!   so a bad config cannot leave half-migrated data;
//! * a manual correction is skipped when its wrong-span is already a learned
//!   correction (priority: learned beats configured);
//! * hotwords are stripped and de-duplicated keeping first occurrence
//!   (`dict.fromkeys`), and skipped when the term already exists as an entry;
//! * `learning_enabled` falsy (Python truthiness) means the learned set is
//!   empty, so every configured correction migrates;
//! * `clear_manual_corrections` counts removed keys, empties the corrections
//!   table (created only when present) and always sets `hotwords = []`;
//! * `initialize_settings` creates the file from `DEFAULTS` when missing and
//!   converts a legacy `settings.json` sibling into the TOML document;
//! * writes are atomic (temp file + rename, LF newlines).
//!
//! Known divergence (P2 backlog): when `hotwords` is absent, Python's tomlkit
//! appends `hotwords = []` at the document end while toml_edit inserts it at
//! the end of the root key region; the resulting TOML is semantically equal.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use serde_json::Value as JsonValue;
use toml_edit::{DocumentMut, Item, Value as TomlValue};
use unicode_general_category::{get_general_category, GeneralCategory};

use crate::lexicon_store::{LexiconDb, StoreError};

/// Python-compatible defaults with Rust server settings.
pub const DEFAULT_SETTINGS_TOML: &str = r#"# LocalDictation 本地设置。用 UTF-8 保存，修改在空闲时自动加载。
# 字符串放在双引号内；行首的 # 是注释。示例行去掉 # 后才会生效。

# 普通听写键。GUI 支持 MOUSE4、MOUSE5、F1–F12 和 right ctrl。
hotkey = "MOUSE5"
# true：录音时在鼠标附近显示半透明提示动画；false：不显示。
recording_indicator = true
server_enabled = false
server_port = 8766
# 仅在定稿时去掉独立成句、带逗号的填充词。
remove_fillers = false
# 仅保存本地词对用于离线回放。词对仍可能包含个人名称。
save_eval_cases = false
# 录音提示图标的不透明度，范围 0.30–1.00；默认 0.70（即 30% 透明）。
recording_indicator_opacity = 0.70
# hold：按住说话、松开结束；toggle：按一下开始、再按一下结束。
dictation_mode = "hold"
# 开关听写模式下，连续静音达到设定时长后自动结束；默认关闭。
toggle_silence_auto_stop = false
# 自动结束静音阈值，范围 800–10000 毫秒；默认 1200 毫秒。
toggle_silence_ms = 1200
# 选中错词后按此键；默认留空关闭，改为定稿候选条与手改自动学候选。可设为如 "F9"。
correct_hotkey = ""
# true：原生接口读不到选区时，可临时复制文字并恢复系统剪贴板。
selection_clipboard = true
# 按住它说模板口令。留空会关闭此键。启用前应在 [snippets] 中添加模板。
snippet_hotkey = ""

# true：使用原生输入框的附近文字挑选本场热词；false：关闭上下文加权。
context_hotwords = false
# true：保存主动确认的纠错并应用个人词库；false：暂停读写个人词库。
learning_enabled = false
# 仅在前文出现时加权的候选。示例：["马龙", "Local Dictation"]。
context_terms = []
# 每次都尝试加权的词。示例：["马龙"]。生僻字若不在词表中，请设置纠错。
hotwords = []
# 热词强度，范围 0.1–5。提高可能造成同音词误识别。
hotword_score = 1.5
# true：规范中文标点附近的空格并在定稿时补句号。
final_punctuation = true
# 数字转写：off 保留汉字；arabic 转成阿拉伯数字；math 另外把加减乘除、等号也转成 + - × ÷ =。
number_style = "math"
# 中文里被拆开的英文单字母：off 不动；known 只拼缩写表里的词（H T M L → HTML）；always 一律拼接。
join_letters = "known"
# true：把剩余空格分开的连续大写单字母也拼起来（X Y Z → XYZ）；false：只按上面的缩写表处理。
join_spaced_uppercase = false
# 追加进缩写表的词，例如 ["KVM", "GitHub"]。
letter_words = []
# true：把缩写表交给解码器，让它直接输出 HTML，而不是先拆成单字母再拼。
letter_hotwords = true

# 松手后继续采音，取回设备尚未交付的最后一点声音。
# 低于这个按住毫秒数算短句，会额外保留一段真实尾音；0 关闭短句补录。
short_hold_ms = 1500
# 短句松手后最多再录多久，最多 5000；检测到安静会提前结束。
tail_grace_ms = 800

[corrections]
# 每行写一条 "错词" = "正确词"。预览和定稿都会应用。
# "秦海洋" = "覃海洋"

[snippets]
# 每行写一条 "口令" = "展开文本"。用 \n 表示换行。仅模板热键会触发。
# "插入日报模板" = "今日完成：\n遇到的问题：\n明日计划："
"#;

/// Result of [`migrate_config`]: entries moved into the lexicon and config
/// keys cleared. Mirrors the Python `(migrated, removed)` counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationOutcome {
    pub migrated: usize,
    pub removed: usize,
}

/// Validated view of the old config, limited to the fields migration uses.
#[derive(Debug, Clone, Default)]
pub struct OldConfig {
    /// `[corrections]` entries in document order (wrong span, replacement).
    pub corrections: Vec<(String, String)>,
    /// `hotwords` stripped and de-duplicated, first occurrence kept.
    pub hotwords: Vec<String>,
    /// `learning_enabled` with Python truthiness (default true).
    pub learning_enabled: bool,
}

pub(crate) fn uses_json(path: &Path) -> bool {
    path.extension()
        .map(|ext| ext.to_string_lossy().to_lowercase() == "json")
        .unwrap_or(false)
}

pub(crate) fn read_text_utf8_sig(path: &Path) -> Result<String, StoreError> {
    let bytes = std::fs::read(path).map_err(StoreError::from)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Ok(text.trim_start_matches('\u{feff}').to_string())
}

/// Python `re` `\\w` approximation: alphanumeric or underscore.
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Python `_allowed_hotword = re.compile(r"[\\w .'-]{2,64}\\Z")` matched
/// against the stripped value.
fn allowed_hotword(value: &str) -> bool {
    let stripped = value.trim();
    let chars: Vec<char> = stripped.chars().collect();
    if chars.len() < 2 || chars.len() > 64 {
        return false;
    }
    chars
        .iter()
        .all(|ch| is_word_char(*ch) || matches!(ch, ' ' | '.' | '\'' | '-'))
}

fn json_truthy(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => false,
        JsonValue::Bool(b) => *b,
        JsonValue::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        JsonValue::String(s) => !s.is_empty(),
        JsonValue::Array(a) => !a.is_empty(),
        JsonValue::Object(o) => !o.is_empty(),
    }
}

fn toml_truthy(value: &TomlValue) -> bool {
    match value {
        TomlValue::Boolean(b) => *b.value(),
        TomlValue::Integer(i) => *i.value() != 0,
        TomlValue::Float(f) => *f.value() != 0.0,
        TomlValue::String(s) => !s.value().is_empty(),
        TomlValue::Array(a) => a.len() != 0,
        TomlValue::Datetime(_) => true,
        _ => true,
    }
}

fn toml_value_as_string(value: &TomlValue) -> Option<String> {
    match value {
        TomlValue::String(s) => Some(s.value().clone()),
        _ => None,
    }
}

fn json_as_string(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn toml_is_bool(value: &TomlValue) -> Option<bool> {
    match value {
        TomlValue::Boolean(b) => Some(*b.value()),
        _ => None,
    }
}

fn json_is_bool(value: &JsonValue) -> Option<bool> {
    match value {
        JsonValue::Bool(b) => Some(*b),
        _ => None,
    }
}

fn toml_is_number(value: &TomlValue) -> Option<f64> {
    match value {
        TomlValue::Integer(i) => Some(*i.value() as f64),
        TomlValue::Float(f) => Some(*f.value()),
        _ => None,
    }
}

fn json_is_number(value: &JsonValue) -> Option<f64> {
    match value {
        JsonValue::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn toml_is_int(value: &TomlValue) -> Option<i64> {
    match value {
        TomlValue::Integer(i) => Some(*i.value()),
        _ => None,
    }
}

fn json_is_int(value: &JsonValue) -> Option<i64> {
    match value {
        JsonValue::Number(n) => n.as_i64(),
        _ => None,
    }
}

fn store_error(message: &str) -> StoreError {
    StoreError(message.to_string())
}

/// Parse and fully validate the old settings file. `Ok(None)` when the file
/// is absent. Every validation mirrors `Personalization.__init__` and raises
/// the same message, so a bad config fails before any write.
pub fn parse_old_config(path: &Path) -> Result<Option<OldConfig>, StoreError> {
    if !path.is_file() {
        return Ok(None);
    }
    let text = read_text_utf8_sig(path)?;
    if uses_json(path) {
        let value: JsonValue = serde_json::from_str(&text)
            .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
        let obj = match &value {
            JsonValue::Object(o) => o,
            _ => return Err(store_error("配置文件必须包含键值设置")),
        };
        let get = |key: &str| obj.get(key);
        return validate_old_config_json(get);
    }
    let doc: DocumentMut = text
        .parse()
        .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
    let table = doc.as_table();
    let get = |key: &str| table.get(key);
    validate_old_config_toml(get)
}

fn validate_old_config_toml<'a, F>(get: F) -> Result<Option<OldConfig>, StoreError>
where
    F: Fn(&str) -> Option<&'a Item>,
{
    // hotkey
    let hotkey = match get("hotkey") {
        None => "MOUSE5".to_string(),
        Some(item) => match toml_value_as_string(&item_as_value(item)?) {
            Some(s) => s.trim().to_string(),
            None => return Err(store_error("'hotkey' 必须是字符串")),
        },
    };
    if hotkey.is_empty() {
        return Err(store_error("普通听写热键不能为空"));
    }
    // recording_indicator bool
    if let Some(item) = get("recording_indicator") {
        if toml_is_bool(&item_as_value(item)?).is_none() {
            return Err(store_error("'recording_indicator' 必须是布尔值"));
        }
    }
    // recording_indicator_opacity 0.30..=1.00
    if let Some(item) = get("recording_indicator_opacity") {
        match toml_is_number(&item_as_value(item)?) {
            Some(f) if (0.30..=1.00).contains(&f) => {}
            Some(_) => {
                return Err(store_error(
                    "'recording_indicator_opacity' 必须在 0.30 到 1.00 之间",
                ))
            }
            None => {
                return Err(store_error(
                    "'recording_indicator_opacity' 必须在 0.30 到 1.00 之间",
                ))
            }
        }
    }
    // dictation_mode
    if let Some(item) = get("dictation_mode") {
        match toml_value_as_string(&item_as_value(item)?) {
            Some(s) if s == "hold" || s == "toggle" => {}
            _ => return Err(store_error("'dictation_mode' 只能是 hold 或 toggle")),
        }
    }
    // toggle_silence_auto_stop bool
    if let Some(item) = get("toggle_silence_auto_stop") {
        if toml_is_bool(&item_as_value(item)?).is_none() {
            return Err(store_error("'toggle_silence_auto_stop' 必须是布尔值"));
        }
    }
    // toggle_silence_ms int 800..=10000
    if let Some(item) = get("toggle_silence_ms") {
        match toml_is_int(&item_as_value(item)?) {
            Some(i) if (800..=10000).contains(&i) => {}
            _ => {
                return Err(store_error(
                    "'toggle_silence_ms' 必须是 800 到 10000 之间的毫秒整数",
                ))
            }
        }
    }
    // correct_hotkey / snippet_hotkey strings
    for key in ["correct_hotkey", "snippet_hotkey"] {
        if let Some(item) = get(key) {
            if toml_value_as_string(&item_as_value(item)?).is_none() {
                return Err(store_error(&format!("'{key}' 必须是字符串")));
            }
        }
    }
    // number_style
    if let Some(item) = get("number_style") {
        match toml_value_as_string(&item_as_value(item)?) {
            Some(s) if s == "off" || s == "arabic" || s == "math" => {}
            _ => return Err(store_error("'number_style' 只能是 off、arabic 或 math")),
        }
    }
    // join_letters
    if let Some(item) = get("join_letters") {
        match toml_value_as_string(&item_as_value(item)?) {
            Some(s) if s == "off" || s == "known" || s == "always" => {}
            _ => return Err(store_error("'join_letters' 只能是 off、known 或 always")),
        }
    }
    // letter_words terms
    if let Some(item) = get("letter_words") {
        validate_terms_toml(item, "letter_words")?;
    }
    // short_hold_ms / tail_grace_ms milliseconds 0..=5000
    for (key, _default) in [("short_hold_ms", 1500i64), ("tail_grace_ms", 800)] {
        if let Some(item) = get(key) {
            match toml_is_int(&item_as_value(item)?) {
                Some(i) if (0..=5000).contains(&i) => {}
                _ => {
                    return Err(store_error(&format!(
                        "'{key}' 必须是 0 到 5000 之间的毫秒整数"
                    )))
                }
            }
        }
    }
    // hotword_score 0.1..=5
    if let Some(item) = get("hotword_score") {
        match toml_is_number(&item_as_value(item)?) {
            Some(f) if (0.1..=5.0).contains(&f) => {}
            _ => return Err(store_error("'hotword_score' must be between 0.1 and 5")),
        }
    }
    // bool group: context_hotwords, final_punctuation, selection_clipboard,
    // letter_hotwords, learning_enabled, join_spaced_uppercase
    for key in [
        "context_hotwords",
        "final_punctuation",
        "selection_clipboard",
        "letter_hotwords",
        "learning_enabled",
        "join_spaced_uppercase",
    ] {
        if let Some(item) = get(key) {
            if toml_is_bool(&item_as_value(item)?).is_none() {
                return Err(store_error("相关开关设置必须是布尔值"));
            }
        }
    }
    // hotwords / context_terms
    let mut hotwords = Vec::new();
    if let Some(item) = get("hotwords") {
        hotwords = validate_terms_toml(item, "hotwords")?;
    }
    if let Some(item) = get("context_terms") {
        validate_terms_toml(item, "context_terms")?;
    }
    // corrections mapping
    let mut corrections = Vec::new();
    if let Some(item) = get("corrections") {
        corrections = validate_mapping_toml(item, "corrections")?;
    }
    // snippets mapping + trigger uniqueness + control chars
    if let Some(item) = get("snippets") {
        let pairs = validate_mapping_toml(item, "snippets")?;
        let mut seen: HashSet<String> = HashSet::new();
        for (key, text) in pairs {
            let trigger = crate::voice_settings::normalize_trigger(&key);
            if trigger.is_empty()
                || !seen.insert(trigger.clone())
                || !crate::voice_settings::valid_template_body(&text)
            {
                return Err(store_error(
                    "Snippet triggers must be unique and contents may contain only text and line breaks",
                ));
            }
        }
    }
    // learning_enabled truthiness (Python truthiness; tables are non-empty)
    let learning_enabled = match get("learning_enabled") {
        Some(Item::Value(v)) => toml_truthy(v),
        Some(Item::Table(t)) => !t.is_empty(),
        Some(Item::ArrayOfTables(a)) => !a.is_empty(),
        Some(Item::None) | None => true,
    };
    Ok(Some(OldConfig {
        corrections,
        hotwords,
        learning_enabled,
    }))
}

fn item_as_value(item: &Item) -> Result<TomlValue, StoreError> {
    match item {
        Item::Value(v) => Ok(v.clone()),
        Item::Table(_) | Item::ArrayOfTables(_) | Item::None => Err(store_error("配置值类型无效")),
    }
}

fn validate_terms_toml(item: &Item, key: &str) -> Result<Vec<String>, StoreError> {
    let Item::Value(TomlValue::Array(array)) = item else {
        return Err(store_error(&format!(
            "'{key}' must be a list of words or phrases"
        )));
    };
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entry in array.iter() {
        let TomlValue::String(s) = entry else {
            return Err(store_error(&format!(
                "'{key}' must be a list of words or phrases"
            )));
        };
        let stripped = s.value().trim();
        if !allowed_hotword(stripped) {
            return Err(store_error(&format!(
                "'{key}' must be a list of words or phrases"
            )));
        }
        if seen.insert(stripped.to_string()) {
            out.push(stripped.to_string());
        }
    }
    Ok(out)
}

fn validate_mapping_toml(item: &Item, key: &str) -> Result<Vec<(String, String)>, StoreError> {
    let Some(table) = item.as_table_like() else {
        return Err(store_error(&format!(
            "'{key}' must map nonempty strings to nonempty strings"
        )));
    };
    let mut out = Vec::new();
    for (k, v) in table.iter() {
        let value_str = match v {
            Item::Value(TomlValue::String(sv)) => sv.value().clone(),
            _ => {
                return Err(store_error(&format!(
                    "'{key}' must map nonempty strings to nonempty strings"
                )))
            }
        };
        if k.trim().is_empty()
            || value_str.is_empty()
            || (key != "snippets" && value_str.trim().is_empty())
        {
            return Err(store_error(&format!(
                "'{key}' must map nonempty strings to nonempty strings"
            )));
        }
        out.push((k.to_string(), value_str));
    }
    Ok(out)
}

fn validate_old_config_json<'a, F>(get: F) -> Result<Option<OldConfig>, StoreError>
where
    F: Fn(&str) -> Option<&'a JsonValue>,
{
    let hotkey = match get("hotkey") {
        None => "MOUSE5".to_string(),
        Some(v) => match json_as_string(v) {
            Some(s) => s.trim().to_string(),
            None => return Err(store_error("'hotkey' 必须是字符串")),
        },
    };
    if hotkey.is_empty() {
        return Err(store_error("普通听写热键不能为空"));
    }
    if let Some(v) = get("recording_indicator") {
        if json_is_bool(v).is_none() {
            return Err(store_error("'recording_indicator' 必须是布尔值"));
        }
    }
    if let Some(v) = get("recording_indicator_opacity") {
        match json_is_number(v) {
            Some(f) if (0.30..=1.00).contains(&f) => {}
            _ => {
                return Err(store_error(
                    "'recording_indicator_opacity' 必须在 0.30 到 1.00 之间",
                ))
            }
        }
    }
    if let Some(v) = get("dictation_mode") {
        match json_as_string(v) {
            Some(s) if s == "hold" || s == "toggle" => {}
            _ => return Err(store_error("'dictation_mode' 只能是 hold 或 toggle")),
        }
    }
    if let Some(v) = get("toggle_silence_auto_stop") {
        if json_is_bool(v).is_none() {
            return Err(store_error("'toggle_silence_auto_stop' 必须是布尔值"));
        }
    }
    if let Some(v) = get("toggle_silence_ms") {
        match json_is_int(v) {
            Some(i) if (800..=10000).contains(&i) => {}
            _ => {
                return Err(store_error(
                    "'toggle_silence_ms' 必须是 800 到 10000 之间的毫秒整数",
                ))
            }
        }
    }
    for key in ["correct_hotkey", "snippet_hotkey"] {
        if let Some(v) = get(key) {
            if json_as_string(v).is_none() {
                return Err(store_error(&format!("'{key}' 必须是字符串")));
            }
        }
    }
    if let Some(v) = get("number_style") {
        match json_as_string(v) {
            Some(s) if s == "off" || s == "arabic" || s == "math" => {}
            _ => return Err(store_error("'number_style' 只能是 off、arabic 或 math")),
        }
    }
    if let Some(v) = get("join_letters") {
        match json_as_string(v) {
            Some(s) if s == "off" || s == "known" || s == "always" => {}
            _ => return Err(store_error("'join_letters' 只能是 off、known 或 always")),
        }
    }
    if let Some(v) = get("letter_words") {
        validate_terms_json(v, "letter_words")?;
    }
    for (key, _default) in [("short_hold_ms", 1500i64), ("tail_grace_ms", 800)] {
        if let Some(v) = get(key) {
            match json_is_int(v) {
                Some(i) if (0..=5000).contains(&i) => {}
                _ => {
                    return Err(store_error(&format!(
                        "'{key}' 必须是 0 到 5000 之间的毫秒整数"
                    )))
                }
            }
        }
    }
    if let Some(v) = get("hotword_score") {
        match json_is_number(v) {
            Some(f) if (0.1..=5.0).contains(&f) => {}
            _ => return Err(store_error("'hotword_score' must be between 0.1 and 5")),
        }
    }
    for key in [
        "context_hotwords",
        "final_punctuation",
        "selection_clipboard",
        "letter_hotwords",
        "learning_enabled",
        "join_spaced_uppercase",
    ] {
        if let Some(v) = get(key) {
            if json_is_bool(v).is_none() {
                return Err(store_error("相关开关设置必须是布尔值"));
            }
        }
    }
    let mut hotwords = Vec::new();
    if let Some(v) = get("hotwords") {
        hotwords = validate_terms_json(v, "hotwords")?;
    }
    if let Some(v) = get("context_terms") {
        validate_terms_json(v, "context_terms")?;
    }
    let mut corrections = Vec::new();
    if let Some(v) = get("corrections") {
        corrections = validate_mapping_json(v, "corrections")?;
    }
    if let Some(v) = get("snippets") {
        let pairs = validate_mapping_json(v, "snippets")?;
        let mut seen: HashSet<String> = HashSet::new();
        for (key, text) in pairs {
            let trigger = crate::voice_settings::normalize_trigger(&key);
            if trigger.is_empty()
                || !seen.insert(trigger)
                || !crate::voice_settings::valid_template_body(&text)
            {
                return Err(store_error(
                    "Snippet triggers must be unique and contents may contain only text and line breaks",
                ));
            }
        }
    }
    let learning_enabled = match get("learning_enabled") {
        Some(v) => json_truthy(v),
        None => true,
    };
    Ok(Some(OldConfig {
        corrections,
        hotwords,
        learning_enabled,
    }))
}

fn validate_terms_json(value: &JsonValue, key: &str) -> Result<Vec<String>, StoreError> {
    let JsonValue::Array(array) = value else {
        return Err(store_error(&format!(
            "'{key}' must be a list of words or phrases"
        )));
    };
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entry in array {
        let Some(s) = json_as_string(entry) else {
            return Err(store_error(&format!(
                "'{key}' must be a list of words or phrases"
            )));
        };
        let stripped = s.trim();
        if !allowed_hotword(stripped) {
            return Err(store_error(&format!(
                "'{key}' must be a list of words or phrases"
            )));
        }
        if seen.insert(stripped.to_string()) {
            out.push(stripped.to_string());
        }
    }
    Ok(out)
}

fn validate_mapping_json(
    value: &JsonValue,
    key: &str,
) -> Result<Vec<(String, String)>, StoreError> {
    let JsonValue::Object(obj) = value else {
        return Err(store_error(&format!(
            "'{key}' must map nonempty strings to nonempty strings"
        )));
    };
    let mut out = Vec::new();
    for (k, v) in obj {
        let Some(value_str) = json_as_string(v) else {
            return Err(store_error(&format!(
                "'{key}' must map nonempty strings to nonempty strings"
            )));
        };
        if k.trim().is_empty()
            || value_str.is_empty()
            || (key != "snippets" && value_str.trim().is_empty())
        {
            return Err(store_error(&format!(
                "'{key}' must map nonempty strings to nonempty strings"
            )));
        }
        out.push((k.clone(), value_str));
    }
    Ok(out)
}

// A stable sibling survives rename. Never unlink it on unlock: a queued writer
// may already hold a handle to the old inode. The OS releases locks on crash.
pub(crate) fn lock_settings(path: &Path) -> Result<std::fs::File, StoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(sibling(path, ".lock"))?;
    lock.lock()?;
    Ok(lock)
}

fn sibling(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub(crate) fn replace_settings(path: &Path, text: &str) -> Result<(), StoreError> {
    let temp = sibling(path, &format!(".{}.tmp", uuid::Uuid::new_v4()));
    let mut file = std::fs::File::create_new(&temp)?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        #[cfg(test)]
        if std::env::var_os("LD_TEST_PAUSE_RENAME").as_deref() == Some(path.as_os_str()) {
            std::fs::write(sibling(path, ".paused"), "")?;
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temp);
    }
    Ok(result?)
}

// Only retain the last explicitly saved server pair, never credentials,
// templates or dictation text. A missing settings file can then be rebuilt.
pub(crate) fn remember_server(path: &Path, enabled: bool, port: u16) -> Result<(), StoreError> {
    replace_settings(
        &sibling(path, ".server"),
        &serde_json::json!([enabled, port]).to_string(),
    )
}

pub(crate) fn json_to_toml_item(value: &JsonValue) -> Result<Item, StoreError> {
    match value {
        JsonValue::String(s) => Ok(Item::Value(TomlValue::from(s.as_str()))),
        JsonValue::Bool(b) => Ok(Item::Value(TomlValue::from(*b))),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(Item::Value(TomlValue::from(i)))
            } else if let Some(f) = n.as_f64() {
                Ok(Item::Value(TomlValue::from(f)))
            } else {
                Err(store_error("旧 settings.json 数字超出范围"))
            }
        }
        JsonValue::Array(items) => {
            let mut array = toml_edit::Array::new();
            for item in items {
                let value_item = json_to_toml_item(item)?;
                let Item::Value(v) = value_item else {
                    return Err(store_error("旧 settings.json 数组项无效"));
                };
                array.push(v);
            }
            Ok(Item::Value(TomlValue::Array(array)))
        }
        JsonValue::Object(obj) => {
            let mut table = toml_edit::InlineTable::new();
            for (k, v) in obj {
                let value_item = json_to_toml_item(v)?;
                let Item::Value(v) = value_item else {
                    return Err(store_error("旧 settings.json 对象项无效"));
                };
                table.insert(k.clone(), v);
            }
            Ok(Item::Value(TomlValue::InlineTable(table)))
        }
        JsonValue::Null => Err(store_error("旧 settings.json 含 null 值")),
    }
}

/// Port of `settings.initialize_settings`: create the settings file from
/// `DEFAULTS` when missing, converting a legacy `settings.json` sibling.
pub(crate) fn initialize_settings(path: &Path) -> Result<(), StoreError> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(StoreError::from)?;
    }
    let mut text;
    if uses_json(path) {
        text = "{}\n".to_string();
    } else {
        text = DEFAULT_SETTINGS_TOML.to_string();
        if path
            .file_name()
            .map(|n| n == "settings.toml")
            .unwrap_or(false)
        {
            let legacy = path.with_extension("json");
            if legacy.is_file() {
                let old_text = read_text_utf8_sig(&legacy)?;
                let old: JsonValue = serde_json::from_str(&old_text)
                    .map_err(|e| store_error(&format!("旧 settings.json 解析失败：{e}")))?;
                let obj = match &old {
                    JsonValue::Object(o) => o,
                    _ => return Err(store_error("旧 settings.json 必须包含 JSON 对象")),
                };
                let mut document: DocumentMut = DEFAULT_SETTINGS_TOML
                    .parse()
                    .map_err(|e| store_error(&format!("默认配置解析失败：{e}")))?;
                for (key, value) in obj {
                    if !document.contains_key(key.as_str()) {
                        continue;
                    }
                    if (key == "corrections" || key == "snippets") && value.is_object() {
                        let JsonValue::Object(inner) = value else {
                            unreachable!()
                        };
                        if let Some(Item::Table(table)) = document.get_mut(key.as_str()) {
                            for (source, target) in inner {
                                let item = json_to_toml_item(target)?;
                                table.insert(source.as_str(), item);
                            }
                        }
                    } else {
                        let item = json_to_toml_item(value)?;
                        document.insert(key.as_str(), item);
                    }
                }
                text = document.to_string();
            }
        }
    }
    if let Ok(saved) = std::fs::read_to_string(sibling(path, ".server")) {
        if let Ok((enabled, port @ 1..)) = serde_json::from_str::<(bool, u16)>(&saved) {
            if uses_json(path) {
                text = serde_json::json!({"server_enabled":enabled,"server_port":port}).to_string();
            } else {
                let mut doc = text
                    .parse::<DocumentMut>()
                    .map_err(|e| store_error(&e.to_string()))?;
                doc["server_enabled"] = toml_edit::value(enabled);
                doc["server_port"] = toml_edit::value(i64::from(port));
                text = doc.to_string();
            }
        }
    }
    replace_settings(path, &text)
}

/// Port of `settings.clear_manual_corrections`. Returns the number of removed
/// config entries. The corrections table is emptied in place (created only
/// when present); `hotwords` is always set to `[]` when `clear_hotwords`.
pub fn clear_manual_corrections(path: &Path, clear_hotwords: bool) -> Result<usize, StoreError> {
    let _lock = lock_settings(path)?;
    clear_locked(path, clear_hotwords)
}

fn clear_locked(path: &Path, clear_hotwords: bool) -> Result<usize, StoreError> {
    initialize_settings(path)?;
    if uses_json(path) {
        let text = read_text_utf8_sig(path)?;
        let mut document: JsonValue = serde_json::from_str(&text)
            .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
        let mut removed = 0usize;
        if let JsonValue::Object(obj) = &document {
            if let Some(v) = obj.get("corrections") {
                if let JsonValue::Object(inner) = v {
                    removed += inner.len();
                }
            }
        }
        let obj = document
            .as_object_mut()
            .ok_or_else(|| store_error("配置文件必须包含键值设置"))?;
        obj.insert(
            "corrections".to_string(),
            JsonValue::Object(Vec::new().into_iter().collect()),
        );
        if clear_hotwords {
            if let Some(v) = obj.get("hotwords") {
                if let JsonValue::Array(inner) = v {
                    removed += inner.len();
                }
            }
            obj.insert("hotwords".to_string(), JsonValue::Array(Vec::new()));
        }
        let mut text = serde_json::to_string_pretty(&document)
            .map_err(|e| store_error(&format!("配置序列化失败：{e}")))?;
        text.push('\n');
        replace_settings(path, &text)?;
        return Ok(removed);
    }
    let text = read_text_utf8_sig(path)?;
    let mut document: DocumentMut = text
        .parse()
        .map_err(|e| store_error(&format!("配置文件解析失败：{e}")))?;
    let mut removed = 0usize;
    if let Some(Item::Table(table)) = document.get("corrections") {
        removed += table.iter().count();
    }
    if let Some(Item::Table(table)) = document.get_mut("corrections") {
        let keys: Vec<String> = table.iter().map(|(k, _)| k.to_string()).collect();
        for key in keys {
            table.remove(&key);
        }
    }
    if clear_hotwords {
        // Python's `document["hotwords"] = []` keeps the key's leading
        // comments; toml_edit's `insert` would drop them, so clear the array
        // in place when the key holds an array and only insert when missing
        // or of another type.
        if let Some(Item::Value(TomlValue::Array(array))) = document.get_mut("hotwords") {
            removed += array.len();
            array.clear();
        } else {
            document.insert(
                "hotwords",
                Item::Value(TomlValue::Array(toml_edit::Array::new())),
            );
        }
    }
    replace_settings(path, &document.to_string())?;
    Ok(removed)
}

/// Port of `lexicon_editor.request("migrate_config")`: move configured
/// corrections and hotwords into the SQLite lexicon, then clear them from the
/// settings file. Idempotent: already-learned corrections and existing entries
/// are skipped, and a second run finds nothing to migrate.
pub fn migrate_config(path: &Path, db: &LexiconDb) -> Result<MigrationOutcome, StoreError> {
    let _lock = lock_settings(path)?;
    let Some(config) = parse_old_config(path)? else {
        // No settings file: Python still runs clear_manual_corrections, which
        // initializes the file from DEFAULTS and removes nothing.
        let removed = clear_locked(path, true)?;
        return Ok(MigrationOutcome {
            migrated: 0,
            removed,
        });
    };
    let learned: HashSet<String> = if config.learning_enabled {
        db.load_corrections()?
            .into_iter()
            .map(|(wrong, _)| wrong)
            .collect()
    } else {
        HashSet::new()
    };
    let mut migrated = 0usize;
    for (wrong, right) in &config.corrections {
        if !learned.contains(wrong) {
            db.confirm(wrong, right, "", "settings-migration", "", wrong, right)?;
            migrated += 1;
        }
    }
    let existing: HashSet<String> = db
        .list_entries()?
        .into_iter()
        .map(|entry| entry.term)
        .collect();
    for term in &config.hotwords {
        if !existing.contains(term) {
            db.add_hotword(term, "", "", "", "settings-migration", "", term, term)?;
            migrated += 1;
        }
    }
    let removed = clear_locked(path, true)?;
    Ok(MigrationOutcome { migrated, removed })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "ld-cfg-mig-{}-{}-{}",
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

    fn write_settings(dir: &std::path::Path, name: &str, text: &str) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    const RICH_TOML: &str = "# top comment\nhotkey = \"MOUSE5\"\nhotwords = [\"马龙\", \" 马龙 \", \"Local Dictation\"]\n\n[corrections]\n# attached comment\n\"秦海洋\" = \"覃海洋\"\n\"地底\" = \"心底\"\n\n[other]\nkeep = 1\n";

    #[test]
    fn full_migration_moves_entries_and_clears_config() {
        let dir = temp_dir("full");
        let settings = write_settings(&dir, "settings.toml", RICH_TOML);
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));

        let outcome = migrate_config(&settings, &db).unwrap();
        assert_eq!(outcome.migrated, 4); // 2 corrections + 2 unique hotwords
                                         // Python counts the raw config entries: 2 corrections + 3 raw hotwords
        assert_eq!(outcome.removed, 5);

        // corrections landed in the DB
        let corrections = db.load_corrections().unwrap();
        assert!(corrections.contains(&("秦海洋".to_string(), "覃海洋".to_string())));
        assert!(corrections.contains(&("地底".to_string(), "心底".to_string())));
        // entries exist (hotwords + correction replacements)
        let terms: Vec<String> = db
            .list_entries()
            .unwrap()
            .into_iter()
            .map(|e| e.term)
            .collect();
        assert!(terms.contains(&"覃海洋".to_string()));
        assert!(terms.contains(&"心底".to_string()));
        assert!(terms.contains(&"马龙".to_string()));
        assert!(terms.contains(&"Local Dictation".to_string()));

        // config cleared: corrections table emptied in place, hotwords = []
        let text = std::fs::read_to_string(&settings).unwrap();
        let doc: DocumentMut = text.parse().unwrap();
        if let Some(Item::Table(t)) = doc.get("corrections") {
            assert_eq!(t.iter().count(), 0);
        } else {
            panic!("corrections table should survive (emptied)");
        }
        assert!(text.contains("hotwords = []"));
        // unknown fields and top comment preserved
        assert!(text.contains("# top comment"));
        assert!(text.contains("[other]\nkeep = 1"));
        assert!(text.contains("hotkey = \"MOUSE5\""));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn migration_is_idempotent() {
        let dir = temp_dir("idem");
        let settings = write_settings(&dir, "settings.toml", RICH_TOML);
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));

        let first = migrate_config(&settings, &db).unwrap();
        assert_eq!(first.migrated, 4);
        let second = migrate_config(&settings, &db).unwrap();
        assert_eq!(second.migrated, 0);
        assert_eq!(second.removed, 0); // hotwords now empty, corrections empty
        let terms: Vec<String> = db
            .list_entries()
            .unwrap()
            .into_iter()
            .map(|e| e.term)
            .collect();
        assert_eq!(terms.iter().filter(|t| *t == "马龙").count(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_config_creates_defaults_without_migrating() {
        let dir = temp_dir("missing");
        let settings = dir.join("settings.toml");
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));

        let outcome = migrate_config(&settings, &db).unwrap();
        assert_eq!(outcome.migrated, 0);
        assert_eq!(outcome.removed, 0);
        let text = std::fs::read_to_string(&settings).unwrap();
        assert_eq!(text, DEFAULT_SETTINGS_TOML);
        assert!(db.list_entries().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_toml_fails_before_any_write() {
        let dir = temp_dir("bad");
        let settings = write_settings(&dir, "settings.toml", "hotkey = [unclosed\n");
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));

        let err = migrate_config(&settings, &db).unwrap_err();
        assert!(err.0.contains("配置文件解析失败"));
        // no half-migrated data: the DB was never created
        assert!(!dir.join("x.lexicon.sqlite3").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_field_values_mirror_python_messages() {
        let dir = temp_dir("fields");
        let cases = [
            ("hotkey = 5\n", "'hotkey' 必须是字符串"),
            ("hotkey = \"  \"\n", "普通听写热键不能为空"),
            (
                "toggle_silence_ms = 500\n",
                "'toggle_silence_ms' 必须是 800 到 10000 之间的毫秒整数",
            ),
            (
                "dictation_mode = \"push\"\n",
                "'dictation_mode' 只能是 hold 或 toggle",
            ),
            (
                "number_style = \"xx\"\n",
                "'number_style' 只能是 off、arabic 或 math",
            ),
            (
                "join_letters = \"xx\"\n",
                "'join_letters' 只能是 off、known 或 always",
            ),
            (
                "hotword_score = 9\n",
                "'hotword_score' must be between 0.1 and 5",
            ),
            ("learning_enabled = \"yes\"\n", "相关开关设置必须是布尔值"),
            (
                "hotwords = [\"a\"]\n",
                "'hotwords' must be a list of words or phrases",
            ),
            (
                "corrections = \"x\"\n",
                "'corrections' must map nonempty strings to nonempty strings",
            ),
            (
                "short_hold_ms = 9000\n",
                "'short_hold_ms' 必须是 0 到 5000 之间的毫秒整数",
            ),
        ];
        for (text, message) in cases {
            let settings = write_settings(&dir, "settings.toml", text);
            let db =
                LexiconDb::new(&dir.join(format!("x{}-{}.sqlite3", text.len(), message.len())));
            let err = migrate_config(&settings, &db).unwrap_err();
            assert_eq!(err.0, message, "for config {text:?}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn learned_correction_takes_priority_over_configured() {
        let dir = temp_dir("priority");
        let settings = write_settings(
            &dir,
            "settings.toml",
            "hotkey = \"MOUSE5\"\n\n[corrections]\n\"秦海洋\" = \"覃海洋\"\n\"新错\" = \"新正\"\n",
        );
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));
        // 秦海洋 already learned (different replacement): configured one is skipped
        db.confirm("秦海洋", "旧覃", "", "manual", "", "", "")
            .unwrap();

        let outcome = migrate_config(&settings, &db).unwrap();
        assert_eq!(outcome.migrated, 1); // only 新错
        let corrections = db.load_corrections().unwrap();
        // the learned value wins; the configured value did not overwrite it
        assert!(corrections.contains(&("秦海洋".to_string(), "旧覃".to_string())));
        assert!(corrections.contains(&("新错".to_string(), "新正".to_string())));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn existing_entry_hotword_is_skipped() {
        let dir = temp_dir("existing");
        let settings = write_settings(
            &dir,
            "settings.toml",
            "hotkey = \"MOUSE5\"\nhotwords = [\"马龙\"]\n",
        );
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));
        db.add_hotword("马龙", "", "", "", "manual", "", "", "")
            .unwrap();

        let outcome = migrate_config(&settings, &db).unwrap();
        assert_eq!(outcome.migrated, 0);
        assert_eq!(outcome.removed, 1); // still cleared from config
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn hotwords_are_stripped_and_deduplicated() {
        let dir = temp_dir("dedup");
        let settings = write_settings(
            &dir,
            "settings.toml",
            "hotkey = \"MOUSE5\"\nhotwords = [\"马龙\", \" 马龙 \", \"马龙\", \"Local Dictation\"]\n",
        );
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));

        let outcome = migrate_config(&settings, &db).unwrap();
        assert_eq!(outcome.migrated, 2); // 2 unique after strip+dedup
        let terms: Vec<String> = db
            .list_entries()
            .unwrap()
            .into_iter()
            .map(|e| e.term)
            .collect();
        assert_eq!(terms.iter().filter(|t| *t == "马龙").count(), 1);
        assert!(terms.contains(&"Local Dictation".to_string()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn learning_disabled_migrates_every_configured_correction() {
        let dir = temp_dir("nolearn");
        let settings = write_settings(
            &dir,
            "settings.toml",
            "hotkey = \"MOUSE5\"\nlearning_enabled = false\n\n[corrections]\n\"秦海洋\" = \"覃海洋\"\n",
        );
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));
        db.confirm("秦海洋", "旧覃", "", "manual", "", "", "")
            .unwrap();

        // learning_enabled false -> learned set empty -> configured wins
        let outcome = migrate_config(&settings, &db).unwrap();
        assert_eq!(outcome.migrated, 1);
        let corrections = db.load_corrections().unwrap();
        assert!(corrections.contains(&("秦海洋".to_string(), "覃海洋".to_string())));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn json_settings_variant_migrates_and_clears() {
        let dir = temp_dir("json");
        let settings = write_settings(
            &dir,
            "settings.json",
            "{\"hotkey\": \"MOUSE5\", \"hotwords\": [\"马龙\"], \"corrections\": {\"秦海洋\": \"覃海洋\"}, \"keep\": 7}\n",
        );
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));

        let outcome = migrate_config(&settings, &db).unwrap();
        assert_eq!(outcome.migrated, 2);
        assert_eq!(outcome.removed, 2);

        let text = std::fs::read_to_string(&settings).unwrap();
        let value: JsonValue = serde_json::from_str(&text).unwrap();
        let obj = value.as_object().unwrap();
        assert_eq!(
            obj.get("corrections"),
            Some(&JsonValue::Object(Vec::new().into_iter().collect()))
        );
        assert_eq!(obj.get("hotwords"), Some(&JsonValue::Array(Vec::new())));
        assert_eq!(obj.get("keep"), Some(&serde_json::json!(7))); // unknown field kept
        let terms: Vec<String> = db
            .list_entries()
            .unwrap()
            .into_iter()
            .map(|e| e.term)
            .collect();
        assert!(terms.contains(&"覃海洋".to_string()));
        assert!(terms.contains(&"马龙".to_string()));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn legacy_json_is_converted_then_cleared_like_python() {
        // Faithful Python behaviour: when settings.toml is missing but a legacy
        // settings.json sibling exists, initialize_settings converts the JSON
        // into the TOML defaults (corrections/snippets entries included) and
        // clear_manual_corrections then removes them (removed counts them)
        // without migrating them into the DB (the profile read an empty config).
        let dir = temp_dir("legacy");
        let legacy = write_settings(
            &dir,
            "settings.json",
            "{\"hotkey\": \"MOUSE5\", \"hotwords\": [\"马龙\"], \"corrections\": {\"秦海洋\": \"覃海洋\"}}\n",
        );
        let settings = dir.join("settings.toml");
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));

        let outcome = migrate_config(&settings, &db).unwrap();
        assert_eq!(outcome.migrated, 0);
        assert_eq!(outcome.removed, 2); // converted corrections + hotwords cleared
        let text = std::fs::read_to_string(&settings).unwrap();
        assert!(text.contains("hotwords = []"));
        let doc: DocumentMut = text.parse().unwrap();
        if let Some(Item::Table(t)) = doc.get("corrections") {
            assert_eq!(t.iter().count(), 0);
        }
        assert!(db.list_entries().unwrap().is_empty());
        assert!(legacy.is_file()); // original legacy file untouched
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn snippet_validation_matches_python() {
        let dir = temp_dir("snippets");
        // duplicate triggers after NFKC+casefold+alnum strip
        let settings = write_settings(
            &dir,
            "settings.toml",
            "hotkey = \"MOUSE5\"\n\n[snippets]\n\"日报 A\" = \"x\"\n\"日报a\" = \"y\"\n",
        );
        let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));
        let err = migrate_config(&settings, &db).unwrap_err();
        assert_eq!(
            err.0,
            "Snippet triggers must be unique and contents may contain only text and line breaks"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn allowed_hotword_pattern_matches_python() {
        assert!(allowed_hotword("ab"));
        assert!(allowed_hotword("Local Dictation"));
        assert!(allowed_hotword("a-b.c'd"));
        assert!(allowed_hotword("马龙"));
        assert!(!allowed_hotword("a")); // too short
        assert!(!allowed_hotword(""));
        assert!(!allowed_hotword(&"x".repeat(65))); // too long
        assert!(!allowed_hotword("a!")); // disallowed char
        assert!(!allowed_hotword("a\tb")); // tab disallowed
    }
}

#[test]
fn killed_writer_preserves_previous_document_and_releases_lock() {
    if let Some(path) = std::env::var_os("LD_TEST_PAUSE_RENAME") {
        clear_manual_corrections(Path::new(&path), true).unwrap();
        return;
    }
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("settings.toml");
    let old = "hotwords = [\"sample\"]";
    std::fs::write(&path, old).unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "config_migration::killed_writer_preserves_previous_document_and_releases_lock",
        ])
        .env("LD_TEST_PAUSE_RENAME", &path)
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !sibling(&path, ".paused").exists() && start.elapsed().as_secs() < 10 {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(sibling(&path, ".paused").exists());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
    clear_manual_corrections(&path, true).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}
