#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(windows, test))]
#[allow(dead_code)]
mod audio;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod recording_indicator;
#[cfg(windows)]
mod silence_stop;
#[cfg(windows)]
mod template_job;
#[cfg(windows)]
mod uia_metadata;
#[cfg(windows)]
mod win32;
#[cfg(windows)]
mod ws_server;

#[cfg(not(windows))]
fn main() {
    eprintln!("ld-windows is a Windows-only push-to-talk client");
    std::process::exit(2);
}

#[cfg(windows)]
pub(crate) mod app {
    mod pause;
    mod polish;
    mod repair;
    #[cfg(test)]
    mod stream_probe;
    pub mod words;

    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant, SystemTime};

    use ld_asr_sherpa::{EngineConfig, XasrEngine, XasrSession};
    use ld_core::edit_watch::DictatedSpan;
    use ld_core::hotkey::{HoldHotkeyMachine, HotkeyAction, HotkeyEvent};
    use ld_core::read_runtime_settings;
    use ld_core::{
        finalize_text, scene_hint_for, Dictation, LexiconDb, RollingContext, RuntimeProfile,
        StablePreview, CHUNK_BYTES, DEFAULT_HOTWORD_SCORE, DEFAULT_THREADS,
    };

    use crate::audio::{self, CapturePacket, MonoResampler, Router};
    use crate::input::{EditTarget, FocusTarget};
    use crate::silence_stop::SilenceAutoStop;
    #[cfg(windows)]
    use crate::uia_metadata;
    use crate::win32::{self, NativeWindow};
    use ld_core::voice_settings::{read_voice_settings, DictationMode, VoiceSettings};
    use ld_windows::mouse_hook::{edit_input_generation, MouseHook};

    const SETTINGS_POLL: Duration = Duration::from_millis(750);

    fn pump_delay(idle: bool) -> Duration {
        Duration::from_millis(if idle { 15 } else { 5 })
    }

    const CHUNK_SAMPLES: usize = CHUNK_BYTES / 2;
    /// Idle worker tick used only for the post-voice-edit learning watch.
    const WATCH_TICK: Duration = Duration::from_millis(250);

    pub enum UiEvent {
        Tick,
        DesktopLost,
        Cancel,
        Exit,
        Admin,
        OpenSettings,
        DataFolder,
        SwitchMode(DictationMode),
        ModeSaved(Result<(), String>),
        CorrectionReady(Box<PendingCorrection>),
        CorrectLast,
        VadUnavailable,
        WordKey(words::Action),
        WordResult(Result<words::Receipt, &'static str>),
        SettingsLaunchFinished(Result<(), String>),
        ExplorerRestart,
        Worker(WorkerEvent),
    }

    pub enum WorkerEvent {
        Cancelled {
            session_id: u64,
        },
        Ready,
        StartupFailed(String),
        Partial {
            session_id: u64,
            text: String,
            #[cfg(test)]
            raw_text: String,
        },
        Finalized {
            session_id: u64,
            polish: Option<polish::Attempt>,
            candidate_hint: String,
            text: String,
            raw_text: String,
        },
        SilenceReached {
            session_id: u64,
        },
        #[cfg(test)]
        OpenedSession {
            session_id: u64,
            hotwords: Vec<String>,
            prepared: usize,
        },
        Failed {
            session_id: u64,
            message: String,
        },
    }

    /// Kept in memory only, for at most one edit-watch window. Capturing a
    /// candidate never activates a window or counts as user confirmation.
    pub struct PendingCorrection {
        session: u64,
        focus: FocusTarget,
        pid: u32,
        app: String,
        deadline: Instant,
        candidate: ld_core::correction_protocol::PostFinalSuggestion,
    }

    impl PendingCorrection {
        fn valid(
            &self,
            session: Option<u64>,
            focus: Option<FocusTarget>,
            pid: Option<u32>,
            now: Instant,
        ) -> bool {
            now < self.deadline
                && session == Some(self.session)
                && focus == Some(self.focus)
                && pid == Some(self.pid)
        }

        fn still_current(&self, session: Option<u64>) -> bool {
            self.valid(
                session,
                current_output_focus().map(|f| f.0),
                win32::window_process_id(self.focus.focus),
                Instant::now(),
            )
        }

        fn open(self, settings: PathBuf) {
            let session = Some(self.session);
            let control = self.focus.focus;
            if !self.still_current(session)
                || crate::input::is_native_password_edit(control)
                || !ld_core::settings_write::read_boolean_setting(
                    &settings,
                    "correction_shortcut",
                    false,
                )
                .unwrap_or(false)
                || !ld_core::settings_write::read_learning_enabled(&settings).unwrap_or(false)
                || LexiconDb::new(ld_core::lexicon_path(&settings))
                    .is_app_history_disabled(&self.app)
                    .unwrap_or(true)
                || !crate::input::read_document(control)
                    .is_ok_and(|doc| doc.iter().copied().eq(self.candidate.typed.encode_utf16()))
                || !self.still_current(session)
            {
                return;
            }
            let candidate = self.candidate;
            let (start, end) =
                ld_core::correction_protocol::wrong_span_utf16(&candidate.typed, &candidate);
            let nearby = candidate.nearby_tokens();
            let init = ld_core::correction_protocol::CorrectionInit {
                wrong: candidate.wrong.clone(),
                right: String::new(),
                candidates: candidate.candidates,
                personal_terms: Vec::new(),
                notice: String::new(),
                replace_mode: "native".into(),
                title_prefix: "刚才".into(),
                hide_expand: true,
                auto_dismiss_ms: 0,
                rect: None,
                has_rect: false,
            };
            let _ = spawn_correction_session(
                settings,
                init,
                control,
                start,
                end,
                candidate.wrong,
                None,
                self.app,
                nearby,
                Some((self.pid, candidate.typed)),
            );
        }
    }

    fn shortcut_candidate(
        settings: &Path,
        text: &str,
        hint: &str,
        profile: &RuntimeProfile,
    ) -> Option<ld_core::correction_protocol::PostFinalSuggestion> {
        if !profile.learning_enabled()
            || !ld_core::settings_write::read_boolean_setting(
                settings,
                "correction_shortcut",
                false,
            )
            .unwrap_or(false)
        {
            return None;
        }
        ld_core::correction_protocol::find_post_final_suggestion(
            text,
            hint,
            profile,
            now_ns_for_bar(),
            24,
        )
    }

    fn post_final_actions(
        session: u64,
        focus: FocusTarget,
        pid: u32,
        segment: String,
        span: DictatedSpan,
        original: String,
        app: String,
        deadline: Instant,
        candidate: Option<ld_core::correction_protocol::PostFinalSuggestion>,
    ) -> (WorkerCommand, Option<Box<PendingCorrection>>) {
        let pending = candidate.map(|candidate| {
            Box::new(PendingCorrection {
                session,
                focus,
                pid,
                app: app.clone(),
                deadline,
                candidate,
            })
        });
        let watch = WorkerCommand::EditWatchArmed {
            session,
            pid,
            deadline,
            control: focus.focus,
            final_text: segment,
            span,
            raw_text: original,
            utterance_id: ld_core::utterance_store::next_uuid_hex(),
            app_id: app,
        };
        (watch, pending)
    }

    enum WorkerCommand {
        Start {
            #[cfg(test)]
            probe: Option<Box<stream_probe::Probe>>,
            session_id: u64,
            audio: Receiver<CapturePacket>,
            origin: Option<(FocusTarget, u64)>,
            input_rate: u32,
            channels: usize,
            context: String,
            temporary: Vec<String>,
            process_name: String,
            template: bool,
            silence_ms: Option<u32>,
            pre_roll_frames: usize,
        },
        FinalAccepted {
            session_id: u64,
            formatted: String,
        },
        EditWatchArmed {
            session: u64,
            pid: u32,
            deadline: Instant,
            control: isize,
            span: DictatedSpan,
            final_text: String,
            raw_text: String,
            utterance_id: String,
            app_id: String,
        },
        Finish {
            session_id: u64,
        },
        Cancel {
            session_id: u64,
        },
        Shutdown,
    }

    struct LiveSession {
        template_job: Option<Result<crate::template_job::TemplateJob, String>>,
        session_id: u64,
        target: Option<EditTarget>,
        delivered_chars: usize,
        latest_text: String,
        output_focus: Option<(FocusTarget, u64)>,
        written: String,
        written_units: usize,
        retry_preview: bool,
        preview_blocked: bool,
        live_output: bool,
        template: bool,
        recording_indicator: Option<crate::recording_indicator::RecordingIndicator>,
        finalizing: bool,
        preview: StablePreview,
        started_at: Instant,
    }

    // gate63: CorrInjectChannel / PendingFixtureApply / CorrFixtureApplyState
    // live in crate::input (lib) so the cross-round state is unit-testable;
    // the resident loop below owns one CorrFixtureApplyState.

    impl LiveSession {
        fn refresh_output_focus(&mut self) -> bool {
            self.rebind_output(current_output_focus())
        }

        fn rebind_output(&mut self, focus: Option<(FocusTarget, u64)>) -> bool {
            if self.output_focus == focus {
                return false;
            }
            self.output_focus = focus;
            if !self.written.is_empty() {
                self.delivered_chars = undelivered_start(&self.latest_text, self.delivered_chars)
                    + self.written.chars().count();
                self.written.clear();
            }
            self.written_units = 0;
            self.retry_preview = false;
            self.preview = StablePreview::new();
            self.preview_blocked = false;
            true
        }
    }

    pub(crate) fn current_output_focus() -> Option<(FocusTarget, u64)> {
        let active = win32::foreground_window();
        if active == 0 {
            return None;
        }
        let focus = win32::gui_thread_focus()
            .filter(|(window, _)| *window == active)
            .map_or(0, |(_, focus)| focus);
        Some((FocusTarget { active, focus }, edit_input_generation()))
    }

    fn undelivered_start(text: &str, delivered_chars: usize) -> usize {
        if delivered_chars == 0 {
            return 0;
        }
        delivered_chars
            + text
                .chars()
                .skip(delivered_chars)
                .take_while(|ch| ch.is_whitespace())
                .count()
    }

    fn undelivered_text(text: &str, delivered_chars: usize) -> &str {
        text.char_indices()
            .nth(undelivered_start(text, delivered_chars))
            .map_or("", |(offset, _)| &text[offset..])
    }

    /// Post-voice-edit learning watch armed at finalize (Python
    /// `_EditWatch`): a bounded window in which a user edit of the committed
    /// text feeds `learn_from_post_voice_edit`.
    #[derive(Clone)]
    struct EditWatchRecord {
        control: isize,
        span: DictatedSpan,
        final_text: Vec<u16>,
        raw_text: String,
        utterance_id: String,
        app_id: String,
        pid: u32,
        expires: Instant,
        change: ld_core::edit_watch::StableEdit,
    }

    fn watch_for_accepted_session(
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
    type WatchRead = Receiver<(String, Option<Vec<u16>>)>;
    fn check_edit_watch(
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

    fn observe_edit(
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

    #[derive(Default)]
    struct SettingsLaunchGate {
        pending: bool,
    }

    impl SettingsLaunchGate {
        fn begin(&mut self) -> bool {
            if self.pending {
                false
            } else {
                self.pending = true;
                true
            }
        }

        fn finish(&mut self) {
            self.pending = false;
        }
    }

    struct ActiveDecode<'a> {
        #[cfg(test)]
        probe: Option<Box<stream_probe::Probe>>,
        session_id: u64,
        dictation: Dictation<XasrSession<'a>>,
        pause: Option<pause::Pause>,
        repair: bool,
        origin: Option<(FocusTarget, u64)>,
        audio: Receiver<CapturePacket>,
        resampler: MonoResampler,
        channels: usize,
        pending: Vec<i16>,
        startup_remaining: usize,
        template: bool,
        silence: Option<SilenceAutoStop>,
        silence_skip_samples: usize,
        silent_auto_stop: bool,
        finalizing: bool,
        process_name: String,
        /// Packets consumed by the decoder, for bounded progress logging.
        consumed: u64,
        started_at: Instant,
        /// Debug-only WAV capture of the exact post-resampler samples.
        capture: Option<ld_core::wav_capture::WavCapture>,
    }

    /// Close the session capture wherever the decode state is torn down, so
    /// every exit path logs its sample count exactly once.
    impl Drop for ActiveDecode<'_> {
        fn drop(&mut self) {
            if let Some(mut capture) = self.capture.take() {
                match capture.finish() {
                    Ok(samples) => note(&format!(
                        "diag capture wav: closed samples={samples} session={}",
                        self.session_id
                    )),
                    Err(error) => note_error(&format!(
                        "diag capture wav: close error {error} session={}",
                        self.session_id
                    )),
                }
            }
        }
    }

    struct Options {
        model_dir: Option<PathBuf>,
        smoke_audio_seconds: Option<f64>,
    }

    pub fn main() -> Result<(), String> {
        // Debug recording-control channel: one-shot client commands that send
        // TriggerDown/TriggerUp to the single resident instance over its local
        // pipe. Recognised before model loading, hook and tray creation; the
        // client never starts a second resident instance. Release builds
        // reject the flags explicitly.
        let (control_command, ignored) =
            ld_windows::control::split_control_command(std::env::args().skip(1));
        if let Some(command) = control_command {
            if !cfg!(debug_assertions) {
                println!("控制命令仅 Debug 构建可用；当前为 Release 构建");
                std::process::exit(1);
            }
            let instances_dir = ld_windows::control::instances_dir_from(
                runtime_settings_path()
                    .parent()
                    .unwrap_or(std::path::Path::new(".")),
            );
            // gate54: every expectation-carrying command serializes its
            // expectation; an explicitly provided restriction with a missing
            // or invalid value errors instead of degrading to none.
            let expectation = match command {
                ld_windows::control::ControlCommand::CorrFixture
                | ld_windows::control::ControlCommand::InsertFixture
                | ld_windows::control::ControlCommand::InsertDry => {
                    match ld_windows::control::parse_test_target_expectation_strict(&ignored) {
                        Ok((class, pid, focus_id, _)) => Some((pid, class, focus_id)),
                        Err(message) => {
                            eprintln!("{message}");
                            std::process::exit(1);
                        }
                    }
                }
                _ => None,
            };
            let (code, message) =
                ld_windows::control_ipc::run_client(command, &instances_dir, expectation);
            if code == 0 {
                println!("{message}");
            } else {
                eprintln!("{message}");
            }
            if !ignored.is_empty() {
                eprintln!("已忽略多余参数：{}", ignored.join(" "));
            }
            std::process::exit(code);
        }
        // CLI settings entry: recognised before model loading, hook and tray
        // creation, so one invocation opens the sibling settings window and
        // exits without a second resident dictation instance or model dir.
        let (open_settings, ignored) =
            ld_windows::cli::split_open_settings(std::env::args().skip(1));
        if open_settings {
            let result = win32::launch_settings(&runtime_settings_path()).map(|_| ());
            let (code, message) = ld_windows::cli::open_settings_result(result);
            if code == 0 {
                println!("{message}");
            } else {
                eprintln!("{message}");
            }
            if !ignored.is_empty() {
                eprintln!("已忽略多余参数：{}", ignored.join(" "));
            }
            std::process::exit(code);
        }
        let options = parse_args()?;
        if let Some(seconds) = options.smoke_audio_seconds {
            return capture_smoke(seconds);
        }
        let _resident = ld_windows::control_ipc::ResidentGuard::acquire()?;
        let model_dir = resolve_model_dir(options.model_dir)?;
        run_live(model_dir)
    }

    fn parse_args() -> Result<Options, String> {
        let mut args = std::env::args().skip(1);
        let mut model_dir = None;
        let mut smoke_audio_seconds = None;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--wait-for-exit" => {
                    let token = args.next().ok_or("missing restart pid")?;
                    ld_windows::control_ipc::wait_for_restart(&token)?;
                }
                "--model-dir" => {
                    model_dir = Some(PathBuf::from(
                        args.next().ok_or("--model-dir requires a path")?,
                    ));
                }
                "--smoke-audio" => {
                    let value = args.next().ok_or("--smoke-audio requires seconds")?;
                    let seconds: f64 = value
                        .parse()
                        .map_err(|_| "--smoke-audio expects a number of seconds")?;
                    if !(0.1..=30.0).contains(&seconds) {
                        return Err("--smoke-audio duration must be 0.1 to 30 seconds".into());
                    }
                    smoke_audio_seconds = Some(seconds);
                }
                "--help" | "-h" => {
                    println!(
                        "Usage: ld-windows [--model-dir DIR] [--smoke-audio SECONDS] \
                     [--open-settings] [--test-recording-start|--test-recording-stop] \
                     (控制命令仅 Debug 构建)"
                    );
                    std::process::exit(0);
                }
                other => return Err(format!("unknown option: {other}")),
            }
        }
        Ok(Options {
            model_dir,
            smoke_audio_seconds,
        })
    }

    fn resolve_model_dir(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
        let exe = std::env::current_exe().map_err(|e| format!("cannot locate executable: {e}"))?;
        let exe_dir = exe.parent().ok_or("executable has no parent directory")?;
        let cwd =
            std::env::current_dir().map_err(|e| format!("cannot read current directory: {e}"))?;
        ld_windows::model_path::resolve_model_dir(explicit.as_deref(), exe_dir, &cwd)
    }

    fn capture_smoke(seconds: f64) -> Result<(), String> {
        let mut capture = audio::start()?;
        let packets = capture.take_packets();
        let mut resampler = MonoResampler::new(capture.sample_rate)?;
        let sample_rate = capture.sample_rate;
        let channels = capture.channels;
        let sample_format = capture.sample_format;
        let native_16k_mono = capture.native_16k_mono;
        let started = Instant::now();
        let duration = Duration::from_secs_f64(seconds);
        let mut output_samples = 0usize;
        let mut input_frames = 0usize;
        while started.elapsed() < duration {
            if capture.overflowed.load(Ordering::Acquire) {
                return Err("capture smoke overflowed its bounded audio queue".into());
            }
            if capture.consumer_gone.load(Ordering::Acquire) {
                return Err("capture smoke consumer disconnected".into());
            }
            if let Ok(error) = capture.error.lock() {
                if let Some(error) = error.as_ref() {
                    return Err(format!("WASAPI capture error: {error}"));
                }
            }
            match packets.recv_timeout(Duration::from_millis(20)) {
                Ok(packet) => {
                    if packet.0.len() % channels != 0 {
                        return Err("WASAPI returned a partial interleaved audio frame".into());
                    }
                    input_frames += packet.0.len() / channels;
                    output_samples += resampler.push(&packet.0, channels).len();
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("WASAPI capture callback disconnected unexpectedly".into());
                }
            }
        }
        capture.stop();
        println!(
            "capture_smoke_ok input_rate={} channels={} format={:?} native_16k_mono={} frames={} output_rate=16000 mono_samples={}",
            sample_rate, channels, sample_format, native_16k_mono, input_frames, output_samples
        );
        Ok(())
    }

    fn run_live(model_dir: PathBuf) -> Result<(), String> {
        let (ui_sender, ui_receiver) = mpsc::channel();
        win32::set_event_sender(ui_sender.clone())?;
        let mut window = NativeWindow::create()?;
        window.set_status("正在加载本地 X-ASR", false);

        // Start the OS hook before spawning the recognizer thread so a hook
        // registration failure cannot leave a detached model-loading worker.
        // The hook listens for the configured dictation key binding; an
        // unreadable or invalid `hotkey` value surfaces as a bubble and falls
        // back to the MOUSE5 default rather than blocking startup.
        let settings_path = runtime_settings_path();
        let mut settings_reload = SettingsReload::default();
        let initial_stamp = std::fs::metadata(&settings_path)
            .ok()
            .and_then(|m| m.modified().ok());
        let mut voice_settings = match read_voice_settings(&settings_path) {
            Ok(settings) => {
                settings_reload.commit(initial_stamp);
                settings
            }
            Err(error) => {
                let message = error.to_string();
                settings_reload.warn_once(initial_stamp, &message);
                window.notify("听写键配置错误", &message);
                VoiceSettings::default()
            }
        };
        let (mut mouse_hook, mut hotkey_events, control_tx) = MouseHook::start_bindings(
            &voice_settings.hotkey,
            voice_settings.snippet_hotkey.as_ref(),
            &DEBUG_LOG,
        )?;
        // Debug-only control pipe: the resident instance owns the named pipe
        // and a pid lock file so one-shot CLI clients can find exactly one
        // instance. Release builds keep the sender unused.
        let control_senders: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>> =
            Arc::new(Mutex::new(None));
        #[cfg(debug_assertions)]
        let _control_lock = {
            let sender = control_tx.clone();
            *control_senders.lock().expect("control senders lock") = Some(sender);
            let instances_dir = ld_windows::control::instances_dir_from(
                settings_path.parent().unwrap_or(std::path::Path::new(".")),
            );
            ld_windows::control_ipc::prune_stale(&instances_dir);
            let lock =
                ld_windows::control::InstanceLock::acquire(&instances_dir, std::process::id())
                    .map_err(|error| format!("无法写入实例锁文件：{error}"))?;
            let (_server, ready) =
                ld_windows::control_ipc::spawn_control_server(Arc::clone(&control_senders));
            ready
                .recv_timeout(Duration::from_secs(2))
                .map_err(|_| "控制管道不可用，已有实例在运行或权限不足")?;
            lock
        };
        #[cfg(not(debug_assertions))]
        let _control_tx = control_tx;
        note(&ld_windows::diag::startup_line(
            &settings_path.to_string_lossy(),
            &voice_settings.hotkey.canonical(),
            if voice_settings.hotkey.is_mouse() {
                "WH_MOUSE_LL"
            } else {
                "WH_KEYBOARD_LL"
            },
        ));
        let server_model_dir = model_dir.clone();
        // Each generation owns its response queue. Retiring the receiver also
        // fences a late Ready or Finalized from a previously blocked FFI call.
        let (worker_tx, mut worker_rx) = mpsc::channel();
        let (mut worker_sender, mut worker_thread) =
            spawn_recognizer(model_dir, settings_path.clone(), worker_tx);
        let mut worker_started = Instant::now();
        let mut finish_watch = FinishWatch::default();
        let mut recovery = WorkerRecovery::default();
        // Optional built-in WebSocket ASR server (server mode, default off).
        // Runs on its own thread with its own recognizer; toggling it in
        // settings applies at the same idle boundary as hook changes below.
        let mut ws_server: Option<crate::ws_server::WsServerHandle> = None;
        if let Some(port) = server_port(&voice_settings) {
            let server = crate::ws_server::spawn(server_model_dir.clone(), port);
            server.set_idle_seconds(voice_settings.server_idle_seconds);
            ws_server = Some(server);
        }
        let mut last_poll = Instant::now();
        let mut correction_session = None;
        let mut pending_correction: Option<Box<PendingCorrection>> = None;
        let mut ready = false;
        let mut model_loading = true;
        let mut machine = HoldHotkeyMachine::new();
        let mut session: Option<LiveSession> = None;
        // gate63: fixture session counter and deterministic-apply pending
        // state live OUTSIDE the per-round pump iteration. Declaring the
        // pending entry inside the iteration (gate61 layout) dropped the
        // registration between pump batches, so a `--test-corr-apply`
        // arriving rounds later always refused as no-active-fixture
        // (gate62 W3 round). The counter had the same per-round reset:
        // fixture session ids restarted at 1 every round.
        let mut corr_session_counter: u64 = 0;
        let mut pending_fixture_apply = crate::input::CorrFixtureApplyState::new();
        let mut capture: Option<Router> = None;
        let mut settings_launcher: Option<mpsc::SyncSender<()>> = None;
        let mut settings_launch_gate = SettingsLaunchGate::default();
        let templates = crate::template_job::TemplateLane::default();
        let mut words = words::Words::default();
        configure_word_keys(&voice_settings, &mut window);
        let mut silence_finish = None;
        let mut quit = false;
        let mut loop_error = None;

        let mut saving_mode = false;
        let status_key = ld_core::desktop_status::property_key(&settings_path);
        while !quit {
            use ld_core::desktop_status::{Phase, Status};
            let phase = match &session {
                Some(live) if live.finalizing => Phase::Finishing,
                Some(_) => Phase::Recording,
                None if ready => Phase::Ready,
                None if model_loading => Phase::Loading,
                None => Phase::Unavailable,
            };
            window.publish(
                &status_key,
                Status {
                    phase,
                    binding: voice_settings.hotkey,
                    mode: voice_settings.mode,
                    listening: ws_server.as_ref().and_then(|s| s.listening_port()),
                },
            );
            match window.pump_messages() {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    loop_error = Some(error);
                    break;
                }
            }
            if let Some(error) = mouse_hook.take_failure() {
                note_error(&format!("diag hook delivery stopped: {error}"));
                cancel_session(
                    &mut machine,
                    &mut session,
                    &mut capture,
                    &worker_sender,
                    Some(&mut window),
                    &voice_settings,
                    &format!(
                        "{} 监听已停止；请重新启动应用",
                        voice_settings.hotkey.canonical()
                    ),
                );
                window.set_status(
                    &format!("{} 监听已停止", voice_settings.hotkey.canonical()),
                    false,
                );
                window.notify(
                    &format!("{} 监听错误", voice_settings.hotkey.canonical()),
                    &error,
                );
                ready = false;
            }
            while let Ok(event) = ui_receiver.try_recv().or_else(|_| worker_rx.try_recv()) {
                if let UiEvent::Worker(ref reply) = event {
                    finish_watch.acknowledge(reply);
                }
                match event {
                    UiEvent::VadUnavailable => window.notify(
                        "人声检测不可用",
                        "请检查本地 silero_vad.onnx。已保留原有音量和分段方式。",
                    ),
                    UiEvent::WordKey(action) => {
                        if session.is_none() {
                            words.start(action, settings_path.clone(), ui_sender.clone());
                        }
                    }
                    UiEvent::WordResult(result) => {
                        let message = words.complete(result, Instant::now());
                        window.notify("选词", message);
                    }
                    UiEvent::CorrectionReady(pending) => {
                        if session.is_none() && pending.still_current(correction_session) {
                            if window.correction_key(true) {
                                pending_correction = Some(pending);
                            } else {
                                note("diag correction shortcut unavailable");
                            }
                        }
                    }
                    UiEvent::CorrectLast => {
                        window.correction_key(false);
                        if let Some(pending) = pending_correction
                            .take()
                            .filter(|p| p.still_current(correction_session) && session.is_none())
                        {
                            let settings = settings_path.clone();
                            thread::spawn(move || pending.open(settings));
                        }
                    }
                    UiEvent::DesktopLost => {
                        correction_session = None;
                        pending_correction = None;
                        window.correction_key(false);
                        mouse_hook.reset_pressed();
                        let message = release_input(
                            &mut machine,
                            &mut session,
                            &mut capture,
                            &worker_sender,
                            &voice_settings,
                            &hotkey_events,
                            &mut silence_finish,
                            "桌面已切换",
                        );
                        if message.notification.is_some() {
                            message.show(&mut window);
                        }
                    }
                    UiEvent::Tick => {
                        if pending_correction
                            .as_ref()
                            .is_some_and(|p| !p.still_current(correction_session))
                        {
                            pending_correction = None;
                            window.correction_key(false);
                        }
                        if let Some(reason) = session.as_ref().and_then(|live| {
                            interruption(
                                win32::input_desktop_available(),
                                live.finalizing,
                                live.started_at.elapsed(),
                            )
                        }) {
                            mouse_hook.reset_pressed();
                            let message = release_input(
                                &mut machine,
                                &mut session,
                                &mut capture,
                                &worker_sender,
                                &voice_settings,
                                &hotkey_events,
                                &mut silence_finish,
                                reason,
                            );
                            message.show(&mut window);
                            continue;
                        }
                        if let Some(summary) = mouse_hook.take_mouse_diagnostics() {
                            note(&summary);
                        }
                        if let Some(live) = session.as_mut() {
                            if let Some(indicator) = live.recording_indicator.as_mut() {
                                if let Err(error) = indicator.update() {
                                    note_error(&format!("录音提示更新失败：{error}"));
                                    // Retry next frame after transient desktop or GDI failures.
                                }
                            }
                        }
                        // Idle-only settings reload: never interrupt a live
                        // session with a hook restart.
                        if session.is_none() && last_poll.elapsed() >= SETTINGS_POLL {
                            last_poll = Instant::now();
                            reload_voice_settings_if_changed(
                                &settings_path,
                                &mut settings_reload,
                                &mut voice_settings,
                                &mut mouse_hook,
                                &mut hotkey_events,
                                &control_senders,
                                &mut window,
                                &mut ws_server,
                                &server_model_dir,
                            );
                            words.expire(voice_settings.word_shortcuts, Instant::now());
                        }
                        let fault = if session.as_ref().is_some_and(|live| !live.finalizing) {
                            capture.as_ref().and_then(Router::fault)
                        } else {
                            None
                        };
                        if let Some(message) = fault {
                            cancel_session(
                                &mut machine,
                                &mut session,
                                &mut capture,
                                &worker_sender,
                                Some(&mut window),
                                &voice_settings,
                                &message,
                            );
                        } else if let Some(live) = session.as_mut().filter(|live| {
                            !live.finalizing && live.live_output && !live.latest_text.is_empty()
                        }) {
                            let rebound = live.refresh_output_focus();
                            let result = if rebound {
                                let latest = live.latest_text.clone();
                                offer_preview(live, &latest, false)
                            } else {
                                flush_due_preview(live)
                            };
                            if let Err(error) = result {
                                note(&format!("diag preview paused: {error}"));
                                live.preview_blocked = true;
                            }
                        }
                    }
                    UiEvent::Cancel => cancel_session(
                        &mut machine,
                        &mut session,
                        &mut capture,
                        &worker_sender,
                        Some(&mut window),
                        &voice_settings,
                        "听写已取消；已输入的预览文字保留",
                    ),
                    UiEvent::Exit => {
                        cancel_session(
                            &mut machine,
                            &mut session,
                            &mut capture,
                            &worker_sender,
                            Some(&mut window),
                            &voice_settings,
                            "",
                        );
                        quit = true;
                        window.quit_message_loop();
                    }
                    UiEvent::Admin => {
                        cancel_session(
                            &mut machine,
                            &mut session,
                            &mut capture,
                            &worker_sender,
                            Some(&mut window),
                            &voice_settings,
                            "",
                        );
                        match win32::run_as_administrator(&server_model_dir) {
                            Ok(()) => {
                                quit = true;
                                window.quit_message_loop();
                            }
                            Err(error) => window.notify("管理员重启失败", &error),
                        }
                    }
                    UiEvent::SwitchMode(mode) => {
                        if session.is_some() || !ready || saving_mode {
                            window.notify("录音方式未更改", "请在听写空闲时切换。");
                        } else {
                            let path = settings_path.clone();
                            let ui = ui_sender.clone();
                            let job = std::thread::Builder::new()
                                .name("ld-save-mode".into())
                                .spawn(move || {
                                    let result =
                                        ld_core::voice_settings::save_dictation_mode(&path, mode)
                                            .map_err(|e| e.to_string());
                                    let _ = ui.send(UiEvent::ModeSaved(result));
                                });
                            saving_mode = job.is_ok();
                            if !saving_mode {
                                window.notify("录音方式未更改", "无法启动设置保存任务。");
                            }
                        }
                    }
                    UiEvent::ModeSaved(result) => {
                        saving_mode = false;
                        match result {
                            Ok(()) => {
                                settings_reload.applied = None;
                                window.notify(
                                    "录音方式已保存",
                                    "在听写空闲时应用，可在设置概览核对。",
                                );
                            }
                            Err(e) => window.notify("保存录音方式失败", &e),
                        }
                    }
                    UiEvent::DataFolder => {
                        if let (Some(dir), Some(root)) = (
                            settings_path
                                .parent()
                                .filter(|d| d.is_absolute() && d.is_dir()),
                            std::env::var_os("SystemRoot")
                                .map(PathBuf::from)
                                .filter(|p| p.is_absolute()),
                        ) {
                            if std::process::Command::new(root.join("explorer.exe"))
                                .arg(dir)
                                .spawn()
                                .is_err()
                            {
                                window.notify("无法打开数据目录", "请在设置的关于页查看位置。");
                            }
                        } else {
                            window.notify("数据目录尚未创建", "首次保存设置后再试。");
                        }
                    }
                    UiEvent::OpenSettings => {
                        if settings_launch_gate.begin() {
                            if settings_launcher.is_none() {
                                match spawn_settings_launcher(
                                    ui_sender.clone(),
                                    settings_path.clone(),
                                ) {
                                    Ok(sender) => settings_launcher = Some(sender),
                                    Err(error) => {
                                        settings_launch_gate.finish();
                                        eprintln!("ld-windows settings: {error}");
                                        window.notify("设置启动失败", &error);
                                        continue;
                                    }
                                }
                            }
                            match settings_launcher.as_ref().unwrap().try_send(()) {
                                Ok(()) | Err(mpsc::TrySendError::Full(())) => {}
                                Err(mpsc::TrySendError::Disconnected(())) => {
                                    settings_launcher = None;
                                    settings_launch_gate.finish();
                                    let error = "设置启动器已退出；请重新打开菜单重试";
                                    eprintln!("ld-windows settings: {error}");
                                    window.notify("设置启动失败", error);
                                }
                            }
                        }
                    }
                    UiEvent::SettingsLaunchFinished(result) => {
                        settings_launch_gate.finish();
                        if let Err(error) = result {
                            eprintln!("ld-windows settings: {error}");
                            window.notify("设置启动失败", &error);
                        }
                    }
                    UiEvent::ExplorerRestart => {
                        if let Err(error) = window.readd_after_explorer_restart() {
                            window.notify("托盘图标恢复失败", &error);
                        }
                    }
                    UiEvent::Worker(worker_event) => match worker_event {
                        WorkerEvent::Cancelled { .. } => {}
                        WorkerEvent::Ready => {
                            ready = true;
                            model_loading = false;
                            note("diag ready true");
                            worker_ready(&voice_settings).show(&mut window);
                        }
                        WorkerEvent::StartupFailed(error) => {
                            ready = false;
                            model_loading = false;
                            note_error(&format!("diag ready false: {error}"));
                            window.set_status("模型不可用", false);
                            window.notify("X-ASR 加载失败", &error);
                            eprintln!("ld-windows: {error}");
                        }
                        #[cfg(test)]
                        WorkerEvent::OpenedSession { .. } => {}
                        WorkerEvent::Partial {
                            session_id, text, ..
                        } => {
                            if let Some(live) = preview_target(&mut session, session_id) {
                                if live.live_output && !text.is_empty() {
                                    live.refresh_output_focus();
                                }
                                if let Err(error) = offer_preview(live, &text, false) {
                                    note(&format!("diag preview paused: {error}"));
                                    live.preview_blocked = true;
                                }
                            }
                        }
                        WorkerEvent::SilenceReached { session_id } => {
                            silence_finish = Some(HotkeyEvent::FinishRecording { session_id });
                        }
                        WorkerEvent::Finalized {
                            session_id,
                            polish,
                            candidate_hint,
                            text,
                            raw_text,
                        } => {
                            let matches_current = session.as_ref().is_some_and(|live| {
                                live.session_id == session_id && live.finalizing
                            });
                            if matches_current {
                                if let Some(live) = session.as_mut().filter(|live| live.template) {
                                    if let Some(body) = voice_settings.match_template(&raw_text) {
                                        match live.template_job.as_mut() {
                                            Some(Ok(job)) => {
                                                job.submit(body);
                                                continue;
                                            }
                                            Some(Err(error)) => {
                                                window.notify("未能插入语音模板", error)
                                            }
                                            None => window
                                                .notify("未能插入语音模板", "没有可写入的输入框"),
                                        };
                                        window.set_status("未能插入语音模板", false);
                                    } else {
                                        window.set_status("没匹配到模板口令", false);
                                    }
                                    machine.handle(HotkeyEvent::Finalized { session_id });
                                    session = None;
                                    continue;
                                }
                                let live = session.as_mut().expect("session checked above");
                                live.refresh_output_focus();
                                let selected = polish::select(
                                    polish.as_ref(),
                                    live.output_focus,
                                    live.delivered_chars,
                                    &text,
                                );
                                let (display, polished) = selected.unwrap_or((&text, false));
                                let segment =
                                    undelivered_text(display, live.delivered_chars).to_string();
                                let result = selected
                                    .map_err(str::to_owned)
                                    .and_then(|_| offer_preview(live, display, true));
                                if let Err(error) = result {
                                    cancel_session(
                                        &mut machine,
                                        &mut session,
                                        &mut capture,
                                        &worker_sender,
                                        Some(&mut window),
                                        &voice_settings,
                                        &error,
                                    );
                                } else {
                                    if worker_sender
                                        .send(WorkerCommand::FinalAccepted {
                                            session_id,
                                            // A machine-retracted value is not evidence
                                            // for either the old term or the new one.
                                            formatted: if polished
                                                && polish.as_ref().is_some_and(|p| p.repair)
                                            {
                                                String::new()
                                            } else {
                                                text
                                            },
                                        })
                                        .is_err()
                                    {
                                        window.notify(
                                            "识别历史未更新",
                                            "本段已完成，但识别线程未能保存滚动上下文",
                                        );
                                    }
                                    // Observe only verified, unpolished output in this field.
                                    if !polished
                                        && ld_core::settings_write::read_learning_enabled(
                                            &settings_path,
                                        )
                                        .unwrap_or(false)
                                        && !segment.is_empty()
                                        && live.written == segment
                                        && segment.chars().count() <= 512
                                    {
                                        let focus = live.output_focus.filter(|(focus, _)| {
                                            focus.focus != 0 && !live.written.is_empty()
                                        });
                                        if let Some((focus, _)) = focus {
                                            let app_id =
                                                win32::foreground_process_name(focus.active)
                                                    .unwrap_or_default();
                                            // Anchor at the native caret after exact readback.
                                            let settings = settings_path.clone();
                                            let sender = worker_sender.clone();
                                            let expected = live.output_focus;
                                            let ui = ui_sender.clone();
                                            let deadline = Instant::now()
                                                + ld_core::edit_watch::EDIT_WATCH_TTL;
                                            let pid = win32::window_process_id(focus.focus);

                                            let original = if live.delivered_chars == 0 {
                                                raw_text.clone()
                                            } else {
                                                segment.clone()
                                            };
                                            thread::spawn(move || {
                                                if current_output_focus() != expected
                                                    || crate::input::is_native_password_edit(
                                                        focus.focus,
                                                    )
                                                {
                                                    return;
                                                }
                                                let Some(span) = crate::input::delivered_span(
                                                    focus.focus,
                                                    &segment,
                                                ) else {
                                                    return;
                                                };
                                                let Ok(profile) = load_runtime_profile(&settings)
                                                else {
                                                    return;
                                                };
                                                if app_id.trim().is_empty()
                                                    || !profile.learning_enabled()
                                                    || profile
                                                        .db()
                                                        .is_app_history_disabled(&app_id)
                                                        .unwrap_or(true)
                                                    || current_output_focus() != expected
                                                {
                                                    return;
                                                }
                                                // The correction bar still expects whole-field offsets.
                                                let candidate = if span.entire() {
                                                    shortcut_candidate(
                                                        &settings,
                                                        &segment,
                                                        &candidate_hint,
                                                        &profile,
                                                    )
                                                } else {
                                                    None
                                                };
                                                let Some(pid) = pid else {
                                                    return;
                                                };
                                                if Instant::now() >= deadline
                                                    || current_output_focus() != expected
                                                    || win32::window_process_id(focus.focus)
                                                        != Some(pid)
                                                {
                                                    return;
                                                }
                                                let (watch, pending) = post_final_actions(
                                                    session_id, focus, pid, segment, span,
                                                    original, app_id, deadline, candidate,
                                                );
                                                let _ = sender.send(watch);
                                                if let Some(pending) = pending {
                                                    let _ =
                                                        ui.send(UiEvent::CorrectionReady(pending));
                                                }
                                            });
                                        }
                                    }
                                    machine.handle(HotkeyEvent::Finalized { session_id });
                                    note(&format!("diag session end {session_id}"));
                                    session = None;
                                    window.set_status(&ready_status(&voice_settings), false);
                                }
                            }
                        }
                        WorkerEvent::Failed {
                            session_id,
                            message,
                        } => {
                            // Prefer the capture-side detail (WASAPI error,
                            // overflow, consumer gone) over the generic
                            // disconnect text, so the bubble and the log say
                            // what actually broke (gate10 fact ①).
                            let live_match = session
                                .as_ref()
                                .is_some_and(|live| live.session_id == session_id);
                            if !live_match {
                                // A worker error that arrives after the session
                                // was already torn down (gate13b sessions 2-4:
                                // ~51 ms late) must not masquerade as a new
                                // failure: record it against the cancel
                                // generation and keep the original cause.
                                note(&format!(
                                    "diag worker late failed ignored: session={session_id} cancel_generation={} message={message}",
                                    CANCEL_GENERATION.with(std::cell::Cell::get)
                                ));
                            } else {
                                let detailed = capture
                                    .as_ref()
                                    .and_then(Router::fault)
                                    .unwrap_or_else(|| message.clone());
                                note_error(&format!(
                                    "diag session failed: {message} (detail: {detailed})"
                                ));
                                cancel_session(
                                    &mut machine,
                                    &mut session,
                                    &mut capture,
                                    &worker_sender,
                                    Some(&mut window),
                                    &voice_settings,
                                    &detailed,
                                );
                            }
                        }
                    },
                }
            }

            if let Some((session_id, result)) = session.as_mut().and_then(|live| {
                let job = live.template_job.as_mut()?.as_mut().ok()?;
                job.poll().map(|result| (live.session_id, result))
            }) {
                machine.handle(HotkeyEvent::Finalized { session_id });
                session = None;
                match result {
                    Ok(()) => window.set_status("已插入模板", false),
                    Err(error) => {
                        window.set_status("未能插入语音模板", false);
                        window.notify("未能插入语音模板", &error);
                    }
                }
            }
            if !quit
                && (ready || model_loading)
                && worker_failed(
                    worker_thread.is_finished(),
                    model_loading.then(|| worker_started.elapsed()),
                    finish_watch.elapsed(),
                )
            {
                ready = false;
                model_loading = false;
                silence_finish = None;
                cancel_session(
                    &mut machine,
                    &mut session,
                    &mut capture,
                    &worker_sender,
                    Some(&mut window),
                    &voice_settings,
                    "识别线程退出或超时",
                );
                drop(capture.take());
                finish_watch = FinishWatch::default();
                machine.reset_pressed();
                let notice = recovery.replace(
                    &mut worker_sender,
                    &mut worker_rx,
                    &mut worker_thread,
                    |tx| spawn_recognizer(server_model_dir.clone(), settings_path.clone(), tx),
                );
                if notice.0 {
                    worker_started = Instant::now();
                    model_loading = true;
                }
                notice.1.show(&mut window);
            }

            // gate63: corr_session_counter and pending_fixture_apply are
            // owned outside this per-round iteration (see declaration by
            // `session` above) so fixture registrations survive across
            // pump batches.
            while let Some(event) = silence_finish
                .take()
                .or_else(|| hotkey_events.try_recv().ok())
            {
                note(&format!("diag loop recv {event:?}"));
                if let HotkeyEvent::CorrFixture(expected_pid, expected_class, expected_focus_id) =
                    &event
                {
                    run_corr_fixture(
                        &mut session,
                        &settings_path,
                        &mut window,
                        &mut corr_session_counter,
                        *expected_pid,
                        expected_class.clone(),
                        expected_focus_id.clone(),
                        &mut pending_fixture_apply,
                        true,
                    );
                    continue;
                }
                if let HotkeyEvent::InsertDry(expected_pid, expected_class, expected_focus_id) =
                    &event
                {
                    // gate54: dry verification - full preflight, no write.
                    run_insert_dry(
                        &mut window,
                        *expected_pid,
                        expected_class.clone(),
                        expected_focus_id.clone(),
                    );
                    continue;
                }
                if let HotkeyEvent::InsertFixture(expected_pid, expected_class, expected_focus_id) =
                    &event
                {
                    // gate52: insert-only - same preflight and normal commit,
                    // no correction bar afterwards.
                    run_corr_fixture(
                        &mut session,
                        &settings_path,
                        &mut window,
                        &mut corr_session_counter,
                        *expected_pid,
                        expected_class.clone(),
                        expected_focus_id.clone(),
                        &mut pending_fixture_apply,
                        false,
                    );
                    continue;
                }
                if let HotkeyEvent::CorrApplyFixture = &event {
                    // gate61: deterministic preset apply for the pending
                    // synthetic fixture only (Debug control channel).
                    run_corr_apply_fixture(&mut pending_fixture_apply, &mut window);
                    continue;
                }
                let template = matches!(&event, HotkeyEvent::TemplateDown);
                let action =
                    machine.handle_with_mode(event, voice_settings.mode == DictationMode::Toggle);
                note(&format!("diag machine action {}", action_name(action)));
                match action {
                    Some(HotkeyAction::Start { session_id }) => {
                        correction_session = Some(session_id);
                        pending_correction = None;
                        window.correction_key(false);
                        note(&format!(
                            "diag start gate ready={ready} session={}",
                            session.is_some()
                        ));
                        if !ready || session.is_some() {
                            machine.handle(HotkeyEvent::Cancel);
                            if model_loading {
                                window.set_status("正在加载本地 X-ASR", false);
                                window.notify("正在加载语音模型", "模型就绪后，请再按一次听写键。");
                            } else if !ready {
                                window.notify(
                                    "听写尚不可用",
                                    "请查看托盘状态获取模型或按键监听错误。",
                                );
                            } else {
                                window
                                    .notify("正在处理上一段录音", "定稿完成后即可开始下一次听写。");
                            }
                            continue;
                        }
                        if template && voice_settings.snippets.is_empty() {
                            machine.handle(HotkeyEvent::Cancel);
                            window.set_status("请先在设置中添加语音模板", false);
                            continue;
                        }
                        let arm_started = Instant::now();
                        let recording_indicator =
                            crate::recording_indicator::RecordingIndicator::show(
                                voice_settings.recording_indicator,
                                voice_settings.recording_indicator_opacity,
                            )
                            .unwrap_or_else(|error| {
                                note_error(&format!("录音提示打开失败：{error}"));
                                None
                            });
                        let live_output = ld_core::settings_write::read_boolean_setting(
                            &settings_path,
                            "live_output",
                            true,
                        )
                        .unwrap_or_else(|error| {
                            note_error(&format!("实时上屏设置读取失败：{error}"));
                            false
                        });
                        note(&format!("diag live output: enabled={live_output}"));
                        if capture.as_ref().and_then(Router::stream_fault).is_some() {
                            capture = None;
                        }
                        let arm = (|| {
                            if capture.is_none() {
                                capture = Some(Router::start()?);
                            }
                            let microphone = capture.as_ref().expect("microphone just opened");
                            Ok::<_, String>((microphone.info(), microphone.arm()?))
                        })();
                        let (format, (packets, pre_roll_frames)) = match arm {
                            Ok(armed) => armed,
                            Err(error) => {
                                machine.handle(HotkeyEvent::Cancel);
                                note_error(&format!("diag start audio: {error}"));
                                window.set_status(&format!("麦克风不可用 · {error}"), false);
                                window.notify("麦克风不可用", &error);
                                continue;
                            }
                        };
                        let process_name =
                            win32::foreground_process_name(win32::foreground_window())
                                .unwrap_or_default();
                        if worker_sender
                            .send(WorkerCommand::Start {
                                #[cfg(test)]
                                probe: None,
                                session_id,
                                audio: packets,
                                origin: (!template).then(current_output_focus).flatten(),
                                input_rate: format.sample_rate,
                                channels: format.channels,
                                temporary: words.active(&process_name, Instant::now()),
                                context: if !template
                                    && ld_core::settings_write::read_boolean_setting(
                                        &settings_path,
                                        "context_hotwords",
                                        false,
                                    )
                                    .unwrap_or(false)
                                {
                                    crate::input::SafeEditTarget::open(session_id)
                                        .and_then(|mut t| t.verified_nearby_context(session_id))
                                        .unwrap_or_default()
                                } else {
                                    String::new()
                                },
                                process_name,
                                template,
                                pre_roll_frames,
                                silence_ms: (!template
                                    && voice_settings.mode == DictationMode::Toggle
                                    && !voice_settings.long_dictation
                                    && voice_settings.toggle_silence_auto_stop)
                                    .then_some(voice_settings.toggle_silence_ms),
                            })
                            .is_err()
                        {
                            if let Some(microphone) = capture.as_ref() {
                                microphone.disarm();
                            }
                            machine.handle(HotkeyEvent::Cancel);
                            window.notify("识别线程不可用", "请退出并重新启动 LocalDictation");
                            continue;
                        }
                        note(&format!("diag session start {session_id}"));
                        note(&format!(
                            "diag arm stage: armed total={}ms",
                            arm_started.elapsed().as_millis()
                        ));
                        session = Some(LiveSession {
                            session_id,
                            target: None,
                            template_job: None,
                            delivered_chars: 0,
                            latest_text: String::new(),
                            output_focus: None,
                            written: String::new(),
                            written_units: 0,
                            retry_preview: false,
                            preview_blocked: false,
                            live_output: live_output && !template,
                            template,
                            recording_indicator,
                            finalizing: false,
                            preview: StablePreview::new(),
                            started_at: Instant::now(),
                        });
                        let status = if template {
                            "正在听取模板口令".to_string()
                        } else {
                            format!("正在收听 · {}", voice_settings.hotkey.canonical())
                        };
                        window.set_status(&status, true);
                    }
                    Some(HotkeyAction::Finish { session_id }) => {
                        let should_finish = session
                            .as_ref()
                            .is_some_and(|live| live.session_id == session_id && !live.finalizing);
                        if should_finish {
                            if let Some(microphone) = capture.as_ref() {
                                microphone.disarm();
                            }
                            if let Some(message) = capture.as_ref().and_then(Router::fault) {
                                cancel_session(
                                    &mut machine,
                                    &mut session,
                                    &mut capture,
                                    &worker_sender,
                                    Some(&mut window),
                                    &voice_settings,
                                    &message,
                                );
                                continue;
                            }
                            match request_finish(&mut machine, &worker_sender, session_id) {
                                Ok(()) => {
                                    if let Some(live) = session.as_mut() {
                                        finish_watch.start(session_id);
                                        live.finalizing = true;
                                        live.recording_indicator = None;
                                        if live.template {
                                            live.template_job = Some(templates.arm(session_id));
                                        }
                                    }
                                    window.set_status("正在定稿", false);
                                }
                                Err(failure) => {
                                    let message = failure.message_for(session_id);
                                    cancel_session(
                                        &mut machine,
                                        &mut session,
                                        &mut capture,
                                        &worker_sender,
                                        Some(&mut window),
                                        &voice_settings,
                                        &message,
                                    );
                                }
                            }
                        }
                    }
                    Some(HotkeyAction::Cancel { session_id }) => {
                        if session
                            .as_ref()
                            .is_some_and(|live| live.session_id == session_id)
                        {
                            cancel_session(
                                &mut machine,
                                &mut session,
                                &mut capture,
                                &worker_sender,
                                Some(&mut window),
                                &voice_settings,
                                "听写已取消；已输入的预览文字保留",
                            );
                        }
                    }
                    None => {}
                }
            }
            // Keep recording responsive without polling an idle tray at 200 Hz.
            thread::sleep(pump_delay(session.is_none()));
        }

        cancel_session(
            &mut machine,
            &mut session,
            &mut capture,
            &worker_sender,
            None,
            &voice_settings,
            "",
        );
        drop(capture);
        let _ = worker_sender.send(WorkerCommand::Shutdown);
        drop(window);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !worker_thread.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if worker_thread.is_finished() {
            let _ = worker_thread.join();
        }
        if let Some(error) = loop_error {
            return Err(error);
        }
        Ok(())
    }

    fn spawn_settings_launcher(
        ui_sender: mpsc::Sender<UiEvent>,
        settings_path: PathBuf,
    ) -> Result<mpsc::SyncSender<()>, String> {
        let (sender, receiver) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("ld-settings-launcher".into())
            .spawn(move || {
                let mut settings_process = None;
                while receiver.recv().is_ok() {
                    let result = launch_settings_or_reuse(&mut settings_process, &settings_path);
                    if ui_sender
                        .send(UiEvent::SettingsLaunchFinished(result))
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|error| format!("无法启动设置启动线程：{error}"))?;
        Ok(sender)
    }

    fn launch_settings_or_reuse(
        settings_process: &mut Option<std::process::Child>,
        settings_path: &Path,
    ) -> Result<(), String> {
        if let Some(process) = settings_process.as_mut() {
            match process.try_wait() {
                Ok(None) => return Ok(()),
                Ok(Some(_)) => *settings_process = None,
                Err(error) => return Err(format!("无法检查设置进程状态：{error}")),
            }
        }
        *settings_process = Some(win32::launch_settings(settings_path)?);
        Ok(())
    }

    struct FinishSendFailure {
        cancelled_session_id: Option<u64>,
    }

    impl FinishSendFailure {
        fn message_for(&self, expected_session_id: u64) -> String {
            if self.cancelled_session_id == Some(expected_session_id) {
                "识别线程已退出；当前听写已取消".into()
            } else {
                "识别线程已退出；当前听写已停止，但会话状态异常，请重启应用".into()
            }
        }
    }

    fn request_finish(
        machine: &mut HoldHotkeyMachine,
        worker: &mpsc::Sender<WorkerCommand>,
        session_id: u64,
    ) -> Result<(), FinishSendFailure> {
        if worker.send(WorkerCommand::Finish { session_id }).is_ok() {
            return Ok(());
        }

        let cancelled_session_id = match machine.handle(HotkeyEvent::Cancel) {
            Some(HotkeyAction::Cancel { session_id }) => Some(session_id),
            _ => None,
        };
        Err(FinishSendFailure {
            cancelled_session_id,
        })
    }

    /// Shared with the settings window (`ld_core::settings_read::
    /// default_settings_path`) so both processes watch the same file.
    fn runtime_settings_path() -> PathBuf {
        ld_core::settings_read::default_settings_path()
    }

    fn load_runtime_profile(settings_path: &Path) -> Result<RuntimeProfile, String> {
        let (settings, manual_corrections) = read_runtime_settings(settings_path)?;
        let lexicon = LexiconDb::new(ld_core::lexicon_path(settings_path));
        RuntimeProfile::build(settings, &lexicon, &manual_corrections)
            .map_err(|error| format!("无法打开本地词库或建立识别配置：{error}"))
    }

    // All threads must rotate the same file handle and byte counter.
    static DEBUG_LOG: std::sync::LazyLock<ld_core::debug_log::DebugLog> =
        std::sync::LazyLock::new(|| ld_core::debug_log::DebugLog::open("ld-windows-debug.log"));

    thread_local! {
        /// Monotonic cancel counter: late worker errors are recorded against
        /// the generation that tore the session down (gate13b late-failed fix).
        static CANCEL_GENERATION: std::cell::Cell<u64> = std::cell::Cell::new(0);
    }

    /// Emit one diagnostic line: stdout/stderr as before, plus the debug-only
    /// file log. Release builds get file-logging no-ops, so shipped behaviour is
    /// unchanged; nothing here carries audio, transcripts or credentials.
    pub(crate) fn note(message: &str) {
        eprintln!("{message}");
        DEBUG_LOG.log("INFO", message);
    }

    pub(crate) fn note_error(message: &str) {
        eprintln!("{message}");
        DEBUG_LOG.log("ERROR", message);
    }

    fn action_name(action: Option<ld_core::hotkey::HotkeyAction>) -> &'static str {
        match action {
            Some(ld_core::hotkey::HotkeyAction::Start { .. }) => "Start",
            Some(ld_core::hotkey::HotkeyAction::Finish { .. }) => "Finish",
            Some(_) => "Other",
            None => "None",
        }
    }

    struct TrayMessage {
        status: String,
        notification: Option<(&'static str, &'static str)>,
    }

    impl TrayMessage {
        fn show(self, window: &mut NativeWindow) {
            window.set_status(&self.status, false);
            if let Some((title, body)) = self.notification {
                window.notify(title, body);
            }
        }
    }

    fn interruption(
        desktop_available: bool,
        finalizing: bool,
        elapsed: Duration,
    ) -> Option<&'static str> {
        if !desktop_available {
            Some("桌面已切换")
        } else if !finalizing && elapsed >= Duration::from_secs(30 * 60) {
            Some("录音达到 30 分钟上限")
        } else {
            None
        }
    }

    fn release_input(
        machine: &mut HoldHotkeyMachine,
        session: &mut Option<LiveSession>,
        capture: &mut Option<Router>,
        worker: &mpsc::Sender<WorkerCommand>,
        settings: &VoiceSettings,
        events: &Receiver<HotkeyEvent>,
        silence: &mut Option<HotkeyEvent>,
        reason: &'static str,
    ) -> TrayMessage {
        let interrupted = session.is_some();
        machine.reset_pressed();
        while events.try_recv().is_ok() {}
        *silence = None;
        cancel_session(machine, session, capture, worker, None, settings, reason);
        drop(capture.take());
        TrayMessage {
            status: ready_status(settings),
            notification: interrupted.then_some(("听写已取消", reason)),
        }
    }

    #[cfg(test)]
    fn test_live(session_id: u64, template: bool) -> LiveSession {
        LiveSession {
            session_id,
            target: None,
            template_job: None,
            delivered_chars: 0,
            latest_text: String::new(),
            output_focus: None,
            written: String::new(),
            written_units: 0,
            retry_preview: false,
            preview_blocked: false,
            live_output: false,
            template,
            recording_indicator: None,
            finalizing: false,
            preview: StablePreview::new(),
            started_at: Instant::now(),
        }
    }

    #[test]
    fn lost_input_releases_real_packet_router_and_rearms_all_modes() {
        assert_eq!(interruption(true, false, Duration::from_secs(1799)), None);
        assert_eq!(interruption(true, true, Duration::from_secs(1800)), None);
        for (desktop, elapsed) in [(false, 1), (true, 1800)] {
            for (toggle, template) in [(false, false), (true, false), (true, true)] {
                let mut machine = HoldHotkeyMachine::new();
                let mut settings = VoiceSettings::default();
                if toggle {
                    settings.mode = DictationMode::Toggle;
                }
                let event = if template {
                    HotkeyEvent::TemplateDown
                } else {
                    HotkeyEvent::TriggerDown
                };
                assert_eq!(
                    machine.handle_with_mode(event.clone(), toggle),
                    Some(HotkeyAction::Start { session_id: 1 })
                );
                let (router, audio) = Router::synthetic();
                let (packets, _) = router.arm().unwrap();
                audio.send(CapturePacket::new(vec![0.5; 320])).unwrap();
                assert_eq!(
                    packets
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap()
                        .0
                        .len(),
                    320
                );
                let mut capture = Some(router);
                let mut session = Some(test_live(1, template));
                let mut silence = Some(HotkeyEvent::FinishRecording { session_id: 1 });
                let (tx, rx) = mpsc::channel();
                let (q, events) = mpsc::channel();
                q.send(event.clone()).unwrap();
                let notice = release_input(
                    &mut machine,
                    &mut session,
                    &mut capture,
                    &tx,
                    &settings,
                    &events,
                    &mut silence,
                    interruption(desktop, false, Duration::from_secs(elapsed)).unwrap(),
                );
                assert!(notice.status.starts_with("待命"));
                assert_eq!(notice.notification.unwrap().0, "听写已取消");
                assert!(matches!(
                    rx.try_recv(),
                    Ok(WorkerCommand::Cancel { session_id: 1 })
                ));
                assert!(audio.send(CapturePacket::new(vec![0.2; 64])).is_err());
                assert!(matches!(
                    packets.try_recv(),
                    Err(TryRecvError::Disconnected)
                ));
                assert!(
                    capture.is_none()
                        && session.is_none()
                        && silence.is_none()
                        && events.try_recv().is_err()
                );
                assert_eq!(
                    machine.handle_with_mode(event, toggle),
                    Some(HotkeyAction::Start { session_id: 2 }),
                    "toggle={toggle} template={template}"
                );
            }
        }
    }

    fn cancel_session(
        machine: &mut HoldHotkeyMachine,
        session: &mut Option<LiveSession>,
        capture: &mut Option<Router>,
        worker: &mpsc::Sender<WorkerCommand>,
        mut window: Option<&mut NativeWindow>,
        settings: &VoiceSettings,
        message: &str,
    ) {
        let live_taken = session.take();
        let had_session = live_taken.is_some();
        let generation = CANCEL_GENERATION.with(|cell| {
            let next = cell.get() + 1;
            cell.set(next);
            next
        });
        note(&format!(
            "diag session cancel had_session={had_session} cancel_generation={generation} message={message}"
        ));
        if let Some(mut live) = live_taken {
            if let Some(target) = live.target.as_mut() {
                target.cancel();
            }
            let _ = machine.handle(HotkeyEvent::Cancel);
            // Tell the worker before closing the capture: a Cancel queued
            // while the audio channel is still alive lets the worker drop the
            // session quietly instead of waking on Disconnected.
            let _ = worker.send(WorkerCommand::Cancel {
                session_id: live.session_id,
            });
            if let Some(microphone) = capture.as_ref() {
                microphone.disarm();
            }
        }
        if let Some(window) = window.as_mut() {
            window.set_status(&ready_status(settings), false);
        }
    }

    // At startup and reload only server_enabled can opt into WS. Its
    // recognizer hands off raw text directly and has no desktop polish stage.
    pub(crate) fn server_port(settings: &VoiceSettings) -> Option<u16> {
        settings.server_enabled.then_some(settings.server_port)
    }

    fn ready_status(settings: &VoiceSettings) -> String {
        let key = settings.hotkey.canonical();
        match settings.mode {
            DictationMode::Hold => format!("待命 · 按住 {key} 说话"),
            DictationMode::Toggle => format!("待命 · 按 {key} 开始或停止"),
        }
    }

    #[derive(Default)]
    struct SettingsReload {
        // A missing file is a valid, distinct applied state.
        applied: Option<Option<SystemTime>>,
        warned: Option<(Option<SystemTime>, String)>,
    }
    impl SettingsReload {
        fn commit(&mut self, stamp: Option<SystemTime>) {
            self.applied = Some(stamp);
            self.warned = None;
        }
        fn needs_read(&self, stamp: Option<SystemTime>) -> bool {
            self.applied != Some(stamp)
        }
        fn warn_once(&mut self, stamp: Option<SystemTime>, error: &str) -> bool {
            if self
                .warned
                .as_ref()
                .is_some_and(|(seen, msg)| *seen == stamp && msg == error)
            {
                return false;
            }
            self.warned = Some((stamp, error.to_owned()));
            true
        }
    }

    #[test]
    fn failed_settings_version_keeps_retrying_without_notification_spam() {
        let mut state = SettingsReload::default();
        let t = Some(SystemTime::now());
        assert!(state.needs_read(None));
        assert!(state.warn_once(t, "read failure"));
        assert!(!state.warn_once(t, "read failure"));
        assert!(state.needs_read(t));
        assert!(state.warn_once(t, "hook unavailable"));
        assert!(state.needs_read(t));
        state.commit(t);
        assert!(!state.needs_read(t));
        assert!(state.needs_read(None));
        state.commit(None);
        assert!(!state.needs_read(None));
    }

    /// Apply settings between sessions. Hook changes follow the same idle boundary.
    fn reload_voice_settings_if_changed(
        settings_path: &Path,
        reload: &mut SettingsReload,
        current: &mut VoiceSettings,
        hook: &mut MouseHook,
        events: &mut Receiver<HotkeyEvent>,
        control_senders: &Arc<Mutex<Option<SyncSender<HotkeyEvent>>>>,
        window: &mut NativeWindow,
        ws_server: &mut Option<crate::ws_server::WsServerHandle>,
        server_model_dir: &Path,
    ) {
        let mtime = std::fs::metadata(settings_path)
            .ok()
            .and_then(|meta| meta.modified().ok());
        if !reload.needs_read(mtime) {
            return;
        }
        let next = match read_voice_settings(settings_path) {
            Ok(next) => next,
            Err(error) => {
                let message = error.to_string();
                if reload.warn_once(mtime, &message) {
                    window.notify("听写键配置错误", &message);
                }
                return;
            }
        };
        if next.hotkey != current.hotkey || next.snippet_hotkey != current.snippet_hotkey {
            let install = |settings: &VoiceSettings| {
                MouseHook::start_bindings(
                    &settings.hotkey,
                    settings.snippet_hotkey.as_ref(),
                    &DEBUG_LOG,
                )
            };
            // Register first. Keep the previous registration alive on failure.
            let (new_hook, receiver, control) = match install(&next) {
                Ok(ok) => ok,
                Err(error) => {
                    if reload.warn_once(mtime, &error) {
                        window.notify("听写键切换失败", &error);
                    }
                    return;
                }
            };
            hook.stop();
            *hook = new_hook;
            *events = receiver;
            if let Ok(mut guard) = control_senders.lock() {
                *guard = Some(control);
            }
        }
        // Server mode follows the same idle-apply boundary as the hooks:
        // start/stop/rebind the WebSocket server only between sessions.
        let desired_port = server_port(&next);
        crate::ws_server::reconfigure(ws_server, server_model_dir, desired_port);
        if let Some(server) = ws_server {
            server.set_idle_seconds(next.server_idle_seconds);
        }
        reload.commit(mtime);
        configure_word_keys(&next, window);
        *current = next;
        window.set_status(&ready_status(current), false);
    }

    fn configure_word_keys(settings: &VoiceSettings, window: &mut NativeWindow) {
        let conflict = settings.word_shortcuts && words::shortcut_conflict(settings);
        window.word_keys(settings.word_shortcuts && !conflict);
        if conflict {
            window.notify(
                "选词快捷键未启用",
                "听写键或模板键已占用 F5 至 F7 中的按键，请先更换。",
            );
        }
    }

    fn preview_target(
        session: &mut Option<LiveSession>,
        session_id: u64,
    ) -> Option<&mut LiveSession> {
        session
            .as_mut()
            .filter(|live| live.session_id == session_id && !live.finalizing && !live.template)
    }

    fn offer_preview(
        live: &mut LiveSession,
        formatted: &str,
        is_final: bool,
    ) -> Result<(), String> {
        if !is_final {
            formatted.clone_into(&mut live.latest_text);
        }
        if !is_final && (!live.live_output || live.preview_blocked) {
            return Ok(());
        }
        if is_final && live.preview_blocked {
            return Err("写入状态无法确认".into());
        }
        let formatted = undelivered_text(formatted, live.delivered_chars);
        let previous = if live.target.is_some() {
            live.preview.visible().to_string()
        } else {
            String::new()
        };
        let now = live.started_at.elapsed().as_secs_f64();
        if let Some(next) = live.preview.offer(formatted, now, is_final) {
            apply_preview(live, &previous, &next, is_final)?;
        } else if is_final {
            apply_preview(live, &previous, formatted, true)?;
        }
        Ok(())
    }

    /// Offer the post-final correction bar (Python `show_correction` with
    /// `post_final`): scan the finalized text for one unique near-homophone
    /// span and, when found, spawn `ld-settings --correction` with the init
    /// payload. Replies are handled by [`spawn_correction_session`].
    #[cfg(windows)]
    fn offer_post_final_correction(
        live: &mut LiveSession,
        text: &str,
        settings_path: &Path,
    ) -> Option<crate::input::PendingFixtureApply> {
        let profile = match load_runtime_profile(settings_path) {
            Ok(profile) => profile,
            Err(_) => return None,
        };
        let target = live.target.as_mut()?;
        let nearby = target
            .verified_nearby_context(live.session_id)
            .unwrap_or_default();
        let now_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_nanos() as i64)
            .unwrap_or_default();
        let suggestion = match ld_core::correction_protocol::find_post_final_suggestion(
            text, &nearby, &profile, now_ns, 24,
        ) {
            Some(suggestion) => suggestion,
            None => return None,
        };
        let (rel_start, rel_end) =
            ld_core::correction_protocol::wrong_span_utf16(text, &suggestion);
        // gate38: document coordinates via the target's write offset; a
        // relative span against a residual document rejected every correction.
        let Some((start, end)) = target.absolute_correction_span(rel_start, rel_end) else {
            note("diag correction bar: span unmappable (no write offset recorded)");
            return None;
        };
        let (active, control) = target.target_ids();
        // gate35: the keyboard tier's apply state is captured once, after the
        // commit write, and travels owned into the correction-bar thread.
        let apply_state = target.capture_apply_state();
        let rect = win32::correction_anchor(active, control);
        let init = ld_core::correction_protocol::CorrectionInit {
            wrong: suggestion.wrong.clone(),
            right: String::new(),
            candidates: suggestion.candidates.clone(),
            personal_terms: suggestion
                .candidates
                .iter()
                .filter(|term| profile.personal_terms().contains(term))
                .cloned()
                .collect(),
            notice: String::new(),
            replace_mode: "native".into(),
            title_prefix: "刚才".into(),
            hide_expand: true,
            auto_dismiss_ms: 4500,
            rect,
            has_rect: rect.is_some(),
        };
        let channel = spawn_correction_session(
            settings_path.to_path_buf(),
            init,
            control,
            start,
            end,
            suggestion.wrong.clone(),
            apply_state,
            win32::foreground_process_name(active).unwrap_or_default(),
            suggestion.nearby_tokens(),
            None,
        )?;
        note(&format!(
            "diag correction bar: offered wrong_len={} candidates={}",
            suggestion.wrong.chars().count(),
            suggestion.candidates.len()
        ));
        // gate61: only the fixture offer path registers this as pending;
        // real ASR callers discard the return value.
        Some(crate::input::PendingFixtureApply {
            view: ld_core::correction_protocol::FixturePendingApply {
                wrong: suggestion.wrong.clone(),
                preset_right: suggestion.candidates.first().cloned(),
            },
            inject_tx: channel.inject_tx,
            alive: channel.alive,
        })
    }

    /// Debug-only deterministic correction-bar acceptance entry (gate23,
    /// `--test-corr-fixture` over the control pipe). It bypasses ASR and the
    /// physical hotkey only: a standard Edit is focused, the fixed
    /// post-format fixture is committed through the production final-commit
    /// path (`offer_preview`), and the identical
    /// suggestion → spawn correction UI → IPC → apply/remember/cancel chain
    /// runs. It validates the correction pipeline and UI only, not ASR.
    /// Release builds never receive this event (the control channel itself is
    /// Debug-only), so release behaviour is unchanged.
    #[cfg(windows)]
    /// gate54: dry verification entry - runs the intended-target preflight
    /// and the child-focus verdicts without writing anything.
    fn run_insert_dry(
        window: &mut NativeWindow,
        expected_pid: Option<u32>,
        expected_class: Option<String>,
        expected_focus_id: Option<String>,
    ) {
        let foreground = win32::foreground_window();
        let observed_class = win32::window_class(foreground).ok();
        let observed_pid = win32::window_process_id(foreground);
        let preflight = ld_core::text_commit_plan::fixture_preflight_verdict(
            expected_class.as_deref(),
            expected_pid,
            foreground == 0,
            observed_class.as_deref(),
            observed_pid,
        );
        note(&format!(
            "diag insert dry preflight: foreground={} class_match={} pid_match={} verdict={:?}",
            foreground != 0,
            match (&expected_class, &observed_class) {
                (Some(expected), Some(observed)) => expected == observed,
                (None, _) => true,
                _ => false,
            },
            match (expected_pid, observed_pid) {
                (Some(expected), Some(observed)) => expected == observed,
                (None, _) => true,
                _ => false,
            },
            preflight
        ));
        if preflight != ld_core::text_commit_plan::FixturePreflight::Proceed {
            note_error("diag insert dry: preflight stop");
            window.set_status("只读预检 · 前台目标与期望不符或不可确认", false);
            return;
        }
        let focused_identity = ld_windows::uia_metadata::focused_identity(foreground as isize);
        note(&ld_windows::uia_metadata::format_focus_probe(
            &focused_identity.probe,
        ));
        let child_verdict = ld_core::text_commit_plan::child_focus_verdict(
            expected_focus_id.as_deref(),
            focused_identity.automation_id.as_deref(),
        );
        note(&format!(
            "diag insert dry child focus: expected_present={} actual_present={} verdict={:?}",
            expected_focus_id.is_some(),
            focused_identity.automation_id.is_some(),
            child_verdict
        ));
        window.set_status(
            match child_verdict {
                ld_core::text_commit_plan::ChildFocusVerdict::Proceed => {
                    "只读预检 · 目标与子控件焦点均与期望相符（未写入）"
                }
                ld_core::text_commit_plan::ChildFocusVerdict::Skip => {
                    "只读预检 · 目标相符（无子控件期望）"
                }
                ld_core::text_commit_plan::ChildFocusVerdict::Mismatch => {
                    "只读预检 · 子控件焦点与期望不符（未写入）"
                }
            },
            false,
        );
    }

    /// gate61: Debug-only deterministic apply for the pending synthetic
    /// fixture correction. The client verb carries no payload; the preset
    /// candidate and wrong text come from the pending entry registered at
    /// fixture-offer time, and the request line enters the same bar-session
    /// channel a UI click uses, so target/focus/selection proof, lexicon
    /// ordering (remember=false here), reply and close are unchanged.
    /// Every outcome consumes the pending entry: a duplicate request or a
    /// request after the bar session ended is refused loudly.
    fn run_corr_apply_fixture(
        state: &mut crate::input::CorrFixtureApplyState,
        window: &mut NativeWindow,
    ) {
        use ld_core::correction_protocol::FixtureApplyOutcome;
        let outcome = state.take_apply_line();
        note(&format!(
            "diag corr fixture apply: received outcome={}",
            outcome.name()
        ));
        match outcome {
            FixtureApplyOutcome::Forward(_) => {
                note("diag corr fixture apply: forwarded preset apply remember=false");
                window.set_status("纠错夹具确定性 Apply 已转发（仅应用）", false);
            }
            FixtureApplyOutcome::RefuseExpired => {
                note_error("diag corr fixture apply: refused expired (bar session ended)");
                window.set_status("纠错夹具 Apply 拒绝 · 纠错条会话已结束（过期请求）", false);
            }
            FixtureApplyOutcome::RefuseNoActiveFixture => {
                note_error("diag corr fixture apply: refused no active fixture");
                window.set_status("纠错夹具 Apply 拒绝 · 无活动纠错夹具", false);
            }
            FixtureApplyOutcome::RefuseNoPresetCandidate => {
                note_error("diag corr fixture apply: refused no preset candidate");
                window.set_status("纠错夹具 Apply 拒绝 · 无预置候选", false);
            }
        }
    }

    fn run_corr_fixture(
        session: &mut Option<LiveSession>,
        settings_path: &Path,
        window: &mut NativeWindow,
        corr_counter: &mut u64,
        expected_pid: Option<u32>,
        expected_class: Option<String>,
        expected_focus_id: Option<String>,
        pending_fixture: &mut crate::input::CorrFixtureApplyState,
        offer_correction: bool,
    ) {
        if session.is_some() {
            note_error("diag corr fixture: busy");
            window.set_status("纠错夹具未注入 · 上一会话未结束", false);
            window.notify("纠错夹具未注入", "上一会话尚未结束，请先完成或取消");
            return;
        }
        // gate63: a new fixture run supersedes any earlier pending entry,
        // even if this run then fails preflight - the old registration
        // must not remain actionable across fixture runs.
        pending_fixture.clear();
        // gate35: intended-target preflight before any SendInput. The
        // intended target must be confirmable: foreground zero or a pid/class
        // mismatch stops the fixture loudly instead of typing the test string
        // into whatever happens to hold the foreground (gate34 W3 round:
        // the text landed in the test terminal).
        let foreground = win32::foreground_window();
        let observed_class = win32::window_class(foreground).ok();
        let observed_pid = win32::window_process_id(foreground);
        let preflight = ld_core::text_commit_plan::fixture_preflight_verdict(
            expected_class.as_deref(),
            expected_pid,
            foreground == 0,
            observed_class.as_deref(),
            observed_pid,
        );
        note(&format!(
            "diag fixture preflight: foreground={} class_match={} pid_match={} verdict={:?}",
            foreground != 0,
            match (&expected_class, &observed_class) {
                (Some(expected), Some(observed)) => expected == observed,
                (None, _) => true,
                _ => false,
            },
            match (expected_pid, observed_pid) {
                (Some(expected), Some(observed)) => expected == observed,
                (None, _) => true,
                _ => false,
            },
            preflight
        ));
        match preflight {
            ld_core::text_commit_plan::FixturePreflight::Proceed => {}
            ld_core::text_commit_plan::FixturePreflight::StopForegroundUnavailable => {
                note_error("diag corr fixture: preflight stop foreground unavailable");
                window.set_status("纠错夹具未注入 · 前台窗口不可确认", false);
                window.notify("纠错夹具未注入", "前台窗口不可确认（foreground=0），已停止");
                return;
            }
            ld_core::text_commit_plan::FixturePreflight::StopTargetMismatch => {
                note_error("diag corr fixture: preflight stop target mismatch");
                window.set_status("纠错夹具未注入 · 前台目标与期望不符", false);
                window.notify("纠错夹具未注入", "前台目标与期望 HWND/PID/类不符，已停止");
                return;
            }
        }
        // gate49: child-focus precheck. The synthetic fixture compares the
        // intended sub-control (UIA AutomationId) against the real focused
        // element before any SendInput; a Chrome top-level class/pid cannot
        // tell an omnibox from a web field. Production dictation keeps
        // following the user's actual focus and is untouched.
        let focused_identity = ld_windows::uia_metadata::focused_identity(foreground as isize);
        note(&ld_windows::uia_metadata::format_focus_probe(
            &focused_identity.probe,
        ));
        let actual_focus_id = focused_identity.automation_id;
        let child_verdict = ld_core::text_commit_plan::child_focus_verdict(
            expected_focus_id.as_deref(),
            actual_focus_id.as_deref(),
        );
        note(&format!(
            "diag fixture child focus: expected_present={} actual_present={} id_matches_expected={} verdict={:?}",
            expected_focus_id.is_some(),
            actual_focus_id.is_some(),
            match (expected_focus_id.as_deref(), actual_focus_id.as_deref()) {
                (Some(expected), Some(actual)) => expected == actual,
                _ => false,
            },
            child_verdict
        ));
        if child_verdict == ld_core::text_commit_plan::ChildFocusVerdict::Mismatch {
            note_error("diag corr fixture: child focus mismatch");
            window.set_status("纠错夹具未注入 · 焦点子控件与期望不符", false);
            window.notify(
                "纠错夹具未注入",
                "焦点子控件（UIA AutomationId）与期望不符或不可核验，已停止",
            );
            return;
        }
        *corr_counter += 1;
        let target = match EditTarget::open(*corr_counter) {
            Ok(target) => target,
            Err(error) => {
                // Own pid in the line: with several ld-* instances alive the
                // control pipe is owned by the oldest one, and a stale
                // instance answering the fixture is otherwise indistinguishable
                // from the current build refusing the target (gate28b W3 round).
                note_error(&format!(
                    "diag corr fixture target: pid={} {error}",
                    std::process::id()
                ));
                window.set_status(&format!("纠错夹具未上屏 · {error}"), false);
                window.notify("纠错夹具未上屏", &error);
                return;
            }
        };
        let mut live = LiveSession {
            live_output: false,
            template: false,
            recording_indicator: None,
            session_id: *corr_counter,
            target: Some(target),
            template_job: None,
            delivered_chars: 0,
            latest_text: String::new(),
            output_focus: None,
            written: String::new(),
            written_units: 0,
            retry_preview: false,
            preview_blocked: false,
            finalizing: true,
            preview: StablePreview::new(),
            started_at: Instant::now(),
        };
        let text = ld_core::correction_protocol::CORR_FIXTURE_TEXT;
        if let Err(error) = offer_preview(&mut live, text, true) {
            note_error(&format!("diag corr fixture commit: {error}"));
            window.set_status(&format!("纠错夹具未上屏 · {error}"), false);
            window.notify("纠错夹具未上屏", &error);
            return;
        }
        // Length only: the fixture text itself never reaches the log.
        // gate35: `injected_len` is the requested/injected length; the
        // read-back provenance states whether the document was verified, so
        // an injected length never reads as a verified success.
        note(&format!(
            "diag corr fixture: injected_len={} readback={}",
            text.chars().count(),
            live.target
                .as_ref()
                .expect("fixture target")
                .readback_provenance()
        ));
        if offer_correction {
            if let Some(registered) = offer_post_final_correction(&mut live, text, settings_path) {
                note("diag corr fixture: pending preset apply registered");
                pending_fixture.register(registered);
            }
            *session = None;
            window.set_status("待命 · 纠错夹具已注入（仅验证纠错管线，非 ASR）", false);
        } else {
            *session = None;
            window.set_status("待命 · 仅插入夹具已注入（无纠错条、无播种）", false);
        }
    }

    /// Run one correction bar process: write the init payload to its stdin,
    /// read request lines from its stdout and answer with apply/remember/
    /// suggest replies. The document replacement goes through the raw control
    /// handle. Remembering stores a reading and local context tokens.
    #[cfg(windows)]
    fn spawn_correction_session(
        settings_path: PathBuf,
        init: ld_core::correction_protocol::CorrectionInit,
        control: isize,
        start: usize,
        end: usize,
        expected_wrong: String,
        apply_state: Option<crate::input::KeyboardApplyState>,
        app_id: String,
        nearby: Vec<String>,
        verified_document: Option<(u32, String)>,
    ) -> Option<crate::input::CorrInjectChannel> {
        use std::io::{BufRead, Write};
        use std::process::{Command, Stdio};

        let settings_exe = match win32::settings_executable() {
            Ok(path) => path,
            Err(error) => {
                note(&format!("diag correction bar: spawn failed {error}"));
                return None;
            }
        };
        let Ok(mut child) = Command::new(&settings_exe)
            .arg("--correction")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            note("diag correction bar: spawn failed (process)");
            return None;
        };
        let Some(mut stdin) = child.stdin.take() else {
            note("diag correction bar: spawn failed (stdin)");
            return None;
        };
        let offered = init.candidates.first().cloned();
        let owner = win32::window_process_id(control);
        let Ok(payload) = serde_json::to_string(&init) else {
            return None;
        };
        if writeln!(stdin, "{payload}").is_err() {
            note("diag correction bar: init write failed");
            return None;
        }
        let Some(stdout) = child.stdout.take() else {
            return None;
        };
        let reader = std::io::BufReader::new(stdout);
        // The bar is a child process: its pid identifies the foreground
        // window while the bar is open, for the bounded diagnostics below.
        let bar_pid = child.id();
        // gate61: the bar's stdout lines and synthetic fixture-apply lines
        // converge on one channel consumed by the same request loop below,
        // so a deterministic apply takes the identical parse/apply/reply
        // chain as a bar click. EOF on the bar stdout clears liveness.
        let (line_tx, line_rx) = std::sync::mpsc::channel::<String>();
        let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let forward_alive = std::sync::Arc::clone(&alive);
        let forward_tx = line_tx.clone();
        std::thread::spawn(move || {
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if forward_tx.send(line).is_err() {
                    break;
                }
            }
            forward_alive.store(false, std::sync::atomic::Ordering::SeqCst);
            // Wake even if another debug sender still owns a channel clone.
            // EOF is not a user rejection and must not train the dictionary.
            let _ = forward_tx.send(String::new());
        });
        let thread_alive = std::sync::Arc::clone(&alive);
        std::thread::spawn(move || {
            let profile = load_runtime_profile(&settings_path).ok();
            let db = ld_core::lexicon_store::LexiconDb::new(ld_core::lexicon_store::lexicon_path(
                &settings_path,
            ));
            let can_learn = || {
                ld_core::settings_write::read_learning_enabled(&settings_path).unwrap_or(false)
                    && !db.is_app_history_disabled(&app_id).unwrap_or(true)
            };
            let remember_pair = |wrong: &str, right: &str| {
                let tokens = if wrong == expected_wrong {
                    nearby.as_slice()
                } else {
                    &[]
                };
                db.remember_reading(wrong, right, &app_id, tokens)
            };
            while let Ok(line) = line_rx.recv() {
                if line.is_empty() && !thread_alive.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                let request =
                    match ld_core::correction_protocol::parse_correction_request(line.trim()) {
                        Ok(request) => request,
                        Err(_) => continue,
                    };
                use ld_core::correction_protocol::CorrectionRequest;
                let action_name = match &request {
                    CorrectionRequest::Expand => "expand",
                    CorrectionRequest::Cancel => "cancel",
                    CorrectionRequest::Suggest { .. } => "suggest",
                    CorrectionRequest::RememberOnly { .. } => "remember_only",
                    CorrectionRequest::Apply { .. } => "apply",
                    CorrectionRequest::InvalidPair { .. } => "invalid_pair",
                    CorrectionRequest::Unknown => "unknown",
                };
                // Bounded diagnostics: action name, who holds the foreground
                // (the target's top-level window, the correction bar, or
                // something else such as an overlay), and the outcome of each
                // side effect. Names, booleans and fixed messages only - no
                // fixture text, transcript or lexicon content reaches the log.
                // `target_foreground` compares the target's top-level root,
                // because GetForegroundWindow is top-level while the target is
                // an Edit child control.
                let target_root = win32::top_level_root(control);
                let foreground = win32::foreground_window();
                let foreground_pid = win32::window_process_id(foreground);
                note(&format!(
                    "diag corr action: {action_name} target_foreground={} foreground_is_bar={} foreground_is_other={}",
                    foreground == target_root,
                    foreground_pid == Some(bar_pid),
                    foreground != target_root && foreground_pid != Some(bar_pid),
                ));
                let reply = match request {
                    CorrectionRequest::Apply {
                        wrong,
                        right,
                        remember,
                    } => {
                        // gate35: the mechanism follows the verified tier.
                        // Native keeps the strict control-message path; the
                        // keyboard tier proves the span through identity,
                        // focus restore and the own written fragment, and
                        // never sends EM_* messages to the opaque handle.
                        let applied: Result<(), String> = match &apply_state {
                            Some(state) => crate::input::apply_keyboard_span(
                                state,
                                start,
                                end,
                                &right,
                                &expected_wrong,
                            )
                            .map(|_provenance| ()),
                            None if owner.is_none()
                                || win32::window_process_id(control) != owner
                                || wrong != expected_wrong
                                || verified_document.as_ref().is_some_and(|(pid, text)| {
                                    owner != Some(*pid)
                                        || !can_learn()
                                        || crate::input::is_native_password_edit(control)
                                        || !crate::input::read_document(control).is_ok_and(
                                            |document| {
                                                document.iter().copied().eq(text.encode_utf16())
                                            },
                                        )
                                }) =>
                            {
                                Err("纠错目标已变化".into())
                            }
                            None => crate::input::replace_span_via_control(
                                control,
                                start,
                                end,
                                &right,
                                &expected_wrong,
                            ),
                        };
                        note(&format!(
                            "diag corr replace: {}",
                            match &applied {
                                Ok(()) => "ok".to_string(),
                                Err(error) => format!("failed {error}"),
                            }
                        ));
                        // Python `personalization.remember` raises when
                        // personal learning is paused; mirror that as an
                        // error reply instead of a silent skip. Python also
                        // writes the lexicon only after the replacement
                        // succeeded; [`ld_core::correction_protocol::
                        // apply_decision`] pins that ordering.
                        let learning_on = can_learn();
                        let confirmed = if remember && applied.is_ok() && learning_on {
                            match remember_pair(&wrong, &right) {
                                Ok(()) => Ok(()),
                                Err(error) => Err(error.to_string()),
                            }
                        } else {
                            Ok(())
                        };
                        note(&format!(
                            "diag corr remember: {}",
                            if !remember {
                                "not requested"
                            } else if !applied.is_ok() {
                                "skipped (replace failed)"
                            } else if !learning_on {
                                "paused"
                            } else if confirmed.is_ok() {
                                "ok"
                            } else {
                                "failed"
                            }
                        ));
                        let (error, close) = ld_core::correction_protocol::apply_decision(
                            remember,
                            applied,
                            learning_on,
                            confirmed,
                        );
                        note(&format!(
                            "diag corr reply: action=apply_result close={close}"
                        ));
                        serde_json::json!({"action": "apply_result", "error": error, "close": close})
                            .to_string()
                    }
                    CorrectionRequest::InvalidPair { .. } => {
                        note("diag corr reply: action=apply_result close=false");
                        serde_json::json!({
                            "action": "apply_result",
                            "error": "原词和正确词都要填写，且内容不能相同。",
                            "close": false,
                        })
                        .to_string()
                    }
                    CorrectionRequest::RememberOnly { wrong, right } => {
                        let learning_on = can_learn();
                        let error = if learning_on {
                            match remember_pair(&wrong, &right) {
                                Ok(()) => String::new(),
                                Err(error) => error.to_string(),
                            }
                        } else {
                            "本地学习已暂停，未写入个人词库".to_string()
                        };
                        serde_json::json!({"action": "apply_result", "error": error, "close": true})
                            .to_string()
                    }
                    CorrectionRequest::Suggest { wrong } => {
                        let candidates = profile
                            .as_ref()
                            .map(|profile| profile.suggestions(&wrong, "", now_ns_for_bar()))
                            .unwrap_or_default();
                        serde_json::json!({"action": "suggest_reply", "candidates": candidates})
                            .to_string()
                    }
                    CorrectionRequest::Cancel | CorrectionRequest::Expand => {
                        if matches!(request, CorrectionRequest::Cancel) && can_learn() {
                            if let Some(term) = &offered {
                                let _ = db.record_candidate_ignore(
                                    term,
                                    &app_id,
                                    "correction-bar",
                                    None,
                                );
                            }
                        }
                        serde_json::json!({"action":"apply_result","error":"","close":true})
                            .to_string()
                    }
                    CorrectionRequest::Unknown => continue,
                };
                if writeln!(stdin, "{reply}").is_err() {
                    break;
                }
                let _ = stdin.flush();
            }
            thread_alive.store(false, std::sync::atomic::Ordering::SeqCst);
            let _ = child.wait();
        });
        Some(crate::input::CorrInjectChannel {
            inject_tx: line_tx,
            alive,
        })
    }

    #[cfg(windows)]
    fn now_ns_for_bar() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_nanos() as i64)
            .unwrap_or_default()
    }

    fn flush_due_preview(live: &mut LiveSession) -> Result<(), String> {
        if !live.live_output || live.preview_blocked {
            return Ok(());
        }
        let now = live.started_at.elapsed().as_secs_f64();
        // A stable tick has no work. Retry only a transient input guard,
        // never recompare cumulative text just because 50 ms passed.
        if let Some(next) = live.preview.flush(now) {
            apply_preview(live, "", &next, false)?;
        } else if live.retry_preview {
            let next = live.preview.visible().to_string();
            apply_preview(live, "", &next, false)?;
        }
        Ok(())
    }

    fn validate_revision(next: &str, remove: usize) -> Result<(), String> {
        if next.encode_utf16().take(4097).count() > 4096 {
            return Err("听写超过 4096 个 UTF-16 单元，请分段输入".into());
        }
        if remove > 256 {
            return Err("需撤回的文字过长，已停止自动退格".into());
        }
        Ok(())
    }
    #[test]
    fn generic_writes_limit_utf16_and_backspaces() {
        assert!(validate_revision(&"😀".repeat(2048), 256).is_ok());
        assert!(validate_revision(&"😀".repeat(2049), 0).is_err());
        assert!(validate_revision("short", 257).is_err());
    }

    fn apply_preview(
        live: &mut LiveSession,
        previous: &str,
        next: &str,
        is_final: bool,
    ) -> Result<(), String> {
        // The correction fixture still exercises the verified write route.
        if let Some(target) = live.target.as_mut() {
            if is_final && !target.matches(live.session_id)? {
                return Err("松键后的输入焦点已变化".into());
            }
            if matches!(target, EditTarget::Native(_)) {
                ld_core::typing_delta(previous, next)
                    .map_err(|error| format!("{error}；已停止修改输入框"))?;
            }
            return target.replace_own_text(live.session_id, next, is_final);
        }

        live.retry_preview = false;
        let (remove, inserted, revised, units) =
            if let Some(delta) = ld_core::typing_delta::simple_append(&live.written, next) {
                let units = live.written_units + delta.encode_utf16().take(4097).count();
                if units > 4096 {
                    return Err("听写超过 4096 个 UTF-16 单元，请分段输入".into());
                }
                (0, std::borrow::Cow::Borrowed(delta), None, units)
            } else {
                let Ok((remove, inserted, normalized)) = ld_core::typing_delta(&live.written, next)
                else {
                    note("diag live delta skipped: unsafe Unicode suffix revision");
                    return Ok(());
                };
                validate_revision(next, remove)?;
                let units = normalized.encode_utf16().count();
                if units > 4096 {
                    return Err("听写超过 4096 个 UTF-16 单元，请分段输入".into());
                }
                (
                    remove,
                    std::borrow::Cow::Owned(inserted),
                    Some(normalized),
                    units,
                )
            };
        if remove == 0 && inserted.is_empty() {
            return Ok(());
        }
        let Some((focus, _)) = live.output_focus else {
            return Ok(());
        };
        if !is_final && (focus.focus == 0 || win32::pointer_button_down()) {
            live.retry_preview = true;
            return Ok(());
        }
        if win32::modifier_key_down() {
            live.retry_preview = !is_final;
            return if is_final {
                Err("检测到组合键，已停止上屏".into())
            } else {
                Ok(())
            };
        }
        if crate::input::is_native_password_edit(focus.focus) {
            return Ok(());
        }
        if current_output_focus() != live.output_focus {
            return Ok(());
        }
        let text: Vec<u16> = inserted.encode_utf16().collect();
        win32::send_unicode_backspaces_then(remove, &text)?;
        if let Some(normalized) = revised {
            live.written = normalized;
        } else {
            live.written.push_str(&inserted);
        }
        live.written_units = units;
        Ok(())
    }

    // A local cancel cannot prove that the recognizer left native finish().
    // Keep the oldest outstanding deadline until its worker replies.
    #[derive(Default)]
    struct FinishWatch(std::collections::VecDeque<(u64, Instant)>);
    impl FinishWatch {
        fn start(&mut self, id: u64) {
            self.0.push_back((id, Instant::now()));
        }
        fn elapsed(&self) -> Option<Duration> {
            self.0.front().map(|(_, when)| when.elapsed())
        }
        fn acknowledge(&mut self, event: &WorkerEvent) {
            match event {
                WorkerEvent::Finalized { session_id, .. }
                | WorkerEvent::Cancelled { session_id }
                | WorkerEvent::Failed { session_id, .. } => {
                    self.0.retain(|(id, _)| id != session_id)
                }
                _ => {}
            }
        }
    }

    fn worker_ready(settings: &VoiceSettings) -> TrayMessage {
        TrayMessage {
            status: ready_status(settings),
            notification: None,
        }
    }

    #[derive(Default)]
    struct WorkerRecovery {
        retired: Option<JoinHandle<()>>,
        restarted: Option<Instant>,
    }

    impl WorkerRecovery {
        fn replace(
            &mut self,
            commands: &mut mpsc::Sender<WorkerCommand>,
            replies: &mut Receiver<UiEvent>,
            thread: &mut JoinHandle<()>,
            spawn: impl FnOnce(mpsc::Sender<UiEvent>) -> (mpsc::Sender<WorkerCommand>, JoinHandle<()>),
        ) -> (bool, TrayMessage) {
            let _ = commands.send(WorkerCommand::Shutdown);
            let (tx, rx) = mpsc::channel();
            *replies = rx;
            if self.retired.as_ref().is_some_and(|h| !h.is_finished())
                || self
                    .restarted
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
            {
                return (
                    false,
                    TrayMessage {
                        status: "识别不可用，请重新启动".into(),
                        notification: Some(("识别恢复失败", "请重新启动应用。")),
                    },
                );
            }
            let (sender, handle) = spawn(tx);
            self.retired = Some(std::mem::replace(thread, handle));
            *commands = sender;
            self.restarted = Some(Instant::now());
            (
                true,
                TrayMessage {
                    status: "正在重新加载本地 X-ASR".into(),
                    notification: Some(("识别异常", "已取消本次录音，正在重新加载模型。")),
                },
            )
        }
    }

    #[test]
    fn cancel_during_stalled_finish_still_requires_matching_reply() {
        let mut watch = FinishWatch::default();
        watch.start(1);
        watch.0.front_mut().unwrap().1 -= Duration::from_secs(11);
        watch.start(2);
        watch.acknowledge(&WorkerEvent::Cancelled { session_id: 2 });
        assert!(worker_failed(false, None, watch.elapsed()));
        watch.acknowledge(&WorkerEvent::Cancelled { session_id: 1 });
        assert_eq!(watch.elapsed(), None);
    }

    #[test]
    #[ignore = "requires a real model and runtime DLLs"]
    fn recognizer_fault_restarts_into_real_wav_and_tray_ready() {
        let dir = PathBuf::from(std::env::var("LD_MODEL_DIR").unwrap());
        let wav = ld_core::load_wav(&dir.join("test_wavs").join("0.wav")).unwrap();
        for panic in [true, false] {
            let mut recovery = WorkerRecovery::default();
            let mut machine = HoldHotkeyMachine::new();
            assert!(matches!(
                machine.handle(HotkeyEvent::TriggerDown),
                Some(HotkeyAction::Start { session_id: 1 })
            ));
            machine.handle(HotkeyEvent::TriggerUp);
            let mut session = Some(test_live(1, false));
            session.as_mut().unwrap().finalizing = true;
            let (old, mut replies) = mpsc::channel();
            let (mut commands, _pending) = mpsc::channel();
            let (resume, blocked) = mpsc::channel();
            let mut worker = thread::spawn(move || {
                if panic {
                    panic!("intentional recognizer fault")
                }
                blocked.recv().unwrap();
                assert!(old.send(UiEvent::Worker(WorkerEvent::Ready)).is_err());
            });
            if panic {
                while !worker.is_finished() {
                    thread::yield_now();
                }
            }
            assert!(worker_failed(
                worker.is_finished(),
                None,
                (!panic).then_some(Duration::from_secs(10))
            ));
            let settings = VoiceSettings::default();
            cancel_session(
                &mut machine,
                &mut session,
                &mut None,
                &commands,
                None,
                &settings,
                "fault",
            );
            let runtime = std::env::temp_dir().join(ld_core::utterance_store::next_uuid_hex());
            std::fs::create_dir_all(&runtime).unwrap();
            std::fs::write(runtime.join("settings.toml"), "learning_enabled = false\n").unwrap();
            let (reloading, notice) =
                recovery.replace(&mut commands, &mut replies, &mut worker, |tx| {
                    spawn_recognizer(dir.clone(), runtime.join("settings.toml"), tx)
                });
            assert!(reloading && notice.status.contains("重新加载"));
            assert_eq!(notice.notification.unwrap().0, "识别异常");
            if !panic {
                resume.send(()).unwrap();
            }
            assert_eq!(recovery.retired.take().unwrap().join().is_err(), panic);
            assert!(matches!(
                replies.recv_timeout(Duration::from_secs(60)),
                Ok(UiEvent::Worker(WorkerEvent::Ready))
            ));
            assert!(worker_ready(&settings).status.starts_with("待命"));
            assert_eq!(
                machine.handle(HotkeyEvent::TriggerDown),
                Some(HotkeyAction::Start { session_id: 2 })
            );
            let (send, recv) = mpsc::channel();
            commands
                .send(WorkerCommand::Start {
                    origin: None,
                    probe: None,
                    session_id: 2,
                    audio: recv,
                    input_rate: 16000,
                    channels: 1,
                    context: String::new(),
                    temporary: vec![],
                    process_name: String::new(),
                    template: false,
                    silence_ms: None,
                    pre_roll_frames: 0,
                })
                .unwrap();
            for block in wav.samples.chunks(733) {
                send.send(CapturePacket::new(
                    block.iter().map(|x| *x as f32 / 32768.0).collect(),
                ))
                .unwrap();
            }
            machine.handle(HotkeyEvent::TriggerUp);
            request_finish(&mut machine, &commands, 2).ok().unwrap();
            drop(send);
            loop {
                match replies.recv_timeout(Duration::from_secs(30)).unwrap() {
                    UiEvent::Worker(WorkerEvent::Finalized {
                        session_id: 2,
                        raw_text,
                        ..
                    }) => {
                        assert!(!raw_text.is_empty());
                        break;
                    }
                    UiEvent::Worker(WorkerEvent::Failed { message, .. }) => panic!("{message}"),
                    _ => {}
                }
            }
            commands.send(WorkerCommand::Shutdown).unwrap();
            worker.join().unwrap();
            std::fs::remove_dir_all(runtime).unwrap();
        }
    }

    fn worker_failed(exited: bool, loading: Option<Duration>, finishing: Option<Duration>) -> bool {
        exited
            || loading.is_some_and(|d| d >= Duration::from_secs(60))
            || finishing.is_some_and(|d| d >= Duration::from_secs(10))
    }

    #[test]
    fn panic_or_stalled_finish_retires_queue_and_allows_next_session() {
        let worker = thread::spawn(|| panic!("injected worker failure"));
        while !worker.is_finished() {
            thread::yield_now();
        }
        assert!(worker_failed(worker.is_finished(), None, None));
        assert!(worker.join().is_err());
        assert!(worker_failed(false, Some(Duration::from_secs(60)), None));
        assert!(!worker_failed(
            false,
            None,
            Some(Duration::from_millis(9999))
        ));
        let (old_tx, old_rx) = mpsc::channel();
        let (resume, blocked) = mpsc::channel();
        let stuck = thread::spawn(move || {
            blocked.recv().unwrap();
            old_tx.send(UiEvent::Worker(WorkerEvent::Ready)).is_err()
        });
        let mut machine = HoldHotkeyMachine::new();
        machine.handle(HotkeyEvent::TriggerDown);
        machine.handle(HotkeyEvent::TriggerUp);
        assert!(worker_failed(
            stuck.is_finished(),
            None,
            Some(Duration::from_secs(10))
        ));
        machine.handle(HotkeyEvent::Cancel);
        drop(old_rx);
        resume.send(()).unwrap();
        assert!(stuck.join().unwrap());
        assert!(matches!(
            machine.handle(HotkeyEvent::TriggerDown),
            Some(HotkeyAction::Start { session_id: 2 })
        ));
    }

    fn spawn_recognizer(
        model_dir: PathBuf,
        settings_path: PathBuf,
        ui: mpsc::Sender<UiEvent>,
    ) -> (mpsc::Sender<WorkerCommand>, JoinHandle<()>) {
        let (commands, command_rx) = mpsc::channel();
        let thread = thread::spawn(move || {
            note("diag worker thread started");
            let profile = match load_runtime_profile(&settings_path) {
                Ok(profile) => profile,
                Err(error) => {
                    let _ = ui.send(UiEvent::Worker(WorkerEvent::StartupFailed(error)));
                    return;
                }
            };
            let model_dir_name = std::path::Path::new(&model_dir)
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "n/a".into());
            if profile.learning_enabled() {
                let db = profile.db();
                if let Err(error) = db.prune_stale_auto_hotwords(30, None) {
                    note_error(&format!("diag hotword maintenance failed: {error}"));
                }
                if let Err(error) = db.demote_stale_auto_rules(180, None) {
                    note_error(&format!("diag rule maintenance failed: {error}"));
                }
            }
            let vocab = if model_dir.join("bpe.model").is_file() {
                let result = (|| -> Result<PathBuf, String> {
                    let bytes =
                        std::fs::read(model_dir.join("bpe.model")).map_err(|e| e.to_string())?;
                    let contents =
                        ld_core::bpe_vocab::generate(&bytes).map_err(|e| e.to_string())?;
                    let file = std::env::temp_dir().join(format!(
                        "ld-{}.vocab",
                        ld_core::utterance_store::next_uuid_hex()
                    ));
                    std::fs::write(&file, contents).map_err(|e| e.to_string())?;
                    Ok(file)
                })();
                match result {
                    Ok(file) => Some(file),
                    Err(e) => {
                        let _ = ui.send(UiEvent::Worker(WorkerEvent::StartupFailed(e)));
                        return;
                    }
                }
            } else {
                note_error("diag bpe.model missing; hotword decoder unavailable");
                None
            };
            let result = XasrEngine::new(&EngineConfig {
                model_dir,
                threads: DEFAULT_THREADS,
                hotwords_score: profile
                    .engine_key()
                    .map(|score| score as f32)
                    .unwrap_or(DEFAULT_HOTWORD_SCORE),
                bpe_vocab: vocab.clone(),
            });
            if let Some(path) = vocab {
                let _ = std::fs::remove_file(path);
            }
            let engine = match result {
                Ok(engine) => engine,
                Err(error) => {
                    let _ = ui.send(UiEvent::Worker(WorkerEvent::StartupFailed(
                        error.to_string(),
                    )));
                    return;
                }
            };
            let _ = ui.send(UiEvent::Worker(WorkerEvent::Ready));
            recognizer_loop(
                engine,
                profile,
                command_rx,
                ui,
                model_dir_name,
                &settings_path,
            );
        });
        (commands, thread)
    }

    fn recognizer_loop(
        engine: XasrEngine,
        mut profile: RuntimeProfile,
        commands: Receiver<WorkerCommand>,
        ui: mpsc::Sender<UiEvent>,
        model_dir_name: String,
        settings_path: &Path,
    ) {
        let mut active: Option<ActiveDecode<'_>> = None;
        let mut deferred_command: Option<WorkerCommand> = None;
        let mut edit_watch: Option<EditWatchRecord> = None;
        let mut pending_read = None;
        let mut warned_vad = false;
        let mut rolling_context = RollingContext::new();
        let mut pending_final_acceptance = None;
        let mut accepted_watch_session = None;
        loop {
            if active.is_none() {
                let command = match deferred_command.take() {
                    Some(command) => Ok(command),
                    None => commands.recv_timeout(WATCH_TICK),
                };
                let command = match command {
                    Err(RecvTimeoutError::Timeout) => {
                        check_edit_watch(
                            settings_path,
                            &mut edit_watch,
                            &profile,
                            &mut pending_read,
                        );
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => Err(mpsc::RecvError),
                    Ok(command) => Ok(command),
                };
                match command {
                    Ok(WorkerCommand::Start {
                        #[cfg(test)]
                        probe,
                        session_id,
                        audio,
                        origin,
                        input_rate,
                        channels,
                        context,
                        temporary,
                        process_name,
                        template,
                        silence_ms,
                        pre_roll_frames,
                    }) => match MonoResampler::new(input_rate) {
                        Ok(resampler) if channels > 0 => {
                            edit_watch = None;
                            accepted_watch_session = None;
                            pending_final_acceptance = None;
                            if !template {
                                match load_runtime_profile(settings_path) {
                                    Ok(next) => profile = next,
                                    Err(error) => {
                                        let _ = ui.send(UiEvent::Worker(WorkerEvent::Failed {
                                            session_id,
                                            message: error,
                                        }));
                                        continue;
                                    }
                                }
                            }
                            let eligible = !template
                                && !process_name.is_empty()
                                && !profile
                                    .db()
                                    .is_app_history_disabled(&process_name)
                                    .unwrap_or(true);
                            let allowed = eligible && profile.learning_enabled();
                            rolling_context.select_application(allowed.then_some(&process_name));
                            let hotwords = if template {
                                Vec::new()
                            } else {
                                let temp = if eligible
                                    && !temporary.is_empty()
                                    && words::enabled(settings_path)
                                {
                                    &temporary[..]
                                } else {
                                    &[]
                                };
                                let recent = if allowed && profile.dynamic_words_enabled() {
                                    rolling_context.candidate_hint()
                                } else {
                                    String::new()
                                };
                                profile.desktop_terms(
                                    if eligible { &context } else { "" },
                                    &recent,
                                    &process_name,
                                    temp,
                                )
                            };
                            let long = !template
                                && ld_core::settings_write::read_boolean_setting(
                                    settings_path,
                                    "long_dictation",
                                    false,
                                )
                                .unwrap_or(false);
                            let silence_ms = if long { None } else { silence_ms };
                            let request_vad = long
                                || silence_ms.is_some()
                                    && !template
                                    && ld_core::settings_write::read_boolean_setting(
                                        settings_path,
                                        "speech_stop",
                                        false,
                                    )
                                    .unwrap_or(false);
                            let mut speech = None;
                            if request_vad {
                                speech = crate::silence_stop::load_detector();
                                if speech.is_none() && !warned_vad {
                                    let _ = ui.send(UiEvent::VadUnavailable);
                                }
                                warned_vad = speech.is_none();
                            } else {
                                warned_vad = false;
                            }
                            let mut stream = engine.open(&hotwords);
                            if long {
                                if let Some(detector) = speech.take() {
                                    stream = stream.with_natural_pauses(detector);
                                }
                            }
                            let stock_desktop = !template
                                && model_dir_name == ld_windows::model_path::MODEL_DIR_NAME;
                            let align_start = stock_desktop;
                            #[cfg(test)]
                            let align_start =
                                align_start && !probe.as_ref().is_some_and(|p| p.baseline_start);
                            if stock_desktop
                                && !ld_core::settings_write::read_boolean_setting(
                                    settings_path,
                                    "conservative_tail",
                                    false,
                                )
                                .unwrap_or(true)
                            {
                                stream = stream.with_desktop_tail();
                            }
                            let dictation = Dictation::new(stream);

                            #[cfg(test)]
                            let _ = ui.send(UiEvent::Worker(WorkerEvent::OpenedSession {
                                session_id,
                                hotwords: hotwords.clone(),
                                prepared: dictation.hotword_count(),
                            }));
                            note(&format!(
                                "diag worker session start: queue_capacity={} input_rate={} channels={} hotwords={} model_dir_name={}",
                                audio::AUDIO_QUEUE_CAPACITY,
                                input_rate,
                                channels,
                                dictation.hotword_count(),
                                model_dir_name,
                            ));
                            let capture = if cfg!(debug_assertions) {
                                match ld_core::wav_capture::capture_path_from(
                                    std::env::var("LD_CAPTURE_WAV").ok().as_deref(),
                                ) {
                                    None => None,
                                    Some(path) => {
                                        match ld_core::wav_capture::WavCapture::create(&path) {
                                            Ok(capture) => {
                                                note(&format!(
                                                    "diag capture wav: open path={}",
                                                    path.display()
                                                ));
                                                Some(capture)
                                            }
                                            Err(message) => {
                                                note_error(&format!(
                                                    "diag capture wav: refused path={} ({message})",
                                                    path.display()
                                                ));
                                                None
                                            }
                                        }
                                    }
                                }
                            } else {
                                None
                            };
                            active = Some(ActiveDecode {
                                #[cfg(test)]
                                probe,
                                session_id,
                                dictation,
                                origin,
                                repair: eligible && profile.speech_repair_enabled(),
                                pause: (eligible && profile.pause_precompute_enabled())
                                    .then(pause::Pause::default),
                                audio,
                                resampler,
                                channels,
                                pending: Vec::with_capacity(CHUNK_SAMPLES * 2),
                                startup_remaining: if align_start { STARTUP_SAMPLES } else { 0 },
                                template,
                                silence: silence_ms.map(|ms| {
                                    let gate = SilenceAutoStop::new(ms);
                                    match speech {
                                        Some(vad) => gate.with_speech(vad),
                                        None => gate,
                                    }
                                }),
                                silence_skip_samples: pre_roll_frames.saturating_mul(16_000)
                                    / input_rate as usize,
                                silent_auto_stop: false,
                                finalizing: false,
                                process_name,
                                consumed: 0,
                                started_at: Instant::now(),
                                capture,
                            });
                            #[cfg(test)]
                            if let Some(probe) =
                                active.as_mut().and_then(|item| item.probe.as_mut())
                            {
                                probe.opened();
                            }
                        }
                        Ok(_) => {
                            let _ = ui.send(UiEvent::Worker(WorkerEvent::Failed {
                                session_id,
                                message: "麦克风报告了无效声道数".into(),
                            }));
                        }
                        Err(message) => {
                            let _ = ui.send(UiEvent::Worker(WorkerEvent::Failed {
                                session_id,
                                message,
                            }));
                        }
                    },
                    Ok(command @ WorkerCommand::EditWatchArmed { .. }) => {
                        if let Some(next) = watch_for_accepted_session(
                            accepted_watch_session,
                            command,
                            Instant::now(),
                        ) {
                            edit_watch = Some(next);
                            accepted_watch_session = None;
                        }
                    }
                    Ok(WorkerCommand::FinalAccepted {
                        session_id,
                        formatted,
                    }) => {
                        if pending_final_acceptance != Some(session_id) {
                            continue;
                        }
                        pending_final_acceptance = None;
                        accepted_watch_session = Some(session_id);
                        if !rolling_context.application().is_some_and(|app| {
                            !profile.db().is_app_history_disabled(app).unwrap_or(true)
                        }) || !ld_core::settings_write::read_learning_enabled(settings_path)
                            .unwrap_or(false)
                        {
                            rolling_context.clear();
                            continue;
                        }
                        if formatted.is_empty() {
                            continue;
                        }
                        rolling_context.push_final(&formatted);
                        // Python touches matched hotword frequencies after a
                        // successful commit (windows.py `touch_matched_hotwords`).
                        let touched = profile.touch_matched_hotwords(&formatted);
                        if touched > 0 {
                            note(&format!("diag hotword touch: matched={touched}"));
                        }
                    }
                    Ok(WorkerCommand::Cancel { session_id }) => {
                        let _ = ui.send(UiEvent::Worker(WorkerEvent::Cancelled { session_id }));
                        if pending_final_acceptance == Some(session_id) {
                            pending_final_acceptance = None;
                        }
                    }
                    Ok(WorkerCommand::Shutdown) | Err(_) => return,
                    Ok(WorkerCommand::Finish { .. }) => {}
                }
                continue;
            }

            while let Ok(command) = commands.try_recv() {
                match command {
                    WorkerCommand::Cancel { session_id } => {
                        let _ = ui.send(UiEvent::Worker(WorkerEvent::Cancelled { session_id }));
                        if active
                            .as_ref()
                            .is_some_and(|item| item.session_id == session_id)
                        {
                            active = None;
                        }
                        if pending_final_acceptance == Some(session_id) {
                            pending_final_acceptance = None;
                        }
                    }
                    WorkerCommand::Finish { session_id } => {
                        if let Some(item) = active.as_mut() {
                            if item.session_id == session_id {
                                item.finalizing = true;
                                #[cfg(test)]
                                if let Some(probe) = &mut item.probe {
                                    probe.finish_received();
                                }
                            }
                        }
                    }
                    WorkerCommand::Shutdown => return,
                    // Delayed readback from a previous session.
                    WorkerCommand::EditWatchArmed { .. } => {}
                    start @ WorkerCommand::Start { .. } => {
                        deferred_command = Some(start);
                        break;
                    }
                    acceptance @ WorkerCommand::FinalAccepted { .. } => {
                        deferred_command = Some(acceptance);
                        break;
                    }
                }
            }

            if active.is_none() {
                continue;
            }

            let Some(item) = active.as_mut() else {
                continue;
            };
            let packet = if item.finalizing {
                match item.audio.try_recv() {
                    Ok(packet) => Some(packet),
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => None,
                }
            } else {
                match item.audio.recv_timeout(Duration::from_millis(20)) {
                    Ok(packet) => {
                        // Bounded consumption progress: the first packet
                        // proves the decoder sees audio; every 64 packets
                        // proves it keeps up. No transcript or audio content
                        // in these lines.
                        if item.consumed == 0 {
                            note(&format!(
                                "diag worker first packet: samples={} channels={}",
                                packet.0.len(),
                                item.channels
                            ));
                        }
                        item.consumed += 1;
                        if item.consumed % 64 == 0 {
                            note(&format!(
                                "diag worker progress: packets={} elapsed_ms={}",
                                item.consumed,
                                item.started_at.elapsed().as_millis(),
                            ));
                        }
                        Some(packet)
                    }
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => {
                        // Controlled-finish race: the main thread closes the
                        // capture before the queued Finish reaches this
                        // thread. Drain buffered audio and honour the pending
                        // command within a bounded grace window; only a
                        // genuinely missing command stays a loud failure
                        // (ld_windows::finish_flow).
                        match handle_stream_disconnect(
                            item,
                            &commands,
                            &ui,
                            &profile,
                            &rolling_context,
                            settings_path,
                        ) {
                            DisconnectOutcome::Closed => active = None,
                            DisconnectOutcome::Accepted(session_id) => {
                                pending_final_acceptance = Some(session_id);
                                active = None;
                            }
                        }
                        continue;
                    }
                }
            };

            if let Some(packet) = packet {
                let result = feed_packet(item, packet, &profile, &rolling_context, &ui);
                if let Err(message) = result {
                    let session_id = item.session_id;
                    let _ = ui.send(UiEvent::Worker(WorkerEvent::Failed {
                        session_id,
                        message,
                    }));
                    active = None;
                }
            } else if item.finalizing {
                let session_id = item.session_id;
                match finish_event(item, &profile, &rolling_context, settings_path) {
                    Ok(event) => {
                        if ui.send(UiEvent::Worker(event)).is_ok() && !item.template {
                            pending_final_acceptance = Some(session_id);
                        }
                    }
                    Err(message) => {
                        let _ = ui.send(UiEvent::Worker(WorkerEvent::Failed {
                            session_id,
                            message,
                        }));
                    }
                }
                active = None;
            }
        }
    }

    enum DisconnectOutcome {
        Closed,
        Accepted(u64),
    }

    /// Handles a capture-stream disconnect inside the recognizer: drains
    /// buffered audio, then resolves a queued Finish/Cancel within a bounded
    /// grace window so a controlled stop finalises as normal EOF instead of a
    /// generic failure, while a genuinely broken stream stays loud.
    fn handle_stream_disconnect(
        item: &mut ActiveDecode<'_>,
        commands: &mpsc::Receiver<WorkerCommand>,
        ui: &mpsc::Sender<UiEvent>,
        profile: &RuntimeProfile,
        rolling_context: &RollingContext,
        settings_path: &Path,
    ) -> DisconnectOutcome {
        let session_id = item.session_id;
        // Drain buffered audio first: a controlled finish may close the
        // sender while undecoded packets are still queued.
        while let Ok(packet) = item.audio.try_recv() {
            if let Err(message) = feed_packet(item, packet, profile, rolling_context, ui) {
                note(&format!("diag worker drain failed: {message}"));
                let _ = ui.send(UiEvent::Worker(WorkerEvent::Failed {
                    session_id,
                    message,
                }));
                return DisconnectOutcome::Closed;
            }
        }
        let deadline = Instant::now() + ld_windows::finish_flow::DISCONNECT_FINISH_GRACE;
        loop {
            let pending = match commands.try_recv() {
                Ok(WorkerCommand::Finish { session_id: queued }) => {
                    ld_windows::finish_flow::PendingCommand::Finish(queued)
                }
                Ok(WorkerCommand::Cancel { session_id: queued }) => {
                    let _ = ui.send(UiEvent::Worker(WorkerEvent::Cancelled {
                        session_id: queued,
                    }));
                    ld_windows::finish_flow::PendingCommand::Cancel(queued)
                }
                Ok(_) => ld_windows::finish_flow::PendingCommand::Other,
                Err(_) => ld_windows::finish_flow::PendingCommand::None,
            };
            match ld_windows::finish_flow::resolve_pending(
                pending,
                session_id,
                Instant::now() >= deadline,
            ) {
                ld_windows::finish_flow::DisconnectResolution::FinalizeNow => {
                    #[cfg(test)]
                    if let Some(probe) = &mut item.probe {
                        probe.finish_received();
                    }
                    note(&format!(
                        "diag worker disconnect resolved as finish: session {session_id}"
                    ));
                    match finish_event(item, profile, rolling_context, settings_path) {
                        Ok(event) => {
                            let _ = ui.send(UiEvent::Worker(event));
                            return if item.template {
                                DisconnectOutcome::Closed
                            } else {
                                DisconnectOutcome::Accepted(session_id)
                            };
                        }
                        Err(message) => {
                            let _ = ui.send(UiEvent::Worker(WorkerEvent::Failed {
                                session_id,
                                message,
                            }));
                            return DisconnectOutcome::Closed;
                        }
                    }
                }
                ld_windows::finish_flow::DisconnectResolution::CancelSilently => {
                    note(&format!(
                        "diag worker disconnect resolved as cancel: session {session_id}"
                    ));
                    return DisconnectOutcome::Closed;
                }
                ld_windows::finish_flow::DisconnectResolution::LoudFailure => {
                    note(&format!(
                        "diag worker disconnect without finish: session {session_id}"
                    ));
                    let _ = ui.send(UiEvent::Worker(WorkerEvent::Failed {
                        session_id,
                        message: "麦克风音频流意外断开".into(),
                    }));
                    return DisconnectOutcome::Closed;
                }
                ld_windows::finish_flow::DisconnectResolution::WaitMore => {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    fn feed_packet(
        active: &mut ActiveDecode<'_>,
        packet: CapturePacket,
        profile: &RuntimeProfile,
        rolling_context: &RollingContext,
        ui: &mpsc::Sender<UiEvent>,
    ) -> Result<(), String> {
        if packet.0.len() % active.channels != 0 {
            return Err("WASAPI 返回了不完整的交错音频帧".into());
        }
        #[cfg(test)]
        if let Some(probe) = &mut active.probe {
            probe.packet();
        }
        let resampled = active.resampler.push(&packet.0, active.channels);
        if let Some(capture) = active.capture.as_mut() {
            if let Err(error) = capture.push_samples(&resampled) {
                note_error(&format!("diag capture wav: write error {error}"));
                active.capture = None;
            }
        }
        if !active.finalizing {
            if let Some(gate) = &mut active.silence {
                let skip = active.silence_skip_samples.min(resampled.len());
                active.silence_skip_samples -= skip;
                if gate.push(&resampled[skip..]) {
                    active.silent_auto_stop = !gate.speech_seen();
                    active.silence = None;
                    let _ = ui.send(UiEvent::Worker(WorkerEvent::SilenceReached {
                        session_id: active.session_id,
                    }));
                }
            }
        }
        active.pending.extend(resampled);
        while let Some(block) = take_full_chunk(&mut active.pending, &mut active.startup_remaining)
        {
            #[cfg(test)]
            if let Some(probe) = &mut active.probe {
                probe.block(&block);
            }
            let update = active
                .dictation
                .feed(&block)
                .map_err(|error| error.to_string())?;
            #[cfg(test)]
            if let Some(probe) = &mut active.probe {
                probe.endpoint(active.dictation.drain_endpoint());
            }
            if let Some(state) = &mut active.pause {
                let raw = active.dictation.preview_text();
                let history = rolling_context.as_slice();
                state.observe(
                    &block,
                    update.is_some(),
                    raw,
                    history.len(),
                    active.finalizing || active.silent_auto_stop,
                    || {
                        pause::Draft::build(
                            profile,
                            raw,
                            &active.process_name,
                            history,
                            active.repair,
                        )
                    },
                );
            }
            if let Some(update) = update {
                #[cfg(test)]
                if let Some(probe) = &mut active.probe {
                    probe.recognized(&update.text);
                }
                if active.template
                    || active.silent_auto_stop
                    || active
                        .silence
                        .as_ref()
                        .is_some_and(|gate| !gate.speech_seen())
                {
                    continue;
                }
                // The candidate lives only in the opt-in comparison. Every
                // block has already updated Dictation, including its fallback.
                #[cfg(test)]
                if let Some(probe) = &mut active.probe {
                    if probe.skip_preview(active.finalizing) {
                        continue;
                    }
                }
                let raw_text = update.text;
                let scene_hint = scene_hint_for(false, Some(&active.process_name));
                let (text, _) = finalize_text(
                    profile,
                    &raw_text,
                    false,
                    None,
                    None,
                    rolling_context.as_slice(),
                    &scene_hint,
                );
                let _ = ui.send(UiEvent::Worker(WorkerEvent::Partial {
                    session_id: active.session_id,
                    text,
                    #[cfg(test)]
                    raw_text,
                }));
                #[cfg(test)]
                if let Some(probe) = &mut active.probe {
                    probe.preview_sent();
                }
            }
        }
        Ok(())
    }

    fn finish_event(
        item: &mut ActiveDecode<'_>,
        profile: &RuntimeProfile,
        rolling_context: &RollingContext,
        settings: &Path,
    ) -> Result<WorkerEvent, String> {
        let (raw_text, draft) = finish_decode(item, profile, rolling_context)?;
        let polish = match draft.repair {
            repair::Decision::Unchanged => polish::desktop(
                settings,
                profile,
                &item.process_name,
                item.template,
                &draft.text,
            ),
            repair::Decision::Preserve => None,
            repair::Decision::Remove(replacement) => polish::retraction(
                settings,
                profile,
                &item.process_name,
                item.origin,
                replacement,
            ),
        };
        Ok(WorkerEvent::Finalized {
            session_id: item.session_id,
            polish,
            text: draft.text,
            raw_text,
            candidate_hint: rolling_context.candidate_hint(),
        })
    }

    fn finish_decode(
        active: &mut ActiveDecode<'_>,
        profile: &RuntimeProfile,
        rolling_context: &RollingContext,
    ) -> Result<(String, pause::Draft), String> {
        #[cfg(test)]
        if let Some(probe) = &mut active.probe {
            probe.drained();
        }
        if active.silent_auto_stop {
            return Ok((String::new(), pause::Draft::default()));
        }
        if !active.pending.is_empty() {
            let tail = take_tail(&mut active.pending);
            #[cfg(test)]
            if let Some(probe) = &mut active.probe {
                probe.block(&tail);
            }
            let changed = active
                .dictation
                .feed(&tail)
                .map_err(|error| error.to_string())?
                .is_some();
            if let Some(state) = &mut active.pause {
                state.observe(&tail, changed, "", 0, true, || unreachable!());
            }
            #[cfg(test)]
            if let Some(probe) = &mut active.probe {
                probe.endpoint(active.dictation.drain_endpoint());
            }
        }
        let raw_text = active
            .dictation
            .finish()
            .map(|transcript| transcript.text)
            .map_err(|error| error.to_string())?;
        #[cfg(test)]
        if let Some(probe) = &mut active.probe {
            probe.decoded();
        }
        if active.template {
            return Ok((raw_text, pause::Draft::default()));
        }
        let history = rolling_context.as_slice();
        let draft = active
            .pause
            .as_mut()
            .and_then(|state| state.take(&raw_text, history.len()))
            .unwrap_or_else(|| {
                pause::Draft::build(
                    profile,
                    &raw_text,
                    &active.process_name,
                    history,
                    active.repair,
                )
            });
        #[cfg(test)]
        if let (Some(probe), Some(state)) = (&mut active.probe, &active.pause) {
            probe.pause(state);
        }
        #[cfg(test)]
        if let Some(probe) = &mut active.probe {
            probe.formatted(&draft.repair);
        }
        Ok((raw_text, draft))
    }

    // The stock model can emit its first text at 1110 or 1590 ms.
    // Offset the initial 40 ms grid by 10 ms, then realign at 1600 ms.
    // This costs only one extra feed and never inserts or discards PCM.
    const STARTUP_SAMPLES: usize = ld_core::SAMPLE_RATE as usize * 1600 / 1000;

    fn take_full_chunk(pending: &mut Vec<i16>, startup_remaining: &mut usize) -> Option<Vec<i16>> {
        let size = match *startup_remaining {
            STARTUP_SAMPLES => CHUNK_SAMPLES - ld_core::SAMPLE_RATE as usize / 100,
            0 => CHUNK_SAMPLES,
            remaining => remaining.min(CHUNK_SAMPLES),
        };
        if pending.len() < size {
            return None;
        }
        *startup_remaining = startup_remaining.saturating_sub(size);
        Some(pending.drain(..size).collect())
    }

    fn take_tail(pending: &mut Vec<i16>) -> Vec<i16> {
        std::mem::take(pending)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::process::Command;

        #[test]
        #[ignore = "isolated 32 s timing comparison; no tray, hooks or recording"]
        fn idle_pump_reports_wakeups_stats_and_thread_cpu() {
            use windows_sys::Win32::{
                Foundation::{FILETIME, HANDLE},
                System::Threading::{GetCurrentThread, GetThreadTimes},
                UI::WindowsAndMessaging::{
                    KillTimer, PeekMessageW, SetTimer, MSG, PM_REMOVE, WM_TIMER,
                },
            };
            #[link(name = "kernel32")]
            extern "system" {
                fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
            }
            fn cpu() -> (u64, u64) {
                let to_u64 =
                    |x: FILETIME| ((x.dwHighDateTime as u64) << 32) | x.dwLowDateTime as u64;
                unsafe {
                    let mut created = FILETIME::default();
                    let mut exit = FILETIME::default();
                    let mut kernel = FILETIME::default();
                    let mut user = FILETIME::default();
                    let mut cycles = 0;
                    let thread = GetCurrentThread();
                    assert_ne!(
                        GetThreadTimes(thread, &mut created, &mut exit, &mut kernel, &mut user),
                        0
                    );
                    assert_ne!(QueryThreadCycleTime(thread, &mut cycles), 0);
                    (to_u64(kernel) + to_u64(user), cycles)
                }
            }
            let root = isolated_runtime_dir("idle-pump");
            let path = root.join("settings.toml");
            std::fs::write(&path, "learning_enabled = false\n").unwrap();
            assert_eq!(pump_delay(false), Duration::from_millis(5));
            // Thread-only timer. Count returns from sleep, not hardware
            // interrupts. CPU time is coarse, so report cycle counts as well.
            for current in [false, true, true, false] {
                let delay = pump_delay(current);
                let period = if current {
                    SETTINGS_POLL
                } else {
                    Duration::ZERO
                };
                let mut message = MSG::default();
                let timer = unsafe { SetTimer(std::ptr::null_mut(), 0, 50, None) };
                assert_ne!(timer, 0);
                let (mut wakes, mut ticks, mut stats) = (0, 0, 0);
                let before = cpu();
                let start = Instant::now();
                let mut poll = start;
                while start.elapsed() < Duration::from_secs(8) {
                    while unsafe {
                        PeekMessageW(
                            &mut message,
                            std::ptr::null_mut(),
                            WM_TIMER,
                            WM_TIMER,
                            PM_REMOVE,
                        )
                    } != 0
                    {
                        if message.wParam == timer {
                            ticks += 1;
                            if poll.elapsed() >= period {
                                poll = Instant::now();
                                std::hint::black_box(
                                    std::fs::metadata(&path).unwrap().modified().unwrap(),
                                );
                                stats += 1;
                            }
                        }
                    }
                    thread::sleep(delay);
                    wakes += 1;
                }
                let after = cpu();
                unsafe {
                    KillTimer(std::ptr::null_mut(), timer);
                }
                eprintln!("idle current={current} wall_ms={} wakes={wakes} ticks={ticks} stats={stats} thread_cpu_us={} cycles={}",start.elapsed().as_millis(),(after.0-before.0)/10,after.1-before.1);
                assert!(ticks > 0 && stats > 0);
                if current {
                    assert!(stats <= 11);
                } else {
                    assert_eq!(stats, ticks);
                }
            }
            std::fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn edit_watch_survives_delete_then_replace_and_reloads_the_rule() {
            let dir = isolated_runtime_dir("stable-edits");
            std::fs::create_dir_all(&dir).unwrap();
            let settings = dir.join("settings.toml");
            std::fs::write(&settings, "learning_enabled = true\n").unwrap();
            for session in [31, 32] {
                let profile = load_runtime_profile(&settings).unwrap();
                let start = Instant::now();
                let (command, _) = post_final_actions(
                    session,
                    FocusTarget {
                        active: 1,
                        focus: 2,
                    },
                    3,
                    "剑客模式给谁".into(),
                    DictatedSpan::locate(
                        &"前剑客模式给谁后".encode_utf16().collect::<Vec<_>>(),
                        7,
                        7,
                        "剑客模式给谁",
                    )
                    .unwrap(),
                    "剑客模式给谁".into(),
                    "test-editor".into(),
                    start + ld_core::edit_watch::EDIT_WATCH_TTL,
                    None,
                );
                let mut watch = watch_for_accepted_session(Some(session), command, start);
                for (ms, value) in [
                    (0, "模式给谁"),
                    (500, "模式给谁"),
                    (1000, "健客模式 给谁"),
                    (1400, "健客模式 给谁"),
                    (1500, "健客模式 给谁"),
                    (2000, "健客模式 给谁"),
                ] {
                    observe_edit(
                        &settings,
                        &mut watch,
                        &profile,
                        &format!("前{value}后").encode_utf16().collect::<Vec<_>>(),
                        start + Duration::from_millis(ms),
                    );
                    assert_eq!(watch.is_some(), ms < 1500);
                }
                let next = load_runtime_profile(&settings).unwrap();
                assert!(next
                    .session_terms_for_app("", "test-editor")
                    .iter()
                    .any(|w| w == "健客模式"));
                assert_eq!(
                    next.db().load_corrections().unwrap().len(),
                    usize::from(session == 32)
                );
            }
            let profile = load_runtime_profile(&settings).unwrap();
            assert_eq!(
                profile
                    .db()
                    .list_events(50)
                    .unwrap()
                    .into_iter()
                    .filter(|e| e.event_type == "edit_observe")
                    .count(),
                2
            );
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn delayed_edit_watch_cannot_cross_sessions_or_renew_the_deadline() {
            let now = Instant::now();
            let deadline = now + Duration::from_secs(1);
            let command = |app: &str| {
                post_final_actions(
                    7,
                    FocusTarget {
                        active: 1,
                        focus: 2,
                    },
                    3,
                    "final".into(),
                    DictatedSpan::default(),
                    "raw".into(),
                    app.into(),
                    deadline,
                    None,
                )
                .0
            };
            assert!(watch_for_accepted_session(None, command("editor"), now).is_none());
            assert!(watch_for_accepted_session(Some(8), command("editor"), now).is_none());
            assert!(watch_for_accepted_session(Some(7), command("editor"), deadline).is_none());
            assert!(watch_for_accepted_session(Some(7), command(""), now).is_none());
            let watch = watch_for_accepted_session(Some(7), command("editor"), now).unwrap();
            assert_eq!(watch.pid, 3);
            assert_eq!(watch.expires, deadline);
        }

        #[test]
        fn silent_learning_keeps_ten_watches_and_only_arms_explicit_shortcuts() {
            use ld_core::correction_protocol::CORR_FIXTURE_TEXT;
            let dir = isolated_runtime_dir("silent-learning");
            let settings = dir.join("settings.toml");
            std::fs::write(&settings, "learning_enabled = true\n").unwrap();
            let db = LexiconDb::new(ld_core::lexicon_path(&settings));
            db.confirm("不然是", "不认识", "", "mygo", "", "", "")
                .unwrap();
            let profile = load_runtime_profile(&settings).unwrap();
            let focus = FocusTarget {
                active: 1,
                focus: 2,
            };
            let deadline = Instant::now() + ld_core::edit_watch::EDIT_WATCH_TTL;
            for id in 1..=10 {
                // This input is confirmed to hit a suggestion when opted in below.
                let candidate = shortcut_candidate(&settings, CORR_FIXTURE_TEXT, "", &profile);
                let (action, pending) = post_final_actions(
                    id,
                    focus,
                    3,
                    CORR_FIXTURE_TEXT.into(),
                    DictatedSpan::default(),
                    CORR_FIXTURE_TEXT.into(),
                    "test-app".into(),
                    deadline,
                    candidate,
                );
                assert!(pending.is_none());
                assert!(matches!(
                    action,
                    WorkerCommand::EditWatchArmed { control: 2, .. }
                ));
            }
            ld_core::save_boolean_setting(&settings, "correction_shortcut", true).unwrap();
            let candidate = shortcut_candidate(&settings, CORR_FIXTURE_TEXT, "", &profile).unwrap();
            assert_eq!(candidate.wrong, "不然是");
            let (watch, pending) = post_final_actions(
                11,
                focus,
                3,
                CORR_FIXTURE_TEXT.into(),
                DictatedSpan::default(),
                CORR_FIXTURE_TEXT.into(),
                "test-app".into(),
                deadline,
                Some(candidate),
            );
            assert!(matches!(watch, WorkerCommand::EditWatchArmed { .. }));
            let pending = pending.unwrap();
            let now = deadline - Duration::from_secs(1);
            assert!(pending.valid(Some(11), Some(focus), Some(3), now));
            assert!(!pending.valid(Some(11), Some(focus), Some(3), deadline));
            assert!(!pending.valid(Some(11), Some(focus), Some(4), now));
            assert!(!pending.valid(Some(11), None, Some(3), now));
            assert!(!pending.valid(Some(12), Some(focus), Some(3), now));
            // Feed controlled observed edits into the same SQLite learning path.
            for id in 1..=2 {
                let (watch, _) = post_final_actions(
                    id,
                    focus,
                    3,
                    "剑客模式给谁".into(),
                    DictatedSpan::default(),
                    "剑客模式给谁".into(),
                    "test-app".into(),
                    deadline,
                    None,
                );
                let WorkerCommand::EditWatchArmed {
                    final_text,
                    raw_text,
                    utterance_id,
                    app_id,
                    ..
                } = watch
                else {
                    panic!("missing watch")
                };
                let outcome = load_runtime_profile(&settings)
                    .unwrap()
                    .learn_from_post_voice_edit(&ld_core::edit_learning::LearnRequest {
                        raw_text: &raw_text,
                        final_text: &final_text,
                        edited_text: "健客模式 给谁",
                        utterance_id: &utterance_id,
                        app_id: &app_id,
                        source: "windows-edit-watch",
                    })
                    .unwrap();
                assert!(outcome.db_changed);
                assert_eq!(outcome.promoted.is_some(), id == 2);
            }
            assert!(db
                .list_events(20)
                .unwrap()
                .iter()
                .any(|evt| evt.source == "windows-edit-watch" && evt.event_type == "confirm"));
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn routed_segments_skip_only_already_delivered_characters() {
            assert_eq!(undelivered_text("先说的", 0), "先说的");
            assert_eq!(undelivered_text("第一段 第二段", 3), "第二段");
            assert_eq!(undelivered_text("第一段", 3), "");
            assert_eq!(undelivered_text("短", 3), "");
            let text = "第一段 第二段 第三段";
            let second_start = undelivered_start(text, 3);
            assert_eq!(undelivered_text(text, second_start + 3), "第三段");
        }

        #[test]
        fn a_click_in_the_same_window_freezes_written_text_and_preserves_unsent_text() {
            let target = FocusTarget {
                active: 1,
                focus: 2,
            };
            let mut live = LiveSession {
                session_id: 1,
                target: None,
                template_job: None,
                delivered_chars: 0,
                latest_text: "第一段 第二段".into(),
                output_focus: Some((target, 7)),
                written: "第一段".into(),
                written_units: 0,
                retry_preview: false,
                preview_blocked: false,
                live_output: true,
                template: false,
                recording_indicator: None,
                finalizing: false,
                preview: StablePreview::new(),
                started_at: Instant::now(),
            };
            assert!(!live.rebind_output(Some((target, 7))));
            assert_eq!(live.written, "第一段");
            assert!(live.rebind_output(Some((target, 8))));
            assert!(live.written.is_empty());
            assert_eq!(
                undelivered_text(&live.latest_text, live.delivered_chars),
                "第二段"
            );
        }

        #[test]
        fn action_names_label_every_machine_outcome_for_the_log() {
            use ld_core::hotkey::HotkeyAction;
            assert_eq!(
                action_name(Some(HotkeyAction::Start { session_id: 1 })),
                "Start"
            );
            assert_eq!(
                action_name(Some(HotkeyAction::Finish { session_id: 2 })),
                "Finish"
            );
            assert_eq!(action_name(None), "None");
        }

        #[test]
        fn note_emits_and_files_a_line_without_panicking() {
            note("diag test line");
            note_error("diag test error line");
        }

        #[test]
        fn disconnected_asr_worker_cancels_finalizing_session_and_returns_to_idle() {
            let mut machine = HoldHotkeyMachine::new();
            let (worker, receiver) = mpsc::channel();
            drop(receiver);
            assert_eq!(
                machine.handle(HotkeyEvent::TriggerDown),
                Some(HotkeyAction::Start { session_id: 1 })
            );
            assert_eq!(
                machine.handle(HotkeyEvent::TriggerUp),
                Some(HotkeyAction::Finish { session_id: 1 })
            );

            let failure = request_finish(&mut machine, &worker, 1).unwrap_err();
            assert_eq!(failure.cancelled_session_id, Some(1));
            assert_eq!(failure.message_for(1), "识别线程已退出；当前听写已取消");
            assert_eq!(
                machine.handle(HotkeyEvent::TriggerDown),
                Some(HotkeyAction::Start { session_id: 2 })
            );
        }

        #[test]
        fn repeated_settings_clicks_are_coalesced_while_launch_is_pending() {
            let mut gate = SettingsLaunchGate::default();
            assert!(gate.begin());
            assert!(!gate.begin());
            gate.finish();
            assert!(gate.begin());
        }

        #[test]
        fn running_settings_process_is_reused_without_waiting() {
            let child = Command::new("cmd.exe")
                .args(["/C", "ping -n 15 127.0.0.1 > nul"])
                .spawn()
                .expect("start isolated long-running test child");
            let mut settings_process = Some(child);
            let settings_path = PathBuf::from("C:\\LocalDictation\\settings.toml");

            let result = launch_settings_or_reuse(&mut settings_process, &settings_path);
            let still_running = settings_process
                .as_mut()
                .and_then(|process| process.try_wait().ok())
                .is_some_and(|status| status.is_none());
            if let Some(process) = settings_process.as_mut() {
                let _ = process.kill();
                let _ = process.wait();
            }

            assert!(result.is_ok());
            assert!(
                still_running,
                "launcher must not wait for the child to exit"
            );
        }

        #[test]
        #[ignore = "requires an interactive Windows desktop; SendInput is denied in SSH sessions"]
        fn installed_mouse_hook_intercepts_native_mouse5_down_and_up() {
            let (mut hook, events) = MouseHook::start().expect("Windows MOUSE5 hook starts");
            win32::inject_test_mouse5(true).expect("Windows accepts injected MOUSE5 down");
            assert_eq!(
                events.recv_timeout(Duration::from_secs(2)),
                Ok(HotkeyEvent::TriggerDown)
            );
            win32::inject_test_mouse5(false).expect("Windows accepts injected MOUSE5 up");
            assert_eq!(
                events.recv_timeout(Duration::from_secs(2)),
                Ok(HotkeyEvent::TriggerUp)
            );
            assert!(hook.take_failure().is_none());
            hook.stop();
        }

        #[test]
        fn startup_alignment_preserves_partial_blocks_and_rejoins_the_normal_grid() {
            for n in [
                1, 479, 480, 481, 17760, 25439, 25440, 25441, 25599, 25600, 26240, 31231,
            ] {
                let source: Vec<_> = (0..n).map(|i| i as i16).collect();
                for step in [160, 367, 640, 1024, 6400] {
                    let mut pending = Vec::new();
                    let mut remaining = STARTUP_SAMPLES;
                    let mut output = Vec::new();
                    let mut ends = Vec::new();
                    for packet in source.chunks(step) {
                        pending.extend_from_slice(packet);
                        while let Some(block) = take_full_chunk(&mut pending, &mut remaining) {
                            output.extend(block);
                            ends.push(output.len());
                        }
                    }
                    output.extend(take_tail(&mut pending));
                    assert_eq!(output, source);
                    for sample in [480, 17760, 25440, 25600, 26240] {
                        assert_eq!(ends.contains(&sample), sample <= n);
                    }
                    assert!(ends.len() <= n / CHUNK_SAMPLES + 1);
                }
            }
        }

        #[test]
        fn pcm40ms_chunks_preserve_samples_across_capture_packets() {
            let mut remaining = 0;
            let mut pending: Vec<i16> = (0..400).map(|sample| sample as i16).collect();
            assert!(take_full_chunk(&mut pending, &mut remaining).is_none());
            pending.extend((400..800).map(|sample| sample as i16));
            assert_eq!(
                take_full_chunk(&mut pending, &mut remaining),
                Some((0..640).collect())
            );
            assert_eq!(pending, (640..800).collect::<Vec<_>>());

            pending.extend((800..1300).map(|sample| sample as i16));
            assert_eq!(
                take_full_chunk(&mut pending, &mut remaining),
                Some((640..1280).collect())
            );
            assert_eq!(take_tail(&mut pending), (1280..1300).collect::<Vec<_>>());
            assert!(pending.is_empty());
        }

        #[test]
        fn runtime_settings_toml_reads_profile_fields_and_manual_corrections() {
            let directory = isolated_runtime_dir("settings");
            let settings_path = directory.join("settings.toml");
            std::fs::write(
                &settings_path,
                r#"
join_letters = "always"
letter_words = ["KVM", "X-ASR"]
join_spaced_uppercase = true
number_style = "arabic"
final_punctuation = false
context_hotwords = true
context_terms = ["LocalDictation"]
hotwords = ["Configured Term"]
letter_hotwords = false
learning_enabled = true
hotword_score = 2.25

[corrections]
"asr error" = "ASR"
"wrong name" = "correct name"
"#,
            )
            .unwrap();

            let (settings, corrections) = read_runtime_settings(&settings_path).unwrap();
            assert_eq!(settings.join_letters, ld_core::LetterMode::Always);
            assert_eq!(
                settings.letter_words,
                vec!["KVM".to_string(), "X-ASR".to_string()]
            );
            assert!(settings.join_spaced_uppercase);
            assert_eq!(settings.number_style, "arabic");
            assert!(!settings.final_punctuation);
            assert!(settings.context_hotwords);
            assert_eq!(settings.context_terms, vec!["LocalDictation".to_string()]);
            assert_eq!(settings.hotwords, vec!["Configured Term".to_string()]);
            assert!(!settings.letter_hotwords);
            assert!(settings.learning_enabled);
            assert_eq!(settings.hotword_score, 2.25);
            assert_eq!(
                corrections,
                vec![
                    ("asr error".into(), "ASR".into()),
                    ("wrong name".into(), "correct name".into()),
                ]
            );
            let profile = load_runtime_profile(&settings_path).unwrap();
            assert_eq!(profile.format("asr error", false, None), "ASR");
            assert!(profile
                .session_terms_for_app("Configured Term", "notepad.exe")
                .contains(&"Configured Term".to_string()));
            assert_eq!(
                ld_core::lexicon_path(&settings_path),
                directory.join("settings.lexicon.sqlite3")
            );
            std::fs::remove_dir_all(directory).unwrap();
        }

        #[test]
        fn absent_settings_toml_uses_runtime_defaults_without_creating_files() {
            let directory = isolated_runtime_dir("defaults");
            let settings_path = directory.join("settings.toml");
            let (settings, corrections) = read_runtime_settings(&settings_path).unwrap();
            assert_eq!(settings.join_letters, ld_core::LetterMode::Known);
            assert_eq!(settings.number_style, "math");
            assert!(settings.final_punctuation);
            assert!(!settings.learning_enabled);
            assert!(settings.hotwords.is_empty());
            assert!(corrections.is_empty());
            assert!(!settings_path.exists());
            std::fs::remove_dir_all(directory).unwrap();
        }

        #[test]
        fn real_model_worker_streams_partial_and_final_through_runtime_profile() {
            let Ok(model_dir) = std::env::var("LD_MODEL_DIR") else {
                return;
            };
            let model_dir = PathBuf::from(model_dir);
            let wav_path = model_dir.join("test_wavs").join("0.wav");
            if !wav_path.is_file() {
                return;
            }
            let wav = ld_core::load_wav(&wav_path).expect("P2 test WAV is valid");
            let directory = isolated_runtime_dir("real-model");
            let settings_path = directory.join("settings.toml");
            std::fs::write(
                &settings_path,
                "context_hotwords = true\ncontext_terms = [\"local dictation\"]\nhotwords = [\"configured hotword\"]\nletter_hotwords = false\n",
            )
            .unwrap();
            let expected_profile = load_runtime_profile(&settings_path).expect("runtime profile");
            let (ui_tx, ui_rx) = mpsc::channel();
            let (commands, worker) = spawn_recognizer(model_dir, settings_path.clone(), ui_tx);

            let context = "current local dictation project".to_string();
            let process_name = "code.exe".to_string();
            let expected_hotwords = expected_profile.session_terms_for_app(&context, &process_name);
            let result = (|| -> Result<(Vec<String>, usize, String, String), String> {
                match ui_rx.recv_timeout(Duration::from_secs(60)) {
                    Ok(UiEvent::Worker(WorkerEvent::Ready)) => {}
                    Ok(UiEvent::Worker(WorkerEvent::StartupFailed(error))) => return Err(error),
                    Ok(_) => return Err("unexpected event before recognizer ready".into()),
                    Err(error) => return Err(format!("recognizer startup timed out: {error}")),
                }

                let (audio_tx, audio_rx) = mpsc::channel();
                commands
                    .send(WorkerCommand::Start {
                        origin: None,
                        probe: None,
                        session_id: 77,
                        audio: audio_rx,
                        input_rate: 16_000,
                        channels: 1,
                        context: context.clone(),
                        temporary: vec![],
                        process_name: process_name.clone(),
                        template: false,
                        silence_ms: None,
                        pre_roll_frames: 0,
                    })
                    .map_err(|error| format!("cannot start test ASR session: {error}"))?;
                for samples in wav.samples.chunks(733) {
                    let packet = samples
                        .iter()
                        .map(|sample| *sample as f32 / 32768.0)
                        .collect();
                    audio_tx
                        .send(CapturePacket::new(packet))
                        .map_err(|error| format!("cannot send test audio: {error}"))?;
                }
                drop(audio_tx);
                commands
                    .send(WorkerCommand::Finish { session_id: 77 })
                    .map_err(|error| format!("cannot finish test ASR session: {error}"))?;

                let deadline = Instant::now() + Duration::from_secs(60);
                let mut opened_hotwords = None;
                let mut partial_count = 0;
                loop {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err("recognizer final event timed out".into());
                    }
                    match ui_rx.recv_timeout(remaining) {
                        Ok(UiEvent::Worker(WorkerEvent::OpenedSession {
                            session_id,
                            hotwords,
                            prepared,
                        })) if session_id == 77 => {
                            assert!(prepared > 0, "configured hotwords must reach decoder");
                            opened_hotwords = Some(hotwords);
                        }
                        Ok(UiEvent::Worker(WorkerEvent::Partial {
                            session_id,
                            text,
                            raw_text,
                            ..
                        })) if session_id == 77 => {
                            let scene_hint = scene_hint_for(false, Some(&process_name));
                            let (expected, _) = finalize_text(
                                &expected_profile,
                                &raw_text,
                                false,
                                None,
                                None,
                                &[],
                                &scene_hint,
                            );
                            assert_eq!(text, expected, "partial uses RuntimeProfile formatting");
                            if !text.is_empty() {
                                partial_count += 1;
                            }
                        }
                        Ok(UiEvent::Worker(WorkerEvent::Finalized {
                            session_id,
                            text,
                            raw_text,
                            ..
                        })) if session_id == 77 => {
                            let scene_hint = scene_hint_for(true, Some(&process_name));
                            let (expected, _) = finalize_text(
                                &expected_profile,
                                &raw_text,
                                true,
                                None,
                                None,
                                &[],
                                &scene_hint,
                            );
                            assert_eq!(text, expected, "final uses RuntimeProfile formatting");
                            return Ok((
                                opened_hotwords.unwrap_or_default(),
                                partial_count,
                                raw_text,
                                text,
                            ));
                        }
                        Ok(UiEvent::Worker(WorkerEvent::Failed {
                            session_id: 77,
                            message,
                        })) => return Err(message),
                        Ok(_) => {}
                        Err(error) => {
                            return Err(format!("recognizer final event timed out: {error}"));
                        }
                    }
                }
            })();

            let _ = commands.send(WorkerCommand::Shutdown);
            assert!(worker.join().is_ok(), "recognizer thread panicked");
            let (opened_hotwords, partial_count, raw_text, final_text) =
                result.expect("P2 worker streaming succeeds");
            assert_eq!(opened_hotwords, expected_hotwords);
            assert!(partial_count > 0, "speech clip should produce partial text");
            assert!(!raw_text.is_empty(), "raw final should be nonempty");
            assert!(
                !final_text.is_empty(),
                "speech clip should produce final text"
            );
            std::fs::remove_dir_all(directory).unwrap();
        }

        fn isolated_runtime_dir(name: &str) -> PathBuf {
            let directory = std::env::temp_dir().join(format!(
                "localdictation-runtime-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&directory).expect("create isolated runtime test directory");
            directory
        }
    }
}

#[cfg(windows)]
fn main() {
    let cli = std::env::args().skip(1).any(|arg| {
        matches!(
            arg.as_str(),
            "--help" | "-h" | "--smoke-audio" | "--open-settings"
        ) || arg.starts_with("--test-")
    });
    if cli {
        #[link(name = "kernel32")]
        extern "system" {
            fn AttachConsole(process: u32) -> i32;
        }
        // Explicit CLI commands can use an existing terminal, without opening one.
        unsafe { AttachConsole(u32::MAX) };
    }
    if let Err(error) = app::main() {
        app::note_error(&error);
        if !cli {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
            let message: Vec<u16> = error.encode_utf16().chain([0]).collect();
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    message.as_ptr(),
                    windows_sys::w!("LocalDictation 启动失败"),
                    MB_OK | MB_ICONERROR,
                )
            };
        }
        std::process::exit(2);
    }
}
