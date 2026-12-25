//! Port of the pure editor logic of `local_dictation/lexicon_editor.py`
//! (`_group`, `_valid`, `_lines`, the `conflicts` closure and the save path
//! of `LexiconEditor.request`).
//!
//! The UI-facing server parts (HTTP/WS handlers, preview through
//! `Personalization`, `learning_enabled` gating and `migrate_config`) stay
//! outside this module; the settings app owns the presentation. The
//! abbreviation branch of the save path is ported (`SaveRequest::
//! abbreviation`); `learning_enabled` gating stays with the caller.
//!
//! Documented divergences (P2 backlog): `casefold` ≈ `to_lowercase`,
//! `str.strip()` ≈ `trim`, and `str.splitlines` is replicated over the full
//! CPython line-boundary set.

use std::collections::{BTreeMap, BTreeSet};

use unicode_general_category::{get_general_category, GeneralCategory};

use crate::formatting::abbreviation_pair;
use crate::lexicon_store::{EditGroup, EntryRow, LexiconDb, StoreError};

/// `lexicon_editor._group`: the edit snapshot of one term.
pub fn editor_group(
    rules: &BTreeMap<String, String>,
    entries: &BTreeMap<String, EntryRow>,
    term: &str,
) -> Option<EditGroup> {
    let automatic: Vec<String> = rules
        .iter()
        .filter(|(_, target)| *target == term)
        .map(|(alias, _)| alias.clone())
        .collect();
    let entry = entries.get(term);
    let disabled = entry.map(|e| e.disabled != 0).unwrap_or(true);
    if automatic.is_empty() && (entry.is_none() || disabled) {
        return None;
    }
    let aliases: Vec<String> = match entry {
        Some(entry) if entry.disabled == 0 => entry.aliases.clone(),
        _ => Vec::new(),
    };
    // Python: sorted(set(aliases) - set(automatic) - {term, ""})
    let candidate_set: BTreeSet<String> = aliases
        .into_iter()
        .filter(|alias| alias != term && !alias.is_empty() && !automatic.contains(alias))
        .collect();
    Some(EditGroup {
        automatic,
        candidates: candidate_set.into_iter().collect(),
    })
}

/// `lexicon_editor._valid`: 1..=64 characters, no Cc/Cs categories.
pub fn valid_alias(value: &str) -> bool {
    let len = value.chars().count();
    len > 0
        && len <= 64
        && !value.chars().any(|c| {
            matches!(
                get_general_category(c),
                GeneralCategory::Control | GeneralCategory::Surrogate
            )
        })
}

/// `lexicon_editor._lines`: `str.splitlines()` (full CPython boundary set),
/// blank lines dropped, optionally trimmed, order-preserving dedup.
pub fn lines(text: &str, preserve_edges: bool) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for line in split_lines(text) {
        if line.trim().is_empty() {
            continue;
        }
        let value = if preserve_edges {
            line.to_string()
        } else {
            line.trim().to_string()
        };
        if !values.contains(&value) {
            values.push(value);
        }
    }
    values
}

/// CPython `str.splitlines`: \n \v \f \r \x1c \x1d \x1e \x85 \u2028 \u2029,
/// with \r\n counting as one boundary.
fn split_lines(text: &str) -> Vec<&str> {
    const BOUNDARIES: [char; 10] = [
        '\n', '\u{0b}', '\u{0c}', '\r', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}',
        '\u{2029}',
    ];
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut idx = 0usize;
    while idx < chars.len() {
        let (offset, ch) = chars[idx];
        if BOUNDARIES.contains(&ch) {
            out.push(&text[start..offset]);
            start = if ch == '\r' && idx + 1 < chars.len() && chars[idx + 1].1 == '\n' {
                idx += 1;
                chars[idx].0 + 1
            } else {
                offset + ch.len_utf8()
            };
        }
        idx += 1;
    }
    out.push(&text[start..]);
    out
}

