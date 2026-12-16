//! Minimal bounded XML for DAV request bodies and
//! responses. The parser builds a small element tree —
//! enough for PROPFIND / REPORT / MKCALENDAR bodies — with
//! hard bounds on depth, node count, and input size. It is
//! not a general XML processor: DTDs are refused, and only
//! the five predefined entities plus numeric references are
//! decoded.

use std::fmt;

use crate::{XML_DEPTH_MAX, XML_NODES_MAX};

/// One element: qualified name as written (`D:prop`),
/// attributes, child elements, and concatenated text.
#[derive(Clone, Debug, Default)]
pub struct Element {
    /// Element name as written, including any prefix.
    pub name: String,
    /// Attributes (name, value), entities decoded.
    pub attrs: Vec<(String, String)>,
    /// Child elements in order.
    pub children: Vec<Element>,
    /// Concatenated character data, entities decoded.
    pub text: String,
}

impl Element {
    /// Local name without a namespace prefix.
    #[must_use]
    pub fn local(&self) -> &str {
        self.name.rsplit(':').next().unwrap_or(&self.name)
    }

    /// First child with this local name.
    #[must_use]
    pub fn child(&self, local: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.local() == local)
    }

    /// All children with this local name.
    pub fn children_named<'a>(&'a self, local: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.local() == local)
    }

    /// Attribute by local name.
    #[must_use]
    pub fn attr(&self, local: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n.rsplit(':').next().unwrap_or(n) == local)
            .map(|(_, v)| v.as_str())
    }
}

/// Why an XML body was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XmlError {
    /// Not well-formed at this byte offset.
    Malformed {
        /// Byte offset of the failure.
        offset: usize,
    },
    /// A bound (depth, nodes) was exceeded.
    LimitExceeded,
    /// A DOCTYPE/DTD was present (refused by design).
    DtdRefused,
}

impl fmt::Display for XmlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed { offset } => write!(f, "malformed XML at byte {offset}"),
            Self::LimitExceeded => write!(f, "XML bound exceeded"),
            Self::DtdRefused => write!(f, "DOCTYPE refused"),
        }
    }
}

impl std::error::Error for XmlError {}

