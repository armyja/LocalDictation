use super::*;

/// Post-voice-edit learning watch armed at finalize (Python
/// `_EditWatch`): a bounded window in which a user edit of the committed
/// text feeds `learn_from_post_voice_edit`.
#[derive(Clone)]
pub(super) struct EditWatchRecord {
    control: isize,
    span: DictatedSpan,
    final_text: Vec<u16>,
    raw_text: String,
    utterance_id: String,
    app_id: String,
    pub(super) pid: u32,
    pub(super) expires: Instant,
    change: ld_core::edit_watch::StableEdit,
}

pub(super) fn watch_for_accepted_session(
    accepted: Option<u64>,
    command: WorkerCommand,
    now: Instant,
) -> Option<EditWatchRecord> {
    let WorkerCommand::EditWatchArmed {
        session,
        pid,
        deadline,
        control,
        span,
        final_text,
        raw_text,
        utterance_id,
        app_id,
    } = command
    else {
        return None;
    };
    if accepted != Some(session) || now >= deadline || app_id.trim().is_empty() {
        return None;
    }
    Some(EditWatchRecord {
        control,
        pid,
        span,
        final_text: final_text.encode_utf16().collect(),
        raw_text,
        utterance_id,
        app_id,
        expires: deadline,
        change: ld_core::edit_watch::StableEdit::default(),
    })
}

/// Idle-tick check for the armed watch. Validate the target before
/// starting a read and again when receiving its result.
pub(super) type WatchRead = Receiver<(String, Option<Vec<u16>>)>;
pub(super) fn check_edit_watch(
    settings_path: &Path,
    watch: &mut Option<EditWatchRecord>,
    profile: &RuntimeProfile,
    pending: &mut Option<WatchRead>,
) {
    let Some(record) = watch.as_mut() else { return };
    // A late read cannot re-arm a watch after leaving this field, a
    // process change, privacy opt-out or the original delivery deadline.
    if Instant::now() >= record.expires
        || !crate::input::focused_target().is_some_and(|t| t.focus == record.control)
        || win32::window_process_id(record.control) != Some(record.pid)
        || crate::input::is_native_password_edit(record.control)
        || !profile.learning_enabled()
        || !ld_core::settings_write::read_learning_enabled(settings_path).unwrap_or(false)
        || profile
            .db()
            .is_app_history_disabled(&record.app_id)
            .unwrap_or(true)
    {
        *watch = None;
        return;
    }
    let observed = {
        if let Some(reader) = pending {
            match reader.try_recv() {
                Ok((id, result)) => {
                    *pending = None;
                    if id != record.utterance_id {
                        return;
                    }
                    result
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    *pending = None;
                    None
                }
            }
        } else {
            let (tx, rx) = mpsc::channel();
            let id = record.utterance_id.clone();
            let control = record.control;
            let pid = record.pid;
            *pending = Some(rx);
            thread::spawn(move || {
                let result = crate::input::focused_target()
                    .filter(|t| {
                        t.focus == control
                            && win32::window_process_id(control) == Some(pid)
                            && !crate::input::is_native_password_edit(control)
                    })
                    .and_then(|_| crate::input::read_document(control).ok());
                let _ = tx.send((id, result));
            });
            return;
        }
    };
    let Some(observed) = observed else {
        *watch = None;
        return;
    };
    observe_edit(settings_path, watch, profile, &observed, Instant::now());
}

pub(super) fn observe_edit(
    settings_path: &Path,
    watch: &mut Option<EditWatchRecord>,
    profile: &RuntimeProfile,
    observed: &[u16],
    now: Instant,
) {
    let Some(record) = watch.as_mut() else { return };
    let Some(observed) = record.span.extract(observed) else {
        *watch = None;
        return;
    };
    if now >= record.expires || observed.len() > 1024 {
        *watch = None;
        return;
    }
    if !record.change.ready(&record.final_text, observed, now) {
        return;
    }
    let Ok(edited_text) = String::from_utf16(observed) else {
        return;
    };
    let final_text = String::from_utf16_lossy(&record.final_text);
    let request = ld_core::edit_learning::LearnRequest {
        raw_text: &record.raw_text,
        final_text: &final_text,
        edited_text: &edited_text,
        utterance_id: &record.utterance_id,
        app_id: &record.app_id,
        source: "windows-edit-watch",
    };
    match profile.learn_from_post_voice_edit(&request) {
        Ok(outcome) => {
            // Deletion or an intermediate IME composition can be stable
            // too. Await a different edit, without reprocessing this one.
            if !outcome.db_changed {
                return;
            }
            *watch = None;
            if ld_core::settings_write::read_boolean_setting(
                settings_path,
                "save_eval_cases",
                false,
            )
            .unwrap_or(false)
            {
                if let Err(e) = append_eval_case(settings_path, &outcome) {
                    note_error(&format!("diag eval case write failed: {e}"));
                }
            }
            note(&format!(
                "diag edit watch learn: db_changed={} undone={} learned={} promoted={}",
                outcome.db_changed,
                outcome.undone.is_some(),
                outcome.learned.is_some(),
                outcome.promoted.is_some(),
            ));
        }
        Err(error) => {
            *watch = None;
            note_error(&format!("diag edit watch learn error: {error}"));
        }
    }
}

// Local opt-in word pairs only. Exclude digits, addresses, paths,
// sentences and application/window identity.
fn append_eval_case(
    settings: &Path,
    outcome: &ld_core::edit_learning::LearnOutcome,
) -> std::io::Result<()> {
    use std::io::Write;
    let (kind, wrong, right) = if let Some((wrong, _)) = &outcome.undone {
        ("auto_undo", wrong, wrong)
    } else if let Some((wrong, right)) = &outcome.learned {
        ("post_voice_edit", wrong, right)
    } else {
        return Ok(());
    };
    if [wrong, right].iter().any(|word| {
        !(2..=24).contains(&word.chars().count()) || !word.chars().all(char::is_alphabetic)
    }) {
        return Ok(());
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(settings.with_file_name("eval_cases.jsonl"))?;
    writeln!(
        file,
        "{}",
        serde_json::json!({"kind":kind,"raw_text":wrong,"edited_text":right})
    )
}

#[test]
fn eval_records_only_safe_word_pairs() {
    let dir = std::env::temp_dir().join(ld_core::utterance_store::next_uuid_hex());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.toml");
    let mut outcome = ld_core::edit_learning::LearnOutcome::default();
    outcome.learned = Some(("secret-123".into(), "other".into()));
    append_eval_case(&path, &outcome).unwrap();
    assert!(!dir.join("eval_cases.jsonl").exists());
    outcome.learned = Some(("瑞迪斯".into(), "Redis".into()));
    append_eval_case(&path, &outcome).unwrap();
    let text = std::fs::read_to_string(dir.join("eval_cases.jsonl")).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text).unwrap()["edited_text"],
        "Redis"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}
