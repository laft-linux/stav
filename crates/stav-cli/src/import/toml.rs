//! Reading TOML documents.

use stav::internal::{Data, Node, Unread, read_toml};

use super::document::{Object, Refusal, Value, refusal};

/// Reads a document. A byte order mark at its start means nothing.
///
/// A date or time is a string with the text that the document has, except that
/// a `T` stands between date and time.
///
/// # Errors
///
/// Refuses anything that is not TOML, a key or a table that is defined twice, a
/// date that does not exist, a number that no Stav type holds and nesting
/// beyond [`MAX_DEPTH`](super::document::MAX_DEPTH) levels.
pub(crate) fn read(text: &str) -> Result<Object, Refusal> {
    match read_toml(text, u64::MAX) {
        Ok((root, _)) => Ok(object(root)),
        Err(Unread::Refused(refused)) => Err(refused),
        Err(Unread::TooLarge) => {
            let start = stav::Span { start: 0, end: 0 };
            Err(refusal(start, "the document is too large"))
        }
    }
}

fn object(node: Node) -> Object {
    match node.data {
        Data::Table(entries) => entries
            .into_iter()
            .map(|entry| (entry.key, value(entry.node)))
            .collect(),
        _ => Object::new(),
    }
}

fn value(node: Node) -> Value {
    match node.data {
        Data::Bool(value) => Value::Bool(value),
        Data::Int(value) => Value::Int(value),
        Data::Float(value) => Value::Float(value),
        Data::Str(text) | Data::Time(text) => Value::Str(text.into()),
        Data::List(items) => Value::List(items.into_iter().map(value).collect()),
        Data::Table(_) => Value::Object(object(node)),
    }
}
