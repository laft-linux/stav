use std::ffi::OsStr;
use std::fs;
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use super::*;

impl TempDir {
    fn new() -> Self {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/fetch-tests")
            .join(format!(
                "{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("the test directory is writable");
        Self { path }
    }
}

struct TempDir {
    path: PathBuf,
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

type Entry<'a> = (&'a str, &'a str, u32);

const FILE: u32 = 0o644;
const EXECUTABLE: u32 = 0o755;

/// Builds a tar archive of files with their modes.
fn tar_of(files: &[Entry<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (path, content, mode) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(*mode);
        header.set_cksum();
        builder
            .append_data(&mut header, path, content.as_bytes())
            .expect("the file goes in the archive");
    }
    builder.into_inner().expect("the archive ends")
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    gzip_with_level(bytes, flate2::Compression::default())
}

fn gzip_with_level(bytes: &[u8], level: flate2::Compression) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), level);
    encoder.write_all(bytes).expect("the archive compresses");
    encoder.finish().expect("the archive compresses")
}

fn archive(files: &[Entry<'_>]) -> Vec<u8> {
    gzip(&tar_of(files))
}

fn xz_archive(files: &[Entry<'_>]) -> Vec<u8> {
    let mut encoder = liblzma::write::XzEncoder::new(Vec::new(), 6);
    encoder
        .write_all(&tar_of(files))
        .expect("the archive compresses");
    encoder.finish().expect("the archive compresses")
}

/// Builds an archive whose first record is a GNU long-name record of
/// `size` bytes.
fn long_name_archive(size: usize) -> Vec<u8> {
    let mut header = tar::Header::new_gnu();
    header.set_size(size as u64);
    header.set_entry_type(tar::EntryType::GNULongName);
    header.set_cksum();
    let data = vec![b'a'; size];
    let mut builder = tar::Builder::new(Vec::new());
    builder
        .append(&header, data.as_slice())
        .expect("the record goes in the archive");
    gzip(&builder.into_inner().expect("the archive ends"))
}

struct MapDownload(BTreeMap<String, Vec<u8>>);

impl Download for MapDownload {
    fn download(&self, url: &str, _limit: u64) -> Result<Vec<u8>, String> {
        self.0
            .get(url)
            .cloned()
            .ok_or_else(|| format!("no archive at `{url}`"))
    }
}

fn new_cache(temp: &TempDir) -> Cache {
    let cache = Cache::at(temp.path.join("cache"));
    fs::create_dir_all(cache.pkgs()).expect("the cache is writable");
    fs::create_dir_all(cache.tmp()).expect("the cache is writable");
    cache
}

fn manifest(source: &str) -> stav::Manifest {
    stav::manifest::check(source).expect("the manifest checks")
}

fn fetcher<'a>(
    dir: &'a Path,
    cache: &'a Cache,
    download: &'a dyn Download,
    root: &stav::Manifest,
    lock: &'a BTreeMap<String, LockEntry>,
    update: Option<&'a str>,
) -> Fetcher<'a> {
    Fetcher::new(
        dir,
        cache,
        download,
        FetchLimits::default(),
        update,
        lock,
        root.deps.clone(),
    )
}

/// The archives a fetch asked for, in that order.
#[derive(Default)]
struct Asked(Mutex<Vec<String>>);

/// Downloads from a map and records every URL.
struct Recording<'a>(&'a Asked, MapDownload);

impl Download for Recording<'_> {
    fn download(&self, url: &str, limit: u64) -> Result<Vec<u8>, String> {
        self.0
            .0
            .lock()
            .expect("the list is writable")
            .push(url.to_owned());
        self.1.download(url, limit)
    }
}

/// Downloads from a map. Every URL in `gated` must download while two
/// other gated ones do, or the download fails.
struct Together(BTreeSet<String>, Mutex<usize>, Condvar, MapDownload);

impl Download for Together {
    fn download(&self, url: &str, limit: u64) -> Result<Vec<u8>, String> {
        if self.0.contains(url) {
            let mut count = self
                .1
                .lock()
                .expect("a count is never held by a panicking thread");
            *count += 1;
            self.2.notify_all();
            let (count, _) = self
                .2
                .wait_timeout_while(count, Duration::from_secs(10), |count| *count < 3)
                .expect("a count is never held by a panicking thread");
            if *count < 3 {
                return Err(format!("`{url}` was downloaded alone"));
            }
        }
        self.3.download(url, limit)
    }
}

fn tree_of(cache: &Cache, unpacked: &Unpacked) -> PathBuf {
    cache.tree(&unpacked.hash)
}

fn limits(entries: usize, expanded: u64) -> FetchLimits {
    FetchLimits {
        entries,
        expanded,
        ..Default::default()
    }
}

fn root_with(deps: &[(&str, &str)]) -> stav::Manifest {
    let mut source = String::from("name = \"root\"\nversion = \"1.0.0\"\n");
    for (name, url) in deps {
        source.push_str(&format!("deps.{name}.url = \"{url}\"\n"));
    }
    manifest(&source)
}

fn downloads<const N: usize>(urls: [&str; N], files: [Vec<u8>; N]) -> MapDownload {
    MapDownload(
        urls.into_iter()
            .map(str::to_owned)
            .zip(files)
            .collect::<BTreeMap<_, _>>(),
    )
}

fn entry(version: &str, url: &str, hash: &str) -> LockEntry {
    LockEntry::Url {
        version: version.to_owned(),
        url: url.to_owned(),
        hash: hash.to_owned(),
    }
}

/// Returns the tree hash of a downloaded package of a lock.
fn hex_of(entry: &LockEntry) -> &str {
    entry
        .tree_hex()
        .expect("a downloaded package of a lock has a tree hash")
}

/// Writes the package `name` into the directory `name` below `dir`, with
/// `source` as its manifest.
fn local(dir: &Path, name: &str, source: &str, files: &[(&str, &str)]) {
    let tree = dir.join(name);
    let all = [("stav.pkg.stav", source)]
        .into_iter()
        .chain(files.iter().copied());
    for (path, text) in all {
        let target = tree.join(path);
        fs::create_dir_all(target.parent().expect("a parent")).expect("the tree is writable");
        fs::write(target, text).expect("the file is written");
    }
}

const A: &str = "name = \"a\"\nversion = \"1.2.3\"\n";
const A_URL: &str = "https://e.com/a.tar.gz";
const B_URL: &str = "https://e.com/b.tar.gz";

#[test]
fn a_legacy_lock_preserves_its_cached_pin_and_fetch_is_byte_stable() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    fs::write(
        temp.path.join(stav::manifest::FILE_NAME),
        format!("{A}deps.a.url = \"{A_URL}\"\n"),
    )
    .unwrap();
    let hash = "a".repeat(64);
    let tree = cache.tree(&hash);
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join(stav::manifest::FILE_NAME), A).unwrap();
    let legacy = temp.path.join(LEGACY_FILE_NAME);
    let json = format!(
        r#"{{"format":1,"packages":{{"a":{{"version":"pinned","url":"{A_URL}","hash":"b3:{hash}"}}}}}}"#
    );
    fs::write(&legacy, &json).unwrap();
    let expected = Lock::parse_legacy_json(&json).unwrap();
    let fetch = || {
        fetch_into(
            &temp.path,
            &cache,
            &downloads([], []),
            FetchLimits::default(),
            None,
        )
    };
    fetch().unwrap();
    let path = temp.path.join(FILE_NAME);
    let first = fs::read_to_string(&path).unwrap();
    assert!(first.starts_with("# Generated by stav fetch.\n"));
    assert_eq!(Lock::parse(&first).unwrap(), expected);
    assert_eq!(stav::format(&first).unwrap(), first);
    assert!(!legacy.exists());
    fetch().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), first);
}

#[test]
fn invalid_locks_survive_an_explicit_update() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    fs::write(temp.path.join(stav::manifest::FILE_NAME), A).unwrap();
    for (name, source) in [
        (FILE_NAME, r#"{"format":1,"packages":{}}"#),
        (FILE_NAME, "format = 2\npackages = exact({})\n"),
        (FILE_NAME, "let n = 1\nformat = n\npackages = exact({})\n"),
        (LEGACY_FILE_NAME, "{"),
        (LEGACY_FILE_NAME, r#"{"format":2,"packages":{}}"#),
        (
            LEGACY_FILE_NAME,
            r#"{"format":1,"packages":{"a":{"version":"1","path":"a"},"a":{"version":"2","path":"b"}}}"#,
        ),
        (
            LEGACY_FILE_NAME,
            r#"{"format":1,"packages":{"a":{"version":"1","url":"x","hash":"b3:abcd"}}}"#,
        ),
        (
            LEGACY_FILE_NAME,
            r#"{"format":1,"packages":{"a":{"version":1,"path":"a"}}}"#,
        ),
    ] {
        let path = temp.path.join(name);
        fs::write(&path, source).unwrap();
        let result = fetch_into(
            &temp.path,
            &cache,
            &downloads([], []),
            FetchLimits::default(),
            Some(""),
        );
        if name == FILE_NAME {
            assert!(matches!(result, Err(FetchError::Document(_))), "{result:?}");
        } else {
            assert!(
                matches!(result, Err(FetchError::Code("E0723", _, _))),
                "{result:?}"
            );
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), source);
        fs::remove_file(path).unwrap();
        assert!(!temp.path.join(FILE_NAME).exists());
    }
}

