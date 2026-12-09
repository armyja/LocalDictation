//! Differential parity for `lexicon_store` against Python `lexicon.py`.
//!
//! Enable with LD_LEXICON_OPS (JSONL operation corpus) and
//! LD_LEXICON_EXPECT (the Python-produced dump). Both sides run the same
//! operations under a deterministic fake clock (Rust `set_fake_time` vs a
//! monkeypatched `lexicon.time_ns`), then compare full table dumps, the
//! export bundle and `personal_stats`.

use ld_core::lexicon_store::{LexiconDb, SCHEMA_VERSION};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

/// The fake-clock statics are process-global; serialize every test in this
/// binary so a concurrent test cannot pollute the call counter.
fn test_mutex() -> &'static Mutex<()> {
    static MUTEX: OnceLock<Mutex<()>> = OnceLock::new();
    MUTEX.get_or_init(|| Mutex::new(()))
}

fn lock_test() -> std::sync::MutexGuard<'static, ()> {
    test_mutex()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn lexicon_matches_python_when_corpus_is_provided() {
    let _guard = lock_test();
    let Ok(ops_path) = std::env::var("LD_LEXICON_OPS") else {
        eprintln!("LD_LEXICON_OPS not set; skipping lexicon differential");
        return;
    };
    let Ok(expect_path) = std::env::var("LD_LEXICON_EXPECT") else {
        eprintln!("LD_LEXICON_EXPECT not set; skipping lexicon differential");
        return;
    };
    let ops_content = std::fs::read_to_string(&ops_path).expect("ops");
    let expected: Value =
        serde_json::from_str(&std::fs::read_to_string(&expect_path).expect("expect")).unwrap();

    let mut path = std::env::temp_dir();
    path.push(format!(
        "ld-lexicon-diff-rust-{}.sqlite3",
        std::process::id()
    ));
    let mut path2 = path.clone();
    path2.set_file_name(format!(
        "ld-lexicon-diff-rust2-{}.sqlite3",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&path2);

    let db = LexiconDb::new(&path);
    let db2 = LexiconDb::new(&path2);
    ld_core::lexicon_store::set_fake_time(1_000_000);
    let mut exported: Option<Value> = None;
    let mut op_count = 0;
    for line in ops_content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        op_count += 1;
        let op: Value = serde_json::from_str(line).expect("op line");
        eprintln!(
            "op {op_count} {:?} calls_before={}",
            op["op"],
            ld_core::lexicon_store::fake_time_calls()
        );
        let name = op["op"].as_str().expect("op name");
        let args = op["args"].as_array().expect("args");
        match name {
            "add_hotword" => db
                .add_hotword(
                    args[0].as_str().unwrap(),
                    args[1].as_str().unwrap(),
                    args[2].as_str().unwrap(),
                    args[3].as_str().unwrap(),
                    args[4].as_str().unwrap(),
                    args[5].as_str().unwrap(),
                    args[6].as_str().unwrap(),
                    args[7].as_str().unwrap(),
                )
                .unwrap(),
            "confirm" => db
                .confirm(
                    args[0].as_str().unwrap(),
                    args[1].as_str().unwrap(),
                    args[2].as_str().unwrap(),
                    args[3].as_str().unwrap(),
                    args[4].as_str().unwrap(),
                    args[5].as_str().unwrap(),
                    args[6].as_str().unwrap(),
                )
                .unwrap(),
            "forget" => {
                let _ = db
                    .forget(
                        args[0].as_str().unwrap(),
                        args[1].as_str(),
                        args[2].as_str().unwrap(),
                        args[3].as_str().unwrap(),
                        args[4].as_str().unwrap(),
                        args[5].as_bool().unwrap(),
                        args[6].as_str().unwrap(),
                        args[7].as_str().unwrap(),
                    )
                    .unwrap();
            }
            "touch" => {
                let terms: Vec<String> = args[0]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                db.touch_used_hotwords(&terms, Some(args[1].as_i64().unwrap()))
                    .unwrap();
            }
            "prune" => {
                db.prune_stale_auto_hotwords(
                    args[0].as_i64().unwrap(),
                    Some(args[1].as_i64().unwrap()),
                )
                .unwrap();
            }
            "record_event" => {
                db.record_event(
                    args[0].as_str().unwrap(),
                    args[1].as_str().unwrap(),
                    args[2].as_str().unwrap(),
                    args[3].as_str().unwrap(),
                    args[4].as_str().unwrap(),
                    args[5].as_str().unwrap(),
                    args[6].as_str().unwrap(),
                    args[7].as_str().unwrap(),
                    args[8].as_i64().unwrap(),
                    args[9].as_i64().unwrap(),
                )
                .unwrap();
            }
            "observe_teacher" => {
                db.observe_teacher_pair(
                    args[0].as_str().unwrap(),
                    args[1].as_str().unwrap(),
                    args[2].as_str().unwrap(),
                    args[3].as_str().unwrap(),
                    args[4].as_str().unwrap(),
                    args[5].as_str().unwrap(),
                    args[6].as_str().unwrap(),
                )
                .unwrap();
            }
            "observe_edit" => {
                db.observe_edit_pair(
                    args[0].as_str().unwrap(),
                    args[1].as_str().unwrap(),
                    args[2].as_str().unwrap(),
                    args[3].as_str().unwrap(),
                    args[4].as_str().unwrap(),
                    args[5].as_str().unwrap(),
                    args[6].as_str().unwrap(),
                )
                .unwrap();
            }
            "set_app_history" => db
                .set_app_history_enabled(args[0].as_str().unwrap(), args[1].as_bool().unwrap())
                .unwrap(),
            "context_evidence" => {
                let tokens: Vec<String> = args[1]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| v.as_str().unwrap().to_string())
                    .collect();
                let _ = db
                    .record_context_evidence(
                        args[0].as_str().unwrap(),
                        &tokens,
                        args[2].as_i64().unwrap(),
                        args[3].as_str().unwrap(),
                        Some(args[4].as_i64().unwrap()),
                    )
                    .unwrap();
            }
            "cand_ignore" => {
                let _ = db
                    .record_candidate_ignore(
                        args[0].as_str().unwrap(),
                        args[1].as_str().unwrap(),
                        args[2].as_str().unwrap(),
                        Some(args[3].as_i64().unwrap()),
                    )
                    .unwrap();
            }
            "remove_entry" => {
                db.remove_entry(
                    args[0].as_str().unwrap(),
                    args[1].as_str().unwrap(),
                    args[2].as_str().unwrap(),
                    args[3].as_str().unwrap(),
                )
                .unwrap();
            }
            "demote" => {
                db.demote_stale_rules(args[0].as_i64().unwrap(), Some(args[1].as_i64().unwrap()))
                    .unwrap();
            }
            "export" => exported = Some(db.export_bundle().unwrap()),
            "import_new" => {
                db2.import_bundle(exported.as_ref().unwrap(), args[0].as_bool().unwrap())
                    .unwrap();
            }
            "stats" => {}
            other => panic!("unknown op {other}"),
        }
    }
    ld_core::lexicon_store::clear_fake_time();
    assert!(op_count > 0, "corpus was empty");

    let got = json!({
        "main": dump_db(&path),
        "second": dump_db(&path2),
        "export": exported.unwrap(),
        "stats": stats_json(&db),
    });
    let want = &expected;
    for key in ["main", "second", "export", "stats"] {
        assert_eq!(
            got[key], want[key],
            "section {key} differs from the Python reference"
        );
    }
    eprintln!("lexicon differential: {op_count} ops, full dump + export + stats match Python");
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&path2);
}

