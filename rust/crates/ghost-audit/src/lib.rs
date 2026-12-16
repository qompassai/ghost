//! ghost-audit — the Ghost control plane's append-only,
//! hash-chained audit log. This crate is the format's
//! reference implementation (SPEC.md §8).
//!
//! Format: one JSON object per line. Each record carries the
//! SHA-256 of its canonical byte layout chained over the
//! previous record's hash, so any edit, deletion, or reorder
//! of history breaks verification at the first touched
//! record. Opening an existing log re-verifies the whole
//! chain before anything is appended: a log the daemon cannot
//! verify is evidence it must not extend.
//!
//! Details never carry secrets — callers record parameter
//! digests, not parameter values, for action records.

#![forbid(unsafe_code)]

mod sha256;

pub use sha256::{HexError, from_hex, sha256, to_hex};

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::Path;

/// Maximum bytes in one rendered record line.
pub const RECORD_BYTES_MAX: usize = 8192;

/// Maximum bytes in a record's `detail` string.
pub const DETAIL_BYTES_MAX: usize = 1024;

/// Maximum bytes in a record's `actor` string.
pub const ACTOR_BYTES_MAX: usize = 128;

/// Maximum records verified in one open scan.
pub const OPEN_SCAN_RECORDS_MAX: u64 = 1_000_000;

/// The kind of an audit record. The tag byte is part of the
/// canonical hash input; the name is the on-disk spelling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuditKind {
    /// Daemon start; the genesis record's kind.
    DaemonStart,
    /// An observe-class tool call.
    ObserveCall,
    /// An action was proposed (approval pending or refused).
    ActionProposed,
    /// The guard permitted an action.
    ActionPermitted,
    /// The guard refused an action.
    ActionRefused,
    /// An action executed successfully.
    ActionExecuted,
    /// An action execution failed.
    ActionFailed,
    /// An operator approval was consumed.
    ApprovalSpent,
    /// Autonomy switch state as observed by the daemon.
    AutonomyObserved,
    /// A chain verification completed.
    ChainVerified,
    /// An A2A task changed lifecycle state (SPEC.md §5).
    TaskTransition,
}

impl AuditKind {
    /// Stable tag byte for the canonical hash input.
    #[must_use]
    pub fn tag(self) -> u8 {
        match self {
            Self::DaemonStart => 1,
            Self::ObserveCall => 2,
            Self::ActionProposed => 3,
            Self::ActionPermitted => 4,
            Self::ActionRefused => 5,
            Self::ActionExecuted => 6,
            Self::ActionFailed => 7,
            Self::ApprovalSpent => 8,
            Self::AutonomyObserved => 9,
            Self::ChainVerified => 10,
            Self::TaskTransition => 11,
        }
    }

    /// On-disk name of the kind.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::DaemonStart => "daemon_start",
            Self::ObserveCall => "observe_call",
            Self::ActionProposed => "action_proposed",
            Self::ActionPermitted => "action_permitted",
            Self::ActionRefused => "action_refused",
            Self::ActionExecuted => "action_executed",
            Self::ActionFailed => "action_failed",
            Self::ApprovalSpent => "approval_spent",
            Self::AutonomyObserved => "autonomy_observed",
            Self::ChainVerified => "chain_verified",
            Self::TaskTransition => "task_transition",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "daemon_start" => Some(Self::DaemonStart),
            "observe_call" => Some(Self::ObserveCall),
            "action_proposed" => Some(Self::ActionProposed),
            "action_permitted" => Some(Self::ActionPermitted),
            "action_refused" => Some(Self::ActionRefused),
            "action_executed" => Some(Self::ActionExecuted),
            "action_failed" => Some(Self::ActionFailed),
            "approval_spent" => Some(Self::ApprovalSpent),
            "autonomy_observed" => Some(Self::AutonomyObserved),
            "chain_verified" => Some(Self::ChainVerified),
            "task_transition" => Some(Self::TaskTransition),
            _ => None,
        }
    }
}

/// The hash of the canonical record layout:
/// `seq ‖ ts ‖ len(actor) ‖ actor ‖ kind tag ‖ len(detail) ‖
/// detail ‖ prev_hash`, lengths as big-endian u32.
fn record_hash(
    seq: u64,
    ts_unix: u64,
    actor: &str,
    kind: AuditKind,
    detail: &str,
    prev_hash: &[u8; 32],
) -> [u8; 32] {
    let mut input = Vec::with_capacity(64 + actor.len() + detail.len());
    input.extend_from_slice(&seq.to_be_bytes());
    input.extend_from_slice(&ts_unix.to_be_bytes());
    input.extend_from_slice(&(actor.len() as u32).to_be_bytes());
    input.extend_from_slice(actor.as_bytes());
    input.push(kind.tag());
    input.extend_from_slice(&(detail.len() as u32).to_be_bytes());
    input.extend_from_slice(detail.as_bytes());
    input.extend_from_slice(prev_hash);
    sha256(&input)
}

