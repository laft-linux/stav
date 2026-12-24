//! The `fetch` command: resolves the manifest's dependencies, downloads and
//! unpacks them into the cache, and writes the lock.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use liblzma::read::XzDecoder;
use liblzma::stream::Stream;
use stav::lock::{FILE_NAME, LEGACY_FILE_NAME};
use stav::manifest::Dep;
use stav::packages::{
    LockDestination, exact_entry_metadata, exact_entry_metadata_if_present, legacy_cached_manifest,
    read_entry_metadata,
};
use stav::{Diagnostic, Diagnostics, Lock, LockEntry, Span};

use crate::cache::{Cache, LegacyManifest, MANIFEST_CONFLICT_HELP, lock_file};
use crate::report::Emitter;
use crate::{Status, io_error, read_error};

const MIB: u64 = 1024 * 1024;
const TAR_BLOCK: u64 = 512;
const TIMEOUT: Duration = Duration::from_secs(600);
const BEYOND_LIMITS: &str = "the archive expands beyond its limits";
/// The archives that download at the same time.
const WORKERS: usize = 8;
/// Distinguishes temporary files and staging directories created by one process.
static STAGING: AtomicU64 = AtomicU64::new(0);

/// The limits of one fetch.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FetchLimits {
    archive: u64,
    expanded: u64,
    entries: usize,
    path_components: usize,
    path_bytes: usize,
    total: u64,
    xz: u64,
}

impl Default for FetchLimits {
    fn default() -> Self {
        Self {
            archive: 64 * MIB,
            expanded: 256 * MIB,
            entries: 20_000,
            path_components: 32,
            path_bytes: 1024,
            total: 1024 * MIB,
            xz: 128 * MIB,
        }
    }
}

impl FetchLimits {
    /// The largest decompressed archive that is read: the expanded data, a
    /// header and a long-path record per entry, and the final padding.
    fn stream(&self) -> u64 {
        self.expanded
            .saturating_add(TAR_BLOCK.saturating_mul(self.entries as u64 + 1))
            .saturating_add(4096 * self.entries as u64)
            .saturating_add(10 * 1024)
    }
}

/// The arguments of `fetch`.
#[derive(Debug, clap::Args)]
pub(crate) struct FetchArgs {
    /// The directory that holds `stav.pkg.stav`.
    #[arg(value_name = "DIR", default_value = ".")]
    pub(crate) dir: PathBuf,
    /// Re-resolves this dependency, or every dependency when no name is
    /// given.
    #[arg(long, value_name = "NAME", num_args = 0..=1, default_missing_value = "")]
    pub(crate) update: Option<String>,
    /// The maximum size of one downloaded archive, in MiB.
    #[arg(long, value_name = "MIB", default_value_t = FetchLimits::default().archive / MIB)]
    pub(crate) max_archive: u64,
    /// The maximum expanded size of one package, in MiB.
    #[arg(long, value_name = "MIB", default_value_t = FetchLimits::default().expanded / MIB)]
    pub(crate) max_expanded: u64,
    /// The maximum number of entries in one package.
    #[arg(long, value_name = "COUNT", default_value_t = FetchLimits::default().entries)]
    pub(crate) max_entries: usize,
    /// The maximum number of path components.
    #[arg(long, value_name = "COUNT", default_value_t = FetchLimits::default().path_components)]
    pub(crate) max_path_components: usize,
    /// The maximum path length in bytes.
    #[arg(long, value_name = "BYTES", default_value_t = FetchLimits::default().path_bytes)]
    pub(crate) max_path_bytes: usize,
    /// The maximum expanded size of the whole fetch, in MiB.
    #[arg(long, value_name = "MIB", default_value_t = FetchLimits::default().total / MIB)]
    pub(crate) max_total: u64,
    /// The xz decoder memory limit, in MiB.
    #[arg(long, value_name = "MIB", default_value_t = FetchLimits::default().xz / MIB)]
    pub(crate) max_xz: u64,
}

impl FetchArgs {
    fn limits(&self) -> Result<FetchLimits, FetchError> {
        let mib = |value: u64| {
            value
                .checked_mul(MIB)
                .ok_or_else(|| FetchError::Message(format!("a limit of {value} MiB is too large")))
        };
        Ok(FetchLimits {
            archive: mib(self.max_archive)?,
            expanded: mib(self.max_expanded)?,
            entries: self.max_entries,
            path_components: self.max_path_components,
            path_bytes: self.max_path_bytes,
            total: mib(self.max_total)?,
            xz: mib(self.max_xz)?,
        })
    }
}

