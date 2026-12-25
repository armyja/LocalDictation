//! Deterministic text formatting, ported from the Python modules
//! `local_dictation/letters.py` and `local_dictation/numbers.py`.
//!
//! * [`join`], [`join_spaced_uppercase`], [`abbreviation_pair`], [`hotwords`]
//!   join letters the model spelled one by one (`H T M L` -> `HTML`).
//! * [`to_arabic`] rewrites spoken Chinese numbers, percentages and decimal
//!   addresses into digits, with the same idiom/approximation guards.
//!
//! Parity rules followed while porting:
//!
//! * Python `re.sub` semantics: left-to-right, non-overlapping, one character
//!   advance on miss; replacement functions see the full pre-substitution text
//!   for lookahead context.
//! * Python string `in` on a `str` is *substring* membership (so `"" in s` is
//!   always true — this is why a lone `十` stays Chinese); dict membership
//!   (`run in _DIGITS`) is exact-key. Both are mirrored explicitly.
//! * Regex greedy-then-backtrack behaviour (e.g. the `SPELLED` lookahead) is
//!   reproduced by trying the longest match first and shrinking.
//! * Known quirks are mirrored, not fixed: a clock numeral that fails to
//!   parse renders as `None点` exactly like Python's f-string of `None`.
//!
//! The Rust formatter also accepts mixed Chinese/English percentage
//! suffixes and deduplicates an explicit percent sign.
//! Other deviations:
//! `casefold` is approximated by `to_lowercase` (identical for the ASCII
//! glossary and the CJK inputs), and Python `\s`/`\b` are approximated by
//! `char::is_whitespace` / ASCII word checks.

use std::collections::HashMap;

// ------------------------------------------------------------------ letters

/// Joining modes, mirroring the `mode` argument of `letters.join`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LetterMode {
    /// Change nothing unless a user-registered word matches.
    Off,
    /// Join only runs whose written form is known (glossary/mixed/extra).
    Known,
    /// Join every standalone letter run.
    Always,
}

/// Common words people say letter by letter (`letters.GLOSSARY`). The written
/// form is the canonical one.
pub const GLOSSARY: [&str; 83] = [
    "AI", "API", "APP", "ASCII", "BIOS", "CDN", "CLI", "CPU", "CSS", "CSV", "DB", "DNS", "DVD",
    "ERP", "FAQ", "FTP", "GB", "GIF", "GPU", "GUI", "HDD", "HDMI", "HTML", "HTTP", "HTTPS", "ID",
    "IDE", "IO", "IP", "IT", "JPG", "JSON", "KB", "KVM", "LAN", "LLM", "MAC", "MB", "MP3", "MP4",
    "NAT", "NDA", "OCR", "OK", "OS", "PC", "PDF", "PHP", "PNG", "PPT", "QA", "RAM", "REST", "ROM",
    "RSS", "SDK", "SEO", "SIM", "SQL", "SSD", "SSH", "SSL", "TB", "TCP", "TLS", "TV", "UI", "UML",
    "URI", "URL", "USB", "UTF", "UUID", "UX", "VPN", "VPS", "VR", "WAN", "WIFI", "XLS", "XML",
    "YAML", "ZIP",
];

/// Written forms that are not all capitals (`letters.MIXED`).
const MIXED: [(&str, &str); 8] = [
    ("wifi", "WiFi"),
    ("macos", "macOS"),
    ("github", "GitHub"),
    ("iphone", "iPhone"),
    ("ipad", "iPad"),
    ("ios", "iOS"),
    ("npm", "npm"),
    ("markdown", "Markdown"),
];

