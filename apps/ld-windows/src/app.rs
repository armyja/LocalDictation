mod pause;
mod polish;
mod repair;
#[cfg(test)]
mod stream_probe;
pub mod words;

mod correction;
mod desktop;
mod learning;
mod recognizer;

use correction::*;
use desktop::run_live;
use learning::*;
use recognizer::spawn_recognizer;
#[cfg(test)]
use recognizer::{take_full_chunk, take_tail, STARTUP_SAMPLES};
#[cfg(test)]
mod tests;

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
        || !ld_core::settings_write::read_boolean_setting(settings, "correction_shortcut", false)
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
    let (open_settings, ignored) = ld_windows::cli::split_open_settings(std::env::args().skip(1));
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
    let cwd = std::env::current_dir().map_err(|e| format!("cannot read current directory: {e}"))?;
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

fn preview_target(session: &mut Option<LiveSession>, session_id: u64) -> Option<&mut LiveSession> {
    session
        .as_mut()
        .filter(|live| live.session_id == session_id && !live.finalizing && !live.template)
}

fn offer_preview(live: &mut LiveSession, formatted: &str, is_final: bool) -> Result<(), String> {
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
    let (remove, inserted, revised, units) = if let Some(delta) =
        ld_core::typing_delta::simple_append(&live.written, next)
    {
        let units = live.written_units + delta.encode_utf16().take(4097).count();
        if units > 4096 {
            return Err("听写超过 4096 个 UTF-16 单元，请分段输入".into());
        }
        (0, std::borrow::Cow::Borrowed(delta), None, units)
    } else {
        let Ok((remove, inserted, normalized)) = ld_core::typing_delta(&live.written, next) else {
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
            | WorkerEvent::Failed { session_id, .. } => self.0.retain(|(id, _)| id != session_id),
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
