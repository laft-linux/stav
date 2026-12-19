//! Filesystem probes for migration tests.

use std::path::Path;

/// Checks whether an exclusive rename succeeds on the fixture's filesystem.
///
/// # Panics
///
/// Panics if the fixture cannot be created or removed, or the probe fails
/// for a reason other than an unsupported operation.
pub fn supports_exclusive_rename(dir: &Path) -> bool {
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "redox"
    ))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        use rustix::io::Errno;
        use std::fs;

        let source = dir.join("rename-probe");
        let destination = dir.join("rename-probe-moved");
        fs::File::create_new(&source).expect("the fixture permits creating the probe file");
        let result = renameat_with(CWD, &source, CWD, &destination, RenameFlags::NOREPLACE);
        fs::remove_file(if result.is_ok() { destination } else { source })
            .expect("the probe file can be removed");
        match result {
            Ok(()) => true,
            Err(Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP) => false,
            #[cfg(target_vendor = "apple")]
            Err(Errno::NOTSUP) => false,
            Err(error) => panic!("exclusive rename probe failed: {error}"),
        }
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "redox"
    )))]
    {
        let _ = dir;
        false
    }
}