fn escape_json(text: &str, out: &mut String) {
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
}

fn render_record(
    seq: u64,
    ts_unix: u64,
    actor: &str,
    kind: AuditKind,
    detail: &str,
    prev_hash: &[u8; 32],
    hash: &[u8; 32],
) -> String {
    let mut line = String::with_capacity(256 + actor.len() + detail.len());
    line.push_str("{\"seq\":");
    line.push_str(&seq.to_string());
    line.push_str(",\"ts_unix\":");
    line.push_str(&ts_unix.to_string());
    line.push_str(",\"actor\":\"");
    escape_json(actor, &mut line);
    line.push_str("\",\"kind\":\"");
    line.push_str(kind.name());
    line.push_str("\",\"detail\":\"");
    escape_json(detail, &mut line);
    line.push_str("\",\"prev_hash\":\"");
    line.push_str(&to_hex(prev_hash));
    line.push_str("\",\"hash\":\"");
    line.push_str(&to_hex(hash));
    line.push_str("\"}");
    line
}

/// An opened, verified audit log ready to append.
#[derive(Debug)]
pub struct AuditLog {
    file: File,
    next_seq: u64,
    prev_hash: [u8; 32],
}

impl AuditLog {
    /// Opens the log at `path`, creating it if absent.
    ///
    /// An existing log is fully re-verified (sequence,
    /// linkage, and every record hash) before this returns;
    /// the append position is the verified head.
    ///
    /// # Errors
    /// Returns [`AuditError::ChainBroken`] at the first
    /// record whose linkage or hash fails,
    /// [`AuditError::Malformed`] for a line that does not
    /// parse as this format (including a torn final write),
    /// [`AuditError::ScanLimitExceeded`] past
    /// [`OPEN_SCAN_RECORDS_MAX`] records, and
    /// [`AuditError::Io`] for filesystem failures.
    pub fn open(path: &Path) -> Result<Self, AuditError> {
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .create(true)
            .open(path)?;
        let (next_seq, prev_hash) = verify_chain(&mut file, None)?;
        Ok(Self {
            file,
            next_seq,
            prev_hash,
        })
    }

    /// The sequence number the next record will carry.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.next_seq
    }

    /// The current chain head hash (all-zero before genesis).
    #[must_use]
    pub fn head_hash(&self) -> [u8; 32] {
        self.prev_hash
    }

    /// Appends one record and returns its hash. The write is
    /// flushed and synced before the in-memory head advances,
    /// so a crash cannot leave the daemon believing a record
    /// exists that the log does not hold.
    ///
    /// # Errors
    /// Returns [`AuditError::FieldTooLong`] if `actor` or
    /// `detail` exceeds its bound,
    /// [`AuditError::RecordTooLarge`] if the rendered line
    /// exceeds [`RECORD_BYTES_MAX`], and [`AuditError::Io`]
    /// for filesystem failures.
    pub fn append(
        &mut self,
        ts_unix: u64,
        actor: &str,
        kind: AuditKind,
        detail: &str,
    ) -> Result<[u8; 32], AuditError> {
        if actor.len() > ACTOR_BYTES_MAX {
            return Err(AuditError::FieldTooLong {
                field: "actor",
                bytes: actor.len(),
                max: ACTOR_BYTES_MAX,
            });
        }
        if detail.len() > DETAIL_BYTES_MAX {
            return Err(AuditError::FieldTooLong {
                field: "detail",
                bytes: detail.len(),
                max: DETAIL_BYTES_MAX,
            });
        }
        let hash = record_hash(self.next_seq, ts_unix, actor, kind, detail, &self.prev_hash);
        let line = render_record(
            self.next_seq,
            ts_unix,
            actor,
            kind,
            detail,
            &self.prev_hash,
            &hash,
        );
        if line.len() > RECORD_BYTES_MAX {
            return Err(AuditError::RecordTooLarge {
                bytes: line.len(),
                max: RECORD_BYTES_MAX,
            });
        }
        self.file.write_all(line.as_bytes())?;
        self.file.write_all(b"\n")?;
        self.file.sync_data()?;
        self.prev_hash = hash;
        self.next_seq += 1;
        Ok(hash)
    }
}

