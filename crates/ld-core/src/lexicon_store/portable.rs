use super::*;

impl LexiconDb {
    /// `rebuild_from_events`.
    pub fn rebuild_from_events(&self) -> Result<Vec<(String, String)>, StoreError> {
        if !self.exists() {
            return Ok(Vec::new());
        }
        let database = self.connect(true)?;
        let mut statement = database.prepare(
            "SELECT event_type, wrong_span, right_span, source, created_at
             FROM correction_events ORDER BY id ASC",
        )?;
        let rows: Vec<(String, String, String, String, i64)> = statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        database.execute("DELETE FROM corrections", params![])?;
        database.execute("DELETE FROM personal_entries", params![])?;
        if has_table(&database, "context_evidence")? {
            database.execute("DELETE FROM context_evidence", params![])?;
        }
        if has_table(&database, "candidate_suppression")? {
            database.execute("DELETE FROM candidate_suppression", params![])?;
        }
        for (event_type, wrong_span, right_span, source, created_at) in rows {
            if event_type == "confirm" && !wrong_span.is_empty() && !right_span.is_empty() {
                database.execute(
                    "INSERT INTO corrections VALUES (?, ?, ?)
                     ON CONFLICT(original) DO UPDATE SET
                        replacement = excluded.replacement, confirmed_at = excluded.confirmed_at",
                    params![wrong_span, right_span, created_at],
                )?;
                let source = if source.is_empty() {
                    "rebuild"
                } else {
                    &source
                };
                upsert_entry(
                    &database,
                    &right_span,
                    &wrong_span,
                    source,
                    "",
                    Some(created_at),
                )?;
            } else if event_type == "hotword" && !right_span.is_empty() {
                let source = if source.is_empty() {
                    "rebuild"
                } else {
                    &source
                };
                upsert_entry(
                    &database,
                    &right_span,
                    &wrong_span,
                    source,
                    "",
                    Some(created_at),
                )?;
            } else if matches!(event_type.as_str(), "forget" | "undo") && !wrong_span.is_empty() {
                database.execute(
                    "DELETE FROM corrections WHERE original = ?",
                    params![wrong_span],
                )?;
            } else if event_type == "demote" && !wrong_span.is_empty() && !right_span.is_empty() {
                database.execute(
                    "DELETE FROM corrections WHERE original = ? AND replacement = ?",
                    params![wrong_span, right_span],
                )?;
            } else if event_type == "remove_alias" {
                drop_alias(&database, &right_span, &wrong_span)?;
            } else if event_type == "remove_term" {
                database.execute(
                    "DELETE FROM personal_entries WHERE term = ?",
                    params![right_span],
                )?;
            } else if event_type == "ignore" && !right_span.is_empty() {
                database.execute(
                    "INSERT INTO candidate_suppression VALUES (?, 1, ?)
                     ON CONFLICT(term) DO UPDATE SET
                        ignore_count = candidate_suppression.ignore_count + 1,
                        last_ignored_at = excluded.last_ignored_at",
                    params![right_span, created_at],
                )?;
            }
        }
        self.load_corrections()
    }

