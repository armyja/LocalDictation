//! Port of the pure deterministic parts of `local_dictation/utterances.py`
//! and `local_dictation/lexicon.py`:
//! * `_levenshtein`, `_classify_han_pair`, `classify_error`,
//!   `_pronunciation_channels`, `ERROR_CATEGORY_LABELS`;
//! * `lexicon.pronunciation` / `lexicon.pronunciation_index`.
//!
//! The SQLite persistence layers of both modules stay in a later node.
//!
//! Parity notes:
//! * Python `difflib.SequenceMatcher(None, a, b).get_opcodes()` is ported
//!   faithfully (b2j chaining, autojunk purge for len(b) >= 200, the
//!   find_longest_match recursion and the adjacent-block merge).
//! * `unicodedata.normalize("NFKC", ...)` uses `unicode-normalization`
//!   (exact NFKC). `casefold` is approximated by `to_lowercase`.
//! * `lazy_pinyin` phrase heteronym disambiguation is NOT ported: the
//!   generated tables store the first reading per character (same documented
//!   gap as `phonetic.rs`).
//! * Python dict/set iteration order is replaced by BTreeMap order
//!   (deterministic; documented divergence for equal-length tie cases).

use std::collections::{BTreeMap, BTreeSet};

use unicode_normalization::UnicodeNormalization;

use crate::phonetic::han_pinyin;

/// `utterances._PUNCT_SPACE_RE`: `[\s\.,!?;:\"'`~\-—_()（）【】\[\]{}<>《》、。，！？；：""'']+`
const PUNCT_SPACE: &str = " \t\n\r\u{b}\u{c}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{a0}.,!?;:\"'`~\u{2d}\u{2014}_()（）【】[]{}<>《》、。，！？；：“”‘’";

/// `utterances.ERROR_CATEGORY_LABELS`.
pub const ERROR_CATEGORY_LABELS: &[(&str, &str)] = &[
    ("matched", "完全一致"),
    ("flat_retroflex", "平翘舌混淆"),
    ("nasal_front_back", "前后鼻音混淆"),
    ("n_l_confusion", "鼻边音(n/l)混淆"),
    ("f_h_confusion", "唇齿音(f/h)混淆"),
    ("homophone_char", "同音错字/专名"),
    ("en_tech_term", "英文术语/音译"),
    ("missing_or_extra_char", "漏字/吞字/多字"),
    ("punctuation_or_number", "标点/数字格式"),
    ("tone_or_near_syllable", "近音/声调偏差"),
    ("other_mismatch", "其他/语义改写"),
];

/// `utterances._RETROFLEX_PAIRS`.
const RETROFLEX_PAIRS: &[(&str, &str)] = &[
    ("z", "zh"),
    ("zh", "z"),
    ("c", "ch"),
    ("ch", "c"),
    ("s", "sh"),
    ("sh", "s"),
];

/// `utterances._NASAL_BASES`.
const NASAL_BASES: &[(&str, &str)] = &[
    ("an", "an"),
    ("ang", "ang"),
    ("en", "en"),
    ("eng", "eng"),
    ("in", "in"),
    ("ing", "ing"),
    ("ian", "an"),
    ("iang", "ang"),
    ("uan", "an"),
    ("uang", "ang"),
    ("uen", "en"),
    ("un", "en"),
    ("ueng", "eng"),
    ("ong", "eng"),
];

/// `utterances._NASAL_CONFUSION_PAIRS`.
const NASAL_CONFUSION_PAIRS: &[(&str, &str)] = &[
    ("an", "ang"),
    ("ang", "an"),
    ("en", "eng"),
    ("eng", "en"),
    ("in", "ing"),
    ("ing", "in"),
];

/// Tag priority used for `error_category` (`classify_error.priority`).
const TAG_PRIORITY: &[&str] = &[
    "en_tech_term",
    "flat_retroflex",
    "nasal_front_back",
    "n_l_confusion",
    "f_h_confusion",
    "homophone_char",
    "missing_or_extra_char",
    "tone_or_near_syllable",
    "other_mismatch",
    "punctuation_or_number",
];

fn is_han_char(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}')
}

