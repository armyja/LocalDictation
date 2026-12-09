//! Port of the pure-data part of `local_dictation/selection.py`:
//! `parse_uia_selection` (parsing the UIA PowerShell helper output).
//!
//! The platform half (`read_selection`, `_cursor_anchor`, the `Selection`
//! dataclass with `native_guard`) depends on `win32.py` / clipboard and is
//! left to the Windows integration node; only the deterministic parsing is
//! ported here.
//!
//! Parity notes:
//! * Python `str()` of floats renders e.g. `3.0`; Rust `format!("{}", 3.0)`
//!   renders `3`. The port emits `{:.1}` for integral floats to match.
//! * Python `str()` of lists/dicts renders `[1, 2]` / `{'a': 1}` (unquoted
//!   keys); the port mirrors that rendering.
//! * Python `int()` accepts underscores and surrounding whitespace; the port
//!   trims whitespace and parses a signed i64 (underscored literals are a
//!   documented, unlikely divergence).
//! * Python slices by code points; the port counts `char`s.

/// `selection.parse_uia_selection`: parse JSON (or legacy plain text) emitted
/// by the UIA PowerShell helper. Returns `(text, rect)`; `rect` is
/// `(left, top, width, height)` with width/height clamped to at least 1 when
/// positive-area is required.
pub fn parse_uia_selection(raw: &str) -> (String, Option<(i64, i64, i64, i64)>) {
    if raw.trim().is_empty() {
        return (String::new(), None);
    }
    let stripped = raw.trim();
    if stripped.starts_with('{') {
        // `json.loads` + `isinstance(payload, dict)`; ValueError -> fall through.
        if let Ok(serde_json::Value::Object(payload)) =
            serde_json::from_str::<serde_json::Value>(stripped)
        {
            let text_value = payload.get("text").unwrap_or(&serde_json::Value::Null);
            // Python `payload.get("text") or ""`: falsy values become "".
            let text = if is_falsy(text_value) {
                String::new()
            } else {
                py_str(text_value)
            };
            let rect = parse_rect(payload.get("rect"));
            return (take_chars(&text, 512), rect);
        }
    }
    // Python falls back to the ORIGINAL raw string (not the trimmed one).
    (take_chars(raw, 512), None)
}

/// Python truthiness for JSON values (the `or ""` rule).
fn is_falsy(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::Bool(b) => !*b,
        serde_json::Value::Number(n) => {
            n.as_i64() == Some(0) || n.as_f64().map(|f| f == 0.0).unwrap_or(false)
        }
        serde_json::Value::String(s) => s.is_empty(),
        serde_json::Value::Array(a) => a.is_empty(),
        serde_json::Value::Object(o) => o.is_empty(),
    }
}

fn parse_rect(value: Option<&serde_json::Value>) -> Option<(i64, i64, i64, i64)> {
    let items = value.and_then(|v| v.as_array())?;
    if items.len() != 4 {
        return None;
    }
    let mut ints = [0i64; 4];
    for (slot, item) in ints.iter_mut().zip(items) {
        *slot = py_int(item)?; // TypeError/ValueError -> rect = None
    }
    let (x, y, w, h) = (ints[0], ints[1], ints[2], ints[3]);
    if w > 0 || h > 0 {
        Some((x, y, w.max(1), h.max(1)))
    } else {
        None
    }
}

/// Python `str(value)` for JSON values, with the falsy -> "" rule applied by
/// the caller (`payload.get("text") or ""`).
fn py_str(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => String::new(),
        serde_json::Value::Bool(true) => "True".to_string(),
        serde_json::Value::Bool(false) => String::new(), // falsy -> ""
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() && f.fract() == 0.0 {
                    format!("{:.1}", f) // Python str(3.0) == "3.0"
                } else {
                    format!("{f}")
                }
            } else {
                String::new()
            }
        }
        other => py_repr(other), // lists/dicts: Python str() rendering
    }
}

/// Python `str()` rendering for JSON arrays/objects: `[1, 2]`, `{'a': 1}`
/// (keys unquoted, items separated by ", ").
fn py_repr(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(py_str).collect();
            format!("[{}]", parts.join(", "))
        }
        serde_json::Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{k}: {}", py_str(v)))
                .collect();
            format!("{{{}}}", parts.join(", "))
        }
        other => other.to_string(),
    }
}

/// Python `int(value)`; `None` on TypeError/ValueError.
fn py_int(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else {
                n.as_f64()
                    .map(|f| if f.is_finite() { f.trunc() as i64 } else { 0 })
            }
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<i64>().ok()
        }
        serde_json::Value::Bool(b) => Some(i64::from(*b)),
        _ => None, // None/list/dict -> int() raises
    }
}

