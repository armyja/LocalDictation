//! Offline runtime assembly layer for W2's Windows main loop: the reusable,
//! Python-compatible session-setup and postprocess API.
//!
//! This ports the runtime parts of `personalization.Personalization` that the
//! Windows main loop actually uses (verified against `local_dictation/windows.py`):
//!
//! * `engine.open(hotwords)` — the per-session hotword list comes from
//!   `Personalization.session_terms_for_app(context, process_name)`
//!   (`windows.py` line ~959), which combines configured `hotwords`,
//!   context-derived dynamic terms, learned hotwords ordered by recency in
//!   the surrounding text, a code-process branch, and the letter glossary.
//! * `finalize_text(personalization, raw, final=..., ...)` — the final text
//!   goes through `Personalization.format` (space-padded aliases → compiled
//!   corrections → letters join → spaced-uppercase join → numbers → CJK
//!   punctuation) plus the contextual disambiguation stage already ported in
//!   [`crate::finalize`].
//!
//! Design notes:
//! * No HTTP/LLM here: the disambiguator config is caller-supplied (W2 passes
//!   `None` for the offline build).
//! * No blind injection of the whole lexicon: only the Python-verified filters
//!   (`_allowed_hotword`, alpha requirement, length bounds, the 24-term cap)
//!   shape the session hotwords.
//! * No invented fuzzy correction: corrections are applied exactly as
//!   Python's compiled alternation does (longest-first, ASCII edge
//!   lookarounds, space-padded alias whitespace tolerance).
//! * Runtime aliases are owned and dropped with each session profile.
//!
//! Known divergences (P2 backlog): `casefold` ≈ `to_lowercase`; Python `\w`
//! ≈ `is_alphanumeric() || '_'`; Python dict insertion order ≈ Vec order
//! (kept explicit here).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::formatting::{self, LetterMode};
use crate::lexicon_store::{LexiconDb, StoreError};
use crate::phonetic::{AliasValue, PhoneticIndex};
use crate::smart_correct::TermEvidence;

/// `personalization._CODE_PROCESSES` (verbatim).
pub const CODE_PROCESSES: &[&str] = &[
    "code.exe",
    "cursor.exe",
    "windsurf.exe",
    "idea64.exe",
    "pycharm64.exe",
    "goland64.exe",
    "webstorm64.exe",
    "clion64.exe",
    "rider64.exe",
    "devenv.exe",
    "windowsterminal.exe",
    "wt.exe",
    "powershell.exe",
    "pwsh.exe",
    "cmd.exe",
    "mintty.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
];

/// Surnames of `personalization._name`: the group is ONE surname character
/// followed by 1–2 CJK characters (`[surname]{1}{_cjk}{1,2}`), then the
/// title lookahead. Verified against CPython: 「找王先生」 does NOT match
/// (找 is not a surname), 「覃海洋教授」 matches as 覃+海洋.
fn is_surname(ch: char) -> bool {
    "王李张刘陈杨黄赵周吴徐孙马胡朱郭何高林郑梁谢唐许韩曹邓彭萧曾覃秦".contains(ch)
}

pub(crate) fn is_cjk_3400_9fff(ch: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&ch)
}

fn is_ascii_word(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// Python `_allowed_hotword = re.compile(r"[\w .'-]{2,64}\Z")` fullmatch,
/// WITHOUT the strip that `_terms` applies (the character class includes
/// spaces, so trailing spaces inside the class are allowed — matching
/// `_load_lexicon`'s unstripped `fullmatch(term)` usage).
pub(crate) fn allowed_hotword_exact(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() < 2 || chars.len() > 64 {
        return false;
    }
    chars
        .iter()
        .all(|ch| ch.is_alphanumeric() || *ch == '_' || matches!(ch, ' ' | '.' | '\'' | '-'))
}

pub(crate) fn has_alpha(text: &str) -> bool {
    text.chars().any(|ch| ch.is_alphabetic())
}

/// `personalization._name.findall(nearby)`: one surname character followed
/// by 1–2 CJK characters (greedy two first), then a title lookahead
/// (先生/女士/老师/医生/教授/说[：:]). The lookahead does not consume;
/// matches do not overlap.
fn name_find_all(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let titles: &[&[char]] = &[
        &['先', '生'],
        &['女', '士'],
        &['老', '师'],
        &['医', '生'],
        &['教', '授'],
        &['说', '：'],
        &['说', ':'],
    ];
    let title_at = |pos: usize| -> bool {
        titles.iter().any(|title| {
            pos + title.len() <= chars.len()
                && title
                    .iter()
                    .enumerate()
                    .all(|(offset, ch)| chars[pos + offset] == *ch)
        })
    };
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        if !is_surname(chars[i]) {
            i += 1;
            continue;
        }
        // greedy {1,2}: two CJK chars after the surname first, then one.
        let mut matched = None;
        if i + 2 < chars.len()
            && is_cjk_3400_9fff(chars[i + 1])
            && is_cjk_3400_9fff(chars[i + 2])
            && title_at(i + 3)
        {
            matched = Some(3usize);
        } else if i + 1 < chars.len() && is_cjk_3400_9fff(chars[i + 1]) && title_at(i + 2) {
            matched = Some(2usize);
        }
        match matched {
            Some(len) => {
                out.push(chars[i..i + len].iter().collect::<String>());
                i += len;
            }
            None => i += 1,
        }
    }
    out
}

/// One compiled correction alternative: the literal word plus its ASCII edge
/// boundary requirements (`(?<![A-Za-z0-9_])` / `(?![A-Za-z0-9_])`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Alternative {
    word: String,
    replacement: String,
    bound_start: bool,
    bound_end: bool,
}

/// One space-padded alias: the stored padded word plus its literal core.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SpacePadded {
    alias: String,
    core: String,
}

/// Port of `Personalization._set_corrections` + `_compile_corrections`.
#[derive(Debug, Clone, Default)]
pub struct CompiledCorrections {
    /// The effective corrections map in Python dict order (manual first,
    /// learned overrides in place; abbreviation pairs removed).
    corrections: Vec<(String, String)>,
    alternatives: Vec<Alternative>,
    space_padded: Vec<SpacePadded>,
    /// `term.casefold() -> term` (first occurrence wins).
    abbreviations: BTreeMap<String, String>,
}

impl CompiledCorrections {
    /// Build from manual and learned correction pairs (Python
    /// `_set_corrections` semantics: manual entries whose wrong-span is not
    /// learned, then learned entries with `len(word) > 1` overriding values
    /// in place; abbreviation pairs are extracted out of the corrections map).
    pub fn new(manual: &[(String, String)], learned: &[(String, String)]) -> Self {
        // dict.fromkeys-style ordered merge with in-place override.
        let mut corrections: Vec<(String, String)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for (word, term) in manual {
            if learned.iter().any(|(w, _)| w == word) {
                continue; // `word not in learned`
            }
            match index.get(word) {
                Some(&pos) => corrections[pos].1 = term.clone(),
                None => {
                    index.insert(word.clone(), corrections.len());
                    corrections.push((word.clone(), term.clone()));
                }
            }
        }
        for (word, term) in learned {
            if word.chars().count() <= 1 {
                continue; // `len(word) > 1`
            }
            match index.get(word) {
                Some(&pos) => corrections[pos].1 = term.clone(),
                None => {
                    index.insert(word.clone(), corrections.len());
                    corrections.push((word.clone(), term.clone()));
                }
            }
        }
        // abbreviation extraction (iterate a copy, like `tuple(items())`).
        let mut abbreviations: BTreeMap<String, String> = BTreeMap::new();
        let mut kept = Vec::new();
        for (word, term) in &corrections {
            if formatting::abbreviation_pair(word, term) {
                abbreviations
                    .entry(term.to_lowercase())
                    .or_insert_with(|| term.clone());
            } else {
                kept.push((word.clone(), term.clone()));
            }
        }
        corrections = kept;

        // `_compile_corrections`: stable sort by char length descending; the
        // first alternative matching at a position wins (Python `re`
        // alternation order).
        let mut ordered: Vec<(String, String)> = corrections.clone();
        ordered.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
        let mut alternatives = Vec::new();
        let mut space_padded = Vec::new();
        let map: HashMap<&str, &str> = corrections
            .iter()
            .map(|(w, t)| (w.as_str(), t.as_str()))
            .collect();
        for word in ordered.iter().map(|(w, _)| w.clone()) {
            let replacement = map[word.as_str()].to_string();
            let chars: Vec<char> = word.chars().collect();
            let bound_start = chars
                .first()
                .map(|c| c.is_ascii_alphanumeric())
                .unwrap_or(false);
            let bound_end = chars
                .last()
                .map(|c| c.is_ascii_alphanumeric())
                .unwrap_or(false);
            alternatives.push(Alternative {
                word: word.clone(),
                replacement: replacement.clone(),
                bound_start,
                bound_end,
            });
            // space-padded alias detection (verbatim conditions).
            let core: String = word.trim().to_string();
            let word_ne_core = word != core;
            let core_ok = !core.is_empty() && !core.chars().any(|c| c.is_whitespace());
            let target_all_punct = !replacement.is_empty()
                && replacement
                    .chars()
                    .all(|c| !c.is_alphanumeric() && !c.is_whitespace());
            if word_ne_core && core_ok && target_all_punct {
                space_padded.push(SpacePadded {
                    alias: word.clone(),
                    core,
                });
            }
        }
        Self {
            corrections,
            alternatives,
            space_padded,
            abbreviations,
        }
    }

