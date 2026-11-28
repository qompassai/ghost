//! The send gate: this server's own decide()-class gate for send-class
//! operations.
//!
//! Discipline, mirroring ache/flowguard:
//! - DEFAULT-DENY. `broker_send` (and any future send-class tool) sends
//!   nothing unless an operator approval covers the exact batch.
//! - Approvals are created OUT OF BAND by the operator, from the shell:
//!   `ghost-mcp approve --brokers <keys> --count <n> --mailbox <addr>`.
//!   There is deliberately no MCP tool that creates one: the agent driving
//!   the tools can never approve its own sends.
//! - An approval names the broker set it covers, the maximum message
//!   count, the mailbox (From identity) the batch must use, and an expiry.
//!   It is single-use: a successful check consumes it.
//! - Every gate decision — approval created, batch approved, batch
//!   refused — is appended to the campaign op log (`oplog.jsonl`), which
//!   is append-only by construction (see `store::Store::append_oplog`).
//! - Regulator filing is not a tool at all: it remains the Owner's act.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::error::{Error, Result};
use crate::store::Store;
use crate::text::day_str;

/// One operator approval for one batch of sends.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    /// Random approval id (16 hex characters).
    pub id: String,
    /// Broker keys the batch may write to.
    pub brokers: Vec<String>,
    /// Maximum number of messages in the batch.
    pub count: usize,
    /// The From identity the batch must send as.
    pub mailbox: String,
    /// Epoch seconds when the approval was created.
    pub created: i64,
    /// Epoch seconds after which the approval is void.
    pub expires: i64,
}

/// The batch a send-class tool wants the gate to judge.
#[derive(Debug, Clone)]
pub struct Batch {
    /// Broker keys the batch would write to (one per message's request).
    pub brokers: Vec<String>,
    /// Number of messages in the batch.
    pub count: usize,
    /// The From identity the batch would send as.
    pub mailbox: String,
}

fn approvals_dir(store: &Store) -> PathBuf {
    store.dir().join("approvals")
}

fn approval_path(store: &Store, id: &str) -> PathBuf {
    approvals_dir(store).join(format!("{id}.json"))
}

/// Create an approval and record it. Called only by the operator CLI,
/// never by a tool.
///
/// # Errors
/// I/O faults writing the approval record.
pub fn create_approval(
    store: &Store,
    now: i64,
    id: String,
    mut brokers: Vec<String>,
    count: usize,
    mailbox: String,
    ttl_seconds: i64,
) -> Result<Approval> {
    brokers.sort();
    brokers.dedup();
    let approval = Approval {
        id,
        brokers,
        count,
        mailbox,
        created: now,
        expires: now + ttl_seconds.max(60),
    };
    let dir = approvals_dir(store);
    std::fs::create_dir_all(&dir)?;
    crate::store::atomic_write(
        &approval_path(store, &approval.id),
        serde_json::to_string_pretty(&approval)?.as_bytes(),
    )?;
    log(
        store,
        now,
        json!({
            "event": "approval_created",
            "approval": approval.id,
            "brokers": approval.brokers,
            "count": approval.count,
            "mailbox": approval.mailbox,
            "expires": approval.expires,
        }),
    );
    Ok(approval)
}

/// List the approvals currently on file (expired ones included, marked).
///
/// # Errors
/// I/O faults reading the approvals directory.
pub fn list_approvals(store: &Store, now: i64) -> Result<Vec<(Approval, bool)>> {
    let dir = approvals_dir(store);
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        if let Ok(approval) = serde_json::from_str::<Approval>(&text) {
            let live = approval.expires > now;
            out.push((approval, live));
        }
    }
    out.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    Ok(out)
}

/// Judge a batch. On a covering live approval: consume it (single-use),
/// log the decision, and return it. On anything else: log the refusal and
/// return `GateRefused` — nothing is sent.
///
/// # Errors
/// `GateRefused` when no approval covers the batch; I/O faults otherwise.
pub fn check_and_consume(store: &Store, now: i64, batch: &Batch) -> Result<Approval> {
    let wanted: BTreeSet<&str> = batch.brokers.iter().map(String::as_str).collect();
    for (approval, live) in list_approvals(store, now)? {
        if !live {
            continue;
        }
        let covered: BTreeSet<&str> = approval.brokers.iter().map(String::as_str).collect();
        if approval.mailbox == batch.mailbox
            && batch.count <= approval.count
            && wanted.is_subset(&covered)
        {
            std::fs::remove_file(approval_path(store, &approval.id))?;
            log(
                store,
                now,
                json!({
                    "event": "send_approved",
                    "approval": approval.id,
                    "brokers": batch.brokers,
                    "count": batch.count,
                    "mailbox": batch.mailbox,
                }),
            );
            return Ok(approval);
        }
    }
    log(
        store,
        now,
        json!({
            "event": "send_refused",
            "reason": "no live approval covers this batch",
            "brokers": batch.brokers,
            "count": batch.count,
            "mailbox": batch.mailbox,
        }),
    );
    Err(Error::GateRefused(format!(
        "the send gate refused this batch: {} message(s) to {} broker(s) from {} on {}. \
         Sends need an operator approval naming the broker set, the count and the mailbox, \
         created out of band: ghost-mcp approve --brokers <keys> --count {} --mailbox {}. \
         The refusal is recorded in the campaign op log.",
        batch.count,
        wanted.len(),
        batch.mailbox,
        day_str(now),
        batch.count,
        batch.mailbox,
    )))
}

