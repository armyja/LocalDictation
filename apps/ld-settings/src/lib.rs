//! Native settings for the Rust desktop app. Closing settings never stops the resident.
//!
//! The pure actions (`refresh`, `add_term`, `begin_edit`, `save_edit`,
//! `remove_term`) are window-free and unit-tested; `impl App` only renders
//! them. The edit validation/apply path reuses
//! [`ld_core::lexicon_editor::save_entry`], which is differential-tested
//! against `lexicon_editor.py`.
//!
//! The 试句预览 (sentence preview) card reuses the same `settings.toml` +
//! lexicon DB → `RuntimeProfile` → `finalize_text` path as live dictation and
//! is strictly read-only (no learning events, no lexicon writes).

use std::path::{Path, PathBuf};

pub mod correction;
mod dashboard;
pub use dashboard::window_options;
mod literal_rules_editor;
mod monitor;
mod multiline;
#[cfg(test)]
mod view_benchmark;
mod vocabulary;
mod voice_pages;

use cpui::{App, FileDialog, Ui};
use ld_core::lexicon_store::EntryRow;
use ld_core::{EditGroup, LexiconDb, RuntimeProfile, SaveOutcome, SaveRequest, StoreError};

/// Group daily actions separately from advanced options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Overview,
    Server,
    Lexicon,
    LiteralRules,
    Transfer,
    General,
    DictationKeys,
    VoiceTemplates,
    About,
}

/// Headless-testable state of the personal-lexicon page.
#[derive(Debug, Default)]
pub struct LexiconState {
    pub query: String,
    pub entries: Vec<EntryRow>,
    pub editing: Option<String>,
    pub edit_automatic: String,
    pub edit_candidates: String,
    pub previous: Option<EditGroup>,
    pub new_term: String,
    pub status: String,
    /// Abbreviation mode of the open edit (Python `request.abbreviation`).
    pub edit_abbreviation: bool,
    pub abbreviation_letters: String,
    /// Persisted personal-learning choice, which defaults to off.
    pub learning_enabled: bool,
    correction_shortcut: bool,
    context_hotwords: bool,
    pub learning_status: String,
    show_options: bool,
    pending_removal: Option<String>,
    reveal_saved: bool,
    saved_group: Option<String>,
    /// First page index of the windowed lexicon list (large-lexicon node).
    pub page: usize,
}

/// Headless-testable state of the read-only 试句预览 card. The preview never
/// writes: `output`/`matches`/`status` are rebuilt from the current
/// `settings.toml` + lexicon on every 查看结果 click.
#[derive(Debug, Default)]
pub struct PreviewState {
    /// The user's raw input sentence.
    pub input: String,
    pub expanded: bool,
    /// Processed output of the last preview (empty until 查看结果 runs).
    pub output: String,
    /// Deduplicated `a → b` match descriptions (Python `dict.fromkeys` order).
    pub matches: Vec<String>,
    /// Status/label line: 本句未命中词库规则 / 命中 … / error messages.
    pub status: String,
}

/// Headless-testable state of the general page (dictation key binding).
#[derive(Debug, Default)]
pub struct GeneralState {
    pub live_output: bool,
    pub live_output_status: String,
    pub polish_enabled: bool,
    pub pause_precompute: bool,
    pub speech_repair: bool,
    pub polish_status: String,
    /// Raw text of the binding input box.
    pub binding_input: String,
    /// Display projection of the last saved binding. Live status comes from the resident.
    pub current: String,
    /// Status line: save confirmations or validation errors.
    pub status: String,
}

/// The settings application: one window, sidebar navigation, lexicon page.
pub struct SettingsApp {
    pub db: LexiconDb,
    view: vocabulary::ViewCache,
    monitor: Option<monitor::Monitor>,
    folder_error: Option<&'static str>,
    pub page: Page,
    pub lexicon: LexiconState,
    pub preview: PreviewState,
    pub transfer: TransferState,
    pub general: GeneralState,
    voice: voice_pages::VoicePages,
    literal_rules: Option<literal_rules_editor::LiteralRulesEditor>,
    /// Legacy settings file (`settings.toml`/`settings.json`) the migration
    /// reads from; derived from the lexicon location when not given.
    pub settings_path: Option<PathBuf>,
    /// Debug-only file log (separate file in the shared logs directory).
    pub debug_log: ld_core::debug_log::DebugLog,
}

impl SettingsApp {
    /// Open (or create) the lexicon at `db_path` and load the page state.
    pub fn open(db_path: impl Into<PathBuf>) -> Self {
        let db_path = db_path.into();
        let derived = db_path
            .parent()
            .map(|parent| parent.join("settings.toml"))
            .unwrap_or_else(|| PathBuf::from("settings.toml"));
        Self::open_with_settings(db_path, derived)
    }

    /// Open the lexicon at `db_path` and wire the legacy settings file at
    /// `settings_path` for migration. On first open, an existing old config
    /// with personal entries is reported so the user can migrate it.
    pub fn open_with_settings(
        db_path: impl Into<PathBuf>,
        settings_path: impl Into<PathBuf>,
    ) -> Self {
        let db = LexiconDb::new(db_path);
        let settings_path = settings_path.into();
        let mut app = Self {
            db,
            view: Default::default(),
            monitor: None,
            folder_error: None,
            page: Page::Overview,
            lexicon: LexiconState::default(),
            preview: PreviewState::default(),
            transfer: TransferState::default(),
            general: GeneralState {
                live_output: true,
                ..GeneralState::default()
            },
            voice: voice_pages::VoicePages::default(),
            literal_rules: None,
            settings_path: Some(settings_path.clone()),
            debug_log: ld_core::debug_log::DebugLog::open("ld-settings-debug.log"),
        };
        app.refresh();
        app.refresh_general();
        // First-open detection: surface an old config that still carries
        // personal entries (Python's migrate_config is an explicit action, so
        // we only report here and migrate from the transfer page).
        match ld_core::parse_old_config(&settings_path) {
            Ok(Some(config)) => {
                if !config.corrections.is_empty() || !config.hotwords.is_empty() {
                    app.lexicon.status = format_args!(
                        "检测到旧配置：纠正 {} 条、热词 {} 个；可在「导入/导出」页迁移。",
                        config.corrections.len(),
                        config.hotwords.len()
                    )
                    .to_string();
                }
            }
            Ok(None) => {}
            Err(error) => {
                app.lexicon.status = format_args!("旧配置解析失败：{}", error).to_string();
            }
        }
        app
    }

    /// Refresh from a single file version, retaining dirty input fields.
    pub fn refresh_general(&mut self) {
        if self.settings_path.is_none() {
            self.general.current = ld_core::DEFAULT_HOTKEY.into();
            return;
        }
        self.reload_voice();
    }

    fn refresh_switches(
        &mut self,
        document: Result<&ld_core::voice_settings::SettingsDocument, &StoreError>,
    ) {
        let g = &mut self.general;
        let l = &mut self.lexicon;
        g.live_output_status.clear();
        g.polish_status.clear();
        l.learning_status.clear();
        let d = match document {
            Ok(d) => d,
            Err(error) => {
                g.status = format!("听写键读取失败：{error}");
                g.polish_status = format!("设置读取失败：{error}");
                l.learning_status.clone_from(&g.polish_status);
                return;
            }
        };
        // An invalid switch must not hide unrelated, valid settings.
        for (key, slot) in [
            ("correction_shortcut", &mut l.correction_shortcut),
            ("word_shortcuts", &mut self.voice.settings.word_shortcuts),
            ("context_hotwords", &mut l.context_hotwords),
            ("learning_enabled", &mut l.learning_enabled),
            ("polish_enabled", &mut g.polish_enabled),
            ("speech_repair", &mut g.speech_repair),
            ("pause_precompute", &mut g.pause_precompute),
            ("live_output", &mut g.live_output),
        ] {
            match d.boolean(key, key == "live_output") {
                Ok(value) => *slot = value,
                Err(error) => {
                    let message = format!("开关 {key} 读取失败：{error}");
                    match key {
                        "polish_enabled" | "speech_repair" | "pause_precompute" => {
                            g.polish_status = message
                        }
                        "live_output" => g.live_output_status = message,
                        _ => l.learning_status = message,
                    }
                }
            }
        }
        // A bad port or template must not make a valid hotkey disappear.
        match d.binding() {
            Ok(binding) => {
                if g.binding_input == g.current {
                    g.binding_input = binding.canonical();
                }
                g.current = binding.canonical();
                self.voice.settings.hotkey = binding;
                g.status.clear();
            }
            Err(error) => g.status = format!("听写键读取失败：{error}"),
        }
    }

    /// Validate and persist the binding input; on success the file is updated
    /// in canonical form and the displayed binding refreshes.
    pub fn save_hotkey(&mut self) -> bool {
        let raw = self.general.binding_input.trim().to_string();
        let Some(path) = self.settings_path.clone() else {
            self.general.status = "没有设置文件路径，无法保存听写键。".to_string();
            return false;
        };
        match ld_core::save_hotkey_setting(&path, &raw) {
            Ok(()) => {
                self.debug_log.log(
                    "INFO",
                    &format!("settings save hotkey ok path={}", path.display()),
                );
                if !self.reload_voice() {
                    self.general.status = self.voice_error().to_owned();
                    return false;
                }
                self.general.binding_input = self.general.current.clone();
                self.general.status = format!("听写键已保存：{}", self.general.current);
                true
            }
            Err(error) => {
                self.debug_log
                    .log("ERROR", &format!("settings save hotkey failed: {error}"));
                self.general.status = format!("{error}");
                false
            }
        }
    }

    /// Add one term (no aliases) through `add_hotword`.
    pub fn add_term(&mut self, term: &str) -> Result<(), StoreError> {
        let term = term.trim();
        if term.is_empty() {
            self.lexicon.status = "词条不能为空。".to_string();
            return Ok(());
        }
        if !ld_core::valid_alias(term) {
            self.lexicon.status = "正确写法不能为空，最多 64 字。".to_string();
            return Ok(());
        }
        let active = |e: &EntryRow| e.term == term && e.disabled == 0;
        if self.lexicon.entries.iter().any(active)
            || (!self.lexicon.query.trim().is_empty() && self.db.list_entries()?.iter().any(active))
        {
            self.begin_edit(term)?;
            self.lexicon.new_term.clear();
            self.lexicon.status =
                format!("「{term}」已有分组。请在下方补充变体，保存后合并到该组。");
            return Ok(());
        }
        self.db
            .add_hotword(term, "", "", "", "settings", "", "", "")?;
        self.lexicon.new_term.clear();
        self.lexicon.status = format!("已新增「{term}」。");
        self.refresh();
        Ok(())
    }