/// Why a fetch stopped.
#[derive(Debug)]
enum FetchError {
    /// A code, its message and its help, about the dependencies or the
    /// lock.
    Code(&'static str, String, Option<String>),
    /// Diagnostics from checking a manifest or rendering a lock.
    Document(Diagnostics),
    /// A message about the network, an archive or the cache.
    Message(String),
    /// A file or directory that cannot be used.
    Io(io::Error),
}

impl From<io::Error> for FetchError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Downloads an archive. A fetch calls it from several threads at once.
trait Download: Sync {
    fn download(&self, url: &str, limit: u64) -> Result<Vec<u8>, String>;
}

/// The real downloader.
struct Http {
    agent: ureq::Agent,
}

impl Http {
    fn new() -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .https_only(true)
            .build();
        Self {
            agent: config.into(),
        }
    }
}

impl Download for Http {
    fn download(&self, url: &str, limit: u64) -> Result<Vec<u8>, String> {
        let mut response = self
            .agent
            .get(url)
            .call()
            .map_err(|error| error.to_string())?;
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|error| error.to_string())
    }
}

/// An unpacked package, before it is published.
#[derive(Debug)]
struct Unpacked {
    hash: String,
    expanded: u64,
    /// The package root inside the staging directory.
    root: PathBuf,
}

/// The fetcher.
struct Fetcher<'a> {
    /// The directory of the root manifest. A dependency by path is
    /// relative to it.
    dir: &'a Path,
    cache: &'a Cache,
    download: &'a dyn Download,
    limits: FetchLimits,
    update: Option<&'a str>,
    lock: &'a BTreeMap<String, LockEntry>,
    root: BTreeMap<String, Dep>,
    state: Mutex<State>,
    idle: Condvar,
}

/// What the workers share.
#[derive(Default)]
struct State {
    /// The packages resolved so far. A package is entered before its
    /// archive downloads, with an empty version and hash, so that a
    /// second request for its name meets it.
    packages: BTreeMap<String, LockEntry>,
    /// Every package that declares a name, with the URL or the path it
    /// declares it with.
    dependents: BTreeMap<String, Vec<(String, String)>>,
    /// The expanded size of the archives that downloaded.
    expanded: u64,
    /// The packages that wait for a worker.
    queue: VecDeque<Job>,
    /// The jobs a worker is on.
    busy: usize,
    /// The first name that two manifests declare at two URLs, with the
    /// URL that lost. Its message is built once the workers stopped.
    conflict: Option<(String, Dep)>,
    /// The error that stopped the workers.
    failure: Option<FetchError>,
}

/// A package that a manifest declares.
struct Job {
    name: String,
    dep: Dep,
}

impl<'a> Fetcher<'a> {
    fn new(
        dir: &'a Path,
        cache: &'a Cache,
        download: &'a dyn Download,
        limits: FetchLimits,
        update: Option<&'a str>,
        lock: &'a BTreeMap<String, LockEntry>,
        root: BTreeMap<String, Dep>,
    ) -> Self {
        Self {
            dir,
            cache,
            download,
            limits,
            update,
            lock,
            root,
            state: Mutex::new(State::default()),
            idle: Condvar::new(),
        }
    }

    /// Resolves the dependencies of the root and returns the packages of
    /// the lock. Downloads run on scoped threads, and the first error
    /// stops every worker.
    ///
    /// # Errors
    ///
    /// Returns the error of the first package that cannot be resolved, or
    /// `E0720` when two manifests declare one name at two URLs, once every
    /// package was fetched. A name by path is declared by the root only,
    /// which settles it, so it is never in conflict. A failure comes first, since it stops the
    /// workers before every package that declares the name is known.
    fn run(&self) -> Result<BTreeMap<String, LockEntry>, FetchError> {
        if self.root.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.state().queue = self
            .root
            .iter()
            .map(|(name, dep)| Job {
                name: name.clone(),
                dep: dep.clone(),
            })
            .collect();
        std::thread::scope(|scope| {
            for _ in 0..WORKERS {
                scope.spawn(|| {
                    while let Some(job) = self.take() {
                        let _busy = Busy(self);
                        if let Err(error) = self.resolve(job) {
                            self.state().failure.get_or_insert(error);
                            return;
                        }
                    }
                });
            }
        });
        let mut state = self.state();
        if let Some(error) = state.failure.take() {
            return Err(error);
        }
        if let Some((name, url)) = state.conflict.take() {
            return Err(conflict(&state, &name, &url));
        }
        Ok(std::mem::take(&mut state.packages))
    }

