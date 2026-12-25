//! Core boundaries of the LocalDictation Rust rewrite.
//!
//! Mirrors the Python single-owner streaming session (`local_dictation/core.py`):
//! audio validation, PCM16 chunking at the fixed 40 ms block, partial/final
//! transcript semantics, and the replay harness used by the P1 CLI.
//!
//! This crate intentionally imports no model runtime. The sherpa-onnx adapter
//! lives in `ld-asr-sherpa`.

pub mod audio;
pub mod bpe_vocab;
pub mod commit_guard;
pub mod config_migration;
pub mod corpus_workbench;
pub mod correction_protocol;
pub mod debug_log;
#[cfg(windows)]
pub mod desktop_folder;
pub mod desktop_status;
pub mod edit_learning;
pub mod edit_watch;
pub mod error_classify;
pub mod formatting;
pub mod hotkey;
pub mod hotkey_binding;
pub mod lexicon_editor;
pub mod lexicon_list;
pub mod lexicon_store;
pub mod literal_rules;
pub mod phonetic;
mod pinyin_if_table;
mod pinyin_table;
pub mod readback;
pub mod replay;
pub mod runtime_profile;
pub mod selection;
pub mod selection_read;
pub mod session;
pub mod settings_read;
pub mod settings_write;
pub mod smart_correct;
pub mod stable_preview;
pub mod text_commit_plan;
pub mod text_target;
pub mod typing_delta;
pub mod utterance_store;
pub mod voice_settings;
pub mod wav_capture;
pub mod win32_ops;

pub mod finalize;
pub mod focus_watchdog;
mod gb2312_table;

pub use audio::{load_wav, AudioError, WavAudio};
pub use commit_guard::{CommitDecision, CommitDenial, CommitGuard, FocusState, TargetSnapshot};
pub use config_migration::{
    clear_manual_corrections, migrate_config, parse_old_config, MigrationOutcome, OldConfig,
    DEFAULT_SETTINGS_TOML,
};
pub use corpus_workbench::corpus_workbench_html;
pub use edit_learning::{
    correction_candidate, detect_reverted_rule, expand_span_in_sentence, extract_teacher_hotwords,
    extract_teacher_safe_corrections, infer_commit_correction, is_safe_auto_promote_pair,
    F9Correction, F9Feedback, LearnOutcome, LearnRequest,
};
pub use error_classify::{
    classify_error, classify_han_pair, get_opcodes, levenshtein, pronunciation,
    pronunciation_channels, pronunciation_index, ClassifyResult, DiffTag, PronunciationChannel,
    ERROR_CATEGORY_LABELS,
};
pub use finalize::{disambiguate_formatted_text, finalize_text, Profile};
pub use formatting::{
    abbreviation_pair, hotwords, join, join_spaced_uppercase, to_arabic, LetterMode,
};
pub use hotkey::{HoldHotkeyMachine, HotkeyAction, HotkeyEvent};
pub use hotkey_binding::{DictationBinding, DEFAULT_HOTKEY, INVALID_HOTKEY_MESSAGE};
pub use lexicon_editor::{
    editor_group, find_conflicts, lines, save_entry, valid_alias, SaveOutcome, SaveRequest,
};
pub use lexicon_store::{
    lexicon_path, ContextBuckets, EditGroup, EntryRow, EventRow, ExampleRow, LexiconDb,
    PersonalStats, RuleRow, StoreError, TopTerm, SCHEMA_VERSION,
};
pub use phonetic::{
    extract_context_tokens, han_pinyin, recall_homophone_candidates, AliasValue, PhoneticIndex,
    PhoneticMatch, RecallHit, BUILTIN_GLOSSARY,
};
pub use runtime_profile::{
    scene_hint_for, CompiledCorrections, RollingContext, RuntimeProfile, RuntimeSettings,
    Suggestion, SuggestionTier, CODE_PROCESSES,
};
pub use selection::parse_uia_selection;
pub use session::{AsrError, Dictation, EndpointEvent, RecognizerStream, StreamUpdate, Transcript};
pub use settings_read::{load_runtime_profile, read_hotkey_binding, read_runtime_settings};
pub use settings_write::{
    read_learning_enabled, save_boolean_setting, save_hotkey_setting, BOOLEAN_SETTING_KEYS,
};
pub use smart_correct::{
    candidate_entities_from_search, collect_contextual_candidates, disambiguate_context,
    extract_context_queries, is_gb2312, smart_correct, AppliedCorrection,
    ContextualDisambiguatorConfig, LlmConfig, PhoneticCandidateInput, SearchHit,
    SmartCorrectOutput, SmartCorrectionCandidate, TermEvidence,
};
pub use stable_preview::{StablePreview, REVISION_DELAY};
pub use typing_delta::{typing_delta, UnsafeRevision};
pub use utterance_store::{
    encode_wav_bytes, utterance_audio_root, utterance_db_path, CategoryCount, LabelInput,
    SaveUtterance, Utterance, UtteranceError, UtteranceStats, UtteranceStore,
};

/// Input sample rate, matching `local_dictation/core.py::SAMPLE_RATE`.
pub const SAMPLE_RATE: i32 = 16_000;

/// Fixed input block: 1280 bytes = 16 kHz mono PCM16 = 40 ms, matching the
/// Python replay/dictation chunking (`chunk_bytes=1280` in provider.py).
pub const CHUNK_BYTES: usize = 1280;

/// Trailing silence fed at key-up, matching `sherpa_cpu.py::FINAL_SILENCE_MS`.
/// The streaming model needs right context before it emits the last syllable.
pub const FINAL_SILENCE_MS: u32 = 3000;

/// Samples of trailing silence used at finish().
pub const FINAL_SILENCE_SAMPLES: usize = (SAMPLE_RATE as usize * FINAL_SILENCE_MS as usize) / 1000;

/// CPU threads used by the reference configuration (provider.py default).
pub const DEFAULT_THREADS: i32 = 2;

/// Hotword boost score used by the reference configuration (hotword_score=1.5).
pub const DEFAULT_HOTWORD_SCORE: f32 = 1.5;

/// Max active paths for modified beam search (sherpa_cpu.py: max_active_paths=4).
pub const MAX_ACTIVE_PATHS: i32 = 4;
