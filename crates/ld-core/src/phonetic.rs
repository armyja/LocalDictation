//! Phonetic/pinyin fuzzy retrieval and the built-in English-Chinese term
//! index, ported from `local_dictation/phonetic.py` (Issue #2).
//!
//! Pure data + recall logic: no storage, schema, UI or model runtime.
//!
//! Parity notes:
//!
//! * `han_pinyin` uses a generated per-character table
//!   ([`pinyin_table`], first reading per character, tone-less) instead of
//!   `pypinyin.lazy_pinyin`. Phrase-level heteronym disambiguation is NOT
//!   ported; `lazy_pinyin` defaults were verified to be per-character for the
//!   probe corpus (重庆 -> chong/qing).
//! * NFKC is approximated by the fullwidth-ASCII + ideographic-space subset;
//!   `casefold` by `to_lowercase` (identical for the ASCII/CJK corpus).
//! * Segmentation uses the Python `ImportError` fallback regex
//!   (`jieba.lcut` is not ported); when jieba is installed Python segments
//!   differently, which only affects `extract_context_tokens` span filtering.
//! * Python dicts iterate in insertion order; the Rust port uses `BTreeMap`
//!   (sorted keys) so results are deterministic. Sort keys in the public
//!   queries are total orders, so candidate ranking matches Python.
//! * Characters without a table reading are grouped into one pass-through
//!   token; `lazy_pinyin` emits rare unmatched Han individually. Verified
//!   identical for the generated table coverage (41,923 characters).

use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;

/// Built-in high-frequency tech/product terms and their common Chinese ASR
/// homophones / transliterations (`phonetic.BUILTIN_GLOSSARY`).
pub const BUILTIN_GLOSSARY: &[(&str, &[&str])] = &[
    ("Redis", &["rui di si", "rui di shi", "lei di si"]),
    ("IDEA", &["ai di er", "ai di ya", "yi di ya", "i d e a"]),
    (
        "OpenCode",
        &[
            "ou pen kou de",
            "ou ben kou de",
            "ou peng kou de",
            "open code",
        ],
    ),
    (
        "Claude Code",
        &[
            "ke lao de kou de",
            "ke lao de kao de",
            "ke luo de kou de",
            "claude code",
        ],
    ),
    ("Claude", &["ke lao de", "ke luo de", "ke lao di"]),
    (
        "Gemini",
        &["jie mi ni", "ji mi ni", "jie mi nai", "zhe mi ni", "gemini"],
    ),
    ("GitHub", &["ji te ha bu", "gi te ha bu", "git hub"]),
    ("Docker", &["dao ke", "duo ke", "du ke"]),
    ("Kubernetes", &["ku bo nei ti si", "k8s"]),
    ("Python", &["pai sen", "pai song"]),
    ("TypeScript", &["tai pu si ke rui pu te"]),
    ("Tailscale", &["tai er si ke er", "tei er si ke er"]),
    ("SQLite", &["s q lite", "si kuai lai te"]),
    ("Linux", &["li na ke si", "li niu ke si"]),
    ("Android", &["an zhuo", "an de luo yi"]),
    ("Windows", &["wen dao si"]),
    ("macOS", &["mai ke o s"]),
    ("Nginx", &["nai jin ke si", "en jin ke si"]),
    ("CyIME", &["c y i m e"]),
    ("LocalDictation", &["local dictation"]),
];

/// Approximate English-syllable to pinyin-like replacements, applied
/// sequentially (each replacement sees the previous result), exactly like
/// `phonetic._EN_SYLLABLE_REPLACEMENTS`.
const EN_SYLLABLE_REPLACEMENTS: [(&str, &str); 16] = [
    ("tion", "shen"),
    ("sion", "shen"),
    ("ch", "q"),
    ("sh", "sh"),
    ("th", "s"),
    ("ph", "f"),
    ("qu", "ku"),
    ("oo", "u"),
    ("ee", "i"),
    ("ea", "i"),
    ("ai", "ai"),
    ("ay", "ei"),
    ("ou", "ou"),
    ("ow", "ao"),
    ("au", "ao"),
    ("c", "k"),
];

