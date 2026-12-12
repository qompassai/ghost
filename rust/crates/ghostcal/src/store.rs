//! vdir storage: `<data>/<user>/<calendar>/<uid>.ics`,
//! one object per file, plus a `displayname` text file per
//! calendar — the layout the estate's vdir tooling (khal /
//! vdirsyncer family) reads without the server.
//!
//! Safety shape: user and calendar names pass a strict token
//! grammar; object filenames derive from the *parsed object's
//! UID*, never from the request path; every path the store
//! builds is checked to stay inside the data root by
//! construction (grammar) rather than by string prefix tests;
//! writes are atomic (temp file in the same directory,
//! rename, directory sync).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use ghost_audit::sha256;

use crate::{CALENDARS_PER_USER_MAX, OBJECTS_PER_CALENDAR_MAX};

/// Why a store operation failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StoreError {
    /// A name (user, calendar, UID) violates the token
    /// grammar — this is the traversal refusal.
    BadName,
    /// The addressed calendar or object does not exist.
    NotFound,
    /// The addressed calendar already exists.
    AlreadyExists,
    /// A per-user or per-calendar bound was reached.
    LimitExceeded,
    /// Filesystem failure (detail is the OS error text,
    /// bounded by the OS).
    Io(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadName => write!(f, "name violates the token grammar"),
            Self::NotFound => write!(f, "not found"),
            Self::AlreadyExists => write!(f, "already exists"),
            Self::LimitExceeded => write!(f, "store bound exceeded"),
            Self::Io(msg) => write!(f, "io: {msg}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<std::io::Error> for StoreError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

/// Validate a path token (user, calendar id): 1–64 chars of
/// `[A-Za-z0-9._-]`, never starting with a dot, never `.` or
/// `..`, no separators by construction of the alphabet.
#[must_use]
pub fn valid_token(name: &str) -> bool {
    if name.is_empty() || name.len() > 64 || name.starts_with('.') {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Validate an object UID for use as a filename stem: the
/// token grammar plus `@` (message-id style UIDs), length
/// ≤ 128, and never a trailing dot.
#[must_use]
pub fn valid_uid(uid: &str) -> bool {
    if uid.is_empty() || uid.len() > 128 || uid.starts_with('.') || uid.ends_with('.') {
        return false;
    }
    uid.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'))
}

/// The store root.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

/// One stored object: its UID and canonical bytes.
#[derive(Clone, Debug)]
pub struct StoredObject {
    /// Object UID (filename stem).
    pub uid: String,
    /// Canonical object bytes.
    pub bytes: Vec<u8>,
    /// ETag: hex SHA-256 of the bytes.
    pub etag: String,
}

/// One calendar collection.
#[derive(Clone, Debug)]
pub struct CalendarInfo {
    /// Calendar id (directory name).
    pub id: String,
    /// Display name (from the `displayname` file, if any).
    pub displayname: Option<String>,
    /// Number of `.ics` objects.
    pub object_count: usize,
}

impl Store {
    /// Open the store at `root`, creating the root if absent.
    ///
    /// # Errors
    /// [`StoreError::Io`] if the root cannot be created.
    pub fn open(root: &Path) -> Result<Self, StoreError> {
        fs::create_dir_all(root)?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    fn user_dir(&self, user: &str) -> Result<PathBuf, StoreError> {
        if !valid_token(user) {
            return Err(StoreError::BadName);
        }
        Ok(self.root.join(user))
    }

    fn calendar_dir(&self, user: &str, calendar: &str) -> Result<PathBuf, StoreError> {
        if !valid_token(calendar) {
            return Err(StoreError::BadName);
        }
        Ok(self.user_dir(user)?.join(calendar))
    }

    fn object_path(&self, user: &str, calendar: &str, uid: &str) -> Result<PathBuf, StoreError> {
        if !valid_uid(uid) {
            return Err(StoreError::BadName);
        }
        Ok(self
            .calendar_dir(user, calendar)?
            .join(format!("{uid}.ics")))
    }

    /// Whether the user's home exists.
    #[must_use]
    pub fn user_exists(&self, user: &str) -> bool {
        self.user_dir(user).is_ok_and(|d| d.is_dir())
    }

    /// List a user's calendars (empty for a new user).
    ///
    /// # Errors
    /// [`StoreError::BadName`] on a bad user token.
    pub fn list_calendars(&self, user: &str) -> Result<Vec<CalendarInfo>, StoreError> {
        let dir = self.user_dir(user)?;
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(&dir) else {
            return Ok(out);
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !valid_token(&name) || !entry.path().is_dir() {
                continue;
            }
            out.push(self.calendar_info(user, &name)?);
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// One calendar's info.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] if the calendar is absent.
    pub fn calendar_info(&self, user: &str, calendar: &str) -> Result<CalendarInfo, StoreError> {
        let dir = self.calendar_dir(user, calendar)?;
        if !dir.is_dir() {
            return Err(StoreError::NotFound);
        }
        let displayname = fs::read_to_string(dir.join("displayname"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let mut object_count = 0usize;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().ends_with(".ics") {
                object_count += 1;
            }
        }
        Ok(CalendarInfo {
            id: calendar.to_string(),
            displayname,
            object_count,
        })
    }

    /// Create a calendar (and the user home on first use).
    ///
    /// # Errors
    /// [`StoreError::AlreadyExists`] if present,
    /// [`StoreError::LimitExceeded`] past the per-user cap.
    pub fn create_calendar(
        &self,
        user: &str,
        calendar: &str,
        displayname: Option<&str>,
    ) -> Result<(), StoreError> {
        let user_dir = self.user_dir(user)?;
        let dir = self.calendar_dir(user, calendar)?;
        if dir.exists() {
            return Err(StoreError::AlreadyExists);
        }
        if user_dir.is_dir() && self.list_calendars(user)?.len() >= CALENDARS_PER_USER_MAX {
            return Err(StoreError::LimitExceeded);
        }
        fs::create_dir_all(&dir)?;
        if let Some(name) = displayname {
            let clean: String = name
                .chars()
                .filter(|c| *c != '\n' && *c != '\r')
                .take(256)
                .collect();
            atomic_write(&dir.join("displayname"), clean.as_bytes())?;
        }
        Ok(())
    }

    /// Read one object.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] if absent.
    pub fn get_object(
        &self,
        user: &str,
        calendar: &str,
        uid: &str,
    ) -> Result<StoredObject, StoreError> {
        let path = self.object_path(user, calendar, uid)?;
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(StoreError::NotFound);
            }
            Err(e) => return Err(StoreError::Io(e.to_string())),
        };
        Ok(StoredObject {
            uid: uid.to_string(),
            etag: etag_of(&bytes),
            bytes,
        })
    }

    /// Whether an object exists.
    #[must_use]
    pub fn object_exists(&self, user: &str, calendar: &str, uid: &str) -> bool {
        self.object_path(user, calendar, uid)
            .is_ok_and(|p| p.is_file())
    }

    /// List a calendar's object UIDs (sorted).
    ///
    /// # Errors
    /// [`StoreError::NotFound`] if the calendar is absent.
    pub fn list_objects(&self, user: &str, calendar: &str) -> Result<Vec<String>, StoreError> {
        let dir = self.calendar_dir(user, calendar)?;
        if !dir.is_dir() {
            return Err(StoreError::NotFound);
        }
        let mut uids = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(stem) = name.strip_suffix(".ics") {
                if valid_uid(stem) {
                    uids.push(stem.to_string());
                }
            }
        }
        uids.sort();
        Ok(uids)
    }

    /// Store one object atomically. Returns the ETag and
    /// whether the object was created (vs replaced).
    ///
    /// # Errors
    /// [`StoreError::NotFound`] if the calendar is absent,
    /// [`StoreError::LimitExceeded`] past the object cap.
    pub fn put_object(
        &self,
        user: &str,
        calendar: &str,
        uid: &str,
        bytes: &[u8],
    ) -> Result<(String, bool), StoreError> {
        let dir = self.calendar_dir(user, calendar)?;
        if !dir.is_dir() {
            return Err(StoreError::NotFound);
        }
        let path = self.object_path(user, calendar, uid)?;
        let created = !path.exists();
        if created && self.list_objects(user, calendar)?.len() >= OBJECTS_PER_CALENDAR_MAX {
            return Err(StoreError::LimitExceeded);
        }
        atomic_write(&path, bytes)?;
        Ok((etag_of(bytes), created))
    }

    /// Delete one object.
    ///
    /// # Errors
    /// [`StoreError::NotFound`] if absent.
    pub fn delete_object(&self, user: &str, calendar: &str, uid: &str) -> Result<(), StoreError> {
        let path = self.object_path(user, calendar, uid)?;
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(StoreError::NotFound),
            Err(e) => Err(StoreError::Io(e.to_string())),
        }
    }
}

/// ETag of an object: the quoted hex SHA-256 of its bytes.
#[must_use]
pub fn etag_of(bytes: &[u8]) -> String {
    format!("\"{}\"", ghost_audit::to_hex(&sha256(bytes)))
}

/// Write `bytes` to `path` atomically: temp file in the same
/// directory, sync, rename, directory sync.
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let dir = path
        .parent()
        .ok_or_else(|| StoreError::Io("no parent".into()))?;
    let tmp = dir.join(format!(".ghostcal-tmp-{}", std::process::id()));
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_data()?;
    }
    fs::rename(&tmp, path)?;
    if let Ok(dir_file) = fs::File::open(dir) {
        let _ = dir_file.sync_data();
    }
    Ok(())
}