/// Parse a complete XML document into its root element.
///
/// # Errors
/// [`XmlError`] on malformed input, a DTD, or bound excess.
pub fn parse(bytes: &[u8]) -> Result<Element, XmlError> {
    let text = std::str::from_utf8(bytes).map_err(|_| XmlError::Malformed { offset: 0 })?;
    let mut parser = Parser {
        bytes: text.as_bytes(),
        pos: 0,
        nodes: 0,
    };
    parser.skip_misc()?;
    let root = parser.parse_element(0)?;
    parser.skip_misc()?;
    if parser.pos != parser.bytes.len() {
        return Err(XmlError::Malformed { offset: parser.pos });
    }
    Ok(root)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    nodes: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn starts_with(&self, pat: &str) -> bool {
        self.bytes[self.pos..].starts_with(pat.as_bytes())
    }

    fn bump(&mut self, n: usize) {
        self.pos += n;
    }

    /// Skip whitespace, comments, and processing
    /// instructions. A DOCTYPE is refused outright.
    fn skip_misc(&mut self) -> Result<(), XmlError> {
        loop {
            while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
                self.bump(1);
            }
            if self.starts_with("<!--") {
                self.bump(4);
                while self.pos < self.bytes.len() && !self.starts_with("-->") {
                    self.bump(1);
                }
                if self.pos >= self.bytes.len() {
                    return Err(XmlError::Malformed { offset: self.pos });
                }
                self.bump(3);
            } else if self.starts_with("<?") {
                self.bump(2);
                while self.pos < self.bytes.len() && !self.starts_with("?>") {
                    self.bump(1);
                }
                if self.pos >= self.bytes.len() {
                    return Err(XmlError::Malformed { offset: self.pos });
                }
                self.bump(2);
            } else if self.starts_with("<!") {
                return Err(XmlError::DtdRefused);
            } else {
                return Ok(());
            }
        }
    }

    fn parse_name(&mut self) -> Result<String, XmlError> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':') {
                self.bump(1);
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(XmlError::Malformed { offset: start });
        }
        Ok(String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned())
    }

    fn parse_element(&mut self, depth: usize) -> Result<Element, XmlError> {
        if depth > XML_DEPTH_MAX {
            return Err(XmlError::LimitExceeded);
        }
        self.nodes += 1;
        if self.nodes > XML_NODES_MAX {
            return Err(XmlError::LimitExceeded);
        }
        if self.peek() != Some(b'<') {
            return Err(XmlError::Malformed { offset: self.pos });
        }
        self.bump(1);
        let name = self.parse_name()?;
        let mut elem = Element {
            name,
            ..Element::default()
        };
        // Attributes until `>` or `/>`.
        loop {
            while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
                self.bump(1);
            }
            match self.peek() {
                Some(b'>') => {
                    self.bump(1);
                    break;
                }
                Some(b'/') => {
                    self.bump(1);
                    if self.peek() != Some(b'>') {
                        return Err(XmlError::Malformed { offset: self.pos });
                    }
                    self.bump(1);
                    return Ok(elem);
                }
                Some(_) => {
                    let attr_name = self.parse_name()?;
                    while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
                        self.bump(1);
                    }
                    if self.peek() != Some(b'=') {
                        return Err(XmlError::Malformed { offset: self.pos });
                    }
                    self.bump(1);
                    while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
                        self.bump(1);
                    }
                    let quote = self
                        .peek()
                        .ok_or(XmlError::Malformed { offset: self.pos })?;
                    if quote != b'"' && quote != b'\'' {
                        return Err(XmlError::Malformed { offset: self.pos });
                    }
                    self.bump(1);
                    let start = self.pos;
                    while self.peek().is_some_and(|b| b != quote) {
                        self.bump(1);
                    }
                    if self.pos >= self.bytes.len() {
                        return Err(XmlError::Malformed { offset: self.pos });
                    }
                    let raw = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
                    self.bump(1);
                    elem.attrs.push((attr_name, decode_entities(&raw)));
                }
                None => return Err(XmlError::Malformed { offset: self.pos }),
            }
        }
        // Content until the matching close tag.
        loop {
            if self.pos >= self.bytes.len() {
                return Err(XmlError::Malformed { offset: self.pos });
            }
            if self.starts_with("</") {
                self.bump(2);
                let close = self.parse_name()?;
                while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
                    self.bump(1);
                }
                if self.peek() != Some(b'>') || close != elem.name {
                    return Err(XmlError::Malformed { offset: self.pos });
                }
                self.bump(1);
                return Ok(elem);
            }
            if self.starts_with("<!--") || self.starts_with("<?") {
                self.skip_misc()?;
                continue;
            }
            if self.starts_with("<![CDATA[") {
                self.bump(9);
                let start = self.pos;
                while self.pos < self.bytes.len() && !self.starts_with("]]>") {
                    self.bump(1);
                }
                if self.pos >= self.bytes.len() {
                    return Err(XmlError::Malformed { offset: self.pos });
                }
                elem.text
                    .push_str(&String::from_utf8_lossy(&self.bytes[start..self.pos]));
                self.bump(3);
                continue;
            }
            if self.peek() == Some(b'<') {
                let child = self.parse_element(depth + 1)?;
                elem.children.push(child);
                continue;
            }
            // Character data up to the next `<`.
            let start = self.pos;
            while self.peek().is_some_and(|b| b != b'<') {
                self.bump(1);
            }
            let raw = String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned();
            elem.text.push_str(&decode_entities(&raw));
        }
    }
}

/// Decode the five predefined entities and numeric
/// character references; unknown entities pass through
/// literally (bounded harm in DAV bodies).
#[must_use]
pub fn decode_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(idx) = rest.find('&') {
        out.push_str(&rest[..idx]);
        let tail = &rest[idx + 1..];
        let Some(end) = tail.find(';') else {
            out.push('&');
            rest = tail;
            continue;
        };
        let entity = &tail[..end];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
                    .inspect(|c| out.push(*c))
                    .or_else(|| {
                        out.push('&');
                        out.push_str(entity);
                        out.push(';');
                        None
                    });
            }
            _ if entity.starts_with('#') => {
                entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .inspect(|c| out.push(*c))
                    .or_else(|| {
                        out.push('&');
                        out.push_str(entity);
                        out.push(';');
                        None
                    });
            }
            _ => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Escape text for XML character data.
#[must_use]
pub fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

/// Escape text for an XML attribute value.
#[must_use]
pub fn escape_xml_attr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            other => out.push(other),
        }
    }
    out
}
