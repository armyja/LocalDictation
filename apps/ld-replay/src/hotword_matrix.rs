//! Fixed-decoder comparison on the model's public fixtures. Emit counts,
//! never the transcript. No text correction is applied. The budget regression
//! also checks the handoff from an isolated personal lexicon to the stream.
use super::*;
use ld_core::replay::{replay_session_default, ReplayOutcome};

const ARMS: [&str; 3] = ["none", "reference", "distractor"];
// Reuse the five annotations in compare_hotwords_on_fixed_samples. The
// distractors are related sounds/spellings, not additional ground truth.
const TARGETS: [&[&str]; 3] = [
    &["Monday", "礼拜二"],
    &["always"],
    &["不认识", "frequently"],
];
const DISTRACTORS: [&[&str]; 3] = [
    &["money", "礼拜尔"],
    &["hallways"],
    &["不认事", "frequency"],
];

// A dictionary may change other words even when the target count is
// identical. Flag this separately without printing either transcript.
fn alphanumeric_changed(text: &str, baseline: &str) -> bool {
    fn letters(input: &str) -> impl Iterator<Item = char> + '_ {
        input
            .chars()
            .filter(|c| c.is_alphanumeric())
            .map(|c| c.to_ascii_lowercase())
    }
    letters(text).ne(letters(baseline))
}

fn contains(text: &str, term: &str) -> bool {
    if term.is_empty() {
        return false;
    }
    if !term.is_ascii() {
        return text.contains(term);
    }
    let folded = text.to_ascii_lowercase();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '\'';
    folded
        .match_indices(&term.to_ascii_lowercase())
        .any(|(i, m)| {
            !folded[..i].chars().next_back().is_some_and(word)
                && !folded[i + m.len()..].chars().next().is_some_and(word)
        })
}

fn hits(text: &str, terms: &[&str]) -> usize {
    terms.iter().filter(|t| contains(text, t)).count()
}

// Count distinct negative terms per case. Compare the SAME negative list
// across arms and keep errors already present without biasing separate.
fn intrusions(text: &str, baseline: &str, negative: &[&str]) -> (usize, usize) {
    let all = hits(text, negative);
    let new = negative
        .iter()
        .filter(|t| contains(text, t) && !contains(baseline, t))
        .count();
    (all, new)
}

fn noise(len: usize) -> Vec<i16> {
    let mut state = 0x7a19_b30du32;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            ((state >> 22) as i16) - 512
        })
        .collect()
}

#[test]
fn latin_boundaries_cjk_and_preexisting_errors() {
    assert!(contains("他说明天MONDAY。", "Monday"));
    for s in ["Mondays", "next_monday", "monday's", "xMonday", "Monday2"] {
        assert!(!contains(s, "Monday"));
    }
    assert!(contains("还不认识。", "不认识"));
    assert!(!contains("还不认事。", "不认识"));
    assert_eq!(
        intrusions("money money，礼拜尔", "Money", DISTRACTORS[0]),
        (2, 1)
    );
    assert_eq!(intrusions("", "", DISTRACTORS[0]), (0, 0));
    assert!(!alphanumeric_changed("中文 A B。", "中文ab"));
    assert!(alphanumeric_changed("中文 A B。", "中文ac"));
}

#[test]
fn mixed_signal_is_reproducible_and_keeps_the_capture_length() {
    let input = [i16::MIN, i16::MAX, 0, 1, 20];
    let a = mix_noise(&input, -6.);
    assert_eq!(a.len(), input.len());
    assert_eq!(a, mix_noise(&input, -6.));
    assert!(a.iter().all(|v| v.unsigned_abs() <= 30000));
}

fn mix_noise(input: &[i16], snr_db: f64) -> Vec<i16> {
    let interference = noise(input.len());
    let energy = |x: &[i16]| x.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>();
    let scale = (energy(input) / energy(&interference).max(1.)).sqrt() * 10f64.powf(-snr_db / 20.);
    let mixed: Vec<_> = input
        .iter()
        .zip(&interference)
        .map(|(&x, &y)| f64::from(x) + f64::from(y) * scale)
        .collect();
    let peak = mixed.iter().map(|v| v.abs()).fold(30000., f64::max);
    mixed
        .into_iter()
        .map(|v| (v * 30000. / peak).round() as i16)
        .collect()
}

