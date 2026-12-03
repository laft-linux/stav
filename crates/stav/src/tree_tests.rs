use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::tree_hash;

/// A directory below the temporary directory of the user, removed when it
/// is dropped.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "stav-tree-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("the test directory is writable");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().expect("a parent")).expect("the directory is writable");
    fs::write(path, text).expect("the file is written");
}

#[test]
fn the_hash_follows_the_entries_of_the_tree() {
    let temp = TempDir::new("entries");
    let a = temp.path.join("a");
    write(&a.join("lib.stav"), "x = 1\n");
    let first = tree_hash(&a).expect("the tree is hashed");
    assert_eq!(first.len(), 64);

    let b = temp.path.join("b");
    write(&b.join("lib.stav"), "x = 1\n");
    assert_eq!(tree_hash(&b).expect("the tree is hashed"), first);

    write(&a.join("data.toml"), "x = 1\n");
    let with_file = tree_hash(&a).expect("the tree is hashed");
    assert_ne!(with_file, first);

    fs::remove_file(a.join("data.toml")).expect("the file is removed");
    write(&a.join("nested/deep/lib.stav"), "x = 1\n");
    let nested = tree_hash(&a).expect("the tree is hashed");
    assert_ne!(nested, first);
    assert_ne!(nested, with_file);

    fs::write(a.join("nested/deep/lib.stav"), "x = 2\n").expect("the file is written");
    let changed = tree_hash(&a).expect("the tree is hashed");
    assert_ne!(changed, nested);

    fs::remove_dir_all(a.join("nested")).expect("the directory is removed");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(a.join("lib.stav"), fs::Permissions::from_mode(0o755))
            .expect("the mode is set");
        let executable = tree_hash(&a).expect("the tree is hashed");
        assert_ne!(executable, first);
        fs::set_permissions(a.join("lib.stav"), fs::Permissions::from_mode(0o644))
            .expect("the mode is set");
    }
    assert_eq!(tree_hash(&a).expect("the tree is hashed"), first);
}

#[cfg(unix)]
#[test]
fn a_link_is_refused() {
    let temp = TempDir::new("link");
    write(&temp.path.join("lib.stav"), "x = 1\n");
    std::os::unix::fs::symlink("lib.stav", temp.path.join("link.stav"))
        .expect("the link is created");
    let error = tree_hash(&temp.path).expect_err("a package holds no link");
    assert!(
        error
            .to_string()
            .contains("`link.stav`, which is not a file or a directory"),
        "{error}"
    );
}

#[test]
fn a_missing_tree_is_an_error() {
    let temp = TempDir::new("missing");
    let error = tree_hash(&temp.path.join("nowhere")).expect_err("the tree does not exist");
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}
