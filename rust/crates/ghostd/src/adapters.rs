//! Per-service adapters (SPEC.md §11): one adapter per
//! managed service, all speaking the incumbents' documented
//! management interfaces — `systemctl`/`journalctl`,
//! `doveadm`, `postqueue`/`postsuper`, the rspamd controller
//! HTTP API, `rspamadm`, `openssl` — as argv arrays and
//! bounded socket calls, never a shell, never incumbent
//! source code (clean-room, SPEC.md §2).
//!
//! Two backends share the adapter logic:
//! - `SystemRunner` drives the real host interfaces.
//! - `FixtureRunner` answers from recorded fixtures and
//!   journals every would-be execution; the gate battery
//!   runs against it, never against a live host.
//!
//! Endpoint facts differ between the two configuration
//! generations (CENSUS §0, SPEC OD-4): unit names and the
//! rspamd controller endpoint are resolved from candidate
//! lists at call time, and an unresolvable endpoint is a
//! typed `Unavailable`, never a guess.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ghost_api::{Adapter, AdapterCaps, AdapterError, Params, bounded_message};
use ghost_guard::{ActionClass, ServiceId};
use serde_json::{Value, json};

use crate::{BackendKind, DaemonConfig, service_name};

/// Per-call deadline for any adapter operation (SPEC.md §3).
pub const ADAPTER_DEADLINE: Duration = Duration::from_secs(10);
/// Maximum bytes captured from one subprocess stream.
pub const CAPTURE_BYTES_MAX: usize = 256 * 1024;
/// Maximum bytes in one config read-back payload.
pub const CONFIG_BYTES_MAX: usize = 32 * 1024;
/// Maximum bytes in one learnable message.
pub const LEARN_MESSAGE_BYTES_MAX: usize = 1024 * 1024;
/// Journal lines in one service-status payload.
pub const JOURNAL_TAIL_LINES: u32 = 20;
/// Session lines in one dovecot-who payload.
pub const WHO_LINES_MAX: usize = 100;
/// Counter lines in one dovecot-stats payload.
pub const STATS_LINES_MAX: usize = 100;
/// Oldest expunge bound, in days (the taxonomy schema's
/// maximum, mirrored here for the adapter's own check).
pub const EXPUNGE_DAYS_MAX: u32 = 3650;
/// Default page size for the mail-queue listing.
pub const QUEUE_LIMIT_DEFAULT: usize = 50;

/// The outcome of one subprocess call.
#[derive(Clone, Debug)]
pub struct ProcOutput {
    /// Exit status code (-1 when killed by a signal).
    pub status: i32,
    /// Bounded stdout.
    pub stdout: String,
    /// Bounded stderr.
    pub stderr: String,
}

/// A network endpoint for the rspamd controller.
#[derive(Clone, Debug)]
pub enum Endpoint {
    /// Unix domain socket path.
    Unix(PathBuf),
    /// TCP address.
    Tcp(IpAddr, u16),
}

/// The I/O surface adapters run against. Implemented by
/// the system backend (real host) and the fixture backend
/// (recorded outputs + an execution journal).
pub trait Runner: Send + Sync {
    /// Runs one program with an argv array (never a shell),
    /// bounded capture, and the adapter deadline.
    ///
    /// # Errors
    /// Typed [`AdapterError`]: `Unavailable` when the
    /// program or fixture does not exist, `Timeout` past
    /// the deadline.
    fn run(
        &self,
        program: &str,
        args: &[String],
        stdin_data: Option<&[u8]>,
    ) -> Result<ProcOutput, AdapterError>;

    /// One HTTP request to a service's controller API.
    ///
    /// # Errors
    /// Typed [`AdapterError`]: `Unavailable` when no
    /// candidate endpoint answers, `Refused` on a non-2xx
    /// answer.
    fn http(
        &self,
        service: &str,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<String, AdapterError>;

    /// Reads one file (config read-back, learn spool).
    ///
    /// # Errors
    /// `Unavailable` when the file is absent.
    fn read_file(&self, path: &Path) -> Result<Vec<u8>, AdapterError>;

    /// Whether a file exists.
    fn file_exists(&self, path: &Path) -> bool;
}

// ------------------------------------------------------------
// System backend
// ------------------------------------------------------------

/// Drives the host's real management interfaces.
pub struct SystemRunner {
    rspamd_endpoints: Vec<Endpoint>,
}

impl Default for SystemRunner {
    fn default() -> Self {
        // Both generations' controller endpoints (CENSUS
        // §3): generation N's unix socket, then generation
        // D's TCP listener. First connectable wins.
        Self {
            rspamd_endpoints: vec![
                Endpoint::Unix(PathBuf::from("/run/rspamd/worker-controller.sock")),
                Endpoint::Tcp(IpAddr::V4(Ipv4Addr::LOCALHOST), 11334),
            ],
        }
    }
}

fn drain_bounded(mut reader: impl Read) -> String {
    let mut kept: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if kept.len() < CAPTURE_BYTES_MAX {
                    let room = CAPTURE_BYTES_MAX - kept.len();
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

impl Runner for SystemRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        stdin_data: Option<&[u8]>,
    ) -> Result<ProcOutput, AdapterError> {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if stdin_data.is_some() {
            command.stdin(Stdio::piped());
        } else {
            command.stdin(Stdio::null());
        }
        let mut child = command.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => AdapterError::Unavailable(bounded_message(&format!(
                "program {program} is not available on this host"
            ))),
            _ => AdapterError::Internal(bounded_message(&format!("spawn {program}: {e}"))),
        })?;
        if let (Some(data), Some(mut sink)) = (stdin_data, child.stdin.take()) {
            let owned = data.to_vec();
            std::thread::spawn(move || {
                let _ = sink.write_all(&owned);
            });
        }
        let out_handle = child
            .stdout
            .take()
            .map(|r| std::thread::spawn(move || drain_bounded(r)));
        let err_handle = child
            .stderr
            .take()
            .map(|r| std::thread::spawn(move || drain_bounded(r)));
        let deadline = Instant::now() + ADAPTER_DEADLINE;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(AdapterError::Timeout);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => {
                    return Err(AdapterError::Internal(bounded_message(&format!(
                        "wait {program}: {e}"
                    ))));
                }
            }
        };
        let stdout = out_handle.and_then(|h| h.join().ok()).unwrap_or_default();
        let stderr = err_handle.and_then(|h| h.join().ok()).unwrap_or_default();
        Ok(ProcOutput {
            status: status.code().unwrap_or(-1),
            stdout,
            stderr,
        })
    }

    fn http(
        &self,
        service: &str,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<String, AdapterError> {
        if service != "rspamd" {
            return Err(AdapterError::Internal(bounded_message(&format!(
                "no HTTP endpoint configured for {service}"
            ))));
        }
        let mut last_unavailable = String::from("no endpoint tried");
        for endpoint in &self.rspamd_endpoints {
            match http_once(endpoint, method, path, body) {
                Ok(text) => return Ok(text),
                Err(AdapterError::Unavailable(message)) => last_unavailable = message,
                Err(other) => return Err(other),
            }
        }
        Err(AdapterError::Unavailable(bounded_message(&format!(
            "rspamd controller unreachable: {last_unavailable}"
        ))))
    }

    fn read_file(&self, path: &Path) -> Result<Vec<u8>, AdapterError> {
        std::fs::read(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => AdapterError::Unavailable(bounded_message(&format!(
                "{} does not exist",
                path.display()
            ))),
            _ => AdapterError::Internal(bounded_message(&format!("read {}: {e}", path.display()))),
        })
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.is_file()
    }
}