#[test]
fn noise_is_reproducible_and_does_not_clip() {
    let a = noise(16000);
    assert_eq!(a, noise(16000));
    assert!(a.iter().any(|&s| s != 0));
    assert!(a.iter().all(|&s| (-512..512).contains(&s)));
}

fn model() -> (XasrEngine, Vec<Vec<i16>>) {
    let dir = PathBuf::from(std::env::var_os("LD_MODEL_DIR").expect("LD_MODEL_DIR"));
    // Use this manifest for input identity only. Report the current Rust
    // decoder constants rather than the historical replay configuration.
    let manifest: Value =
        serde_json::from_str(include_str!("../../../benchmarks/rust-port/inputs.json")).unwrap();
    for group in ["model_files", "fixtures"] {
        for row in manifest[group].as_array().unwrap() {
            let path = dir.join(row["path"].as_str().unwrap());
            assert_eq!(
                sha256_file(&path).unwrap(),
                row["sha256"],
                "unexpected fixture"
            );
        }
    }
    let clips = (0..4)
        .map(|i| {
            ld_core::load_wav(&dir.join(format!("test_wavs/{i}.wav")))
                .unwrap()
                .samples
        })
        .collect();
    let vocab = std::env::temp_dir().join(format!(
        "{}.vocab",
        ld_core::utterance_store::next_uuid_hex()
    ));
    fs::write(
        &vocab,
        ld_core::bpe_vocab::generate(&fs::read(dir.join("bpe.model")).unwrap()).unwrap(),
    )
    .unwrap();
    let engine = XasrEngine::new(&EngineConfig {
        model_dir: dir,
        threads: DEFAULT_THREADS,
        hotwords_score: DEFAULT_HOTWORD_SCORE,
        bpe_vocab: Some(vocab.clone()),
    });
    fs::remove_file(vocab).unwrap();
    (engine.unwrap(), clips)
}

#[derive(Clone, Copy)]
enum Kind {
    Speech,
    Unlabeled,
    Quiet,
    Repeated { second_start: usize },
}

struct Observation {
    replay: ReplayOutcome,
    // The prefix ends before the second copy of a repeated clip starts.
    first: String,
}

fn decode(engine: &XasrEngine, pcm: &[i16], terms: &[&str], kind: Kind) -> Observation {
    let terms: Vec<String> = terms.iter().map(|t| t.to_string()).collect();
    let stream = engine.open(&terms);
    let mut prefix = Vec::new();
    let replay = replay_session_default(stream, pcm, &mut |event| {
        if let (Kind::Repeated { second_start }, ReplayEvent::Endpoint { audio_time_s, text }) =
            (kind, event)
        {
            if audio_time_s <= second_start as f64 / f64::from(SAMPLE_RATE) {
                prefix.push(text);
            }
        }
    })
    .unwrap();
    assert_eq!(replay.hotword_count, terms.len(), "term was not prepared");
    Observation {
        replay,
        first: ld_asr_sherpa::combine_segments(&prefix, ""),
    }
}

#[derive(Default)]
struct Total {
    n: usize,
    wanted: usize,
    recalled: usize,
    negative_cases: usize,
    negative_terms: usize,
    inserted_terms: usize,
    new_terms: usize,
    new_cases: usize,
    nonempty: usize,
    elapsed_ms: f64,
}

fn score_repeated(text: &str, first: &str, terms: &[&str]) -> usize {
    assert!(!first.is_empty(), "no endpoint before the second clip");
    let tail = text
        .strip_prefix(first)
        .expect("endpoint is not a prefix of final");
    hits(first, terms) + hits(tail, terms)
}

#[test]
fn repeats_need_separate_hits_across_the_endpoint() {
    assert_eq!(
        score_repeated("Monday Monday 结束", "Monday Monday", &["monday"]),
        1
    );
    assert_eq!(score_repeated("Monday Monday", "Monday", &["monday"]), 2);
}

