//! Converting Rust types to values through serde.

use std::fmt;

use serde::ser::{
    self, Impossible, Serialize, SerializeMap, SerializeSeq, SerializeStruct,
    SerializeStructVariant, SerializeTuple, SerializeTupleStruct, Serializer,
};

use crate::de::ConvertError;
use crate::eval::grow;
use crate::value::{AttrPath, Value, drop_all};

/// Converts a Rust value to a [`Value`], for an argument of a call or a
/// value of a host module.
///
/// The conversion follows what `value` tells serde and knows no Stav type.
/// Whoever takes the [`Value`] checks it against the declared type, matches
/// a struct and a payload by the names of their fields, and ignores the
/// names of the struct and of the sum type.
///
/// | Rust type, as serde sees it | [`Value`] |
/// |---|---|
/// | `bool`, every integer type, `f32` and `f64` | `Bool`, `Int` and `Float` |
/// | `char` and text | `Str` |
/// | bytes | `Bytes`. A `Vec<u8>` is a sequence for serde and gives a `List`. |
/// | `None`, `()` and a unit struct | `None` |
/// | `Some(x)` and a newtype struct | the value inside |
/// | a sequence, a tuple and a tuple struct | `List`, which also fits a `Set` |
/// | a map | `Map`, sorted by its keys |
/// | a struct | `Struct` |
/// | a unit variant | `Variant` without payload |
/// | a struct variant, and a newtype variant that holds a struct or a map | `Variant` with these fields |
///
/// An integer does not become a `Float`, because only the declared type
/// could say so. A `Path` and a capability do not come from serde. A symbol,
/// a reference and the name of a function are text.
///
/// An argument names the fields of a struct as the declaration does, while a
/// result has each field under its key. A Rust type for a struct with a
/// renamed field therefore needs one name to serialize and another one to
/// deserialize.
///
/// A call fills a field of a struct that is left out from its default. The
/// payload of a variant needs every field, also one with a default.
///
/// A value nested very deep needs [`Value::drop_deep`] when nothing takes it.
///
/// # Errors
///
/// Returns an error that names the path of the first part that no [`Value`]
/// can hold: an integer outside the range of `Int`, a map key that is
/// neither text nor a unit variant, a key that appears twice, or a variant
/// whose payload has no field names. An error of the [`Serialize`] implementation is passed on in the
/// same way.
///
/// # Examples
///
/// ```
/// use serde::Serialize;
/// use stav::{
///     Arg, CallOptions, Host, ImportRoot, Limits, MemoryLoader, Param, RootSpec, Signature, Value,
/// };
///
/// #[derive(Serialize)]
/// struct Job {
///     name: String,
///     retries: Option<u32>,
/// }
///
/// let source = "struct Job { name: Str, retries: Option<Int>, quiet: Bool = true }\n\
///               fn describe(job: Job) -> Str = \"#{job.name} #{job.retries ?? 3} #{job.quiet}\"\n";
/// let host = Host::new(MemoryLoader::new().with_file("app/jobs.stav", source));
/// let root = RootSpec::library(vec!["app/jobs.stav".into()], vec![ImportRoot::new("app")]);
/// let program = stav::check(&host, &root)?.prepare(&Limits::default())?;
/// let describe = program.function_dyn("describe", &Signature::new().param(Param::Dynamic))?;
///
/// let job = stav::to_value(&Job { name: "build".to_owned(), retries: None })?;
/// let text = describe.call(&CallOptions::default(), vec![Arg::Value(job)])?;
/// assert_eq!(text, Value::Str("build 3 true".to_owned()));
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
pub fn to_value<T: Serialize + ?Sized>(value: &T) -> Result<Value, ConvertError> {
    part(value).map_err(|failure| ConvertError::new(failure.to_string()))
}

/// Converts a value or a part of one, on a new stack segment when the
/// current one is nearly used up.
fn part<T: Serialize + ?Sized>(value: &T) -> Result<Value, Failure> {
    grow(|| value.serialize(ToValue))
}

/// Why a part of a value does not convert. It is boxed, because every step of
/// the conversion returns it or a value.
#[derive(Debug)]
struct Failure(Box<Misfit>);

#[derive(Debug)]
struct Misfit {
    /// The steps from the value to the part, the last one first.
    path: Vec<String>,
    reason: String,
}

impl Failure {
    fn new(reason: impl Into<String>) -> Self {
        Self(Box::new(Misfit {
            path: Vec::new(),
            reason: reason.into(),
        }))
    }

