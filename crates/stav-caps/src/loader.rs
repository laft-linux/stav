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
///
/// The checker gives it the size limit of the host with every file that it
/// reads, so a larger file never reaches the memory. [`Loader::read`] and
/// [`Loader::read_std_module`] alone read at most [`MAX_SOURCE_LEN`] bytes.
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

    /// Reads program source of at most [`MAX_SOURCE_LEN`] bytes, preferring an
    /// open buffer at the selected path. A buffer can also supply a missing
    /// file with an existing, confined parent.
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
        Self::read_with_buffer_within(root, rel, MAX_SOURCE_LEN, buffer)
    }

    /// Reads program source of at most `max_len` bytes, as
    /// [`DiskLoader::read_with_buffer`] does.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError::TooLarge`] for a source of more than `max_len`
    /// bytes, or any other error of [`DiskLoader::read_with_buffer`].
    pub fn read_with_buffer_within<'a>(
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
        buffer: impl FnOnce(&Path) -> Option<&'a str>,
    ) -> Result<String, LoadError> {
        let requested = root.path().join(rel.to_path());
        #[cfg(target_os = "linux")]
        if let Some((file, len)) = open_plain(&requested, rel) {
            // The kernel gives the current directory without links.
            let absolute = std::path::absolute(&requested).map_err(load_error)?;
            return match buffer(&absolute) {
                Some(text) => buffer_text(text, max_len),
                None => read_file(file, len, max_len),
            };
        }
        let resolved = requested.canonicalize();
        // No part of a path that resolves to itself is a link, so the root in
        // front of it is resolved too.
        match &resolved {
            Ok(real) if real.as_os_str() == requested.as_os_str() => {
                read(root.path(), &requested, resolved, max_len, buffer)
            }
            _ => read_below(&canonical_root(root.path())?, rel, max_len, buffer),
        }
    }
}

impl Loader for DiskLoader {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.read_std_module(name).ok()
    }

    fn read_std_module(&self, name: &str) -> Result<Cow<'static, str>, LoadError> {
        self.read_std_module_within(name, MAX_SOURCE_LEN)
    }

    fn read_std_module_within(
        &self,
        name: &str,
        max_len: usize,
    ) -> Result<Cow<'static, str>, LoadError> {
        let dir = self.std_dir.as_deref().ok_or(LoadError::NotFound)?;
        let rel = RelPath::new(format!("{name}.stav")).ok_or(LoadError::NotFound)?;
        let base = canonical_root(dir)?;
        read_below(&base, &rel, max_len, |_| None).map(Cow::Owned)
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
        #[cfg(target_os = "linux")]
        if let Some((file, len)) = open_plain(&root.path().join(rel.to_path()), rel) {
            return read_file(file, len, max_len);
        }
        Self::read_with_buffer_within(root, rel, max_len, |_| None)
    }

    fn read_label_source(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.read(root, rel)
    }

    fn read_label_source_within(
        &self,
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        self.read_within(root, rel, max_len)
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

/// A path that a [`ReportingLoader`] is about to look at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Looked<'a> {
    /// A file whose text or presence matters.
    File(&'a Path),
    /// A directory whose names matter.
    Directory(&'a Path),
}

impl<'a> Looked<'a> {
    /// Returns the path, whatever it names.
    pub fn path(self) -> &'a Path {
        match self {
            Self::File(path) | Self::Directory(path) => path,
        }
    }
}

/// A [`Loader`] that reports each path before another loader looks at it, for
/// a host that watches the files of a program.
///
/// A path is reported whether something is there or not, so the report of a
/// check that failed has the missing import too. It is reported each time it
/// is asked for, as the import root and the import name it, without resolving
/// links. The report comes first, so a host that then takes the state of the
/// path notices a change that happens during the check.
///
/// The files of packages, which the checker reads without a loader, are
/// reported as well. What the host itself looks for, such as the entry file
/// or the documents of a package, is not.
///
/// # Examples
///
/// ```
/// use std::cell::RefCell;
/// use std::path::{Path, PathBuf};
/// use std::rc::Rc;
///
/// use stav::{Host, ImportRoot, MemoryLoader, RootSpec};
/// use stav_caps::loader::{Looked, ReportingLoader};
///
/// let source = "import \"./missing.stav\" as missing\nstruct Root {}\n";
/// let paths = Rc::new(RefCell::new(Vec::<PathBuf>::new()));
/// let seen = Rc::clone(&paths);
/// let loader = MemoryLoader::new().with_file("app/main.stav", source);
/// let report = move |looked: Looked<'_>| seen.borrow_mut().push(looked.path().to_owned());
/// let host = Host::new(ReportingLoader::new(loader, None, report));
/// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
/// assert!(stav::check(&host, &root).is_err());
/// assert!(paths.borrow().iter().any(|path| path == Path::new("app/missing.stav")));
/// ```
#[derive(Debug, Clone)]
pub struct ReportingLoader<L, F> {
    loader: L,
    std_dir: Option<PathBuf>,
    report: F,
}

impl<L, F: Fn(Looked<'_>)> ReportingLoader<L, F> {
    /// Returns a loader that reads through `loader` and gives every path to
    /// `report` before that.
    ///
    /// `std_dir` is the directory from which `loader` serves `std/<name>` as
    /// `<name>.stav`. Without it no standard module is reported.
    pub fn new(loader: L, std_dir: Option<PathBuf>, report: F) -> Self {
        Self {
            loader,
            std_dir,
            report,
        }
    }

    fn file(&self, root: &ImportRoot, rel: &RelPath) {
        (self.report)(Looked::File(&root.path().join(rel.to_path())));
    }

    fn std_file(&self, name: &str) {
        if let Some(dir) = &self.std_dir {
            (self.report)(Looked::File(&dir.join(format!("{name}.stav"))));
        }
    }
}

impl<L: Loader, F: Fn(Looked<'_>)> Loader for ReportingLoader<L, F> {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.std_file(name);
        self.loader.std_module(name)
    }

    fn read_std_module(&self, name: &str) -> Result<Cow<'static, str>, LoadError> {
        self.std_file(name);
        self.loader.read_std_module(name)
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.file(root, rel);
        self.loader.read(root, rel)
    }

    fn read_within(
        &self,
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        self.file(root, rel);
        self.loader.read_within(root, rel, max_len)
    }

    fn read_std_module_within(
        &self,
        name: &str,
        max_len: usize,
    ) -> Result<Cow<'static, str>, LoadError> {
        self.std_file(name);
        self.loader.read_std_module_within(name, max_len)
    }

    fn read_label_source(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.file(root, rel);
        self.loader.read_label_source(root, rel)
    }

    fn read_label_source_within(
        &self,
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        self.file(root, rel);
        self.loader.read_label_source_within(root, rel, max_len)
    }

    fn before_package_file(&self, path: &Path) {
        (self.report)(Looked::File(path));
        self.loader.before_package_file(path);
    }

    fn is_file(&self, root: &ImportRoot, rel: &RelPath) -> bool {
        self.file(root, rel);
        self.loader.is_file(root, rel)
    }

    fn std_names(&self) -> Vec<String> {
        self.loader.std_names()
    }

    fn list(&self, root: &ImportRoot, dir: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        let path = match dir {
            Some(dir) => root.path().join(dir.to_path()),
            None if root.path().as_os_str().is_empty() => PathBuf::from("."),
            None => root.path().to_owned(),
        };
        (self.report)(Looked::Directory(&path));
        self.loader.list(root, dir)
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

/// Reads the file `rel` below the resolved import root `base`.
fn read_below<'a>(
    base: &Path,
    rel: &RelPath,
    max_len: usize,
    buffer: impl FnOnce(&Path) -> Option<&'a str>,
) -> Result<String, LoadError> {
    let requested = base.join(rel.to_path());
    let resolved = requested.canonicalize();
    read(base, &requested, resolved, max_len, buffer)
}