/// One verified audit record, as read back by
/// [`read_verified`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuditRecord {
    /// Sequence number (0-based, gapless).
    pub seq: u64,
    /// Record timestamp, unix seconds.
    pub ts_unix: u64,
    /// Who acted.
    pub actor: String,
    /// What happened.
    pub kind: AuditKind,
    /// Bounded, secret-free detail.
    pub detail: String,
    /// Hash of the previous record (all-zero at genesis).
    pub prev_hash: [u8; 32],
    /// This record's hash.
    pub hash: [u8; 32],
}

/// Reads a whole audit log, verifying the chain exactly as
/// [`AuditLog::open`] does, and returns the records. A log
/// that does not exist reads as empty.
///
/// # Errors
/// The same verification errors as [`AuditLog::open`]: a
/// tampered or torn log is refused, never partially read.
pub fn read_verified(path: &Path) -> Result<Vec<AuditRecord>, AuditError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut file = File::open(path)?;
    let mut records = Vec::new();
    verify_chain(&mut file, Some(&mut records))?;
    Ok(records)
}

fn verify_chain(
    file: &mut File,
    mut collect: Option<&mut Vec<AuditRecord>>,
) -> Result<(u64, [u8; 32]), AuditError> {
    file.seek(SeekFrom::Start(0))?;
    let mut reader = BufReader::new(file);
    let mut expected_seq: u64 = 0;
    let mut prev_hash = [0u8; 32];
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            break;
        }
        if expected_seq >= OPEN_SCAN_RECORDS_MAX {
            return Err(AuditError::ScanLimitExceeded {
                max: OPEN_SCAN_RECORDS_MAX,
            });
        }
        if !line.ends_with('\n') {
            // A final line without its terminator is a torn
            // write: evidence, not a log to extend.
            return Err(AuditError::Malformed { line: expected_seq });
        }
        let parsed = parse_record(line.trim_end_matches('\n'))
            .ok_or(AuditError::Malformed { line: expected_seq })?;
        if parsed.seq != expected_seq || parsed.prev_hash != prev_hash {
            return Err(AuditError::ChainBroken { seq: expected_seq });
        }
        let recomputed = record_hash(
            parsed.seq,
            parsed.ts_unix,
            &parsed.actor,
            parsed.kind,
            &parsed.detail,
            &parsed.prev_hash,
        );
        if recomputed != parsed.hash {
            return Err(AuditError::ChainBroken { seq: expected_seq });
        }
        if let Some(records) = collect.as_deref_mut() {
            records.push(AuditRecord {
                seq: parsed.seq,
                ts_unix: parsed.ts_unix,
                actor: parsed.actor,
                kind: parsed.kind,
                detail: parsed.detail,
                prev_hash: parsed.prev_hash,
                hash: parsed.hash,
            });
        }
        prev_hash = parsed.hash;
        expected_seq += 1;
    }
    // The file was opened with O_APPEND, so appends land at
    // the true end regardless of the read position left here.
    Ok((expected_seq, prev_hash))
}

struct ParsedRecord {
    seq: u64,
    ts_unix: u64,
    actor: String,
    kind: AuditKind,
    detail: String,
    prev_hash: [u8; 32],
    hash: [u8; 32],
}

/// A minimal cursor parser for exactly the line format this
/// crate emits. Anything else is malformed by definition.
struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn expect(&mut self, literal: &str) -> Option<()> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Some(())
        } else {
            None
        }
    }

    fn u64(&mut self) -> Option<u64> {
        let start = self.pos;
        let mut value: u64 = 0;
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            value = value
                .checked_mul(10)?
                .checked_add(u64::from(self.bytes[self.pos] - b'0'))?;
            self.pos += 1;
        }
        if self.pos == start { None } else { Some(value) }
    }

    fn string(&mut self) -> Option<String> {
        let mut out = String::new();
        loop {
            let byte = *self.bytes.get(self.pos)?;
            self.pos += 1;
            match byte {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = self.bytes.get(self.pos..self.pos + 4)?;
                            let hex = std::str::from_utf8(hex).ok()?;
                            let code = u32::from_str_radix(hex, 16).ok()?;
                            out.push(char::from_u32(code)?);
                            self.pos += 4;
                        }
                        _ => return None,
                    }
                }
                _ => {
                    // Reassemble the UTF-8 sequence starting
                    // at this byte.
                    let rest = &self.bytes[self.pos - 1..];
                    let width = utf8_width(rest[0])?;
                    let chunk = rest.get(..width)?;
                    out.push_str(std::str::from_utf8(chunk).ok()?);
                    self.pos += width - 1;
                }
            }
        }
    }

    fn hex_digest(&mut self) -> Option<[u8; 32]> {
        let text = self.bytes.get(self.pos..self.pos + 64)?;
        let text = std::str::from_utf8(text).ok()?;
        let digest = from_hex(text).ok()?;
        self.pos += 64;
        Some(digest)
    }

    fn at_end(&self) -> bool {
        self.pos == self.bytes.len()
    }
}

