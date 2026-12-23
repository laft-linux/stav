//! The Stav cache, where `fetch` stores the packages a root locks.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use stav::packages::{exact_entry_metadata, read_entry_metadata};
use stav::{PackageError, Packages};

use crate::watch::Asked;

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

/// Whether the directory has a manifest, including a dangling symlink.
pub(crate) fn has_manifest(dir: &Path) -> io::Result<bool> {
    let path = dir.join(stav::manifest::FILE_NAME);
    read_entry_metadata(&path, false)
        .map(|entry| entry.is_some())
        .map_err(|error| crate::read_error(&path, &error))
}

/// Guidance for preserving a manifest that may depend on the legacy name.
pub(crate) const MANIFEST_CONFLICT_HELP: &str = "Preserve the contents of both entries and any symbolic link targets. Before removing the legacy name, make sure the intended manifest works as `stav.pkg.stav` independently of `stav.pkg`. Then run `stav fetch` again";

/// Returns migration guidance for a directory that holds the legacy manifest.
/// When a file was selected through an alias, its full path determines whether
/// the target can be reached.
pub(crate) fn legacy_manifest(dir: &Path, selected: Option<&Path>) -> Option<String> {
    match check_legacy_migration(dir, selected, Cache::discover().ok().as_ref()) {
        Ok(LegacyManifest::Absent) => None,
        Ok(LegacyManifest::Migratable) => Some(format!(
            "{}. {}",
            legacy_rename(&dir.join("stav.pkg")),
            stav_caps::LEGACY_MANIFEST_HELP
        )),
        Ok(LegacyManifest::Blocked(reason)) => Some(reason),
        Err(error) => Some(error.to_string()),
    }
}

/// The legacy entry that a local migration would select.
pub(crate) enum LegacyManifest {
    /// The directory has no entry with the legacy name.
    Absent,
    /// The verified source is a regular file or a link to one, and the destination is free.
    Migratable,
    /// Migration is forbidden in the cache or requires resolving a local obstacle.
    Blocked(String),
}

/// Checks the selected target, the stored legacy name and the destination before migration.
/// Supply the cache unless the caller has already ruled out a cached directory.
///
/// # Errors
///
/// Returns the selected paths and causes of failed filesystem lookups.
pub(crate) fn check_legacy_migration(
    dir: &Path,
    selected: Option<&Path>,
    cache: Option<&Cache>,
) -> io::Result<LegacyManifest> {
    let old = dir.join("stav.pkg");
    let selected = selected.unwrap_or(&old);
    let (entry, verification) = match exact_entry_metadata(&old) {
        Ok(entry) => (entry, None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(LegacyManifest::Absent),
        Err(error) => {
            let entry = old
                .symlink_metadata()
                .map_err(|lookup| crate::read_error(&old, &lookup))?;
            (entry, Some(error))
        }
    };
    let target = selected.metadata();
    let source_error = match &target {
        Ok(target) if target.is_file() => None,
        Ok(_) => Some(crate::read_error(
            selected,
            &io::Error::other("expected a regular file"),
        )),
        Err(error) => Some(crate::read_error(selected, error)),
    };
    let cached =
        cache.is_some_and(|cache| stav_caps::in_package_cache(&dir.join("."), &cache.pkgs()));
    let reason = || {
        let name = match &verification {
            Some(error) => {
                let failure = crate::io_error("verify the stored name of", &old, error);
                if cached {
                    failure.to_string()
                } else {
                    format!(
                        "{failure}. Verify the stored name is exactly `stav.pkg` and that `stav.pkg.stav` is unused before migrating"
                    )
                }
            }
            None => legacy_rename(&old),
        };
        match &source_error {
            Some(error) => format!("{error}. {name}"),
            None => name,
        }
    };
    if cached {
        return Ok(LegacyManifest::Blocked(format!(
            "{}. cannot migrate a cached package. Verify the manifest name in the package source and publish a new archive with `stav.pkg.stav`",
            reason()
        )));
    }
    let destination = dir.join(stav::manifest::FILE_NAME);
    match destination.symlink_metadata() {
        Ok(_) => {
            return Ok(LegacyManifest::Blocked(format!(
                "{}. `{}` is occupied. {MANIFEST_CONFLICT_HELP}",
                reason(),
                destination.display()
            )));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            let message = format!("{}. {}", reason(), crate::read_error(&destination, &error));
            return if verification.is_some() {
                Ok(LegacyManifest::Blocked(message))
            } else {
                Err(io::Error::new(error.kind(), message))
            };
        }
    }
    if verification.is_some() {
        return Ok(LegacyManifest::Blocked(reason()));
    }
    if let Some(error) = &source_error {
        let mut message = reason();
        match target {
            Ok(_) => message.push_str(". move this entry aside and create the package manifest"),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && entry.is_symlink()
                    && (selected == old || matches!(old.try_exists(), Ok(false))) =>
            {
                message.push_str(". repair the broken symbolic link before migrating the manifest");
            }
            Err(_) => {}
        }
        return Err(io::Error::new(error.kind(), message));
    }
    Ok(LegacyManifest::Migratable)
}

/// Names both manifest spellings using the selected legacy path.
pub(crate) fn legacy_rename(path: &Path) -> String {
    format!(
        "`{}` was renamed to `{}`",
        path.display(),
        stav::manifest::FILE_NAME
    )
}

/// Keeps the failed lookup and its cause alongside the verified rename.
pub(crate) fn legacy_read_error(old: &Path, path: &Path, error: &io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        format!("{}. {}", crate::read_error(path, error), legacy_rename(old)),
    )
}

/// Loads the packages of the root whose import root is `dir`, from its
/// lock and the cache, and adds the documents that it looks for to `asked`.
/// Returns `None` when the root has no `stav.pkg.stav`.
pub(crate) fn packages(dir: &Path, asked: &Asked) -> Result<Option<Packages>, PackagesError> {
    for name in [stav::manifest::FILE_NAME, "stav.pkg"] {
        asked.add(&dir.join(name));
    }
    if !has_manifest(dir).map_err(|error| PackagesError::Cache(error.to_string()))? {
        if let Some(message) = legacy_manifest(dir, None) {
            return Err(PackagesError::Cache(message));
        }
        return Ok(None);
    }
    let cache = Cache::discover().map_err(PackagesError::Cache)?;
    Packages::from_lock_with_documents(dir, cache.pkgs(), |path| {
        asked.add(path);
        None
    })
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
