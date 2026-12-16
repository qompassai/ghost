//! The operator-approval channel (SPEC.md §6): approvals
//! are artefacts in a root-owned drop directory, written by
//! `ghostctl approve` running as the Owner on the host —
//! never by an MCP or A2A call. The daemon resolves a
//! call's `approval_digest` reference against the channel,
//! and enforces single use through a spent set rebuilt from
//! the audit log at startup and extended as approvals are
//! consumed (SPEC.md §4.3).

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use ghost_audit::AuditRecord;
use ghost_guard::{APPROVAL_TTL_SECONDS_MAX, Approval};
use serde::{Deserialize, Serialize};

/// Maximum bytes in an approver identity string.
pub const APPROVER_BYTES_MAX: usize = 64;

/// One approval artefact (`<digest-hex>.json` in the drop
/// directory).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ApprovalArtefact {
    /// Approved action digest, hex.
    pub digest: String,
    /// Issue time, unix seconds.
    pub issued: u64,
    /// Expiry time, unix seconds (exclusive).
    pub expires: u64,
    /// Who approved (the Owner's local identity).
    pub approver: String,
}

/// One denial artefact (`<digest-hex>.denied.json`): a
/// denied proposal cannot be re-proposed unchanged within
/// its horizon (SPEC.md §6 step 4).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DenialArtefact {
    /// Denied action digest, hex.
    pub digest: String,
    /// The denial is in force until this unix time.
    pub expires: u64,
    /// Who denied.
    pub approver: String,
}

/// The daemon's view of the approval channel: the drop
/// directory plus the spent set.
#[derive(Debug)]
pub struct ApprovalStore {
    dir: PathBuf,
    spent: HashSet<[u8; 32]>,
}

impl ApprovalStore {
    /// Opens the channel, rebuilding the spent set from the
    /// audit log's `approval_spent` records (their details
    /// carry the spent digests, SPEC.md §8).
    #[must_use]
    pub fn open(dir: PathBuf, audit_records: &[AuditRecord]) -> Self {
        let mut spent = HashSet::new();
        for record in audit_records {
            if record.kind == ghost_audit::AuditKind::ApprovalSpent {
                if let Some(digest) = detail_digest(&record.detail) {
                    spent.insert(digest);
                }
            }
        }
        Self { dir, spent }
    }

    /// Whether this digest's approval has already been
    /// consumed. A spent digest presented again is refused
    /// as a mismatch (SPEC.md §4.3).
    #[must_use]
    pub fn is_spent(&self, digest: &[u8; 32]) -> bool {
        self.spent.contains(digest)
    }

    /// Resolves a presented digest to its approval. Returns
    /// `None` when no artefact exists for the digest, and
    /// `Err` when an artefact exists but is malformed or
    /// outside the approval bounds.
    pub fn lookup(&self, digest: &[u8; 32]) -> Option<Result<Approval, String>> {
        let path = self
            .dir
            .join(format!("{}.json", ghost_audit::to_hex(digest)));
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => return None,
        };
        Some(parse_approval(&text, digest))
    }

    /// Whether a denial for this digest is in force at
    /// `now_unix`.
    #[must_use]
    pub fn denied(&self, digest: &[u8; 32], now_unix: u64) -> bool {
        let path = self
            .dir
            .join(format!("{}.denied.json", ghost_audit::to_hex(digest)));
        let Ok(text) = std::fs::read_to_string(&path) else {
            return false;
        };
        let Ok(denial) = serde_json::from_str::<DenialArtefact>(&text) else {
            return false;
        };
        denial.digest == ghost_audit::to_hex(digest) && now_unix < denial.expires
    }

    /// Marks a digest spent. The audit log is the durable
    /// record (the daemon appends `ApprovalSpent` itself);
    /// removing the artefact file is best-effort hygiene —
    /// the spent set, not the file's absence, enforces
    /// single use.
    pub fn mark_spent(&mut self, digest: &[u8; 32]) {
        self.spent.insert(*digest);
        let path = self
            .dir
            .join(format!("{}.json", ghost_audit::to_hex(digest)));
        let _ = std::fs::remove_file(path);
    }
}

fn parse_approval(text: &str, expected: &[u8; 32]) -> Result<Approval, String> {
    let artefact: ApprovalArtefact =
        serde_json::from_str(text).map_err(|e| format!("approval artefact parse: {e}"))?;
    let digest = ghost_audit::from_hex(&artefact.digest)
        .map_err(|_| "approval artefact digest is not hex".to_owned())?;
    if digest != *expected {
        return Err("approval artefact digest does not match its file name".to_owned());
    }
    if artefact.approver.is_empty() || artefact.approver.len() > APPROVER_BYTES_MAX {
        return Err("approval artefact approver is out of bounds".to_owned());
    }
    Approval::new(digest, artefact.issued, artefact.expires)
        .map_err(|e| format!("approval artefact window: {e}"))
}