    /// Returns the failure as seen from the value that holds the part under
    /// `step`.
    fn under(mut self, step: impl Into<String>) -> Self {
        self.0.path.push(step.into());
        self
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.0.path.is_empty() {
            write!(f, "at `{}`, ", AttrPath::new(self.0.path.iter().rev()))?;
        }
        f.write_str(&self.0.reason)
    }
}

impl std::error::Error for Failure {}

impl ser::Error for Failure {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self::new(msg.to_string())
    }
}

type Converted = Result<Value, Failure>;

/// The most elements to reserve room for, because the length that a
/// [`Serialize`] implementation gives is only a hint.
const RESERVED: usize = 1024;

struct ToValue;

fn int<T: Copy + fmt::Display + TryInto<i64>>(value: T) -> Converted {
    match value.try_into() {
        Ok(value) => Ok(Value::Int(value)),
        Err(_) => Err(Failure::new(format!("{value} does not fit `Int`"))),
    }
}

fn unnamed(variant: &str) -> Failure {
    Failure::new(format!("the payload of `{variant}` has no field names"))
}

impl Serializer for ToValue {
    type Ok = Value;
    type Error = Failure;
    type SerializeSeq = Items;
    type SerializeTuple = Items;
    type SerializeTupleStruct = Items;
    type SerializeTupleVariant = Impossible<Value, Failure>;
    type SerializeMap = Fields;
    type SerializeStruct = Fields;
    type SerializeStructVariant = Fields;

    #[inline]
    fn serialize_bool(self, v: bool) -> Converted {
        Ok(Value::Bool(v))
    }

    #[inline]
    fn serialize_i8(self, v: i8) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_i16(self, v: i16) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_i32(self, v: i32) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_i64(self, v: i64) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_i128(self, v: i128) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_u8(self, v: u8) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_u16(self, v: u16) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_u32(self, v: u32) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_u64(self, v: u64) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_u128(self, v: u128) -> Converted {
        int(v)
    }

    #[inline]
    fn serialize_f32(self, v: f32) -> Converted {
        Ok(Value::Float(v.into()))
    }

    #[inline]
    fn serialize_f64(self, v: f64) -> Converted {
        Ok(Value::Float(v))
    }

    #[inline]
    fn serialize_char(self, v: char) -> Converted {
        Ok(Value::Str(v.to_string()))
    }

    #[inline]
    fn serialize_str(self, v: &str) -> Converted {
        Ok(Value::Str(v.to_owned()))
    }

    #[inline]
    fn serialize_bytes(self, v: &[u8]) -> Converted {
        Ok(Value::Bytes(v.to_vec()))
    }

