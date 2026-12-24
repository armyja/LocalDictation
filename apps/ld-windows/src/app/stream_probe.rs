//! Opt-in Windows benchmark. Only compiled into the test binary. The capture
//! clock and the receiver are simulated, the recognizer and formatter are real.
use super::*;
use serde_json::{json, Value};

mod finish;

const RATE: usize = ld_core::SAMPLE_RATE as usize;
const WAIT: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Stages {
    pause: [usize; 3],
    pause_work: Duration,
    retraction: Option<String>,
    packet: Option<Instant>,
    first_text: Option<Instant>,
    finish: Option<Instant>,
    drained: Option<Instant>,
    decoded: Option<Instant>,
    formatted: Option<Instant>,
    samples: usize,
    samples_at_finish: usize,
    capture: Option<Vec<i16>>,
    endpoints: Vec<usize>,
    eligible: usize,
    sent: usize,
    preview_time: Duration,
}

#[derive(Default, Clone, Copy)]
struct Mode {
    queued: bool,
    omit: bool,
    audit: bool,
}

// The sender is owned by exactly one session. No shared clock or diagnostics
// registry across tests. The measurements cross threads only at teardown.
pub(super) struct Probe {
    pub(super) baseline_start: bool,
    stages: Stages,
    done: mpsc::Sender<Stages>,
    gate: Option<Receiver<()>>,
    omit: bool,
    formatting: Option<Instant>,
}

impl Probe {
    pub(super) fn opened(&mut self) {
        if let Some(gate) = self.gate.take() {
            gate.recv_timeout(WAIT).expect("backlog barrier");
        }
    }

    pub(super) fn packet(&mut self) {
        self.stages.packet.get_or_insert_with(Instant::now);
    }

    pub(super) fn block(&mut self, pcm: &[i16]) {
        self.stages.samples += pcm.len();
        if let Some(record) = &mut self.stages.capture {
            record.extend_from_slice(pcm);
        }
    }

    pub(super) fn endpoint(&mut self, event: Option<ld_core::EndpointEvent>) {
        if event.is_some() {
            self.stages.endpoints.push(self.stages.samples);
        }
    }

    pub(super) fn skip_preview(&mut self, finishing: bool) -> bool {
        if !finishing {
            return false;
        }
        self.stages.eligible += 1;
        if !self.omit {
            self.formatting = Some(Instant::now());
        }
        self.omit
    }

    pub(super) fn preview_sent(&mut self) {
        if let Some(start) = self.formatting.take() {
            self.stages.preview_time += start.elapsed();
            self.stages.sent += 1;
        }
    }

    pub(super) fn recognized(&mut self, text: &str) {
        if !text.is_empty() {
            self.stages.first_text.get_or_insert_with(Instant::now);
        }
    }

    pub(super) fn finish_received(&mut self) {
        self.stages.samples_at_finish = self.stages.samples;
        self.stages.finish.get_or_insert_with(Instant::now);
    }

    pub(super) fn drained(&mut self) {
        self.stages.drained = Some(Instant::now());
    }

    pub(super) fn decoded(&mut self) {
        self.stages.decoded = Some(Instant::now());
    }

    pub(super) fn pause(&mut self, state: &pause::Pause) {
        self.stages.pause = state.counts;
        self.stages.pause_work = state.work;
    }

