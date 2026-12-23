//! Reading documents that hold only data straight into Rust types.
//!
//! [`Checked::data_reader`] prepares a [`DataReader`] from the root struct of
//! a checked program. It reads the documents that
//! [`Checked::render_stav`] writes straight from their text, without the check
//! and the evaluation of a program.

mod proof;
mod read;
mod scan;
mod schema;

use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, Deserialize, DeserializeOwned, Deserializer, SeqAccess, Visitor};

use crate::check::Checked;
use crate::diagnostic::{Diagnostics, FileDiagnostic};
use crate::edition::{self, Edition};
use crate::eval::Limits;
use crate::span::Span;
use crate::value::Value;

/// The name under which a [`Lenient`] asks for its value, which a
/// [`DataReader`] recognizes and other deserializers ignore.
const LENIENT: &str = "$stav::Lenient";

impl Checked {
    /// Prepares a reader for data documents of the root struct, which are
    /// written in `edition`.
    ///
    /// The schema is the one of the prelude. The entries of the program do
    /// not matter, and nothing is evaluated. The reader keeps nothing of the
    /// program, so it can outlive it.
    ///
    /// A schema can hold every type whose values are plain data: `Bool`,
    /// `Int`, `Float`, `Str`, `Bytes`, `List`, `Set`, `Map`, `Option`,
    /// structs and sum types, with refinements by ranges, `nonEmpty` and
    /// `matches`, and with defaults that are literals as
    /// [`Checked::render_stav`] writes them.
    ///
    /// # Errors
    ///
    /// Returns the errors of a program that does not check, `E0732` for an
    /// edition that the program does not accept, and `E0808` for a schema
    /// that needs an evaluation, such as one with a `check` clause.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::collections::BTreeMap;
    ///
    /// use serde::Deserialize;
    /// use stav::{Edition, Host, ImportRoot, MemoryLoader, RootSpec, Source};
    ///
    /// #[derive(Debug, PartialEq, Deserialize)]
    /// struct Limits {
    ///     jobs: u32,
    ///     hosts: BTreeMap<String, u16>,
    /// }
    ///
    /// let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", ""));
    /// let schema = "struct Limits { jobs: Int where 1..=64 = 4, hosts: Map<Str, Int> = {} }";
    /// host.prelude.push(Source::new("schema.stav", schema));
    /// let root = ImportRoot::new("app");
    /// let spec = RootSpec::new("Limits", vec!["app/main.stav".into()], vec![root]);
    /// let reader = stav::check(&host, &spec)?.data_reader(Edition::FIRST)?;
    ///
    /// let limits: Limits = reader.read("hosts = exact({ \"build\" = 8080 })\n")?;
    /// assert_eq!(limits.jobs, 4);
    /// assert_eq!(limits.hosts["build"], 8080);
    ///
    /// let error = reader.read::<Limits>("jobs = 100\n").unwrap_err();
    /// assert_eq!(error.message(), "100 is not in 1..=64");
    /// assert_eq!(error.span().range(), 7..10);
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn data_reader(&self, edition: Edition) -> Result<DataReader, Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        if !self.spec.editions.contains(&edition) {
            let span = Span { start: 0, end: 0 };
            return Err(self.diagnostics([FileDiagnostic {
                file: None,
                diagnostic: edition::excluded(edition, &self.spec.editions, span),
            }]));
        }
        schema::Schema::new(self, edition).map(DataReader)
    }
}

/// Reads documents that hold only data, as [`Checked::render_stav`] writes
/// them, into Rust types.
///
/// A reader accepts less than a check and an evaluation of the same document
/// do. What it accepts, they accept too, and
/// [`Evaluated::get`](crate::Evaluated::get) then gives an equal value. The
/// only exceptions are the size limit of a source file and the limits of an
/// evaluation, the entries that a [`Lenient`] keeps, and types whose result
/// depends on a size hint of serde, on whether it lends a string or bytes, or
/// on calls that break its contract, such as a request for the same value
/// twice.
///
/// A document may have any size, because the application holds its text
/// already, and a read takes memory in proportion to it.
///
/// The reader takes assignments to the fields of the root and literals, with
/// `exact(...)` around collections, structs and the values of sum types that
/// have a variant with payload. Fields
/// stand in the order of their declaration, and map keys and set elements in
/// canonical order. The layout is free, but comments, names, operators and
/// functions are refused.
///
/// [`Checked::data_reader`] makes one. It can be shared between threads.
#[derive(Debug)]
pub struct DataReader(schema::Schema);

