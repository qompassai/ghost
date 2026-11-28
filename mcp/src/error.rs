//! The one error type for the whole crate.
//!
//! `Fault` is the port of upstream's `Oops`: something the operator can fix,
//! shown as a plain message. Everything else (I/O, JSON, transport) is a
//! distinct variant so callers can decide whether the failure is the user's
//! to fix or the server's to report.

use std::fmt;

/// An error raised by the engine, the mail layer, or the gate.
#[derive(Debug)]
pub enum Error {
    /// A plain-language failure the operator can act on (upstream `Oops`).
    Fault(String),
    /// The campaign mailbox credential was not available in the environment.
    /// Never a crash and never retried silently: the caller surfaces it as a
    /// structured result naming the missing variable.
    SecretUnavailable {
        /// The environment variable that must carry the credential.
        variable: &'static str,
    },
    /// The send gate refused a send-class action.
    GateRefused(String),
    /// Filesystem failure outside the state store's own handling.
    Io(std::io::Error),
    /// JSON failure on data this crate wrote or was handed.
    Json(serde_json::Error),
}

impl Error {
    /// Build a `Fault` from anything displayable.
    pub fn fault(message: impl fmt::Display) -> Self {
        Error::Fault(message.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Fault(message) => f.write_str(message),
            Error::SecretUnavailable { variable } => write!(
                f,
                "secret unavailable: {variable} is not set in the server environment"
            ),
            Error::GateRefused(reason) => f.write_str(reason),
            Error::Io(inner) => write!(f, "{inner}"),
            Error::Json(inner) => write!(f, "{inner}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(inner: std::io::Error) -> Self {
        Error::Io(inner)
    }
}

impl From<serde_json::Error> for Error {
    fn from(inner: serde_json::Error) -> Self {
        Error::Json(inner)
    }
}

/// The crate-wide result alias.
pub type Result<T> = std::result::Result<T, Error>;
