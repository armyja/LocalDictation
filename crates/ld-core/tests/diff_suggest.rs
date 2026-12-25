//! Differential corpus for the offline candidate layer
//! (`RuntimeProfile::suggestions_with_scores`): expected results produced by
//! CPython (`Personalization.suggestions_with_scores`) over a seeded lexicon.
//!
//! Corpus: `/tmp/ld-suggest-diff-expected.json` (env `LD_SUGGEST_EXPECT`).
//!
//! Seeding order mirrors the Python generator: confirm/add_hotword/ignore
//! events first, then `rebuild_from_events` (which materialises corrections,
//! entries and suppression counts), then context evidence and the frequency /
//! last-used SQL updates (rebuild resets those columns).

use std::path::PathBuf;

use serde_json::Value;

use ld_core::formatting::LetterMode;
use ld_core::{LexiconDb, RuntimeProfile, RuntimeSettings, SuggestionTier};

fn settings_from(value: &Value) -> RuntimeSettings {
    RuntimeSettings {
        join_letters: match value["join_letters"].as_str().unwrap() {
            "off" => LetterMode::Off,
            "known" => LetterMode::Known,
            "always" => LetterMode::Always,
            other => panic!("unexpected join_letters {other}"),
        },
        letter_words: value["letter_words"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect(),
        join_spaced_uppercase: value["join_spaced_uppercase"].as_bool().unwrap(),
        literal_replacements: Default::default(),
        number_style: value["number_style"].as_str().unwrap().to_string(),
        final_punctuation: value["final_punctuation"].as_bool().unwrap(),
        context_hotwords: value["context_hotwords"].as_bool().unwrap(),
        pause_precompute: false,
        speech_repair: false,
        context_terms: value["context_terms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect(),
        hotwords: value["hotwords"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect(),
        letter_hotwords: value["letter_hotwords"].as_bool().unwrap(),
        learning_enabled: value["learning_enabled"].as_bool().unwrap(),
        remove_fillers: false,
        hotword_score: value["hotword_score"].as_f64().unwrap(),
    }
}

fn tier_from(name: &str) -> SuggestionTier {
    match name {
        "auto_replace" => SuggestionTier::AutoReplace,
        "suggest" => SuggestionTier::Suggest,
        "keep" => SuggestionTier::Keep,
        other => panic!("unexpected tier {other}"),
    }
}

#[test]
fn suggestions_match_python() {
    let path = std::env::var("LD_SUGGEST_EXPECT")
        .unwrap_or_else(|_| "/tmp/ld-suggest-diff-expected.json".to_string());
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("corpus {path} absent; skipped");
        return;
    };
    let expected: Value = serde_json::from_str(&text).expect("valid corpus");

    // Seed exactly like the CPython generator.
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "ld-suggest-diff-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db_path: PathBuf = dir.join("x.lexicon.sqlite3");
    let db = LexiconDb::new(&db_path);
    db.confirm(
        "秦海洋",
        "覃海洋",
        "",
        "manual",
        "",
        "采访秦海洋比赛",
        "采访覃海洋比赛",
    )
    .unwrap();
    db.confirm("猜海盐", "海盐", "", "manual", "", "", "")
        .unwrap();
    db.confirm("警盐", "井盐", "", "manual", "", "", "")
        .unwrap();
    db.confirm("石诗", "十时", "", "manual", "", "", "")
        .unwrap();
    db.confirm("石市", "十市", "", "manual", "", "", "")
        .unwrap();
    db.add_hotword("云梯", "云替", "", "", "manual", "", "", "")
        .unwrap();
    db.add_hotword("天梯", "天替", "", "", "manual", "", "", "")
        .unwrap();
    for _ in 0..3 {
        db.record_event("ignore", "", "", "", "海盐", "", "manual", "", 0, 0)
            .unwrap();
    }
    db.rebuild_from_events().unwrap();
    db.record_context_evidence("井盐", &["矿井".to_string()], -1, "", None)
        .unwrap();
    db.record_context_evidence("覃海洋", &["比赛".to_string()], 1, "", None)
        .unwrap();

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64;
    let stale = now - expected["stale_days"].as_i64().unwrap() * 86_400 * 1_000_000_000;
    let fresh = now - expected["fresh_days"].as_i64().unwrap() * 86_400 * 1_000_000_000;
    let freq = expected["freq"].as_i64().unwrap();
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE personal_entries SET frequency=?, last_used_at=? WHERE term='云梯'",
            rusqlite::params![freq, stale],
        )
        .unwrap();
        conn.execute(
            "UPDATE personal_entries SET frequency=?, last_used_at=? WHERE term='天梯'",
            rusqlite::params![freq, fresh],
        )
        .unwrap();
    }

    let settings = settings_from(&expected["settings"]);
    let manual: Vec<(String, String)> = expected["manual"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pair| {
            (
                pair[0].as_str().unwrap().to_string(),
                pair[1].as_str().unwrap().to_string(),
            )
        })
        .collect();
    let profile = RuntimeProfile::build(settings, &db, &manual).expect("build");

    for case in expected["cases"].as_array().unwrap() {
        let wrong = case["wrong"].as_str().unwrap();
        let context = case["context"].as_str().unwrap();
        let got = profile.suggestions_with_scores(wrong, context, now);
        let exp = case["expect"].as_array().unwrap();
        assert_eq!(got.len(), exp.len(), "case {wrong:?}/{context:?}: count");
        for (g, e) in got.iter().zip(exp) {
            let exp_term = e["term"].as_str().unwrap();
            assert_eq!(g.term, exp_term, "case {wrong:?}/{context:?}: term");
            assert!(
                (g.score - e["score"].as_f64().unwrap()).abs() < 1e-9,
                "case {wrong:?}/{context:?}: score {} vs {}",
                g.score,
                e["score"]
            );
            assert_eq!(
                g.tier,
                tier_from(e["tier"].as_str().unwrap()),
                "case {wrong:?}/{context:?}: tier"
            );
            let exp_reasons: Vec<String> = e["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_string())
                .collect();
            assert_eq!(
                g.reasons, exp_reasons,
                "case {wrong:?}/{context:?}: reasons"
            );
        }
        // The convenience accessor must mirror the ranked terms.
        let terms: Vec<String> = got.into_iter().map(|s| s.term).collect();
        assert_eq!(profile.suggestions(wrong, context, now), terms);
    }

    std::fs::remove_dir_all(&dir).ok();
}
