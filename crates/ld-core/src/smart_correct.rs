//! Port of `local_dictation/smart_correct.py` — the pure deterministic core.
//!
//! Search-grounded and optional LLM-assisted correction without manual
//! typing. The HTTP stages (Wikipedia search, Gemini/OpenAI/Ollama calls,
//! SSL context) are injectable seams here; the default HTTP client lands in
//! the Windows/IO integration node.
//!
//! Parity notes:
//! * `jieba` is not ported: `_find_valid_span` uses the `ImportError`
//!   fallback (no token containment check), matching Python without jieba.
//! * `ch.isdigit()` is approximated by `char::is_numeric()` (identical for
//!   CJK/ASCII dictation text; exotic Numeric_Type=Digit glyphs differ).
//! * Python `round(x, 3)` uses correct decimal rounding; the port formats
//!   with `{:.3}` and re-parses (exact binary value, ties-to-even in Rust's
//!   formatter) — equal for all tested score arithmetic.
//! * `casefold` is approximated by `to_lowercase`.
//! * Alias iteration order: Python sorts by length with stable dict
//!   insertion order for ties; the port sorts by length with BTreeMap key
//!   order for ties (documented divergence for equal-length aliases).
//! * GB2312 coverage comes from a generated table of the 7573 code points
//!   CPython's gb2312 codec encodes (`gb2312_table.rs`).

use std::collections::{BTreeMap, BTreeSet};

use crate::gb2312_table::GB2312_RANGES;
use crate::phonetic::{
    alias_terms, extract_context_tokens, han_pinyin, recall_homophone_candidates, AliasValue,
    PhoneticIndex,
};

/// `smart_correct._NEGATION_GUARD`.
const NEGATION_GUARD: &[&str] = &["不", "没", "没有", "不是", "别", "莫", "非", "未"];

/// `smart_correct._STOP_ANCHORS`: a frozenset of SINGLE characters, so the
/// `part not in _STOP_ANCHORS` test (parts have length >= 3) never fires.
/// Kept for documentation only.

/// Characters removed by `_PUNCT_WS_RE` before the min-context-length check.
const PUNCT_WS: &str = " \t\n\r\u{b}\u{c}\u{20}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}，。！？；：、,.!?;:\"'“”‘’()（）[]【】";

/// Characters `_find_valid_span`/connector splitting treats as delimiters in
/// `extract_context_queries` (`re.split(r"[的是了在和与把被给让向从到为]")`).
const CONNECTORS: &str = "的是了在和与把被给让向从到为";

/// `SmartCorrectionCandidate`.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartCorrectionCandidate {
    pub revised: String,
    pub wrong_span: String,
    pub right_span: String,
    pub reason: String,
    pub score: f64,
}

/// One Wikipedia-style search hit (`{"title": ..., "snippet": ...}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub title: String,
    pub snippet: String,
}

/// `LlmConfig` and its resolved_* properties.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub provider: String,
    pub enable_google_search: bool,
    pub timeout_seconds: f64,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            base_url: String::new(),
            api_key: String::new(),
            model: String::new(),
            provider: "auto".to_string(),
            enable_google_search: true,
            timeout_seconds: 15.0,
        }
    }
}

impl LlmConfig {
    /// `LlmConfig.resolved_provider`.
    pub fn resolved_provider(&self) -> &'static str {
        let explicit = self.provider.trim().to_lowercase();
        if matches!(
            explicit.as_str(),
            "gemini" | "openai" | "opencode-go" | "opencode-zen"
        ) {
            return match explicit.as_str() {
                "gemini" => "gemini",
                "openai" => "openai",
                "opencode-go" => "opencode-go",
                _ => "opencode-zen",
            };
        }
        let url = self.base_url.trim().to_lowercase();
        let model = self.model.trim().to_lowercase();
        if url.contains("generativelanguage.googleapis.com") || model.starts_with("gemini-") {
            return "gemini";
        }
        if url.contains("opencode.ai/zen/go") {
            return "opencode-go";
        }
        if url.contains("opencode.ai/zen") {
            return "opencode-zen";
        }
        if self.api_key.trim().starts_with("AIza") && url.is_empty() {
            return "gemini";
        }
        "openai"
    }

    /// `LlmConfig.resolved_base_url`.
    pub fn resolved_base_url(&self) -> String {
        let url = self.base_url.trim().trim_end_matches('/').to_string();
        if !url.is_empty() {
            return url;
        }
        match self.resolved_provider() {
            "gemini" => "https://generativelanguage.googleapis.com/v1beta".to_string(),
            "opencode-go" => "https://opencode.ai/zen/go/v1".to_string(),
            "opencode-zen" => "https://opencode.ai/zen/v1".to_string(),
            _ => String::new(),
        }
    }

    /// `LlmConfig.resolved_model`.
    pub fn resolved_model(&self) -> String {
        let model = self.model.trim().to_string();
        if !model.is_empty() {
            return model;
        }
        match self.resolved_provider() {
            "gemini" => "gemini-2.5-flash-lite".to_string(),
            "opencode-zen" => "deepseek-v4.1-flash-free".to_string(),
            "opencode-go" => "deepseek-v4.1-flash".to_string(),
            _ => String::new(),
        }
    }

    /// `LlmConfig.enabled`.
    pub fn enabled(&self) -> bool {
        !self.api_key.trim().is_empty()
            && !self.resolved_base_url().is_empty()
            && !self.resolved_model().is_empty()
    }
}

