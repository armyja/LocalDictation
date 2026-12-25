//! A tiny contextual classifier behind a deletion-only decoder. It sees the
//! surroundings of a correction, never the two values or any earlier session.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

const CUES: [&str; 4] = ["不对", "说错了", "口误", "更正一下"];
const GAP: &[char] = &['，', ',', '。', ' ', '…'];
const NUM: &str = "0123456789零〇一二三四五六七八九十百千万亿两";
const TO: &[&str] = &[
    "收件人是",
    "负责人是",
    "抄送给",
    "发给",
    "交给",
    "转给",
    "通知",
    "告诉",
    "联系",
];

/// Mirror scripts/train_speech_repair.py. Quantized log odds, not a measure
/// of correctness on real dictation. Low margins keep the full source text.
fn accepts(before: &str, cue: &str, after: &str) -> bool {
    static WEIGHTS: OnceLock<BTreeMap<String, i16>> = OnceLock::new();
    let weights = WEIGHTS.get_or_init(|| {
        serde_json::from_str(include_str!("repair_weights.json"))
            .expect("embedded retraction weights")
    });
    let mut features = BTreeSet::from([String::from("bias"), format!("M{cue}")]);
    let mut left: Vec<_> = before.chars().rev().take(12).collect();
    left.reverse();
    let right: Vec<_> = after.chars().take(12).collect();
    for (side, chars) in [('L', left), ('R', right)] {
        for c in &chars {
            features.insert(format!("{side}{c}"));
        }
        for pair in chars.windows(2) {
            features.insert(format!("{side}{}{}", pair[0], pair[1]));
        }
    }
    features
        .iter()
        .filter_map(|key| weights.get(key))
        .map(|v| i32::from(*v))
        .sum::<i32>()
        >= 2200
}

#[derive(PartialEq, Eq, Debug, Clone, Copy)]
enum Slot {
    Money(&'static str),
    Percent,
    Week,
    Day,
    Date(bool),
    Clock(bool),
    Person(&'static str),
    City,
}

fn number(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| NUM.contains(c))
}

fn decimal(s: &str) -> bool {
    number(s)
        || s.split_once(['.', '点'])
            .is_some_and(|(l, r)| number(l) && number(r))
}

fn name(s: &str) -> bool {
    let mut letters = s.chars();
    let Some(first) = letters.next() else {
        return false;
    };
    if first.is_ascii_uppercase() {
        return (2..=18).contains(&s.len()) && letters.all(|c| c.is_ascii_alphabetic());
    }
    "小老赵钱孙李周吴郑王冯陈褚卫蒋沈韩杨朱秦许何吕张孔曹严金魏陶姜谢林罗马胡郭刘徐董黄杜袁唐叶丁宋萧顾高包彭陆江蔡梁邓苏肖田程方于曾范".contains(first)
        && (2..=3).contains(&s.chars().count())
        && letters.all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)
            && !"和或也并与及再呢吧吗还要去都的给在到".contains(c))
}

fn slot(s: &str, role: Option<&'static str>) -> Option<Slot> {
    if let Some(verb) = role {
        return name(s).then_some(Slot::Person(verb));
    }
    for unit in ["元", "块钱", "块", "美元", "欧元"] {
        if s.strip_suffix(unit).is_some_and(decimal) {
            return Some(Slot::Money(unit));
        }
    }
    if s.strip_suffix(['%', '％'])
        .or_else(|| s.strip_prefix("百分之"))
        .is_some_and(decimal)
    {
        return Some(Slot::Percent);
    }
    if ["周", "星期", "礼拜"].iter().any(|p| {
        s.strip_prefix(p)
            .is_some_and(|n| n.chars().count() == 1 && "一二三四五六日天1234567".contains(n))
    }) {
        return Some(Slot::Week);
    }
    if matches!(s, "今天" | "明天" | "后天" | "大后天" | "昨天") {
        return Some(Slot::Day);
    }
    if let Some(date) = s.strip_suffix(['号', '日']) {
        let (year, md) = match date.split_once('年') {
            Some((y, md)) if number(y) => (true, md),
            Some(_) => return None,
            None => (false, date),
        };
        if md
            .split_once('月')
            .is_some_and(|(m, d)| number(m) && number(d))
        {
            return Some(Slot::Date(year));
        }
    }
    let period = ["上午", "下午", "晚上", "凌晨", "中午", "早上", "傍晚"]
        .into_iter()
        .find_map(|p| s.strip_prefix(p));
    let time = period.unwrap_or(s);
    if time.split_once('点').is_some_and(|(h, m)| {
        number(h) && (m.is_empty() || m == "半" || m.strip_suffix('分').is_some_and(number))
    }) || time
        .split_once([':', '：'])
        .is_some_and(|(h, m)| number(h) && number(m) && m.len() == 2)
    {
        return Some(Slot::Clock(period.is_some()));
    }
    matches!(
        s,
        "北京"
            | "上海"
            | "广州"
            | "深圳"
            | "杭州"
            | "成都"
            | "重庆"
            | "南京"
            | "苏州"
            | "武汉"
            | "西安"
            | "天津"
    )
    .then_some(Slot::City)
}

