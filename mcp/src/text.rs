//! Text helpers that mirror the Python semantics the upstream tool relies on.
//!
//! The port's golden-output gate compares letter bodies, classifications and
//! registry files byte for byte against the Python reference, so the small
//! string operations Python performs implicitly (`str.split()` whitespace
//! handling, `json.dumps(indent=1, sort_keys=True)`, `urllib.parse.quote`,
//! `html.escape`, date formatting) are reproduced here exactly, in one place.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde_json::{Map, Value};

/// Collapse every run of whitespace to one space and trim the ends:
/// Python's `' '.join(text.split())`.
#[must_use]
pub fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Python `text.lower()` for the inputs this crate handles (Unicode lowercase).
#[must_use]
pub fn lower(text: &str) -> String {
    text.to_lowercase()
}

/// Python `text[:count]`: the first `count` characters (code points).
#[must_use]
pub fn trunc_chars(text: &str, count: usize) -> String {
    text.chars().take(count).collect()
}

/// Python `str.capitalize()`: first character uppercased, the rest lowercased.
#[must_use]
pub fn capitalize_py(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut out: String = first.to_uppercase().collect();
            out.push_str(&chars.as_str().to_lowercase());
            out
        }
    }
}

/// Format an epoch-second count as `YYYY-MM-DD` in UTC:
/// Python's `time.strftime('%Y-%m-%d', time.gmtime(stamp))`.
#[must_use]
pub fn day_str(stamp: i64) -> String {
    let days = stamp.div_euclid(86_400);
    // Civil-from-days algorithm (Howard Hinnant), proleptic Gregorian.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

/// Python `html.escape(text)` with quoting on: `&` first, then `<`, `>`, `"`, `'`.
#[must_use]
pub fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Python `urllib.parse.quote(text)`: UTF-8 percent-encoding, uppercase hex,
/// leaving letters, digits, `_.-~` and `/` (quote's default safe set) alone.
#[must_use]
pub fn url_quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-' | '~' | '/') {
            out.push(ch);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// Minimal HTML entity decoding, the subset of Python's `html.unescape` that
/// broker replies actually use: the five XML names, `nbsp`, and numeric
/// (decimal or hex) character references. Unknown entities pass through.
#[must_use]
pub fn html_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let Some(end) = tail.find(';') else {
            out.push('&');
            rest = &rest[at + 1..];
            continue;
        };
        let entity = &tail[..end];
        let decoded: Option<String> = match entity {
            "amp" => Some("&".to_string()),
            "lt" => Some("<".to_string()),
            "gt" => Some(">".to_string()),
            "quot" => Some("\"".to_string()),
            "apos" => Some("'".to_string()),
            "nbsp" => Some("\u{a0}".to_string()),
            _ => decode_numeric_entity(entity),
        };
        if let Some(text_decoded) = decoded {
            out.push_str(&text_decoded);
            rest = &tail[end + 1..];
        } else {
            out.push('&');
            rest = &rest[at + 1..];
        }
    }
    out.push_str(rest);
    out
}

fn decode_numeric_entity(entity: &str) -> Option<String> {
    let digits = entity.strip_prefix('#')?;
    let code = if let Some(hex) = digits.strip_prefix(['x', 'X']) {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        digits.parse::<u32>().ok()?
    };
    char::from_u32(code).map(|ch| ch.to_string())
}

/// Serialize a JSON value exactly as Python's
/// `json.dumps(value, indent=1, ensure_ascii=False, sort_keys=True)` does.
///
/// Used for the regenerated broker-list file, whose bytes upstream guarantees
/// are stable ("the same bytes on every system"), and nowhere else: the
/// campaign state file is this crate's own format.
#[must_use]
pub fn py_dumps(value: &Value) -> String {
    let mut out = String::new();
    write_value(&mut out, value, 0);
    out
}

fn write_value(out: &mut String, value: &Value, depth: usize) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => {
            let _ = write!(out, "{number}");
        }
        Value::String(text) => write_py_string(out, text),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push_str("[\n");
            for (index, item) in items.iter().enumerate() {
                out.push_str(&" ".repeat(depth + 1));
                write_value(out, item, depth + 1);
                if index + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(depth));
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            let sorted: BTreeMap<&String, &Value> = map.iter().collect();
            out.push_str("{\n");
            let total = sorted.len();
            for (index, (key, item)) in sorted.into_iter().enumerate() {
                out.push_str(&" ".repeat(depth + 1));
                write_py_string(out, key);
                out.push_str(": ");
                write_value(out, item, depth + 1);
                if index + 1 < total {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str(&" ".repeat(depth));
            out.push('}');
        }
    }
}

fn write_py_string(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// Build a JSON object from ordered pairs (insertion order is kept by
/// `serde_json`'s `preserve_order` feature only; this crate instead sorts keys
/// where Python would and treats object key order as insignificant elsewhere).
#[must_use]
pub fn object(pairs: Vec<(&str, Value)>) -> Value {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert(key.to_string(), value);
    }
    Value::Object(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn day_str_matches_known_dates() {
        assert_eq!(day_str(0), "1970-01-01");
        assert_eq!(day_str(1_764_288_000), "2025-11-28");
        assert_eq!(day_str(951_782_400), "2000-02-29");
        assert_eq!(day_str(-86_400), "1969-12-31");
    }

    #[test]
    fn py_dumps_matches_python_layout() {
        let value = serde_json::json!({"b": 1, "a": [true, "x\ny", {}]});
        assert_eq!(
            py_dumps(&value),
            "{\n \"a\": [\n  true,\n  \"x\\ny\",\n  {}\n ],\n \"b\": 1\n}"
        );
    }

    #[test]
    fn quote_and_escape_match_python() {
        assert_eq!(url_quote("a b@c/d~e"), "a%20b%40c/d~e");
        assert_eq!(
            html_escape("<a '&' \"b\">"),
            "&lt;a &#x27;&amp;&#x27; &quot;b&quot;&gt;"
        );
        assert_eq!(html_unescape("a&nbsp;b&#39;c&bogus;"), "a\u{a0}b'c&bogus;");
    }
}
