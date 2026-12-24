#![cfg_attr(windows, windows_subsystem = "windows")]

//! `ld-settings [--settings <path>]` — the CPUI settings window.
//!
//! Closing this window does not stop dictation: the dictation runtime lives
//! in a separate process (`ld-windows`), and this app only reads/writes the
//! offline lexicon SQLite next to the settings file.
use std::path::PathBuf;

use ld_settings::{default_settings_path, SettingsApp};

fn main() -> Result<(), cpui::Error> {
    let mut args = std::env::args().skip(1);
    let mut settings_path: Option<PathBuf> = None;
    let mut correction_mode = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--settings" => settings_path = args.next().map(PathBuf::from),
            "--correction" => correction_mode = true,
            _ => {}
        }
    }
    if correction_mode {
        return run_correction_mode();
    }
    let settings_path = settings_path.unwrap_or_else(default_settings_path);
    if let Some(parent) = settings_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let db_path = ld_core::lexicon_path(&settings_path);
    let mut settings = SettingsApp::open_with_settings(db_path, settings_path);
    settings.start_monitor();
    cpui::run(ld_settings::window_options(), settings)
}

/// `--correction`: one `init` line on stdin, request lines on stdout, reply
/// lines back on stdin. Exit quietly when the main process sends nothing.
fn run_correction_mode() -> Result<(), cpui::Error> {
    use std::io::{BufRead, Write};
    use std::sync::mpsc;

    let stdin = std::io::stdin();
    let mut first_line = String::new();
    {
        let mut locked = stdin.lock();
        if locked.read_line(&mut first_line).unwrap_or(0) == 0 {
            return Ok(());
        }
    }
    let init = match ld_core::correction_protocol::parse_init(first_line.trim()) {
        Ok(init) => init,
        Err(error) => {
            eprintln!("ld-settings --correction: bad init payload: {error}");
            return Ok(());
        }
    };

    let (incoming_tx, incoming_rx) = mpsc::channel::<String>();
    let (outgoing_tx, outgoing_rx) = mpsc::channel::<String>();
    {
        std::thread::spawn(move || {
            let reader = std::io::stdin();
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => {
                        // Never keep a stale correction surface after losing the
                        // only process which can verify and apply this session.
                        let _ = incoming_tx.send(String::from(r#"{"action":"close"}"#));
                        ld_settings::correction::wake_ui();
                        break;
                    }
                    Ok(_) => {
                        let trimmed = line.trim().to_string();
                        if !trimmed.is_empty() {
                            let _ = incoming_tx.send(trimmed);
                            ld_settings::correction::wake_ui();
                        }
                    }
                }
            }
        });
    }
    std::thread::spawn(move || {
        let stdout = std::io::stdout();
        // An idle reader must not hold the runtime stdout lock at window
        // shutdown. Take it only for a single reply, including the flush.
        for line in outgoing_rx.iter() {
            let mut handle = stdout.lock();
            let _ = writeln!(handle, "{line}");
            let _ = handle.flush();
        }
    });
    ld_settings::correction::run_correction(init, incoming_rx, outgoing_tx)
}
