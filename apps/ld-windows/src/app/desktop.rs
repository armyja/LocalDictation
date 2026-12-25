use super::*;

pub(super) fn run_live(model_dir: PathBuf) -> Result<(), String> {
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
    let voice_settings = match read_voice_settings(&settings_path) {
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
    let (mouse_hook, hotkey_events, control_tx) = MouseHook::start_bindings(
        &voice_settings.hotkey,
        voice_settings.snippet_hotkey.as_ref(),
        &DEBUG_LOG,
    )?;
    // Debug-only control pipe: the resident instance owns the named pipe
    // and a pid lock file so one-shot CLI clients can find exactly one
    // instance. Release builds keep the sender unused.
    let control_senders: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>> = Arc::new(Mutex::new(None));
    #[cfg(debug_assertions)]
    let _control_lock = {
        let sender = control_tx.clone();
        *control_senders.lock().expect("control senders lock") = Some(sender);
        let instances_dir = ld_windows::control::instances_dir_from(
            settings_path.parent().unwrap_or(std::path::Path::new(".")),
        );
        ld_windows::control_ipc::prune_stale(&instances_dir);
        let lock = ld_windows::control::InstanceLock::acquire(&instances_dir, std::process::id())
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
    let (worker_tx, worker_rx) = mpsc::channel();
    let (worker_sender, worker_thread) =
        spawn_recognizer(model_dir, settings_path.clone(), worker_tx);
    let worker_started = Instant::now();
    // Optional built-in WebSocket ASR server (server mode, default off).
    // Runs on its own thread with its own recognizer; toggling it in
    // settings applies at the same idle boundary as hook changes below.
    let mut ws_server: Option<crate::ws_server::WsServerHandle> = None;
    if let Some(port) = server_port(&voice_settings) {
        let server = crate::ws_server::spawn(server_model_dir.clone(), port);
        server.set_idle_seconds(voice_settings.server_idle_seconds);
        ws_server = Some(server);
    }
    configure_word_keys(&voice_settings, &mut window);
    let status_key = ld_core::desktop_status::property_key(&settings_path);
    Desktop {
        ui_sender,
        ui_receiver,
        window,
        settings_path,
        settings_reload,
        voice_settings,
        mouse_hook,
        hotkey_events,
        control_senders,
        server_model_dir,
        worker_rx,
        worker_sender,
        worker_thread,
        worker_started,
        finish_watch: FinishWatch::default(),
        recovery: WorkerRecovery::default(),
        ws_server,
        last_poll: Instant::now(),
        correction_session: None,
        pending_correction: None,
        ready: false,
        model_loading: true,
        machine: HoldHotkeyMachine::new(),
        session: None,
        corr_session_counter: 0,
        pending_fixture_apply: crate::input::CorrFixtureApplyState::new(),
        capture: None,
        settings_launcher: None,
        settings_launch_gate: SettingsLaunchGate::default(),
        templates: crate::template_job::TemplateLane::default(),
        words: words::Words::default(),
        silence_finish: None,
        quit: false,
        saving_mode: false,
        status_key,
    }
    .run()
}

// Own the queues, hooks and session state across pump iterations. In
// particular, a correction can be registered and applied in different turns.
struct Desktop {
    ui_sender: mpsc::Sender<UiEvent>,
    ui_receiver: Receiver<UiEvent>,
    window: NativeWindow,
    settings_path: PathBuf,
    settings_reload: SettingsReload,
    voice_settings: VoiceSettings,
    mouse_hook: MouseHook,
    hotkey_events: Receiver<HotkeyEvent>,
    control_senders: Arc<Mutex<Option<SyncSender<HotkeyEvent>>>>,
    server_model_dir: PathBuf,
    worker_rx: Receiver<UiEvent>,
    worker_sender: mpsc::Sender<WorkerCommand>,
    worker_thread: JoinHandle<()>,
    worker_started: Instant,
    finish_watch: FinishWatch,
    recovery: WorkerRecovery,
    ws_server: Option<crate::ws_server::WsServerHandle>,
    last_poll: Instant,
    correction_session: Option<u64>,
    pending_correction: Option<Box<PendingCorrection>>,
    ready: bool,
    model_loading: bool,
    machine: HoldHotkeyMachine,
    session: Option<LiveSession>,
    corr_session_counter: u64,
    pending_fixture_apply: crate::input::CorrFixtureApplyState,
    capture: Option<Router>,
    settings_launcher: Option<mpsc::SyncSender<()>>,
    settings_launch_gate: SettingsLaunchGate,
    templates: crate::template_job::TemplateLane,
    words: words::Words,
    silence_finish: Option<HotkeyEvent>,
    quit: bool,
    saving_mode: bool,
    status_key: Vec<u16>,
}
impl Desktop {
    fn run(mut self) -> Result<(), String> {
        let mut loop_error = None;
        while !self.quit {
            use ld_core::desktop_status::{Phase, Status};
            let phase = match &self.session {
                Some(live) if live.finalizing => Phase::Finishing,
                Some(_) => Phase::Recording,
                None if self.ready => Phase::Ready,
                None if self.model_loading => Phase::Loading,
                None => Phase::Unavailable,
            };
            self.window.publish(
                &self.status_key,
                Status {
                    phase,
                    binding: self.voice_settings.hotkey,
                    mode: self.voice_settings.mode,
                    listening: self.ws_server.as_ref().and_then(|s| s.listening_port()),
                },
            );
            match self.window.pump_messages() {
                Ok(true) => {}
                Ok(false) => break,
                Err(error) => {
                    loop_error = Some(error);
                    break;
                }
            }
            if let Some(error) = self.mouse_hook.take_failure() {
                note_error(&format!("diag hook delivery stopped: {error}"));
                cancel_session(
                    &mut self.machine,
                    &mut self.session,
                    &mut self.capture,
                    &self.worker_sender,
                    Some(&mut self.window),
                    &self.voice_settings,
                    &format!(
                        "{} 监听已停止；请重新启动应用",
                        self.voice_settings.hotkey.canonical()
                    ),
                );
                self.window.set_status(
                    &format!("{} 监听已停止", self.voice_settings.hotkey.canonical()),
                    false,
                );
                self.window.notify(
                    &format!("{} 监听错误", self.voice_settings.hotkey.canonical()),
                    &error,
                );
                self.ready = false;
            }
            while let Ok(event) = self
                .ui_receiver
                .try_recv()
                .or_else(|_| self.worker_rx.try_recv())
            {
                self.on_ui_event(event);
            }
            self.poll_jobs();
            while let Some(event) = self
                .silence_finish
                .take()
                .or_else(|| self.hotkey_events.try_recv().ok())
            {
                self.on_hotkey(event);
            }
            // Keep recording responsive without polling an idle tray at 200 Hz.
            thread::sleep(pump_delay(self.session.is_none()));
        }

        cancel_session(
            &mut self.machine,
            &mut self.session,
            &mut self.capture,
            &self.worker_sender,
            None,
            &self.voice_settings,
            "",
        );
        drop(self.capture);
        let _ = self.worker_sender.send(WorkerCommand::Shutdown);
        drop(self.window);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !self.worker_thread.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if self.worker_thread.is_finished() {
            let _ = self.worker_thread.join();
        }
        if let Some(error) = loop_error {
            return Err(error);
        }
        Ok(())
    }

    fn on_ui_event(&mut self, event: UiEvent) {
        if let UiEvent::Worker(ref reply) = event {
            self.finish_watch.acknowledge(reply);
        }
        match event {
            UiEvent::VadUnavailable => self.window.notify(
                "人声检测不可用",
                "请检查本地 silero_vad.onnx。已保留原有音量和分段方式。",
            ),
            UiEvent::WordKey(action) => {
                if self.session.is_none() {
                    self.words
                        .start(action, self.settings_path.clone(), self.ui_sender.clone());
                }
            }
            UiEvent::WordResult(result) => {
                let message = self.words.complete(result, Instant::now());
                self.window.notify("选词", message);
            }
            UiEvent::CorrectionReady(pending) => {
                if self.session.is_none() && pending.still_current(self.correction_session) {
                    if self.window.correction_key(true) {
                        self.pending_correction = Some(pending);
                    } else {
                        note("diag correction shortcut unavailable");
                    }
                }
            }
            UiEvent::CorrectLast => {
                self.window.correction_key(false);
                if let Some(pending) = self
                    .pending_correction
                    .take()
                    .filter(|p| p.still_current(self.correction_session) && self.session.is_none())
                {
                    let settings = self.settings_path.clone();
                    thread::spawn(move || pending.open(settings));
                }
            }
            UiEvent::DesktopLost => {
                self.correction_session = None;
                self.pending_correction = None;
                self.window.correction_key(false);
                self.mouse_hook.reset_pressed();
                let message = release_input(
                    &mut self.machine,
                    &mut self.session,
                    &mut self.capture,
                    &self.worker_sender,
                    &self.voice_settings,
                    &self.hotkey_events,
                    &mut self.silence_finish,
                    "桌面已切换",
                );
                if message.notification.is_some() {
                    message.show(&mut self.window);
                }
            }
            UiEvent::Tick => {
                if self
                    .pending_correction
                    .as_ref()
                    .is_some_and(|p| !p.still_current(self.correction_session))
                {
                    self.pending_correction = None;
                    self.window.correction_key(false);
                }
                if let Some(reason) = self.session.as_ref().and_then(|live| {
                    interruption(
                        win32::input_desktop_available(),
                        live.finalizing,
                        live.started_at.elapsed(),
                    )
                }) {
                    self.mouse_hook.reset_pressed();
                    let message = release_input(
                        &mut self.machine,
                        &mut self.session,
                        &mut self.capture,
                        &self.worker_sender,
                        &self.voice_settings,
                        &self.hotkey_events,
                        &mut self.silence_finish,
                        reason,
                    );
                    message.show(&mut self.window);
                    return;
                }
                if let Some(summary) = self.mouse_hook.take_mouse_diagnostics() {
                    note(&summary);
                }
                if let Some(live) = self.session.as_mut() {
                    if let Some(indicator) = live.recording_indicator.as_mut() {
                        if let Err(error) = indicator.update() {
                            note_error(&format!("录音提示更新失败：{error}"));
                            // Retry next frame after transient desktop or GDI failures.
                        }
                    }
                }
                // Idle-only settings reload: never interrupt a live
                // session with a hook restart.
                if self.session.is_none() && self.last_poll.elapsed() >= SETTINGS_POLL {
                    self.last_poll = Instant::now();
                    reload_voice_settings_if_changed(
                        &self.settings_path,
                        &mut self.settings_reload,
                        &mut self.voice_settings,
                        &mut self.mouse_hook,
                        &mut self.hotkey_events,
                        &self.control_senders,
                        &mut self.window,
                        &mut self.ws_server,
                        &self.server_model_dir,
                    );
                    self.words
                        .expire(self.voice_settings.word_shortcuts, Instant::now());
                }
                let fault = if self.session.as_ref().is_some_and(|live| !live.finalizing) {
                    self.capture.as_ref().and_then(Router::fault)
                } else {
                    None
                };
                if let Some(message) = fault {
                    cancel_session(
                        &mut self.machine,
                        &mut self.session,
                        &mut self.capture,
                        &self.worker_sender,
                        Some(&mut self.window),
                        &self.voice_settings,
                        &message,
                    );
                } else if let Some(live) = self.session.as_mut().filter(|live| {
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
                &mut self.machine,
                &mut self.session,
                &mut self.capture,
                &self.worker_sender,
                Some(&mut self.window),
                &self.voice_settings,
                "听写已取消；已输入的预览文字保留",
            ),
            UiEvent::Exit => {
                cancel_session(
                    &mut self.machine,
                    &mut self.session,
                    &mut self.capture,
                    &self.worker_sender,
                    Some(&mut self.window),
                    &self.voice_settings,
                    "",
                );
                self.quit = true;
                self.window.quit_message_loop();
            }
            UiEvent::Admin => {
                cancel_session(
                    &mut self.machine,
                    &mut self.session,
                    &mut self.capture,
                    &self.worker_sender,
                    Some(&mut self.window),
                    &self.voice_settings,
                    "",
                );
                match win32::run_as_administrator(&self.server_model_dir) {
                    Ok(()) => {
                        self.quit = true;
                        self.window.quit_message_loop();
                    }
                    Err(error) => self.window.notify("管理员重启失败", &error),
                }
            }
            UiEvent::SwitchMode(mode) => {
                if self.session.is_some() || !self.ready || self.saving_mode {
                    self.window.notify("录音方式未更改", "请在听写空闲时切换。");
                } else {
                    let path = self.settings_path.clone();
                    let ui = self.ui_sender.clone();
                    let job = std::thread::Builder::new()
                        .name("ld-save-mode".into())
                        .spawn(move || {
                            let result = ld_core::voice_settings::save_dictation_mode(&path, mode)
                                .map_err(|e| e.to_string());
                            let _ = ui.send(UiEvent::ModeSaved(result));
                        });
                    self.saving_mode = job.is_ok();
                    if !self.saving_mode {
                        self.window
                            .notify("录音方式未更改", "无法启动设置保存任务。");
                    }
                }
            }
            UiEvent::ModeSaved(result) => {
                self.saving_mode = false;
                match result {
                    Ok(()) => {
                        self.settings_reload.applied = None;
                        self.window
                            .notify("录音方式已保存", "在听写空闲时应用，可在设置概览核对。");
                    }
                    Err(e) => self.window.notify("保存录音方式失败", &e),
                }
            }
            UiEvent::DataFolder => {
                if let Err(message) = ld_core::desktop_folder::open(&self.settings_path) {
                    self.window.notify("无法打开数据目录", message);
                }
            }
            UiEvent::OpenSettings => {
                if self.settings_launch_gate.begin() {
                    if self.settings_launcher.is_none() {
                        match spawn_settings_launcher(
                            self.ui_sender.clone(),
                            self.settings_path.clone(),
                        ) {
                            Ok(sender) => self.settings_launcher = Some(sender),
                            Err(error) => {
                                self.settings_launch_gate.finish();
                                eprintln!("ld-windows settings: {error}");
                                self.window.notify("设置启动失败", &error);
                                return;
                            }
                        }
                    }
                    match self.settings_launcher.as_ref().unwrap().try_send(()) {
                        Ok(()) | Err(mpsc::TrySendError::Full(())) => {}
                        Err(mpsc::TrySendError::Disconnected(())) => {
                            self.settings_launcher = None;
                            self.settings_launch_gate.finish();
                            let error = "设置启动器已退出；请重新打开菜单重试";
                            eprintln!("ld-windows settings: {error}");
                            self.window.notify("设置启动失败", error);
                        }
                    }
                }
            }
            UiEvent::SettingsLaunchFinished(result) => {
                self.settings_launch_gate.finish();
                if let Err(error) = result {
                    eprintln!("ld-windows settings: {error}");
                    self.window.notify("设置启动失败", &error);
                }
            }
            UiEvent::ExplorerRestart => {
                if let Err(error) = self.window.readd_after_explorer_restart() {
                    self.window.notify("托盘图标恢复失败", &error);
                }
            }
            UiEvent::Worker(reply) => self.on_worker_event(reply),
        }
    }
    fn on_worker_event(&mut self, worker_event: WorkerEvent) {
        match worker_event {
            WorkerEvent::Cancelled { .. } => {}
            WorkerEvent::Ready => {
                self.ready = true;
                self.model_loading = false;
                note("diag ready true");
                worker_ready(&self.voice_settings).show(&mut self.window);
            }
            WorkerEvent::StartupFailed(error) => {
                self.ready = false;
                self.model_loading = false;
                note_error(&format!("diag ready false: {error}"));
                self.window.set_status("模型不可用", false);
                self.window.notify("X-ASR 加载失败", &error);
                eprintln!("ld-windows: {error}");
            }
            #[cfg(test)]
            WorkerEvent::OpenedSession { .. } => {}
            WorkerEvent::Partial {
                session_id, text, ..
            } => {
                if let Some(live) = preview_target(&mut self.session, session_id) {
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
                self.silence_finish = Some(HotkeyEvent::FinishRecording { session_id });
            }
            WorkerEvent::Finalized {
                session_id,
                polish,
                candidate_hint,
                text,
                raw_text,
            } => {
                let matches_current = self
                    .session
                    .as_ref()
                    .is_some_and(|live| live.session_id == session_id && live.finalizing);
                if matches_current {
                    if let Some(live) = self.session.as_mut().filter(|live| live.template) {
                        if let Some(body) = self.voice_settings.match_template(&raw_text) {
                            match live.template_job.as_mut() {
                                Some(Ok(job)) => {
                                    job.submit(body);
                                    return;
                                }
                                Some(Err(error)) => self.window.notify("未能插入语音模板", error),
                                None => {
                                    self.window.notify("未能插入语音模板", "没有可写入的输入框")
                                }
                            };
                            self.window.set_status("未能插入语音模板", false);
                        } else {
                            self.window.set_status("没匹配到模板口令", false);
                        }
                        self.machine.handle(HotkeyEvent::Finalized { session_id });
                        self.session = None;
                        return;
                    }
                    let live = self.session.as_mut().expect("session checked above");
                    live.refresh_output_focus();
                    let selected = polish::select(
                        polish.as_ref(),
                        live.output_focus,
                        live.delivered_chars,
                        &text,
                    );
                    let (display, polished) = selected.unwrap_or((&text, false));
                    let segment = undelivered_text(display, live.delivered_chars).to_string();
                    let result = selected
                        .map_err(str::to_owned)
                        .and_then(|_| offer_preview(live, display, true));
                    if let Err(error) = result {
                        cancel_session(
                            &mut self.machine,
                            &mut self.session,
                            &mut self.capture,
                            &self.worker_sender,
                            Some(&mut self.window),
                            &self.voice_settings,
                            &error,
                        );
                    } else {
                        if self
                            .worker_sender
                            .send(WorkerCommand::FinalAccepted {
                                session_id,
                                // A machine-retracted value is not evidence
                                // for either the old term or the new one.
                                formatted: if polished && polish.as_ref().is_some_and(|p| p.repair)
                                {
                                    String::new()
                                } else {
                                    text
                                },
                            })
                            .is_err()
                        {
                            self.window.notify(
                                "识别历史未更新",
                                "本段已完成，但识别线程未能保存滚动上下文",
                            );
                        }
                        // Observe only verified, unpolished output in this field.
                        if !polished
                            && ld_core::settings_write::read_learning_enabled(&self.settings_path)
                                .unwrap_or(false)
                            && !segment.is_empty()
                            && live.written == segment
                            && segment.chars().count() <= 512
                        {
                            let focus = live
                                .output_focus
                                .filter(|(focus, _)| focus.focus != 0 && !live.written.is_empty());
                            if let Some((focus, _)) = focus {
                                let app_id = win32::foreground_process_name(focus.active)
                                    .unwrap_or_default();
                                // Anchor at the native caret after exact readback.
                                let settings = self.settings_path.clone();
                                let sender = self.worker_sender.clone();
                                let expected = live.output_focus;
                                let ui = self.ui_sender.clone();
                                let deadline = Instant::now() + ld_core::edit_watch::EDIT_WATCH_TTL;
                                let pid = win32::window_process_id(focus.focus);

                                let original = if live.delivered_chars == 0 {
                                    raw_text.clone()
                                } else {
                                    segment.clone()
                                };
                                thread::spawn(move || {
                                    if current_output_focus() != expected
                                        || crate::input::is_native_password_edit(focus.focus)
                                    {
                                        return;
                                    }
                                    let Some(span) =
                                        crate::input::delivered_span(focus.focus, &segment)
                                    else {
                                        return;
                                    };
                                    let Ok(profile) = load_runtime_profile(&settings) else {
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
                                        || win32::window_process_id(focus.focus) != Some(pid)
                                    {
                                        return;
                                    }
                                    let (watch, pending) = post_final_actions(
                                        session_id, focus, pid, segment, span, original, app_id,
                                        deadline, candidate,
                                    );
                                    let _ = sender.send(watch);
                                    if let Some(pending) = pending {
                                        let _ = ui.send(UiEvent::CorrectionReady(pending));
                                    }
                                });
                            }
                        }
                        self.machine.handle(HotkeyEvent::Finalized { session_id });
                        note(&format!("diag session end {session_id}"));
                        self.session = None;
                        self.window
                            .set_status(&ready_status(&self.voice_settings), false);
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
                let live_match = self
                    .session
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
                    let detailed = self
                        .capture
                        .as_ref()
                        .and_then(Router::fault)
                        .unwrap_or_else(|| message.clone());
                    note_error(&format!(
                        "diag session failed: {message} (detail: {detailed})"
                    ));
                    cancel_session(
                        &mut self.machine,
                        &mut self.session,
                        &mut self.capture,
                        &self.worker_sender,
                        Some(&mut self.window),
                        &self.voice_settings,
                        &detailed,
                    );
                }
            }
        }
    }
    fn poll_jobs(&mut self) {
        if let Some((session_id, result)) = self.session.as_mut().and_then(|live| {
            let job = live.template_job.as_mut()?.as_mut().ok()?;
            job.poll().map(|result| (live.session_id, result))
        }) {
            self.machine.handle(HotkeyEvent::Finalized { session_id });
            self.session = None;
            match result {
                Ok(()) => self.window.set_status("已插入模板", false),
                Err(error) => {
                    self.window.set_status("未能插入语音模板", false);
                    self.window.notify("未能插入语音模板", &error);
                }
            }
        }
        if !self.quit
            && (self.ready || self.model_loading)
            && worker_failed(
                self.worker_thread.is_finished(),
                self.model_loading.then(|| self.worker_started.elapsed()),
                self.finish_watch.elapsed(),
            )
        {
            self.ready = false;
            self.model_loading = false;
            self.silence_finish = None;
            cancel_session(
                &mut self.machine,
                &mut self.session,
                &mut self.capture,
                &self.worker_sender,
                Some(&mut self.window),
                &self.voice_settings,
                "识别线程退出或超时",
            );
            drop(self.capture.take());
            self.finish_watch = FinishWatch::default();
            self.machine.reset_pressed();
            let notice = self.recovery.replace(
                &mut self.worker_sender,
                &mut self.worker_rx,
                &mut self.worker_thread,
                |tx| {
                    spawn_recognizer(
                        self.server_model_dir.clone(),
                        self.settings_path.clone(),
                        tx,
                    )
                },
            );
            if notice.0 {
                self.worker_started = Instant::now();
                self.model_loading = true;
            }
            notice.1.show(&mut self.window);
        }
    }
    fn on_hotkey(&mut self, event: HotkeyEvent) {
        note(&format!("diag loop recv {event:?}"));
        if let HotkeyEvent::CorrFixture(expected_pid, expected_class, expected_focus_id) = &event {
            run_corr_fixture(
                &mut self.session,
                &self.settings_path,
                &mut self.window,
                &mut self.corr_session_counter,
                *expected_pid,
                expected_class.clone(),
                expected_focus_id.clone(),
                &mut self.pending_fixture_apply,
                true,
            );
            return;
        }
        if let HotkeyEvent::InsertDry(expected_pid, expected_class, expected_focus_id) = &event {
            // gate54: dry verification - full preflight, no write.
            run_insert_dry(
                &mut self.window,
                *expected_pid,
                expected_class.clone(),
                expected_focus_id.clone(),
            );
            return;
        }
        if let HotkeyEvent::InsertFixture(expected_pid, expected_class, expected_focus_id) = &event
        {
            // gate52: insert-only - same preflight and normal commit,
            // no correction bar afterwards.
            run_corr_fixture(
                &mut self.session,
                &self.settings_path,
                &mut self.window,
                &mut self.corr_session_counter,
                *expected_pid,
                expected_class.clone(),
                expected_focus_id.clone(),
                &mut self.pending_fixture_apply,
                false,
            );
            return;
        }
        if let HotkeyEvent::CorrApplyFixture = &event {
            // gate61: deterministic preset apply for the pending
            // synthetic fixture only (Debug control channel).
            run_corr_apply_fixture(&mut self.pending_fixture_apply, &mut self.window);
            return;
        }
        let template = matches!(&event, HotkeyEvent::TemplateDown);
        let action = self
            .machine
            .handle_with_mode(event, self.voice_settings.mode == DictationMode::Toggle);
        note(&format!("diag machine action {}", action_name(action)));
        match action {
            Some(HotkeyAction::Start { session_id }) => {
                self.correction_session = Some(session_id);
                self.pending_correction = None;
                self.window.correction_key(false);
                note(&format!(
                    "diag start gate ready={} session={}",
                    self.ready,
                    self.session.is_some()
                ));
                if !self.ready || self.session.is_some() {
                    self.machine.handle(HotkeyEvent::Cancel);
                    if self.model_loading {
                        self.window.set_status("正在加载本地 X-ASR", false);
                        self.window
                            .notify("正在加载语音模型", "模型就绪后，请再按一次听写键。");
                    } else if !self.ready {
                        self.window
                            .notify("听写尚不可用", "请查看托盘状态获取模型或按键监听错误。");
                    } else {
                        self.window
                            .notify("正在处理上一段录音", "定稿完成后即可开始下一次听写。");
                    }
                    return;
                }
                if template && self.voice_settings.snippets.is_empty() {
                    self.machine.handle(HotkeyEvent::Cancel);
                    self.window.set_status("请先在设置中添加语音模板", false);
                    return;
                }
                let arm_started = Instant::now();
                let recording_indicator = crate::recording_indicator::RecordingIndicator::show(
                    self.voice_settings.recording_indicator,
                    self.voice_settings.recording_indicator_opacity,
                )
                .unwrap_or_else(|error| {
                    note_error(&format!("录音提示打开失败：{error}"));
                    None
                });
                let live_output = ld_core::settings_write::read_boolean_setting(
                    &self.settings_path,
                    "live_output",
                    true,
                )
                .unwrap_or_else(|error| {
                    note_error(&format!("实时上屏设置读取失败：{error}"));
                    false
                });
                note(&format!("diag live output: enabled={live_output}"));
                if self
                    .capture
                    .as_ref()
                    .and_then(Router::stream_fault)
                    .is_some()
                {
                    self.capture = None;
                }
                let arm = (|| {
                    if self.capture.is_none() {
                        self.capture = Some(Router::start()?);
                    }
                    let microphone = self.capture.as_ref().expect("microphone just opened");
                    Ok::<_, String>((microphone.info(), microphone.arm()?))
                })();
                let (format, (packets, pre_roll_frames)) = match arm {
                    Ok(armed) => armed,
                    Err(error) => {
                        self.machine.handle(HotkeyEvent::Cancel);
                        note_error(&format!("diag start audio: {error}"));
                        self.window
                            .set_status(&format!("麦克风不可用 · {error}"), false);
                        self.window.notify("麦克风不可用", &error);
                        return;
                    }
                };
                let process_name =
                    win32::foreground_process_name(win32::foreground_window()).unwrap_or_default();
                if self
                    .worker_sender
                    .send(WorkerCommand::Start {
                        #[cfg(test)]
                        probe: None,
                        session_id,
                        audio: packets,
                        origin: (!template).then(current_output_focus).flatten(),
                        input_rate: format.sample_rate,
                        channels: format.channels,
                        temporary: self.words.active(&process_name, Instant::now()),
                        context: if !template
                            && ld_core::settings_write::read_boolean_setting(
                                &self.settings_path,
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
                            && self.voice_settings.mode == DictationMode::Toggle
                            && !self.voice_settings.long_dictation
                            && self.voice_settings.toggle_silence_auto_stop)
                            .then_some(self.voice_settings.toggle_silence_ms),
                    })
                    .is_err()
                {
                    if let Some(microphone) = self.capture.as_ref() {
                        microphone.disarm();
                    }
                    self.machine.handle(HotkeyEvent::Cancel);
                    self.window
                        .notify("识别线程不可用", "请退出并重新启动 LocalDictation");
                    return;
                }
                note(&format!("diag session start {session_id}"));
                note(&format!(
                    "diag arm stage: armed total={}ms",
                    arm_started.elapsed().as_millis()
                ));
                self.session = Some(LiveSession {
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
                    format!("正在收听 · {}", self.voice_settings.hotkey.canonical())
                };
                self.window.set_status(&status, true);
            }
            Some(HotkeyAction::Finish { session_id }) => {
                let should_finish = self
                    .session
                    .as_ref()
                    .is_some_and(|live| live.session_id == session_id && !live.finalizing);
                if should_finish {
                    if let Some(microphone) = self.capture.as_ref() {
                        microphone.disarm();
                    }
                    if let Some(message) = self.capture.as_ref().and_then(Router::fault) {
                        cancel_session(
                            &mut self.machine,
                            &mut self.session,
                            &mut self.capture,
                            &self.worker_sender,
                            Some(&mut self.window),
                            &self.voice_settings,
                            &message,
                        );
                        return;
                    }
                    match request_finish(&mut self.machine, &self.worker_sender, session_id) {
                        Ok(()) => {
                            if let Some(live) = self.session.as_mut() {
                                self.finish_watch.start(session_id);
                                live.finalizing = true;
                                live.recording_indicator = None;
                                if live.template {
                                    live.template_job = Some(self.templates.arm(session_id));
                                }
                            }
                            self.window.set_status("正在定稿", false);
                        }
                        Err(failure) => {
                            let message = failure.message_for(session_id);
                            cancel_session(
                                &mut self.machine,
                                &mut self.session,
                                &mut self.capture,
                                &self.worker_sender,
                                Some(&mut self.window),
                                &self.voice_settings,
                                &message,
                            );
                        }
                    }
                }
            }
            Some(HotkeyAction::Cancel { session_id }) => {
                if self
                    .session
                    .as_ref()
                    .is_some_and(|live| live.session_id == session_id)
                {
                    cancel_session(
                        &mut self.machine,
                        &mut self.session,
                        &mut self.capture,
                        &self.worker_sender,
                        Some(&mut self.window),
                        &self.voice_settings,
                        "听写已取消；已输入的预览文字保留",
                    );
                }
            }
            None => {}
        }
    }
}