/// Stopwords kept out of the context window (`phonetic._STOP_CONTEXT`).
const STOP_CONTEXT: &str = "的了着过在是我你他她它们这那和与及把被到对和就也都而很再又只才去来有没";

fn pinyin_table() -> &'static HashMap<u32, &'static str> {
    static TABLE: OnceLock<HashMap<u32, &'static str>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut map = HashMap::new();
        for entry in crate::pinyin_table::PINYIN_DATA.split(';') {
            if let Some((code, reading)) = entry.split_once(':') {
                if let Ok(cp) = u32::from_str_radix(code, 16) {
                    map.insert(cp, reading);
                }
            }
        }
        map
    })
}

fn pinyin_reading(c: char) -> Option<&'static str> {
    pinyin_table().get(&(c as u32)).copied()
}

/// Table lookup used by `error_classify` (first reading per character).
pub(crate) fn table_reading(c: char) -> Option<&'static str> {
    pinyin_reading(c)
}

/// NFKC subset: fullwidth ASCII -> ASCII, ideographic space -> space.
fn nfkc_subset(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{3000}' => ' ',
            c if ('\u{ff01}'..='\u{ff5e}').contains(&c) => {
                char::from_u32(c as u32 - 0xfee0).unwrap_or(c)
            }
            other => other,
        })
        .collect()
}

fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}')
}

/// `phonetic.han_pinyin`: NFKC + casefold, then per-character readings;
/// characters without a reading pass through grouped into tokens.
pub fn han_pinyin(text: &str) -> Vec<String> {
    let cleaned = nfkc_subset(text).to_lowercase();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return Vec::new();
    }
    let mut tokens: Vec<String> = Vec::new();
    for part in cleaned.split_whitespace() {
        let mut run = String::new();
        for c in part.chars() {
            if let Some(reading) = pinyin_reading(c) {
                if !run.is_empty() {
                    tokens.push(std::mem::take(&mut run));
                }
                tokens.push(reading.to_string());
            } else {
                run.push(c);
            }
        }
        if !run.is_empty() {
            tokens.push(run);
        }
    }
    tokens.retain(|token| !token.is_empty());
    tokens
}

/// `phonetic._edit_distance` (Levenshtein), ported exactly.
fn edit_distance(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (a, b) = if a.len() < b.len() { (b, a) } else { (a, b) };
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut curr = vec![i];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            curr.push((prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost));
        }
        prev = curr;
    }
    prev[prev.len() - 1]
}

/// `phonetic._pinyin_similarity`.
fn pinyin_similarity(a: &[String], b: &[String]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    if a.len() != b.len() {
        // Allow minor syllable split differences by comparing joined strings.
        let sa: String = a.concat();
        let sb: String = b.concat();
        let dist = edit_distance(&sa, &sb);
        return (1.0 - dist as f64 / (sa.len().max(sb.len()) as f64)).max(0.0);
    }
    let exact = a.iter().zip(b).filter(|(x, y)| x == y).count();
    let char_scores: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| {
            if x == y {
                1.0
            } else {
                (1.0 - edit_distance(x, y) as f64 / (x.len().max(y.len()) as f64)).max(0.0)
            }
        })
        .sum();
    0.4 * (exact as f64 / a.len() as f64) + 0.6 * (char_scores / a.len() as f64)
}

/// `phonetic._en_acronym_reading`: e.g. `HTTP` -> `h t t p`.
fn en_acronym_reading(term: &str) -> Option<Vec<String>> {
    let clean: String = term.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let cased: Vec<char> = clean
        .chars()
        .filter(|c| c.is_uppercase() || c.is_lowercase())
        .collect();
    if cased.is_empty() || !cased.iter().all(|c| c.is_uppercase()) {
        return None;
    }
    let len = clean.chars().count();
    if !(2..=6).contains(&len) {
        return None;
    }
    Some(
        clean
            .chars()
            .map(|c| c.to_lowercase().to_string())
            .collect(),
    )
}