fn http_once(
    endpoint: &Endpoint,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
) -> Result<String, AdapterError> {
    let (mut stream, host): (Box<dyn ReadWrite>, Vec<u8>) = match endpoint {
        Endpoint::Unix(socket_path) => {
            let stream = UnixStream::connect(socket_path).map_err(|e| {
                AdapterError::Unavailable(bounded_message(&format!(
                    "connect {}: {e}",
                    socket_path.display()
                )))
            })?;
            (Box::new(stream), b"rspamd".to_vec())
        }
        Endpoint::Tcp(ip, port) => {
            let addr = SocketAddr::new(*ip, *port);
            let stream =
                TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|e| {
                    AdapterError::Unavailable(bounded_message(&format!("connect {addr}: {e}")))
                })?;
            (Box::new(stream), b"127.0.0.1".to_vec())
        }
    };
    let _ = stream.set_timeouts();
    let mut request: Vec<u8> = Vec::with_capacity(256 + body.map_or(0, <[u8]>::len));
    request.extend_from_slice(method.as_bytes());
    request.push(b' ');
    request.extend_from_slice(path.as_bytes());
    request.extend_from_slice(b" HTTP/1.1\r\nHost: ");
    request.extend_from_slice(&host);
    request.extend_from_slice(b"\r\nConnection: close\r\n");
    if let Some(data) = body {
        request.extend_from_slice(format!("Content-Length: {}\r\n", data.len()).as_bytes());
    }
    request.extend_from_slice(b"\r\n");
    if let Some(data) = body {
        request.extend_from_slice(data);
    }
    stream
        .write_all(&request)
        .map_err(|e| AdapterError::Protocol(bounded_message(&format!("controller write: {e}"))))?;
    let mut raw: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() > CAPTURE_BYTES_MAX {
                    return Err(AdapterError::Protocol(
                        "controller response exceeds the capture bound".to_owned(),
                    ));
                }
            }
            Err(e) => {
                return Err(AdapterError::Protocol(bounded_message(&format!(
                    "controller read: {e}"
                ))));
            }
        }
    }
    let text = String::from_utf8_lossy(&raw).into_owned();
    let status: u32 = text
        .split_whitespace()
        .nth(1)
        .and_then(|token| token.parse().ok())
        .ok_or_else(|| {
            AdapterError::Protocol("controller response has no status line".to_owned())
        })?;
    let body_text = text
        .split_once("\r\n\r\n")
        .map(|(_, rest)| rest.to_owned())
        .unwrap_or_default();
    if (200..300).contains(&status) {
        Ok(body_text)
    } else {
        Err(AdapterError::Refused(bounded_message(&format!(
            "controller answered HTTP {status}: {}",
            excerpt(&body_text)
        ))))
    }
}

/// Read+write with timeouts, over either stream kind.
trait ReadWrite: Read + Write {
    /// Applies the adapter deadline as stream timeouts.
    fn set_timeouts(&mut self) -> std::io::Result<()>;
}

impl ReadWrite for UnixStream {
    fn set_timeouts(&mut self) -> std::io::Result<()> {
        self.set_read_timeout(Some(ADAPTER_DEADLINE))?;
        self.set_write_timeout(Some(ADAPTER_DEADLINE))
    }
}

impl ReadWrite for TcpStream {
    fn set_timeouts(&mut self) -> std::io::Result<()> {
        self.set_read_timeout(Some(ADAPTER_DEADLINE))?;
        self.set_write_timeout(Some(ADAPTER_DEADLINE))
    }
}

// ------------------------------------------------------------
// Fixture backend
// ------------------------------------------------------------

/// Answers from recorded fixtures under a root directory
/// and journals every subprocess/HTTP call it fields, so a
/// gate can prove an action executed (against the journal)
/// or did not (no journal line).
pub struct FixtureRunner {
    root: PathBuf,
}

fn sanitize(part: &str) -> String {
    part.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn fixture_key(program: &str, args: &[String]) -> String {
    let mut key = sanitize(program);
    for arg in args {
        key.push_str("__");
        // Path arguments key by basename, so the committed
        // fixture tree is identical in every checkout.
        let leaf = arg.rsplit('/').next().unwrap_or(arg);
        key.push_str(&sanitize(leaf));
    }
    key
}

impl FixtureRunner {
    fn journal(&self, line: &str) -> Result<(), AdapterError> {
        let path = self.root.join("journal.log");
        let mut handle = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|e| AdapterError::Internal(bounded_message(&format!("journal: {e}"))))?;
        writeln!(handle, "{line}")
            .map_err(|e| AdapterError::Internal(bounded_message(&format!("journal: {e}"))))
    }
}

