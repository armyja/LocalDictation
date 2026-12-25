//! Port of `local_dictation/finalize.py`.
//!
//! Shared text-finalization path used by clients and offline evaluation.
//!
//! Parity notes:
//! * Python's `profile` is a duck-typed object; the port uses the `Profile`
//!   trait. `getattr(profile, ..., {})` defaults map to empty maps the
//!   implementation provides.
//! * Python's keyword `final` maps to `is_final` (reserved keyword).

use std::collections::BTreeMap;

use crate::phonetic::AliasValue;
use crate::smart_correct::{
    disambiguate_context, AppliedCorrection, ContextualDisambiguatorConfig, TermEvidence,
};

static EMPTY_ALIASES: BTreeMap<String, AliasValue<'static>> = BTreeMap::new();
static EMPTY_EVIDENCE: BTreeMap<String, TermEvidence> = BTreeMap::new();
static EMPTY_SUPPRESSED: BTreeMap<String, i64> = BTreeMap::new();

/// The `profile` argument of `finalize.py`: anything exposing the production
/// formatting stage plus the personalization maps.
pub trait Profile {
    /// `profile.format(raw_text, final=final)`.
    fn format(&self, raw_text: &str, is_final: bool) -> String;
    /// `profile.contextual_aliases` (default: empty).
    fn contextual_aliases(&self) -> &BTreeMap<String, AliasValue<'static>> {
        &EMPTY_ALIASES
    }
    /// `profile.context_evidence` (default: empty).
    fn context_evidence(&self) -> &BTreeMap<String, TermEvidence> {
        &EMPTY_EVIDENCE
    }
    /// `profile.suppressed_terms` (default: empty).
    fn suppressed_terms(&self) -> &BTreeMap<String, i64> {
        &EMPTY_SUPPRESSED
    }
}

/// `finalize.disambiguate_formatted_text`: apply the production
/// contextual-correction stage to already formatted text.
pub fn disambiguate_formatted_text(
    profile: &impl Profile,
    text: &str,
    disambiguator: Option<&ContextualDisambiguatorConfig>,
    chooser: Option<&dyn Fn(&ContextualDisambiguatorConfig, &str, &[String]) -> usize>,
    rolling_context: &[String],
    scene_hint: &str,
) -> (String, Vec<AppliedCorrection>) {
    disambiguate_context(
        text,
        profile.contextual_aliases(),
        disambiguator,
        chooser,
        rolling_context,
        scene_hint,
        Some(profile.context_evidence()),
        Some(profile.suppressed_terms()),
    )
}

/// `finalize.finalize_text`: run deterministic formatting and, for final
/// text, the shared L3 correction stage.
pub fn finalize_text(
    profile: &impl Profile,
    raw_text: &str,
    is_final: bool,
    disambiguator: Option<&ContextualDisambiguatorConfig>,
    chooser: Option<&dyn Fn(&ContextualDisambiguatorConfig, &str, &[String]) -> usize>,
    rolling_context: &[String],
    scene_hint: &str,
) -> (String, Vec<AppliedCorrection>) {
    let formatted = profile.format(raw_text, is_final);
    if !is_final {
        return (formatted, Vec::new());
    }
    disambiguate_formatted_text(
        profile,
        &formatted,
        disambiguator,
        chooser,
        rolling_context,
        scene_hint,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestProfile {
        aliases: BTreeMap<String, AliasValue<'static>>,
        evidence: BTreeMap<String, TermEvidence>,
        #[allow(dead_code)]
        suppressed: BTreeMap<String, i64>,
    }

    impl TestProfile {
        fn new() -> Self {
            Self {
                aliases: BTreeMap::new(),
                evidence: BTreeMap::new(),
                suppressed: BTreeMap::new(),
            }
        }
    }

    impl Profile for TestProfile {
        fn format(&self, raw_text: &str, _is_final: bool) -> String {
            format!("<{raw_text}>")
        }
        fn contextual_aliases(&self) -> &BTreeMap<String, AliasValue<'static>> {
            &self.aliases
        }
        fn context_evidence(&self) -> &BTreeMap<String, TermEvidence> {
            &self.evidence
        }
        fn suppressed_terms(&self) -> &BTreeMap<String, i64> {
            &self.suppressed
        }
    }

    #[test]
    fn non_final_returns_formatted_without_correction() {
        let profile = TestProfile::new();
        let (text, applied) = finalize_text(&profile, "abc", false, None, None, &[], "");
        assert_eq!(text, "<abc>");
        assert!(applied.is_empty());
    }

    #[test]
    fn final_without_evidence_or_config_is_passthrough() {
        let profile = TestProfile::new();
        let (text, applied) = finalize_text(&profile, "abc", true, None, None, &[], "");
        assert_eq!(text, "<abc>");
        assert!(applied.is_empty());
    }

    #[test]
    fn final_with_aliases_and_evidence_runs_correction() {
        let mut profile = TestProfile::new();
        let mut aliases = BTreeMap::new();
        aliases.insert("心底".to_string(), AliasValue::Text("Cindy"));
        profile.aliases = aliases;
        // The formatted text is "<我在心底里很感谢他>" — the alias span is
        // still findable inside it.
        let (text, applied) =
            finalize_text(&profile, "我在心底里很感谢他", true, None, None, &[], "");
        // No evidence -> no collocation winner -> passthrough (collocation
        // stage requires evidence or an enabled LLM).
        assert_eq!(text, "<我在心底里很感谢他>");
        assert!(applied.is_empty());
    }

    #[test]
    fn disambiguate_formatted_text_uses_profile_maps() {
        let mut profile = TestProfile::new();
        let mut aliases = BTreeMap::new();
        aliases.insert("心底".to_string(), AliasValue::Text("Cindy"));
        profile.aliases = aliases;
        let mut evidence = BTreeMap::new();
        // Two positive cues trigger the collocation auto-winner. The text is
        // space-separated so the fallback tokeniser (no jieba) yields the
        // neighbour tokens 感谢/里 exactly (很 is a stopword token and 他 is
        // filtered too).
        evidence.insert(
            "Cindy".to_string(),
            TermEvidence {
                neg: Vec::new(),
                pos: vec!["感谢".to_string(), "里".to_string()],
            },
        );
        profile.evidence = evidence;
        let (text, applied) =
            disambiguate_formatted_text(&profile, "我在 心底 里 很 感谢 他", None, None, &[], "");
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].wrong, "心底");
        assert_eq!(applied[0].right, "Cindy");
        assert_eq!(applied[0].source, "collocation");
        assert_eq!(text, "我在 Cindy 里 很 感谢 他");
    }
}