fn utf8_width(first: u8) -> Option<usize> {
    match first {
        0x00..=0x7f => Some(1),
        0xc2..=0xdf => Some(2),
        0xe0..=0xef => Some(3),
        0xf0..=0xf4 => Some(4),
        _ => None,
    }
}

fn parse_record(line: &str) -> Option<ParsedRecord> {
    let mut cur = Cursor::new(line);
    cur.expect("{\"seq\":")?;
    let seq = cur.u64()?;
    cur.expect(",\"ts_unix\":")?;
    let ts_unix = cur.u64()?;
    cur.expect(",\"actor\":\"")?;
    let actor = cur.string()?;
    cur.expect(",\"kind\":\"")?;
    let kind = AuditKind::from_name(&cur.string()?)?;
    cur.expect(",\"detail\":\"")?;
    let detail = cur.string()?;
    cur.expect(",\"prev_hash\":\"")?;
    let prev_hash = cur.hex_digest()?;
    cur.expect("\",\"hash\":\"")?;
    let hash = cur.hex_digest()?;
    cur.expect("\"}")?;
    if !cur.at_end() {
        return None;
    }
    Some(ParsedRecord {
        seq,
        ts_unix,
        actor,
        kind,
        detail,
        prev_hash,
        hash,
    })
}

/// Audit log failures.
#[derive(Debug)]
pub enum AuditError {
    /// Filesystem failure.
    Io(std::io::Error),
    /// A field exceeded its byte bound.
    FieldTooLong {
        /// The field name ("actor" or "detail").
        field: &'static str,
        /// Presented length in bytes.
        bytes: usize,
        /// Maximum length in bytes.
        max: usize,
    },
    /// The rendered record exceeded its byte bound.
    RecordTooLarge {
        /// Rendered length in bytes.
        bytes: usize,
        /// Maximum length in bytes.
        max: usize,
    },
    /// Record at this sequence failed linkage or hash
    /// verification.
    ChainBroken {
        /// Sequence of the first broken record.
        seq: u64,
    },
    /// Line at this sequence does not parse as the format.
    Malformed {
        /// Sequence (line number) of the malformed record.
        line: u64,
    },
    /// The open scan exceeded its record bound.
    ScanLimitExceeded {
        /// Maximum records per scan.
        max: u64,
    },
}

impl fmt::Display for AuditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "audit log I/O failed: {err}"),
            Self::FieldTooLong { field, bytes, max } => {
                write!(f, "audit field {field} is {bytes} bytes, max is {max}")
            }
            Self::RecordTooLarge { bytes, max } => {
                write!(f, "audit record is {bytes} bytes, max is {max}")
            }
            Self::ChainBroken { seq } => {
                write!(f, "audit chain broken at record {seq}")
            }
            Self::Malformed { line } => {
                write!(f, "audit record {line} is malformed")
            }
            Self::ScanLimitExceeded { max } => {
                write!(f, "audit open scan exceeded {max} records")
            }
        }
    }
}

