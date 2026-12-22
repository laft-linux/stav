//! Rendering values as Stav, JSON, TOML and YAML.

pub(crate) mod json;
pub(crate) mod stav;
pub(crate) mod toml;
pub(crate) mod yaml;

use std::fmt;

use crate::value::{AttrPath, Value};

/// A text format for [`Value::render`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    /// JSON, pretty printed.
    Json,
    /// TOML, which needs a table at the top.
    Toml,
    /// YAML 1.2 in block style.
    Yaml,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Format::Json => "JSON",
            Format::Toml => "TOML",
            Format::Yaml => "YAML",
        })
    }
}

/// Why a value cannot be rendered in a format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderError {
    /// The attribute whose value the format cannot express.
    pub path: AttrPath,
    /// What the format cannot express, starting lowercase and without a
    /// trailing period.
    pub message: String,
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.keys().is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "`{}`: {}", self.path, self.message)
        }
    }
}

impl std::error::Error for RenderError {}

/// Checks every field before starting a non-Stav rendering. Cursors keep
/// memory proportional to nesting depth, including for wide collections.
pub(crate) fn reject_bytes(root: &Value) -> Result<(), RenderError> {
    enum Step<'a> {
        Key(&'a str),
        Index(usize),
    }

    enum Cursor<'a> {
        Value(&'a Value),
        Items(std::iter::Enumerate<std::slice::Iter<'a, Value>>),
        Fields(std::slice::Iter<'a, (String, Value)>),
    }

    let mut pending = vec![(0, Cursor::Value(root))];
    let mut path = Vec::new();
    while let Some((depth, cursor)) = pending.pop() {
        path.truncate(depth);
        match cursor {
            Cursor::Value(Value::Bytes(_)) => {
                return Err(RenderError {
                    path: AttrPath::new(path.iter().map(|step| match step {
                        Step::Key(key) => (*key).to_owned(),
                        Step::Index(index) => index.to_string(),
                    })),
                    message: "cannot render Bytes in JSON, TOML or YAML".to_owned(),
                });
            }
            Cursor::Value(Value::List(items) | Value::Set(items)) => {
                pending.push((depth, Cursor::Items(items.iter().enumerate())));
            }
            Cursor::Value(Value::Struct { fields, .. } | Value::Map(fields)) => {
                pending.push((depth, Cursor::Fields(fields.iter())));
            }
            Cursor::Value(Value::Variant {
                name,
                fields: Some(fields),
                ..
            }) => {
                path.push(Step::Key(name));
                pending.push((depth + 1, Cursor::Fields(fields.iter())));
            }
            Cursor::Value(_) => {}
            Cursor::Items(mut items) => {
                if let Some((index, item)) = items.next() {
                    pending.push((depth, Cursor::Items(items)));
                    path.push(Step::Index(index));
                    pending.push((depth + 1, Cursor::Value(item)));
                }
            }
            Cursor::Fields(mut fields) => {
                if let Some((key, item)) = fields.next() {
                    pending.push((depth, Cursor::Fields(fields)));
                    path.push(Step::Key(key));
                    pending.push((depth + 1, Cursor::Value(item)));
                }
            }
        }
    }
    Ok(())
}

/// The string representation of a string, symbol, reference, path or nullary
/// variant in JSON, TOML and YAML.
pub(crate) fn text(value: &Value) -> Option<std::borrow::Cow<'_, str>> {
    Some(match value {
        Value::Str(s) | Value::Ref(s) | Value::Symbol { text: s, .. } => s.as_str().into(),
        Value::Path { rel, .. } => path_text(rel).into(),
        Value::Variant {
            name, fields: None, ..
        } => name.as_str().into(),
        _ => return None,
    })
}

/// Returns the spelling used in JSON, TOML and YAML, with `./` before the path relative to its
/// import root, or `.` for the import root itself.
pub(crate) fn path_text(rel: &str) -> String {
    if rel.is_empty() {
        ".".to_owned()
    } else {
        format!("./{rel}")
    }
}

/// The entries of a struct, map or variant payload in JSON, TOML and YAML.
/// A variant with payload has its name as its one key.
pub(crate) enum Entries<'a> {
    Fields(&'a [(String, Value)]),
    Variant(&'a str, &'a [(String, Value)]),
}

impl<'a> Entries<'a> {
    pub(crate) fn of(value: &'a Value) -> Option<Self> {
        match value {
            Value::Struct { fields, .. } | Value::Map(fields) => Some(Entries::Fields(fields)),
            Value::Variant {
                name,
                fields: Some(fields),
                ..
            } => Some(Entries::Variant(name, fields)),
            _ => None,
        }
    }

    pub(crate) fn len(&self) -> usize {
        match self {
            Entries::Fields(fields) => fields.len(),
            Entries::Variant(..) => 1,
        }
    }

    /// Calls `f` with every key and value. The value of a variant's one
    /// key is its payload, given as entries.
    pub(crate) fn each<E>(
        &self,
        mut f: impl FnMut(&'a str, Item<'a>) -> Result<(), E>,
    ) -> Result<(), E> {
        match self {
            Entries::Fields(fields) => {
                for (key, value) in fields.iter() {
                    f(key, Item::Value(value))?;
                }
                Ok(())
            }
            Entries::Variant(name, fields) => f(name, Item::Payload(fields)),
        }
    }
}

/// A value inside [`Entries`]: a value, or the payload fields of a variant.
#[derive(Clone, Copy)]
pub(crate) enum Item<'a> {
    Value(&'a Value),
    Payload(&'a [(String, Value)]),
}

impl<'a> Item<'a> {
    pub(crate) fn entries(self) -> Option<Entries<'a>> {
        match self {
            Item::Value(value) => Entries::of(value),
            Item::Payload(fields) => Some(Entries::Fields(fields)),
        }
    }

    pub(crate) fn value(self) -> Option<&'a Value> {
        match self {
            Item::Value(value) => Some(value),
            Item::Payload(_) => None,
        }
    }
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
