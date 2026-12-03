//! `caps/env`: the environment as a capability.
//!
//! A program reads only the variables the host named when it built the
//! [`Env`], and every other name is absent, so a program cannot learn a
//! secret of the machine the host did not hand it.

use std::collections::BTreeSet;

use stav::{CallCx, Capability, Digest, HostBuilder, HostFn};

/// An environment capability over some variable names.
pub struct Env {
    allowed: BTreeSet<String>,
}

impl Env {
    /// Returns an environment that holds no variable at all.
    pub fn new() -> Self {
        Self {
            allowed: BTreeSet::new(),
        }
    }

    /// Returns this environment with `name` added to the names a program
    /// may read.
    pub fn allow(mut self, name: impl Into<String>) -> Self {
        self.allowed.insert(name.into());
        self
    }

    /// Returns the value of the variable `name`, or `None` when the host
    /// did not name it, it is not set, or its value is not UTF-8.
    ///
    /// A value that is read is recorded as an input of the evaluation, so a
    /// host that caches sees which variables a value was built from.
    pub fn lookup(&self, cx: &CallCx<'_>, name: &str) -> Option<String> {
        if !self.allowed.contains(name) {
            return None;
        }
        let value = std::env::var(name).ok()?;
        let digest = blake3::hash(value.as_bytes());
        cx.record_input(format!("env.{name}"), Digest::new(*digest.as_bytes()));
        Some(value)
    }
}

impl Default for Env {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Env {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Env")
            .field("allowed", &self.allowed)
            .finish()
    }
}

/// Registers the `caps/env` module.
///
/// `lookup` is registered as non-deterministic, since the environment is
/// outside the arguments of the call, and a value it reads is recorded as an
/// input. The method is not `get`, which is a builtin: a builtin shadows a
/// method of its name.
pub fn register(host: &mut HostBuilder) {
    host.module("caps/env")
        .version("1.0.0")
        .opaque::<Env>("Env")
        .method(
            "lookup",
            HostFn::new(
                |cx: &CallCx, env: Capability<Env>, name: String| Ok(env.lookup(cx, &name)),
            )
            .deterministic(false),
        );
}

#[cfg(test)]
#[path = "env_tests.rs"]
mod tests;
