//! Differential test: Rust `lexicon_editor` vs CPython `lexicon_editor.py`
//! (`_group`, `_valid`, `_lines`, and the `LexiconEditor.request` save path).
//!
//! Corpus: `/tmp/ld-lexicon-editor-diff.jsonl` (63 ops: 10 group / 11 valid /
//! 22 lines / 20 save-with-full-db-state, including 8 abbreviation-branch ops
//! carrying `setup_corrections` / `manual`). The save ops seed a temp lexicon
//! (`setup_terms` via add_hotword, `setup_corrections` via confirm), call
//! `request({action: "save", abbreviation?, remove?, previous?})` in CPython,
//! and record the message/conflicts plus the final corrections + entries;
//! this test replays the same operations through `save_entry` and compares.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

fn load_ops() -> Vec<Value> {
    let path = std::env::var("LD_LEXICON_EDITOR_OPS")
        .unwrap_or_else(|_| "/tmp/ld-lexicon-editor-diff.jsonl".to_string());
    // gate35: like the other diff corpora, a missing corpus file skips the
    // replay instead of panicking - the Windows gate sets the env from its
    // shared runtime-testdata cache, and hosts without it must not fail.
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("skip: missing corpus {path}");
        return Vec::new();
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("corpus line is valid JSON"))
        .collect()
}

fn build_rules(value: &Value) -> BTreeMap<String, String> {
    let mut rules = BTreeMap::new();
    for pair in value.as_array().unwrap() {
        rules.insert(
            pair[0].as_str().unwrap().to_string(),
            pair[1].as_str().unwrap().to_string(),
        );
    }
    rules
}

fn build_entries(value: &Value) -> BTreeMap<String, ld_core::EntryRow> {
    let mut entries = BTreeMap::new();
    if let Some(object) = value.as_object() {
        for (term, spec) in object {
            let aliases: Vec<String> = spec[0]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap().to_string())
                .collect();
            let disabled = i64::from(spec[1].as_bool().unwrap());
            entries.insert(
                term.clone(),
                ld_core::EntryRow {
                    term: term.clone(),
                    aliases,
                    domain: String::new(),
                    source: String::new(),
                    frequency: 0,
                    last_used_at: 0,
                    created_at: 0,
                    disabled,
                },
            );
        }
    }
    entries
}

fn db_dump(db: &ld_core::LexiconDb) -> (Vec<Vec<String>>, Vec<Vec<Value>>) {
    let mut corrections: Vec<Vec<String>> = db
        .load_corrections()
        .unwrap()
        .into_iter()
        .map(|(o, r)| vec![o, r])
        .collect();
    corrections.sort();
    let mut entries: Vec<Vec<Value>> = db
        .list_entries()
        .unwrap()
        .into_iter()
        .map(|e| {
            let mut aliases: Vec<String> = e.aliases.clone();
            aliases.sort();
            vec![
                Value::from(e.term.clone()),
                Value::from(aliases),
                Value::from(e.disabled),
            ]
        })
        .collect();
    entries.sort_by(|a, b| a[0].as_str().unwrap().cmp(b[0].as_str().unwrap()));
    (corrections, entries)
}

