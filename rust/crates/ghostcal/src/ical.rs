//! iCalendar (RFC 5545) — clean-room parser, canonical
//! serialiser, and recurrence expansion.
//!
//! Model: a component tree whose property values are kept in
//! their wire (escaped) form, so a canonically formatted object
//! re-serialises byte-identically. Semantic accessors unescape
//! on demand. Parsing validates the content-line grammar and
//! the BEGIN/END structure with bounded work; anything outside
//! the validated grammar is a typed error, never a panic.

use std::collections::BTreeMap;
use std::fmt;

use crate::{
    COMPONENT_DEPTH_MAX, CONTENT_LINES_MAX, EXPANSIONS_MAX, LINE_OCTETS_MAX,
    PROPERTIES_PER_COMPONENT_MAX,
};

/// One property: name, parameters (name → values, quotes
/// stripped), and the raw (escaped) value text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Prop {
    /// Property name, upper-case (e.g. `DTSTART`).
    pub name: String,
    /// Parameters in wire order.
    pub params: Vec<(String, Vec<String>)>,
    /// Raw value text, exactly as parsed (escaped form).
    pub value: String,
}

impl Prop {
    /// First value of parameter `name`, if present.
    #[must_use]
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, vs)| vs.first())
            .map(String::as_str)
    }

    /// The value with TEXT escaping undone (RFC 5545 §3.3.11).
    #[must_use]
    pub fn text(&self) -> String {
        unescape_text(&self.value)
    }
}

/// One component (VCALENDAR, VEVENT, VTODO, VALARM,
/// VTIMEZONE, STANDARD, DAYLIGHT, or a peer extension).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Component {
    /// Component name, upper-case.
    pub name: String,
    /// Properties in wire order.
    pub props: Vec<Prop>,
    /// Sub-components in wire order.
    pub children: Vec<Component>,
}

impl Component {
    /// First property named `name`, if present.
    #[must_use]
    pub fn prop(&self, name: &str) -> Option<&Prop> {
        self.props.iter().find(|p| p.name == name)
    }

    /// All properties named `name`.
    pub fn props_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Prop> + 'a {
        self.props.iter().filter(move |p| p.name == name)
    }

    /// The object's UID (unescaped), if it carries one.
    #[must_use]
    pub fn uid(&self) -> Option<String> {
        self.prop("UID").map(|p| p.text())
    }
}

/// Why an iCalendar object was refused.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IcalError {
    /// A content line does not match the grammar.
    MalformedLine {
        /// 1-based content-line number.
        line: usize,
    },
    /// BEGIN/END structure is unbalanced or mis-nested.
    Unbalanced,
    /// A byte that may never appear (NUL or a control other
    /// than HTAB) was found.
    ForbiddenByte,
    /// A named bound was exceeded.
    LimitExceeded {
        /// Which bound (`lines`, `line_octets`, `depth`,
        /// `properties`).
        what: &'static str,
    },
    /// The root is not a single VCALENDAR.
    NotCalendar,
    /// A date/time value does not parse or is out of range.
    BadDateTime {
        /// The offending value.
        value: String,
    },
}

impl fmt::Display for IcalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedLine { line } => write!(f, "malformed content line {line}"),
            Self::Unbalanced => write!(f, "unbalanced BEGIN/END structure"),
            Self::ForbiddenByte => write!(f, "forbidden control byte in object"),
            Self::LimitExceeded { what } => write!(f, "bound exceeded: {what}"),
            Self::NotCalendar => write!(f, "root component is not VCALENDAR"),
            Self::BadDateTime { value } => write!(f, "bad date/time value: {value}"),
        }
    }
}

impl std::error::Error for IcalError {}

/// Undo RFC 5545 TEXT escaping.
#[must_use]
pub fn unescape_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Apply RFC 5545 TEXT escaping.
#[must_use]
pub fn escape_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            other => out.push(other),
        }
    }
    out
}