    /// `export_bundle` (ordered maps mirror Python dict insertion order).
    pub fn export_bundle(&self) -> Result<Value, StoreError> {
        if !self.exists() {
            return Ok(json!({
                "schema_version": SCHEMA_VERSION,
                "corrections": {},
                "personal_entries": [],
                "correction_events": [],
                "ignored_apps": [],
                "context_evidence": [],
                "candidate_suppression": [],
            }));
        }
        let corrections = self.load_corrections()?;
        let entries = self.list_entries()?;
        let mut events = self.list_events(10_000)?;
        events.reverse();
        let database = self.connect(false)?;
        let mut ignored: Vec<String> = Vec::new();
        if has_table(&database, "ignored_apps")? {
            let mut statement =
                database.prepare("SELECT app_id FROM ignored_apps ORDER BY app_id")?;
            ignored = statement
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
        }
        let mut ctx_rows = Vec::new();
        if has_table(&database, "context_evidence")? {
            let mut statement = database.prepare(
                "SELECT term, token, polarity, count, updated_at FROM context_evidence ORDER BY term, token",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(json!({
                    "term": row.get::<_, String>(0)?,
                    "token": row.get::<_, String>(1)?,
                    "polarity": row.get::<_, i64>(2)?,
                    "count": row.get::<_, i64>(3)?,
                    "updated_at": row.get::<_, i64>(4)?,
                }))
            })?;
            ctx_rows = rows.collect::<Result<Vec<_>, _>>()?;
        }
        let mut sup_rows = Vec::new();
        if has_table(&database, "candidate_suppression")? {
            let mut statement = database.prepare(
                "SELECT term, ignore_count, last_ignored_at FROM candidate_suppression ORDER BY term",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(json!({
                    "term": row.get::<_, String>(0)?,
                    "ignore_count": row.get::<_, i64>(1)?,
                    "last_ignored_at": row.get::<_, i64>(2)?,
                }))
            })?;
            sup_rows = rows.collect::<Result<Vec<_>, _>>()?;
        }
        let mut corrections_map = Map::new();
        for (original, replacement) in corrections {
            corrections_map.insert(original, Value::String(replacement));
        }
        let mut entries_value = Vec::new();
        for entry in entries {
            entries_value.push(json!({
                "term": entry.term,
                "aliases": entry.aliases,
                "domain": entry.domain,
                "source": entry.source,
                "frequency": entry.frequency,
                "last_used_at": entry.last_used_at,
                "created_at": entry.created_at,
                "disabled": entry.disabled,
            }));
        }
        let mut events_value = Vec::new();
        for event in events {
            events_value.push(json!({
                "id": event.id,
                "event_type": event.event_type,
                "original": event.original,
                "revised": event.revised,
                "wrong_span": event.wrong_span,
                "right_span": event.right_span,
                "app_id": event.app_id,
                "source": event.source,
                "asr_provider": event.asr_provider,
                "audio_ms": event.audio_ms,
                "decode_ms": event.decode_ms,
                "created_at": event.created_at,
            }));
        }
        Ok(json!({
            "schema_version": SCHEMA_VERSION,
            "corrections": corrections_map,
            "personal_entries": entries_value,
            "correction_events": events_value,
            "ignored_apps": ignored,
            "context_evidence": ctx_rows,
            "candidate_suppression": sup_rows,
        }))
    }

    /// A cursor belongs to one source database and one recipient. Only
    /// word-level rule events travel, never whole utterances or audio.
    pub fn export_rule_delta(&self, after: i64, limit: usize) -> Result<Value, StoreError> {
        if after < 0 || !(1..=512).contains(&limit) || !self.exists() {
            return Err(StoreError(
                "需要已有词库、非负游标和 1 到 512 条的分页大小".into(),
            ));
        }
        let database = self.connect(false)?;
        let mut query = database.prepare(
            "SELECT id,event_type,wrong_span,right_span,created_at,asr_provider,app_id,source
             FROM correction_events e WHERE id>? AND event_type IN
             ('edit_observe','confirm','undo','forget','demote','remove_alias')
             AND wrong_span<>'' AND right_span<>'' AND NOT EXISTS
             (SELECT 1 FROM ignored_apps i WHERE i.app_id=e.app_id)
             ORDER BY id LIMIT ?",
        )?;
        let mut rows = query.query(params![after, limit as i64])?;
        let mut events = Vec::new();
        let mut next = after;
        while let Some(row) = rows.next()? {
            next = row.get::<_, i64>(0)?;
            events.push(json!({"event_type":row.get::<_,String>(1)?,
                "wrong_span":row.get::<_,String>(2)?, "right_span":row.get::<_,String>(3)?,
                "created_at":row.get::<_,i64>(4)?, "asr_provider":row.get::<_,String>(5)?,
                "app_id":row.get::<_,String>(6)?, "source":row.get::<_,String>(7)?}));
        }
        Ok(json!({"format":"ld-rule-events-v1","after":after,"next":next,"events":events}))
    }

    /// A delta must never be used as a replacement snapshot.
    pub fn merge_rule_delta(&self, delta: &Value) -> Result<(), StoreError> {
        let events = delta["events"]
            .as_array()
            .filter(|rows| rows.len() <= 512 && delta["format"] == "ld-rule-events-v1")
            .ok_or_else(|| StoreError("无效的增量文件".into()))?;
        let mut normalized = Vec::with_capacity(events.len());
        for event in events {
            if !matches!(
                event["event_type"].as_str(),
                Some("edit_observe" | "confirm" | "undo" | "forget" | "demote" | "remove_alias")
            ) || event["created_at"].as_i64().unwrap_or(0) <= 0
                || ["wrong_span", "right_span"].iter().any(|k| {
                    event[*k]
                        .as_str()
                        .is_none_or(|s| s.is_empty() || s.len() > 4096)
                })
                || ["asr_provider", "app_id", "source"]
                    .iter()
                    .any(|k| event[*k].as_str().is_none_or(|s| s.len() > 1024))
            {
                return Err(StoreError("无效的词级事件".into()));
            }
            normalized.push(json!({"event_type":event["event_type"],"wrong_span":event["wrong_span"],
                "right_span":event["right_span"],"original":event["wrong_span"],"revised":event["right_span"],
                "created_at":event["created_at"],"asr_provider":event["asr_provider"],
                "app_id":event["app_id"],"source":event["source"]}));
        }
        self.import_inner(
            &json!({"correction_events":normalized,"personal_entries":[]}),
            false,
            true,
            true,
        )
    }

    /// `import_bundle`.
    pub fn import_bundle(&self, bundle: &Value, replace: bool) -> Result<(), StoreError> {
        self.import_inner(bundle, replace, false, false)
    }

    /// Windows portable import also restores standalone vocabulary. Retain the
    /// old API above for clients replaying the Python v3 compatibility corpus.
    pub fn import_portable(&self, bundle: &Value, replace: bool) -> Result<(), StoreError> {
        if bundle["schema_version"].as_i64() != Some(SCHEMA_VERSION)
            || !bundle["corrections"].is_object()
            || !bundle["personal_entries"].is_array()
        {
            return Err(StoreError("需要完整的 v3 词库备份".into()));
        }
        // Never treat a missing or unreadable section as an empty table
        // during replacement. Merge still accepts omitted optional sections.
        let nonempty = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
        if bundle["corrections"]
            .as_object()
            .unwrap()
            .iter()
            .any(|(k, v)| k.trim().is_empty() || !nonempty(v))
        {
            return Err(StoreError("备份含无效替换规则".into()));
        }
        for key in [
            "ignored_apps",
            "correction_events",
            "context_evidence",
            "candidate_suppression",
        ] {
            if !replace && bundle.get(key).is_none() {
                continue;
            }
            let valid = bundle[key].as_array().is_some_and(|rows| {
                rows.iter().all(|row| match key {
                    "ignored_apps" => nonempty(row),
                    "correction_events" => {
                        nonempty(&row["event_type"])
                            && row["created_at"].as_i64().is_some_and(|n| n > 0)
                            && [
                                "original",
                                "revised",
                                "wrong_span",
                                "right_span",
                                "app_id",
                                "source",
                                "asr_provider",
                            ]
                            .iter()
                            .all(|s| row[*s].is_string())
                    }
                    "context_evidence" => {
                        nonempty(&row["term"])
                            && nonempty(&row["token"])
                            && matches!(row["polarity"].as_i64(), Some(1 | -1))
                            && row["count"].as_i64().is_some_and(|n| n > 0)
                    }
                    _ => {
                        nonempty(&row["term"])
                            && row["ignore_count"].as_i64().is_some_and(|n| n > 0)
                    }
                })
            });
            if !valid {
                return Err(StoreError(format!("词库备份缺失或损坏（{key}）")));
            }
        }
        self.import_inner(bundle, replace, true, false)
    }

    fn import_inner(
        &self,
        bundle: &Value,
        replace: bool,
        portable: bool,
        delta: bool,
    ) -> Result<(), StoreError> {
        if !bundle.is_object() {
            return Err(StoreError("Bundle must be a JSON object".to_string()));
        }
        let mut connection = self.connect(true)?;
        let database =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if replace {
            database.execute("DELETE FROM corrections", params![])?;
            database.execute("DELETE FROM personal_entries", params![])?;
            database.execute("DELETE FROM correction_events", params![])?;
            database.execute("DELETE FROM ignored_apps", params![])?;
            database.execute("DELETE FROM context_evidence", params![])?;
            database.execute("DELETE FROM candidate_suppression", params![])?;
        }
        let now = time_ns();
        let mut confirmed = std::collections::BTreeSet::new();
        let mut observations = std::collections::BTreeSet::new();
        if portable {
            database.execute_batch("CREATE INDEX IF NOT EXISTS idx_ld_event_pair ON correction_events(event_type,wrong_span,right_span,created_at)")?;
        }
        if let Some(ignored) = bundle.get("ignored_apps").and_then(Value::as_array) {
            for app_id in ignored {
                if let Some(app_id) = app_id.as_str() {
                    let trimmed = app_id.trim();
                    if !trimmed.is_empty() {
                        database.execute(
                            "INSERT OR REPLACE INTO ignored_apps (app_id, disabled_at) VALUES (?, ?)",
                            params![trimmed, now],
                        )?;
                    }
                }
            }
        }
        if let Some(events) = bundle.get("correction_events").and_then(Value::as_array) {
            for event in events {
                let event = match event.as_object() {
                    Some(event) => event,
                    None => continue,
                };
                if portable {
                    let kind = py_str(event.get("event_type"), "confirm");
                    let wrong = py_str(event.get("wrong_span"), "");
                    let right = py_str(event.get("right_span"), "");
                    let app = py_str(event.get("app_id"), "");
                    if is_app_ignored(&database, &app)? {
                        continue;
                    }
                    let stamp = py_int(event.get("created_at"));
                    let key = py_str(event.get("asr_provider"), "");
                    if stamp <= 0 {
                        return Err(StoreError("事件缺少时间戳".into()));
                    }
                    // IDs are local SQLite rowids. Use the originating event
                    // fields, which survive forwarding through a third peer.
                    let seen:bool=database.query_row("SELECT EXISTS(SELECT 1 FROM correction_events
                        WHERE event_type=? AND wrong_span=? AND right_span=? AND created_at=? AND asr_provider=? AND app_id=? AND source=?
                        AND (event_type IN ('edit_observe','confirm','undo','forget','demote','remove_alias')
                          OR (original=? AND revised=? AND audio_ms=? AND decode_ms=?)))",
                        params![kind,wrong,right,stamp,key,app,py_str(event.get("source"),"import"),
                            py_str(event.get("original"),""),py_str(event.get("revised"),""),
                            py_int(event.get("audio_ms")),py_int(event.get("decode_ms"))],|r|r.get(0))?;
                    if seen {
                        continue;
                    }
                    if delta && kind == "confirm" {
                        confirmed.insert((stamp, wrong.clone(), right.clone()));
                    }
                    if kind == "edit_observe"
                        && crate::edit_learning::is_safe_auto_promote_pair(&wrong, &right)
                    {
                        observations.insert((wrong, right));
                    }
                }
                database.execute(
                    "INSERT INTO correction_events (
                        event_type, original, revised, wrong_span, right_span,
                        app_id, source, asr_provider, audio_ms, decode_ms, created_at
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        py_str(event.get("event_type"), "confirm"),
                        py_str(event.get("original"), ""),
                        py_str(event.get("revised"), ""),
                        py_str(event.get("wrong_span"), ""),
                        py_str(event.get("right_span"), ""),
                        py_str(event.get("app_id"), ""),
                        py_str(event.get("source"), "import"),
                        py_str(event.get("asr_provider"), ""),
                        py_int(event.get("audio_ms")),
                        py_int(event.get("decode_ms")),
                        py_int_or(event.get("created_at"), now),
                    ],
                )?;
            }
        }
        if portable {
            for entry in bundle["personal_entries"].as_array().unwrap() {
                let term = entry["term"]
                    .as_str()
                    .filter(|term| !term.trim().is_empty())
                    .ok_or_else(|| StoreError("词库包含空词条".into()))?;
                let aliases = entry["aliases"]
                    .as_array()
                    .ok_or_else(|| StoreError("词条读法格式无效".into()))?;
                let mut combined = Vec::new();
                for value in aliases {
                    let alias = value
                        .as_str()
                        .ok_or_else(|| StoreError("词条读法必须是文字".into()))?
                        .to_owned();
                    if !combined.contains(&alias) {
                        combined.push(alias);
                    }
                }
                let existing = database.query_row(
                    "SELECT aliases_json FROM personal_entries WHERE term=?",
                    [term],
                    |r| r.get::<_, String>(0),
                );
                match existing {
                    Ok(old) => {
                        for alias in parse_aliases(&old) {
                            if !combined.contains(&alias) {
                                combined.push(alias);
                            }
                        }
                    }
                    Err(rusqlite::Error::QueryReturnedNoRows) => {}
                    Err(e) => return Err(e.into()),
                }
                database.execute("INSERT INTO personal_entries(term,aliases_json,domain,source,frequency,last_used_at,created_at,disabled)
                    VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(term) DO UPDATE SET
                    aliases_json=excluded.aliases_json,frequency=MAX(frequency,excluded.frequency),
                    last_used_at=MAX(last_used_at,excluded.last_used_at),disabled=MAX(disabled,excluded.disabled),
                    domain=CASE WHEN domain='' THEN excluded.domain ELSE domain END",
                    params![term,py_json_dumps_str_list(&combined),entry["domain"].as_str().unwrap_or(""),
                    entry["source"].as_str().unwrap_or("import"),entry["frequency"].as_i64().unwrap_or(1).max(1),
                    entry["last_used_at"].as_i64().unwrap_or(now),entry["created_at"].as_i64().unwrap_or(now),
                    entry["disabled"].as_i64().unwrap_or(0).clamp(0,1)])?;
            }
        }
        if let Some(corrections) = bundle.get("corrections").and_then(Value::as_object) {
            for (original, replacement) in corrections {
                if let Some(replacement) = replacement.as_str() {
                    if !original.is_empty() && !replacement.is_empty() {
                        database.execute(
                            "INSERT INTO corrections VALUES (?, ?, ?)
                             ON CONFLICT(original) DO UPDATE SET
                                replacement = excluded.replacement, confirmed_at = excluded.confirmed_at",
                            params![original, replacement, now],
                        )?;
                        if !portable
                            || !database.query_row(
                                "SELECT EXISTS(SELECT 1 FROM personal_entries WHERE term=?)",
                                [replacement],
                                |r| r.get::<_, bool>(0),
                            )?
                        {
                            upsert_entry(
                                &database,
                                replacement,
                                original,
                                "import",
                                "",
                                Some(now),
                            )?;
                        }
                    }
                }
            }
        }
        if let Some(evidence) = bundle.get("context_evidence").and_then(Value::as_array) {
            for ev in evidence {
                let ev = match ev.as_object() {
                    Some(ev) => ev,
                    None => continue,
                };
                let term = py_str_trim(ev.get("term"));
                let token = py_str_trim(ev.get("token"));
                let polarity = py_int_or(ev.get("polarity"), 0);
                let count = py_int_or(ev.get("count"), 1).max(1);
                let updated_at = py_int_or(ev.get("updated_at"), now);
                if !term.is_empty() && !token.is_empty() && matches!(polarity, 1 | -1) {
                    database.execute(
                        "INSERT INTO context_evidence (term, token, polarity, count, updated_at)
                         VALUES (?, ?, ?, ?, ?)
                         ON CONFLICT(term, token, polarity) DO UPDATE SET
                            count = MAX(context_evidence.count, excluded.count),
                            updated_at = MAX(context_evidence.updated_at, excluded.updated_at)",
                        params![term, token, polarity, count, updated_at],
                    )?;
                }
            }
        }
        if let Some(suppression) = bundle
            .get("candidate_suppression")
            .and_then(Value::as_array)
        {
            for sup in suppression {
                let sup = match sup.as_object() {
                    Some(sup) => sup,
                    None => continue,
                };
                let term = py_str_trim(sup.get("term"));
                let count = py_int_or(sup.get("ignore_count"), 0);
                let ts = py_int_or(sup.get("last_ignored_at"), now);
                if !term.is_empty() && count > 0 {
                    database.execute(
                        "INSERT INTO candidate_suppression (term, ignore_count, last_ignored_at)
                         VALUES (?, ?, ?)
                         ON CONFLICT(term) DO UPDATE SET
                            ignore_count = MAX(candidate_suppression.ignore_count, excluded.ignore_count),
                            last_ignored_at = MAX(candidate_suppression.last_ignored_at, excluded.last_ignored_at)",
                        params![term, count, ts],
                    )?;
                }
            }
        }
        if portable && !replace {
            // A local or incoming undo vetoes replay of an old snapshot.
            database.execute("DELETE FROM corrections WHERE EXISTS(
                SELECT 1 FROM correction_events e WHERE e.event_type IN ('undo','forget','demote')
                AND e.wrong_span=corrections.original AND e.right_span=corrections.replacement
                AND NOT EXISTS (SELECT 1 FROM correction_events c WHERE c.event_type='confirm'
                AND c.wrong_span=e.wrong_span AND c.right_span=e.right_span AND c.created_at>e.created_at))",[])?;
            for (stamp, wrong, right) in confirmed {
                // Do not resurrect a vetoed pair, even transiently. In
                // particular it must not compete with a different active term.
                if database.query_row(
                    "SELECT EXISTS(SELECT 1 FROM correction_events WHERE event_type IN ('undo','forget','demote')
                       AND wrong_span=? AND right_span=? AND created_at>=?)",
                    params![wrong,right,stamp], |r|r.get::<_,bool>(0))? {continue;}
                // Wall clocks and lexical ordering cannot establish user intent.
                // Preserve both devices and roll back this page on any conflict.
                if database.query_row(
                    "SELECT EXISTS(SELECT 1 FROM corrections WHERE original=? AND replacement<>?)",
                    params![wrong, right],
                    |r| r.get::<_, bool>(0),
                )? {
                    return Err(StoreError(
                        "增量中同一原词有不同确认目标，整页未导入，请保留两端备份和原游标".into(),
                    ));
                }
                let changed = database.execute(
                    "INSERT INTO corrections VALUES(?,?,?)
                     ON CONFLICT(original) DO UPDATE SET replacement=excluded.replacement,
                     confirmed_at=excluded.confirmed_at WHERE excluded.confirmed_at>confirmed_at",
                    params![wrong, right, stamp],
                )?;
                if changed > 0
                    && !database.query_row(
                        "SELECT EXISTS(SELECT 1 FROM personal_entries
                        WHERE term=? AND disabled<>0)",
                        [&right],
                        |row| row.get::<_, bool>(0),
                    )?
                {
                    upsert_entry(&database, &right, &wrong, "sync", "", Some(stamp))?;
                }
            }
            let mut removed=database.prepare("SELECT DISTINCT wrong_span,right_span FROM correction_events e
                WHERE event_type IN ('undo','remove_alias') AND NOT EXISTS(
                SELECT 1 FROM correction_events c WHERE c.event_type IN ('confirm','hotword')
                AND c.wrong_span=e.wrong_span AND c.right_span=e.right_span AND c.created_at>e.created_at)")?;
            let removed = removed
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            for (alias, term) in removed {
                drop_alias(&database, &term, &alias)?;
            }
            for (wrong, right) in observations {
                if observation_count(&database, &wrong, &right)? >= 2 {
                    let reading = crate::phonetic::han_pinyin(&wrong);
                    let mut query=database.prepare("SELECT DISTINCT wrong_span FROM correction_events WHERE event_type='edit_observe' AND right_span=?")?;
                    let variants = query
                        .query_map([&right], |row| row.get::<_, String>(0))?
                        .collect::<Result<Vec<_>, _>>()?;
                    for wrong in variants {
                        if !crate::edit_learning::is_safe_auto_promote_pair(&wrong, &right)
                            || crate::phonetic::han_pinyin(&wrong) != reading
                        {
                            continue;
                        }
                        let inserted = database.execute(
                            "INSERT OR IGNORE INTO corrections VALUES (?,?,?)",
                            params![wrong, right, now],
                        )?;
                        if inserted > 0 {
                            upsert_entry(
                                &database,
                                &right,
                                &wrong,
                                "merged-observations",
                                "",
                                Some(now),
                            )?;
                        }
                    }
                }
            }
        }
        database.commit()?;
        Ok(())
    }
}
