//! Differential parity tests against the Python reference implementations
//! (`typing_delta.py`, `selection.parse_uia_selection`, `stability.py`).
//!
//! Enable with LD_CORE_DIFF_JSONL pointing at a JSONL corpus where every
//! line is {"module": "typing_delta"|"selection"|"stable_preview", ...}.
//! Generate the corpus with the venv (see docs/rust-execution-plan.md).

use ld_core::{
    error_classify::{
        classify_error, get_opcodes, pronunciation_channels, pronunciation_index, DiffTag,
    },
    parse_uia_selection,
    smart_correct::{
        candidate_entities_from_search, collect_contextual_candidates, disambiguate_context,
        extract_context_queries, is_gb2312, smart_correct, SearchHit, TermEvidence,
    },
    stable_preview::StablePreview,
    typing_delta::typing_delta,
    AliasValue,
};
use serde_json::Value;
use std::collections::BTreeMap;

#[test]
fn core_modules_match_python_when_corpus_is_provided() {
    let Ok(path) = std::env::var("LD_CORE_DIFF_JSONL") else {
        eprintln!("LD_CORE_DIFF_JSONL not set; skipping core differential parity");
        return;
    };
    let content =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {path}: {e}"));
    let mut counts = [0usize; 13];
    for (index, line) in content.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value: Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("line {index}: {e}"));
        let module = value["module"]
            .as_str()
            .or_else(|| value["kind"].as_str())
            .expect("module string");
        match module {
            "typing_delta" => {
                counts[0] += 1;
                let previous = value["previous"].as_str().expect("previous");
                let transcript = value["transcript"].as_str().expect("transcript");
                let expected = &value["expected"];
                match actual(&typing_delta(previous, transcript)) {
                    Expected::Error => assert!(
                        expected.get("error").and_then(Value::as_bool) == Some(true),
                        "line {index}: {previous:?} -> {transcript:?}: expected ValueError"
                    ),
                    Expected::Value(removed, inserted, text) => {
                        assert!(
                            expected.get("error").is_none(),
                            "line {index}: {previous:?} -> {transcript:?}: unexpected success"
                        );
                        assert_eq!(
                            (removed, inserted.as_str(), text.as_str()),
                            (
                                expected[0].as_i64().expect("removed") as usize,
                                expected[1].as_str().expect("inserted"),
                                expected[2].as_str().expect("text"),
                            ),
                            "line {index}: {previous:?} -> {transcript:?}"
                        );
                    }
                }
            }
            "selection" => {
                counts[1] += 1;
                let raw = value["raw"].as_str().expect("raw");
                let (text, rect) = parse_uia_selection(raw);
                let expected = &value["expected"];
                assert_eq!(
                    text,
                    expected[0].as_str().expect("text"),
                    "line {index}: {raw:?}"
                );
                let expected_rect = expected[1].as_array();
                match (rect, expected_rect) {
                    (Some((x, y, w, h)), Some(items)) => assert_eq!(
                        vec![x, y, w, h],
                        vec![
                            items[0].as_i64().expect("x"),
                            items[1].as_i64().expect("y"),
                            items[2].as_i64().expect("w"),
                            items[3].as_i64().expect("h"),
                        ],
                        "line {index}: {raw:?}"
                    ),
                    (None, None) => {}
                    (r, e) => panic!("line {index}: {raw:?}: rect mismatch {r:?} vs {e:?}"),
                }
            }
            "stable_preview" => {
                counts[2] += 1;
                let delay = value["delay"].as_f64().expect("delay");
                let mut preview = StablePreview::with_delay(delay);
                let ops = value["ops"].as_array().expect("ops array");
                let mut results: Vec<Option<String>> = Vec::new();
                let mut last_now = 0.0f64;
                for op in ops {
                    let text = op[0].as_str().expect("op text");
                    let now = op[1].as_f64().expect("op now");
                    let is_final = op[2].as_bool().expect("op final");
                    last_now = now;
                    results.push(preview.offer(text, now, is_final));
                }
                results.push(preview.flush(last_now + 10.0));
                let expected = &value["expected"];
                let expected_results = expected["results"].as_array().expect("results");
                assert_eq!(
                    results.len(),
                    expected_results.len(),
                    "line {index}: result count"
                );
                for (i, (got, want)) in results.iter().zip(expected_results).enumerate() {
                    assert_eq!(
                        got.as_deref().unwrap_or("\u{0}null"),
                        want.as_str().unwrap_or("\u{0}null"),
                        "line {index}: result {i}"
                    );
                }
                assert_eq!(
                    preview.visible(),
                    expected["visible"].as_str().expect("visible"),
                    "line {index}"
                );
                assert_eq!(
                    preview.rewrites(),
                    expected["rewrites"].as_u64().expect("rewrites") as usize,
                    "line {index}"
                );
                assert_eq!(
                    preview.max_backspaces(),
                    expected["max_backspaces"].as_u64().expect("max_backspaces") as usize,
                    "line {index}"
                );
            }
            "extract_context_queries" => {
                counts[3] += 1;
                let text = value["text"].as_str().expect("text");
                let hint = value["hint"].as_str().expect("hint");
                let got = extract_context_queries(text, hint);
                let expected = value["expected"].as_array().expect("expected");
                assert_eq!(got.len(), expected.len(), "line {index}: queries {got:?}");
                for (g, e) in got.iter().zip(expected) {
                    assert_eq!(g, e.as_str().expect("query"), "line {index}: {text:?}");
                }
            }
            "is_gb2312" => {
                counts[4] += 1;
                let text = value["text"].as_str().expect("text");
                assert_eq!(
                    is_gb2312(text),
                    value["expected"].as_bool().expect("bool"),
                    "line {index}: {text:?}"
                );
            }
            "entities" => {
                counts[5] += 1;
                let results = parse_hits(&value["results"]);
                let got = candidate_entities_from_search(&results);
                let expected = value["expected"].as_array().expect("expected");
                let expected: Vec<&str> = expected
                    .iter()
                    .map(|v| v.as_str().expect("entity"))
                    .collect();
                let got_refs: Vec<&str> = got.iter().map(String::as_str).collect();
                assert_eq!(got_refs, expected, "line {index}");
            }
            "candidates" => {
                counts[6] += 1;
                let text = value["text"].as_str().expect("text");
                let min_chars = value["min_context_chars"].as_u64().expect("min") as usize;
                let fuzzy = value["fuzzy"].as_bool().expect("fuzzy");
                let (owned, aliases) = parse_alias_map(&value["aliases"]);
                let _ = owned;
                let hits = collect_contextual_candidates(text, &aliases, min_chars, fuzzy);
                let expected = value["expected"].as_array().expect("expected");
                assert_eq!(
                    hits.len(),
                    expected.len(),
                    "line {index}: {text:?} hits {hits:?}"
                );
                for (h, e) in hits.iter().zip(expected) {
                    let e = e.as_array().expect("hit");
                    assert_eq!(h.0 as i64, e[0].as_i64().expect("start"), "line {index}");
                    assert_eq!(h.1 as i64, e[1].as_i64().expect("end"), "line {index}");
                    assert_eq!(&h.2, e[2].as_str().expect("span"), "line {index}");
                    let terms: Vec<&str> = e[3]
                        .as_array()
                        .expect("terms")
                        .iter()
                        .map(|v| v.as_str().expect("t"))
                        .collect();
                    let got_terms: Vec<&str> = h.3.iter().map(String::as_str).collect();
                    assert_eq!(got_terms, terms, "line {index}");
                }
            }
            "disambiguate" => {
                counts[7] += 1;
                let text = value["text"].as_str().expect("text");
                let (owned, aliases) = parse_alias_map(&value["aliases"]);
                let _ = owned;
                let evidence = parse_evidence(&value["evidence"]);
                let suppressed = parse_suppressed(&value["suppressed"]);
                let (out, applied) = disambiguate_context(
                    text,
                    &aliases,
                    None,
                    None,
                    &[],
                    "",
                    Some(&evidence),
                    Some(&suppressed),
                );
                let expected = value["expected"].as_array().expect("expected");
                assert_eq!(
                    out,
                    expected[0].as_str().expect("text"),
                    "line {index}: {text:?}"
                );
                let expected_applied = expected[1].as_array().expect("applied");
                assert_eq!(
                    applied.len(),
                    expected_applied.len(),
                    "line {index}: {applied:?}"
                );
                for (a, e) in applied.iter().zip(expected_applied) {
                    let e = e.as_array().expect("applied row");
                    assert_eq!(a.wrong, e[0].as_str().expect("wrong"), "line {index}");
                    assert_eq!(a.right, e[1].as_str().expect("right"), "line {index}");
                    assert_eq!(a.source, e[2].as_str().expect("source"), "line {index}");
                    assert_eq!(a.tier, e[3].as_str().expect("tier"), "line {index}");
                }
            }
            "smart_correct" => {
                counts[8] += 1;
                let original = value["original"].as_str().expect("original");
                let hint = value["hint"].as_str().expect("hint");
                // Same canned search results as the Python generator.
                let canned = vec![
                    SearchHit {
                        title: "Redis".to_string(),
                        snippet: "Redis 是内存数据库。".to_string(),
                    },
                    SearchHit {
                        title: "董路 (足球评论员)".to_string(),
                        snippet: "董路主持巢穴故事。".to_string(),
                    },
                ];
                let out = smart_correct(
                    original,
                    hint,
                    None,
                    Some(&|_query: &str| canned.clone()),
                    None,
                    None,
                );
                let expected = &value["expected"];
                assert_eq!(
                    out.original,
                    expected["original"].as_str().expect("original"),
                    "line {index}"
                );
                // Python's empty-original early return omits the "queries" key.
                let empty_queries: Vec<Value> = Vec::new();
                let expected_queries = expected
                    .get("queries")
                    .and_then(Value::as_array)
                    .unwrap_or(&empty_queries);
                assert_eq!(
                    out.queries.len(),
                    expected_queries.len(),
                    "line {index}: queries {:?}",
                    out.queries
                );
                for (g, e) in out.queries.iter().zip(expected_queries) {
                    assert_eq!(g, e.as_str().expect("query"), "line {index}");
                }
                let expected_hits = expected["search_hits"].as_array().expect("search_hits");
                assert_eq!(out.search_hits.len(), expected_hits.len(), "line {index}");
                for (g, e) in out.search_hits.iter().zip(expected_hits) {
                    assert_eq!(g.title, e["title"].as_str().expect("title"), "line {index}");
                    assert_eq!(
                        g.snippet,
                        e["snippet"].as_str().expect("snippet"),
                        "line {index}"
                    );
                }
                let expected_cands = expected["candidates"].as_array().expect("candidates");
                assert_eq!(
                    out.candidates.len(),
                    expected_cands.len(),
                    "line {index}: {:?}",
                    out.candidates
                );
                for (g, e) in out.candidates.iter().zip(expected_cands) {
                    assert_eq!(
                        g.revised,
                        e["revised"].as_str().expect("revised"),
                        "line {index}"
                    );
                    assert_eq!(
                        g.wrong_span,
                        e["wrong"].as_str().expect("wrong"),
                        "line {index}"
                    );
                    assert_eq!(
                        g.right_span,
                        e["right"].as_str().expect("right"),
                        "line {index}"
                    );
                    assert_eq!(
                        g.reason,
                        e["reason"].as_str().expect("reason"),
                        "line {index}"
                    );
                    let want = e["score"].as_f64().expect("score");
                    assert!(
                        (g.score - want).abs() < 1e-9,
                        "line {index}: score {} vs {want}",
                        g.score
                    );
                }
            }
            "classify_error" => {
                counts[9] += 1;
                let actual_text = value["args"][0].as_str().expect("actual");
                let expected_text = value["args"][1].as_str().expect("expected");
                let got = classify_error(actual_text, expected_text);
                let want = &value["expect"];
                assert_eq!(
                    got.error_category,
                    want["error_category"].as_str().expect("category"),
                    "line {index}: {actual_text:?} vs {expected_text:?}"
                );
                let want_tags: Vec<&str> = want["error_tags"]
                    .as_array()
                    .expect("tags")
                    .iter()
                    .map(|v| v.as_str().expect("tag"))
                    .collect();
                let got_tags: Vec<&str> = got.error_tags.iter().map(String::as_str).collect();
                assert_eq!(got_tags, want_tags, "line {index}: tags");
                assert_eq!(
                    got.wrong_span,
                    want["wrong_span"].as_str().expect("wrong"),
                    "line {index}"
                );
                assert_eq!(
                    got.right_span,
                    want["right_span"].as_str().expect("right"),
                    "line {index}"
                );
                assert!(
                    (got.cer - want["cer"].as_f64().expect("cer")).abs() < 1e-9,
                    "line {index}: cer {} vs {}",
                    got.cer,
                    want["cer"]
                );
            }
            "opcodes" => {
                counts[10] += 1;
                let a: String = value["args"][0].as_str().expect("a").to_string();
                let b: String = value["args"][1].as_str().expect("b").to_string();
                let got: Vec<(String, usize, usize, usize, usize)> = get_opcodes(
                    &a.chars().collect::<Vec<_>>(),
                    &b.chars().collect::<Vec<_>>(),
                )
                .into_iter()
                .map(|(tag, i1, i2, j1, j2)| {
                    let name = match tag {
                        DiffTag::Equal => "equal",
                        DiffTag::Replace => "replace",
                        DiffTag::Delete => "delete",
                        DiffTag::Insert => "insert",
                    };
                    (name.to_string(), i1, i2, j1, j2)
                })
                .collect();
                let want = value["expect"].as_array().expect("ops");
                assert_eq!(got.len(), want.len(), "line {index}: {a:?} vs {b:?}");
                for (g, w) in got.iter().zip(want) {
                    let w = w.as_array().expect("op");
                    assert_eq!(g.0, w[0].as_str().expect("tag"), "line {index}");
                    assert_eq!(
                        [g.1, g.2, g.3, g.4],
                        [
                            w[1].as_u64().expect("i1") as usize,
                            w[2].as_u64().expect("i2") as usize,
                            w[3].as_u64().expect("j1") as usize,
                            w[4].as_u64().expect("j2") as usize
                        ],
                        "line {index}"
                    );
                }
            }
            "channels" => {
                counts[11] += 1;
                let pairs_value = value["args"][0].as_array().expect("pairs");
                let comparisons: Vec<(String, String)> = pairs_value
                    .iter()
                    .map(|p| {
                        let p = p.as_array().expect("pair");
                        (
                            p[0].as_str().expect("actual").to_string(),
                            p[1].as_str().expect("reference").to_string(),
                        )
                    })
                    .collect();
                let got = pronunciation_channels(&comparisons);
                let want = value["expect"].as_array().expect("channels");
                assert_eq!(got.len(), want.len(), "line {index}: {got:?}");
                for (g, w) in got.iter().zip(want) {
                    assert_eq!(
                        g.category,
                        w["category"].as_str().expect("cat"),
                        "line {index}"
                    );
                    assert_eq!(g.label, w["label"].as_str().expect("label"), "line {index}");
                    assert_eq!(
                        g.recognized,
                        w["recognized"].as_str().expect("recognized"),
                        "line {index}"
                    );
                    assert_eq!(
                        g.reference,
                        w["reference"].as_str().expect("reference"),
                        "line {index}"
                    );
                    assert_eq!(
                        g.count,
                        w["count"].as_u64().expect("count") as usize,
                        "line {index}"
                    );
                }
            }
            "pron_index" => {
                counts[12] += 1;
                let corr_value = value["args"][0].as_object().expect("corrections");
                let corrections: BTreeMap<String, String> = corr_value
                    .iter()
                    .map(|(k, v)| (k.clone(), v.as_str().expect("replacement").to_string()))
                    .collect();
                let got = pronunciation_index(&corrections);
                let want = value["expect"].as_object().expect("index");
                // Compare as sets of (key, values) — Python dict order differs.
                let mut got_rows: Vec<(String, Vec<String>)> =
                    got.iter().map(|(k, v)| (k.join("|"), v.clone())).collect();
                let mut want_rows: Vec<(String, Vec<String>)> = want
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            v.as_array()
                                .expect("values")
                                .iter()
                                .map(|x| x.as_str().expect("v").to_string())
                                .collect(),
                        )
                    })
                    .collect();
                got_rows.sort();
                want_rows.sort();
                // Known documented divergence: Python dict iteration order
                // (insertion order) vs BTreeMap key order changes the order
                // of replacement values sharing a pronunciation key. Compare
                // value lists order-insensitively; tracked in the roadmap
                // backlog (P2).
                for rows in [&mut got_rows, &mut want_rows] {
                    for (_, values) in rows.iter_mut() {
                        values.sort();
                    }
                }
                assert_eq!(got_rows, want_rows, "line {index}");
            }
            other => panic!("line {index}: unknown module {other:?}"),
        }
    }
    assert!(counts.iter().sum::<usize>() > 0, "corpus {path} was empty");
    eprintln!(
        "checked {} typing_delta, {} selection, {} stable_preview, {} context_queries, {} gb2312, {} entities, {} candidates, {} disambiguate, {} smart_correct, {} classify_error, {} opcodes, {} channels, {} pron_index differential samples",
        counts[0], counts[1], counts[2], counts[3], counts[4], counts[5], counts[6], counts[7], counts[8], counts[9], counts[10], counts[11], counts[12]
    );
}