#[test]
fn lexicon_editor_matches_python_corpus() {
    let ops = load_ops();
    let mut mismatches: Vec<String> = Vec::new();
    let mut temp_db: Option<PathBuf> = None;

    for (index, op) in ops.iter().enumerate() {
        match op["op"].as_str().unwrap_or("?") {
            "group" => {
                let rules = build_rules(&op["rules"]);
                let entries = build_entries(&op["entries"]);
                let group = ld_core::editor_group(&rules, &entries, op["term"].as_str().unwrap());
                let expected = &op["out"];
                match (group, expected.is_null()) {
                    (Some(group), false) => {
                        let expected_auto: Vec<String> = expected["automatic"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|a| a.as_str().unwrap().to_string())
                            .collect();
                        let expected_cand: Vec<String> = expected["candidates"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|a| a.as_str().unwrap().to_string())
                            .collect();
                        if group.automatic != expected_auto {
                            mismatches.push(format!(
                                "group[{index}].automatic: {:?} != {:?}",
                                group.automatic, expected_auto
                            ));
                        }
                        if group.candidates != expected_cand {
                            mismatches.push(format!(
                                "group[{index}].candidates: {:?} != {:?}",
                                group.candidates, expected_cand
                            ));
                        }
                    }
                    (None, true) => {}
                    (Some(_), true) => {
                        mismatches.push(format!("group[{index}]: Rust Some, Python None"))
                    }
                    (None, false) => {
                        mismatches.push(format!("group[{index}]: Rust None, Python Some"))
                    }
                }
            }
            "valid" => {
                let value = op["value"].as_str().unwrap();
                let actual = ld_core::valid_alias(value);
                let expected = op["out"].as_bool().unwrap();
                if actual != expected {
                    mismatches.push(format!("valid[{index}] {value:?}: {actual} != {expected}"));
                }
            }
            "lines" => {
                let text = op["text"].as_str().unwrap();
                let preserve_edges = op["preserve_edges"].as_bool().unwrap();
                let actual = ld_core::lines(text, preserve_edges);
                let expected: Vec<String> = op["out"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a.as_str().unwrap().to_string())
                    .collect();
                if actual != expected {
                    mismatches.push(format!(
                        "lines[{index}] {text:?}: {actual:?} != {expected:?}"
                    ));
                }
            }
            "save" => {
                let mut db_path = std::env::temp_dir();
                db_path.push(format!("ld-le-diff-rs-{}.sqlite3", std::process::id()));
                let _ = std::fs::remove_file(&db_path);
                temp_db = Some(db_path.clone());
                let db = ld_core::LexiconDb::new(&db_path);
                // Replay the seed: add_hotword(term) then add_hotword(term, alias).
                if let Some(terms) = op.get("setup_terms").and_then(Value::as_array) {
                    for spec in terms {
                        let spec = spec.as_str().unwrap();
                        let (term, aliases) = spec.split_once(':').unwrap();
                        db.add_hotword(term, "", "", "", "seed", "", "", "")
                            .unwrap();
                        for alias in aliases.split(',') {
                            if !alias.is_empty() {
                                db.add_hotword(term, alias, "", "", "seed", "", "", "")
                                    .unwrap();
                            }
                        }
                    }
                }
                // Replay learned corrections (confirm) when the corpus carries them.
                if let Some(pairs) = op.get("setup_corrections").and_then(Value::as_array) {
                    for pair in pairs {
                        db.confirm(
                            pair[0].as_str().unwrap(),
                            pair[1].as_str().unwrap(),
                            "",
                            "seed",
                            "",
                            "",
                            "",
                        )
                        .unwrap();
                    }
                }
                let previous = match op.get("previous") {
                    Some(Value::Null) | None => None,
                    Some(value) => Some(ld_core::EditGroup {
                        automatic: value["automatic"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|a| a.as_str().unwrap().to_string())
                            .collect(),
                        candidates: value["candidates"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|a| a.as_str().unwrap().to_string())
                            .collect(),
                    }),
                };
                let mut manual = BTreeMap::new();
                if let Some(object) = op.get("manual").and_then(Value::as_object) {
                    for (wrong, right) in object {
                        manual.insert(wrong.clone(), right.as_str().unwrap().to_string());
                    }
                }
                ld_core::lexicon_store::set_fake_time(9_000_000);
                let outcome = ld_core::save_entry(
                    &db,
                    ld_core::SaveRequest {
                        term: op["term"].as_str().unwrap(),
                        automatic_text: op["automatic"].as_str().unwrap(),
                        candidates_text: op["candidates"].as_str().unwrap(),
                        previous,
                        remove: op["remove"].as_bool().unwrap(),
                        abbreviation: op["abbreviation"].as_bool().unwrap_or(false),
                        manual_corrections: &manual,
                    },
                );
                ld_core::lexicon_store::clear_fake_time();

                let expected_out = &op["out"];
                if let Some(error) = expected_out["error"].as_str() {
                    match outcome {
                        Err(err)
                            if err.to_string() == format!("本地词库：{error}")
                                || err.to_string() == error => {}
                        Err(err) => {
                            mismatches.push(format!("save[{index}] error: {} != {error}", err))
                        }
                        Ok(outcome) => mismatches.push(format!(
                            "save[{index}]: Rust {outcome:?}, Python ValueError {error}"
                        )),
                    }
                } else {
                    match outcome {
                        Ok(ld_core::SaveOutcome::Saved) => {
                            if expected_out["conflicts"].is_null() == false {
                                mismatches.push(format!(
                                    "save[{index}]: Rust Saved, Python conflicts {:?}",
                                    expected_out["conflicts"]
                                ));
                            }
                        }
                        Ok(ld_core::SaveOutcome::Conflicts(conflicts)) => {
                            let expected: Vec<Vec<String>> = expected_out["conflicts"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|c| {
                                    vec![
                                        c[0].as_str().unwrap().to_string(),
                                        c[1].as_str().unwrap().to_string(),
                                    ]
                                })
                                .collect();
                            let actual: Vec<Vec<String>> =
                                conflicts.into_iter().map(|(a, o)| vec![a, o]).collect();
                            if actual != expected {
                                mismatches.push(format!(
                                    "save[{index}] conflicts: {actual:?} != {expected:?}"
                                ));
                            }
                        }
                        Err(err) => {
                            mismatches.push(format!("save[{index}]: Rust Err {err}, Python ok"))
                        }
                    }
                }
                let (corrections, entries) = db_dump(&db);
                let expected_corrections: Vec<Vec<String>> = op["corrections"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|c| {
                        vec![
                            c[0].as_str().unwrap().to_string(),
                            c[1].as_str().unwrap().to_string(),
                        ]
                    })
                    .collect();
                if corrections != expected_corrections {
                    mismatches.push(format!(
                        "save[{index}] corrections: {corrections:?} != {expected_corrections:?}"
                    ));
                }
                let expected_entries: Vec<Vec<Value>> = op["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| e.as_array().unwrap().clone())
                    .collect();
                if entries != expected_entries {
                    mismatches.push(format!(
                        "save[{index}] entries: {entries:?} != {expected_entries:?}"
                    ));
                }
            }
            other => mismatches.push(format!("op {index}: unknown {other}")),
        }
    }

    if let Some(path) = temp_db {
        let _ = std::fs::remove_file(&path);
    }
    assert!(
        mismatches.is_empty(),
        "{} divergences:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}