/// `ContextualDisambiguatorConfig`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextualDisambiguatorConfig {
    pub base_url: String,
    pub model: String,
    pub timeout_seconds: f64,
    pub min_context_chars: usize,
    pub keep_alive: String,
}

impl Default for ContextualDisambiguatorConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:11434".to_string(),
            model: String::new(),
            timeout_seconds: 2.0,
            min_context_chars: 5,
            keep_alive: "30m".to_string(),
        }
    }
}

impl ContextualDisambiguatorConfig {
    /// `ContextualDisambiguatorConfig.enabled`.
    pub fn enabled(&self) -> bool {
        !self.base_url.trim().is_empty() && !self.model.trim().is_empty()
    }
}

/// Per-term collocation evidence (`ev.get("neg"/"pos", {})` token keys).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TermEvidence {
    pub neg: Vec<String>,
    pub pos: Vec<String>,
}

/// One applied correction row (`applied.append({...})`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedCorrection {
    pub wrong: String,
    pub right: String,
    pub source: &'static str,
    pub tier: &'static str,
}

/// Phonetic candidate input for the correction prompt
/// (`{"wrong": ..., "right": ..., "score": ...}`).
#[derive(Debug, Clone, PartialEq)]
pub struct PhoneticCandidateInput {
    pub wrong: String,
    pub right: String,
    pub score: f64,
}

/// The `smart_correct` return dict.
#[derive(Debug, Clone, PartialEq)]
pub struct SmartCorrectOutput {
    pub original: String,
    pub queries: Vec<String>,
    pub search_hits: Vec<SearchHit>,
    pub candidates: Vec<SmartCorrectionCandidate>,
}

fn is_digit(ch: char) -> bool {
    // Python `ch.isdigit()` approximation (see module notes).
    ch.is_numeric()
}

fn has_digit(text: &str) -> bool {
    text.chars().any(is_digit)
}

/// `_HAN_RUN`: maximal `[\u3400-\u9fff]` runs, chunked at 12 like
/// `re.findall` (a 13-char run yields a 12-char match then a 1-char tail).
fn han_run_matches(text: &str, max: usize) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut matches = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        if !matches!(chars[idx], '\u{3400}'..='\u{9fff}') {
            idx += 1;
            continue;
        }
        let mut run_end = idx;
        while run_end < chars.len() && matches!(chars[run_end], '\u{3400}'..='\u{9fff}') {
            run_end += 1;
        }
        let mut offset = 0;
        while offset < run_end - idx {
            let remaining = run_end - idx - offset;
            if remaining < 2 {
                break; // re.findall {2,12}: a 1-char tail never matches
            }
            let chunk = max.min(remaining);
            matches.push((idx + offset, idx + offset + chunk));
            offset += chunk;
        }
        idx = run_end;
    }
    matches
}

/// `_HAN_RUN.fullmatch`: the whole text is one Han run of 2..=12 chars.
fn han_run_fullmatch(text: &str) -> bool {
    let count = text.chars().count();
    (2..=12).contains(&count) && text.chars().all(|c| matches!(c, '\u{3400}'..='\u{9fff}'))
}

/// `extract_context_queries`: build search queries from sentence context
/// without relying on the suspected misspelled word.
pub fn extract_context_queries(text: &str, hint: &str) -> Vec<String> {
    let combined = format!("{text} {hint}").trim().to_string();
    let chars: Vec<char> = combined.chars().collect();
    let mut anchors: Vec<String> = Vec::new();
    for (start, end) in han_run_matches(&combined, 12) {
        let run: String = chars[start..end].iter().collect();
        // `re.split(r"[的是了和在...]", run)`: split on every connector char.
        let mut part = String::new();
        for ch in run.chars() {
            if CONNECTORS.contains(ch) {
                push_anchor(&mut anchors, &part);
                part.clear();
            } else {
                part.push(ch);
            }
        }
        push_anchor(&mut anchors, &part);
    }
    // Longest first (Python: sorted(dict.fromkeys(anchors), key=(-len, s))).
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut unique: Vec<String> = Vec::new();
    for anchor in anchors {
        if seen.insert(anchor.clone()) {
            unique.push(anchor);
        }
    }
    unique.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    let mut queries: Vec<String> = unique.into_iter().take(2).collect();
    let hint = hint.trim();
    if !hint.is_empty() && !queries.iter().any(|q| q == hint) {
        queries.insert(0, hint.to_string());
    }
    if queries.is_empty() && !text.trim().is_empty() {
        queries.push(text.trim().chars().take(40).collect());
    }
    queries.truncate(3);
    queries
}