#[test]
fn oversized_locks_are_refused_before_resolution() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    fs::write(temp.path.join(stav::manifest::FILE_NAME), A).unwrap();
    for name in [FILE_NAME, LEGACY_FILE_NAME] {
        let path = temp.path.join(name);
        let bytes = stav::MAX_SOURCE_LEN as u64 + 1;
        File::create_new(&path).unwrap().set_len(bytes).unwrap();
        let result = fetch_into(
            &temp.path,
            &cache,
            &downloads([], []),
            FetchLimits::default(),
            None,
        );
        assert!(
            matches!(result, Err(FetchError::Code("E0723", ref message, _)) if message.contains("larger than")),
            "{result:?}"
        );
        assert_eq!(fs::metadata(&path).unwrap().len(), bytes);
        fs::remove_file(path).unwrap();
        assert!(!temp.path.join(FILE_NAME).exists());
    }
}

#[test]
fn a_failed_download_preserves_the_legacy_lock() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    fs::write(
        temp.path.join(stav::manifest::FILE_NAME),
        format!("{A}deps.a.url = \"{A_URL}\"\n"),
    )
    .unwrap();
    let json = format!(
        r#"{{"format":1,"packages":{{"a":{{"version":"1","url":"{A_URL}","hash":"b3:{}"}}}}}}"#,
        "a".repeat(64)
    );
    let path = temp.path.join(LEGACY_FILE_NAME);
    fs::write(&path, &json).unwrap();
    let result = fetch_into(
        &temp.path,
        &cache,
        &downloads([A_URL], [archive(&[("stav.pkg.stav", A, FILE)])]),
        FetchLimits::default(),
        None,
    );
    assert!(
        matches!(result, Err(FetchError::Code("E0722", _, _))),
        "{result:?}"
    );
    assert_eq!(fs::read_to_string(path).unwrap(), json);
    assert!(!temp.path.join(FILE_NAME).exists());
}

#[test]
fn installing_a_lock_leaves_only_the_current_name() {
    for legacy in [false, true] {
        let temp = TempDir::new();
        if legacy {
            fs::write(
                temp.path.join(LEGACY_FILE_NAME),
                r#"{"format":1,"packages":{}}"#,
            )
            .unwrap();
        }
        let input = LockInput::read(&temp.path).unwrap();
        let lock = Lock::new();
        write_lock(&temp.path, &input, &lock).unwrap();
        assert_eq!(
            fs::read_to_string(temp.path.join(FILE_NAME)).unwrap(),
            lock.to_stav().unwrap()
        );
        assert_eq!(fs::read_dir(&temp.path).unwrap().count(), 1);
    }
}

#[test]
fn publishing_a_lock_preserves_a_competing_destination() {
    for legacy in [false, true] {
        let temp = TempDir::new();
        let old = temp.path.join(LEGACY_FILE_NAME);
        let json = r#"{"format":1,"packages":{}}"#;
        if legacy {
            fs::write(&old, json).unwrap();
        }
        let input = LockInput::read(&temp.path).unwrap();
        let path = temp.path.join(FILE_NAME);
        fs::write(&path, "competing file").unwrap();
        assert!(write_lock(&temp.path, &input, &Lock::new()).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "competing file");
        if legacy {
            assert_eq!(fs::read_to_string(old).unwrap(), json);
        }
        assert_eq!(
            fs::read_dir(&temp.path).unwrap().count(),
            1 + usize::from(legacy)
        );
    }
}

#[cfg(unix)]
#[test]
fn fetch_preserves_symbolic_links_and_refuses_pipes_at_either_lock_name() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    fs::write(temp.path.join(stav::manifest::FILE_NAME), A).unwrap();
    for name in [FILE_NAME, LEGACY_FILE_NAME] {
        let path = temp.path.join(name);
        let target = temp.path.join("target");
        std::os::unix::fs::symlink(&target, &path).unwrap();
        let fetch = || {
            fetch_into(
                &temp.path,
                &cache,
                &downloads([], []),
                FetchLimits::default(),
                None,
            )
        };
        assert!(matches!(fetch(), Err(FetchError::Code("E0723", _, _))));
        assert_eq!(fs::read_link(&path).unwrap(), target);
        assert!(!target.exists());
        let source = if name == FILE_NAME {
            "format = 1\npackages = exact({})\n"
        } else {
            r#"{"format":1,"packages":{}}"#
        };
        fs::write(&target, source).unwrap();
        assert!(matches!(fetch(), Err(FetchError::Code("E0723", _, _))));
        assert_eq!(fs::read_link(&path).unwrap(), target);
        assert_eq!(fs::read_to_string(&target).unwrap(), source);
        fs::remove_file(target).unwrap();
        fs::remove_file(&path).unwrap();
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
        assert!(matches!(fetch(), Err(FetchError::Code("E0723", _, _))));
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn lock_migration_is_refused_in_the_active_cache() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let tree = cache.tree(&"a".repeat(64));
    fs::create_dir(&tree).unwrap();
    fs::write(tree.join(stav::manifest::FILE_NAME), A).unwrap();
    let json = r#"{"format":1,"packages":{}}"#;
    let legacy = tree.join(LEGACY_FILE_NAME);
    fs::write(&legacy, json).unwrap();
    let error = fetch_into(
        &tree,
        &cache,
        &downloads([], []),
        FetchLimits::default(),
        None,
    )
    .unwrap_err();
    assert!(
        matches!(error, FetchError::Message(ref message) if message.contains("package cache")),
        "{error:?}"
    );
    assert_eq!(fs::read_to_string(legacy).unwrap(), json);
    assert!(!tree.join(FILE_NAME).exists());
}

#[test]
fn fetch_preserves_a_differently_spelled_current_lock_destination() {
    for migrating in [false, true] {
        let temp = TempDir::new();
        let cache = new_cache(&temp);
        fs::write(temp.path.join(stav::manifest::FILE_NAME), A).unwrap();
        let other = temp.path.join("STAV.LOCK.stav");
        let current = temp.path.join(FILE_NAME);
        let legacy = temp.path.join(LEGACY_FILE_NAME);
        let json = r#"{"format":1,"packages":{}}"#;
        if migrating {
            fs::write(&legacy, json).unwrap();
        }
        fs::write(&other, "ordinary file").unwrap();
        let occupied = current.exists();
        let result = fetch_into(
            &temp.path,
            &cache,
            &downloads([], []),
            FetchLimits::default(),
            None,
        );
        if occupied {
            assert!(
                matches!(result, Err(FetchError::Code("E0723", ref message, Some(ref help))) if message.contains("differently named") && help.contains("preserve") && help.contains("move it aside") && help.contains("stav fetch")),
                "{result:?}"
            );
            if migrating {
                assert_eq!(fs::read_to_string(&legacy).unwrap(), json);
            }
        } else {
            result.unwrap();
            assert!(current.is_file());
            assert!(!legacy.exists());
        }
        assert_eq!(fs::read_to_string(other).unwrap(), "ordinary file");
    }
}

#[test]
fn fresh_and_repeated_fetch_ignore_a_differently_spelled_legacy_lock() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    fs::write(temp.path.join(stav::manifest::FILE_NAME), A).unwrap();
    let other = temp.path.join("STAV.LOCK");
    fs::write(&other, "ordinary file").unwrap();
    let expected = Lock::new().to_stav().unwrap();
    for _ in 0..2 {
        fetch_into(
            &temp.path,
            &cache,
            &downloads([], []),
            FetchLimits::default(),
            None,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "ordinary file");
        assert_eq!(
            fs::read_to_string(temp.path.join(FILE_NAME)).unwrap(),
            expected
        );
    }
}

#[cfg(unix)]
#[test]
fn a_failed_directory_sync_keeps_both_locks_and_reports_recovery() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new();
    let project = temp.path.join("project");
    fs::create_dir(&project).unwrap();
    let cache = new_cache(&temp);
    fs::write(project.join(stav::manifest::FILE_NAME), A).unwrap();
    let json = r#"{"format":1,"packages":{}}"#;
    let legacy = project.join(LEGACY_FILE_NAME);
    fs::write(&legacy, json).unwrap();
    if project.join(LEGACY_FILE_NAME.to_ascii_uppercase()).exists() {
        return;
    }
    let permissions = project.metadata().unwrap().permissions();
    fs::set_permissions(&project, fs::Permissions::from_mode(0o311)).unwrap();
    let can_open = File::open(&project).is_ok();
    let fetch = || {
        fetch_into(
            &project,
            &cache,
            &downloads([], []),
            FetchLimits::default(),
            None,
        )
    };
    let result = fetch();
    fs::set_permissions(&project, permissions).unwrap();
    if can_open {
        result.unwrap();
        return;
    }
    assert!(
        matches!(result, Err(FetchError::Message(ref message)) if message.contains("was installed") && message.contains("cannot sync") && message.contains(LOCK_CONFLICT_HELP)),
        "{result:?}"
    );
    assert_eq!(fs::read_to_string(legacy).unwrap(), json);
    assert_eq!(
        fs::read_to_string(project.join(FILE_NAME)).unwrap(),
        Lock::new().to_stav().unwrap()
    );
    assert!(matches!(
        fetch(),
        Err(FetchError::Code("E0723", _, Some(_)))
    ));
    assert_eq!(fs::read_dir(project).unwrap().count(), 3);
}

#[test]
fn a_package_is_unpacked() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let bytes = archive(&[("stav.pkg.stav", A, FILE), ("lib.stav", "x = 1\n", FILE)]);
    let unpacked =
        unpack(&cache, A_URL, &bytes, &FetchLimits::default(), None).expect("the archive unpacks");
    assert!(tree_of(&cache, &unpacked).join("lib.stav").is_file());
    assert_eq!(unpacked.expanded, A.len() as u64 + 6);
    assert_eq!(unpacked.hash.len(), 64);
    assert!(cache.tree(&unpacked.hash).is_dir());
    assert_eq!(
        fs::read_dir(cache.tmp())
            .expect("the staging directory lists")
            .count(),
        0
    );
}