    /// The state of the workers. A worker's panic is raised again once the
    /// threads are joined, so a poisoned lock only has to be opened.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Takes the next job. A worker that finds no job waits while another
    /// is still resolving a package, because that package may declare more,
    /// and stops when a failure is recorded or nothing is left to wait for.
    fn take(&self) -> Option<Job> {
        let mut state = self.state();
        loop {
            if state.failure.is_some() {
                return None;
            }
            if let Some(job) = state.queue.pop_front() {
                state.busy += 1;
                return Some(job);
            }
            if state.busy == 0 {
                return None;
            }
            state = self
                .idle
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    /// Resolves one package, then queues its dependencies.
    fn resolve(&self, job: Job) -> Result<(), FetchError> {
        let name = job.name.as_str();
        let dep = self.root.get(name).unwrap_or(&job.dep);
        {
            let mut state = self.state();
            match state.packages.get(name) {
                Some(taken) if source(taken) == source_of(dep) => return Ok(()),
                Some(_) => {
                    state
                        .conflict
                        .get_or_insert((job.name.clone(), dep.clone()));
                    return Ok(());
                }
                None => {}
            }
            state.packages.insert(job.name.clone(), provisional(dep));
        }
        let forced = match self.update {
            Some("") => true,
            Some(one) => one == name,
            None => false,
        };
        let same = match (self.lock.get(name), dep) {
            (Some(LockEntry::Url { url, .. }), Dep::Url(declared)) => url == declared,
            (Some(LockEntry::Path { path, .. }), Dep::Path(declared)) => path == declared,
            _ => false,
        };
        if !forced
            && let Some(entry) = self.lock.get(name)
            && !same
        {
            return Err(FetchError::Code(
                "E0723",
                format!(
                    "the lock names `{}` for `{name}`, but the manifest declares `{}`",
                    source(entry),
                    source_of(dep)
                ),
                None,
            ));
        }
        let (manifest, entry) = match dep {
            Dep::Url(url) => self.by_url(name, url, forced)?,
            Dep::Path(path) => Self::by_path(self.dir, name, path)?,
        };
        let mut state = self.state();
        state.packages.insert(job.name.clone(), entry);
        for (dep, declared) in manifest.deps {
            state
                .dependents
                .entry(dep.clone())
                .or_default()
                .push((job.name.clone(), source_of(&declared)));
            state.queue.push_back(Job {
                name: dep,
                dep: declared,
            });
        }
        self.idle.notify_all();
        Ok(())
    }

    /// Downloads the package `name` from `url`, or reuses its tree in the
    /// cache, and returns its manifest and its entry.
    fn by_url(
        &self,
        name: &str,
        url: &str,
        forced: bool,
    ) -> Result<(stav::Manifest, LockEntry), FetchError> {
        let locked = self
            .lock
            .get(name)
            .filter(|entry| entry.url() == Some(url))
            .cloned();
        let cached = if let Some(entry) = &locked {
            let tree = self.cache.tree(
                entry
                    .tree_hex()
                    .expect("a downloaded package of a lock has a tree hash"),
            );
            read_entry_metadata(&tree, true)
                .map_err(|error| Self::io(name, &tree, &error))?
                .is_some_and(|entry| entry.is_dir())
                .then_some((entry.clone(), tree))
        } else {
            None
        };
        if let Some((_, tree)) = &cached
            && !read_entry_metadata(&tree.join(stav::manifest::FILE_NAME), true)
                .map_err(|error| Self::io(name, &tree.join(stav::manifest::FILE_NAME), &error))?
                .is_some_and(|entry| entry.is_file())
        {
            let legacy_only =
                legacy_cached_manifest(tree).map_err(|error| Self::io(name, tree, &error))?;
            if !forced || !legacy_only {
                let help = if legacy_only {
                    format!(
                        "obtain a package with `stav.pkg.stav`, then run `stav fetch --update {name}` when it is available"
                    )
                } else {
                    format!("remove `{}` and run `stav fetch`", tree.display())
                };
                return Err(FetchError::Code(
                    "E0721",
                    format!("`{name}` is locked, but its tree in the cache has no manifest"),
                    Some(help),
                ));
            }
        }
        let (locked, cached) = if forced {
            (None, None)
        } else {
            (locked, cached)
        };
        let (tree, hash) = match cached {
            Some((entry, tree)) => (
                tree,
                entry
                    .tree_hex()
                    .expect("a downloaded package of a lock has a tree hash")
                    .to_owned(),
            ),
            None => {
                let expected = locked.as_ref().and_then(LockEntry::tree_hex);
                let unpacked = self.download_and_unpack(name, url, expected)?;
                let mut state = self.state();
                state.expanded += unpacked.expanded;
                if state.expanded > self.limits.total {
                    return Err(FetchError::Message(format!(
                        "the packages expand to more than the fetch limit of {} MiB",
                        self.limits.total / MIB
                    )));
                }
                (self.cache.tree(&unpacked.hash), unpacked.hash)
            }
        };
        let manifest = Self::manifest(name, &tree)?;
        let entry = locked.unwrap_or_else(|| LockEntry::Url {
            version: manifest.version.clone(),
            url: url.to_owned(),
            hash: format!("b3:{hash}"),
        });
        Ok((manifest, entry))
    }

    /// Reads the package `name` from the directory `path`, relative to
    /// `dir`, and returns its manifest and its entry. Nothing is
    /// downloaded and nothing is cached: the package is read live.
    fn by_path(
        dir: &Path,
        name: &str,
        path: &str,
    ) -> Result<(stav::Manifest, LockEntry), FetchError> {
        let tree = dir.join(path);
        let shown = tree.strip_prefix(".").unwrap_or(&tree);
        fs::metadata(&tree).map_err(|error| Self::io(name, shown, &error))?;
        let manifest = Self::manifest(name, shown)?;
        Ok((
            manifest.clone(),
            LockEntry::Path {
                version: manifest.version,
                path: path.to_owned(),
            },
        ))
    }

    fn download_and_unpack(
        &self,
        name: &str,
        url: &str,
        expected: Option<&str>,
    ) -> Result<Unpacked, FetchError> {
        let bytes = self
            .download
            .download(url, self.limits.archive)
            .map_err(|error| FetchError::Message(format!("`{name}`: {error}")))?;
        if bytes.len() as u64 > self.limits.archive {
            return Err(FetchError::Message(format!(
                "`{name}`: the archive is larger than the archive limit of {} MiB",
                self.limits.archive / MIB
            )));
        }
        unpack(self.cache, url, &bytes, &self.limits, expected)
    }

    /// Reads and checks the manifest of the package `name` in `tree`. A package
    /// may not declare a dependency by path, which is `E0726`.
    fn manifest(name: &str, tree: &Path) -> Result<stav::Manifest, FetchError> {
        let path = tree.join(stav::manifest::FILE_NAME);
        read_entry_metadata(&path, false)
            .map_err(|error| Self::io(name, &path, &error))?
            .ok_or_else(|| Self::io(name, &path, &io::ErrorKind::NotFound.into()))?;
        let source = crate::source::read_file(&path)
            .map_err(|error| FetchError::Message(format!("`{name}`: {error}")))?;
        stav::manifest::check_package(&path.display().to_string(), &source)
            .map_err(FetchError::Document)
    }

    /// Returns the error of a file or directory of the package `name` that
    /// cannot be used, in the words of every other read error.
    fn io(name: &str, path: &Path, error: &io::Error) -> FetchError {
        FetchError::Message(format!("`{name}`: {}", read_error(path, error)))
    }
}

/// The job a worker is on. Once no worker is on a job it wakes the
/// workers that wait for one, so that they take what was queued or stop,
/// also when the worker panicked.
struct Busy<'a>(&'a Fetcher<'a>);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.busy -= 1;
        if state.busy == 0 {
            self.0.idle.notify_all();
        }
    }
}