impl Runner for FixtureRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        _stdin_data: Option<&[u8]>,
    ) -> Result<ProcOutput, AdapterError> {
        self.journal(&format!("run {program} {}", args.join(" ")))?;
        let key = fixture_key(program, args);
        let base = self.root.join("cmd").join(&key);
        let stdout = std::fs::read_to_string(base.with_extension("out")).map_err(|_| {
            AdapterError::Unavailable(bounded_message(&format!("no fixture recorded for {key}")))
        })?;
        let status = std::fs::read_to_string(base.with_extension("status"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or(0);
        let stderr = std::fs::read_to_string(base.with_extension("err")).unwrap_or_default();
        Ok(ProcOutput {
            status,
            stdout,
            stderr,
        })
    }

    fn http(
        &self,
        service: &str,
        method: &str,
        path: &str,
        _body: Option<&[u8]>,
    ) -> Result<String, AdapterError> {
        self.journal(&format!("http {method} {service} {path}"))?;
        let key = format!("{service}__{}", sanitize(path.trim_start_matches('/')));
        let file = self.root.join("http").join(format!("{key}.json"));
        std::fs::read_to_string(&file).map_err(|_| {
            AdapterError::Unavailable(bounded_message(&format!(
                "no fixture recorded for http {service} {path}"
            )))
        })
    }

    fn read_file(&self, path: &Path) -> Result<Vec<u8>, AdapterError> {
        std::fs::read(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => AdapterError::Unavailable(bounded_message(&format!(
                "{} does not exist",
                path.display()
            ))),
            _ => AdapterError::Internal(bounded_message(&format!("read {}: {e}", path.display()))),
        })
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.is_file()
    }
}

/// A short single-line excerpt of a text for error payloads.
#[must_use]
pub fn excerpt(text: &str) -> String {
    let first = text.lines().next().unwrap_or("").trim();
    bounded_message(first)
}

// ------------------------------------------------------------
// Capabilities and the shared adapter implementation
// ------------------------------------------------------------

/// The capabilities every adapter declares (SPEC.md §11).
/// The daemon's startup self-check compares this table
/// against the taxonomy routes; drift refuses startup.
#[must_use]
pub fn declared_caps(service: ServiceId) -> AdapterCaps {
    let config: &[&str] = &["config"];
    match service {
        ServiceId::Host => AdapterCaps {
            service,
            observe_ops: &["config", "status", "service_status", "cert_status"],
            action_ops: &[
                ("service_restart", ActionClass::ServiceLifecycle),
                ("service_reload", ActionClass::ConfigChange),
            ],
        },
        ServiceId::Dovecot => AdapterCaps {
            service,
            observe_ops: &["config", "dovecot_quota", "dovecot_stats", "dovecot_who"],
            action_ops: &[
                ("dovecot_expunge", ActionClass::AccountAdmin),
                ("dovecot_index", ActionClass::AccountAdmin),
                ("dovecot_kick", ActionClass::AccountAdmin),
                ("dovecot_quota_recalc", ActionClass::AccountAdmin),
            ],
        },
        ServiceId::Postfix => AdapterCaps {
            service,
            observe_ops: &["config", "mail_queue"],
            action_ops: &[
                ("mail_queue_flush", ActionClass::QueueAdmin),
                ("mail_queue_delete", ActionClass::QueueAdmin),
            ],
        },
        ServiceId::Rspamd => AdapterCaps {
            service,
            observe_ops: &["config", "rspamd_stat"],
            action_ops: &[
                ("rspamd_learn", ActionClass::LearningAdmin),
                ("dkim_keygen", ActionClass::ConfigChange),
            ],
        },
        _ => AdapterCaps {
            service,
            observe_ops: config,
            action_ops: &[],
        },
    }
}

/// Candidate systemd units per service, across both
/// configuration generations (CENSUS §0). Resolution picks
/// the first candidate that is not `not-found`.
fn unit_candidates(service: ServiceId) -> &'static [&'static str] {
    match service {
        ServiceId::Dovecot => &["dovecot2.service", "dovecot.service"],
        ServiceId::Postfix => &["postfix.service"],
        ServiceId::Rspamd => &["rspamd.service"],
        ServiceId::Clamav => &["clamav-daemon.service"],
        ServiceId::Prosody => &["prosody.service"],
        ServiceId::Nginx => &["nginx.service"],
        ServiceId::MariaDb => &["mariadb.service", "mysql.service"],
        ServiceId::Redis => &["redis-rspamd.service"],
        ServiceId::Kresd => &["kresd.service"],
        ServiceId::Host => &[],
    }
}

/// Candidate config files per service, relative to the
/// config root (generation D layout; generation N renders
/// config from the Nix store, which reads as `Unavailable`
/// with that named reason).
fn config_candidates(service: ServiceId) -> &'static [&'static str] {
    match service {
        ServiceId::Dovecot => &["dovecot/dovecot.conf"],
        ServiceId::Postfix => &["postfix/main.cf", "postfix/master.cf"],
        ServiceId::Rspamd => &["rspamd/local.d/actions.conf", "rspamd/rspamd.conf"],
        ServiceId::Clamav => &["clamav/clamd.conf"],
        ServiceId::Prosody => &["prosody/prosody.cfg.lua"],
        ServiceId::Nginx => &["nginx/nginx.conf"],
        ServiceId::MariaDb => &["mysql/mariadb.conf.d/manual_settings.cnf"],
        ServiceId::Redis => &["rspamd/local.d/redis.conf"],
        ServiceId::Kresd | ServiceId::Host => &[],
    }
}

/// Shared state behind every per-service adapter.
struct Shared {
    runner: Arc<dyn Runner>,
    config_root: PathBuf,
    learn_spool: PathBuf,
    dkim_key_dir: PathBuf,
    cert_files: Vec<PathBuf>,
}

