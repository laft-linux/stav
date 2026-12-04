//! The packages a root imports: its manifest, its lock and the cache.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::Span;
use crate::diagnostic::{Diagnostic, Diagnostics};
use crate::lock::{Lock, LockEntry};
use crate::manifest::{self, Dep};
use crate::{LoadError, MAX_SOURCE_LEN, RelPath, tree_hash};

/// A locked package, as the files of a root may import it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Locked {
    /// The directory of the package's files: its tree in the cache, or
    /// the directory of a package by path.
    tree: PathBuf,
    /// The dependencies the package's own files may import, by name.
    deps: BTreeSet<String>,
    /// The text of the package's manifest, which decides what its files
    /// may import.
    manifest_text: String,
    /// The hash of the tree at the time of the check, for a package by
    /// path, whose files are read live and may change. [`None`] for a
    /// package in the cache, whose hash names its tree.
    hash: Option<String>,
}

/// Why the packages of a root cannot be used.
#[derive(Debug)]
pub enum PackageError {
    /// A manifest does not check, or a package declares a dependency by
    /// path, which only the root manifest may (`E0726`).
    Manifest(Diagnostics),
    /// The lock does not describe the manifests, or a locked package is
    /// missing from the cache or has no manifest in its tree. The
    /// diagnostic belongs to no file.
    Lock(Box<Diagnostic>),
    /// The manifest, the lock or a file of a package cannot be read.
    Io {
        /// The file that cannot be read.
        path: PathBuf,
        /// Why.
        error: io::Error,
    },
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Manifest(diagnostics) => write!(f, "{diagnostics}"),
            Self::Lock(diagnostic) => write!(f, "{}: {}", diagnostic.code, diagnostic.message),
            Self::Io { path, error } => write!(f, "cannot read `{}`: {error}", path.display()),
        }
    }
}

impl std::error::Error for PackageError {}

/// The packages a root may import, read from its lock and the cache.
///
/// A host builds one with [`Packages::from_lock`] and assigns it to
/// [`RootSpec::packages`](crate::RootSpec::packages). It reads the manifest
/// and the lock of the root's directory and the packages in the cache, and
/// never fetches: a host that wants packages runs `stav fetch` first.
///
/// Every file may import exactly the dependencies its own package's
/// manifest declares, through `pkg/<name>` and `pkg/<name>/<module>`. The
/// root's own files use the root manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packages {
    dir: PathBuf,
    cache: PathBuf,
    packages: BTreeMap<String, Locked>,
    /// The dependencies the root's own files may import, and the ones the
    /// root manifest settles for every package.
    root: BTreeMap<String, Dep>,
    /// The host modules a package may import.
    allowed: Vec<String>,
    manifest_text: String,
    lock_text: String,
}

impl Packages {
    /// Returns the packages of the root in `dir`, which holds `stav.pkg`
    /// and `stav.lock`, with their files under `cache`, the `pkgs`
    /// directory of the Stav cache.
    ///
    /// The lock must describe the manifests: every dependency, with its
    /// URL or its path, has an entry, the root manifest's entries settle
    /// the dependencies of every package, and the lock has no entry that
    /// no manifest declares. Otherwise the result is `E0723`. Every locked
    /// package that was downloaded must be in the cache with a `stav.pkg`
    /// in its tree, otherwise it is `E0721`. A package by path is read
    /// from the directory its path names, relative to `dir`, and its tree
    /// is hashed now; the version of its entry is not compared. The
    /// manifest of every package is checked, and its diagnostics keep
    /// their codes with a note that names the package and its tree.
    ///
    /// # Errors
    ///
    /// Returns a [`PackageError`] when the manifest does not check, the
    /// lock does not describe the manifests, a locked package is missing
    /// from the cache or has no manifest, a package by path cannot be
    /// read or hashed, the manifest of a package does not check or
    /// declares a dependency by path, or a file cannot be read.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::PackageError;
    ///
    /// let error = stav::Packages::from_lock("project", "cache").expect_err("there is no manifest");
    /// assert!(matches!(error, PackageError::Io { .. }));
    /// ```
    pub fn from_lock(dir: impl AsRef<Path>, cache: impl AsRef<Path>) -> Result<Self, PackageError> {
        let dir = dir.as_ref().to_path_buf();
        let cache = cache.as_ref().to_path_buf();
        let manifest_path = dir.join("stav.pkg");
        let manifest_text = read_text(&manifest_path)?;
        let root = manifest::check(&manifest_text).map_err(PackageError::Manifest)?;
        let lock_path = dir.join("stav.lock");
        let lock_text = match read_text(&lock_path) {
            Ok(text) => text,
            Err(PackageError::Io { error, .. }) if error.kind() == io::ErrorKind::NotFound => {
                return Err(lock_error(
                    &lock_path,
                    "run `stav fetch`",
                    format!(
                        "does not exist: the dependencies of `{}` are not fetched",
                        manifest_path.display()
                    ),
                ));
            }
            Err(error) => return Err(error),
        };
        let lock = Lock::parse(&lock_text).map_err(|error| {
            lock_error(
                &lock_path,
                "run `stav fetch --update` to rewrite the lock",
                error.to_string(),
            )
        })?;
        let mut packages = Self {
            dir,
            cache,
            packages: BTreeMap::new(),
            root: root.deps.clone(),
            allowed: Vec::new(),
            manifest_text,
            lock_text,
        };
        packages.verify(&root, &lock.packages)?;
        Ok(packages)
    }