fn marker(s: &str) -> Option<(usize, &'static str)> {
    CUES.into_iter()
        .filter_map(|c| s.find(c).map(|i| (i, c)))
        .min_by_key(|v| v.0)
}

fn unsafe_context(text: &str) -> bool {
    text.contains([
        '?', '？', '“', '”', '「', '」', '‘', '’', '"', '《', '》', '（', '）', '(', ')', '/',
        '\\', '@', '=', '\u{60}', '+', '-', '~', '～', '—', '、',
    ]) || text.chars().any(char::is_control)
        || text
            .replace("不对", "")
            .contains(['不', '没', '否', '别', '勿', '未', '非'])
        || [
            "禁止",
            "取消",
            "反对",
            "逐字",
            "保持原样",
            "原封不动",
            "原话",
            "可能是",
            "或者",
            "还是",
            "如果说",
            "假设",
            "举例",
            "原文",
            "示例",
        ]
        .iter()
        .any(|s| text.contains(s))
}

fn trim_cue<'a>(s: &'a str, choices: &[&str], left: bool) -> &'a str {
    let trim = |t: &'a str| {
        if left {
            t.trim_end_matches(GAP)
        } else {
            t.trim_start_matches(GAP)
        }
    };
    let s = trim(s);
    for &word in choices {
        let rest = if left {
            s.strip_suffix(word)
        } else {
            s.strip_prefix(word)
        };
        if let Some(t) = rest {
            return trim(t);
        }
    }
    s
}

type Classifier = fn(&str, &str, &str) -> bool;
fn repair_once(s: &str, at: usize, cue: &str, accept: Classifier) -> Option<String> {
    let fillers: &[&str] = if cue == "说错了" {
        &["哦", "啊", "呃", "嗯", "我"]
    } else {
        &["哦", "啊", "呃", "嗯"]
    };
    let left = trim_cue(&s[..at], fillers, true);
    let mut right = trim_cue(
        &s[at + cue.len()..],
        &[
            "应该改成",
            "应该是",
            "改成",
            "改为",
            "改到",
            "换成",
            "换到",
            "是",
        ],
        false,
    );
    let (index, kind) = left
        .char_indices()
        .rev()
        .take(20)
        .filter_map(|(start, _)| {
            let prefix = &left[..start];
            let role = TO.iter().copied().find(|v| prefix.trim_end().ends_with(v));
            slot(&left[start..], role)
                .or_else(|| slot(&left[start..], None))
                .map(|v| (start, v))
        })
        .last()?;
    let before = &left[..index];
    // A suffix of an amount, a range or a date must never pass as a complete value.
    if before.ends_with(|c: char| NUM.contains(c) || "年月点:：.¥￥$到至和或及与".contains(c))
        && !before.ends_with("改到")
        && !before.ends_with("定到")
    {
        return None;
    }
    if before.ends_with([',', '，', ' '])
        && before
            .trim_end_matches([',', '，', ' '])
            .ends_with(|c: char| NUM.contains(c))
    {
        return None;
    }
    if [
        "超过", "最多", "至少", "大于", "小于", "如果", "除非", "要是", "只要", "只限",
    ]
    .iter()
    .any(|k| before.contains(k))
    {
        return None;
    }
    let role = if let Slot::Person(verb) = kind {
        right = right.strip_prefix(verb).unwrap_or(right);
        Some(verb)
    } else {
        None
    };
    let end = right
        .char_indices()
        .map(|(i, c)| i + c.len_utf8())
        .take(20)
        .filter(|&i| slot(&right[..i], role) == Some(kind))
        .last()?;
    let after = &right[end..];
    // Spoken thousands lose punctuation ("1,300" and "1300" sound alike).
    // A bare objection is not enough to retract either large money value.
    // Require explicit replacement intent or a first-person correction.
    if matches!(kind, Slot::Money(_))
        && cue == "不对"
        && [&left[index..], &right[..end]].iter().any(|v| {
            v.contains(['千', '万', '亿'])
                || v.split(['.', '点'])
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| c.is_ascii_digit())
                    .count()
                    >= 4
        })
    {
        let link = s[at + cue.len()..].trim_start_matches(GAP);
        if !["改成", "改为", "应该改成", "换成"]
            .iter()
            .any(|w| link.starts_with(w))
        {
            return None;
        }
    }
    if left[index..] == right[..end]
        || after.starts_with(|c: char| NUM.contains(c) || "年月点分:：%％".contains(c))
        || (after.starts_with([',', '，'])
            && after
                .trim_start_matches([',', '，'])
                .starts_with(|c: char| c.is_ascii_digit()))
        || after.starts_with('.') && after[1..].starts_with(|c: char| c.is_ascii_digit())
        || [
            "以上",
            "以下",
            "以内",
            "以外",
            "左右还是",
            "到",
            "至",
            "和",
            "或",
            "也不",
            "也错",
            "哪",
            "都",
            "吗",
        ]
        .iter()
        .any(|v| after.starts_with(v))
        || matches!(kind, Slot::Person(_))
            && !after.is_empty()
            && !after.starts_with(['，', '。', '！', ',', ' ', '!', '.'])
        // A following cue is evaluated on its own, including its replacement.
        // The whole edit still fails if any later retraction is ambiguous.
        || !accept(before, cue, marker(after).map_or(after, |(i,_)| &after[..i]))
    {
        return None;
    }
    // Only one contiguous span is removed, including the cue. The new
    // value and every unrelated byte on either side are copied verbatim.
    Some(format!("{before}{right}"))
}