fn dump_db(path: &std::path::Path) -> Value {
    let connection = rusqlite::Connection::open(path).unwrap();
    let mut out = serde_json::Map::new();
    out.insert(
        "corrections".to_string(),
        query_json(
            &connection,
            "SELECT original, replacement, confirmed_at FROM corrections ORDER BY confirmed_at DESC, original",
            3,
        ),
    );
    out.insert(
        "personal_entries".to_string(),
        query_json(
            &connection,
            "SELECT term, aliases_json, domain, source, frequency, last_used_at, created_at, disabled FROM personal_entries ORDER BY term",
            8,
        ),
    );
    out.insert(
        "correction_events".to_string(),
        query_json(
            &connection,
            "SELECT id, event_type, original, revised, wrong_span, right_span, app_id, source, asr_provider, audio_ms, decode_ms, created_at FROM correction_events ORDER BY id",
            12,
        ),
    );
    out.insert(
        "ignored_apps".to_string(),
        query_json(
            &connection,
            "SELECT app_id, disabled_at FROM ignored_apps ORDER BY app_id",
            2,
        ),
    );
    out.insert(
        "context_evidence".to_string(),
        query_json(
            &connection,
            "SELECT term, token, polarity, count, updated_at FROM context_evidence ORDER BY term, token, polarity",
            5,
        ),
    );
    out.insert(
        "candidate_suppression".to_string(),
        query_json(
            &connection,
            "SELECT term, ignore_count, last_ignored_at FROM candidate_suppression ORDER BY term",
            3,
        ),
    );
    Value::Object(out)
}

