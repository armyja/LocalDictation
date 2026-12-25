//! Controlled comparisons of the optional post-Finish preview path.
use super::*;

fn fixture() -> (Worker, Vec<i16>) {
    let model = PathBuf::from(std::env::var_os("LD_MODEL_DIR").expect("LD_MODEL_DIR"));
    let wav = ld_core::load_wav(&model.join("test_wavs/2.wav")).unwrap();
    (Worker::new(&model), wav.samples)
}

fn compare(a: &Run, b: &Run) {
    // A panic must not print the two transcripts.
    assert!(!a.result.0.is_empty() && !a.result.1.is_empty());
    assert!(a.result == b.result, "raw or formatted final differed");
    assert_eq!(a.endpoints, b.endpoints);
    assert!(a.delivery_latency.is_some() && b.delivery_latency.is_some());
}

#[test]
fn skipping_display_preserves_an_endpoint_and_empty_final_fallback() {
    struct EmptyFinal;
    impl ld_core::RecognizerStream for EmptyFinal {
        fn feed(&mut self, _: &[i16]) -> Result<ld_core::StreamUpdate, ld_core::AsrError> {
            Ok(ld_core::StreamUpdate {
                preview: "retained".into(),
                endpoint: Some(ld_core::EndpointEvent {
                    audio_time_s: 0.04,
                    text: "retained".into(),
                }),
            })
        }
        fn finish(&mut self) -> Result<String, ld_core::AsrError> {
            Ok(" ".into())
        }
    }
    let mut d = Dictation::new(EmptyFinal);
    let mut probe = Probe {
        stages: Stages::default(),
        done: mpsc::channel().0,
        gate: None,
        baseline_start: false,
        omit: true,
        formatting: None,
    };
    assert!(!probe.skip_preview(false));
    let samples = [1; CHUNK_SAMPLES];
    probe.finish_received();
    probe.block(&samples);
    let update = d.feed(&samples).unwrap().unwrap();
    probe.endpoint(d.drain_endpoint());
    probe.recognized(&update.text);
    assert!(probe.skip_preview(true));
    assert_eq!(probe.stages.endpoints, [CHUNK_SAMPLES]);
    assert_eq!(d.finish().unwrap().text, "retained");
}

fn cancel_during_first_packet(worker: &Worker, pcm: &[i16]) {
    let mut machine = HoldHotkeyMachine::new();
    assert!(matches!(
        machine.handle(HotkeyEvent::TriggerDown),
        Some(HotkeyAction::Start { session_id: 1 })
    ));
    let mut live = test_live(1, false);
    live.live_output = true;
    let mut session = Some(live);
    let (send, audio) = mpsc::channel();
    worker
        .commands
        .send(WorkerCommand::Start {
            origin: None,
            probe: None,
            session_id: 1,
            audio,
            input_rate: RATE as u32,
            channels: 1,
            context: String::new(),
            temporary: vec![],
            process_name: worker.app.clone(),
            template: false,
            silence_ms: None,
            pre_roll_frames: 0,
        })
        .unwrap();
    // One large packet: the worker continues decoding the same packet
    // before it can take Cancel. Late snapshots must not reach the sink.
    send.send(packet(pcm)).unwrap();
    assert!(matches!(
        worker.events.recv_timeout(WAIT),
        Ok(UiEvent::Worker(WorkerEvent::OpenedSession {
            session_id: 1,
            ..
        }))
    ));
    assert!(matches!(
        worker.events.recv_timeout(WAIT),
        Ok(UiEvent::Worker(WorkerEvent::Partial { session_id: 1, .. }))
    ));
    assert!(preview_target(&mut session, 1).is_some());
    cancel_session(
        &mut machine,
        &mut session,
        &mut None,
        &worker.commands,
        None,
        &VoiceSettings::default(),
        "test",
    );
    drop(send);
    let mut late = 0;
    loop {
        match worker.events.recv_timeout(WAIT) {
            Ok(UiEvent::Worker(WorkerEvent::Partial { session_id: 1, .. })) => {
                assert!(preview_target(&mut session, 1).is_none());
                late += 1;
            }
            Ok(UiEvent::Worker(WorkerEvent::Cancelled { session_id: 1 })) => break,
            _ => panic!("cancelled utterance must not finalize"),
        }
    }
    assert!(late > 0);
    assert!(matches!(
        machine.handle(HotkeyEvent::TriggerDown),
        Some(HotkeyAction::Start { session_id: 2 })
    ));
    eprintln!("cancel_late_rejected={late}");
}

