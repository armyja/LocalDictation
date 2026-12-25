use super::*;
// Compare the same test body on both revisions. Synthetic data only.
#[test]
#[ignore = "manual CPU/SQLite offscreen timing"]
fn large_dictionary_repaint() {
    let dir = std::env::temp_dir().join(format!(
        "ld-paint-{}",
        ld_core::utterance_store::next_uuid_hex()
    ));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("terms.sqlite3");
    let db = LexiconDb::new(&path);
    let entries:Vec<_>=(0..10000).map(|i|serde_json::json!({"term":format!("词条{i:05}"),"aliases":[format!("别名{i:05}")],"source":"manual","frequency":1})).collect();
    db.import_portable(
        &serde_json::json!({"schema_version":3,"personal_entries":entries,"corrections":{}}),
        false,
    )
    .unwrap();
    let mut app = SettingsApp::open(&path);
    assert_eq!(app.lexicon.entries.len(), 10000);
    for page in [Page::Lexicon, Page::Transfer] {
        app.page = page;
        let mut screen = cpui::Offscreen::new(900.0, 700.0, 1.0).unwrap();
        let mut ctx = cpui::Context::new(cpui::Theme::light());
        for _ in 0..6 {
            ctx.frame(&mut screen, &mut app);
        }
        let mut samples = Vec::new();
        for _ in 0..60 {
            let t = std::time::Instant::now();
            ctx.frame(&mut screen, &mut app);
            samples.push(t.elapsed().as_micros());
        }
        samples.sort();
        println!(
            "view={page:?} frames=60 p50_us={} p95_us={}",
            samples[29], samples[56]
        );
    }
    drop(app);
    std::fs::remove_dir_all(dir).unwrap();
}