/// Returns the provisional entry of a package that is being resolved: the
/// declaration it is known by, before its version is read.
fn provisional(dep: &Dep) -> LockEntry {
    match dep {
        Dep::Url(url) => LockEntry::Url {
            version: String::new(),
            url: url.clone(),
            hash: String::new(),
        },
        Dep::Path(path) => LockEntry::Path {
            version: String::new(),
            path: path.clone(),
        },
    }
}

/// Returns the URL or the path a dependency is declared with.
fn source_of(dep: &Dep) -> String {
    dep.url()
        .or(dep.path())
        .expect("a dependency has a URL or a path")
        .to_owned()
}

/// Returns the URL or the path a lock entry names.
fn source(entry: &LockEntry) -> String {
    entry
        .url()
        .or(entry.path())
        .expect("a lock entry has a URL or a path")
        .to_owned()
}

/// The error of a package that two manifests declare at two URLs: the two
/// URLs in alphabetical order, and every package that declares it. A name
/// by path is declared by the root only, which settles it.
fn conflict(state: &State, name: &str, dep: &Dep) -> FetchError {
    let (LockEntry::Url { url: taken, .. }, Dep::Url(lost)) = (&state.packages[name], dep) else {
        unreachable!("a name that two packages declare is declared by URL")
    };
    let mut urls = [taken.as_str(), lost.as_str()];
    urls.sort_unstable();
    let mut names: Vec<&str> = state
        .dependents
        .get(name)
        .map(|list| {
            list.iter()
                .map(|(dependent, _)| dependent.as_str())
                .collect()
        })
        .expect("a job was queued by the package that declares its name");
    names.sort_unstable();
    names.dedup();
    let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    FetchError::Code(
        "E0720",
        format!(
            "`{name}` has two URLs: `{}` and `{}`, and {} depend on it",
            urls[0],
            urls[1],
            names.join(", ")
        ),
        None,
    )
}

/// Runs `fetch`.
///
/// # Errors
///
/// Returns an error when the manifest cannot be read, a cache directory
/// cannot be used, the lock cannot be written, or a diagnostic cannot be
/// reported.
pub(crate) fn run(args: &FetchArgs, emitter: &Emitter) -> io::Result<Status> {
    let limits = match args.limits() {
        Ok(limits) => limits,
        Err(error) => return report(error, emitter),
    };
    let cache = match Cache::discover() {
        Ok(cache) => cache,
        Err(message) => return report(FetchError::Message(message), emitter),
    };
    match fetch_into(
        &args.dir,
        &cache,
        &Http::new(),
        limits,
        args.update.as_deref(),
    ) {
        Ok(()) => Ok(Status::Success),
        Err(error) => report(error, emitter),
    }
}