#[test]
#[ignore = "isolated worker and model samples, requires LD_MODEL_DIR"]
fn finish_integrity() {
    let (worker, mut pcm) = fixture();
    cancel_during_first_packet(&worker, &pcm);
    let next = replay(
        &worker,
        2,
        &pcm,
        Mode {
            audit: true,
            omit: true,
            ..Mode::default()
        },
    );
    assert!(next.first.is_some() && next.delivery_latency.is_some());
    // A pause long enough for a real endpoint, followed by a non-block-aligned tail.
    let n = pcm.len();
    pcm.resize(n + 3 * RATE, 0);
    pcm.extend_from_within(..n);
    pcm.push(1);
    assert_ne!(pcm.len() % CHUNK_SAMPLES, 0);
    let mode = Mode {
        queued: true,
        audit: true,
        omit: false,
    };
    let a = replay(&worker, 3, &pcm, mode);
    let b = replay(&worker, 4, &pcm, Mode { omit: true, ..mode });
    compare(&a, &b);
    assert!(!a.endpoints.is_empty());
    assert!(a.row["eligible"].as_u64().unwrap() > 0);
    assert_eq!(a.row["eligible"], b.row["eligible"]);
    assert_eq!(a.row["late_partials"], a.row["eligible"]);
    assert_eq!(b.row["late_partials"], 0);
    eprintln!(
        "integrity_samples={} endpoints={} omitted={} next_preview=true",
        pcm.len(),
        a.endpoints.len(),
        b.row["eligible"]
    );
}

#[test]
#[ignore = "paced desktop tail ABBA comparison, requires the stock LD_MODEL_DIR"]
fn desktop_tail_abba() {
    paired_desktop(false);
}

#[test]
#[ignore = "paced desktop startup ABBA comparison, requires the stock LD_MODEL_DIR"]
fn desktop_startup_abba() {
    paired_desktop(true);
}

fn paired_desktop(startup: bool) {
    let (tag, variable) = if startup {
        ("startup", "LD_STARTUP_BLOCKS")
    } else {
        ("tail", "LD_TAIL_BLOCKS")
    };
    let model = PathBuf::from(std::env::var_os("LD_MODEL_DIR").unwrap());
    assert_eq!(
        model.file_name().unwrap(),
        ld_windows::model_path::MODEL_DIR_NAME
    );
    let worker = Worker::new(&model);
    let blocks = std::env::var(variable)
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(1);
    assert!((1..=10).contains(&blocks));
    let mut id = 0;
    let mut arms = [Vec::new(), Vec::new()];
    for &clip in &[2, 1, 0, 3, 2, 1, 2, 0, 3, 2][..blocks] {
        let wav = ld_core::load_wav(&model.join(format!("test_wavs/{clip}.wav"))).unwrap();
        id += 1;
        let warm = replay(
            &worker,
            id,
            &wav.samples,
            Mode {
                queued: true,
                ..Mode::default()
            },
        );
        for conservative in [true, false, false, true] {
            id += 1;
            if !startup {
                std::fs::write(
                    worker.directory.join("settings.toml"),
                    format!("learning_enabled = false\nconservative_tail = {conservative}\n"),
                )
                .unwrap();
            }
            let run = replay_with_startup(
                &worker,
                id,
                &wav.samples,
                Mode {
                    audit: true,
                    ..Mode::default()
                },
                startup.then_some(conservative),
            );
            compare(&warm, &run);
            assert!(run.first.is_some() && run.delivery_latency.is_some());
            eprintln!(
                "{tag}_sample={}",
                json!({"clip":clip,"control":conservative,"run":run.row})
            );
            arms[usize::from(!conservative)].push(run);
        }
    }
    for runs in &arms {
        eprintln!("{tag}_summary={}", summarize(runs));
    }
}

