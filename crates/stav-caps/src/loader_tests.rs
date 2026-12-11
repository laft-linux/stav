use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::DiskLoader;

use stav::{ImportRoot, LoadError, Loader, RelPath};

/// The number that tells the trees of one process apart.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A directory under `target/` with an import root `root` and an `outside`
/// directory beside it, removed when it drops.
struct Tree {
    base: PathBuf,
}

impl Tree {
    fn new(name: &str) -> Self {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/stav-caps-tests")
            .join(format!(
                "loader-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(base.join("root")).expect("the tree is writable");
        fs::create_dir_all(base.join("outside")).expect("the tree is writable");
        Self { base }
    }

    fn root(&self) -> ImportRoot {
        ImportRoot::new(self.base.join("root"))
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.base.join(rel);
        fs::write(&path, text).expect("the file is writable");
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn read(loader: &DiskLoader, root: &ImportRoot, rel: &str) -> Result<String, LoadError> {
    loader.read(root, &RelPath::new(rel).expect("the path is relative"))
}

#[test]
fn reads_a_file_inside_the_root() {
    let tree = Tree::new("inside");
    tree.write("root/lib.stav", "fn one() -> Int = 1\n");
    let loader = DiskLoader::default();
    let text = read(&loader, &tree.root(), "lib.stav").expect("the file is read");
    assert_eq!(text, "fn one() -> Int = 1\n");
}

#[test]
fn a_missing_file_is_not_found() {
    let tree = Tree::new("missing");
    let loader = DiskLoader::default();
    assert!(matches!(
        read(&loader, &tree.root(), "none.stav"),
        Err(LoadError::NotFound)
    ));
}

#[test]
fn a_directory_is_not_a_file() {
    let tree = Tree::new("directory");
    fs::create_dir_all(tree.base.join("root/dir")).expect("the directory is made");
    let loader = DiskLoader::default();
    assert!(matches!(
        read(&loader, &tree.root(), "dir"),
        Err(LoadError::NotAFile)
    ));
}

#[test]
fn a_file_that_is_not_utf8_is_an_error() {
    let tree = Tree::new("utf8");
    fs::write(tree.base.join("root/lib.stav"), [0xff, 0xfe]).expect("the file is writable");
    let loader = DiskLoader::default();
    assert!(matches!(
        read(&loader, &tree.root(), "lib.stav"),
        Err(LoadError::Other(_))
    ));
}

#[cfg(unix)]
#[test]
fn a_link_that_leaves_the_root_is_refused() {
    let tree = Tree::new("link");
    tree.write("outside/secret.stav", "let secret = 1\n");
    std::os::unix::fs::symlink(
        tree.base.join("outside/secret.stav"),
        tree.base.join("root/lib.stav"),
    )
    .expect("the link is made");
    let loader = DiskLoader::default();
    assert!(matches!(
        read(&loader, &tree.root(), "lib.stav"),
        Err(LoadError::OutsideRoot)
    ));
}

#[cfg(unix)]
#[test]
fn a_file_inside_version_control_data_is_refused() {
    let tree = Tree::new("vcs");
    fs::create_dir_all(tree.base.join("root/.git")).expect("the tree is writable");
    fs::create_dir_all(tree.base.join("root/.jj/repo")).expect("the tree is writable");
    tree.write("root/.git/config", "token = 1\n");
    tree.write("root/.jj/repo/store.stav", "let x = 1\n");
    std::os::unix::fs::symlink(
        tree.base.join("root/.git/config"),
        tree.base.join("root/lib.stav"),
    )
    .expect("the link is made");
    let loader = DiskLoader::default();
    for rel in ["lib.stav", ".jj/repo/store.stav"] {
        assert!(
            matches!(read(&loader, &tree.root(), rel), Err(LoadError::Other(_))),
            "{rel}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_a_file_inside_the_root_is_read() {
    let tree = Tree::new("link-inside");
    tree.write("root/real.stav", "let real = 1\n");
    std::os::unix::fs::symlink(
        tree.base.join("root/real.stav"),
        tree.base.join("root/alias.stav"),
    )
    .expect("the link is made");
    let loader = DiskLoader::default();
    assert_eq!(
        read(&loader, &tree.root(), "alias.stav").expect("the file is read"),
        "let real = 1\n"
    );
}

#[test]
fn a_standard_module_is_served_from_its_directory() {
    let tree = Tree::new("std");
    fs::create_dir_all(tree.base.join("outside/std")).expect("the directory is made");
    tree.write("outside/std/strings.stav", "fn empty() -> Str = \"\"\n");
    let loader = DiskLoader {
        std_dir: Some(tree.base.join("outside/std")),
    };
    assert_eq!(
        loader
            .std_module("strings")
            .expect("the module is served")
            .as_ref(),
        "fn empty() -> Str = \"\"\n"
    );
    assert!(loader.std_module("none").is_none());
    let without = DiskLoader::default();
    assert!(without.std_module("strings").is_none());
}

#[test]
fn a_root_that_does_not_exist_is_not_found() {
    let loader = DiskLoader::default();
    let root = ImportRoot::new(Path::new("no-such-directory-for-the-loader-tests"));
    assert!(matches!(
        read(&loader, &root, "lib.stav"),
        Err(LoadError::NotFound)
    ));
}

fn list(
    loader: &DiskLoader,
    root: &ImportRoot,
    dir: Option<&str>,
) -> Result<Vec<String>, LoadError> {
    let dir = dir.map(|d| RelPath::new(d).expect("the path is relative"));
    loader.list(root, dir.as_ref())
}

#[test]
fn lists_a_directory_and_the_root_in_order() {
    let tree = Tree::new("list");
    fs::create_dir_all(tree.base.join("root/packages/b")).expect("the tree is writable");
    fs::create_dir_all(tree.base.join("root/packages/a")).expect("the tree is writable");
    tree.write("root/packages/c.stav", "");
    let loader = DiskLoader::default();
    assert_eq!(
        list(&loader, &tree.root(), Some("packages")).expect("the directory is listed"),
        ["a", "b", "c.stav"]
    );
    assert_eq!(
        list(&loader, &tree.root(), None).expect("the root is listed"),
        ["packages"]
    );
}

#[test]
fn listing_a_missing_directory_or_a_file_fails() {
    let tree = Tree::new("list-missing");
    tree.write("root/lib.stav", "");
    let loader = DiskLoader::default();
    assert_eq!(
        list(&loader, &tree.root(), Some("nope")),
        Err(LoadError::NotFound)
    );
    assert!(matches!(
        list(&loader, &tree.root(), Some("lib.stav")),
        Err(LoadError::Other(_))
    ));
}

#[cfg(unix)]
#[test]
fn a_link_to_a_directory_outside_the_root_is_not_listed() {
    let tree = Tree::new("list-outside");
    std::os::unix::fs::symlink(tree.base.join("outside"), tree.base.join("root/out"))
        .expect("the link is created");
    let loader = DiskLoader::default();
    assert_eq!(
        list(&loader, &tree.root(), Some("out")),
        Err(LoadError::OutsideRoot)
    );
}

#[test]
fn a_directory_inside_git_is_not_listed() {
    let tree = Tree::new("list-git");
    fs::create_dir_all(tree.base.join("root/.git/refs")).expect("the tree is writable");
    let loader = DiskLoader::default();
    assert!(matches!(
        list(&loader, &tree.root(), Some(".git")),
        Err(LoadError::Other(_))
    ));
}
