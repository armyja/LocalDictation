//! Debug-only automatic file logging for the LocalDictation Windows binaries.
//!
//! The gates redirect stdout/stderr to a file, but that depends on the launch
//! BAT; a Debug build must also write its own log so a Tester can read one
//! file afterwards. Recommended location:
//! `%LOCALAPPDATA%\LocalDictation\logs\ld-windows-debug.log` (and a separate
//! `ld-settings-debug.log` for the settings window).
//!
//! Boundaries (what the log may and may not contain):
//! * allowed: settings path, dictation binding, hook install result, reload
//!   transitions, hook send/recv results, machine actions, ready transitions,
//!   session start/end/cancel, model/capture startup failures, status text;
//! * forbidden: audio samples, full transcript text, credentials. Partial
//!   transcripts and audio stay in memory only.
//!
//! Each line is `"<timestamp> <LEVEL> <message>\n"`, flushed immediately. The
//! file is capped ([`DEFAULT_CAP_BYTES`]) and rotated to a single `.1`
//! sibling, so at most two files ever exist. Any write/create failure demotes
//! the logger to stderr instead of crashing the process. Release builds get
//! [`DebugLog::disabled`]: file logging is a no-op, so shipped behaviour is
//! unchanged (only the pre-existing stdout/stderr lines remain).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Cap for the active log file before it rotates to a single `.1` sibling.
pub const DEFAULT_CAP_BYTES: u64 = 1024 * 1024;

/// Sub-directory of the LocalDictation data dir that holds log files.
pub const LOG_SUBDIR: &str = "logs";

/// Pure location logic, so Mac tests pin it without touching the environment.
pub fn logs_dir_from(
    ld_logs_dir: Option<&Path>,
    local_app_data: Option<&Path>,
    user_profile: Option<&Path>,
) -> Option<PathBuf> {
    let non_empty = |value: Option<&Path>| {
        value
            .filter(|path| !path.as_os_str().is_empty())
            .map(Path::to_path_buf)
    };
    if let Some(dir) = non_empty(ld_logs_dir) {
        return Some(dir);
    }
    if let Some(local) = non_empty(local_app_data) {
        return Some(local.join("LocalDictation").join(LOG_SUBDIR));
    }
    if let Some(home) = non_empty(user_profile) {
        return Some(home.join("LocalDictation").join(LOG_SUBDIR));
    }
    None
}

/// Environment-backed wrapper around [`logs_dir_from`].
fn as_path(value: Option<&std::ffi::OsStr>) -> Option<&Path> {
    value.map(Path::new)
}

pub fn logs_dir() -> Option<PathBuf> {
    logs_dir_from(
        as_path(std::env::var_os("LD_LOGS_DIR").as_deref()),
        as_path(std::env::var_os("LOCALAPPDATA").as_deref()),
        as_path(
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .as_deref(),
        ),
    )
}

/// One log line: timestamp, level, message. Newline included so callers never
/// format the terminator.
pub fn format_log_line(stamp: &str, level: &str, message: &str) -> String {
    format!("{stamp} {level} {message}\n")
}

/// Local wall-clock stamp with millisecond precision.
pub fn now_stamp() -> String {
    chrono::Local::now()
        .format("%Y-%m-%d %H:%M:%S%.3f")
        .to_string()
}

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    /// Release builds and environments without a usable directory: no output.
    Disabled,
    /// Debug build writing to `path`; `size` tracks the appended bytes.
    File { path: PathBuf, size: u64 },
    /// Debug build whose file open/write failed: lines go to stderr instead.
    Stderr,
}

/// Cloneable, thread-safe debug logger. Cheap to clone: one shared inner.
#[derive(Clone)]
pub struct DebugLog {
    inner: Arc<Mutex<Inner>>,
}

struct Inner {
    mode: Mode,
    cap: u64,
    file: Option<File>,
}