#[test]
#[ignore = "timed ABBA comparison, requires LD_MODEL_DIR"]
fn finish_abba() {
    let (worker, pcm) = fixture();
    let blocks = std::env::var("LD_FINISH_BLOCKS")
        .map(|v| v.parse::<usize>().unwrap())
        .unwrap_or(1);
    assert!((1..=10).contains(&blocks));
    let mut id = 1;
    let warm = replay(
        &worker,
        id,
        &pcm,
        Mode {
            queued: true,
            ..Mode::default()
        },
    );
    for queued in [false, true] {
        let mut arms = [Vec::new(), Vec::new()];
        for _ in 0..blocks {
            for omit in [false, true, true, false] {
                id += 1;
                let run = replay(
                    &worker,
                    id,
                    &pcm,
                    Mode {
                        queued,
                        omit,
                        audit: false,
                    },
                );
                compare(&warm, &run);
                if queued {
                    assert_eq!(run.row["eligible"], warm.row["eligible"]);
                    assert!(run.row["eligible"].as_u64().unwrap() > 0);
                    assert_eq!(
                        run.row["late_partials"],
                        run.row["preview_sent_after_finish"]
                    );
                } else {
                    assert!(run.first.is_some());
                }
                eprintln!("finish_sample={}", run.row);
                arms[usize::from(omit)].push(run);
            }
        }
        for (arm, runs) in arms.iter().enumerate() {
            let affected = runs
                .iter()
                .filter(|r| r.row["eligible"].as_u64().unwrap() > 0)
                .count();
            eprintln!(
                "finish_summary={}",
                json!({"queued":queued,"omit":arm==1,"affected":affected,"metrics":summarize(runs)})
            );
        }
    }
}

#[test]
#[ignore = "paced desktop pause/restart comparison with stock model, memory sink"]
fn pause_replay() {
    let model = PathBuf::from(std::env::var_os("LD_MODEL_DIR").unwrap());
    let mut worker = Worker::new(&model);
    worker.app = "offline-fixture.exe".into();
    let configure = |on: bool| {
        std::fs::write(
            worker.directory.join("settings.toml"),
            format!("learning_enabled = false\nspeech_repair = true\npause_precompute = {on}\n"),
        )
        .unwrap()
    };
    let clip = |i| {
        ld_core::load_wav(&model.join(format!("test_wavs/{i}.wav")))
            .unwrap()
            .samples
    };
    let mode = Mode {
        audit: true,
        ..Mode::default()
    };
    let mut restart = clip(1);
    restart.resize(restart.len() + RATE, 0);
    restart.extend(clip(2));
    configure(true);
    cancel_during_first_packet(&worker, &restart);
    let b = replay(&worker, 2, &restart, mode);
    configure(false);
    let a = replay(&worker, 3, &restart, mode);
    assert!(a.result == b.result && a.endpoints == b.endpoints && a.retraction == b.retraction);
    assert!(b.row["pause"][1].as_u64().unwrap() > 0);
    eprintln!("pause_restart={}", b.row);
    let mut runs = [vec![], vec![]];
    let mut id = 3;
    let rounds = std::env::var("LD_PAUSE_ROUNDS")
        .map(|s| s.parse::<usize>().unwrap())
        .unwrap_or(1);
    assert!((1..=5).contains(&rounds));
    for round in 0..rounds {
        for i in 0..4 {
            let mut pcm = clip(i);
            let ms = [0, 480, 800, 1200, 800][(round + i) % 5];
            pcm.resize(pcm.len() + ms * 16, 0);
            for idx in [(round + i) % 2, 1 - (round + i) % 2] {
                id += 1;
                configure(idx == 1);
                let run = replay(&worker, id, &pcm, mode);
                assert!(!run.result.0.is_empty() && run.row["missed"] == 0);
                eprintln!(
                    "pause_run={}",
                    json!({"i":i,"round":round,"enabled":idx==1,"silence_ms":ms,"data":run.row})
                );
                runs[idx].push(run);
            }
            let a = runs[0].last().unwrap();
            let b = runs[1].last().unwrap();
            assert!(
                a.result == b.result && a.endpoints == b.endpoints && a.retraction == b.retraction
            );
        }
    }
    assert!(runs[1].iter().any(|v| v.row["pause"][2] == 1));
    for arm in runs {
        eprintln!("pause_summary={}", summarize(&arm));
    }
}