    /// Lets the packages import the host module `path`, such as
    /// `editor/api`. By default a package sees no host module, because a
    /// host module may hold generated constants and free host functions
    /// that the host meant for its own files. Allow only modules whose
    /// constants are not secret and whose free functions carry no
    /// authority.
    pub fn allow_host_module(&mut self, path: impl Into<String>) {
        self.allowed.push(path.into());
    }

    /// Returns whether no package is locked.
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    /// Returns the number of locked packages.
    pub fn len(&self) -> usize {
        self.packages.len()
    }

    /// Returns the directory of the files of the package `name`, whose
    /// files a program names `pkg/<name>/<path>`: its tree in the cache,
    /// or the directory of a package by path.
    pub fn dir(&self, name: &str) -> Option<&Path> {
        self.packages.get(name).map(|locked| locked.tree.as_path())
    }

    /// The manifest, the lock, the manifest of every package and the hash
    /// of the tree of every package by path, which decide what is checked.
    /// The hash stands under the directory of its package, which is never
    /// a file.
    pub(crate) fn texts(&self) -> Vec<(PathBuf, String)> {
        let mut out = vec![
            (self.dir.join("stav.pkg"), self.manifest_text.clone()),
            (self.dir.join("stav.lock"), self.lock_text.clone()),
        ];
        for package in self.packages.values() {
            out.push((package.tree.join("stav.pkg"), package.manifest_text.clone()));
            if let Some(hash) = &package.hash {
                out.push((package.tree.clone(), format!("b3:{hash}")));
            }
        }
        out
    }

    /// Returns whether the files of the package `from` may import the
    /// locked package `name`. `from` is `None` for the root's own files.
    pub(crate) fn may_import(&self, from: Option<&str>, name: &str) -> bool {
        let declared = match from {
            Some(from) => self
                .packages
                .get(from)
                .expect("the resolver names only locked packages")
                .deps
                .contains(name),
            None => self.root.contains_key(name),
        };
        declared && self.packages.contains_key(name)
    }

    /// Returns the host modules that packages may import.
    pub(crate) fn allowed_host_modules(&self) -> &[String] {
        &self.allowed
    }

    /// Returns whether a package may import the host module `path`.
    pub(crate) fn host_module_allowed(&self, path: &str) -> bool {
        self.allowed.iter().any(|allowed| allowed == path)
    }

    /// The path a file of a package is known by: inside the cache, or
    /// inside the directory of a package by path.
    pub(crate) fn file_path(&self, name: &str, rel: &RelPath) -> PathBuf {
        self.packages
            .get(name)
            .expect("the resolver names only locked packages")
            .tree
            .join(rel.to_path())
    }

