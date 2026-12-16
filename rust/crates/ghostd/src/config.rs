//! XDG config file: `$XDG_CONFIG_HOME/ghost/ghost.toml`
//! (env-first; `~/.config` fallback when XDG_CONFIG_HOME is
//! unset or empty).
//!
//! The file carries the ten settings the CLI flags name.
//! Precedence is flag > file > compiled default
//! (`DaemonConfig::default()`): `config_from` in the binary
//! starts from this file's values and lets flags override.
//! A missing file is not an error; a malformed file or an
//! unknown key is a startup refusal.

use std::path::PathBuf;

use serde::Deserialize;

use crate::{BackendKind, DaemonConfig};

/// The config file's settings (all optional).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    pub audit_log: Option<PathBuf>,
    pub switch_file: Option<PathBuf>,
    pub switch_owner_uid: Option<u32>,
    pub approval_dir: Option<PathBuf>,
    pub backend: Option<String>,
    pub fixture_root: Option<PathBuf>,
    pub config_root: Option<PathBuf>,
    pub learn_spool: Option<PathBuf>,
    pub dkim_key_dir: Option<PathBuf>,
    pub cert_files: Option<Vec<PathBuf>>,
}

impl FileConfig {
    /// Parse config-file TOML strictly.
    pub fn from_toml(text: &str) -> Result<FileConfig, String> {
        let fc: FileConfig = toml::from_str(text).map_err(|e| e.to_string())?;
        if let Some(backend) = &fc.backend
            && !matches!(backend.as_str(), "system" | "fixture")
        {
            return Err(format!("unknown backend '{backend}' (system|fixture)"));
        }
        Ok(fc)
    }

    /// Load the XDG config file if it exists.
    pub fn load() -> Result<FileConfig, String> {
        let path = config_file_path(
            std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
            std::env::var("HOME").ok().as_deref(),
        );
        let Some(path) = path else {
            return Ok(FileConfig::default());
        };
        if !path.exists() {
            return Ok(FileConfig::default());
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        FileConfig::from_toml(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Apply this file's values over the compiled defaults.
    pub fn apply(&self, config: &mut DaemonConfig) -> Result<(), String> {
        if let Some(v) = &self.audit_log {
            config.audit_log = v.clone();
        }
        if let Some(v) = &self.switch_file {
            config.switch_file = v.clone();
        }
        if let Some(v) = self.switch_owner_uid {
            config.switch_owner_uid = v;
        }
        if let Some(v) = &self.approval_dir {
            config.approval_dir = v.clone();
        }
        if let Some(v) = &self.backend {
            config.backend = match v.as_str() {
                "system" => BackendKind::System,
                "fixture" => BackendKind::Fixture,
                other => return Err(format!("unknown backend '{other}' (system|fixture)")),
            };
        }
        if let Some(v) = &self.fixture_root {
            config.fixture_root = v.clone();
        }
        if let Some(v) = &self.config_root {
            config.config_root = v.clone();
        }
        if let Some(v) = &self.learn_spool {
            config.learn_spool = v.clone();
        }
        if let Some(v) = &self.dkim_key_dir {
            config.dkim_key_dir = v.clone();
        }
        if let Some(v) = &self.cert_files {
            config.cert_files = v.clone();
        }
        Ok(())
    }
}

/// Resolve the config file path: XDG_CONFIG_HOME first,
/// else `$HOME/.config`. None when neither is available.
pub fn config_file_path(xdg: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    let base = match xdg {
        Some(x) if !x.is_empty() => PathBuf::from(x),
        _ => PathBuf::from(home?).join(".config"),
    };
    Some(base.join("ghost").join("ghost.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_config_parses_all_ten_and_refuses_unknown() {
        let text = "audit_log = \"/a.jsonl\"\nswitch_file = \"/s.json\"\nswitch_owner_uid = 1000\napproval_dir = \"/appr\"\nbackend = \"fixture\"\nfixture_root = \"/fx\"\nconfig_root = \"/cfg\"\nlearn_spool = \"/spool\"\ndkim_key_dir = \"/dkim\"\ncert_files = [\"/c1.pem\", \"/c2.pem\"]\n";
        let fc = FileConfig::from_toml(text).expect("valid");
        let mut cfg = DaemonConfig::default();
        fc.apply(&mut cfg).expect("apply");
        assert_eq!(cfg.audit_log, PathBuf::from("/a.jsonl"));
        assert_eq!(cfg.switch_owner_uid, 1000);
        assert_eq!(cfg.backend, BackendKind::Fixture);
        assert_eq!(cfg.cert_files.len(), 2);
        assert!(FileConfig::from_toml("bogus = 1\n").is_err());
        assert!(FileConfig::from_toml("backend = \"bogus\"\n").is_err());
        assert!(FileConfig::from_toml("not toml = =").is_err());
    }

    #[test]
    fn empty_file_keeps_compiled_defaults() {
        let fc = FileConfig::from_toml("").expect("empty");
        let mut cfg = DaemonConfig::default();
        fc.apply(&mut cfg).expect("apply");
        assert_eq!(cfg.audit_log, PathBuf::from("ghostd-audit.jsonl"));
        assert_eq!(cfg.switch_file, PathBuf::from("/etc/ghostd/autonomy.json"));
        assert_eq!(cfg.switch_owner_uid, 0);
    }

    #[test]
    fn config_path_is_xdg_first() {
        assert_eq!(
            config_file_path(Some("/xdg"), Some("/home/u")),
            Some(PathBuf::from("/xdg/ghost/ghost.toml"))
        );
        assert_eq!(
            config_file_path(None, Some("/home/u")),
            Some(PathBuf::from("/home/u/.config/ghost/ghost.toml"))
        );
    }
}
