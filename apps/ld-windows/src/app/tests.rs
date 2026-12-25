use super::*;
use std::process::Command;

#[test]
#[ignore = "isolated 32 s timing comparison; no tray, hooks or recording"]
fn idle_pump_reports_wakeups_stats_and_thread_cpu() {
    use windows_sys::Win32::{
        Foundation::{FILETIME, HANDLE},
        System::Threading::{GetCurrentThread, GetThreadTimes},
        UI::WindowsAndMessaging::{KillTimer, PeekMessageW, SetTimer, MSG, PM_REMOVE, WM_TIMER},
    };
    #[link(name = "kernel32")]
    extern "system" {
        fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
    }
    fn cpu() -> (u64, u64) {
        let to_u64 = |x: FILETIME| ((x.dwHighDateTime as u64) << 32) | x.dwLowDateTime as u64;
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
                        std::hint::black_box(std::fs::metadata(&path).unwrap().modified().unwrap());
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