/// Reads the root manifest, migrating a valid legacy file without replacing another entry.
fn root_manifest(dir: &Path, cache: &Cache) -> Result<stav::Manifest, FetchError> {
    let destination = dir.join(stav::manifest::FILE_NAME);
    let legacy = dir.join("stav.pkg");
    let read = |path: &Path| {
        read_entry_metadata(path, true)
            .and_then(|entry| entry.ok_or_else(|| io::ErrorKind::NotFound.into()))
            .map_err(|error| {
                if path == legacy {
                    crate::cache::legacy_read_error(&legacy, path, &error)
                } else {
                    read_error(path, &error)
                }
            })?;
        let source = crate::source::read_file(path).map_err(|error| {
            if path == legacy {
                io::Error::new(
                    error.kind(),
                    format!(
                        "{error} (manifest renamed to `{}`)",
                        stav::manifest::FILE_NAME
                    ),
                )
            } else {
                error
            }
        })?;
        stav::packages::check_manifest(path, &source, Some(&cache.pkgs()))
            .map_err(FetchError::Document)
    };
    match crate::cache::check_legacy_migration(dir, None, None)? {
        LegacyManifest::Absent => return read(&destination),
        LegacyManifest::Blocked(reason) => return Err(FetchError::Message(reason)),
        LegacyManifest::Migratable => {}
    }
    read(&legacy)?;
    stav_caps::rename_legacy_manifest(dir).map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            return FetchError::Message(format!(
                "both `{}` and `{}` exist. {MANIFEST_CONFLICT_HELP}",
                legacy.display(),
                destination.display()
            ));
        }
        FetchError::Message(format!(
            "cannot migrate `{}` to `{}`: {error}. Before renaming manually, verify the stored source name is exactly `stav.pkg` and the destination is unused, including by a dangling symbolic link. Then run `stav fetch` again",
            legacy.display(),
            destination.display()
        ))
    })?;
    // An editor may have replaced the legacy file after it was validated.
    read(&destination)
}

/// Fetches the dependencies of the manifest in `dir` into `cache`, and
/// writes their lock to the `stav.lock.stav` next to it.
///
/// # Errors
///
/// Returns an error when the manifest or the lock cannot be read, a
/// package cannot be fetched, or the lock cannot be written.
fn fetch_into(
    dir: &Path,
    cache: &Cache,
    download: &dyn Download,
    limits: FetchLimits,
    update: Option<&str>,
) -> Result<(), FetchError> {
    if stav_caps::in_package_cache(dir, &cache.pkgs()) {
        return Err(FetchError::Message(format!(
            "cannot fetch into the package cache at `{}`. Run `stav fetch` in the local package directory",
            dir.display()
        )));
    }
    let manifest = root_manifest(dir, cache)?;
    let input = LockInput::read(dir)?;
    let lock = input.parse(dir)?;
    fs::create_dir_all(cache.pkgs()).map_err(|error| io_error("create", &cache.pkgs(), &error))?;
    fs::create_dir_all(cache.tmp()).map_err(|error| io_error("create", &cache.tmp(), &error))?;
    cache.clean_tmp()?;
    let packages = Fetcher::new(
        dir,
        cache,
        download,
        limits,
        update,
        &lock.packages,
        manifest.deps,
    )
    .run()?;
    write_lock(dir, &input, &Lock { packages })
}

/// Reports `error` and returns the status of the command.
fn report(error: FetchError, emitter: &Emitter) -> io::Result<Status> {
    match error {
        FetchError::Code(code, message, help) => {
            let diagnostic = Diagnostic::error(code, Span { start: 0, end: 0 }, message);
            let diagnostic = match help {
                Some(help) => diagnostic.with_help(help),
                None => diagnostic,
            };
            emitter.diagnostic(&diagnostic)?;
            Ok(Status::Failure)
        }
        FetchError::Document(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            Ok(Status::Failure)
        }
        FetchError::Message(message) => {
            let _ = writeln!(io::stderr().lock(), "error: {message}");
            Ok(Status::Failure)
        }
        FetchError::Io(error) => Err(error),
    }
}

const LOCK_CONFLICT_HELP: &str = "Back up both entries and any symbolic link targets. Keep the intended pins in an independent regular file named `stav.lock.stav`, or `stav.lock` for JSON migration. Move the other entry aside and run `stav fetch` again";

#[derive(Debug, PartialEq, Eq)]
enum LockInput {
    Missing,
    Current(String),
    Legacy(String),
}

