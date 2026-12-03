//! The tree hash of a package directory.

use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::Path;

/// The size of one read of a file that is hashed.
const BLOCK: usize = 128 * 1024;

/// Returns the tree hash of the directory `tree`: the BLAKE3 hash of a
/// canonical listing of its entries, sorted by path bytes, where each line
/// gives the entry's kind (directory, file or executable file), the length
/// of its path and the path, and for a file the BLAKE3 hash of its
/// contents.
///
/// Two directories have the same hash exactly when they hold the same
/// entries. A link or a special file is refused, since a package holds
/// files and directories only.
///
/// # Errors
///
/// Returns an error when an entry cannot be read, or when the tree holds
/// an entry that is not a file or a directory.
pub fn tree_hash(tree: &Path) -> io::Result<String> {
    let mut entries = Vec::new();
    walk(tree, tree, &mut entries)?;
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut listing = String::new();
    for (_, line) in entries {
        listing.push_str(&line);
    }
    Ok(blake3::hash(listing.as_bytes()).to_hex().to_string())
}

/// Appends the path and the line of every entry below `directory`.
fn walk(root: &Path, directory: &Path, out: &mut Vec<(String, String)>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let relative = relative(root, &path)?;
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            out.push((
                relative.clone(),
                format!("d {}:{relative}\n", relative.len()),
            ));
            walk(root, &path, out)?;
        } else if metadata.is_file() {
            let mut hasher = blake3::Hasher::new();
            hasher.update_reader(BufReader::with_capacity(BLOCK, File::open(&path)?))?;
            out.push((
                relative.clone(),
                format!(
                    "f {} {}:{relative} {}\n",
                    if executable(&metadata) { "x" } else { "-" },
                    relative.len(),
                    hasher.finalize().to_hex()
                ),
            ));
        } else {
            return Err(io::Error::other(format!(
                "the package contains `{relative}`, which is not a file or a directory"
            )));
        }
    }
    Ok(())
}

/// Returns the path of `path` below `root`, its components joined by `/`.
fn relative(root: &Path, path: &Path) -> io::Result<String> {
    path.strip_prefix(root)
        .map_err(|_| io::Error::other("a tree entry leaves its root"))?
        .components()
        .map(|component| {
            component
                .as_os_str()
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| io::Error::other("a tree entry is not UTF-8"))
        })
        .collect()
}

/// Returns whether the file is executable for someone.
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

#[cfg(test)]
#[path = "tree_tests.rs"]
mod tests;