/// `dict(CANONICAL)` updated with `extra`: glossary, then mixed forms (which
/// override colliding glossary keys, e.g. wifi -> WiFi), then extra words.
fn canonical_table<'a>(extra: &'a [&'a str]) -> HashMap<String, &'a str> {
    let mut table: HashMap<String, &str> = HashMap::new();
    for word in GLOSSARY {
        table.insert(word.to_lowercase(), word);
    }
    for &(key, word) in &MIXED {
        table.insert(key.to_string(), word);
    }
    for word in extra {
        table.insert(word.to_lowercase(), word);
    }
    table
}

fn is_letter_space(c: char) -> bool {
    matches!(c, ' ' | '\t')
}

/// `(?<![A-Za-z0-9_])[A-Za-z](?:[ \t]+[A-Za-z])+(?![A-Za-z0-9_]|[ \t]+[A-Za-z][0-9_])`
/// at `start`; returns the match end. Greedy repetitions are tried longest
/// first so the lookahead backtracks exactly like Python's regex engine.
fn spelled_match(text: &[char], start: usize) -> Option<usize> {
    if start >= text.len() {
        return None;
    }
    if start > 0 {
        let prev = text[start - 1];
        if prev.is_ascii_alphanumeric() || prev == '_' {
            return None;
        }
    }
    if !text[start].is_ascii_alphabetic() {
        return None;
    }
    let mut candidates: Vec<usize> = Vec::new();
    let mut end = start + 1;
    loop {
        let mut j = end;
        while j < text.len() && is_letter_space(text[j]) {
            j += 1;
        }
        if j > end && j < text.len() && text[j].is_ascii_alphabetic() {
            end = j + 1;
            candidates.push(end);
        } else {
            break;
        }
    }
    for &candidate in candidates.iter().rev() {
        if spelled_lookahead(text, candidate) {
            return Some(candidate);
        }
    }
    None
}

/// `(?![A-Za-z0-9_]|[ \t]+[A-Za-z][0-9_])` at `end`.
fn spelled_lookahead(text: &[char], end: usize) -> bool {
    if end >= text.len() {
        return true;
    }
    let c = text[end];
    if c.is_ascii_alphanumeric() || c == '_' {
        return false;
    }
    let mut i = end;
    while i < text.len() && is_letter_space(text[i]) {
        i += 1;
    }
    // Second alternative: [ \t]+[A-Za-z][0-9_].
    if i > end
        && i + 1 < text.len()
        && text[i].is_ascii_alphabetic()
        && (text[i + 1].is_ascii_digit() || text[i + 1] == '_')
    {
        return false;
    }
    true
}

/// `(?<![A-Za-z0-9_])[A-Z](?:[ \t]+[A-Z])+(?![A-Za-z0-9_]|[ \t]+[A-Za-z])`.
fn spaced_uppercase_match(text: &[char], start: usize) -> Option<usize> {
    if start >= text.len() {
        return None;
    }
    if start > 0 {
        let prev = text[start - 1];
        if prev.is_ascii_alphanumeric() || prev == '_' {
            return None;
        }
    }
    if !text[start].is_ascii_uppercase() {
        return None;
    }
    let mut candidates: Vec<usize> = Vec::new();
    let mut end = start + 1;
    loop {
        let mut j = end;
        while j < text.len() && is_letter_space(text[j]) {
            j += 1;
        }
        if j > end && j < text.len() && text[j].is_ascii_uppercase() {
            end = j + 1;
            candidates.push(end);
        } else {
            break;
        }
    }
    for &candidate in candidates.iter().rev() {
        if spaced_uppercase_lookahead(text, candidate) {
            return Some(candidate);
        }
    }
    None
}

/// `(?![A-Za-z0-9_]|[ \t]+[A-Za-z])` at `end`.
fn spaced_uppercase_lookahead(text: &[char], end: usize) -> bool {
    if end >= text.len() {
        return true;
    }
    let c = text[end];
    if c.is_ascii_alphanumeric() || c == '_' {
        return false;
    }
    let mut i = end;
    while i < text.len() && is_letter_space(text[i]) {
        i += 1;
    }
    // Second alternative: [ \t]+[A-Za-z].
    if i > end && i < text.len() && text[i].is_ascii_alphabetic() {
        return false;
    }
    true
}

/// Join only runs of standalone uppercase letters separated by spaces
/// (`letters.join_spaced_uppercase`).
pub fn join_spaced_uppercase(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while pos < chars.len() {
        match spaced_uppercase_match(&chars, pos) {
            Some(end) => {
                out.extend(chars[pos..end].iter().filter(|c| !is_letter_space(**c)));
                pos = end;
            }
            None => {
                out.push(chars[pos]);
                pos += 1;
            }
        }
    }
    out
}

/// Whether a correction represents spelling out the same letters
/// (`letters.abbreviation_pair`).
pub fn abbreviation_pair(original: &str, replacement: &str) -> bool {
    let chars: Vec<char> = original.chars().collect();
    match spelled_match(&chars, 0) {
        Some(end) if end == chars.len() => {
            let joined: String = chars[..end]
                .iter()
                .filter(|c| !is_letter_space(**c))
                .collect();
            joined.to_lowercase() == replacement.to_lowercase()
        }
        _ => false,
    }
}

/// Join spaced single letters (`letters.join`).
///
/// Mirrors the Python keyword arguments positionally: `mode`, `extra`,
/// `registered` (casefolded key -> written form), `final` (a non-final
/// preview keeps an unfinished registered group when nothing follows it), and
/// `on_join` (called with `(original, replacement)` for every change).
pub fn join(
    text: &str,
    mode: LetterMode,
    extra: &[&str],
    registered: Option<&HashMap<&str, &str>>,
    is_final: bool,
    mut on_join: Option<&mut dyn FnMut(&str, &str)>,
) -> String {
    if text.is_empty() || (mode == LetterMode::Off && registered.is_none()) {
        return text.to_string();
    }
    let table = canonical_table(extra);
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while pos < chars.len() {
        let Some(end) = spelled_match(&chars, pos) else {
            out.push(chars[pos]);
            pos += 1;
            continue;
        };
        let original: String = chars[pos..end].iter().collect();
        let joined: String = chars[pos..end]
            .iter()
            .filter(|c| !is_letter_space(**c))
            .collect();
        let key = joined.to_lowercase();
        let result = if let Some(reg) = registered {
            if let Some(word) = reg.get(key.as_str()) {
                // The next preview can extend an unfinished group, e.g. M A -> M A S.
                if !is_final && chars[end..].iter().collect::<String>().trim().is_empty() {
                    original.clone()
                } else {
                    (*word).to_string()
                }
            } else {
                mode_replacement(mode, &table, &key, &joined, &original)
            }
        } else {
            mode_replacement(mode, &table, &key, &joined, &original)
        };
        if result != original {
            if let Some(callback) = on_join.as_deref_mut() {
                callback(&original, &result);
            }
        }
        out.push_str(&result);
        pos = end;
    }
    out
}

fn mode_replacement(
    mode: LetterMode,
    table: &HashMap<String, &str>,
    key: &str,
    joined: &str,
    original: &str,
) -> String {
    match mode {
        LetterMode::Always => joined.to_string(),
        LetterMode::Known => table
            .get(key)
            .map_or_else(|| original.to_string(), |w| (*w).to_string()),
        LetterMode::Off => original.to_string(),
    }
}

/// The glossary in the form the decoder accepts as hotwords
/// (`letters.hotwords`): sorted, deduplicated, extra words only when longer
/// than two characters.
pub fn hotwords<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut words: Vec<&str> = GLOSSARY.to_vec();
    for &word in extra {
        if word.chars().count() > 2 {
            words.push(word);
        }
    }
    words.sort();
    words.dedup();
    words
}

// ------------------------------------------------------------------ numbers

fn digit_value(c: char) -> Option<u8> {
    Some(match c {
        '〇' | '零' => 0,
        '一' => 1,
        '二' | '两' => 2,
        '三' => 3,
        '四' => 4,
        '五' => 5,
        '六' => 6,
        '七' => 7,
        '八' => 8,
        '九' => 9,
        _ => return None,
    })
}

/// Python `DIGIT`: 〇零一二三四五六七八九. Note 两 is in the `_DIGITS`
/// *dict* (so `parse` and fraction checks accept it) but NOT in the regex
/// character classes built from `DIGIT`.
fn is_digit_char(c: char) -> bool {
    matches!(
        c,
        '〇' | '零' | '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九'
    )
}

/// `[_NUMBER]`: digits plus units and sections (两 included via `_NUMBER`).
fn is_number_char(c: char) -> bool {
    is_digit_char(c) || c == '两' || matches!(c, '十' | '百' | '千' | '万' | '亿')
}

/// `[_SPOKEN_DIGITS]`: DIGIT plus the phone aliases 幺/洞 (两 not included).
fn is_spoken_char(c: char) -> bool {
    is_digit_char(c) || matches!(c, '幺' | '洞')
}

fn unit_value(c: char) -> u64 {
    match c {
        '十' => 10,
        '百' => 100,
        '千' => 1000,
        _ => 0,
    }
}

fn is_cjk(c: char) -> bool {
    ('\u{3400}'..='\u{9fff}').contains(&c)
}

