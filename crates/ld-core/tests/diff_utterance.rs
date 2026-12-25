//! Differential test: Rust `utterance_store` vs CPython `utterances.py`
//! storage semantics (Lead contract 2026-12-08).
//!
//! The bundled synthetic fixtures (four invented sentences, no recording) are
//! produced by a CPython script that monkeypatches `utterances.time_ns` and
//! `utterances.uuid4` with the same deterministic counters the Rust fake seams
//! use. The test replays the same operation sequence through
//! `UtteranceStore` and compares:
//! * per-op results (save ids, label status/category/cer/tags, list ids,
//!   get fields, stats totals/by_status/by_cat/channels/audio_mb, delete
//!   counts, attach results);
//! * the full `utterances` table dump (columns, rows, float tolerance);
//! * the audio file set on disk (relpaths with the date directory normalized,
//!   plus byte sizes).
//!
//! To replay another pair, set LD_UTTERANCES_OPS and LD_UTTERANCES_EXPECT.
//! Explicit paths must exist. CI runs the reference cases without a Python checkout.

use std::path::{Path, PathBuf};

use serde_json::Value;

fn fixture(key: &str, file: &str) -> String {
    let path = std::env::var_os(key).map(PathBuf::from).unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(file)
    });
    std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("missing corpus {}: {err}", path.display()))
}

fn load_ops() -> Vec<Value> {
    let text = fixture("LD_UTTERANCES_OPS", "ld-utt-ops.jsonl");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("corpus line is valid JSON"))
        .collect()
}

fn load_expected() -> Value {
    let text = fixture("LD_UTTERANCES_EXPECT", "ld-utt-expected.json");
    serde_json::from_str(&text).expect("expected JSON")
}

/// Replace the leading date directory of a relpath with `<date>/` so the
/// comparison is date-independent and separator-independent (Windows paths
/// use `\`).
fn normalize_relpath(relpath: &str) -> String {
    match relpath.split_once(|c| c == '/' || c == '\\') {
        Some((_, rest)) => format!("<date>/{}", rest.replace('\\', "/")),
        None => relpath.to_string(),
    }
}