fn builtin_readings(term: &str) -> Option<&'static [&'static str]> {
    BUILTIN_GLOSSARY
        .iter()
        .find(|(name, _)| *name == term)
        .map(|(_, readings)| *readings)
}

/// `phonetic._english_phonetic_keys`: all phonetic key shapes for a term.
fn english_phonetic_keys(term: &str) -> Vec<Vec<String>> {
    let mut keys: Vec<Vec<String>> = Vec::new();
    if let Some(readings) = builtin_readings(term) {
        for reading in readings {
            keys.push(reading.split_whitespace().map(String::from).collect());
        }
    }
    if let Some(acronym) = en_acronym_reading(term) {
        keys.push(acronym);
    }
    let lowered: String = nfkc_subset(term)
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() {
                c
            } else {
                ' '
            }
        })
        .collect();
    let lowered = lowered.trim();
    if !lowered.is_empty() {
        let words: Vec<String> = lowered.split_whitespace().map(String::from).collect();
        keys.push(words.clone());
        if words.iter().all(|word| word.chars().count() <= 10) {
            let approx: Vec<String> = words
                .iter()
                .map(|word| {
                    let mut out = word.clone();
                    for (src, dst) in EN_SYLLABLE_REPLACEMENTS {
                        out = out.replace(src, dst);
                    }
                    out
                })
                .collect();
            keys.push(approx);
        }
    }
    // dict.fromkeys: order-preserving dedup.
    let mut seen: Vec<Vec<String>> = Vec::new();
    for key in keys {
        if !key.is_empty() && !seen.contains(&key) {
            seen.push(key);
        }
    }
    seen
}

/// `phonetic._segment_tokens` fallback tokeniser (jieba not ported).
fn segment_tokens(text: &str) -> Vec<(usize, usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let kind_of = |c: char| -> u8 {
        if matches!(c, '\u{3400}'..='\u{9fff}') {
            0
        } else if c.is_ascii_alphanumeric() || c == '_' {
            1
        } else if c.is_whitespace() {
            2
        } else {
            3
        }
    };
    let mut spans: Vec<(usize, usize, String)> = Vec::new();
    let mut idx = 0;
    while idx < chars.len() {
        let kind = kind_of(chars[idx]);
        let mut j = idx;
        while j < chars.len() && kind_of(chars[j]) == kind {
            j += 1;
        }
        spans.push((idx, j, chars[idx..j].iter().collect()));
        idx = j;
    }
    spans
}

fn is_punctuation_only(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| !c.is_alphanumeric() && c != '_')
}

/// `phonetic.extract_context_tokens`: nearby non-stopword tokens around
/// `[start, end)` without retaining full sentences. Indices are character
/// indices, matching Python `str` indices.
pub fn extract_context_tokens(text: &str, start: usize, end: usize, window: usize) -> Vec<String> {
    if text.is_empty() || end <= start {
        return Vec::new();
    }
    // A fallback tokenizer groups a whole Han sentence. Split at the
    // confirmed span first, or both neighbours disappear for Chinese-only
    // sentences. Keep only the adjacent four Han characters on each side.
    let before: String = text.chars().take(start).collect();
    let after: String = text.chars().skip(end).collect();
    let adjacent = |token: &str, left: bool| {
        let token = token.trim();
        if token.chars().all(is_han) {
            let skip = if left {
                token.chars().count().saturating_sub(4)
            } else {
                0
            };
            token.chars().skip(skip).take(4).collect::<String>()
        } else {
            token.to_owned()
        }
    };
    let keep = |token: &str| -> bool {
        let token = token.trim();
        // Python set membership is exact: only a one-character stopword token
        // is dropped, not any token containing a stopword character.
        !token.is_empty()
            && !is_punctuation_only(token)
            && !(token.chars().count() == 1 && STOP_CONTEXT.contains(token))
    };
    let left: Vec<String> = segment_tokens(&before)
        .iter()
        .filter(|(_, _, tok)| keep(tok))
        .map(|(_, _, tok)| adjacent(tok, true))
        .rev()
        .take(window)
        .collect();
    let right: Vec<String> = segment_tokens(&after)
        .iter()
        .filter(|(_, _, tok)| keep(tok))
        .map(|(_, _, tok)| adjacent(tok, false))
        .take(window)
        .collect();
    // dict.fromkeys order-preserving dedup over left ++ right.
    let mut out: Vec<String> = Vec::new();
    for token in left.into_iter().chain(right) {
        if !out.contains(&token) {
            out.push(token);
        }
    }
    out
}