    pub(super) fn formatted(&mut self, decision: &repair::Decision) {
        self.stages.formatted = Some(Instant::now());
        if let repair::Decision::Remove(candidate) = decision {
            self.stages.retraction = Some(candidate.clone());
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.done.send(std::mem::take(&mut self.stages));
    }
}

struct Worker {
    app: String,
    commands: mpsc::Sender<WorkerCommand>,
    events: Receiver<UiEvent>,
    handle: Option<JoinHandle<()>>,
    directory: PathBuf,
    ready: Duration,
}

impl Worker {
    fn new(model: &Path) -> Self {
        assert!(
            std::env::var_os("LD_CAPTURE_WAV").is_none(),
            "unset LD_CAPTURE_WAV"
        );
        let directory = std::env::temp_dir().join(ld_core::utterance_store::next_uuid_hex());
        std::fs::create_dir(&directory).unwrap();
        let settings = directory.join("settings.toml");
        std::fs::write(&settings, "learning_enabled = false\n").unwrap();
        let (tx, events) = mpsc::channel();
        let start = Instant::now();
        let (commands, handle) = spawn_recognizer(model.to_owned(), settings, tx);
        let mut worker = Self {
            app: String::new(),
            commands,
            events,
            handle: Some(handle),
            directory,
            ready: Duration::ZERO,
        };
        assert!(matches!(
            worker.events.recv_timeout(WAIT),
            Ok(UiEvent::Worker(WorkerEvent::Ready))
        ));
        worker.ready = start.elapsed();
        worker
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.commands.send(WorkerCommand::Shutdown);
        let stopped = self.handle.take().unwrap().join().is_ok();
        let clean = std::fs::remove_dir_all(&self.directory).is_ok();
        if !thread::panicking() {
            assert!(stopped && clean);
            assert!(
                self.events.try_recv().is_err(),
                "unexpected late worker event"
            );
        }
    }
}

#[derive(Default)]
struct Sink {
    preview: StablePreview,
    first_write: Option<Instant>,
    last_write: Option<Instant>,
    max_gap: Duration,
    writes: usize,
    dropped: usize,
    final_writes: usize,
    missed: usize,
}

impl Sink {
    fn observe(&mut self, now: Instant, changed: bool, delivered: bool, is_final: bool) {
        if !delivered {
            self.missed += 1;
        } else if changed {
            if let Some(last) = self.last_write {
                self.max_gap = self.max_gap.max(now.duration_since(last));
            }
            self.first_write.get_or_insert(now);
            self.last_write = Some(now);
            self.writes += 1;
            self.final_writes += usize::from(is_final);
        }
    }

    fn partial(&mut self, trigger: Instant, text: &str) {
        let changed = self
            .preview
            .offer(text, trigger.elapsed().as_secs_f64(), false)
            .is_some();
        self.observe(Instant::now(), changed, true, false);
    }

    fn tick(&mut self, trigger: Instant) {
        let changed = self
            .preview
            .flush(trigger.elapsed().as_secs_f64())
            .is_some();
        self.observe(Instant::now(), changed, true, false);
    }