/// Idioms that look like numbers but are words.
const IDIOMS: [&str; 8] = [
    "千万",
    "万万",
    "万一",
    "一一",
    "两两",
    "十万八千",
    "千千万万",
    "一五一十",
];
/// A lone 十 is a number except in these fixed phrases.
const SHI_FOLLOWERS: &str = "分足成全有之美拿";
/// A single digit becomes a number before these, because the noun makes it a count.
const MEASURES: &str = "号月日岁元米度倍斤克吨厘";
/// Decimals: allow 一点五, but not 一点零碎 (a word follows the digits).
const DECIMAL_FOLLOWERS: &str = "倍万元米度秒分斤克吨升";
/// Approximate suffixes that follow a Chinese numeral (十几秒, 一百多位, 三百来人, 十余年).
const APPROX_FOLLOWERS: &str = "几余来";
const APPROX_DUO_FOLLOWERS: &str =
    "个位人岁名家条件天年周月日号点小时分秒块元万千亿米度倍斤克吨升层栋套辆批台座次回遍句项门";

fn is_number_separator(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{3000}')
}

/// `numbers.parse`: read a Chinese numeral; `None` when not well-formed.
fn parse(text: &str) -> Option<u64> {
    if text.is_empty() {
        return None;
    }
    let mut total: u64 = 0;
    let mut section: u64 = 0;
    let mut number: u64 = 0;
    let mut seen = false;
    let mut pending_digit = false;
    for c in text.chars() {
        if let Some(digit) = digit_value(c) {
            if matches!(c, '零' | '〇') {
                number = 0;
                pending_digit = false;
                seen = true;
                continue;
            }
            if pending_digit {
                return None; // 一九二 is a digit string, not a number
            }
            number = digit as u64;
            pending_digit = true;
            seen = true;
        } else if matches!(c, '十' | '百' | '千') {
            if !pending_digit && number == 0 {
                if c != '十' {
                    return None; // 百八十 has no leading amount
                }
                number = 1;
            }
            section = section.checked_add(number * unit_value(c))?;
            number = 0;
            pending_digit = false;
            seen = true;
        } else if matches!(c, '万' | '亿') {
            let value = section.checked_add(number)?;
            if value == 0 {
                return None;
            }
            if c == '万' {
                total = total.checked_add(value.checked_mul(10_000)?)?;
            } else {
                total = total.checked_add(value)?.checked_mul(100_000_000)?;
            }
            section = 0;
            number = 0;
            pending_digit = false;
            seen = true;
        } else {
            return None;
        }
    }
    if seen {
        total.checked_add(section)?.checked_add(number)
    } else {
        None
    }
}

/// `numbers.render`: write the value back, keeping 亿 and 万 when that is how
/// people write it.
fn render(value: u64, source: &str) -> String {
    if source.contains('亿') && value >= 100_000_000 && value % 100_000_000 == 0 {
        return format!("{}亿", value / 100_000_000);
    }
    if source.contains('万') && value < 100_000_000 && value % 10_000 == 0 && value / 10_000 >= 10
    {
        return format!("{}万", value / 10_000);
    }
    value.to_string()
}

/// `numbers.digits`: read a run of digit characters digit by digit. Callers
/// guarantee every character is in the digit class (as Python's dict lookup
/// would raise otherwise).
fn digits(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        out.push(char::from(
            b'0' + digit_value(c).expect("digit-class character"),
        ));
    }
    out
}

/// `numbers.spelled_digits`: read 三零五 as 305; `None` for look-alike words.
fn spelled_digits(run: &str) -> Option<String> {
    if IDIOMS.contains(&run) {
        return None;
    }
    for pair in run.chars().collect::<Vec<char>>().windows(2) {
        if pair[0] == pair[1] && !matches!(pair[0], '零' | '〇') {
            return None; // 三三两两 is not a number
        }
    }
    Some(digits(run))
}

/// `numbers.number_text`: an Arabic reading of a Chinese numeral or decimal.
fn number_text(token: &str) -> Option<String> {
    if let Some((whole, fraction)) = token.split_once('点') {
        // Python checks `char not in _DIGITS` — the dict, which includes 两.
        if fraction.is_empty() || !fraction.chars().all(|c| digit_value(c).is_some()) {
            return None;
        }
        let value = parse(whole)?;
        return Some(format!("{}.{}", render(value, whole), digits(fraction)));
    }
    let value = parse(token)?;
    Some(render(value, token))
}

/// `numbers._keeps_measure`. Python substring semantics matter here: an
/// empty follower makes `following not in SHI_FOLLOWERS` false, so a lone 十
/// stays Chinese.
fn keeps_measure(run: &str, following: Option<char>) -> bool {
    if run == "十" {
        return match following {
            Some(c) => !SHI_FOLLOWERS.contains(c),
            None => false,
        };
    }
    if run.chars().count() == 1 && digit_value(run.chars().next().unwrap()).is_some() {
        return match following {
            Some(c) => MEASURES.contains(c),
            None => false,
        };
    }
    false
}

/// `numbers._numeral` for the match `text[start..end]`.
fn numeral_at(text: &[char], start: usize, end: usize) -> String {
    let run: String = text[start..end].iter().collect();
    let run_len = run.chars().count();
    let following = &text[end..];
    if IDIOMS.contains(&run.as_str()) {
        return run;
    }
    if start > 0 && text[start - 1] == '几' {
        return run; // 几十个人 stays Chinese, never 几10个人
    }
    if let Some(&first) = following.first() {
        if run.ends_with(|c: char| matches!(c, '十' | '百' | '千' | '万' | '亿')) {
            if APPROX_FOLLOWERS.contains(first) {
                return run; // 十几秒, 二十几岁, 三百来人, 十余年
            }
            if first == '多'
                && (run == "十"
                    || following.len() == 1
                    || APPROX_DUO_FOLLOWERS.contains(following[1]))
            {
                return run; // 十多年, 一百多位, 一千多块
            }
        }
    }
    if run_len > 1 && !run.chars().any(is_number_unit_or_section) {
        let spelled = match spelled_digits(&run) {
            Some(spelled) => spelled,
            None => return run,
        };
        let first_zero = run.chars().next().is_some_and(|c| matches!(c, '零' | '〇'));
        let last_zero = run.chars().last().is_some_and(|c| matches!(c, '零' | '〇'));
        if run_len >= 3 || first_zero || last_zero {
            return spelled;
        }
        return run; // 一二 and 三五 are usually words
    }
    let value = match parse(&run) {
        Some(value) => value,
        None => return run,
    };
    if run_len == 1 && !keeps_measure(&run, following.first().copied()) {
        return run;
    }
    render(value, &run)
}

