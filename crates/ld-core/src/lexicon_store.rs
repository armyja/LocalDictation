//! SQLite persistence port of `local_dictation/lexicon.py` (storage half).
//!
//! Compatibility contract (per the Lead, 2026-12-08): the Python schema,
//! migrations and CRUD behaviour are the contract. The DDL below is copied
//! verbatim from `lexicon._ensure_schema` (SCHEMA_VERSION = 3); every public
//! function mirrors its Python counterpart statement-for-statement where the
//! SQL allows. No new structures, no destructive migration.
//!
//! Known documented divergences (P2 backlog in docs/rust-execution-plan.md):
//! * Python `sqlite3.connect(..., timeout=0.5)` busy-wait is approximated.
//! * Python dict ordering (insertion order) maps to Vec/serde_json ordered
//!   maps; `context_scores`/`load_suppressed_counts` use BTreeMaps.
//! * `list_events` dict rows map to a fixed-column struct.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::OptionalExtension;
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Map, Value};

/// `lexicon.SCHEMA_VERSION`.
pub const SCHEMA_VERSION: i64 = 3;

/// `lexicon._AUTO_HOTWORD_SOURCES`.
const AUTO_HOTWORD_SOURCES: &[&str] = &[
    "cyime-commit-watch",
    "cyime-field-edit",
    "doubao-mac",
    "windows-edit-watch",
    "edit-watch",
];

/// One day in nanoseconds (`lexicon._DAY_NS`).
const DAY_NS: i64 = 86_400 * 1_000_000_000;

/// `lexicon.lexicon_path`: settings path with a `.lexicon.sqlite3` suffix.
pub fn lexicon_path(settings_path: &Path) -> PathBuf {
    settings_path.with_extension("lexicon.sqlite3")
}

/// Storage error. Python raises `OSError(f"本地词库：{error}")`.
#[derive(Debug)]
pub struct StoreError(pub String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "本地词库：{}", self.0)
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        StoreError(error.to_string())
    }
}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        StoreError(error.to_string())
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(error: serde_json::Error) -> Self {
        StoreError(error.to_string())
    }
}

/// One `corrections` row (`list_rules` output).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleRow {
    pub original: String,
    pub replacement: String,
    pub confirmed_at: i64,
}

/// One `correction_events` row (`list_events` output, all columns).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::too_many_arguments)]
pub struct EventRow {
    pub id: i64,
    pub event_type: String,
    pub original: String,
    pub revised: String,
    pub wrong_span: String,
    pub right_span: String,
    pub app_id: String,
    pub source: String,
    pub asr_provider: String,
    pub audio_ms: i64,
    pub decode_ms: i64,
    pub created_at: i64,
}

/// One `personal_entries` row (`list_entries` output, `aliases_json` parsed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRow {
    pub term: String,
    pub aliases: Vec<String>,
    pub domain: String,
    pub source: String,
    pub frequency: i64,
    pub last_used_at: i64,
    pub created_at: i64,
    pub disabled: i64,
}

/// One `confirmed_examples` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExampleRow {
    pub wrong: String,
    pub right: String,
    pub original_text: String,
    pub revised_text: String,
    pub created_at: i64,
}

/// `context_scores` per-term buckets.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextBuckets {
    pub pos: BTreeMap<String, i64>,
    pub neg: BTreeMap<String, i64>,
}

/// `personal_stats` output.
#[derive(Debug, Clone, PartialEq)]
pub struct PersonalStats {
    pub total_terms: usize,
    pub rules_count: usize,
    pub pending_count: usize,
    pub context_pos_count: i64,
    pub context_neg_count: i64,
    pub suppressed_count: i64,
    pub speech_audio_ms: i64,
    pub event_counts: BTreeMap<String, i64>,
    pub ignored_apps: Vec<String>,
    pub top_terms: Vec<TopTerm>,
}

/// One `personal_stats.top_terms` row.
#[derive(Debug, Clone, PartialEq)]
pub struct TopTerm {
    pub term: String,
    pub aliases: Vec<String>,
    pub frequency: i64,
    pub source: String,
    pub is_rule: bool,
    pub first_seen_at: i64,
    pub last_used_at: i64,
}

/// `edit_term` group snapshot (Python: dict with automatic/candidates).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditGroup {
    pub automatic: Vec<String>,
    pub candidates: Vec<String>,
}

