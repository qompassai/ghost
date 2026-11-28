//! The mail layer: sending through the campaign mailbox and reading broker
//! replies from it, behind traits so the engine's tests run on doubles and
//! no test ever touches a network.
//!
//! Properties carried over from upstream, all load-bearing:
//! - The credential comes from the environment only and is never persisted.
//! - Sending is STARTTLS with certificate verification, 2-second pacing,
//!   and the engine records each letter the moment the server accepts it,
//!   so a failure half way never causes a second copy.
//! - Reading is read-only: the folder is examined, messages are fetched
//!   with `BODY.PEEK`, and only subjects carrying the campaign's own
//!   request references are searched for.

use std::time::Duration;

use crate::error::{Error, Result};
use crate::model::Profile;

/// The credential's environment variable. It is injected per run (on the
/// deployed host: from `pass`, via the NixOS module's environment file) and
/// read at send/read time only.
pub const SMTP_PASS_ENV: &str = "GHOST_MCP_SMTP_PASS";

/// Optional overrides for the mail servers, when the provider is not one of
/// the known free ones.
pub const SMTP_HOST_ENV: &str = "GHOST_MCP_SMTP_HOST";
/// Optional SMTP port override (default 587).
pub const SMTP_PORT_ENV: &str = "GHOST_MCP_SMTP_PORT";
/// Optional SMTP/IMAP username override (default: the profile email).
pub const SMTP_USER_ENV: &str = "GHOST_MCP_SMTP_USER";
/// Optional IMAP host override.
pub const IMAP_HOST_ENV: &str = "GHOST_MCP_IMAP_HOST";

/// How long to wait between sent letters, so a campaign does not look like
/// the spammers it writes to.
pub const PACE: Duration = Duration::from_secs(2);

/// One email to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// Sender (the campaign mailbox identity).
    pub from: String,
    /// Recipient.
    pub to: String,
    /// Subject line.
    pub subject: String,
    /// Plain-text body.
    pub body: String,
}

/// Why an SMTP batch stopped.
#[derive(Debug)]
pub enum SmtpFailure {
    /// The server refused the credential.
    Auth(String),
    /// Anything else: connection, protocol, refusal of a message.
    Other(String),
}

impl std::fmt::Display for SmtpFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SmtpFailure::Auth(message) | SmtpFailure::Other(message) => f.write_str(message),
        }
    }
}

/// Sending help text, upstream's `SMTP_HELP` with this port's variable names.
pub const SMTP_HELP: &str = "Sending from here uses your own free mailbox. Create an \"app password\" in your email account's security settings (the provider needs two-step sign-in turned on first), then run \"send\" and paste it when asked. It is never saved. For a provider this tool does not know, set GHOST_MCP_SMTP_HOST. No app password? Use the send page instead; it needs nothing.";

/// Explain an SMTP failure the way upstream's `explain` does.
#[must_use]
pub fn explain_smtp(failure: &SmtpFailure) -> String {
    match failure {
        SmtpFailure::Auth(_) => format!(
            "Your email provider refused that password. It wants an app password, not your normal one. {SMTP_HELP}"
        ),
        SmtpFailure::Other(message) => format!("That did not work: {message}"),
    }
}

/// The sending servers of the common free providers, picked from the
/// profile's address (upstream `FREE_MAIL`).
#[must_use]
pub fn free_mail_host(domain: &str) -> Option<&'static str> {
    Some(match domain {
        "gmail.com" | "googlemail.com" => "smtp.gmail.com",
        "outlook.com" | "hotmail.com" | "live.com" => "smtp-mail.outlook.com",
        "yahoo.com" => "smtp.mail.yahoo.com",
        "icloud.com" | "me.com" => "smtp.mail.me.com",
        _ => return None,
    })
}

/// The SMTP host for a profile: the override, or the known provider's.
#[must_use]
pub fn smtp_host(profile: &Profile) -> String {
    if let Ok(host) = std::env::var(SMTP_HOST_ENV)
        && !host.is_empty()
    {
        return host;
    }
    let domain = profile
        .email
        .rsplit('@')
        .next()
        .unwrap_or("")
        .to_lowercase();
    free_mail_host(&domain).unwrap_or("").to_string()
}

/// The SMTP port: the override, or 587.
#[must_use]
pub fn smtp_port() -> u16 {
    std::env::var(SMTP_PORT_ENV)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(587)
}

/// The login name: the override, or the profile email.
#[must_use]
pub fn smtp_user(profile: &Profile) -> String {
    std::env::var(SMTP_USER_ENV)
        .ok()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| profile.email.clone())
}

/// The IMAP host for a profile: the override, or the SMTP host's twin
/// (`smtp.example.com` reads as `imap.example.com`, upstream's rule).
///
/// # Errors
/// `Fault` when no host can be derived — said plainly, never guessed.
pub fn imap_host(profile: &Profile) -> Result<String> {
    if let Ok(host) = std::env::var(IMAP_HOST_ENV)
        && !host.is_empty()
    {
        return Ok(host);
    }
    let host = smtp_host(profile).replacen("smtp", "imap", 1);
    if host.is_empty() {
        return Err(Error::fault(format!(
            "I do not know your provider's mail server. Set {IMAP_HOST_ENV}, or paste replies with \"reply\"."
        )));
    }
    Ok(host)
}

