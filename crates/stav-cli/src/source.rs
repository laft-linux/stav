//! Reading bounded source text from files and standard input.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use stav::MAX_SOURCE_LEN;

use crate::read_error;

/// Identifies the entry supplying a manifest role, keeping disk lookup failures
/// alongside errors inspecting the link chain.
pub(crate) fn manifest_path(path: &Path) -> io::Result<Option<PathBuf>> {
    stav::packages::manifest_path_on_disk(path).or_else(|error| {
        let Err(cause) = path.metadata() else {
            return Err(error);
        };
        // A target lookup can fail after inspection reached the old name.
        // Keep that entry for confinement and verified migration guidance.
        if error.kind() == cause.kind()
            && let Some(legacy) = legacy_link(path)
        {
            return Ok(Some(legacy));
        }
        Err(io::Error::new(
            cause.kind(),
            format!("{}. {error}", read_error(path, &cause)),
        ))
    })
}

/// Finds a legacy entry on the inspected portion of an unresolved file link chain.
pub(crate) fn legacy_link(path: &Path) -> Option<PathBuf> {
    stav::packages::file_link_paths(path)
        .find(|hop| hop.ends_with("stav.pkg") && hop.symlink_metadata().is_ok())
}

/// Classifies the entry before any source read and reports a legacy manifest.
pub(crate) fn is_manifest(path: &Path) -> io::Result<bool> {
    let Some(manifest) = manifest_path(path)? else {
        return Ok(false);
    };
    verify_manifest(path, &manifest)?;
    Ok(true)
}

/// Requires a manifest selected on disk to exist and reports legacy migration obstacles.
pub(crate) fn verify_manifest(path: &Path, role: &Path) -> io::Result<()> {
    if !stav::manifest::is_manifest(role) {
        let guidance = role
            .parent()
            .and_then(|dir| crate::cache::legacy_manifest(dir, Some(path)));
        if let Some(reason) = guidance {
            return Err(io::Error::other(if path == role {
                reason
            } else {
                format!("selected `{}`: {reason}", path.display())
            }));
        }
        return Err(read_error(
            path,
            &path
                .metadata()
                .err()
                .unwrap_or(io::ErrorKind::NotFound.into()),
        ));
    }
    path.metadata().map_err(|error| read_error(path, &error))?;
    Ok(())
}

/// Reads a regular source file, including a package manifest read as data.
pub(crate) fn read_file(path: &Path) -> io::Result<String> {
    read_file_as(path, path)
}

/// Reads the resolved file at `path` and reports errors under its selected name.
pub(crate) fn read_file_as(path: &Path, selected: &Path) -> io::Result<String> {
    read_regular_file(path).map_err(|error| error.at(selected))
}

/// The reason a bounded source read failed, before the command adds its diagnostic.
pub(crate) enum SourceError {
    /// The filesystem or reader reported an error.
    Io(io::Error),
    /// The selected entry is not a regular file.
    NotFile,
    /// The source exceeds the checker's byte limit.
    TooLarge,
    /// The source contains an invalid UTF-8 sequence.
    InvalidUtf8,
}

impl From<io::Error> for SourceError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl SourceError {
    fn at(self, path: &Path) -> io::Error {
        match self {
            Self::Io(error) => read_error(path, &error),
            Self::NotFile => read_error(path, &io::Error::other("expected a regular file")),
            Self::TooLarge => io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!(
                    "cannot read `{}`: it is larger than {} MiB",
                    path.display(),
                    MAX_SOURCE_LEN >> 20
                ),
            ),
            Self::InvalidUtf8 => io::Error::new(
                io::ErrorKind::InvalidData,
                format!("cannot read `{}`: not valid UTF-8", path.display()),
            ),
        }
    }
}

/// Reads bounded UTF-8 source from a regular file.
///
/// # Errors
///
/// Reports filesystem errors, non-files, oversized sources and invalid UTF-8.
pub(crate) fn read_regular_file(path: &Path) -> Result<String, SourceError> {
    let validate = |metadata: fs::Metadata| {
        if !metadata.is_file() {
            return Err(SourceError::NotFile);
        }
        if metadata.len() > MAX_SOURCE_LEN as u64 {
            return Err(SourceError::TooLarge);
        }
        Ok(())
    };
    validate(fs::metadata(path)?)?;
    let mut options = File::options();
    options.read(true);
    // Opening must still return if a FIFO replaces the file after the metadata check.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        nix::fcntl::OFlag::O_NONBLOCK.bits(),
    );
    let file = options.open(path)?;
    validate(file.metadata()?)?;
    read_bounded(file)
}

/// Reads the source text of `path` from `reader`, refusing text longer
/// than the checker accepts.
pub(crate) fn read_stream(reader: impl Read, path: &Path) -> io::Result<String> {
    read_bounded(reader).map_err(|error| error.at(path))
}

fn read_bounded(reader: impl Read) -> Result<String, SourceError> {
    let mut bytes = Vec::new();
    reader
        .take(MAX_SOURCE_LEN as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SOURCE_LEN {
        return Err(SourceError::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| SourceError::InvalidUtf8)
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
