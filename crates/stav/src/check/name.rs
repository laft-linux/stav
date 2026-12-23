//! Names of declarations and of their instantiations.

use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

/// The name of a struct or a sum. The name of an instantiation spells out its
/// arguments, so it can be far longer than the program that declares it. It
/// is put together when it is first read.
#[derive(Clone)]
pub(crate) enum Name {
    Plain(Arc<str>),
    Joined(Arc<Joined>),
}

/// A name made of others.
pub(crate) struct Joined {
    parts: Vec<Name>,
    text: OnceLock<String>,
}

impl Name {
    /// Returns the name that the texts of `parts` make in their order.
    pub(crate) fn join(parts: Vec<Name>) -> Self {
        Self::Joined(Arc::new(Joined {
            parts,
            text: OnceLock::new(),
        }))
    }
}

impl From<&str> for Name {
    fn from(text: &str) -> Self {
        Self::Plain(text.into())
    }
}

impl Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Plain(text) => text,
            Self::Joined(joined) => joined.text.get_or_init(|| {
                let mut text = String::new();
                let mut work: Vec<&Name> = joined.parts.iter().rev().collect();
                while let Some(name) = work.pop() {
                    match name {
                        Self::Plain(part) => text.push_str(part),
                        Self::Joined(part) => match part.text.get() {
                            Some(part) => text.push_str(part),
                            None => work.extend(part.parts.iter().rev()),
                        },
                    }
                }
                text
            }),
        }
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self)
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

/// Names can nest as deep as types do, so they are dropped without recursion.
impl Drop for Joined {
    fn drop(&mut self) {
        let mut work = std::mem::take(&mut self.parts);
        while let Some(name) = work.pop() {
            if let Name::Joined(joined) = name
                && let Some(mut joined) = Arc::into_inner(joined)
            {
                work.append(&mut joined.parts);
            }
        }
    }
}