    /// Start editing `term`: snapshot the current group as `previous` and
    /// fill the editor buffers from it.
    pub fn begin_edit(&mut self, term: &str) -> Result<(), StoreError> {
        let rules = self.db.load_corrections()?;
        let rule_map: std::collections::BTreeMap<String, String> = rules.into_iter().collect();
        let entries: std::collections::BTreeMap<String, EntryRow> = self
            .db
            .list_entries()?
            .into_iter()
            .map(|entry| (entry.term.clone(), entry))
            .collect();
        let group = ld_core::editor_group(&rule_map, &entries, term);
        self.lexicon.editing = Some(term.to_string());
        self.lexicon.abbreviation_letters =
            if ld_core::lexicon_editor::abbreviation_term_valid(term) {
                term.to_string()
            } else {
                String::new()
            };
        self.lexicon.previous = group.clone();
        self.lexicon.edit_abbreviation = false;
        self.lexicon.edit_automatic = group
            .as_ref()
            .map(|group| group.automatic.join("\n"))
            .unwrap_or_default();
        self.lexicon.edit_candidates = group
            .as_ref()
            .map(|group| group.candidates.join("\n"))
            .unwrap_or_default();
        self.lexicon.status.clear();
        Ok(())
    }

    pub fn cancel_edit(&mut self) {
        self.lexicon.editing = None;
        self.lexicon.previous = None;
        self.lexicon.edit_automatic.clear();
        self.lexicon.edit_candidates.clear();
        self.lexicon.edit_abbreviation = false;
        self.lexicon.abbreviation_letters.clear();
        self.lexicon.status = String::new();
    }

    /// Apply the editor through `save_entry`; conflicts and errors become
    /// status messages (mirroring the Python editor's request results).
    pub fn save_edit(&mut self) -> Result<(), StoreError> {
        let Some(term) = self.lexicon.editing.clone() else {
            return Ok(());
        };
        let replacement_term = if self.lexicon.edit_abbreviation {
            self.lexicon.abbreviation_letters.trim()
        } else {
            term.as_str()
        };
        let previous = if replacement_term == term {
            self.lexicon.previous.clone()
        } else {
            None
        };
        let destination = replacement_term.to_owned();
        let existing = previous.is_some();
        let manual_corrections = std::collections::BTreeMap::new();
        let outcome = ld_core::save_entry(
            &self.db,
            SaveRequest {
                term: replacement_term,
                automatic_text: &self.lexicon.edit_automatic,
                candidates_text: &self.lexicon.edit_candidates,
                previous,
                remove: false,
                abbreviation: self.lexicon.edit_abbreviation,
                manual_corrections: &manual_corrections,
            },
        )?;
        match outcome {
            SaveOutcome::Saved => {
                self.cancel_edit();
                self.lexicon.query.clear();
                self.lexicon.saved_group = Some(destination.clone());
                self.lexicon.page = 0;
                self.lexicon.reveal_saved = true;
                self.lexicon.status = if existing {
                    format!("已保存，变体已合并到「{destination}」组。点击编辑可查看全部变体。")
                } else {
                    format!("已保存「{destination}」。")
                };
            }
            SaveOutcome::Conflicts(conflicts) => {
                let owners: Vec<String> = conflicts
                    .iter()
                    .map(|(alias, owner)| format!("{alias}→{owner}"))
                    .collect();
                self.lexicon.status = format!(
                    "同一个变体只能放在一个分组。已被占用：{}",
                    owners.join("、")
                );
            }
        }
        self.refresh();
        Ok(())
    }

    /// Delete a whole term (entry + its correction rules).
    pub fn remove_term(&mut self, term: &str) -> Result<(), StoreError> {
        let removed = self.db.remove_entry(term, "", "", "settings")?;
        if removed {
            self.lexicon.status = format!("已移除「{term}」。");
            if self.lexicon.editing.as_deref() == Some(term) {
                self.cancel_edit();
            }
        } else {
            self.lexicon.status = format!("未找到「{term}」。");
        }
        self.refresh();
        Ok(())
    }

    /// 试句预览: run the user's sentence through the same deterministic
    /// runtime path as live dictation — `settings.toml` + the already-open
    /// lexicon DB → [`RuntimeProfile`] → the `finalize_text` final path
    /// (format + offline contextual stage, no HTTP disambiguator).
    /// Read-only: no learning events, no lexicon writes, no persisted
    /// candidates. Mirrors Python `lexicon_editor._preview` (1000-char limit,
    /// `a → b` match strings, dedup preserving first occurrence) and the Go
    /// GUI labels (本句未命中词库规则 / 命中).
    pub fn run_preview(&mut self) {
        let text = self.preview.input.clone();
        if text.trim().is_empty() {
            self.preview.output = String::new();
            self.preview.matches = Vec::new();
            self.preview.status = "请输入试句文本。".to_string();
            return;
        }
        if text.chars().count() > 1000 {
            self.preview.output = String::new();
            self.preview.matches = Vec::new();
            self.preview.status = "试句最多 1000 字。".to_string();
            return;
        }
        let Some(settings_path) = self.settings_path.clone() else {
            self.preview.status = "没有设置文件路径，无法预览。".to_string();
            return;
        };
        let (settings, corrections) = match ld_core::read_runtime_settings(&settings_path) {
            Ok(loaded) => loaded,
            Err(error) => {
                self.preview.status = format!("预览失败：{error}");
                return;
            }
        };
        let profile = match RuntimeProfile::build(settings, &self.db, &corrections) {
            Ok(profile) => profile,
            Err(error) => {
                self.preview.status = format!("预览失败：无法打开本地词库或建立识别配置：{error}");
                return;
            }
        };
        // Python `_preview`: collect `a → b` from the format stage.
        let mut matches: Vec<String> = Vec::new();
        let formatted = profile.format(
            &text,
            true,
            Some(&mut |wrong: &str, right: &str| {
                matches.push(format!("{wrong} → {right}"));
            }),
        );
        // The runtime's finalize tail: the offline contextual stage
        // (`disambiguator: None` — no HTTP), exactly what `finalize_text`
        // runs for final text.
        let (output, applied) =
            ld_core::disambiguate_formatted_text(&profile, &formatted, None, None, &[], "");
        for correction in &applied {
            matches.push(format!("{} → {}", correction.wrong, correction.right));
        }
        // Python `list(dict.fromkeys(matches))`: dedup, first occurrence kept.
        let mut seen = std::collections::HashSet::new();
        self.preview.matches = matches
            .into_iter()
            .filter(|item| seen.insert(item.clone()))
            .collect();
        self.preview.output = output;
        self.preview.status = if self.preview.matches.is_empty() {
            "本句未命中词库规则".to_string()
        } else {
            format!("命中  {}", self.preview.matches.join("、"))
        };
    }
}

/// Pre-import summary of one bundle section (counts only; the bundle itself
/// keeps the existing `lexicon_store` format — no new schema).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportSummary {
    pub schema_version: serde_json::Value,
    pub corrections: usize,
    pub personal_entries: usize,
    pub correction_events: usize,
    pub ignored_apps: usize,
    pub context_evidence: usize,
    pub candidate_suppression: usize,
}

/// A parsed bundle waiting for the user's confirmation.
#[derive(Debug)]
pub struct PendingImport {
    pub path: PathBuf,
    pub bundle: serde_json::Value,
    pub summary: ImportSummary,
}

/// Headless-testable state of the import/export page.
#[derive(Debug, Default)]
pub struct TransferState {
    pub export_status: String,
    pub import_status: String,
    pub migration_status: String,
    pub pending: Option<PendingImport>,
    pub replace_existing: bool,
}

fn section_len(bundle: &serde_json::Value, key: &str) -> usize {
    bundle
        .get(key)
        .map(|value| match value {
            serde_json::Value::Array(items) => items.len(),
            serde_json::Value::Object(map) => map.len(),
            _ => 0,
        })
        .unwrap_or(0)
}

impl SettingsApp {
    /// Current lexicon counts shown next to the import summary so nothing is
    /// overwritten silently.
    /// Port of the `migrate_config` action: move `[corrections]` and
    /// `hotwords` from the legacy settings file into the SQLite lexicon and
    /// clear them there (idempotent; the settings file keeps everything else).
    pub fn migrate_old_config(&mut self) {
        let Some(path) = self.settings_path.clone() else {
            self.transfer.migration_status = "没有旧配置文件路径。".to_string();
            return;
        };
        match ld_core::migrate_config(&path, &self.db) {
            Ok(outcome) => {
                self.transfer.migration_status = format_args!(
                    "已统一 {} 条配置词条到个人词库（清除配置项 {} 条）。",
                    outcome.migrated, outcome.removed
                )
                .to_string();
                self.refresh();
            }
            Err(error) => {
                self.transfer.migration_status = format_args!("迁移失败：{}", error).to_string();
            }
        }
    }

    pub fn set_learning_enabled(&mut self, value: bool) {
        let l = &mut self.lexicon;
        if save_switch(
            self.settings_path.as_deref(),
            "learning_enabled",
            value,
            &mut l.learning_enabled,
            &mut l.learning_status,
        ) {
            l.learning_status = format!(
                "已保存：个人学习{}。",
                if value { "已启用" } else { "已暂停" }
            );
        }
    }

    pub fn current_counts(&self) -> Result<(usize, usize), StoreError> {
        self.db.dictionary_counts()
    }

    /// `export_bundle` -> JSON file (pretty-printed; any valid JSON parses
    /// back with `import_bundle` and with CPython `json.load`).
    pub fn export_to(&mut self, path: &Path) -> Result<(), StoreError> {
        let bundle = self.db.export_bundle()?;
        let corrections = section_len(&bundle, "corrections");
        let entries = section_len(&bundle, "personal_entries");
        let text = serde_json::to_string_pretty(&bundle)
            .map_err(|err| StoreError(format!("导出序列化失败：{err}")))?;
        std::fs::write(path, text)?;
        self.transfer.export_status = format!(
            "已导出 {corrections} 条纠正、{entries} 个词条到 {}",
            path.display()
        );
        Ok(())
    }

    /// Read + parse a bundle and stage it for confirmation (no DB write yet).
    pub fn begin_import(&mut self, path: &Path) -> Result<(), StoreError> {
        self.transfer.replace_existing = false;
        self.transfer.pending = None;
        let text = std::fs::read_to_string(path)
            .map_err(|err| StoreError(format!("导入文件读取失败：{}（{err}）", path.display())))?;
        let bundle: serde_json::Value = serde_json::from_str(&text)
            .map_err(|err| StoreError(format!("导入文件不是有效 JSON：{err}")))?;
        if !bundle.is_object() {
            self.transfer.pending = None;
            self.transfer.import_status = "Bundle must be a JSON object".to_string();
            return Ok(());
        }
        let summary = ImportSummary {
            schema_version: bundle
                .get("schema_version")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
            corrections: section_len(&bundle, "corrections"),
            personal_entries: section_len(&bundle, "personal_entries"),
            correction_events: section_len(&bundle, "correction_events"),
            ignored_apps: section_len(&bundle, "ignored_apps"),
            context_evidence: section_len(&bundle, "context_evidence"),
            candidate_suppression: section_len(&bundle, "candidate_suppression"),
        };
        let counts = self.import_counts()?;
        self.transfer.import_status = format!(
            "待确认导入 {}：纠正 {} 条、词条 {} 个（当前 {} 条、{} 个；默认合并，不静默覆盖）。",
            path.display(),
            summary.corrections,
            summary.personal_entries,
            counts.0,
            counts.1,
        );
        self.transfer.pending = Some(PendingImport {
            path: path.to_path_buf(),
            bundle,
            summary,
        });
        Ok(())
    }