/// Parse an iCalendar object. The root must be one VCALENDAR.
///
/// # Errors
/// Returns [`IcalError`] on any grammar, structure, byte, or
/// bound violation; nothing is partially returned.
pub fn parse_object(bytes: &[u8]) -> Result<Component, IcalError> {
    for &b in bytes {
        if b == 0 || (b < 0x20 && b != b'\t' && b != b'\r' && b != b'\n') {
            return Err(IcalError::ForbiddenByte);
        }
    }
    let text = std::str::from_utf8(bytes).map_err(|_| IcalError::ForbiddenByte)?;
    let lines = unfold(text)?;
    if lines.len() > CONTENT_LINES_MAX {
        return Err(IcalError::LimitExceeded { what: "lines" });
    }
    let mut stack: Vec<Component> = Vec::new();
    let mut root: Option<Component> = None;
    for (idx, line) in lines.iter().enumerate() {
        let prop = parse_content_line(line, idx + 1)?;
        match prop.name.as_str() {
            "BEGIN" => {
                if stack.len() >= COMPONENT_DEPTH_MAX {
                    return Err(IcalError::LimitExceeded { what: "depth" });
                }
                let name = prop.value.trim().to_ascii_uppercase();
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return Err(IcalError::MalformedLine { line: idx + 1 });
                }
                stack.push(Component {
                    name,
                    props: Vec::new(),
                    children: Vec::new(),
                });
            }
            "END" => {
                let name = prop.value.trim().to_ascii_uppercase();
                let done = stack.pop().ok_or(IcalError::Unbalanced)?;
                if done.name != name {
                    return Err(IcalError::Unbalanced);
                }
                match stack.last_mut() {
                    Some(parent) => parent.children.push(done),
                    None => {
                        if root.is_some() {
                            return Err(IcalError::NotCalendar);
                        }
                        root = Some(done);
                    }
                }
            }
            _ => {
                let current = stack.last_mut().ok_or(IcalError::Unbalanced)?;
                if current.props.len() >= PROPERTIES_PER_COMPONENT_MAX {
                    return Err(IcalError::LimitExceeded { what: "properties" });
                }
                current.props.push(prop);
            }
        }
    }
    if !stack.is_empty() {
        return Err(IcalError::Unbalanced);
    }
    let root = root.ok_or(IcalError::NotCalendar)?;
    if root.name != "VCALENDAR" {
        return Err(IcalError::NotCalendar);
    }
    Ok(root)
}

/// Split raw text into unfolded content lines.
fn unfold(text: &str) -> Result<Vec<String>, IcalError> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if raw.is_empty() {
            continue;
        }
        if raw.len() > LINE_OCTETS_MAX && !raw.starts_with([' ', '\t']) {
            return Err(IcalError::LimitExceeded {
                what: "line_octets",
            });
        }
        if let Some(rest) = raw.strip_prefix([' ', '\t']) {
            match lines.last_mut() {
                Some(prev) => {
                    prev.push_str(rest);
                    if prev.len() > LINE_OCTETS_MAX {
                        return Err(IcalError::LimitExceeded {
                            what: "line_octets",
                        });
                    }
                }
                None => return Err(IcalError::MalformedLine { line: 1 }),
            }
        } else {
            lines.push(raw.to_string());
        }
    }
    Ok(lines)
}

/// Parse one content line: `NAME[;P=v[,v]]:value`.
fn parse_content_line(line: &str, lineno: usize) -> Result<Prop, IcalError> {
    // Find the value colon: the first ':' outside a quoted
    // parameter value.
    let mut in_quotes = false;
    let mut colon: Option<usize> = None;
    for (i, ch) in line.char_indices() {
        match ch {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon.ok_or(IcalError::MalformedLine { line: lineno })?;
    let (head, value) = (&line[..colon], &line[colon + 1..]);
    let mut segments = head.split(';');
    let name_raw = segments.next().unwrap_or("");
    let name = name_raw.to_ascii_uppercase();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(IcalError::MalformedLine { line: lineno });
    }
    let mut params = Vec::new();
    for seg in segments {
        let Some(eq) = seg.find('=') else {
            return Err(IcalError::MalformedLine { line: lineno });
        };
        let pname = seg[..eq].to_ascii_uppercase();
        let mut values = Vec::new();
        for v in seg[eq + 1..].split(',') {
            let v = v
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(v);
            values.push(v.to_string());
        }
        params.push((pname, values));
    }
    Ok(Prop {
        name,
        params,
        value: value.to_string(),
    })
}

/// Serialise a component tree canonically: CRLF line ends,
/// lines folded at 75 octets. A canonically formatted parsed
/// object re-serialises byte-identically.
#[must_use]
pub fn serialise(root: &Component) -> Vec<u8> {
    let mut out = String::new();
    write_component(root, &mut out);
    out.into_bytes()
}

fn write_component(comp: &Component, out: &mut String) {
    push_folded(out, &format!("BEGIN:{}", comp.name));
    for prop in &comp.props {
        let mut line = String::with_capacity(prop.name.len() + prop.value.len() + 16);
        line.push_str(&prop.name);
        for (pname, values) in &prop.params {
            line.push(';');
            line.push_str(pname);
            line.push('=');
            let joined = values
                .iter()
                .map(|v| quote_param(v))
                .collect::<Vec<_>>()
                .join(",");
            line.push_str(&joined);
        }
        line.push(':');
        line.push_str(&prop.value);
        push_folded(out, &line);
    }
    for child in &comp.children {
        write_component(child, out);
    }
    push_folded(out, &format!("END:{}", comp.name));
}

fn quote_param(value: &str) -> String {
    if value.bytes().any(|b| matches!(b, b':' | b';' | b',')) || value.contains(' ') {
        format!("\"{value}\"")
    } else {
        value.to_string()
    }
}

/// Append one logical line, folded at 75 octets on UTF-8
/// boundaries, terminated by CRLF.
fn push_folded(out: &mut String, line: &str) {
    let bytes = line.as_bytes();
    if bytes.len() <= 75 {
        out.push_str(line);
        out.push_str("\r\n");
        return;
    }
    let mut start = 0usize;
    let mut budget = 75usize;
    while start < bytes.len() {
        let mut end = usize::min(start + budget, bytes.len());
        while end > start && !line.is_char_boundary(end) {
            end -= 1;
        }
        if start > 0 {
            out.push(' ');
        }
        out.push_str(&line[start..end]);
        out.push_str("\r\n");
        start = end;
        budget = 74;
    }
}

// ---------------------------------------------------------------------
// Date and time. Instants are unix seconds (UTC). Civil
// conversions are the well-known days-from-civil algorithms
// (Howard Hinnant), implemented from the published formulae.
// ---------------------------------------------------------------------

/// Days from civil date (proleptic Gregorian).
#[must_use]
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = i64::from((month + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Civil date from days since the unix epoch.
#[must_use]
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if month <= 2 { y + 1 } else { y }, month, day)
}

/// Weekday of a day count: 0 = Sunday … 6 = Saturday.
/// (1970-01-01 was a Thursday.)
#[must_use]
pub fn weekday_from_days(days: i64) -> u32 {
    u32::try_from((days + 4).rem_euclid(7)).unwrap_or(0)
}

/// Whether a year is a Gregorian leap year.
#[must_use]
pub fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Days in a month; 0 for an out-of-range month.
#[must_use]
pub fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// A parsed DATE or DATE-TIME property value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeValue {
    /// A calendar date: days since the epoch.
    Date(i64),
    /// An instant: unix seconds. `floating` marks a value
    /// with no zone (compared as if UTC, per the design of
    /// record); `utc` marks the `Z` form.
    DateTime {
        /// Unix seconds of the instant (zone-resolved).
        secs: i64,
        /// True when the value carried no zone designator.
        floating: bool,
    },
}

