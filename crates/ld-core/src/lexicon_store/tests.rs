use super::*;

fn temp_db(name: &str) -> (LexiconDb, PathBuf) {
    let mut path = std::env::temp_dir();
    path.push(format!(
        "ld-lexicon-test-{}-{}.sqlite3",
        name,
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    (LexiconDb::new(&path), path)
}

#[test]
fn wal_reader_does_not_block_a_concurrent_writer() {
    let (db, dir) = temp_db("wal");
    let writer = db.connect(true).unwrap();
    let reader = db.connect(false).unwrap();
    reader
        .execute_batch("BEGIN;SELECT * FROM corrections;")
        .unwrap();
    assert_eq!(
        reader
            .query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    assert_eq!(
        writer
            .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        3000
    );
    writer
        .execute("INSERT INTO corrections VALUES ('a','b',1)", [])
        .unwrap();
    reader.execute_batch("COMMIT").unwrap();
    drop(reader);
    drop(writer);
    let _ = std::fs::remove_file(dir);
}
#[test]
fn unreadable_schema_is_not_a_missing_dictionary() {
    let path = std::env::temp_dir().join(crate::utterance_store::next_uuid_hex());
    let db = LexiconDb::new(&path);
    assert_eq!(db.dictionary_counts().unwrap(), (0, 0));
    std::fs::write(&path, b"not a sqlite database").unwrap();
    assert!(db.dictionary_counts().is_err());
    assert!(db.list_entries().is_err());
    assert!(db.load_corrections().is_err());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn schema_creation_and_version() {
    let (db, path) = temp_db("schema");
    db.add_hotword("测试词", "", "", "", "manual", "", "", "")
        .unwrap();
    let database = rusqlite::Connection::open(&path).unwrap();
    let version: String = database
        .query_row(
            "SELECT value FROM schema_meta WHERE key = 'schema_version'",
            params![],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, "3");
    assert!(has_table(&database, "corrections").unwrap());
    assert!(has_table(&database, "personal_entries").unwrap());
    assert!(has_table(&database, "correction_events").unwrap());
    assert!(has_table(&database, "ignored_apps").unwrap());
    assert!(has_table(&database, "context_evidence").unwrap());
    assert!(has_table(&database, "candidate_suppression").unwrap());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn bar_learning_keeps_readings_local_to_candidates_and_honors_history() {
    let (db, path) = temp_db("bar-reading");
    db.set_app_history_enabled("private", false).unwrap();
    let nearby = vec![
        "消息".into(),
        "消息".into(),
        "不应该写入这个很长的句子".into(),
    ];
    assert!(db
        .remember_reading("心底", "Cindy", "private", &nearby)
        .is_err());
    assert_eq!(
        db.record_candidate_ignore("Cindy", "private", "correction-bar", None)
            .unwrap(),
        0
    );
    assert!(db.list_events(10).unwrap().is_empty());
    assert!(db.list_entries().unwrap().is_empty());
    db.record_candidate_ignore("Cindy", "chat", "correction-bar", None)
        .unwrap();
    db.remember_reading("心底", "Cindy", "chat", &nearby)
        .unwrap();
    db.remember_reading("新迪", "Cindy", "chat", &[]).unwrap();
    assert!(db.load_suppressed_counts().unwrap().is_empty());
    assert!(db.load_corrections().unwrap().is_empty());
    assert_eq!(db.list_entries().unwrap()[0].aliases.len(), 2);
    let scores = db.context_scores(None).unwrap();
    assert_eq!(scores["Cindy"].pos.len(), 1);
    assert_eq!(scores["Cindy"].pos["消息"], 1);
    assert!(!db
        .export_bundle()
        .unwrap()
        .to_string()
        .contains("很长的句子"));
    let _ = std::fs::remove_file(path);
}

#[test]
fn shortcut_undo_checks_provenance_and_preserves_manual_rules() {
    let (db, _) = temp_db("name-undo");
    db.confirm("错词甲", "正词甲", "editor", "manual", "", "", "")
        .unwrap();
    db.confirm(
        "错词乙",
        "正词乙",
        "editor",
        "windows-edit-watch",
        "",
        "",
        "",
    )
    .unwrap();
    assert!(!db.undo_auto_word("正词甲", "editor").unwrap());
    assert!(db.undo_auto_word("正词乙", "editor").unwrap());
    assert!(db.vetoed_reading("错词乙", "正词乙").unwrap());
    assert!(!db.undo_auto_word("正词乙", "editor").unwrap());
    db.confirm(
        "错词丙",
        "正词丙",
        "editor",
        "windows-edit-watch",
        "",
        "",
        "",
    )
    .unwrap();
    assert_eq!(
        db.demote_stale_auto_rules(180, Some(time_ns() + 181 * DAY_NS))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        db.load_corrections().unwrap(),
        vec![("错词甲".to_string(), "正词甲".to_string())]
    );
    db.add_hotword(
        "正词甲",
        "新读音",
        "",
        "editor",
        "windows-edit-watch",
        "",
        "",
        "",
    )
    .unwrap();
    assert!(!db.undo_auto_word("正词甲", "editor").unwrap());
}

#[test]
fn selected_word_protects_rules_and_is_visible_with_learning_off() {
    let (db, _) = temp_db("selected");
    for s in ["术语", "Qwen3-ASR", "Silero"] {
        assert!(is_short_word(s));
    }
    for s in [
        "",
        "hello world",
        "a@b",
        "A12345",
        "9",
        "a.b",
        "C:\\foo",
        "hi\\n",
    ] {
        assert!(!is_short_word(s));
    }
    assert!(db.selected_word("Qwen3-ASR", "editor", false).unwrap());
    assert!(!db.selected_word("Qwen3-ASR", "editor", false).unwrap());
    assert_eq!(db.manual_lexicon().unwrap().1.len(), 1);
    assert!(db.selected_word("Qwen3-ASR", "editor", true).unwrap());
    assert!(db.manual_lexicon().unwrap().1.is_empty());
    db.confirm("瑞迪斯", "Redis", "editor", "manual", "", "", "")
        .unwrap();
    assert!(!db.selected_word("Redis", "editor", true).unwrap());
    assert_eq!(db.load_corrections().unwrap().len(), 1);
}
#[test]
fn add_hotword_and_confirm_crud() {
    let (db, path) = temp_db("crud");
    db.add_hotword("心底", "里", "", "app1", "doubao-mac", "provider-x", "", "")
        .unwrap();
    let entries = db.list_entries().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].term, "心底");
    assert_eq!(entries[0].aliases, vec!["里"]);
    assert_eq!(entries[0].source, "doubao-mac");

    db.confirm("地底", "心底", "app1", "manual", "", "", "")
        .unwrap();
    let corrections = db.load_corrections().unwrap();
    assert_eq!(corrections, vec![("地底".to_string(), "心底".to_string())]);
    // confirm clears candidate suppression for the replacement term.
    db.record_candidate_ignore("心底", "", "review", Some(1))
        .unwrap();
    db.confirm("地底", "心底", "", "manual", "", "", "")
        .unwrap();
    assert!(db.load_suppressed_counts().unwrap().is_empty());
    let events = db.list_events(100).unwrap();
    assert!(events
        .iter()
        .any(|e| e.event_type == "hotword" && e.wrong_span == "里"));
    assert!(events
        .iter()
        .any(|e| e.event_type == "confirm" && e.wrong_span == "地底"));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn forget_and_touch_and_prune() {
    let (db, path) = temp_db("forget");
    db.confirm("错词", "正词", "", "manual", "", "", "")
        .unwrap();
    assert!(db
        .forget("错词", None, "", "manual", "forget", false, "", "")
        .unwrap());
    assert!(db.load_corrections().unwrap().is_empty());
    // Expected mismatch does not delete.
    db.confirm("错词2", "正词2", "", "manual", "", "", "")
        .unwrap();
    assert!(!db
        .forget("错词2", Some("别的"), "", "manual", "forget", false, "", "")
        .unwrap());
    assert_eq!(db.load_corrections().unwrap().len(), 1);

    db.add_hotword("自动词", "", "", "", "edit-watch", "", "", "")
        .unwrap();
    let touched = db
        .touch_used_hotwords(&["自动词".to_string(), "自动词".to_string()], Some(5))
        .unwrap();
    assert_eq!(touched, 1);
    let entries = db.list_entries().unwrap();
    let entry = entries.iter().find(|e| e.term == "自动词").unwrap();
    assert_eq!(entry.frequency, 2);
    // Prune: frequency 2 survives a 30-day TTL; a fresh 1-shot does not.
    db.add_hotword("新自动词", "", "", "", "edit-watch", "", "", "")
        .unwrap();
    // Python ground truth: the cutoff must be in the future relative to
    // the real last_used_at written by add_hotword.
    let future = time_ns() + 60 * DAY_NS;
    let pruned = db.prune_stale_auto_hotwords(30, Some(future)).unwrap();
    assert_eq!(pruned, vec!["新自动词".to_string()]);
    // A past cutoff prunes nothing new.
    let past = time_ns();
    let pruned = db.prune_stale_auto_hotwords(30, Some(past)).unwrap();
    assert!(pruned.is_empty());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn context_evidence_and_suppression() {
    let (db, path) = temp_db("context");
    let recorded = db
        .record_context_evidence(
            "苹果",
            &["水果".to_string(), "水果".to_string(), "手机".to_string()],
            1,
            "",
            Some(7),
        )
        .unwrap();
    assert_eq!(recorded, 2); // unique token count (dedup within the call)
    db.record_context_evidence("苹果", &["坏".to_string()], -1, "", Some(8))
        .unwrap();
    let scores = db.context_scores(None).unwrap();
    let apple = &scores["苹果"];
    // Python ground truth: the duplicate 水果 collapses to count 1.
    assert_eq!(apple.pos.get("水果"), Some(&1));
    assert_eq!(apple.pos.get("手机"), Some(&1));
    assert_eq!(apple.neg.get("坏"), Some(&1));

    let count = db
        .record_candidate_ignore("候选", "", "review", Some(1))
        .unwrap();
    assert_eq!(count, 1);
    db.record_candidate_ignore("候选", "", "review", Some(2))
        .unwrap();
    db.record_candidate_ignore("候选", "", "review", Some(3))
        .unwrap();
    let counts = db.load_suppressed_counts().unwrap();
    assert_eq!(counts.get("候选"), Some(&3));
    db.clear_candidate_ignore("候选").unwrap();
    assert!(db.load_suppressed_counts().unwrap().is_empty());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn app_history_and_events() {
    let (db, path) = temp_db("apps");
    db.set_app_history_enabled("app-x", false).unwrap();
    assert!(db.is_app_history_disabled("app-x").unwrap());
    assert!(!db
        .record_event("transcribe", "a", "b", "", "", "app-x", "s", "", 10, 5)
        .unwrap());
    assert!(db
        .record_event("transcribe", "a", "b", "", "", "app-y", "s", "", 10, 5)
        .unwrap());
    let deleted = db.delete_app_history("app-x").unwrap();
    assert_eq!(deleted, 0);
    let deleted = db.delete_app_history("app-y").unwrap();
    assert_eq!(deleted, 1);
    db.set_app_history_enabled("app-x", true).unwrap();
    assert!(!db.is_app_history_disabled("app-x").unwrap());
    let _ = std::fs::remove_file(&path);
}

#[test]
fn observe_pairs_and_stats() {
    let (db, path) = temp_db("observe");
    // Python ground truth: the asr_provider COLUMN stores the obs_key
    // (original_text or wrong_span), so distinct original_text values are
    // what create distinct observations.
    let count = db
        .observe_teacher_pair("四", "十", "", "doubao-mac", "provider-a", "", "")
        .unwrap();
    assert_eq!(count, 1);
    // Same obs_key again (provider arg does not change obs_key): dedup.
    let count = db
        .observe_teacher_pair("四", "十", "", "doubao-mac", "provider-b", "", "")
        .unwrap();
    assert_eq!(count, 1);
    let count = db
        .observe_teacher_pair("四", "十", "", "doubao-mac", "provider-c", "句一", "")
        .unwrap();
    assert_eq!(count, 2);
    let count = db
        .observe_teacher_pair("四", "十", "", "doubao-mac", "provider-d", "句二", "")
        .unwrap();
    assert_eq!(count, 3);
    // A conflicting right span resets to 0 (choices != 1).
    db.observe_teacher_pair("四", "石", "", "doubao-mac", "provider-e", "句三", "")
        .unwrap();
    let count = db
        .observe_teacher_pair("四", "十", "", "doubao-mac", "provider-f", "句四", "")
        .unwrap();
    assert_eq!(count, 0);

    let stats = db.personal_stats().unwrap();
    assert!(stats.event_counts.values().sum::<i64>() >= 4);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn delta_conflicting_confirmations_roll_back_even_with_clock_skew() {
    let (a, ap) = temp_db("conflict-a");
    let (b, bp) = temp_db("conflict-b");
    a.confirm("同音", "目标甲", "", "manual", "", "", "")
        .unwrap();
    b.confirm("独立", "保留", "", "manual", "", "", "").unwrap();
    b.confirm("同音", "目标乙", "", "manual", "", "", "")
        .unwrap();
    let before = a.export_bundle().unwrap();
    let mut page = b.export_rule_delta(0, 512).unwrap();
    let stamp = before["correction_events"][0]["created_at"]
        .as_i64()
        .unwrap();
    for offset in [-10, 0, 10] {
        page["events"][1]["created_at"] = json!(stamp + offset);
        assert!(a
            .merge_rule_delta(&page)
            .unwrap_err()
            .to_string()
            .contains("整页未导入"));
        assert_eq!(a.export_bundle().unwrap(), before);
    }
    b.forget("同音", Some("目标乙"), "", "manual", "undo", true, "", "")
        .unwrap();
    a.merge_rule_delta(&b.export_rule_delta(0, 512).unwrap())
        .unwrap();
    assert!(a
        .load_corrections()
        .unwrap()
        .contains(&("同音".into(), "目标甲".into())));
    assert_eq!(a.load_corrections().unwrap().len(), 2);
    for p in [ap, bp] {
        let _ = std::fs::remove_file(p);
    }
}

#[test]
fn delta_pages_converge_on_undo_without_forwarding_full_text() {
    let (a, ap) = temp_db("delta-a");
    let (b, bp) = temp_db("delta-b");
    a.confirm(
        "声卡",
        "声卡A",
        "",
        "manual",
        "",
        "private sentence",
        "private revision",
    )
    .unwrap();
    a.confirm("星球", "星球X", "", "manual", "", "", "")
        .unwrap();
    let first = a.export_rule_delta(0, 1).unwrap();
    assert!(!first.to_string().contains("private"));
    let cursor = first["next"].as_i64().unwrap();
    let second = a.export_rule_delta(cursor, 1).unwrap();
    assert!(a
        .export_rule_delta(second["next"].as_i64().unwrap(), 1)
        .unwrap()["events"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(b.import_portable(&first, true).is_err());
    b.merge_rule_delta(&second).unwrap();
    b.merge_rule_delta(&first).unwrap();
    b.merge_rule_delta(&first).unwrap();
    assert_eq!(b.load_corrections().unwrap().len(), 2);
    assert_eq!(b.list_events(99).unwrap().len(), 2);
    b.forget("声卡", Some("声卡A"), "", "manual", "undo", true, "", "")
        .unwrap();
    let back = b.export_rule_delta(0, 512).unwrap();
    a.merge_rule_delta(&back).unwrap();
    let events = a.list_events(99).unwrap();
    assert_eq!(events.len(), 4);
    assert_eq!(
        events.iter().filter(|e| e.event_type == "confirm").count(),
        2
    );
    assert_eq!(events.iter().filter(|e| e.event_type == "undo").count(), 1);
    assert_eq!(
        events
            .iter()
            .filter(|e| e.event_type == "remove_alias")
            .count(),
        1
    );
    assert_eq!(a.load_corrections().unwrap(), b.load_corrections().unwrap());
    let (c, cp) = temp_db("delta-c");
    let undo = b.export_rule_delta(2, 1).unwrap();
    c.merge_rule_delta(&undo).unwrap();
    c.merge_rule_delta(&first).unwrap();
    assert!(c.load_corrections().unwrap().is_empty());
    assert!(a.export_rule_delta(-1, 1).is_err());
    let mut invalid = first.clone();
    invalid["events"][0]["event_type"] = json!("delete_all");
    assert!(a.merge_rule_delta(&invalid).is_err());
    for path in [ap, bp, cp] {
        let _ = std::fs::remove_file(path);
    }
}

#[test]
fn two_devices_merge_variant_observations_once_and_preserve_undo() {
    let (a, ap) = temp_db("sync-a");
    let (b, bp) = temp_db("sync-b");
    let target = "健客模式";
    assert_eq!(
        a.observe_edit_pair("剑客模式", target, "u1", "", "edit-watch", "", "")
            .unwrap(),
        1
    );
    assert_eq!(
        b.observe_edit_pair("见客模式", target, "u2", "", "edit-watch", "", "")
            .unwrap(),
        1
    );
    let incoming = b.export_bundle().unwrap();
    a.import_portable(&incoming, false).unwrap();
    a.import_portable(&incoming, false).unwrap();
    assert_eq!(a.list_events(99).unwrap().len(), 2);
    assert!(a
        .load_corrections()
        .unwrap()
        .contains(&("见客模式".into(), target.into())));
    assert!(a
        .load_corrections()
        .unwrap()
        .contains(&("剑客模式".into(), target.into())));
    assert_eq!(
        a.observe_edit_pair("剑客模式", target, "u2", "", "edit-watch", "", "")
            .unwrap(),
        2
    );
    a.confirm("心底", "Cindy", "", "manual", "", "", "")
        .unwrap();
    let old = a.export_bundle().unwrap();
    b.import_portable(&old, false).unwrap();
    b.forget("心底", Some("Cindy"), "", "manual", "undo", true, "", "")
        .unwrap();
    let undo = b.export_bundle().unwrap();
    a.import_portable(&undo, false).unwrap();
    a.import_portable(&old, false).unwrap();
    assert!(!a
        .load_corrections()
        .unwrap()
        .iter()
        .any(|(s, _)| s == "心底"));
    assert!(!a
        .list_entries()
        .unwrap()
        .iter()
        .any(|e| e.term == "Cindy" && e.aliases.iter().any(|a| a == "心底")));
    assert_eq!(
        a.observe_edit_pair("见客模式", "其他目标", "u3", "", "edit-watch", "", "")
            .unwrap(),
        0
    );
    let _ = std::fs::remove_file(ap);
    let _ = std::fs::remove_file(bp);
}

#[test]
fn truncated_or_malformed_portable_backup_cannot_erase_local_tables() {
    let (db, path) = temp_db("incomplete-backup");
    db.confirm("错词", "正词", "", "manual", "", "", "")
        .unwrap();
    db.record_context_evidence("正词", &["语境".to_string()], 1, "", Some(3))
        .unwrap();
    db.record_candidate_ignore("正词", "", "review", Some(4))
        .unwrap();
    let original = db.export_bundle().unwrap();
    for key in [
        "ignored_apps",
        "correction_events",
        "context_evidence",
        "candidate_suppression",
        "corrections",
        "personal_entries",
    ] {
        let mut invalid = original.clone();
        invalid.as_object_mut().unwrap().remove(key);
        assert!(db.import_portable(&invalid, true).is_err(), "{key}");
        invalid[key] = if key == "corrections" {
            json!({"读法":false})
        } else {
            json!([null])
        };
        assert!(db.import_portable(&invalid, true).is_err(), "{key}");
        assert_eq!(db.export_bundle().unwrap(), original);
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn portable_import_preserves_readings_and_rolls_back_invalid_replace() {
    let (db, path) = temp_db("portable");
    db.add_hotword("Redis", "瑞迪斯", "技术", "", "manual", "", "", "")
        .unwrap();
    let mut bundle = db.export_bundle().unwrap();
    db.import_portable(&bundle, true).unwrap();
    db.import_portable(&bundle, false).unwrap();
    let entry = db.list_entries().unwrap().pop().unwrap();
    assert_eq!(entry.aliases, ["瑞迪斯"]);
    assert_eq!(entry.domain, "技术");
    assert_eq!(entry.frequency, 1);
    bundle["personal_entries"][0]["aliases"] = json!([42]);
    assert!(db.import_portable(&bundle, true).is_err());
    assert_eq!(db.list_entries().unwrap()[0].term, "Redis");
    let _ = std::fs::remove_file(path);
}

#[test]
fn export_import_roundtrip() {
    let (db, path) = temp_db("bundle");
    db.confirm("错词", "正词", "", "manual", "", "", "")
        .unwrap();
    db.record_context_evidence("正词", &["语境".to_string()], 1, "", Some(3))
        .unwrap();
    db.record_candidate_ignore("候选词", "", "review", Some(4))
        .unwrap();
    let bundle = db.export_bundle().unwrap();
    assert_eq!(bundle["schema_version"], json!(3));
    assert!(bundle["corrections"]["错词"] == json!("正词"));

    let mut path2 = path.clone().into_os_string().into_string().unwrap();
    path2.push_str(".2");
    let path2 = PathBuf::from(path2);
    let db2 = LexiconDb::new(&path2);
    db2.import_bundle(&bundle, false).unwrap();
    assert_eq!(
        db2.load_corrections().unwrap(),
        vec![("错词".to_string(), "正词".to_string())]
    );
    let scores = db2.context_scores(None).unwrap();
    assert_eq!(scores["正词"].pos.get("语境"), Some(&1));
    assert_eq!(
        db2.load_suppressed_counts().unwrap().get("候选词"),
        Some(&1)
    );
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(&path2);
}

#[test]
fn rebuild_from_events_replays_state() {
    let (db, path) = temp_db("rebuild");
    db.confirm("错词", "正词", "", "manual", "", "", "")
        .unwrap();
    db.add_hotword("热词条", "", "", "", "manual", "", "", "")
        .unwrap();
    db.forget("错词", None, "", "manual", "forget", false, "", "")
        .unwrap();
    let corrections = db.rebuild_from_events().unwrap();
    // The confirm event is replayed, then the forget event removes it;
    // the hotword entry survives as a personal entry.
    assert!(corrections.is_empty());
    let entries = db.list_entries().unwrap();
    assert!(entries.iter().any(|e| e.term == "正词"));
    assert!(entries.iter().any(|e| e.term == "热词条"));
    let _ = std::fs::remove_file(&path);
}
