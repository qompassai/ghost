//! Shared test scaffolding: temp state dirs, a counter-based reference
//! generator (mirroring the golden generator's `req-%08x` counter), an
//! offline registry fetcher serving the fixture CSV, and fake mail
//! transports that record everything and send nothing.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ghost_mcp::engine::Env;
use ghost_mcp::mail::{FetchedMessage, ImapTransport, Outgoing, SmtpFailure, SmtpTransport};
use ghost_mcp::registry::{FetchOutcome, Fetcher, SeedData, Validators};
use ghost_mcp::store::Store;
use serde_json::{Value, json};

/// The fixed scenario epoch: 2025-01-01T00:00:00Z (matches `gen_golden.py`).
pub const NOW: i64 = 1_735_689_600;

pub const REGISTRY: &str = include_str!("../fixtures/registry.csv");
pub const OREGON: &str = include_str!("../fixtures/oregon.csv");
pub const TEXAS: &str = include_str!("../fixtures/texas.csv");

/// A temp directory that removes itself on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "ghost-mcp-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&path).expect("tempdir created");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn store(&self) -> Store {
        Store::open(self.0.clone()).expect("store opens")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A reference counter: 1, 2, 3, … rendered `%08x`, resettable.
#[derive(Clone, Default)]
pub struct Counter(pub std::sync::Arc<std::sync::Mutex<u64>>);

impl Counter {
    pub fn hex8(&self) -> Box<dyn FnMut() -> String + Send> {
        let inner = self.0.clone();
        Box::new(move || {
            let mut next = inner.lock().expect("counter lock");
            *next += 1;
            format!("{:08x}", *next)
        })
    }

    pub fn reset(&self) {
        *self.0.lock().expect("counter lock") = 0;
    }
}

/// Seed data with the bundled lists emptied (the fixture scenario builds
/// its own list) but the real bundled classifier phrases kept.
pub fn fixture_seed() -> SeedData {
    let mut seed = ghost_mcp::registry::seed_data();
    seed.bundled = json!({});
    seed.more = json!({});
    seed.apps = json!({});
    seed
}

/// An environment for fixture work: fixed clock, counter references,
/// fixture seed, and every source's `least` lowered to 1 (upstream's
/// suite patches its SOURCES the same way).
pub fn fixture_env(counter: &Counter) -> Env {
    let mut env = Env::new(NOW, counter.hex8());
    env.seed = fixture_seed();
    for source in &mut env.sources {
        source.least = 1;
    }
    env
}

/// Serves the fixture California registry; records the validators it was
/// offered so tests can assert conditional-GET behaviour.
pub struct FixtureFetcher {
    pub offered: RefCell<Vec<Option<Validators>>>,
    pub fail: bool,
}

impl FixtureFetcher {
    pub fn new() -> Self {
        Self {
            offered: RefCell::new(Vec::new()),
            fail: false,
        }
    }
}

impl Fetcher for FixtureFetcher {
    fn fetch(
        &self,
        url: &str,
        known: Option<&Validators>,
    ) -> ghost_mcp::error::Result<FetchOutcome> {
        assert_eq!(
            url,
            ghost_mcp::registry::REGISTRY_URL,
            "only California is fetched"
        );
        self.offered.borrow_mut().push(known.cloned());
        if self.fail {
            return Err(ghost_mcp::error::Error::fault(
                "connection refused (fixture)",
            ));
        }
        Ok(FetchOutcome::Body(
            REGISTRY.to_string(),
            Validators {
                etag: "\"v-ca\"".to_string(),
                last_modified: String::new(),
            },
        ))
    }
}

/// An SMTP double: records accepted messages, optionally fails after a
/// number of acceptances. Sends nothing anywhere.
#[derive(Default)]
pub struct FakeSmtp {
    pub accepted: Vec<Outgoing>,
    pub logins: Vec<(String, String, String)>,
    pub fail_after: Option<usize>,
    pub fail_auth: bool,
}

impl SmtpTransport for FakeSmtp {
    #[allow(clippy::too_many_arguments)]
    fn send_batch(
        &mut self,
        host: &str,
        port: u16,
        user: &str,
        password: &str,
        items: &[Outgoing],
        pace: &mut dyn FnMut(),
        sent: &mut dyn FnMut(&Outgoing),
    ) -> Result<(), SmtpFailure> {
        self.logins
            .push((host.to_string(), user.to_string(), password.to_string()));
        let _ = port;
        if self.fail_auth {
            return Err(SmtpFailure::Auth("535 authentication failed".to_string()));
        }
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                pace();
            }
            if self
                .fail_after
                .is_some_and(|limit| self.accepted.len() >= limit)
            {
                return Err(SmtpFailure::Other("connection lost".to_string()));
            }
            self.accepted.push(item.clone());
            sent(item);
        }
        Ok(())
    }
}

/// An IMAP double: hands back canned raw messages per reference, and
/// records the references it was asked to search for.
#[derive(Default)]
pub struct FakeImap {
    pub messages: Vec<FetchedMessage>,
    pub searched: Vec<String>,
    pub refuse: bool,
}

impl ImapTransport for FakeImap {
    fn scan(
        &mut self,
        _host: &str,
        _user: &str,
        _password: &str,
        refs: &[String],
    ) -> ghost_mcp::error::Result<Vec<FetchedMessage>> {
        if self.refuse {
            return Err(ghost_mcp::error::Error::fault(
                "Your mailbox said no (AUTHENTICATIONFAILED). It wants an app password, and mail-app access (IMAP) switched on in your email settings.",
            ));
        }
        self.searched = refs.to_vec();
        Ok(self
            .messages
            .iter()
            .filter(|message| refs.contains(&message.ref_))
            .cloned()
            .collect())
    }
}

/// Build a minimal raw RFC 822 message.
pub fn raw_message(from: &str, subject: &str, message_id: &str, body: &str) -> Vec<u8> {
    format!("From: {from}\nSubject: {subject}\nMessage-ID: {message_id}\nContent-Type: text/plain; charset=utf-8\n\n{body}")
        .into_bytes()
}

/// Build a minimal raw HTML message.
pub fn raw_html_message(from: &str, subject: &str, message_id: &str, html: &str) -> Vec<u8> {
    format!("From: {from}\nSubject: {subject}\nMessage-ID: {message_id}\nContent-Type: text/html; charset=utf-8\n\n{html}")
        .into_bytes()
}

/// The fixture files map for `gather/write_list` (Oregon + Texas by hand).
pub fn fixture_files() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("or".to_string(), OREGON.to_string()),
        ("tx".to_string(), TEXAS.to_string()),
    ])
}

/// Replace a store's temp path in a value with `<HOME>`, mirroring the
/// golden generator's normalization.
pub fn normalize(value: &Value, home: &Path) -> Value {
    match value {
        Value::String(text) => Value::String(text.replace(&home.display().to_string(), "<HOME>")),
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| normalize(item, home)).collect())
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), normalize(item, home)))
                .collect(),
        ),
        other => other.clone(),
    }
}
