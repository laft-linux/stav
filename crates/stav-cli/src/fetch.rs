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
use stav::{Diagnostic, Diagnostics, Lock, LockEntry, Span};

use crate::cache::{Cache, lock_file};
use crate::report::Emitter;
use crate::{Status, io_error, read_error};

const MIB: u64 = 1024 * 1024;
const TAR_BLOCK: u64 = 512;
const TIMEOUT: Duration = Duration::from_secs(600);
const BEYOND_LIMITS: &str = "the archive expands beyond its limits";
/// The archives that download at the same time.
const WORKERS: usize = 8;
/// Counts the staging directories of this process, so that two of them
/// never share a name.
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
    /// The directory that holds `stav.pkg`.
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
    /// The diagnostics of a package manifest that does not check.
    Manifest(Diagnostics),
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
    cache: &'a Cache,
    download: &'a dyn Download,
    limits: FetchLimits,
    update: Option<&'a str>,
    lock: &'a BTreeMap<String, LockEntry>,
    root: BTreeMap<String, String>,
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
    /// Every package that declares a name, with the URL it declares.
    dependents: BTreeMap<String, Vec<(String, String)>>,
    /// The expanded size of the archives that downloaded.
    expanded: u64,
    /// The packages that wait for a worker.
    queue: VecDeque<Job>,
    /// The jobs a worker is on.
    busy: usize,
    /// The first package that two manifests declare at two URLs, with the
    /// URL that lost. Its message is built once the workers stopped.
    conflict: Option<(String, String)>,
    /// The error that stopped the workers.
    failure: Option<FetchError>,
}

/// A package that a manifest declares.
struct Job {
    name: String,
    url: String,
}

