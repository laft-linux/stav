//! The `fetch` command: resolves the manifest's dependencies, downloads and
//! unpacks them into the cache, and writes the lock.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use liblzma::read::XzDecoder;
use liblzma::stream::Stream;
use serde::{Deserialize, Serialize};
use stav::{Diagnostic, Diagnostics, Span};

use crate::report::Emitter;
use crate::{Status, io_error, read_error};

const MIB: u64 = 1024 * 1024;
const TAR_BLOCK: u64 = 512;
const TIMEOUT: Duration = Duration::from_secs(600);
const BEYOND_LIMITS: &str = "the archive expands beyond its limits";

/// The dependencies of a package in the lock.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct LockEntry {
    version: String,
    url: String,
    hash: String,
}

/// The lock file, next to the manifest.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct LockFile {
    format: u32,
    packages: BTreeMap<String, LockEntry>,
}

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
    /// A code and its message, about the dependencies or the lock.
    Code(&'static str, String),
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

/// The packages in the cache.
struct Cache {
    base: PathBuf,
}

impl Cache {
    fn discover() -> Result<Self, FetchError> {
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
                FetchError::Message(
                    "there is no cache directory: set XDG_CACHE_HOME or HOME to an absolute path"
                        .to_owned(),
                )
            })?;
        Ok(Self {
            base: base.join("stav"),
        })
    }

    fn pkgs(&self) -> PathBuf {
        self.base.join("pkgs")
    }

    fn tmp(&self) -> PathBuf {
        self.base.join("tmp")
    }

    fn tree(&self, hash: &str) -> PathBuf {
        self.pkgs().join(format!("b3-{hash}"))
    }

    /// Removes the staging directories whose lock no running fetch holds.
    fn clean_tmp(&self) -> Result<(), FetchError> {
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

/// Downloads an archive.
trait Download {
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

/// An unpacked package, before it is looked up in the cache.
#[derive(Debug)]
struct Unpacked {
    hash: String,
    expanded: u64,
}

/// The fetcher.
struct Fetcher<'a> {
    cache: &'a Cache,
    download: &'a dyn Download,
    limits: FetchLimits,
    update: Option<&'a str>,
    lock: &'a BTreeMap<String, LockEntry>,
    packages: BTreeMap<String, LockEntry>,
    dependents: BTreeMap<String, Vec<(String, String)>>,
    expanded: u64,
    root: BTreeMap<String, String>,
}

impl Fetcher<'_> {
    fn fetch(&mut self, name: &str, url: &str, dependent: &str) -> Result<LockEntry, FetchError> {
        let url = self
            .root
            .get(name)
            .cloned()
            .unwrap_or_else(|| url.to_owned());
        let url = url.as_str();
        if let Some(entry) = self.packages.get(name) {
            if entry.url == url {
                return Ok(entry.clone());
            }
            let mut names: Vec<&str> = self
                .dependents
                .get(name)
                .map(|list| {
                    list.iter()
                        .map(|(dependent, _)| dependent.as_str())
                        .collect()
                })
                .unwrap_or_default();
            names.push(dependent);
            names.sort_unstable();
            names.dedup();
            let names: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
            return Err(FetchError::Code(
                "E0720",
                format!(
                    "`{name}` has two URLs: `{}` and `{url}`, and {} depend on it",
                    entry.url,
                    names.join(", ")
                ),
            ));
        }
        let forced = match self.update {
            Some("") => true,
            Some(one) => one == name,
            None => false,
        };
        let locked = if forced {
            None
        } else {
            match self.lock.get(name) {
                Some(entry) if entry.url == url => Some(entry.clone()),
                Some(entry) => {
                    return Err(FetchError::Code(
                        "E0723",
                        format!(
                            "the lock names `{}` for `{name}`, but the manifest declares `{url}`",
                            entry.url
                        ),
                    ));
                }
                None => None,
            }
        };
        let (tree, hash) = match locked
            .as_ref()
            .filter(|entry| self.cache.tree(hash_hex(&entry.hash)).is_dir())
        {
            Some(entry) => (
                self.cache.tree(hash_hex(&entry.hash)),
                hash_hex(&entry.hash).to_owned(),
            ),
            None => {
                let expected = locked.as_ref().map(|entry| entry.hash.as_str());
                let unpacked = self.download_and_unpack(name, url, expected)?;
                self.expanded += unpacked.expanded;
                if self.expanded > self.limits.total {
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
        self.packages.insert(name.to_owned(), entry.clone());
        for (dep, url) in manifest.deps {
            self.dependents
                .entry(dep.clone())
                .or_default()
                .push((name.to_owned(), url.clone()));
            self.fetch(&dep, &url, name)?;
        }
        Ok(entry)
    }

    fn download_and_unpack(
        &mut self,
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

/// Runs `fetch`.
///
/// # Errors
///
/// Returns an error when the manifest cannot be read, a cache directory
/// cannot be used, or the lock cannot be written.
pub(crate) fn run(args: &FetchArgs, emitter: &Emitter) -> io::Result<Status> {
    let limits = match args.limits() {
        Ok(limits) => limits,
        Err(error) => return report(error, emitter),
    };
    let manifest_path = args.dir.join("stav.pkg");
    let source =
        fs::read_to_string(&manifest_path).map_err(|error| read_error(&manifest_path, &error))?;
    let manifest = match stav::manifest::check(&source) {
        Ok(manifest) => manifest,
        Err(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            return Ok(Status::Failure);
        }
    };
    let lock_path = args.dir.join("stav.lock");
    let lock = match read_lock(&lock_path) {
        Ok(lock) => lock,
        Err(message) => return report(FetchError::Code("E0723", message), emitter),
    };
    let cache = match Cache::discover() {
        Ok(cache) => cache,
        Err(error) => return report(error, emitter),
    };
    fs::create_dir_all(cache.pkgs()).map_err(|error| io_error("create", &cache.pkgs(), &error))?;
    fs::create_dir_all(cache.tmp()).map_err(|error| io_error("create", &cache.tmp(), &error))?;
    if let Err(error) = cache.clean_tmp() {
        return report(error, emitter);
    }
    let update = args.update.as_deref();
    let http = Http::new();
    let mut fetcher = Fetcher {
        cache: &cache,
        download: &http,
        limits,
        update,
        lock: &lock.packages,
        packages: BTreeMap::new(),
        dependents: BTreeMap::new(),
        expanded: 0,
        root: manifest.deps,
    };
    let deps: Vec<(String, String)> = fetcher.root.clone().into_iter().collect();
    for (name, url) in deps {
        if let Err(error) = fetcher.fetch(&name, &url, "the root manifest") {
            return report(error, emitter);
        }
    }
    let lock = LockFile {
        format: 1,
        packages: fetcher.packages,
    };
    if let Err(error) = write_lock(&lock_path, &lock) {
        return report(error, emitter);
    }
    Ok(Status::Success)
}

/// Reports `error` and returns the status of the command.
fn report(error: FetchError, emitter: &Emitter) -> io::Result<Status> {
    match error {
        FetchError::Code(code, message) => {
            emitter.diagnostic(&Diagnostic::error(code, Span { start: 0, end: 0 }, message))?;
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

fn read_lock(path: &Path) -> Result<LockFile, String> {
    let source = match fs::read_to_string(path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(LockFile {
                format: 1,
                packages: BTreeMap::new(),
            });
        }
        Err(error) => return Err(format!("cannot read `{}`: {error}", path.display())),
    };
    let lock: LockFile = serde_json::from_str(&source)
        .map_err(|error| format!("`{}` is not a lock file: {error}", path.display()))?;
    if lock.format != 1 {
        return Err(format!(
            "`{}` has the lock format {}, but this Stav reads format 1",
            path.display(),
            lock.format
        ));
    }
    Ok(lock)
}

fn write_lock(path: &Path, lock: &LockFile) -> Result<(), FetchError> {
    let text = lock_json(lock)?;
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

/// Returns the canonical JSON of the lock: sorted keys and stable
/// indentation.
fn lock_json(lock: &LockFile) -> Result<String, FetchError> {
    let mut root = serde_json::Map::new();
    root.insert("format".to_owned(), serde_json::json!(lock.format));
    let mut packages = serde_json::Map::new();
    for (name, entry) in &lock.packages {
        let mut fields = serde_json::Map::new();
        fields.insert("hash".to_owned(), serde_json::json!(entry.hash));
        fields.insert("url".to_owned(), serde_json::json!(entry.url));
        fields.insert("version".to_owned(), serde_json::json!(entry.version));
        packages.insert(name.clone(), serde_json::Value::Object(fields));
    }
    root.insert("packages".to_owned(), serde_json::Value::Object(packages));
    let mut text =
        serde_json::to_string_pretty(&serde_json::Value::Object(root)).map_err(io::Error::other)?;
    text.push('\n');
    Ok(text)
}

fn hash_hex(hash: &str) -> &str {
    hash.strip_prefix("b3:").unwrap_or(hash)
}

/// Unpacks `bytes` into the cache and returns the published tree. The tree
/// is compared with `expected` before it is published.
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
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos())
    ));
    fs::create_dir_all(&staging)?;
    let _guard = lock_file(File::create(staging.join(".lock"))?, false)?;
    let tree = staging.join("tree");
    fs::create_dir_all(&tree)?;
    let result =
        extract(Bounded::new(reader, limits.stream()), &tree, limits).and_then(|expanded| {
            let hash = tree_hash(&tree)?;
            if let Some(expected) = expected
                && hash_hex(expected) != hash
            {
                return Err(FetchError::Code(
                    "E0722",
                    format!(
                        "the archive has the tree hash `b3:{hash}`, but the lock has `{expected}`"
                    ),
                ));
            }
            Ok(Unpacked { hash, expanded })
        });
    match result {
        Ok(unpacked) => {
            let target = cache.tree(&unpacked.hash);
            fs::create_dir_all(cache.pkgs())?;
            sync_tree(&tree)?;
            match fs::rename(&tree, &target) {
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
        count += 1;
        if count > limits.entries {
            return Err(FetchError::Message(format!(
                "the archive has more entries than the entry limit of {}",
                limits.entries
            )));
        }
        let entry = entry.map_err(refuse)?;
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

#[cfg(unix)]
fn lock_file(file: File, nonblocking: bool) -> Result<nix::fcntl::Flock<File>, FetchError> {
    let arg = if nonblocking {
        nix::fcntl::FlockArg::LockExclusiveNonblock
    } else {
        nix::fcntl::FlockArg::LockExclusive
    };
    nix::fcntl::Flock::lock(file, arg).map_err(|(_, error)| FetchError::Message(error.to_string()))
}

#[cfg(not(unix))]
fn lock_file(file: File, _nonblocking: bool) -> Result<File, FetchError> {
    Ok(file)
}

#[cfg(test)]
#[path = "fetch_tests.rs"]
mod tests;