impl DebugLog {
    /// Logger that writes nothing: release builds and `ld-settings`-free tests.
    pub fn disabled() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                mode: Mode::Disabled,
                cap: DEFAULT_CAP_BYTES,
                file: None,
            })),
        }
    }

    /// Open `<logs_dir>/<name>` in append mode, creating the directory.
    /// Debug builds only; release returns [`DebugLog::disabled`].
    pub fn open(name: &str) -> Self {
        if !cfg!(debug_assertions) {
            return Self::disabled();
        }
        match logs_dir() {
            Some(dir) => Self::open_in(&dir, name, DEFAULT_CAP_BYTES),
            None => Self::stderr_log(),
        }
    }

    /// Test seam: open inside an explicit directory with an explicit cap.
    pub fn open_in(dir: &Path, name: &str, cap: u64) -> Self {
        if std::fs::create_dir_all(dir).is_err() {
            return Self::stderr_log();
        }
        let path = dir.join(name);
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => {
                let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                Self {
                    inner: Arc::new(Mutex::new(Inner {
                        mode: Mode::File {
                            path: path.clone(),
                            size,
                        },
                        cap,
                        file: Some(file),
                    })),
                }
            }
            Err(_) => Self::stderr_log(),
        }
    }

    fn stderr_log() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                mode: Mode::Stderr,
                cap: DEFAULT_CAP_BYTES,
                file: None,
            })),
        }
    }

    /// Whether this logger fell back to stderr (debug builds only).
    pub fn stderr_fallback(&self) -> bool {
        let Ok(inner) = self.inner.lock() else {
            return false;
        };
        matches!(inner.mode, Mode::Stderr)
    }

    /// Whether file logging is fully off (release builds).
    pub fn is_disabled(&self) -> bool {
        let Ok(inner) = self.inner.lock() else {
            return false;
        };
        matches!(inner.mode, Mode::Disabled)
    }

    /// Append one `<timestamp> <level> <message>` line, flushed immediately.
    /// Never panics: file problems demote the logger to stderr.
    pub fn log(&self, level: &str, message: &str) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let line = format_log_line(&now_stamp(), level, message);
        // Take the mode out so the arms can mutate `inner` freely; the arm
        // puts it back (or replaces it with `Mode::Stderr`) at the end.
        let previous = std::mem::replace(&mut inner.mode, Mode::Disabled);
        match previous {
            Mode::Disabled => {}
            Mode::Stderr => {
                inner.mode = Mode::Stderr;
                eprint!("{line}");
            }
            Mode::File { path, mut size } => {
                if line.len() as u64 > inner.cap {
                    inner.mode = Mode::File { path, size };
                    return;
                }
                if size.saturating_add(line.len() as u64) > inner.cap {
                    drop(inner.file.take());
                    let sibling = rotated_path(&path);
                    let _ = std::fs::remove_file(&sibling);
                    if std::fs::rename(&path, &sibling).is_err() {
                        inner.mode = Mode::Stderr;
                        eprint!("{line}");
                        return;
                    }
                    inner.file = OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(&path)
                        .ok();
                    size = 0;
                }
                match inner.file.as_mut() {
                    Some(file) => {
                        match file.write_all(line.as_bytes()).and_then(|_| file.flush()) {
                            Ok(()) => {
                                inner.mode = Mode::File {
                                    path: path.clone(),
                                    size: size + line.len() as u64,
                                };
                            }
                            Err(_) => {
                                inner.file = None;
                                inner.mode = Mode::Stderr;
                                eprint!("{line}");
                            }
                        }
                    }
                    None => {
                        inner.mode = Mode::Stderr;
                        eprint!("{line}");
                    }
                }
            }
        }
    }
}

