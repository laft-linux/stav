//! Data documents as trees that know where each part was written.

pub(crate) mod toml;

use std::rc::Rc;

use crate::diagnostic::Diagnostic;
use crate::span::Span;

/// The number of levels of tables and lists that a document may have.
pub const MAX_DEPTH: usize = 200;

/// A value of a document, with its place.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// The place of the value. A table has the place of its header or its
    /// braces. A table that only longer headers name has the place of the first
    /// of them, and one that only dotted keys name has that of its first key.
    /// The root has the start of the document.
    pub span: Span,
    /// The value.
    pub data: Data,
}

impl Node {
    /// Returns the entry of a table named `key`.
    pub(crate) fn entry(&self, key: &str) -> Option<&Entry> {
        match &self.data {
            Data::Table(entries) => entries.iter().find(|entry| *entry.key == *key),
            _ => None,
        }
    }
}

/// What a value of a document holds.
#[derive(Debug, Clone, PartialEq)]
pub enum Data {
    /// A boolean.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// Any other number, always finite.
    Float(f64),
    /// A string.
    Str(String),
    /// A date or a time, as the document writes it, except that a `T` stands
    /// between date and time.
    Time(String),
    /// A list.
    List(Vec<Node>),
    /// The entries of a table in the order of the document, each key once.
    Table(Vec<Entry>),
}

/// An entry of a table.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// The key.
    pub key: Rc<str>,
    /// The place of the key where it is given first.
    pub at: Span,
    /// The value.
    pub node: Node,
}

/// Why a document has no tree.
#[derive(Debug)]
pub enum Unread {
    /// The document breaks a rule of its format, or holds a number that no
    /// Stav type has. The diagnostic has no code.
    Refused(Box<Diagnostic>),
    /// Reading the document takes more memory than allowed.
    TooLarge,
}
