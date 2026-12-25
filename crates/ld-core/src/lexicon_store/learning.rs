use super::*;

impl LexiconDb {
    /// `_observe_pair` (shared by the two observe helpers below).
    #[allow(clippy::too_many_arguments)]
    fn observe_pair(
        &self,
        event_type: &str,
        wrong_span: &str,
        right_span: &str,
        observation_key: &str,
        app_id: &str,
        source: &str,
        // Python's `_observe_pair` also ignores its `asr_provider` parameter
        // and stores `obs_key` in the column instead; kept for signature parity.
        _asr_provider: &str,
        original_text: &str,
        revised_text: &str,
    ) -> Result<i64, StoreError> {
        let now = time_ns();
        let base = if !observation_key.is_empty() {
            observation_key
        } else if !original_text.is_empty() {
            original_text
        } else {
            wrong_span
        };
        let obs_key = base.trim();
        let database = self.connect(true)?;
        if is_app_ignored(&database, app_id)? {
            return Ok(0);
        }
        let blocked: Option<i64> = database
            .query_row(
                "SELECT 1 FROM correction_events
                 WHERE wrong_span = ? AND event_type IN ('forget', 'undo')
                 LIMIT 1",
                params![wrong_span],
                |row| row.get(0),
            )
            .ok();
        if blocked.is_some() {
            return Ok(0);
        }
        let dup: Option<i64> = database
            .query_row(
                "SELECT 1 FROM correction_events
                 WHERE event_type = ? AND wrong_span = ? AND right_span = ? AND asr_provider = ?
                 LIMIT 1",
                params![event_type, wrong_span, right_span, obs_key],
                |row| row.get(0),
            )
            .ok();
        if dup.is_none() {
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span,
                    app_id, source, asr_provider, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    event_type,
                    first_non_empty(original_text, wrong_span),
                    first_non_empty(revised_text, right_span),
                    wrong_span,
                    right_span,
                    app_id,
                    source,
                    obs_key,
                    now,
                ],
            )?;
        }
        if event_type == "edit_observe" {
            return observation_count(&database, wrong_span, right_span);
        }
        let (count, choices): (i64, i64) = database.query_row(
            "SELECT COUNT(DISTINCT asr_provider), COUNT(DISTINCT right_span)
             FROM correction_events
             WHERE event_type = ? AND wrong_span = ?",
            params![event_type, wrong_span],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(if choices == 1 { count } else { 0 })
    }

    /// `observe_teacher_pair`.
    #[allow(clippy::too_many_arguments)]
    pub fn observe_teacher_pair(
        &self,
        wrong_span: &str,
        right_span: &str,
        app_id: &str,
        source: &str,
        asr_provider: &str,
        original_text: &str,
        revised_text: &str,
    ) -> Result<i64, StoreError> {
        let observation_key = if !original_text.is_empty() {
            original_text
        } else {
            wrong_span
        };
        self.observe_pair(
            "teacher_observe",
            wrong_span,
            right_span,
            observation_key,
            app_id,
            source,
            asr_provider,
            original_text,
            revised_text,
        )
    }
    /// A new brand spelling is not authority to rewrite a homophone. Store
    /// just the corrected pair, with independent confirmations in one app.
    pub(crate) fn observe_name(
        &self,
        wrong: &str,
        right: &str,
        id: &str,
        app: &str,
    ) -> Result<bool, StoreError> {
        let mut db = self.connect(true)?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if is_app_ignored(&tx, app)? {
            return Ok(false);
        }
        let now = time_ns();
        let key = format!("utt:{id}");
        tx.execute("INSERT INTO correction_events(event_type,original,revised,wrong_span,right_span,app_id,source,asr_provider,created_at)
            SELECT 'edit_observe',?1,?2,?1,?2,?3,'windows-name',?4,?5 WHERE NOT EXISTS
            (SELECT 1 FROM correction_events WHERE event_type='edit_observe' AND asr_provider=?4)",
            params![wrong,right,app,key,now])?;
        let count:i64=tx.query_row("SELECT COUNT(DISTINCT asr_provider) FROM correction_events
            WHERE event_type='edit_observe' AND source='windows-name' AND wrong_span=?1 AND right_span=?2 AND app_id=?3 AND created_at>=?4",
            params![wrong,right,app,now-30*DAY_NS],|row|row.get(0))?;
        let added=count>=2 && observation_count(&tx,wrong,right)?>=2 &&
            tx.execute("INSERT INTO personal_entries(term,aliases_json,domain,source,frequency,last_used_at,created_at,disabled)
                SELECT ?1,?2,'pronunciation-only','windows-edit-watch',1,?3,?3,0 WHERE NOT EXISTS
                (SELECT 1 FROM corrections WHERE original=?4) ON CONFLICT(term) DO NOTHING",
                params![right,py_json_dumps_str_list(&[wrong.to_owned()]),now,wrong])?>0;
        tx.commit()?;
        Ok(added)
    }

    /// `observe_edit_pair`.
    #[allow(clippy::too_many_arguments)]
    pub fn observe_edit_pair(
        &self,
        wrong_span: &str,
        right_span: &str,
        utterance_key: &str,
        app_id: &str,
        source: &str,
        original_text: &str,
        revised_text: &str,
    ) -> Result<i64, StoreError> {
        let observation_key = if !utterance_key.is_empty() {
            format!("utt:{utterance_key}")
        } else {
            format!("text:{}", first_non_empty(original_text, wrong_span))
        };
        self.observe_pair(
            "edit_observe",
            wrong_span,
            right_span,
            &observation_key,
            app_id,
            source,
            "",
            original_text,
            revised_text,
        )
    }
}
