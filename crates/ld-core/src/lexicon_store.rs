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

    // A missing legacy table is empty. A failed open or schema query is an error.
    fn read_table(&self, name: &str) -> Result<Option<Connection>, StoreError> {
        if !self.exists() {
            return Ok(None);
        }
        let db = self.connect(false)?;
        Ok(has_table(&db, name)?.then_some(db))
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

mod context;
mod editing;
mod history;
mod learning;
mod maintenance;
mod portable;
mod rules;
mod vocabulary;
#[cfg(test)]
mod tests;