impl TimeValue {
    /// The instant used for comparisons (dates at 00:00 UTC).
    #[must_use]
    pub fn instant(self) -> i64 {
        match self {
            Self::Date(days) => days * 86_400,
            Self::DateTime { secs, .. } => secs,
        }
    }

    /// Render back to iCalendar form. For a zoned value the
    /// caller supplies the suffix (`Z` or empty) and offset
    /// already applied by construction: values are stored as
    /// instants, and DATE-TIME values render in UTC `Z` form
    /// unless `floating` (then no suffix).
    #[must_use]
    pub fn render(self) -> String {
        match self {
            Self::Date(days) => {
                let (y, m, d) = civil_from_days(days);
                format!("{y:04}{m:02}{d:02}")
            }
            Self::DateTime { secs, floating } => {
                let days = secs.div_euclid(86_400);
                let sod = secs.rem_euclid(86_400);
                let (y, m, d) = civil_from_days(days);
                let suffix = if floating { "" } else { "Z" };
                format!(
                    "{y:04}{m:02}{d:02}T{:02}{:02}{:02}{suffix}",
                    sod / 3600,
                    (sod % 3600) / 60,
                    sod % 60
                )
            }
        }
    }
}

/// One time-zone observance (STANDARD or DAYLIGHT).
#[derive(Clone, Debug)]
struct Observance {
    /// UTC offset before the onset (seconds).
    offset_from: i64,
    /// UTC offset after the onset (seconds).
    offset_to: i64,
    /// Onset wall-clock (in the prior observance's frame),
    /// as unix seconds computed naively (wall as if UTC).
    onset_wall: i64,
    /// Onsets recur yearly (RRULE FREQ=YEARLY present).
    yearly: bool,
}

/// A VTIMEZONE definition: observances by onset.
#[derive(Clone, Debug, Default)]
pub struct TimeZone {
    observances: Vec<Observance>,
}

