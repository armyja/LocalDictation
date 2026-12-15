//! Pure protocol layer for the post-final correction flow (gate18+ node).
//!
//! Mirrors Python `correction_bar.py`: the main process builds one JSON init
//! payload, spawns the settings app with `--correction`, and exchanges request/
//! reply JSON lines. This module keeps the wire semantics, the validation
//! messages and the post-final suggestion search Mac-testable; the Windows
//! binary only wires I/O and UI around it.

use std::collections::BTreeSet;

use crate::phonetic::PhoneticIndex;
use crate::RuntimeProfile;

/// Fixed post-format fixture for the Debug-only deterministic correction-bar
/// acceptance entry (`--test-corr-fixture`, gate23). The wrong span `不然是`
/// occurs exactly once, its tail is 7 UTF-16 units (well inside the 24-unit
/// limit) and a seeded alias entry `不然是` → `不认识` recalls `不认识`
/// through the known-pair condition, so the same gates as a real session
/// apply without touching any threshold.
pub const CORR_FIXTURE_TEXT: &str = "不然是记下来，";

/// One high-confidence near-homophone span near the end of finalized text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostFinalSuggestion {
    pub wrong: String,
    pub candidates: Vec<String>,
    pub idx: usize,
    pub tail_units: usize,
    pub tail_suffix: String,
    pub typed: String,
}

impl PostFinalSuggestion {
    /// The bar does not need to retain the utterance, clipboard or document.
    pub fn nearby_tokens(&self) -> Vec<String> {
        let Some((before, _)) = self.typed.split_once(&self.wrong) else {
            return Vec::new();
        };
        let start = before.chars().count();
        crate::phonetic::extract_context_tokens(
            &self.typed,
            start,
            start + self.wrong.chars().count(),
            3,
        )
    }
}

/// `correction_bar.find_post_final_suggestion`: scan the finalized text for a
/// unique short span whose top suggestion is a known pair or scores high.
pub fn find_post_final_suggestion(
    typed: &str,
    context: &str,
    profile: &RuntimeProfile,
    now_ns: i64,
    max_tail_units: usize,
) -> Option<PostFinalSuggestion> {
    let text = typed.trim();
    if text.chars().count() < 2 {
        return None;
    }
    let full_context = format!("{context} {text}");
    let mut seen = BTreeSet::new();
    let mut candidate_terms: Vec<String> = Vec::new();
    for term in profile
        .terms_for(&full_context)
        .into_iter()
        .chain(profile.personal_terms().iter().cloned())
        .chain(profile.learned_hotwords().iter().cloned())
    {
        if seen.insert(term.clone()) {
            candidate_terms.push(term);
        }
    }
    let learned: std::collections::BTreeMap<String, String> =
        profile.learned_pairs().into_iter().collect();
    let term_refs: Vec<&str> = candidate_terms.iter().map(String::as_str).collect();
    let readings = profile.alias_pairs().into_iter().collect();
    let index = PhoneticIndex::new(&term_refs, Some(&learned), Some(&readings));
    let hits = index.scan_sentence(text, &term_refs, 0.78, 8);
    let alias_keys: BTreeSet<String> = profile.alias_pairs().into_iter().map(|(k, _)| k).collect();
    let learned_keys: BTreeSet<String> = learned.keys().cloned().collect();
    let context_lower = context.to_lowercase();
    for hit in hits {
        let wrong = hit.wrong_span.trim().to_string();
        if wrong.chars().count() < 2 || text.matches(&wrong).count() != 1 {
            continue;
        }
        let Some(idx) = text.find(&wrong) else {
            continue;
        };
        let tail = &text[idx..];
        let tail_units = tail.encode_utf16().count();
        if tail_units > max_tail_units {
            continue;
        }
        // A high phonetic score alone never authorizes rewriting a sentence.
        // Do not keep presenting a vetoed or repeatedly dismissed suggestion.
        let candidates: Vec<_> = profile
            .suggestions_with_scores(&wrong, &full_context, now_ns)
            .into_iter()
            .filter(|s| {
                s.tier != crate::runtime_profile::SuggestionTier::Keep
                    && !s.reasons.iter().any(|reason| {
                        reason.starts_with("suppressed(") || reason.starts_with("rejected-context:")
                    })
            })
            .map(|s| s.term)
            .collect();
        if candidates.is_empty() || candidates[0] == wrong {
            continue;
        }
        let top = candidates[0].to_lowercase();
        let known_pair = alias_keys.contains(&wrong)
            || learned_keys.contains(&wrong)
            || context_lower.contains(&top);
        if !known_pair && hit.score < 0.85 {
            continue;
        }
        return Some(PostFinalSuggestion {
            wrong: wrong.clone(),
            candidates,
            idx: idx + (typed.len() - typed.trim_start().len()),
            tail_units,
            tail_suffix: text[idx + wrong.len()..].to_string(),
            typed: text.to_string(),
        });
    }
    None
}