    #[inline]
    fn serialize_none(self) -> Converted {
        Ok(Value::None)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Converted {
        part(value)
    }

    #[inline]
    fn serialize_unit(self) -> Converted {
        Ok(Value::None)
    }

    #[inline]
    fn serialize_unit_struct(self, _: &'static str) -> Converted {
        Ok(Value::None)
    }

    #[inline]
    fn serialize_unit_variant(self, ty: &'static str, _: u32, variant: &'static str) -> Converted {
        Ok(Value::Variant {
            ty: ty.to_owned(),
            name: variant.to_owned(),
            fields: None,
        })
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Converted {
        part(value)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        ty: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Converted {
        match part(value).map_err(|failure| failure.under(variant))? {
            Value::Struct { fields, .. } | Value::Map(fields) => Ok(Value::Variant {
                ty: ty.to_owned(),
                name: variant.to_owned(),
                fields: Some(fields),
            }),
            other => {
                other.drop_deep();
                Err(unnamed(variant))
            }
        }
    }

    #[inline]
    fn serialize_seq(self, len: Option<usize>) -> Result<Items, Failure> {
        Ok(Items(Vec::with_capacity(len.unwrap_or(0).min(RESERVED))))
    }

    #[inline]
    fn serialize_tuple(self, len: usize) -> Result<Items, Failure> {
        self.serialize_seq(Some(len))
    }

    #[inline]
    fn serialize_tuple_struct(self, _: &'static str, len: usize) -> Result<Items, Failure> {
        self.serialize_seq(Some(len))
    }

    #[inline]
    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleVariant, Failure> {
        Err(unnamed(variant))
    }

    #[inline]
    fn serialize_map(self, len: Option<usize>) -> Result<Fields, Failure> {
        Ok(Fields::new("", "", len.unwrap_or(0)))
    }

    #[inline]
    fn serialize_struct(self, name: &'static str, len: usize) -> Result<Fields, Failure> {
        Ok(Fields::new(name, "", len))
    }

    #[inline]
    fn serialize_struct_variant(
        self,
        ty: &'static str,
        _: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Fields, Failure> {
        Ok(Fields::new(ty, variant, len))
    }
}

/// The elements of a sequence that are converted so far.
struct Items(Vec<Value>);

impl Drop for Items {
    #[inline]
    fn drop(&mut self) {
        drop_all(self.0.drain(..));
    }
}

impl SerializeSeq for Items {
    type Ok = Value;
    type Error = Failure;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Failure> {
        let value = part(value).map_err(|failure| failure.under(self.0.len().to_string()))?;
        self.0.push(value);
        Ok(())
    }

    #[inline]
    fn end(mut self) -> Converted {
        Ok(Value::List(std::mem::take(&mut self.0)))
    }
}

impl SerializeTuple for Items {
    type Ok = Value;
    type Error = Failure;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Failure> {
        SerializeSeq::serialize_element(self, value)
    }

    #[inline]
    fn end(self) -> Converted {
        SerializeSeq::end(self)
    }
}

impl SerializeTupleStruct for Items {
    type Ok = Value;
    type Error = Failure;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Failure> {
        SerializeSeq::serialize_element(self, value)
    }

    #[inline]
    fn end(self) -> Converted {
        SerializeSeq::end(self)
    }
}

/// The entries of a map, a struct or a payload that are converted so far.
struct Fields {
    /// The name of the struct or of the sum type.
    ty: &'static str,
    /// The name of the variant, for a payload.
    variant: &'static str,
    entries: Vec<(String, Value)>,
    /// The key of a map whose value comes next.
    key: Option<String>,
}

impl Drop for Fields {
    #[inline]
    fn drop(&mut self) {
        drop_all(self.entries.drain(..).map(|(_, value)| value));
    }
}

impl Fields {
    #[inline]
    fn new(ty: &'static str, variant: &'static str, len: usize) -> Self {
        Self {
            ty,
            variant,
            entries: Vec::with_capacity(len.min(RESERVED)),
            key: None,
        }
    }

    #[inline]
    fn take(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.entries)
    }
}

impl SerializeMap for Fields {
    type Ok = Value;
    type Error = Failure;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), Failure> {
        self.key = match part(key)? {
            Value::Str(text) => Some(text),
            Value::Variant {
                name, fields: None, ..
            } => Some(name),
            other => {
                other.drop_deep();
                return Err(Failure::new(
                    "a map key is neither text nor a variant without fields",
                ));
            }
        };
        Ok(())
    }

    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Failure> {
        let Some(key) = self.key.take() else {
            return Err(Failure::new("a map gives a value before its key"));
        };
        match part(value) {
            Ok(value) => {
                self.entries.push((key, value));
                Ok(())
            }
            Err(failure) => Err(failure.under(key)),
        }
    }

    #[inline]
    fn end(mut self) -> Converted {
        self.entries.sort_by(|(a, _), (b, _)| a.cmp(b));
        match self.entries.windows(2).find(|pair| pair[0].0 == pair[1].0) {
            Some(pair) => Err(Failure::new(format!(
                "the key `{}` appears twice",
                pair[0].0
            ))),
            None => Ok(Value::Map(self.take())),
        }
    }
}

impl SerializeStruct for Fields {
    type Ok = Value;
    type Error = Failure;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        name: &'static str,
        value: &T,
    ) -> Result<(), Failure> {
        let value = part(value).map_err(|failure| failure.under(name))?;
        self.entries.push((name.to_owned(), value));
        Ok(())
    }

    #[inline]
    fn end(mut self) -> Converted {
        Ok(Value::Struct {
            name: self.ty.to_owned(),
            fields: self.take(),
        })
    }
}

impl SerializeStructVariant for Fields {
    type Ok = Value;
    type Error = Failure;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        name: &'static str,
        value: &T,
    ) -> Result<(), Failure> {
        let value = part(value).map_err(|failure| failure.under(name).under(self.variant))?;
        self.entries.push((name.to_owned(), value));
        Ok(())
    }

    #[inline]
    fn end(mut self) -> Converted {
        Ok(Value::Variant {
            ty: self.ty.to_owned(),
            name: self.variant.to_owned(),
            fields: Some(self.take()),
        })
    }
}

#[cfg(test)]
#[path = "ser_tests.rs"]
mod tests;