/// Sends a batch of letters through one authenticated, encrypted session.
///
/// Implementations must call `sent` after each message the server accepts
/// and stop at the first failure, returning it; the engine records through
/// `sent`, so what was accepted is never sent twice.
pub trait SmtpTransport {
    /// Send `items` in order via `host`:`port`, logging in as `user`.
    ///
    /// # Errors
    /// The first failure, classified as auth or other.
    // The surface is deliberately flat: connection facts plus the two
    // callbacks are the whole contract, and a struct would only rename them.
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
    ) -> std::result::Result<(), SmtpFailure>;
}

/// The production SMTP transport: lettre over STARTTLS with certificate
/// verification — the server is checked before the password is given.
pub struct LettreTransport;

impl SmtpTransport for LettreTransport {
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
    ) -> std::result::Result<(), SmtpFailure> {
        use lettre::transport::smtp::authentication::Credentials;
        use lettre::{Message, SmtpTransport as LettreSmtp, Transport};

        let mailer = LettreSmtp::starttls_relay(host)
            .map_err(|problem| SmtpFailure::Other(problem.to_string()))?
            .port(port)
            .credentials(Credentials::new(user.to_string(), password.to_string()))
            .build();
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                pace();
            }
            let message = Message::builder()
                .from(item.from.parse().map_err(|_| {
                    SmtpFailure::Other(format!("bad sender address: {}", item.from))
                })?)
                .to(item.to.parse().map_err(|_| {
                    SmtpFailure::Other(format!("bad recipient address: {}", item.to))
                })?)
                .subject(item.subject.clone())
                .body(item.body.clone())
                .map_err(|problem| SmtpFailure::Other(problem.to_string()))?;
            mailer.send(&message).map_err(|problem| {
                let text = problem.to_string();
                if text.contains("535") || text.to_lowercase().contains("authentication") {
                    SmtpFailure::Auth(text)
                } else {
                    SmtpFailure::Other(text)
                }
            })?;
            sent(item);
        }
        Ok(())
    }
}

/// One raw message fetched from the mailbox, with the reference whose
/// subject search found it.
#[derive(Debug, Clone)]
pub struct FetchedMessage {
    /// The request reference the search was for.
    pub ref_: String,
    /// The message's raw bytes.
    pub bytes: Vec<u8>,
}

/// Reads the campaign mailbox. Implementations perform exactly upstream's
/// conversation: login, examine the inbox read-only, search by each given
/// reference's subject, fetch with `BODY.PEEK`. Nothing is ever modified.
pub trait ImapTransport {
    /// Fetch every message whose subject carries one of `refs`.
    ///
    /// # Errors
    /// `Fault` in upstream's wording when the mailbox refuses.
    fn scan(
        &mut self,
        host: &str,
        user: &str,
        password: &str,
        refs: &[String],
    ) -> Result<Vec<FetchedMessage>>;
}

/// The production IMAP transport: rust-imap over TLS.
pub struct RustImapTransport;

impl ImapTransport for RustImapTransport {
    fn scan(
        &mut self,
        host: &str,
        user: &str,
        password: &str,
        refs: &[String],
    ) -> Result<Vec<FetchedMessage>> {
        let tls = native_tls::TlsConnector::builder()
            .build()
            .map_err(|problem| Error::fault(format!("TLS setup failed: {problem}")))?;
        let client = imap::connect((host, 993), host, &tls)
            .map_err(|problem| mailbox_refused(&problem.to_string()))?;
        let mut session = client
            .login(user, password)
            .map_err(|(problem, _)| mailbox_refused(&problem.to_string()))?;
        let mut out = Vec::new();
        let result = (|| {
            session
                .examine("INBOX")
                .map_err(|problem| mailbox_refused(&problem.to_string()))?;
            for ref_ in refs {
                let found = session
                    .search(format!("SUBJECT \"{ref_}\""))
                    .map_err(|problem| mailbox_refused(&problem.to_string()))?;
                let mut numbers: Vec<u32> = found.into_iter().collect();
                numbers.sort_unstable();
                for number in numbers {
                    let fetched = session
                        .fetch(number.to_string(), "(BODY.PEEK[])")
                        .map_err(|problem| mailbox_refused(&problem.to_string()))?;
                    for message in &fetched {
                        if let Some(body) = message.body() {
                            out.push(FetchedMessage {
                                ref_: ref_.clone(),
                                bytes: body.to_vec(),
                            });
                        }
                    }
                }
            }
            Ok(out)
        })();
        let _ = session.logout();
        result
    }
}

fn mailbox_refused(detail: &str) -> Error {
    let detail: String = detail.chars().take(120).collect();
    Error::fault(format!(
        "Your mailbox said no ({detail}). It wants an app password, and mail-app access (IMAP) switched on in your email settings."
    ))
}
