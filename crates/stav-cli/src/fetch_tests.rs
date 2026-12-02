use std::ffi::OsStr;
use std::fs;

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
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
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

fn cache(temp: &TempDir) -> Cache {
    let cache = Cache {
        base: temp.path.join("cache"),
    };
    fs::create_dir_all(cache.pkgs()).expect("the cache is writable");
    fs::create_dir_all(cache.tmp()).expect("the cache is writable");
    cache
}

fn manifest(source: &str) -> stav::Manifest {
    stav::manifest::check(source).expect("the manifest checks")
}

fn fetcher<'a>(
    cache: &'a Cache,
    download: &'a MapDownload,
    root: &stav::Manifest,
    lock: &'a BTreeMap<String, LockEntry>,
    update: Option<&'a str>,
) -> Fetcher<'a> {
    Fetcher {
        cache,
        download,
        limits: FetchLimits::default(),
        update,
        lock,
        packages: BTreeMap::new(),
        dependents: BTreeMap::new(),
        expanded: 0,
        root: root.deps.clone(),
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
    LockEntry {
        version: version.to_owned(),
        url: url.to_owned(),
        hash: hash.to_owned(),
    }
}

const A: &str = "name = \"a\"\nversion = \"1.2.3\"\n";
const A_URL: &str = "https://e.com/a.tar.gz";
const B_URL: &str = "https://e.com/b.tar.gz";
const ROOT: &str = "the root manifest";

#[test]
fn the_lock_json_is_canonical() {
    let lock = LockFile {
        format: 1,
        packages: BTreeMap::from([("a".to_owned(), entry("1.0.0", A_URL, "b3:aa"))]),
    };
    let text = lock_json(&lock).expect("the lock serializes");
    assert_eq!(
        text,
        "{\n  \"format\": 1,\n  \"packages\": {\n    \"a\": {\n      \"hash\": \"b3:aa\",\n      \"url\": \"https://e.com/a.tar.gz\",\n      \"version\": \"1.0.0\"\n    }\n  }\n}\n"
    );
}

#[test]
fn a_lock_round_trips_and_another_format_is_refused() {
    let temp = TempDir::new();
    let path = temp.path.join("stav.lock");
    assert_eq!(
        read_lock(&path).expect("a missing lock is empty"),
        LockFile {
            format: 1,
            packages: BTreeMap::new()
        }
    );
    let lock = LockFile {
        format: 1,
        packages: BTreeMap::from([("a".to_owned(), entry("1.0.0", A_URL, "b3:aa"))]),
    };
    write_lock(&path, &lock).expect("the lock is written");
    assert_eq!(read_lock(&path).expect("the lock reads"), lock);
    assert_eq!(
        fs::read_dir(&temp.path)
            .expect("the directory lists")
            .count(),
        1,
        "the temporary file is renamed"
    );
    fs::write(&path, "{\"format\": 2, \"packages\": {}}").expect("the lock is written");
    assert!(
        read_lock(&path)
            .expect_err("the format is refused")
            .contains("format 2")
    );
    fs::write(&path, "[]").expect("the lock is written");
    assert!(
        read_lock(&path)
            .expect_err("the shape is refused")
            .contains("not a lock")
    );
}

#[test]
fn a_package_is_unpacked() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let bytes = archive(&[("stav.pkg", A, FILE), ("lib.stav", "x = 1\n", FILE)]);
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
fn an_xz_package_is_unpacked() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let bytes = xz_archive(&[("stav.pkg", A, FILE)]);
    let unpacked = unpack(
        &cache,
        "https://e.com/a.tar.xz?token=1#x",
        &bytes,
        &FetchLimits::default(),
        None,
    )
    .expect("the xz archive unpacks");
    assert!(tree_of(&cache, &unpacked).join("stav.pkg").is_file());
}

#[test]
fn the_same_tree_has_the_same_hash() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let first = archive(&[("stav.pkg", A, FILE), ("dir/lib.stav", "x = 1\n", FILE)]);
    let second = archive(&[("dir/lib.stav", "x = 1\n", FILE), ("stav.pkg", A, FILE)]);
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
    let cache = cache(&temp);
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Directory);
    header.set_size(0);
    header.set_mode(0o755);
    header.set_cksum();
    let mut builder = tar::Builder::new(Vec::new());
    builder
        .append_data(&mut header, "./", &[][..])
        .expect("the directory goes in the archive");
    for (path, content, mode) in [("./stav.pkg", A, FILE), ("lib.stav", "x = 1\n", FILE)] {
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
    assert!(tree_of(&cache, &unpacked).join("stav.pkg").is_file());
    assert!(tree_of(&cache, &unpacked).join("lib.stav").is_file());
}