#[test]
fn the_hash_of_a_cache_tree_is_the_tree_hash_of_its_directory() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let bytes = archive(&[
        ("stav.pkg.stav", A, FILE),
        ("lib.stav", "x = 1\n", FILE),
        ("sub/notes.md", "notes\n", EXECUTABLE),
    ]);
    let unpacked =
        unpack(&cache, A_URL, &bytes, &FetchLimits::default(), None).expect("the archive unpacks");
    assert_eq!(
        stav::tree_hash(&tree_of(&cache, &unpacked)).expect("the tree is hashed"),
        unpacked.hash
    );
}

#[test]
fn a_path_dependency_is_locked_by_its_path() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    local(&temp.path, "a", A, &[("lib.stav", "x = 1\n")]);
    let root = manifest("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"a\"\n");
    let download = MapDownload(BTreeMap::new());
    let stale = BTreeMap::from([(
        "a".to_owned(),
        LockEntry::Path {
            version: "0.0.1".to_owned(),
            path: "a".to_owned(),
        },
    )]);
    let packages = fetcher(&temp.path, &cache, &download, &root, &stale, None)
        .run()
        .expect("the package is read");
    assert_eq!(
        packages,
        BTreeMap::from([(
            "a".to_owned(),
            LockEntry::Path {
                version: "1.2.3".to_owned(),
                path: "a".to_owned(),
            }
        )])
    );
    assert_eq!(
        fs::read_dir(cache.pkgs()).expect("packages list").count(),
        0
    );
}

#[test]
fn the_url_dependencies_of_a_path_dependency_are_fetched() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    local(
        &temp.path,
        "a",
        "name = \"a\"\nversion = \"1.2.3\"\ndeps.b.url = \"https://e.com/b.tar.gz\"\n",
        &[("lib.stav", "x = 1\n")],
    );
    let root = manifest("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"a\"\n");
    let download = downloads(
        [B_URL],
        [archive(&[(
            "stav.pkg.stav",
            "name = \"b\"\nversion = \"2.0.0\"\n",
            FILE,
        )])],
    );
    let packages = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect("the packages resolve");
    assert!(matches!(&packages["a"], LockEntry::Path { path, .. } if path == "a"));
    let LockEntry::Url { version, url, hash } = &packages["b"] else {
        panic!("`b` is downloaded: {:?}", packages["b"]);
    };
    assert_eq!(version, "2.0.0");
    assert_eq!(url, B_URL);
    assert!(cache.tree(&hash[3..]).is_dir());
}

#[test]
fn a_path_dependency_inside_a_package_is_e0726() {
    let inside = "name = \"a\"\nversion = \"1.2.3\"\ndeps.b.path = \"../b\"\n";
    let e0726 = |error: &FetchError| matches!(error, FetchError::Document(d) if d.iter().any(|e| e.diagnostic.code == "E0726"));

    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg.stav", inside, FILE)])]);
    let error = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect_err("a downloaded package names no path");
    assert!(e0726(&error), "{error:?}");
    let header = header_of(&error);
    assert!(
        header.contains("/pkgs/b3-") && header.ends_with("/stav.pkg.stav:3:15"),
        "{header}"
    );

    let temp = TempDir::new();
    let cache = new_cache(&temp);
    local(&temp.path, "a", inside, &[]);
    let root = manifest("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"a\"\n");
    let download = MapDownload(BTreeMap::new());
    let error = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect_err("a package by path names no path");
    assert!(e0726(&error), "{error:?}");
    assert_eq!(
        header_of(&error),
        format!(
            "--> {}:3:15",
            temp.path.join("a").join("stav.pkg.stav").display()
        ),
        "{error:?}"
    );
}

/// Returns the location line of the first diagnostic of the manifest
/// error `error`, without its indentation.
fn header_of(error: &FetchError) -> String {
    let FetchError::Document(diagnostics) = error else {
        panic!("not a manifest error: {error:?}")
    };
    let text = diagnostics.to_string();
    text.lines()
        .find(|line| line.contains("-->"))
        .unwrap_or_else(|| panic!("no location line:\n{text}"))
        .trim()
        .to_owned()
}

#[test]
fn a_path_dependency_without_a_directory_names_the_directory() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = manifest("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"a\"\n");
    let download = MapDownload(BTreeMap::new());
    let error = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect_err("the directory does not exist");
    let FetchError::Message(message) = &error else {
        panic!("not a message: {error:?}")
    };
    assert_eq!(
        message,
        &format!(
            "`a`: cannot read `{}`: no such file or directory",
            temp.path.join("a").display()
        )
    );
}

#[test]
fn the_root_path_wins_over_the_url_of_a_package() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    local(&temp.path, "c", "name = \"c\"\nversion = \"1.0.0\"\n", &[]);
    let root = manifest(
        "name = \"root\"\nversion = \"1.0.0\"\ndeps.a.url = \"https://e.com/a.tar.gz\"\ndeps.c.path = \"c\"\n",
    );
    let download = downloads(
        [A_URL],
        [archive(&[(
            "stav.pkg.stav",
            "name = \"a\"\nversion = \"1.0.0\"\ndeps.c.url = \"https://e.com/a-c.tar.gz\"\n",
            FILE,
        )])],
    );
    let packages = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect("the root entry settles the name");
    assert_eq!(
        packages["c"],
        LockEntry::Path {
            version: "1.0.0".to_owned(),
            path: "c".to_owned()
        }
    );
}

#[test]
fn a_lock_whose_entry_is_a_url_for_a_path_is_e0723() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    local(&temp.path, "a", A, &[]);
    let root = manifest("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"a\"\n");
    let download = MapDownload(BTreeMap::new());
    let lock = BTreeMap::from([(
        "a".to_owned(),
        entry(
            "1.2.3",
            A_URL,
            "b3:dededededededededededededededededededededededededededededededede",
        ),
    )]);
    let error = fetcher(&temp.path, &cache, &download, &root, &lock, None)
        .run()
        .expect_err("the lock names a URL");
    assert!(
        matches!(&error, FetchError::Code("E0723", m, _) if m == "the lock names `https://e.com/a.tar.gz` for `a`, but the manifest declares `a`"),
        "{error:?}"
    );
}

#[test]
fn a_lock_entry_of_another_kind_is_e0723() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg.stav", A, FILE)])]);
    let lock = BTreeMap::from([(
        "a".to_owned(),
        LockEntry::Path {
            version: "1.2.3".to_owned(),
            path: A_URL.to_owned(),
        },
    )]);
    let error = fetcher(&temp.path, &cache, &download, &root, &lock, None)
        .run()
        .expect_err("a path entry stands for no download");
    assert!(
        matches!(&error, FetchError::Code("E0723", m, _) if m == "the lock names `https://e.com/a.tar.gz` for `a`, but the manifest declares `https://e.com/a.tar.gz`"),
        "{error:?}"
    );
}

#[test]
fn the_lock_of_a_path_dependency_is_written_and_checks() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let project = temp.path.join("project");
    fs::create_dir_all(&project).expect("the project directory is writable");
    fs::write(
        project.join("stav.pkg.stav"),
        "name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"../a\"\n",
    )
    .expect("the manifest is written");
    local(
        &temp.path,
        "a",
        "name = \"a\"\nversion = \"1.2.3\"\n",
        &[("lib.stav", "fn twice(n: Int) -> Int = n * 2\n")],
    );
    let download = MapDownload(BTreeMap::new());
    fetch_into(&project, &cache, &download, FetchLimits::default(), None)
        .expect("the fetch writes the lock");
    let text = fs::read_to_string(project.join(FILE_NAME)).expect("the lock is read");
    let lock = Lock::parse(&text).unwrap();
    assert_eq!(
        lock.packages["a"],
        LockEntry::Path {
            version: "1.2.3".into(),
            path: "../a".into()
        }
    );
    assert_eq!(text, lock.to_stav().unwrap());
    let packages = stav::Packages::from_lock(&project, cache.pkgs()).expect("the lock checks");
    assert_eq!(packages.len(), 1);
}

#[test]
fn an_xz_package_is_unpacked() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let bytes = xz_archive(&[("stav.pkg.stav", A, FILE)]);
    let unpacked = unpack(
        &cache,
        "https://e.com/a.tar.xz?token=1#x",
        &bytes,
        &FetchLimits::default(),
        None,
    )
    .expect("the xz archive unpacks");
    assert!(tree_of(&cache, &unpacked).join("stav.pkg.stav").is_file());
}

#[test]
fn a_wrapper_directory_becomes_the_package_root() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let files = [
        ("stav.pkg.stav", A, FILE),
        ("lib.stav", "fn twice(n: Int) -> Int = n * 2\n", FILE),
    ];
    let flat = unpack(
        &cache,
        A_URL,
        &archive(&files),
        &FetchLimits::default(),
        None,
    )
    .expect("the archive unpacks");
    let files = [
        ("greet-1.0.0/stav.pkg.stav", A, FILE),
        (
            "greet-1.0.0/lib.stav",
            "fn twice(n: Int) -> Int = n * 2\n",
            FILE,
        ),
    ];
    let wrapped = archive(&files);
    let other = unpack(
        &cache,
        A_URL,
        &wrapped,
        &FetchLimits::default(),
        Some(flat.hash.as_str()),
    )
    .expect("the wrapped archive unpacks to the locked tree");
    assert_eq!(other.hash, flat.hash);
    let tree = tree_of(&cache, &other);
    assert!(tree.join("stav.pkg.stav").is_file());
    assert_eq!(
        fs::read_dir(&tree).expect("the tree lists").count(),
        2,
        "the wrapper directory is gone"
    );
    assert_eq!(
        fs::read_dir(cache.tmp())
            .expect("the staging directory lists")
            .count(),
        0
    );
}