/// The daemon's adapter set: one [`ServiceAdapter`] per
/// service over a shared backend.
pub struct Adapters {
    shared: Arc<Shared>,
}

impl Adapters {
    /// Builds the adapter set from the daemon configuration.
    #[must_use]
    pub fn build(config: &DaemonConfig) -> Self {
        let runner: Arc<dyn Runner> = match config.backend {
            BackendKind::System => Arc::new(SystemRunner::default()),
            BackendKind::Fixture => Arc::new(FixtureRunner {
                root: config.fixture_root.clone(),
            }),
        };
        Self {
            shared: Arc::new(Shared {
                runner,
                config_root: config.config_root.clone(),
                learn_spool: config.learn_spool.clone(),
                dkim_key_dir: config.dkim_key_dir.clone(),
                cert_files: config.cert_files.clone(),
            }),
        }
    }

    /// The adapter for one service.
    #[must_use]
    pub fn adapter(&self, service: ServiceId) -> ServiceAdapter {
        ServiceAdapter {
            shared: Arc::clone(&self.shared),
            service,
        }
    }
}

/// One service's adapter (SPEC.md §11).
pub struct ServiceAdapter {
    shared: Arc<Shared>,
    service: ServiceId,
}

impl Adapter for ServiceAdapter {
    fn caps(&self) -> AdapterCaps {
        declared_caps(self.service)
    }

    fn observe(&self, op: &str, params: &Params) -> Result<String, AdapterError> {
        self.shared.observe(self.service, op, params)
    }

    fn execute(&self, op: &str, params: &Params) -> Result<String, AdapterError> {
        self.shared.execute(self.service, op, params)
    }
}

/// The validated `user` parameter every per-account
/// dovecot operation takes.
fn param_user(params: &Params) -> Result<&str, AdapterError> {
    let user = params
        .get("user")
        .ok_or_else(|| AdapterError::Internal("missing user parameter".to_owned()))?;
    if !valid_account_name(user) {
        return Err(AdapterError::Refused(bounded_message(&format!(
            "'{user}' is not a valid account name"
        ))));
    }
    Ok(user)
}

/// The validated `mailbox` parameter.
fn param_mailbox(params: &Params) -> Result<&str, AdapterError> {
    let mailbox = params
        .get("mailbox")
        .ok_or_else(|| AdapterError::Internal("missing mailbox parameter".to_owned()))?;
    if !valid_mailbox_name(mailbox) {
        return Err(AdapterError::Refused(bounded_message(&format!(
            "'{mailbox}' is not a valid mailbox name"
        ))));
    }
    Ok(mailbox)
}

fn param_service(params: &Params) -> Result<ServiceId, AdapterError> {
    let name = params
        .get("service")
        .ok_or_else(|| AdapterError::Internal("missing service parameter".to_owned()))?;
    crate::service_from_name(name)
        .ok_or_else(|| AdapterError::Internal(format!("unknown service parameter '{name}'")))
}

impl Shared {
    fn observe(
        &self,
        service: ServiceId,
        op: &str,
        params: &Params,
    ) -> Result<String, AdapterError> {
        match (service, op) {
            (_, "config") => self.config_observe(service),
            (ServiceId::Host, "status") => self.host_status(),
            (ServiceId::Host, "service_status") => self.service_status(params),
            (ServiceId::Host, "cert_status") => self.cert_status(),
            (ServiceId::Postfix, "mail_queue") => self.mail_queue(params),
            (ServiceId::Dovecot, "dovecot_who") => self.dovecot_who(),
            (ServiceId::Dovecot, "dovecot_quota") => self.dovecot_quota(params),
            (ServiceId::Dovecot, "dovecot_stats") => self.dovecot_stats(),
            (ServiceId::Rspamd, "rspamd_stat") => self.rspamd_stat(),
            _ => Err(AdapterError::Internal(bounded_message(&format!(
                "adapter for {} has no observe op {op}",
                service_name(service)
            )))),
        }
    }

    fn execute(
        &self,
        service: ServiceId,
        op: &str,
        params: &Params,
    ) -> Result<String, AdapterError> {
        match (service, op) {
            (ServiceId::Host, "service_restart") => self.service_restart(params),
            (ServiceId::Host, "service_reload") => self.service_reload(params),
            (ServiceId::Postfix, "mail_queue_flush") => self.mail_queue_flush(params),
            (ServiceId::Postfix, "mail_queue_delete") => self.mail_queue_delete(params),
            (ServiceId::Rspamd, "rspamd_learn") => self.rspamd_learn(params),
            (ServiceId::Rspamd, "dkim_keygen") => self.dkim_keygen(params),
            (ServiceId::Dovecot, "dovecot_kick") => self.dovecot_kick(params),
            (ServiceId::Dovecot, "dovecot_expunge") => self.dovecot_expunge(params),
            (ServiceId::Dovecot, "dovecot_index") => self.dovecot_index(params),
            (ServiceId::Dovecot, "dovecot_quota_recalc") => self.dovecot_quota_recalc(params),
            _ => Err(AdapterError::Internal(bounded_message(&format!(
                "adapter for {} has no action op {op}",
                service_name(service)
            )))),
        }
    }

    // -- systemd helpers ------------------------------------