impl DataReader {
    /// Reads the document `text`.
    ///
    /// The whole document is checked against the schema, also the parts that
    /// `T` ignores. A field that the document omits has its declared default,
    /// or is `none` when it is an `Option`. Any other field must be given.
    ///
    /// # Errors
    ///
    /// Returns a place where the document is not plain data or breaks the
    /// schema, or where its data does not fit `T`. The document may still
    /// be valid Stav. An application that wants to accept such documents
    /// calls [`check`](crate::check) and [`Checked::eval`], which also give
    /// the diagnostics of the compiler.
    pub fn read<T: DeserializeOwned>(&self, text: &str) -> Result<T, DataError> {
        read::document(&self.0, text)
    }

    /// Returns limits under which an evaluation of the document `text` gives
    /// `value`, or `None` when the reader does not read `value` from it.
    ///
    /// They are a bound of what the evaluation is charged and not its cost,
    /// so it may pass under smaller limits too.
    pub(crate) fn limits_for(&self, text: &str, value: &Value) -> Option<Limits> {
        proof::limits_for(&self.0, text, value)
    }
}

/// Why a [`DataReader`] refused a document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataError(Box<Refusal>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Refusal {
    /// The place, unless serde made the error and no value took it yet.
    span: Option<Span>,
    message: String,
}

impl DataError {
    fn at(span: Span, message: String) -> Self {
        let span = Some(span);
        Self(Box::new(Refusal { span, message }))
    }

    /// Places the error at `span` when it has no place.
    fn or_at(mut self, span: Span) -> Self {
        self.0.span.get_or_insert(span);
        self
    }

    /// Returns the place in the document that was refused.
    pub fn span(&self) -> Span {
        self.0.span.unwrap_or(Span { start: 0, end: 0 })
    }

    /// Returns what is wrong there.
    pub fn message(&self) -> &str {
        &self.0.message
    }
}

impl fmt::Display for DataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0.message)
    }
}

impl std::error::Error for DataError {}

impl de::Error for DataError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        let message = message.to_string();
        Self(Box::new(Refusal {
            span: None,
            message,
        }))
    }
}

/// A map value that may be wrong without failing the whole document.
///
/// Where the values of a map are read as `Lenient<V>`, a [`DataReader`] keeps
/// an entry whose value breaks the schema or does not fit `V` as
/// [`Lenient::Refused`] and goes on with the next one. The innermost
/// `Lenient` around a failure keeps it. The value must still be plain data by
/// its grammar, and the keys of the map must still be in order, or the whole
/// read fails.
///
/// The reader makes this exception only where the value type of a map is
/// `Lenient` itself. Elsewhere, and with
/// [`Evaluated::get`](crate::Evaluated::get), `Lenient` keeps only a value
/// that does not fit `V`, and a document that breaks its schema is refused as
/// a whole.
///
/// # Examples
///
/// ```
/// use std::collections::BTreeMap;
///
/// use serde::Deserialize;
/// use stav::{Edition, Host, ImportRoot, Lenient, MemoryLoader, RootSpec, Source};
///
/// #[derive(Deserialize)]
/// struct Ports {
///     ports: BTreeMap<String, Lenient<u16>>,
/// }
///
/// let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", ""));
/// let schema = "struct Ports { ports: Map<Str, Int where 1..=65535> }";
/// host.prelude.push(Source::new("schema.stav", schema));
/// let root = ImportRoot::new("app");
/// let spec = RootSpec::new("Ports", vec!["app/main.stav".into()], vec![root]);
/// let program = stav::check(&host, &spec)?;
/// let reader = program.data_reader(Edition::FIRST)?;
///
/// let read: Ports = reader.read("ports = exact({ \"a\" = 0, \"b\" = 80 })\n")?;
/// let refused = "line 1, column 23: 0 is not in 1..=65535";
/// assert_eq!(read.ports["a"], Lenient::Refused(refused.to_owned()));
/// assert_eq!(read.ports["b"], Lenient::Valid(80));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lenient<V> {
    /// The value.
    Valid(V),
    /// What is wrong with the value, after its line and column when a
    /// [`DataReader`] read it from the document.
    Refused(String),
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for Lenient<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_newtype_struct(LENIENT, LenientVisitor(PhantomData))
    }
}

/// Takes the value itself, or the sequence that a [`DataReader`] gives in its
/// place: the value, or nothing and then the reason for the refusal.
struct LenientVisitor<V>(PhantomData<V>);

impl<'de, V: Deserialize<'de>> Visitor<'de> for LenientVisitor<V> {
    type Value = Lenient<V>;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a value")
    }

    fn visit_newtype_struct<D: Deserializer<'de>>(self, value: D) -> Result<Self::Value, D::Error> {
        Ok(match V::deserialize(value) {
            Ok(value) => Lenient::Valid(value),
            Err(error) => Lenient::Refused(error.to_string()),
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut value: A) -> Result<Self::Value, A::Error> {
        Ok(match value.next_element()? {
            Some(value) => Lenient::Valid(value),
            None => Lenient::Refused(value.next_element()?.unwrap_or_default()),
        })
    }
}

#[cfg(test)]
#[path = "data_tests.rs"]
mod tests;
