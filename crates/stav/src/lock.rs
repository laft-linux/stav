//! The lock file `stav.lock`, which `stav fetch` writes and a check reads.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{Error, MapAccess, Visitor};

/// A package of the lock: what a fetch resolved for one dependency name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockEntry {
    /// A package downloaded from `url`, identified by the `b3:` tree hash
    /// of its files in the cache.
    Url {
        /// The version the package's manifest names.
        version: String,
        /// The archive the package came from.
        url: String,
        /// The `b3:` tree hash of the package's files.
        hash: String,
    },
    /// A package by path, which the root manifest declares and a check
    /// reads live from the directory `path`. It is not locked by hash.
    Path {
        /// The version the package's manifest named at the last fetch.
        version: String,
        /// The path the root manifest declares, relative to it or absolute.
        path: String,
    },
}

impl LockEntry {
    /// Returns the version the package's manifest names.
    pub fn version(&self) -> &str {
        match self {
            Self::Url { version, .. } | Self::Path { version, .. } => version,
        }
    }

    /// Returns the URL, when the package was downloaded.
    pub fn url(&self) -> Option<&str> {
        match self {
            Self::Url { url, .. } => Some(url),
            Self::Path { .. } => None,
        }
    }

    /// Returns the path, when the package is read from its directory.
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Url { .. } => None,
            Self::Path { path, .. } => Some(path),
        }
    }

    /// Returns the hash without its `b3:` prefix, which names the tree of
    /// the package in the cache, when the package was downloaded and its
    /// hash is `b3:` and 64 lowercase hex digits, as it is for every lock
    /// that [`Lock::parse`] read.
    pub fn tree_hex(&self) -> Option<&str> {
        match self {
            Self::Url { hash, .. } => tree_hex(hash),
            Self::Path { .. } => None,
        }
    }
}

/// Returns the 64 lowercase hex digits of a `b3:` tree hash, or [`None`]
/// when `hash` is not one.
fn tree_hex(hash: &str) -> Option<&str> {
    hash.strip_prefix("b3:").filter(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

/// The JSON of one entry, read before it is known whether the package was
/// downloaded or named by path.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryFile {
    version: String,
    /// The URL, when the package was downloaded.
    url: Option<String>,
    /// The path, when the package is read from its directory.
    path: Option<String>,
    /// The tree hash, when the package was downloaded.
    hash: Option<String>,
}

impl<'de> Deserialize<'de> for LockEntry {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let file = EntryFile::deserialize(deserializer)?;
        match (file.url, file.path, file.hash) {
            (Some(url), None, Some(hash)) => Ok(Self::Url {
                version: file.version,
                url,
                hash,
            }),
            (None, Some(path), None) => Ok(Self::Path {
                version: file.version,
                path,
            }),
            (Some(_), Some(_), _) => {
                Err(D::Error::custom("a package has both a `url` and a `path`"))
            }
            (None, None, _) => Err(D::Error::custom(
                "a package has neither a `url` nor a `path`",
            )),
            (Some(_), None, None) => Err(D::Error::custom("a package with a `url` has no `hash`")),
            (None, Some(_), Some(_)) => {
                Err(D::Error::custom("a package with a `path` has a `hash`"))
            }
        }
    }
}

/// The lock of a root: every package of the program, by dependency name.
/// [`Lock::parse`] checks every entry, and a host that fills `packages`
/// itself keeps every hash `b3:` and 64 lowercase hex digits.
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

    impl<'de> Visitor<'de> for Entries {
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
            if matches!(&entry, LockEntry::Url { hash, .. } if tree_hex(hash).is_none()) {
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
            let json = match entry {
                LockEntry::Url { version, url, hash } => serde_json::json!({
                    "hash": hash,
                    "url": url,
                    "version": version,
                }),
                LockEntry::Path { version, path } => {
                    serde_json::json!({ "path": path, "version": version })
                }
            };
            packages.insert(name.clone(), json);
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