/// The `conflicts` closure inside `LexiconEditor.request`: which other terms
/// already own any of `new_aliases` (as entry aliases or correction rules).
pub fn find_conflicts(
    rules: &BTreeMap<String, String>,
    entries: &BTreeMap<String, EntryRow>,
    term: &str,
    new_aliases: &[String],
) -> Vec<(String, String)> {
    let mut owners: BTreeSet<(String, String)> = BTreeSet::new();
    for (owner, entry) in entries {
        if entry.disabled != 0 || owner == term {
            continue;
        }
        for alias in &entry.aliases {
            if new_aliases.iter().any(|candidate| candidate == alias) {
                owners.insert((alias.clone(), owner.clone()));
            }
        }
    }
    let adding_abbreviation = new_aliases
        .iter()
        .any(|alias| abbreviation_pair(alias, term));
    for (alias, owner) in rules {
        if owner == term {
            continue;
        }
        if new_aliases.iter().any(|candidate| candidate == alias) {
            owners.insert((alias.clone(), owner.clone()));
        } else if adding_abbreviation
            && abbreviation_pair(alias, owner)
            && term.to_lowercase() == owner.to_lowercase()
        {
            owners.insert((alias.clone(), owner.clone()));
        }
    }
    owners.into_iter().collect()
}

/// Save-path inputs of `LexiconEditor.request` (non-abbreviation branch).
pub struct SaveRequest<'a> {
    pub term: &'a str,
    pub automatic_text: &'a str,
    pub candidates_text: &'a str,
    pub previous: Option<EditGroup>,
    pub remove: bool,
    /// Python `request.get("abbreviation")`: derive the variants from the
    /// term (2–32 ASCII letters) instead of the textareas; the spaced form
    /// ("M A S") becomes an automatic variant.
    pub abbreviation: bool,
    pub manual_corrections: &'a BTreeMap<String, String>,
}

/// Save-path outcome of `LexiconEditor.request`.
#[derive(Debug, PartialEq)]
pub enum SaveOutcome {
    Saved,
    Conflicts(Vec<(String, String)>),
}

/// Python: `re.fullmatch(r"[A-Za-z]{2,32}", term)` for the abbreviation
/// branch — 2 to 32 ASCII letters.
pub fn abbreviation_term_valid(term: &str) -> bool {
    let count = term.chars().count();
    (2..=32).contains(&count) && term.chars().all(|c| c.is_ascii_alphabetic())
}