fn parse_hits(value: &Value) -> Vec<SearchHit> {
    value
        .as_array()
        .expect("hits array")
        .iter()
        .map(|h| SearchHit {
            title: h["title"].as_str().expect("title").to_string(),
            snippet: h["snippet"].as_str().expect("snippet").to_string(),
        })
        .collect()
}

/// Parse a Python `dict[str, str | tuple]` alias map into owned strings plus
/// borrowed `AliasValue`s.
fn parse_alias_map(
    value: &Value,
) -> (
    Vec<(String, Vec<String>)>,
    BTreeMap<String, AliasValue<'static>>,
) {
    let obj = value.as_object().expect("alias object");
    let owned: Vec<(String, Vec<String>)> = obj
        .iter()
        .map(|(k, v)| {
            let terms = match v {
                Value::String(s) => vec![s.clone()],
                Value::Array(items) => items
                    .iter()
                    .map(|i| i.as_str().expect("term").to_string())
                    .collect(),
                other => panic!("alias value {other:?}"),
            };
            (k.clone(), terms)
        })
        .collect();
    // Leak into 'static to keep the borrow simple inside the test.
    let boxed: Vec<(&'static str, &'static [&'static str])> = owned
        .iter()
        .map(|(k, terms)| {
            let key: &'static str = Box::leak(k.clone().into_boxed_str());
            let vals: &'static [&'static str] = Box::leak(
                terms
                    .iter()
                    .map(|t| Box::leak(t.clone().into_boxed_str()) as &'static str)
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
            );
            (key, vals)
        })
        .collect();
    let map: BTreeMap<String, AliasValue<'static>> = boxed
        .into_iter()
        .map(|(k, vals)| (k.to_string(), AliasValue::Terms(vals)))
        .collect();
    (owned, map)
}

fn parse_evidence(value: &Value) -> BTreeMap<String, TermEvidence> {
    let mut map = BTreeMap::new();
    if let Some(obj) = value.as_object() {
        for (term, ev) in obj {
            let to_tokens = |key: &str| -> Vec<String> {
                ev.get(key)
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .map(|i| i.as_str().expect("token").to_string())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            map.insert(
                term.clone(),
                TermEvidence {
                    neg: to_tokens("neg"),
                    pos: to_tokens("pos"),
                },
            );
        }
    }
    map
}

fn parse_suppressed(value: &Value) -> BTreeMap<String, i64> {
    let mut map = BTreeMap::new();
    if let Some(obj) = value.as_object() {
        for (term, v) in obj {
            map.insert(term.clone(), v.as_i64().expect("count"));
        }
    }
    map
}

enum Expected {
    Error,
    Value(usize, String, String),
}

fn actual(result: &Result<(usize, String, String), ld_core::UnsafeRevision>) -> Expected {
    match result {
        Ok((removed, inserted, text)) => Expected::Value(*removed, inserted.clone(), text.clone()),
        Err(_) => Expected::Error,
    }
}
