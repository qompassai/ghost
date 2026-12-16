//! Authentication against the host's credential base:
//! the `ghost.loginAccounts` hash set in dovecot
//! passwd-file format (`user:hash[:…]` lines), the same
//! file dovecot's passdb reads (CENSUS §1).
//!
//! The hash dispatches on its self-describing `$` prefix:
//! `$6$` SHA512-CRYPT, `$5$` SHA256-CRYPT, `$2a$`/`$2b$`/
//! `$2y$` BLF-CRYPT. An optional `{SCHEME}` tag is accepted
//! only if it agrees with the prefix. Anything else —
//! unknown scheme, malformed line, unknown user, wrong
//! password — is the same refusal. The file is re-read for
//! every verification (bounded), so rotation needs no
//! restart. Password material is never logged or stored.

use std::fs;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use sha_crypt::PasswordVerifier;

use crate::store::valid_token;
use crate::{PASSWD_ACCOUNTS_MAX, PASSWD_BYTES_MAX};

/// A valid-format hash used to spend comparable time when
/// the account does not exist, so unknown-user and
/// wrong-password refusals stay hard to distinguish.
const DUMMY_HASH: &str = "$6$saltstring$stP7Mmh7SxLRvKE4k9XvJ1Hb3kJpXzVxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXxXx";

/// One passwd-file account.
#[derive(Clone, Debug)]
pub struct Account {
    /// Login name (a valid store token).
    pub user: String,
    /// The hash field, `{SCHEME}` tag stripped.
    pub hash: String,
}

/// The loaded credential base.
#[derive(Clone, Debug, Default)]
pub struct AuthDb {
    accounts: Vec<Account>,
}

/// Why the credential base could not be loaded.
#[derive(Clone, Debug)]
pub enum AuthError {
    /// Filesystem failure.
    Io(String),
    /// The file exceeds a bound or has too many accounts.
    LimitExceeded,
    /// A line is malformed (line number only — contents are
    /// never carried in errors or logs).
    Malformed {
        /// 1-based line number.
        line: usize,
    },
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "passwd file io: {msg}"),
            Self::LimitExceeded => write!(f, "passwd file bound exceeded"),
            Self::Malformed { line } => write!(f, "passwd file malformed at line {line}"),
        }
    }
}

impl std::error::Error for AuthError {}

impl AuthDb {
    /// Load and parse the passwd file.
    ///
    /// # Errors
    /// [`AuthError`] on io failure, bound excess, or a
    /// malformed line — the caller refuses every request
    /// while the base is unloadable (fail-closed).
    pub fn load(path: &Path) -> Result<Self, AuthError> {
        let bytes = fs::read(path).map_err(|e| AuthError::Io(e.to_string()))?;
        if bytes.len() > PASSWD_BYTES_MAX {
            return Err(AuthError::LimitExceeded);
        }
        let text = String::from_utf8(bytes).map_err(|_| AuthError::Malformed { line: 0 })?;
        let mut accounts = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            let line = line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split(':');
            let (Some(user), Some(hash)) = (fields.next(), fields.next()) else {
                return Err(AuthError::Malformed { line: idx + 1 });
            };
            if !valid_token(user) || hash.is_empty() {
                return Err(AuthError::Malformed { line: idx + 1 });
            }
            if accounts.len() >= PASSWD_ACCOUNTS_MAX {
                return Err(AuthError::LimitExceeded);
            }
            accounts.push(Account {
                user: user.to_string(),
                hash: hash.to_string(),
            });
        }
        Ok(Self { accounts })
    }

    /// Verify a password for a user. Unknown user and wrong
    /// password both return false after comparable work.
    #[must_use]
    pub fn verify(&self, user: &str, password: &str) -> bool {
        let found = self.accounts.iter().find(|a| a.user == user);
        match found {
            Some(account) => verify_hash(password, &account.hash),
            None => {
                let _ = verify_hash(password, DUMMY_HASH);
                false
            }
        }
    }
}

/// Verify one password against one hash field. The
/// `{SCHEME}` tag, when present, must agree with the hash's
/// `$` prefix family.
#[must_use]
pub fn verify_hash(password: &str, field: &str) -> bool {
    let (tag, hash) = match field.strip_prefix('{') {
        Some(rest) => match rest.find('}') {
            Some(end) => (Some(rest[..end].to_ascii_uppercase()), &rest[end + 1..]),
            None => return false,
        },
        None => (None, field),
    };
    if hash.starts_with("$6$") {
        if tag
            .as_deref()
            .is_some_and(|t| t != "SHA512-CRYPT" && t != "CRYPT")
        {
            return false;
        }
        sha_crypt::ShaCrypt::default()
            .verify_password(password.as_bytes(), hash)
            .is_ok()
    } else if hash.starts_with("$5$") {
        if tag
            .as_deref()
            .is_some_and(|t| t != "SHA256-CRYPT" && t != "CRYPT")
        {
            return false;
        }
        sha_crypt::ShaCrypt::default()
            .verify_password(password.as_bytes(), hash)
            .is_ok()
    } else if hash.starts_with("$2a$") || hash.starts_with("$2b$") || hash.starts_with("$2y$") {
        if tag
            .as_deref()
            .is_some_and(|t| t != "BLF-CRYPT" && t != "CRYPT")
        {
            return false;
        }
        // $2y$ is the PHP spelling of the same algorithm;
        // the bcrypt crate spells it $2b$.
        let normalised;
        let hash_ref = if let Some(rest) = hash.strip_prefix("$2y$") {
            normalised = format!("$2b${rest}");
            normalised.as_str()
        } else {
            hash
        };
        bcrypt::verify(password, hash_ref).unwrap_or(false)
    } else {
        false
    }
}

/// Decode an `Authorization: Basic …` header value into
/// (user, password). The user must be a valid store token.
#[must_use]
pub fn parse_basic(header_value: &str) -> Option<(String, String)> {
    let encoded = header_value.strip_prefix("Basic ")?;
    let decoded = BASE64.decode(encoded.trim()).ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (user, password) = text.split_once(':')?;
    if !valid_token(user) {
        return None;
    }
    Some((user.to_string(), password.to_string()))
}