    /// Apply the staged bundle with the existing merge/replace semantics.
    pub fn confirm_import(&mut self) -> Result<(), StoreError> {
        let Some(pending) = self.transfer.pending.take() else {
            return Ok(());
        };
        let replace = self.transfer.replace_existing;
        self.db.import_portable(&pending.bundle, replace)?;
        self.transfer.replace_existing = false;
        self.transfer.import_status = if replace {
            format!(
                "已导入（替换）{}：纠正 {} 条、词条 {} 个。",
                pending.path.display(),
                pending.summary.corrections,
                pending.summary.personal_entries
            )
        } else {
            format!(
                "已导入（合并）{}：纠正 {} 条、词条 {} 个。",
                pending.path.display(),
                pending.summary.corrections,
                pending.summary.personal_entries
            )
        };
        self.refresh();
        Ok(())
    }

    pub fn cancel_import(&mut self) {
        self.transfer.pending = None;
        self.transfer.replace_existing = false;
        self.transfer.import_status = "已取消导入。".to_string();
    }
}

impl App for SettingsApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.set_title("LocalDictation 设置");
        let previous_page = self.page;
        ui.row().fill().children(|ui| {
            self.sidebar(ui);
            if previous_page != self.page {
                self.lexicon.pending_removal = None;
                self.voice_page_changed();
                if matches!(
                    self.page,
                    Page::DictationKeys | Page::VoiceTemplates | Page::Server | Page::Overview
                ) {
                    self.reload_voice();
                }
            }
            self.update_status(ui, previous_page != self.page);
            self.poll_binding_detection(ui);
            ui.column().fill().children(|ui| {
                if matches!(
                    self.page,
                    Page::DictationKeys | Page::VoiceTemplates | Page::Server
                ) {
                    self.render_voice_feedback(ui);
                }
                match self.page {
                    Page::Overview => self.overview(ui),
                    Page::Server => self.server_page(ui),
                    Page::Lexicon => self.lexicon_page(ui),
                    Page::LiteralRules => self.literal_rules_page(ui),
                    Page::Transfer => self.transfer_page(ui),
                    Page::General => self.general_page(ui),
                    Page::DictationKeys => self.dictation_keys_page(ui),
                    Page::VoiceTemplates => self.voice_templates_page(ui),
                    Page::About => self.about_page(ui),
                };
            });
        });
    }
}

impl SettingsApp {
    /// Half-open window `[start, end)` of the current page of entries.
    pub fn lexicon_window(&self) -> (usize, usize) {
        ld_core::lexicon_list::page_slice(self.lexicon.entries.len(), self.lexicon.page)
    }

    pub fn next_page(&mut self) {
        self.lexicon.page += 1;
        self.clamp_lexicon_page();
    }

    pub fn prev_page(&mut self) {
        self.lexicon.page = self.lexicon.page.saturating_sub(1);
        self.clamp_lexicon_page();
    }

    fn clamp_lexicon_page(&mut self) {
        self.lexicon.page =
            ld_core::lexicon_list::clamp_page(self.lexicon.entries.len(), self.lexicon.page);
    }

    /// Live problems of the open edit card; abbreviation mode validates the
    /// term and the abbreviation flag only (the textareas do not save then).
    pub fn edit_card_issues(&self) -> ld_core::lexicon_list::EditCardIssues {
        let Some(term) = self.lexicon.editing.clone() else {
            return ld_core::lexicon_list::EditCardIssues::default();
        };
        let abbreviation = self.lexicon.edit_abbreviation;
        let existing: Vec<String> = self
            .all_entries()
            .iter()
            .filter(|entry| entry.term != term)
            .map(|entry| entry.term.clone())
            .collect();
        ld_core::lexicon_list::validate_edit_card(
            if abbreviation {
                &self.lexicon.abbreviation_letters
            } else {
                &term
            },
            if abbreviation {
                ""
            } else {
                &self.lexicon.edit_automatic
            },
            if abbreviation {
                ""
            } else {
                &self.lexicon.edit_candidates
            },
            abbreviation,
            &existing,
        )
    }

    fn literal_rules_page(&mut self, ui: &mut Ui<'_>) {
        let Some(path) = self.settings_path.as_deref() else {
            ui.text("没有设置文件路径，无法保存替换规则。");
            return;
        };
        let editor = self
            .literal_rules
            .get_or_insert_with(|| literal_rules_editor::LiteralRulesEditor::open(path));
        editor.show(ui, path);
    }

