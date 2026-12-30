//! The document that every reader of a data format produces.

use std::rc::Rc;

use stav::{Diagnostic, Span};

/// The number of levels of objects and lists that a document may have.
pub(crate) const MAX_DEPTH: usize = stav::internal::MAX_DEPTH;

/// The entries of an object in the order of the document, each key once.
pub(crate) type Object = Vec<(Rc<str>, Value)>;

/// A value of a document. A clone shares its keys and strings.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    /// The absence of a value.
    Null,
    /// A boolean.
    Bool(bool),
    /// A number that the grammar of the format reads as an integer.
    Int(i64),
    /// Any other number, always finite.
    Float(f64),
    /// A string.
    Str(Rc<str>),
    /// A list.
    List(Vec<Value>),
    /// An object.
    Object(Object),
}

/// Why a document cannot be imported, with the place of the reason.
pub(crate) type Refusal = Box<Diagnostic>;

/// Refuses a document because of `span`. A refusal has no code, because the
/// document is no Stav program.
pub(crate) fn refusal(span: Span, message: impl Into<String>) -> Refusal {
    Box::new(Diagnostic::error("", span, message))
}

/// Reads the digits of a number that the format reads as an integer in the
/// base `radix`, with an optional sign before them.
pub(crate) fn integer(digits: &str, radix: u32, span: Span) -> Result<Value, Refusal> {
    i64::from_str_radix(digits, radix)
        .map(Value::Int)
        .map_err(|_| refusal(span, "the integer is outside the range of `Int`"))
}

/// Reads the text of a number that the format reads as a float in decimal.
pub(crate) fn float(text: &str, span: Span) -> Result<Value, Refusal> {
    text.parse()
        .ok()
        .filter(|number: &f64| number.is_finite())
        .map(Value::Float)
        .ok_or_else(|| refusal(span, "the number is too large for a `Float`"))
}