#[test]
fn an_archive_with_the_old_manifest_name_says_that_it_was_renamed() {
    for name in ["stav.pkg", "greet-1.0.0/stav.pkg"] {
        let temp = TempDir::new();
        let error = unpack(
            &new_cache(&temp),
            A_URL,
            &archive(&[(name, A, FILE)]),
            &FetchLimits::default(),
            None,
        )
        .expect_err("the archive has no manifest of the new name");
        let FetchError::Code("E0725", _, Some(help)) = &error else {
            panic!("{error:?}");
        };
        assert!(
            help.contains("`stav.pkg` was renamed to `stav.pkg.stav`"),
            "{help}"
        );
    }
}

#[test]
fn an_archive_without_a_package_root_is_e0725() {
    for files in [
        vec![
            ("one/lib.stav", "x = 1\n", FILE),
            ("two/lib.stav", "x = 2\n", FILE),
        ],
        vec![("lib.stav", "x = 1\n", FILE), ("data.txt", "", FILE)],
    ] {
        let temp = TempDir::new();
        let cache = new_cache(&temp);
        let error = unpack(
            &cache,
            A_URL,
            &archive(&files),
            &FetchLimits::default(),
            None,
        )
        .expect_err("the archive has no package root");
        assert!(
            matches!(&error, FetchError::Code("E0725", _, _)),
            "{error:?}"
        );
        assert_eq!(
            fs::read_dir(cache.pkgs()).expect("packages list").count(),
            0
        );
        assert_eq!(
            fs::read_dir(cache.tmp())
                .expect("the staging directory lists")
                .count(),
            0
        );
    }
}

#[test]
fn a_pax_global_header_is_skipped() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let files = [
        ("stav.pkg.stav", A, FILE),
        ("lib.stav", "fn twice(n: Int) -> Int = n * 2\n", FILE),
    ];
    let flat = unpack(
        &cache,
        A_URL,
        &archive(&files),
        &FetchLimits::default(),
        None,
    )
    .expect("the archive unpacks");
    let global = "52 comment=0123456789abcdef0123456789abcdef01234567\n";
    assert_eq!(global.len(), 52);
    for name in ["pax_global_header", "/tmp/GlobalHead.1"] {
        let mut header = tar::Header::new_gnu();
        header.set_size(global.len() as u64);
        header.set_entry_type(tar::EntryType::new(b'g'));
        let mut raw = [0u8; 100];
        raw[..name.len()].copy_from_slice(name.as_bytes());
        header.as_old_mut().name = raw;
        header.set_cksum();
        let mut builder = tar::Builder::new(Vec::new());
        builder
            .append(&header, global.as_bytes())
            .expect("the record goes in the archive");
        for (path, content, mode) in [
            ("greet-1.0.0/stav.pkg.stav", A, FILE),
            (
                "greet-1.0.0/lib.stav",
                "fn twice(n: Int) -> Int = n * 2\n",
                FILE,
            ),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(mode);
            header.set_cksum();
            builder
                .append_data(&mut header, path, content.as_bytes())
                .expect("the file goes in the archive");
        }
        let bytes = gzip(&builder.into_inner().expect("the archive ends"));
        let unpacked = unpack(
            &cache,
            A_URL,
            &bytes,
            &FetchLimits::default(),
            Some(flat.hash.as_str()),
        )
        .expect("the global header is not an entry");
        assert_eq!(unpacked.hash, flat.hash, "{name}");
    }
}

#[test]
fn the_same_tree_has_the_same_hash() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let first = archive(&[
        ("stav.pkg.stav", A, FILE),
        ("dir/lib.stav", "x = 1\n", FILE),
    ]);
    let second = archive(&[
        ("dir/lib.stav", "x = 1\n", FILE),
        ("stav.pkg.stav", A, FILE),
    ]);
    let one =
        unpack(&cache, A_URL, &first, &FetchLimits::default(), None).expect("the archive unpacks");
    let other =
        unpack(&cache, A_URL, &second, &FetchLimits::default(), None).expect("the archive unpacks");
    assert_eq!(one.hash, other.hash);
    assert_eq!(tree_of(&cache, &one), tree_of(&cache, &other));
}

#[test]
fn the_root_directory_entry_is_accepted() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_size(0);
    header.set_mode(0o755);
    header.set_cksum();
    let mut builder = tar::Builder::new(Vec::new());
    builder
        .append_data(&mut header, "./", &[][..])
        .expect("the directory goes in the archive");
    for (path, content, mode) in [("./stav.pkg.stav", A, FILE), ("lib.stav", "x = 1\n", FILE)] {
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        builder
            .append_data(&mut header, path, content.as_bytes())
            .expect("the file goes in the archive");
    }
    let bytes = gzip(&builder.into_inner().expect("the archive ends"));
    let unpacked =
        unpack(&cache, A_URL, &bytes, &FetchLimits::default(), None).expect("the archive unpacks");
    assert!(tree_of(&cache, &unpacked).join("stav.pkg.stav").is_file());
    assert!(tree_of(&cache, &unpacked).join("lib.stav").is_file());
}

#[test]
fn a_file_without_a_path_is_refused() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let mut header = tar::Header::new_gnu();
    header.set_size(1);
    header.set_cksum();
    let mut builder = tar::Builder::new(Vec::new());
    builder
        .append(&header, ".".as_bytes())
        .expect("the file goes in the archive");
    let bytes = gzip(&builder.into_inner().expect("the archive ends"));
    let error = unpack(&cache, A_URL, &bytes, &FetchLimits::default(), None)
        .expect_err("a file without a path is refused");
    assert!(
        matches!(&error, FetchError::Message(message) if message.contains("has no path")),
        "the error names the path: {error:?}"
    );
}

#[test]
fn a_parent_path_is_refused() {
    let limits = FetchLimits::default();
    assert!(relative(Path::new("../x"), &limits).is_err());
    assert!(relative(Path::new("/x"), &limits).is_err());
    assert_eq!(
        relative(Path::new("./a//b/"), &limits).expect("the path stays inside"),
        Some("a/b".to_owned())
    );
    assert_eq!(
        relative(Path::new("./"), &limits).expect("the root is accepted"),
        None
    );
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let limits = FetchLimits::default();
    let path = PathBuf::from(OsStr::from_bytes(b"a/\xff"));
    assert!(relative(&path, &limits).is_err());
}

#[test]
fn the_path_limits_are_enforced() {
    let limits = FetchLimits {
        path_components: 1,
        ..Default::default()
    };
    let error = relative(Path::new("a/b"), &limits).expect_err("too many components");
    assert!(matches!(&error, FetchError::Message(m) if m.contains("more than 1 path components")));
    let limits = FetchLimits {
        path_bytes: 2,
        ..Default::default()
    };
    let error = relative(Path::new("abc"), &limits).expect_err("too long");
    assert!(matches!(&error, FetchError::Message(m) if m.contains("longer than 2 bytes")));
}

#[test]
fn a_link_is_refused() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let mut builder = tar::Builder::new(Vec::new());
    let mut header = tar::Header::new_gnu();
    header.set_size(0);
    header.set_mode(0o777);
    header.set_entry_type(tar::EntryType::Symlink);
    builder
        .append_link(&mut header, "link", "target")
        .expect("the link goes in the archive");
    let bytes = gzip(&builder.into_inner().expect("the archive ends"));
    let error = unpack(&cache, A_URL, &bytes, &FetchLimits::default(), None)
        .expect_err("a link is refused");
    assert!(
        matches!(error, FetchError::Message(message) if message.contains("link or a special file"))
    );
}

#[test]
fn a_duplicate_entry_is_refused() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let bytes = archive(&[("lib.stav", "a\n", FILE), ("./lib.stav", "b\n", FILE)]);
    let error = unpack(&cache, A_URL, &bytes, &FetchLimits::default(), None)
        .expect_err("the duplicate is refused");
    assert!(
        matches!(&error, FetchError::Message(m) if m.contains("`lib.stav` twice")),
        "{error:?}"
    );
    assert_eq!(fs::read_dir(cache.tmp()).expect("staging lists").count(), 0);
}

#[test]
fn the_executable_bit_changes_the_hash() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let plain = unpack(
        &cache,
        A_URL,
        &archive(&[("stav.pkg.stav", A, FILE), ("run.stav", "x = 1\n", FILE)]),
        &FetchLimits::default(),
        None,
    )
    .expect("the archive unpacks");
    let executable = unpack(
        &cache,
        A_URL,
        &archive(&[
            ("stav.pkg.stav", A, FILE),
            ("run.stav", "x = 1\n", EXECUTABLE),
        ]),
        &FetchLimits::default(),
        None,
    )
    .expect("the archive unpacks");
    assert_ne!(plain.hash, executable.hash);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(tree_of(&cache, &executable).join("run.stav"))
            .expect("the file is there")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
    }
}

#[test]
fn the_entry_limit_is_enforced() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let bytes = archive(&[("a.stav", "a\n", FILE), ("b.stav", "b\n", FILE)]);
    let error = unpack(&cache, A_URL, &bytes, &limits(1, 1 << 20), None)
        .expect_err("the entry limit is enforced");
    assert!(matches!(&error, FetchError::Message(m) if m.contains("entry limit of 1")));
}

#[test]
fn the_expanded_limit_is_enforced() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let bytes = archive(&[("a.stav", "0123456789", FILE)]);
    let error = unpack(&cache, A_URL, &bytes, &limits(10, 5), None)
        .expect_err("the expanded limit is enforced");
    assert!(matches!(&error, FetchError::Message(m) if m.contains("expanded limit")));
}

#[test]
fn a_long_path_record_beyond_the_limits_is_refused() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let bytes = long_name_archive(200_000);
    let error = unpack(&cache, A_URL, &bytes, &limits(1, 1024), None)
        .expect_err("the record is beyond the limits");
    assert!(
        matches!(&error, FetchError::Message(m) if m.contains("beyond its limits")),
        "{error:?}"
    );
    assert_eq!(fs::read_dir(cache.tmp()).expect("staging lists").count(), 0);
}