    fn lexicon_page(&mut self, ui: &mut Ui<'_>) {
        if self.lexicon.editing.is_some() {
            self.lexicon_editor(ui);
            return;
        }

        self.check_vocabulary(ui);
        let mut query = self.lexicon.query.clone();
        let mut new_term = self.lexicon.new_term.clone();
        let mut learning_enabled = self.lexicon.learning_enabled;
        let mut context_words = self.lexicon.context_hotwords;
        let mut word_keys = self.voice.settings.word_shortcuts;
        let mut shortcut = self.lexicon.correction_shortcut;
        let mut add = false;
        let mut edit = None;
        let mut remove = None;

        ui.column().fill().p(16).gap(8).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui|{
                ui.heading("个人词库").w_fill();
                if ui.button(if self.lexicon.show_options {"收起偏好"} else {"学习与快捷键"}).icon(cpui::IconName::Settings).outline().clicked(){
                    self.lexicon.show_options=!self.lexicon.show_options;
                }
                if ui.button("刷新").ghost().clicked(){self.refresh();}
            });
            if self.lexicon.show_options {
            ui.card().children(|ui|{
            ui.column().w_fill().gap(6).children(|ui|{
                        ui.checkbox(&mut context_words, "按光标附近内容和当前应用的近期听写优先选词");
            if context_words {
                ui.text("在支持的输入框本地取词。近期两句仅启用个人学习时使用，切换听写应用清空。").text_sm();
            }
            ui.checkbox(&mut word_keys, "选中短词后用 Ctrl+Alt+F7 加入个人词库");
            if word_keys {
                ui.text("Ctrl+Alt+F6 仅本次应用使用，切换听写应用或 30 分钟后失效。Ctrl+Alt+F5 移除临时词、快捷词，或撤销单一自动读法。").text_sm();
            }
            ui.checkbox(&mut learning_enabled, "启用个人学习（静默）");
            if learning_enabled {
                ui.text(
                    "在原框 12 秒内改正刚听写的文字，保持前后文不变。合格词对先作热词。",
                )
                .text_sm();
                ui.text(
                    "同一应用两次把同一读音改为新英文专名，只作候选。汉字近音词无冲突时才可能自动替换。",
                )
                .text_sm();
                ui.checkbox(&mut shortcut, "有候选时允许 Ctrl+Alt+F8 纠正上一句");
                ui.text("定稿后 12 秒内，在原输入框按快捷键查看候选。仅支持能核对原文的输入框。")
                    .text_sm();
            }
            });
            });
            }
            if !self.lexicon.learning_status.is_empty() {
                ui.text(&self.lexicon.learning_status).text_sm();
            }
            ui.text_input(&mut query)
                .w_fill()
                .placeholder("搜索词条或变体");
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text_input(&mut new_term).w_fill().placeholder("新词条");
                add = ui.button("新增").clicked();
            });

            let query_changed = query != self.lexicon.query;
            if query_changed {
                self.lexicon.pending_removal=None;
                self.lexicon.query = query;
                self.lexicon.saved_group = None;
                self.lexicon.page = 0;
                self.filter_rows();
            }
            if let Some(error) = &self.view.error { ui.text(error).text_sm(); }
            let total = self.lexicon.entries.len();
            let (start, end) = self.lexicon_window();
            let mut page_changed = false;
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if total == 0 {
                    ui.text(if self.lexicon.query.trim().is_empty() {
                        "词库为空"
                    } else {
                        "没有匹配的词条"
                    });
                } else if start == 0 && end == total {
                    ui.text(format_args!("共 {total} 条"));
                } else {
                    ui.text(format_args!("第 {}–{end} 条，共 {total} 条", start + 1));
                    if ui.button("上一页").disabled(start == 0).clicked() {
                        self.prev_page();
                        page_changed = true;
                    }
                    if ui.button("下一页").disabled(end == total).clicked() {
                        self.next_page();
                        page_changed = true;
                    }
                }
            });
            let (start, end) = self.lexicon_window();
            if page_changed {self.lexicon.pending_removal=None;}
            if let Some(term)=self.lexicon.pending_removal.clone(){
                ui.card().children(|ui| {
                    ui.column().w_fill().gap(6).children(|ui|{
                        ui.text(format_args!("删除「{term}」及其关联纠正规则？此操作无法撤销。"));
                        ui.row().gap(8).children(|ui|{
                            if ui.button("保留词条").clicked(){self.lexicon.pending_removal=None;}
                            if ui.button("确认删除").danger().disabled(self.view.error.is_some()).clicked(){remove=self.lexicon.pending_removal.take();}
                        });
                    });
                });
            }
            let entries = &self.lexicon.entries[start..end];
            if entries.is_empty(){
                ui.card().children(|ui| {
                    ui.column().w_fill().p(12).gap(6).children(|ui|{
                        if self.view.error.is_some() {
                            ui.text("暂时无法显示词库，请稍后刷新。");
                        } else if self.lexicon.query.trim().is_empty(){
                            ui.heading("从一个常用词开始").text_size(17);
                            ui.text("在上方添加人名、品牌或缩写。也可在「学习与快捷键」开启选词加词，无需启用自动学习。").muted();
                        }else{ui.text("试试更短的关键词，或清空搜索框。");}
                    });
                });
            }

            if !entries.is_empty(){
            let list = ui
                .list(entries.len())
                .row_height(46)
                .fill()
                .bordered()
                .rounded_md()
                .show(|ui, row| {
                    let entry = &entries[row];
                    ui.row().fill().px(8).gap(8).items_center().children(|ui| {
                        ui.text(&entry.term).w_fill().truncate();
                        ui.text(format_args!("{} 个变体", entry.aliases.len()))
                            .text_sm();
                        if ui.button("编辑").clicked() {
                            edit = Some(entry.term.clone());
                        }
                        if ui.button("删除").ghost().disabled(self.view.error.is_some()).clicked() {
                            self.lexicon.pending_removal = Some(entry.term.clone());
                        }
                    });
                });
            if std::mem::take(&mut self.lexicon.reveal_saved) || query_changed || page_changed {
                ui.set_scroll_offset(&list, 0);
            }
            }

            if !self.lexicon.status.is_empty() {
                ui.text(&self.lexicon.status).text_sm();
            }
            self.lexicon_preview(ui);
        });

        self.lexicon.new_term = new_term;
        if add {
            self.lexicon.pending_removal = None;
            let term = self.lexicon.new_term.clone();
            if let Err(error) = self.add_term(&term) {
                self.lexicon.status = format!("新增失败：{error}");
            }
        }
        if let Some(term) = edit {
            self.lexicon.pending_removal = None;
            if let Err(error) = self.begin_edit(&term) {
                self.lexicon.status = format!("无法打开词条：{error}");
            }
        }
        if let Some(term) = remove {
            if let Err(error) = self.remove_term(&term) {
                self.lexicon.status = format!("删除失败：{error}");
            }
        }
        if learning_enabled != self.lexicon.learning_enabled {
            self.set_learning_enabled(learning_enabled);
        }
        let l = &mut self.lexicon;
        for (key, value, saved) in [
            ("context_hotwords", context_words, &mut l.context_hotwords),
            (
                "word_shortcuts",
                word_keys,
                &mut self.voice.settings.word_shortcuts,
            ),
            ("correction_shortcut", shortcut, &mut l.correction_shortcut),
        ] {
            if value != *saved {
                save_switch(
                    self.settings_path.as_deref(),
                    key,
                    value,
                    saved,
                    &mut l.learning_status,
                );
            }
        }
    }

    fn lexicon_preview(&mut self, ui: &mut Ui<'_>) {
        if ui
            .button(if self.preview.expanded {
                "收起试句预览"
            } else {
                "展开试句预览"
            })
            .clicked()
        {
            self.preview.expanded = !self.preview.expanded;
        }
        if self.preview.expanded {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                ui.text_input(&mut self.preview.input)
                    .w_fill()
                    .placeholder("输入一句话预览词库规则");
                if ui.button("查看结果").clicked() {
                    self.run_preview();
                }
            });
            if !self.preview.output.is_empty() {
                ui.text(&self.preview.output);
            }
            if !self.preview.status.is_empty() {
                ui.text(&self.preview.status).text_sm();
            }
        }
    }

    fn lexicon_editor(&mut self, ui: &mut Ui<'_>) {
        let mut valid = false;
        let term = self
            .lexicon
            .editing
            .as_deref()
            .unwrap_or_default()
            .to_owned();
        let mut save = false;
        let mut cancel = false;
        ui.column().fill().p(16).gap(10).children(|ui| {
            ui.heading(format_args!("编辑词条「{term}」"));
            if !self.lexicon.status.is_empty() {
                ui.text(&self.lexicon.status).text_sm();
            }
            ui.scroll().fill().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    ui.checkbox(&mut self.lexicon.edit_abbreviation, "设为缩写");
                    if self.lexicon.edit_abbreviation {
                        ui.text("缩写字母");
                        ui.text_input(&mut self.lexicon.abbreviation_letters)
                            .w_fill()
                            .placeholder("输入 2–32 个英文字母，例如 ABC");
                        ui.text("自动生成带空格的识别变体，例如 A B C → ABC。")
                            .text_sm();
                        if self.lexicon.abbreviation_letters.trim() != term {
                            ui.text("改用其他字母时，保存为新的缩写词条。").text_sm();
                        }
                    } else {
                        ui.text("整句替换变体");
                        multiline::multiline(
                            ui,
                            &mut self.lexicon.edit_automatic,
                            3,
                            "每行一个变体",
                        );
                        ui.text("只作候选变体");
                        multiline::multiline(
                            ui,
                            &mut self.lexicon.edit_candidates,
                            3,
                            "每行一个候选",
                        );
                    }
                    let issues = self.edit_card_issues();
                    valid = issues.is_empty();
                    for issue in issues
                        .term
                        .iter()
                        .chain(&issues.abbreviation)
                        .chain(&issues.automatic)
                        .chain(&issues.candidates)
                    {
                        ui.text(issue);
                    }
                });
            });
            ui.row().w_fill().gap(8).children(|ui| {
                save = ui.button("保存编辑").disabled(!valid).clicked();
                cancel = ui.button("取消并返回词库").clicked();
            });
        });
        if save {
            if let Err(error) = self.save_edit() {
                self.lexicon.status = format!("保存失败：{error}");
            }
        } else if cancel {
            self.cancel_edit();
        }
    }

    fn transfer_page(&mut self, ui: &mut Ui<'_>) {
        let mut export_clicked = false;
        let mut import_clicked = false;
        let mut migrate_clicked = false;
        let mut confirm_clicked = false;
        let mut cancel_clicked = false;
        let mut replace_flag = self.transfer.replace_existing;
        let pending_summary = self
            .transfer
            .pending
            .as_ref()
            .map(|pending| pending.summary.clone());
        let export_status = self.transfer.export_status.clone();
        let import_status = self.transfer.import_status.clone();
        let migration_status = self.transfer.migration_status.clone();
        let current = pending_summary.as_ref().map(|_| self.import_counts());

        ui.scroll().fill().children(|ui| {
        ui.column().w_fill().p(20).gap(12).children(|ui| {
            ui.heading("导入/导出");
            ui.text("备份个人词库，或把词库带到另一台电脑。文件保存在本地。");
            ui.card().children(|ui| {
                ui.column().gap(6).children(|ui| {
                    ui.text("把旧版设置中的热词和自动替换迁入个人词库。");
                    if ui.button("迁移旧版词库").clicked() {
                        migrate_clicked = true;
                    }
                    if !migration_status.is_empty() {
                        ui.text(format_args!("{}", migration_status));
                    }
                });
            });
            ui.card().children(|ui| {
                ui.column().gap(6).children(|ui| {
                    ui.text("导出当前个人词库为 JSON 文件。");
                    if ui.button("导出…").clicked() {
                        export_clicked = true;
                    }
                    if !export_status.is_empty() {
                        ui.text(format_args!("{}", export_status));
                    }
                });
            });
            ui.card().children(|ui| {
                ui.column().gap(6).children(|ui| {
                    ui.text("从 JSON 文件导入；导入前显示摘要，默认合并，不静默覆盖。");
                    if ui.button("导入…").clicked() {
                        import_clicked = true;
                    }
                    if !import_status.is_empty() {
                        ui.text(format_args!("{}", import_status));
                    }
                });
            });
            if let Some(summary) = &pending_summary {
                ui.card().children(|ui| {
                    ui.column().gap(6).children(|ui| {
                        ui.text(format_args!("导入摘要（schema_version {}）",summary.schema_version));
                        ui.text(format_args!(
                            "文件包含：纠正 {} 条、词条 {} 个、事件 {} 条、忽略应用 {} 个、语境证据 {} 条、候选抑制 {} 个。",
                            summary.corrections,
                            summary.personal_entries,
                            summary.correction_events,
                            summary.ignored_apps,
                            summary.context_evidence,
                            summary.candidate_suppression,
                        ));
                        match &current {
                            Some(Ok((rules, words)))=> {ui.text(format_args!("当前词库：纠正 {rules} 条、词条 {words} 个。"));}
                            Some(Err(e))=> {ui.text(format_args!("无法读取当前词库：{e}"));}
                            None => {}
                        }
                        ui.checkbox(&mut replace_flag, "替换现有词库（先清空再导入）");
                        if replace_flag {ui.text("替换会移除当前词库与学习记录。建议先导出备份。");}
                        let button=ui.button(if replace_flag {"确认替换词库"}else{"确认导入"});
                        if (if replace_flag {button.danger()}else{button.primary()}).disabled(!matches!(current, Some(Ok(_)))).clicked() {
                            confirm_clicked = true;
                        }
                        if ui.button("取消").clicked() {
                            cancel_clicked = true;
                        }
                    });
                });
            }
        });

        });
        self.transfer.replace_existing = replace_flag;
        if migrate_clicked {
            self.migrate_old_config();
        }
        if export_clicked {
            ui.show_file_dialog(
                "ld-transfer-export",
                FileDialog::save_file()
                    .title("导出个人词库")
                    .filter("JSON", &["json"])
                    .file_name("lexicon-export.json"),
            );
        }
        if import_clicked {
            ui.show_file_dialog(
                "ld-transfer-import",
                FileDialog::open_file()
                    .title("导入个人词库")
                    .filter("JSON", &["json"]),
            );
        }
        enum DialogEvent {
            Chosen(PathBuf),
            Unavailable,
        }
        if let Some(event) = match ui.file_dialog_outcome("ld-transfer-export") {
            Some(cpui::FileDialogOutcome::Chosen(paths)) => {
                paths.first().cloned().map(DialogEvent::Chosen)
            }
            Some(cpui::FileDialogOutcome::Unavailable) => Some(DialogEvent::Unavailable),
            _ => None,
        } {
            match event {
                DialogEvent::Chosen(path) => {
                    let _ = self.export_to(&path);
                }
                DialogEvent::Unavailable => {
                    self.transfer.export_status = "系统文件对话框不可用。".to_string();
                }
            }
        }
        if let Some(event) = match ui.file_dialog_outcome("ld-transfer-import") {
            Some(cpui::FileDialogOutcome::Chosen(paths)) => {
                paths.first().cloned().map(DialogEvent::Chosen)
            }
            Some(cpui::FileDialogOutcome::Unavailable) => Some(DialogEvent::Unavailable),
            _ => None,
        } {
            match event {
                DialogEvent::Chosen(path) => {
                    if let Err(error) = self.begin_import(&path) {
                        self.transfer.import_status = format!("导入失败：{error}");
                    }
                }
                DialogEvent::Unavailable => {
                    self.transfer.import_status = "系统文件对话框不可用。".to_string();
                }
            }
        }
        if confirm_clicked {
            if let Err(error) = self.confirm_import() {
                self.transfer.import_status = format!("导入失败：{error}");
            }
        }
        if cancel_clicked {
            self.cancel_import();
        }
    }

    fn set_polish(&mut self, enabled: bool) {
        let g = &mut self.general;
        save_switch(
            self.settings_path.as_deref(),
            "polish_enabled",
            enabled,
            &mut g.polish_enabled,
            &mut g.polish_status,
        );
    }

    fn general_page(&mut self, ui: &mut Ui<'_>) {
        let mut polish = self.general.polish_enabled;
        let mut pause = self.general.pause_precompute;
        let mut repair = self.general.speech_repair;
        let mut live_output = self.general.live_output;
        ui.scroll().fill().children(|ui|{
            ui.column().w_fill().p(20).gap(12).children(|ui|{
                ui.heading("通用");
                ui.card().children(|ui| {
                    ui.column().w_fill().gap(6).children(|ui|{
                        ui.checkbox(&mut live_output,"实时上屏");
                        ui.text("在支持的输入框边说边显示文字。关闭后只写入定稿。").muted().text_sm();
                        if !self.general.live_output_status.is_empty(){ui.text(&self.general.live_output_status);}
                    });
                });
                ui.card().children(|ui| {
                    ui.column().w_fill().gap(6).children(|ui|{
                        ui.checkbox(&mut polish,"本地 LLM 润色");
                        ui.text("用本机 Ollama 已加载的模型调整中文标点。超时保留原文。语音模板和 WebSocket 跳过。").muted().text_sm();
                    });
                });
                ui.heading("实验功能").text_size(17);
                ui.card().children(|ui| {
                    ui.column().w_fill().gap(8).children(|ui|{
                        ui.checkbox(&mut repair,"本地口误和改口整理（实验）");
                        ui.text("如「周一，不对，周二」保留周二。请核对人名、金额、日期和否定关系。").text_sm().muted();
                        ui.checkbox(&mut pause,"停顿时提前整理（实验）");
                        ui.text("继续说话会作废草稿，松键仍识别尾音。试算不写入、不请求大模型，暂未证实稳定提速。").text_sm().muted();
                    });
                });
                if !self.general.polish_status.is_empty(){ui.text(&self.general.polish_status);}
            });
        });
        if polish != self.general.polish_enabled {
            self.set_polish(polish);
        }
        let g = &mut self.general;
        for (key, value, saved) in [
            ("pause_precompute", pause, &mut g.pause_precompute),
            ("speech_repair", repair, &mut g.speech_repair),
            ("live_output", live_output, &mut g.live_output),
        ] {
            if value != *saved {
                let status = if key == "live_output" {
                    &mut g.live_output_status
                } else {
                    &mut g.polish_status
                };
                save_switch(self.settings_path.as_deref(), key, value, saved, status);
            }
        }
    }
}