impl TimeZone {
    /// The UTC offset (seconds) in effect for a wall-clock
    /// time given naively (wall as if UTC seconds). Picks the
    /// observance whose candidate UTC instant is consistent
    /// with the onset table; the fall-back ambiguity resolves
    /// to the earlier (pre-transition) offset, the spring
    /// gap to the pre-gap offset — documented limits.
    #[must_use]
    pub fn offset_for_wall(&self, wall: i64) -> i64 {
        if self.observances.is_empty() {
            return 0;
        }
        // Onset table in UTC: each onset converted with its
        // own offset_from (the standard approximation).
        let year = civil_from_days(wall.div_euclid(86_400)).0;
        let mut onsets: Vec<(i64, i64, i64)> = Vec::new(); // (utc, to, from)
        for obs in &self.observances {
            for y in (year - 1)..=(year + 1) {
                let onset_wall = if obs.yearly {
                    shift_year(obs.onset_wall, y)
                } else if y == civil_from_days(obs.onset_wall.div_euclid(86_400)).0 {
                    obs.onset_wall
                } else {
                    continue;
                };
                onsets.push((onset_wall - obs.offset_from, obs.offset_to, obs.offset_from));
            }
        }
        onsets.sort();
        // Offset in effect at a UTC instant.
        let offset_at = |utc: i64| -> i64 {
            let mut current = onsets.first().map_or(0, |(_, to, _)| *to);
            // Before the first known onset, the earliest
            // observance's offset_from applies.
            if let Some((first_utc, _, from)) = onsets.first() {
                if utc < *first_utc {
                    return *from;
                }
            }
            for (onset_utc, to, _) in &onsets {
                if utc >= *onset_utc {
                    current = *to;
                } else {
                    break;
                }
            }
            current
        };
        // Candidate check: for each distinct offset_to, the
        // candidate instant must actually carry that offset.
        let mut candidates: Vec<i64> = self.observances.iter().map(|o| o.offset_to).collect();
        candidates.sort_unstable();
        candidates.dedup();
        let mut consistent: Vec<i64> = candidates
            .iter()
            .copied()
            .filter(|off| offset_at(wall - off) == *off)
            .collect();
        if consistent.len() == 1 {
            return consistent[0];
        }
        if consistent.len() > 1 {
            // Ambiguous (fall-back): the earlier instant is
            // the pre-transition offset = larger offset for
            // the northern-hemisphere shape; choose the
            // candidate giving the earlier UTC instant.
            consistent.sort_by_key(|off| wall - off);
            return consistent[0];
        }
        // Gap (spring-forward): use the offset in effect at
        // the wall time read as UTC — the pre-gap offset in
        // practice.
        offset_at(wall)
    }
}

/// Move a wall-clock instant to the same month/day/time in
/// another year (Feb 29 clamps to Feb 28).
fn shift_year(wall: i64, year: i64) -> i64 {
    let days = wall.div_euclid(86_400);
    let sod = wall.rem_euclid(86_400);
    let (_, m, d) = civil_from_days(days);
    let d = d.min(days_in_month(year, m));
    days_from_civil(year, m, d) * 86_400 + sod
}

/// All VTIMEZONEs of an object, by TZID.
#[must_use]
pub fn timezones_of(root: &Component) -> BTreeMap<String, TimeZone> {
    let mut zones = BTreeMap::new();
    for child in &root.children {
        if child.name != "VTIMEZONE" {
            continue;
        }
        let Some(tzid) = child.prop("TZID").map(|p| p.text()) else {
            continue;
        };
        let mut tz = TimeZone::default();
        for obs_comp in &child.children {
            if obs_comp.name != "STANDARD" && obs_comp.name != "DAYLIGHT" {
                continue;
            }
            let (Some(from), Some(to), Some(start)) = (
                obs_comp
                    .prop("TZOFFSETFROM")
                    .and_then(|p| parse_utc_offset(&p.value)),
                obs_comp
                    .prop("TZOFFSETTO")
                    .and_then(|p| parse_utc_offset(&p.value)),
                obs_comp
                    .prop("DTSTART")
                    .and_then(|p| parse_naive_datetime(&p.value)),
            ) else {
                continue;
            };
            let yearly = obs_comp
                .prop("RRULE")
                .is_some_and(|p| p.value.to_ascii_uppercase().contains("FREQ=YEARLY"));
            tz.observances.push(Observance {
                offset_from: from,
                offset_to: to,
                onset_wall: start,
                yearly,
            });
        }
        zones.insert(tzid, tz);
    }
    zones
}

/// Parse a UTC offset value (`+HHMM[SS]` / `-HHMM[SS]`).
#[must_use]
pub fn parse_utc_offset(value: &str) -> Option<i64> {
    let (sign, digits) = match value.as_bytes().first()? {
        b'+' => (1i64, &value[1..]),
        b'-' => (-1i64, &value[1..]),
        _ => return None,
    };
    if digits.len() != 4 && digits.len() != 6 {
        return None;
    }
    let h: i64 = digits.get(0..2)?.parse().ok()?;
    let m: i64 = digits.get(2..4)?.parse().ok()?;
    let s: i64 = if digits.len() == 6 {
        digits.get(4..6)?.parse().ok()?
    } else {
        0
    };
    Some(sign * (h * 3600 + m * 60 + s))
}

/// Parse a naive (zone-less) datetime to wall seconds.
fn parse_naive_datetime(value: &str) -> Option<i64> {
    let tv = parse_datetime_value(value, None, &BTreeMap::new()).ok()?;
    match tv {
        TimeValue::DateTime { secs, .. } => Some(secs),
        TimeValue::Date(days) => Some(days * 86_400),
    }
}

/// Parse a DATE or DATE-TIME property value, resolving TZID
/// against `zones`. A `TZID` naming an undefined zone is an
/// error (objects are refused at PUT — fail-closed).
///
/// # Errors
/// [`IcalError::BadDateTime`] on any malformed or
/// out-of-range field, or an unknown TZID.
pub fn parse_datetime_prop(
    prop: &Prop,
    zones: &BTreeMap<String, TimeZone>,
) -> Result<TimeValue, IcalError> {
    parse_datetime_value(&prop.value, prop.param("TZID"), zones)
}

