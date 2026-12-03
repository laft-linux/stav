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
pub use loader::DiskLoader;

#[cfg(feature = "http")]
pub use drive::{DriveError, drive, resume};

#[cfg(all(test, feature = "http"))]
mod test_http;
#[cfg(all(test, target_os = "linux"))]
mod test_tree;
