//! Port of `edit_learning.py`: offline feedback for user corrections.
//!
//! Two behaviour families are mirrored here:
//!
//! * **Explicit F9 selection** (`correction_dialog._submit`): 「仅改这次」
//!   returns the replacement for the current utterance and writes nothing;
//!   「改这次并记住」 additionally runs `Personalization.remember`
//!   (validation + `lexicon.confirm`). See `f9_correction` on
//!   [`crate::RuntimeProfile`].
//! * **Observed post-voice edits** (`learn_from_post_voice_edit`): a reverted
//!   auto-rule is undone (`lexicon.forget` + negative context evidence); an
//!   inferred safe correction records positive evidence and learns a hotword;
//!   promotion to a global correction only happens through
//!   `is_safe_auto_promote_pair` + `lexicon.observe_edit_pair` reaching a
//!   count of 2, so one arbitrary edit never creates a global replacement.
//!   See `learn_from_post_voice_edit` on [`crate::RuntimeProfile`].
//!
//! Divergences (recorded, not worked around):
//! * `jieba` segmentation in `_expand_span_in_sentence`/`_can_merge_neighbor`
//!   is not available; the deterministic no-jieba fallback path is ported.
//!   Python with real jieba installed may expand spans differently.
//! * Python `dict` iteration order (active rules in `detect_reverted_rule`)
//!   is replaced by the profile's ordered map.
//! * `unicodedata` category checks reuse the `unicode-general-category` crate.

use std::collections::BTreeMap;

use crate::error_classify::{get_opcodes, pronunciation, DiffTag};
use crate::phonetic::PhoneticIndex;
use crate::runtime_profile::{allowed_hotword_exact, has_alpha, is_cjk_3400_9fff};

/// `edit_learning._HAN` (`[\u3400-\u9fff]+`).
fn han_fullmatch(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_cjk_3400_9fff)
}

/// `edit_learning._MEANING_WORDS` (`[0-9零〇一二三四五六七八九十百千万亿两幺不没未无]`).
const MEANING_WORDS: &[char] = &[
    '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '零', '〇', '一', '二', '三', '四', '五',
    '六', '七', '八', '九', '十', '百', '千', '万', '亿', '两', '幺', '不', '没', '未', '无',
];

fn meaning_search(text: &str) -> bool {
    text.chars().any(|ch| MEANING_WORDS.contains(&ch))
}

/// `edit_learning._PARTICLE_EDGE`.
const PARTICLE_EDGE: &[char] = &[
    '的', '得', '地', '着', '了', '过', '吗', '呢', '吧', '啊', '呀', '哦', '嗯', '嘛',
];

/// `_FUNCTION_CHARS` membership (particle edges + the extra function set).
fn is_function_char(ch: char) -> bool {
    PARTICLE_EDGE.contains(&ch)
        || matches!(
            ch,
            '我' | '你'
                | '他'
                | '它'
                | '她'
                | '这'
                | '那'
                | '在'
                | '再'
                | '也'
                | '都'
                | '是'
                | '有'
                | '和'
                | '与'
                | '及'
                | '或'
                | '把'
                | '被'
                | '将'
                | '从'
                | '向'
                | '为'
                | '就'
                | '才'
                | '又'
                | '却'
                | '之'
                | '其'
                | '此'
                | '每'
                | '各'
                | '该'
                | '谁'
                | '啥'
                | '怎'
                | '哪'
                | '么'
                | '还'
                | '并'
                | '即'
                | '若'
                | '虽'
                | '但'
                | '而'
                | '因'
                | '故'
                | '且'
                | '既'
        )
}

/// `_BOUNDARY_HAN` membership: `_FUNCTION_CHARS` + the extra boundary set.
fn is_boundary_han(ch: char) -> bool {
    is_function_char(ch)
        || matches!(
            ch,
            '说' | '打'
                | '去'
                | '来'
                | '有'
                | '没'
                | '不'
                | '很'
                | '也'
                | '都'
                | '要'
                | '会'
                | '能'
                | '想'
                | '看'
                | '听'
                | '做'
                | '给'
                | '用'
                | '未'
                | '无'
                | '写'
                | '请'
                | '跟'
                | '个'
                | '份'
                | '条'
                | '种'
                | '件'
                | '次'
                | '位'
                | '真'
        )
}

/// `_TITLE_SUFFIXES` (jieba path only; kept for parity documentation).
#[allow(dead_code)]
const TITLE_SUFFIXES: &[&str] = &["老师", "先生", "女士", "教授", "医生"];

/// `edit_learning._LATIN_TERM` (`[A-Za-z][A-Za-z0-9.+-]{1,23}`).
fn latin_term_fullmatch(text: &str) -> bool {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    let rest: Vec<char> = chars.collect();
    if rest.is_empty() || rest.len() > 23 {
        return false;
    }
    rest.iter()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
}

/// `edit_learning._TRANSCRIPT_ALIASES`.
const TRANSCRIPT_ALIASES: &[(&str, &str)] = &[("瑞迪斯", "redis"), ("瑞迪思", "redis")];

/// `edit_learning._PUNCT_SPACE` character class: whitespace plus the listed
/// ASCII/CJK punctuation, quotes and brackets.
fn punct_space_sub(text: &str) -> String {
    text.chars()
        .filter(|ch| {
            !(ch.is_whitespace()
                || matches!(
                    ch,
                    '.' | ','
                        | '!'
                        | '?'
                        | ';'
                        | ':'
                        | '"'
                        | '\''
                        | '`'
                        | '~'
                        | '-'
                        | '—'
                        | '_'
                        | '('
                        | ')'
                        | '（'
                        | '）'
                        | '【'
                        | '】'
                        | '['
                        | ']'
                        | '{'
                        | '}'
                        | '<'
                        | '>'
                        | '《'
                        | '》'
                        | '、'
                        | '。'
                        | '，'
                        | '！'
                        | '？'
                        | '；'
                        | '：'
                        | '“'
                        | '”'
                        | '‘'
                        | '’'
                ))
        })
        .collect()
}

/// `os.path.commonprefix` length in characters.
fn common_prefix_len(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let mut n = 0usize;
    while n < a_chars.len() && n < b_chars.len() && a_chars[n] == b_chars[n] {
        n += 1;
    }
    n
}

/// `difflib.SequenceMatcher(None, a, b).ratio()` computed from the ported
/// `get_opcodes` (matching blocks == Equal opcodes).
fn ratio(a: &[char], b: &[char]) -> f64 {
    let matches: usize = get_opcodes(a, b)
        .iter()
        .map(|(tag, i1, i2, _, _)| {
            if matches!(tag, DiffTag::Equal) {
                i2 - i1
            } else {
                0
            }
        })
        .sum();
    let length = a.len() + b.len();
    if length == 0 {
        1.0
    } else {
        2.0 * matches as f64 / length as f64
    }
}

