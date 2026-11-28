//! Campaign state storage: one directory, one JSON state file, an outbox of
//! draft letters and pages, and an append-only operation log.
//!
//! Everything under the state directory is personal data (broker replies can
//! quote back what a broker holds), so files are written `0600`, the
//! directory `0700`, writes are atomic (temp file + rename), and nothing here
//! ever lives in a repository.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use serde_json::Value;

use crate::error::{Error, Result};
use crate::model::State;

/// Environment variable that overrides the state directory (tests use it).
pub const HOME_ENV: &str = "GHOST_MCP_HOME";

/// The default state directory: `~/.local/share/ghost-mcp/`.
pub fn default_home() -> PathBuf {
    if let Ok(custom) = std::env::var(HOME_ENV)
        && !custom.is_empty()
    {
        return PathBuf::from(custom);
    }
    let base = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    base.join(".local").join("share").join("ghost-mcp")
}

/// Owns the state directory and every file in it.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

impl Store {
    /// Open (creating if needed) the store at `dir`, with private permissions.
    ///
    /// # Errors
    /// I/O faults creating the directory.
    pub fn open(dir: PathBuf) -> Result<Self> {
        fs::create_dir_all(&dir)?;
        set_mode(&dir, 0o700);
        Ok(Store { dir })
    }

    /// The directory everything lives in.
    #[must_use]
    pub fn dir(&self) -> &PathBuf {
        &self.dir
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join("state.json")
    }

    /// Load the campaign state; an absent file is an empty campaign.
    ///
    /// # Errors
    /// I/O or JSON faults on a present state file.
    pub fn load_state(&self) -> Result<State> {
        let path = self.state_path();
        if !path.exists() {
            return Ok(State::default());
        }
        let text = fs::read_to_string(&path)?;
        Ok(serde_json::from_str(&text)?)
    }

    /// Save the campaign state atomically, mode 0600.
    ///
    /// # Errors
    /// I/O faults writing the state file.
    pub fn save_state(&self, state: &State) -> Result<()> {
        let text = serde_json::to_string_pretty(state)?;
        atomic_write(&self.state_path(), text.as_bytes())
    }

    /// The outbox directory holding draft letters and the HTML pages.
    ///
    /// # Errors
    /// I/O faults creating the directory.
    pub fn outbox(&self) -> Result<PathBuf> {
        let dir = self.dir.join("outbox");
        fs::create_dir_all(&dir)?;
        set_mode(&dir, 0o700);
        Ok(dir)
    }

    /// Write one draft email file (`<ref>-<label>.eml`) and return its path.
    ///
    /// The format is a plain header block plus the letter body — enough for a
    /// person (or a mail client) to send by hand. The letter's subject and
    /// body are byte-identical to what the SMTP path sends.
    ///
    /// # Errors
    /// I/O faults writing the draft.
    pub fn write_draft(
        &self,
        from: &str,
        to: &str,
        subject: &str,
        body: &str,
        ref_: &str,
        label: &str,
    ) -> Result<String> {
        let path = self.outbox()?.join(format!("{ref_}-{label}.eml"));
        let text = format!("From: {from}\nTo: {to}\nSubject: {subject}\n\n{body}\n");
        atomic_write(&path, text.as_bytes())?;
        Ok(path.display().to_string())
    }

    /// Write one HTML page into the outbox and return its path.
    ///
    /// # Errors
    /// I/O faults writing the page.
    pub fn write_page(&self, name: &str, content: &str) -> Result<String> {
        let path = self.outbox()?.join(name);
        atomic_write(&path, content.as_bytes())?;
        Ok(path.display().to_string())
    }

    /// Append one JSON line to the operation log. The log is append-only by
    /// construction: this is the only writer, and it only ever appends.
    ///
    /// # Errors
    /// I/O or JSON faults appending the line.
    pub fn append_oplog(&self, entry: &Value) -> Result<()> {
        let path = self.dir.join("oplog.jsonl");
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        set_mode(&path, 0o600);
        writeln!(file, "{}", serde_json::to_string(entry)?)?;
        Ok(())
    }

    /// Read back the operation log (one JSON value per line).
    ///
    /// # Errors
    /// I/O or JSON faults on a present log.
    pub fn read_oplog(&self) -> Result<Vec<Value>> {
        let path = self.dir.join("oplog.jsonl");
        if !path.exists() {
            return Ok(Vec::new());
        }
        let text = fs::read_to_string(&path)?;
        let mut out = Vec::new();
        for line in text.lines() {
            if !line.trim().is_empty() {
                out.push(serde_json::from_str(line)?);
            }
        }
        Ok(out)
    }
}

fn set_mode(path: &PathBuf, mode: u32) {
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode));
}

/// Write bytes to `path` via a sibling temp file and rename, mode 0600, so a
/// crash never leaves a half-written state or draft behind.
///
/// # Errors
/// I/O faults writing or renaming the file.
pub fn atomic_write(path: &PathBuf, bytes: &[u8]) -> Result<()> {
    let temp = path.with_extension("tmp");
    fs::write(&temp, bytes).map_err(Error::from)?;
    set_mode(&temp, 0o600);
    fs::rename(&temp, path)?;
    set_mode(path, 0o600);
    Ok(())
}
