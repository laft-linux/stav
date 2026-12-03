//! `caps/fs`: a read-only directory capability.
//!
//! A [`Dir`] is one directory and everything beneath it. Every name the
//! capability resolves is resolved by `openat2` with `RESOLVE_BENEATH`, which
//! the kernel applies to the whole path, so a name that leaves the directory
//! is refused, including one whose symbolic link leaves it, and a rename
//! between the check and the open cannot widen it. The capability has no
//! write method at all, and [`Dir::sub`] only narrows it.
//!
//! The module needs Linux, whose `openat2` resolves a name beneath a
//! directory.
//!
//! ```
//! use stav::CallCx;
//! use stav_caps::fs::Dir;
//!
//! let dir = Dir::open(".").expect("the current directory opens");
//! let text = dir.read(&CallCx::detached(1024), "Cargo.toml");
//! assert!(text.is_ok());
//! ```

use std::fmt;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{Dir as Entries, FileType, Mode, OFlags, ResolveFlags, fstat, open, openat2};
use rustix::io::{Errno, read};
use stav::{CallCx, Capability, Digest, HostBuilder, HostFn};

/// The size of one read of a file.
const BLOCK: usize = 64 * 1024;

/// A read-only capability over one directory and everything beneath it.
///
/// A host opens a directory with [`Dir::open`], which is where it decides
/// the reach of the capability, and passes it to a call as a
/// [`Capability`]. A program can then read files below it, list it, ask
/// whether a name exists, and take a narrower directory with [`Dir::sub`],
/// and can do nothing else: the type has no method that writes, and the
/// program cannot name a directory of its own.
pub struct Dir {
    fd: OwnedFd,
    /// The path the directory was opened from, for messages only.
    path: String,
}

impl Dir {
    /// Opens `path` as a directory capability.
    ///
    /// The host calls this to decide the reach of the capability: every name
    /// a program resolves through it is resolved beneath this directory.
    ///
    /// # Errors
    ///
    /// Returns an error when `path` cannot be opened, or is not a directory.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let fd = open(path, flags, Mode::empty()).map_err(|error| failed(path.display(), error))?;
        Ok(Self {
            fd,
            path: path.display().to_string(),
        })
    }

    /// Returns the text of the file `name`, which must be a regular file of
    /// at most `cx.string_limit()` bytes.
    ///
    /// The file is read in blocks, and the call's cancellation and deadline
    /// are polled between them. The read is recorded as an input of the
    /// evaluation, so a host that caches sees which files a value was built
    /// from.
    ///
    /// # Errors
    ///
    /// Returns an error when the name leaves the directory, when it is not a
    /// regular file, when the file is larger than one string of the call,
    /// when it is not UTF-8, and when it cannot be read.
    pub fn read(&self, cx: &CallCx<'_>, name: &str) -> io::Result<String> {
        let fd = self
            .resolve(name, OFlags::RDONLY | OFlags::NONBLOCK)
            .map_err(|error| failed(name, error))?;
        let metadata = fstat(&fd).map_err(|error| failed(name, error))?;
        if !FileType::from_raw_mode(metadata.st_mode).is_file() {
            return Err(refused(name, "is not a regular file"));
        }
        let limit = cx.string_limit();
        if metadata.st_size > 0 && metadata.st_size as u64 > limit {
            return Err(too_large(name, limit));
        }
        let mut bytes = Vec::new();
        let mut block = [0u8; BLOCK];
        loop {
            if cx.cancelled() {
                return Err(io::Error::other("the call was cancelled"));
            }
            if cx
                .deadline()
                .is_some_and(|at| std::time::Instant::now() >= at)
            {
                return Err(io::Error::other("the call ran past its deadline"));
            }
            let count = read(&fd, &mut block).map_err(|error| failed(name, error))?;
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&block[..count]);
            if bytes.len() as u64 > limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "`{name}` grew past the string limit of {limit} bytes while it was read"
                    ),
                ));
            }
        }
        let text = String::from_utf8(bytes).map_err(|_| refused(name, "is not UTF-8"))?;
        let digest = blake3::hash(text.as_bytes());
        cx.record_input(
            format!("{}/{}", self.path, name),
            Digest::new(*digest.as_bytes()),
        );
        Ok(text)
    }

    /// Returns the names in the directory, sorted and with no `.` or `..`.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory cannot be read, or holds a name
    /// that is not UTF-8.
    pub fn list(&self) -> io::Result<Vec<String>> {
        let entries = Entries::read_from(&self.fd).map_err(|error| failed(&self.path, error))?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| failed(&self.path, error))?;
            let name = entry.file_name().to_str().map_err(|_| {
                io::Error::other(format!(
                    "`{}`: the directory holds a name that is not UTF-8",
                    self.path
                ))
            })?;
            if name != "." && name != ".." {
                names.push(name.to_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Returns whether `name` resolves inside the directory.
    ///
    /// A name that leaves the directory is not there, and neither is one
    /// that does not resolve.
    ///
    /// # Errors
    ///
    /// Returns an error when the name cannot be checked for a reason other
    /// than the entry being absent.
    pub fn exists(&self, name: &str) -> io::Result<bool> {
        match self.resolve(name, OFlags::PATH) {
            Ok(_) => Ok(true),
            Err(Errno::NOENT | Errno::NOTDIR | Errno::XDEV | Errno::LOOP) => Ok(false),
            Err(error) => Err(failed(name, error)),
        }
    }

    /// Returns the subdirectory `name` as its own capability, narrower than
    /// this one: every name it resolves is resolved beneath that directory.
    ///
    /// # Errors
    ///
    /// Returns an error when the name leaves the directory, or is not a
    /// directory.
    pub fn sub(&self, name: &str) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NONBLOCK;
        let fd = self
            .resolve(name, flags)
            .map_err(|error| failed(name, error))?;
        Ok(Self {
            fd,
            path: format!("{}/{name}", self.path),
        })
    }

    /// Resolves `name` beneath the directory with `flags`, refusing a name
    /// that leaves it.
    fn resolve(&self, name: &str, flags: OFlags) -> Result<OwnedFd, Errno> {
        let flags = flags | OFlags::CLOEXEC;
        openat2(&self.fd, name, flags, Mode::empty(), ResolveFlags::BENEATH)
    }
}