/// `edit_learning._pinyin_similarity`.
fn pinyin_similarity(wrong: &str, right: &str) -> f64 {
    let p1: String = pronunciation(wrong).concat();
    let p2: String = pronunciation(right).concat();
    if p1.is_empty() || p2.is_empty() {
        return 0.0;
    }
    ratio(
        &p1.chars().collect::<Vec<_>>(),
        &p2.chars().collect::<Vec<_>>(),
    )
}

/// `edit_learning._min_syllable_similarity`.
fn min_syllable_similarity(wrong: &str, right: &str) -> f64 {
    let s1 = pronunciation(wrong);
    let s2 = pronunciation(right);
    if s1.is_empty() || s1.len() != s2.len() {
        return 0.0;
    }
    let mut best = f64::MAX;
    for (a, b) in s1.iter().zip(&s2) {
        let value = ratio(
            &a.chars().collect::<Vec<_>>(),
            &b.chars().collect::<Vec<_>>(),
        );
        if value < best {
            best = value;
        }
    }
    best
}

/// Char-index slice with Python semantics (`start.min(len)`, `end.min(len)`,
/// empty when `start >= end`).
fn char_slice(text: &str, start: usize, end: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    let start = start.min(chars.len());
    let end = end.min(chars.len());
    if start >= end {
        return String::new();
    }
    chars[start..end].iter().collect()
}

/// `edit_learning.correction_candidate`: safe (wrong, right) from a common
/// prefix/suffix diff, requiring identical Han readings or a Latin alias.
///
/// `known_pronunciations` is `lexicon.pronunciation_index(pron_map)`.
pub fn correction_candidate(
    original: &str,
    revised: &str,
    known_pronunciations: &BTreeMap<Vec<String>, Vec<String>>,
) -> Option<(String, String)> {
    if original == revised || revised.is_empty() {
        return None;
    }
    if original.chars().count() > 512 || revised.chars().count() > 512 {
        return None;
    }
    let original_chars: Vec<char> = original.chars().collect();
    let revised_chars: Vec<char> = revised.chars().collect();
    let prefix = common_prefix_len(original, revised);
    let reversed_a: String = original_chars[prefix..].iter().rev().collect();
    let reversed_b: String = revised_chars[prefix..].iter().rev().collect();
    let tail = common_prefix_len(&reversed_a, &reversed_b);
    let wrong = char_slice(original, prefix, original_chars.len().saturating_sub(tail))
        .trim()
        .to_string();
    let right = char_slice(revised, prefix, revised_chars.len().saturating_sub(tail))
        .trim()
        .to_string();
    if wrong.is_empty()
        || right.is_empty()
        || wrong.chars().count() > 24
        || right.chars().count() > 24
        || !han_fullmatch(&wrong)
    {
        return None;
    }
    if meaning_search(&format!("{wrong}{right}")) {
        return None;
    }
    let reading = pronunciation(&wrong);
    if han_fullmatch(&right) && reading == pronunciation(&right) {
        return Some((wrong, right));
    }
    if latin_term_fullmatch(&right) {
        let right_folded = right.to_lowercase();
        let alias_hit = TRANSCRIPT_ALIASES
            .iter()
            .any(|(wrong_alias, target)| *wrong_alias == wrong && *target == right_folded);
        let known_hit = known_pronunciations
            .get(&reading)
            .map(|terms| terms.iter().any(|term| term.to_lowercase() == right_folded))
            .unwrap_or(false);
        if alias_hit || known_hit {
            return Some((wrong, right));
        }
    }
    None
}

/// `edit_learning._merged_teacher_diffs`.
fn merged_teacher_diffs(baseline: &str, teacher: &str) -> (String, String, Vec<[usize; 4]>) {
    if baseline.is_empty() || teacher.is_empty() || baseline == teacher {
        return (String::new(), String::new(), Vec::new());
    }
    let clean_a = punct_space_sub(baseline);
    let clean_b = punct_space_sub(teacher);
    if clean_a.is_empty() || clean_b.is_empty() || clean_a == clean_b {
        return (String::new(), String::new(), Vec::new());
    }
    let opcodes = get_opcodes(
        &clean_a.chars().collect::<Vec<_>>(),
        &clean_b.chars().collect::<Vec<_>>(),
    );
    let non_equal: Vec<(usize, usize, usize, usize)> = opcodes
        .iter()
        .filter(|(tag, ..)| !matches!(tag, DiffTag::Equal))
        .map(|(_, i1, i2, j1, j2)| (*i1, *i2, *j1, *j2))
        .collect();
    if non_equal.is_empty() {
        return (String::new(), String::new(), Vec::new());
    }
    // Merge opcodes whose gaps are <= 2 on both sides.
    let mut merged: Vec<[usize; 4]> = Vec::new();
    for (i1, i2, j1, j2) in non_equal {
        if let Some(last) = merged.last_mut() {
            if i1 as isize - last[1] as isize <= 2 && j1 as isize - last[3] as isize <= 2 {
                last[1] = i2;
                last[3] = j2;
                continue;
            }
        }
        merged.push([i1, i2, j1, j2]);
    }
    (clean_a, clean_b, merged)
}

/// `edit_learning._is_content_han`.
fn is_content_han(ch: char) -> bool {
    is_cjk_3400_9fff(ch) && !is_function_char(ch) && !meaning_search(&ch.to_string())
}

/// `edit_learning._expand_context_phrase`: expand a diff span with up to 2
/// adjacent matching content-Han chars, preferring a full 2-char side.
fn expand_context_phrase(
    clean_a: &str,
    clean_b: &str,
    i1: usize,
    i2: usize,
    j1: usize,
    j2: usize,
) -> (String, String) {
    let a_chars: Vec<char> = clean_a.chars().collect();
    let b_chars: Vec<char> = clean_b.chars().collect();
    let mut left = 0usize;
    while left < 2
        && i1 >= left + 1
        && j1 >= left + 1
        && a_chars[i1 - left - 1] == b_chars[j1 - left - 1]
        && is_content_han(a_chars[i1 - left - 1])
    {
        left += 1;
    }
    let mut right = 0usize;
    while right < 2
        && i2 + right < a_chars.len()
        && j2 + right < b_chars.len()
        && a_chars[i2 + right] == b_chars[j2 + right]
        && is_content_han(a_chars[i2 + right])
    {
        right += 1;
    }
    let (use_left, use_right) = if right >= 2 {
        (0usize, 2usize)
    } else if left >= 2 {
        (2usize, 0usize)
    } else if right >= 1 {
        (0usize, right)
    } else {
        (left, 0usize)
    };
    (
        char_slice(clean_a, i1 - use_left, i2 + use_right),
        char_slice(clean_b, j1 - use_left, j2 + use_right),
    )
}

