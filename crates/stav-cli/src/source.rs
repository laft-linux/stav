//! Reading bounded source text from files and standard input.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use stav::MAX_SOURCE_LEN;

use crate::read_error;

/// The units of a size, the largest last.
const UNITS: [(&str, usize); 3] = [("KiB", 1 << 10), ("MiB", 1 << 20), ("GiB", 1 << 30)];

/// Writes a size as [`parse_size`] reads it, with a space before the largest
/// unit that gives a whole number.
fn show_size(bytes: usize) -> String {
    let whole = |unit: usize| bytes > 0 && bytes.is_multiple_of(unit);
    match UNITS.into_iter().rev().find(|(_, unit)| whole(*unit)) {
        Some((name, unit)) => format!("{} {name}", bytes / unit),
        None => format!("{bytes} bytes"),
    }
}

/// Parses the size that an option gives: a number of bytes, or a whole number
/// directly before `KiB`, `MiB` or `GiB`. A larger size than a host can have as
/// its limit gives that limit, so that no read goes on for longer.
pub(crate) fn parse_size(text: &str) -> Result<usize, String> {
    let (number, unit) = UNITS
        .into_iter()
        .find_map(|(name, unit)| Some((text.strip_suffix(name)?, unit)))
        .unwrap_or((text, 1));
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(
            "expected a number of bytes, or a number with the unit KiB, MiB or GiB, such as 16MiB"
                .to_owned(),
        );
    }
    number
        .parse::<usize>()
        .ok()
        .and_then(|number| number.checked_mul(unit))
        .map(|size| size.min(stav::MAX_SOURCE_LIMIT))
        .ok_or_else(|| "the size is too large".to_owned())
}

/// Identifies the entry supplying a reserved role, keeping disk lookup failures
/// alongside errors inspecting the link chain.
pub(crate) fn reserved_path(path: &Path) -> io::Result<Option<PathBuf>> {
    stav::packages::reserved_path_on_disk(path).or_else(|error| {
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
    stav::packages::file_link_paths(path).find(|hop| {
        (hop.ends_with("stav.pkg") || hop.ends_with(stav::lock::LEGACY_FILE_NAME))
            && hop.symlink_metadata().is_ok()
    })
}

/// Verifies the selected document. Returns false after reporting a legacy lock.
///
/// # Errors
///
/// Returns a lookup error, legacy manifest guidance or a diagnostic write error.
pub(crate) fn verify_document(
    path: &Path,
    role: &Path,
    emitter: &crate::report::Emitter,
) -> io::Result<bool> {
    if role.ends_with(stav::lock::LEGACY_FILE_NAME) {
        let cached = crate::cache::Cache::discover()
            .is_ok_and(|cache| stav::packages::in_package_cache(path, &cache.pkgs()));
        let help = if cached {
            "work in a local copy with the intended JSON in an independent regular `stav.lock` and `stav.lock.stav` unused, then run `stav fetch`".to_owned()
        } else {
            stav::packages::legacy_lock_help(role)
        };
        let mut diagnostic = stav::Diagnostic::error(
            "E0723",
            stav::Span { start: 0, end: 0 },
            format!("`{}` is a legacy package lock", path.display()),
        )
        .with_help(help);
        if let Err(cause) = path.metadata() {
            diagnostic = diagnostic.with_note(read_error(path, &cause).to_string());
        }
        if path != role {
            diagnostic =
                diagnostic.with_note(format!("the selected file refers to `{}`", role.display()));
        }
        emitter.diagnostic(&diagnostic)?;
        return Ok(false);
    }
    if role.ends_with("stav.pkg") {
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
    Ok(true)
}

/// Reads a regular source file, including a package manifest read as data.
pub(crate) fn read_file(path: &Path) -> io::Result<String> {
    read_file_as(path, path)
}

/// Reads the resolved file at `path` and reports errors under its selected name.
pub(crate) fn read_file_as(path: &Path, selected: &Path) -> io::Result<String> {
    read_regular_file(path, MAX_SOURCE_LEN).map_err(|error| error.at(selected))
}

/// The reason a bounded source read failed, before the command adds its diagnostic.
pub(crate) enum SourceError {
    /// The filesystem or reader reported an error.
    Io(io::Error),
    /// The selected entry is not a regular file.
    NotFile,
    /// The source has more bytes than this limit.
    TooLarge(usize),
    /// The source contains an invalid UTF-8 sequence.
    InvalidUtf8,
}

impl From<io::Error> for SourceError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl SourceError {
    /// Returns the error of a command that cannot read `path`.
    pub(crate) fn at(self, path: &Path) -> io::Error {
        match self {
            Self::Io(error) => read_error(path, &error),
            Self::NotFile => read_error(path, &io::Error::other("expected a regular file")),
            Self::TooLarge(limit) => io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!(
                    "cannot read `{}`: it is larger than {}",
                    path.display(),
                    show_size(limit)
                ),
            ),
            Self::InvalidUtf8 => io::Error::new(
                io::ErrorKind::InvalidData,
                format!("cannot read `{}`: not valid UTF-8", path.display()),
            ),
        }
    }
}

/// Reads UTF-8 source of at most `max_len` bytes from a regular file.
///
/// # Errors
///
/// Reports filesystem errors, non-files, oversized sources and invalid UTF-8.
pub(crate) fn read_regular_file(path: &Path, max_len: usize) -> Result<String, SourceError> {
    let validate = |metadata: fs::Metadata| {
        if !metadata.is_file() {
            return Err(SourceError::NotFile);
        }
        if metadata.len() > max_len as u64 {
            return Err(SourceError::TooLarge(max_len));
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
    let metadata = file.metadata()?;
    let len = metadata.len();
    validate(metadata)?;
    read_sized(file, usize::try_from(len).unwrap_or(max_len), max_len)
}

/// Reads the source text of `path` from `reader`, refusing text of more than
/// `max_len` bytes.
pub(crate) fn read_stream(reader: impl Read, path: &Path, max_len: usize) -> io::Result<String> {
    read_bounded(reader, max_len).map_err(|error| error.at(path))
}

/// Reads UTF-8 source of at most `max_len` bytes.
///
/// # Errors
///
/// Reports errors of the reader, oversized sources and invalid UTF-8.
pub(crate) fn read_bounded(reader: impl Read, max_len: usize) -> Result<String, SourceError> {
    read_sized(reader, 0, max_len)
}

/// Reads as [`read_bounded`] does, into a buffer for the `expected` bytes.
fn read_sized(reader: impl Read, expected: usize, max_len: usize) -> Result<String, SourceError> {
    let mut bytes = Vec::with_capacity(expected.min(max_len) + 1);
    reader
        .take((max_len as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > max_len {
        return Err(SourceError::TooLarge(max_len));
    }
    String::from_utf8(bytes).map_err(|_| SourceError::InvalidUtf8)
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
