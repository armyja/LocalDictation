use super::*;

impl LexiconDb {
    /// Revoke one unambiguous inferred spelling. Do not cascade through a
    /// manual entry or use a spelling as a key to remove unrelated rules.
    pub fn undo_auto_word(&self, term: &str, app: &str) -> Result<bool, StoreError> {
        if !self.exists() || app.is_empty() || !is_short_word(term) {
            return Ok(false);
        }
        let mut db = self.connect(true)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if is_app_ignored(&tx, app)? {
            return Ok(false);
        }
        let aliases: Option<String> = tx
            .query_row(
                "SELECT aliases_json FROM personal_entries p
            WHERE term=?1 AND source='windows-edit-watch' AND disabled=0
            AND NOT EXISTS(SELECT 1 FROM correction_events WHERE right_span=?1
                AND event_type IN ('hotword','confirm') AND source!='windows-edit-watch')
            AND NOT EXISTS(SELECT 1 FROM corrections WHERE original=?1)",
                [term],
                |r| r.get(0),
            )
            .optional()?;
        let Some(aliases) = aliases else {
            return Ok(false);
        };
        let aliases = parse_aliases(&aliases);
        let [wrong] = aliases.as_slice() else {
            return Ok(false);
        };
        let unsafe_rule:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM corrections c WHERE replacement=?1
            AND (original!=?2 OR NOT EXISTS(SELECT 1 FROM correction_events WHERE event_type='confirm'
            AND source='windows-edit-watch' AND wrong_span=?2 AND right_span=?1 AND created_at=c.confirmed_at)))",
            params![term,wrong],|r|r.get(0))?;
        if unsafe_rule {
            return Ok(false);
        }
        tx.execute(
            "DELETE FROM corrections WHERE original=?1 AND replacement=?2",
            params![wrong, term],
        )?;
        tx.execute("DELETE FROM personal_entries WHERE term=?", [term])?;
        let now = time_ns();
        for event in ["undo", "remove_alias", "remove_term"] {
            tx.execute("INSERT INTO correction_events(event_type,original,revised,wrong_span,right_span,app_id,source,created_at)
                VALUES(?1,?2,?3,?2,?3,'','shortcut-undo',?4)",params![event,wrong,term,now])?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn vetoed_reading(&self, wrong: &str, right: &str) -> Result<bool, StoreError> {
        if !self.exists() {
            return Ok(false);
        }
        self.connect(false)?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM correction_events
            WHERE event_type IN ('undo','forget') AND wrong_span=?1 AND right_span=?2)",
                params![wrong, right],
                |r| r.get(0),
            )
            .map_err(Into::into)
    }

    /// Only standalone words created by this shortcut can be deleted here.
    /// Editor-managed groups, learned variants and substitutions are protected.
    pub fn selected_word(&self, word: &str, app: &str, forget: bool) -> Result<bool, StoreError> {
        if !is_short_word(word) || app.is_empty() {
            return Err(StoreError("请选择单个短词".into()));
        }
        let mut db = self.connect(true)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if is_app_ignored(&tx, app)? {
            return Err(StoreError("当前应用不记录词条".into()));
        }
        let now = time_ns();
        let changed = if forget {
            tx.execute("DELETE FROM personal_entries WHERE term=?1 AND domain='shortcut' AND source='manual'
                 AND aliases_json='[]' AND NOT EXISTS(SELECT 1 FROM corrections WHERE original=?1 OR replacement=?1)",params![word])?
        } else {
            tx.execute("INSERT INTO personal_entries(term,aliases_json,domain,source,frequency,last_used_at,created_at,disabled)
               VALUES(?1,'[]','shortcut','manual',1,?2,?2,0) ON CONFLICT(term) DO NOTHING",params![word,now])?
        };
        if changed > 0 {
            tx.execute("INSERT INTO correction_events(event_type,original,revised,wrong_span,right_span,app_id,source,created_at)
                        VALUES(?1,?2,?2,'',?2,'','manual',?3)",params![if forget {"remove_term"}else{"hotword"},word,now])?;
        }
        tx.commit()?;
        Ok(changed > 0)
    }

    /// `add_hotword`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_hotword(
        &self,
        term: &str,
        alias: &str,
        domain: &str,
        app_id: &str,
        source: &str,
        asr_provider: &str,
        original_text: &str,
        revised_text: &str,
    ) -> Result<(), StoreError> {
        let now = time_ns();
        let database = self.connect(true)?;
        upsert_entry(&database, term, alias, source, domain, Some(now))?;
        if !is_app_ignored(&database, app_id)? {
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, asr_provider, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "hotword",
                    first_non_empty(original_text, first_non_empty(alias, term)),
                    first_non_empty(revised_text, term),
                    alias,
                    term,
                    app_id,
                    source,
                    asr_provider,
                    now,
                ],
            )?;
        }
        Ok(())
    }

    /// The correction bar confirms a reading in context, never a global
    /// substitution. Commit the word, bounded evidence and ignore reset together.
    pub fn remember_reading(
        &self,
        wrong: &str,
        right: &str,
        app_id: &str,
        nearby: &[String],
    ) -> Result<(), StoreError> {
        let (wrong, right) = (wrong.trim(), right.trim());
        if wrong.is_empty() || right.is_empty() || wrong == right {
            return Err(StoreError("请填写不同的原词和正确词".into()));
        }
        let mut conn = self.connect(true)?;
        let db = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if is_app_ignored(&db, app_id)? {
            return Err(StoreError("当前应用已暂停记录".into()));
        }
        let now = time_ns();
        upsert_entry(&db, right, wrong, "correction-bar", "", Some(now))?;
        db.execute("DELETE FROM candidate_suppression WHERE term=?", [right])?;
        db.execute("INSERT INTO correction_events(event_type,original,revised,wrong_span,right_span,app_id,source,created_at)
            VALUES ('hotword',?1,?2,?1,?2,?3,'correction-bar',?4)", params![wrong,right,app_id,now])?;
        let mut unique = std::collections::BTreeSet::new();
        for token in nearby.iter().take(6).map(|s| s.trim()) {
            if token != right
                && token != wrong
                && (1..=8).contains(&token.chars().count())
                && unique.insert(token)
            {
                db.execute("INSERT INTO context_evidence(term,token,polarity,count,updated_at) VALUES(?,?,1,1,?)
                    ON CONFLICT(term,token,polarity) DO UPDATE SET count=count+1, updated_at=MAX(updated_at,excluded.updated_at)",params![right,token,now])?;
            }
        }
        db.commit()?;
        Ok(())
    }

    /// `confirm`.
    #[allow(clippy::too_many_arguments)]
    pub fn confirm(
        &self,
        original: &str,
        replacement: &str,
        app_id: &str,
        source: &str,
        asr_provider: &str,
        original_text: &str,
        revised_text: &str,
    ) -> Result<(), StoreError> {
        let now = time_ns();
        let database = self.connect(true)?;
        database.execute(
            "INSERT INTO corrections VALUES (?, ?, ?)
             ON CONFLICT(original) DO UPDATE SET
                replacement = excluded.replacement, confirmed_at = excluded.confirmed_at",
            params![original, replacement, now],
        )?;
        upsert_entry(&database, replacement, original, source, "", Some(now))?;
        if has_table(&database, "candidate_suppression")? {
            database.execute(
                "DELETE FROM candidate_suppression WHERE term = ?",
                params![replacement],
            )?;
        }
        if !is_app_ignored(&database, app_id)? {
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, asr_provider, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    "confirm",
                    first_non_empty(original_text, original),
                    first_non_empty(revised_text, replacement),
                    original,
                    replacement,
                    app_id,
                    source,
                    asr_provider,
                    now,
                ],
            )?;
        }
        Ok(())
    }

    /// `forget`. `expected` mirrors Python's `expected=None` (NULL-safe match).
    #[allow(clippy::too_many_arguments)]
    pub fn forget(
        &self,
        original: &str,
        expected: Option<&str>,
        app_id: &str,
        source: &str,
        event_type: &str,
        remove_alias: bool,
        original_text: &str,
        revised_text: &str,
    ) -> Result<bool, StoreError> {
        if !self.exists() {
            return Ok(false);
        }
        let now = time_ns();
        let database = self.connect(true)?;
        let row: Option<(String,)> = database
            .query_row(
                "SELECT replacement FROM corrections WHERE original = ?",
                params![original],
                |row| Ok((row.get(0)?,)),
            )
            .ok();
        let deleted = database.execute(
            "DELETE FROM corrections WHERE original = ? AND (? IS NULL OR replacement = ?)",
            params![original, expected, expected],
        )? > 0;
        if deleted {
            let target = if let Some(expected) = expected {
                if !expected.is_empty() {
                    expected.to_string()
                } else {
                    row.as_ref().map(|r| r.0.clone()).unwrap_or_default()
                }
            } else {
                row.as_ref().map(|r| r.0.clone()).unwrap_or_default()
            };
            let action = if event_type == "undo" {
                "undo"
            } else {
                "forget"
            };
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    action,
                    first_non_empty(original_text, original),
                    first_non_empty(revised_text, target.as_str()),
                    original,
                    target.as_str(),
                    app_id,
                    source,
                    now,
                ],
            )?;
            if remove_alias && !target.is_empty() {
                drop_alias(&database, &target, original)?;
                database.execute(
                    "INSERT INTO correction_events (
                        event_type, original, revised, wrong_span, right_span,
                        app_id, source, created_at
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        "remove_alias",
                        original,
                        target.as_str(),
                        original,
                        target.as_str(),
                        app_id,
                        source,
                        now
                    ],
                )?;
            }
        }
        Ok(deleted)
    }

    /// `remove_entry`.
    pub fn remove_entry(
        &self,
        term: &str,
        alias: &str,
        app_id: &str,
        source: &str,
    ) -> Result<bool, StoreError> {
        let term = term.trim();
        let alias = alias.trim();
        if term.is_empty() || !self.exists() {
            return Ok(false);
        }
        let now = time_ns();
        let database = self.connect(true)?;
        let alias_key = if alias.is_empty() { term } else { alias };
        let mut statement = database.prepare(
            "SELECT original, replacement FROM corrections WHERE replacement = ? OR original = ?",
        )?;
        let matched: Vec<(String, String)> = statement
            .query_map(params![term, alias_key], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let deleted =
            database.execute("DELETE FROM personal_entries WHERE term = ?", params![term])? > 0;
        for (orig, repl) in &matched {
            database.execute(
                "DELETE FROM corrections WHERE original = ? AND replacement = ?",
                params![orig, repl],
            )?;
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params!["forget", orig, repl, orig, repl, app_id, source, now],
            )?;
        }
        if !alias.is_empty() && !matched.iter().any(|(orig, _)| orig == alias) {
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params!["forget", alias, term, alias, term, app_id, source, now],
            )?;
        }
        if deleted {
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params!["remove_term", term, term, "", term, app_id, source, now],
            )?;
        }
        Ok(deleted || !matched.is_empty())
    }

    /// `touch_used_hotwords`. `now_ns` mirrors Python's `now_ns=None`.
    pub fn touch_used_hotwords(
        &self,
        terms: &[String],
        now_ns: Option<i64>,
    ) -> Result<usize, StoreError> {
        let mut unique: Vec<String> = Vec::new();
        for term in terms {
            if !term.is_empty() && !unique.contains(term) {
                unique.push(term.clone());
            }
        }
        if unique.is_empty() || !self.exists() {
            return Ok(0);
        }
        let now = now_ns.unwrap_or_else(time_ns);
        let database = self.connect(true)?;
        if !has_table(&database, "personal_entries")? {
            return Ok(0);
        }
        let mut updated = 0;
        for term in &unique {
            updated += database.execute(
                "UPDATE personal_entries
                 SET frequency = frequency + 1, last_used_at = ?
                 WHERE term = ? AND disabled = 0",
                params![now, term],
            )?;
        }
        Ok(updated)
    }

    /// `prune_stale_auto_hotwords`.
    pub fn prune_stale_auto_hotwords(
        &self,
        ttl_days: i64,
        now_ns: Option<i64>,
    ) -> Result<Vec<String>, StoreError> {
        if ttl_days <= 0 || !self.exists() {
            return Ok(Vec::new());
        }
        let now = now_ns.unwrap_or_else(time_ns);
        let cutoff = now - ttl_days.saturating_mul(DAY_NS);
        let database = self.connect(true)?;
        if !has_table(&database, "personal_entries")? {
            return Ok(Vec::new());
        }
        let placeholders = vec!["?"; AUTO_HOTWORD_SOURCES.len()].join(",");
        let sql = format!(
            "SELECT term FROM personal_entries
             WHERE disabled = 0
               AND frequency <= 1
               AND source IN ({placeholders})
               AND last_used_at < ?
               AND term NOT IN (SELECT replacement FROM corrections)"
        );
        let mut statement = database.prepare(&sql)?;
        let now_value = now;
        let rows: Vec<String> = statement
            .query_map(
                params![
                    AUTO_HOTWORD_SOURCES[0],
                    AUTO_HOTWORD_SOURCES[1],
                    AUTO_HOTWORD_SOURCES[2],
                    AUTO_HOTWORD_SOURCES[3],
                    AUTO_HOTWORD_SOURCES[4],
                    cutoff,
                ],
                |row| row.get(0),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        for term in &rows {
            database.execute("DELETE FROM personal_entries WHERE term = ?", params![term])?;
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    source, created_at
                ) VALUES (?, ?, ?, ?, ?, 'ttl-prune', ?)",
                params!["remove_term", term, term, "", term, now_value],
            )?;
        }
        Ok(rows)
    }
}
