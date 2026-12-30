//! The entry file of a program, which a command reads once.

use std::borrow::Cow;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use stav::{ImportRoot, LoadError, Loader, MAX_SOURCE_LEN, RelPath, RootSpec};
use stav_caps::loader::relative_to_root;
use stav_caps::{DiskLoader, Looked, ReportingLoader};
use stav_lsp::interface::normalize;

use crate::read_error;
use crate::source::{SourceError, read_bounded, read_regular_file};
use crate::watch::Asked;

/// The name of standard input in diagnostics and in lists of files.
pub(crate) const STDIN_NAME: &str = "<stdin>";

/// The text of an entry file or of standard input.
#[derive(Clone)]
pub(crate) struct Entry {
    /// The path as it was given, or [`STDIN_NAME`].
    pub(crate) path: PathBuf,
    /// The text, or why the checker refuses the file.
    text: Result<Arc<String>, LoadError>,
    /// Whether the text came from standard input.
    pub(crate) stdin: bool,
    /// The largest size in bytes of this and every other file of the program.
    pub(crate) max_len: usize,
    /// The paths that the program asks for.
    pub(crate) asked: Asked,
}

impl Entry {
    /// Reads at most `max_len` bytes of the file at `path`.
    ///
    /// # Errors
    ///
    /// Returns an error when the file cannot be read or is not UTF-8. A file
    /// that is too large or not regular is no error here, because the checker
    /// reports it.
    pub(crate) fn read(path: &Path, max_len: usize) -> io::Result<Self> {
        let text = match read_regular_file(path, max_len) {
            Err(SourceError::NotFile) if path.is_dir() => {
                return Err(read_error(path, &io::ErrorKind::IsADirectory.into()));
            }
            text => text,
        };
        Self::new(path, text, false, max_len)
    }

    /// Reads at most `max_len` bytes of standard input.
    ///
    /// # Errors
    ///
    /// Returns an error when the stream cannot be read or is not UTF-8.
    pub(crate) fn stdin(max_len: usize) -> io::Result<Self> {
        let text = read_bounded(io::stdin(), max_len);
        Self::new(Path::new(STDIN_NAME), text, true, max_len)
    }

    fn new(
        path: &Path,
        text: Result<String, SourceError>,
        stdin: bool,
        max_len: usize,
    ) -> io::Result<Self> {
        let text = match text {
            Ok(text) => Ok(Arc::new(text)),
            Err(SourceError::TooLarge(_)) => Err(LoadError::TooLarge),
            Err(SourceError::NotFile) => Err(LoadError::NotAFile),
            Err(SourceError::InvalidUtf8) => {
                return Err(read_error(path, &io::ErrorKind::InvalidData.into()));
            }
            Err(SourceError::Io(error)) => return Err(read_error(path, &error)),
        };
        Ok(Self {
            path: path.to_owned(),
            text,
            stdin,
            max_len,
            asked: Asked::default(),
        })
    }

    /// Returns the text, or `None` when the checker refuses the file.
    pub(crate) fn text(&self) -> Option<&str> {
        self.text.as_ref().ok().map(|text| text.as_str())
    }

    /// Adds the entry to `root`, which names it `path`. Diagnostics name
    /// standard input the same way wherever the import root is.
    pub(crate) fn add_to(&self, root: &mut RootSpec, path: PathBuf) {
        if self.stdin {
            root.entry_display_paths
                .insert(path.clone(), self.path.clone());
        }
        root.entries.push(path);
    }

    /// Returns a loader that serves the entry from its text and every other
    /// file from disk, and adds each path to [`Entry::asked`]. `path` is the
    /// entry as the root names it.
    pub(crate) fn loader(&self, path: &Path, std_dir: Option<PathBuf>) -> impl Loader + use<> {
        let asked = self.asked.clone();
        let loader = EntryLoader {
            path: normalize(&crate::run::stored_entry(path)),
            entry: self.clone(),
            disk: DiskLoader {
                std_dir: std_dir.clone(),
            },
        };
        ReportingLoader::new(loader, std_dir, move |looked: Looked<'_>| {
            asked.add(looked.path());
        })
    }
}

/// The loader inside that of [`Entry::loader`].
struct EntryLoader {
    path: PathBuf,
    entry: Entry,
    disk: DiskLoader,
}

impl Loader for EntryLoader {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.disk.std_module(name)
    }

    fn read_std_module(&self, name: &str) -> Result<Cow<'static, str>, LoadError> {
        self.disk.read_std_module(name)
    }

    fn read_std_module_within(
        &self,
        name: &str,
        max_len: usize,
    ) -> Result<Cow<'static, str>, LoadError> {
        self.disk.read_std_module_within(name, max_len)
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.read_within(root, rel, MAX_SOURCE_LEN)
    }

    fn read_within(
        &self,
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        let path = root.path().join(rel.to_path());
        // The last name of a relative path is no `.` or `..`, so another name
        // is another file.
        let name = rel.as_str().rsplit('/').next();
        let named = self.path.file_name().and_then(|own| own.to_str());
        if named.is_some() && named != name || normalize(&path) != self.path {
            return self.disk.read_within(root, rel, max_len);
        }
        if self.entry.stdin {
            // A file on disk with the name of standard input decides nothing.
            let base = std::fs::canonicalize(root.path().join("."))
                .map_err(|error| LoadError::Other(error.to_string()))?;
            relative_to_root(&base.join(rel.to_path()), &base)?;
            return self.entry.text.clone().map(|text| text.to_string());
        }
        // The disk still decides whether the import root holds the file.
        let disk = |text| DiskLoader::read_with_buffer_within(root, rel, max_len, |_| text);
        match &self.entry.text {
            Ok(text) => disk(Some(text)),
            Err(refused) => disk(None).and(Err(refused.clone())),
        }
    }

    fn read_label_source(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.disk.read_label_source(root, rel)
    }

    fn read_label_source_within(
        &self,
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        self.disk.read_label_source_within(root, rel, max_len)
    }

    fn is_file(&self, root: &ImportRoot, rel: &RelPath) -> bool {
        self.disk.is_file(root, rel)
    }

    fn list(&self, root: &ImportRoot, dir: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        self.disk.list(root, dir)
    }
}