/// UTF-16 span of the `wrong` slice inside `typed` (char index from the
/// suggestion converted to the offset Win32 selection needs).
pub fn wrong_span_utf16(typed: &str, suggestion: &PostFinalSuggestion) -> (usize, usize) {
    let start = typed[..suggestion.idx].encode_utf16().count();
    let end = start + suggestion.wrong.encode_utf16().count();
    (start, end)
}

/// One parsed request line from the correction UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorrectionRequest {
    Expand,
    Cancel,
    Suggest {
        wrong: String,
    },
    RememberOnly {
        wrong: String,
        right: String,
    },
    Apply {
        wrong: String,
        right: String,
        remember: bool,
    },
    /// An `apply`/`remember_only` line whose wrong/right pair is empty,
    /// equal or missing (Python `correction_bar.py`: error reply, bar stays).
    InvalidPair {
        wrong: String,
        right: String,
    },
    /// `None` reply and no status: the main process ignores the line.
    Unknown,
}

/// `CorrectionSession.handle_request` validation and dispatch, pure.
pub fn parse_correction_request(line: &str) -> Result<CorrectionRequest, String> {
    let value: serde_json::Value = serde_json::from_str(line).map_err(|error| error.to_string())?;
    let action = value
        .get("action")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    match action {
        "expand" => Ok(CorrectionRequest::Expand),
        "cancel" => Ok(CorrectionRequest::Cancel),
        "suggest" => Ok(CorrectionRequest::Suggest {
            wrong: value
                .get("wrong")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string(),
        }),
        other => {
            let wrong = value
                .get("wrong")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let right = value
                .get("right")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            if wrong.is_empty() || right.is_empty() || wrong == right {
                return Ok(CorrectionRequest::InvalidPair { wrong, right });
            }
            match other {
                "remember_only" => Ok(CorrectionRequest::RememberOnly { wrong, right }),
                "apply" => Ok(CorrectionRequest::Apply {
                    wrong,
                    right,
                    remember: value
                        .get("remember")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                }),
                _ => Ok(CorrectionRequest::Unknown),
            }
        }
    }
}

/// Pure parity decision for an `apply` request (Python
/// `correction_bar.py` handle_apply): the remember write happens **only
/// after** the replacement succeeded; a failed replacement replies with the
/// replacement error and keeps the bar open (`close = false`); a remember
/// failure after a successful replacement still closes the bar. The paused
/// learning message stays explicit (the acceptance doc pins it) where Python
/// would show the generic save-failure text.
pub fn apply_decision(
    remember: bool,
    applied: Result<(), String>,
    learning_on: bool,
    confirmed: Result<(), String>,
) -> (String, bool) {
    match applied {
        Err(error) => (error, false),
        Ok(()) => {
            if !remember {
                return (apply_result_status(true, false).to_string(), true);
            }
            if !learning_on {
                return ("本地学习已暂停，未写入个人词库".to_string(), true);
            }
            match confirmed {
                Ok(()) => (apply_result_status(true, true).to_string(), true),
                Err(_) => ("本次已改正；保存词库失败".to_string(), true),
            }
        }
    }
}

/// gate61: the pending synthetic-fixture correction a Debug-only
/// deterministic apply may act on. `preset_right` is the first candidate
/// captured when the fixture suggestion was offered; the deterministic
/// entry never accepts a client-supplied right side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixturePendingApply {
    pub wrong: String,
    pub preset_right: Option<String>,
}

/// gate61: eligibility verdict for the Debug-only deterministic fixture
/// apply (`--test-corr-apply`). Only the pending synthetic fixture may be
/// acted on, only with its preset candidate, and only once: the caller
/// consumes the pending entry on every terminal outcome, so a duplicate
/// or post-close request observes `pending == None` (or a dead channel)
/// and is refused. Real (non-fixture) correction offers never register a
/// pending entry, so they are refused here as well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureApplyDecision {
    SendPresetApply,
    RefuseNoActiveFixture,
    RefuseNoPresetCandidate,
}