/// Audio from known synthetic utterances only. Never read a live field. The
/// optional replacement is observed immediately before the focus gate.
#[test]
#[ignore = "offline 16kHz mono synthetic fixture, requires LD_REPAIR_SAMPLES and LD_MODEL_DIR"]
fn retraction_acoustic_probe() {
    let dir = PathBuf::from(std::env::var_os("LD_REPAIR_SAMPLES").unwrap());
    let model = PathBuf::from(std::env::var_os("LD_MODEL_DIR").unwrap());
    let mut worker = Worker::new(&model);
    worker.app = "offline-fixture.exe".into();
    let path = worker.directory.join("settings.toml");
    std::fs::write(
        &path,
        "learning_enabled = false\nspeech_repair = true\npause_precompute = true\n",
    )
    .unwrap();
    let profile = load_runtime_profile(&path).unwrap();
    let norm = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '%' | '％' | '.' | ':'))
            .collect::<String>()
            .to_lowercase()
    };
    let (
        mut total,
        mut needed,
        mut edited,
        mut correct,
        mut before_ok,
        mut after_ok,
        mut over,
        mut lost,
    ) = (0, 0, 0, 0, 0, 0, 0, 0);
    for (i, row) in include_str!("../repair/cases.tsv")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .enumerate()
    {
        let fields: Vec<_> = row.split('\t').collect();
        let expected = if fields[2] == "=" {
            fields[1]
        } else {
            needed += 1;
            fields[2]
        };
        let reference = pause::Draft::build(&profile, expected, &worker.app, &[], false).text;
        let mut samples = ld_core::load_wav(&dir.join(format!("{i}.wav")))
            .unwrap()
            .samples;
        samples.resize(samples.len() + RATE / 2, 0);
        let run = replay(
            &worker,
            100 + i as u64,
            &samples,
            Mode {
                queued: true,
                audit: true,
                omit: false,
            },
        );
        let input = &run.result.1;
        let changed = run.retraction.is_some();
        let equal_before = norm(input) == norm(&reference);
        let candidate = run.retraction.as_deref().unwrap_or(input);
        let equal_after = norm(candidate) == norm(&reference);
        if changed && !equal_after && fields[0] == "time" {
            let same = norm(&candidate.replace('点', ":").replace('分', "")) == norm(&reference);
            eprintln!("time_miss_index={i} same_after_unit_normalization={same}");
        }
        before_ok += usize::from(equal_before);
        after_ok += usize::from(equal_after);
        over += usize::from(changed && fields[2] == "=");
        lost += usize::from(equal_before && !equal_after);
        edited += usize::from(changed);
        correct += usize::from(changed && equal_after && fields[2] != "=");
        total += 1;
        eprintln!(
            "acoustic_case={i} group={} edit={changed} before={equal_before} after={equal_after}",
            fields[0]
        );
    }
    eprintln!("acoustic_summary total={total} need={needed} edits={edited} exact_edits={correct} before={before_ok} after={after_ok} over={over} lost={lost}");
    assert_eq!((lost, over), (0, 0));
    assert!(after_ok >= before_ok && correct > 0);
}