/// Record a completed send in the op log. Never fails the send it
/// records: the log write is best-effort evidence (see `log`).
pub fn log_sent(store: &Store, now: i64, approval: &Approval, sent: &[String]) {
    log(
        store,
        now,
        json!({
            "event": "send_completed",
            "approval": approval.id,
            "sent": sent,
            "count": sent.len(),
        }),
    );
}

fn log(store: &Store, now: i64, mut entry: Value) {
    if let Value::Object(map) = &mut entry {
        map.insert("ts".to_string(), json!(now));
    }
    // The op log is evidence; a failure to write it must not crash a tool,
    // but it is never silently dropped either: the refusal path returns an
    // error before any send, and sends only happen after an approval was
    // consumed and logged above.
    let _ = store.append_oplog(&entry);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile_dir::Dir, Store) {
        let dir = tempfile_dir::Dir::new();
        let store = Store::open(dir.path().to_path_buf()).expect("store opens");
        (dir, store)
    }

    fn batch(brokers: &[&str], count: usize) -> Batch {
        Batch {
            brokers: brokers.iter().map(|b| (*b).to_string()).collect(),
            count,
            mailbox: "me@example.com".to_string(),
        }
    }

    #[test]
    fn no_approval_means_refusal_and_a_log_line() {
        let (_dir, store) = store();
        let err = check_and_consume(&store, 1_000, &batch(&["ca-1"], 1)).expect_err("must refuse");
        assert!(matches!(err, Error::GateRefused(_)), "{err}");
        let log = store.read_oplog().expect("log reads");
        assert_eq!(log.len(), 1);
        assert_eq!(log[0]["event"], "send_refused");
    }

    #[test]
    fn a_covering_approval_is_consumed_exactly_once() {
        let (_dir, store) = store();
        create_approval(
            &store,
            1_000,
            "ap1".to_string(),
            vec!["ca-1".into(), "ca-2".into()],
            5,
            "me@example.com".into(),
            3600,
        )
        .expect("approval created");
        let got = check_and_consume(&store, 1_100, &batch(&["ca-1"], 2)).expect("approved");
        assert_eq!(got.id, "ap1");
        let err = check_and_consume(&store, 1_200, &batch(&["ca-1"], 1)).expect_err("single use");
        assert!(matches!(err, Error::GateRefused(_)));
    }

    #[test]
    fn wrong_mailbox_or_too_many_or_unlisted_broker_all_refuse() {
        let (_dir, store) = store();
        create_approval(
            &store,
            1_000,
            "ap1".to_string(),
            vec!["ca-1".into()],
            1,
            "me@example.com".into(),
            3600,
        )
        .expect("approval created");
        let mut other_mailbox = batch(&["ca-1"], 1);
        other_mailbox.mailbox = "other@example.com".to_string();
        assert!(check_and_consume(&store, 1_100, &other_mailbox).is_err());
        assert!(check_and_consume(&store, 1_100, &batch(&["ca-1"], 2)).is_err());
        assert!(check_and_consume(&store, 1_100, &batch(&["ca-9"], 1)).is_err());
        // The approval survived the refusals and still covers its own batch.
        assert!(check_and_consume(&store, 1_100, &batch(&["ca-1"], 1)).is_ok());
    }

    #[test]
    fn an_expired_approval_refuses() {
        let (_dir, store) = store();
        create_approval(
            &store,
            1_000,
            "ap1".to_string(),
            vec!["ca-1".into()],
            1,
            "me@example.com".into(),
            60,
        )
        .expect("approval created");
        assert!(check_and_consume(&store, 2_000, &batch(&["ca-1"], 1)).is_err());
    }
}

/// Minimal tempdir for tests (the crate carries no dev-dependencies).
#[cfg(test)]
pub(crate) mod tempfile_dir {
    use std::path::PathBuf;

    pub struct Dir(PathBuf);

    impl Dir {
        pub fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "ghost-mcp-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            ));
            std::fs::create_dir_all(&path).expect("tempdir created");
            Self(path)
        }

        pub fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
