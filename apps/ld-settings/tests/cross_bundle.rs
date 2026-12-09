//! Cross-language interop: a bundle exported by CPython `lexicon.export_bundle`
//! must import cleanly through `ld_core::lexicon_store::LexiconDb::import_bundle`
//! (the format is the compatibility contract; no schema drift).
//!
//! Corpus: `/tmp/ld-cross-bundle.json` (generate with the CPython snippet in
//! the plan doc). Gated by `LD_CROSS_BUNDLE`; skipped when absent.

#[test]
fn python_exported_bundle_imports_into_rust_store() {
    let path = std::env::var("LD_CROSS_BUNDLE")
        .unwrap_or_else(|_| "/tmp/ld-cross-bundle.json".to_string());
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("corpus {path} absent; skipped");
        return;
    };
    let bundle: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");

    let mut db_path = std::env::temp_dir();
    db_path.push(format!("ld-cross-rust-{}.sqlite3", std::process::id()));
    let _ = std::fs::remove_file(&db_path);
    let db = ld_core::LexiconDb::new(&db_path);
    db.import_bundle(&bundle, false).expect("import");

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
