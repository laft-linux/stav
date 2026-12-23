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
    len: usize,
    text: OnceLock<String>,
}

impl Name {
    /// Returns the name that the texts of `parts` make in their order.
    pub(crate) fn join(parts: Vec<Name>) -> Self {
        Self::Joined(Arc::new(Joined {
            len: parts.iter().map(Name::len).fold(0, usize::saturating_add),
            parts,
            text: OnceLock::new(),
        }))
    }

    /// Returns the length of the name in bytes, without putting it together.
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Plain(text) => text.len(),
            Self::Joined(joined) => joined.len,
        }
    }
}

impl From<&str> for Name {
    fn from(text: &str) -> Self {
        Self::Plain(text.into())
    }
}

/// The length in bytes up to which a message shows a type.
pub(crate) const SHOWN: usize = 120;

/// A text that ends in `...` once a piece would take it over a length.
pub(crate) struct Cut {
    text: String,
    limit: usize,
}

impl Cut {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            text: String::new(),
            limit,
        }
    }

    /// Appends `piece`, or ends the text and returns `false`. The first piece
    /// always fits, so that a text is never only dots.
    pub(crate) fn push(&mut self, piece: &str) -> bool {
        let fits =
            self.text.is_empty() || self.text.len().saturating_add(piece.len()) <= self.limit;
        self.text.push_str(if fits { piece } else { "..." });
        fits
    }

    pub(crate) fn finish(self) -> String {
        self.text
    }
}

impl Name {
    /// Appends the name to `out`, and returns `false` if it does not fit.
    pub(crate) fn write(&self, out: &mut Cut) -> bool {
        let mut work = vec![self];
        while let Some(name) = work.pop() {
            let fits = match name {
                Self::Plain(part) => out.push(part),
                Self::Joined(joined) => match joined.text.get() {
                    Some(text) if out.text.len().saturating_add(text.len()) <= out.limit => {
                        out.push(text)
                    }
                    _ => {
                        work.extend(joined.parts.iter().rev());
                        true
                    }
                },
            };
            if !fits {
                return false;
            }
        }
        true
    }

    /// Returns the name for a message, cut to a length that a reader can take
    /// in.
    pub(crate) fn show(&self) -> String {
        let mut out = Cut::new(SHOWN);
        self.write(&mut out);
        out.finish()
    }
}

impl Deref for Name {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Plain(text) => text,
            Self::Joined(joined) => joined.text.get_or_init(|| {
                let mut out = Cut::new(usize::MAX);
                for part in &joined.parts {
                    part.write(&mut out);
                }
                out.finish()
            }),
        }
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
