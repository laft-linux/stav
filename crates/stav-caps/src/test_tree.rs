//! A temporary tree for the tests of this crate.
//!
//! Every test works in its own directory under `target/stav-caps-tests`,
//! which drops with the tree, so the tests of the crate can write files
//! without touching a system temporary directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::CWD;
use rustix::fs::{FileType, Mode, mknodat};

/// The number that tells the trees of one process apart.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A directory that is removed when it drops.
pub(crate) struct Tree {
    root: PathBuf,
}

impl Tree {
    /// Creates an empty tree named `name`.
    pub(crate) fn new(name: &str) -> Self {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/stav-caps-tests")
            .join(format!(
                "{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(&base).expect("the tree is writable");
        Self { root: base }
    }

    /// Returns the directory of the tree.
    pub(crate) fn path(&self) -> &Path {
        &self.root
    }

    /// Writes `bytes` to `name`, creating its parent directories.
    pub(crate) fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("the parent is writable");
        }
        fs::write(&path, bytes).expect("the file is writable");
        path
    }

    /// Creates the directory `name`, with its parents.
    pub(crate) fn mkdir(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(&path).expect("the directory is writable");
        path
    }

    /// Creates the symbolic link `name` that points at `target`.
    pub(crate) fn symlink(&self, target: &str, name: &str) -> PathBuf {
        let path = self.root.join(name);
        std::os::unix::fs::symlink(target, &path).expect("the link is writable");
        path
    }

    /// Creates the named pipe `name`.
    pub(crate) fn fifo(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        let mode = Mode::RUSR | Mode::WUSR;
        mknodat(CWD, &path, FileType::Fifo, mode, 0).expect("the pipe is writable");
        path
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