fn is_number_unit_or_section(c: char) -> bool {
    matches!(c, '十' | '百' | '千' | '万' | '亿')
}

/// `numbers._decimal` for the match `text[start..end]`.
fn decimal_at(text: &[char], start: usize, end: usize) -> String {
    let original: String = text[start..end].iter().collect();
    let dot = start
        + text[start..end]
            .iter()
            .position(|c| *c == '点')
            .expect("点 in decimal match");
    let left: String = text[start..dot].iter().collect();
    let right: String = text[dot + 1..end].iter().collect();
    if left.chars().count() == 1 && right.chars().count() == 1 {
        if let Some(following) = text.get(end).copied() {
            if is_cjk(following) && !DECIMAL_FOLLOWERS.contains(following) {
                return original; // 一点零碎, 一点用处
            }
        }
    }
    match parse(&left) {
        None => original,
        Some(value) => format!("{}.{}", render(value, &left), digits(&right)),
    }
}

fn percent_at(text: &[char], start: usize, end: usize) -> String {
    let (from, to) = percent_number(text, start).expect("matched percentage");
    let number: String = text[from..to].iter().collect();
    let written = if text[from].is_ascii_digit() {
        Some(number)
    } else if number == "百" {
        Some("100".to_string())
    } else {
        number_text(&number)
    };
    match written {
        Some(written) => format!("{written}%"),
        None => text[start..end].iter().collect(),
    }
}

fn operator_symbol(operator: &str) -> &'static str {
    match operator {
        "加上" | "加" => "+",
        "减去" | "减" => "-",
        "乘以" | "乘" => "×",
        "除以" | "除" => "÷",
        "不等于" => "≠",
        "等于" => "=",
        _ => "",
    }
}

const MATH_OPERATORS: [&str; 10] = [
    "加上",
    "加",
    "减去",
    "减",
    "乘以",
    "乘",
    "除以",
    "除",
    "不等于",
    "等于",
];