fn evaluate(
    engine: &XasrEngine,
    pcm: &[i16],
    fixture: usize,
    kind: Kind,
    group: &str,
    totals: &mut [Total; 3],
) {
    let index = fixture % 3;
    let reference = TARGETS[index];
    let distractor = if group == "swapped" {
        TARGETS[(index + 1) % 3]
    } else {
        DISTRACTORS[index]
    };
    let lists: [&[&str]; 3] = [&[], reference, distractor];
    let mut order = [0, 1, 2];
    order.rotate_left(index);
    let mut observations: [Option<Observation>; 3] = [None, None, None];
    for arm in order {
        observations[arm] = Some(decode(engine, pcm, lists[arm], kind));
    }
    let baseline = &observations[0].as_ref().unwrap().replay.final_text;
    let mut negative = distractor.to_vec();
    if matches!(kind, Kind::Quiet) {
        negative.extend_from_slice(reference);
    }
    for (arm, obs) in observations.iter().enumerate() {
        let obs = obs.as_ref().unwrap();
        let outcome = &obs.replay;
        let text = &outcome.final_text;
        let elapsed = outcome.decode_seconds * 1000.;
        let (hit, want) = match kind {
            Kind::Speech => (hits(text, reference), reference.len()),
            Kind::Repeated { .. } => (
                score_repeated(text, &obs.first, reference),
                reference.len() * 2,
            ),
            Kind::Quiet | Kind::Unlabeled => (0, 0),
        };
        let scored = !matches!(kind, Kind::Unlabeled);
        let (inserted, new) = if scored {
            intrusions(text, baseline, &negative)
        } else {
            (0, 0)
        };
        let t = &mut totals[arm];
        t.n += 1;
        t.elapsed_ms += elapsed;
        t.nonempty += usize::from(!text.is_empty());
        t.recalled += hit;
        t.wanted += want;
        t.negative_cases += usize::from(inserted > 0);
        t.negative_terms += if scored { negative.len() } else { 0 };
        t.inserted_terms += inserted;
        t.new_terms += new;
        t.new_cases += usize::from(new > 0);
        eprintln!(
            "hotword_case={}",
            json!({
                "group":group,"fixture":fixture,"arm":ARMS[arm],"scored":scored,
                "prepared":outcome.hotword_count,"endpoints":outcome.endpoint_count,
                "hit":hit,"want":want,"inserted":inserted,"new":new,
                "nonempty":!text.is_empty(),"changed":text!=baseline,
                "alphanumeric_changed":alphanumeric_changed(text,baseline),"decode_ms":elapsed
            })
        );
    }
}

fn report(group: &str, totals: [Total; 3]) {
    for (i, t) in totals.iter().enumerate() {
        eprintln!(
            "hotword_summary={}",
            json!({
                "group":group,"arm":ARMS[i],"cases":t.n,"nonempty":t.nonempty,
                "hit":t.recalled,"want":t.wanted,"negative_terms":t.negative_terms,
                "intrusion_cases":t.negative_cases,"inserted_terms":t.inserted_terms,
                "new_cases":t.new_cases,"new_terms":t.new_terms,"mean_decode_ms":t.elapsed_ms/t.n as f64,
            })
        );
    }
}

