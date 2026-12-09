//! Differential corpus for the `edit_learning` feedback layer: expected
//! results produced by CPython (`edit_learning` pure functions +
//! `learn_from_post_voice_edit` / `Personalization.remember` /
//! `touch_matched_hotwords` over a seeded lexicon).
//!
//! Corpus: `/tmp/ld-edit-learning-diff-expected.json`
//! (env `LD_EDIT_LEARNING_EXPECT`).
//!
//! The scenarios share one database sequentially, mirroring the generator;
//! after every lexicon write the profile is rebuilt, exactly like Python's
//! `_load_lexicon` reload.

use std::collections::BTreeMap;

use serde_json::Value;

use ld_core::{
    correction_candidate, detect_reverted_rule, expand_span_in_sentence, extract_teacher_hotwords,
    extract_teacher_safe_corrections, infer_commit_correction, is_safe_auto_promote_pair,
    pronunciation_index, F9Correction, LearnRequest, LexiconDb, RuntimeProfile, RuntimeSettings,
};

fn settings(learning: bool) -> RuntimeSettings {
    RuntimeSettings {
        learning_enabled: learning,
        ..Default::default()
    }
}

fn known_index() -> BTreeMap<Vec<String>, Vec<String>> {
    let mut corrections: BTreeMap<String, String> = BTreeMap::new();
    corrections.insert("瑞迪斯".to_string(), "Redis".to_string());
    pronunciation_index(&corrections)
}

/// Entries as sorted (term, aliases, frequency, disabled) tuples.
fn entries_state(db: &LexiconDb) -> Vec<(String, Vec<String>, i64, i64)> {
    let mut rows: Vec<(String, Vec<String>, i64, i64)> = db
        .list_entries()
        .expect("entries")
        .into_iter()
        .map(|e| (e.term, e.aliases, e.frequency, e.disabled))
        .collect();
    rows.sort();
    rows
}

/// Context evidence as sorted (term, pos keys, neg keys) tuples.
fn context_state(db: &LexiconDb) -> Vec<(String, Vec<String>, Vec<String>)> {
    let mut rows: Vec<(String, Vec<String>, Vec<String>)> = db
        .context_scores(None)
        .expect("context scores")
        .into_iter()
        .map(|(term, buckets)| {
            (
                term,
                buckets.pos.keys().cloned().collect(),
                buckets.neg.keys().cloned().collect(),
            )
        })
        .collect();
    rows.sort();
    rows
}

fn pair(value: &Value) -> (String, String) {
    (
        value["original"].as_str().unwrap().to_string(),
        value["replacement"].as_str().unwrap().to_string(),
    )
}

fn expect_pair(option: Option<(String, String)>, value: &Value, what: &str) {
    match value {
        Value::Null => assert!(option.is_none(), "{what}: expected none, got {option:?}"),
        other => {
            let expected = if other.get("alias").is_some() {
                (
                    other["alias"].as_str().unwrap().to_string(),
                    other["term"].as_str().unwrap().to_string(),
                )
            } else {
                pair(other)
            };
            assert_eq!(option.as_ref(), Some(&expected), "{what}");
        }
    }
}

fn expect_outcome(outcome: &ld_core::LearnOutcome, value: &Value, what: &str) {
    expect_pair(
        outcome.undone.clone(),
        &value["undone"],
        &format!("{what}.undone"),
    );
    expect_pair(
        outcome.learned.clone(),
        &value["learned"],
        &format!("{what}.learned"),
    );
    expect_pair(
        outcome.promoted.clone(),
        &value["promoted"],
        &format!("{what}.promoted"),
    );
}

fn expect_entries(actual: &[(String, Vec<String>, i64, i64)], value: &Value, what: &str) {
    let expected: Vec<(String, Vec<String>, i64, i64)> = value
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row[0].as_str().unwrap().to_string(),
                serde_json::from_str(row[1].as_str().unwrap()).expect("aliases json"),
                row[2].as_i64().unwrap(),
                row[3].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(actual, &expected, "{what}");
}