fn query_json(connection: &rusqlite::Connection, sql: &str, columns: usize) -> Value {
    let mut statement = connection.prepare(sql).unwrap();
    let rows: Vec<Value> = statement
        .query_map([], |row| {
            let mut items = Vec::new();
            for index in 0..columns {
                let value: rusqlite::types::Value = row.get(index)?;
                items.push(match value {
                    rusqlite::types::Value::Null => Value::Null,
                    rusqlite::types::Value::Integer(n) => json!(n),
                    rusqlite::types::Value::Real(f) => json!(f),
                    rusqlite::types::Value::Text(t) => json!(t),
                    rusqlite::types::Value::Blob(b) => json!(b),
                });
            }
            Ok(Value::Array(items))
        })
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    Value::Array(rows)
}

fn stats_json(db: &LexiconDb) -> Value {
    let stats = db.personal_stats().unwrap();
    let mut event_counts = serde_json::Map::new();
    for (key, value) in &stats.event_counts {
        event_counts.insert(key.clone(), json!(value));
    }
    let top_terms: Vec<Value> = stats
        .top_terms
        .iter()
        .map(|term| {
            json!({
                "term": term.term,
                "aliases": term.aliases,
                "frequency": term.frequency,
                "source": term.source,
                "is_rule": term.is_rule,
                "first_seen_at": term.first_seen_at,
                "last_used_at": term.last_used_at,
            })
        })
        .collect();
    json!({
        "total_terms": stats.total_terms,
        "rules_count": stats.rules_count,
        "pending_count": stats.pending_count,
        "context_pos_count": stats.context_pos_count,
        "context_neg_count": stats.context_neg_count,
        "suppressed_count": stats.suppressed_count,
        "speech_audio_ms": stats.speech_audio_ms,
        "event_counts": event_counts,
        "ignored_apps": stats.ignored_apps,
        "top_terms": top_terms,
    })
}

/// Sanity: the schema version constant matches the Python contract.
#[test]
fn schema_version_contract() {
    let _guard = lock_test();
    assert_eq!(SCHEMA_VERSION, 3);
}

/// Old-schema upgrade: a database missing the newer tables gains them on the
/// next write connection, and reads keep working through `_has_table` guards.
#[test]
fn old_schema_upgrades_on_write() {
    let _guard = lock_test();
    let mut path = std::env::temp_dir();
    path.push(format!("ld-lexicon-upgrade-{}.sqlite3", std::process::id()));
    let _ = std::fs::remove_file(&path);
    {
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE corrections (
                    original TEXT PRIMARY KEY,
                    replacement TEXT NOT NULL,
                    confirmed_at INTEGER NOT NULL
                 );
                 INSERT INTO schema_meta VALUES ('schema_version', '1');",
            )
            .unwrap();
    }
    let db = LexiconDb::new(&path);
    // Read-only access to the old database still works.
    assert_eq!(
        db.load_corrections().unwrap(),
        Vec::<(String, String)>::new()
    );
    // A write connection upgrades the schema in place.
    db.confirm("旧词", "新词", "", "manual", "", "", "")
        .unwrap();
    let connection = rusqlite::Connection::open(&path).unwrap();
    let version: String = connection
        .query_row(
            "SELECT value FROM schema_meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, "3");
    for table in [
        "personal_entries",
        "correction_events",
        "ignored_apps",
        "context_evidence",
        "candidate_suppression",
    ] {
        let found: i64 = connection
            .query_row(
                "SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = ?",
                rusqlite::params![table],
                |row| row.get(0),
            )
            .unwrap_or(0);
        assert_eq!(found, 1, "table {table} missing after upgrade");
    }
    let _ = std::fs::remove_file(&path);
}

/// The BTreeMap helpers stay deterministic (documented divergence guard).
#[allow(dead_code)]
fn _unused(_: BTreeMap<String, i64>) {}
#[test]
fn fake_clock_add_hotword_single_call() {
    let _guard = lock_test();
    let mut path = std::env::temp_dir();
    path.push(format!("ld-lexicon-clock-{}.sqlite3", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let db = LexiconDb::new(&path);
    ld_core::lexicon_store::set_fake_time(1_000_000);
    db.add_hotword("x", "", "", "", "manual", "", "", "")
        .unwrap();
    eprintln!(
        "calls_after_add_hotword={}",
        ld_core::lexicon_store::fake_time_calls()
    );
    assert_eq!(ld_core::lexicon_store::fake_time_calls(), 1);
    let _ = std::fs::remove_file(&path);
}