#[test]
fn a_directory_entry_with_data_counts_toward_the_expanded_limit() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_size(4096);
    header.set_cksum();
    let mut builder = tar::Builder::new(Vec::new());
    builder
        .append(&header, [0u8; 4096].as_slice())
        .expect("the directory goes in the archive");
    let bytes = gzip(&builder.into_inner().expect("the archive ends"));
    let error =
        unpack(&cache, A_URL, &bytes, &limits(10, 1024), None).expect_err("the data counts");
    assert!(matches!(&error, FetchError::Message(m) if m.contains("expanded limit")));
}

#[test]
fn a_tree_that_differs_from_the_lock_is_not_published() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let bytes = archive(&[("stav.pkg.stav", A, FILE)]);
    let error = unpack(
        &cache,
        A_URL,
        &bytes,
        &FetchLimits::default(),
        Some("dededededededededededededededededededededededededededededededede"),
    )
    .expect_err("the tree hash differs");
    assert!(matches!(error, FetchError::Code("E0722", _, _)));
    assert_eq!(
        fs::read_dir(cache.pkgs()).expect("packages list").count(),
        0
    );
    assert_eq!(fs::read_dir(cache.tmp()).expect("staging lists").count(), 0);
}

#[test]
fn a_package_resolves_and_records_its_version() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg.stav", A, FILE)])]);
    let lock = BTreeMap::new();
    let packages = fetcher(&temp.path, &cache, &download, &root, &lock, None)
        .run()
        .expect("the package resolves");
    let entry = &packages["a"];
    let LockEntry::Url { version, url, hash } = entry else {
        panic!("`a` is downloaded: {entry:?}");
    };
    assert_eq!(version, "1.2.3");
    assert_eq!(url, A_URL);
    assert!(hash.starts_with("b3:"));
    assert!(cache.tree(&hash[3..]).is_dir());
}

#[test]
fn a_cached_package_is_reused_without_a_download() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg.stav", A, FILE)])]);
    let first = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect("the package resolves");
    let entry = |packages: &BTreeMap<String, LockEntry>| packages["a"].clone();
    let lock = BTreeMap::from([("a".to_owned(), entry(&first))]);
    let download = MapDownload(BTreeMap::new());
    let second = fetcher(&temp.path, &cache, &download, &root, &lock, None)
        .run()
        .expect("the cached tree is reused");
    assert_eq!(entry(&second), entry(&first));
    let download = MapDownload(BTreeMap::new());
    let error = fetcher(&temp.path, &cache, &download, &root, &lock, Some("a"))
        .run()
        .expect_err("the update downloads again");
    assert!(matches!(error, FetchError::Message(_)));
}

#[cfg(unix)]
#[test]
fn updating_reuses_a_populated_tree_without_listing_the_cache() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let asked = Asked::default();
    let download = Recording(
        &asked,
        downloads([A_URL], [archive(&[("stav.pkg.stav", A, FILE)])]),
    );
    let lock = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .unwrap();
    let hash = hex_of(&lock["a"]);
    let tree = cache.tree(hash);
    let storage = temp.path.join("storage");
    fs::rename(&tree, &storage).unwrap();
    symlink(&storage, &tree).unwrap();

    // Hard links to the symlink give each case probe the same directory entry identity.
    let name = tree.file_name().unwrap().to_str().unwrap();
    let mut variants = vec![name.to_ascii_uppercase()];
    for (index, _) in name
        .bytes()
        .enumerate()
        .filter(|(_, b)| b.is_ascii_lowercase())
    {
        let mut variant = name.to_owned();
        variant[index..=index].make_ascii_uppercase();
        variants.push(variant);
    }
    for variant in variants {
        let alias = tree.with_file_name(variant);
        if alias.symlink_metadata().is_err() {
            fs::hard_link(&tree, alias).unwrap();
        }
    }

    let pkgs = cache.pkgs();
    let permissions = pkgs.metadata().unwrap().permissions();
    fs::set_permissions(&pkgs, fs::Permissions::from_mode(0o311)).unwrap();
    let results = [None, Some("a"), Some("")]
        .map(|update| fetcher(&temp.path, &cache, &download, &root, &lock, update).run());
    fs::set_permissions(&pkgs, permissions).unwrap();
    for result in results {
        assert_eq!(result.unwrap(), lock);
    }
    assert_eq!(*asked.0.lock().unwrap(), [A_URL; 3]);
    assert_eq!(tree.read_link().unwrap(), storage);
    assert_eq!(stav::tree_hash(&storage).unwrap(), hash);
    assert_eq!(fs::read_dir(cache.tmp()).unwrap().count(), 0);
}

#[test]
fn the_root_entry_wins_a_transitive_conflict() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let c = "https://e.com/root-c.tar.gz";
    let root = root_with(&[("a", A_URL), ("c", c)]);
    let download = downloads(
        [A_URL, c, "https://e.com/a-c.tar.gz"],
        [
            archive(&[(
                "stav.pkg.stav",
                "name = \"a\"\nversion = \"1.0.0\"\ndeps.c.url = \"https://e.com/a-c.tar.gz\"\n",
                FILE,
            )]),
            archive(&[("stav.pkg.stav", "name = \"c\"\nversion = \"1.0.0\"\n", FILE)]),
            archive(&[("stav.pkg.stav", "name = \"c\"\nversion = \"2.0.0\"\n", FILE)]),
        ],
    );
    let lock = BTreeMap::new();
    let packages = fetcher(&temp.path, &cache, &download, &root, &lock, None)
        .run()
        .expect("the root entry settles the conflict");
    let c = packages.get("c").expect("the package is locked");
    assert_eq!(c.url(), Some("https://e.com/root-c.tar.gz"));
    assert_eq!(c.version(), "1.0.0");
}

#[test]
fn two_transitive_urls_are_e0720() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL), ("b", B_URL)]);
    let download = downloads(
        [
            A_URL,
            B_URL,
            "https://e.com/a-c.tar.gz",
            "https://e.com/b-c.tar.gz",
        ],
        [
            archive(&[(
                "stav.pkg.stav",
                "name = \"a\"\nversion = \"1.0.0\"\ndeps.c.url = \"https://e.com/a-c.tar.gz\"\n",
                FILE,
            )]),
            archive(&[(
                "stav.pkg.stav",
                "name = \"b\"\nversion = \"1.0.0\"\ndeps.c.url = \"https://e.com/b-c.tar.gz\"\n",
                FILE,
            )]),
            archive(&[("stav.pkg.stav", "name = \"c\"\nversion = \"1.0.0\"\n", FILE)]),
            archive(&[("stav.pkg.stav", "name = \"c\"\nversion = \"1.0.0\"\n", FILE)]),
        ],
    );
    let lock = BTreeMap::new();
    let error = fetcher(&temp.path, &cache, &download, &root, &lock, None)
        .run()
        .expect_err("the two URLs conflict");
    let FetchError::Code("E0720", message, _) = &error else {
        panic!("the code is E0720: {error:?}");
    };
    assert_eq!(
        *message,
        "`c` has two URLs: `https://e.com/a-c.tar.gz` and `https://e.com/b-c.tar.gz`, and `a`, `b` depend on it"
    );
}

/// Downloads from a map. One URL waits until one of two others was asked
/// for, so that they are met in that order.
struct After<'a>(&'a str, [&'a str; 2], Mutex<bool>, Condvar, MapDownload);

impl Download for After<'_> {
    fn download(&self, url: &str, limit: u64) -> Result<Vec<u8>, String> {
        if url == self.0 {
            let asked = self
                .2
                .lock()
                .expect("the flag belongs to no panicking thread");
            let (asked, _) = self
                .3
                .wait_timeout_while(asked, Duration::from_secs(10), |asked| !*asked)
                .expect("the flag belongs to no panicking thread");
            if !*asked {
                return Err(format!(
                    "`{url}` waited for an archive that was never asked for"
                ));
            }
        }
        if self.1.contains(&url) {
            *self
                .2
                .lock()
                .expect("the flag belongs to no panicking thread") = true;
            self.3.notify_all();
        }
        self.4.download(url, limit)
    }
}

/// The URLs of the archives of
/// `e0720_names_every_dependent_however_the_downloads_interleave`: `a` and
/// `b` declare `c` at the first, `d` at the second.
const A_C: &str = "https://e.com/a-c.tar.gz";
const D_C: &str = "https://e.com/d-c.tar.gz";

#[test]
fn e0720_names_every_dependent_however_the_downloads_interleave() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let (a_c, d_c) = (A_C, D_C);
    let declares = |name: &str, url: &str| {
        archive(&[(
            "stav.pkg.stav",
            &format!("name = \"{name}\"\nversion = \"1.0.0\"\ndeps.c.url = \"{url}\"\n"),
            FILE,
        )])
    };
    // The archive of `b` waits until an archive of `c` is asked for,
    // which happens once `a` or `d` declared `c`. A fetch that
    // reported the conflict where it is met, before `b` was read, would
    // leave `b` out most of the time.
    let download = After(
        B_URL,
        [A_C, D_C],
        Mutex::new(false),
        Condvar::new(),
        downloads(
            [A_URL, B_URL, "https://e.com/d.tar.gz", a_c, d_c],
            [
                declares("a", a_c),
                declares("b", a_c),
                declares("d", d_c),
                archive(&[("stav.pkg.stav", A, FILE)]),
                archive(&[("stav.pkg.stav", A, FILE)]),
            ],
        ),
    );
    let root = root_with(&[("a", A_URL), ("b", B_URL), ("d", "https://e.com/d.tar.gz")]);
    let error = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect_err("the two URLs conflict");
    let FetchError::Code("E0720", message, _) = &error else {
        panic!("the code is E0720: {error:?}");
    };
    assert_eq!(
        message,
        "`c` has two URLs: `https://e.com/a-c.tar.gz` and `https://e.com/d-c.tar.gz`, and `a`, `b`, `d` depend on it"
    );
}

