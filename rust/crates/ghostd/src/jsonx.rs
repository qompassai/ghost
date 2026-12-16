//! JSON helpers shared by the daemon's faces: canonical
//! rendering for action digests (SPEC.md §4.3) and bounded
//! text handling.

use serde_json::Value;

/// Maximum bytes in a canonical action rendering.
pub const CANONICAL_BYTES_MAX: usize = 16_384;

/// Renders a JSON value canonically: object keys sorted at
/// every depth, no insignificant whitespace. Two calls with
/// semantically equal arguments render byte-identically, so
/// the digest an approval binds is the digest the daemon
/// recomputes.
#[must_use]
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::with_capacity(256);
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => write_json_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                write_canonical(&map[*key], out);
            }
            out.push('}');
        }
    }
}

fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            ch if (ch as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// The canonical action digest (SPEC.md §4.3): SHA-256 over
/// `service | class | tool | canonical-parameters`. The
/// parameters rendering excludes the `approval_digest` key
/// itself — an approval names this digest, it is not part
/// of what it approves.
#[must_use]
pub fn action_digest(service: &str, class: &str, tool: &str, params: &Value) -> [u8; 32] {
    let mut input = String::with_capacity(256);
    input.push_str(service);
    input.push('|');
    input.push_str(class);
    input.push('|');
    input.push_str(tool);
    input.push('|');
    input.push_str(&canonical_json(params));
    if input.len() > CANONICAL_BYTES_MAX {
        input.truncate(CANONICAL_BYTES_MAX);
    }
    ghost_audit::sha256(input.as_bytes())
}

/// Removes the `approval_digest` key from an arguments
/// object, returning the digest text if one was present.
pub fn take_approval_digest(args: &mut Value) -> Option<String> {
    let object = args.as_object_mut()?;
    match object.remove("approval_digest") {
        Some(Value::String(text)) => Some(text),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_rendering_is_key_order_independent() {
        let a = json!({"b": 1, "a": {"y": [1, 2], "x": "s"}});
        let b = json!({"a": {"x": "s", "y": [1, 2]}, "b": 1});
        assert_eq!(canonical_json(&a), canonical_json(&b));
        assert_eq!(
            canonical_json(&a),
            "{\"a\":{\"x\":\"s\",\"y\":[1,2]},\"b\":1}"
        );
    }

    #[test]
    fn digest_ignores_the_approval_reference_itself() {
        let plain = json!({"queue_id": "ABC123"});
        let mut with_ref = json!({"queue_id": "ABC123", "approval_digest": "ff"});
        let digest_plain =
            action_digest("postfix", "queue_admin", "ghost_mail_queue_flush", &plain);
        assert_eq!(take_approval_digest(&mut with_ref).as_deref(), Some("ff"));
        let digest_ref = action_digest(
            "postfix",
            "queue_admin",
            "ghost_mail_queue_flush",
            &with_ref,
        );
        assert_eq!(digest_plain, digest_ref);
        let other = action_digest(
            "postfix",
            "queue_admin",
            "ghost_mail_queue_flush",
            &json!({"queue_id": "OTHER"}),
        );
        assert_ne!(digest_plain, other);
    }
}
