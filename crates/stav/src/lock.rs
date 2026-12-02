//! The lock file `stav.lock`, which `stav fetch` writes and a check reads.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{MapAccess, Visitor as serde_Visitor};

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

impl LockEntry {
    /// Returns the hash without its `b3:` prefix, which names the tree of
    /// the package in the cache.
    ///
    /// # Panics
    ///
    /// Panics when the hash was not read by [`Lock::parse`] and is not
    /// `b3:` and 64 lowercase hex digits.
    pub fn tree_hex(&self) -> &str {
        let hex = self
            .hash
            .strip_prefix("b3:")
            .expect("a tree hash starts with `b3:`");
        assert!(
            is_tree_hex(hex),
            "a tree hash is `b3:` and 64 lowercase hex digits"
        );
        hex
    }
}

/// Returns whether `hex` is 64 lowercase hex digits.
fn is_tree_hex(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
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
    /// A list of pairs, so that a name written twice is seen.
    #[serde(deserialize_with = "entries")]
    packages: Vec<(String, LockEntry)>,
}

fn entries<'de, D>(deserializer: D) -> Result<Vec<(String, LockEntry)>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Entries;

    impl<'de> serde_Visitor<'de> for Entries {
        type Value = Vec<(String, LockEntry)>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a map of packages")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = Vec::with_capacity(map.size_hint().unwrap_or(0));
            while let Some(entry) = map.next_entry()? {
                out.push(entry);
            }
            Ok(out)
        }
    }

    deserializer.deserialize_map(Entries)
}

/// Why a text is not a lock that this Stav reads.
#[derive(Debug)]
#[non_exhaustive]
pub enum LockError {
    /// The text is not JSON in the shape of a lock.
    NotALock(serde_json::Error),
    /// The lock has another format than [`Lock::FORMAT`].
    OtherFormat(u32),
    /// The lock has two entries for the package.
    RepeatedName(String),
    /// The entry of the package has a hash that is not `b3:` and 64
    /// lowercase hex digits.
    BadHash(String),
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
            Self::RepeatedName(name) => {
                write!(f, "is not a lock file: two entries for `{name}`")
            }
            Self::BadHash(name) => write!(
                f,
                "is not a lock file: the entry `{name}` has a hash that is not `b3:` and 64 lowercase hex digits"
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
    /// so that a newer Stav never reads a lock it does not understand,
    /// [`LockError::RepeatedName`] when a package has two entries, and
    /// [`LockError::BadHash`] when an entry's hash is not `b3:` and 64
    /// lowercase hex digits.
    pub fn parse(text: &str) -> Result<Self, LockError> {
        let file: LockFile = serde_json::from_str(text).map_err(LockError::NotALock)?;
        if file.format != Self::FORMAT {
            return Err(LockError::OtherFormat(file.format));
        }
        let mut packages = BTreeMap::new();
        for (name, entry) in file.packages {
            if !entry.hash.starts_with("b3:") || !is_tree_hex(&entry.hash[3..]) {
                return Err(LockError::BadHash(name));
            }
            if packages.insert(name.clone(), entry).is_some() {
                return Err(LockError::RepeatedName(name));
            }
        }
        Ok(Self { packages })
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