pub fn fixture_apply_decision(pending: Option<&FixturePendingApply>) -> FixtureApplyDecision {
    match pending {
        None => FixtureApplyDecision::RefuseNoActiveFixture,
        Some(pending) => match pending.preset_right.as_deref() {
            Some(right) if !right.is_empty() && right != pending.wrong => {
                FixtureApplyDecision::SendPresetApply
            }
            _ => FixtureApplyDecision::RefuseNoPresetCandidate,
        },
    }
}

/// gate63: terminal outcome of one deterministic fixture-apply attempt.
/// `Forward` carries the exact request line already injected into the bar
/// session channel (identical to a UI click's line); refusals carry no
/// line. `name()` is the text-free log tag - never log the line itself
/// from the outcome in production diagnostics beyond its fixed fields.
#[derive(Debug, Clone, PartialEq)]
pub enum FixtureApplyOutcome {
    Forward(String),
    RefuseNoActiveFixture,
    RefuseNoPresetCandidate,
    RefuseExpired,
}

impl FixtureApplyOutcome {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Forward(_) => "send_preset_apply",
            Self::RefuseNoActiveFixture => "refuse_no_active_fixture",
            Self::RefuseNoPresetCandidate => "refuse_no_preset_candidate",
            Self::RefuseExpired => "refuse_expired",
        }
    }
}

/// The `init` payload the main process writes to the correction bar's stdin.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CorrectionInit {
    pub wrong: String,
    #[serde(default)]
    pub right: String,
    #[serde(default)]
    pub candidates: Vec<String>,
    #[serde(default)]
    pub personal_terms: Vec<String>,
    #[serde(default)]
    pub notice: String,
    #[serde(default)]
    pub replace_mode: String,
    #[serde(default)]
    pub title_prefix: String,
    #[serde(default)]
    pub hide_expand: bool,
    #[serde(default)]
    pub auto_dismiss_ms: i64,
    #[serde(default)]
    pub rect: Option<[i32; 4]>,
    #[serde(default)]
    pub has_rect: bool,
}

/// Parse one `init` line; unknown keys are ignored like Python's dict access.
pub fn parse_init(line: &str) -> Result<CorrectionInit, String> {
    serde_json::from_str(line).map_err(|error| error.to_string())
}

/// A reply line the main process writes back to the bar's stdin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CorrectionReply {
    SuggestReply { candidates: Vec<String> },
    ApplyResult { error: String, close: bool },
    Close,
    Unknown,
}

/// Parse one reply line; `apply_result` with an error stays open like Python.
pub fn parse_correction_reply(line: &str) -> Result<CorrectionReply, String> {
    let value: serde_json::Value = serde_json::from_str(line).map_err(|error| error.to_string())?;
    match value.get("action").and_then(serde_json::Value::as_str) {
        Some("suggest_reply") => {
            let candidates = value
                .get("candidates")
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Ok(CorrectionReply::SuggestReply { candidates })
        }
        Some("apply_result") => Ok(CorrectionReply::ApplyResult {
            error: value
                .get("error")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string(),
            close: value
                .get("close")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        }),
        Some("close") => Ok(CorrectionReply::Close),
        _ => Ok(CorrectionReply::Unknown),
    }
}

/// One request line the bar writes to the main process's stdout.
pub fn format_request(action: &str, wrong: &str, right: &str, remember: bool) -> String {
    serde_json::json!({
        "action": action,
        "wrong": wrong,
        "right": right,
        "remember": remember,
    })
    .to_string()
}