#[test]
fn a_cached_tree_without_a_manifest_is_e0721() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg.stav", A, FILE)])]);
    let packages = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect("the package resolves");
    let tree = cache.tree(hex_of(&packages["a"]));
    fs::remove_file(tree.join("stav.pkg.stav")).expect("the manifest is removed");
    let mut seen = None;
    for update in [None, Some("a"), Some("")] {
        let error = fetcher(&temp.path, &cache, &download, &root, &packages, update)
            .run()
            .expect_err("the tree has no manifest");
        let FetchError::Code("E0721", message, help) = &error else {
            panic!("the code is E0721: {error:?}");
        };
        seen = Some((message.clone(), help.clone()));
    }
    let (message, help) = &seen.expect("the loop runs");
    assert_eq!(
        message,
        "`a` is locked, but its tree in the cache has no manifest"
    );
    assert_eq!(
        help.as_deref(),
        Some(format!("remove `{}` and run `stav fetch`", tree.display()).as_str())
    );
    assert!(!tree.join("stav.pkg.stav").exists(), "nothing is written");
}

fn lock_legacy_package(project: &Path, cache: &Cache) -> PathBuf {
    fs::write(
        project.join("stav.pkg.stav"),
        format!("name = \"root\"\nversion = \"1.0.0\"\ndeps.a.url = \"{A_URL}\"\n"),
    )
    .unwrap();
    let source = project.join("package");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("stav.pkg"), A).unwrap();
    let hash = stav::tree_hash(&source).unwrap();
    let tree = cache.tree(&hash);
    fs::rename(source, &tree).unwrap();
    let packages = BTreeMap::from([("a".to_owned(), entry("1.2.3", A_URL, &format!("b3:{hash}")))]);
    write_lock(project, &LockInput::Missing, &Lock { packages }).unwrap();
    tree
}

#[test]
fn updating_a_locked_legacy_package_fetches_a_new_tree_at_the_same_url() {
    for update in [Some("a"), Some("")] {
        let temp = TempDir::new();
        let cache = new_cache(&temp);
        let old_tree = lock_legacy_package(&temp.path, &cache);
        let asked = Asked::default();
        let download = Recording(
            &asked,
            downloads([A_URL], [archive(&[("stav.pkg.stav", A, FILE)])]),
        );
        let fetch = |update| {
            fetch_into(
                &temp.path,
                &cache,
                &download,
                FetchLimits::default(),
                update,
            )
        };
        fetch(update).unwrap();
        let lock_path = temp.path.join(FILE_NAME);
        let locked = fs::read(&lock_path).unwrap();
        let packages = Lock::parse(&fs::read_to_string(&lock_path).unwrap())
            .unwrap()
            .packages;
        let tree = cache.tree(hex_of(&packages["a"]));
        assert_ne!(tree, old_tree);
        assert_eq!(packages["a"].url(), Some(A_URL));
        assert_eq!(stav::tree_hash(&tree).unwrap(), hex_of(&packages["a"]));
        assert_eq!(fs::read_to_string(tree.join("stav.pkg.stav")).unwrap(), A);
        fetch(None).unwrap();
        assert_eq!(fs::read(lock_path).unwrap(), locked);
        assert_eq!(*asked.0.lock().unwrap(), [A_URL]);
        assert_eq!(fs::read_to_string(old_tree.join("stav.pkg")).unwrap(), A);
        assert_eq!(fs::read_dir(old_tree).unwrap().count(), 1);
    }
}

#[test]
fn a_locked_legacy_package_requires_an_explicit_update_and_a_current_archive() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let old_tree = lock_legacy_package(&temp.path, &cache);
    let lock_path = temp.path.join(FILE_NAME);
    let locked = fs::read(&lock_path).unwrap();
    for update in [None, Some("other"), Some("a"), Some("")] {
        let asked = Asked::default();
        let download = Recording(
            &asked,
            downloads([A_URL], [archive(&[("stav.pkg", A, FILE)])]),
        );
        let error = fetch_into(
            &temp.path,
            &cache,
            &download,
            FetchLimits::default(),
            update,
        )
        .unwrap_err();
        if matches!(update, Some("a" | "")) {
            assert!(
                matches!(error, FetchError::Code("E0725", _, _)),
                "{error:?}"
            );
            assert_eq!(*asked.0.lock().unwrap(), [A_URL]);
        } else {
            assert!(
                matches!(error, FetchError::Code("E0721", _, Some(ref help))
                if help.contains("stav fetch --update a") && help.contains("stav.pkg.stav")),
                "{error:?}"
            );
            assert!(asked.0.lock().unwrap().is_empty());
        }
        assert_eq!(fs::read(&lock_path).unwrap(), locked);
        assert_eq!(fs::read_to_string(old_tree.join("stav.pkg")).unwrap(), A);
        assert_eq!(fs::read_dir(&old_tree).unwrap().count(), 1);
        assert_eq!(fs::read_dir(cache.pkgs()).unwrap().count(), 1);
        assert_eq!(fs::read_dir(cache.tmp()).unwrap().count(), 0);
    }
}

#[cfg(unix)]
#[test]
fn a_forced_update_rejects_invalid_cached_manifest_entries() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let tree = lock_legacy_package(&temp.path, &cache);
    let asked = Asked::default();
    let download = Recording(&asked, downloads([], []));
    let reject = || {
        let error = fetch_into(
            &temp.path,
            &cache,
            &download,
            FetchLimits::default(),
            Some("a"),
        )
        .unwrap_err();
        assert!(
            matches!(error, FetchError::Code("E0721", _, _)),
            "{error:?}"
        );
        assert!(asked.0.lock().unwrap().is_empty());
    };
    let current = tree.join("stav.pkg.stav");
    std::os::unix::fs::symlink("missing", &current).unwrap();
    reject();
    fs::remove_file(&current).unwrap();
    fs::create_dir(&current).unwrap();
    reject();
    fs::remove_dir(&current).unwrap();
    let legacy = tree.join("stav.pkg");
    fs::rename(&legacy, tree.join("saved")).unwrap();
    std::os::unix::fs::symlink("saved", &legacy).unwrap();
    reject();
    fs::remove_file(&legacy).unwrap();
    fs::create_dir(&legacy).unwrap();
    reject();
}

#[test]
fn a_locked_hash_that_differs_is_e0722() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg.stav", A, FILE)])]);
    let lock = BTreeMap::from([(
        "a".to_owned(),
        entry(
            "1.2.3",
            A_URL,
            "b3:dededededededededededededededededededededededededededededededede",
        ),
    )]);
    let error = fetcher(&temp.path, &cache, &download, &root, &lock, None)
        .run()
        .expect_err("the tree hash differs");
    assert!(
        matches!(&error, FetchError::Code("E0722", m, _) if m.contains("b3:dededededededededededededededededededededededededededededededede")),
        "{error:?}"
    );
}

#[test]
fn a_changed_url_without_update_is_e0723() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let new = "https://e.com/new.tar.gz";
    let root = root_with(&[("a", new)]);
    let download = MapDownload(BTreeMap::new());
    let lock = BTreeMap::from([(
        "a".to_owned(),
        entry(
            "1.2.3",
            "https://e.com/old.tar.gz",
            "b3:dededededededededededededededededededededededededededededededede",
        ),
    )]);
    let error = fetcher(&temp.path, &cache, &download, &root, &lock, None)
        .run()
        .expect_err("the lock is stale");
    assert!(
        matches!(&error, FetchError::Code("E0723", m, _) if m.contains("old.tar.gz")),
        "{error:?}"
    );
}

#[test]
fn update_fetches_again() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg.stav", A, FILE)])]);
    let stale = BTreeMap::from([(
        "a".to_owned(),
        entry(
            "0.0.1",
            A_URL,
            "b3:dededededededededededededededededededededededededededededededede",
        ),
    )]);
    for update in [Some("a"), Some("")] {
        let entry = fetcher(&temp.path, &cache, &download, &root, &stale, update)
            .run()
            .expect("the update re-resolves")["a"]
            .clone();
        let LockEntry::Url { version, hash, .. } = entry else {
            panic!("`a` is downloaded again");
        };
        assert_eq!(version, "1.2.3");
        assert_ne!(
            hash,
            "b3:dededededededededededededededededededededededededededededede"
        );
    }
}

#[test]
fn a_cycle_terminates() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads(
        [A_URL, B_URL],
        [
            archive(&[(
                "stav.pkg.stav",
                "name = \"a\"\nversion = \"1.0.0\"\ndeps.b.url = \"https://e.com/b.tar.gz\"\n",
                FILE,
            )]),
            archive(&[(
                "stav.pkg.stav",
                "name = \"b\"\nversion = \"1.0.0\"\ndeps.a.url = \"https://e.com/a.tar.gz\"\n",
                FILE,
            )]),
        ],
    );
    let lock = BTreeMap::new();
    let packages = fetcher(&temp.path, &cache, &download, &root, &lock, None)
        .run()
        .expect("the cycle resolves");
    assert_eq!(packages.len(), 2);
}

