use super::*;

impl LexiconDb {
    /// `load_corrections`: ordered `[(original, replacement)]`
    /// (confirmed_at DESC, original).
    pub fn load_corrections(&self) -> Result<Vec<(String, String)>, StoreError> {
        let Some(database) = self.read_table("corrections")? else {
            return Ok(Vec::new());
        };
        let mut statement = database.prepare(
            "SELECT original, replacement FROM corrections ORDER BY confirmed_at DESC, original",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// A group may contain both user edits and learned variants. Its source
    /// records only the last upsert. Consult individual edit events instead,
    /// without reading utterance text or creating/migrating the database.
    pub(crate) fn manual_lexicon(
        &self,
    ) -> Result<(Vec<(String, String)>, Vec<EntryRow>), StoreError> {
        let mut entries = self.list_entries()?;
        let rules = self.list_rules()?;
        if entries.is_empty() && rules.is_empty() {
            return Ok((Vec::new(), entries));
        }
        let database = self.connect(false)?;
        let mut groups: BTreeMap<String, BTreeMap<String, Option<i64>>> = BTreeMap::new();
        if has_table(&database, "correction_events")? {
            // 'mygo' is the editor's historical event source (edit_term).
            let mut stmt = database.prepare(
                "SELECT event_type, wrong_span, right_span, created_at FROM correction_events
                 WHERE (event_type IN ('confirm','hotword')
                        AND source IN ('settings','mygo','manual','settings-migration'))
                    OR event_type IN ('remove_alias','remove_term','forget')
                 ORDER BY id",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let action: String = row.get(0)?;
                let alias: String = row.get(1)?;
                let term: String = row.get(2)?;
                match action.as_str() {
                    "remove_term" => {
                        groups.remove(&term);
                    }
                    // Demoting a rule to a candidate emits only "forget".
                    // The current entry remains authoritative for membership.
                    "forget" => {
                        if let Some(rule) = groups.get_mut(&term).and_then(|g| g.get_mut(&alias)) {
                            *rule = None;
                        }
                    }
                    "remove_alias" => {
                        if let Some(group) = groups.get_mut(&term) {
                            group.remove(&alias);
                        }
                    }
                    _ => {
                        let group = groups.entry(term).or_default();
                        if action == "confirm" {
                            group.insert(alias, Some(row.get(3)?));
                        } else {
                            group.entry(alias).or_default();
                        }
                    }
                }
            }
        }
        entries.retain_mut(|entry| {
            let group = groups.get(&entry.term);
            entry
                .aliases
                .retain(|alias| group.is_some_and(|g| g.contains_key(alias)));
            !entry.aliases.is_empty()
                || group.is_some_and(|g| g.contains_key(""))
                || matches!(
                    entry.source.as_str(),
                    "settings" | "mygo" | "manual" | "settings-migration"
                )
        });
        // Do not reactivate a rule that was subsequently replaced by an
        // automatic confirmation of the same spelling.
        let explicit = rules
            .into_iter()
            .filter(|rule| {
                groups
                    .get(&rule.replacement)
                    .and_then(|g| g.get(&rule.original))
                    == Some(&Some(rule.confirmed_at))
            })
            .map(|r| (r.original, r.replacement))
            .collect();
        Ok((explicit, entries))
    }

    /// `list_rules`.
    pub fn list_rules(&self) -> Result<Vec<RuleRow>, StoreError> {
        let Some(database) = self.read_table("corrections")? else {
            return Ok(Vec::new());
        };
        let mut statement = database.prepare(
            "SELECT original, replacement, confirmed_at FROM corrections ORDER BY confirmed_at DESC, original",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(RuleRow {
                original: row.get(0)?,
                replacement: row.get(1)?,
                confirmed_at: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }
}
