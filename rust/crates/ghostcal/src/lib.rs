//! ghostcal — the Ghost calendar service.
//!
//! A bespoke CalDAV service (RFC 4791) over a clean-room
//! iCalendar core (RFC 5545) and WebDAV core verbs (RFC 4918),
//! written for the Ghost host's bespoke-replacement programme.
//! It serves VEVENT and VTODO objects from a per-user vdir
//! (one `.ics` file per object, the layout the estate's local
//! tooling reads without the server), authenticates against
//! the host's `ghost.loginAccounts` credential base in dovecot
//! passwd-file format, and binds only to private addresses.
//!
//! Design of record: the lane record
//! `~/workspace/ghost-calendar-20261212/RECORD.md` (Phase 2).
//! Clean-room: the protocol core is this crate's own code,
//! from the RFCs. Crates.io dependencies are plumbing only
//! (password-hash verification, base64) plus the workspace's
//! own `ghost-audit`, the audit format's reference
//! implementation, reused for the audit log.

#![forbid(unsafe_code)]

pub mod auth;
pub mod dav;
pub mod http;
pub mod ical;
pub mod store;
pub mod xml;

/// Maximum bytes in one HTTP request (head + body).
pub const REQUEST_BYTES_MAX: usize = 1_048_576;
/// Maximum bytes in the request head (request line + headers).
pub const HEADER_BYTES_MAX: usize = 16_384;
/// Maximum header lines in one request.
pub const HEADER_LINES_MAX: usize = 64;
/// Maximum bytes in one stored calendar object.
pub const OBJECT_BYTES_MAX: usize = 262_144;
/// Maximum objects in one calendar collection.
pub const OBJECTS_PER_CALENDAR_MAX: usize = 10_000;
/// Maximum calendar collections per user.
pub const CALENDARS_PER_USER_MAX: usize = 64;
/// Maximum simultaneous connections; excess are refused 503.
pub const CONNECTIONS_MAX: usize = 16;
/// Per-connection deadline in seconds (socket read/write).
pub const CONNECTION_DEADLINE_SECS: u64 = 30;
/// Maximum RRULE expansions per object per query.
pub const EXPANSIONS_MAX: usize = 1_000;
/// Maximum properties on one iCalendar component.
pub const PROPERTIES_PER_COMPONENT_MAX: usize = 256;
/// Maximum component nesting depth in one iCalendar object.
pub const COMPONENT_DEPTH_MAX: usize = 8;
/// Maximum content-line octets after unfolding (RFC 5545
/// lines are folded at 75; this bound accepts generous peers).
pub const LINE_OCTETS_MAX: usize = 998;
/// Maximum content lines in one iCalendar object.
pub const CONTENT_LINES_MAX: usize = 4_096;
/// Maximum bytes in the passwd file.
pub const PASSWD_BYTES_MAX: usize = 262_144;
/// Maximum accounts in the passwd file.
pub const PASSWD_ACCOUNTS_MAX: usize = 4_096;
/// Maximum bytes in one XML request body tree (nodes).
pub const XML_NODES_MAX: usize = 4_096;
/// Maximum XML element nesting depth.
pub const XML_DEPTH_MAX: usize = 32;
/// Default CalDAV port of record.
pub const DEFAULT_PORT: u16 = 5232;
/// Maximum command-line arguments accepted.
pub const ARGS_MAX: usize = 32;

/// Unix seconds now (the daemon's only clock read; tests and
/// the guard-style paths take time as an input elsewhere).
#[must_use]
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