fn temp_dirs(tag: &str) -> (PathBuf, PathBuf) {
    let mut db_path = std::env::temp_dir();
    db_path.push(format!(
        "ld-utt-diff-rs-{}-{tag}.sqlite3",
        std::process::id()
    ));
    let mut audio_root = std::env::temp_dir();
    audio_root.push(format!("ld-utt-diff-rs-audio-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_dir_all(&audio_root);
    (db_path, audio_root)
}

fn table_dump(db_path: &Path) -> Vec<serde_json::Map<String, Value>> {
    let connection =
        rusqlite::Connection::open_with_flags(db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open dump db");
    let mut statement = connection
        .prepare("SELECT * FROM utterances ORDER BY id")
        .expect("prepare dump");
    let column_count = statement.column_count();
    let names: Vec<String> = (0..column_count)
        .map(|i| statement.column_name(i).unwrap_or("?").to_string())
        .collect();
    let mut rows = statement
        .query_map([], |row| {
            let mut out = serde_json::Map::new();
            for (i, name) in names.iter().enumerate() {
                let value = match row.get_ref(i)? {
                    rusqlite::types::ValueRef::Null => Value::Null,
                    rusqlite::types::ValueRef::Integer(v) => Value::from(v),
                    rusqlite::types::ValueRef::Real(v) => Value::from(v),
                    rusqlite::types::ValueRef::Text(t) => {
                        Value::from(String::from_utf8_lossy(t).to_string())
                    }
                    rusqlite::types::ValueRef::Blob(b) => Value::from(b.to_vec()),
                };
                out.insert(name.clone(), value);
            }
            Ok(out)
        })
        .expect("query dump");
    let mut out = Vec::new();
    while let Some(row) = rows.next() {
        out.push(row.expect("dump row"));
    }
    out
}

fn audio_files(audio_root: &Path) -> (Vec<String>, std::collections::BTreeMap<String, i64>) {
    let mut relpaths = Vec::new();
    let mut sizes = std::collections::BTreeMap::new();
    let mut stack = vec![audio_root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(audio_root)
                    .unwrap_or(path.as_path())
                    .to_string_lossy()
                    .to_string();
                sizes.insert(
                    normalize_relpath(&rel),
                    path.metadata().map(|m| m.len() as i64).unwrap_or(-1),
                );
                relpaths.push(normalize_relpath(&rel));
            }
        }
    }
    relpaths.sort();
    (relpaths, sizes)
}

#[test]
fn utterance_store_matches_python_corpus() {
    let ops = load_ops();
    let expected = load_expected();
    let (db_path, audio_root) = temp_dirs("corpus");

    // Same deterministic seams as the CPython generator.
    ld_core::utterance_store::set_fake_time_and_uuid(1_000_000, 0xaa);
    let store = ld_core::utterance_store::UtteranceStore::new(&db_path, &audio_root);
    let pcm = vec![0u8; 320];

    let mut saved_ids: Vec<String> = Vec::new();
    let mut mismatches: Vec<String> = Vec::new();

    for op in &ops {
        let kind = op["op"].as_str().unwrap_or("?");
        match kind {
            "save" => {
                let i = op["i"].as_i64().unwrap() as usize;
                let save_audio = i != 2 && i != 3; // utterances 2 and 3: no audio
                let utt_id = store
                    .save_utterance(ld_core::utterance_store::SaveUtterance {
                        pcm: &pcm,
                        raw_text: raw_for(i),
                        final_text: raw_for(i),
                        app_id: app_for(i),
                        provider: "sherpa",
                        model: "x-asr",
                        hotword_count: 0,
                        audio_ms: 10,
                        decode_ms: 5,
                        save_audio,
                        max_audio_mb: 500,
                    })
                    .unwrap_or_else(|e| panic!("save {i}: {e}"));
                if utt_id != op["id"].as_str().unwrap() {
                    mismatches.push(format!("save[{i}] id {utt_id} != {}", op["id"]));
                }
                saved_ids.push(utt_id);
            }
            "label" => {
                let i = op["i"].as_i64().unwrap() as usize;
                let uid = &saved_ids[i];
                let (revised, teacher, source) = match i {
                    0 => (Some("十四四"), None, "manual"),
                    1 => (None, Some("打开 Redis 连接"), "doubao"),
                    _ => (Some("你好世界"), None, "manual"),
                };
                let row = store
                    .label_utterance(
                        uid,
                        ld_core::utterance_store::LabelInput {
                            revised_text: revised,
                            teacher_text: teacher,
                            teacher_source: source,
                        },
                    )
                    .unwrap_or_else(|e| panic!("label {i}: {e}"));
                check(
                    &mut mismatches,
                    &Value::from(row.status.clone()),
                    &op["status"],
                    &format!("label[{i}].status"),
                );
                check(
                    &mut mismatches,
                    &Value::from(row.error_category.clone()),
                    &op["cat"],
                    &format!("label[{i}].cat"),
                );
                check_f64(
                    &mut mismatches,
                    row.cer,
                    op["cer"].as_f64().unwrap(),
                    &format!("label[{i}].cer"),
                );
                let tags: Vec<Value> = row
                    .error_tags
                    .iter()
                    .map(|t| Value::from(t.clone()))
                    .collect();
                check(
                    &mut mismatches,
                    &Value::from(tags),
                    &op["tags"],
                    &format!("label[{i}].tags"),
                );
                check(
                    &mut mismatches,
                    &Value::from(row.revised_text.clone()),
                    &op["revised"],
                    &format!("label[{i}].revised"),
                );
                check(
                    &mut mismatches,
                    &Value::from(row.teacher_text.clone()),
                    &op["teacher"],
                    &format!("label[{i}].teacher"),
                );
                check(
                    &mut mismatches,
                    &Value::from(row.teacher_source.clone()),
                    &op["source"],
                    &format!("label[{i}].source"),
                );
            }
            "list" => {
                let name = op["name"].as_str().unwrap();
                let (status, category, limit) = match name {
                    "all" => ("", "", 50),
                    "errors" => ("errors", "", 50),
                    "matched" => ("matched", "", 50),
                    _ => ("unreviewed", "", 50),
                };
                let rows = store.list_utterances(status, category, limit).unwrap();
                let ids: Vec<Value> = rows.iter().map(|r| Value::from(r.id.clone())).collect();
                let statuses: Vec<Value> =
                    rows.iter().map(|r| Value::from(r.status.clone())).collect();
                check(
                    &mut mismatches,
                    &Value::from(ids),
                    &op["ids"],
                    &format!("list[{name}].ids"),
                );
                check(
                    &mut mismatches,
                    &Value::from(statuses),
                    &op["statuses"],
                    &format!("list[{name}].statuses"),
                );
            }
            "get" => {
                let i = op["i"].as_i64().unwrap() as usize;
                let row = store.get_utterance(&saved_ids[i]).unwrap().unwrap();
                check(
                    &mut mismatches,
                    &Value::from(row.status.clone()),
                    &op["status"],
                    &format!("get[{i}].status"),
                );
                check(
                    &mut mismatches,
                    &Value::from(row.error_category.clone()),
                    &op["cat"],
                    &format!("get[{i}].cat"),
                );
                check(
                    &mut mismatches,
                    &Value::from(row.error_category_label.clone()),
                    &op["label"],
                    &format!("get[{i}].label"),
                );
                let tags: Vec<Value> = row
                    .error_tags
                    .iter()
                    .map(|t| Value::from(t.clone()))
                    .collect();
                check(
                    &mut mismatches,
                    &Value::from(tags),
                    &op["tags"],
                    &format!("get[{i}].tags"),
                );
                check_f64(
                    &mut mismatches,
                    row.cer,
                    op["cer"].as_f64().unwrap(),
                    &format!("get[{i}].cer"),
                );
                check(
                    &mut mismatches,
                    &Value::from(row.has_audio),
                    &op["has_audio"],
                    &format!("get[{i}].has_audio"),
                );
                check(
                    &mut mismatches,
                    &Value::from(normalize_relpath(&row.audio_relpath)),
                    &Value::from(normalize_relpath(op["relpath"].as_str().unwrap())),
                    &format!("get[{i}].relpath"),
                );
                check(
                    &mut mismatches,
                    &Value::from(row.audio_bytes),
                    &op["bytes"],
                    &format!("get[{i}].bytes"),
                );
            }
            "stats" | "stats2" => {
                let stats = store.utterance_stats().unwrap();
                check(
                    &mut mismatches,
                    &Value::from(stats.total),
                    &op["total"],
                    &format!("{kind}.total"),
                );
                let by_status: Vec<Value> = stats
                    .by_status
                    .iter()
                    .map(|(s, c)| serde_json::json!([s, c]))
                    .collect();
                // Python by_status is a dict (GROUP BY order); compare as
                // ordered [key, count] pairs.
                let expected_pairs: Vec<Value> = op["by_status"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| serde_json::json!([k, v]))
                    .collect();
                check(
                    &mut mismatches,
                    &Value::from(by_status),
                    &Value::from(expected_pairs),
                    &format!("{kind}.by_status"),
                );
                check_f64(
                    &mut mismatches,
                    stats.audio_mb,
                    op["audio_mb"].as_f64().unwrap(),
                    &format!("{kind}.audio_mb"),
                );
                if kind == "stats" {
                    let by_cat: Vec<Value> = stats
                        .by_error_category
                        .iter()
                        .map(|c| serde_json::json!({"category": c.category, "label": c.label, "count": c.count}))
                        .collect();
                    check(
                        &mut mismatches,
                        &Value::from(by_cat),
                        &op["by_cat"],
                        "stats.by_cat",
                    );
                    let channels: Vec<Value> = stats
                        .pronunciation_channels
                        .iter()
                        .map(|c| {
                            serde_json::json!({"category": c.category, "label": c.label,
                                "recognized": c.recognized, "reference": c.reference, "count": c.count})
                        })
                        .collect();
                    check(
                        &mut mismatches,
                        &Value::from(channels),
                        &op["channels"],
                        "stats.channels",
                    );
                }
            }
            "delete_app" => {
                let deleted = store.delete_app_utterances("app2").unwrap();
                check(
                    &mut mismatches,
                    &Value::from(deleted),
                    &op["deleted"],
                    "delete_app.deleted",
                );
            }
            "attach_id" => {
                let attached = store
                    .attach_correction_to_recent_utterance("", "十四四四", &saved_ids[0])
                    .unwrap()
                    .unwrap();
                check(
                    &mut mismatches,
                    &Value::from(attached.status.clone()),
                    &op["status"],
                    "attach_id.status",
                );
                check(
                    &mut mismatches,
                    &Value::from(attached.revised_text.clone()),
                    &op["revised"],
                    "attach_id.revised",
                );
                check_f64(
                    &mut mismatches,
                    attached.cer,
                    op["cer"].as_f64().unwrap(),
                    "attach_id.cer",
                );
            }
            "attach_text" => {
                let attached = store
                    .attach_correction_to_recent_utterance("另一句", "修正句", "")
                    .unwrap()
                    .unwrap();
                check(
                    &mut mismatches,
                    &Value::from(attached.id.clone()),
                    &op["expected"],
                    "attach_text.id",
                );
                check(
                    &mut mismatches,
                    &Value::from(attached.status.clone()),
                    &op["status"],
                    "attach_text.status",
                );
            }
            "attach_stale" => {
                // Shift the fake time base +40 min, mirroring the Python generator.
                ld_core::utterance_store::set_fake_time_base(1_000_000 + 40 * 60 * 1_000_000_000);
                let attached = store
                    .attach_correction_to_recent_utterance("你好世界", "再改", "")
                    .unwrap();
                let is_none = attached.is_none();
                check(
                    &mut mismatches,
                    &Value::from(is_none),
                    &op["is_none"],
                    "attach_stale.is_none",
                );
            }
            other => mismatches.push(format!("unknown op {other}")),
        }
    }

    // Full table dump + audio file set.
    let dump = table_dump(&db_path);
    let expected_rows = expected["rows"].as_array().unwrap();
    assert_eq!(
        dump.len(),
        expected_rows.len(),
        "row count mismatch: {:?}",
        mismatches
    );
    for (actual, expected_row) in dump.iter().zip(expected_rows.iter()) {
        for (key, expected_value) in expected_row.as_object().unwrap() {
            let actual_value = actual.get(key).unwrap_or(&Value::Null);
            if key == "cer" {
                let a = actual_value.as_f64().unwrap_or(f64::NAN);
                let e = expected_value.as_f64().unwrap_or(f64::NAN);
                if (a - e).abs() > 1e-9 {
                    mismatches.push(format!("row {key}: {a} != {e}"));
                }
            } else if key == "audio_relpath" {
                // The day directory is the real local date (chrono), not the
                // fake clock, so compare with the leading date normalized —
                // exactly like the audio file-set and size comparisons.
                let a = normalize_relpath(actual_value.as_str().unwrap_or_default());
                let e = normalize_relpath(expected_value.as_str().unwrap_or_default());
                if a != e {
                    mismatches.push(format!("row {key}: {a} != {e}"));
                }
            } else if !eq_json(actual_value, expected_value) {
                mismatches.push(format!("row {key}: {actual_value} != {expected_value}"));
            }
        }
    }
    let (files, sizes) = audio_files(&audio_root);
    let expected_files: Vec<String> = expected["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| normalize_relpath(f.as_str().unwrap()))
        .collect();
    check(
        &mut mismatches,
        &Value::from(files),
        &Value::from(expected_files),
        "audio files",
    );
    let expected_sizes: std::collections::BTreeMap<String, i64> =
        serde_json::from_value(expected["sizes"].clone()).unwrap();
    let expected_sizes: std::collections::BTreeMap<String, i64> = expected_sizes
        .into_iter()
        .map(|(k, v)| (normalize_relpath(&k), v))
        .collect();
    check(
        &mut mismatches,
        &serde_json::to_value(&sizes).unwrap(),
        &serde_json::to_value(&expected_sizes).unwrap(),
        "audio sizes",
    );

    ld_core::utterance_store::clear_fake_time_and_uuid();
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_dir_all(&audio_root);

    assert!(
        mismatches.is_empty(),
        "{} divergences:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

fn raw_for(i: usize) -> &'static str {
    match i {
        0 => "四十四",
        1 => "打开 redis 连接",
        2 => "你好世界",
        _ => "另一句",
    }
}

fn app_for(i: usize) -> &'static str {
    match i {
        0 => "app1",
        1 => "app2",
        2 => "app3",
        _ => "app4",
    }
}

fn eq_json(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let xf = x.as_f64().unwrap_or(f64::NAN);
            let yf = y.as_f64().unwrap_or(f64::NAN);
            (xf - yf).abs() <= 1e-9
        }
        _ => a == b,
    }
}

fn check(mismatches: &mut Vec<String>, actual: &Value, expected: &Value, what: &str) {
    if !eq_json(actual, expected) {
        mismatches.push(format!("{what}: {actual} != {expected}"));
    }
}

fn check_f64(mismatches: &mut Vec<String>, actual: f64, expected: f64, what: &str) {
    if (actual - expected).abs() > 1e-9 {
        mismatches.push(format!("{what}: {actual} != {expected}"));
    }
}