/// `utterances._levenshtein` (code-point distance, rolling rows).
pub fn levenshtein(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    let (a, b) = if a.chars().count() < b.chars().count() {
        (b, a)
    } else {
        (a, b)
    };
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut curr = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            curr.push(
                (prev[j + 1] + 1)
                    .min(curr[j] + 1)
                    .min(prev[j] + usize::from(ca != cb)),
            );
        }
        prev = curr;
    }
    prev[prev.len() - 1]
}

/// Initial/final table lookup: `(initial, final)` for a Han character,
/// `("", "")` when absent (Python: `lazy_pinyin(...) or [""]` on a miss).
fn initial_final(c: char) -> (&'static str, &'static str) {
    static TABLE: OnceLockTable = OnceLockTable::new();
    TABLE.get().get(&(c as u32)).copied().unwrap_or(("", ""))
}

struct OnceLockTable(std::sync::OnceLock<BTreeMap<u32, (&'static str, &'static str)>>);

impl OnceLockTable {
    const fn new() -> Self {
        Self(std::sync::OnceLock::new())
    }
    fn get(&self) -> &BTreeMap<u32, (&'static str, &'static str)> {
        self.0.get_or_init(|| {
            let mut map = BTreeMap::new();
            for entry in crate::pinyin_if_table::PINYIN_IF_DATA.split(';') {
                if let Some((code, pair)) = entry.split_once(':') {
                    if let (Ok(cp), Some((init, fin))) =
                        (u32::from_str_radix(code, 16), pair.split_once(','))
                    {
                        map.insert(cp, (init, fin));
                    }
                }
            }
            map
        })
    }
}

/// `utterances._classify_han_pair`.
pub fn classify_han_pair(wrong_char: char, right_char: char) -> &'static str {
    let (init_w, fin_w) = initial_final(wrong_char);
    let (init_r, fin_r) = initial_final(right_char);
    let norm_w = first_reading(wrong_char);
    let norm_r = first_reading(right_char);

    if RETROFLEX_PAIRS.contains(&(init_w, init_r)) {
        return "flat_retroflex";
    }
    if (init_w == "n" && init_r == "l") || (init_w == "l" && init_r == "n") {
        return "n_l_confusion";
    }
    if (init_w == "f" && init_r == "h") || (init_w == "h" && init_r == "f") {
        return "f_h_confusion";
    }
    let base_fw = nasal_base(fin_w);
    let base_fr = nasal_base(fin_r);
    if !base_fw.is_empty()
        && !base_fr.is_empty()
        && NASAL_CONFUSION_PAIRS.contains(&(base_fw, base_fr))
    {
        return "nasal_front_back";
    }
    if !norm_w.is_empty() && norm_w == norm_r {
        return "homophone_char";
    }
    if (!init_w.is_empty() && init_w == init_r)
        || (!fin_w.is_empty() && fin_w == fin_r)
        || levenshtein(&norm_w, &norm_r) <= 1
    {
        return "tone_or_near_syllable";
    }
    "other_mismatch"
}

/// `lazy_pinyin(ch, style=Style.NORMAL)[0]`: the table reading, or the
/// character itself when pypinyin has no entry (its fallback).
fn first_reading(c: char) -> String {
    match crate::phonetic::table_reading(c) {
        Some(reading) => reading.to_string(),
        None => c.to_string(),
    }
}

fn nasal_base(final_: &str) -> &'static str {
    NASAL_BASES
        .iter()
        .find(|(k, _)| *k == final_)
        .map(|(_, v)| *v)
        .unwrap_or("")
}

/// `classify_error` result.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifyResult {
    pub error_category: String,
    pub error_tags: Vec<String>,
    pub wrong_span: String,
    pub right_span: String,
    pub cer: f64,
}

fn strip_punct_space(text: &str) -> String {
    text.chars()
        .filter(|c| !PUNCT_SPACE.contains(*c) && !c.is_whitespace())
        .collect()
}

fn nfkc_strip(text: &str) -> String {
    text.nfkc().collect::<String>().trim().to_string()
}

