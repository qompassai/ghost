//! The `ghost_*` foundation: a deliberately small, read-only view of the
//! Ghost mail server itself — server status and the identities/aliases
//! Ghost knows, in Ghost's own config vocabulary (`vaccounts`, `valias`).
//!
//! Ghost is a NixOS module set over Postfix/Dovecot/rspamd; it is not
//! deployed yet (D-1081: a NixOS VM on the Owner's NAS, outbound via the
//! OCI Email Delivery relay). This module therefore reads a JSON rendering
//! of Ghost's account configuration — the shape the NixOS module will
//! export — from the path named by `GHOST_MCP_GHOST_CONFIG`. When no such
//! file exists on this host, the tools say so plainly instead of guessing:
//! a structured "not present" result, never an invented server state.

use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

use crate::error::Result;

/// Environment variable naming the Ghost account-configuration file.
pub const GHOST_CONFIG_ENV: &str = "GHOST_MCP_GHOST_CONFIG";

/// One Ghost virtual account (`vaccounts` entry).
#[derive(Debug, Clone, Deserialize)]
pub struct VAccount {
    /// The account's mail address; also its login.
    pub address: String,
    /// Display name, when the account carries one.
    #[serde(default)]
    pub display_name: String,
}

/// One Ghost virtual alias (`valias` entry).
#[derive(Debug, Clone, Deserialize)]
pub struct VAlias {
    /// The alias address.
    pub alias: String,
    /// The addresses mail to the alias is delivered to.
    #[serde(default)]
    pub targets: Vec<String>,
}

/// The account configuration as Ghost's module vocabulary names it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct GhostConfig {
    /// Virtual accounts.
    #[serde(default)]
    pub vaccounts: Vec<VAccount>,
    /// Virtual aliases.
    #[serde(default)]
    pub valias: Vec<VAlias>,
}

/// Where the Ghost configuration would come from on this host.
pub fn config_path() -> Option<PathBuf> {
    std::env::var_os(GHOST_CONFIG_ENV).map(PathBuf::from)
}

/// Load the Ghost configuration, if this host has one.
///
/// # Errors
/// I/O or JSON faults when a configured file exists but cannot be read.
pub fn load_config() -> Result<Option<GhostConfig>> {
    let Some(path) = config_path() else {
        return Ok(None);
    };
    if !path.exists() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)?;
    Ok(Some(serde_json::from_str(&text)?))
}

fn not_present() -> Value {
    json!({
        "ghost": "not present on this host",
        "detail": "No Ghost account configuration was found. Ghost (the mail server) is not \
                   deployed yet; its NixOS deployment is a separate programme. Set \
                   GHOST_MCP_GHOST_CONFIG to the exported account configuration to read \
                   live identities.",
    })
}

/// `ghost_status`: what can honestly be said about the Ghost server from
/// this host.
///
/// # Errors
/// Faults from loading a present-but-broken configuration file.
pub fn ghost_status() -> Result<Value> {
    match load_config()? {
        None => Ok(not_present()),
        Some(config) => Ok(json!({
            "ghost": "configured on this host",
            "accounts": config.vaccounts.len(),
            "aliases": config.valias.len(),
            "note": "Read from the exported Ghost account configuration. This server does \
                     not manage Ghost; it only reads its identity vocabulary.",
        })),
    }
}

/// `ghost_identities`: the accounts and aliases Ghost knows.
///
/// # Errors
/// Faults from loading a present-but-broken configuration file.
pub fn ghost_identities() -> Result<Value> {
    match load_config()? {
        None => Ok(not_present()),
        Some(config) => Ok(json!({
            "vaccounts": config.vaccounts.iter().map(|account| json!({
                "address": account.address,
                "display_name": account.display_name,
            })).collect::<Vec<_>>(),
            "valias": config.valias.iter().map(|alias| json!({
                "alias": alias.alias,
                "targets": alias.targets,
            })).collect::<Vec<_>>(),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_config_is_a_plain_not_present() {
        // No GHOST_MCP_GHOST_CONFIG in the test environment.
        let value = ghost_status().expect("status answers");
        assert_eq!(value["ghost"], "not present on this host");
        let value = ghost_identities().expect("identities answer");
        assert_eq!(value["ghost"], "not present on this host");
    }

    #[test]
    fn config_shape_parses_in_ghosts_vocabulary() {
        let config: GhostConfig = serde_json::from_str(
            r#"{"vaccounts":[{"address":"a@example.com","display_name":"A"}],
                "valias":[{"alias":"b@example.com","targets":["a@example.com"]}]}"#,
        )
        .expect("config parses");
        assert_eq!(config.vaccounts[0].address, "a@example.com");
        assert_eq!(config.valias[0].targets, vec!["a@example.com".to_string()]);
    }
}