#[test]
fn a_file_without_a_path_is_refused() {
    let temp = TempDir::new();
    let cache = cache(&temp);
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
    let cache = cache(&temp);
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
    let cache = cache(&temp);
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
    let cache = cache(&temp);
    let plain = unpack(
        &cache,
        A_URL,
        &archive(&[("run.stav", "x = 1\n", FILE)]),
        &FetchLimits::default(),
        None,
    )
    .expect("the archive unpacks");
    let executable = unpack(
        &cache,
        A_URL,
        &archive(&[("run.stav", "x = 1\n", EXECUTABLE)]),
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
    let cache = cache(&temp);
    let bytes = archive(&[("a.stav", "a\n", FILE), ("b.stav", "b\n", FILE)]);
    let error = unpack(&cache, A_URL, &bytes, &limits(1, 1 << 20), None)
        .expect_err("the entry limit is enforced");
    assert!(matches!(&error, FetchError::Message(m) if m.contains("entry limit of 1")));
}

#[test]
fn the_expanded_limit_is_enforced() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let bytes = archive(&[("a.stav", "0123456789", FILE)]);
    let error = unpack(&cache, A_URL, &bytes, &limits(10, 5), None)
        .expect_err("the expanded limit is enforced");
    assert!(matches!(&error, FetchError::Message(m) if m.contains("expanded limit")));
}

#[test]
fn a_long_path_record_beyond_the_limits_is_refused() {
    let temp = TempDir::new();
    let cache = cache(&temp);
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
    let cache = cache(&temp);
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
    let cache = cache(&temp);
    let bytes = archive(&[("stav.pkg", A, FILE)]);
    let error = unpack(
        &cache,
        A_URL,
        &bytes,
        &FetchLimits::default(),
        Some("b3:deadbeef"),
    )
    .expect_err("the tree hash differs");
    assert!(matches!(error, FetchError::Code("E0722", _)));
    assert_eq!(
        fs::read_dir(cache.pkgs()).expect("packages list").count(),
        0
    );
    assert_eq!(fs::read_dir(cache.tmp()).expect("staging lists").count(), 0);
}

#[test]
fn a_package_resolves_and_records_its_version() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg", A, FILE)])]);
    let lock = BTreeMap::new();
    let mut fetcher = fetcher(&cache, &download, &root, &lock, None);
    let entry = fetcher
        .fetch("a", A_URL, ROOT)
        .expect("the package resolves");
    assert_eq!(entry.version, "1.2.3");
    assert_eq!(entry.url, A_URL);
    assert!(entry.hash.starts_with("b3:"));
    assert!(cache.tree(hash_hex(&entry.hash)).is_dir());
}

#[test]
fn a_cached_package_is_reused_without_a_download() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg", A, FILE)])]);
    let first = fetcher(&cache, &download, &root, &BTreeMap::new(), None)
        .fetch("a", A_URL, ROOT)
        .expect("the package resolves");
    let lock = BTreeMap::from([("a".to_owned(), first.clone())]);
    let download = MapDownload(BTreeMap::new());
    let second = fetcher(&cache, &download, &root, &lock, None)
        .fetch("a", A_URL, ROOT)
        .expect("the cached tree is reused");
    assert_eq!(second, first);
    let download = MapDownload(BTreeMap::new());
    let error = fetcher(&cache, &download, &root, &lock, Some("a"))
        .fetch("a", A_URL, ROOT)
        .expect_err("the update downloads again");
    assert!(matches!(error, FetchError::Message(_)));
}

#[test]
fn the_root_entry_wins_a_transitive_conflict() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let c = "https://e.com/root-c.tar.gz";
    let root = root_with(&[("a", A_URL), ("c", c)]);
    let download = downloads(
        [A_URL, c, "https://e.com/a-c.tar.gz"],
        [
            archive(&[(
                "stav.pkg",
                "name = \"a\"\nversion = \"1.0.0\"\ndeps.c.url = \"https://e.com/a-c.tar.gz\"\n",
                FILE,
            )]),
            archive(&[("stav.pkg", "name = \"c\"\nversion = \"1.0.0\"\n", FILE)]),
            archive(&[("stav.pkg", "name = \"c\"\nversion = \"2.0.0\"\n", FILE)]),
        ],
    );
    let lock = BTreeMap::new();
    let mut fetcher = fetcher(&cache, &download, &root, &lock, None);
    fetcher
        .fetch("a", A_URL, ROOT)
        .expect("the root entry settles the conflict");
    fetcher.fetch("c", c, ROOT).expect("the root entry is used");
    let c = fetcher.packages.get("c").expect("the package is locked");
    assert_eq!(c.url, "https://e.com/root-c.tar.gz");
    assert_eq!(c.version, "1.0.0");
}

