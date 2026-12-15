//! Exercise the settings import confirmation flow with a Python v3 export.
//! An explicitly configured corpus must exist. An optional independent
//! reading in the export must survive even without a replacement rule.

#[test]
fn python_exported_bundle_imports_into_rust_store() {
    let Ok(path) = std::env::var("LD_CROSS_BUNDLE") else {
        return;
    };
    let text = std::fs::read_to_string(&path).expect("read LD_CROSS_BUNDLE");
    let bundle: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");

    let mut db_path = std::env::temp_dir();
    db_path.push(format!("ld-cross-rust-{}.sqlite3", std::process::id()));
    let _ = std::fs::remove_file(&db_path);
    let mut app = ld_settings::SettingsApp::open(&db_path);
    app.begin_import(std::path::Path::new(&path)).unwrap();
    assert!(app.db.load_corrections().unwrap().is_empty());
    app.transfer.replace_existing = true;
    app.confirm_import().expect("portable import");
    let db = &app.db;
    let entries = db.list_entries().unwrap();
    for row in bundle["personal_entries"].as_array().unwrap() {
        let entry = entries
            .iter()
            .find(|e| e.term == row["term"])
            .expect("entry");
        assert_eq!(serde_json::json!(entry.aliases), row["aliases"]);
        assert_eq!(entry.domain, row["domain"]);
    }

    let corrections = db.load_corrections().unwrap();
    assert!(corrections.contains(&("错词".to_string(), "正词".to_string())));
    let terms: Vec<String> = db
        .list_entries()
        .unwrap()
        .into_iter()
        .map(|entry| entry.term)
        .collect();
    // Python contract: entries rebuild through imported corrections.
    assert!(terms.contains(&"正词".to_string()));
    let scores = db.context_scores(None).unwrap();
    assert_eq!(scores["正词"].pos.get("语境"), Some(&1));
    let _ = std::fs::remove_file(&db_path);
}

/// Reverse direction: export through the Rust store, then let CPython import
/// it (the Python check in the plan doc reads the file this test writes).
#[test]
fn rust_exported_bundle_is_python_importable() {
    let path = std::env::var("LD_RUST_EXPORT_OUT").unwrap_or_else(|_| {
        std::env::temp_dir()
            .join("ld-rust-export.json")
            .to_string_lossy()
            .to_string()
    });
    let mut db_path = std::env::temp_dir();
    db_path.push(format!(
        "ld-cross-rust-export-{}.sqlite3",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&db_path);
    let db = ld_core::LexiconDb::new(&db_path);
    db.confirm("错词", "正词", "", "manual", "", "", "")
        .unwrap();
    db.record_context_evidence("正词", &["语境".to_string()], 1, "", Some(3))
        .unwrap();
    let bundle = db.export_bundle().unwrap();
    std::fs::write(&path, serde_json::to_string_pretty(&bundle).unwrap()).unwrap();
    let _ = std::fs::remove_file(&db_path);
}
