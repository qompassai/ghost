//! The autonomy switch (SPEC.md §7): an Owner-only,
//! out-of-band file the daemon reads fresh on every action
//! decision and can never write. `ghostctl` is the only
//! writer, and it runs as the Owner on the host.
//!
//! Fail-closed mapping: missing file = `Off`; anything
//! present but unreadable, wrongly owned, over-permissive,
//! malformed, or outside the SPEC bounds =
//! `SwitchState::Unverifiable`, which refuses every action.

use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use ghost_guard::{AutonomyWindow, Scope, SwitchState};
use serde::{Deserialize, Serialize};

use crate::{action_class_from_name, action_class_name, service_from_name, service_name};

/// The switch file's JSON shape. Field names are the file
/// format; the `*_unix` naming is internal.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SwitchFile {
    /// (service, action class) pairs the window covers.
    pub scopes: Vec<ScopeEntry>,
    /// Window start, unix seconds (inclusive).
    pub not_before: u64,
    /// Window end, unix seconds (exclusive).
    pub expires: u64,
    /// Monotonically increasing flip counter.
    pub generation: u64,
}

/// One scope entry in the switch file.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ScopeEntry {
    /// Service wire name.
    pub service: String,
    /// Action-class wire name.
    pub class: String,
}

impl SwitchFile {
    /// Converts to the guard's window type, validating the
    /// SPEC §7 bounds via `AutonomyWindow::new`.
    ///
    /// # Errors
    /// Returns a description of the first invalid field.
    pub fn to_window(&self) -> Result<AutonomyWindow, String> {
        let mut scopes = Vec::with_capacity(self.scopes.len());
        for entry in &self.scopes {
            let service = service_from_name(&entry.service)
                .ok_or_else(|| format!("unknown service '{}'", entry.service))?;
            let class = action_class_from_name(&entry.class)
                .ok_or_else(|| format!("unknown action class '{}'", entry.class))?;
            scopes.push(Scope { service, class });
        }
        AutonomyWindow::new(scopes, self.not_before, self.expires, self.generation)
            .map_err(|e| e.to_string())
    }

    /// Builds a switch file from guard-side parts.
    #[must_use]
    pub fn from_parts(scopes: &[Scope], not_before: u64, expires: u64, generation: u64) -> Self {
        Self {
            scopes: scopes
                .iter()
                .map(|s| ScopeEntry {
                    service: service_name(s.service).to_owned(),
                    class: action_class_name(s.class).to_owned(),
                })
                .collect(),
            not_before,
            expires,
            generation,
        }
    }
}

/// Parses switch file text.
///
/// # Errors
/// Returns a description of the parse or validation
/// failure; callers map every failure to `Unverifiable`.
pub fn parse_switch(text: &str) -> Result<SwitchFile, String> {
    let file: SwitchFile = serde_json::from_str(text).map_err(|e| format!("switch parse: {e}"))?;
    file.to_window().map(|_| file.clone())
}

/// Reads the switch state fresh (SPEC.md §7: the daemon
/// never caches switch state across a `decide()`).
/// `expected_owner_uid` is the Owner's uid (0 on a deployed
/// host); the file must be owned by it and carry no group
/// or other permission bits.
#[must_use]
pub fn read_switch(path: &Path, expected_owner_uid: u32) -> SwitchState {
    let metadata = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return SwitchState::Off,
        Err(_) => return SwitchState::Unverifiable,
    };
    if metadata.uid() != expected_owner_uid {
        return SwitchState::Unverifiable;
    }
    if metadata.permissions().mode() & 0o077 != 0 {
        return SwitchState::Unverifiable;
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return SwitchState::Unverifiable,
    };
    match parse_switch(&text) {
        Ok(file) => match file.to_window() {
            Ok(window) => SwitchState::On(window),
            Err(_) => SwitchState::Unverifiable,
        },
        Err(_) => SwitchState::Unverifiable,
    }
}

/// Writes a switch file atomically (temp file + rename)
/// with mode 0600. The writer is `ghostctl`, run by the
/// Owner; the daemon never calls this.
///
/// # Errors
/// Returns a description of the I/O or validation failure.
pub fn write_switch(path: &Path, file: &SwitchFile) -> Result<(), String> {
    file.to_window()?;
    let text = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.tmp");
    {
        let mut handle = std::fs::File::create(&temp).map_err(|e| e.to_string())?;
        handle
            .write_all(text.as_bytes())
            .map_err(|e| e.to_string())?;
        handle
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
        handle.sync_data().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&temp, path).map_err(|e| e.to_string())?;
    Ok(())
}

/// The generation a new flip should carry: one more than
/// the file currently on disk, or 1 when none parses.
#[must_use]
pub fn next_generation(path: &Path) -> u64 {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_switch(&text).map_or(1, |f| f.generation.saturating_add(1)),
        Err(_) => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghost_guard::{ActionClass, ServiceId};
    use std::path::PathBuf;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ghostd-switch-test-{}-{name}", std::process::id()))
    }

    fn uid() -> u32 {
        std::fs::metadata("/proc/self")
            .map(|m| m.uid())
            .unwrap_or(0)
    }

    #[test]
    fn missing_file_is_off_and_round_trip_is_on() {
        let path = temp_path("roundtrip");
        let _ = std::fs::remove_file(&path);
        assert_eq!(read_switch(&path, uid()), SwitchState::Off);
        let file = SwitchFile::from_parts(
            &[Scope {
                service: ServiceId::Postfix,
                class: ActionClass::QueueAdmin,
            }],
            1_000,
            2_000,
            3,
        );
        write_switch(&path, &file).unwrap();
        match read_switch(&path, uid()) {
            SwitchState::On(window) => {
                assert_eq!(window.generation(), 3);
                assert!(window.covers(ServiceId::Postfix, ActionClass::QueueAdmin));
            }
            other => panic!("expected On, got {other:?}"),
        }
        assert_eq!(next_generation(&path), 4);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn malformed_and_loose_files_are_unverifiable() {
        let path = temp_path("malformed");
        std::fs::write(&path, "{not json").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_switch(&path, uid()), SwitchState::Unverifiable);
        // Over-permissive mode fails closed even with valid
        // contents: the file is not provably Owner-only.
        let file = SwitchFile::from_parts(&[], 1_000, 2_000, 1);
        std::fs::write(&path, serde_json::to_string(&file).unwrap()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(read_switch(&path, uid()), SwitchState::Unverifiable);
        // Wrong owner fails closed.
        write_switch(&path, &file).unwrap();
        assert_eq!(read_switch(&path, uid() + 1), SwitchState::Unverifiable);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn over_bound_window_is_unverifiable() {
        let path = temp_path("bounds");
        // 25-hour window exceeds the SPEC §7 24 h bound.
        let file = SwitchFile::from_parts(&[], 0, 90_000, 1);
        assert!(write_switch(&path, &file).is_err());
        let text = serde_json::to_string(&file).unwrap();
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(read_switch(&path, uid()), SwitchState::Unverifiable);
        std::fs::remove_file(&path).unwrap();
    }
}