/// `edit_learning.extract_teacher_hotwords`: safe hotword candidates (Latin
/// terms and near-homophone Han words) from a teacher diff.
pub fn extract_teacher_hotwords(
    baseline: &str,
    teacher: &str,
    protected_terms: &[String],
) -> Vec<(String, String)> {
    let (clean_a, clean_b, merged) = merged_teacher_diffs(baseline, teacher);
    if merged.is_empty() {
        return Vec::new();
    }
    let protected: Vec<&str> = protected_terms
        .iter()
        .map(|t| t.as_str())
        .filter(|t| !t.is_empty())
        .collect();
    let mut results: Vec<(String, String)> = Vec::new();
    let mut seen_terms: Vec<String> = Vec::new();
    for [i1, i2, j1, j2] in merged {
        let wrong = char_slice(&clean_a, i1, i2);
        let right = char_slice(&clean_b, j1, j2);
        if wrong.is_empty()
            || right.is_empty()
            || wrong.chars().count() > 24
            || right.chars().count() > 24
        {
            continue;
        }
        if protected.iter().any(|term| wrong.contains(*term)) {
            continue;
        }
        if wrong.to_lowercase() == right.to_lowercase() {
            continue;
        }
        if latin_term_fullmatch(&right) {
            let b_chars: Vec<char> = clean_b.chars().collect();
            let ascii_alpha_adjacent =
                (j1 > 0 && b_chars[j1 - 1].is_ascii() && b_chars[j1 - 1].is_ascii_alphabetic())
                    || (j2 < b_chars.len()
                        && b_chars[j2].is_ascii()
                        && b_chars[j2].is_ascii_alphabetic());
            if ascii_alpha_adjacent {
                continue;
            }
            let key = right.to_lowercase();
            if !seen_terms.contains(&key) {
                seen_terms.push(key);
                results.push((wrong, right));
            }
            continue;
        }
        if han_fullmatch(&right) && han_fullmatch(&wrong) {
            let right_len = right.chars().count();
            let wrong_len = wrong.chars().count();
            if !(2..=8).contains(&right_len) || wrong_len.abs_diff(right_len) > 1 {
                continue;
            }
            let right_chars: Vec<char> = right.chars().collect();
            if PARTICLE_EDGE.contains(&right_chars[0])
                || PARTICLE_EDGE.contains(&right_chars[right_chars.len() - 1])
            {
                continue;
            }
            if meaning_search(&format!("{wrong}{right}")) {
                continue;
            }
            if pinyin_similarity(&wrong, &right) >= 0.68 {
                if !seen_terms.contains(&right) {
                    seen_terms.push(right.clone());
                    results.push((wrong, right));
                }
            }
        }
    }
    results
}

/// `edit_learning.extract_teacher_safe_corrections`: near-sound phrases with
/// a shared context anchor for repeated observation.
pub fn extract_teacher_safe_corrections(
    baseline: &str,
    teacher: &str,
    protected_terms: &[String],
) -> Vec<(String, String)> {
    let (clean_a, clean_b, merged) = merged_teacher_diffs(baseline, teacher);
    if merged.is_empty() {
        return Vec::new();
    }
    let protected: Vec<&str> = protected_terms
        .iter()
        .map(|t| t.as_str())
        .filter(|t| !t.is_empty())
        .collect();
    let mut results: Vec<(String, String)> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for [i1, i2, j1, j2] in merged {
        let wrong = char_slice(&clean_a, i1, i2);
        let right = char_slice(&clean_b, j1, j2);
        if wrong.is_empty()
            || right.is_empty()
            || wrong == right
            || wrong.chars().count() != right.chars().count()
        {
            continue;
        }
        let wrong_len = wrong.chars().count();
        if !(2..=6).contains(&wrong_len) || !han_fullmatch(&wrong) || !han_fullmatch(&right) {
            continue;
        }
        if protected.iter().any(|term| wrong.contains(*term)) {
            continue;
        }
        if meaning_search(&format!("{wrong}{right}")) {
            continue;
        }
        let wrong_chars: Vec<char> = wrong.chars().collect();
        let right_chars: Vec<char> = right.chars().collect();
        if is_function_char(wrong_chars[0]) || is_function_char(wrong_chars[wrong_chars.len() - 1])
        {
            continue;
        }
        if is_function_char(right_chars[0]) || is_function_char(right_chars[right_chars.len() - 1])
        {
            continue;
        }
        let (cand_wrong, cand_right) = expand_context_phrase(&clean_a, &clean_b, i1, i2, j1, j2);
        let cand_len = cand_wrong.chars().count();
        if !(wrong_len < cand_len && cand_len <= 8) {
            continue;
        }
        if !clean_a.contains(&cand_wrong) || !clean_b.contains(&cand_right) {
            continue;
        }
        if protected.iter().any(|term| cand_wrong.contains(*term)) {
            continue;
        }
        // Score only the changed syllables, excluding the shared context.
        if min_syllable_similarity(&wrong, &right) < 2.0 / 3.0 {
            continue;
        }
        if !seen.contains(&cand_wrong) {
            seen.push(cand_wrong.clone());
            results.push((cand_wrong, cand_right));
        }
    }
    results
}

/// `edit_learning._expand_span_in_sentence` — the deterministic no-jieba
/// fallback path (Python with real jieba installed may merge segmented
/// neighbours differently; recorded as a divergence).
pub fn expand_span_in_sentence(
    clean_v: &str,
    start: usize,
    end: usize,
    replacement: &str,
    max_len: usize,
) -> (String, String) {
    let chars: Vec<char> = clean_v.chars().collect();
    let mut left = start;
    while left > 0 && (end - left + 1) <= max_len {
        let ch = chars[left - 1];
        if !is_cjk_3400_9fff(ch) || is_boundary_han(ch) {
            break;
        }
        left -= 1;
    }
    let mut right = end;
    while right < chars.len() && (right - left + 1) <= max_len {
        let ch = chars[right];
        if !is_cjk_3400_9fff(ch) || is_boundary_han(ch) {
            break;
        }
        right += 1;
    }
    (
        char_slice(clean_v, left, right),
        format!(
            "{}{}{}",
            char_slice(clean_v, left, start),
            replacement,
            char_slice(clean_v, end, right)
        ),
    )
}

