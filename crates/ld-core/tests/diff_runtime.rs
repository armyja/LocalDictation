//! Differential corpus for `runtime_profile`: the expected results were
//! produced by CPython (`Personalization.format` + `session_terms_for_app` +
//! `learned_hotwords`/`uses_hotwords`/`engine_key`) over a seeded lexicon and
//! a settings file with the flags under test.
//!
//! Corpus: `/tmp/ld-runtime-diff-expected.json` (env `LD_RUNTIME_EXPECT`).

use serde_json::Value;

use ld_core::formatting::LetterMode;
use ld_core::{LexiconDb, RuntimeProfile, RuntimeSettings};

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

#[test]
fn runtime_profile_matches_python() {
    let path = std::env::var("LD_RUNTIME_EXPECT")
        .unwrap_or_else(|_| "/tmp/ld-runtime-diff-expected.json".to_string());
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("corpus {path} absent; skipped");
        return;
    };
    let expected: Value = serde_json::from_str(&text).expect("valid corpus");

    // Seed the lexicon exactly like the CPython generator.
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "ld-runtime-diff-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let db = LexiconDb::new(&dir.join("x.lexicon.sqlite3"));
    db.confirm("秦海洋", "覃海洋", "", "manual", "", "", "")
        .unwrap();
    db.add_hotword("心底", "心底", "", "", "manual", "", "", "")
        .unwrap();
    db.record_context_evidence("覃海洋", &["比赛".to_string()], 1, "", None)
        .unwrap();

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

    // format cases
    for case in expected["format_cases"].as_array().unwrap() {
        let text = case["text"].as_str().unwrap();
        let is_final = case["final"].as_bool().unwrap();
        let exp = case["formatted"].as_str().unwrap();
        let got = profile.format(text, is_final, None);
        assert_eq!(got, exp, "format {text:?} final={is_final}");
    }

    // session cases
    for case in expected["session_cases"].as_array().unwrap() {
        let context = case["context"].as_str().unwrap();
        let process = case["process"].as_str().unwrap();
        let exp_terms: Vec<String> = case["terms"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        let got = profile.session_terms_for_app(context, process);
        assert_eq!(got, exp_terms, "session_terms {context:?}/{process:?}");
    }

    // profile-level aggregates (same for every session case in the corpus)
    let first = &expected["session_cases"][0];
    let exp_learned: Vec<String> = first["learned_hotwords"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(profile.learned_hotwords(), exp_learned.as_slice());
    assert_eq!(
        profile.uses_hotwords(),
        first["uses_hotwords"].as_bool().unwrap()
    );
    assert_eq!(profile.engine_key(), first["engine_key"].as_f64());

    // corrections map parity (as sorted key/value pairs)
    let mut got_corr: Vec<(String, String)> = profile.compiled().corrections().to_vec();
    got_corr.sort();
    let exp_corr: Vec<(String, String)> = first["corrections"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_string()))
        .collect();
    // Python dict order differs from sorted order; compare as sorted sets.
    let mut exp_sorted = exp_corr.clone();
    exp_sorted.sort();
    assert_eq!(got_corr, exp_sorted, "corrections map");

    std::fs::remove_dir_all(&dir).ok();
}