    fn finish(&mut self, trigger: Instant, text: &str) {
        let changed = self
            .preview
            .offer(text, trigger.elapsed().as_secs_f64(), true)
            .is_some();
        self.observe(Instant::now(), changed, !text.is_empty(), true);
    }
}

fn offset(samples: usize) -> Duration {
    Duration::from_secs_f64(samples as f64 / RATE as f64)
}

fn ms(d: Duration) -> f64 {
    d.as_micros() as f64 / 1000.0
}

fn distribution(mut values: Vec<f64>) -> Value {
    if values.len() < 20 {
        return json!({"n":values.len(),"raw_ms":values});
    }
    values.sort_by(f64::total_cmp);
    let nth = |p: usize| values[(p * values.len()).div_ceil(100) - 1];
    json!({"n":values.len(),"p50_ms":nth(50),"p95_ms":nth(95)})
}

struct Run {
    row: Value,
    retraction: Option<String>,
    // Only used for equality checks. Never include these strings in reports.
    result: (String, String),
    endpoints: Vec<usize>,
    raw: Option<Duration>,
    first: Option<Duration>,
    final_latency: Duration,
    delivery_latency: Option<Duration>,
}

fn summarize(runs: &[Run]) -> Value {
    json!({
        "sessions":runs.len(),
        "trigger_to_first_raw":distribution(runs.iter().filter_map(|r| r.raw.map(ms)).collect()),
        "trigger_to_preview":distribution(runs.iter().filter_map(|r| r.first.map(ms)).collect()),
        "no_preview":runs.iter().filter(|r| r.first.is_none()).count(),
        "release_to_formatted":distribution(runs.iter().map(|r| ms(r.final_latency)).collect()),
        "release_to_sink":distribution(runs.iter().filter_map(|r| r.delivery_latency.map(ms)).collect()),
        "undelivered":runs.iter().filter(|r| r.delivery_latency.is_none()).count(),
    })
}

fn packet(samples: &[i16]) -> CapturePacket {
    CapturePacket::new(samples.iter().map(|&v| f32::from(v) / 32768.0).collect())
}

fn replay(worker: &Worker, id: u64, pcm: &[i16], mode: Mode) -> Run {
    replay_with_startup(worker, id, pcm, mode, None)
}

// Some selects identical 10ms capture packets during startup for both
// arms, with only the worker's feed boundaries changing.
fn replay_with_startup(
    worker: &Worker,
    id: u64,
    pcm: &[i16],
    mode: Mode,
    baseline: Option<bool>,
) -> Run {
    assert!(!pcm.is_empty());
    let (done, stats) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    let (send, audio) = mpsc::sync_channel(audio::AUDIO_QUEUE_CAPACITY);
    let trigger = Instant::now();
    worker
        .commands
        .send(WorkerCommand::Start {
            origin: None,
            probe: Some(Box::new(Probe {
                stages: Stages {
                    capture: mode.audit.then(Vec::new),
                    ..Stages::default()
                },
                done,
                gate: mode.queued.then_some(gate),
                omit: mode.omit,
                baseline_start: baseline.unwrap_or(false),
                formatting: None,
            })),
            session_id: id,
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

    let mut sink = Sink::default();
    let mut sent = 0;
    let mut slip = Duration::ZERO;
    let mut opened = false;
    if mode.queued {
        // Hold the decoder until both the entire clip and Finish are queued.
        // The worker must observe Finish before consuming any of these samples.
        assert!(matches!(worker.events.recv_timeout(WAIT),
            Ok(UiEvent::Worker(WorkerEvent::OpenedSession {session_id,..})) if session_id == id));
        opened = true;
        for block in pcm.chunks(960) {
            send.try_send(packet(block)).expect("backlog exceeds queue");
        }
        sent = pcm.len();
    }
    let deadline = trigger + offset(pcm.len()) + WAIT;
    while sent < pcm.len() {
        let now = Instant::now();
        assert!(now < deadline, "no terminal event");
        // Schedule each packet at the capture time of its LAST sample.
        let chunk = if baseline.is_some() && sent < STARTUP_SAMPLES {
            RATE / 100
        } else {
            CHUNK_SAMPLES
        };
        let end = (sent + chunk).min(pcm.len());
        let due = trigger + offset(end);
        if now >= due {
            slip = slip.max(now - due);
            send.try_send(packet(&pcm[sent..end]))
                .expect("capture overflow");
            sent = end;
            continue;
        }
        let wake = (now + Duration::from_millis(10)).min(due);
        match worker
            .events
            .recv_timeout(wake.saturating_duration_since(Instant::now()))
        {
            Ok(UiEvent::Worker(WorkerEvent::OpenedSession { session_id, .. }))
                if session_id == id =>
            {
                opened = true
            }
            Ok(UiEvent::Worker(WorkerEvent::Partial {
                session_id, text, ..
            })) if session_id == id => {
                sink.partial(trigger, &text);
            }
            Err(RecvTimeoutError::Timeout) => sink.tick(trigger),
            _ => panic!("unexpected worker event during replay"),
        }
    }
    let first_preview = sink.first_write;
    let release = Instant::now();
    worker
        .commands
        .send(WorkerCommand::Finish { session_id: id })
        .unwrap();
    if mode.queued {
        resume.send(()).unwrap();
    }
    drop(send);
    let (final_received, delivered, result) =
        wait_final(worker, id, &mut sink, trigger, deadline, &mut opened);
    let t = stats.recv_timeout(WAIT).unwrap();
    let finish = t.finish.unwrap();
    let drained = t.drained.unwrap();
    let decoded = t.decoded.unwrap();
    let formatted = t.formatted.unwrap();
    assert!(opened && release <= finish && finish <= drained && drained <= decoded);
    assert!(decoded <= formatted && formatted <= final_received && final_received <= delivered);
    assert_eq!(t.samples, pcm.len());
    if let Some(captured) = t.capture {
        assert!(captured == pcm, "lost, repeated or reordered samples");
    }
    if mode.queued {
        assert_eq!(t.samples_at_finish, 0);
    }
    assert_eq!(t.sent, if mode.omit { 0 } else { t.eligible });
    let first = first_preview.map(|at| at - trigger);
    let raw = t.first_text.map(|at| at - trigger);
    let final_latency = formatted - release;
    let delivery_latency = (sink.missed == 0).then_some(delivered - release);
    let row = json!({
        "session":id,"clock":"simulated_trigger_ms","sink":"memory","samples":sent,
        "pause":t.pause,"pause_work_us":t.pause_work.as_micros() as u64,
        "queued":mode.queued,"omit":mode.omit,"endpoints":t.endpoints.len(),
        "samples_after_finish":sent-t.samples_at_finish,"eligible":t.eligible,
        "preview_sent_after_finish":t.sent,"preview_work_us":t.preview_time.as_micros() as u64,
        "max_send_late_ms":ms(slip),"trigger_to_first_packet_ms":ms(t.packet.unwrap()-trigger),
        "trigger_to_first_raw_ms":raw.map(ms),
        "trigger_to_preview_ms":first.map(ms),"trigger_to_release_ms":ms(release-trigger),
        "release_to_worker_ms":ms(finish-release),"drain_ms":ms(drained-finish),
        "tail_decode_ms":ms(decoded-drained),"format_final_ms":ms(formatted-decoded),
        "release_to_formatted_ms":ms(final_latency),"release_to_received_ms":ms(final_received-release),
        "release_to_sink_ms":delivery_latency.map(ms),"writes":sink.writes,"final_writes":sink.final_writes,
        "missed":sink.missed,"late_partials":sink.dropped,"max_write_gap_ms":ms(sink.max_gap),
        "rewrites":sink.preview.rewrites(),"max_removed_chars":sink.preview.max_backspaces(),
    });
    Run {
        row,
        retraction: t.retraction,
        result,
        endpoints: t.endpoints,
        raw,
        first,
        final_latency,
        delivery_latency,
    }
}

fn wait_final(
    worker: &Worker,
    id: u64,
    sink: &mut Sink,
    trigger: Instant,
    deadline: Instant,
    opened: &mut bool,
) -> (Instant, Instant, (String, String)) {
    loop {
        let now = Instant::now();
        assert!(now < deadline);
        match worker.events.recv_timeout(deadline - now) {
            Ok(UiEvent::Worker(WorkerEvent::OpenedSession { session_id, .. }))
                if session_id == id =>
            {
                *opened = true
            }
            Ok(UiEvent::Worker(WorkerEvent::Partial { session_id, .. })) if session_id == id => {
                sink.dropped += 1
            }
            Ok(UiEvent::Worker(WorkerEvent::Finalized {
                session_id,
                text,
                raw_text,
                ..
            })) if session_id == id => {
                let received = Instant::now();
                sink.finish(trigger, &text);
                return (received, Instant::now(), (raw_text, text));
            }
            _ => panic!("missing or unexpected terminal event"),
        }
    }
}

#[test]
fn small_samples_are_raw_and_percentiles_are_nearest_rank() {
    assert_eq!(offset(RATE), Duration::from_secs(1));
    assert_eq!(offset(640), Duration::from_millis(40));
    assert_eq!(distribution(vec![]), json!({"n":0,"raw_ms":[]}));
    assert_eq!(distribution(vec![2., 1.])["raw_ms"], json!([2., 1.]));
    assert_eq!(
        distribution((1..=20).rev().map(f64::from).collect()),
        json!({"n":20,"p50_ms":10.0,"p95_ms":19.0})
    );
}

#[test]
fn receipt_is_distinct_from_a_write_or_a_miss() {
    let start = Instant::now();
    let mut unchanged = Sink::default();
    unchanged.partial(start, "abc");
    unchanged.finish(start, "abc");
    assert_eq!(
        (unchanged.writes, unchanged.final_writes, unchanged.missed),
        (1, 0, 0)
    );
    let mut changed = Sink::default();
    changed.partial(start, "abc");
    changed.finish(start, "ax");
    assert_eq!(
        (changed.preview.rewrites(), changed.preview.max_backspaces()),
        (1, 2)
    );
    let mut empty = Sink::default();
    empty.finish(start, "");
    assert_eq!((empty.writes, empty.missed), (0, 1));
}

#[test]
#[ignore = "real-time sample replay, requires LD_MODEL_DIR"]
fn paced_worker_replay() {
    let model = PathBuf::from(std::env::var_os("LD_MODEL_DIR").expect("LD_MODEL_DIR"));
    let worker = Worker::new(&model);
    eprintln!("paced_ready_ms={}", ms(worker.ready));
    let rounds = std::env::var("LD_STREAM_ROUNDS")
        .map(|v| v.parse::<usize>().unwrap())
        .unwrap_or(1);
    assert!((1..=10).contains(&rounds));
    let mut runs = Vec::new();
    for _ in 0..rounds {
        for clip in 0..4 {
            let wav =
                ld_core::load_wav(&model.join("test_wavs").join(format!("{clip}.wav"))).unwrap();
            let run = replay(
                &worker,
                runs.len() as u64 + 1,
                &wav.samples,
                Mode::default(),
            );
            assert!(
                run.row["trigger_to_release_ms"].as_f64().unwrap() >= ms(offset(wav.samples.len()))
            );
            eprintln!("paced_sample={}", run.row);
            runs.push(run);
        }
    }
    eprintln!("paced_summary={}", summarize(&runs));
    assert!(runs.iter().all(|r| r.delivery_latency.is_some()));
}
