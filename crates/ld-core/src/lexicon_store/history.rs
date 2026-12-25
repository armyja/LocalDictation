use super::*;

impl LexiconDb {
    /// `is_app_history_disabled`.
    pub fn is_app_history_disabled(&self, app_id: &str) -> Result<bool, StoreError> {
        if app_id.is_empty() || !self.exists() {
            return Ok(false);
        }
        let database = self.connect(false)?;
        is_app_ignored(&database, app_id)
    }

    /// `set_app_history_enabled`.
    pub fn set_app_history_enabled(&self, app_id: &str, enabled: bool) -> Result<(), StoreError> {
        let app_id = app_id.trim();
        if app_id.is_empty() {
            return Err(StoreError("app_id cannot be empty".to_string()));
        }
        let database = self.connect(true)?;
        if enabled {
            database.execute("DELETE FROM ignored_apps WHERE app_id = ?", params![app_id])?;
        } else {
            database.execute(
                "INSERT OR REPLACE INTO ignored_apps (app_id, disabled_at) VALUES (?, ?)",
                params![app_id, time_ns()],
            )?;
        }
        Ok(())
    }

    /// `delete_app_history`.
    pub fn delete_app_history(&self, app_id: &str) -> Result<usize, StoreError> {
        if app_id.is_empty() || !self.exists() {
            return Ok(0);
        }
        let database = self.connect(true)?;
        if !has_table(&database, "correction_events")? {
            return Ok(0);
        }
        Ok(database.execute(
            "DELETE FROM correction_events WHERE app_id = ?",
            params![app_id],
        )?)
    }

    /// `record_event`.
    #[allow(clippy::too_many_arguments)]
    pub fn record_event(
        &self,
        event_type: &str,
        original: &str,
        revised: &str,
        wrong_span: &str,
        right_span: &str,
        app_id: &str,
        source: &str,
        asr_provider: &str,
        audio_ms: i64,
        decode_ms: i64,
    ) -> Result<bool, StoreError> {
        let now = time_ns();
        let database = self.connect(true)?;
        if is_app_ignored(&database, app_id)? {
            return Ok(false);
        }
        database.execute(
            "INSERT INTO correction_events (
                event_type, original, revised, wrong_span, right_span,
                app_id, source, asr_provider, audio_ms, decode_ms, created_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                event_type,
                original,
                revised,
                wrong_span,
                right_span,
                app_id,
                source,
                asr_provider,
                audio_ms,
                decode_ms,
                now,
            ],
        )?;
        Ok(true)
    }

    /// `list_events` (newest first).
    pub fn list_events(&self, limit: i64) -> Result<Vec<EventRow>, StoreError> {
        let Some(database) = self.read_table("correction_events")? else {
            return Ok(Vec::new());
        };
        let mut statement = database.prepare(
            "SELECT id, event_type, original, revised, wrong_span, right_span,
                    app_id, source, asr_provider, audio_ms, decode_ms, created_at
             FROM correction_events ORDER BY id DESC LIMIT ?",
        )?;
        let rows = statement.query_map(params![limit], |row| {
            Ok(EventRow {
                id: row.get(0)?,
                event_type: row.get(1)?,
                original: row.get(2)?,
                revised: row.get(3)?,
                wrong_span: row.get(4)?,
                right_span: row.get(5)?,
                app_id: row.get(6)?,
                source: row.get(7)?,
                asr_provider: row.get(8)?,
                audio_ms: row.get(9)?,
                decode_ms: row.get(10)?,
                created_at: row.get(11)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// `confirmed_examples`.
    pub fn confirmed_examples(
        &self,
        original: &str,
        replacement: Option<&str>,
        limit: i64,
    ) -> Result<Vec<ExampleRow>, StoreError> {
        if !self.exists() || original.is_empty() {
            return Ok(Vec::new());
        }
        let database = self.connect(false)?;
        if !has_table(&database, "correction_events")? {
            return Ok(Vec::new());
        }
        let limit = limit.max(1).min(500);
        let (sql, bound): (&str, Vec<Box<dyn rusqlite::ToSql>>) = match replacement {
            Some(replacement) if !replacement.is_empty() => (
                "SELECT wrong_span, right_span, original, revised, created_at FROM correction_events
                 WHERE event_type = 'confirm' AND wrong_span = ? AND right_span = ?
                 ORDER BY created_at DESC LIMIT ?",
                vec![
                    Box::new(original.to_string()),
                    Box::new(replacement.to_string()),
                    Box::new(limit),
                ],
            ),
            _ => (
                "SELECT wrong_span, right_span, original, revised, created_at FROM correction_events
                 WHERE event_type = 'confirm' AND wrong_span = ?
                 ORDER BY created_at DESC LIMIT ?",
                vec![Box::new(original.to_string()), Box::new(limit)],
            ),
        };
        let mut rows = Vec::new();
        {
            let mut statement = database.prepare(sql)?;
            let mapped =
                statement.query_map(rusqlite::params_from_iter(bound.into_iter()), |row| {
                    Ok(ExampleRow {
                        wrong: row.get(0)?,
                        right: row.get(1)?,
                        original_text: row.get(2)?,
                        revised_text: row.get(3)?,
                        created_at: row.get(4)?,
                    })
                })?;
            for row in mapped {
                rows.push(row?);
            }
        }
        Ok(rows)
    }
}
