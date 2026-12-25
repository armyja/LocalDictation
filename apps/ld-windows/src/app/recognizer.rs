use super::*;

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

pub(super) fn spawn_recognizer(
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
                let contents = ld_core::bpe_vocab::generate(&bytes).map_err(|e| e.to_string())?;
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
                    check_edit_watch(settings_path, &mut edit_watch, &profile, &mut pending_read);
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
                        let stock_desktop =
                            !template && model_dir_name == ld_windows::model_path::MODEL_DIR_NAME;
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
                        if let Some(probe) = active.as_mut().and_then(|item| item.probe.as_mut()) {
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
                    if let Some(next) =
                        watch_for_accepted_session(accepted_watch_session, command, Instant::now())
                    {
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
    while let Some(block) = take_full_chunk(&mut active.pending, &mut active.startup_remaining) {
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
                || pause::Draft::build(profile, raw, &active.process_name, history, active.repair),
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
pub(super) const STARTUP_SAMPLES: usize = ld_core::SAMPLE_RATE as usize * 1600 / 1000;

pub(super) fn take_full_chunk(
    pending: &mut Vec<i16>,
    startup_remaining: &mut usize,
) -> Option<Vec<i16>> {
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

pub(super) fn take_tail(pending: &mut Vec<i16>) -> Vec<i16> {
    std::mem::take(pending)
}