impl LockInput {
    fn read(dir: &Path) -> Result<Self, FetchError> {
        let current = dir.join(FILE_NAME);
        let legacy = dir.join(LEGACY_FILE_NAME);
        let lock_error = |error: io::Error| {
            let help = "verify the stored lock names and restore the intended regular file. Allow directory listing if its spelling cannot be verified";
            FetchError::Code("E0723", error.to_string(), Some(help.into()))
        };
        let destination = LockDestination::inspect(&current)
            .map_err(|error| lock_error(io_error("verify the stored name of", &current, &error)))?;
        let old = exact_entry_metadata_if_present(&legacy)
            .map_err(|error| lock_error(io_error("verify the stored name of", &legacy, &error)))?;
        match (destination, old.is_some()) {
            (LockDestination::Occupied, _) => Err(FetchError::Code(
                "E0723",
                format!("a differently named entry occupies `{}`", current.display()),
                Some(LockDestination::OCCUPIED_HELP.into()),
            )),
            (LockDestination::Current, true) => Err(FetchError::Code(
                "E0723",
                format!(
                    "both `{}` and `{}` exist",
                    current.display(),
                    legacy.display()
                ),
                Some(LOCK_CONFLICT_HELP.into()),
            )),
            (LockDestination::Current, false) => read_lock_source(&current)
                .map(Self::Current)
                .map_err(lock_error),
            (LockDestination::Missing, true) => read_lock_source(&legacy)
                .map(Self::Legacy)
                .map_err(lock_error),
            (LockDestination::Missing, false) => Ok(Self::Missing),
        }
    }

    fn parse(&self, dir: &Path) -> Result<Lock, FetchError> {
        match self {
            Self::Missing => Ok(Lock::new()),
            Self::Current(source) => {
                stav::lock::check(&dir.join(FILE_NAME).display().to_string(), source)
                    .map_err(FetchError::Document)
            }
            Self::Legacy(source) => Lock::parse_legacy_json(source).map_err(|error| {
                let help = match error {
                    stav::LockError::OtherFormat(_) => {
                        "use a Stav version that reads this format or restore a compatible lock with the intended pins"
                    }
                    _ => "restore a valid JSON lock with the intended pins before retrying",
                };
                FetchError::Code(
                    "E0723",
                    format!("`{}` {error}", dir.join(LEGACY_FILE_NAME).display()),
                    Some(help.into()),
                )
            }),
        }
    }

    fn verify_unchanged(&self, dir: &Path) -> Result<(), FetchError> {
        if &Self::read(dir)? == self {
            Ok(())
        } else {
            Err(FetchError::Code(
                "E0723",
                format!("the lock in `{}` changed during fetch", dir.display()),
                Some("inspect the lock and run `stav fetch` again".into()),
            ))
        }
    }
}

fn read_lock_source(path: &Path) -> io::Result<String> {
    let entry = exact_entry_metadata(path)
        .map_err(|error| io_error("verify the stored name of", path, &error))?;
    if !entry.is_file() {
        let reason = if entry.is_symlink() {
            "fetch cannot migrate or replace a symbolic link"
        } else {
            "expected a regular file"
        };
        return Err(read_error(path, &io::Error::other(reason)));
    }
    crate::source::read_file(path)
}

fn write_lock(dir: &Path, input: &LockInput, lock: &Lock) -> Result<(), FetchError> {
    let text = lock.to_stav().map_err(FetchError::Document)?;
    if matches!(input, LockInput::Current(previous) if previous == &text) {
        return input.verify_unchanged(dir);
    }
    let path = dir.join(FILE_NAME);
    let legacy = dir.join(LEGACY_FILE_NAME);
    let temporary = dir.join(format!(
        ".{FILE_NAME}.{}.{}.tmp",
        std::process::id(),
        STAGING.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file =
        File::create_new(&temporary).map_err(|error| io_error("create", &temporary, &error))?;
    let install = (|| -> Result<bool, FetchError> {
        file.write_all(text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|error| io_error("write", &temporary, &error))?;
        drop(file);
        input.verify_unchanged(dir)?;
        let installed = if matches!(input, LockInput::Current(_)) {
            fs::rename(&temporary, &path).map(|()| false)
        } else {
            stav_caps::publish_new_file(&temporary, &path)
        };
        installed.map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                FetchError::Code(
                    "E0723",
                    format!("another entry occupies `{}`", path.display()),
                    Some("preserve the competing entry and check its stored name. If it has a different name, move it aside before running `stav fetch` again".into()),
                )
            } else {
                io_error("install", &path, &error).into()
            }
        })
    })();
    let staging_name_remains = match install {
        Ok(remains) => remains,
        Err(error) => {
            fs::remove_file(&temporary).map_err(|error| io_error("remove", &temporary, &error))?;
            return Err(error);
        }
    };
    let after_install = |failure: io::Error| {
        if matches!(input, LockInput::Legacy(_)) {
            FetchError::Message(format!(
                "`{}` was installed. {failure}. {LOCK_CONFLICT_HELP}",
                path.display()
            ))
        } else {
            FetchError::Io(failure)
        }
    };
    if staging_name_remains {
        fs::remove_file(&temporary)
            .map_err(|error| after_install(io_error("remove", &temporary, &error)))?;
    }
    #[cfg(unix)]
    File::open(dir)
        .and_then(|file| file.sync_all())
        .map_err(|error| after_install(io_error("sync", dir, &error)))?;
    if let LockInput::Legacy(previous) = input {
        if read_lock_source(&legacy).map_err(after_install)? != *previous
            || read_lock_source(&path).map_err(after_install)? != text
        {
            return Err(FetchError::Code(
                "E0723",
                "a lock changed after migration installed the current lock".into(),
                Some(LOCK_CONFLICT_HELP.into()),
            ));
        }
        fs::remove_file(&legacy)
            .map_err(|error| after_install(io_error("remove", &legacy, &error)))?;
    }
    Ok(())
}