impl<'a> Fetcher<'a> {
    fn new(
        cache: &'a Cache,
        download: &'a dyn Download,
        limits: FetchLimits,
        update: Option<&'a str>,
        lock: &'a BTreeMap<String, LockEntry>,
        root: BTreeMap<String, String>,
    ) -> Self {
        Self {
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
    /// package was fetched. A failure comes first, since it stops the
    /// workers before every package that declares the name is known.
    fn run(&self) -> Result<BTreeMap<String, LockEntry>, FetchError> {
        if self.root.is_empty() {
            return Ok(BTreeMap::new());
        }
        self.state().queue = self
            .root
            .iter()
            .map(|(name, url)| Job {
                name: name.clone(),
                url: url.clone(),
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
        let url = self.root.get(name).cloned().unwrap_or(job.url);
        let url = url.as_str();
        {
            let mut state = self.state();
            let taken = state.packages.get(name).map(|entry| entry.url.as_str());
            match taken {
                Some(taken) if taken == url => return Ok(()),
                Some(_) => {
                    state
                        .conflict
                        .get_or_insert((job.name.clone(), url.to_owned()));
                    return Ok(());
                }
                None => {}
            }
            state.packages.insert(
                job.name.clone(),
                LockEntry {
                    version: String::new(),
                    url: url.to_owned(),
                    hash: String::new(),
                },
            );
        }
        let forced = match self.update {
            Some("") => true,
            Some(one) => one == name,
            None => false,
        };
        let locked = self
            .lock
            .get(name)
            .filter(|entry| entry.url == url)
            .cloned();
        if !forced
            && let Some(entry) = self.lock.get(name)
            && entry.url != url
        {
            return Err(FetchError::Code(
                "E0723",
                format!(
                    "the lock names `{}` for `{name}`, but the manifest declares `{url}`",
                    entry.url
                ),
                None,
            ));
        }
        let cached = locked.as_ref().and_then(|entry| {
            let tree = self.cache.tree(entry.tree_hex());
            tree.is_dir().then_some((entry.clone(), tree))
        });
        if let Some((_, tree)) = &cached
            && !tree.join("stav.pkg").is_file()
        {
            return Err(FetchError::Code(
                "E0721",
                format!("`{name}` is locked, but its tree in the cache has no manifest"),
                Some(format!("remove `{}` and run `stav fetch`", tree.display())),
            ));
        }
        let (locked, cached) = if forced {
            (None, None)
        } else {
            (locked, cached)
        };
        let (tree, hash) = match cached {
            Some((entry, tree)) => (tree, entry.tree_hex().to_owned()),
            None => {
                let expected = locked.as_ref().map(LockEntry::tree_hex);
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
        let manifest = self.manifest(name, &tree)?;
        let entry = locked.unwrap_or_else(|| LockEntry {
            version: manifest.version.clone(),
            url: url.to_owned(),
            hash: format!("b3:{hash}"),
        });
        let mut state = self.state();
        state.packages.insert(job.name.clone(), entry);
        for (dep, url) in manifest.deps {
            state
                .dependents
                .entry(dep.clone())
                .or_default()
                .push((job.name.clone(), url.clone()));
            state.queue.push_back(Job { name: dep, url });
        }
        self.idle.notify_all();
        Ok(())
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

    fn manifest(&self, name: &str, tree: &Path) -> Result<stav::Manifest, FetchError> {
        let path = tree.join("stav.pkg");
        let source = fs::read_to_string(&path).map_err(|error| {
            FetchError::Message(format!(
                "`{name}`: cannot read `{}`: {error}",
                path.display()
            ))
        })?;
        stav::manifest::check(&source).map_err(FetchError::Manifest)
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

/// The error of a package that two manifests declare at two URLs: the two
/// URLs in alphabetical order, and every package that declares it.
fn conflict(state: &State, name: &str, url: &str) -> FetchError {
    let mut urls = [state.packages[name].url.as_str(), url];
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

/// Fetches the dependencies of the manifest in `dir` into `cache`, and
/// writes their lock to the `stav.lock` next to it.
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
    let manifest_path = dir.join("stav.pkg");
    let source =
        fs::read_to_string(&manifest_path).map_err(|error| read_error(&manifest_path, &error))?;
    let manifest = stav::manifest::check(&source).map_err(FetchError::Manifest)?;
    let lock_path = dir.join("stav.lock");
    let lock = read_lock(&lock_path).map_err(|message| FetchError::Code("E0723", message, None))?;
    fs::create_dir_all(cache.pkgs()).map_err(|error| io_error("create", &cache.pkgs(), &error))?;
    fs::create_dir_all(cache.tmp()).map_err(|error| io_error("create", &cache.tmp(), &error))?;
    cache.clean_tmp()?;
    let packages = Fetcher::new(
        cache,
        download,
        limits,
        update,
        &lock.packages,
        manifest.deps,
    )
    .run()?;
    write_lock(&lock_path, &Lock { packages })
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
        FetchError::Manifest(diagnostics) => {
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

fn read_lock(path: &Path) -> Result<Lock, String> {
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Lock::new()),
        Err(error) => return Err(format!("cannot read `{}`: {error}", path.display())),
    };
    Lock::parse(&source).map_err(|error| format!("`{}` {error}", path.display()))
}

fn write_lock(path: &Path, lock: &Lock) -> Result<(), FetchError> {
    let text = lock.to_json();
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let mut file = File::create(PathBuf::from(&temporary))?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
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
            let hash = tree_hash(&root)?;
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
            sync_tree(&unpacked.root)?;
            match fs::rename(&unpacked.root, &target) {
                Ok(()) => {
                    if let Some(parent) = target.parent() {
                        File::open(parent)?.sync_all()?;
                    }
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists
                    ) => {}
                Err(error) => return Err(error.into()),
            }
            let _ = fs::remove_dir_all(&staging);
            Ok(unpacked)
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            Err(error)
        }
    }
}

/// Returns the package root of an unpacked tree: its top level when that
/// holds the manifest, otherwise its single top-level directory when that
/// holds the manifest, which is what an archive of one directory holds.
fn package_root(tree: &Path) -> Result<PathBuf, FetchError> {
    if tree.join("stav.pkg").is_file() {
        return Ok(tree.to_path_buf());
    }
    let mut entries = fs::read_dir(tree)?;
    let only = entries.next().transpose()?;
    if let Some(entry) = &only
        && entries.next().is_none()
        && entry.file_type()?.is_dir()
        && entry.path().join("stav.pkg").is_file()
    {
        return Ok(entry.path());
    }
    Err(FetchError::Code(
        "E0725",
        "the archive has no package root".to_owned(),
        Some("pack the directory that holds `stav.pkg`, or the files of that directory".to_owned()),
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

/// Returns the tree hash: BLAKE3 of the canonical listing of the tree. Each
/// line gives the entry's kind, whether it is executable, and the length
/// of its path, so that no two trees share a listing.
fn tree_hash(tree: &Path) -> Result<String, FetchError> {
    let mut entries = Vec::new();
    walk(tree, tree, &mut entries)?;
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut listing = String::new();
    for (_, line) in entries {
        listing.push_str(&line);
    }
    Ok(blake3::hash(listing.as_bytes()).to_hex().to_string())
}

fn walk(root: &Path, directory: &Path, out: &mut Vec<(String, String)>) -> Result<(), FetchError> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .map_err(|_| FetchError::Message("a tree entry leaves its root".to_owned()))?;
        let relative = relative
            .components()
            .map(|component| {
                component
                    .as_os_str()
                    .to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| FetchError::Message("a tree entry is not UTF-8".to_owned()))
            })
            .collect::<Result<Vec<_>, _>>()?
            .join("/");
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            out.push((
                relative.clone(),
                format!("d {}:{relative}\n", relative.len()),
            ));
            walk(root, &path, out)?;
        } else if metadata.is_file() {
            let hash = blake3::hash(&fs::read(&path)?).to_hex().to_string();
            out.push((
                relative.clone(),
                format!(
                    "f {} {}:{relative} {hash}\n",
                    if executable(&metadata) { "x" } else { "-" },
                    relative.len()
                ),
            ));
        } else {
            return Err(FetchError::Message(format!(
                "the package contains `{relative}`, which is not a file or a directory"
            )));
        }
    }
    Ok(())
}

fn executable(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        false
    }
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