impl fmt::Debug for Dir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Dir").field("path", &self.path).finish()
    }
}

/// Registers the `caps/fs` module.
///
/// A program reaches the capability only as a `Dir` parameter of a function
/// the host calls, since it cannot make one. Every method is registered as
/// non-deterministic, because it reads the file system, whose contents can
/// change between two calls with the same arguments.
pub fn register(host: &mut HostBuilder) {
    host.module("caps/fs")
        .version("1.0.0")
        .opaque::<Dir>("Dir")
        .method(
            "read",
            HostFn::new(|cx: &CallCx, dir: Capability<Dir>, name: String| {
                dir.read(cx, &name).map_err(host_error)
            })
            .deterministic(false),
        )
        .method(
            "list",
            HostFn::new(|dir: Capability<Dir>| dir.list().map_err(host_error)).deterministic(false),
        )
        .method(
            "exists",
            HostFn::new(|dir: Capability<Dir>, name: String| dir.exists(&name).map_err(host_error))
                .deterministic(false),
        )
        .method(
            "sub",
            HostFn::new(|dir: Capability<Dir>, name: String| {
                dir.sub(&name).map(Capability::new).map_err(host_error)
            })
            .deterministic(false),
        );
}

/// Returns the error a method reports to the program. The evaluator names
/// the function, so the message is the capability error alone.
fn host_error(error: io::Error) -> stav::HostError {
    stav::HostError::Message(error.to_string())
}

/// Returns the error of a name that cannot be resolved, or a directory that
/// cannot be opened, with a message that names it.
fn failed(name: impl fmt::Display, error: Errno) -> io::Error {
    let (kind, reason) = match error {
        Errno::NOENT => (io::ErrorKind::NotFound, "no such file or directory".to_owned()),
        Errno::NOTDIR => (io::ErrorKind::NotADirectory, "not a directory".to_owned()),
        Errno::XDEV => (
            io::ErrorKind::PermissionDenied,
            "the name leaves the directory".to_owned(),
        ),
        Errno::ACCESS | Errno::PERM => {
            (io::ErrorKind::PermissionDenied, "permission denied".to_owned())
        }
        Errno::LOOP => (io::ErrorKind::Other, "a symbolic link loops".to_owned()),
        Errno::NAMETOOLONG => (io::ErrorKind::InvalidInput, "the name is too long".to_owned()),
        Errno::NOSYS => (
            io::ErrorKind::Unsupported,
            "`openat2` is not available on this kernel: a directory capability needs Linux 5.6 or newer".to_owned(),
        ),
        error => (io::ErrorKind::Other, error.to_string()),
    };
    io::Error::new(kind, format!("`{name}`: {reason}"))
}

/// Returns the error of an entry that is of the wrong kind.
fn refused(name: &str, reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("`{name}` {reason}"))
}

/// Returns the error of a file that holds more than one string of the call.
fn too_large(name: &str, limit: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("`{name}` is larger than the string limit of {limit} bytes"),
    )
}

#[cfg(test)]
#[path = "fs_tests.rs"]
mod tests;