/// The rotated sibling: `<name>.1<ext>`.
fn rotated_path(path: &Path) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "ld".to_string());
    let ext = path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    path.with_file_name(format!("{stem}.1{ext}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_carry_stamp_level_and_message_and_stay_on_one_line() {
        assert_eq!(
            format_log_line("2026-12-09 21:40:00.123", "INFO", "diag startup binding=F9"),
            "2026-12-09 21:40:00.123 INFO diag startup binding=F9\n"
        );
        assert!(!now_stamp().contains('\n'));
        assert!(now_stamp().len() >= 23);
    }

    #[test]
    fn logs_directory_follows_localappdata_then_home_then_override() {
        assert_eq!(
            logs_dir_from(None, Some(Path::new("C:/L")), None),
            Some(PathBuf::from("C:/L/LocalDictation/logs"))
        );
        assert_eq!(
            logs_dir_from(None, None, Some(Path::new("/home/bb"))),
            Some(PathBuf::from("/home/bb/LocalDictation/logs"))
        );
        assert_eq!(
            logs_dir_from(Some(Path::new("/tmp/logs")), Some(Path::new("C:/L")), None),
            Some(PathBuf::from("/tmp/logs"))
        );
        assert_eq!(logs_dir_from(None, None, None), None);
        assert_eq!(
            logs_dir_from(Some(Path::new("")), Some(Path::new("C:/L")), None),
            Some(PathBuf::from("C:/L/LocalDictation/logs"))
        );
    }

    #[test]
    fn file_logging_appends_flushes_and_rotates_at_the_cap() {
        let dir = std::env::temp_dir().join(format!(
            "ld-debug-log-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let log = DebugLog::open_in(&dir, "unit-debug.log", 120);
        assert!(!log.is_disabled());
        assert!(!log.stderr_fallback());
        for index in 0..20 {
            log.log("INFO", &format!("line {index} padding"));
        }
        let active = dir.join("unit-debug.log");
        let rotated = dir.join("unit-debug.1.log");
        assert!(active.is_file(), "active log must exist");
        assert!(rotated.is_file(), "cap must rotate to a single .1 sibling");
        let rotated_size = std::fs::metadata(&rotated).expect("rotated size").len();
        let active_size = std::fs::metadata(&active).expect("active size").len();
        assert!(rotated_size > 0 && rotated_size <= 120 + 64);
        assert!(active_size <= 120 + 64);
        // A second overflow keeps exactly one rotated sibling.
        for index in 0..20 {
            log.log("INFO", &format!("more {index} padding"));
        }
        let second = dir.join("unit-debug.1.log");
        assert!(second.is_file());
        let mut siblings = 0;
        for entry in std::fs::read_dir(&dir).expect("read dir") {
            let name = entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .to_string();
            if name.ends_with(".1.log") {
                siblings += 1;
            }
        }
        assert_eq!(siblings, 1, "rotation keeps exactly one .1 sibling");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unwritable_directory_demotes_to_stderr_without_panicking() {
        let dir = std::env::temp_dir().join(format!(
            "ld-debug-log-blocked-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("scratch");
        // A regular file where the log directory should be: create_dir_all fails.
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"not a directory").expect("write blocker");
        let log = DebugLog::open_in(&blocker, "x-debug.log", 4096);
        assert!(log.stderr_fallback());
        log.log("ERROR", "still alive");
        log.log("INFO", "second line");
        assert!(!log.is_disabled());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_logger_is_silent_and_never_reports_fallback() {
        let log = DebugLog::disabled();
        assert!(log.is_disabled());
        assert!(!log.stderr_fallback());
        log.log("INFO", "ignored");
    }
}

#[test]
fn rotation_failure_cannot_append_past_cap() {
    let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let log = DebugLog::open_in(&dir, "bounded.log", 100);
    std::fs::create_dir(dir.join("bounded.1.log")).unwrap();
    for _ in 0..5 {
        log.log("INFO", "a medium sized line");
    }
    assert!(log.stderr_fallback());
    assert!(std::fs::metadata(dir.join("bounded.log")).unwrap().len() <= 100);
    std::fs::remove_dir_all(dir).unwrap();
}