/// Parse the value text itself; `tzid` is the TZID parameter.
pub fn parse_datetime_value(
    value: &str,
    tzid: Option<&str>,
    zones: &BTreeMap<String, TimeZone>,
) -> Result<TimeValue, IcalError> {
    let bad = || IcalError::BadDateTime {
        value: value.to_string(),
    };
    let v = value.trim();
    if v.len() == 8 {
        let year: i64 = v.get(0..4).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
        let month: u32 = v.get(4..6).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
        let day: u32 = v.get(6..8).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
        if month == 0 || day == 0 || day > days_in_month(year, month) {
            return Err(bad());
        }
        return Ok(TimeValue::Date(days_from_civil(year, month, day)));
    }
    if v.len() != 15 && v.len() != 16 {
        return Err(bad());
    }
    let year: i64 = v.get(0..4).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let month: u32 = v.get(4..6).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let day: u32 = v.get(6..8).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    if v.as_bytes().get(8) != Some(&b'T') {
        return Err(bad());
    }
    let hour: i64 = v.get(9..11).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let min: i64 = v.get(11..13).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let sec: i64 = v.get(13..15).and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    if month == 0
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || min > 59
        || sec > 60
    {
        return Err(bad());
    }
    let wall = days_from_civil(year, month, day) * 86_400 + hour * 3600 + min * 60 + sec;
    let zulu = v.len() == 16 && v.as_bytes()[15] == b'Z';
    if v.len() == 16 && !zulu {
        return Err(bad());
    }
    if zulu {
        return Ok(TimeValue::DateTime {
            secs: wall,
            floating: false,
        });
    }
    if let Some(tzid) = tzid {
        let zone = zones.get(tzid).ok_or_else(bad)?;
        let offset = zone.offset_for_wall(wall);
        return Ok(TimeValue::DateTime {
            secs: wall - offset,
            floating: false,
        });
    }
    Ok(TimeValue::DateTime {
        secs: wall,
        floating: true,
    })
}

/// Parse an iCalendar DURATION value to seconds (subset:
/// weeks, days, time — sign honoured).
#[must_use]
pub fn parse_duration(value: &str) -> Option<i64> {
    let (sign, v) = match value.strip_prefix('-') {
        Some(rest) => (-1i64, rest),
        None => (1i64, value.strip_prefix('+').unwrap_or(value)),
    };
    let v = v.strip_prefix('P')?;
    let mut total: i64 = 0;
    if let Some((num, _)) = v.split_once('W') {
        total += num.parse::<i64>().ok()? * 7 * 86_400;
        return Some(sign * total);
    }
    let (date_part, time_part) = match v.split_once('T') {
        Some((d, t)) => (d, Some(t)),
        None => (v, None),
    };
    if let Some((num, _)) = date_part.split_once('D') {
        total += num.parse::<i64>().ok()? * 86_400;
    }
    if let Some(t) = time_part {
        let mut rest = t;
        for (unit, mult) in [('H', 3600i64), ('M', 60), ('S', 1)] {
            if let Some((num, tail)) = rest.split_once(unit) {
                if !num.is_empty() {
                    total += num.parse::<i64>().ok()? * mult;
                }
                rest = tail;
            }
        }
    }
    Some(sign * total)
}

// ---------------------------------------------------------------------
// Recurrence (RFC 5545 §3.3.10, bounded subset per the design
// of record): FREQ in {DAILY, WEEKLY, MONTHLY, YEARLY},
// INTERVAL, COUNT, UNTIL, BYDAY, BYMONTHDAY, BYMONTH; EXDATE
// and RDATE honoured. A rule outside the subset — or one that
// does not parse — is "opaque": the object stores and answers
// as its master occurrence only. Expansion happens at query
// time, in the master's wall-clock frame, bounded by
// EXPANSIONS_MAX generated instances.
// ---------------------------------------------------------------------

/// Recurrence frequency (subset).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Freq {
    /// Daily.
    Daily,
    /// Weekly (weeks start Monday).
    Weekly,
    /// Monthly.
    Monthly,
    /// Yearly.
    Yearly,
}

/// A parsed RRULE in the supported subset.
#[derive(Clone, Debug)]
pub struct RRule {
    /// Frequency.
    pub freq: Freq,
    /// Interval between periods (>= 1).
    pub interval: u32,
    /// Total instance count, if COUNT present.
    pub count: Option<u32>,
    /// Recurrence end, if UNTIL present.
    pub until: Option<TimeValue>,
    /// BYDAY: (ordinal, weekday 0=Sunday..6=Saturday).
    pub byday: Vec<(Option<i8>, u32)>,
    /// BYMONTHDAY: 1..31 or -31..-1.
    pub bymonthday: Vec<i8>,
    /// BYMONTH: 1..12.
    pub bymonth: Vec<u32>,
}