/// Unpacks `bytes` into the cache and returns the published tree. The tree
/// is compared with `expected`, the tree hash a lock names without its
/// `b3:`, before it is published.
fn unpack(
    cache: &Cache,
    url: &str,
    bytes: &[u8],
    limits: &FetchLimits,
    expected: Option<&str>,
) -> Result<Unpacked, FetchError> {
    let lower = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    let reader: Box<dyn Read> = if lower.ends_with(".tar.gz") {
        Box::new(GzDecoder::new(bytes))
    } else if lower.ends_with(".tar.xz") {
        let stream = Stream::new_stream_decoder(limits.xz, 0)
            .map_err(|error| FetchError::Message(error.to_string()))?;
        Box::new(XzDecoder::new_stream(bytes, stream))
    } else {
        return Err(FetchError::Message(
            "the URL is not a `.tar.gz` or `.tar.xz` archive".to_owned(),
        ));
    };
    let staging = cache.tmp().join(format!(
        "{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos()),
        STAGING.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&staging)?;
    let _guard =
        lock_file(File::create(staging.join(".lock"))?, false).map_err(FetchError::from)?;
    let tree = staging.join("tree");
    fs::create_dir_all(&tree)?;
    let result =
        extract(Bounded::new(reader, limits.stream()), &tree, limits).and_then(|expanded| {
            let root = package_root(&tree)?;
            let hash = stav::tree_hash(&root)?;
            if let Some(expected) = expected
                && expected != hash
            {
                return Err(FetchError::Code(
                    "E0722",
                    format!(
                        "the archive has the tree hash `b3:{hash}`, but the lock has `b3:{expected}`"
                    ),
                    None,
                ));
            }
            Ok(Unpacked { hash, expanded, root })
        });
    match result {
        Ok(unpacked) => {
            let target = cache.tree(&unpacked.hash);
            fs::create_dir_all(cache.pkgs())?;
            publish_tree(&unpacked.root, &target)?;
            let _ = fs::remove_dir_all(&staging);
            Ok(unpacked)
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            Err(error)
        }
    }
}

fn publish_tree(root: &Path, target: &Path) -> Result<(), FetchError> {
    let populated = || -> io::Result<bool> {
        let read =
            |path: &Path| read_entry_metadata(path, true).map_err(|error| read_error(path, &error));
        Ok(read(target)?.is_some_and(|entry| entry.is_dir())
            && read(&target.join(stav::manifest::FILE_NAME))?.is_some_and(|entry| entry.is_file()))
    };
    match target.symlink_metadata() {
        Ok(_) if populated()? => return Ok(()),
        Ok(_) => {
            exact_entry_metadata(target).map_err(|error| read_error(target, &error))?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(read_error(target, &error).into()),
    }
    sync_tree(root)?;
    match fs::rename(root, target) {
        Ok(()) => {
            if let Some(parent) = target.parent() {
                File::open(parent)?.sync_all()?;
            }
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists
            ) =>
        {
            if !populated()? {
                exact_entry_metadata(target).map_err(|error| read_error(target, &error))?;
            }
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

/// Returns the package root of an unpacked tree: its top level when that
/// holds the manifest, otherwise its single top-level directory when that
/// holds the manifest, which is what an archive of one directory holds.
fn package_root(tree: &Path) -> Result<PathBuf, FetchError> {
    let holds = |dir: &Path, name: &str| match exact_entry_metadata(&dir.join(name)) {
        Ok(entry) => Ok(entry.is_file()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    };
    let mut roots = vec![tree.to_path_buf()];
    let mut entries = fs::read_dir(tree)?;
    if let Some(only) = entries.next().transpose()?
        && entries.next().is_none()
        && only.file_type()?.is_dir()
    {
        roots.push(only.path());
    }
    let mut legacy = false;
    for root in roots {
        if holds(&root, stav::manifest::FILE_NAME)? {
            return Ok(root);
        }
        legacy |= holds(&root, "stav.pkg")?;
    }
    let help = match legacy {
        true => {
            "the manifest `stav.pkg` was renamed to `stav.pkg.stav`, so use an archive that holds it under the new name"
        }
        false => "pack the directory that holds `stav.pkg.stav`, or the files of that directory",
    };
    Err(FetchError::Code(
        "E0725",
        "the archive has no package root".to_owned(),
        Some(help.to_owned()),
    ))
}

/// A reader that fails once more than `limit` bytes were read, so that no
/// part of an archive escapes the limits.
struct Bounded<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> Bounded<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            remaining: limit,
        }
    }
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            let mut byte = [0];
            return match self.inner.read(&mut byte) {
                Ok(0) => Ok(0),
                Ok(_) => Err(io::Error::other(BEYOND_LIMITS)),
                Err(error) => Err(error),
            };
        }
        let length = buf
            .len()
            .min(self.remaining.min(usize::MAX as u64) as usize);
        let read = self.inner.read(&mut buf[..length])?;
        self.remaining -= read as u64;
        Ok(read)
    }
}

fn extract<R: Read>(reader: R, tree: &Path, limits: &FetchLimits) -> Result<u64, FetchError> {
    let refuse = |error: io::Error| {
        if error.to_string().contains(BEYOND_LIMITS) {
            FetchError::Message(format!(
                "{BEYOND_LIMITS}: the expanded limit is {} MiB and the entry limit is {}",
                limits.expanded / MIB,
                limits.entries
            ))
        } else {
            FetchError::Message(format!("the archive cannot be read: {error}"))
        }
    };
    let mut archive = tar::Archive::new(reader);
    let mut seen = BTreeSet::new();
    let mut count = 0usize;
    let mut expanded = 0u64;
    for entry in archive.entries().map_err(refuse)? {
        let entry = entry.map_err(refuse)?;
        if entry.header().entry_type().is_pax_global_extensions() {
            continue;
        }
        count += 1;
        if count > limits.entries {
            return Err(FetchError::Message(format!(
                "the archive has more entries than the entry limit of {}",
                limits.entries
            )));
        }
        let path = entry.path().map_err(refuse)?.into_owned();
        let relative = relative(&path, limits)?;
        let size = entry.size();
        expanded = expanded.saturating_add(size);
        if expanded > limits.expanded {
            return Err(FetchError::Message(format!(
                "the package is larger than the expanded limit of {} MiB",
                limits.expanded / MIB
            )));
        }
        match entry.header().entry_type() {
            tar::EntryType::Directory => {
                if let Some(relative) = &relative {
                    if !seen.insert(relative.clone()) {
                        return Err(duplicate(relative));
                    }
                    fs::create_dir_all(tree.join(relative)).map_err(refuse)?;
                }
            }
            tar::EntryType::Regular => {
                let relative = relative.ok_or_else(|| no_path(&path))?;
                if !seen.insert(relative.clone()) {
                    return Err(duplicate(&relative));
                }
                let mode = entry.header().mode().unwrap_or(0o644);
                let target = tree.join(&relative);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(refuse)?;
                }
                let mut file = File::create(&target).map_err(refuse)?;
                io::copy(&mut entry.take(size), &mut file).map_err(refuse)?;
                file.sync_all().map_err(refuse)?;
                if file.metadata().map_err(refuse)?.len() != size {
                    return Err(FetchError::Message(
                        "an archive entry ends before its size".to_owned(),
                    ));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
                    fs::set_permissions(&target, fs::Permissions::from_mode(mode))
                        .map_err(refuse)?;
                }
                #[cfg(not(unix))]
                let _ = mode;
            }
            _ => {
                return Err(FetchError::Message(
                    "the archive contains a link or a special file".to_owned(),
                ));
            }
        }
    }
    Ok(expanded)
}