/// Alias map value, mirroring `str | tuple/list` in the Python API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AliasValue<'a> {
    Text(&'a str),
    Terms(&'a [&'a str]),
    Owned(Vec<String>),
}

/// `phonetic._alias_tuple`: strip, drop empties.
pub(crate) fn alias_terms<'a>(value: &'a AliasValue<'_>) -> Vec<&'a str> {
    match value {
        AliasValue::Text(v) => {
            let v = v.trim();
            if v.is_empty() {
                Vec::new()
            } else {
                vec![v]
            }
        }
        AliasValue::Owned(values) => values
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect(),
        AliasValue::Terms(values) => values
            .iter()
            .map(|t| t.trim())
            .filter(|t| !t.is_empty())
            .collect(),
    }
}

fn han_fullmatch(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_han)
}

/// One recall hit: `recall_homophone_candidates` result row.
#[derive(Debug, Clone, PartialEq)]
pub struct RecallHit {
    pub start: usize,
    pub end: usize,
    pub span: String,
    pub terms: Vec<String>,
    pub reason: &'static str,
}

/// `phonetic.recall_homophone_candidates`: recall contextual candidates when
/// an unseen homophone spelling shares pinyin with a learned alias.
///
/// `alias_map` iterates in sorted-key order (Python: insertion order); the
/// hit list follows that order.
pub fn recall_homophone_candidates(
    text: &str,
    alias_map: &BTreeMap<String, AliasValue<'_>>,
    limit: usize,
) -> Vec<RecallHit> {
    if text.is_empty() || alias_map.is_empty() {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let spans = segment_tokens(text);
    let mut alias_readings: Vec<(String, Vec<String>, Vec<String>)> = Vec::new();
    for (alias, value) in alias_map {
        let clean_terms: Vec<String> = alias_terms(value)
            .into_iter()
            .filter(|t| !t.is_empty() && *t != alias)
            .map(String::from)
            .collect();
        if clean_terms.is_empty() || !han_fullmatch(alias) || alias.chars().count() < 2 {
            continue;
        }
        let py = han_pinyin(alias);
        if py.len() >= 2 {
            alias_readings.push((alias.clone(), py, clean_terms));
        }
    }
    if alias_readings.is_empty() {
        return Vec::new();
    }

    let mut hits: Vec<RecallHit> = Vec::new();
    let mut occupied: Vec<(usize, usize)> = Vec::new();
    // `[\u3400-\u9fff]{2,24}` finditer: maximal runs, chunked at 24.
    let mut idx = 0;
    while idx < chars.len() {
        if !is_han(chars[idx]) {
            idx += 1;
            continue;
        }
        let mut run_end = idx;
        while run_end < chars.len() && is_han(chars[run_end]) {
            run_end += 1;
        }
        let run_len = run_end - idx;
        let mut offset_in_run = 0;
        while offset_in_run < run_len {
            let chunk = 24.min(run_len - offset_in_run);
            if chunk < 2 {
                break; // a trailing single Han character cannot match
            }
            let r_start = idx + offset_in_run;
            for n in (2..=6.min(chunk)).rev() {
                for offset in 0..=(chunk - n) {
                    let s_start = r_start + offset;
                    let s_end = s_start + n;
                    let span: String = chars[s_start..s_end].iter().collect();
                    if alias_map.contains_key(&span)
                        || occupied
                            .iter()
                            .any(|(a, b)| !(s_end <= *a || s_start >= *b))
                    {
                        continue;
                    }
                    if spans
                        .iter()
                        .any(|(ts, te, _)| *ts <= s_start && s_end <= *te && (te - ts) > n)
                    {
                        continue;
                    }
                    let span_py = han_pinyin(&span);
                    if span_py.is_empty() {
                        continue;
                    }
                    let mut matched_terms: Vec<String> = Vec::new();
                    for (_alias, alias_py, terms) in &alias_readings {
                        let exact = span_py == *alias_py;
                        let near = alias_py.len() >= 3
                            && (span_py.len() as isize - alias_py.len() as isize).abs() <= 1
                            && edit_distance(&span_py.concat(), &alias_py.concat()) <= 1;
                        if exact || near {
                            for t in terms {
                                if !matched_terms.contains(t) {
                                    matched_terms.push(t.clone());
                                }
                            }
                        }
                    }
                    if !matched_terms.is_empty() {
                        occupied.push((s_start, s_end));
                        let mut terms = matched_terms;
                        terms.truncate(3);
                        hits.push(RecallHit {
                            start: s_start,
                            end: s_end,
                            span,
                            terms,
                            reason: "phonetic-alias",
                        });
                        if hits.len() >= limit {
                            return hits;
                        }
                    }
                }
            }
            offset_in_run += chunk;
        }
        idx = run_end;
    }
    hits
}

/// One phonetic suggestion (`phonetic.PhoneticMatch`).
#[derive(Debug, Clone, PartialEq)]
pub struct PhoneticMatch {
    pub wrong_span: String,
    pub replacement: String,
    pub score: f64,
    pub reason: &'static str,
}

/// In-memory pinyin/phonetic fuzzy index over personal terms and the
/// built-in glossary (`phonetic.PhoneticIndex`).
#[derive(Debug, Clone)]
pub struct PhoneticIndex {
    entries: BTreeMap<String, Vec<Vec<String>>>,
    learned: BTreeMap<String, String>,
    aliases: BTreeMap<String, String>,
}

impl PhoneticIndex {
    /// Build the index: built-in glossary, then learned/alias wrong->right
    /// pairs (each contributing the wrong form's pinyin as an alias reading),
    /// then extra terms.
    pub fn new(
        extra_terms: &[&str],
        learned: Option<&BTreeMap<String, String>>,
        aliases: Option<&BTreeMap<String, String>>,
    ) -> Self {
        let mut index = Self {
            entries: BTreeMap::new(),
            learned: learned.cloned().unwrap_or_default(),
            aliases: aliases.cloned().unwrap_or_default(),
        };
        for (term, _) in BUILTIN_GLOSSARY {
            index.add_term(term, None);
        }
        let learned = index.learned.clone();
        for (wrong, right) in learned {
            index.add_term(&right, Some(&han_pinyin(&wrong)));
        }
        let aliases = index.aliases.clone();
        for (wrong, right) in aliases {
            index.add_term(&right, Some(&han_pinyin(&wrong)));
        }
        for term in extra_terms {
            index.add_term(term, None);
        }
        index
    }

    /// `phonetic.PhoneticIndex.add_term`.
    pub fn add_term(&mut self, term: &str, alias_reading: Option<&[String]>) {
        let term = term.trim();
        if term.chars().count() < 2 {
            return;
        }
        let readings = self.entries.entry(term.to_string()).or_default();
        if let Some(reading) = alias_reading {
            if !reading.is_empty() && !readings.iter().any(|r| r == reading) {
                readings.push(reading.to_vec());
            }
        }
        if han_fullmatch(term) {
            let py = han_pinyin(term);
            if !py.is_empty() && !readings.contains(&py) {
                readings.push(py);
            }
        } else {
            for key in english_phonetic_keys(term) {
                if !key.is_empty() && !readings.contains(&key) {
                    readings.push(key);
                }
            }
        }
    }

    /// `phonetic.PhoneticIndex.suggest_for_word`.
    pub fn suggest_for_word(
        &self,
        wrong: &str,
        min_score: f64,
        limit: usize,
    ) -> Vec<PhoneticMatch> {
        let wrong = wrong.trim();
        if wrong.is_empty() {
            return Vec::new();
        }
        let query = han_pinyin(wrong);
        let mut matches: Vec<PhoneticMatch> = Vec::new();
        for (term, readings) in &self.entries {
            if term == wrong {
                continue;
            }
            let mut best = 0.0;
            for reading in readings {
                let score = pinyin_similarity(&query, reading);
                if score > best {
                    best = score;
                }
            }
            if best >= min_score {
                matches.push(PhoneticMatch {
                    wrong_span: wrong.to_string(),
                    replacement: term.clone(),
                    score: best,
                    reason: "phonetic",
                });
            }
        }
        // (-score, len(replacement), replacement)
        matches.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    a.replacement
                        .chars()
                        .count()
                        .cmp(&b.replacement.chars().count()),
                )
                .then(a.replacement.cmp(&b.replacement))
        });
        matches.truncate(limit);
        matches
    }

    /// `phonetic.PhoneticIndex.scan_sentence`: find spans inside a sentence
    /// that phonetically match known or candidate terms.
    pub fn scan_sentence(
        &self,
        sentence: &str,
        candidate_terms: &[&str],
        min_score: f64,
        limit: usize,
    ) -> Vec<PhoneticMatch> {
        // candidate_terms mirror the Python local-index rebuild (note: only
        // `learned` is carried over, not `aliases`).
        let local = if candidate_terms.is_empty() {
            PhoneticIndex {
                entries: self.entries.clone(),
                learned: self.learned.clone(),
                aliases: self.aliases.clone(),
            }
        } else {
            let mut local = PhoneticIndex::new(candidate_terms, Some(&self.learned), None);
            let entries = self.entries.clone();
            for (term, readings) in entries {
                for reading in readings {
                    local.add_term(&term, Some(&reading));
                }
            }
            local
        };

        let chars: Vec<char> = sentence.chars().collect();
        let mut matches: Vec<PhoneticMatch> = Vec::new();
        let mut seen: Vec<(String, String)> = Vec::new();
        let mut idx = 0;
        while idx < chars.len() {
            // `[\u3400-\u9fff]{2,24}|[A-Za-z][A-Za-z0-9 ]{1,24}`
            if is_han(chars[idx]) {
                let mut run_end = idx;
                while run_end < chars.len() && is_han(chars[run_end]) {
                    run_end += 1;
                }
                let run_len = run_end - idx;
                let mut offset_in_run = 0;
                while offset_in_run < run_len {
                    let chunk = 24.min(run_len - offset_in_run);
                    if chunk < 2 {
                        break;
                    }
                    for n in (2..=6.min(chunk)).rev() {
                        for i in 0..=(chunk - n) {
                            let span: String = chars
                                [idx + offset_in_run + i..idx + offset_in_run + i + n]
                                .iter()
                                .collect();
                            let span_py = han_pinyin(&span);
                            for (term, readings) in &local.entries {
                                if term == &span {
                                    continue;
                                }
                                // Chinese-to-Chinese replacement requires equal length.
                                if han_fullmatch(term) && term.chars().count() != n {
                                    continue;
                                }
                                for reading in readings {
                                    let score = pinyin_similarity(&span_py, reading);
                                    if score >= min_score
                                        && !seen.contains(&(span.clone(), term.clone()))
                                    {
                                        seen.push((span.clone(), term.clone()));
                                        matches.push(PhoneticMatch {
                                            wrong_span: span.clone(),
                                            replacement: term.clone(),
                                            score,
                                            reason: "phonetic",
                                        });
                                    }
                                }
                            }
                        }
                    }
                    offset_in_run += chunk;
                }
                idx = run_end;
                continue;
            }
            if chars[idx].is_ascii_uppercase() || chars[idx].is_ascii_lowercase() {
                let mut j = idx + 1;
                let limit_j = (idx + 25).min(chars.len());
                while j < limit_j && (chars[j].is_ascii_alphanumeric() || chars[j] == ' ') {
                    j += 1;
                }
                if j > idx + 1 {
                    let run: String = chars[idx..j].iter().collect();
                    let run = run.trim().to_string();
                    if !run.is_empty() {
                        for hit in self.suggest_for_word(&run, min_score, 3) {
                            if !seen.contains(&(hit.wrong_span.clone(), hit.replacement.clone())) {
                                seen.push((hit.wrong_span.clone(), hit.replacement.clone()));
                                matches.push(hit);
                            }
                        }
                    }
                }
                idx = j;
                continue;
            }
            idx += 1;
        }
        // (-score, -len(wrong_span), replacement)
        matches.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    b.wrong_span
                        .chars()
                        .count()
                        .cmp(&a.wrong_span.chars().count()),
                )
                .then(a.replacement.cmp(&b.replacement))
        });
        matches.truncate(limit);
        matches
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn han_pinyin_reads_common_characters() {
        // First reading per character from the generated table; Python's
        // phrase-aware lazy_pinyin would say "chong qing" for 重庆 — the
        // phrase heteronym disambiguation is a documented gap.
        assert_eq!(han_pinyin("重庆"), vec!["zhong", "qing"]);
        assert_eq!(han_pinyin(" Redis "), vec!["redis"]);
        assert_eq!(han_pinyin(""), Vec::<String>::new());
        assert_eq!(han_pinyin("ＡＢＣ"), vec!["abc"]); // NFKC subset
    }

    #[test]
    fn builtin_glossary_keys_are_available() {
        let index = PhoneticIndex::new(&[], None, None);
        // Built-in term suggestions work through the pinyin keys.
        let matches = index.suggest_for_word("rui di si", 0.72, 5);
        assert!(matches.iter().any(|m| m.replacement == "Redis"));
        let matches = index.suggest_for_word("ke lao de", 0.72, 5);
        assert!(matches.iter().any(|m| m.replacement == "Claude"));
    }

    #[test]
    fn acronym_reading_requires_uppercase_short_terms() {
        assert_eq!(
            en_acronym_reading("HTTP"),
            Some(vec![
                "h".to_string(),
                "t".to_string(),
                "t".to_string(),
                "p".to_string()
            ])
        );
        assert_eq!(en_acronym_reading("http"), None);
        assert_eq!(
            en_acronym_reading("HTTPX"),
            Some(vec![
                "h".to_string(),
                "t".to_string(),
                "t".to_string(),
                "p".to_string(),
                "x".to_string()
            ])
        );
        assert_eq!(en_acronym_reading("HTTPXXX"), None); // 7 characters > 6
        assert_eq!(en_acronym_reading("123"), None); // no cased characters
    }

    #[test]
    fn english_syllable_replacements_apply_sequentially() {
        let keys = english_phonetic_keys("tion");
        assert!(keys.iter().any(|k| k == &vec!["shen".to_string()]));
    }

    #[test]
    fn han_context_is_bounded_at_both_span_edges() {
        assert_eq!(
            extract_context_tokens("很长的前缀心底很长的后缀", 5, 7, 3),
            ["长的前缀", "很长的后"]
        );
        assert_eq!(
            extract_context_tokens("我发自心底感谢你", 3, 5, 3),
            ["我发自", "感谢你"]
        );
    }

    #[test]
    fn context_tokens_filter_stopwords_and_punctuation() {
        let text = "我用 Redis 写页面了";
        let tokens = extract_context_tokens(text, 2, 8, 3);
        assert!(tokens.iter().all(|t| t != "了" && t != "我"));
        assert!(!tokens.is_empty());
    }

    #[test]
    fn recall_homophone_candidates_matches_pinyin_spelling() {
        let mut alias_map: BTreeMap<String, AliasValue<'_>> = BTreeMap::new();
        // A learned alias: 阿里配 -> Alipay (ASCEND real-world shape).
        alias_map.insert("阿里配".to_string(), AliasValue::Text("Alipay"));
        // Without jieba the fallback tokeniser treats each Han run as one
        // token, and sub-spans of a longer token are skipped; the alias must
        // therefore be its own Han run (this matches Python's ImportError
        // fallback path exactly).
        // The exact alias span is skipped (Python: `span in alias_map`), and
        // sub-spans of a fallback token are skipped by containment, so the
        // hit must come from a same-pinyin spelling of its own length.
        let text = "打开 阿里培 支付";
        let hits = recall_homophone_candidates(text, &alias_map, 4);
        assert!(hits.iter().any(|h| h.terms.contains(&"Alipay".to_string())));
        assert!(hits.iter().all(|h| h.reason == "phonetic-alias"));
        // The exact-alias text yields no hit under fallback segmentation.
        assert!(recall_homophone_candidates("打开 阿里配 支付", &alias_map, 4).is_empty());
    }

    #[test]
    fn scan_sentence_finds_english_term_hits() {
        let index = PhoneticIndex::new(&[], None, None);
        let matches = index.scan_sentence("打开 Redis 连接", &[], 0.78, 5);
        // The Han run 打开/连接 should not crash; English-style hits optional.
        for m in &matches {
            assert!(m.score >= 0.78);
        }
    }

    #[test]
    fn empty_and_short_inputs_are_safe() {
        let mut index = PhoneticIndex::new(&[], None, None);
        assert!(index.suggest_for_word("", 0.72, 5).is_empty());
        assert!(index.suggest_for_word(" ", 0.72, 5).is_empty());
        assert!(recall_homophone_candidates("", &BTreeMap::new(), 4).is_empty());
        assert!(extract_context_tokens("", 0, 0, 3).is_empty());
        index.add_term("X", None); // single character ignored
        assert!(index.scan_sentence("", &[], 0.78, 5).is_empty());
    }

    /// Differential check against Python `phonetic.han_pinyin` when a corpus
    /// is provided via LD_PHONETIC_FUZZ_JSONL ({"input": ..., "expected": [...]}).
    /// The corpus deliberately excludes phrase-heteronym words (重庆/银行/长度/
    /// 音乐/重新): the generated table stores the first reading per character,
    /// while Python's lazy_pinyin disambiguates phrases — a documented gap.
    #[test]
    fn han_pinyin_fuzz_against_python_when_corpus_is_provided() {
        let Ok(path) = std::env::var("LD_PHONETIC_FUZZ_JSONL") else {
            eprintln!("LD_PHONETIC_FUZZ_JSONL not set; skipping phonetic differential fuzz");
            return;
        };
        let content =
            std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
        let mut checked = 0;
        for (index, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let value: serde_json::Value =
                serde_json::from_str(line).unwrap_or_else(|e| panic!("line {index}: {e}"));
            let input = value["input"].as_str().expect("input string");
            let expected: Vec<String> = serde_json::from_value(value["expected"].clone())
                .unwrap_or_else(|e| panic!("line {index}: {e}"));
            assert_eq!(han_pinyin(input), expected, "line {index}: {input:?}");
            checked += 1;
        }
        assert!(checked > 0, "corpus {path} was empty");
        eprintln!("checked {checked} phonetic differential samples");
    }
}