/// Status message after an apply/remember outcome (Python `windows.py`).
pub fn apply_result_status(applied: bool, remembered: bool) -> &'static str {
    match (applied, remembered) {
        (true, true) => "本次已改正，并记入个人词库",
        (true, false) => "本次已改正；没有写入个人词库",
        (false, true) => "已记入个人词库；未修改原文",
        (false, false) => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_decision_remembers_only_after_a_successful_replacement() {
        // Failed replacement: error reply, bar stays open, and the caller
        // must not have written the lexicon (confirmed is only consulted on
        // the Ok path).
        let (error, close) = apply_decision(
            true,
            Err("无法核对纠错选区，已停止替换".into()),
            true,
            Ok(()),
        );
        assert_eq!(error, "无法核对纠错选区，已停止替换");
        assert!(!close);
        // Successful replacement without remember.
        let (status, close) = apply_decision(false, Ok(()), true, Ok(()));
        assert_eq!(status, "本次已改正；没有写入个人词库");
        assert!(close);
        // Successful replacement + remember + learning on + confirm ok.
        let (status, close) = apply_decision(true, Ok(()), true, Ok(()));
        assert_eq!(status, "本次已改正，并记入个人词库");
        assert!(close);
        // Successful replacement + remember + confirm failure: still closes.
        let (status, close) = apply_decision(true, Ok(()), true, Err("db busy".into()));
        assert_eq!(status, "本次已改正；保存词库失败");
        assert!(close);
        // Successful replacement + remember + learning paused: loud reply.
        let (status, close) = apply_decision(true, Ok(()), false, Ok(()));
        assert_eq!(status, "本地学习已暂停，未写入个人词库");
        assert!(close);
    }

    #[test]
    fn invalid_pair_requests_are_distinguished_from_unknown_actions() {
        assert_eq!(
            parse_correction_request(r#"{"action":"apply","wrong":"不然是","right":"不然是"}"#)
                .unwrap(),
            CorrectionRequest::InvalidPair {
                wrong: "不然是".into(),
                right: "不然是".into()
            }
        );
        assert_eq!(
            parse_correction_request(r#"{"action":"remember_only","wrong":"","right":"x"}"#)
                .unwrap(),
            CorrectionRequest::InvalidPair {
                wrong: String::new(),
                right: "x".into()
            }
        );
        // Python checks the pair guard before the action name: an unknown
        // action with an empty pair is still an invalid pair. Only an
        // unknown action with a valid pair stays ignored.
        assert_eq!(
            parse_correction_request(r#"{"action":"teleport"}"#).unwrap(),
            CorrectionRequest::InvalidPair {
                wrong: String::new(),
                right: String::new()
            }
        );
        assert_eq!(
            parse_correction_request(r#"{"action":"teleport","wrong":"a","right":"b"}"#).unwrap(),
            CorrectionRequest::Unknown
        );
    }

    #[test]
    fn fixture_apply_decision_scope_locks_to_pending_preset() {
        use super::{fixture_apply_decision, FixtureApplyDecision, FixturePendingApply};
        // No active fixture (never offered, already consumed, or expired):
        // refused - a real ASR correction offer never registers here.
        assert_eq!(
            fixture_apply_decision(None),
            FixtureApplyDecision::RefuseNoActiveFixture
        );
        // Pending without a usable preset candidate: refused.
        for preset_right in [None, Some(String::new()), Some("不然是".to_string())] {
            let pending = FixturePendingApply {
                wrong: "不然是".to_string(),
                preset_right,
            };
            assert_eq!(
                fixture_apply_decision(Some(&pending)),
                FixtureApplyDecision::RefuseNoPresetCandidate
            );
        }
        // The one eligible shape: pending fixture + preset candidate.
        let pending = FixturePendingApply {
            wrong: "不然是".to_string(),
            preset_right: Some("不认识".to_string()),
        };
        assert_eq!(
            fixture_apply_decision(Some(&pending)),
            FixtureApplyDecision::SendPresetApply
        );
    }

    #[test]
    fn corr_fixture_satisfies_unique_tail_and_candidate_recall() {
        // Opt in to learning so the seeded automatic variant is available
        // to the correction fixture.
        let id = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ld-corr-fixture-{}-{}",
            std::process::id(),
            id.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch root");
        let settings_path = dir.join("settings.toml");
        std::fs::write(&settings_path, "learning_enabled = true\n")
            .expect("enable fixture learning");
        let db = crate::lexicon_store::LexiconDb::new(crate::lexicon_store::lexicon_path(
            &settings_path,
        ));
        let manual = std::collections::BTreeMap::new();
        crate::lexicon_editor::save_entry(
            &db,
            crate::lexicon_editor::SaveRequest {
                term: "不认识",
                automatic_text: "不然是",
                candidates_text: "",
                previous: None,
                remove: false,
                abbreviation: false,
                manual_corrections: &manual,
            },
        )
        .expect("seed entry");
        let profile = crate::settings_read::load_runtime_profile(&settings_path)
            .expect("profile from seeded scratch dir");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as i64;
        let suggestion = find_post_final_suggestion(CORR_FIXTURE_TEXT, "", &profile, now, 24)
            .expect("fixture must produce a suggestion");
        assert_eq!(suggestion.wrong, "不然是");
        assert_eq!(CORR_FIXTURE_TEXT.matches("不然是").count(), 1);
        assert!(suggestion.tail_units <= 24);
        assert_ne!(
            suggestion.candidates.first().map(String::as_str),
            Some("不然是")
        );
        assert!(suggestion.candidates.iter().any(|c| c == "不认识"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn request_parsing_covers_every_action_and_validation() {
        assert_eq!(
            parse_correction_request(r#"{"action":"expand"}"#).unwrap(),
            CorrectionRequest::Expand
        );
        assert_eq!(
            parse_correction_request(r#"{"action":"cancel"}"#).unwrap(),
            CorrectionRequest::Cancel
        );
        assert_eq!(
            parse_correction_request(r#"{"action":"suggest","wrong":"  瑞迪斯 "}"#).unwrap(),
            CorrectionRequest::Suggest {
                wrong: "瑞迪斯".into()
            }
        );
        assert_eq!(
            parse_correction_request(r#"{"action":"remember_only","wrong":"a","right":"b"}"#)
                .unwrap(),
            CorrectionRequest::RememberOnly {
                wrong: "a".into(),
                right: "b".into()
            }
        );
        assert_eq!(
            parse_correction_request(
                r#"{"action":"apply","wrong":"a","right":"b","remember":true}"#
            )
            .unwrap(),
            CorrectionRequest::Apply {
                wrong: "a".into(),
                right: "b".into(),
                remember: true
            }
        );
        // validation: empty or identical words are reported back as an
        // invalid pair (Python's "原词和正确词都要填写，且内容不能相同。"
        // guard replies with an error and keeps the bar open).
        assert_eq!(
            parse_correction_request(r#"{"action":"apply","wrong":"a","right":"a"}"#).unwrap(),
            CorrectionRequest::InvalidPair {
                wrong: "a".into(),
                right: "a".into()
            }
        );
        assert_eq!(
            parse_correction_request(r#"{"action":"apply","wrong":"","right":"b"}"#).unwrap(),
            CorrectionRequest::InvalidPair {
                wrong: String::new(),
                right: "b".into()
            }
        );
        assert_eq!(
            parse_correction_request(r#"{"action":"bogus","wrong":"a","right":"b"}"#).unwrap(),
            CorrectionRequest::Unknown
        );
    }

    #[test]
    fn init_and_reply_parsing_cover_the_wire_contract() {
        let init = parse_init(
            r#"{"action":"init","wrong":"瑞迪斯","right":"","candidates":["Redis"],"personal_terms":["Redis"],"notice":"","replace_mode":"native","title_prefix":"刚才","hide_expand":true,"auto_dismiss_ms":4500,"rect":[1,2,3,4],"has_rect":true}"#,
        )
        .expect("init parses");
        assert_eq!(init.wrong, "瑞迪斯");
        assert_eq!(init.candidates, vec!["Redis".to_string()]);
        assert!(init.hide_expand);
        assert_eq!(init.rect, Some([1, 2, 3, 4]));
        assert_eq!(
            parse_correction_reply(r#"{"action":"suggest_reply","candidates":["Redis"]}"#).unwrap(),
            CorrectionReply::SuggestReply {
                candidates: vec!["Redis".to_string()]
            }
        );
        assert_eq!(
            parse_correction_reply(r#"{"action":"apply_result","error":"x","close":true}"#)
                .unwrap(),
            CorrectionReply::ApplyResult {
                error: "x".into(),
                close: true
            }
        );
        assert_eq!(
            parse_correction_reply(r#"{"action":"close"}"#).unwrap(),
            CorrectionReply::Close
        );
        assert_eq!(
            parse_correction_reply(r#"{"action":"other"}"#).unwrap(),
            CorrectionReply::Unknown
        );
        assert_eq!(
            format_request("apply", "a", "b", true),
            r#"{"action":"apply","wrong":"a","right":"b","remember":true}"#
        );
    }

    #[test]
    fn wrong_span_utf16_matches_char_and_utf16_offsets() {
        let typed = "昨天是 Monday， today is 礼八二， rest";
        let suggestion = PostFinalSuggestion {
            wrong: "礼八二".to_string(),
            candidates: vec!["礼拜二".to_string()],
            idx: typed.find("礼八二").unwrap(),
            tail_units: 0,
            tail_suffix: String::new(),
            typed: typed.to_string(),
        };
        let (start, end) = wrong_span_utf16(typed, &suggestion);
        // CJK BMP characters are one UTF-16 unit each, so the span is exact.
        let slice_utf16: Vec<u16> = typed.encode_utf16().skip(start).take(end - start).collect();
        assert_eq!(slice_utf16, "礼八二".encode_utf16().collect::<Vec<u16>>());
    }

    #[test]
    fn status_messages_match_python_wording() {
        assert_eq!(
            apply_result_status(true, true),
            "本次已改正，并记入个人词库"
        );
        assert_eq!(
            apply_result_status(true, false),
            "本次已改正；没有写入个人词库"
        );
        assert_eq!(
            apply_result_status(false, true),
            "已记入个人词库；未修改原文"
        );
        assert_eq!(apply_result_status(false, false), "");
    }
}