#[test]
fn two_transitive_urls_are_e0720() {
    let temp = TempDir::new();
    let cache = cache(&temp);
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
                "stav.pkg",
                "name = \"a\"\nversion = \"1.0.0\"\ndeps.c.url = \"https://e.com/a-c.tar.gz\"\n",
                FILE,
            )]),
            archive(&[(
                "stav.pkg",
                "name = \"b\"\nversion = \"1.0.0\"\ndeps.c.url = \"https://e.com/b-c.tar.gz\"\n",
                FILE,
            )]),
            archive(&[("stav.pkg", "name = \"c\"\nversion = \"1.0.0\"\n", FILE)]),
            archive(&[("stav.pkg", "name = \"c\"\nversion = \"1.0.0\"\n", FILE)]),
        ],
    );
    let lock = BTreeMap::new();
    let mut fetcher = fetcher(&cache, &download, &root, &lock, None);
    fetcher
        .fetch("a", A_URL, ROOT)
        .expect("the first package resolves");
    let error = fetcher
        .fetch("b", B_URL, ROOT)
        .expect_err("the two URLs conflict");
    let FetchError::Code("E0720", message) = &error else {
        panic!("the code is E0720: {error:?}");
    };
    assert!(message.contains("`a`, `b` depend on it"), "{message}");
    assert!(message.contains("https://e.com/a-c.tar.gz"), "{message}");
    assert!(message.contains("https://e.com/b-c.tar.gz"), "{message}");
}

#[test]
fn a_locked_hash_that_differs_is_e0722() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg", A, FILE)])]);
    let lock = BTreeMap::from([("a".to_owned(), entry("1.2.3", A_URL, "b3:deadbeef"))]);
    let error = fetcher(&cache, &download, &root, &lock, None)
        .fetch("a", A_URL, ROOT)
        .expect_err("the tree hash differs");
    assert!(
        matches!(&error, FetchError::Code("E0722", m) if m.contains("b3:deadbeef")),
        "{error:?}"
    );
}

#[test]
fn a_changed_url_without_update_is_e0723() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let new = "https://e.com/new.tar.gz";
    let root = root_with(&[("a", new)]);
    let download = MapDownload(BTreeMap::new());
    let lock = BTreeMap::from([(
        "a".to_owned(),
        entry("1.2.3", "https://e.com/old.tar.gz", "b3:deadbeef"),
    )]);
    let error = fetcher(&cache, &download, &root, &lock, None)
        .fetch("a", new, ROOT)
        .expect_err("the lock is stale");
    assert!(
        matches!(&error, FetchError::Code("E0723", m) if m.contains("old.tar.gz")),
        "{error:?}"
    );
}

#[test]
fn update_fetches_again() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("stav.pkg", A, FILE)])]);
    let stale = BTreeMap::from([("a".to_owned(), entry("0.0.1", A_URL, "b3:deadbeef"))]);
    for update in [Some("a"), Some("")] {
        let entry = fetcher(&cache, &download, &root, &stale, update)
            .fetch("a", A_URL, ROOT)
            .expect("the update re-resolves");
        assert_eq!(entry.version, "1.2.3");
        assert_ne!(entry.hash, "b3:deadbeef");
    }
}

#[test]
fn a_cycle_terminates() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads(
        [A_URL, B_URL],
        [
            archive(&[(
                "stav.pkg",
                "name = \"a\"\nversion = \"1.0.0\"\ndeps.b.url = \"https://e.com/b.tar.gz\"\n",
                FILE,
            )]),
            archive(&[(
                "stav.pkg",
                "name = \"b\"\nversion = \"1.0.0\"\ndeps.a.url = \"https://e.com/a.tar.gz\"\n",
                FILE,
            )]),
        ],
    );
    let lock = BTreeMap::new();
    let mut fetcher = fetcher(&cache, &download, &root, &lock, None);
    fetcher.fetch("a", A_URL, ROOT).expect("the cycle resolves");
    assert_eq!(fetcher.packages.len(), 2);
}

#[test]
fn a_package_without_a_manifest_is_an_error() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads([A_URL], [archive(&[("lib.stav", "x = 1\n", FILE)])]);
    let error = fetcher(&cache, &download, &root, &BTreeMap::new(), None)
        .fetch("a", A_URL, ROOT)
        .expect_err("the manifest is missing");
    assert!(
        matches!(&error, FetchError::Message(m) if m.contains("cannot read")),
        "{error:?}"
    );
}

#[test]
fn a_package_with_a_bad_manifest_is_reported() {
    let temp = TempDir::new();
    let cache = cache(&temp);
    let root = root_with(&[("a", A_URL)]);
    let download = downloads(
        [A_URL],
        [archive(&[("stav.pkg", "import \"./x.stav\" as x\n", FILE)])],
    );
    let error = fetcher(&cache, &download, &root, &BTreeMap::new(), None)
        .fetch("a", A_URL, ROOT)
        .expect_err("the manifest does not check");
    assert!(matches!(error, FetchError::Manifest(_)));
}

#[test]
fn clean_tmp_removes_only_unheld_staging_directories() {
    let temp = TempDir::new();
    let cache = cache(&temp);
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
    let cache = cache(&temp);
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