    /// Reads the file `rel` of the package `name` from the cache.
    pub(crate) fn read(&self, name: &str, rel: &RelPath) -> Result<String, LoadError> {
        let Some(package) = self.packages.get(name) else {
            return Err(LoadError::NotFound);
        };
        let base = fs::canonicalize(&package.tree).map_err(load_error)?;
        let real = fs::canonicalize(base.join(rel.to_path())).map_err(load_error)?;
        if !real.starts_with(&base) {
            return Err(LoadError::OutsideRoot);
        }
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

    /// Checks the lock against the root manifest and the manifest of every
    /// locked package, and that every locked package is in the cache.
    fn verify(
        &mut self,
        root: &manifest::Manifest,
        lock: &BTreeMap<String, LockEntry>,
    ) -> Result<(), PackageError> {
        let lock_path = self.dir.join("stav.lock");
        let rewrite = "run `stav fetch --update` to rewrite the lock";
        let mut queue: Vec<(String, Dep, String)> = root
            .deps
            .iter()
            .map(|(name, dep)| (name.clone(), dep.clone(), "the root manifest".to_owned()))
            .collect();
        while let Some((name, dep, dependent)) = queue.pop() {
            let Some(entry) = lock.get(&name) else {
                return Err(lock_error(
                    &lock_path,
                    rewrite,
                    format!(
                        "does not describe the manifest: {dependent} depends on `{name}`, but the lock has no entry for it"
                    ),
                ));
            };
            let same = match (entry, &dep) {
                (LockEntry::Url { url, .. }, Dep::Url(declared)) => url == declared,
                (LockEntry::Path { path, .. }, Dep::Path(declared)) => path == declared,
                _ => false,
            };
            if !same {
                return Err(lock_error(
                    &lock_path,
                    rewrite,
                    format!(
                        "does not describe the manifest: {dependent} depends on `{name}` at `{}`, but the lock names `{}`",
                        dep.url()
                            .or(dep.path())
                            .expect("a dependency has a URL or a path"),
                        entry
                            .url()
                            .or(entry.path())
                            .expect("a lock entry has a URL or a path")
                    ),
                ));
            }
            if self.packages.contains_key(&name) {
                continue;
            }
            let (tree, source, hash) = match entry {
                LockEntry::Url { .. } => {
                    let tree = self.cache.join(format!(
                        "b3-{}",
                        entry.tree_hex().expect(
                            "a lock that parse read gives a downloaded package a tree hash"
                        )
                    ));
                    if !tree.is_dir() {
                        return Err(PackageError::Lock(Box::new(
                            Diagnostic::error(
                                "E0721",
                                Span { start: 0, end: 0 },
                                format!("`{name}` is locked, but it is not in the cache"),
                            )
                            .with_help(format!(
                                "run `stav fetch`, which fills `{}`",
                                self.cache.display()
                            )),
                        )));
                    }
                    let source = match read_text(&tree.join("stav.pkg")) {
                        Ok(source) => source,
                        Err(PackageError::Io { error, .. })
                            if error.kind() == io::ErrorKind::NotFound =>
                        {
                            return Err(PackageError::Lock(Box::new(
                                Diagnostic::error(
                                    "E0721",
                                    Span { start: 0, end: 0 },
                                    format!(
                                        "`{name}` is locked, but its tree in the cache has no manifest"
                                    ),
                                )
                                .with_help(format!(
                                    "remove `{}` and run `stav fetch`",
                                    tree.display()
                                )),
                            )));
                        }
                        Err(error) => return Err(error),
                    };
                    (tree, source, None)
                }
                LockEntry::Path { path, .. } => {
                    let directory = self.dir.join(path);
                    let tree = fs::canonicalize(&directory).map_err(|error| PackageError::Io {
                        path: directory.clone(),
                        error,
                    })?;
                    let source = read_text(&tree.join("stav.pkg"))?;
                    let hash = tree_hash(&tree).map_err(|error| PackageError::Io {
                        path: tree.clone(),
                        error,
                    })?;
                    (tree, source, Some(hash))
                }
            };
            let manifest_path = tree.join("stav.pkg");
            let package = manifest::check_package(&manifest_path.display().to_string(), &source)
                .map_err(|diagnostics| {
                    PackageError::Manifest(diagnostics.with_note_each(format!(
                        "the manifest of the locked package `{name}`, in `{}`",
                        tree.display()
                    )))
                })?;
            queue.extend(package.deps.iter().map(|(dep, declared)| {
                (
                    dep.clone(),
                    root.deps.get(dep).unwrap_or(declared).clone(),
                    format!("the manifest of `{name}`"),
                )
            }));
            self.packages.insert(
                name,
                Locked {
                    tree,
                    deps: package.deps.keys().cloned().collect(),
                    manifest_text: source,
                    hash,
                },
            );
        }
        if let Some(name) = lock.keys().find(|name| !self.packages.contains_key(*name)) {
            return Err(lock_error(
                &lock_path,
                rewrite,
                format!(
                    "does not describe the manifest: it has an entry for `{name}`, which no manifest declares"
                ),
            ));
        }
        Ok(())
    }
}

fn lock_error(path: &Path, help: &str, message: String) -> PackageError {
    PackageError::Lock(Box::new(
        Diagnostic::error(
            "E0723",
            Span { start: 0, end: 0 },
            format!("`{}` {message}", path.display()),
        )
        .with_help(help),
    ))
}

/// Reads a manifest or a lock. It must be a regular file no larger than a
/// source, so that a FIFO or a device in its place cannot block or exhaust
/// the reader; the metadata is checked before the file is opened, because
/// opening a FIFO blocks.
fn read_text(path: &Path) -> Result<String, PackageError> {
    let io_error = |error| PackageError::Io {
        path: path.to_path_buf(),
        error,
    };
    let metadata = fs::metadata(path).map_err(io_error)?;
    if !metadata.is_file() {
        return Err(io_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            "is not a regular file",
        )));
    }
    if metadata.len() > crate::MAX_SOURCE_LEN as u64 {
        return Err(io_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("is larger than {} bytes", crate::MAX_SOURCE_LEN),
        )));
    }
    fs::read_to_string(path).map_err(io_error)
}

fn load_error(error: io::Error) -> LoadError {
    match error.kind() {
        io::ErrorKind::NotFound => LoadError::NotFound,
        _ => LoadError::Other(error.to_string()),
    }
}
