//! Compiles the Rust examples of the Stav guide as doctests, so that an
//! example that stops compiling or running fails the tests.
//!
//! A line of an example that starts with `# ` is context the guide does not
//! show: rustdoc compiles it, and the docs site leaves it out.

#![forbid(unsafe_code)]

#[cfg(doctest)]
#[doc = include_str!("../../guide/embedding.md")]
mod embedding {}

#[cfg(doctest)]
#[doc = include_str!("../../guide/host-interfaces.md")]
mod host_interfaces {}

#[cfg(doctest)]
#[doc = include_str!("../../guide/two-phase-hosts.md")]
mod two_phase_hosts {}

#[cfg(doctest)]
#[doc = include_str!("../../guide/effects.md")]
mod effects {}

#[cfg(doctest)]
#[doc = include_str!("../../guide/moving-editions.md")]
mod moving_editions {}
