//! The Stav cache, where `fetch` stores the packages a root locks.

use std::fs::{self, File};
use std::io;
use std::path::PathBuf;

use stav::{PackageError, Packages};

/// The packages in the cache.
pub(crate) struct Cache {
    base: PathBuf,
}

impl Cache {
    /// Returns the cache whose directory is `base`.
    #[cfg(test)]
    pub(crate) fn at(base: PathBuf) -> Self {
        Self { base }
    }

    /// Returns the cache under `$XDG_CACHE_HOME/stav`, or `~/.cache/stav`
    /// when that variable is unset or empty.
    ///
    /// # Errors
    ///
    /// Returns a message when no absolute directory names the cache.
    pub(crate) fn discover() -> Result<Self, String> {
        let base = std::env::var_os("XDG_CACHE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map(|home| PathBuf::from(home).join(".cache"))
            })
            .filter(|base| base.is_absolute())
            .ok_or_else(|| {
                "there is no cache directory: set XDG_CACHE_HOME or HOME to an absolute path"
                    .to_owned()
            })?;
        Ok(Self {
            base: base.join("stav"),
        })
    }

    /// The directory that holds a directory per package, named by its tree
    /// hash.
    pub(crate) fn pkgs(&self) -> PathBuf {
        self.base.join("pkgs")
    }

    /// The directory of the staging directories of the fetches that run.
    pub(crate) fn tmp(&self) -> PathBuf {
        self.base.join("tmp")
    }

    /// The directory of the package with the tree `hash`.
    pub(crate) fn tree(&self, hash: &str) -> PathBuf {
        self.pkgs().join(format!("b3-{hash}"))
    }

    /// Removes the staging directories whose lock no running fetch holds.
    pub(crate) fn clean_tmp(&self) -> Result<(), io::Error> {
        let Ok(entries) = fs::read_dir(self.tmp()) else {
            return Ok(());
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Ok(file) = File::open(path.join(".lock")) else {
                continue;
            };
            let Ok(_guard) = lock_file(file, true) else {
                continue;
            };
            let _ = fs::remove_dir_all(&path);
        }
        Ok(())
    }
}

/// Why the packages of a root cannot be loaded.
pub(crate) enum PackagesError {
    /// The manifest, the lock or a package is unusable.
    Package(PackageError),
    /// There is no cache directory.
    Cache(String),
}

/// Loads the packages of the root whose import root is `dir`, from its
/// lock and the cache. Returns `None` when the root has no `stav.pkg`.
pub(crate) fn packages(dir: &std::path::Path) -> Result<Option<Packages>, PackagesError> {
    if !dir.join("stav.pkg").is_file() {
        return Ok(None);
    }
    let cache = Cache::discover().map_err(PackagesError::Cache)?;
    Packages::from_lock(dir, cache.pkgs())
        .map(Some)
        .map_err(PackagesError::Package)
}

#[cfg(unix)]
pub(crate) fn lock_file(
    file: File,
    nonblocking: bool,
) -> Result<nix::fcntl::Flock<File>, io::Error> {
    let arg = if nonblocking {
        nix::fcntl::FlockArg::LockExclusiveNonblock
    } else {
        nix::fcntl::FlockArg::LockExclusive
    };
    nix::fcntl::Flock::lock(file, arg).map_err(|(_, error)| io::Error::from(error))
}

#[cfg(not(unix))]
pub(crate) fn lock_file(file: File, _nonblocking: bool) -> Result<File, io::Error> {
    Ok(file)
}