fn has_ascii_word(text: &str) -> bool {
    // `[A-Za-z]{2,}` search.
    let chars: Vec<char> = text.chars().collect();
    let mut run = 0;
    for c in chars {
        if c.is_ascii_alphabetic() {
            run += 1;
            if run >= 2 {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

/// `utterances.classify_error`: classify differences between ASR output
/// (`actual`) and reference text (`expected`).
pub fn classify_error(actual: &str, expected: &str) -> ClassifyResult {
    let actual_norm = nfkc_strip(actual);
    let expected_norm = nfkc_strip(expected);
    if actual_norm == expected_norm {
        return ClassifyResult {
            error_category: "matched".to_string(),
            error_tags: Vec::new(),
            wrong_span: String::new(),
            right_span: String::new(),
            cer: 0.0,
        };
    }

    let clean_actual = strip_punct_space(&actual_norm);
    let clean_expected = strip_punct_space(&expected_norm);
    let cer = levenshtein(&clean_actual.to_lowercase(), &clean_expected.to_lowercase()) as f64
        / max_usize(clean_expected.chars().count(), 1) as f64;

    if clean_actual.to_lowercase() == clean_expected.to_lowercase() {
        return ClassifyResult {
            error_category: "punctuation_or_number".to_string(),
            error_tags: vec!["punctuation_or_number".to_string()],
            wrong_span: actual_norm,
            right_span: expected_norm,
            cer: py_round(cer, 4),
        };
    }

    let mut tags: Vec<String> = Vec::new();
    let mut wrong_spans: Vec<String> = Vec::new();
    let mut right_spans: Vec<String> = Vec::new();

    let a: Vec<char> = actual_norm.chars().collect();
    let b: Vec<char> = expected_norm.chars().collect();
    for (tag, i1, i2, j1, j2) in get_opcodes(&a, &b) {
        if matches!(tag, DiffTag::Equal) {
            continue;
        }
        let w: String = a[i1..i2].iter().collect::<String>().trim().to_string();
        let r: String = b[j1..j2].iter().collect::<String>().trim().to_string();
        if !w.is_empty() {
            wrong_spans.push(w.clone());
        }
        if !r.is_empty() {
            right_spans.push(r.clone());
        }

        if strip_punct_space(&w).is_empty() && strip_punct_space(&r).is_empty() {
            tags.push("punctuation_or_number".to_string());
            continue;
        }
        if has_ascii_word(&r) || (has_ascii_word(&w) && !r.is_empty()) {
            tags.push("en_tech_term".to_string());
            continue;
        }
        if matches!(tag, DiffTag::Insert | DiffTag::Delete) || w.is_empty() || r.is_empty() {
            tags.push("missing_or_extra_char".to_string());
            continue;
        }
        if w.chars().count() == r.chars().count() && (w.chars().chain(r.chars()).all(is_han_char)) {
            for (wc, rc) in w.chars().zip(r.chars()) {
                if wc != rc {
                    tags.push(classify_han_pair(wc, rc).to_string());
                }
            }
            continue;
        }
        if w.chars().count() != r.chars().count() {
            // Still check if shorter/longer diff hides only missing chars vs
            // phonetic mismatch.
            tags.push("missing_or_extra_char".to_string());
            continue;
        }
        tags.push("other_mismatch".to_string());
    }

    // dict.fromkeys(tags) order-preserving dedup, else ["other_mismatch"].
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut ordered_tags: Vec<String> = Vec::new();
    for tag in tags {
        if seen.insert(tag.clone()) {
            ordered_tags.push(tag);
        }
    }
    if ordered_tags.is_empty() {
        ordered_tags.push("other_mismatch".to_string());
    }
    let primary = TAG_PRIORITY
        .iter()
        .find(|cat| ordered_tags.iter().any(|t| t == *cat))
        .map(|s| s.to_string())
        .unwrap_or_else(|| ordered_tags[0].clone());
    ClassifyResult {
        error_category: primary,
        error_tags: ordered_tags,
        wrong_span: wrong_spans
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(" / "),
        right_span: right_spans
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(" / "),
        cer: py_round(cer, 4),
    }
}

fn max_usize(a: usize, b: usize) -> usize {
    if a > b {
        a
    } else {
        b
    }
}

/// Python `round(x, digits)` via exact-value formatting.
fn py_round(value: f64, digits: usize) -> f64 {
    format!("{value:.digits$}").parse::<f64>().unwrap_or(value)
}

// ---------------------------------------------------------------------------
// difflib.SequenceMatcher port (get_opcodes only).
// ---------------------------------------------------------------------------

/// One opcode tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffTag {
    Equal,
    Replace,
    Delete,
    Insert,
}

fn chain_b(b: &[char]) -> BTreeMap<char, Vec<usize>> {
    let mut b2j: BTreeMap<char, Vec<usize>> = BTreeMap::new();
    for (i, c) in b.iter().enumerate() {
        b2j.entry(*c).or_default().push(i);
    }
    // autojunk: with isjunk=None and len(b) >= 200, characters occurring in
    // more than 1% of b are treated as junk and removed from b2j.
    if b.len() >= 200 {
        let n = b.len() / 100;
        b2j.retain(|_, idx| idx.len() <= n);
    }
    b2j
}

/// CPython `find_longest_match`. `j2len` is a per-call local in current
/// CPython (`j2len = {}` inside the method), so it must NOT carry over
/// between recursive calls: a stale carry made the right-side recursion of
/// `"abba"` vs `"aaaababa"` report a size-4 block where CPython reports
/// `(2, 6, 2)` (gate21 follow-up differential against CPython).
fn find_longest_match(
    a: &[char],
    b: &[char],
    b2j: &BTreeMap<char, Vec<usize>>,
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
) -> (usize, usize, usize) {
    let mut j2len: BTreeMap<usize, usize> = BTreeMap::new();
    let mut besti = alo;
    let mut bestj = blo;
    let mut bestsize = 0;
    let nothing: Vec<usize> = Vec::new();
    for i in alo..ahi {
        let mut newj2len: BTreeMap<usize, usize> = BTreeMap::new();
        let indices = b2j.get(&a[i]).unwrap_or(&nothing);
        for &j in indices {
            if j < blo {
                continue;
            }
            if j >= bhi {
                break;
            }
            let prev = if j == 0 { None } else { j2len.get(&(j - 1)) };
            let k = prev.copied().unwrap_or(0) + 1;
            newj2len.insert(j, k);
            if k > bestsize {
                besti = i + 1 - k;
                bestj = j + 1 - k;
                bestsize = k;
            }
        }
        j2len = newj2len;
    }
    // Extend with the common prefix.
    while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
        besti -= 1;
        bestj -= 1;
        bestsize += 1;
    }
    // Extend with the common suffix.
    while besti + bestsize < ahi
        && bestj + bestsize < bhi
        && a[besti + bestsize] == b[bestj + bestsize]
    {
        bestsize += 1;
    }
    (besti, bestj, bestsize)
}

fn get_matching_blocks(a: &[char], b: &[char]) -> Vec<(usize, usize, usize)> {
    let b2j = chain_b(b);
    let la = a.len();
    let lb = b.len();
    let mut queue = vec![(0usize, la, 0usize, lb)];
    let mut blocks: Vec<(usize, usize, usize)> = Vec::new();
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = find_longest_match(a, b, &b2j, alo, ahi, blo, bhi);
        if k > 0 {
            blocks.push((i, j, k));
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    blocks.sort();
    // Collapse adjacent equalities, then append the (la, lb, 0) sentinel —
    // CPython keeps the sentinel in the returned list.
    let mut out: Vec<(usize, usize, usize)> = Vec::new();
    let (mut i1, mut j1, mut k1) = (0usize, 0usize, 0usize);
    for (i2, j2, k2) in blocks {
        if i2 == i1 + k1 && j2 == j1 + k1 {
            k1 += k2;
        } else {
            if k1 > 0 {
                out.push((i1, j1, k1));
            }
            i1 = i2;
            j1 = j2;
            k1 = k2;
        }
    }
    if k1 > 0 {
        out.push((i1, j1, k1));
    }
    out.push((la, lb, 0));
    out
}

/// `difflib.SequenceMatcher(None, a, b).get_opcodes()`.
pub fn get_opcodes(a: &[char], b: &[char]) -> Vec<(DiffTag, usize, usize, usize, usize)> {
    let mut answer: Vec<(DiffTag, usize, usize, usize, usize)> = Vec::new();
    let (mut ia, mut ib) = (0usize, 0usize);
    for (ai, bj, size) in get_matching_blocks(a, b) {
        let tag = if ia < ai && ib < bj {
            Some(DiffTag::Replace)
        } else if ia < ai {
            Some(DiffTag::Delete)
        } else if ib < bj {
            Some(DiffTag::Insert)
        } else {
            None
        };
        if let Some(tag) = tag {
            answer.push((tag, ia, ai, ib, bj));
        }
        ia = ai + size;
        ib = bj + size;
        if size > 0 {
            answer.push((DiffTag::Equal, ai, ia, bj, ib));
        }
    }
    answer
}

// ---------------------------------------------------------------------------
// utterances._pronunciation_channels + lexicon.pronunciation*.
// ---------------------------------------------------------------------------

/// One row of `_pronunciation_channels` output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PronunciationChannel {
    pub category: String,
    pub label: String,
    pub recognized: String,
    pub reference: String,
    pub count: usize,
}

/// `utterances._pronunciation_channels(comparisons)`: aggregate per-character
/// confusion categories over (actual, reference) pairs.
pub fn pronunciation_channels(comparisons: &[(String, String)]) -> Vec<PronunciationChannel> {
    use std::collections::BTreeMap as Map;
    let mut counts: Map<(&'static str, String, String), usize> = Map::new();
    for (actual, reference) in comparisons {
        let actual = strip_punct_space(&nfkc_strip(actual));
        let reference = strip_punct_space(&nfkc_strip(reference));
        let a: Vec<char> = actual.chars().collect();
        let b: Vec<char> = reference.chars().collect();
        for (tag, i1, i2, j1, j2) in get_opcodes(&a, &b) {
            if !matches!(tag, DiffTag::Replace) || i2 - i1 != j2 - j1 {
                continue;
            }
            for (wrong, right) in a[i1..i2].iter().zip(&b[j1..j2]) {
                if !is_han_char(*wrong) || !is_han_char(*right) {
                    continue;
                }
                let category = classify_han_pair(*wrong, *right);
                if matches!(category, "homophone_char" | "other_mismatch") {
                    continue;
                }
                let heard = first_reading(*wrong).to_string();
                let expected = first_reading(*right).to_string();
                *counts.entry((category, heard, expected)).or_default() += 1;
            }
        }
    }
    // Python: sorted(counts.items(), key=lambda item: (-item[1], item[0]))
    // where item[0] is the (category, heard, expected) tuple.
    let mut rows: Vec<((&'static str, String, String), usize)> = counts.into_iter().collect();
    rows.sort_by(|x, y| {
        y.1.cmp(&x.1).then_with(|| {
            let (ac, ah, ar) = &x.0;
            let (bc, bh, br) = &y.0;
            ac.cmp(bc).then_with(|| ah.cmp(bh)).then_with(|| ar.cmp(br))
        })
    });
    rows.into_iter()
        .map(
            |((category, heard, expected), count)| PronunciationChannel {
                category: category.to_string(),
                label: ERROR_CATEGORY_LABELS
                    .iter()
                    .find(|(k, _)| *k == category)
                    .map(|(_, v)| v.to_string())
                    .unwrap_or_default(),
                recognized: heard,
                reference: expected,
                count,
            },
        )
        .collect()
}

/// `lexicon.pronunciation(word)`: NFKC + casefold + per-character readings.
/// Phrase heteronym disambiguation is a documented gap (see module notes).
pub fn pronunciation(word: &str) -> Vec<String> {
    let normalized: String = word.nfkc().collect::<String>().to_lowercase();
    han_pinyin(&normalized)
}

/// `lexicon.pronunciation_index(corrections)`: map each pronunciation of an
/// original/replacement pair to the list of replacements.
pub fn pronunciation_index(
    corrections: &BTreeMap<String, String>,
) -> BTreeMap<Vec<String>, Vec<String>> {
    let mut index: BTreeMap<Vec<String>, Vec<String>> = BTreeMap::new();
    for (original, replacement) in corrections {
        let p_original = pronunciation(original);
        let p_replacement = pronunciation(replacement);
        let same = p_replacement == p_original;
        let keys: Vec<Vec<String>> = if same {
            vec![p_original]
        } else {
            vec![p_original.clone(), p_replacement]
        };
        for key in keys {
            index.entry(key).or_default().push(replacement.clone());
        }
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levenshtein_matches_hand_cases() {
        assert_eq!(levenshtein("", ""), 0);
        assert_eq!(levenshtein("abc", "abc"), 0);
        assert_eq!(levenshtein("abc", "abd"), 1);
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("", "ab"), 2);
    }

    #[test]
    fn han_pair_classification_basics() {
        // 四(si) vs 十(shi): retroflex confusion.
        assert_eq!(classify_han_pair('四', '十'), "flat_retroflex");
        // 男(nan) vs 兰(lan): n/l.
        assert_eq!(classify_han_pair('男', '兰'), "n_l_confusion");
        // 发(fa) vs 花(hua): f/h.
        assert_eq!(classify_han_pair('发', '花'), "f_h_confusion");
        // Identical reading -> homophone.
        assert_eq!(classify_han_pair('机', '鸡'), "homophone_char");
    }

    #[test]
    fn classify_error_matched_and_punctuation() {
        let r = classify_error("你好", "你好");
        assert_eq!(r.error_category, "matched");
        assert_eq!(r.cer, 0.0);

        // Punctuation-only difference.
        let r = classify_error("你好，世界", "你好世界");
        assert_eq!(r.error_category, "punctuation_or_number");
        assert_eq!(r.error_tags, vec!["punctuation_or_number"]);
    }

    #[test]
    fn classify_error_english_term() {
        let r = classify_error("打开 redis 连接", "打开 Redis 连接");
        // casefold-equal after cleaning? "redis" vs "Redis" casefold equal ->
        // punctuation_or_number, not en_tech_term.
        assert_eq!(r.error_category, "punctuation_or_number");

        let r = classify_error("打开来路连接", "打开 Redis 连接");
        assert!(r.error_tags.contains(&"en_tech_term".to_string()));
        assert_eq!(r.error_category, "en_tech_term");
    }

    #[test]
    fn classify_error_missing_chars() {
        let r = classify_error("我去北经", "我去北京");
        // Same length, both Han -> per-char classification (经/京: jin/jing
        // near syllable or other).
        assert!(r.error_tags.iter().any(|t| t == "tone_or_near_syllable"
            || t == "other_mismatch"
            || t == "homophone_char"));
        assert_eq!(r.wrong_span, "经");
        assert_eq!(r.right_span, "京");
    }

    #[test]
    fn difflib_opcodes_match_known_cases() {
        let a: Vec<char> = "abc".chars().collect();
        let b: Vec<char> = "abd".chars().collect();
        let ops = get_opcodes(&a, &b);
        assert_eq!(
            ops,
            vec![(DiffTag::Equal, 0, 2, 0, 2), (DiffTag::Replace, 2, 3, 2, 3),]
        );

        let a: Vec<char> = "qab".chars().collect();
        let b: Vec<char> = "ab".chars().collect();
        let ops = get_opcodes(&a, &b);
        assert_eq!(
            ops,
            vec![(DiffTag::Delete, 0, 1, 0, 0), (DiffTag::Equal, 1, 3, 0, 2),]
        );

        // Empty inputs.
        assert!(get_opcodes(&[], &[]).is_empty());
        let a: Vec<char> = "x".chars().collect();
        assert_eq!(get_opcodes(&[], &a), vec![(DiffTag::Insert, 0, 0, 0, 1)]);
    }

    #[test]
    fn pronunciation_channels_counts_confusions() {
        // Measured Python ground truth: ("四十四","十四四") yields only
        // delete/insert opcodes (no same-length replace) -> no channels.
        let rows = pronunciation_channels(&[("四十四".to_string(), "十四四".to_string())]);
        assert!(rows.is_empty());
        // ("四十四","四十西") twice -> tone_or_near_syllable si/xi count 2.
        let rows = pronunciation_channels(&[
            ("四十四".to_string(), "四十西".to_string()),
            ("四十四".to_string(), "四十西".to_string()),
        ]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].category, "tone_or_near_syllable");
        assert_eq!(rows[0].recognized, "si");
        assert_eq!(rows[0].reference, "xi");
        assert_eq!(rows[0].count, 2);
    }

    #[test]
    fn classify_error_matches_measured_python_cases() {
        // Python: classify_error("四十四","十四四") ->
        // {missing_or_extra_char, wrong "四", right "四", cer 0.6667}.
        let r = classify_error("四十四", "十四四");
        assert_eq!(r.error_category, "missing_or_extra_char");
        assert_eq!(r.wrong_span, "四");
        assert_eq!(r.right_span, "四");
        assert_eq!(r.cer, 0.6667);
        // NFKC folds the fullwidth comma into the wrong span text.
        let r = classify_error("你好，世界", "你好世界");
        assert_eq!(r.wrong_span, "你好,世界");
        assert_eq!(r.right_span, "你好世界");
        // Empty actual vs "abc" -> en_tech_term, cer 1.0.
        let r = classify_error("", "abc");
        assert_eq!(r.error_category, "en_tech_term");
        assert_eq!(r.wrong_span, "");
        assert_eq!(r.right_span, "abc");
        assert_eq!(r.cer, 1.0);
    }

    #[test]
    fn pronunciation_index_maps_both_forms() {
        let mut corrections = BTreeMap::new();
        corrections.insert("心底".to_string(), "Cindy".to_string());
        let index = pronunciation_index(&corrections);
        let original_key = pronunciation("心底");
        let replacement_key = pronunciation("Cindy");
        assert!(index[&original_key].contains(&"Cindy".to_string()));
        assert!(index[&replacement_key].contains(&"Cindy".to_string()));
    }

    /// gate21 follow-up: `find_longest_match` carries `j2len` between calls
    /// and computes `besti = i + 1 - k` / `bestj = j + 1 - k` in `usize`.
    /// Pin the bound invariants on pathological repeated-character inputs so
    /// a future refactor cannot introduce an underflow silently: every block
    /// stays inside both strings, blocks are ordered and non-overlapping, and
    /// the total never exceeds the shorter string.
    #[test]
    fn matching_blocks_keep_bound_invariants_on_pathological_inputs() {
        let cases: Vec<(Vec<char>, Vec<char>)> = vec![
            (Vec::new(), Vec::new()),
            ("a".chars().collect(), Vec::new()),
            (
                "a".repeat(512).chars().collect(),
                "a".repeat(512).chars().collect(),
            ),
            (
                "a".repeat(512).chars().collect(),
                "b".repeat(512).chars().collect(),
            ),
            (
                "ab".repeat(256).chars().collect(),
                "ba".repeat(256).chars().collect(),
            ),
            (
                "aa".repeat(200).chars().collect(),
                "aaa".repeat(200).chars().collect(),
            ),
            ("abcabcabc".chars().collect(), "abcabcabc".chars().collect()),
        ];
        for (a, b) in cases {
            let blocks = get_matching_blocks(&a, &b);
            let mut previous: Option<(usize, usize, usize)> = None;
            let mut total = 0usize;
            for block in &blocks {
                let (i, j, size) = *block;
                assert!(i + size <= a.len(), "block {block:?} overruns a");
                assert!(j + size <= b.len(), "block {block:?} overruns b");
                if size > 0 {
                    total += size;
                    if let Some((pi, pj, ps)) = previous {
                        assert!(pi + ps <= i, "blocks {pi}+{ps} and {block:?} overlap");
                        let _ = pj;
                    }
                }
                previous = Some(*block);
            }
            assert!(
                total <= a.len().min(b.len()),
                "total {total} exceeds shorter string"
            );
        }
    }

    /// The largest matching block must equal the longest common substring
    /// length, checked against an O(n·m) brute force on small deterministic
    /// cases (the carried `j2len` makes this the only place a stale carry
    /// could corrupt the result).
    #[test]
    fn longest_block_equals_brute_force_longest_common_substring() {
        fn brute_longest_common_substring(a: &[char], b: &[char]) -> usize {
            let mut previous = vec![0usize; b.len() + 1];
            let mut best = 0usize;
            for i in 0..a.len() {
                let mut current = vec![0usize; b.len() + 1];
                for j in 0..b.len() {
                    if a[i] == b[j] {
                        current[j + 1] = previous[j] + 1;
                        best = best.max(current[j + 1]);
                    }
                }
                previous = current;
            }
            best
        }
        let mut seed = 0x5eedu64;
        for case in 0..80 {
            let alphabet = 2 + (case % 3);
            let length_a = 1 + (case % 9);
            let length_b = 1 + ((case * 7) % 8);
            let draw = |seed: &mut u64| -> char {
                *seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                char::from(b'a' + ((*seed >> 33) % alphabet as u64) as u8)
            };
            let mut a = String::new();
            let mut b = String::new();
            for _ in 0..length_a {
                a.push(draw(&mut seed));
            }
            for _ in 0..length_b {
                b.push(draw(&mut seed));
            }
            let ac: Vec<char> = a.chars().collect();
            let bc: Vec<char> = b.chars().collect();
            let blocks = get_matching_blocks(&ac, &bc);
            let largest = blocks.iter().map(|block| block.2).max().unwrap_or(0);

            assert_eq!(
                largest,
                brute_longest_common_substring(&ac, &bc),
                "case {case}: {a:?} vs {b:?}"
            );
        }
    }
}