/// Extracts the `digest=<hex>` field from an audit detail.
#[must_use]
pub fn detail_digest(detail: &str) -> Option<[u8; 32]> {
    let start = detail.find("digest=")? + "digest=".len();
    let hex: String = detail[start..]
        .chars()
        .take_while(|c| c.is_ascii_hexdigit())
        .collect();
    ghost_audit::from_hex(&hex).ok()
}

/// Writes an approval artefact atomically. Called by
/// `ghostctl`, never by the daemon.
///
/// # Errors
/// Returns a description of the validation or I/O failure.
pub fn write_approval(dir: &Path, artefact: &ApprovalArtefact) -> Result<PathBuf, String> {
    let digest = ghost_audit::from_hex(&artefact.digest)
        .map_err(|_| "digest is not a 32-byte hex string".to_owned())?;
    Approval::new(digest, artefact.issued, artefact.expires)
        .map_err(|e| format!("approval window: {e}"))?;
    if artefact.expires - artefact.issued > APPROVAL_TTL_SECONDS_MAX {
        return Err("approval TTL exceeds the 15-minute bound".to_owned());
    }
    write_artefact(dir, &format!("{}.json", artefact.digest), artefact)
}

/// Writes a denial artefact atomically. Called by
/// `ghostctl`, never by the daemon.
///
/// # Errors
/// Returns a description of the validation or I/O failure.
pub fn write_denial(dir: &Path, denial: &DenialArtefact) -> Result<PathBuf, String> {
    ghost_audit::from_hex(&denial.digest)
        .map_err(|_| "digest is not a 32-byte hex string".to_owned())?;
    write_artefact(dir, &format!("{}.denied.json", denial.digest), denial)
}

fn write_artefact<T: Serialize>(dir: &Path, name: &str, value: &T) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("approval dir: {e}"))?;
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let temp = dir.join(format!(".{name}.tmp"));
    {
        let mut handle = std::fs::File::create(&temp).map_err(|e| e.to_string())?;
        handle
            .write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
        handle.sync_data().map_err(|e| e.to_string())?;
    }
    let target = dir.join(name);
    std::fs::rename(&temp, &target).map_err(|e| e.to_string())?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ghostd-approval-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn approval_round_trip_and_single_use() {
        let dir = temp_dir("roundtrip");
        let digest = [7u8; 32];
        let artefact = ApprovalArtefact {
            digest: ghost_audit::to_hex(&digest),
            issued: 1_000,
            expires: 1_600,
            approver: "owner".to_owned(),
        };
        write_approval(&dir, &artefact).unwrap();
        let mut store = ApprovalStore::open(dir.clone(), &[]);
        let approval = store.lookup(&digest).expect("artefact exists").unwrap();
        assert_eq!(approval.digest, digest);
        assert!(!store.is_spent(&digest));
        store.mark_spent(&digest);
        assert!(store.is_spent(&digest));
        // The spent set rebuilds from audit records.
        let records = vec![AuditRecord {
            seq: 0,
            ts_unix: 1_700,
            actor: "ghostd".to_owned(),
            kind: ghost_audit::AuditKind::ApprovalSpent,
            detail: format!("tool=ghost_mail_queue_flush digest={}", artefact.digest),
            prev_hash: [0u8; 32],
            hash: [1u8; 32],
        }];
        let rebuilt = ApprovalStore::open(dir.clone(), &records);
        assert!(rebuilt.is_spent(&digest));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn denial_window_is_checked() {
        let dir = temp_dir("denial");
        let digest = [9u8; 32];
        let denial = DenialArtefact {
            digest: ghost_audit::to_hex(&digest),
            expires: 2_000,
            approver: "owner".to_owned(),
        };
        write_denial(&dir, &denial).unwrap();
        let store = ApprovalStore::open(dir.clone(), &[]);
        assert!(store.denied(&digest, 1_500));
        assert!(!store.denied(&digest, 2_500));
        assert!(!store.denied(&[1u8; 32], 1_500));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn over_ttl_approval_is_refused_at_write() {
        let dir = temp_dir("ttl");
        let artefact = ApprovalArtefact {
            digest: ghost_audit::to_hex(&[3u8; 32]),
            issued: 0,
            expires: APPROVAL_TTL_SECONDS_MAX + 1,
            approver: "owner".to_owned(),
        };
        assert!(write_approval(&dir, &artefact).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
