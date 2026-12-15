//! Literal text substitutions preserve each space typed into the editor.

use std::collections::BTreeMap;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table};

use crate::config_migration::{initialize_settings, read_text_utf8_sig, replace_settings};
use crate::lexicon_store::StoreError;

const TABLE: &str = "literal_replacements";

pub fn read(path: &Path) -> Result<BTreeMap<String, String>, StoreError> {
    if !path.is_file() {
        return Ok(BTreeMap::new());
    }
    let document = read_document(path)?;
    let Some(item) = document.get(TABLE) else {
        return Ok(BTreeMap::new());
    };
    item.as_table_like()
        .ok_or_else(|| StoreError("文本替换配置必须是表格".into()))?
        .iter()
        .map(|(source, text)| {
            text.as_str()
                .map(|text| (source.to_string(), text.to_string()))
                .ok_or_else(|| StoreError("替换结果必须是文字".into()))
        })
        .collect()
}

fn read_document(path: &Path) -> Result<DocumentMut, StoreError> {
    read_text_utf8_sig(path)?
        .parse()
        .map_err(|error| StoreError(format!("设置文件解析失败：{error}")))
}

pub fn save(path: &Path, source: &str, result: Option<&str>) -> Result<(), StoreError> {
    if source.is_empty() || source.chars().any(char::is_control) {
        return Err(StoreError("原文不能为空，也不能包含换行或控制字符".into()));
    }
    if result.is_some_and(|result| result.chars().any(char::is_control)) {
        return Err(StoreError("替换结果不能包含换行或控制字符".into()));
    }
    let _lock = crate::config_migration::lock_settings(path)?;
    initialize_settings(path)?;
    let mut document = read_document(path)?;
    if !document.contains_key(TABLE) {
        document.insert(TABLE, Item::Table(Table::new()));
    }
    let rules = document[TABLE]
        .as_table_like_mut()
        .ok_or_else(|| StoreError("文本替换配置必须是表格".into()))?;
    if let Some(result) = result {
        rules.insert(source, toml_edit::value(result));
    } else {
        rules.remove(source);
    }
    replace_settings(path, &document.to_string())
}

pub(crate) fn apply(
    text: &str,
    rules: &BTreeMap<String, String>,
    on_match: &mut Option<&mut dyn FnMut(&str, &str)>,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut remaining = text;
    while !remaining.is_empty() {
        if let Some((source, result)) = rules
            .iter()
            .filter(|(source, _)| !source.is_empty() && remaining.starts_with(source.as_str()))
            .max_by_key(|(source, _)| source.len())
        {
            out.push_str(result);
            if let Some(report) = on_match.as_deref_mut() {
                report(source, result);
            }
            remaining = &remaining[source.len()..];
        } else {
            let ch = remaining.chars().next().expect("nonempty input");
            out.push(ch);
            remaining = &remaining[ch.len_utf8()..];
        }
    }
    out
}

/// Resolve spoken separators between identifier parts while preserving
/// ordinary prose that mentions a dash or a space.
pub(crate) fn spoken_separators(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut remaining = text;
    while let Some(ch) = remaining.chars().next() {
        let after_ch = &remaining[ch.len_utf8()..];
        let separator = match ch {
            '杠' | '槓' | '-' => Some(("-", after_ch)),
            '空' => after_ch.strip_prefix('格').map(|after| (" ", after)),
            _ => None,
        };
        if let Some((replacement, after)) = separator {
            let left = out.trim_end_matches(' ');
            let right = after.trim_start_matches(' ');
            let left_token = left
                .rsplit(|ch: char| !ch.is_ascii_alphanumeric())
                .next()
                .unwrap_or("");
            let right_token = right
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .next()
                .unwrap_or("");
            let digits =
                |token: &str| !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_digit());
            let identifier = |token: &str| {
                token.len() >= 2
                    && token.bytes().any(|byte| byte.is_ascii_uppercase())
                    && token
                        .bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            };
            let identifier_parts = !left_token.is_empty()
                && !right_token.is_empty()
                && (identifier(left_token) || identifier(right_token));
            let spoken_numeric_separator = ch != '-' && digits(left_token) && digits(right_token);
            if identifier_parts || spoken_numeric_separator {
                out.truncate(left.len());
                out.push_str(replacement);
                remaining = right;
                continue;
            }
        }
        out.push(ch);
        remaining = after_ch;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_rules_keep_edge_spaces_and_allow_a_single_space_result() {
        let dir = std::env::temp_dir().join(format!(
            "ld-literal-rules-{}",
            crate::utterance_store::next_uuid_hex()
        ));
        let path = dir.join("settings.toml");
        save(&path, " - ", Some("-")).unwrap();
        save(&path, " 空格 ", Some(" ")).unwrap();
        let rules = read(&path).unwrap();
        assert_eq!(rules.get(" 空格 ").map(String::as_str), Some(" "));
        assert_eq!(
            apply("ABC - DEF；ABC 空格 123", &rules, &mut None),
            "ABC-DEF；ABC 123"
        );
        save(&path, " - ", None).unwrap();
        assert!(!read(&path).unwrap().contains_key(" - "));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn runtime_profile_formats_the_spoken_examples_with_learning_off() {
        let root = std::env::temp_dir().join(crate::utterance_store::next_uuid_hex());
        let settings_path = root.join("settings.toml");
        save(&settings_path, " 请留空 ", Some(" ")).unwrap();
        let profile = crate::settings_read::load_runtime_profile(&settings_path).unwrap();
        assert!(!profile.learning_enabled());
        for (raw, expected) in [
            ("ABC 杠 DEF", "ABC-DEF"),
            ("ABC 杠 123", "ABC-123"),
            ("567杠1234", "567-1234"),
            ("ABC 空格 123", "ABC 123"),
            ("ABC 请留空 123", "ABC 123"),
        ] {
            assert_eq!(profile.format(raw, true, None), expected);
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn spoken_separators_only_compact_identifier_parts() {
        for (raw, expected) in [
            ("ABC 杠 DEF", "ABC-DEF"),
            ("ABC杠123", "ABC-123"),
            ("ABC 空格 123", "ABC 123"),
            ("ABC - DEF", "ABC-DEF"),
            ("567 杠 1234", "567-1234"),
            ("567 空格 1234", "567 1234"),
            ("567 - 1234", "567 - 1234"),
            ("567 减 1234", "567 减 1234"),
            ("点击空格开始，ABC 空格键", "点击空格开始，ABC 空格键"),
        ] {
            assert_eq!(spoken_separators(raw), expected);
        }
    }
}

#[cfg(test)]
mod concurrency {
    use super::*;

    #[test]
    fn independent_processes_merge_settings() {
        const NAME: &str = "literal_rules::concurrency::independent_processes_merge_settings";
        if let Some(file) = std::env::var_os("LD_MERGE_CHILD") {
            for i in 0..12 {
                save(
                    Path::new(&file),
                    &format!("{}-{i}", std::process::id()),
                    Some("saved"),
                )
                .unwrap();
            }
            return;
        }
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("settings.toml");
        let children: Vec<_> = (0..4)
            .map(|_| {
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", NAME])
                    .env("LD_MERGE_CHILD", &file)
                    .stdout(std::process::Stdio::null())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let results: Vec<_> = children
            .into_iter()
            .map(|mut c| c.wait().unwrap())
            .collect();
        assert!(results.iter().all(|s| s.success()), "{results:?}");
        assert_eq!(read(&file).unwrap().len(), 48);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