fn take_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Pure scope gate for the dictation target control: only the standard Win32
/// `Edit` class is in the shipped slice (the user's first-release scope). The
/// rejection names the observed class so a field log can tell an expected
/// refusal (a RichEdit / modern-Notepad document area) apart from a
/// focus-lookup bug without re-running the UI.
pub fn edit_class_rejection(class: &str) -> Option<String> {
    if class.eq_ignore_ascii_case("edit") {
        return None;
    }
    Some(format!(
        "安全垂直切片目前只支持可核对的标准 Windows Edit 输入框（目标控件类：{class}）"
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_standard_edit_class_passes_and_rejections_name_the_class() {
        assert_eq!(edit_class_rejection("Edit"), None);
        assert_eq!(edit_class_rejection("edit"), None);
        assert_eq!(edit_class_rejection("EDIT"), None);
        let rejection = edit_class_rejection("RichEditD2D").expect("rejected");
        assert!(rejection.contains("RichEditD2D"), "{rejection}");
        assert!(rejection.contains("标准 Windows Edit"), "{rejection}");
        let empty = edit_class_rejection("").expect("rejected");
        assert!(empty.contains("目标控件类"), "{empty}");
    }

    use super::*;

    #[test]
    fn empty_or_blank_returns_empty() {
        assert_eq!(parse_uia_selection(""), (String::new(), None));
        assert_eq!(parse_uia_selection("   \n "), (String::new(), None));
    }

    #[test]
    fn legacy_plain_text_is_truncated() {
        let long = "x".repeat(600);
        let (text, rect) = parse_uia_selection(&long);
        assert_eq!(text.chars().count(), 512);
        assert_eq!(rect, None);
        // The fallback keeps the ORIGINAL raw string, whitespace included.
        assert_eq!(
            parse_uia_selection("  abc  "),
            ("  abc  ".to_string(), None)
        );
    }

    #[test]
    fn json_with_rect_is_parsed_and_clamped() {
        let raw = r#"{"text": "hello", "rect": [10, 20, 0, 30]}"#;
        assert_eq!(
            parse_uia_selection(raw),
            ("hello".to_string(), Some((10, 20, 1, 30)))
        );
        let raw = r#"{"text": "hello", "rect": [1, 2, -5, -5]}"#;
        assert_eq!(parse_uia_selection(raw), ("hello".to_string(), None));
    }

    #[test]
    fn json_without_rect_or_text() {
        assert_eq!(
            parse_uia_selection(r#"{"text": "abc"}"#),
            ("abc".to_string(), None)
        );
        assert_eq!(parse_uia_selection("{}"), (String::new(), None));
        assert_eq!(
            parse_uia_selection(r#"{"rect": [1, 2, 3, 4]}"#),
            (String::new(), Some((1, 2, 3, 4)))
        );
    }

    #[test]
    fn invalid_json_falls_back_to_plain_text() {
        let raw = "{not json at all";
        assert_eq!(
            parse_uia_selection(raw),
            ("{not json at all".to_string(), None)
        );
    }

    #[test]
    fn non_dict_json_falls_back_to_plain_text() {
        let raw = "[1, 2, 3]";
        assert_eq!(parse_uia_selection(raw), ("[1, 2, 3]".to_string(), None));
    }

    #[test]
    fn rect_with_wrong_length_or_bad_items_is_dropped() {
        assert_eq!(
            parse_uia_selection(r#"{"text": "t", "rect": [1, 2, 3]}"#),
            ("t".to_string(), None)
        );
        assert_eq!(
            parse_uia_selection(r#"{"text": "t", "rect": [1, 2, "x", 4]}"#),
            ("t".to_string(), None)
        );
        assert_eq!(
            parse_uia_selection(r#"{"text": "t", "rect": null}"#),
            ("t".to_string(), None)
        );
    }

    #[test]
    fn numeric_and_boolean_text_uses_python_str() {
        assert_eq!(
            parse_uia_selection(r#"{"text": 5}"#),
            ("5".to_string(), None)
        );
        assert_eq!(
            parse_uia_selection(r#"{"text": 3.0}"#),
            ("3.0".to_string(), None)
        );
        assert_eq!(
            parse_uia_selection(r#"{"text": true}"#),
            ("True".to_string(), None)
        );
        assert_eq!(parse_uia_selection(r#"{"text": 0}"#), (String::new(), None));
    }

    #[test]
    fn text_is_truncated_to_512_characters() {
        let long = "字".repeat(600);
        let raw = format!("{{\"text\": \"{long}\"}}");
        let (text, _) = parse_uia_selection(&raw);
        assert_eq!(text.chars().count(), 512);
    }

    #[test]
    fn float_rect_items_truncate_toward_zero() {
        // int(3.7) == 3, int(-3.7) == -3, int(0.5) == 0 in Python.
        assert_eq!(
            parse_uia_selection(r#"{"text": "t", "rect": [1.9, 2.9, 0.5, 3.0]}"#),
            ("t".to_string(), Some((1, 2, 1, 3)))
        );
        // All-zero truncated rect -> no rect (w/h not positive).
        assert_eq!(
            parse_uia_selection(r#"{"text": "t", "rect": [1.9, 2.9, 0.5, 0.0]}"#),
            ("t".to_string(), None)
        );
    }
}