impl std::error::Error for AuditError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<std::io::Error> for AuditError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ghost-audit-test-{}-{name}", std::process::id()))
    }

    #[test]
    fn append_and_reopen_continues_chain() {
        let path = temp_path("roundtrip");
        let _ = std::fs::remove_file(&path);
        {
            let mut log = AuditLog::open(&path).unwrap();
            assert_eq!(log.next_seq(), 0);
            assert_eq!(log.head_hash(), [0u8; 32]);
            log.append(100, "ghostd", AuditKind::DaemonStart, "genesis")
                .unwrap();
            log.append(101, "agent", AuditKind::ObserveCall, "ghost_status")
                .unwrap();
            log.append(102, "ghostd", AuditKind::ChainVerified, "ok")
                .unwrap();
            assert_eq!(log.next_seq(), 3);
        }
        {
            let mut log = AuditLog::open(&path).unwrap();
            assert_eq!(log.next_seq(), 3);
            assert_ne!(log.head_hash(), [0u8; 32]);
            log.append(103, "agent", AuditKind::ObserveCall, "again")
                .unwrap();
            assert_eq!(log.next_seq(), 4);
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn tampered_history_trips_chain_verification() {
        // Planted control: edit one character of a recorded
        // detail; reopening must refuse with ChainBroken.
        let path = temp_path("tamper");
        let _ = std::fs::remove_file(&path);
        {
            let mut log = AuditLog::open(&path).unwrap();
            log.append(100, "ghostd", AuditKind::DaemonStart, "genesis")
                .unwrap();
            log.append(101, "agent", AuditKind::ActionRefused, "queue flush")
                .unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let forged = text.replacen("queue flush", "queue flush!", 1);
        assert_ne!(text, forged);
        std::fs::write(&path, forged).unwrap();
        match AuditLog::open(&path) {
            Err(AuditError::ChainBroken { seq }) => assert_eq!(seq, 1),
            other => panic!("expected ChainBroken at 1, got {other:?}"),
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn torn_final_write_is_malformed() {
        let path = temp_path("torn");
        let _ = std::fs::remove_file(&path);
        {
            let mut log = AuditLog::open(&path).unwrap();
            log.append(100, "ghostd", AuditKind::DaemonStart, "genesis")
                .unwrap();
        }
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"{\"seq\":1,\"ts_unix\":").unwrap();
        drop(file);
        match AuditLog::open(&path) {
            Err(AuditError::Malformed { line }) => assert_eq!(line, 1),
            other => panic!("expected Malformed at 1, got {other:?}"),
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn oversized_fields_refused() {
        let path = temp_path("bounds");
        let _ = std::fs::remove_file(&path);
        let mut log = AuditLog::open(&path).unwrap();
        let big = "x".repeat(DETAIL_BYTES_MAX + 1);
        assert!(matches!(
            log.append(1, "ghostd", AuditKind::ObserveCall, &big),
            Err(AuditError::FieldTooLong {
                field: "detail",
                ..
            })
        ));
        assert_eq!(log.next_seq(), 0);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn escaping_round_trips_through_verification() {
        let path = temp_path("escape");
        let _ = std::fs::remove_file(&path);
        {
            let mut log = AuditLog::open(&path).unwrap();
            log.append(
                7,
                "agent \"quoted\" \\ path",
                AuditKind::ActionProposed,
                "line\nbreak\ttab and unicode ☃",
            )
            .unwrap();
        }
        // Reopen verifies the chain, which requires the
        // parser to reproduce the exact original strings.
        let log = AuditLog::open(&path).unwrap();
        assert_eq!(log.next_seq(), 1);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn read_verified_returns_records_and_trips_on_tamper() {
        let path = temp_path("readback");
        let _ = std::fs::remove_file(&path);
        {
            let mut log = AuditLog::open(&path).unwrap();
            log.append(100, "ghostd", AuditKind::DaemonStart, "genesis")
                .unwrap();
            log.append(101, "agent", AuditKind::ActionProposed, "digest=aa")
                .unwrap();
        }
        let records = read_verified(&path).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].kind, AuditKind::ActionProposed);
        assert_eq!(records[1].detail, "digest=aa");
        assert_eq!(records[1].prev_hash, records[0].hash);
        // Planted control: the read path verifies, it does
        // not merely parse.
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, text.replacen("genesis", "genesis!", 1)).unwrap();
        assert!(matches!(
            read_verified(&path),
            Err(AuditError::ChainBroken { seq: 0 })
        ));
        std::fs::remove_file(&path).unwrap();
        // A missing log reads as empty, not as an error.
        assert_eq!(read_verified(&path).unwrap().len(), 0);
    }

    #[test]
    fn kind_names_and_tags_are_stable() {
        let kinds = [
            AuditKind::DaemonStart,
            AuditKind::ObserveCall,
            AuditKind::ActionProposed,
            AuditKind::ActionPermitted,
            AuditKind::ActionRefused,
            AuditKind::ActionExecuted,
            AuditKind::ActionFailed,
            AuditKind::ApprovalSpent,
            AuditKind::AutonomyObserved,
            AuditKind::ChainVerified,
            AuditKind::TaskTransition,
        ];
        for kind in kinds {
            assert_eq!(AuditKind::from_name(kind.name()), Some(kind));
        }
        let mut tags: Vec<u8> = kinds.iter().map(|k| k.tag()).collect();
        tags.sort_unstable();
        tags.dedup();
        assert_eq!(tags.len(), kinds.len());
    }
}
