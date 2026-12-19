//! The standard host modules of Stav.
//!
//! A host declares the capabilities a program may use. The ones every host
//! needs, and would otherwise have to write again, live here: a directory a
//! program can read, a clock, and the environment. A host registers a module
//! with its `register` function, makes the capability with the reach it
//! decides, and passes it to a call. A program cannot make a capability, so
//! a method of one of these modules runs only over what the host built.
//!
//! [`clock`] and [`mod@env`] are portable. [`fs`] is Linux only: it resolves
//! a name beneath its directory with `openat2`, which the kernel applies to
//! the whole path. `http` is behind the `http` feature, so a host that does
//! not use it builds no HTTP client. The crate also has [`DiskLoader`], the
//! loader that reads source files from disk without leaving their import
//! roots.

#![forbid(unsafe_code)]

pub mod clock;
#[cfg(feature = "http")]
pub mod drive;
pub mod env;
#[cfg(target_os = "linux")]
pub mod fs;
#[cfg(feature = "http")]
pub mod http;
pub mod loader;

#[doc(inline)]
pub use stav::packages::in_package_cache;

/// Migration advice for a verified local legacy manifest with an unused destination.
pub const LEGACY_MANIFEST_HELP: &str = if cfg!(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "redox"
)) {
    "run `stav fetch` in its directory to migrate it"
} else {
    "verify the destination is unused, rename the manifest manually, then run `stav fetch` in its directory"
};

/// Atomically renames the legacy package manifest in `dir` to its reserved name.
/// A symbolic link to a regular file is renamed as a link.
///
/// # Errors
///
/// Returns an error if the exact source entry cannot be verified, it does
/// not resolve to a regular file, or the exclusive rename fails, including
/// when the destination already exists.
pub fn rename_legacy_manifest(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "redox"
    ))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        let source = dir.join("stav.pkg");
        let entry = stav::packages::exact_entry_metadata(&source)?;
        let target = if entry.is_symlink() {
            source.metadata()?
        } else {
            entry
        };
        if !target.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the legacy manifest must resolve to a regular file",
            ));
        }
        renameat_with(
            CWD,
            source,
            CWD,
            dir.join(stav::manifest::FILE_NAME),
            RenameFlags::NOREPLACE,
        )?;
        Ok(())
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "redox"
    )))]
    {
        let _ = dir;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "atomic migration is unavailable on this platform",
        ))
    }
}

#[doc(inline)]
pub use loader::DiskLoader;

#[cfg(feature = "http")]
pub use drive::{DriveError, drive, resume};

#[cfg(all(test, feature = "http"))]
mod test_http;
#[doc(hidden)]
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(all(test, target_os = "linux"))]
mod test_tree;

#[cfg(all(test, target_os = "linux"))]
#[path = "lib_tests.rs"]
mod tests;
