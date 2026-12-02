//! The lock file `stav.lock`, which `stav fetch` writes and a check reads.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;

/// A package of the lock: what a fetch resolved for one dependency name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockEntry {
    /// The version the package's manifest names.
    pub version: String,
    /// The archive the package came from.
    pub url: String,
    /// The `b3:` tree hash of the package's files.
    pub hash: String,
}

/// The lock of a root: every package of the program, by dependency name.
/// Only [`Lock::parse`] builds one, so a lock always has the format this
/// Stav reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lock {
    /// Every package, sorted by name.
    pub packages: BTreeMap<String, LockEntry>,
}

/// The JSON of a lock, read before its format is checked.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LockFile {
    format: u32,
    packages: BTreeMap<String, LockEntry>,
}

/// Why a text is not a lock that this Stav reads.
#[derive(Debug)]
#[non_exhaustive]
pub enum LockError {
    /// The text is not JSON in the shape of a lock.
    NotALock(serde_json::Error),
    /// The lock has another format than [`Lock::FORMAT`].
    OtherFormat(u32),
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotALock(error) => write!(f, "is not a lock file: {error}"),
            Self::OtherFormat(format) => write!(
                f,
                "has the lock format {format}, but this Stav reads format {}",
                Lock::FORMAT
            ),
        }
    }
}

impl std::error::Error for LockError {}

impl Lock {
    /// The format of every lock this Stav reads and writes.
    pub const FORMAT: u32 = 1;

    /// Returns the lock with no package.
    pub fn new() -> Self {
        Self {
            packages: BTreeMap::new(),
        }
    }

    /// Returns the lock that `text` holds.
    ///
    /// # Errors
    ///
    /// [`LockError::NotALock`] when `text` is not a lock,
    /// [`LockError::OtherFormat`] when its format is not [`Lock::FORMAT`],
    /// so that a newer Stav never reads a lock it does not understand.
    pub fn parse(text: &str) -> Result<Self, LockError> {
        let file: LockFile = serde_json::from_str(text).map_err(LockError::NotALock)?;
        if file.format != Self::FORMAT {
            return Err(LockError::OtherFormat(file.format));
        }
        Ok(Self {
            packages: file.packages,
        })
    }

    /// Returns the canonical JSON of the lock: sorted keys, two spaces of
    /// indentation and a final newline, so that a dependency change is a
    /// small diff.
    pub fn to_json(&self) -> String {
        let mut packages = serde_json::Map::new();
        for (name, entry) in &self.packages {
            packages.insert(
                name.clone(),
                serde_json::json!({
                    "hash": entry.hash,
                    "url": entry.url,
                    "version": entry.version,
                }),
            );
        }
        let mut text = serde_json::to_string_pretty(&serde_json::json!({
            "format": Self::FORMAT,
            "packages": packages,
        }))
        .expect("a lock is JSON");
        text.push('\n');
        text
    }
}

impl Default for Lock {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "lock_tests.rs"]
mod tests;