    /// The effective corrections in Python dict order.
    pub fn corrections(&self) -> &[(String, String)] {
        &self.corrections
    }

    /// `term.casefold() -> term` abbreviation registry (letters `registered`).
    pub fn abbreviations(&self) -> &BTreeMap<String, String> {
        &self.abbreviations
    }

    /// The correction VALUES in dict order (`_nearby_terms` source).
    pub fn values(&self) -> impl Iterator<Item = &str> {
        self.corrections.iter().map(|(_, t)| t.as_str())
    }

    /// Apply the space-padded aliases then the compiled alternation, exactly
    /// like `Personalization.format`'s first two stages. `on_match` mirrors
    /// Python's `on_match(wrong, result)` callback.
    pub fn apply(&self, text: &str, mut on_match: Option<&mut dyn FnMut(&str, &str)>) -> String {
        let mut text = text.to_string();
        // Stage 1: space-padded aliases (each pattern's sub, in list order).
        for padded in &self.space_padded {
            text = sub_space_padded(&text, &padded.alias, &padded.core);
        }
        // Stage 2: the compiled alternation, longest-first at each position.
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut i = 0usize;
        'outer: while i < chars.len() {
            for alternative in &self.alternatives {
                let word_chars: Vec<char> = alternative.word.chars().collect();
                if i + word_chars.len() > chars.len() {
                    continue;
                }
                if chars[i..i + word_chars.len()] != word_chars[..] {
                    continue;
                }
                // lookbehind: position before the match must not be an ASCII
                // word char (a match at position 0 passes, like `(?<!...)`).
                if alternative.bound_start && i > 0 && is_ascii_word(chars[i - 1]) {
                    continue;
                }
                // lookahead: position after the match must not be an ASCII
                // word char (end of text passes).
                let after = i + word_chars.len();
                if alternative.bound_end && after < chars.len() && is_ascii_word(chars[after]) {
                    continue;
                }
                out.push_str(&alternative.replacement);
                if let Some(callback) = on_match.as_deref_mut() {
                    callback(&alternative.word, &alternative.replacement);
                }
                i = after;
                continue 'outer;
            }
            out.push(chars[i]);
            i += 1;
        }
        text = out;
        text
    }
}

