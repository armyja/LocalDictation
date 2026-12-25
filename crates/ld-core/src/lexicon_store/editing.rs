use super::*;

impl LexiconDb {
    /// Import preview only needs counts, both from the same read transaction.
    pub fn dictionary_counts(&self) -> Result<(usize, usize), StoreError> {
        if !self.path.try_exists()? {
            return Ok((0, 0));
        }
        let mut conn = self.connect(false)?;
        let db = conn.transaction()?;
        let rules = if has_table(&db, "corrections")? {
            db.query_row("SELECT COUNT(*) FROM corrections", [], |r| {
                r.get::<_, i64>(0)
            })?
        } else {
            0
        };
        let terms = if has_table(&db, "personal_entries")? {
            db.query_row("SELECT COUNT(*) FROM personal_entries", [], |r| {
                r.get::<_, i64>(0)
            })?
        } else {
            0
        };
        Ok((rules as usize, terms as usize))
    }

    /// `list_entries` (frequency DESC, last_used_at DESC, term).
    pub fn list_entries(&self) -> Result<Vec<EntryRow>, StoreError> {
        let Some(database) = self.read_table("personal_entries")? else {
            return Ok(Vec::new());
        };
        let mut statement = database.prepare(
            "SELECT term, aliases_json, domain, source, frequency, last_used_at, created_at, disabled
             FROM personal_entries ORDER BY frequency DESC, last_used_at DESC, term",
        )?;
        let rows = statement.query_map([], |row| {
            let aliases_json: String = row.get(1)?;
            Ok(EntryRow {
                term: row.get(0)?,
                aliases: parse_aliases(&aliases_json),
                domain: row.get(2)?,
                source: row.get(3)?,
                frequency: row.get(4)?,
                last_used_at: row.get(5)?,
                created_at: row.get(6)?,
                disabled: row.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// `edit_term`. `read_group`/`find_conflicts` mirror the Python callables.
    pub fn edit_term(
        &self,
        term: &str,
        automatic: &[String],
        candidates: &[String],
        previous: Option<&EditGroup>,
        move_: &[(String, String)],
        remove: bool,
        read_group: &dyn Fn(
            &BTreeMap<String, String>,
            &BTreeMap<String, EntryRow>,
            &str,
        ) -> Option<EditGroup>,
        find_conflicts: &dyn Fn(
            &BTreeMap<String, String>,
            &BTreeMap<String, EntryRow>,
            &str,
            &[String],
        ) -> Vec<(String, String)>,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let now = time_ns();
        let database = self.connect(true)?;
        // Lock before comparing the editor snapshot with the current database.
        database.execute(
            "UPDATE schema_meta SET value = value WHERE key = 'schema_version'",
            params![],
        )?;
        let mut rules_statement =
            database.prepare("SELECT original, replacement FROM corrections")?;
        let mut rules: BTreeMap<String, String> = BTreeMap::new();
        for row in rules_statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })? {
            let (k, v) = row?;
            rules.insert(k, v);
        }
        let mut entries_statement =
            database.prepare("SELECT term, aliases_json, disabled FROM personal_entries")?;
        let mut entries: BTreeMap<String, EntryRow> = BTreeMap::new();
        for row in entries_statement.query_map([], |row| {
            let term: String = row.get(0)?;
            let aliases_json: String = row.get(1)?;
            let disabled: i64 = row.get(2)?;
            Ok((
                term.clone(),
                EntryRow {
                    term,
                    aliases: parse_aliases(&aliases_json),
                    domain: String::new(),
                    source: String::new(),
                    frequency: 0,
                    last_used_at: 0,
                    created_at: 0,
                    disabled,
                },
            ))
        })? {
            let (k, v) = row?;
            entries.insert(k, v);
        }
        let group = read_group(&rules, &entries, term);
        if group != previous.map(|g| g.clone()) {
            return Err(StoreError("词条已变化，请重新载入后再编辑。".to_string()));
        }
        let mut all_terms: Vec<String> = Vec::new();
        all_terms.extend(automatic.iter().cloned());
        all_terms.extend(candidates.iter().cloned());
        let conflicts = find_conflicts(&rules, &entries, term, &all_terms);
        if !conflicts.is_empty() && conflicts != move_.to_vec() {
            return Ok(conflicts);
        }

        let event = |database: &Connection,
                     action: &str,
                     alias: &str,
                     target: &str|
         -> Result<(), StoreError> {
            database.execute(
                "INSERT INTO correction_events (
                    event_type, original, revised, wrong_span, right_span, source, created_at
                ) VALUES (?, ?, ?, ?, ?, 'mygo', ?)",
                params![
                    action,
                    first_non_empty(alias, target),
                    target,
                    alias,
                    target,
                    now,
                ],
            )?;
            Ok(())
        };
        let remove_rule =
            |database: &Connection, alias: &str, target: &str| -> Result<(), StoreError> {
                database.execute(
                    "DELETE FROM corrections WHERE original = ? AND replacement = ?",
                    params![alias, target],
                )?;
                event(database, "forget", alias, target)
            };

        for (alias, target) in &conflicts {
            if rules.get(alias) == Some(target) {
                remove_rule(&database, alias, target)?;
            }
            drop_alias(&database, target, alias)?;
            event(&database, "remove_alias", alias, target)?;
        }

        let (old_automatic, old_candidates) = match &group {
            Some(g) => (g.automatic.clone(), g.candidates.clone()),
            None => (Vec::new(), Vec::new()),
        };
        for alias in &old_automatic {
            if !automatic.contains(alias) {
                remove_rule(&database, alias, term)?;
            }
        }
        for alias in old_automatic.iter().chain(old_candidates.iter()) {
            if !automatic.contains(alias) && !candidates.contains(alias) {
                drop_alias(&database, term, alias)?;
                event(&database, "remove_alias", alias, term)?;
            }
        }
        let entry_disabled = entries.get(term).map(|e| e.disabled != 0).unwrap_or(true);
        if !remove && (!entries.contains_key(term) || entry_disabled) {
            upsert_entry(&database, term, "", "mygo", "", Some(now))?;
            event(&database, "hotword", "", term)?;
        }
        for alias in automatic {
            if !old_automatic.contains(alias) {
                database.execute(
                    "INSERT INTO corrections VALUES (?, ?, ?)",
                    params![alias, term, now],
                )?;
                upsert_entry(&database, term, alias, "mygo", "", Some(now))?;
                event(&database, "confirm", alias, term)?;
            }
        }
        for alias in candidates {
            let already = entries
                .get(term)
                .map(|e| e.aliases.contains(alias))
                .unwrap_or(false);
            if !entries.contains_key(term) || !already {
                upsert_entry(&database, term, alias, "mygo", "", Some(now))?;
                event(&database, "hotword", alias, term)?;
            }
        }
        if remove {
            database.execute("DELETE FROM personal_entries WHERE term = ?", params![term])?;
            event(&database, "remove_term", "", term)?;
        }
        Ok(Vec::new())
    }
}