/// Parse an RRULE value. Returns `None` for an opaque rule
/// (unknown FREQ or part, or a malformed number) — the caller
/// treats the object as non-recurring rather than refusing it.
#[must_use]
pub fn parse_rrule(value: &str, zones: &BTreeMap<String, TimeZone>) -> Option<RRule> {
    let mut freq: Option<Freq> = None;
    let mut interval: u32 = 1;
    let mut count: Option<u32> = None;
    let mut until: Option<TimeValue> = None;
    let mut byday = Vec::new();
    let mut bymonthday = Vec::new();
    let mut bymonth = Vec::new();
    for part in value.split(';') {
        let (key, val) = part.split_once('=')?;
        match key.to_ascii_uppercase().as_str() {
            "FREQ" => {
                freq = Some(match val.to_ascii_uppercase().as_str() {
                    "DAILY" => Freq::Daily,
                    "WEEKLY" => Freq::Weekly,
                    "MONTHLY" => Freq::Monthly,
                    "YEARLY" => Freq::Yearly,
                    _ => return None,
                });
            }
            "INTERVAL" => interval = val.parse().ok().filter(|n: &u32| *n >= 1)?,
            "COUNT" => count = Some(val.parse().ok()?),
            "UNTIL" => {
                until = Some(parse_datetime_value(val, None, zones).ok()?);
            }
            "BYDAY" => {
                for token in val.split(',') {
                    byday.push(parse_byday_token(token)?);
                }
            }
            "BYMONTHDAY" => {
                for token in val.split(',') {
                    let n: i8 = token.parse().ok()?;
                    if n == 0 || !(-31..=31).contains(&n) {
                        return None;
                    }
                    bymonthday.push(n);
                }
            }
            "BYMONTH" => {
                for token in val.split(',') {
                    let n: u32 = token.parse().ok()?;
                    if !(1..=12).contains(&n) {
                        return None;
                    }
                    bymonth.push(n);
                }
            }
            "WKST" | "BYSETPOS" | "BYYEARDAY" | "BYWEEKNO" | "BYHOUR" | "BYMINUTE" | "BYSECOND"
            | "BYEASTER" => return None,
            _ => return None,
        }
    }
    Some(RRule {
        freq: freq?,
        interval,
        count,
        until,
        byday,
        bymonthday,
        bymonth,
    })
}

/// Parse one BYDAY token (`MO`, `+2TU`, `-1FR`).
fn parse_byday_token(token: &str) -> Option<(Option<i8>, u32)> {
    let token = token.trim();
    if token.len() < 2 {
        return None;
    }
    let (num_part, day_part) = token.split_at(token.len() - 2);
    let weekday = match day_part.to_ascii_uppercase().as_str() {
        "SU" => 0,
        "MO" => 1,
        "TU" => 2,
        "WE" => 3,
        "TH" => 4,
        "FR" => 5,
        "SA" => 6,
        _ => return None,
    };
    let ordinal = if num_part.is_empty() {
        None
    } else {
        let n: i8 = num_part.parse().ok()?;
        if n == 0 || !(-53..=53).contains(&n) {
            return None;
        }
        Some(n)
    };
    Some((ordinal, weekday))
}

/// The master's DTSTART/DTEND interval: start value and end
/// instant. End falls back to DURATION, then to the RFC
/// defaults (DATE: one day; DATE-TIME: zero duration).
#[must_use]
pub fn event_interval(
    comp: &Component,
    zones: &BTreeMap<String, TimeZone>,
) -> Option<(TimeValue, i64)> {
    let start_prop = comp.prop("DTSTART")?;
    let start = parse_datetime_prop(start_prop, zones).ok()?;
    let start_instant = start.instant();
    if let Some(end_prop) = comp.prop("DTEND") {
        let end = parse_datetime_prop(end_prop, zones).ok()?;
        return Some((start, end.instant()));
    }
    if let Some(dur_prop) = comp.prop("DURATION") {
        if let Some(secs) = parse_duration(&dur_prop.value) {
            return Some((start, start_instant + secs));
        }
    }
    match start {
        TimeValue::Date(_) => Some((start, start_instant + 86_400)),
        TimeValue::DateTime { .. } => Some((start, start_instant)),
    }
}