fn duplicate(relative: &str) -> FetchError {
    FetchError::Message(format!("the archive has the entry `{relative}` twice"))
}

fn no_path(path: &Path) -> FetchError {
    FetchError::Message(format!(
        "the archive entry `{}` has no path",
        path.display()
    ))
}

/// Returns the components of an archive entry's path, joined by `/`, or
/// [`None`] when it names the tree's root.
fn relative(path: &Path, limits: &FetchLimits) -> Result<Option<String>, FetchError> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str().ok_or_else(|| {
                FetchError::Message(format!(
                    "the archive entry `{}` has a path that is not UTF-8",
                    path.display()
                ))
            })?),
            Component::CurDir => {}
            _ => {
                return Err(FetchError::Message(format!(
                    "the archive entry `{}` leaves its root",
                    path.display()
                )));
            }
        }
    }
    if parts.len() > limits.path_components {
        return Err(FetchError::Message(format!(
            "the archive entry `{}` has more than {} path components",
            path.display(),
            limits.path_components
        )));
    }
    let relative = parts.join("/");
    if relative.len() > limits.path_bytes {
        return Err(FetchError::Message(format!(
            "the archive entry `{}` has a path longer than {} bytes",
            path.display(),
            limits.path_bytes
        )));
    }
    Ok((!relative.is_empty()).then_some(relative))
}

/// Fsyncs every file and directory of the tree, so that a published entry
/// is complete.
fn sync_tree(tree: &Path) -> Result<(), FetchError> {
    let mut stack = vec![tree.to_path_buf()];
    while let Some(directory) = stack.pop() {
        File::open(&directory)?.sync_all()?;
        for entry in fs::read_dir(&directory)? {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                File::open(&path)?.sync_all()?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "fetch_tests.rs"]
mod tests;