#[test]
fn a_tree_without_a_manifest_is_not_published() {
    let flat = vec![("lib.stav", "x = 1\n", FILE)];
    let wrapped = vec![("greet-1.0.0/lib.stav", "x = 1\n", FILE)];
    let manifest_in_a_directory = vec![("greet-1.0.0/pkg/stav.pkg.stav", "", FILE)];
    let files_below_the_root = vec![("greet-1.0.0/data/lib.stav", "x = 1\n", FILE)];
    for files in [
        &flat,
        &wrapped,
        &manifest_in_a_directory,
        &files_below_the_root,
    ] {
        let temp = TempDir::new();
        let cache = new_cache(&temp);
        let error = unpack(
            &cache,
            A_URL,
            &archive(files),
            &FetchLimits::default(),
            None,
        )
        .expect_err("the manifest is missing");
        assert!(
            matches!(&error, FetchError::Code("E0725", _, _)),
            "{error:?}"
        );
        assert_eq!(
            fs::read_dir(cache.pkgs()).expect("packages list").count(),
            0,
            "nothing is published"
        );
        assert_eq!(
            fs::read_dir(cache.tmp()).expect("staging lists").count(),
            0,
            "no staging directory is left"
        );
    }
}

#[test]
fn a_package_with_a_bad_manifest_is_reported() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads(
        [A_URL],
        [archive(&[(
            "stav.pkg.stav",
            "import \"./x.stav\" as x\n",
            FILE,
        )])],
    );
    let error = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect_err("the manifest does not check");
    assert!(matches!(error, FetchError::Document(_)));
}

#[test]
fn clean_tmp_removes_only_unheld_staging_directories() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    for name in ["stale", "held"] {
        let path = cache.tmp().join(name);
        fs::create_dir_all(&path).expect("the staging directory is created");
        fs::write(path.join(".lock"), "").expect("the lock file is created");
    }
    let held = lock_file(
        File::open(cache.tmp().join("held/.lock")).expect("the lock file opens"),
        false,
    )
    .expect("the lock is taken");
    cache
        .clean_tmp()
        .expect("the staging directories are cleaned");
    assert!(!cache.tmp().join("stale").exists());
    assert!(cache.tmp().join("held").exists());
    drop(held);
    cache
        .clean_tmp()
        .expect("the staging directories are cleaned");
    assert!(!cache.tmp().join("held").exists());
}

#[test]
fn a_limit_that_overflows_is_refused() {
    let args = FetchArgs {
        dir: PathBuf::from("."),
        update: None,
        max_archive: u64::MAX,
        max_expanded: 1,
        max_entries: 1,
        max_path_components: 1,
        max_path_bytes: 1,
        max_total: 1,
        max_xz: 1,
    };
    assert!(matches!(
        args.limits(),
        Err(FetchError::Message(message)) if message.contains("too large")
    ));
}

#[test]
fn an_archive_of_another_kind_is_refused() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let error = unpack(
        &cache,
        "https://e.com/a.zip",
        &[],
        &FetchLimits::default(),
        None,
    )
    .expect_err("the URL is not an archive");
    assert!(matches!(error, FetchError::Message(_)));
}

/// Returns the names of `count` empty files.
fn many_names(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("f{i}.stav")).collect()
}

/// Returns `names` as the entries of an archive.
fn entries_of(names: &[String]) -> Vec<Entry<'_>> {
    names.iter().map(|name| (name.as_str(), "", FILE)).collect()
}

/// Returns `names` below one directory, so that the archive's root is
/// that directory.
fn within(names: &[String]) -> Vec<String> {
    names.iter().map(|name| format!("pkg/{name}")).collect()
}

#[test]
#[ignore = "it unpacks 20 000 files, which takes about half a minute"]
fn an_archive_of_30_000_empty_files_fails_the_entry_limit() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let names = within(&many_names(30_000));
    let bytes = archive(&entries_of(&names));
    let error = unpack(&cache, A_URL, &bytes, &FetchLimits::default(), None)
        .expect_err("the entry limit is enforced");
    assert!(
        matches!(&error, FetchError::Message(m) if m.contains("entry limit of 20000")),
        "{error:?}"
    );
    assert_eq!(
        fs::read_dir(cache.pkgs()).expect("packages list").count(),
        0
    );
}

#[test]
fn changed_bytes_with_the_same_tree_match_the_lock() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let files = [
        ("stav.pkg.stav", A, FILE),
        ("lib.stav", "fn f() -> Int = 1\n", FILE),
    ];
    let packed = downloads([A_URL], [archive(&files)]);
    let repacked = downloads(
        [A_URL],
        [gzip_with_level(
            &tar_of(&files),
            flate2::Compression::fast(),
        )],
    );
    assert_ne!(packed.0[A_URL], repacked.0[A_URL], "the archives differ");
    let root = root_with(&[("a", A_URL)]);
    let first = fetcher(&temp.path, &cache, &packed, &root, &BTreeMap::new(), None)
        .run()
        .expect("the archive unpacks");
    let lock = first.clone();
    fs::remove_dir_all(cache.tree(hex_of(&lock["a"]))).expect("the tree is removed");
    let second = fetcher(&temp.path, &cache, &repacked, &root, &lock, None)
        .run()
        .expect("the repacked archive has the locked tree");
    assert_eq!(second, first);
}

#[test]
fn an_error_at_any_entry_leaves_no_final_or_staging_directory() {
    let files = [
        ("stav.pkg.stav", A, FILE),
        ("a.stav", "a\n", FILE),
        ("b.stav", "b\n", FILE),
        ("c.stav", "c\n", FILE),
        ("d/lib.stav", "d\n", FILE),
    ];
    let bytes = archive(&files);
    for entries in 0..files.len() {
        let temp = TempDir::new();
        let cache = new_cache(&temp);
        let error = unpack(&cache, A_URL, &bytes, &limits(entries, 1 << 20), None)
            .expect_err("the entry limit stops the unpack");
        assert!(
            matches!(&error, FetchError::Message(m) if m.contains("entry limit")),
            "{error:?}"
        );
        assert_eq!(
            fs::read_dir(cache.pkgs()).expect("packages list").count(),
            0
        );
        assert_eq!(fs::read_dir(cache.tmp()).expect("staging lists").count(), 0);
    }
}

#[test]
fn the_root_dependencies_download_at_the_same_time() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let urls = [
        "https://e.com/a.tar.gz",
        "https://e.com/b.tar.gz",
        "https://e.com/c.tar.gz",
    ];
    let archives = urls.map(|_| archive(&[("stav.pkg.stav", A, FILE)]));
    let root = root_with(&[("a", urls[0]), ("b", urls[1]), ("c", urls[2])]);
    let gated = urls.iter().map(|url| (*url).to_owned()).collect();
    let download = Together(
        gated,
        Mutex::new(0),
        Condvar::new(),
        downloads(urls, archives),
    );
    let packages = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect("the three archives download together");
    assert_eq!(packages.len(), 3);
}

#[test]
fn the_dependencies_of_one_package_download_at_the_same_time() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let urls = [
        "https://e.com/a.tar.gz",
        "https://e.com/b.tar.gz",
        "https://e.com/c.tar.gz",
    ];
    let top_url = "https://e.com/top.tar.gz";
    let root = root_with(&[("top", top_url)]);
    let mut source = String::from("name = \"top\"\nversion = \"1.0.0\"\n");
    for (i, url) in urls.iter().enumerate() {
        source.push_str(&format!("deps.p{i}.url = \"{url}\"\n"));
    }
    let mut map = BTreeMap::from([(
        top_url.to_owned(),
        archive(&[("stav.pkg.stav", &source, FILE)]),
    )]);
    for url in urls {
        map.insert(url.to_owned(), archive(&[("stav.pkg.stav", A, FILE)]));
    }
    let download = Together(
        urls.iter().map(|url| (*url).to_owned()).collect(),
        Mutex::new(0),
        Condvar::new(),
        MapDownload(map),
    );
    let packages = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect("the three archives download together");
    assert_eq!(packages.len(), 4);
}

#[test]
fn the_packages_queued_behind_a_failure_are_not_downloaded() {
    const COUNT: usize = 20;
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let urls: Vec<String> = (0..COUNT)
        .map(|i| format!("https://e.com/p{i}.tar.gz"))
        .collect();
    let missing = urls[0].clone();
    let files: Vec<Vec<u8>> = urls
        .iter()
        .skip(1)
        .map(|_| archive(&[("stav.pkg.stav", A, FILE)]))
        .collect();
    let map = MapDownload(urls.iter().skip(1).cloned().zip(files).collect());
    let asked = Asked::default();
    let download = Recording(&asked, map);
    let names: Vec<String> = (0..COUNT).map(|i| format!("p{i}")).collect();
    let deps: Vec<(&str, &str)> = names
        .iter()
        .map(String::as_str)
        .zip(urls.iter().map(String::as_str))
        .collect();
    let root = root_with(&deps);
    let error = fetcher(&temp.path, &cache, &download, &root, &BTreeMap::new(), None)
        .run()
        .expect_err("one archive is missing");
    assert!(
        matches!(&error, FetchError::Message(m) if m.contains(&missing)),
        "{error:?}"
    );
    let asked = asked.0.lock().expect("the list is readable");
    assert!(asked.len() < COUNT, "{asked:?}");
}

#[test]
fn the_fetch_limit_counts_every_package() {
    let temp = TempDir::new();
    let cache = new_cache(&temp);
    let root = root_with(&[("a", A_URL), ("b", B_URL)]);
    let download = downloads(
        [A_URL, B_URL],
        [
            archive(&[("stav.pkg.stav", A, FILE), ("a.stav", "0123456789", FILE)]),
            archive(&[("stav.pkg.stav", A, FILE), ("b.stav", "0123456789", FILE)]),
        ],
    );
    let limits = FetchLimits {
        total: 50,
        ..Default::default()
    };
    let error = Fetcher::new(
        &temp.path,
        &cache,
        &download,
        limits,
        None,
        &BTreeMap::new(),
        root.deps,
    )
    .run()
    .expect_err("the two packages expand beyond the fetch limit");
    assert!(
        matches!(&error, FetchError::Message(m) if m.contains("fetch limit")),
        "{error:?}"
    );
}

