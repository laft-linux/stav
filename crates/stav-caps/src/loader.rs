//! Reading source files from disk, confined to their import roots.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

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

impl Loader for DiskLoader {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        let dir = self.std_dir.as_deref()?;
        let rel = RelPath::new(format!("{name}.stav"))?;
        read(dir, &rel).ok().map(Cow::Owned)
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        read(root.path(), rel)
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

/// Returns the real path of `rel` inside the import root `root`, or of the
/// root itself without `rel`, refusing a path whose real path leaves the
/// root or lies inside `.git` or `.jj`.
fn confined(root: &Path, rel: Option<PathBuf>) -> Result<PathBuf, LoadError> {
    let root = if root.as_os_str().is_empty() {
        Path::new(".")
    } else {
        root
    };
    let base = fs::canonicalize(root).map_err(load_error)?;
    let real = match rel {
        Some(rel) => fs::canonicalize(base.join(rel)).map_err(load_error)?,
        None => base.clone(),
    };
    if !real.starts_with(&base) {
        return Err(LoadError::OutsideRoot);
    }
    let in_vcs = real
        .strip_prefix(&base)
        .into_iter()
        .flat_map(Path::components)
        .any(|part| matches!(part.as_os_str().to_str(), Some(".git" | ".jj")));
    if in_vcs {
        return Err(LoadError::Other(
            "a file inside `.git` or `.jj` is never read".to_owned(),
        ));
    }
    Ok(real)
}

fn read(root: &Path, rel: &RelPath) -> Result<String, LoadError> {
    let real = confined(root, Some(rel.to_path()))?;
    let metadata = fs::metadata(&real).map_err(load_error)?;
    if !metadata.is_file() {
        return Err(LoadError::NotAFile);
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

fn load_error(error: io::Error) -> LoadError {
    match error.kind() {
        io::ErrorKind::NotFound => LoadError::NotFound,
        kind => LoadError::Other(kind.to_string()),
    }
}

#[cfg(test)]
#[path = "loader_tests.rs"]
mod tests;