/// `edit_learning.detect_reverted_rule`: `(wrong, right)` when `edited_text`
/// reverts an auto-applied rule on this utterance. `active_rules` mirrors
/// `profile.learned` (wrong -> right).
pub fn detect_reverted_rule(
    raw_text: &str,
    final_text: &str,
    edited_text: &str,
    active_rules: &[(String, String)],
) -> Option<(String, String)> {
    let clean_raw = punct_space_sub(raw_text);
    let clean_final = punct_space_sub(final_text);
    let clean_edit = punct_space_sub(edited_text);
    if clean_raw.is_empty()
        || clean_final.is_empty()
        || clean_edit.is_empty()
        || clean_raw == clean_final
        || active_rules.is_empty()
    {
        return None;
    }
    let fired: Vec<(String, String)> = active_rules
        .iter()
        .filter(|(wrong, right)| {
            !wrong.is_empty()
                && !right.is_empty()
                && wrong != right
                && clean_raw.contains(wrong.as_str())
                && clean_final.contains(right.as_str())
                && !clean_final.contains(wrong.as_str())
        })
        .cloned()
        .collect();
    if fired.is_empty() {
        return None;
    }
    if let Some((rev_wrong, rev_right)) = infer_commit_correction(&clean_final, &clean_edit, None) {
        for (wrong, right) in &fired {
            if rev_wrong == *right && rev_right == *wrong {
                return Some((wrong.clone(), right.clone()));
            }
        }
    }
    for (wrong, right) in &fired {
        if clean_edit.contains(wrong.as_str()) && !clean_edit.contains(right.as_str()) {
            return Some((wrong.clone(), right.clone()));
        }
        if clean_edit.chars().count() == 1 && wrong.chars().count() == right.chars().count() {
            let diffs: Vec<(char, char)> = wrong
                .chars()
                .zip(right.chars())
                .filter(|(a, b)| a != b)
                .collect();
            if diffs.len() == 1 && diffs[0].0 == clean_edit.chars().next().unwrap() {
                return Some((wrong.clone(), right.clone()));
            }
        }
    }
    None
}

/// `edit_learning.is_safe_auto_promote_pair`: multi-utterance observed Han
/// pair safe to promote to an auto-correction.
pub fn is_safe_auto_promote_pair(wrong: &str, right: &str) -> bool {
    if wrong.is_empty()
        || right.is_empty()
        || wrong == right
        || wrong.chars().count() != right.chars().count()
    {
        return false;
    }
    let wrong_len = wrong.chars().count();
    if !(3..=10).contains(&wrong_len) || !han_fullmatch(wrong) || !han_fullmatch(right) {
        return false;
    }
    let wrong_chars: Vec<char> = wrong.chars().collect();
    let right_chars: Vec<char> = right.chars().collect();
    if is_function_char(wrong_chars[0]) || is_function_char(wrong_chars[wrong_chars.len() - 1]) {
        return false;
    }
    if is_function_char(right_chars[0]) || is_function_char(right_chars[right_chars.len() - 1]) {
        return false;
    }
    for (a, b) in wrong_chars.iter().zip(&right_chars) {
        if *a != *b && meaning_search(&format!("{a}{b}")) {
            return false;
        }
    }
    min_syllable_similarity(wrong, right) >= 0.75
}

/// Unknown cross-script names have no phonetic proof. Admit a single, isolated
/// change only as pending evidence. Do not learn user identifiers or numbers.
fn new_name_edit(original: &str, edited: &str) -> Option<(String, String)> {
    let a = original.trim();
    let b = edited.trim();
    if a.chars().count() > 512 || b.chars().count() > 512 {
        return None;
    }
    let prefix = common_prefix_len(a, b);
    let a: Vec<_> = a.chars().skip(prefix).collect();
    let b: Vec<_> = b.chars().skip(prefix).collect();
    let tail = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let wrong: String = a[..a.len() - tail].iter().collect();
    let right: String = b[..b.len() - tail].iter().collect();
    if !(2..=8).contains(&wrong.chars().count())
        || !han_fullmatch(&wrong)
        || meaning_search(&wrong)
        || wrong.chars().any(is_function_char)
        || !(3..=18).contains(&right.len())
        || !right.as_bytes()[0].is_ascii_uppercase()
        || !right.chars().all(|c| c.is_ascii_alphabetic())
        || edited
            .trim()
            .chars()
            .nth(prefix.saturating_sub(1))
            .is_some_and(|c| prefix != 0 && (c.is_ascii_alphanumeric() || "@_./-".contains(c)))
        || b.get(b.len() - tail)
            .is_some_and(|c| c.is_ascii_alphanumeric() || "@_./-".contains(*c))
        || original.matches(&wrong).count() != 1
    {
        return None;
    }
    Some((wrong, right))
}

/// `edit_learning.infer_commit_correction`: infer a safe phonetic correction
/// when a short keyboard commit amends a recent voice utterance.
///
/// `known_pronunciations` mirrors `profile.pronunciations`
/// (`lexicon.pronunciation_index(pron_map)`); `None` behaves like Python's
/// default empty mapping.
pub fn infer_commit_correction(
    voice_text: &str,
    committed_text: &str,
    known_pronunciations: Option<&BTreeMap<Vec<String>, Vec<String>>>,
) -> Option<(String, String)> {
    let clean_v = punct_space_sub(voice_text);
    let clean_c = punct_space_sub(committed_text);
    let empty: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
    let known = known_pronunciations.unwrap_or(&empty);
    if clean_v.is_empty() || clean_c.is_empty() || clean_c.chars().count() > 512 {
        return None;
    }
    if clean_v.contains(&clean_c) {
        return None;
    }
    let v_chars: Vec<char> = clean_v.chars().collect();

    // 1. Whole/edited field comparison.
    if clean_c.chars().count() >= 2 {
        if let Some((mut wrong, mut right)) = correction_candidate(&clean_v, &clean_c, known) {
            if han_fullmatch(&wrong) && han_fullmatch(&right) && right.chars().count() <= 4 {
                let prefix = common_prefix_len(&clean_v, &clean_c);
                let reversed_a: String = v_chars[prefix..].iter().rev().collect();
                let reversed_b: String = clean_c.chars().collect::<Vec<_>>()[prefix..]
                    .iter()
                    .rev()
                    .collect();
                let tail = common_prefix_len(&reversed_a, &reversed_b);
                let wrong_end = v_chars.len().saturating_sub(tail);
                if wrong_end > prefix {
                    let (expanded_wrong, expanded_right) =
                        expand_span_in_sentence(&clean_v, prefix, wrong_end, &right, 8);
                    wrong = expanded_wrong;
                    right = expanded_right;
                }
            }
            if right.chars().count() >= 2 && wrong != right {
                return Some((wrong, right));
            }
        }
    }

    // 2. Sub-phrase or single-char re-typing.
    if han_fullmatch(&clean_c) && (1..=8).contains(&clean_c.chars().count()) {
        let n = clean_c.chars().count();
        let c_chars: Vec<char> = clean_c.chars().collect();
        if n == 1 {
            if is_boundary_han(c_chars[0]) || meaning_search(&clean_c) {
                return None;
            }
        } else if is_function_char(c_chars[0]) || is_function_char(c_chars[c_chars.len() - 1]) {
            return None;
        }
        let min_sim = if n == 1 { 0.80 } else { 0.75 };
        if v_chars.len() >= n {
            for i in (0..=(v_chars.len() - n)).rev() {
                let span: String = v_chars[i..i + n].iter().collect();
                if span == clean_c || !han_fullmatch(&span) {
                    continue;
                }
                if n == 1 && is_boundary_han(span.chars().next().unwrap()) {
                    continue;
                }
                if n > 1 {
                    let span_chars: Vec<char> = span.chars().collect();
                    if is_function_char(span_chars[0])
                        || is_function_char(span_chars[span_chars.len() - 1])
                    {
                        continue;
                    }
                }
                let mut blocked = false;
                for (a, b) in span.chars().zip(c_chars.iter().copied()) {
                    if a != b && meaning_search(&format!("{a}{b}")) {
                        blocked = true;
                        break;
                    }
                }
                if blocked {
                    continue;
                }
                if min_syllable_similarity(&span, &clean_c) >= min_sim {
                    let (wrong_p, right_p) =
                        expand_span_in_sentence(&clean_v, i, i + n, &clean_c, 8);
                    let right_len = right_p.chars().count();
                    if right_len <= 10 && wrong_p != right_p && right_len >= 2 {
                        return Some((wrong_p, right_p));
                    }
                    if n > 1 {
                        return Some((span, clean_c.clone()));
                    }
                }
            }
        }
    }

    // 3. English term re-typing over a Han phonetic span.
    if latin_term_fullmatch(&clean_c) {
        let probe = PhoneticIndex::new(&[clean_c.as_str()], None, None);
        let upper = v_chars.len().min(6);
        if upper > 1 {
            for n in (2..=upper).rev() {
                for i in (0..=(v_chars.len() - n)).rev() {
                    let span: String = v_chars[i..i + n].iter().collect();
                    if !han_fullmatch(&span) {
                        continue;
                    }
                    let span_chars: Vec<char> = span.chars().collect();
                    if is_function_char(span_chars[0])
                        || is_function_char(span_chars[span_chars.len() - 1])
                    {
                        continue;
                    }
                    if !probe.suggest_for_word(&span, 0.72, 1).is_empty() {
                        return Some((span, clean_c));
                    }
                }
            }
        }
    }
    None
}