/// One operand of a math expression: `[0-9]+(?:\.[0-9]+)?` or `[_NUMBER]+`.
fn operand_end(text: &[char], mut pos: usize) -> Option<usize> {
    if pos < text.len() && text[pos].is_ascii_digit() {
        while pos < text.len() && text[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos + 1 < text.len() && text[pos] == '.' && text[pos + 1].is_ascii_digit() {
            pos += 1;
            while pos < text.len() && text[pos].is_ascii_digit() {
                pos += 1;
            }
        }
        return Some(pos);
    }
    let start = pos;
    while pos < text.len() && is_number_char(text[pos]) {
        pos += 1;
    }
    if pos > start {
        Some(pos)
    } else {
        None
    }
}

fn matches_at(text: &[char], pos: usize, word: &str) -> bool {
    let letters: Vec<char> = word.chars().collect();
    pos + letters.len() <= text.len() && text[pos..pos + letters.len()] == letters[..]
}

/// `numbers.MATH` matcher: operands around an operator, whitespace-tolerant.
/// Python backtracks into the operator alternation, so every matching
/// alternative is tried in order until the whole match succeeds.
fn math_match(text: &[char], start: usize) -> Option<usize> {
    let left_end = operand_end(text, start)?;
    let mut pos = left_end;
    while pos < text.len() && text[pos].is_whitespace() {
        pos += 1;
    }
    for operator in MATH_OPERATORS {
        if !matches_at(text, pos, operator) {
            continue;
        }
        let mut j = pos + operator.chars().count();
        while j < text.len() && text[j].is_whitespace() {
            j += 1;
        }
        if let Some(right_end) = operand_end(text, j) {
            return Some(right_end);
        }
    }
    None
}

/// `numbers._math` for the match `text[start..end]`.
fn math_at(text: &[char], start: usize, end: usize) -> String {
    let original: String = text[start..end].iter().collect();
    let left_end = match operand_end(text, start) {
        Some(left_end) => left_end,
        None => return original,
    };
    let left: String = text[start..left_end].iter().collect();
    let mut pos = left_end;
    while pos < end && text[pos].is_whitespace() {
        pos += 1;
    }
    let operator = MATH_OPERATORS
        .iter()
        .copied()
        .find(|candidate| matches_at(text, pos, candidate));
    let Some(operator) = operator else {
        return original;
    };
    pos += operator.chars().count();
    while pos < end && text[pos].is_whitespace() {
        pos += 1;
    }
    let right_end = match operand_end(text, pos) {
        Some(right_end) => right_end,
        None => return original,
    };
    let right: String = text[pos..right_end].iter().collect();
    let convert = |token: &str| -> Option<String> {
        if (!token.is_empty() && token.chars().all(|c| c.is_ascii_digit())) || token.contains('.') {
            Some(token.to_string())
        } else {
            number_text(token)
        }
    };
    let (Some(left_value), Some(right_value)) = (convert(&left), convert(&right)) else {
        return original;
    };
    format!("{left_value}{}{right_value}", operator_symbol(operator))
}

// ---- matchers for the remaining number patterns ----

fn spoken_run_match(text: &[char], start: usize) -> Option<usize> {
    // ALIASED class is [_SPOKEN_DIGITS点]: 点 joins the run but is not a
    // digit for counting purposes.
    if start < text.len() && (is_spoken_char(text[start]) || text[start] == '点') {
        let mut end = start + 1;
        while end < text.len() && (is_spoken_char(text[end]) || text[end] == '点') {
            end += 1;
        }
        Some(end)
    } else {
        None
    }
}

fn spaced_run_match(text: &[char], start: usize) -> Option<usize> {
    // SPACED class is also [_SPOKEN_DIGITS点].
    if start >= text.len() || !(is_spoken_char(text[start]) || text[start] == '点') {
        return None;
    }
    let mut end = start + 1;
    loop {
        let mut j = end;
        while j < text.len() && is_number_separator(text[j]) {
            j += 1;
        }
        // SPACED repetitions allow zero separators (`[ \t\u3000]*`).
        if j >= end && j < text.len() && (is_spoken_char(text[j]) || text[j] == '点') {
            end = j + 1;
        } else {
            break;
        }
    }
    Some(end)
}

fn skip_number_spaces(text: &[char], mut pos: usize) -> usize {
    while text.get(pos).is_some_and(|&c| is_number_separator(c)) {
        pos += 1;
    }
    pos
}

fn percent_number(text: &[char], start: usize) -> Option<(usize, usize)> {
    let from = if text[start..].starts_with(&['百', '分', '之']) {
        skip_number_spaces(text, start + 3)
    } else {
        // With only a suffix ("五 percent"), never retry at the tail of
        // an invalid number, an address, or an approximation like 几十.
        if !is_number_char(text[start]) {
            return None;
        }
        if start > 0 {
            let prev = text[start - 1];
            if is_number_char(prev) || prev.is_ascii_digit() || matches!(prev, '几' | '点' | '.')
            {
                return None;
            }
        }
        start
    };
    let to = decimal_match(text, from).or_else(|| operand_end(text, from))?;
    Some((from, to))
}

fn percent_match(text: &[char], start: usize) -> Option<usize> {
    let (from, end) = percent_number(text, start)?;
    // A rough quantity is not a precise percentage (百分之十几).
    if matches!(text.get(end), Some('几' | '多' | '余')) {
        return None;
    }
    let suffix = skip_number_spaces(text, end);
    if matches!(text.get(suffix), Some('%' | '％')) {
        return Some(suffix + 1);
    }
    let word_end = suffix + "percent".len();
    if text.get(suffix..word_end).is_some_and(|word| {
        word.iter()
            .map(char::to_ascii_lowercase)
            .eq("percent".chars())
    }) && !text
        .get(word_end)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
    {
        return Some(word_end);
    }
    // With a Chinese prefix the suffix is optional.
    (from != start).then_some(end)
}

fn year_match(text: &[char], start: usize) -> Option<usize> {
    if start + 5 > text.len() {
        return None;
    }
    if (start..start + 4).all(|i| is_digit_char(text[i])) && text[start + 4] == '年' {
        Some(start + 5)
    } else {
        None
    }
}

fn address_match(text: &[char], start: usize) -> Option<usize> {
    let mut pos = start;
    while pos < text.len() && is_digit_char(text[pos]) {
        pos += 1;
    }
    if pos == start {
        return None;
    }
    let mut groups = 0;
    loop {
        if pos < text.len() && text[pos] == '点' {
            let mut j = pos + 1;
            while j < text.len() && is_digit_char(text[j]) {
                j += 1;
            }
            if j > pos + 1 {
                groups += 1;
                pos = j;
                continue;
            }
        }
        break;
    }
    if groups >= 2 {
        Some(pos)
    } else {
        None
    }
}

fn digit_run_match(text: &[char], start: usize) -> Option<usize> {
    if start >= text.len() || !is_digit_char(text[start]) {
        return None;
    }
    let mut end = start + 1;
    while end < text.len() && is_digit_char(text[end]) {
        end += 1;
    }
    if end - start >= 6 {
        Some(end)
    } else {
        None
    }
}

fn clock_match(text: &[char], start: usize) -> Option<usize> {
    if start >= text.len() || !is_number_char(text[start]) {
        return None;
    }
    let mut end = start;
    while end < text.len() && is_number_char(text[end]) {
        end += 1;
    }
    // NUM+ is maximal; 点 cannot be part of NUM, so no backtracking is
    // needed. The lookahead character (半/钟/整) is not consumed.
    if end < text.len()
        && text[end] == '点'
        && end + 1 < text.len()
        && matches!(text[end + 1], '半' | '钟' | '整')
    {
        Some(end + 1)
    } else {
        None
    }
}

fn decimal_match(text: &[char], start: usize) -> Option<usize> {
    if start >= text.len() || !is_number_char(text[start]) {
        return None;
    }
    let mut end = start;
    while end < text.len() && is_number_char(text[end]) {
        end += 1;
    }
    if end >= text.len() || text[end] != '点' {
        return None;
    }
    let mut j = end + 1;
    while j < text.len() && is_digit_char(text[j]) {
        j += 1;
    }
    if j > end + 1 {
        Some(j)
    } else {
        None
    }
}

fn numeral_match(text: &[char], start: usize) -> Option<usize> {
    if start >= text.len() || !is_number_char(text[start]) {
        return None;
    }
    let mut end = start;
    while end < text.len() && is_number_char(text[end]) {
        end += 1;
    }
    Some(end)
}

/// `re.sub` semantics over `text`: left-to-right, non-overlapping, one
/// character advance on miss; `apply` receives the full text and the match
/// range so replacement functions can inspect lookahead context.
fn sub_with(
    text: &[char],
    mut try_match: impl FnMut(&[char], usize) -> Option<usize>,
    mut apply: impl FnMut(&[char], usize, usize) -> String,
) -> Vec<char> {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut pos = 0;
    while pos < text.len() {
        match try_match(text, pos) {
            Some(end) if end > pos => {
                out.extend(apply(text, pos, end).chars());
                pos = end;
            }
            _ => {
                out.push(text[pos]);
                pos += 1;
            }
        }
    }
    out
}

/// `numbers._tighten`: remove the spaces the model put between digits, only
/// when the run has at least three spoken digits.
fn tighten_at(text: &[char], start: usize, end: usize) -> String {
    let run: String = text[start..end].iter().collect();
    if !run.chars().any(is_number_separator) {
        return run;
    }
    if run.chars().filter(|c| is_spoken_char(*c)).count() < 3 {
        return run;
    }
    run.chars().filter(|c| !is_number_separator(*c)).collect()
}

/// `numbers._unalias`: 幺/洞 become digits unless the run is a word (all
/// aliases with a repeated character, e.g. 幺幺, 洞幺洞).
fn unalias_at(text: &[char], start: usize, end: usize) -> String {
    let run: String = text[start..end].iter().collect();
    let spoken: Vec<char> = run.chars().filter(|c| is_spoken_char(*c)).collect();
    if spoken.len() < 2 {
        return run;
    }
    let all_aliases = spoken.iter().all(|c| matches!(c, '幺' | '洞'));
    let repeated = spoken.windows(2).any(|pair| pair[0] == pair[1]);
    if all_aliases && repeated {
        return run; // 黑洞洞, 幺幺 are words, not digits
    }
    run.chars()
        .map(|c| match c {
            '幺' => '一',
            '洞' => '零',
            other => other,
        })
        .collect()
}

fn year_at(text: &[char], start: usize, _end: usize) -> String {
    format!(
        "{}年",
        digits(&text[start..start + 4].iter().collect::<String>())
    )
}

fn address_at(text: &[char], start: usize, end: usize) -> String {
    let run: String = text[start..end].iter().collect();
    run.split('点')
        .map(digits)
        .collect::<Vec<String>>()
        .join(".")
}

fn digit_run_at(text: &[char], start: usize, end: usize) -> String {
    digits(&text[start..end].iter().collect::<String>())
}

fn clock_at(text: &[char], start: usize, end: usize) -> String {
    let number: String = text[start..end - 1].iter().collect();
    // Python renders a failing number_text as the f-string of None; mirrored.
    match number_text(&number) {
        Some(written) => format!("{written}点"),
        None => "None点".to_string(),
    }
}

/// Rewrite spoken numbers, percentages and addresses (`numbers.to_arabic`).
/// `operators` additionally rewrites + - × ÷ ≠ = expressions.
pub fn to_arabic(text: &str, operators: bool) -> String {
    if text.is_empty() {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    chars = sub_with(&chars, spaced_run_match, tighten_at);
    chars = sub_with(&chars, spoken_run_match, unalias_at);
    chars = sub_with(&chars, percent_match, percent_at);
    chars = sub_with(&chars, year_match, year_at);
    chars = sub_with(&chars, address_match, address_at);
    chars = sub_with(&chars, digit_run_match, digit_run_at);
    chars = sub_with(&chars, clock_match, clock_at);
    chars = sub_with(&chars, decimal_match, decimal_at);
    chars = sub_with(&chars, numeral_match, numeral_at);
    if operators {
        for _ in 0..8 {
            let replaced = sub_with(&chars, math_match, math_at);
            if replaced == chars {
                break;
            }
            chars = replaced;
        }
    }
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ------------------------------------------------------------- letters

    fn join_known(text: &str) -> String {
        join(text, LetterMode::Known, &[], None, true, None)
    }

    #[test]
    fn spelled_letters_are_joined() {
        assert_eq!(join_known("我用 H T M L 写页面"), "我用 HTML 写页面");
        assert_eq!(join_known("调用 A P I 返回 S N"), "调用 API 返回 S N");
        assert_eq!(join_known("打开 P D F 文件"), "打开 PDF 文件");
    }

    #[test]
    fn written_forms_keep_their_own_capitalisation() {
        assert_eq!(join_known("连接 W I F I"), "连接 WiFi");
        assert_eq!(join_known("用 G I T H U B"), "用 GitHub");
        assert_eq!(join_known("I O S"), "iOS");
    }

    #[test]
    fn unknown_runs_are_left_alone() {
        assert_eq!(join_known("X Y Z 三个未知"), "X Y Z 三个未知");
        assert_eq!(join_known("A B 选项"), "A B 选项");
    }

    #[test]
    fn always_mode_joins_every_run() {
        assert_eq!(
            join("X Y Z 三个未知", LetterMode::Always, &[], None, true, None),
            "XYZ 三个未知"
        );
        assert_eq!(
            join("A B 选项", LetterMode::Always, &[], None, true, None),
            "AB 选项"
        );
    }

    #[test]
    fn off_mode_changes_nothing_without_registration() {
        assert_eq!(
            join(
                "我用 H T M L 写页面",
                LetterMode::Off,
                &[],
                None,
                true,
                None
            ),
            "我用 H T M L 写页面"
        );
    }

    #[test]
    fn words_and_dotted_letters_are_not_touched() {
        assert_eq!(
            join_known("Please open the HTML file"),
            "Please open the HTML file"
        );
        assert_eq!(join_known("H.T.M.L"), "H.T.M.L");
    }

    #[test]
    fn lookahead_backtracking_leaves_ambiguous_runs() {
        // The trailing `C3` blocks both the greedy and the backtracked match.
        assert_eq!(join_known("A B C3"), "A B C3");
        assert_eq!(join_known("M A B3"), "M A B3");
    }

    #[test]
    fn extra_words_extend_the_table() {
        assert_eq!(
            join(
                "用 K V M 跑虚拟机",
                LetterMode::Known,
                &["KVM"],
                None,
                true,
                None
            ),
            "用 KVM 跑虚拟机"
        );
    }

    #[test]
    fn glossary_is_offered_as_hotwords() {
        let words = hotwords(&[]);
        assert!(words.contains(&"HTML"));
        assert!(words.contains(&"KVM"));
        assert!(words.iter().all(|word| word.chars().count() > 1));
        assert_eq!(words.len(), GLOSSARY.len());
        let with_extra = hotwords(&["KVM", "ab", "自定义词"]);
        assert!(with_extra.contains(&"自定义词"));
        assert!(!with_extra.contains(&"ab")); // two characters are filtered out
    }

    #[test]
    fn join_spaced_uppercase_only_touches_uppercase_runs() {
        assert_eq!(join_spaced_uppercase("M A S"), "MAS");
        assert_eq!(join_spaced_uppercase("a p i"), "a p i");
        assert_eq!(join_spaced_uppercase("O S X"), "OSX");
        assert_eq!(join_spaced_uppercase("用 H T M L 写页面"), "用 HTML 写页面");
    }

    #[test]
    fn abbreviation_pair_detects_spelled_out_letters() {
        assert!(abbreviation_pair("H T M L", "HTML"));
        assert!(abbreviation_pair("H T M L", "html"));
        assert!(abbreviation_pair("A B", "AB"));
        assert!(!abbreviation_pair("XYZ", "XYZ"));
    }

    #[test]
    fn registered_words_extend_non_final_previews_carefully() {
        let mut registered: HashMap<&str, &str> = HashMap::new();
        registered.insert("ma", "MAS");
        // Non-final preview with an empty tail: keep the unfinished group.
        assert_eq!(
            join("M A", LetterMode::Off, &[], Some(&registered), false, None),
            "M A"
        );
        // Final: replace with the registered form.
        assert_eq!(
            join("M A", LetterMode::Off, &[], Some(&registered), true, None),
            "MAS"
        );
        // Non-final with trailing text: the group is complete enough.
        assert_eq!(
            join(
                "M A S",
                LetterMode::Off,
                &[],
                Some(&registered),
                false,
                None
            ),
            "M A S"
        );
    }

    #[test]
    fn on_join_reports_every_change() {
        let mut changes: Vec<(String, String)> = Vec::new();
        let result = join(
            "我用 H T M L 写页面",
            LetterMode::Known,
            &[],
            None,
            true,
            Some(&mut |original, replacement| {
                changes.push((original.to_string(), replacement.to_string()))
            }),
        );
        assert_eq!(result, "我用 HTML 写页面");
        assert_eq!(changes, vec![("H T M L".to_string(), "HTML".to_string())]);
    }

    #[test]
    fn letter_joining_is_idempotent() {
        for text in [
            "我用 H T M L 写页面",
            "调用 A P I 返回 S N",
            "连接 W I F I",
            "X Y Z 三个未知",
            "Please open the HTML file",
        ] {
            let once = join_known(text);
            let twice = join_known(&once);
            assert_eq!(once, twice, "not idempotent for {text:?}");
        }
    }

    // ------------------------------------------------------------- numbers

    fn check(spoken: &str, written: &str) {
        assert_eq!(to_arabic(spoken, false), written, "to_arabic({spoken:?})");
    }

    #[test]
    fn whole_numbers() {
        check("一百零三", "103");
        check("三千五百", "3500");
        check("还有十五个文件", "还有15个文件");
        check("十二", "12");
    }

    #[test]
    fn large_numbers_keep_the_unit_people_use() {
        check("三千五百万元", "3500万元");
        check("十二亿", "12亿");
        check("一万二千元", "12000元");
        check("一万", "10000");
        check("十万", "10万");
        check("一亿", "1亿");
    }

    #[test]
    fn percentages() {
        check("百分之七十六", "76%");
        check("百分之百", "100%");
        check("增长了百分之七十六点五", "增长了76.5%");
    }

    #[test]
    fn every_tenth_of_a_percent_from_zero_to_one_hundred() {
        let digits = ["零", "一", "二", "三", "四", "五", "六", "七", "八", "九"];
        let tens = [
            "", "十", "二十", "三十", "四十", "五十", "六十", "七十", "八十", "九十", "一百",
        ];
        for n in 0..=1000 {
            let whole = n / 10;
            let mut spoken = format!("百分之{}", tens[whole / 10]);
            if whole == 0 || whole % 10 != 0 {
                spoken.push_str(digits[whole % 10]);
            }
            let expected = if n % 10 == 0 {
                format!("{whole}%")
            } else {
                spoken.push('点');
                spoken.push_str(digits[n % 10]);
                format!("{whole}.{}%", n % 10)
            };
            for operators in [false, true] {
                assert_eq!(to_arabic(&spoken, operators), expected, "{spoken}");
            }
        }
    }

    #[test]
    fn mixed_percentages_are_unambiguous_and_idempotent() {
        for (spoken, expected) in [
            ("有五 percent 的概率", "有5% 的概率"),
            ("五percent的样本", "5%的样本"),
            ("零点一 PERCENT", "0.1%"),
            ("百分之七点五％", "7.5%"),
            ("百分之 7.5 %", "7.5%"),
            ("百分之95", "95%"),
            ("百分之九十五 %和五％", "95%和5%"),
            ("百分之十几", "百分之十几"),
            ("五 percentile", "五 percentile"),
            ("五percentage", "五percentage"),
            ("五percent_id", "五percent_id"),
            ("五percent2", "五percent2"),
            ("几百 percent", "几百 percent"),
            ("十几秒，一百多位，七八十位", "十几秒，一百多位，七八十位"),
            ("万一，十分重要", "万一，十分重要"),
            ("百分之九十九点九的概率", "99.9%的概率"),
        ] {
            for operators in [false, true] {
                let actual = to_arabic(spoken, operators);
                assert_eq!(actual, expected, "{spoken}");
                assert_eq!(to_arabic(&actual, operators), expected, "{spoken}");
            }
        }
    }

    #[test]
    fn out_of_range_units_do_not_panic_or_wrap() {
        check("一亿一亿一亿", "一亿一亿一亿");
    }

    #[test]
    fn code_switch_percent_and_approximate_numerals_stay_safe() {
        // ASCEND-driven fixes: the optional English word is consumed only on
        // a word boundary, and approximate numerals stay Chinese.
        assert_eq!(to_arabic("百分之九十九 percent", false), "99%");
        assert_eq!(
            to_arabic("百分之九十九 percent 的几率", false),
            "99% 的几率"
        );
        assert_eq!(to_arabic("百分之九十九点五percent", false), "99.5%");
        for text in [
            "几十个人",
            "好几十个",
            "跑十几秒",
            "二十几岁",
            "一百多位",
            "一千多块",
            "三百来人",
            "十余年",
            "十多万",
        ] {
            check(text, text);
        }
    }

    #[test]
    fn addresses_and_decimals() {
        check("一九二点一六八点一点一", "192.168.1.1");
        check("二十六点五度", "26.5度");
        check("一点五倍", "1.5倍");
        check("三点五", "3.5");
        check("一点五", "1.5");
    }

    #[test]
    fn clock_times() {
        check("下午三点半开会", "下午3点半开会");
        check("明天九点钟", "明天9点钟");
        check("十点整出发", "10点整出发");
    }

    #[test]
    fn dates() {
        check("二〇二六年十月三号", "2026年10月3号");
    }

    #[test]
    fn yao_and_dong_read_as_digits() {
        check(
            "我的手机号是幺三八零零幺三八零零零",
            "我的手机号是13800138000",
        );
        check(
            "服务器地址是幺九二点幺六八点幺点幺",
            "服务器地址是192.168.1.1",
        );
        check("工号是幺零零八六", "工号是10086");
        check("幺点五倍", "1.5倍");
        check("洞幺", "01");
    }

    #[test]
    fn digits_the_model_spaced_out() {
        check("三 四 五 六 九", "34569");
        check("三四 五六 九", "34569");
        check("验证码是 三 四 五 六 九", "验证码是 34569");
        check("幺 九 二 点 幺 六 八 点 幺 点 幺", "192.168.1.1");
        check("一 二", "一 二");
        check("百 度 一 下", "百 度 一 下");
    }

    #[test]
    fn trailing_single_digit_stays_chinese() {
        check("一共五", "一共五");
        check("第 三 个", "第 三 个");
        check("还有三", "还有三");
    }

    #[test]
    fn words_with_yao_or_dong_are_left_alone() {
        for text in ["黑洞洞的天", "山洞里", "幺妹来了", "漏洞百出"] {
            check(text, text);
        }
    }

    #[test]
    fn spelled_room_numbers() {
        check("房间号是三零五", "房间号是305");
        check("一五一十说清楚", "一五一十说清楚");
        check("三三两两的人", "三三两两的人");
        check("一二线城市的差别", "一二线城市的差别");
    }

    #[test]
    fn phone_numbers() {
        check("一三八〇〇一三八〇〇〇", "13800138000");
    }

    #[test]
    fn words_that_only_look_like_numbers() {
        for text in [
            "十分重要",
            "千万小心",
            "万一失败",
            "十全十美",
            "两个人",
            "一点事",
            "一点零碎",
            "三分之二的进度",
            "百八十块",
            "三三两两",
        ] {
            check(text, text);
        }
    }

    #[test]
    fn operators_are_opt_in() {
        assert_eq!(to_arabic("一百加三等于一百零三", false), "100加三等于103");
        assert_eq!(to_arabic("一百加三等于一百零三", true), "100+3=103");
    }

    #[test]
    fn expressions() {
        let math = [
            "三乘二等于六",
            "十除以二等于五",
            "一百加上三十",
            "二十三减七不等于十六",
        ];
        let written = ["3×2=6", "10÷2=5", "100+30", "23-7≠16"];
        for (spoken, expected) in math.iter().zip(written.iter()) {
            assert_eq!(to_arabic(spoken, true), *expected);
        }
    }

    #[test]
    fn operator_needs_numbers_on_both_sides() {
        assert_eq!(to_arabic("减去十二", true), "减去12");
        assert_eq!(to_arabic("三个人加两个人", true), "三个人加两个人");
        assert_eq!(to_arabic("我加上一句", true), "我加上一句");
    }

    #[test]
    fn empty_and_foreign_text_pass_through() {
        assert_eq!(to_arabic("", false), "");
        assert_eq!(to_arabic("hello", true), "hello");
    }

    /// Differential check against the Python modules: set `LD_FUZZ_JSONL` to
    /// a JSONL file with `{input, plain, ops}` produced by
    /// `local_dictation/numbers.py` and every line must match exactly.
    #[test]
    fn fuzz_against_python_when_corpus_is_provided() {
        let Ok(path) = std::env::var("LD_FUZZ_JSONL") else {
            eprintln!("LD_FUZZ_JSONL not set; skipping differential fuzz");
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
            let plain = value["plain"].as_str().expect("plain string");
            let ops = value["ops"].as_str().expect("ops string");
            assert_eq!(to_arabic(input, false), plain, "line {index}: {input:?}");
            assert_eq!(
                to_arabic(input, true),
                ops,
                "line {index} (operators): {input:?}"
            );
            checked += 1;
        }
        assert!(checked > 0, "corpus {path} was empty");
        eprintln!("checked {checked} differential samples");
    }

    /// Differential check for the letters side: `LD_LETTERS_FUZZ_JSONL` points
    /// at JSONL with `{input, known, always, off, upper, abbrev_html}` produced
    /// by `local_dictation/letters.py`.
    #[test]
    fn letters_fuzz_against_python_when_corpus_is_provided() {
        let Ok(path) = std::env::var("LD_LETTERS_FUZZ_JSONL") else {
            eprintln!("LD_LETTERS_FUZZ_JSONL not set; skipping letters fuzz");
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
            let known = join(input, LetterMode::Known, &[], None, true, None);
            assert_eq!(
                known,
                value["known"].as_str().expect("known"),
                "line {index}: {input:?}"
            );
            let always = join(input, LetterMode::Always, &[], None, true, None);
            assert_eq!(
                always,
                value["always"].as_str().expect("always"),
                "line {index}: {input:?}"
            );
            let off = join(input, LetterMode::Off, &[], None, true, None);
            assert_eq!(
                off,
                value["off"].as_str().expect("off"),
                "line {index}: {input:?}"
            );
            let upper = join_spaced_uppercase(input);
            assert_eq!(
                upper,
                value["upper"].as_str().expect("upper"),
                "line {index}: {input:?}"
            );
            let abbrev = abbreviation_pair(input, "HTML");
            assert_eq!(
                abbrev,
                value["abbrev_html"].as_bool().expect("abbrev"),
                "line {index}: {input:?}"
            );
            checked += 1;
        }
        assert!(checked > 0, "corpus {path} was empty");
        eprintln!("checked {checked} letters differential samples");
    }

    #[test]
    fn python_parity_edge_cases() {
        // Verified against the Python module on 2026-12-08; these document
        // behaviour that looks surprising but is intentional or a known quirk.
        check("一二三点半", "None点半"); // f-string of None, mirrored
        check("百分之百分之", "100%分之");
        check("十十", "20");
        check("百分之点五", "百分之点五"); // NUMBER+ needs a character first
        check("百分之", "百分之");
        check("幺幺洞洞", "幺幺洞洞"); // all aliases + repeats = word
        check("洞洞", "洞洞");
        check("幺", "幺");
        check("百万", "百万"); // parse fails without a leading amount
        check("十", "十"); // lone 十 stays Chinese (empty follower)
        check("五", "五");
        check("百", "百");
        check("零点五", "0.5");
        check("三点十四", "三点14");
        check("十一点钟", "11点钟");
        check("二十三点", "23点");
        check("幺洞", "10");
        check("一 二 三", "123");
        check("九 八 七 六 五", "98765");
        // Full-width digits are not ASCII, so MATH never fires on them.
        check("１２３加１", "１２３加１");
        assert_eq!(to_arabic("１２３加１", true), "１２３加１");
        assert_eq!(to_arabic("百分之九十九percent", false), "99%");
        assert_eq!(to_arabic("百分之九十九Percent", false), "99%");
    }

    #[test]
    fn rewriting_is_idempotent_and_content_safe() {
        let corpus = [
            "一百零三",
            "百分之七十六点五",
            "一九二点一六八点一点一",
            "下午三点半开会",
            "二〇二六年十月三号",
            "幺三八零零幺三八零零零",
            "三 四 五 六 九",
            "房间号是三零五",
            "三乘二等于六",
            "一二三点半",
            "百分之百分之",
            "十十",
            "hello world 一二三",
            "😀 一二三 🎉",
            "",
            "百分之九十九 percent 的几率",
        ];
        for text in corpus {
            let once = to_arabic(text, true);
            let twice = to_arabic(&once, true);
            assert_eq!(once, twice, "not idempotent for {text:?}");
            let once_known = to_arabic(text, false);
            assert_eq!(
                once_known,
                to_arabic(&once_known, false),
                "not idempotent (no operators) {text:?}"
            );
        }
    }
}