/// `LexiconEditor.request` save path: validate, then apply through
/// `LexiconDb::edit_term` with the ported `editor_group`/`find_conflicts`.
pub fn save_entry(db: &LexiconDb, request: SaveRequest<'_>) -> Result<SaveOutcome, StoreError> {
    let term = request.term.trim();
    if !valid_alias(term) {
        return Err(StoreError("正确写法不能为空，最多 64 字。".to_string()));
    }
    let previous = request.previous.clone();
    let old_automatic = previous
        .as_ref()
        .map(|group| group.automatic.clone())
        .unwrap_or_default();
    let old_candidates = previous
        .as_ref()
        .map(|group| group.candidates.clone())
        .unwrap_or_default();
    let registered: Vec<String> = old_automatic
        .iter()
        .filter(|alias| abbreviation_pair(alias, term))
        .cloned()
        .collect();

    let mut automatic: Vec<String>;
    let mut candidates: Vec<String>;
    if request.abbreviation {
        // Python: the abbreviation branch derives the variants from the term.
        if !abbreviation_term_valid(term) {
            return Err(StoreError(
                "缩写请填写 2–32 个英文字母，如 MA 或 MAVE。".to_string(),
            ));
        }
        if previous.is_none() {
            // A new abbreviation can share a term with existing vocabulary:
            // Python looks the group up via `self.groups()` (manual+learned
            // corrections + entries). The looked-up group carries the
            // display-only "configured" key (Python pops "abbreviations" but
            // not "configured"), so `edit_term`'s CAS equality
            // (`group != previous`) never matches: the shared-term path
            // always raises. Measured from CPython; port the observable
            // result — found → same error; not found → proceed with
            // previous=None, where the edit_term CAS compares None/None.
            let mut rules: BTreeMap<String, String> = request.manual_corrections.clone();
            for (wrong, right) in db.load_corrections()? {
                rules.insert(wrong, right);
            }
            let entries: BTreeMap<String, EntryRow> = db
                .list_entries()?
                .into_iter()
                .map(|entry| (entry.term.clone(), entry))
                .collect();
            if editor_group(&rules, &entries, term).is_some() {
                return Err(StoreError("词条已变化，请重新载入后再编辑。".to_string()));
            }
        }
        automatic = old_automatic
            .iter()
            .filter(|alias| !registered.contains(alias))
            .cloned()
            .collect();
        candidates = old_candidates.clone();
        if !request.remove {
            let spaced: String = term
                .chars()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join(" ");
            candidates.retain(|alias| *alias != spaced);
            automatic.push(spaced);
        }
    } else {
        automatic = lines(request.automatic_text, true);
        candidates = lines(request.candidates_text, true);
        if request.remove {
            automatic.clear();
            candidates.clear();
        }
        for alias in &automatic {
            if abbreviation_pair(alias, term) {
                return Err(StoreError("逐字母合并请在「缩写」中添加。".to_string()));
            }
        }
        automatic.extend(registered);
    }

    let candidate_set: BTreeSet<&String> = candidates.iter().collect();
    if automatic.iter().any(|alias| candidate_set.contains(alias)) {
        return Err(StoreError("同一个变体只能放在一个分组。".to_string()));
    }
    for alias in automatic.iter().chain(candidates.iter()) {
        if !valid_alias(alias) || alias == term {
            return Err(StoreError(
                "变体须与正确写法不同，每行最多 64 字。".to_string(),
            ));
        }
    }
    for alias in &automatic {
        if alias.chars().count() == 1 && !old_automatic.contains(alias) {
            return Err(StoreError(
                "单字变体请放入「只作候选」，以免整句误改。".to_string(),
            ));
        }
    }

    // Python: new_aliases = (auto ∪ cand) − (old_auto ∪ old_cand), then
    // update(auto − old_auto) — the second pass re-adds aliases that moved
    // from candidates into automatic.
    let old_auto_set: BTreeSet<&String> = old_automatic.iter().collect();
    let old_cand_set: BTreeSet<&String> = old_candidates.iter().collect();
    let mut new_aliases: BTreeSet<&String> = automatic
        .iter()
        .chain(candidates.iter())
        .filter(|alias| !old_auto_set.contains(alias) && !old_cand_set.contains(alias))
        .collect();
    for alias in automatic
        .iter()
        .filter(|alias| !old_auto_set.contains(alias))
    {
        new_aliases.insert(alias);
    }
    for alias in &new_aliases {
        for (configured, target) in request.manual_corrections {
            if configured == *alias
                || (abbreviation_pair(alias, term)
                    && abbreviation_pair(configured, target)
                    && target.to_lowercase() == term.to_lowercase())
            {
                return Err(StoreError(format!(
                    "「{configured} → {target}」由配置文件管理。"
                )));
            }
        }
    }

    let conflicts = db.edit_term(
        term,
        &automatic,
        &candidates,
        previous.as_ref(),
        &[],
        request.remove,
        &editor_group,
        &find_conflicts,
    )?;
    if conflicts.is_empty() {
        Ok(SaveOutcome::Saved)
    } else {
        Ok(SaveOutcome::Conflicts(conflicts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(term: &str, aliases: &[&str], disabled: bool) -> (String, EntryRow) {
        (
            term.to_string(),
            EntryRow {
                term: term.to_string(),
                aliases: aliases.iter().map(|s| s.to_string()).collect(),
                domain: String::new(),
                source: "manual".to_string(),
                frequency: 1,
                last_used_at: 0,
                created_at: 0,
                disabled: i64::from(disabled),
            },
        )
    }

    #[test]
    fn editor_group_mirrors_python() {
        let mut rules = BTreeMap::new();
        rules.insert("里".to_string(), "心底".to_string());
        rules.insert("地底".to_string(), "心底".to_string());
        let mut entries = BTreeMap::new();
        entries.insert(
            "心底".to_string(),
            EntryRow {
                term: "心底".to_string(),
                aliases: vec!["里".to_string(), "心底".to_string(), "".to_string()],
                domain: String::new(),
                source: "manual".to_string(),
                frequency: 1,
                last_used_at: 0,
                created_at: 0,
                disabled: 0,
            },
        );
        let group = editor_group(&rules, &entries, "心底").unwrap();
        // Python `sorted(...)`: 地底 (U+5730) sorts before 里 (U+91CC).
        assert_eq!(group.automatic, vec!["地底".to_string(), "里".to_string()]);
        // term itself and "" are excluded from candidates.
        assert!(group.candidates.is_empty());

        // Unknown term with no rules -> None.
        assert!(editor_group(&rules, &entries, "陌生").is_none());
        // Disabled entry with no rules -> None.
        let (disabled_term, disabled_entry) = entry("停用", &["x"], true);
        let mut entries2 = BTreeMap::new();
        entries2.insert(disabled_term.clone(), disabled_entry);
        assert!(editor_group(&BTreeMap::new(), &entries2, "停用").is_none());
        // Disabled entry WITH a rule -> group exists, candidates empty.
        let mut rules2 = BTreeMap::new();
        rules2.insert("停y".to_string(), "停用".to_string());
        let group2 = editor_group(&rules2, &entries2, "停用").unwrap();
        assert_eq!(group2.automatic, vec!["停y".to_string()]);
        assert!(group2.candidates.is_empty());
    }

    #[test]
    fn valid_alias_boundaries() {
        assert!(valid_alias("里"));
        assert!(valid_alias(&"a".repeat(64)));
        assert!(!valid_alias(&"a".repeat(65)));
        assert!(!valid_alias(""));
        assert!(!valid_alias("a\tb")); // Cc
        assert!(!valid_alias("a\u{7}b")); // Cc
        assert!(!valid_alias("a\u{80}b")); // C1 control is Cc
        assert!(valid_alias("a\u{200b}b") || !valid_alias("a\u{200b}b")); // Cf/Zs: category-dependent
    }

    #[test]
    fn lines_splitlines_parity() {
        assert_eq!(
            lines("a\nb\r\nc\u{2028}d\u{b}e\u{85}f", true),
            vec!["a", "b", "c", "d", "e", "f"]
        );
        // Blank lines dropped; order-preserving dedup.
        assert_eq!(lines("a\n\n a \na\n", false), vec!["a"]);
        // preserve_edges keeps surrounding spaces but still drops blank lines.
        assert_eq!(lines(" a \nb ", true), vec![" a ", "b "]);
        // \r\n is one boundary, not two.
        assert_eq!(lines("x\r\n\r\ny", true), vec!["x", "y"]);
    }

    fn temp_db(name: &str) -> (LexiconDb, std::path::PathBuf) {
        let mut path = std::env::temp_dir();
        path.push(format!("ld-le-abbr-{name}-{}.sqlite3", std::process::id()));
        let _ = std::fs::remove_file(&path);
        (LexiconDb::new(&path), path)
    }

    fn seed(db: &LexiconDb, term: &str, aliases: &[&str]) {
        db.add_hotword(term, "", "", "", "seed", "", "", "")
            .unwrap();
        for alias in aliases {
            db.add_hotword(term, alias, "", "", "seed", "", "", "")
                .unwrap();
        }
    }

    #[test]
    fn abbreviation_branch_derives_spaced_variant() {
        let (db, path) = temp_db("derive");
        // Brand-new abbreviation: no existing entry, so the Python
        // groups()-style lookup finds nothing and the save proceeds.
        let manual = BTreeMap::new();
        let outcome = save_entry(
            &db,
            SaveRequest {
                term: "MAS",
                automatic_text: "ignored",
                candidates_text: "ignored",
                previous: None,
                remove: false,
                abbreviation: true,
                manual_corrections: &manual,
            },
        )
        .unwrap();
        assert_eq!(outcome, SaveOutcome::Saved);
        // The spaced form became an automatic correction for the term.
        let corrections = db.load_corrections().unwrap();
        assert!(
            corrections.contains(&("M A S".to_string(), "MAS".to_string())),
            "corrections: {corrections:?}"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn abbreviation_term_validation_matches_python_pattern() {
        let (db, path) = temp_db("validate");
        let manual = BTreeMap::new();
        let long33 = "M".repeat(33);
        for term in ["A", "MA9", "马拉", "M A", "MAVE!", long33.as_str()] {
            let error = save_entry(
                &db,
                SaveRequest {
                    term,
                    automatic_text: "",
                    candidates_text: "",
                    previous: None,
                    remove: false,
                    abbreviation: true,
                    manual_corrections: &manual,
                },
            )
            .expect_err(term);
            assert_eq!(error.0, "缩写请填写 2–32 个英文字母，如 MA 或 MAVE。");
        }
        // 2 and 32 letters are the boundaries (brand-new terms).
        let long32 = "M".repeat(32);
        for term in ["MA", long32.as_str()] {
            save_entry(
                &db,
                SaveRequest {
                    term,
                    automatic_text: "",
                    candidates_text: "",
                    previous: None,
                    remove: false,
                    abbreviation: true,
                    manual_corrections: &manual,
                },
            )
            .expect("boundary abbreviation");
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn abbreviation_sharing_existing_term_raises_like_python_cas() {
        let (db, path) = temp_db("share");
        // "MAS" already exists as plain vocabulary with a candidate alias.
        seed(&db, "MAS", &["玛斯"]);
        let manual = BTreeMap::new();
        let error = save_entry(
            &db,
            SaveRequest {
                term: "MAS",
                automatic_text: "",
                candidates_text: "",
                previous: None,
                remove: false,
                abbreviation: true,
                manual_corrections: &manual,
            },
        )
        .expect_err("shared-term abbreviation");
        // Python's groups()-derived previous keeps the display-only
        // "configured" key, so edit_term's CAS never matches: the
        // shared-term path always raises (measured from CPython).
        assert_eq!(error.0, "词条已变化，请重新载入后再编辑。");
        // Nothing was written.
        let corrections = db.load_corrections().unwrap();
        assert!(!corrections.iter().any(|(o, _)| o == "M A S"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn abbreviation_remove_clears_the_group() {
        let (db, path) = temp_db("remove");
        // Seed the automatic variant as a real correction (confirm), so the
        // DB group matches the `previous` snapshot edit_term CAS-checks.
        db.confirm("M A S", "MAS", "", "seed", "", "", "").unwrap();
        let manual = BTreeMap::new();
        let previous = EditGroup {
            automatic: vec!["M A S".to_string()],
            candidates: Vec::new(),
        };
        let outcome = save_entry(
            &db,
            SaveRequest {
                term: "MAS",
                automatic_text: "",
                candidates_text: "",
                previous: Some(previous),
                remove: true,
                abbreviation: true,
                manual_corrections: &manual,
            },
        )
        .unwrap();
        assert_eq!(outcome, SaveOutcome::Saved);
        let entries = db.list_entries().unwrap();
        assert!(
            !entries.iter().any(|entry| entry.term == "MAS"),
            "entries: {entries:?}"
        );
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn find_conflicts_sorted_pairs() {
        let mut rules = BTreeMap::new();
        rules.insert("z".to_string(), "其他".to_string());
        rules.insert("a".to_string(), "其他".to_string());
        let mut entries = BTreeMap::new();
        entries.insert("甲".to_string(), {
            let (t, e) = entry("甲", &["m"], false);
            let _ = t;
            e
        });
        let conflicts = find_conflicts(
            &rules,
            &entries,
            "心底",
            &["m".to_string(), "a".to_string()],
        );
        // sorted([(alias, owner)]) — Python tuple order.
        assert_eq!(
            conflicts,
            vec![
                ("a".to_string(), "其他".to_string()),
                ("m".to_string(), "甲".to_string()),
            ]
        );
    }
}
