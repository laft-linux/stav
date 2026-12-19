//! Reading source files from disk, confined to their import roots.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use stav::packages::{exact_entry_metadata, relative_to_directory, resolve_module_source};
use stav::{ImportRoot, LoadError, Loader, MAX_SOURCE_LEN, RelPath};

/// A [`Loader`] that reads files from disk.
///
/// A file is read only when it is a regular file and its real path, with
/// every symbolic link resolved, lies inside the real path of its import
/// root, and no `.git` or `.jj` directory below the root holds it. An
/// import root with an empty path is the current directory.
#[derive(Debug, Clone, Default)]
pub struct DiskLoader {
    /// The directory that serves `std/<name>` from `<name>.stav`, under
    /// the same confinement as an import root. Without it there are no
    /// standard modules.
    pub std_dir: Option<PathBuf>,
}

impl DiskLoader {
    /// Returns metadata for a path under the import root, following confined
    /// symbolic links. With no relative path, returns metadata for the root.
    ///
    /// # Errors
    ///
    /// Returns a load error if the path cannot be resolved, leaves the root,
    /// lies inside version control data, or its metadata cannot be read.
    pub fn metadata(root: &ImportRoot, rel: Option<&RelPath>) -> Result<fs::Metadata, LoadError> {
        confined(root.path(), rel.map(RelPath::to_path))?
            .metadata()
            .map_err(load_error)
    }

    /// Tests for a confined regular file or an open buffer for a missing
    /// file in a confined directory. A dangling link cannot supply a marker.
    pub fn is_file_with_buffer(
        root: &ImportRoot,
        rel: &RelPath,
        has_buffer: impl FnOnce(&Path) -> bool,
    ) -> bool {
        let Ok(base) = canonical_root(root.path()) else {
            return false;
        };
        let requested = base.join(rel.to_path());
        match confined_entry(&base, &requested) {
            Ok(real) => real.is_file(),
            Err(LoadError::NotFound) => {
                requested
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                    && requested.parent().is_some_and(|parent| {
                        confined_entry(&base, parent).is_ok_and(|real| real.is_dir())
                    })
                    && has_buffer(&requested)
            }
            Err(_) => false,
        }
    }

    /// Reads program source, preferring an open buffer at the selected path.
    /// A buffer can also supply a missing file with an existing, confined parent.
    ///
    /// # Errors
    ///
    /// Returns a load error for a reserved, inaccessible, unconfined or oversized
    /// source, or when neither the buffer nor the file supplies text.
    pub fn read_with_buffer<'a>(
        root: &ImportRoot,
        rel: &RelPath,
        buffer: impl FnOnce(&Path) -> Option<&'a str>,
    ) -> Result<String, LoadError> {
        read(&canonical_root(root.path())?, rel, buffer)
    }
}

impl Loader for DiskLoader {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.read_std_module(name).ok()
    }

    fn read_std_module(&self, name: &str) -> Result<Cow<'static, str>, LoadError> {
        let dir = self.std_dir.as_deref().ok_or(LoadError::NotFound)?;
        let rel = RelPath::new(format!("{name}.stav")).ok_or(LoadError::NotFound)?;
        let base = canonical_root(dir)?;
        read(&base, &rel, |_| None).map(Cow::Owned)
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        Self::read_with_buffer(root, rel, |_| None)
    }

    fn read_label_source(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.read(root, rel)
    }

    fn is_file(&self, root: &ImportRoot, rel: &RelPath) -> bool {
        Self::metadata(root, Some(rel)).is_ok_and(|metadata| metadata.is_file())
    }

    fn list(&self, root: &ImportRoot, dir: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        let real = confined(root.path(), dir.map(RelPath::to_path))?;
        if !fs::metadata(&real).map_err(load_error)?.is_dir() {
            return Err(LoadError::Other("not a directory".to_owned()));
        }
        let mut names = Vec::new();
        for entry in fs::read_dir(&real).map_err(load_error)? {
            if let Some(name) = entry.map_err(load_error)?.file_name().to_str() {
                names.push(name.to_owned());
            }
        }
        names.sort_unstable();
        Ok(names)
    }
}