fn push_anchor(anchors: &mut Vec<String>, part: &str) {
    let part = part.trim();
    let count = part.chars().count();
    if count >= 3
        // `part not in _STOP_ANCHORS`: the frozenset holds single chars and
        // part has length >= 3, so this never filters (kept for parity docs).
        && !part.ends_with("老师")
        && !part.ends_with("先生")
        && !part.ends_with("女士")
    {
        anchors.push(part.to_string());
    }
}

/// `_is_gb2312`: every char encodable in GB2312 (generated table).
pub fn is_gb2312(text: &str) -> bool {
    text.chars().all(|c| {
        let cp = c as u32;
        // Binary search over disjoint sorted inclusive ranges.
        GB2312_RANGES
            .binary_search_by(|(lo, hi)| {
                if cp < *lo {
                    std::cmp::Ordering::Greater
                } else if cp > *hi {
                    std::cmp::Ordering::Less
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .is_ok()
    })
}

/// `_candidate_entities_from_search`: titles minus disambiguation suffixes
/// plus Han/ASCII tokens from snippets, deduped first-occurrence.
pub fn candidate_entities_from_search(results: &[SearchHit]) -> Vec<String> {
    let mut entities: Vec<String> = Vec::new();
    for item in results {
        let title = item.title.trim().to_string();
        // `re.sub(r"\s*[（(].*[)）]\s*\Z", "", title)`: drop a trailing
        // parenthesised suffix (greedy: from the FIRST open paren when the
        // string ends with a close paren).
        let clean_title = strip_trailing_parens(&title).trim().to_string();
        let count = clean_title.chars().count();
        if (2..=24).contains(&count) {
            entities.push(clean_title);
        }
        // Snippet tokens: Han runs of 2..=6 (chunked) or ASCII words with an
        // optional second segment, then strip.
        for token in snippet_tokens(&item.snippet) {
            entities.push(token.trim().to_string());
        }
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    entities.retain(|e| seen.insert(e.clone()));
    entities
}

fn strip_trailing_parens(title: &str) -> &str {
    let trimmed = title.trim_end();
    if !trimmed.ends_with(')') && !trimmed.ends_with('）') {
        return title;
    }
    // Find the first '(' or '（'; the regex match starts at the leftmost
    // position that can still reach \Z with the greedy body.
    match title.find(['(', '（']) {
        Some(idx) => &title[..idx],
        None => title, // close paren without open paren: no match
    }
}

fn snippet_tokens(snippet: &str) -> Vec<String> {
    let chars: Vec<char> = snippet.chars().collect();
    let mut tokens = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        let c = chars[idx];
        if matches!(c, '\u{3400}'..='\u{9fff}') {
            // Han run, chunked at 6 like re.findall.
            let mut run_end = idx;
            while run_end < chars.len() && matches!(chars[run_end], '\u{3400}'..='\u{9fff}') {
                run_end += 1;
            }
            let mut offset = 0;
            while offset < run_end - idx {
                let remaining = run_end - idx - offset;
                if remaining < 2 {
                    break; // re.findall {2,6}: a 1-char tail never matches
                }
                let chunk = 6.min(remaining);
                let token: String = chars[idx + offset..idx + offset + chunk].iter().collect();
                tokens.push(token);
                offset += chunk;
            }
            idx = run_end;
            continue;
        }
        if c.is_ascii_alphabetic() {
            // `[A-Za-z][A-Za-z0-9.-]{1,23}(?:\s+[A-Za-z0-9.-]{1,15})?`
            let mut end = idx + 1;
            let mut body = 0;
            while end < chars.len()
                && body < 23
                && (chars[end].is_ascii_alphanumeric() || chars[end] == '.' || chars[end] == '-')
            {
                end += 1;
                body += 1;
            }
            if body >= 1 {
                // Optional `\s+` + second segment.
                let mut lookahead = end;
                let mut spaces = 0;
                while lookahead < chars.len() && chars[lookahead].is_whitespace() {
                    lookahead += 1;
                    spaces += 1;
                }
                if spaces >= 1 {
                    let mut seg_end = lookahead;
                    let mut seg = 0;
                    while seg_end < chars.len()
                        && seg < 15
                        && (chars[seg_end].is_ascii_alphanumeric()
                            || chars[seg_end] == '.'
                            || chars[seg_end] == '-')
                    {
                        seg_end += 1;
                        seg += 1;
                    }
                    if seg >= 1 {
                        end = seg_end;
                    }
                }
                let token: String = chars[idx..end].iter().collect();
                tokens.push(token);
                idx = end;
                continue;
            }
        }
        idx += 1;
    }
    tokens
}

/// `_build_correction_prompt`.
pub fn build_correction_prompt(
    original: &str,
    hint: &str,
    search_results: &[SearchHit],
    phonetic_candidates: &[PhoneticCandidateInput],
) -> String {
    let context_lines: Vec<String> = search_results
        .iter()
        .take(6)
        .map(|r| {
            format!(
                "- {}: {}",
                r.title,
                r.snippet.chars().take(120).collect::<String>()
            )
        })
        .collect();
    let phonetic_lines: Vec<String> = phonetic_candidates
        .iter()
        .take(6)
        .map(|c| format!("- {} -> {} ({:.2})", c.wrong, c.right, c.score))
        .collect();
    let mut out = String::from(
        "你是中文与双语技术术语语音输入法纠错助手。根据语音识别原句、可选补充提示、联网检索摘要与音近候选，\
         纠正其中的同音错别字（尤其是人名、地名、机构名）以及英文开发/产品专有名词（如 Redis、IDEA、OpenCode、Claude Code、Gemini）。\
         保留原句语序与其余内容，给出最多 3 个最可能结果。\n\
         只返回严格 JSON 数组，不要多余解释：[{\"revised\": \"...\", \"wrong\": \"...\", \"right\": \"...\", \"reason\": \"...\"}]。\n\
         原句：",
    );
    out.push_str(original);
    out.push('\n');
    if !hint.is_empty() {
        out.push_str(&format!("用户补充说明：{hint}\n"));
    }
    if !context_lines.is_empty() {
        out.push_str("联网百科摘要：\n");
        out.push_str(&context_lines.join("\n"));
        out.push('\n');
    }
    if !phonetic_lines.is_empty() {
        out.push_str("音近候选：\n");
        out.push_str(&phonetic_lines.join("\n"));
        out.push('\n');
    }
    out
}

/// Python `round(x, digits)` via exact-value formatting (module notes).
pub(crate) fn py_round(value: f64, digits: usize) -> f64 {
    let rendered = format!("{value:.digits$}");
    rendered.parse::<f64>().unwrap_or(value)
}

/// `_find_valid_span` with the jieba ImportError fallback: no token
/// containment check; ASCII word boundaries on both sides of the span.
fn find_valid_span(text: &str, span: &str) -> Option<(usize, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let span_chars: Vec<char> = span.chars().collect();
    if span_chars.is_empty() {
        return None;
    }
    let span_len = span_chars.len();
    let mut cursor = 0usize;
    loop {
        // `text.find(span, cursor)` over code points.
        let rest: String = chars[cursor..].iter().collect();
        let Some(byte_pos) = rest.find(span) else {
            return None;
        };
        let start = cursor + rest[..byte_pos].chars().count();
        let end = start + span_len;
        cursor = end;
        let first = span_chars[0];
        let last = span_chars[span_len - 1];
        if first.is_ascii_alphanumeric()
            && start > 0
            && (chars[start - 1].is_ascii_alphanumeric() || chars[start - 1] == '_')
        {
            continue;
        }
        if last.is_ascii_alphanumeric()
            && end < chars.len()
            && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
        {
            continue;
        }
        return Some((start, end));
    }
}

/// `collect_contextual_candidates`: literal alias hits plus fuzzy pinyin
/// recall, guarded by negation/digit rules and non-overlap.
pub fn collect_contextual_candidates(
    text: &str,
    contextual_aliases: &BTreeMap<String, AliasValue<'_>>,
    min_context_chars: usize,
    fuzzy: bool,
) -> Vec<(usize, usize, String, Vec<String>)> {
    if text.is_empty() || contextual_aliases.is_empty() {
        return Vec::new();
    }
    let clean_len = text
        .chars()
        .filter(|c| !PUNCT_WS.contains(*c) && !c.is_whitespace())
        .count();
    if clean_len < min_context_chars {
        return Vec::new();
    }
    let mut hits: Vec<(usize, usize, String, Vec<String>)> = Vec::new();
    let mut occupied: Vec<(usize, usize)> = Vec::new();

    // Python: `sorted(contextual_aliases, key=len, reverse=True)` (stable).
    let mut aliases: Vec<&String> = contextual_aliases.keys().collect();
    aliases.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });

    for alias in aliases {
        if NEGATION_GUARD.contains(&alias.as_str()) || has_digit(alias) {
            continue;
        }
        let value = &contextual_aliases[alias];
        let terms: Vec<String> = alias_terms(value)
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty() && t != alias)
            .collect();
        if terms.is_empty() || terms.iter().any(|t| has_digit(t)) {
            continue;
        }
        let Some((start, end)) = find_valid_span(text, alias) else {
            continue;
        };
        if occupied.iter().any(|(a, b)| !(end <= *a || start >= *b)) {
            continue;
        }
        occupied.push((start, end));
        hits.push((start, end, alias.clone(), terms));
    }
    if fuzzy {
        // Python default limit=4.
        for hit in recall_homophone_candidates(text, contextual_aliases, 4) {
            if NEGATION_GUARD.contains(&hit.span.as_str())
                || has_digit(&hit.span)
                || hit.terms.iter().any(|t| has_digit(t))
            {
                continue;
            }
            if occupied
                .iter()
                .any(|(a, b)| !(hit.end <= *a || hit.start >= *b))
            {
                continue;
            }
            occupied.push((hit.start, hit.end));
            hits.push((hit.start, hit.end, hit.span, hit.terms));
        }
    }
    hits.sort_by_key(|item| item.0); // stable, like Python's sort by start
    hits
}

