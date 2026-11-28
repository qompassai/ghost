//! A bounded MIME reader for broker replies: just enough of RFC 5322/2045/
//! 2047 to recover the headers the engine acts on (`From`, `Subject`,
//! `Message-ID`) and the body text the classifier reads.
//!
//! It prefers the first text/plain part and falls back to the first
//! text/html part, mirroring upstream's `get_body(('plain', 'html'))`.
//! Attachments are skipped, never decoded.

/// A parsed message: the three headers plus the chosen body.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedMessage {
    /// The `From` header, decoded.
    pub from: String,
    /// The `Subject` header, decoded.
    pub subject: String,
    /// The `Message-ID` header, as written.
    pub message_id: String,
    /// The chosen body's text.
    pub body: String,
    /// Whether the chosen body was HTML (the engine strips and unescapes it
    /// before classifying, as upstream does).
    pub body_is_html: bool,
}

/// Parse raw message bytes.
#[must_use]
pub fn parse_message(bytes: &[u8]) -> ParsedMessage {
    let text = String::from_utf8_lossy(bytes).into_owned();
    let (headers, body) = split_head_body(&text);
    let get = |name: &str| -> String {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| decode_header(value))
            .unwrap_or_default()
    };
    let (plain, html) = walk(&headers, &body);
    let (body_text, is_html) = match plain {
        Some(text) => (text, false),
        None => (html.unwrap_or_default(), true),
    };
    ParsedMessage {
        from: get("From"),
        subject: get("Subject"),
        message_id: get("Message-ID"),
        body: body_text,
        body_is_html: is_html,
    }
}

/// Split a message (or a MIME part) into its headers and body. Header values
/// are unfolded; the body is everything after the first blank line.
fn split_head_body(text: &str) -> (Vec<(String, String)>, String) {
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut body_start = text.len();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        offset += line.len();
        if trimmed.is_empty() {
            body_start = offset;
            break;
        }
        if (trimmed.starts_with(' ') || trimmed.starts_with('\t')) && !headers.is_empty() {
            let last = headers.last_mut().expect("checked non-empty");
            last.1.push(' ');
            last.1.push_str(trimmed.trim());
            continue;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            headers.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    (headers, text[body_start..].to_string())
}

fn header_value<'a>(headers: &'a [(String, String)], name: &str) -> &'a str {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map_or("", |(_, value)| value.as_str())
}

/// The (type, parameters) of a Content-Type header value, lowercased type.
fn content_type_of(headers: &[(String, String)]) -> (String, Vec<(String, String)>) {
    let raw = header_value(headers, "Content-Type");
    let mut parts = raw.split(';');
    let kind = parts.next().unwrap_or("text/plain").trim().to_lowercase();
    let mut params = Vec::new();
    for part in parts {
        if let Some((key, value)) = part.split_once('=') {
            params.push((
                key.trim().to_lowercase(),
                value.trim().trim_matches('"').to_string(),
            ));
        }
    }
    (kind, params)
}

/// Walk a body collecting the first plain and first HTML text bodies.
fn walk(headers: &[(String, String)], body: &str) -> (Option<String>, Option<String>) {
    let (kind, params) = content_type_of(headers);
    if kind.starts_with("multipart/") {
        let boundary = params
            .iter()
            .find(|(key, _)| key == "boundary")
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        if boundary.is_empty() {
            return (None, None);
        }
        let marker = format!("--{boundary}");
        let mut plain = None;
        let mut html = None;
        for segment in body.split(&marker).skip(1) {
            if segment.starts_with("--") {
                break; // closing delimiter
            }
            let segment = segment
                .strip_prefix("\r\n")
                .or_else(|| segment.strip_prefix('\n'))
                .unwrap_or(segment);
            let (sub_headers, sub_body) = split_head_body(segment);
            let (sub_plain, sub_html) = walk(&sub_headers, &sub_body);
            if plain.is_none() {
                plain = sub_plain;
            }
            if html.is_none() {
                html = sub_html;
            }
            if plain.is_some() && html.is_some() {
                break;
            }
        }
        return (plain, html);
    }
    let disposition = header_value(headers, "Content-Disposition").to_lowercase();
    if disposition.starts_with("attachment") {
        return (None, None);
    }
    let encoding = header_value(headers, "Content-Transfer-Encoding")
        .trim()
        .to_string();
    match kind.as_str() {
        "text/plain" => (Some(decode_transfer(body, &encoding)), None),
        "text/html" => (None, Some(decode_transfer(body, &encoding))),
        _ => (None, None),
    }
}

