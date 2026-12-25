//! P1 replay CLI: run the X-ASR streaming Transducer over fixed WAV fixtures
//! and emit machine-readable JSONL for comparison against the Python
//! baseline (`legacy/scripts/eval_replay.py`, `benchmarks/rust-port/inputs.json`).
//!
//! Usage:
//!   ld-replay --model-dir <dir> --audio <file.wav> [--audio <file.wav> ...]
//!             [--threads N] [--hotword TERM]... [--hotword-score F]
//!             [--bpe-vocab PATH] [--jsonl PATH]
//!
//! Output is one JSON object per line: `run_start`, then per file
//! `session_start` / `partial*` / `endpoint*` / `final` (or `file_error`),
//! then `run_summary`. Raw ASR text only — no post-processing.

use std::fs::{self, File};
use std::io::{self, LineWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use ld_asr_sherpa::sherpa_onnx;
use ld_asr_sherpa::{EngineConfig, XasrEngine};
use ld_core::replay::ReplayEvent;
use ld_core::{
    CHUNK_BYTES, DEFAULT_HOTWORD_SCORE, DEFAULT_THREADS, FINAL_SILENCE_MS, MAX_ACTIVE_PATHS,
    SAMPLE_RATE,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[cfg(test)]
mod hotword_matrix;

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("ld-replay: {error}");
            ExitCode::from(2)
        }
    }
}

struct Args {
    model_dir: PathBuf,
    audio: Vec<PathBuf>,
    threads: i32,
    hotwords: Vec<String>,
    hotword_score: f32,
    bpe_vocab: Option<PathBuf>,
    jsonl: Option<PathBuf>,
}