/// `disambiguate_context`: select among candidate replacements using
/// collocation evidence plus an (injectable) chooser. The default Ollama
/// HTTP chooser lands in the IO node; without a chooser the LLM branch
/// behaves like `choice = 0` (no replacement), matching a failed call.
pub fn disambiguate_context(
    text: &str,
    contextual_aliases: &BTreeMap<String, AliasValue<'_>>,
    config: Option<&ContextualDisambiguatorConfig>,
    chooser: Option<&dyn Fn(&ContextualDisambiguatorConfig, &str, &[String]) -> usize>,
    rolling_context: &[String],
    scene_hint: &str,
    context_evidence: Option<&BTreeMap<String, TermEvidence>>,
    suppressed_terms: Option<&BTreeMap<String, i64>>,
) -> (String, Vec<AppliedCorrection>) {
    if text.is_empty() || contextual_aliases.is_empty() {
        return (text.to_string(), Vec::new());
    }
    let llm_enabled = config.map_or(false, |c| c.enabled());
    let has_strong_collocation = context_evidence.map_or(false, |m| !m.is_empty());
    if !llm_enabled && !has_strong_collocation {
        return (text.to_string(), Vec::new());
    }

    let min_chars = config.map_or(5, |c| c.min_context_chars);
    let candidates = collect_contextual_candidates(text, contextual_aliases, min_chars, true);
    if candidates.is_empty() {
        return (text.to_string(), Vec::new());
    }

    let empty_evidence: BTreeMap<String, TermEvidence> = BTreeMap::new();
    let empty_suppressed: BTreeMap<String, i64> = BTreeMap::new();
    let ev_map = context_evidence.unwrap_or(&empty_evidence);
    let sup_map = suppressed_terms.unwrap_or(&empty_suppressed);

    // `context_note` is only consumed by the default Ollama chooser; built
    // here so an injected chooser could use the same inputs via its own
    // closure state (documented seam).
    let _notes = {
        let mut notes = Vec::new();
        if !scene_hint.is_empty() {
            notes.push(format!("当前场景：{scene_hint}"));
        }
        let recent: Vec<String> = rolling_context
            .iter()
            .rev()
            .take(2)
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().chars().take(60).collect())
            .collect();
        if !recent.is_empty() {
            notes.push(format!("前文参考：{}", recent.join(" / ")));
        }
        notes.join("\n")
    };

    let mut current = text.to_string();
    let mut applied: Vec<AppliedCorrection> = Vec::new();
    let mut chosen_in_sentence: BTreeSet<String> = BTreeSet::new();
    let mut unresolved: Vec<(String, Vec<String>)> = Vec::new();

    for (_start, _end, wrong, right_options) in candidates {
        let Some((start, end)) = find_valid_span(&current, &wrong) else {
            continue;
        };
        let neighbor_tokens = extract_context_tokens(&current, start, end, 3);
        let neighbor_set: BTreeSet<String> =
            neighbor_tokens.iter().map(|t| t.to_lowercase()).collect();

        let mut filtered_options: Vec<String> = Vec::new();
        let mut pos_hit_options: BTreeSet<String> = BTreeSet::new();
        let mut strong = Vec::new();
        for term in &right_options {
            let sup = sup_map.get(term).copied().unwrap_or(0);
            if sup >= 3 {
                continue;
            }
            let neg: BTreeSet<String> = ev_map
                .get(term)
                .map(|ev| ev.neg.iter().map(|k| k.to_lowercase()).collect())
                .unwrap_or_default();
            if neighbor_set.iter().any(|t| neg.contains(t)) {
                continue;
            }
            let pos: BTreeSet<String> = ev_map
                .get(term)
                .map(|ev| ev.pos.iter().map(|k| k.to_lowercase()).collect())
                .unwrap_or_default();
            let pos_hits = neighbor_set.iter().filter(|t| pos.contains(*t)).count();
            filtered_options.push(term.clone());
            if pos_hits >= 1 {
                pos_hit_options.insert(term.clone());
            }
            if pos_hits >= 2 {
                strong.push(term.clone());
            }
        }

        if strong.len() > 1 {
            continue;
        }
        if let Some(winner) = strong.pop() {
            current = replace_span(&current, start, end, &winner);
            applied.push(AppliedCorrection {
                wrong,
                right: winner.clone(),
                source: "collocation",
                tier: "auto_replace",
            });
            chosen_in_sentence.insert(winner);
            continue;
        }

        if llm_enabled && !filtered_options.is_empty() {
            let mut options: Vec<String> = vec![current.clone()];
            for term in &filtered_options {
                options.push(replace_span(&current, start, end, term));
            }
            let choice = match (config, chooser) {
                (Some(cfg), Some(select)) => select(cfg, &wrong, &options),
                // No chooser (default Ollama HTTP not ported yet): treat the
                // call as failed -> choice 0 (Python: `except Exception`).
                _ => 0,
            };
            if (1..options.len()).contains(&choice) {
                let chosen_term = filtered_options[choice - 1].clone();
                current = options[choice].clone();
                applied.push(AppliedCorrection {
                    wrong,
                    right: chosen_term.clone(),
                    source: "local-llm",
                    tier: "auto_replace",
                });
                chosen_in_sentence.insert(chosen_term);
                continue;
            }
        }

        if !pos_hit_options.is_empty() {
            let sorted: Vec<String> = pos_hit_options.into_iter().collect();
            unresolved.push((wrong, sorted));
        }
    }

    // Propagate strong same-sentence winners to sibling spans.
    if !chosen_in_sentence.is_empty() && !unresolved.is_empty() {
        for (wrong, hit_options) in unresolved {
            let Some(winner) = hit_options.iter().find(|t| chosen_in_sentence.contains(*t)) else {
                continue;
            };
            let Some((start, end)) = find_valid_span(&current, &wrong) else {
                continue;
            };
            current = replace_span(&current, start, end, winner);
            applied.push(AppliedCorrection {
                wrong,
                right: winner.clone(),
                source: "sentence-consistency",
                tier: "auto_replace",
            });
        }
    }
    (current, applied)
}