#[test]
#[ignore = "fixed SNR variants of three annotated clips, requires LD_MODEL_DIR"]
fn weak_speech_and_personal_budget() {
    let (engine, clips) = model();
    let dir = std::env::temp_dir().join(ld_core::utterance_store::next_uuid_hex());
    fs::create_dir(&dir).unwrap();
    let db = ld_core::LexiconDb::new(dir.join("test.sqlite3"));
    db.remember_reading("梦得", "Monday", "editor", &[])
        .unwrap();
    let config = ld_core::runtime_profile::RuntimeSettings {
        learning_enabled: true,
        letter_hotwords: false,
        hotwords: (0..24).map(|i| format!("bad/{i}")).collect(),
        ..Default::default()
    };
    let profile = ld_core::RuntimeProfile::build(config, &db, &[]).unwrap();
    let terms = profile.session_terms_for_app("", "code.exe");
    assert_eq!(terms, ["Monday"]);
    let result = decode(&engine, &clips[0], &[terms[0].as_str()], Kind::Speech);
    assert!(contains(&result.replay.final_text, "Monday"));
    // The eight nearest matches are already configured. Previously these
    // duplicates filled the entire context quota before deduplication.
    let configured: Vec<_> = (0..8).map(|i| format!("pkg{i}")).collect();
    let context = format!("不认识 frequently {}", configured.join(" "));
    let ranked = ld_core::RuntimeProfile::build(
        ld_core::runtime_profile::RuntimeSettings {
            learning_enabled: false,
            letter_hotwords: false,
            context_hotwords: true,
            hotwords: configured.clone(),
            context_terms: TARGETS[2].iter().map(|t| t.to_string()).collect(),
            ..Default::default()
        },
        &db,
        &[],
    )
    .unwrap()
    .session_terms_for_app(&context, "editor");
    assert_eq!(&ranked[..8], &configured);
    assert_eq!(ranked.len(), 10);
    for snr in [12, 6] {
        let input = mix_noise(&clips[2], snr as f64);
        for list in [&configured, &ranked] {
            let words: Vec<_> = list.iter().map(String::as_str).collect();
            let observation = decode(&engine, &input, &words, Kind::Speech);
            eprintln!(
                "budget_sample={}",
                json!({
                    "snr":snr, "prepared":observation.replay.hotword_count,
                    "hits":hits(&observation.replay.final_text,TARGETS[2]),
                    "intrusions":hits(&observation.replay.final_text,DISTRACTORS[2])
                })
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();

    for snr in [12, 6, 0, -6] {
        let mut totals = Default::default();
        let group = format!("snr_{snr}");
        for (index, clip) in clips[..3].iter().enumerate() {
            let pcm = mix_noise(clip, snr as f64);
            evaluate(&engine, &pcm, index, Kind::Speech, &group, &mut totals);
        }
        report(&group, totals);
    }
}

#[test]
#[ignore = "real model and pinned WAVs, requires LD_MODEL_DIR"]
fn paired_hotword_matrix() {
    let (engine, clips) = model();
    let rate = SAMPLE_RATE as usize;
    eprintln!(
        "hotword_config={}",
        json!({
            "source_wavs":clips.len(),"labeled_wavs":3,"targets":5,"threads":DEFAULT_THREADS,
            "score":DEFAULT_HOTWORD_SCORE,"paths":MAX_ACTIVE_PATHS,"chunk_bytes":CHUNK_BYTES,
            "final_silence_ms":FINAL_SILENCE_MS,"layer":"raw_asr"
        })
    );
    let _warmup = decode(&engine, &clips[1], &[], Kind::Speech);
    for group in ["original", "tail_noise", "swapped"] {
        let mut totals = Default::default();
        for (index, clip) in clips[..3].iter().enumerate() {
            let mut pcm = clip.clone();
            if group == "tail_noise" {
                pcm.extend(noise(rate * 3));
            }
            evaluate(&engine, &pcm, index, Kind::Speech, group, &mut totals);
        }
        report(group, totals);
    }
    let mut totals = Default::default();
    evaluate(
        &engine,
        &clips[3],
        3,
        Kind::Unlabeled,
        "unlabeled",
        &mut totals,
    );
    report("unlabeled", totals);
    let mut totals = Default::default();
    let quiet = vec![0; rate * 3 / 2];
    evaluate(&engine, &quiet, 0, Kind::Quiet, "silence", &mut totals);
    evaluate(
        &engine,
        &noise(quiet.len()),
        1,
        Kind::Quiet,
        "noise",
        &mut totals,
    );
    report("no_speech", totals);
    let mut repeated = clips[2].clone();
    repeated.resize(repeated.len() + rate * 3, 0);
    let second_start = repeated.len();
    repeated.extend_from_slice(&clips[2]);
    let mut totals = Default::default();
    evaluate(
        &engine,
        &repeated,
        2,
        Kind::Repeated { second_start },
        "cross_endpoint",
        &mut totals,
    );
    report("cross_endpoint", totals);
}