/// Hotword validation shared by `remember_hotword` (verbatim messages).
pub(crate) fn hotword_invalid(term: &str, alias: &str) -> bool {
    term.chars().count() < 2
        || !allowed_hotword_exact(term)
        || !has_alpha(term)
        || (term.chars().chain(alias.chars()).any(|ch| {
            use unicode_general_category::GeneralCategory;
            matches!(
                unicode_general_category::get_general_category(ch),
                GeneralCategory::Control | GeneralCategory::Surrogate
            )
        }))
}
// ---------------------------------------------------------------------------
// Runtime orchestration (profiles + lexicon)
// ---------------------------------------------------------------------------

use crate::runtime_profile::{find_first_occurrence, RuntimeProfile};

/// `learn_from_post_voice_edit` inputs (keyword arguments in Python).
#[derive(Debug, Clone)]
pub struct LearnRequest<'a> {
    /// The raw ASR text of the utterance.
    pub raw_text: &'a str,
    /// The final formatted text that was committed to the field.
    pub final_text: &'a str,
    /// The text after the user's manual edit.
    pub edited_text: &'a str,
    /// Stable per-utterance key; the promotion counter deduplicates by it.
    pub utterance_id: &'a str,
    pub app_id: &'a str,
    /// e.g. `"windows-edit-watch"` / `"edit-watch"`.
    pub source: &'a str,
}

/// `learn_from_post_voice_edit` result (Python dict with `undone` /
/// `learned` / `promoted`, plus `db_changed` for the immutable-profile world:
/// when true the caller must rebuild `RuntimeProfile` before the next use).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LearnOutcome {
    /// A reverted learned rule was undone: (original, replacement).
    pub undone: Option<(String, String)>,
    /// A hotword was learned from the edit: (alias, term).
    pub learned: Option<(String, String)>,
    /// The pair was promoted to a global correction: (original, replacement).
    pub promoted: Option<(String, String)>,
    /// The lexicon was written; rebuild the profile.
    pub db_changed: bool,
}

/// `correction_dialog._submit` inputs for the explicit F9 selection.
///
/// `original_text` / `revised_text` mirror the dialog's
/// `left + original + right` / `left + replacement + right` context capture.
#[derive(Debug, Clone)]
pub struct F9Correction<'a> {
    pub wrong: &'a str,
    pub right: &'a str,
    /// false = 「仅改这次」, true = 「改这次并记住」.
    pub remember: bool,
    pub app_id: &'a str,
    /// e.g. `"windows-f9"`.
    pub source: &'a str,
    pub original_text: &'a str,
    pub revised_text: &'a str,
}

/// `correction_dialog` result for the UI: `applied` means the replacement is
/// validated and the caller applies it to the selection; `remembered` means
/// the long-term lexicon was written; `feedback` is the status text (empty on
/// clean success).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct F9Feedback {
    /// The stripped replacement for the current utterance ("" when invalid).
    pub replacement: String,
    pub applied: bool,
    pub remembered: bool,
    pub feedback: String,
}

/// `_tokens_for`: context tokens around the first occurrence of `target_span`.
fn tokens_for(text: &str, target_span: &str) -> Vec<String> {
    if text.is_empty() || target_span.is_empty() {
        return Vec::new();
    }
    let Some(pos) = find_first_occurrence(text, target_span) else {
        return Vec::new();
    };
    crate::phonetic::extract_context_tokens(text, pos, pos + target_span.chars().count(), 3)
}

fn control_or_surrogate(text: &str) -> bool {
    use unicode_general_category::GeneralCategory;
    text.chars().any(|ch| {
        matches!(
            unicode_general_category::get_general_category(ch),
            GeneralCategory::Control | GeneralCategory::Surrogate
        )
    })
}

