//! Keep repaint and search independent of SQLite. Check both the main file
//! and its WAL so changes from the resident are picked up while settings is open.
use super::*;
use std::time::{Duration, Instant, SystemTime};

type FileStamp = Option<(u64, SystemTime)>;
type Stamp = (FileStamp, FileStamp);

fn stamp(path: &Path) -> std::io::Result<Stamp> {
    fn info(path: &Path) -> std::io::Result<FileStamp> {
        match path.metadata() {
            Ok(m) if m.is_file() => Ok(Some((m.len(), m.modified()?))),
            Ok(_) => Err(std::io::Error::other("词库路径不是文件")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    Ok((info(path)?, info(Path::new(&wal))?))
}

#[derive(Default)]
pub(super) struct ViewCache {
    // While filtering, keep the unfiltered rows here. Otherwise the only
    // copy is in lexicon.entries.
    all: Option<Vec<EntryRow>>,
    loaded: Option<Stamp>,
    next_check: Option<Instant>,
    pub(super) error: Option<String>,
    counts: Option<(Stamp, (usize, usize))>,
    #[cfg(test)]
    reads: usize,
}

impl SettingsApp {
    pub fn refresh(&mut self) {
        self.view.counts = None;
        self.view.next_check = Some(Instant::now() + Duration::from_secs(1));
        #[cfg(test)]
        {
            self.view.reads += 1;
        }
        let loaded = stamp(self.db.path())
            .map_err(|e| e.to_string())
            .and_then(|before| {
                self.db
                    .list_entries()
                    .map(|rows| (before, rows))
                    .map_err(|e| e.to_string())
            });
        match loaded {
            Ok((before, rows)) => {
                if self.view.loaded != Some(before) {
                    self.lexicon.pending_removal = None;
                }
                self.view.loaded = Some(before);
                self.view.error = None;
                self.view.all = None;
                self.lexicon.entries = rows;
                self.filter_rows();
            }
            Err(message) => {
                self.view.error = Some(format!("词库读取失败，未更新列表。{message}"));
            }
        }
    }

    pub(super) fn check_vocabulary(&mut self, ui: &mut Ui<'_>) {
        let now = Instant::now();
        if self.view.next_check.is_none_or(|due| due <= now) {
            let current = stamp(self.db.path());
            if self.view.error.is_some() || current.is_err() || current.ok() != self.view.loaded {
                self.refresh();
            }
            self.view.next_check = Some(now + Duration::from_secs(1));
        }
        if let Some(due) = self.view.next_check {
            ui.request_repaint_after(due.saturating_duration_since(now));
        }
    }

    pub(super) fn filter_rows(&mut self) {
        let q = self.lexicon.query.trim().to_lowercase();
        if q.is_empty() {
            if let Some(rows) = self.view.all.take() {
                self.lexicon.entries = rows;
            }
        } else {
            let all = self
                .view
                .all
                .get_or_insert_with(|| std::mem::take(&mut self.lexicon.entries));
            self.lexicon.entries = all
                .iter()
                .filter(|e| {
                    e.term.to_lowercase().contains(&q)
                        || e.aliases.iter().any(|a| a.to_lowercase().contains(&q))
                })
                .cloned()
                .collect();
        }
        if let Some(term) = &self.lexicon.saved_group {
            if let Some(index) = self.lexicon.entries.iter().position(|e| &e.term == term) {
                self.lexicon.entries[..=index].rotate_right(1);
            }
        }
        self.clamp_lexicon_page();
    }

    pub(super) fn all_entries(&self) -> &[EntryRow] {
        self.view.all.as_deref().unwrap_or(&self.lexicon.entries)
    }

    pub(super) fn import_counts(&mut self) -> Result<(usize, usize), StoreError> {
        let key = stamp(self.db.path()).map_err(|e| StoreError(e.to_string()))?;
        if let Some((old, cached)) = self.view.counts {
            if key == old {
                return Ok(cached);
            }
        }
        let counts = self.current_counts()?;
        self.view.counts = Some((key, counts));
        Ok(counts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_frames_filtering_external_changes_and_read_failure() {
        let root = std::env::temp_dir().join(format!(
            "ld-cache-{}",
            ld_core::utterance_store::next_uuid_hex()
        ));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("db.sqlite3");
        let mut app = SettingsApp::open(&path);
        app.page = Page::Lexicon;
        app.add_term("Alpha").unwrap();
        app.add_term("Bravo").unwrap();
        let mut ctx = cpui::Context::new(cpui::Theme::light());
        let mut screen = cpui::Offscreen::new(800.0, 600.0, 1.).unwrap();
        let n = app.view.reads;
        for _ in 0..5 {
            ctx.frame(&mut screen, &mut app);
        }
        app.lexicon.query = "ALp".into();
        app.filter_rows();
        assert_eq!(app.lexicon.entries.len(), 1);
        app.lexicon.query.clear();
        app.filter_rows();
        assert_eq!(app.lexicon.entries.len(), 2);
        assert_eq!(app.view.reads, n);
        assert_eq!(app.import_counts().unwrap(), (0, 2));
        LexiconDb::new(&path)
            .add_hotword("Charlie", "", "", "", "settings", "", "", "")
            .unwrap();
        app.view.next_check = None;
        ctx.frame(&mut screen, &mut app);
        assert_eq!(app.lexicon.entries.len(), 3);
        assert_eq!(app.import_counts().unwrap(), (0, 3));
        let backup = root.join("backup.sqlite3");
        std::fs::rename(&path, &backup).unwrap();
        std::fs::write(&path, b"not a database").unwrap();
        app.refresh();
        assert!(app.view.error.is_some());
        assert_eq!(app.lexicon.entries.len(), 3);
        assert!(app.import_counts().is_err());
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&backup, &path).unwrap();
        app.view.next_check = None;
        ctx.frame(&mut screen, &mut app);
        assert!(app.view.error.is_none());
        assert_eq!(app.lexicon.entries.len(), 3);
        std::fs::remove_dir_all(root).unwrap();
    }
}