fn replace_span(text: &str, start: usize, end: usize, replacement: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out: String = chars[..start].iter().collect();
    out.push_str(replacement);
    out.extend(chars[end..].iter());
    out
}

/// The `smart_correct` pipeline. `search_fn`/`llm_fn` are the injectable IO
/// seams; with `search_fn = None` the Wikipedia stages yield no results
/// (the HTTP default lands in the IO node), and an enabled `llm_config`
/// without `llm_fn` skips the LLM stage (documented gap).
pub fn smart_correct(
    original: &str,
    hint: &str,
    phonetic_index: Option<&PhoneticIndex>,
    search_fn: Option<&dyn Fn(&str) -> Vec<SearchHit>>,
    llm_config: Option<&LlmConfig>,
    llm_fn: Option<
        &dyn Fn(
            &LlmConfig,
            &str,
            &str,
            &[SearchHit],
            &[PhoneticCandidateInput],
        ) -> Vec<serde_json::Value>,
    >,
) -> SmartCorrectOutput {
    let original = original.trim().to_string();
    let hint = hint.trim().to_string();
    if original.is_empty() {
        return SmartCorrectOutput {
            original: String::new(),
            queries: Vec::new(),
            search_hits: Vec::new(),
            candidates: Vec::new(),
        };
    }

    let owned_index;
    let index = match phonetic_index {
        Some(idx) => idx,
        None => {
            owned_index = PhoneticIndex::new(&[], None, None);
            &owned_index
        }
    };

    let queries = extract_context_queries(&original, &hint);
    let mut search_results: Vec<SearchHit> = Vec::new();
    let mut seen_titles: BTreeSet<String> = BTreeSet::new();
    if let Some(searcher) = search_fn {
        for q in &queries {
            for item in searcher(q) {
                if !item.title.is_empty() && seen_titles.insert(item.title.clone()) {
                    search_results.push(item);
                }
            }
        }
    }
    // English Wikipedia fallback: only when no custom searcher and the text
    // contains an ASCII letter. The HTTP lookup itself is an IO-node gap;
    // the branch is preserved structurally.
    if search_fn.is_none()
        && search_results.is_empty()
        && (original
            .chars()
            .chain(hint.chars())
            .any(|c| c.is_ascii_alphabetic()))
    {
        // (default en-wikipedia search: IO node)
    }

    let search_entities = candidate_entities_from_search(&search_results);
    let entity_refs: Vec<&str> = search_entities.iter().map(String::as_str).collect();
    let hits = index.scan_sentence(&original, &entity_refs, 0.78, 8);

    let mut candidates: Vec<SmartCorrectionCandidate> = Vec::new();
    let mut seen_revised: BTreeSet<String> = BTreeSet::new();
    let search_entity_set: BTreeSet<String> = search_entities.iter().cloned().collect();

    for hit in &hits {
        if !original.contains(&hit.wrong_span) || hit.wrong_span == hit.replacement {
            continue;
        }
        let in_entities = search_entity_set.contains(&hit.replacement);
        // Skip Traditional-Chinese titles when the input span is Simplified.
        if in_entities && is_gb2312(&hit.wrong_span) && !is_gb2312(&hit.replacement) {
            continue;
        }
        // Search-entity Chinese replacements need strong pinyin agreement.
        if in_entities && han_run_fullmatch(&hit.replacement) {
            if han_pinyin(&hit.wrong_span) != han_pinyin(&hit.replacement) && hit.score < 0.88 {
                continue;
            }
        }
        let Some(idx) = original.find(&hit.wrong_span) else {
            continue;
        };
        let revised = format!(
            "{}{}{}",
            &original[..idx],
            hit.replacement,
            &original[idx + hit.wrong_span.len()..]
        );
        if revised == original || seen_revised.contains(&revised) {
            continue;
        }
        seen_revised.insert(revised.clone());
        let reason = if in_entities {
            "联网关联 + 音近匹配"
        } else {
            "内置/个人音素词库"
        };
        let score = if in_entities {
            py_round(hit.score + 0.2, 3)
        } else {
            py_round(hit.score, 3)
        };
        candidates.push(SmartCorrectionCandidate {
            revised,
            wrong_span: hit.wrong_span.clone(),
            right_span: hit.replacement.clone(),
            reason: reason.to_string(),
            score,
        });
    }

    // Combine multiple high-confidence non-overlapping replacements.
    let mut high_conf: Vec<&SmartCorrectionCandidate> = candidates
        .iter()
        .filter(|c| c.score >= 0.99 && !c.wrong_span.is_empty() && !c.right_span.is_empty())
        .collect();
    high_conf.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.wrong_span
                    .chars()
                    .count()
                    .cmp(&a.wrong_span.chars().count())
            })
    });
    if high_conf.len() >= 2 {
        let mut combined = original.clone();
        let mut applied: Vec<&SmartCorrectionCandidate> = Vec::new();
        for cand in &high_conf {
            if let Some(idx) = combined.find(&cand.wrong_span) {
                combined = format!(
                    "{}{}{}",
                    &combined[..idx],
                    cand.right_span,
                    &combined[idx + cand.wrong_span.len()..]
                );
                applied.push(cand);
            }
        }
        if applied.len() >= 2 && combined != original && !seen_revised.contains(&combined) {
            seen_revised.insert(combined.clone());
            candidates.push(SmartCorrectionCandidate {
                revised: combined,
                wrong_span: applied
                    .iter()
                    .map(|c| c.wrong_span.clone())
                    .collect::<Vec<_>>()
                    .join(" / "),
                right_span: applied
                    .iter()
                    .map(|c| c.right_span.clone())
                    .collect::<Vec<_>>()
                    .join(" / "),
                reason: "多处术语组合纠错".to_string(),
                score: 1.15,
            });
        }
    }

    // LLM stage (injectable seam).
    if let (Some(cfg), Some(llm_call)) = (llm_config, llm_fn) {
        if cfg.enabled() {
            let phonetic_inputs: Vec<PhoneticCandidateInput> = candidates
                .iter()
                .map(|c| PhoneticCandidateInput {
                    wrong: c.wrong_span.clone(),
                    right: c.right_span.clone(),
                    score: c.score,
                })
                .collect();
            for item in llm_call(cfg, &original, &hint, &search_results, &phonetic_inputs) {
                let Some(_obj) = item.as_object() else {
                    continue;
                };
                let rev = py_str_trim(&item.get("revised").cloned().unwrap_or_default());
                let w = py_str_trim(&item.get("wrong").cloned().unwrap_or_default());
                let r = py_str_trim(&item.get("right").cloned().unwrap_or_default());
                let mut reason = py_str_trim(&item.get("reason").cloned().unwrap_or_default());
                if reason.is_empty() {
                    reason = "AI 智能纠错".to_string();
                }
                if !rev.is_empty() && rev != original && !seen_revised.contains(&rev) {
                    seen_revised.insert(rev.clone());
                    candidates.push(SmartCorrectionCandidate {
                        revised: rev,
                        wrong_span: w,
                        right_span: r,
                        reason,
                        score: 0.95,
                    });
                }
            }
        }
    }

    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.revised.chars().count().cmp(&b.revised.chars().count()))
    });
    SmartCorrectOutput {
        original: original.clone(),
        queries: queries.clone(),
        search_hits: search_results
            .iter()
            .take(5)
            .map(|r| SearchHit {
                title: r.title.clone(),
                snippet: r.snippet.chars().take(100).collect(),
            })
            .collect(),
        candidates: candidates.into_iter().take(5).collect(),
    }
}