/// Decode a body per its Content-Transfer-Encoding, to text (UTF-8 lossy;
/// replies are classified, not archived, so a replaced character costs
/// nothing).
#[must_use]
pub fn decode_transfer(body: &str, encoding: &str) -> String {
    let bytes = match encoding.to_lowercase().as_str() {
        "base64" => base64_decode(body.as_bytes()).unwrap_or_else(|| body.as_bytes().to_vec()),
        "quoted-printable" => quoted_printable_decode(body.as_bytes()),
        _ => body.as_bytes().to_vec(),
    };
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Decode an RFC 2047 header value (encoded words) to plain text.
#[must_use]
pub fn decode_header(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    let mut last_was_encoded = false;
    while let Some(start) = rest.find("=?") {
        let between = &rest[..start];
        // Whitespace between two encoded words is dropped (RFC 2047 §6.2).
        if !(last_was_encoded && between.trim().is_empty()) {
            out.push_str(between);
        }
        let tail = &rest[start + 2..];
        let Some(end) = tail.find("?=") else {
            out.push_str(&rest[start..]);
            return out.trim().to_string();
        };
        let word = &tail[..end];
        if let Some(decoded) = decode_encoded_word(word) {
            out.push_str(&decoded);
            last_was_encoded = true;
        } else {
            out.push_str("=?");
            out.push_str(word);
            out.push_str("?=");
            last_was_encoded = false;
        }
        rest = &tail[end + 2..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

fn decode_encoded_word(word: &str) -> Option<String> {
    let mut parts = word.splitn(3, '?');
    let _charset = parts.next()?;
    let encoding = parts.next()?;
    let data = parts.next()?;
    let bytes = match encoding {
        "B" | "b" => base64_decode(data.as_bytes())?,
        "Q" | "q" => quoted_printable_decode(data.replace('_', " ").as_bytes()),
        _ => return None,
    };
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Standard base64 (whitespace ignored); `None` on invalid input.
#[must_use]
pub fn base64_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut table = [255u8; 256];
    for (index, ch) in b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
        .iter()
        .enumerate()
    {
        // The alphabet is 64 symbols, so the index always fits a byte.
        table[*ch as usize] = u8::try_from(index).unwrap_or(255);
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4 + 3);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for byte in input {
        if byte.is_ascii_whitespace() {
            continue;
        }
        if *byte == b'=' {
            break;
        }
        let value = table[*byte as usize];
        if value == 255 {
            return None;
        }
        acc = (acc << 6) | u32::from(value);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            // The mask makes the conversion exact.
            out.push(u8::try_from((acc >> bits) & 0xff).unwrap_or(0));
        }
    }
    Some(out)
}

/// Quoted-printable decoding, including soft line breaks.
#[must_use]
pub fn quoted_printable_decode(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut index = 0;
    while index < input.len() {
        let byte = input[index];
        if byte == b'=' && index + 1 < input.len() {
            let next = input[index + 1];
            if next == b'\r' || next == b'\n' {
                // Soft line break: skip '=' and the line ending.
                index += 1;
                while index < input.len() && (input[index] == b'\r' || input[index] == b'\n') {
                    index += 1;
                }
                continue;
            }
            if index + 2 < input.len() {
                let hex = &input[index + 1..index + 3];
                if hex.iter().all(u8::is_ascii_hexdigit) {
                    let text = std::str::from_utf8(hex).unwrap_or("");
                    if let Ok(value) = u8::from_str_radix(text, 16) {
                        out.push(value);
                        index += 3;
                        continue;
                    }
                }
            }
        }
        out.push(byte);
        index += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_simple_html_reply() {
        let raw = b"From: Privacy Team <noreply@broker.example>\r\nSubject: Re: your request\r\nMessage-ID: <one@example>\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Your information <b>has been deleted</b>.</p>";
        let parsed = parse_message(raw);
        assert_eq!(parsed.from, "Privacy Team <noreply@broker.example>");
        assert_eq!(parsed.subject, "Re: your request");
        assert_eq!(parsed.message_id, "<one@example>");
        assert!(parsed.body_is_html);
        assert!(parsed.body.contains("has been deleted"));
    }

    #[test]
    fn plain_wins_over_html_in_multipart() {
        let raw = "From: a@b.example\nSubject: s\nMessage-ID: <m>\nContent-Type: multipart/alternative; boundary=\"X\"\n\n--X\nContent-Type: text/html\n\n<p>html</p>\n--X\nContent-Type: text/plain\n\nplain body\n--X--\n";
        let parsed = parse_message(raw.as_bytes());
        assert!(!parsed.body_is_html);
        assert!(parsed.body.contains("plain body"));
    }

    #[test]
    fn encoded_word_subject_decodes() {
        assert_eq!(
            decode_header("=?utf-8?Q?Re:_your_request?="),
            "Re: your request"
        );
        assert_eq!(decode_header("plain"), "plain");
    }
}