    fn systemctl_show(
        &self,
        unit: &str,
        props: &[&str],
    ) -> Result<Vec<(String, String)>, AdapterError> {
        let args = vec![
            "show".to_owned(),
            "-p".to_owned(),
            props.join(","),
            unit.to_owned(),
        ];
        let out = self.runner.run("systemctl", &args, None)?;
        let mut parsed = Vec::new();
        for line in out.stdout.lines() {
            if let Some((key, value)) = line.split_once('=') {
                parsed.push((key.to_owned(), value.to_owned()));
            }
        }
        if parsed.is_empty() {
            return Err(AdapterError::Unavailable(bounded_message(&format!(
                "systemctl show {unit}: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(parsed)
    }

    fn resolve_unit(&self, service: ServiceId) -> Result<String, AdapterError> {
        let candidates = unit_candidates(service);
        for unit in candidates {
            if let Ok(props) = self.systemctl_show(unit, &["LoadState"]) {
                let load = props
                    .iter()
                    .find(|(k, _)| k == "LoadState")
                    .map(|(_, v)| v.as_str());
                if load != Some("not-found") {
                    return Ok((*unit).to_owned());
                }
            }
        }
        Err(AdapterError::Unavailable(bounded_message(&format!(
            "no loaded systemd unit for {} (tried {})",
            service_name(service),
            candidates.join(", ")
        ))))
    }

    fn unit_state(&self, unit: &str) -> Option<String> {
        let props = self.systemctl_show(unit, &["ActiveState"]).ok()?;
        props
            .iter()
            .find(|(k, _)| k == "ActiveState")
            .map(|(_, v)| v.clone())
    }

    // -- observe operations ---------------------------------

    fn host_status(&self) -> Result<String, AdapterError> {
        let mut units = Vec::new();
        for service in crate::SERVICES {
            if service == ServiceId::Host {
                continue;
            }
            let (unit, state) = match self.resolve_unit(service) {
                Ok(unit) => {
                    let state = self
                        .unit_state(&unit)
                        .unwrap_or_else(|| "unknown".to_owned());
                    (Value::String(unit), state)
                }
                Err(_) => (Value::Null, "not-found".to_owned()),
            };
            units.push(json!({
                "service": service_name(service),
                "unit": unit,
                "active_state": state,
            }));
        }
        let queue_depth = self
            .runner
            .run("postqueue", &["-j".to_owned()], None)
            .ok()
            .filter(|out| out.status == 0)
            .map(|out| out.stdout.lines().filter(|l| !l.trim().is_empty()).count());
        let certs = self.cert_summary();
        Ok(json!({
            "units": units,
            "mail_queue_depth": queue_depth,
            "certificates": certs,
        })
        .to_string())
    }

    fn service_status(&self, params: &Params) -> Result<String, AdapterError> {
        let service = param_service(params)?;
        if service == ServiceId::Host {
            return self.host_status();
        }
        let unit = match self.resolve_unit(service) {
            Ok(unit) => unit,
            Err(AdapterError::Unavailable(message)) => {
                return Ok(json!({
                    "service": service_name(service),
                    "state": "not-found",
                    "detail": message,
                })
                .to_string());
            }
            Err(other) => return Err(other),
        };
        let props = self.systemctl_show(&unit, &["ActiveState", "SubState", "LoadState"])?;
        let get = |key: &str| {
            props
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| "unknown".to_owned())
        };
        let journal = self
            .runner
            .run(
                "journalctl",
                &[
                    "-u".to_owned(),
                    unit.clone(),
                    "-n".to_owned(),
                    JOURNAL_TAIL_LINES.to_string(),
                    "--no-pager".to_owned(),
                    "-o".to_owned(),
                    "short".to_owned(),
                ],
                None,
            )
            .map(|out| out.stdout)
            .unwrap_or_default();
        Ok(json!({
            "service": service_name(service),
            "unit": unit,
            "active_state": get("ActiveState"),
            "sub_state": get("SubState"),
            "load_state": get("LoadState"),
            "journal_tail": journal,
        })
        .to_string())
    }

    fn cert_summary(&self) -> Value {
        let mut earliest: Option<String> = None;
        for entry in self.cert_entries() {
            if let Some(not_after) = entry.get("not_after").and_then(Value::as_str) {
                if earliest.as_deref().is_none_or(|e| not_after < e) {
                    earliest = Some(not_after.to_owned());
                }
            }
        }
        json!({"count": self.cert_files.len(), "earliest_not_after": earliest})
    }

    fn cert_entries(&self) -> Vec<Value> {
        let now = crate::now_unix() as i64;
        let mut entries = Vec::new();
        for file in &self.cert_files {
            let path_text = file.display().to_string();
            if !self.runner.file_exists(file) {
                entries.push(json!({"file": path_text, "exists": false}));
                continue;
            }
            let out = self.runner.run(
                "openssl",
                &[
                    "x509".to_owned(),
                    "-enddate".to_owned(),
                    "-noout".to_owned(),
                    "-in".to_owned(),
                    path_text.clone(),
                ],
                None,
            );
            match out {
                Ok(out) if out.status == 0 => {
                    let not_after = out
                        .stdout
                        .lines()
                        .find_map(|line| line.strip_prefix("notAfter="))
                        .map(str::to_owned);
                    let (days, expired) = match not_after.as_deref().and_then(parse_openssl_date) {
                        Some(ts) => (Value::from((ts - now) / 86_400), Value::from(ts <= now)),
                        None => (Value::Null, Value::Null),
                    };
                    entries.push(json!({
                        "file": path_text,
                        "exists": true,
                        "not_after": not_after,
                        "days_remaining": days,
                        "expired": expired,
                    }));
                }
                Ok(out) => entries.push(json!({
                    "file": path_text,
                    "exists": true,
                    "error": excerpt(&out.stderr),
                })),
                Err(e) => entries.push(json!({
                    "file": path_text,
                    "exists": true,
                    "error": e.message(),
                })),
            }
        }
        entries
    }

    fn cert_status(&self) -> Result<String, AdapterError> {
        if self.cert_files.is_empty() {
            return Ok(json!({
                "certificates": [],
                "note": "no certificate files are configured for this daemon",
            })
            .to_string());
        }
        Ok(json!({"certificates": self.cert_entries()}).to_string())
    }

    fn config_observe(&self, service: ServiceId) -> Result<String, AdapterError> {
        let candidates = config_candidates(service);
        let mut files = Vec::new();
        let mut total = 0usize;
        for relative in candidates {
            let path = self.config_root.join(relative);
            if !self.runner.file_exists(&path) {
                continue;
            }
            let bytes = self.runner.read_file(&path)?;
            let text = String::from_utf8_lossy(&bytes);
            let mut masked = String::with_capacity(text.len());
            for line in text.lines() {
                masked.push_str(&mask_config_line(line));
                masked.push('\n');
                if masked.len() > CONFIG_BYTES_MAX {
                    masked.truncate(CONFIG_BYTES_MAX);
                    masked.push_str("\n… (truncated at the config read bound)\n");
                    break;
                }
            }
            total += masked.len();
            files.push(json!({"path": relative, "content": masked}));
            if total > CONFIG_BYTES_MAX {
                break;
            }
        }
        if files.is_empty() {
            return Err(AdapterError::Unavailable(bounded_message(&format!(
                "no config files for {} under {} — if this host runs generation N, \
                 its config is rendered from the Nix store, not read from files",
                service_name(service),
                self.config_root.display()
            ))));
        }
        Ok(json!({"service": service_name(service), "files": files}).to_string())
    }

    fn mail_queue(&self, params: &Params) -> Result<String, AdapterError> {
        let out = self.runner.run("postqueue", &["-j".to_owned()], None)?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "postqueue -j failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        let queue_filter = params.get("queue").unwrap_or("all");
        let limit: usize = params
            .get("limit")
            .and_then(|text| text.parse().ok())
            .unwrap_or(QUEUE_LIMIT_DEFAULT);
        let mut entries: Vec<Value> = Vec::new();
        for line in out.stdout.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let entry: Value = serde_json::from_str(line).map_err(|e| {
                AdapterError::Protocol(bounded_message(&format!(
                    "postqueue -j line is not JSON: {e}"
                )))
            })?;
            if queue_filter != "all"
                && entry.get("queue_name").and_then(Value::as_str) != Some(queue_filter)
            {
                continue;
            }
            entries.push(entry);
        }
        let total = entries.len();
        entries.truncate(limit);
        Ok(json!({
            "total": total,
            "returned": entries.len(),
            "entries": entries,
        })
        .to_string())
    }

    fn dovecot_who(&self) -> Result<String, AdapterError> {
        let out = self.runner.run("doveadm", &["who".to_owned()], None)?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "doveadm who failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        let lines: Vec<&str> = out
            .stdout
            .lines()
            .filter(|line| !line.trim().is_empty() && !line.starts_with("username"))
            .collect();
        let sessions = lines.len();
        let shown: Vec<&str> = lines.into_iter().take(WHO_LINES_MAX).collect();
        Ok(json!({"sessions": sessions, "lines": shown}).to_string())
    }

    fn dovecot_quota(&self, params: &Params) -> Result<String, AdapterError> {
        let user = param_user(params)?;
        let out = self.runner.run(
            "doveadm",
            &[
                "quota".to_owned(),
                "get".to_owned(),
                "-u".to_owned(),
                user.to_owned(),
            ],
            None,
        )?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "doveadm quota get failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        // doveadm quota get prints a header row, then one
        // row per quota: name (may contain spaces), type,
        // value, limit, percent. Fields are read from the
        // right so a spaced name survives.
        let mut quotas: Vec<Value> = Vec::new();
        for line in out.stdout.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 5 || fields[0] == "Quota" {
                continue;
            }
            let n = fields.len();
            quotas.push(json!({
                "name": fields[..n - 4].join(" "),
                "type": fields[n - 4],
                "value": fields[n - 3],
                "limit": fields[n - 2],
                "percent": fields[n - 1],
            }));
        }
        Ok(json!({
            "user": user,
            "quotas": quotas,
            "count": quotas.len(),
        })
        .to_string())
    }

    fn dovecot_stats(&self) -> Result<String, AdapterError> {
        let out = self
            .runner
            .run("doveadm", &["stats".to_owned(), "dump".to_owned()], None)?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "doveadm stats dump failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        let lines: Vec<&str> = out
            .stdout
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let counters = lines.len();
        let shown: Vec<&str> = lines.into_iter().take(STATS_LINES_MAX).collect();
        Ok(json!({"counters": counters, "lines": shown}).to_string())
    }

    fn rspamd_stat(&self) -> Result<String, AdapterError> {
        let body = self.runner.http("rspamd", "GET", "/stat", None)?;
        let parsed: Value = serde_json::from_str(&body).map_err(|e| {
            AdapterError::Protocol(bounded_message(&format!(
                "controller /stat is not JSON: {e}"
            )))
        })?;
        Ok(json!({"stat": parsed}).to_string())
    }

    // -- action operations ----------------------------------

    fn service_restart(&self, params: &Params) -> Result<String, AdapterError> {
        let service = param_service(params)?;
        if service == ServiceId::Host {
            return Err(AdapterError::Refused(
                "the host itself is not a restartable unit".to_owned(),
            ));
        }
        let unit = self.resolve_unit(service)?;
        let out = self
            .runner
            .run("systemctl", &["restart".to_owned(), unit.clone()], None)?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "systemctl restart {unit} failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(json!({"service": service_name(service), "unit": unit, "restarted": true}).to_string())
    }

    fn service_reload(&self, params: &Params) -> Result<String, AdapterError> {
        let service = param_service(params)?;
        if service == ServiceId::Host {
            return Err(AdapterError::Refused(
                "the host itself is not a reloadable unit".to_owned(),
            ));
        }
        // Config test first, where the service supports one
        // (SPEC.md §4.2): a failing test refuses the reload
        // before systemd is touched.
        let config_test = match service {
            ServiceId::Postfix => Some(("postfix", vec!["check".to_owned()])),
            ServiceId::Nginx => Some(("nginx", vec!["-t".to_owned()])),
            ServiceId::Rspamd => Some(("rspamadm", vec!["configtest".to_owned()])),
            _ => None,
        };
        let mut test_outcome = "not_supported";
        if let Some((program, args)) = config_test {
            let out = self.runner.run(program, &args, None)?;
            if out.status != 0 {
                return Err(AdapterError::Refused(bounded_message(&format!(
                    "config test for {} failed; reload not attempted: {}",
                    service_name(service),
                    excerpt(&out.stderr)
                ))));
            }
            test_outcome = "passed";
        }
        let unit = self.resolve_unit(service)?;
        let out = self
            .runner
            .run("systemctl", &["reload".to_owned(), unit.clone()], None)?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "systemctl reload {unit} failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(json!({
            "service": service_name(service),
            "unit": unit,
            "config_test": test_outcome,
            "reloaded": true,
        })
        .to_string())
    }

    fn dovecot_kick(&self, params: &Params) -> Result<String, AdapterError> {
        let user = param_user(params)?;
        let out = self
            .runner
            .run("doveadm", &["kick".to_owned(), user.to_owned()], None)?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "doveadm kick failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(json!({"user": user, "kicked": true}).to_string())
    }

    fn dovecot_expunge(&self, params: &Params) -> Result<String, AdapterError> {
        let user = param_user(params)?;
        let mailbox = param_mailbox(params)?;
        let days: u32 = params
            .get("older_than_days")
            .and_then(|text| text.parse().ok())
            .filter(|days| (1..=EXPUNGE_DAYS_MAX).contains(days))
            .ok_or_else(|| {
                AdapterError::Internal(format!(
                    "older_than_days must be within 1..={EXPUNGE_DAYS_MAX}"
                ))
            })?;
        // The search query is built by the adapter from the
        // bounded integer — never from caller text — so the
        // expunge horizon is exactly what the approval
        // digest bound.
        let out = self.runner.run(
            "doveadm",
            &[
                "expunge".to_owned(),
                "-u".to_owned(),
                user.to_owned(),
                "mailbox".to_owned(),
                mailbox.to_owned(),
                "savedbefore".to_owned(),
                format!("{days}d"),
            ],
            None,
        )?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "doveadm expunge failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(json!({
            "user": user,
            "mailbox": mailbox,
            "older_than_days": days,
            "expunged": true,
        })
        .to_string())
    }

    fn dovecot_index(&self, params: &Params) -> Result<String, AdapterError> {
        let user = param_user(params)?;
        let mailbox = param_mailbox(params)?;
        let out = self.runner.run(
            "doveadm",
            &[
                "index".to_owned(),
                "-u".to_owned(),
                user.to_owned(),
                mailbox.to_owned(),
            ],
            None,
        )?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "doveadm index failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(json!({"user": user, "mailbox": mailbox, "indexed": true}).to_string())
    }

    fn dovecot_quota_recalc(&self, params: &Params) -> Result<String, AdapterError> {
        let user = param_user(params)?;
        let out = self.runner.run(
            "doveadm",
            &[
                "quota".to_owned(),
                "recalc".to_owned(),
                "-u".to_owned(),
                user.to_owned(),
            ],
            None,
        )?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "doveadm quota recalc failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(json!({"user": user, "recalculated": true}).to_string())
    }

    fn mail_queue_flush(&self, params: &Params) -> Result<String, AdapterError> {
        let args = match params.get("queue_id") {
            Some(id) => vec!["-i".to_owned(), id.to_owned()],
            None => vec!["-f".to_owned()],
        };
        let out = self.runner.run("postqueue", &args, None)?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "postqueue flush failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(json!({"flushed": true, "queue_id": params.get("queue_id")}).to_string())
    }

    fn mail_queue_delete(&self, params: &Params) -> Result<String, AdapterError> {
        let queue_id = params
            .get("queue_id")
            .ok_or_else(|| AdapterError::Internal("missing queue_id parameter".to_owned()))?;
        let out = self
            .runner
            .run("postsuper", &["-d".to_owned(), queue_id.to_owned()], None)?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "postsuper -d {queue_id} failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(json!({"deleted": queue_id}).to_string())
    }

    fn rspamd_learn(&self, params: &Params) -> Result<String, AdapterError> {
        let verdict = params
            .get("verdict")
            .ok_or_else(|| AdapterError::Internal("missing verdict parameter".to_owned()))?;
        let message_ref = params
            .get("message_ref")
            .ok_or_else(|| AdapterError::Internal("missing message_ref parameter".to_owned()))?;
        if !valid_message_ref(message_ref) {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "message_ref '{message_ref}' is not a plain spool file name"
            ))));
        }
        let path = self.learn_spool.join(message_ref);
        let bytes = self.runner.read_file(&path)?;
        if bytes.len() > LEARN_MESSAGE_BYTES_MAX {
            return Err(AdapterError::Refused(
                "message exceeds the 1 MiB learn bound".to_owned(),
            ));
        }
        let endpoint = match verdict {
            "spam" => "/learnspam",
            "ham" => "/learnham",
            other => {
                return Err(AdapterError::Internal(format!(
                    "unknown learn verdict '{other}'"
                )));
            }
        };
        let body = self.runner.http("rspamd", "POST", endpoint, Some(&bytes))?;
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
        Ok(json!({"verdict": verdict, "controller_response": parsed}).to_string())
    }

    fn dkim_keygen(&self, params: &Params) -> Result<String, AdapterError> {
        let domain = params
            .get("domain")
            .ok_or_else(|| AdapterError::Internal("missing domain parameter".to_owned()))?;
        let selector = params.get("selector").unwrap_or("ghost");
        if !valid_domain(domain) {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "'{domain}' is not a valid domain name"
            ))));
        }
        if selector.is_empty()
            || selector.len() > 32
            || !selector
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "'{selector}' is not a valid DKIM selector"
            ))));
        }
        let key_path = self.dkim_key_dir.join(format!("{domain}.{selector}.key"));
        if self.runner.file_exists(&key_path) {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "a DKIM key for {domain} (selector {selector}) already exists; \
                 refusing to overwrite"
            ))));
        }
        let out = self.runner.run(
            "rspamadm",
            &[
                "dkim_keygen".to_owned(),
                "-d".to_owned(),
                domain.to_owned(),
                "-s".to_owned(),
                selector.to_owned(),
                "-k".to_owned(),
                key_path.display().to_string(),
            ],
            None,
        )?;
        if out.status != 0 {
            return Err(AdapterError::Refused(bounded_message(&format!(
                "rspamadm dkim_keygen failed: {}",
                excerpt(&out.stderr)
            ))));
        }
        Ok(json!({
            "domain": domain,
            "selector": selector,
            "key_file": key_path.display().to_string(),
        })
        .to_string())
    }
}