/// All occurrence start instants of a component whose start
/// falls in `[window_start, window_end)`, bounded by
/// EXPANSIONS_MAX generated instances. EXDATE removes,
/// RDATE adds. A component without DTSTART yields nothing.
#[must_use]
pub fn occurrences(
    comp: &Component,
    zones: &BTreeMap<String, TimeZone>,
    window_start: i64,
    window_end: i64,
) -> Vec<i64> {
    let Some(start_prop) = comp.prop("DTSTART") else {
        return Vec::new();
    };
    let Ok(master) = parse_datetime_prop(start_prop, zones) else {
        return Vec::new();
    };
    let mut out: Vec<i64> = Vec::new();
    let rule = comp
        .prop("RRULE")
        .and_then(|p| parse_rrule(&p.value, zones));
    match rule {
        None => {
            let t = master.instant();
            if t >= window_start && t < window_end {
                out.push(t);
            }
        }
        Some(rule) => {
            expand_rule(
                comp,
                start_prop,
                master,
                &rule,
                zones,
                window_start,
                window_end,
                &mut out,
            );
        }
    }
    // EXDATE removes instants (date values remove whole days).
    for prop in comp.props_named("EXDATE") {
        for token in prop.value.split(',') {
            if let Ok(tv) = parse_datetime_value(token.trim(), prop.param("TZID"), zones) {
                match tv {
                    TimeValue::Date(days) => {
                        out.retain(|t| t.div_euclid(86_400) != days);
                    }
                    TimeValue::DateTime { secs, .. } => {
                        out.retain(|t| *t != secs);
                    }
                }
            }
        }
    }
    // RDATE adds instants.
    for prop in comp.props_named("RDATE") {
        if prop.param("VALUE") == Some("PERIOD") {
            continue; // PERIOD form is outside the subset.
        }
        for token in prop.value.split(',') {
            if let Ok(tv) = parse_datetime_value(token.trim(), prop.param("TZID"), zones) {
                let t = tv.instant();
                if t >= window_start && t < window_end && !out.contains(&t) {
                    out.push(t);
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Generate a rule's occurrences into `out` (window-filtered).
#[allow(clippy::too_many_arguments)]
fn expand_rule(
    _comp: &Component,
    start_prop: &Prop,
    master: TimeValue,
    rule: &RRule,
    zones: &BTreeMap<String, TimeZone>,
    window_start: i64,
    window_end: i64,
    out: &mut Vec<i64>,
) {
    // Wall frame of the master: its written date + time of
    // day; zone re-resolution per occurrence for TZID.
    let raw = start_prop.value.trim();
    let (start_days, start_sod) = wall_parts(raw, master);
    let tzid = start_prop.param("TZID");
    let is_date = matches!(master, TimeValue::Date(_));
    let to_instant = |wall_days: i64, wall_sod: i64| -> i64 {
        let wall = wall_days * 86_400 + wall_sod;
        if is_date {
            return wall;
        }
        match tzid {
            Some(id) => match zones.get(id) {
                Some(zone) => wall - zone.offset_for_wall(wall),
                None => wall,
            },
            None => wall,
        }
    };
    let mut generated: u32 = 0;
    let mut periods: usize = 0;
    let periods_max = EXPANSIONS_MAX * 64;
    let mut period = 0i64;
    'periods: loop {
        if periods >= periods_max || generated as usize >= EXPANSIONS_MAX {
            break;
        }
        periods += 1;
        let days = period_days(rule, start_days, period);
        period += 1;
        let Some(days) = days else { break };
        for day in days {
            // Stop once candidates are certainly past the
            // window (2-day margin covers every zone offset).
            if day * 86_400 > window_end + 2 * 86_400 && generated > 0 {
                break 'periods;
            }
            let instant = to_instant(day, start_sod);
            if let Some(until) = rule.until {
                let past = match (until, master) {
                    (TimeValue::Date(ud), TimeValue::DateTime { .. }) => day > ud,
                    _ => instant > until.instant(),
                };
                if past {
                    break 'periods;
                }
            }
            generated += 1;
            if let Some(count) = rule.count {
                if generated > count {
                    break 'periods;
                }
            }
            if generated as usize > EXPANSIONS_MAX {
                break 'periods;
            }
            if instant >= window_start && instant < window_end {
                out.push(instant);
            }
        }
    }
}

/// The master's written wall (days, seconds of day).
fn wall_parts(raw: &str, master: TimeValue) -> (i64, i64) {
    if raw.len() >= 15 {
        if let (Ok(y), Ok(m), Ok(d)) = (
            raw[0..4].parse::<i64>(),
            raw[4..6].parse::<u32>(),
            raw[6..8].parse::<u32>(),
        ) {
            let days = days_from_civil(y, m, d);
            let sod = raw
                .get(9..15)
                .and_then(|t| {
                    let h: i64 = t.get(0..2)?.parse().ok()?;
                    let mi: i64 = t.get(2..4)?.parse().ok()?;
                    let s: i64 = t.get(4..6)?.parse().ok()?;
                    Some(h * 3600 + mi * 60 + s)
                })
                .unwrap_or(0);
            return (days, sod);
        }
    }
    match master {
        TimeValue::Date(days) => (days, 0),
        TimeValue::DateTime { secs, .. } => (secs.div_euclid(86_400), secs.rem_euclid(86_400)),
    }
}

/// Candidate days of one recurrence period (sorted, deduped).
/// `period` counts periods from the master's period. Returns
/// None when the period is certainly beyond any horizon the
/// caller can use (year overflow guard).
fn period_days(rule: &RRule, start_days: i64, period: i64) -> Option<Vec<i64>> {
    let (sy, sm, sd) = civil_from_days(start_days);
    let step = i64::from(rule.interval);
    let mut days: Vec<i64> = Vec::new();
    match rule.freq {
        Freq::Daily => {
            let day = start_days + period * step;
            if day_passes_filters(rule, day) {
                days.push(day);
            }
        }
        Freq::Weekly => {
            // Monday of the master's week.
            let monday = start_days - i64::from((weekday_from_days(start_days) + 6) % 7);
            let week_start = monday + period * step * 7;
            let wanted: Vec<u32> = if rule.byday.is_empty() {
                vec![weekday_from_days(start_days)]
            } else {
                rule.byday.iter().map(|(_, wd)| *wd).collect()
            };
            for wd in wanted {
                // Offset of weekday wd from Monday.
                let offset = i64::from((wd + 6) % 7);
                let day = week_start + offset;
                if day >= start_days && day_passes_filters(rule, day) {
                    days.push(day);
                }
            }
        }
        Freq::Monthly => {
            let total = (sm as i64 - 1) + period * step;
            let year = sy + total.div_euclid(12);
            let month = u32::try_from(total.rem_euclid(12) + 1).unwrap_or(1);
            if year > 9_999 {
                return None;
            }
            days = month_days(rule, year, month, sd, start_days);
        }
        Freq::Yearly => {
            let year = sy + period * step;
            if year > 9_999 {
                return None;
            }
            let months: Vec<u32> = if !rule.bymonth.is_empty() {
                rule.bymonth.clone()
            } else if rule.bymonthday.is_empty() && rule.byday.is_empty() {
                vec![sm]
            } else {
                (1..=12).collect()
            };
            for month in months {
                days.extend(month_days(rule, year, month, sd, start_days));
            }
        }
    }
    days.sort_unstable();
    days.dedup();
    // Instances before the master are not part of the set
    // (matters for MONTHLY/YEARLY first-period BYxxx days).
    if period == 0 {
        days.retain(|d| *d >= start_days);
    }
    Some(days)
}

/// BYMONTH / BYMONTHDAY filters (DAILY and WEEKLY candidates;
/// MONTHLY/YEARLY select by construction instead).
fn day_passes_filters(rule: &RRule, day: i64) -> bool {
    let (_, month, monthday) = civil_from_days(day);
    if !rule.bymonth.is_empty() && !rule.bymonth.contains(&month) {
        return false;
    }
    if matches!(rule.freq, Freq::Daily) {
        if !rule.bymonthday.is_empty()
            && !rule
                .bymonthday
                .iter()
                .any(|md| monthday_matches(*md, day, monthday))
        {
            return false;
        }
        if !rule.byday.is_empty()
            && !rule
                .byday
                .iter()
                .any(|(_, wd)| *wd == weekday_from_days(day))
        {
            return false;
        }
    }
    true
}

/// Does a BYMONTHDAY entry select this day of the month?
fn monthday_matches(entry: i8, day: i64, monthday: u32) -> bool {
    let (year, month, _) = civil_from_days(day);
    let dim = i64::from(days_in_month(year, month));
    let md = i64::from(monthday);
    if entry > 0 {
        md == i64::from(entry)
    } else {
        md == dim + i64::from(entry) + 1
    }
}

/// Days selected inside one month by BYMONTHDAY / BYDAY, or
/// the master's month-day when neither is present.
fn month_days(rule: &RRule, year: i64, month: u32, master_day: u32, start_days: i64) -> Vec<i64> {
    let dim = days_in_month(year, month);
    let mut days = Vec::new();
    let first = days_from_civil(year, month, 1);
    if rule.bymonthday.is_empty() && rule.byday.is_empty() {
        if master_day <= dim {
            days.push(days_from_civil(year, month, master_day));
        }
        return days;
    }
    for md in &rule.bymonthday {
        let day_of_month = if *md > 0 {
            i64::from(*md)
        } else {
            i64::from(dim) + i64::from(*md) + 1
        };
        if (1..=i64::from(dim)).contains(&day_of_month) {
            days.push(first + day_of_month - 1);
        }
    }
    for (ordinal, wd) in &rule.byday {
        // Weekdays of this month matching wd.
        let mut matching: Vec<i64> = Vec::new();
        for d in 0..i64::from(dim) {
            if weekday_from_days(first + d) == *wd {
                matching.push(first + d);
            }
        }
        match ordinal {
            None => days.extend(matching),
            Some(n) if *n > 0 => {
                if let Some(d) = matching.get(usize::try_from(n - 1).unwrap_or(0)) {
                    days.push(*d);
                }
            }
            Some(n) => {
                let idx = i64::try_from(matching.len()).unwrap_or(0) + i64::from(*n);
                if idx >= 0 {
                    if let Some(d) = matching.get(usize::try_from(idx).unwrap_or(0)) {
                        days.push(*d);
                    }
                }
            }
        }
    }
    let _ = start_days;
    days
}