/// Reads the file `requested` below the resolved import root `base`, where
/// `resolved` is what resolving its links gave.
fn read<'a>(
    base: &Path,
    requested: &Path,
    resolved: io::Result<PathBuf>,
    max_len: usize,
    buffer: impl FnOnce(&Path) -> Option<&'a str>,
) -> Result<String, LoadError> {
    relative_to_root(requested, base)?;
    let mut text = None;
    let real = resolve_module_source(
        requested,
        resolved,
        |real| match real == requested {
            true => Ok(()),
            false => relative_to_root(real, base).map(|_| ()),
        },
        || {
            text = buffer(requested);
            text.is_some()
        },
    );
    let real = match real {
        Err(LoadError::NotFound) => return buffer_text(text.ok_or(LoadError::NotFound)?, max_len),
        other => other?,
    };
    let metadata = fs::metadata(&real).map_err(load_error)?;
    if !metadata.is_file() {
        return Err(LoadError::NotAFile);
    }
    if let Some(text) = text {
        return buffer_text(text, max_len);
    }
    read_file(
        File::open(&real).map_err(load_error)?,
        metadata.len(),
        max_len,
    )
}

/// Opens the regular file `requested`, which is `rel` below its import root,
/// and returns it with its size.
///
/// Returns `None` for a path that needs a closer look, and for a file that
/// cannot be opened: a path through a link or a parent directory, a name that
/// may stand for a package document, and one that may name version control
/// data. Every other path names the file itself, so the import root holds it.
#[cfg(target_os = "linux")]
fn open_plain(requested: &Path, rel: &RelPath) -> Option<(File, u64)> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    use std::path::Component;

    let is_plain = |name: &str| {
        name.is_ascii()
            && !name.contains('~')
            && ![".git", ".jj"]
                .iter()
                .any(|reserved| name.eq_ignore_ascii_case(reserved))
            && !stav::packages::RESERVED_NAMES
                .iter()
                .any(|reserved| name.eq_ignore_ascii_case(reserved))
    };
    if !rel.as_str().split('/').all(is_plain)
        || requested
            .components()
            .any(|part| part == Component::ParentDir)
        || !requested.symlink_metadata().ok()?.is_file()
    {
        return None;
    }
    let file = openat2(
        CWD,
        requested,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    );
    let file = File::from(file.ok()?);
    let metadata = file.metadata().ok()?;
    metadata.is_file().then_some((file, metadata.len()))
}

/// Reads the source text of a `file` of `len` bytes.
fn read_file(file: File, len: u64, max_len: usize) -> Result<String, LoadError> {
    if len > max_len as u64 {
        return Err(LoadError::TooLarge);
    }
    let mut bytes = Vec::with_capacity(len as usize + 1);
    // Only a file that tells no size has to be read until it ends.
    let end = match len {
        0 => (max_len as u64).saturating_add(1),
        len => len,
    };
    file.take(end).read_to_end(&mut bytes).map_err(load_error)?;
    if bytes.len() > max_len {
        return Err(LoadError::TooLarge);
    }
    String::from_utf8(bytes).map_err(|_| LoadError::Other("not valid UTF-8".to_owned()))
}

fn buffer_text(text: &str, max_len: usize) -> Result<String, LoadError> {
    if text.len() > max_len {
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