/// Returns the portion of an absolute path below its absolute import root,
/// using the stored spelling where available. The root itself gives an empty
/// path. Links keep their own names so callers can check each side of a link.
///
/// # Errors
///
/// Returns [`LoadError::OutsideRoot`] for a path outside the root, a relative
/// argument or a parent step. A path under `.git` or `.jj` gives a load error.
pub fn relative_to_root(path: &Path, root: &Path) -> Result<PathBuf, LoadError> {
    let relative = relative_to_directory(path, root).ok_or(LoadError::OutsideRoot)?;
    let mut prefix: PathBuf = path.components().take(root.components().count()).collect();
    for part in relative.iter() {
        prefix.push(part);
        for reserved in [".git", ".jj"] {
            if part == reserved
                || (part.eq_ignore_ascii_case(reserved)
                    && exact_entry_metadata(&prefix)
                        .is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
                    && prefix.with_file_name(reserved).symlink_metadata().is_ok())
            {
                return Err(LoadError::Other(
                    "a file inside `.git` or `.jj` is never read".to_owned(),
                ));
            }
        }
    }
    Ok(relative)
}

/// Returns the real path of `rel` inside the import root `root`, or of the
/// root itself without `rel`, refusing a path whose real path leaves the
/// root or lies inside `.git` or `.jj`.
fn confined(root: &Path, rel: Option<PathBuf>) -> Result<PathBuf, LoadError> {
    let base = canonical_root(root)?;
    let Some(rel) = rel else { return Ok(base) };
    confined_entry(&base, &base.join(rel))
}

fn confined_entry(base: &Path, requested: &Path) -> Result<PathBuf, LoadError> {
    relative_to_root(requested, base)?;
    let real = fs::canonicalize(requested).map_err(load_error)?;
    if real != requested {
        relative_to_root(&real, base)?;
    }
    Ok(real)
}

fn canonical_root(root: &Path) -> Result<PathBuf, LoadError> {
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    fs::canonicalize(root).map_err(load_error)
}

fn read<'a>(
    base: &Path,
    rel: &RelPath,
    buffer: impl FnOnce(&Path) -> Option<&'a str>,
) -> Result<String, LoadError> {
    let requested = base.join(rel.to_path());
    relative_to_root(&requested, base)?;
    let mut text = None;
    let real = resolve_module_source(
        &requested,
        |real| relative_to_root(real, base).map(|_| ()),
        || {
            text = buffer(&requested);
            text.is_some()
        },
    );
    let real = match real {
        Err(LoadError::NotFound) => return buffer_text(text.ok_or(LoadError::NotFound)?),
        other => other?,
    };
    let metadata = fs::metadata(&real).map_err(load_error)?;
    if !metadata.is_file() {
        return Err(LoadError::NotAFile);
    }
    if let Some(text) = text {
        return buffer_text(text);
    }
    if metadata.len() > MAX_SOURCE_LEN as u64 {
        return Err(LoadError::TooLarge);
    }
    let mut bytes = Vec::new();
    File::open(&real)
        .and_then(|file| file.take(MAX_SOURCE_LEN as u64 + 1).read_to_end(&mut bytes))
        .map_err(load_error)?;
    if bytes.len() > MAX_SOURCE_LEN {
        return Err(LoadError::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| LoadError::Other("not valid UTF-8".to_owned()))
}

fn buffer_text(text: &str) -> Result<String, LoadError> {
    if text.len() > MAX_SOURCE_LEN {
        Err(LoadError::TooLarge)
    } else {
        Ok(text.to_owned())
    }
}

fn load_error(error: io::Error) -> LoadError {
    match error.kind() {
        io::ErrorKind::NotFound => LoadError::NotFound,
        kind => LoadError::Other(kind.to_string()),
    }
}

#[cfg(test)]
#[path = "loader_tests.rs"]
mod tests;