/// A dovecot account name: bounded, no whitespace or
/// control characters, and never leading with `-` — the
/// value rides as an argv element after `-u`, and a
/// leading dash would be read by doveadm as an option
/// (option smuggling is the one injection argv arrays do
/// not prevent by themselves).
fn valid_account_name(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 128
        && !user.starts_with('-')
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '-' | '_' | '%' | '+'))
}

/// A mailbox name: bounded, no control characters, never
/// leading with `-` (same option-smuggling reasoning).
/// Spaces are legitimate (`Sent Items`).
fn valid_mailbox_name(mailbox: &str) -> bool {
    !mailbox.is_empty()
        && mailbox.len() <= 255
        && !mailbox.starts_with('-')
        && mailbox.chars().all(|c| !c.is_control())
}

/// A learn `message_ref` is a plain file name in the spool
/// directory: no separators, no traversal, bounded length.
fn valid_message_ref(message_ref: &str) -> bool {
    !message_ref.is_empty()
        && message_ref.len() <= 128
        && message_ref != ".."
        && message_ref
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// A conservative domain-name check for DKIM keygen.
fn valid_domain(domain: &str) -> bool {
    domain.len() >= 3
        && domain.len() <= 253
        && domain.contains('.')
        && !domain.starts_with(['.', '-'])
        && !domain.ends_with(['.', '-'])
        && domain
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
}

/// Key names whose values are masked in config read-back
/// (CENSUS §12): the read path never returns a secret
/// value, by construction.
const SECRET_KEY_MARKERS: [&str; 7] = [
    "password",
    "secret",
    "privkey",
    "private_key",
    "encryption_key",
    "api_key",
    "auth_token",
];

/// Masks one config line if its key is secret-bearing: the
/// key side is kept, the value side is replaced.
#[must_use]
pub fn mask_config_line(line: &str) -> String {
    let lower = line.to_lowercase();
    if !SECRET_KEY_MARKERS.iter().any(|m| lower.contains(m)) {
        return line.to_owned();
    }
    if let Some(eq) = line.find('=') {
        format!("{}= «redacted»", line[..eq].trim_end())
    } else if let Some(colon) = line.find(':') {
        format!("{}: «redacted»", line[..colon].trim_end())
    } else {
        "«redacted»".to_owned()
    }
}

/// Parses openssl's `notAfter=Dec  3 12:00:00 2027 GMT`
/// date into unix seconds.
#[must_use]
pub fn parse_openssl_date(text: &str) -> Option<i64> {
    let mut parts = text.split_whitespace();
    let month = match parts.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let day: i64 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    let mut hms = time.split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;
    let year: i64 = parts.next()?.parse().ok()?;
    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openssl_dates_parse() {
        // 2027-01-01 00:00:00 UTC.
        assert_eq!(
            parse_openssl_date("Jan  1 00:00:00 2027 GMT"),
            Some(1_798_761_600)
        );
        // 1970-01-01 00:00:00 UTC.
        assert_eq!(parse_openssl_date("Jan  1 00:00:00 1970 GMT"), Some(0));
        assert_eq!(parse_openssl_date("not a date"), None);
    }

    #[test]
    fn config_masking_never_passes_a_secret_value() {
        // Planted control shapes from the census: an SQL
        // connect string and a plain password key.
        let connect = "connect = host=db dbname=postfix password=hunter2 user=postfix";
        let masked = mask_config_line(connect);
        assert!(!masked.contains("hunter2"), "{masked}");
        assert!(masked.contains("«redacted»"), "{masked}");
        let plain = mask_config_line("password = hunter2");
        assert!(!plain.contains("hunter2"), "{plain}");
        assert_eq!(
            mask_config_line("mail_location = maildir:/var/mail"),
            "mail_location = maildir:/var/mail"
        );
    }

    #[test]
    fn message_ref_and_domain_validation() {
        assert!(valid_message_ref("12345.eml"));
        assert!(!valid_message_ref("../etc/passwd"));
        assert!(!valid_message_ref("a/b"));
        assert!(!valid_message_ref(".."));
        assert!(!valid_message_ref(""));
        assert!(valid_domain("qompass.ai"));
        assert!(!valid_domain("nodot"));
        assert!(!valid_domain("bad_domain!.ai"));
        assert!(!valid_domain("-bad.ai"));
    }

    #[test]
    fn caps_cover_every_routed_op() {
        // The caps table the startup self-check consumes.
        assert!(declared_caps(ServiceId::Postfix).has_observe("mail_queue"));
        assert_eq!(
            declared_caps(ServiceId::Postfix).action_class("mail_queue_delete"),
            Some(ActionClass::QueueAdmin)
        );
        assert_eq!(
            declared_caps(ServiceId::Rspamd).action_class("dkim_keygen"),
            Some(ActionClass::ConfigChange)
        );
        assert_eq!(
            declared_caps(ServiceId::Dovecot).action_class("dovecot_expunge"),
            Some(ActionClass::AccountAdmin)
        );
        assert_eq!(
            declared_caps(ServiceId::Dovecot).action_class("dovecot_kick"),
            Some(ActionClass::AccountAdmin)
        );
        assert!(declared_caps(ServiceId::Dovecot).has_observe("dovecot_quota"));
        assert!(declared_caps(ServiceId::Dovecot).has_observe("dovecot_stats"));
    }

    #[test]
    fn dovecot_name_validation() {
        assert!(valid_account_name("matt@example.org"));
        assert!(valid_account_name("user1"));
        assert!(!valid_account_name("-u"));
        assert!(!valid_account_name("a b"));
        assert!(!valid_account_name("a;rm"));
        assert!(!valid_account_name(""));
        assert!(valid_mailbox_name("INBOX"));
        assert!(valid_mailbox_name("Sent Items"));
        assert!(!valid_mailbox_name("-INBOX"));
        assert!(!valid_mailbox_name(""));
    }
}