/// SQLite-backed personal language database (port of `lexicon.py` storage).
#[derive(Clone)]
pub struct LexiconDb {
    path: PathBuf,
}

impl LexiconDb {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The backing SQLite file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn exists(&self) -> bool {
        self.path.is_file()
    }

    /// `_connect(path, write=...)`: read-only when possible, create + ensure
    /// schema on write (matching Python's `?mode=ro` / `?mode=rwc`).
    fn connect(&self, write: bool) -> Result<Connection, StoreError> {
        if write {
            if let Some(parent) = self.path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let connection = Connection::open_with_flags(
                &self.path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
            )?;
            configure_connection(&connection, true)?;
            let version = connection
                .query_row(
                    "SELECT value FROM schema_meta WHERE key='schema_version'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .ok();
            if version.as_deref() != Some(&SCHEMA_VERSION.to_string()) {
                ensure_schema(&connection)?;
            }
            Ok(connection)
        } else {
            let connection =
                Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            configure_connection(&connection, false)?;
            Ok(connection)
        }
    }

    /// `load_corrections`: ordered `[(original, replacement)]`
    /// (confirmed_at DESC, original).
    pub fn load_corrections(&self) -> Result<Vec<(String, String)>, StoreError> {
        if !self.exists() {
            return Ok(Vec::new());
        }
        let database = self.connect(false)?;
        if !has_table(&database, "corrections")? {
            return Ok(Vec::new());
        }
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
        if !self.exists() {
            return Ok(Vec::new());
        }
        let database = self.connect(false)?;
        if !has_table(&database, "corrections")? {
            return Ok(Vec::new());
        }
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
        if !self.exists() {
            return Ok(Vec::new());
        }
        let database = self.connect(false)?;
        if !has_table(&database, "correction_events")? {
            return Ok(Vec::new());
        }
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
        if !self.exists() {
            return Ok(Vec::new());
        }
        let database = self.connect(false)?;
        if !has_table(&database, "personal_entries")? {
            return Ok(Vec::new());
        }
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
        if !self.exists() {
            return Ok(BTreeMap::new());
        }
        let database = self.connect(false)?;
        if !has_table(&database, "context_evidence")? {
            return Ok(BTreeMap::new());
        }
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
        if !self.exists() {
            return Ok(BTreeMap::new());
        }
        let database = self.connect(false)?;
        if !has_table(&database, "candidate_suppression")? {
            return Ok(BTreeMap::new());
        }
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

// ---------------------------------------------------------------------------
// Internal helpers mirroring lexicon.py private functions.
// ---------------------------------------------------------------------------

static TIME_OVERRIDE: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
static TIME_CALLS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Test seam mirroring a monkeypatched `lexicon.time_ns`: a counter that
/// starts at `start` and increments by one per call. Used by the Python
/// differential harness so both sides produce identical timestamps.
pub fn set_fake_time(start: i64) {
    TIME_OVERRIDE.store(start, std::sync::atomic::Ordering::SeqCst);
    TIME_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
}

pub fn clear_fake_time() {
    TIME_OVERRIDE.store(0, std::sync::atomic::Ordering::SeqCst);
}

/// Number of `time_ns` calls made under the fake clock (debug aid).
pub fn fake_time_calls() -> i64 {
    TIME_CALLS.load(std::sync::atomic::Ordering::SeqCst)
}

/// Explicit selection only. Never save a sentence, URL, address, number or token.
pub fn is_short_word(word: &str) -> bool {
    (2..=32).contains(&word.chars().count())
        && word.starts_with(char::is_alphabetic)
        && word.ends_with(char::is_alphanumeric)
        && word
            .chars()
            .all(|c| c.is_alphabetic() || c.is_ascii_digit() || matches!(c, '-' | '\''))
        && !word
            .as_bytes()
            .windows(5)
            .any(|w| w.iter().all(u8::is_ascii_digit))
}

fn time_ns() -> i64 {
    let start = TIME_OVERRIDE.load(std::sync::atomic::Ordering::SeqCst);
    if start != 0 {
        let call = TIME_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        return start + call;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

fn first_non_empty<'a>(first: &'a str, second: &'a str) -> &'a str {
    if !first.is_empty() {
        first
    } else {
        second
    }
}

fn has_table(database: &Connection, name: &str) -> Result<bool, StoreError> {
    // A missing table is normal in an older database. I/O, lock and schema
    // errors must propagate, otherwise callers can display or export an empty dictionary.
    Ok(database.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?)",
        params![name],
        |row| row.get(0),
    )?)
}

/// Count distinct utterances, grouping only complete, identical readings.
/// A conflicting target or a rejected spelling cannot lend support.
fn observation_count(db: &Connection, wrong: &str, right: &str) -> Result<i64, StoreError> {
    let reading = crate::phonetic::han_pinyin(wrong);
    let can_group = reading.len() >= 2
        && reading.len() == wrong.chars().count()
        && wrong
            .chars()
            .all(|c| crate::phonetic::table_reading(c).is_some());
    let mut query=db.prepare("SELECT wrong_span,right_span,asr_provider,event_type FROM correction_events
        WHERE event_type IN ('edit_observe','undo','forget','demote') AND length(wrong_span)=length(?)")?;
    let mut rows = query.query([wrong])?;
    let mut keys = std::collections::BTreeSet::<String>::new();
    while let Some(row) = rows.next()? {
        let variant: String = row.get(0)?;
        if variant != wrong && (!can_group || crate::phonetic::han_pinyin(&variant) != reading) {
            continue;
        }
        let target: String = row.get(1)?;
        let kind: String = row.get(3)?;
        if kind != "edit_observe" || target != right {
            return Ok(0);
        }
        let key: String = row.get(2)?;
        if !key.is_empty() {
            keys.insert(key);
        }
    }
    Ok(keys.len() as i64)
}

fn configure_connection(db: &Connection, write: bool) -> Result<(), StoreError> {
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    if write {
        db.pragma_update(None, "journal_mode", "WAL")?;
    }
    Ok(())
}
fn ensure_schema(database: &Connection) -> Result<(), StoreError> {
    database.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_meta (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS corrections (
            original TEXT PRIMARY KEY,
            replacement TEXT NOT NULL,
            confirmed_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS personal_entries (
            term TEXT PRIMARY KEY,
            aliases_json TEXT NOT NULL DEFAULT '[]',
            domain TEXT NOT NULL DEFAULT '',
            source TEXT NOT NULL DEFAULT 'manual',
            frequency INTEGER NOT NULL DEFAULT 1,
            last_used_at INTEGER NOT NULL,
            created_at INTEGER NOT NULL,
            disabled INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS correction_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            event_type TEXT NOT NULL,
            original TEXT NOT NULL,
            revised TEXT NOT NULL,
            wrong_span TEXT NOT NULL DEFAULT '',
            right_span TEXT NOT NULL DEFAULT '',
            app_id TEXT NOT NULL DEFAULT '',
            source TEXT NOT NULL DEFAULT 'manual',
            asr_provider TEXT NOT NULL DEFAULT '',
            audio_ms INTEGER NOT NULL DEFAULT 0,
            decode_ms INTEGER NOT NULL DEFAULT 0,
            created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS ignored_apps (
            app_id TEXT PRIMARY KEY,
            disabled_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS context_evidence (
            term TEXT NOT NULL,
            token TEXT NOT NULL,
            polarity INTEGER NOT NULL,
            count INTEGER NOT NULL DEFAULT 1,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (term, token, polarity)
        );
        CREATE TABLE IF NOT EXISTS candidate_suppression (
            term TEXT PRIMARY KEY,
            ignore_count INTEGER NOT NULL DEFAULT 0,
            last_ignored_at INTEGER NOT NULL DEFAULT 0
        );",
    )?;
    database.execute(
        "INSERT OR REPLACE INTO schema_meta (key, value) VALUES ('schema_version', ?)",
        params![SCHEMA_VERSION.to_string()],
    )?;
    Ok(())
}

/// `lexicon._upsert_entry`.
fn upsert_entry(
    database: &Connection,
    term: &str,
    alias: &str,
    source: &str,
    domain: &str,
    timestamp: Option<i64>,
) -> Result<(), StoreError> {
    let now = timestamp.unwrap_or_else(time_ns);
    let row: Option<(String, i64)> = database
        .query_row(
            "SELECT aliases_json, frequency FROM personal_entries WHERE term = ?",
            params![term],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok();
    let mut aliases: Vec<String> = Vec::new();
    let mut frequency = 1i64;
    if let Some((aliases_json, old_frequency)) = row {
        aliases = parse_aliases(&aliases_json);
        frequency = old_frequency + 1;
    }
    if !alias.is_empty() && alias != term && !aliases.iter().any(|a| a == alias) {
        aliases.push(alias.to_string());
    }
    let aliases_json = py_json_dumps_str_list(&aliases);
    database.execute(
        "INSERT INTO personal_entries (term, aliases_json, domain, source, frequency, last_used_at, created_at, disabled)
         VALUES (?, ?, ?, ?, ?, ?, ?, 0)
         ON CONFLICT(term) DO UPDATE SET
            aliases_json = excluded.aliases_json,
            domain = CASE WHEN excluded.domain != '' THEN excluded.domain ELSE personal_entries.domain END,
            source = excluded.source,
            frequency = excluded.frequency,
            last_used_at = excluded.last_used_at,
            disabled = 0",
        params![term, aliases_json, domain, source, frequency, now, now],
    )?;
    Ok(())
}

/// `json.dumps(list_of_str, ensure_ascii=False)`: Python uses ", " between
/// items; serde_json's default "," would diverge byte-for-byte.
pub(crate) fn py_json_dumps_str_list(items: &[String]) -> String {
    let parts: Vec<String> = items
        .iter()
        .map(|item| serde_json::to_string(item).unwrap_or_else(|_| format!("{item:?}")))
        .collect();
    format!("[{}]", parts.join(", "))
}

/// `json.loads(row[0] or "[]")` with a ValueError fallback to `[]`.
fn parse_aliases(aliases_json: &str) -> Vec<String> {
    let text = if aliases_json.is_empty() {
        "[]"
    } else {
        aliases_json
    };
    serde_json::from_str::<Vec<String>>(text).unwrap_or_default()
}

/// `lexicon._remove_alias`.
fn drop_alias(database: &Connection, term: &str, alias: &str) -> Result<(), StoreError> {
    let row: Option<(String,)> = database
        .query_row(
            "SELECT aliases_json FROM personal_entries WHERE term = ?",
            params![term],
            |row| Ok((row.get(0)?,)),
        )
        .ok();
    if let Some((aliases_json,)) = row {
        let aliases: Vec<String> = serde_json::from_str(&aliases_json).unwrap_or_default();
        let aliases: Vec<String> = aliases.into_iter().filter(|item| item != alias).collect();
        let aliases_json = py_json_dumps_str_list(&aliases);
        database.execute(
            "UPDATE personal_entries SET aliases_json = ? WHERE term = ?",
            params![aliases_json, term],
        )?;
    }
    Ok(())
}

/// `lexicon._is_app_ignored`.
fn is_app_ignored(database: &Connection, app_id: &str) -> Result<bool, StoreError> {
    if app_id.is_empty() || !has_table(database, "ignored_apps")? {
        return Ok(false);
    }
    let found: Option<i64> = database
        .query_row(
            "SELECT 1 FROM ignored_apps WHERE app_id = ?",
            params![app_id],
            |row| row.get(0),
        )
        .ok();
    Ok(found.is_some())
}

/// Python `str(event.get(key, default))`: missing key -> default; explicit
/// JSON null -> `str(None)` == "None".
fn py_str(value: Option<&Value>, default: &str) -> String {
    match value {
        None => default.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => py_value_str(other),
    }
}

fn py_value_str(value: &Value) -> String {
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                if f.fract() == 0.0 && f.abs() < 9.2e18 {
                    format!("{}", f as i64)
                } else {
                    format!("{f}")
                }
            } else {
                n.to_string()
            }
        }
        other => other.to_string(),
    }
}

fn py_str_trim(value: Option<&Value>) -> String {
    py_str(value, "").trim().to_string()
}

/// Python `int(value or default)`.
fn py_int(value: Option<&Value>) -> i64 {
    py_int_or(value, 0)
}

fn py_int_or(value: Option<&Value>, default: i64) -> i64 {
    match value {
        None | Some(Value::Null) => default,
        Some(Value::String(s)) if s.trim().is_empty() => default,
        Some(v) => {
            if let Some(n) = v.as_i64() {
                n
            } else if let Some(f) = v.as_f64() {
                f as i64
            } else {
                default
            }
        }
    }
}

#[cfg(test)]
mod tests {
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
}