// The checkbox reflects committed state, including when an opt-out fails.
fn save_switch(
    path: Option<&Path>,
    key: &str,
    value: bool,
    saved: &mut bool,
    status: &mut String,
) -> bool {
    let Some(path) = path else {
        *status = "没有设置文件路径，未保存。".into();
        return false;
    };
    match ld_core::save_boolean_setting(path, key, value) {
        Ok(()) => {
            *saved = value;
            status.clear();
            true
        }
        Err(error) => {
            *status = format!("保存失败：{error}");
            false
        }
    }
}

/// Default settings location: `$LD_SETTINGS_DIR` when set, else the platform
/// data directory. The lexicon database sits next to it
/// (`settings.lexicon.sqlite3`, matching `lexicon.lexicon_path`).
pub fn default_settings_path() -> PathBuf {
    // Same file the main process watches (`ld_core::settings_read`); the old
    // APPDATA/settings.json default was never read by anyone else, which is
    // why a GUI-saved dictation key never reached the live hook (gate6).
    ld_core::settings_read::default_settings_path()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_app(name: &str) -> (SettingsApp, PathBuf) {
        let mut path = std::env::temp_dir();
        path.push(format!(
            "ld-settings-test-{}-{}.sqlite3",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let mut app = SettingsApp::open(&path);
        app.page = Page::Lexicon;
        (app, path)
    }

    #[test]
    fn lexicon_page_window_and_navigation_clamp() {
        let (mut app, path) = temp_app("page-window");
        for index in 0..130 {
            app.add_term(&format!("词{index:04}")).unwrap();
        }
        assert_eq!(app.lexicon.entries.len(), 130);
        assert_eq!(app.lexicon_window(), (0, 60));
        app.next_page();
        assert_eq!(app.lexicon_window(), (60, 120));
        app.next_page();
        assert_eq!(app.lexicon_window(), (120, 130));
        app.next_page();
        assert_eq!(app.lexicon_window(), (120, 130));
        app.prev_page();
        assert_eq!(app.lexicon_window(), (60, 120));
        // Removing entries below the current window clamps instead of
        // pointing past the end of the list.
        app.lexicon.page = 2;
        for index in (0..130).step_by(2) {
            app.remove_term(&format!("词{index:04}")).unwrap();
        }
        assert_eq!(app.lexicon.entries.len(), 65);
        assert!(app.lexicon.page <= 1);
        let (start, end) = app.lexicon_window();
        assert!(end <= 65 && start < end);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn scrolling_reaches_the_sixteenth_entry_and_edit_replaces_the_list() {
        let (mut app, path) = temp_app("scroll-and-edit");
        for n in 1..=16 {
            app.add_term(&format!("词条 {n:02}")).unwrap();
        }
        let last = app.lexicon.entries.last().unwrap().term.clone();
        let mut screen = cpui::Offscreen::new(720.0, 420.0, 1.0).unwrap();
        let mut context = cpui::Context::new(cpui::Theme::light());
        context.frame(&mut screen, &mut app);
        context.frame(&mut screen, &mut app);
        let tree = context.accessibility();
        assert!(!tree
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some(&last)));
        let first_edit = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("编辑"))
            .and_then(|(_, node)| node.bounds())
            .expect("the first row can be edited");
        context.input.pointer = Some((
            ((first_edit.x0 + first_edit.x1) * 0.5) as f32,
            ((first_edit.y0 + first_edit.y1) * 0.5) as f32,
        ));
        context.input.scroll = 2_000.0;
        context.frame(&mut screen, &mut app);
        context.frame(&mut screen, &mut app);

        let tree = context.accessibility();
        let last_row = tree
            .nodes
            .iter()
            .find(|(_, node)| node.value() == Some(&last))
            .and_then(|(_, node)| node.bounds())
            .expect("scroll reaches the last entry");
        let row_center = (last_row.y0 + last_row.y1) * 0.5;
        let edit = tree
            .nodes
            .iter()
            .filter(|(_, node)| node.label() == Some("编辑"))
            .filter_map(|(_, node)| node.bounds())
            .find(|rect| (rect.y0..rect.y1).contains(&row_center))
            .expect("the last row has a visible edit button");
        context.input.pointer = Some((((edit.x0 + edit.x1) * 0.5) as f32, row_center as f32));
        context.input.pressed = true;
        context.input.down = true;
        context.frame(&mut screen, &mut app);
        context.input.down = false;
        context.input.released = true;
        context.frame(&mut screen, &mut app);
        context.frame(&mut screen, &mut app);

        assert_eq!(app.lexicon.editing.as_deref(), Some(last.as_str()));
        let editor_heading = format!("编辑词条「{last}」");
        let tree = context.accessibility();
        for label in [editor_heading.as_str(), "保存编辑", "取消并返回词库"] {
            assert!(
                tree.nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(label)),
                "missing {label}"
            );
        }
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn edit_card_issues_validate_live_without_saving() {
        let (mut app, path) = temp_app("edit-card-live");
        app.add_term("礼拜二").unwrap();
        app.add_term("Redis").unwrap();
        app.begin_edit("礼拜二").unwrap();
        assert!(app.edit_card_issues().is_empty());
        app.lexicon.edit_automatic = "礼八二".to_string();
        app.lexicon.edit_candidates = "礼八二".to_string();
        let issues = app.edit_card_issues();
        assert_eq!(issues.candidates.len(), 1);
        app.lexicon.edit_automatic = "礼八二\n\u{7}".to_string();
        app.lexicon.edit_candidates = String::new();
        let issues = app.edit_card_issues();
        assert!(!issues.automatic.is_empty());
        // Abbreviation mode ignores the textareas (they do not save there).
        app.add_term("MA").unwrap();
        app.begin_edit("MA").unwrap();
        app.lexicon.edit_abbreviation = true;
        app.lexicon.edit_automatic = "\u{7}\u{7}".to_string();
        assert!(app.edit_card_issues().is_empty());
        app.lexicon.edit_abbreviation = false;
        assert!(!app.edit_card_issues().automatic.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn edit_draft_issues_update_per_draft_change_without_saving() {
        let (mut app, path) = temp_app("draft-live");
        app.add_term("礼拜二").unwrap();
        app.begin_edit("礼拜二").unwrap();
        assert!(app.edit_card_issues().is_empty());
        // Draft changes are what cpui's in-place text edits leave in state;
        // the live issues must follow them without any save.
        app.lexicon.edit_automatic = "礼八二".to_string();
        assert!(app.edit_card_issues().is_empty());
        app.lexicon.edit_candidates = "礼八二".to_string();
        assert!(!app.edit_card_issues().candidates.is_empty());
        app.lexicon.edit_candidates = String::new();
        app.lexicon.edit_automatic = "礼八二\u{7}".to_string();
        assert!(!app.edit_card_issues().automatic.is_empty());
        app.lexicon.edit_automatic = String::new();
        assert!(app.edit_card_issues().is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_consumes_latest_draft_and_reopen_reloads_from_db() {
        let (mut app, path) = temp_app("draft-save");
        app.add_term("礼拜二").unwrap();
        app.lexicon.learning_enabled = true;
        app.begin_edit("礼拜二").unwrap();
        app.lexicon.edit_automatic = "礼八二".to_string();
        let _ = app.save_edit();
        assert_eq!(app.lexicon.editing, None);
        app.refresh();
        app.begin_edit("礼拜二").unwrap();
        assert_eq!(app.lexicon.edit_automatic, "礼八二");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn cancel_discards_draft_and_reopen_reloads_from_db() {
        let (mut app, path) = temp_app("draft-cancel");
        app.add_term("礼拜二").unwrap();
        app.lexicon.learning_enabled = true;
        app.begin_edit("礼拜二").unwrap();
        app.lexicon.edit_automatic = "礼八二".to_string();
        app.cancel_edit();
        assert_eq!(app.lexicon.editing, None);
        assert!(app.lexicon.edit_automatic.is_empty());
        app.begin_edit("礼拜二").unwrap();
        assert!(app.lexicon.edit_automatic.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn edit_draft_typed_in_one_frame_survives_the_next_redraw() {
        // The edit card's textareas reference the state strings in place, so
        // characters typed in one frame are still there in the next redraw
        // (the old frame-local clone only wrote back on save/cancel). This
        // renders two frames and pins the draft + live-issue contract.
        let (mut app, path) = temp_app("draft-frames");
        app.add_term("礼拜二").unwrap();
        app.begin_edit("礼拜二").unwrap();
        let holder = std::rc::Rc::new(std::cell::RefCell::new(app));
        for frame in 0..2 {
            let holder = std::rc::Rc::clone(&holder);
            cpui::doctest::show(move |ui| {
                let mut app = holder.borrow_mut();
                if frame == 0 && app.lexicon.edit_automatic.is_empty() {
                    // cpui edits the referenced String in place during the
                    // frame; emulate one burst of typed characters landing in
                    // state exactly once.
                    app.lexicon.edit_automatic.push_str("礼八");
                }
                app.ui(ui);
            });
        }
        let draft = holder.borrow().lexicon.edit_automatic.clone();
        assert_eq!(draft, "礼八");
        assert!(holder.borrow().edit_card_issues().is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn add_list_filter_remove_roundtrip() {
        let (mut app, path) = temp_app("crud");
        app.lexicon.learning_enabled = true;
        app.add_term("心底").unwrap();
        app.add_term("地底").unwrap();
        app.refresh();
        assert_eq!(app.lexicon.entries.len(), 2);

        // Query filter on term.
        app.lexicon.query = "地底".to_string();
        app.refresh();
        assert_eq!(app.lexicon.entries.len(), 1);
        assert_eq!(app.lexicon.entries[0].term, "地底");

        // Query filter on alias: give 心底 an alias, then search it.
        app.lexicon.query = String::new();
        app.refresh();
        app.begin_edit("心底").unwrap();
        // Single-char variants belong to candidates (Python rule).
        app.lexicon.edit_candidates = "里".to_string();
        app.save_edit().unwrap();
        assert!(app.lexicon.status.contains("已保存"));
        app.lexicon.query = "里".to_string();
        app.refresh();
        assert_eq!(app.lexicon.entries.len(), 1);
        assert_eq!(app.lexicon.entries[0].term, "心底");

        // Remove (clear the search filter first).
        app.lexicon.query = String::new();
        app.remove_term("心底").unwrap();
        app.refresh();
        assert_eq!(app.lexicon.entries.len(), 1);
        assert_eq!(app.lexicon.entries[0].term, "地底");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn invalid_term_reports_status() {
        let (mut app, path) = temp_app("invalid");
        app.add_term("  ").unwrap();
        assert_eq!(app.lexicon.status, "词条不能为空。");
        app.add_term(&"a".repeat(65)).unwrap();
        assert_eq!(app.lexicon.status, "正确写法不能为空，最多 64 字。");
        assert!(app.lexicon.entries.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn edit_conflict_surfaces_status() {
        let (mut app, path) = temp_app("conflict");
        app.lexicon.learning_enabled = true;
        app.add_term("甲").unwrap();
        app.begin_edit("甲").unwrap();
        app.lexicon.edit_automatic = "变体甲".to_string();
        app.save_edit().unwrap();
        // 乙 also claims "变体甲" -> conflict on the second edit.
        app.add_term("乙").unwrap();
        app.begin_edit("乙").unwrap();
        app.lexicon.edit_automatic = "变体甲".to_string();
        app.save_edit().unwrap();
        assert!(app.lexicon.status.contains("已被占用"));
        let _ = std::fs::remove_file(&path);
    }

    fn temp_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(format!("ld-settings-{}-{}.json", name, std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn seed_rich(app: &mut SettingsApp) {
        app.db
            .confirm("错词", "正词", "app-a", "manual", "", "", "")
            .unwrap();
        app.db
            .add_hotword("热词条", "", "", "", "manual", "", "", "")
            .unwrap();
        app.db
            .record_context_evidence("正词", &["语境".to_string()], 1, "", Some(3))
            .unwrap();
        app.db
            .record_candidate_ignore("候选词", "", "review", Some(4))
            .unwrap();
        app.db.set_app_history_enabled("app-x", false).unwrap();
        app.refresh();
    }

    #[test]
    fn export_import_roundtrip_between_databases() {
        let (mut source, source_path) = temp_app("rt-source");
        seed_rich(&mut source);
        let bundle_path = temp_path("rt-bundle");
        source.export_to(&bundle_path).unwrap();
        assert!(source.transfer.export_status.contains("已导出"));

        let (mut target, target_path) = temp_app("rt-target");
        target.begin_import(&bundle_path).unwrap();
        let pending = target.transfer.pending.as_ref().unwrap();
        assert_eq!(pending.summary.corrections, 1);
        // confirm() upserts the replacement term as an entry (正词 + 热词条).
        assert_eq!(pending.summary.personal_entries, 2);
        assert_eq!(pending.summary.correction_events >= 1, true);
        assert_eq!(pending.summary.ignored_apps, 1);
        target.confirm_import().unwrap();
        assert!(target.transfer.import_status.contains("已导入（合并）"));

        // Corrections and entries survive the round trip.
        let corrections = target.db.load_corrections().unwrap();
        assert_eq!(corrections, vec![("错词".to_string(), "正词".to_string())]);
        let terms: Vec<String> = target
            .db
            .list_entries()
            .unwrap()
            .into_iter()
            .map(|entry| entry.term)
            .collect();
        // The portable Windows path preserves entries without replacement rules.
        assert!(terms.contains(&"正词".to_string()));
        assert!(terms.contains(&"热词条".to_string()));
        let scores = target.db.context_scores(None).unwrap();
        assert_eq!(scores["正词"].pos.get("语境"), Some(&1));
        assert_eq!(
            target.db.load_suppressed_counts().unwrap().get("候选词"),
            Some(&1)
        );
        let _ = std::fs::remove_file(&source_path);
        let _ = std::fs::remove_file(&target_path);
        let _ = std::fs::remove_file(&bundle_path);
    }

    #[test]
    fn import_merge_does_not_silently_overwrite() {
        let (mut existing, existing_path) = temp_app("merge-old");
        existing
            .db
            .confirm("错词", "旧正词", "", "manual", "", "", "")
            .unwrap();
        existing
            .db
            .add_hotword("旧词条", "", "", "", "manual", "", "", "")
            .unwrap();

        let (mut incoming, incoming_path) = temp_app("merge-new");
        incoming
            .db
            .confirm("错词", "新正词", "", "manual", "", "", "")
            .unwrap();
        incoming
            .db
            .confirm("他词", "别词", "", "manual", "", "", "")
            .unwrap();
        let bundle_path = temp_path("merge-bundle");
        incoming.export_to(&bundle_path).unwrap();

        // Default is merge: same key takes the bundle value, unrelated
        // existing entries survive, and nothing is replaced silently before
        // the user confirms.
        existing.begin_import(&bundle_path).unwrap();
        assert!(existing.transfer.pending.is_some());
        assert!(!existing.transfer.replace_existing);
        assert!(existing.transfer.import_status.contains("待确认"));
        let (old_corrections, old_entries) = existing.current_counts().unwrap();
        // confirm() upserts 旧正词 as an entry; plus 旧词条.
        assert_eq!((old_corrections, old_entries), (1, 2));
        existing.confirm_import().unwrap();

        let corrections = existing.db.load_corrections().unwrap();
        assert!(corrections.contains(&("错词".to_string(), "新正词".to_string())));
        assert!(corrections.contains(&("他词".to_string(), "别词".to_string())));
        let terms: Vec<String> = existing
            .db
            .list_entries()
            .unwrap()
            .into_iter()
            .map(|entry| entry.term)
            .collect();
        assert!(terms.contains(&"旧词条".to_string())); // untouched

        // Replace=true wipes first.
        let (mut replaced, replaced_path) = temp_app("merge-replace");
        replaced
            .db
            .confirm("旧错", "旧正", "", "manual", "", "", "")
            .unwrap();
        replaced.begin_import(&bundle_path).unwrap();
        replaced.transfer.replace_existing = true;
        replaced.confirm_import().unwrap();
        let corrections = replaced.db.load_corrections().unwrap();
        assert!(!corrections.iter().any(|(o, _)| o == "旧错"));
        assert!(corrections.contains(&("错词".to_string(), "新正词".to_string())));
        assert!(replaced.transfer.import_status.contains("已导入（替换）"));
        let _ = std::fs::remove_file(&existing_path);
        let _ = std::fs::remove_file(&incoming_path);
        let _ = std::fs::remove_file(&replaced_path);
        let _ = std::fs::remove_file(&bundle_path);
    }

    #[test]
    fn import_errors_surface_status() {
        let (mut app, app_path) = temp_app("import-errors");
        // Missing file.
        let missing = temp_path("missing-file");
        let err = app.begin_import(&missing).unwrap_err();
        assert!(err.to_string().contains("导入文件读取失败"));
        // Invalid JSON.
        let bad_path = temp_path("bad-json");
        std::fs::write(&bad_path, "{not json").unwrap();
        let err = app.begin_import(&bad_path).unwrap_err();
        assert!(err.to_string().contains("不是有效 JSON"));
        // Valid JSON but not an object.
        let array_path = temp_path("array-json");
        std::fs::write(&array_path, "[1, 2, 3]").unwrap();
        app.begin_import(&array_path).unwrap();
        assert_eq!(app.transfer.import_status, "Bundle must be a JSON object");
        assert!(app.transfer.pending.is_none());
        // Cancel clears the staged bundle.
        let good_path = temp_path("good-json");
        std::fs::write(
            &good_path,
            r#"{"schema_version":3,"corrections":{"a":"b"},"personal_entries":[]}"#,
        )
        .unwrap();
        app.begin_import(&good_path).unwrap();
        assert!(app.transfer.pending.is_some());
        app.cancel_import();
        assert!(app.transfer.pending.is_none());
        assert_eq!(app.transfer.import_status, "已取消导入。");
        let _ = std::fs::remove_file(&app_path);
        let _ = std::fs::remove_file(&bad_path);
        let _ = std::fs::remove_file(&array_path);
        let _ = std::fs::remove_file(&good_path);
    }

    #[test]
    fn transfer_page_renders_two_frames_offscreen() {
        let (mut app, path) = temp_app("transfer-frames");
        app.page = Page::Transfer;
        cpui::doctest::run(app);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn ui_renders_two_frames_offscreen() {
        // Headless smoke: declares two frames without panicking (skipped
        // silently when no font is available, matching cpui::doctest::run).
        let (app, path) = temp_app("frames");
        cpui::doctest::run(app);
        let _ = std::fs::remove_file(&path);
    }

    fn temp_mig_dir(name: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "ld-settings-mig-{}-{}-{}",
            name,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn first_open_detects_old_config_and_migration_shows_entries() {
        let dir = temp_mig_dir("detect");
        let settings = dir.join("settings.toml");
        std::fs::write(
            &settings,
            "hotkey = \"MOUSE5\"\nhotwords = [\"马龙\"]\n\n[corrections]\n\"秦海洋\" = \"覃海洋\"\n",
        )
        .unwrap();
        let db_path = ld_core::lexicon_path(&settings);
        let mut app = SettingsApp::open_with_settings(&db_path, &settings);

        // first open surfaces the old config
        assert!(app.lexicon.status.contains("检测到旧配置"));
        assert!(app.lexicon.status.contains("纠正 1 条"));
        assert!(app.lexicon.status.contains("热词 1 个"));
        assert!(app.lexicon.entries.is_empty());

        // migrate from the transfer page state
        app.page = Page::Transfer;
        app.migrate_old_config();
        assert_eq!(
            app.transfer.migration_status,
            "已统一 2 条配置词条到个人词库（清除配置项 2 条）。"
        );
        let terms: Vec<String> = app.lexicon.entries.iter().map(|e| e.term.clone()).collect();
        assert!(terms.contains(&"覃海洋".to_string()));
        assert!(terms.contains(&"马龙".to_string()));

        // config cleared, unknown content preserved
        let text = std::fs::read_to_string(&settings).unwrap();
        assert!(text.contains("hotkey = \"MOUSE5\""));
        assert!(text.contains("hotwords = []"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn open_without_old_config_reports_nothing() {
        let dir = temp_mig_dir("noconfig");
        let settings = dir.join("settings.toml");
        let db_path = ld_core::lexicon_path(&settings);
        let app = SettingsApp::open_with_settings(&db_path, &settings);
        assert!(app.lexicon.status.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn invalid_old_config_surfaces_parse_error_on_both_paths() {
        let dir = temp_mig_dir("invalid");
        let settings = dir.join("settings.toml");
        std::fs::write(&settings, "hotkey = [unclosed\n").unwrap();
        let db_path = ld_core::lexicon_path(&settings);
        let mut app = SettingsApp::open_with_settings(&db_path, &settings);
        assert!(app.lexicon.status.contains("旧配置解析失败"));

        app.migrate_old_config();
        assert!(app.transfer.migration_status.contains("迁移失败"));
        // no half-migrated data
        assert!(app.lexicon.entries.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn polish_is_opt_in_persists_and_never_toggles_the_ws_server() {
        for server in [false, true] {
            let (mut app, dir) =
                preview_app("polish", Some(&format!("server_enabled = {server}\n")));
            assert!(!app.general.polish_enabled);
            for enabled in [true, false] {
                app.set_polish(enabled);
                assert!(app.general.polish_status.is_empty());
                app.general.polish_enabled = !enabled;
                app.refresh_general();
                assert_eq!(app.general.polish_enabled, enabled);
                assert_eq!(
                    ld_core::settings_write::read_boolean_setting(
                        app.settings_path.as_deref().unwrap(),
                        "server_enabled",
                        !server
                    )
                    .unwrap(),
                    server
                );
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn learning_enabled_loads_from_settings_and_toggles_persist() {
        let dir = temp_mig_dir("learning");
        let settings = dir.join("settings.toml");
        std::fs::write(
            &settings,
            "# keep me\nhotkey = \"MOUSE5\"\nlearning_enabled = false\n",
        )
        .unwrap();
        let db_path = ld_core::lexicon_path(&settings);
        let app = SettingsApp::open_with_settings(&db_path, &settings);
        assert!(!app.lexicon.learning_enabled);

        // toggling persists through the Python-compatible write path
        let mut app = app;
        app.set_learning_enabled(true);
        assert!(app.lexicon.learning_status.contains("已保存"));
        let text = std::fs::read_to_string(&settings).unwrap();
        assert!(text.contains("learning_enabled = true"));
        assert!(text.contains("# keep me")); // unknown content preserved

        // a fresh open reads the persisted value
        let app2 = SettingsApp::open_with_settings(&db_path, &settings);
        assert!(app2.lexicon.learning_enabled);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn failed_learning_writes_keep_the_last_confirmed_value() {
        let dir = temp_mig_dir("learning-failure");
        let path = dir.join("settings.toml");
        let mut app = SettingsApp::open_with_settings(ld_core::lexicon_path(&path), &path);
        app.set_learning_enabled(true);
        assert!(app.lexicon.learning_enabled);
        std::fs::write(&path, "learning_enabled = [").unwrap();
        app.set_learning_enabled(false);
        assert!(app.lexicon.learning_enabled);
        assert!(app.lexicon.learning_status.contains("保存失败"));
        app.settings_path = None;
        app.set_learning_enabled(false);
        assert!(app.lexicon.learning_enabled);
        assert!(app.lexicon.learning_status.contains("未保存"));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "learning_enabled = ["
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn refresh_reads_json_switches_and_binding_without_overwriting_a_draft() {
        let dir = temp_mig_dir("refresh-json");
        let path = dir.join("settings.json");
        std::fs::write(
            &path,
            r#"{"hotkey":"F7","word_shortcuts":true,"speech_repair":true}"#,
        )
        .unwrap();
        let mut app = SettingsApp::open_with_settings(ld_core::lexicon_path(&path), &path);
        assert_eq!(app.general.binding_input, "F7");
        assert!(app.voice.settings.word_shortcuts && app.general.speech_repair);
        app.general.binding_input = "F4".into();
        std::fs::write(
            &path,
            r#"{"hotkey":"F9","live_output":false,"context_hotwords":true}"#,
        )
        .unwrap();
        app.refresh_general();
        assert_eq!(app.general.binding_input, "F4");
        assert_eq!(app.general.current, "F9");
        assert!(app.lexicon.context_hotwords);
        assert!(
            !app.voice.settings.word_shortcuts
                && !app.general.speech_repair
                && !app.general.live_output
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn learning_enabled_defaults_to_false_without_settings() {
        let dir = temp_mig_dir("learning-default");
        let settings = dir.join("settings.toml");
        let db_path = ld_core::lexicon_path(&settings);
        let app = SettingsApp::open_with_settings(&db_path, &settings);
        assert!(!app.lexicon.learning_enabled);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn migration_page_renders_two_frames_offscreen() {
        let dir = temp_mig_dir("render");
        let settings = dir.join("settings.toml");
        std::fs::write(
            &settings,
            "hotkey = \"MOUSE5\"\nhotwords = [\"马龙\"]\n\n[corrections]\n\"秦海洋\" = \"覃海洋\"\n",
        )
        .unwrap();
        let db_path = ld_core::lexicon_path(&settings);
        let mut app = SettingsApp::open_with_settings(&db_path, &settings);
        app.page = Page::Transfer;
        cpui::doctest::run(app);
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---- 试句预览 (sentence preview) ----

    fn preview_app(name: &str, settings_contents: Option<&str>) -> (SettingsApp, PathBuf) {
        let dir = temp_mig_dir(name);
        let settings = dir.join("settings.toml");
        if let Some(contents) = settings_contents {
            std::fs::write(&settings, contents).expect("write settings");
        }
        let db_path = ld_core::lexicon_path(&settings);
        (SettingsApp::open_with_settings(&db_path, &settings), dir)
    }

    #[test]
    fn preview_applies_real_settings_read_only() {
        let (mut app, dir) = preview_app(
            "preview-real",
            Some(
                "learning_enabled = true\nhotwords = [\"云梯\"]\n\n[corrections]\n\"瑞迪斯\" = \"Redis\"\n",
            ),
        );
        app.preview.input = "用瑞迪斯测试".to_string();
        let before = app.db.list_entries().unwrap().len();
        app.run_preview();
        // Measured from CPython `_preview`: final punctuation + `a → b` match.
        assert_eq!(app.preview.output, "用Redis测试。");
        assert_eq!(app.preview.matches, vec!["瑞迪斯 → Redis".to_string()]);
        assert_eq!(app.preview.status, "命中  瑞迪斯 → Redis");
        // Read-only: the lexicon is untouched by the preview.
        assert_eq!(app.db.list_entries().unwrap().len(), before);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preview_uses_live_lexicon_corrections() {
        let (mut app, dir) = preview_app("preview-live-db", Some("learning_enabled = true\n"));
        // An F9-style confirmation writes a learned correction into the DB.
        app.db
            .confirm("采访秦海洋比赛", "采访覃海洋比赛", "", "manual", "", "", "")
            .unwrap();
        app.preview.input = "采访秦海洋比赛".to_string();
        app.run_preview();
        assert_eq!(app.preview.output, "采访覃海洋比赛。");
        assert!(
            app.preview
                .matches
                .iter()
                .any(|m| m == "采访秦海洋比赛 → 采访覃海洋比赛"),
            "matches: {:?}",
            app.preview.matches
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preview_no_match_reports_no_hit() {
        let (mut app, dir) = preview_app("preview-nomatch", Some("learning_enabled = true\n"));
        app.preview.input = "云梯测试".to_string();
        app.run_preview();
        assert_eq!(app.preview.output, "云梯测试。");
        assert!(app.preview.matches.is_empty());
        assert_eq!(app.preview.status, "本句未命中词库规则");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preview_without_settings_file_uses_runtime_defaults() {
        let (mut app, dir) = preview_app("preview-missing", None);
        app.preview.input = "用瑞迪斯测试".to_string();
        app.run_preview();
        // The runtime's own default (no file): no corrections, final period.
        assert_eq!(app.preview.output, "用瑞迪斯测试。");
        assert_eq!(app.preview.status, "本句未命中词库规则");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preview_over_1000_chars_reports_python_message() {
        let (mut app, dir) = preview_app("preview-toolong", None);
        app.preview.input = "字".repeat(1001);
        app.run_preview();
        assert_eq!(app.preview.status, "试句最多 1000 字。");
        assert!(app.preview.output.is_empty());
        assert!(app.preview.matches.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preview_empty_input_asks_for_text() {
        let (mut app, dir) = preview_app("preview-empty", None);
        app.preview.input = "   ".to_string();
        app.run_preview();
        assert_eq!(app.preview.status, "请输入试句文本。");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preview_without_settings_path_reports() {
        let (mut app, _dir) = preview_app("preview-no-path", None);
        app.settings_path = None;
        app.preview.input = "测试".to_string();
        app.run_preview();
        assert_eq!(app.preview.status, "没有设置文件路径，无法预览。");
    }

    #[test]
    fn preview_card_renders_offscreen_with_result() {
        let (mut app, dir) = preview_app(
            "preview-render",
            Some("learning_enabled = true\n\n[corrections]\n\"瑞迪斯\" = \"Redis\"\n"),
        );
        app.page = Page::Lexicon;
        app.preview.input = "用瑞迪斯测试".to_string();
        app.run_preview();
        // Render two frames offscreen: the card shows the output + 命中 label.
        cpui::doctest::run(app);
        std::fs::remove_dir_all(&dir).ok();
    }

    // ---- 缩写分支 (abbreviation branch) ----

    #[test]
    fn abbreviation_edit_saves_spaced_variant() {
        let dir = temp_mig_dir("abbr-edit");
        let settings = dir.join("settings.toml");
        std::fs::write(&settings, "learning_enabled = true\n").unwrap();
        let db_path = ld_core::lexicon_path(&settings);
        let mut app = SettingsApp::open_with_settings(&db_path, &settings);
        app.add_term("MA").unwrap();
        app.begin_edit("MA").unwrap();
        app.lexicon.edit_abbreviation = true;
        app.save_edit().unwrap();
        let corrections = app.db.load_corrections().unwrap();
        assert!(
            corrections.contains(&("M A".to_string(), "MA".to_string())),
            "corrections: {corrections:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn abbreviation_editor_exposes_letters_and_saves_a_new_abbreviation() {
        let (mut app, path) = temp_app("abbr-letters");
        app.add_term("原词条").unwrap();
        app.begin_edit("原词条").unwrap();
        app.lexicon.edit_abbreviation = true;
        assert!(!app.edit_card_issues().is_empty());
        app.lexicon.abbreviation_letters = "ABC".into();
        assert!(app.edit_card_issues().is_empty());
        let mut screen = cpui::Offscreen::new(850.0, 500.0, 1.0).unwrap();
        let mut context = cpui::Context::new(cpui::Theme::light());
        context.frame(&mut screen, &mut app);
        context.frame(&mut screen, &mut app);
        assert!(context
            .accessibility()
            .nodes
            .iter()
            .any(|(_, node)| { node.value() == Some("ABC") }));
        app.save_edit().unwrap();
        assert!(app
            .db
            .load_corrections()
            .unwrap()
            .contains(&("A B C".into(), "ABC".into())));
        assert!(app
            .lexicon
            .entries
            .iter()
            .any(|entry| entry.term == "原词条"));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn disabled_learning_uses_explicit_aliases_only_and_locates_the_group() {
        let (mut app, dir) = preview_app("manual-group", Some("learning_enabled = false\n"));
        app.add_term("Welink").unwrap();
        app.begin_edit("Welink").unwrap();
        app.lexicon.edit_automatic = "V link\nWe link".into();
        app.lexicon.edit_candidates = "为灵".into();
        app.save_edit().unwrap();
        // The last upsert changes the source of the group. Its new alias
        // must not hide explicit ones or reactivate learning for the group.
        app.db
            .confirm("微连接", "Welink", "", "windows-edit-watch", "", "", "")
            .unwrap();
        app.db
            .add_hotword("仅学习", "只学习", "", "", "edit-watch", "", "", "")
            .unwrap();
        let profile =
            ld_core::settings_read::load_runtime_profile(app.settings_path.as_ref().unwrap())
                .unwrap();
        assert!(!profile.learning_enabled());
        assert_eq!(profile.format("V link", true, None), "Welink");
        assert_eq!(profile.format("微连接", true, None), "微连接。");
        assert!(!profile.personal_terms().iter().any(|term| term == "仅学习"));
        assert!(profile.personal_terms().iter().any(|term| term == "Welink"));
        app.lexicon.query = "unrelated".into();
        app.add_term("Welink").unwrap();
        assert_eq!(app.lexicon.editing.as_deref(), Some("Welink"));
        assert!(app.lexicon.edit_automatic.contains("V link"));
        app.lexicon.edit_automatic.push_str("\n为 link");
        app.save_edit().unwrap();
        assert!(app.lexicon.status.contains("合并") && app.lexicon.status.contains("Welink"));
        assert_eq!(app.lexicon.entries[0].term, "Welink");
        assert!(app.lexicon.entries[0]
            .aliases
            .contains(&"为 link".to_string()));
        app.preview.input = "为 link".into();
        app.run_preview();
        assert_eq!(app.preview.output, "Welink");
        app.preview.input = "微连接".into();
        app.run_preview();
        assert_eq!(app.preview.output, "微连接。");
        app.begin_edit("Welink").unwrap();
        app.lexicon.edit_automatic = "We link\n为 link\n微连接".into();
        app.lexicon.edit_candidates.push_str("\nV link");
        app.save_edit().unwrap();
        app.preview.input = "V link".into();
        app.run_preview();
        assert_ne!(app.preview.output, "Welink");
        app.preview.input = "微连接".into();
        app.set_learning_enabled(true);
        app.run_preview();
        assert_eq!(app.preview.output, "Welink");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn manual_edit_saves_even_with_learning_disabled() {
        let dir = temp_mig_dir("abbr-gate");
        let settings = dir.join("settings.toml");
        std::fs::write(&settings, "learning_enabled = false\n").unwrap();
        let db_path = ld_core::lexicon_path(&settings);
        let mut app = SettingsApp::open_with_settings(&db_path, &settings);
        app.add_term("MA").unwrap();
        app.begin_edit("MA").unwrap();
        app.lexicon.edit_abbreviation = true;
        app.save_edit().unwrap();
        assert!(app.lexicon.status.contains("已保存"));
        assert!(!app.lexicon.learning_enabled);
        assert!(app
            .db
            .load_corrections()
            .unwrap()
            .contains(&("M A".into(), "MA".into())));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn voice_pages_expose_controls_and_open_the_saved_template_editor() {
        let dir = temp_mig_dir("voice-pages");
        let settings_path = dir.join("settings.toml");
        ld_core::voice_settings::save_voice_template(
            &settings_path,
            None,
            "今日计划",
            "第一行\n第二行",
        )
        .unwrap();
        ld_core::voice_settings::save_dictation_mode(
            &settings_path,
            ld_core::voice_settings::DictationMode::Toggle,
        )
        .unwrap();
        ld_core::voice_settings::save_toggle_silence(&settings_path, true, 2500).unwrap();
        let mut app = SettingsApp::open_with_settings(dir.join("lexicon.sqlite3"), &settings_path);
        let mut screen = cpui::Offscreen::new(900.0, 960.0, 1.0).unwrap();
        let mut context = cpui::Context::new(cpui::Theme::light());
        let click = |label: &str,
                     context: &mut cpui::Context,
                     screen: &mut cpui::Offscreen,
                     app: &mut SettingsApp| {
            let bounds = context
                .accessibility()
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .and_then(|(_, node)| node.bounds())
                .unwrap_or_else(|| panic!("missing control {label}"));
            context.input.pointer = Some((
                ((bounds.x0 + bounds.x1) * 0.5) as f32,
                ((bounds.y0 + bounds.y1) * 0.5) as f32,
            ));
            context.input.pressed = true;
            context.input.down = true;
            context.frame(screen, app);
            context.input.down = false;
            context.input.released = true;
            context.frame(screen, app);
            context.frame(screen, app);
        };

        context.frame(&mut screen, &mut app);
        context.frame(&mut screen, &mut app);
        assert_eq!(app.page, Page::Overview);
        click("个人词库", &mut context, &mut screen, &mut app);
        click("学习与快捷键", &mut context, &mut screen, &mut app);
        for (label, key) in [
            ("选中短词后用 Ctrl+Alt+F7 加入个人词库", "word_shortcuts"),
            (
                "按光标附近内容和当前应用的近期听写优先选词",
                "context_hotwords",
            ),
        ] {
            click(label, &mut context, &mut screen, &mut app);
            assert!(
                ld_core::settings_write::read_boolean_setting(&settings_path, key, false).unwrap()
            );
        }
        assert!(!ld_core::read_learning_enabled(&settings_path).unwrap());
        click("展开试句预览", &mut context, &mut screen, &mut app);
        assert!(app.preview.expanded);
        assert!(context
            .accessibility()
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("查看结果")));
        click("收起试句预览", &mut context, &mut screen, &mut app);
        assert!(!app.preview.expanded);
        click("通用", &mut context, &mut screen, &mut app);
        assert_eq!(app.page, Page::General);
        assert!(!app.general.pause_precompute);
        click(
            "停顿时提前整理（实验）",
            &mut context,
            &mut screen,
            &mut app,
        );
        app.refresh_general();
        assert!(app.general.pause_precompute);
        assert!(!app.general.speech_repair);
        click(
            "本地口误和改口整理（实验）",
            &mut context,
            &mut screen,
            &mut app,
        );
        app.refresh_general();
        assert!(app.general.speech_repair);
        click(
            "停顿时提前整理（实验）",
            &mut context,
            &mut screen,
            &mut app,
        );
        app.refresh_general();
        assert!(app.general.speech_repair && !app.general.pause_precompute);
        assert!(!app.general.polish_enabled);
        click("听写键", &mut context, &mut screen, &mut app);
        assert_eq!(app.page, Page::DictationKeys);
        let keys_tree = context.accessibility();
        let duration_field = keys_tree
            .nodes
            .iter()
            .find(|(_, node)| node.value() == Some("2.5"))
            .and_then(|(_, node)| node.bounds())
            .expect("editable silence duration");
        assert!(duration_field.x1 - duration_field.x0 >= 175.0);

        for label in [
            "按键识别",
            "保存听写键",
            "按住说话，松开定稿",
            "按一次开始，再按一次定稿",
            "静音后自动结束",
            "使用 CPU 人声检测（Silero）",
            "长篇听写（按自然停顿分段，手动结束）",
            "保存时长",
            "录音时在鼠标旁显示动态图标",
            "保存不透明度",
            "不转换",
            "数字和百分比",
            "数字、百分比和算式",
            "合并分隔的大写字母（X Y Z → XYZ）",
        ] {
            assert!(
                keys_tree
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(label)),
                "missing {label}"
            );
        }
        for (label, key, expected) in [
            ("不转换", "off", "百分之七点五，一百加二十。"),
            ("数字和百分比", "arabic", "7.5%，100加20"),
            ("数字、百分比和算式", "math", "7.5%，100+20"),
        ] {
            click(label, &mut context, &mut screen, &mut app);
            assert_eq!(
                ld_core::read_runtime_settings(&settings_path)
                    .unwrap()
                    .0
                    .number_style,
                key
            );
            app.preview.input = "百分之七点五，一百加二十".to_string();
            app.run_preview();
            assert_eq!(app.preview.output, expected);
        }
        click(
            "使用 CPU 人声检测（Silero）",
            &mut context,
            &mut screen,
            &mut app,
        );
        assert!(
            ld_core::voice_settings::read_voice_settings(&settings_path)
                .unwrap()
                .speech_stop
        );
        // Enabling the detector must not silently change a custom duration.
        let saved = || ld_core::voice_settings::read_voice_settings(&settings_path).unwrap();
        assert_eq!(saved().toggle_silence_ms, 2500);
        click("用推荐的 3 秒", &mut context, &mut screen, &mut app);
        let after = saved();
        assert!(after.speech_stop && after.toggle_silence_auto_stop);
        assert_eq!(after.toggle_silence_ms, 3000);
        assert!(context
            .accessibility()
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some("3")));
        click(
            "长篇听写（按自然停顿分段，手动结束）",
            &mut context,
            &mut screen,
            &mut app,
        );
        assert!(
            ld_core::voice_settings::read_voice_settings(&settings_path)
                .unwrap()
                .long_dictation
        );
        click("语音模板", &mut context, &mut screen, &mut app);
        assert_eq!(app.page, Page::VoiceTemplates);
        let template_tree = context.accessibility();
        for label in ["按键识别", "关闭快捷键", "新建模板", "编辑", "删除"] {
            assert!(
                template_tree
                    .nodes
                    .iter()
                    .any(|(_, node)| node.label() == Some(label)),
                "missing {label}"
            );
        }
        click("编辑", &mut context, &mut screen, &mut app);
        let editor_tree = context.accessibility();
        assert!(editor_tree
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some("保存语音模板")));
        let editor_bounds = editor_tree
            .nodes
            .iter()
            .find(|(_, node)| node.value() == Some("第一行\n第二行"))
            .and_then(|(_, node)| node.bounds())
            .expect("multiline template body");
        assert!(editor_bounds.x1 - editor_bounds.x0 > 600.0);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn general_page_saves_function_key_binding_and_validates() {
        let dir = std::env::temp_dir().join(format!(
            "ld-general-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let settings = dir.join("settings.toml");
        std::fs::write(&settings, "# dictation key comment\n").unwrap();
        let mut app = SettingsApp::open_with_settings(dir.join("lexicon.sqlite3"), &settings);
        // Absent key: the runtime default is displayed, not fabricated.
        assert_eq!(app.general.current, "MOUSE5");
        assert_eq!(app.general.binding_input, "MOUSE5");
        // Aliased input saves in canonical form; the comment survives.
        app.general.binding_input = "f9".to_string();
        app.save_hotkey();
        assert!(app.general.status.contains("听写键已保存：F9"));
        assert_eq!(app.general.current, "F9");
        let text = std::fs::read_to_string(&settings).unwrap();
        assert!(text.contains("hotkey = \"F9\""));
        assert!(text.contains("# dictation key comment"));
        // Invalid input: shared validation message, file untouched.
        app.general.binding_input = "F13".to_string();
        app.save_hotkey();
        assert!(app
            .general
            .status
            .contains("支持鼠标侧键 MOUSE4/MOUSE5、F1–F12 和 right ctrl。"));
        assert_eq!(app.general.current, "F9");
        assert!(std::fs::read_to_string(&settings)
            .unwrap()
            .contains("hotkey = \"F9\""));
        // An invalid stored value surfaces verbatim on refresh.
        std::fs::write(&settings, "hotkey = \"F13\"\n").unwrap();
        app.refresh_general();
        assert!(app.general.status.contains("听写键读取失败"));
        // The general page renders offscreen without panicking.
        app.page = Page::General;
        cpui::doctest::run(app);
        std::fs::remove_dir_all(&dir).ok();
    }
}