#[test]
fn a_bad_root_manifest_is_reported_without_a_fetch() {
    let temp = TempDir::new();
    let project = temp.path.join("project");
    fs::create_dir_all(&project).expect("the project directory is writable");
    fs::write(project.join("stav.pkg.stav"), "name = \"root\"\n").expect("the manifest is written");
    let cache = new_cache(&temp);
    let download = MapDownload(BTreeMap::new());
    let error = fetch_into(&project, &cache, &download, FetchLimits::default(), None)
        .expect_err("the root manifest does not check");
    assert!(matches!(error, FetchError::Document(_)), "{error:?}");
    assert!(!project.join(FILE_NAME).exists());
}

/// The archive that the child of
/// `a_fetch_killed_while_unpacking_leaves_only_a_complete_final_directory`
/// unpacks instead of testing.
const KILL_ARCHIVE: &str = "STAV_TEST_UNPACK_ARCHIVE";
/// The cache that the child of
/// `a_fetch_killed_while_unpacking_leaves_only_a_complete_final_directory`
/// unpacks into.
const KILL_CACHE: &str = "STAV_TEST_UNPACK_CACHE";
/// The test that runs as the child of the test of the same name, which is
/// also its parent.
const KILL_TEST: &str =
    "fetch::tests::a_fetch_killed_while_unpacking_leaves_only_a_complete_final_directory";

/// Counts the regular files below `dir`.
fn files_below(dir: &Path) -> usize {
    fs::read_dir(dir)
        .expect("the directory lists")
        .map(|entry| entry.expect("an entry").path())
        .map(|path| if path.is_dir() { files_below(&path) } else { 1 })
        .sum()
}

/// Counts the files below `dir`. A directory that vanishes while it is
/// counted, as the staging directory of a killed fetch does, counts as
/// empty.
fn staged_files(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .map(|entry| match entry {
            Ok(entry) => {
                let path = entry.path();
                if path.is_dir() {
                    staged_files(&path)
                } else {
                    1
                }
            }
            Err(_) => 0,
        })
        .sum()
}

/// Waits until the trees that the fetches stage under `tmp` hold `count`
/// files together, or until `child` exits. When `child` staged fewer files
/// than that before the deadline, it is killed and the test fails.
fn wait_for_staged_files(child: &mut std::process::Child, tmp: &Path, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let staged: usize = fs::read_dir(tmp)
            .map(|entries| {
                entries
                    .map(|entry| match entry {
                        Ok(entry) => staged_files(&entry.path().join("tree")),
                        Err(_) => 0,
                    })
                    .sum()
            })
            .unwrap_or(0);
        if staged >= count {
            return;
        }
        if child.try_wait().expect("the child is asked").is_some() {
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the child never staged {count} files");
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_fetch_killed_while_unpacking_leaves_only_a_complete_final_directory() {
    const COUNT: usize = 2_000;
    if let Ok(archive_path) = std::env::var(KILL_ARCHIVE) {
        let cache = Cache::at(PathBuf::from(
            std::env::var_os(KILL_CACHE).expect("a cache"),
        ));
        let _ = fs::create_dir_all(cache.pkgs());
        let _ = fs::create_dir_all(cache.tmp());
        let bytes = fs::read(archive_path).expect("the archive is read");
        unpack(&cache, A_URL, &bytes, &FetchLimits::default(), None).expect("the archive unpacks");
        return;
    }
    let temp = TempDir::new();
    let names = within(&many_names(COUNT - 1));
    let mut entries = entries_of(&names);
    entries.push((
        "pkg/stav.pkg.stav",
        "name = \"a\"\nversion = \"1.0.0\"\n",
        FILE,
    ));
    let archive_path = temp.path.join("many.tar.gz");
    fs::write(&archive_path, archive(&entries)).expect("the archive is written");
    let cache_dir = temp.path.join("cache");
    let cache = Cache::at(cache_dir.clone());
    fs::create_dir_all(cache.pkgs()).expect("the cache is writable");
    fs::create_dir_all(cache.tmp()).expect("the cache is writable");
    let spawn = || {
        std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .args(["--exact", KILL_TEST])
            .env(KILL_ARCHIVE, &archive_path)
            .env(KILL_CACHE, &cache_dir)
            .spawn()
            .expect("the child starts")
    };

    let halfway = [1, COUNT / 4, COUNT / 2];
    let late = [COUNT * 3 / 4, COUNT];
    for (at, must_be_alive) in halfway
        .iter()
        .map(|at| (at, true))
        .chain(late.iter().map(|at| (at, false)))
    {
        let mut child = spawn();
        wait_for_staged_files(&mut child, &cache.tmp(), *at);
        let alive = child.try_wait().expect("the child is asked").is_none();
        if must_be_alive {
            assert!(alive, "the child unpacks until {at} files are staged");
        }
        if alive {
            child.kill().expect("the child is killed");
        }
        child.wait().expect("the child is gone");
        for entry in fs::read_dir(cache.pkgs()).expect("packages list") {
            let tree = entry.expect("a package").path();
            assert_eq!(
                files_below(&tree),
                COUNT,
                "the tree published before a kill at {at} staged files is complete"
            );
        }
        let left: Vec<_> = fs::read_dir(cache.tmp())
            .expect("staging lists")
            .map(|entry| entry.expect("a staging directory").path())
            .collect();
        for staging in left {
            fs::remove_dir_all(&staging).expect("the killed child's staging directory goes");
        }
    }

    let status = spawn().wait().expect("a child that is not killed runs");
    assert!(status.success());
    let packages: Vec<_> = fs::read_dir(cache.pkgs())
        .expect("packages list")
        .map(|entry| entry.expect("a package").path())
        .collect();
    assert_eq!(packages.len(), 1, "the tree is published once");
    assert_eq!(files_below(&packages[0]), COUNT);
    assert_eq!(fs::read_dir(cache.tmp()).expect("staging lists").count(), 0);
}

/// Checks the program of `project` with the packages in `cache`. Nothing in
/// the check can download: the `stav` crate has no network dependency, which
/// the test `dependencies.rs` of that crate pins.
fn check_project(project: &Path, cache: &Cache) -> Result<String, String> {
    let packages = stav::Packages::from_lock(project, cache.pkgs()).map_err(|e| e.to_string())?;
    let host = stav::Host::new(stav::MemoryLoader::new().with_file(
        project.join("main.stav"),
        "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.twice(2) }\n",
    ));
    let mut root = stav::RootSpec::new(
        "Root",
        vec![project.join("main.stav")],
        vec![stav::ImportRoot::new(project)],
    );
    root.packages = Some(packages);
    let checked = stav::check(&host, &root).map_err(|d| format!("{d}"))?;
    let value = checked
        .eval(&stav::Limits::default())
        .map_err(|d| format!("{d}"))?;
    Ok(value
        .value()
        .render(stav::Format::Json)
        .expect("the value renders"))
}

#[test]
fn a_program_checks_after_the_fetch_and_not_before() {
    let temp = TempDir::new();
    let fetched = new_cache(&temp);
    let project = temp.path.join("project");
    fs::create_dir_all(&project).expect("the project directory is writable");
    fs::write(
        project.join("stav.pkg.stav"),
        "name = \"root\"\nversion = \"1.0.0\"\ndeps.a.url = \"https://e.com/a.tar.gz\"\n",
    )
    .expect("the manifest is written");
    let files = [
        ("stav.pkg.stav", A, FILE),
        ("lib.stav", "fn twice(n: Int) -> Int = n * 2\n", FILE),
    ];
    let good = downloads([A_URL], [archive(&files)]);
    let tampered = downloads(
        [A_URL],
        [archive(&[
            ("stav.pkg.stav", A, FILE),
            ("lib.stav", "fn twice(n: Int) -> Int = n * 3\n", FILE),
        ])],
    );

    let error = check_project(&project, &fetched).expect_err("nothing is fetched");
    assert!(
        error.contains("E0723") && error.contains("does not exist"),
        "{error}"
    );

    let lock_path = project.join(FILE_NAME);
    fetch_into(&project, &fetched, &good, FetchLimits::default(), None)
        .expect("the package is fetched");
    let lock = Lock::parse(&fs::read_to_string(&lock_path).unwrap()).expect("the lock is written");
    let entry = lock.packages["a"].clone();
    let LockEntry::Url {
        ref version,
        ref hash,
        ..
    } = entry
    else {
        panic!("`a` is downloaded: {:?}", lock.packages["a"]);
    };
    assert!(version == "1.2.3" && hash.starts_with("b3:"));
    assert_eq!(
        fs::read_to_string(&lock_path).expect("the lock reads"),
        lock.to_stav().unwrap()
    );

    let elsewhere = temp.path.join("elsewhere");
    let error =
        check_project(&project, &Cache::at(elsewhere.clone())).expect_err("this cache is empty");
    assert!(
        error.contains("E0721: `a` is locked, but it is not in the cache"),
        "{error}"
    );
    assert_eq!(
        check_project(&project, &fetched).expect("it checks"),
        "{\n  \"x\": 4\n}\n"
    );
    let empty = MapDownload(BTreeMap::new());
    fetch_into(&project, &fetched, &empty, FetchLimits::default(), None)
        .expect("a second fetch needs no download");
    fs::remove_dir_all(fetched.tree(hex_of(&entry))).expect("the tree is removed");
    let error = fetch_into(&project, &fetched, &tampered, FetchLimits::default(), None)
        .expect_err("the archive changed");
    assert!(
        matches!(&error, FetchError::Code("E0722", _, _)),
        "{error:?}"
    );
    assert_eq!(
        fs::read_dir(fetched.pkgs()).expect("packages list").count(),
        0
    );
    assert_eq!(
        fs::read_dir(fetched.tmp()).expect("staging lists").count(),
        0
    );
}
