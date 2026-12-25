use super::*;

impl LexiconDb {
    /// The compatibility API retains its historic behavior. Windows
    /// maintenance only demotes rules traceable to automatic observations.
    pub fn demote_stale_rules(
        &self,
        days: i64,
        now_ns: Option<i64>,
    ) -> Result<Vec<RuleRow>, StoreError> {
        self.demote_matching(days, now_ns, false)
    }
    pub fn demote_stale_auto_rules(
        &self,
        days: i64,
        now_ns: Option<i64>,
    ) -> Result<Vec<RuleRow>, StoreError> {
        self.demote_matching(days, now_ns, true)
    }
    fn demote_matching(
        &self,
        ttl_days: i64,
        now_ns: Option<i64>,
        auto_only: bool,
    ) -> Result<Vec<RuleRow>, StoreError> {
        if !self.exists() || ttl_days <= 0 {
            return Ok(Vec::new());
        }
        let now = now_ns.unwrap_or_else(time_ns);
        let cutoff = now - ttl_days.saturating_mul(DAY_NS);
        let mut demoted = Vec::new();
        let database = self.connect(true)?;
        if !has_table(&database, "corrections")? || !has_table(&database, "personal_entries")? {
            return Ok(Vec::new());
        }
        let mut statement = database.prepare(
            "SELECT c.original, c.replacement, c.confirmed_at, COALESCE(p.last_used_at, c.confirmed_at) AS active_at
             FROM corrections c
             LEFT JOIN personal_entries p ON p.term = c.replacement
             WHERE c.confirmed_at < ? AND COALESCE(p.last_used_at, c.confirmed_at) < ?
             AND (NOT ? OR EXISTS(SELECT 1 FROM correction_events WHERE event_type='confirm'
                 AND wrong_span=c.original AND right_span=c.replacement AND created_at=c.confirmed_at
                 AND source IN ('windows-edit-watch','edit-watch','cyime-field-edit','cyime-commit-watch')))",
        )?;
        let rows = statement
            .query_map(params![cutoff, cutoff, auto_only], |row| {
                Ok(RuleRow {
                    original: row.get(0)?,
                    replacement: row.get(1)?,
                    confirmed_at: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for row in rows {
            database.execute(
                "DELETE FROM corrections WHERE original = ? AND replacement = ?",
                params![row.original, row.replacement],
            )?;
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span, source, created_at
                ) VALUES ('demote', ?, ?, ?, ?, 'ttl-demote', ?)",
                params![
                    row.original,
                    row.replacement,
                    row.original,
                    row.replacement,
                    now
                ],
            )?;
            demoted.push(row);
        }
        Ok(demoted)
    }

    /// `personal_stats`.
    pub fn personal_stats(&self) -> Result<PersonalStats, StoreError> {
        if !self.exists() {
            return Ok(PersonalStats {
                total_terms: 0,
                rules_count: 0,
                pending_count: 0,
                context_pos_count: 0,
                context_neg_count: 0,
                suppressed_count: 0,
                speech_audio_ms: 0,
                event_counts: BTreeMap::new(),
                ignored_apps: Vec::new(),
                top_terms: Vec::new(),
            });
        }
        let database = self.connect(false)?;
        let mut rules: BTreeMap<String, String> = BTreeMap::new();
        if has_table(&database, "corrections")? {
            let mut statement =
                database.prepare("SELECT original, replacement FROM corrections")?;
            for row in statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })? {
                let (k, v) = row?;
                rules.insert(k, v);
            }
        }
        let entries = self.list_entries()?;
        let active: Vec<&EntryRow> = entries.iter().filter(|e| e.disabled == 0).collect();
        let rule_targets: std::collections::BTreeSet<&str> =
            rules.values().map(String::as_str).collect();
        let mut event_counts = BTreeMap::new();
        let mut speech_ms = 0i64;
        if has_table(&database, "correction_events")? {
            let mut statement = database.prepare(
                "SELECT event_type, COUNT(*) FROM correction_events GROUP BY event_type",
            )?;
            for row in statement.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })? {
                let (k, v) = row?;
                event_counts.insert(k, v);
            }
            speech_ms = database
                .query_row(
                    "SELECT COALESCE(SUM(audio_ms), 0) FROM correction_events WHERE event_type = 'transcribe'",
                    params![],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or(0);
        }
        let mut ctx_pos = 0i64;
        let mut ctx_neg = 0i64;
        if has_table(&database, "context_evidence")? {
            let mut statement = database
                .prepare("SELECT polarity, COUNT(*) FROM context_evidence GROUP BY polarity")?;
            for row in
                statement.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))?
            {
                let (pol, cnt) = row?;
                if pol > 0 {
                    ctx_pos = cnt;
                } else {
                    ctx_neg = cnt;
                }
            }
        }
        let mut suppressed = 0i64;
        if has_table(&database, "candidate_suppression")? {
            suppressed = database
                .query_row(
                    "SELECT COUNT(*) FROM candidate_suppression WHERE ignore_count >= 3",
                    params![],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or(0);
        }
        let mut ignored_apps = Vec::new();
        if has_table(&database, "ignored_apps")? {
            let mut statement =
                database.prepare("SELECT app_id FROM ignored_apps ORDER BY app_id")?;
            ignored_apps = statement
                .query_map([], |row| row.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
        }
        let top_terms: Vec<TopTerm> = active
            .iter()
            .take(20)
            .map(|entry| TopTerm {
                term: entry.term.clone(),
                aliases: entry.aliases.clone(),
                frequency: entry.frequency,
                source: entry.source.clone(),
                is_rule: rule_targets.contains(entry.term.as_str()),
                first_seen_at: entry.created_at,
                last_used_at: entry.last_used_at,
            })
            .collect();
        Ok(PersonalStats {
            total_terms: active.len(),
            rules_count: rules.len(),
            pending_count: active
                .iter()
                .filter(|e| !rule_targets.contains(e.term.as_str()))
                .count(),
            context_pos_count: ctx_pos,
            context_neg_count: ctx_neg,
            suppressed_count: suppressed,
            speech_audio_ms: speech_ms,
            event_counts,
            ignored_apps,
            top_terms,
        })
    }
}