fn py_str_trim(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.trim().to_string(),
        // Python `str(None)` == "None".
        serde_json::Value::Null => "None".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn llm_config_provider_resolution() {
        let mut cfg = LlmConfig::default();
        assert_eq!(cfg.resolved_provider(), "openai");
        cfg.provider = "GEMINI".to_string();
        assert_eq!(cfg.resolved_provider(), "gemini");
        cfg.provider = "auto".to_string();
        cfg.base_url = "https://GenerativeLanguage.Googleapis.com/v1beta".to_string();
        assert_eq!(cfg.resolved_provider(), "gemini");
        cfg.base_url = String::new();
        cfg.model = "gemini-2.0-flash".to_string();
        assert_eq!(cfg.resolved_provider(), "gemini");
        cfg.model = String::new();
        cfg.api_key = "AIzaSy".to_string();
        assert_eq!(cfg.resolved_provider(), "gemini");
        cfg.base_url = "https://example.com".to_string(); // url set -> not gemini
        assert_eq!(cfg.resolved_provider(), "openai");
        cfg.base_url = "https://opencode.ai/zen/go/v1".to_string();
        assert_eq!(cfg.resolved_provider(), "opencode-go");
        cfg.base_url = "https://opencode.ai/zen/v1".to_string();
        assert_eq!(cfg.resolved_provider(), "opencode-zen");
    }

    #[test]
    fn llm_config_defaults_and_enabled() {
        let cfg = LlmConfig::default();
        assert!(!cfg.enabled());
        assert_eq!(cfg.resolved_base_url(), String::new());
        assert_eq!(cfg.resolved_model(), String::new());

        let mut gemini = LlmConfig::default();
        gemini.api_key = " AIzaSy-test ".to_string();
        assert_eq!(
            gemini.resolved_base_url(),
            "https://generativelanguage.googleapis.com/v1beta"
        );
        assert_eq!(gemini.resolved_model(), "gemini-2.5-flash-lite");
        assert!(gemini.enabled());
        assert_eq!(gemini.resolved_provider(), "gemini");

        // Explicit base_url wins and is slash-trimmed.
        let mut explicit = LlmConfig::default();
        explicit.api_key = "k".to_string();
        explicit.base_url = "https://api.example.com/".to_string();
        assert_eq!(explicit.resolved_base_url(), "https://api.example.com");
        assert_eq!(explicit.resolved_model(), String::new());
        assert!(!explicit.enabled()); // openai without model
    }

    #[test]
    fn gb2312_table_matches_python_cases() {
        assert!(is_gb2312("中文"));
        assert!(is_gb2312("中文English"));
        assert!(is_gb2312(""));
        assert!(is_gb2312("ＡＢＣ")); // fullwidth forms are in GB2312
        assert!(is_gb2312("①")); // circled digits ARE gb2312-encodable
        assert!(is_gb2312("■"));
        assert!(is_gb2312("zhè")); // è is in GB2312
        assert!(!is_gb2312("㐀")); // CJK ext-A first char is NOT in GB2312
        assert!(!is_gb2312("學習")); // traditional
        assert!(!is_gb2312("克勞德"));
        assert!(!is_gb2312("😀"));
        assert!(!is_gb2312("€"));
        assert!(!is_gb2312("Ō"));
    }

    #[test]
    fn find_valid_span_respects_ascii_boundaries() {
        assert_eq!(find_valid_span("打开Redis连接", "Redis"), Some((2, 7)));
        // Preceded by an ASCII alnum -> skipped, next occurrence wins.
        assert_eq!(find_valid_span("xRedis Redis", "Redis"), Some((7, 12)));
        // Followed by an underscore -> skipped.
        assert_eq!(find_valid_span("Redis_x Redis", "Redis"), Some((8, 13)));
        // Not found.
        assert_eq!(find_valid_span("你好", "Redis"), None);
        // Empty span -> None (Python "" would match at 0; the callers never
        // pass an empty span).
        assert_eq!(find_valid_span("abc", ""), None);
    }

    #[test]
    fn py_round_matches_python_round() {
        // Ground truth from CPython round():
        assert_eq!(py_round(0.12345, 3), 0.123);
        assert_eq!(py_round(0.1235, 3), 0.123); // binary value below the tie
        assert_eq!(py_round(0.1225, 3), 0.122);
        assert_eq!(py_round(1.0005, 3), 1.0);
        assert_eq!(py_round(2.675, 2), 2.67); // Python round(2.675, 2) == 2.67
        assert_eq!(py_round(0.9999999, 3), 1.0);
        assert_eq!(py_round(1.155, 2), 1.16);
    }

    #[test]
    fn strip_trailing_parens_removes_disambiguation_suffix() {
        assert_eq!(strip_trailing_parens("董路 (足球评论员)"), "董路 ");
        assert_eq!(strip_trailing_parens("董路（足球评论员）"), "董路");
        assert_eq!(strip_trailing_parens("Redis"), "Redis");
        assert_eq!(strip_trailing_parens("A(B)"), "A");
        // Close paren without any open paren: no match.
        assert_eq!(strip_trailing_parens("A)"), "A)");
    }

    #[test]
    fn snippet_tokens_extracts_han_and_ascii() {
        // Ground truth from Python re.findall on the same snippet.
        let tokens = snippet_tokens("董路是中国足球评论员，主持Redis缓存。");
        assert_eq!(
            tokens,
            vec![
                "董路是中国足".to_string(),
                "球评论员".to_string(),
                "主持".to_string(),
                "Redis".to_string(),
                "缓存".to_string(),
            ]
        );
        // A lone Han char between ASCII letters never matches {2,6}.
        assert!(snippet_tokens("a北b").is_empty());
        // The optional second segment joins across whitespace.
        let tokens = snippet_tokens("Redis is an in-memory data store used for caching.");
        assert!(tokens.contains(&"Redis is".to_string()));
        assert!(tokens.contains(&"an in-memory".to_string()));
        assert!(tokens.contains(&"caching.".to_string()));
    }

    #[test]
    fn replace_span_swaps_char_range() {
        assert_eq!(replace_span("我在心底里", 2, 4, "Cindy"), "我在Cindy里");
        assert_eq!(replace_span("abc", 0, 3, "x"), "x");
    }

    #[test]
    fn collect_candidates_skips_negation_and_digits() {
        let mut aliases: BTreeMap<String, AliasValue<'static>> = BTreeMap::new();
        aliases.insert("不".to_string(), AliasValue::Text("No")); // negation guard
        aliases.insert("阿里配2".to_string(), AliasValue::Text("Alipay2")); // digit in alias
        let hits = collect_contextual_candidates("不是阿里配2支付", &aliases, 5, false);
        assert!(hits.is_empty());
    }

    #[test]
    fn extract_context_queries_isolates_anchor() {
        // Mirrors tests/test_smart_correct.py::test_extract_context_queries_isolates_anchor_from_misspelled_name
        let queries = extract_context_queries("董鹿老师是中国足球小将的一员", "");
        assert!(queries.iter().any(|q| q.contains("中国足球小将")));
        assert!(queries.len() <= 3);
    }
}
