use super::*;

impl LexiconDb {
    /// `record_context_evidence`.
    pub fn record_context_evidence(
        &self,
        term: &str,
        tokens: &[String],
        polarity: i64,
        app_id: &str,
        now_ns: Option<i64>,
    ) -> Result<usize, StoreError> {
        let term = term.trim();
        let mut clean_tokens: Vec<String> = Vec::new();
        for token in tokens {
            let trimmed = token.trim();
            let len = trimmed.chars().count();
            if !trimmed.is_empty() && (1..=8).contains(&len) && trimmed != term {
                if !clean_tokens.iter().any(|t| t == trimmed) {
                    clean_tokens.push(trimmed.to_string());
                }
            }
        }
        if term.is_empty() || clean_tokens.is_empty() || !matches!(polarity, 1 | -1) {
            return Ok(0);
        }
        let now = now_ns.unwrap_or_else(time_ns);
        let database = self.connect(true)?;
        if !app_id.is_empty() && is_app_ignored(&database, app_id)? {
            return Ok(0);
        }
        for token in &clean_tokens {
            database.execute(
                "INSERT INTO context_evidence (term, token, polarity, count, updated_at)
                 VALUES (?, ?, ?, 1, ?)
                 ON CONFLICT(term, token, polarity) DO UPDATE SET
                    count = context_evidence.count + 1,
                    updated_at = MAX(context_evidence.updated_at, excluded.updated_at)",
                params![term, token, polarity, now],
            )?;
        }
        Ok(clean_tokens.len())
    }

    /// `context_scores`.
    pub fn context_scores(
        &self,
        terms: Option<&[String]>,
    ) -> Result<BTreeMap<String, ContextBuckets>, StoreError> {
        let Some(database) = self.read_table("context_evidence")? else {
            return Ok(BTreeMap::new());
        };
        let rows: Vec<(String, String, i64, i64)> = {
            let (sql, term_list): (String, Vec<&str>) = if let Some(terms) = terms {
                let term_list: Vec<&str> = terms
                    .iter()
                    .map(String::as_str)
                    .filter(|t| !t.is_empty())
                    .collect();
                if term_list.is_empty() {
                    return Ok(BTreeMap::new());
                }
                let placeholders = vec!["?"; term_list.len()].join(",");
                (
                    format!("SELECT term, token, polarity, count FROM context_evidence WHERE term IN ({placeholders})"),
                    term_list,
                )
            } else {
                (
                    "SELECT term, token, polarity, count FROM context_evidence".to_string(),
                    Vec::new(),
                )
            };
            let mut rows = Vec::new();
            let mut statement = database.prepare(&sql)?;
            let mapped = statement
                .query_map(rusqlite::params_from_iter(term_list.iter()), |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?;
            for row in mapped {
                rows.push(row?);
            }
            rows
        };
        let mut out: BTreeMap<String, ContextBuckets> = BTreeMap::new();
        for (term, token, polarity, count) in rows {
            let bucket = out.entry(term).or_default();
            if polarity > 0 {
                bucket.pos.insert(token, count);
            } else {
                bucket.neg.insert(token, count);
            }
        }
        Ok(out)
    }

    /// `record_candidate_ignore`.
    pub fn record_candidate_ignore(
        &self,
        term: &str,
        app_id: &str,
        source: &str,
        now_ns: Option<i64>,
    ) -> Result<i64, StoreError> {
        let term = term.trim();
        if term.is_empty() {
            return Ok(0);
        }
        let now = now_ns.unwrap_or_else(time_ns);
        let database = self.connect(true)?;
        if is_app_ignored(&database, app_id)? {
            return Ok(0);
        }
        database.execute(
            "INSERT INTO candidate_suppression VALUES (?, 1, ?)
             ON CONFLICT(term) DO UPDATE SET
                ignore_count = candidate_suppression.ignore_count + 1,
                last_ignored_at = excluded.last_ignored_at",
            params![term, now],
        )?;
        database.execute(
            "INSERT INTO correction_events (
                event_type, original, revised, wrong_span, right_span, app_id, source, created_at
            ) VALUES ('ignore', ?, '', '', ?, ?, ?, ?)",
            params![term, term, app_id, source, now],
        )?;
        let count: Option<i64> = database
            .query_row(
                "SELECT ignore_count FROM candidate_suppression WHERE term = ?",
                params![term],
                |row| row.get(0),
            )
            .ok();
        Ok(count.unwrap_or(0))
    }

    /// `clear_candidate_ignore`.
    pub fn clear_candidate_ignore(&self, term: &str) -> Result<(), StoreError> {
        let term = term.trim();
        if term.is_empty() || !self.exists() {
            return Ok(());
        }
        let database = self.connect(true)?;
        if has_table(&database, "candidate_suppression")? {
            database.execute(
                "DELETE FROM candidate_suppression WHERE term = ?",
                params![term],
            )?;
        }
        Ok(())
    }

    /// `load_suppressed_counts`.
    pub fn load_suppressed_counts(&self) -> Result<BTreeMap<String, i64>, StoreError> {
        let Some(database) = self.read_table("candidate_suppression")? else {
            return Ok(BTreeMap::new());
        };
        let mut statement = database.prepare(
            "SELECT term, ignore_count FROM candidate_suppression WHERE ignore_count > 0",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (term, count) = row?;
            out.insert(term, count);
        }
        Ok(out)
    }
}