fn usage() -> String {
    "usage: ld-replay --model-dir <dir> --audio <file.wav> [--audio <file.wav> ...]\n".to_string()
        + "         [--threads N] [--hotword TERM]... [--hotword-score F]\n"
        + "         [--bpe-vocab PATH] [--jsonl PATH]\n"
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut args = Args {
        model_dir: PathBuf::new(),
        audio: Vec::new(),
        threads: DEFAULT_THREADS,
        hotwords: Vec::new(),
        hotword_score: DEFAULT_HOTWORD_SCORE,
        bpe_vocab: None,
        jsonl: None,
    };
    let mut model_dir_set = false;
    let mut i = 0;
    while i < argv.len() {
        // Consume the value belonging to a flag and return its index.
        macro_rules! value {
            ($flag:expr) => {{
                i += 1;
                argv.get(i)
                    .ok_or_else(|| format!("{} requires a value", $flag))?
                    .clone()
            }};
        }
        match argv[i].as_str() {
            "--model-dir" => {
                args.model_dir = PathBuf::from(value!("--model-dir"));
                model_dir_set = true;
            }
            "--audio" => args.audio.push(PathBuf::from(value!("--audio"))),
            "--threads" => {
                let raw = value!("--threads");
                args.threads = raw
                    .parse()
                    .map_err(|_| format!("--threads expects an integer, got {raw}"))?;
            }
            "--hotword" => args.hotwords.push(value!("--hotword")),
            "--hotword-score" => {
                let raw = value!("--hotword-score");
                args.hotword_score = raw
                    .parse()
                    .map_err(|_| format!("--hotword-score expects a number, got {raw}"))?;
            }
            "--bpe-vocab" => args.bpe_vocab = Some(PathBuf::from(value!("--bpe-vocab"))),
            "--jsonl" => args.jsonl = Some(PathBuf::from(value!("--jsonl"))),
            "--help" | "-h" => {
                eprint!("{}", usage());
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument {other}\n\n{}", usage())),
        }
        i += 1;
    }
    if !model_dir_set {
        return Err(format!("--model-dir is required\n\n{}", usage()));
    }
    if args.audio.is_empty() {
        return Err(format!("at least one --audio is required\n\n{}", usage()));
    }
    if args.threads <= 0 {
        return Err("--threads must be positive".into());
    }
    Ok(args)
}

/// Documented deviations from the Python reference. Surfaced in every run so
/// comparisons never silently assume parity.
fn known_gaps() -> Value {
    json!([
        {
            "id": "hotword-term-validation",
            "detail": "Python uses SentencePiece to validate each hotword's pieces against tokens.txt. Rust mirrors coarse term splitting into ASCII runs and individual non-ASCII characters, validates Han characters against their ▁<char> token, drops a term with a missing Han token individually, then sends prepared terms to the C++ BPE encoder. Exact SentencePiece validation for ASCII subword pieces and non-Han scripts is still missing; those terms may encode differently. Baseline (no-hotword) runs are unaffected."
        },
        {
            "id": "bpe-vocab-generation",
            "detail": "Python rebuilds bpe.vocab from bpe.model with SentencePiece at startup. ld-replay generates it with a pure-Rust protobuf reader (ld-core); output is byte-identical to the Python-generated file for the pinned X-ASR model (verified 2026-12-08)."
        },
        {
            "id": "runtime-version",
            "detail": "requirements-windows.txt pins sherpa-onnx Python 1.13.8; the Mac development venv observed 2.0.3. The Rust crate is pinned to =1.13.8 to match the Windows baseline. The online-ASR API surface used here is identical between 1.13.8 and 2.0.3 (verified against both crate sources)."
        }
    ])
}

fn runtime_info() -> Value {
    json!({
        "sherpa_onnx_version": sherpa_onnx::version(),
        "sherpa_git_sha1": sherpa_onnx::git_sha1(),
        "sherpa_git_date": sherpa_onnx::git_date(),
        "onnxruntime_version": sherpa_onnx::onnxruntime_version(),
        "python_baseline_pinned": "sherpa-onnx==1.13.8 (requirements-windows.txt)",
        "mac_dev_venv_observed": "sherpa-onnx 2.0.3 (supplemental only)",
    })
}

fn decode_config(args: &Args) -> Value {
    let hotwords = !args.hotwords.is_empty();
    json!({
        "sample_rate_hz": SAMPLE_RATE,
        "channels": 1,
        "sample_format": "PCM_S16LE",
        "input_chunk_bytes": CHUNK_BYTES,
        "input_chunk_ms": 40,
        "cpu_threads": args.threads,
        "provider": "cpu",
        "model_type": "zipformer2",
        "endpoint_detection": true,
        "final_silence_ms": FINAL_SILENCE_MS,
        "decoding_method": if hotwords { "modified_beam_search" } else { "greedy_search" },
        "max_active_paths": MAX_ACTIVE_PATHS,
        "modeling_unit": if hotwords { "bpe" } else { "cjkchar" },
        "hotwords": {
            "terms": args.hotwords,
            "score": args.hotword_score,
            "term_validation": if hotwords { "ascii-pass-through-han-char-filter" } else { "n/a" },
        },
    })
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let bytes = fs::read(path)?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(format!("{:x}", hasher.finalize()))
}

fn file_info(path: &Path) -> Result<Value, String> {
    let metadata =
        fs::metadata(path).map_err(|e| format!("cannot stat {}: {e}", path.display()))?;
    let sha256 = sha256_file(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(json!({
        "path": path.display().to_string(),
        "bytes": metadata.len(),
        "sha256": sha256,
    }))
}

/// Append-only JSONL event log.
struct EventLog {
    writer: Box<dyn Write>,
}

impl EventLog {
    fn new(writer: Box<dyn Write>) -> Self {
        Self { writer }
    }

    fn emit(&mut self, value: Value) -> Result<(), String> {
        let line =
            serde_json::to_string(&value).map_err(|e| format!("cannot serialize event: {e}"))?;
        writeln!(self.writer, "{line}").map_err(|e| format!("cannot write event: {e}"))
    }

    fn flush(&mut self) -> Result<(), String> {
        self.writer
            .flush()
            .map_err(|e| format!("cannot flush output: {e}"))
    }
}

fn emit_replay_event(
    out: &mut EventLog,
    session_id: &str,
    event: ReplayEvent,
    write_failed: &mut bool,
) -> Result<(), String> {
    let value = match event {
        ReplayEvent::Partial {
            chunk_index,
            audio_time_s,
            text,
        } => json!({
            "type": "partial",
            "session_id": session_id,
            "chunk_index": chunk_index,
            "audio_time_s": audio_time_s,
            "text": text,
        }),
        ReplayEvent::Endpoint { audio_time_s, text } => json!({
            "type": "endpoint",
            "session_id": session_id,
            "audio_time_s": audio_time_s,
            "text": text,
        }),
    };
    match out.emit(value) {
        Ok(()) => Ok(()),
        Err(error) => {
            *write_failed = true;
            Err(error)
        }
    }
}

/// Compare two local text profiles on the same reviewed cases. No network,
/// model inference or output of user text is involved.
fn eval_cases(path: &Path, before: &Path, after: &Path) -> Result<Value, String> {
    use std::io::BufRead;
    let old = ld_core::settings_read::load_runtime_profile(before)?;
    let new = ld_core::settings_read::load_runtime_profile(after)?;
    let mut samples = [Vec::new(), Vec::new()];
    let (mut fixed, mut regressed, mut negative, mut false_replacements) = (0, 0, 0, 0);
    let mut top1 = [0; 2];
    let mut top5 = [0; 2];
    let file = File::open(path).map_err(|e| e.to_string())?;
    for (i, line) in io::BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let case: Value =
            serde_json::from_str(&line).map_err(|e| format!("case {}: {e}", i + 1))?;
        let raw = case["raw_text"].as_str().ok_or("missing raw_text")?;
        let expected = case["edited_text"].as_str().ok_or("missing edited_text")?;
        let mut correct = [false; 2];
        for (idx, profile) in [&old, &new].into_iter().enumerate() {
            let start = Instant::now();
            let (output, _) = ld_core::finalize_text(profile, raw, true, None, None, &[], "");
            samples[idx].push(start.elapsed().as_micros() as u64);
            let expected_text = expected.trim_end_matches('。');
            correct[idx] = output.trim_end_matches('。') == expected_text;
            // Measure the same span and vetoes as the correction bar. A name
            // elsewhere in the list must not count as a correct sentence.
            if raw != expected {
                if let Some(hit) = ld_core::correction_protocol::find_post_final_suggestion(
                    &output, "", profile, 0, 24,
                ) {
                    if let Some(rank) = hit.candidates.iter().take(5).position(|term| {
                        let mut candidate = output.clone();
                        candidate.replace_range(hit.idx..hit.idx + hit.wrong.len(), term);
                        candidate.trim_end_matches('。') == expected_text
                    }) {
                        top1[idx] += usize::from(rank == 0);
                        top5[idx] += 1;
                    }
                }
            }
        }
        if !correct[0] && correct[1] {
            fixed += 1;
        }
        if correct[0] && !correct[1] {
            regressed += 1;
        }
        if raw == expected {
            negative += 1;
            if !correct[1] {
                false_replacements += 1;
            }
        }
    }
    let n = samples[0].len();
    if n == 0 {
        return Err("no cases".into());
    }
    let [before_us, after_us] = samples.map(|mut v| {
        v.sort_unstable();
        v[(n * 95).div_ceil(100) - 1]
    });
    let false_rate = (negative != 0).then(|| false_replacements as f64 / negative as f64);
    Ok(
        json!({"false_replacement_rate":false_rate, "cases":n,"fixed":fixed,"regressed":regressed,"negatives":negative,
        "false_replacements":false_replacements, "candidate_cases":n-negative,
        "candidate_top1_before":top1[0],"candidate_top1":top1[1],
        "candidate_top5_before":top5[0],"candidate_top5":top5[1],
        "p95_before_us":before_us,"p95_after_us":after_us,"p95_delta_us":after_us as i64-before_us as i64}),
    )
}

#[test]
fn eval_compares_two_profiles_without_echoing_words() {
    let root = std::env::temp_dir().join(ld_core::utterance_store::next_uuid_hex());
    fs::create_dir(&root).unwrap();
    let cases = root.join("eval.jsonl");
    let old = root.join("old.toml");
    let new = root.join("new.toml");
    fs::write(&old, "").unwrap();
    fs::write(&new, "[corrections]\n\"瑞迪斯\"=\"Redis\"\n").unwrap();
    fs::write(&cases,"{\"raw_text\":\"瑞迪斯\",\"edited_text\":\"Redis\"}\n{\"raw_text\":\"心底\",\"edited_text\":\"心底\"}\n").unwrap();
    let report = eval_cases(&cases, &old, &new).unwrap();
    assert_eq!(report["fixed"], 1);
    assert_eq!(report["false_replacements"], 0);
    assert!(!report.to_string().contains("Redis"));
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn eval_ranks_unseen_readings_in_sentences_and_checks_negative_controls() {
    let root = std::env::temp_dir().join(ld_core::utterance_store::next_uuid_hex());
    fs::create_dir(&root).unwrap();
    let cases = root.join("sentences.jsonl");
    let old = root.join("old.toml");
    let new = root.join("new.toml");
    fs::write(&old, "learning_enabled = true").unwrap();
    fs::write(&new, "learning_enabled = true").unwrap();
    let db = ld_core::LexiconDb::new(ld_core::lexicon_path(&new));
    for (name, reading) in [("Redis", "瑞迪斯"), ("Cindy", "心底"), ("Armyja", "阿米佳")] {
        db.remember_reading(reading, name, "chat", &[]).unwrap();
    }
    let lines = [
        ("今天检查瑞迪思缓存", "今天检查Redis缓存"),
        ("请给新迪发消息", "请给Cindy发消息"),
        ("下次联系阿米家", "下次联系Armyja"),
        ("发自心底的感谢", "发自心底的感谢"),
        ("不要删除文件", "不要删除文件"),
        ("版本 2", "版本 2"),
        ("新建一个表格", "新建一个表格"),
    ]
    .map(|(raw, gold)| json!({"raw_text":raw,"edited_text":gold}).to_string());
    fs::write(&cases, lines.join("\n")).unwrap();
    let report = eval_cases(&cases, &old, &new).unwrap();
    eprintln!("{report}");
    assert_eq!(report["candidate_cases"], 3);
    // Redis already has a built-in reading. Attribute only the two
    // additional names to personalization, even when all three rank first.
    let baseline = ld_core::settings_read::load_runtime_profile(&old).unwrap();
    let hit = ld_core::correction_protocol::find_post_final_suggestion(
        "今天检查瑞迪思缓存",
        "",
        &baseline,
        0,
        24,
    )
    .unwrap();
    assert_eq!(hit.candidates[0], "Redis");
    assert_eq!(report["candidate_top1_before"], 1);
    assert_eq!(report["candidate_top5_before"], 1);
    assert_eq!(report["candidate_top1"], 3);
    assert_eq!(report["candidate_top5"], 3);
    assert_eq!(report["false_replacements"], 0);
    assert_eq!(report["negatives"], 4);
    assert_eq!(report["false_replacement_rate"], 0.0);
    assert_eq!(report["regressed"], 0);
    assert_eq!(report["fixed"], 0);
    assert!(!report.to_string().contains("Cindy"));
    fs::remove_dir_all(&root).unwrap();
}

fn run() -> Result<u8, String> {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match argv.first().map(String::as_str) {
        Some("--export-rule-delta") => {
            if argv.len() != 4 {
                return Err(
                    "usage: ld-replay --export-rule-delta lexicon.db after new-file.json".into(),
                );
            }
            let after = argv[2].parse::<i64>().map_err(|_| "invalid cursor")?;
            let page = ld_core::LexiconDb::new(&argv[1])
                .export_rule_delta(after, 512)
                .map_err(|e| e.to_string())?;
            let mut file = File::create_new(&argv[3]).map_err(|e| e.to_string())?;
            serde_json::to_writer(&mut file, &page).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
            println!(
                "{}",
                json!({"next":page["next"],"count":page["events"].as_array().unwrap().len()})
            );
            return Ok(0);
        }
        Some("--merge-rule-delta") => {
            if argv.len() != 3 {
                return Err("usage: ld-replay --merge-rule-delta lexicon.db file.json".into());
            }
            let file = File::open(&argv[2]).map_err(|e| e.to_string())?;
            if file.metadata().map_err(|e| e.to_string())?.len() > 16 * 1024 * 1024 {
                return Err("delta exceeds 16 MiB".into());
            }
            let page: Value = serde_json::from_reader(file).map_err(|e| e.to_string())?;
            ld_core::LexiconDb::new(&argv[1])
                .merge_rule_delta(&page)
                .map_err(|e| e.to_string())?;
            return Ok(0);
        }
        _ => {}
    }
    if argv.first().is_some_and(|v| v == "--eval-cases") {
        if argv.len() != 4 {
            return Err("usage: ld-replay --eval-cases cases.jsonl before.toml after.toml".into());
        }
        let report = eval_cases(
            Path::new(&argv[1]),
            Path::new(&argv[2]),
            Path::new(&argv[3]),
        )?;
        println!("{report}");
        return Ok(u8::from(report["regressed"].as_u64().unwrap_or(1) > 0));
    }
    let args = parse_args(&argv)?;

    // LineWriter (not BufWriter) so a broken pipe or full disk surfaces as
    // a per-event write error instead of only at the final flush.
    let writer: Box<dyn Write> = match &args.jsonl {
        Some(path) => Box::new(LineWriter::new(
            File::create(path).map_err(|e| format!("cannot create {}: {e}", path.display()))?,
        )),
        None => Box::new(LineWriter::new(io::stdout())),
    };
    let mut out = EventLog::new(writer);

    // Resolve the bpe.vocab needed for hotword mode.
    let mut generated_vocab: Option<PathBuf> = None;
    let bpe_vocab = if args.hotwords.is_empty() {
        None
    } else if let Some(path) = &args.bpe_vocab {
        Some(path.clone())
    } else {
        let bpe_model = args.model_dir.join("bpe.model");
        if !bpe_model.is_file() {
            return Err(format!(
                "hotwords requested but {} is missing; pass --bpe-vocab or provide bpe.model",
                bpe_model.display()
            ));
        }
        let vocab = ld_core::bpe_vocab::generate(
            &fs::read(&bpe_model)
                .map_err(|e| format!("cannot read {}: {e}", bpe_model.display()))?,
        )
        .map_err(|e| format!("cannot generate bpe.vocab: {e}"))?;
        let path = std::env::temp_dir().join(format!("ld-replay-{}.vocab", std::process::id()));
        fs::write(&path, vocab).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        generated_vocab = Some(path.clone());
        Some(path)
    };

    let engine_config = EngineConfig {
        model_dir: args.model_dir.clone(),
        threads: args.threads,
        hotwords_score: args.hotword_score,
        bpe_vocab,
    };

    let load_started = Instant::now();
    let engine = match XasrEngine::new(&engine_config) {
        Ok(engine) => engine,
        Err(error) => {
            if let Some(path) = &generated_vocab {
                fs::remove_file(path).ok();
            }
            return Err(error.to_string());
        }
    };
    let model_load_seconds = load_started.elapsed().as_secs_f64();

    out.emit(json!({
        "type": "run_start",
        "model_dir": args.model_dir.display().to_string(),
        "model_load_seconds": model_load_seconds,
        "decode_config": decode_config(&args),
        "runtime": runtime_info(),
        "gaps": known_gaps(),
    }))?;

    let mut succeeded = 0usize;
    let mut failures = 0usize;
    for (index, audio_path) in args.audio.iter().enumerate() {
        let session_id = format!("s{}", index + 1);
        let file_info_value = match file_info(audio_path) {
            Ok(info) => info,
            Err(error) => {
                failures += 1;
                out.emit(json!({
                    "type": "file_error",
                    "session_id": session_id,
                    "audio": audio_path.display().to_string(),
                    "error": error,
                }))?;
                continue;
            }
        };
        out.emit(json!({
            "type": "session_start",
            "session_id": session_id,
            "audio": file_info_value,
        }))?;

        let audio = match ld_core::load_wav(audio_path) {
            Ok(audio) => audio,
            Err(error) => {
                failures += 1;
                out.emit(json!({
                    "type": "file_error",
                    "session_id": session_id,
                    "audio": audio_path.display().to_string(),
                    "error": error.to_string(),
                }))?;
                continue;
            }
        };

        let session = engine.open(&args.hotwords);
        // A failed partial/endpoint write means the JSONL stream is
        // incomplete even if the final line lands; track it so the session
        // is not reported as succeeded.
        let mut event_write_failed = false;
        let mut event_sink = |event: ReplayEvent| {
            if let Err(error) =
                emit_replay_event(&mut out, &session_id, event, &mut event_write_failed)
            {
                eprintln!("ld-replay: {error}");
            }
        };
        match ld_core::replay::replay_session_default(session, &audio.samples, &mut event_sink) {
            Ok(outcome) => {
                let emitted = out.emit(json!({
                    "type": "final",
                    "session_id": session_id,
                    "text": outcome.final_text,
                    "audio_seconds": outcome.audio_seconds,
                    "decode_seconds": outcome.decode_seconds,
                    "first_partial_audio_seconds": outcome.first_partial_audio_seconds,
                    "partial_count": outcome.partial_count,
                    "endpoint_count": outcome.endpoint_count,
                    "hotword_count": outcome.hotword_count,
                }));
                if emitted.is_ok() && !event_write_failed {
                    succeeded += 1;
                } else {
                    failures += 1;
                }
            }
            Err(error) => {
                failures += 1;
                out.emit(json!({
                    "type": "file_error",
                    "session_id": session_id,
                    "audio": audio_path.display().to_string(),
                    "error": error.to_string(),
                }))?;
            }
        }
    }

    if let Some(path) = &generated_vocab {
        fs::remove_file(path).ok();
    }

    out.emit(json!({
        "type": "run_summary",
        "files": args.audio.len(),
        "succeeded": succeeded,
        "failed": failures,
        "model_load_seconds": model_load_seconds,
        "runtime": runtime_info(),
    }))?;
    out.flush()?;
    Ok(if failures == 0 { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error, ErrorKind};

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn requires_model_dir_and_audio() {
        assert!(parse_args(&argv(&[])).is_err());
        assert!(parse_args(&argv(&["--model-dir", "m"])).is_err());
        let args = parse_args(&argv(&["--model-dir", "m", "--audio", "a.wav"])).unwrap();
        assert_eq!(args.threads, 2);
        assert_eq!(args.hotword_score, 1.5);
        assert!(args.hotwords.is_empty());
        assert_eq!(args.audio, vec![PathBuf::from("a.wav")]);
    }

    #[test]
    fn parses_hotwords_and_options() {
        let args = parse_args(&argv(&[
            "--model-dir",
            "m",
            "--audio",
            "a.wav",
            "--audio",
            "b.wav",
            "--threads",
            "4",
            "--hotword",
            "Monday",
            "--hotword",
            "Redis",
            "--hotword-score",
            "2.0",
            "--jsonl",
            "out.jsonl",
        ]))
        .unwrap();
        assert_eq!(args.audio.len(), 2);
        assert_eq!(args.threads, 4);
        assert_eq!(
            args.hotwords,
            vec!["Monday".to_string(), "Redis".to_string()]
        );
        assert_eq!(args.hotword_score, 2.0);
        assert_eq!(args.jsonl, Some(PathBuf::from("out.jsonl")));
    }

    #[test]
    fn rejects_bad_values() {
        assert!(parse_args(&argv(&[
            "--model-dir",
            "m",
            "--audio",
            "a.wav",
            "--threads",
            "x"
        ]))
        .is_err());
        assert!(parse_args(&argv(&[
            "--model-dir",
            "m",
            "--audio",
            "a.wav",
            "--threads",
            "0"
        ]))
        .is_err());
        assert!(parse_args(&argv(&["--model-dir", "m", "--audio", "a.wav", "--nope"])).is_err());
        assert!(parse_args(&argv(&["--model-dir", "m", "--audio"])).is_err());
    }

    #[test]
    fn event_write_failure_is_reported_and_tracked() {
        struct BrokenWriter;

        impl Write for BrokenWriter {
            fn write(&mut self, _buffer: &[u8]) -> io::Result<usize> {
                Err(Error::new(ErrorKind::Other, "simulated disk failure"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut out = EventLog::new(Box::new(LineWriter::new(BrokenWriter)));
        let mut write_failed = false;
        let result = emit_replay_event(
            &mut out,
            "s1",
            ReplayEvent::Partial {
                chunk_index: 0,
                audio_time_s: 0.04,
                text: "hello".into(),
            },
            &mut write_failed,
        );

        assert!(write_failed);
        assert!(result.unwrap_err().contains("simulated disk failure"));
    }
}