fn expect_context(actual: &[(String, Vec<String>, Vec<String>)], value: &Value, what: &str) {
    let expected: Vec<(String, Vec<String>, Vec<String>)> = value
        .as_object()
        .unwrap()
        .iter()
        .map(|(term, buckets)| {
            (
                term.clone(),
                buckets["pos"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect(),
                buckets["neg"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect(),
            )
        })
        .collect();
    assert_eq!(actual, &expected, "{what}");
}

#[test]
fn edit_learning_matches_python() {
    let path = std::env::var("LD_EDIT_LEARNING_EXPECT")
        .unwrap_or_else(|_| "/tmp/ld-edit-learning-diff-expected.json".to_string());
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("corpus {path} absent; skipped");
        return;
    };
    let corpus: Value = serde_json::from_str(&text).expect("valid corpus");
    let known = known_index();

    // ---- pure functions ----
    for case in corpus["pure"].as_array().unwrap() {
        let fn_name = case["fn"].as_str().unwrap();
        let args = case["args"].as_array().unwrap();
        let expect = &case["expect"];
        match fn_name {
            "correction_candidate" => {
                let empty: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
                let index = if args[2].as_bool().unwrap() {
                    &known
                } else {
                    &empty
                };
                let got = correction_candidate(
                    args[0].as_str().unwrap(),
                    args[1].as_str().unwrap(),
                    index,
                );
                match expect {
                    Value::Null => assert!(got.is_none(), "{fn_name}{args:?}"),
                    list => assert_eq!(
                        got,
                        Some((
                            list[0].as_str().unwrap().to_string(),
                            list[1].as_str().unwrap().to_string()
                        )),
                        "{fn_name}{args:?}"
                    ),
                }
            }
            "infer_commit_correction" => {
                let got = infer_commit_correction(
                    args[0].as_str().unwrap(),
                    args[1].as_str().unwrap(),
                    Some(&known),
                );
                match expect {
                    Value::Null => assert!(got.is_none(), "{fn_name}{args:?}"),
                    list => assert_eq!(
                        got,
                        Some((
                            list[0].as_str().unwrap().to_string(),
                            list[1].as_str().unwrap().to_string()
                        )),
                        "{fn_name}{args:?}"
                    ),
                }
            }
            "detect_reverted_rule" => {
                let rules: Vec<(String, String)> =
                    vec![("三剑客".to_string(), "三健客".to_string())];
                let got = detect_reverted_rule(
                    args[0].as_str().unwrap(),
                    args[1].as_str().unwrap(),
                    args[2].as_str().unwrap(),
                    &rules,
                );
                match expect {
                    Value::Null => assert!(got.is_none(), "{fn_name}{args:?}"),
                    list => assert_eq!(
                        got,
                        Some((
                            list[0].as_str().unwrap().to_string(),
                            list[1].as_str().unwrap().to_string()
                        )),
                        "{fn_name}{args:?}"
                    ),
                }
            }
            "is_safe_auto_promote_pair" => {
                assert_eq!(
                    is_safe_auto_promote_pair(args[0].as_str().unwrap(), args[1].as_str().unwrap()),
                    expect.as_bool().unwrap(),
                    "{fn_name}{args:?}"
                );
            }
            "extract_teacher_hotwords" | "extract_teacher_safe_corrections" => {
                let protected: Vec<String> = args[2]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                let got: Vec<(String, String)> = if fn_name == "extract_teacher_hotwords" {
                    extract_teacher_hotwords(
                        args[0].as_str().unwrap(),
                        args[1].as_str().unwrap(),
                        &protected,
                    )
                } else {
                    extract_teacher_safe_corrections(
                        args[0].as_str().unwrap(),
                        args[1].as_str().unwrap(),
                        &protected,
                    )
                };
                let expected: Vec<(String, String)> = expect
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| {
                        (
                            row[0].as_str().unwrap().to_string(),
                            row[1].as_str().unwrap().to_string(),
                        )
                    })
                    .collect();
                assert_eq!(got, expected, "{fn_name}{args:?}");
            }
            "expand_span_in_sentence" => {
                let got = expand_span_in_sentence(
                    args[0].as_str().unwrap(),
                    args[1].as_u64().unwrap() as usize,
                    args[2].as_u64().unwrap() as usize,
                    args[3].as_str().unwrap(),
                    8,
                );
                assert_eq!(
                    got,
                    (
                        expect[0].as_str().unwrap().to_string(),
                        expect[1].as_str().unwrap().to_string()
                    ),
                    "{fn_name}{args:?}"
                );
            }
            other => panic!("unknown fn {other}"),
        }
    }

    // ---- scenarios (sequential, shared database) ----
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "ld-edit-learning-diff-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("x.lexicon.sqlite3");
    let db = LexiconDb::new(&db_path);
    let db_off_path = dir.join("off.lexicon.sqlite3");
    let db_off = LexiconDb::new(&db_off_path);
    let mut profile = RuntimeProfile::build(settings(true), &db, &[]).expect("build");
    let profile_off = RuntimeProfile::build(settings(false), &db_off, &[]).expect("build off");

    fn request<'a>(
        raw: &'a str,
        final_text: &'a str,
        edited: &'a str,
        utterance: &'a str,
    ) -> LearnRequest<'a> {
        LearnRequest {
            raw_text: raw,
            final_text,
            edited_text: edited,
            utterance_id: utterance,
            app_id: "TestApp",
            source: "windows-edit-watch",
        }
    }
    let scenario = |name: &str| -> Value {
        corpus["scenarios"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"].as_str().unwrap() == name)
            .cloned()
            .expect("scenario present")
    };

    // s1: revert a learned rule.
    profile
        .remember("三剑客", "三健客", "", "test", "", "", "")
        .expect("s1 remember");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");
    let s1 = profile
        .learn_from_post_voice_edit(&request(
            "干饭三剑客吃饭",
            "干饭三健客吃饭",
            "干饭三剑客吃饭",
            "u1",
        ))
        .expect("s1 learn");
    let s1_case = scenario("s1_revert");
    expect_outcome(&s1, &s1_case["result"], "s1");
    expect_entries(
        &entries_state(&db),
        &s1_case["after"]["entries"],
        "s1 entries",
    );
    expect_context(&context_state(&db), &s1_case["context"], "s1 context");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");

    // s1b: revert with negative context evidence (own rule).
    profile
        .remember("二剑客", "二健客", "", "test", "", "", "")
        .expect("s1b remember");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");
    let s1b = profile
        .learn_from_post_voice_edit(&request(
            "今天 二剑客 模式",
            "今天 二健客 模式",
            "今天 二剑客 模式",
            "u8",
        ))
        .expect("s1b learn");
    let s1b_case = scenario("s1b_revert_evidence");
    expect_outcome(&s1b, &s1b_case["result"], "s1b");
    expect_entries(
        &entries_state(&db),
        &s1b_case["after"]["entries"],
        "s1b entries",
    );
    expect_context(&context_state(&db), &s1b_case["context"], "s1b context");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");

    // s2: infer + positive evidence + promote across two utterances.
    let s2_case = scenario("s2_promote");
    let s2_first = profile
        .learn_from_post_voice_edit(&request(
            "剑客模式给谁",
            "剑客模式给谁",
            "健客模式 给谁",
            "u2",
        ))
        .expect("s2 first");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");
    let s2_second = profile
        .learn_from_post_voice_edit(&request(
            "剑客模式给谁",
            "剑客模式给谁",
            "健客模式 给谁",
            "u3",
        ))
        .expect("s2 second");
    expect_outcome(&s2_first, &s2_case["result"][0], "s2 first");
    expect_outcome(&s2_second, &s2_case["result"][1], "s2 second");
    expect_entries(
        &entries_state(&db),
        &s2_case["after"]["entries"],
        "s2 entries",
    );
    expect_context(&context_state(&db), &s2_case["context"], "s2 context");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");

    // s3: unsafe pair never promotes.
    let s3_case = scenario("s3_unsafe");
    let s3_first = profile
        .learn_from_post_voice_edit(&request("十剑", "十剑", "十见", "u4"))
        .expect("s3 first");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");
    let s3_second = profile
        .learn_from_post_voice_edit(&request("十剑", "十剑", "十见", "u5"))
        .expect("s3 second");
    expect_outcome(&s3_first, &s3_case["result"][0], "s3 first");
    expect_outcome(&s3_second, &s3_case["result"][1], "s3 second");
    assert!(
        s3_first.promoted.is_none() && s3_second.promoted.is_none(),
        "s3 unsafe"
    );
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");

    // s4: alias revert (no evidence: contiguous text).
    profile
        .remember_hotword("覃海洋", "秦海洋", "", "test", "", "", "", "")
        .expect("s4 hotword");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");
    let s4 = profile
        .learn_from_post_voice_edit(&request("采访秦海洋", "采访覃海洋", "采访秦海洋", "u6"))
        .expect("s4 learn");
    let s4_case = scenario("s4_alias_revert");
    expect_outcome(&s4, &s4_case["result"], "s4");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");

    // s4b: alias revert with negative context evidence.
    let s4b = profile
        .learn_from_post_voice_edit(&request(
            "今天 采访 秦海洋 比赛",
            "今天 采访 覃海洋 比赛",
            "今天 采访 秦海洋 比赛",
            "u9",
        ))
        .expect("s4b learn");
    let s4b_case = scenario("s4b_alias_revert_evidence");
    expect_outcome(&s4b, &s4b_case["result"], "s4b");
    expect_context(&context_state(&db), &s4b_case["context"], "s4b context");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");

    // s5: learning disabled -> error path (separate database).
    let s5 = profile_off.learn_from_post_voice_edit(&request(
        "干饭三剑客",
        "干饭三剑客",
        "干饭三健客",
        "u7",
    ));
    let s5_case = scenario("s5_disabled");
    match &s5_case["result"] {
        Value::Object(map) if map.contains_key("error") => {
            assert_eq!(s5, Err(map["error"].as_str().unwrap().to_string()), "s5");
        }
        returned => {
            let outcome = s5.expect("s5 outcome");
            let empty = ld_core::LearnOutcome::default();
            assert_eq!(
                &outcome,
                returned.get("returned").map(|_| &empty).unwrap_or(&empty),
                "s5 returned"
            );
        }
    }
    if db_off_path.is_file() {
        expect_entries(
            &entries_state(&db_off),
            &s5_case["after"]["entries"],
            "s5 entries",
        );
        expect_context(&context_state(&db_off), &s5_case["context"], "s5 context");
    }

    // s6: F9 apply-once writes nothing.
    let s6_case = scenario("s6_f9_once");
    let before = entries_state(&db);
    let feedback = profile.f9_correction(&F9Correction {
        wrong: "剑客",
        right: "健客",
        remember: false,
        app_id: "",
        source: "windows-f9",
        original_text: "",
        revised_text: "",
    });
    assert!(feedback.applied, "s6 applied");
    assert!(!feedback.remembered, "s6 remembered");
    assert_eq!(feedback.replacement, "健客");
    assert_eq!(feedback.feedback, "");
    assert_eq!(entries_state(&db), before, "s6 no writes");
    let _ = &s6_case;

    // s7: F9 remember success (generator called remember directly).
    profile
        .remember("剑客", "健客", "", "windows-f9", "", "点剑客", "点健客")
        .expect("s7 remember");
    profile = RuntimeProfile::build(settings(true), &db, &[]).expect("reload");
    let s7_case = scenario("s7_f9_remember");
    assert_eq!(s7_case["result"]["applied"], true);
    assert_eq!(s7_case["result"]["remembered"], true);
    expect_entries(
        &entries_state(&db),
        &s7_case["after"]["entries"],
        "s7 entries",
    );
    expect_context(&context_state(&db), &s7_case["context"], "s7 context");

    // s8: remember validation errors.
    let s8_case = scenario("s8_f9_validation");
    for (index, (wrong, right)) in [
        ("", "健客"),
        ("剑客", "剑客"),
        (&"长".repeat(65), "短"),
        ("剑\n客", "健客"),
    ]
    .iter()
    .enumerate()
    {
        let result = profile.remember(wrong, right, "", "windows-f9", "", "", "");
        let expected = s8_case["result"][index].as_str().unwrap();
        assert_eq!(result, Err(expected.to_string()), "s8 case {index}");
    }

    // s9: remember on the disabled profile.
    let s9 = profile_off.remember("剑客", "健客", "", "windows-f9", "", "", "");
    assert_eq!(
        s9,
        Err(scenario("s9_f9_disabled")["result"]
            .as_str()
            .unwrap()
            .to_string()),
        "s9"
    );

    // s10: touch_matched_hotwords.
    let s10_case = scenario("s10_touch");
    let before_entries: Vec<(String, i64)> = entries_state(&db)
        .into_iter()
        .map(|(term, _, frequency, _)| (term, frequency))
        .collect();
    let touched = profile.touch_matched_hotwords("今天使用剑客和覃海洋模式");
    assert_eq!(
        touched as i64,
        s10_case["result"].as_i64().unwrap(),
        "s10 count"
    );
    let after_entries: Vec<(String, i64)> = entries_state(&db)
        .into_iter()
        .map(|(term, _, frequency, _)| (term, frequency))
        .collect();
    let expected_before: Vec<(String, i64)> = s10_case["before_entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row[0].as_str().unwrap().to_string(),
                row[2].as_i64().unwrap(),
            )
        })
        .collect();
    let expected_after: Vec<(String, i64)> = s10_case["after_entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            (
                row[0].as_str().unwrap().to_string(),
                row[2].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(before_entries, expected_before, "s10 before");
    assert_eq!(after_entries, expected_after, "s10 after");

    std::fs::remove_dir_all(&dir).ok();
}