fn suggest(text: &str) -> Option<String> {
    decode(text, accepts)
}

fn decode(text: &str, accept: Classifier) -> Option<String> {
    if text.len() > 1024 || text.chars().count() > 256 || unsafe_context(text) {
        return None;
    }
    if marker(text).is_none() {
        for pronoun in ["我们", "我", "你们", "你"] {
            if let Some(tail) = text
                .strip_prefix(pronoun)
                .map(|v| v.trim_start_matches(['，', ',', ' ']))
            {
                if let Some(rest) = tail.strip_prefix(pronoun) {
                    if rest.starts_with([
                        '想', '打', '要', '明', '准', '去', '先', '来', '需', '可', '会',
                    ]) && accept("", "重复", rest)
                    {
                        return Some(tail.into());
                    }
                }
            }
        }
        return None;
    }
    let mut out = text.to_owned();
    for _ in 0..3 {
        let (at, cue) = marker(&out)?;
        out = repair_once(&out, at, cue, accept)?;
        if marker(&out).is_none() {
            return Some(out);
        }
    }
    None
}

#[derive(Default, Debug, PartialEq)]
pub(super) enum Decision {
    #[default]
    Unchanged,
    Preserve,
    Remove(String),
}

pub(super) fn decide(enabled: bool, raw: &str, text: &str) -> Decision {
    if !enabled {
        return Decision::Unchanged;
    }
    // Do not delegate uncertain corrections or negation to a punctuation
    // model. A comma can reverse an instruction even with identical words.
    if raw.len() > 1024 || text.len() > 1024 || unsafe_context(raw) || unsafe_context(text) {
        return Decision::Preserve;
    }
    if let Some(clean) = suggest(text) {
        return Decision::Remove(clean);
    }
    if marker(raw).is_some() || marker(text).is_some() {
        Decision::Preserve
    } else {
        Decision::Unchanged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_edits_only_remove_retracted_material() {
        for (input, expected) in [
            ("我们我们明天开会。", "我们明天开会。"),
            ("我，我想先确认。", "我想先确认。"),
            ("预算三百元，哦不对，改为五百元。", "预算五百元。"),
            ("费用是280.50元，我说错了，是320.60元。", "费用是320.60元。"),
            ("订在周三不对周四开会", "订在周四开会"),
            ("时间是3月8号，口误，3月9号。", "时间是3月9号。"),
            ("明天十一点，哦不对，改到十点半开会。", "明天十点半开会。"),
            ("发给张三，不对，发给李四。", "发给李四。"),
            ("通知王明，说错了，应该是陈平。", "通知陈平。"),
            ("费用300元，口误，400元，不对，450元。", "费用450元。"),
            ("折扣百分之二十，不对，是百分之三十。", "折扣百分之三十。"),
        ] {
            assert_eq!(suggest(input).as_deref(), Some(expected), "{input}");
            assert!(suggest(expected).is_none());
        }
    }

    #[test]
    fn retain_negation_conditions_ranges_quotes_and_uncertain_revisions() {
        for input in [
            "别发给王五，不对，是李四。",
            "我不想改到周四，不对，周五。",
            "不要取消今天的会议。",
            "如果预算是500元，不对，600元就告诉我。",
            "请明天上午十点交给张三，下午三点再发给李四。",
            "他说周三，不对，周五。",
            "十元不对，二十元也不对。",
            "“周三，不对，是周四”写两次。",
            "周一，不对，是周二吗",
            "周三不对称",
            "从100元到200元，不对，300元。",
            "2,000元，不对，3,000元。",
            "预算200元，不对，500美元。",
            "最多五十元，不对，八十元",
            "时间是十点，不对，是十一月。",
            "发给刘洋和王五，不对，发给张三。",
            "发给王明，不对，是李四和小刘。",
            "发给李四，不对，是王五，口误，我们再考虑。",
            "周一，不对，周二，不对，周三，不对，周四，不对，周五。",
            "今天会议预算1000元，张三承担300元。",
            "我我爱你",
            "请保留原文，周一不对周三。",
            "https://test.invalid/周三，不对周四",
            "周三，不对，周四\n开会。",
        ] {
            assert_eq!(suggest(input), None, "{input}");
        }
    }

    #[test]
    fn authored_cases_measure_whole_sentences_and_false_edits() {
        for (model, judge) in [
            (false, (|_: &str, _: &str, _: &str| true) as Classifier),
            (true, accepts as Classifier),
        ] {
            let (mut ok, mut positives, mut wrong, mut negatives, mut over) = (0, 0, 0, 0, 0);
            for (i, row) in include_str!("repair/cases.tsv").lines().enumerate() {
                if row.starts_with('#') {
                    continue;
                }
                let cols: Vec<_> = row.split('\t').collect();
                assert_eq!(cols.len(), 3);
                let (input, expected) = (cols[1], cols[2]);
                let edit = decode(input, judge);
                if expected == "=" {
                    negatives += 1;
                    if edit.is_some() {
                        over += 1;
                        eprintln!("unwanted_edit row={} group={}", i + 1, cols[0]);
                    }
                } else {
                    positives += 1;
                    if edit.as_deref() == Some(expected) {
                        ok += 1;
                    } else {
                        wrong += usize::from(edit.is_some());
                        eprintln!(
                            "miss row={} group={} edited={}",
                            i + 1,
                            cols[0],
                            edit.is_some()
                        );
                    }
                }
            }
            eprintln!("retraction_model={model} correct={ok}/{positives} incorrect={wrong} false_edit={over}/{negatives}");
            if model {
                assert_eq!((over, wrong), (0, 0));
                assert!(ok >= 25);
                assert_eq!((positives, negatives), (26, 52));
            }
        }
    }

    #[test]
    fn grouped_and_spoken_money_need_explicit_replacement() {
        for original in [
            "金额1500元，不对，1600元。",
            "金额一千五百元，不对，一千六百元。",
            "费用900元不对1000元",
        ] {
            assert_eq!(suggest(original), None);
        }
        assert_eq!(
            suggest("费用1500元，不对，改为1600元。").as_deref(),
            Some("费用1600元。")
        );
        assert_eq!(
            suggest("发给 Alice，口误，是 Helen。").as_deref(),
            Some("发给 Helen。")
        );
        assert_eq!(
            decide(false, "周一不对周五", "周一不对周五"),
            Decision::Unchanged
        );
        assert_eq!(decide(true, "千万别去", "周一不对周五"), Decision::Preserve);
    }

    #[test]
    fn learned_context_can_veto_an_otherwise_identical_pair() {
        assert!(accepts("安排在", "不对", "开会"));
        assert!(!accepts("他觉得安排在", "不对", "开会"));
        assert!(!accepts("安排在", "不对", "怎么理解"));
        assert_eq!(suggest("他觉得安排在周一，不对，周二开会。"), None);
    }
}