impl RuntimeProfile {
    /// `Personalization.remember`: validate then `lexicon.confirm`. The Python
    /// version reloads the lexicon afterwards; rebuild the profile instead.
    pub fn remember(
        &self,
        wrong: &str,
        right: &str,
        app_id: &str,
        source: &str,
        asr_provider: &str,
        original_text: &str,
        revised_text: &str,
    ) -> Result<(), String> {
        let wrong = wrong.trim();
        let right = right.trim();
        if !self.settings.learning_enabled {
            return Err("本地学习已暂停".to_string());
        }
        if wrong.is_empty()
            || right.is_empty()
            || wrong == right
            || wrong.chars().count() > 64
            || right.chars().count() > 64
            || control_or_surrogate(&format!("{wrong}{right}"))
        {
            return Err("请填写不同的原词和正确词，每项最多 64 字，不含换行或控制字符".to_string());
        }
        self.db
            .confirm(
                wrong,
                right,
                app_id,
                source,
                asr_provider,
                original_text,
                revised_text,
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// `Personalization.remember_hotword`: validate then `lexicon.add_hotword`.
    pub fn remember_hotword(
        &self,
        term: &str,
        alias: &str,
        domain: &str,
        app_id: &str,
        source: &str,
        asr_provider: &str,
        original_text: &str,
        revised_text: &str,
    ) -> Result<(), String> {
        let term = term.trim();
        let alias = alias.trim();
        if !self.settings.learning_enabled {
            return Err("本地学习已暂停".to_string());
        }
        if hotword_invalid(term, alias) {
            return Err("热词格式无效".to_string());
        }
        self.db
            .add_hotword(
                term,
                alias,
                domain,
                app_id,
                source,
                asr_provider,
                original_text,
                revised_text,
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    /// `edit_learning.learn_from_post_voice_edit`: the observed-edit feedback
    /// path. A reverted rule is undone (forget + negative evidence); otherwise
    /// a safe inferred correction records positive evidence and learns a
    /// hotword; promotion to a global correction requires
    /// `is_safe_auto_promote_pair` and two distinct observations.
    ///
    /// On `Err` (the Python `ValueError` path) earlier evidence writes may
    /// still have landed — rebuild the profile regardless.
    pub fn learn_from_post_voice_edit(&self, req: &LearnRequest) -> Result<LearnOutcome, String> {
        let mut outcome = LearnOutcome::default();

        // Refuse before *any* undo or context writes, including on stale
        // profiles and callers other than the Windows observer.
        if !self.learning_enabled() {
            return Err("本地学习已暂停".to_string());
        }
        if self
            .db
            .is_app_history_disabled(req.app_id)
            .map_err(|e| e.to_string())?
        {
            return Ok(outcome);
        }
        // 1. A reverted learned rule.
        if let Some((wrong, right)) = detect_reverted_rule(
            req.raw_text,
            req.final_text,
            req.edited_text,
            &self.learned_pairs(),
        ) {
            let removed = self
                .db
                .forget(
                    &wrong,
                    Some(&right),
                    req.app_id,
                    req.source,
                    "undo",
                    true,
                    &wrong,
                    &right,
                )
                .map_err(|error| error.to_string())?;
            if removed {
                let neg_tokens = tokens_for(req.final_text, &right);
                if !neg_tokens.is_empty() {
                    self.db
                        .record_context_evidence(&right, &neg_tokens, -1, req.app_id, None)
                        .map_err(|error| error.to_string())?;
                }
                outcome.undone = Some((wrong, right));
                outcome.db_changed = true;
                return Ok(outcome);
            }
            // `forget` returned False: fall through exactly like Python.
        }

        // 2. A reverted alias candidate.
        if let Some((_wrong, right)) = detect_reverted_rule(
            req.raw_text,
            req.final_text,
            req.edited_text,
            &self.alias_pairs(),
        ) {
            let neg_tokens = tokens_for(req.final_text, &right);
            if !neg_tokens.is_empty() {
                self.db
                    .record_context_evidence(&right, &neg_tokens, -1, req.app_id, None)
                    .map_err(|error| error.to_string())?;
                outcome.db_changed = true;
            }
            return Ok(outcome);
        }

        // 3. Infer a new safe correction.
        let Some((wrong, right)) =
            infer_commit_correction(req.final_text, req.edited_text, Some(self.pronunciations()))
        else {
            if req.source == "windows-edit-watch"
                && !req.utterance_id.is_empty()
                && !req.app_id.is_empty()
            {
                if let Some((wrong, right)) = new_name_edit(req.final_text, req.edited_text) {
                    if self
                        .learned_pairs()
                        .iter()
                        .chain(self.alias_pairs().iter())
                        .any(|(w, _)| w == &wrong)
                    {
                        return Ok(outcome);
                    }
                    if self
                        .db
                        .observe_name(&wrong, &right, req.utterance_id, req.app_id)
                        .map_err(|e| e.to_string())?
                    {
                        outcome.learned = Some((wrong, right));
                    }
                    // An observation consumes this watch, even before it qualifies.
                    outcome.db_changed = true;
                }
            }
            return Ok(outcome);
        };

        if self
            .db
            .vetoed_reading(&wrong, &right)
            .map_err(|e| e.to_string())?
        {
            return Ok(outcome);
        }
        let pos_tokens = tokens_for(req.edited_text, &right);
        if !pos_tokens.is_empty() {
            self.db
                .record_context_evidence(&right, &pos_tokens, 1, req.app_id, None)
                .map_err(|error| error.to_string())?;
        }
        self.remember_hotword(
            &right, &wrong, "", req.app_id, req.source, "", &wrong, &right,
        )
        .map_err(|error| error)?;
        outcome.learned = Some((wrong.clone(), right.clone()));
        outcome.db_changed = true;

        // Promotion gate: safe pair + two distinct observations.
        if is_safe_auto_promote_pair(&wrong, &right) {
            let count = self
                .db
                .observe_edit_pair(
                    &wrong,
                    &right,
                    req.utterance_id,
                    req.app_id,
                    req.source,
                    &wrong,
                    &right,
                )
                .map_err(|error| error.to_string())?;
            if count >= 2 {
                self.remember(&wrong, &right, req.app_id, req.source, "", &wrong, &right)
                    .map_err(|error| error)?;
                outcome.promoted = Some((wrong, right));
            }
        }
        Ok(outcome)
    }

    /// `correction_dialog._submit` for the explicit F9 selection.
    ///
    /// 「仅改这次」 (`remember = false`): validation only — the caller applies
    /// `replacement` to the current selection and nothing is written.
    /// 「改这次并记住」: additionally runs [`RuntimeProfile::remember`].
    ///
    /// Python applies the selection BEFORE remembering (a failed apply leaves
    /// the lexicon untouched); the core API cannot apply, so callers that need
    /// the exact ordering should apply first and skip this call's remember on
    /// apply failure.
    pub fn f9_correction(&self, correction: &F9Correction) -> F9Feedback {
        let original = correction.wrong.trim();
        let replacement = correction.right.trim();
        if original.is_empty() || replacement.is_empty() || original == replacement {
            return F9Feedback {
                replacement: String::new(),
                applied: false,
                remembered: false,
                feedback: "原词和正确词都要填写，且内容不能相同。".to_string(),
            };
        }
        let mut remembered = false;
        let mut feedback = String::new();
        if correction.remember {
            match self.remember(
                original,
                replacement,
                correction.app_id,
                correction.source,
                "",
                correction.original_text,
                correction.revised_text,
            ) {
                Ok(()) => remembered = true,
                Err(error) => feedback = error,
            }
        }
        F9Feedback {
            replacement: replacement.to_string(),
            applied: true,
            remembered,
            feedback,
        }
    }

    /// `edit_learning.touch_matched_hotwords`: refresh frequency/timestamp for
    /// learned hotwords present in `text`.
    pub fn touch_matched_hotwords(&self, text: &str) -> usize {
        if text.is_empty() || !self.settings.learning_enabled {
            return 0;
        }
        let learned = self.learned_hotwords();
        if learned.is_empty() {
            return 0;
        }
        let folded = text.to_lowercase();
        let mut used: Vec<String> = Vec::new();
        for term in learned {
            if term.chars().count() < 2 {
                continue;
            }
            if text.contains(term.as_str())
                || (term.is_ascii() && folded.contains(&term.to_lowercase()))
            {
                used.push(term.clone());
            }
        }
        if used.is_empty() {
            return 0;
        }
        self.db.touch_used_hotwords(&used, None).unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexicon_store::LexiconDb;
    use crate::runtime_profile::RuntimeProfile;

    fn settings(learning: bool) -> crate::runtime_profile::RuntimeSettings {
        crate::runtime_profile::RuntimeSettings {
            learning_enabled: learning,
            ..Default::default()
        }
    }

    fn temp_db(tag: &str) -> (std::path::PathBuf, LexiconDb) {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "ld-edit-learning-{}-{}-{}",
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
    fn punct_space_sub_strips_punctuation_and_space() {
        assert_eq!(punct_space_sub("今天 三剑客，模式！"), "今天三剑客模式");
        assert_eq!(punct_space_sub("A-B_C"), "ABC");
    }

    #[test]
    fn correction_candidate_safety_boundaries() {
        let empty: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
        // identical readings -> accepted
        assert_eq!(
            correction_candidate("三个剑客", "三个健客", &empty),
            Some(("剑".into(), "健".into()))
        );
        // differing readings -> rejected (no Latin alias either)
        assert_eq!(
            correction_candidate("采访秦海洋比赛", "采访覃海洋比赛", &empty),
            None
        );
        // Latin transcript alias
        assert_eq!(
            correction_candidate("用瑞迪斯存数据", "用Redis存数据", &empty),
            Some(("瑞迪斯".into(), "Redis".into()))
        );
        // equal / empty guards
        assert_eq!(correction_candidate("好好", "好好", &empty), None);
        assert_eq!(correction_candidate("", "好好", &empty), None);
    }

    #[test]
    fn infer_commit_correction_matches_expected_shapes() {
        let empty: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
        assert_eq!(
            infer_commit_correction("干饭三剑客", "干饭三健客", Some(&empty)),
            Some(("干饭三剑客".into(), "干饭三健客".into()))
        );
        assert_eq!(
            infer_commit_correction("干饭三剑客", "健", Some(&empty)),
            Some(("干饭三剑客".into(), "干饭三健客".into()))
        );
        // contained -> no correction
        assert_eq!(
            infer_commit_correction("今天健客", "健客", Some(&empty)),
            None
        );
        // meaning-word pair blocked
        assert_eq!(
            infer_commit_correction("三百块", "伞百块", Some(&empty)),
            None
        );
    }

    #[test]
    fn detect_reverted_rule_finds_revert_only() {
        let rules = vec![("三剑客".to_string(), "三健客".to_string())];
        assert_eq!(
            detect_reverted_rule("干饭三剑客吃饭", "干饭三健客吃饭", "干饭三剑客吃饭", &rules),
            Some(("三剑客".into(), "三健客".into()))
        );
        // no rule fired (rule absent from raw)
        assert_eq!(
            detect_reverted_rule("他说剑客好", "他说健客好", "他说剑客好", &rules),
            None
        );
        // raw == final -> nothing applied -> None
        assert_eq!(
            detect_reverted_rule("干饭三剑客", "干饭三剑客", "干饭三剑客", &rules),
            None
        );
    }

    #[test]
    fn safe_promote_pair_gates() {
        assert!(is_safe_auto_promote_pair("三剑客", "三健客"));
        assert!(is_safe_auto_promote_pair("干饭三剑客", "干饭三健客"));
        // function-char edge
        assert!(!is_safe_auto_promote_pair("的剑客", "的健客"));
        // too short
        assert!(!is_safe_auto_promote_pair("剑客", "健客"));
        // meaning word at a differing position
        assert!(!is_safe_auto_promote_pair("三百块", "伞百块"));
    }

    #[test]
    fn expand_span_in_sentence_stops_at_boundary_chars() {
        // 用/给/输: 给 is a boundary char -> expansion stops there.
        assert_eq!(
            expand_span_in_sentence("剑客模式给谁", 0, 2, "健客", 8),
            ("剑客模式".to_string(), "健客模式".to_string())
        );
        assert_eq!(
            expand_span_in_sentence("干饭三剑客", 2, 5, "三健客", 8),
            ("干饭三剑客".to_string(), "干饭三健客".to_string())
        );
    }

    #[test]
    fn learn_disabled_profile_errors_before_evidence_writes() {
        let (_dir, db) = temp_db("disabled");
        let profile = RuntimeProfile::build(settings(false), &db, &[]).unwrap();
        let request = LearnRequest {
            raw_text: "干饭三剑客",
            final_text: "干饭三剑客",
            edited_text: "干饭三健客",
            utterance_id: "u1",
            app_id: "",
            source: "windows-edit-watch",
        };
        // Reject even a valid correction before touching the database.
        let outcome = profile.learn_from_post_voice_edit(&request);
        assert_eq!(outcome, Err("本地学习已暂停".to_string()));
    }

    #[test]
    fn f9_apply_once_writes_nothing() {
        let (_dir, db) = temp_db("f9once");
        let profile = RuntimeProfile::build(settings(true), &db, &[]).unwrap();
        let feedback = profile.f9_correction(&F9Correction {
            wrong: " 剑客 ",
            right: " 健客 ",
            remember: false,
            app_id: "",
            source: "windows-f9",
            original_text: "",
            revised_text: "",
        });
        assert!(feedback.applied);
        assert!(!feedback.remembered);
        assert_eq!(feedback.replacement, "健客");
        assert!(feedback.feedback.is_empty());
        // nothing written
        assert!(db.load_corrections().unwrap().is_empty());
        assert!(db.list_entries().unwrap().is_empty());
    }

    #[test]
    fn f9_validation_and_disabled_feedback() {
        let (_dir, db) = temp_db("f9valid");
        let profile = RuntimeProfile::build(settings(true), &db, &[]).unwrap();
        let same = profile.f9_correction(&F9Correction {
            wrong: "剑客",
            right: "剑客",
            remember: true,
            app_id: "",
            source: "windows-f9",
            original_text: "",
            revised_text: "",
        });
        assert!(!same.applied);
        assert_eq!(same.feedback, "原词和正确词都要填写，且内容不能相同。");

        let long = profile.f9_correction(&F9Correction {
            wrong: &"长".repeat(65),
            right: "短",
            remember: true,
            app_id: "",
            source: "windows-f9",
            original_text: "",
            revised_text: "",
        });
        assert!(long.applied);
        assert!(!long.remembered);
        assert_eq!(
            long.feedback,
            "请填写不同的原词和正确词，每项最多 64 字，不含换行或控制字符"
        );

        let off = RuntimeProfile::build(settings(false), &db, &[]).unwrap();
        let disabled = off.f9_correction(&F9Correction {
            wrong: "剑客",
            right: "健客",
            remember: true,
            app_id: "",
            source: "windows-f9",
            original_text: "",
            revised_text: "",
        });
        assert!(disabled.applied);
        assert!(!disabled.remembered);
        assert_eq!(disabled.feedback, "本地学习已暂停");
    }

    #[test]
    fn observed_edits_require_independent_evidence_and_respect_opt_out_and_undo() {
        let (_dir, db) = temp_db("watch-policy");
        let reload = || RuntimeProfile::build(settings(true), &db, &[]).unwrap();
        let edit = |id| LearnRequest {
            raw_text: "剑客模式给谁",
            final_text: "剑客模式给谁",
            edited_text: "健客模式 给谁",
            utterance_id: id,
            app_id: "editor",
            source: "windows-edit-watch",
        };
        let off = RuntimeProfile::build(settings(false), &db, &[]).unwrap();
        assert!(off.learn_from_post_voice_edit(&edit("off")).is_err());
        assert!(!_dir.join("x.lexicon.sqlite3").exists());
        let stale = reload();
        db.set_app_history_enabled("editor", false).unwrap();
        assert!(
            !stale
                .learn_from_post_voice_edit(&edit("private"))
                .unwrap()
                .db_changed
        );
        assert!(db.list_events(10).unwrap().is_empty());
        db.set_app_history_enabled("editor", true).unwrap();
        let unrelated = LearnRequest {
            edited_text: "帮我去取快递",
            ..edit("other")
        };
        assert!(
            !reload()
                .learn_from_post_voice_edit(&unrelated)
                .unwrap()
                .db_changed
        );
        for _ in 0..2 {
            let result = reload().learn_from_post_voice_edit(&edit("one")).unwrap();
            assert!(result.promoted.is_none());
            assert!(db.load_corrections().unwrap().is_empty());
        }
        assert!(reload()
            .session_terms_for_app("", "editor")
            .iter()
            .any(|t| t == "健客模式"));
        assert!(reload()
            .learn_from_post_voice_edit(&edit("two"))
            .unwrap()
            .promoted
            .is_some());
        let revert = LearnRequest {
            final_text: "健客模式给谁",
            edited_text: "剑客模式给谁",
            ..edit("undo")
        };
        assert!(reload()
            .learn_from_post_voice_edit(&revert)
            .unwrap()
            .undone
            .is_some());
        for id in ["later1", "later2"] {
            assert!(reload()
                .learn_from_post_voice_edit(&edit(id))
                .unwrap()
                .promoted
                .is_none());
        }
        assert!(db.load_corrections().unwrap().is_empty());
        let (_, conflict) = temp_db("competing-reading");
        for (id, right) in [("a", "健客模式"), ("b", "剑客模试"), ("c", "健客模式")] {
            assert!(
                conflict
                    .observe_edit_pair("剑客模式", right, id, "editor", "test", "", "")
                    .unwrap()
                    < 2
            );
        }
    }

    #[test]
    fn new_names_need_two_same_app_edits_and_never_become_rules() {
        for text in [
            "正在用Silero2测试",
            "正在用a@b测试",
            "正在用Silero.io测试",
            "正在用我的Silero测试",
            "正在用Silero模型",
        ] {
            assert!(new_name_edit("正在用希罗测试", text).is_none(), "{text}");
        }
        let (_dir, db) = temp_db("newnames");
        let run = |id: &str, app: &str, right: &str| {
            RuntimeProfile::build(settings(true), &db, &[])
                .unwrap()
                .learn_from_post_voice_edit(&LearnRequest {
                    raw_text: "正在用希罗测试",
                    final_text: "正在用希罗测试",
                    edited_text: right,
                    utterance_id: id,
                    app_id: app,
                    source: "windows-edit-watch",
                })
                .unwrap()
        };
        for (id, app) in [("1", "a"), ("1", "a"), ("2", "b")] {
            assert!(run(id, app, "正在用Silero测试").learned.is_none());
        }
        assert!(db.list_entries().unwrap().is_empty());
        let result = run("3", "a", "正在用Silero测试");
        assert_eq!(result.learned, Some(("希罗".into(), "Silero".into())));
        assert!(result.promoted.is_none());
        assert!(db.load_corrections().unwrap().is_empty());
        let p = RuntimeProfile::build(settings(true), &db, &[]).unwrap();
        assert!(p.alias_pairs().contains(&("希罗".into(), "Silero".into())));
        assert!(!crate::finalize::Profile::contextual_aliases(&p).contains_key("希罗"));
        assert!(p.session_terms_for_app("", "a").contains(&"Silero".into()));
        assert!(!db.observe_name("灰克", "Hive", "4", "a").unwrap());
        assert!(!db.observe_name("灰克", "Hike", "5", "a").unwrap());
        assert!(!db.observe_name("灰克", "Hive", "6", "a").unwrap());
    }
    #[test]
    fn learn_observed_edit_promotes_only_on_second_observation() {
        let (_dir, db) = temp_db("promote");
        let profile = RuntimeProfile::build(settings(true), &db, &[]).unwrap();
        fn req_for<'a>(edited: &'a str, utterance: &'a str) -> LearnRequest<'a> {
            LearnRequest {
                raw_text: "剑客模式给谁",
                final_text: "剑客模式给谁",
                edited_text: edited,
                utterance_id: utterance,
                app_id: "",
                source: "windows-edit-watch",
            }
        }
        let req = req_for;
        let first = profile
            .learn_from_post_voice_edit(&req("健客模式 给谁", "u1"))
            .unwrap();
        assert_eq!(
            first.learned,
            Some(("剑客模式".to_string(), "健客模式".to_string()))
        );
        assert!(first.promoted.is_none());
        assert!(first.db_changed);

        // Rebuild after the write (Python reloads its profile).
        let profile = RuntimeProfile::build(settings(true), &db, &[]).unwrap();
        let second = profile
            .learn_from_post_voice_edit(&req("健客模式 给谁", "u2"))
            .unwrap();
        assert!(second.learned.is_some());
        assert_eq!(
            second.promoted,
            Some(("剑客模式".to_string(), "健客模式".to_string()))
        );
    }
}