/// Replace every non-overlapping match of `[whitespace]*core[whitespace]*`
/// guarded by ASCII-alphanumeric lookarounds with `alias` (the Python
/// `(?<=[A-Za-z0-9])[^\S\r\n]*core[^\S\r\n]*(?=[A-Za-z0-9])` sub).
fn sub_space_padded(text: &str, alias: &str, core: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let core_chars: Vec<char> = core.chars().collect();
    let is_flex_space = |c: char| c.is_whitespace() && c != '\r' && c != '\n';
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < chars.len() {
        // Candidate match start at i. The regex is
        // `(?<=[A-Za-z0-9])[\S\r\n]*core[\S\r\n]*(?=[A-Za-z0-9])`:
        // the lookbehind applies AT the match start (before the star), the
        // greedy stars can only end where core / the guard char begins, so
        // scanning candidate starts left-to-right with maximal runs is
        // equivalent to the Python sub.
        let lookbehind_ok = i > 0 && chars[i - 1].is_ascii_alphanumeric();
        if lookbehind_ok {
            let mut j = i;
            while j < chars.len() && is_flex_space(chars[j]) {
                j += 1;
            }
            if j + core_chars.len() <= chars.len()
                && chars[j..j + core_chars.len()] == core_chars[..]
            {
                let mut end = j + core_chars.len();
                while end < chars.len() && is_flex_space(chars[end]) {
                    end += 1;
                }
                // lookahead after the trailing run: ASCII alphanumeric.
                if end < chars.len() && chars[end].is_ascii_alphanumeric() {
                    out.push_str(alias);
                    i = end;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// CJK punctuation spacing: `({_cjk}) +([，。！？；：、])` and the mirror,
/// plus the final-text period append. ASCII spaces only (literal ` ` in the
/// Python regex).
fn normalize_cjk_punctuation(text: &str, is_final: bool) -> String {
    const PUNCT: &[char] = &['，', '。', '！', '？', '；', '：', '、'];
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        // CJK + spaces + punct -> CJK + punct
        if is_cjk_3400_9fff(chars[i]) {
            let mut j = i + 1;
            while j < chars.len() && chars[j] == ' ' {
                j += 1;
            }
            if j > i + 1 && j < chars.len() && PUNCT.contains(&chars[j]) {
                out.push(chars[i]);
                out.push(chars[j]);
                i = j + 1;
                continue;
            }
        }
        // punct + spaces + CJK -> punct + CJK
        if PUNCT.contains(&chars[i]) {
            let mut j = i + 1;
            while j < chars.len() && chars[j] == ' ' {
                j += 1;
            }
            if j > i + 1 && j < chars.len() && is_cjk_3400_9fff(chars[j]) {
                out.push(chars[i]);
                out.push(chars[j]);
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    let mut text: String = out.into_iter().collect();
    if is_final {
        if text.chars().last().map(is_cjk_3400_9fff).unwrap_or(false) {
            text.push('。');
        }
    }
    text
}

/// Runtime settings the assembly layer needs (caller reads `settings.toml`;
/// defaults mirror `Personalization.__init__`).
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeSettings {
    pub join_letters: LetterMode,
    pub letter_words: Vec<String>,
    pub join_spaced_uppercase: bool,
    pub literal_replacements: BTreeMap<String, String>,
    /// "off" | "arabic" | "math".
    pub number_style: String,
    pub final_punctuation: bool,
    pub remove_fillers: bool,
    pub context_hotwords: bool,
    pub pause_precompute: bool,
    pub speech_repair: bool,
    pub context_terms: Vec<String>,
    pub hotwords: Vec<String>,
    pub letter_hotwords: bool,
    pub learning_enabled: bool,
    pub hotword_score: f64,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            join_letters: LetterMode::Known,
            letter_words: Vec::new(),
            join_spaced_uppercase: false,
            literal_replacements: BTreeMap::new(),
            number_style: "math".to_string(),
            final_punctuation: true,
            remove_fillers: false,
            context_hotwords: false,
            pause_precompute: false,
            speech_repair: false,
            context_terms: Vec::new(),
            hotwords: Vec::new(),
            letter_hotwords: true,
            learning_enabled: true,
            hotword_score: 1.5,
        }
    }
}

impl RuntimeSettings {
    /// Parse the `join_letters` string ("off"/"known"/"always").
    pub fn parse_join_letters(value: &str) -> Result<LetterMode, StoreError> {
        match value {
            "off" => Ok(LetterMode::Off),
            "known" => Ok(LetterMode::Known),
            "always" => Ok(LetterMode::Always),
            _ => Err(StoreError(
                "'join_letters' 只能是 off、known 或 always".to_string(),
            )),
        }
    }
}

/// The assembled runtime profile: session hotwords + final-text
/// postprocess, wired to the offline lexicon SQLite.
pub struct RuntimeProfile {
    pub(crate) settings: RuntimeSettings,
    compiled: CompiledCorrections,
    learned_hotwords: Vec<String>,
    pinned: Vec<String>,
    quiet_terms: BTreeSet<String>,
    personal_terms: Vec<String>,
    uses_hotwords: bool,
    // finalize::Profile payloads (own the terms for this profile).
    alias_map: BTreeMap<String, AliasValue<'static>>,
    evidence_map: BTreeMap<String, TermEvidence>,
    suppressed_map: BTreeMap<String, i64>,
    // offline candidate layer (suggestions_with_scores) inputs.
    pub(crate) db: LexiconDb,
    learned_map: BTreeMap<String, String>,
    alias_candidates: BTreeMap<String, String>,
    term_frequency: BTreeMap<String, i64>,
    term_last_used: BTreeMap<String, i64>,
    /// `personalization.pronunciations` = `lexicon.pronunciation_index(pron_map)`.
    pronunciations: BTreeMap<Vec<String>, Vec<String>>,
}

impl RuntimeProfile {
    /// Assemble from settings, the lexicon database and any manual
    /// (pre-migration) corrections. Mirrors `Personalization.__init__` +
    /// `_load_lexicon` for the runtime-relevant fields.
    pub fn build(
        settings: RuntimeSettings,
        db: &LexiconDb,
        manual_corrections: &[(String, String)],
    ) -> Result<Self, StoreError> {
        let (learned, entries) = if settings.learning_enabled {
            (db.load_corrections()?, db.list_entries()?)
        } else {
            db.manual_lexicon()?
        };

        // `_load_lexicon` hotword formation.
        let mut hotword_sources: Vec<String> = Vec::new();
        let mut pron_map: Vec<(String, String)> = learned.clone();
        for (word, term) in &learned {
            if word.chars().count() > 1 && allowed_hotword_exact(term) && has_alpha(term) {
                hotword_sources.push(term.clone());
            }
        }
        let mut personal_terms: BTreeSet<String> = BTreeSet::new();
        for (word, term) in &learned {
            let _ = word;
            personal_terms.insert(term.clone());
        }
        for entry in &entries {
            if entry.disabled != 0 {
                continue;
            }
            let term = entry.term.trim().to_string();
            if term.chars().count() >= 2 && allowed_hotword_exact(&term) && has_alpha(&term) {
                hotword_sources.push(term.clone());
            }
            personal_terms.insert(term.clone());
            for alias in &entry.aliases {
                let alias_str = alias.trim();
                if !alias_str.is_empty() && !pron_map.iter().any(|(w, _)| w == alias_str) {
                    pron_map.push((alias_str.to_string(), term.clone()));
                }
            }
        }
        let mut learned_hotwords: Vec<String> = Vec::new();
        let mut seen = BTreeSet::new();
        for term in hotword_sources {
            if seen.insert(term.clone()) {
                learned_hotwords.push(term);
            }
        }
        personal_terms = personal_terms
            .into_iter()
            .collect::<BTreeSet<String>>()
            .union(
                &learned_hotwords
                    .iter()
                    .cloned()
                    .collect::<BTreeSet<String>>(),
            )
            .cloned()
            .collect();

        let compiled = CompiledCorrections::new(manual_corrections, &learned);

        // finalize::Profile payloads.
        // contextual_aliases: alias -> up to 3 terms (Python `_load_lexicon`).
        let mut contextual: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let correction_keys: BTreeSet<String> = compiled
            .corrections()
            .iter()
            .map(|(w, _)| w.clone())
            .collect();
        for entry in &entries {
            // Inferred brand readings may rank suggestions, never rewrite text.
            if entry.disabled != 0 || entry.domain == "pronunciation-only" {
                continue;
            }
            let term = entry.term.trim().to_string();
            if term.is_empty() {
                continue;
            }
            for alias in &entry.aliases {
                let alias_str = alias.trim();
                if alias_str.is_empty() || alias_str == term || correction_keys.contains(alias_str)
                {
                    continue;
                }
                let bucket = contextual.entry(alias_str.to_string()).or_default();
                if !bucket.contains(&term) && bucket.len() < 3 {
                    bucket.push(term.clone());
                }
            }
        }
        let mut alias_map: BTreeMap<String, AliasValue<'static>> = BTreeMap::new();
        for (alias, terms) in &contextual {
            alias_map.insert(alias.clone(), AliasValue::Owned(terms.clone()));
        }

        // context evidence + suppression.
        let mut evidence_map: BTreeMap<String, TermEvidence> = BTreeMap::new();
        if settings.learning_enabled {
            for (term, buckets) in db.context_scores(None)? {
                evidence_map.insert(
                    term,
                    TermEvidence {
                        neg: buckets.neg.keys().cloned().collect(),
                        pos: buckets.pos.keys().cloned().collect(),
                    },
                );
            }
        }
        let suppressed_map = if settings.learning_enabled {
            db.load_suppressed_counts()?
        } else {
            BTreeMap::new()
        };

        let uses_hotwords = settings.context_hotwords
            || !settings.hotwords.is_empty()
            || settings.letter_hotwords
            || !learned_hotwords.is_empty();

        // Offline candidate layer inputs (`_load_lexicon` tails).
        let learned_map: BTreeMap<String, String> = learned.iter().cloned().collect();
        let alias_candidates: BTreeMap<String, String> = pron_map.iter().cloned().collect();
        let pronunciations = crate::error_classify::pronunciation_index(&alias_candidates);
        let mut term_frequency: BTreeMap<String, i64> = BTreeMap::new();
        let mut term_last_used: BTreeMap<String, i64> = BTreeMap::new();
        for entry in &entries {
            if entry.disabled != 0 {
                continue;
            }
            term_frequency.insert(entry.term.clone(), entry.frequency);
            term_last_used.insert(entry.term.clone(), entry.last_used_at);
        }

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as i64;
        let quiet_terms = entries
            .iter()
            .filter(|e| {
                e.source == "windows-edit-watch"
                    && (suppressed_map.get(&e.term).copied().unwrap_or(0) >= 3
                        || (e.last_used_at > 0
                            && now.saturating_sub(e.last_used_at)
                                >= 30 * 86400_i64 * 1_000_000_000))
            })
            .map(|e| e.term.clone())
            .collect();
        let mut pinned: Vec<_> = entries
            .iter()
            .filter(|e| e.disabled == 0 && e.domain == "shortcut" && e.source == "manual")
            .collect();
        pinned.sort_by_key(|e| std::cmp::Reverse(e.last_used_at));
        let pinned = pinned.into_iter().take(8).map(|e| e.term.clone()).collect();
        Ok(Self {
            settings,
            compiled,
            pinned,
            quiet_terms,
            learned_hotwords,
            personal_terms: personal_terms.into_iter().collect(),
            uses_hotwords,
            alias_map,
            evidence_map,
            suppressed_map,
            db: db.clone(),
            learned_map,
            alias_candidates,
            term_frequency,
            term_last_used,
            pronunciations,
        })
    }

    /// The backing lexicon database (writes go through it; rebuild the
    /// profile afterwards when the lexicon changes).
    pub fn db(&self) -> &LexiconDb {
        &self.db
    }

    /// `personalization.pronunciations` (reading -> terms), used by
    /// `edit_learning.infer_commit_correction`.
    pub fn pronunciations(&self) -> &BTreeMap<Vec<String>, Vec<String>> {
        &self.pronunciations
    }

    /// `personalization.learned` as ordered pairs (for revert detection).
    pub fn learned_pairs(&self) -> Vec<(String, String)> {
        self.learned_map
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// `personalization.alias_candidates` as ordered pairs.
    pub fn alias_pairs(&self) -> Vec<(String, String)> {
        self.alias_candidates
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// `personalization.uses_hotwords`.
    pub fn uses_hotwords(&self) -> bool {
        self.uses_hotwords
    }

    /// `active_engine_key = personalization.hotword_score if uses_hotwords`.
    pub fn engine_key(&self) -> Option<f64> {
        if self.uses_hotwords {
            Some(self.settings.hotword_score)
        } else {
            None
        }
    }

    /// The learned hotwords in formation order (`learned_hotwords`).
    /// `personalization.personal_terms` as stored.
    pub fn personal_terms(&self) -> &[String] {
        &self.personal_terms
    }

    pub fn learned_hotwords(&self) -> &[String] {
        &self.learned_hotwords
    }

    /// The compiled corrections (for tests/diagnostics).
    pub fn compiled(&self) -> &CompiledCorrections {
        &self.compiled
    }

    /// `_nearby_terms(context)`: configured/context terms and correction
    /// values found in the surrounding text, plus name titles, sorted by
    /// recency (last occurrence) then alphabetically.
    fn nearby_terms(&self, context: &str) -> Vec<String> {
        let chars: Vec<char> = context.chars().collect();
        let nearby: Vec<char> = if chars.len() > 1024 {
            chars[chars.len() - 1024..].to_vec()
        } else {
            chars.clone()
        };
        let nearby_text: String = nearby.iter().collect();
        let folded: String = nearby_text.to_lowercase();
        let folded_chars: Vec<char> = folded.chars().collect();
        let mut candidates: Vec<String> = Vec::new();
        let mut sources: Vec<String> = self.settings.context_terms.clone();
        sources.extend(self.settings.hotwords.iter().cloned());
        sources.extend(self.compiled.values().map(|t| t.to_string()));
        for term in sources {
            let folded_term: String = term.to_lowercase();
            if contains_chars(&folded_chars, &folded_term.chars().collect::<Vec<char>>()) {
                candidates.push(term);
            }
        }
        candidates.extend(name_find_all(&nearby_text));
        // dedup keeping first occurrence, then sort by (-rfind, word).
        let mut seen = BTreeSet::new();
        let mut deduped: Vec<String> = Vec::new();
        for term in candidates {
            if seen.insert(term.clone()) {
                deduped.push(term);
            }
        }
        deduped.sort_by(|a, b| {
            // Python key: (-folded.rfind(word.casefold()), word).
            let rank = |term: &str| {
                let i = last_index(&folded_chars, &term.to_lowercase());
                if i == usize::MAX {
                    1i64
                } else {
                    -(i as i64)
                }
            };
            rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
        });
        deduped
    }

    // Spend a source's budget only on valid *additional* terms. In
    // particular, a nearby configured term shouldn't displace a personal one.
    fn push_terms(
        terms: &mut Vec<String>,
        seen: &mut BTreeSet<String>,
        candidates: impl IntoIterator<Item = String>,
        limit: usize,
    ) {
        let remaining = 24usize.saturating_sub(terms.len()).min(limit);
        terms.extend(
            candidates
                .into_iter()
                .filter(|term| {
                    allowed_hotword_exact(term) && term.chars().any(char::is_alphanumeric)
                })
                .filter(|term| seen.insert(term.clone()))
                .take(remaining),
        );
    }

    pub fn terms_for(&self, context: &str) -> Vec<String> {
        self.ranked_terms(context, false)
    }

    fn ranked_terms(&self, context: &str, code: bool) -> Vec<String> {
        self.rank_into(context, code, Vec::new(), BTreeSet::new())
    }

    fn rank_into(
        &self,
        context: &str,
        code: bool,
        mut terms: Vec<String>,
        mut seen: BTreeSet<String>,
    ) -> Vec<String> {
        Self::push_terms(
            &mut terms,
            &mut seen,
            self.settings.hotwords.iter().cloned(),
            24,
        );
        if self.settings.context_hotwords {
            Self::push_terms(&mut terms, &mut seen, self.nearby_terms(context), 8);
        }
        if code {
            let technical = self
                .personal_terms
                .iter()
                .chain(self.learned_hotwords.iter())
                .filter(|term| term.chars().any(|c| c.is_ascii_alphabetic()))
                .cloned();
            Self::push_terms(&mut terms, &mut seen, technical, 24);
        }
        if terms.len() == 24 {
            return terms;
        }
        let chars: Vec<char> = context.chars().collect();
        let nearby: String = if chars.len() > 1024 {
            chars[chars.len() - 1024..].iter().collect()
        } else {
            chars.iter().collect()
        };
        let folded: String = nearby.to_lowercase();
        let folded_chars: Vec<char> = folded.chars().collect();
        let mut learned: Vec<String> = self.learned_hotwords.clone();
        learned.sort_by(|a, b| {
            let ia = last_index(&folded_chars, &a.to_lowercase());
            let ib = last_index(&folded_chars, &b.to_lowercase());
            // Python key: -nearby.rfind(...) — found earlier -> larger key;
            // not found (-1) -> key 1.
            let ka = if ia == usize::MAX { 1i64 } else { -(ia as i64) };
            let kb = if ib == usize::MAX { 1i64 } else { -(ib as i64) };
            ka.cmp(&kb)
        });
        Self::push_terms(&mut terms, &mut seen, learned, 8);
        terms
    }

    /// `session_terms_for_app(context, process_name)`: the exact list W2
    /// passes to `engine.open(hotwords)`.
    /// gate18+: the runtime learning gate callers check before learning writes.
    pub fn pause_precompute_enabled(&self) -> bool {
        self.settings.pause_precompute
    }

    pub fn speech_repair_enabled(&self) -> bool {
        self.settings.speech_repair
    }

    pub fn dynamic_words_enabled(&self) -> bool {
        self.settings.context_hotwords
    }

    pub fn learning_enabled(&self) -> bool {
        self.settings.learning_enabled
    }

    pub fn session_terms_for_app(&self, context: &str, process_name: &str) -> Vec<String> {
        let process = process_name.trim().to_lowercase();
        let terms = self.ranked_terms(context, CODE_PROCESSES.contains(&process.as_str()));
        self.with_letters(terms)
    }

    /// Each stream gets a fresh list. Keep the acoustic budget independent
    /// from the size of the personal dictionary and the built-in letter list.
    pub fn desktop_terms(
        &self,
        context: &str,
        recent: &str,
        process_name: &str,
        temporary: &[String],
    ) -> Vec<String> {
        let process = process_name.trim().to_lowercase();
        let dynamic = self.settings.context_hotwords && !process.is_empty();
        let mut terms = Vec::new();
        let mut seen = BTreeSet::new();
        Self::push_terms(&mut terms, &mut seen, temporary.iter().cloned(), 8);
        Self::push_terms(&mut terms, &mut seen, self.pinned.iter().cloned(), 8);
        // Explicit selections win. Stale automatic boosts step aside before
        // counting the remaining quota. Three rejections veto even recent hints.
        let nearby = if dynamic {
            context.to_lowercase()
        } else {
            String::new()
        };
        for term in &self.quiet_terms {
            if !self.settings.hotwords.contains(term)
                && (self.suppressed_map.get(term).copied().unwrap_or(0) >= 3
                    || !nearby.contains(&term.to_lowercase()))
            {
                seen.insert(term.clone());
            }
        }
        if dynamic {
            // A recognition error in a previous sentence must not invent a new term.
            // Only the verified caret context may introduce an unseen technical name.
            let technical = context
                .split(|c: char| c.is_whitespace() || !c.is_ascii() || ",;()[]".contains(c))
                .rev()
                .filter(|s| {
                    crate::lexicon_store::is_short_word(s)
                        && s.len() <= 20
                        && s.bytes().any(|b| b.is_ascii_uppercase())
                })
                .map(str::to_owned);
            Self::push_terms(&mut terms, &mut seen, technical, 4);
            if self.settings.learning_enabled && !recent.is_empty() {
                let hint = recent.to_lowercase();
                let matches = self
                    .learned_hotwords
                    .iter()
                    .filter(|s| hint.contains(&s.to_lowercase()))
                    .cloned();
                Self::push_terms(&mut terms, &mut seen, matches, 4);
            }
        }
        self.with_letters(self.rank_into(
            if dynamic { context } else { "" },
            CODE_PROCESSES.contains(&process.as_str()),
            terms,
            seen,
        ))
    }

    fn with_letters(&self, mut terms: Vec<String>) -> Vec<String> {
        if self.settings.letter_hotwords {
            let extra: Vec<&str> = self
                .settings
                .letter_words
                .iter()
                .map(|w| w.as_str())
                .collect();
            let glossary = formatting::hotwords(&extra);
            let mut seen: BTreeSet<String> = terms.iter().cloned().collect();
            for word in glossary {
                if seen.insert(word.to_string()) {
                    terms.push(word.to_string());
                }
            }
        }
        terms
    }

    /// `Personalization.format`: the deterministic postprocess chain.
    /// `on_match` mirrors Python's callback (wrong, result) fired for
    /// correction replacements and letter joins.
    pub fn format(
        &self,
        text: &str,
        is_final: bool,
        mut on_match: Option<&mut dyn FnMut(&str, &str)>,
    ) -> String {
        let mut text = match on_match.as_mut() {
            Some(f) => self.compiled.apply(text, Some(&mut **f)),
            None => self.compiled.apply(text, None),
        };
        let extra: Vec<&str> = self
            .settings
            .letter_words
            .iter()
            .map(|w| w.as_str())
            .collect();
        let abbreviations: HashMap<&str, &str> = self
            .compiled
            .abbreviations()
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        text = match on_match.as_mut() {
            Some(f) => formatting::join(
                &text,
                self.settings.join_letters,
                &extra,
                Some(&abbreviations),
                is_final,
                Some(&mut **f),
            ),
            None => formatting::join(
                &text,
                self.settings.join_letters,
                &extra,
                Some(&abbreviations),
                is_final,
                None,
            ),
        };
        if self.settings.join_spaced_uppercase {
            text = formatting::join_spaced_uppercase(&text);
        }
        if self.settings.number_style != "off" {
            text = formatting::to_arabic(&text, self.settings.number_style == "math");
        }
        if !self.settings.literal_replacements.is_empty() {
            text = crate::literal_rules::apply(
                &text,
                &self.settings.literal_replacements,
                &mut on_match,
            );
        }
        text = crate::literal_rules::spoken_separators(&text);
        // Only remove isolated, punctuation-delimited utterance fillers.
        // "那个文件" and "就是说服他" remain ordinary speech.
        if is_final && self.settings.remove_fillers {
            text = remove_isolated_fillers(&text);
        }
        if self.settings.final_punctuation {
            text = normalize_cjk_punctuation(&text, is_final);
        }
        text
    }
}

fn remove_isolated_fillers(text: &str) -> String {
    let mut result = String::new();
    for part in text.split_inclusive(['，', ',']) {
        if part.ends_with(['，', ','])
            && matches!(
                part.trim_end_matches(['，', ',']).trim(),
                "呃" | "嗯" | "那个" | "就是说"
            )
        {
            continue;
        }
        result.push_str(part);
    }
    if result.trim().is_empty() {
        text.into()
    } else {
        result
    }
}

impl crate::finalize::Profile for RuntimeProfile {
    fn format(&self, raw_text: &str, is_final: bool) -> String {
        self.format(raw_text, is_final, None)
    }

    fn contextual_aliases(&self) -> &BTreeMap<String, AliasValue<'static>> {
        &self.alias_map
    }

    fn context_evidence(&self) -> &BTreeMap<String, TermEvidence> {
        &self.evidence_map
    }

    fn suppressed_terms(&self) -> &BTreeMap<String, i64> {
        &self.suppressed_map
    }
}

fn contains_chars(haystack: &[char], needle: &[char]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Python `str.rfind` on characters: last index or `usize::MAX`.
fn last_index(haystack: &[char], needle: &str) -> usize {
    let needle: Vec<char> = needle.chars().collect();
    if needle.is_empty() {
        return haystack.len();
    }
    let mut found = usize::MAX;
    if haystack.len() >= needle.len() {
        for start in (0..=haystack.len() - needle.len()).rev() {
            if haystack[start..start + needle.len()] == needle[..] {
                found = start;
                break;
            }
        }
    }
    found
}

/// `windows.py` `rolling_context = deque(maxlen=5)` with the final-text push
/// rule (`if formatted and formatted.strip(): append`).
#[derive(Debug, Default, Clone)]
pub struct RollingContext {
    application: Option<String>,
    items: Vec<String>,
    timestamps: Vec<std::time::Instant>,
}

impl RollingContext {
    pub fn new() -> Self {
        Self::default()
    }

    /// Scope candidate evidence to one known application. Callers pass
    /// None for private, unknown or learning-disabled sessions.
    pub fn select_application(&mut self, application: Option<&str>) {
        let next = application
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if !self
            .application
            .as_ref()
            .zip(next.as_ref())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            self.clear();
        }
        self.application = next;
    }

    pub fn application(&self) -> Option<&str> {
        self.application.as_deref()
    }

    /// Small, in-memory, ranking-only hint. Never include it in UI payloads,
    /// database events, hotword observations or diagnostic output.
    pub fn candidate_hint(&self) -> String {
        let Some(app) = self.application() else {
            return String::new();
        };
        let mut parts = Vec::new();
        let scene = scene_hint_for(true, Some(app));
        if !scene.is_empty() {
            parts.push(scene);
        }
        for phrase in self.as_slice().iter().rev().take(2) {
            let start = phrase.char_indices().rev().nth(59).map_or(0, |(i, _)| i);
            parts.push(phrase[start..].to_owned());
        }
        parts.join(" ")
    }

    /// Push like the Python deque: oldest drops when over capacity; blank
    /// and whitespace-only texts are not pushed (the `windows.py` guard).
    pub fn push_final(&mut self, formatted: &str) {
        if formatted.is_empty() || formatted.trim().is_empty() {
            return;
        }
        self.items.push(formatted.to_string());
        self.timestamps.push(std::time::Instant::now());
        if self.items.len() > 5 {
            self.items.remove(0);
            self.timestamps.remove(0);
        }
    }

    pub fn as_slice(&self) -> &[String] {
        let now = std::time::Instant::now();
        let first = self.timestamps.partition_point(|t| {
            now.saturating_duration_since(*t) >= std::time::Duration::from_secs(300)
        });
        &self.items[first..]
    }

    pub fn clear(&mut self) {
        self.application = None;
        self.timestamps.clear();
        self.items.clear();
    }
}

/// `windows.py` `scene_hint`: `"代码/终端"` for final text when the
/// foreground process name contains "code" (case-insensitive), else "".
pub fn scene_hint_for(is_final: bool, foreground_process_name: Option<&str>) -> String {
    if !is_final {
        return String::new();
    }
    let name = foreground_process_name.unwrap_or("").to_lowercase();
    if name.contains("code") {
        "代码/终端".to_string()
    } else {
        String::new()
    }
}

/// One ranked offline correction candidate (`Personalization.
/// suggestions_with_scores` element). Generation only — the caller decides
/// whether to apply `term`; nothing here rewrites text.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub term: String,
    /// Rounded to 4 decimals like Python `round(total, 4)`.
    pub score: f64,
    pub tier: SuggestionTier,
    /// Human-readable contributions, e.g. `phonetic:0.86`, `nearby:+0.18`.
    pub reasons: Vec<String>,
}

/// The three tiers of `Personalization.suggestions_with_scores`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionTier {
    /// total >= 0.98 and no negative context hits and fewer than 3 ignores.
    AutoReplace,
    /// total >= 0.70 and fewer than 4 ignores.
    Suggest,
    /// Everything else.
    Keep,
}

impl SuggestionTier {
    /// The Python tier string.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AutoReplace => "auto_replace",
            Self::Suggest => "suggest",
            Self::Keep => "keep",
        }
    }
}

/// First occurrence index (in chars) of `needle` in `hay`, like
/// `str.find` (-1 -> None).
pub(crate) fn find_first_occurrence(hay: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let hay_chars: Vec<char> = hay.chars().collect();
    let needle_chars: Vec<char> = needle.chars().collect();
    if needle_chars.len() > hay_chars.len() {
        return None;
    }
    for start in 0..=(hay_chars.len() - needle_chars.len()) {
        if hay_chars[start..start + needle_chars.len()] == needle_chars[..] {
            return Some(start);
        }
    }
    None
}

/// Slice `hay[start..end]` by char indices (clamped like Python slicing).
fn char_slice(hay: &str, start: usize, end: usize) -> String {
    let hay_chars: Vec<char> = hay.chars().collect();
    let start = start.min(hay_chars.len());
    let end = end.min(hay_chars.len());
    if start >= end {
        return String::new();
    }
    hay_chars[start..end].iter().collect()
}

/// Count tokens whose casefolded form occurs inside `folded`.
fn hit_count(tokens: &[String], folded: &str) -> usize {
    tokens
        .iter()
        .filter(|tok| {
            !tok.is_empty()
                && contains_chars(
                    &folded.chars().collect::<Vec<_>>(),
                    &tok.to_lowercase().chars().collect::<Vec<_>>(),
                )
        })
        .count()
}

impl RuntimeProfile {
    /// Port of `Personalization.suggestions_with_scores(wrong, context)`:
    /// recall phonetic candidates for `wrong` (built-in glossary + learned
    /// corrections + alias readings + nearby/session terms), score them with
    /// exact-alias / nearby-context / frequency-recency / confirmed-example /
    /// collocation bonuses, negative-context and suppression penalties, then
    /// rank by (-score, term.casefold()) and keep the top 5.
    ///
    /// Pure data in / candidates out: no text rewriting, no HTTP/LLM, no new
    /// fuzzy strategy. `now_ns` is injected (Python calls `time_ns()` inline)
    /// so the >90-day recency decay is testable.
    pub fn suggestions_with_scores(
        &self,
        wrong: &str,
        context: &str,
        now_ns: i64,
    ) -> Vec<Suggestion> {
        let context_folded: Vec<char> = context.to_lowercase().chars().collect();

        // `exact = self.corrections.get(wrong, self.alias_candidates.get(wrong))`
        let exact: Option<String> = self
            .compiled
            .corrections()
            .iter()
            .find(|(w, _)| w == wrong)
            .map(|(_, t)| t.clone())
            .or_else(|| self.alias_candidates.get(wrong).cloned());

        // `nearby = tuple(dict.fromkeys((_nearby_terms(context), hotwords,
        // context_terms, personal_terms)))`
        let mut nearby: Vec<String> = Vec::new();
        let mut seen_nearby = BTreeSet::new();
        for term in self
            .nearby_terms(context)
            .into_iter()
            .chain(self.settings.hotwords.iter().cloned())
            .chain(self.settings.context_terms.iter().cloned())
            .chain(self.personal_terms.iter().cloned())
        {
            if seen_nearby.insert(term.clone()) {
                nearby.push(term);
            }
        }

        let learned_map: BTreeMap<String, String> = if self.settings.learning_enabled {
            self.learned_map.clone()
        } else {
            BTreeMap::new()
        };
        let aliases_map: Option<BTreeMap<String, String>> = if self.settings.learning_enabled {
            Some(self.alias_candidates.clone())
        } else {
            None
        };
        let nearby_refs: Vec<&str> = nearby.iter().map(|t| t.as_str()).collect();
        let index = PhoneticIndex::new(&nearby_refs, Some(&learned_map), aliases_map.as_ref());

        // `history = lexicon.confirmed_examples(path, wrong, limit=200)`
        let history = self
            .db
            .confirmed_examples(wrong, None, 200)
            .unwrap_or_default();

        let mut scored: Vec<Suggestion> = Vec::new();
        // `record_score`: keep the highest total per term; the tier is
        // recomputed on replacement.
        let record = |term: &str,
                      total: f64,
                      reasons: Vec<String>,
                      neg_hits: usize,
                      ignore_cnt: i64,
                      scored: &mut Vec<Suggestion>| {
            let tier = if total >= 0.98 && neg_hits == 0 && ignore_cnt < 3 {
                SuggestionTier::AutoReplace
            } else if total >= 0.70 && ignore_cnt < 4 {
                SuggestionTier::Suggest
            } else {
                SuggestionTier::Keep
            };
            let rounded = (total * 10000.0).round() / 10000.0;
            match scored.iter_mut().find(|s| s.term == term) {
                Some(existing) => {
                    if total > existing.score {
                        existing.score = rounded;
                        existing.tier = tier;
                        existing.reasons = reasons;
                    }
                }
                None => scored.push(Suggestion {
                    term: term.to_string(),
                    score: rounded,
                    tier,
                    reasons,
                }),
            }
        };

        if let Some(ex) = exact.as_deref() {
            if ex != wrong {
                record(ex, 0.12, vec!["exact-alias".to_string()], 0, 0, &mut scored);
            }
        }

        for hit in index.suggest_for_word(wrong, 0.68, 20) {
            let term = hit.replacement.clone();
            if term == wrong {
                continue;
            }
            let mut score = hit.score;
            let mut reasons = vec![format!("phonetic:{:.2}", hit.score)];
            if Some(term.as_str()) == exact.as_deref() {
                score += 0.12;
                reasons.push("exact-alias:+0.12".to_string());
            }
            if !term.is_empty()
                && contains_chars(
                    &context_folded,
                    &term.to_lowercase().chars().collect::<Vec<_>>(),
                )
            {
                score += 0.18;
                reasons.push("nearby:+0.18".to_string());
            }

            // Frequency tie-breaker damped by >90-day inactivity decay.
            let frequency = self.term_frequency.get(&term).copied().unwrap_or(0);
            let last_used = self.term_last_used.get(&term).copied().unwrap_or(0);
            let age_days = if last_used != 0 {
                (((now_ns - last_used) as f64) / 86_400_000_000_000.0).max(0.0)
            } else {
                0.0
            };
            let recency_factor = if age_days > 90.0 { 0.25 } else { 1.0 };
            let freq_bonus =
                0.12f64.min(0.0f64.max((frequency - 1) as f64 * 0.025)) * recency_factor;
            if freq_bonus > 0.0 {
                score += freq_bonus;
                reasons.push(format!("freq:+{:.2}", freq_bonus));
            }

            // Confirmed-example context bonus (best over history).
            let mut context_bonus = 0.0f64;
            for example in &history {
                if example.right != term {
                    continue;
                }
                let revised = example.revised_text.as_str();
                if let Some(position) = find_first_occurrence(revised, &term) {
                    let left = char_slice(revised, position.saturating_sub(3), position);
                    let left = left.trim();
                    let right = char_slice(
                        revised,
                        position + term.chars().count(),
                        position + term.chars().count() + 3,
                    );
                    let right = right.trim();
                    let sides = usize::from(
                        !left.is_empty()
                            && contains_chars(
                                &context_folded,
                                &left.to_lowercase().chars().collect::<Vec<_>>(),
                            ),
                    ) + usize::from(
                        !right.is_empty()
                            && contains_chars(
                                &context_folded,
                                &right.to_lowercase().chars().collect::<Vec<_>>(),
                            ),
                    );
                    context_bonus = context_bonus.max(0.08 * sides as f64);
                }
            }

            // Collocation evidence.
            let ev = self.evidence_map.get(&term);
            let pos_hits = ev
                .map(|e| hit_count(&e.pos, &context_folded.iter().collect::<String>()))
                .unwrap_or(0);
            let neg_hits = ev
                .map(|e| hit_count(&e.neg, &context_folded.iter().collect::<String>()))
                .unwrap_or(0);
            if pos_hits > 0 {
                let col_bonus = 0.24f64.min(0.08 * pos_hits as f64);
                context_bonus = context_bonus.max(col_bonus);
                reasons.push(format!("collocation:+{:.2}", col_bonus));
            } else if context_bonus > 0.0 {
                reasons.push(format!("example:+{:.2}", context_bonus));
            }
            score += context_bonus;

            if neg_hits > 0 {
                let penalty = 0.44f64.min(0.22 * neg_hits as f64);
                score -= penalty;
                reasons.push(format!("rejected-context:-{:.2}", penalty));
            }
            let ignore_cnt = self.suppressed_map.get(&term).copied().unwrap_or(0);
            if ignore_cnt >= 3 {
                score -= 0.20;
                reasons.push(format!("suppressed({}):-0.20", ignore_cnt));
            }
            record(&term, score, reasons, neg_hits, ignore_cnt, &mut scored);
        }

        // Nearby personal terms always get a baseline candidate.
        for term in self.nearby_terms(context) {
            if term != wrong && self.personal_terms.iter().any(|t| t == &term) {
                let ev = self.evidence_map.get(&term);
                let neg_hits = ev
                    .map(|e| hit_count(&e.neg, &context_folded.iter().collect::<String>()))
                    .unwrap_or(0);
                let ignore_cnt = self.suppressed_map.get(&term).copied().unwrap_or(0);
                let base_score =
                    0.85 - (0.22 * neg_hits as f64) - if ignore_cnt >= 3 { 0.20 } else { 0.0 };
                record(
                    &term,
                    base_score,
                    vec!["nearby-personal".to_string()],
                    neg_hits,
                    ignore_cnt,
                    &mut scored,
                );
            }
        }

        scored.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.term.to_lowercase().cmp(&b.term.to_lowercase()))
        });
        // Keep uncertain matches selectable. An unseen reading without a
        // corroborating example must not become a global automatic rewrite.
        let tied = scored.len() > 1 && scored[0].score - scored[1].score < 0.08;
        for (i, item) in scored.iter_mut().enumerate() {
            if item.tier == SuggestionTier::AutoReplace
                && (i != 0
                    || tied
                    || !item.reasons.iter().any(|r| {
                        r.starts_with("collocation:")
                            || r.starts_with("example:")
                            || r.starts_with("exact-alias")
                    }))
            {
                item.tier = SuggestionTier::Suggest;
            }
        }
        scored.truncate(5);
        scored
    }

    /// `Personalization.suggestions`: just the ranked terms.
    pub fn suggestions(&self, wrong: &str, context: &str, now_ns: i64) -> Vec<String> {
        self.suggestions_with_scores(wrong, context, now_ns)
            .into_iter()
            .map(|s| s.term)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_aging_blocks_rejected_names_and_revives_only_in_context() {
        let (_dir, db) = temp_suggest_db("aging");
        let mut cfg = suggest_settings();
        cfg.letter_hotwords = false;
        cfg.context_hotwords = true;
        db.add_hotword(
            "Silero",
            "希罗",
            "",
            "editor",
            "windows-edit-watch",
            "",
            "",
            "",
        )
        .unwrap();
        let load = || RuntimeProfile::build(cfg.clone(), &db, &[]).unwrap();
        assert!(load()
            .desktop_terms("", "", "editor", &[])
            .contains(&"Silero".into()));
        rusqlite::Connection::open(db.path())
            .unwrap()
            .execute("UPDATE personal_entries SET last_used_at=1", [])
            .unwrap();
        let aged = load();
        assert!(!aged
            .desktop_terms("", "", "editor", &[])
            .contains(&"Silero".into()));
        assert!(aged
            .desktop_terms("Silero", "", "editor", &[])
            .contains(&"Silero".into()));
        for _ in 0..3 {
            db.record_candidate_ignore("Silero", "editor", "test", None)
                .unwrap();
        }
        let rejected = load();
        assert!(!rejected
            .desktop_terms("Silero", "Silero", "editor", &[])
            .contains(&"Silero".into()));
        assert!(rejected
            .desktop_terms("", "", "editor", &["Silero".into()])
            .contains(&"Silero".into()));
    }
    #[test]
    fn desktop_terms_limit_context_and_prioritize_explicit_words() {
        let (_dir, db) = temp_suggest_db("desktop-terms");
        db.selected_word("Lovox", "editor", false).unwrap();
        db.add_hotword("Silero", "", "", "", "manual", "", "", "")
            .unwrap();
        let mut cfg = suggest_settings();
        cfg.letter_hotwords = false;
        cfg.learning_enabled = true;
        cfg.hotwords = (0..24).map(|i| format!("pkg{i}")).collect();
        let get = |cfg: RuntimeSettings| {
            RuntimeProfile::build(cfg, &db, &[]).unwrap().desktop_terms(
                "这次用Qwen3-ASR 参考 abc@Site.com C:/Private Github/Repo",
                "Silero Unknown",
                "editor",
                &["Lovox".into(), "NPU".into()],
            )
        };
        cfg.context_hotwords = false;
        let off = get(cfg.clone());
        assert_eq!(&off[..3], ["Lovox", "NPU", "pkg0"]);
        cfg.context_hotwords = true;
        let terms = get(cfg);
        assert_eq!(&terms[..5], ["Lovox", "NPU", "Qwen3-ASR", "Silero", "pkg0"]);
        assert_eq!(terms.len(), 24);
        assert_eq!(terms.iter().collect::<BTreeSet<_>>().len(), 24);
    }

    #[test]
    fn personal_terms_survive_invalid_config_and_duplicate_context() {
        let (_dir, db) = temp_suggest_db("hotword-budget");
        db.remember_reading("梦得", "Monday", "editor", &[])
            .unwrap();
        let mut config = suggest_settings();
        config.letter_hotwords = false;
        config.context_hotwords = true;
        config.hotwords = (0..24).map(|i| format!("bad/{i}")).collect();
        config
            .hotwords
            .extend(["---".into(), "Monday".into(), "Monday".into()]);
        for process in ["code.exe", "editor"] {
            let terms = RuntimeProfile::build(config.clone(), &db, &[])
                .unwrap()
                .session_terms_for_app("Monday", process);
            assert_eq!(terms, ["Monday"]);
        }
        config.hotwords = (0..8).map(|i| format!("pkg{i}")).collect();
        let ctx = format!("Rover {}", config.hotwords.join(" "));
        config.context_terms = vec!["Rover".into()];
        let profile = RuntimeProfile::build(config.clone(), &db, &[]).unwrap();
        for process in ["code.exe", "editor"] {
            let terms = profile.session_terms_for_app(&ctx, process);
            assert_eq!(&terms[..8], &config.hotwords);
            assert_eq!(&terms[8..], ["Rover", "Monday"]);
        }
        config.learning_enabled = false;
        let off = RuntimeProfile::build(config.clone(), &db, &[]).unwrap();
        assert!(!off
            .session_terms_for_app("", "code.exe")
            .iter()
            .any(|s| s == "Monday"));
        config.hotwords = (0..40).map(|i| format!("term{i}")).collect();
        let full = RuntimeProfile::build(config.clone(), &db, &[]).unwrap();
        assert_eq!(
            full.session_terms_for_app(&ctx, "editor"),
            &config.hotwords[..24]
        );
    }

    #[test]
    fn allowed_hotword_matches_python_usage() {
        assert!(allowed_hotword_exact("马龙"));
        assert!(allowed_hotword_exact("Local Dictation"));
        assert!(allowed_hotword_exact("ab"));
        assert!(!allowed_hotword_exact("a"));
        assert!(!allowed_hotword_exact(&"x".repeat(65)));
        assert!(!allowed_hotword_exact("a!"));
    }

    #[test]
    fn name_find_all_is_greedy_two_then_one() {
        // Measured from CPython: the group is surname-led (1 surname char +
        // 1-2 CJK), so 「找王先生」 does not match (找 is not a surname).
        assert_eq!(name_find_all("找王先生确认"), Vec::<String>::new());
        assert_eq!(name_find_all("李女士和老师"), Vec::<String>::new());
        assert_eq!(name_find_all("覃海洋教授说：好"), vec!["覃海洋"]);
        assert_eq!(name_find_all("无标题王二"), Vec::<String>::new());
        assert_eq!(name_find_all("张三先生李四女士"), vec!["张三", "李四"]);
    }

    #[test]
    fn compiled_corrections_merge_order_and_abbreviation() {
        let manual = vec![
            ("秦海洋".to_string(), "覃海洋".to_string()),
            ("H T M L".to_string(), "HTML".to_string()),
        ];
        let learned = vec![("旧错".to_string(), "新正".to_string())];
        let compiled = CompiledCorrections::new(&manual, &learned);
        let corrections = compiled.corrections();
        // manual first (H T M L extracted as abbreviation), learned appended.
        assert_eq!(corrections[0], ("秦海洋".to_string(), "覃海洋".to_string()));
        assert_eq!(corrections[1], ("旧错".to_string(), "新正".to_string()));
        assert_eq!(
            compiled.abbreviations().get("html").map(String::as_str),
            Some("HTML")
        );
    }

    #[test]
    fn compiled_corrections_learned_override_keeps_position() {
        let manual = vec![("错词".to_string(), "甲".to_string())];
        let learned = vec![("错词".to_string(), "乙".to_string())];
        let compiled = CompiledCorrections::new(&manual, &learned);
        // learned wins the value; the manual key was skipped (`word not in learned`)
        // so the entry comes from learned only.
        assert_eq!(compiled.corrections().len(), 1);
        assert_eq!(
            compiled.corrections()[0],
            ("错词".to_string(), "乙".to_string())
        );
    }

    #[test]
    fn apply_corrections_longest_first_with_ascii_boundaries() {
        let manual = vec![
            ("go".to_string(), "Go 语言".to_string()),
            ("golang".to_string(), "Go 语言".to_string()),
        ];
        let compiled = CompiledCorrections::new(&manual, &[]);
        // longest first: "golang" before "go"; boundary blocks "golangs".
        assert_eq!(
            compiled.apply("使用 golang 与 go 与 golangs", None),
            "使用 Go 语言 与 Go 语言 与 golangs"
        );
        // ASCII boundary: "ingo" contains "go" but preceded by a letter.
        assert_eq!(compiled.apply("ingo", None), "ingo");
    }

    #[test]
    fn apply_space_padded_alias_whitespace_variants() {
        // padded alias whose replacement is punctuation-only.
        // Padded alias with a punctuation-only replacement (measured from
        // CPython `Personalization.format`): the space-padded stage
        // normalizes the whitespace variant, then the main pattern applies.
        let manual = vec![(" A杠B ".to_string(), "+".to_string())];
        let compiled = CompiledCorrections::new(&manual, &[]);
        assert_eq!(compiled.apply("x A杠B y", None), "x+y");
        assert_eq!(compiled.apply("xA杠B y", None), "x+y");
        // no ASCII-alphanumeric guard -> unchanged
        assert_eq!(compiled.apply("。A杠B。", None), "。A杠B。");
    }

    #[test]
    fn cjk_punctuation_normalization_and_final_period() {
        // Measured from CPython: only spaces adjacent to punctuation are
        // removed; 「你好 世界」 keeps its inner space.
        assert_eq!(
            normalize_cjk_punctuation("你好 世界， 测试", false),
            "你好 世界，测试"
        );
        assert_eq!(normalize_cjk_punctuation("你好世界", true), "你好世界。");
        assert_eq!(normalize_cjk_punctuation("你好世界。", true), "你好世界。");
        assert_eq!(
            normalize_cjk_punctuation("hello 世界", true),
            "hello 世界。"
        );
    }

    #[test]
    fn context_expires_per_sentence_and_filler_cleanup_is_conservative() {
        let mut ctx = RollingContext::new();
        ctx.push_final("old");
        ctx.timestamps[0] -= std::time::Duration::from_secs(301);
        ctx.push_final("new");
        assert_eq!(ctx.as_slice(), ["new"]);
        ctx.clear();
        assert!(ctx.as_slice().is_empty());
        assert_eq!(
            remove_isolated_fillers("呃，打开，那个，文件"),
            "打开，文件"
        );
        assert_eq!(
            remove_isolated_fillers("那个文件，就是说服他"),
            "那个文件，就是说服他"
        );
        assert_eq!(remove_isolated_fillers("呃，"), "呃，");
    }

    #[test]
    fn candidate_history_is_bounded_and_stays_in_the_allowed_app() {
        let mut ctx = RollingContext::new();
        ctx.select_application(Some("chat.exe"));
        ctx.push_final("discarded");
        ctx.push_final("contact Sindy");
        ctx.push_final(&"会".repeat(100));
        ctx.select_application(Some("CHAT.EXE"));
        let hint = ctx.candidate_hint();
        assert_eq!(hint, format!("{} contact Sindy", "会".repeat(60)));
        let (_dir, db) = temp_suggest_db("rank-hint");
        for (alias, name) in [("心底", "Cindy"), ("新迪", "Sindy")] {
            db.remember_reading(alias, name, "chat.exe", &[]).unwrap();
        }
        let profile = RuntimeProfile::build(suggest_settings(), &db, &[]).unwrap();
        let top = |context: &str| {
            crate::correction_protocol::find_post_final_suggestion(
                "通知欣迪开会",
                context,
                &profile,
                0,
                24,
            )
            .unwrap()
            .candidates[0]
                .clone()
        };
        assert_eq!(top(""), "Cindy");
        assert_eq!(top(&hint), "Sindy");
        ctx.timestamps[1] -= std::time::Duration::from_secs(301);
        ctx.timestamps[0] -= std::time::Duration::from_secs(301);
        assert_eq!(top(&ctx.candidate_hint()), "Cindy");
        ctx.select_application(Some("other"));
        assert!(ctx.as_slice().is_empty());
        ctx.push_final("private");
        ctx.select_application(None);
        assert!(ctx.candidate_hint().is_empty());
        assert!(ctx.as_slice().is_empty());
    }

    #[test]
    fn rolling_context_keeps_last_five() {
        let mut rc = RollingContext::new();
        for i in 0..8 {
            rc.push_final(&format!("text{i}"));
        }
        rc.push_final("   ");
        assert_eq!(
            rc.as_slice(),
            &["text3", "text4", "text5", "text6", "text7"]
        );
    }

    #[test]
    fn scene_hint_matches_python_rule() {
        assert_eq!(scene_hint_for(true, Some("Code.exe")), "代码/终端");
        assert_eq!(scene_hint_for(true, Some("chrome.exe")), "");
        assert_eq!(scene_hint_for(false, Some("Code.exe")), "");
        assert_eq!(scene_hint_for(true, None), "");
    }

    #[test]
    fn last_index_matches_rfind() {
        let haystack: Vec<char> = "abcabc".chars().collect();
        assert_eq!(last_index(&haystack, "abc"), 3);
        assert_eq!(last_index(&haystack, "xyz"), usize::MAX);
    }

    // ---- offline candidate layer (suggestions_with_scores) ----

    fn suggest_settings() -> RuntimeSettings {
        RuntimeSettings {
            learning_enabled: true,
            ..Default::default()
        }
    }

    fn temp_suggest_db(tag: &str) -> (std::path::PathBuf, LexiconDb) {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "ld-suggest-unit-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.lexicon.sqlite3");
        let db = LexiconDb::new(&path);
        (dir, db)
    }

    #[test]
    fn one_reading_recalls_unseen_variant_without_rewriting_daily_chinese() {
        let (_dir, db) = temp_suggest_db("one-shot");
        db.add_hotword("Redis", "瑞迪斯", "", "", "manual", "", "", "")
            .unwrap();
        db.add_hotword("Cindy", "心底", "", "", "manual", "", "", "")
            .unwrap();
        let profile = RuntimeProfile::build(suggest_settings(), &db, &[]).unwrap();
        let text = "今天检查瑞迪思缓存";
        let out = profile.suggestions_with_scores("瑞迪思", text, 0);
        assert_eq!(out[0].term, "Redis");
        assert_eq!(out[0].tier, SuggestionTier::Suggest);
        let suggestion =
            crate::correction_protocol::find_post_final_suggestion(text, "", &profile, 0, 24)
                .unwrap();
        assert_eq!(suggestion.candidates[0], "Redis");
        assert_eq!(suggestion.wrong, "瑞迪思");
        for normal in [
            "我发自心底感谢你的帮忙",
            "我们把会场布置好了",
            "对着麦克风唱了一首歌",
            "不要更新版本 2",
        ] {
            let (actual, applied) =
                crate::finalize_text(&profile, normal, true, None, None, &[], "");
            assert!(applied.is_empty());
            assert_eq!(actual, profile.format(normal, true, None));
        }
    }

    #[test]
    fn undo_in_one_context_preserves_the_reading_for_other_sentences() {
        let (_dir, db) = temp_suggest_db("undo-reading");
        let make = || RuntimeProfile::build(suggest_settings(), &db, &[]).unwrap();
        let phrase = "我发自心底感谢你";
        let wrong = "心底";
        let hit = crate::correction_protocol::PostFinalSuggestion {
            wrong: wrong.into(),
            idx: phrase.find(wrong).unwrap(),
            typed: phrase.into(),
            candidates: vec!["Cindy".into()],
            tail_units: 0,
            tail_suffix: String::new(),
        };
        let nearby = hit.nearby_tokens();
        assert!(nearby.len() >= 2);
        db.remember_reading(wrong, "Cindy", "test", &nearby)
            .unwrap();
        let before = make();
        let (mistake, applied) = crate::finalize_text(&before, phrase, true, None, None, &[], "");
        assert_eq!(applied.len(), 1);
        assert!(mistake.contains("Cindy"));
        let restored = mistake.replace("Cindy", wrong);
        let outcome = before
            .learn_from_post_voice_edit(&crate::edit_learning::LearnRequest {
                raw_text: phrase,
                final_text: &mistake,
                edited_text: &restored,
                utterance_id: "case-undo",
                app_id: "test",
                source: "edit-watch",
            })
            .unwrap();
        assert!(outcome.db_changed);
        assert!(db.load_corrections().unwrap().is_empty());
        let after = make();
        let (kept, applied) = crate::finalize_text(&after, phrase, true, None, None, &[], "");
        assert!(applied.is_empty());
        assert_eq!(kept, restored);
        assert!(
            crate::correction_protocol::find_post_final_suggestion(phrase, "", &after, 0, 24)
                .is_none()
        );
        let hit = crate::correction_protocol::find_post_final_suggestion(
            "通知新迪开会",
            "",
            &after,
            0,
            24,
        )
        .unwrap();
        assert_eq!(hit.candidates[0], "Cindy");
    }

    #[test]
    fn suggestions_without_any_recall_is_empty() {
        let (_dir, db) = temp_suggest_db("empty");
        let profile = RuntimeProfile::build(suggest_settings(), &db, &[]).unwrap();
        assert!(profile
            .suggestions_with_scores("zzz", "毫无关系", 0)
            .is_empty());
        assert!(profile.suggestions("zzz", "", 0).is_empty());
    }

    #[test]
    fn suggestions_exact_alias_stays_keep_tier() {
        let (_dir, db) = temp_suggest_db("exact");
        // A MANUAL correction is not indexed phonetically (only learned
        // corrections / aliases / extra terms are), so the exact-alias
        // baseline stands alone: 0.12 -> keep tier. (A learned correction
        // would also surface as a 1.00 phonetic candidate.)
        let manual = vec![("错词".to_string(), "正词".to_string())];
        let profile = RuntimeProfile::build(suggest_settings(), &db, &manual).unwrap();
        let out = profile.suggestions_with_scores("错词", "", 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].term, "正词");
        assert_eq!(out[0].tier, SuggestionTier::Keep);
        assert_eq!(out[0].reasons, vec!["exact-alias".to_string()]);
        assert!((out[0].score - 0.12).abs() < 1e-9);
    }

    #[test]
    fn suggestions_suppressed_candidate_is_penalised_and_capped() {
        let (_dir, db) = temp_suggest_db("suppress");
        db.confirm("猜海盐", "海盐", "", "manual", "", "", "")
            .unwrap();
        for _ in 0..3 {
            db.record_event("ignore", "", "", "", "海盐", "", "manual", "", 0, 0)
                .unwrap();
        }
        db.rebuild_from_events().unwrap();
        let profile = RuntimeProfile::build(suggest_settings(), &db, &[]).unwrap();
        let out = profile.suggestions_with_scores("猜海盐", "", 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].term, "海盐");
        // 1.00 phonetic + 0.12 exact - 0.20 suppression = 0.92 -> suggest.
        assert!((out[0].score - 0.92).abs() < 1e-9);
        assert_eq!(out[0].tier, SuggestionTier::Suggest);
        assert!(out[0].reasons.contains(&"suppressed(3):-0.20".to_string()));
    }

    #[test]
    fn suggestions_negative_context_blocks_auto_replace() {
        let (_dir, db) = temp_suggest_db("neg");
        db.confirm("警盐", "井盐", "", "manual", "", "", "")
            .unwrap();
        db.record_context_evidence("井盐", &["矿井".to_string()], -1, "", None)
            .unwrap();
        let profile = RuntimeProfile::build(suggest_settings(), &db, &[]).unwrap();
        let out = profile.suggestions_with_scores("警盐", "矿井用警盐", 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].term, "井盐");
        // Raw total 1.00 + 0.12 exact = 1.12 would be auto_replace, but the
        // neg-context hit applies -0.22 and neg_hits != 0 blocks the tier.
        assert!((out[0].score - 0.90).abs() < 1e-9);
        assert_eq!(out[0].tier, SuggestionTier::Suggest);
        assert!(out[0]
            .reasons
            .contains(&"rejected-context:-0.22".to_string()));
    }

    #[test]
    fn suggestions_tie_breaks_by_casefold_and_caps_at_five() {
        let (_dir, db) = temp_suggest_db("tie");
        // Six learned pairs whose right terms all read "shi shi"; the query
        // 「狮事」 matches all six at 1.00, so ranking must fall back to
        // term.casefold() and truncate to five.
        for wrong in ["石师", "石市", "石事", "石式", "石世", "石视"] {
            let right = match wrong {
                "石师" => "十时",
                "石市" => "十市",
                "石事" => "十事",
                "石式" => "十式",
                "石世" => "十世",
                _ => "十视",
            };
            db.confirm(wrong, right, "", "manual", "", "", "").unwrap();
        }
        db.rebuild_from_events().unwrap();
        let profile = RuntimeProfile::build(suggest_settings(), &db, &[]).unwrap();
        let out = profile.suggestions_with_scores("狮事", "", 0);
        assert_eq!(out.len(), 5, "top-5 cap");
        let terms: Vec<&str> = out.iter().map(|s| s.term.as_str()).collect();
        // All scores tie at 1.00 -> casefold (byte) order, last one dropped.
        let mut expected = terms.clone();
        expected.sort();
        assert_eq!(terms, expected);
        assert!(!terms.contains(&"十视"));
    }

    #[test]
    fn suggestions_stale_frequency_bonus_is_damped() {
        let (_dir, db) = temp_suggest_db("recency");
        db.add_hotword("云梯", "云替", "", "", "manual", "", "", "")
            .unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as i64;
        let stale = now - 200 * 86_400 * 1_000_000_000;
        {
            let conn = rusqlite::Connection::open(db.path()).unwrap();
            conn.execute(
                "UPDATE personal_entries SET frequency=5, last_used_at=? WHERE term='云梯'",
                rusqlite::params![stale],
            )
            .unwrap();
        }
        let profile = RuntimeProfile::build(suggest_settings(), &db, &[]).unwrap();
        let out = profile.suggestions_with_scores("云替", "", now);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].term, "云梯");
        // freq bonus = min(0.12, 4*0.025) * 0.25 = 0.025 (stale >90 days).
        assert!(out[0].reasons.contains(&"freq:+0.03".to_string()));
        assert!((out[0].score - 1.145).abs() < 1e-9);
    }
}
