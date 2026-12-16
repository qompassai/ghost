//! ghostd — the Ghost control-plane daemon (SPEC.md §3).
//!
//! One daemon, two protocol faces (MCP via rmcp, modern era
//! only; A2A), one guard. The domain core is synchronous and
//! transport-free ([`dispatch::Daemon`]): the rmcp handler
//! and the A2A engine are thin shells over it, so every gate
//! can drive the real dispatch without a network.
//!
//! Transport posture: the daemon's production bind is the
//! estate PQ VPN, whose interface facts are open dependency
//! SPEC OD-1. Until they land, the faces serve over local
//! channels (stdio) and the network serve mode refuses with
//! a named OD-1 error — the seam is explicit, never silently
//! bound to a guessed interface.

#![forbid(unsafe_code)]

pub mod a2a;
pub mod config;
pub mod adapters;
pub mod approval;
pub mod dispatch;
pub mod handler;
pub mod jsonx;
pub mod switch;

use std::path::PathBuf;

use ghost_guard::{ActionClass, ServiceId};

/// Which adapter backend the daemon drives.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BackendKind {
    /// The host's real management interfaces (subprocesses,
    /// sockets, files). Never used by the test gates.
    System,
    /// Recorded fixtures under a fixture root; actions are
    /// journalled, never executed against a host.
    Fixture,
}

/// Daemon configuration. Every path is explicit: the daemon
/// reads credentials only from the host's own service
/// configuration at runtime (via the services themselves),
/// and never from this programme's repo (SPEC OD-5).
#[derive(Clone, Debug)]
pub struct DaemonConfig {
    /// Append-only audit log path (SPEC.md §8).
    pub audit_log: PathBuf,
    /// Autonomy switch file path (SPEC.md §7).
    pub switch_file: PathBuf,
    /// UID the switch file must be owned by (0 = root on a
    /// deployed host; the fixture harness names its own).
    pub switch_owner_uid: u32,
    /// Root-owned approval drop directory (SPEC.md §6).
    pub approval_dir: PathBuf,
    /// Adapter backend.
    pub backend: BackendKind,
    /// Fixture root (fixture backend only).
    pub fixture_root: PathBuf,
    /// Base directory for config read-back; generation D's
    /// layout mirrors `/etc`.
    pub config_root: PathBuf,
    /// Directory holding learnable message files, named by
    /// `message_ref`.
    pub learn_spool: PathBuf,
    /// Directory holding per-domain DKIM keys.
    pub dkim_key_dir: PathBuf,
    /// Certificate files the cert tools report on.
    pub cert_files: Vec<PathBuf>,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            audit_log: PathBuf::from("ghostd-audit.jsonl"),
            switch_file: PathBuf::from("/etc/ghostd/autonomy.json"),
            switch_owner_uid: 0,
            approval_dir: PathBuf::from("/etc/ghostd/approvals"),
            backend: BackendKind::System,
            fixture_root: PathBuf::from("fixtures"),
            config_root: PathBuf::from("/etc"),
            learn_spool: PathBuf::from("/var/lib/ghostd/learn-spool"),
            dkim_key_dir: PathBuf::from("/var/lib/rspamd/dkim"),
            cert_files: Vec::new(),
        }
    }
}

/// Wire name of a service.
#[must_use]
pub fn service_name(service: ServiceId) -> &'static str {
    match service {
        ServiceId::Host => "host",
        ServiceId::Dovecot => "dovecot",
        ServiceId::Postfix => "postfix",
        ServiceId::Rspamd => "rspamd",
        ServiceId::Clamav => "clamav",
        ServiceId::Prosody => "prosody",
        ServiceId::Nginx => "nginx",
        ServiceId::MariaDb => "mariadb",
        ServiceId::Redis => "redis",
        ServiceId::Kresd => "kresd",
    }
}

/// Parses a wire service name.
#[must_use]
pub fn service_from_name(name: &str) -> Option<ServiceId> {
    match name {
        "host" => Some(ServiceId::Host),
        "dovecot" => Some(ServiceId::Dovecot),
        "postfix" => Some(ServiceId::Postfix),
        "rspamd" => Some(ServiceId::Rspamd),
        "clamav" => Some(ServiceId::Clamav),
        "prosody" => Some(ServiceId::Prosody),
        "nginx" => Some(ServiceId::Nginx),
        "mariadb" => Some(ServiceId::MariaDb),
        "redis" => Some(ServiceId::Redis),
        "kresd" => Some(ServiceId::Kresd),
        _ => None,
    }
}

/// All services, in census order.
pub const SERVICES: [ServiceId; 10] = [
    ServiceId::Host,
    ServiceId::Dovecot,
    ServiceId::Postfix,
    ServiceId::Rspamd,
    ServiceId::Clamav,
    ServiceId::Prosody,
    ServiceId::Nginx,
    ServiceId::MariaDb,
    ServiceId::Redis,
    ServiceId::Kresd,
];

/// Wire name of an action class.
#[must_use]
pub fn action_class_name(class: ActionClass) -> &'static str {
    match class {
        ActionClass::ServiceLifecycle => "service_lifecycle",
        ActionClass::QueueAdmin => "queue_admin",
        ActionClass::ConfigChange => "config_change",
        ActionClass::LearningAdmin => "learning_admin",
        ActionClass::CertAdmin => "cert_admin",
        ActionClass::AccountAdmin => "account_admin",
    }
}

/// Parses a wire action-class name.
#[must_use]
pub fn action_class_from_name(name: &str) -> Option<ActionClass> {
    match name {
        "service_lifecycle" => Some(ActionClass::ServiceLifecycle),
        "queue_admin" => Some(ActionClass::QueueAdmin),
        "config_change" => Some(ActionClass::ConfigChange),
        "learning_admin" => Some(ActionClass::LearningAdmin),
        "cert_admin" => Some(ActionClass::CertAdmin),
        "account_admin" => Some(ActionClass::AccountAdmin),
        _ => None,
    }
}

/// Current time in unix seconds (the daemon's clock; the
/// guard itself never reads a clock).
#[must_use]
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
