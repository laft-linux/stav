//! Typed host functions: the types that cross the boundary between a host
//! and a Stav program, and the closures a host registers.

use std::any::{Any, TypeId};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::marker::PhantomData;
use std::ops::Deref;
use std::sync::Arc;

use crate::edition::Edition;
use crate::record::{Digest, Input, Recorder};
use crate::value::Value;

mod sealed {
    use std::marker::PhantomData;

    use super::{AdapterError, CallCx, HostValue, StavTy, StorageCheck};

    /// A host function after the types of its parameters were erased, which
    /// is the form the evaluator calls.
    pub(crate) trait Callable: Send + Sync {
        /// Calls the function with exactly as many `args` as the signature
        /// has parameters, each converted to its Rust type.
        fn call(
            &self,
            cx: &CallCx<'_>,
            args: Vec<HostValue>,
            check: Option<&mut StorageCheck<'_>>,
        ) -> Result<HostValue, AdapterError>;

        /// Returns the Stav types of the parameters and of the result.
        fn signature(&self) -> (Vec<StavTy>, StavTy);
    }

    /// A closure that is a host function. `M` is the signature of the
    /// closure, as a `fn` pointer type.
    pub trait Sealed<M> {
        /// The tuple of the parameters, as the closure takes them.
        type Args: 'static;

        /// Converts the closure into the form the evaluator calls, charging
        /// `cost` a call when the host gave one.
        fn into_callable(self, cost: Cost<Self::Args>) -> super::ErasedFn;
    }

    /// What a call charges, computed from the converted arguments as a tuple.
    pub(super) type Cost<A> = Option<Box<dyn Fn(&A) -> u64 + Send + Sync>>;

    /// A host function with its parameter types erased.
    /// `M` is the signature of the closure, as a `fn` pointer type, and tells
    /// a closure that takes a [`CallCx`] first from one that does not.
    pub(super) struct Erased<F, A: 'static, M: 'static> {
        pub function: F,
        pub args: PhantomData<fn() -> A>,
        pub marker: PhantomData<fn() -> M>,
    }
}

/// A host function after the types of its parameters were erased, which is
/// the form the evaluator calls. A host gets one only inside a [`HostFn`],
/// and a checked program holds a share of it, so that the host and every
/// evaluation of it call the same closure.
#[derive(Clone)]
pub struct ErasedFn {
    callable: Arc<dyn sealed::Callable>,
    /// Computes the custom fuel charge from a separate set of arguments.
    pub(crate) cost: Option<Arc<ErasedCost>>,
}

type ErasedCost = dyn Fn(Vec<HostValue>) -> Result<u64, HostError> + Send + Sync;

impl<F, A: 'static, M: 'static> sealed::Erased<F, A, M>
where
    Self: sealed::Callable + 'static,
{
    fn register(
        function: F,
        cost: sealed::Cost<A>,
        convert: fn(Vec<HostValue>) -> Result<A, HostError>,
    ) -> ErasedFn {
        ErasedFn {
            callable: Arc::new(Self {
                function,
                args: PhantomData,
                marker: PhantomData,
            }),
            cost: cost
                .map(|cost| Arc::new(move |args| Ok(cost(&convert(args)?))) as Arc<ErasedCost>),
        }
    }
}

/// A check of collection slots and byte payloads before a typed conversion.
pub(crate) type StorageCheck<'a> = dyn FnMut(u32, usize, usize) -> crate::eval::R<()> + 'a;

/// A host conversion failure or an evaluator limit reached before conversion.
pub(crate) enum AdapterError {
    /// The host function or its conversion failed.
    Host(HostError),
    /// The evaluation cannot accommodate the typed value.
    Stopped(crate::eval::Stop),
}

impl From<HostError> for AdapterError {
    fn from(error: HostError) -> Self {
        Self::Host(error)
    }
}

impl From<String> for AdapterError {
    fn from(reason: String) -> Self {
        Self::Host(reason.into())
    }
}

/// Converts an owned Rust value after checking the applicable evaluator limits.
pub(crate) fn typed_value<T: StavType>(
    value: T,
    check: Option<&mut StorageCheck<'_>>,
) -> Result<HostValue, AdapterError> {
    if let Some(check) = check {
        value
            .check_stav_storage(0, check)
            .map_err(AdapterError::Stopped)?;
    }
    value.to_stav().map_err(Into::into)
}

impl ErasedFn {
    #[cfg(test)]
    pub(crate) fn call(
        &self,
        cx: &CallCx<'_>,
        args: Vec<HostValue>,
    ) -> Result<HostValue, HostError> {
        match self.call_checked(cx, args, None) {
            Ok(value) => Ok(value),
            Err(AdapterError::Host(error)) => Err(error),
            Err(AdapterError::Stopped(_)) => Err("a detached call unexpectedly stopped".into()),
        }
    }

    pub(crate) fn call_checked(
        &self,
        cx: &CallCx<'_>,
        args: Vec<HostValue>,
        check: Option<&mut StorageCheck<'_>>,
    ) -> Result<HostValue, AdapterError> {
        self.callable.call(cx, args, check)
    }

    pub(crate) fn signature(&self) -> (Vec<StavTy>, StavTy) {
        self.callable.signature()
    }
}

/// The Stav type of a Rust type, as a structure.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum StavTy {
    /// `Str`.
    Str,
    /// `Int`.
    Int,
    /// `Float`.
    Float,
    /// `Bool`.
    Bool,
    /// `Data`.
    Data,
    /// `List<T>`.
    List(Box<StavTy>),
    /// `Set<T>`.
    Set(Box<StavTy>),
    /// `Map<Str, T>`.
    Map(Box<StavTy>),
    /// `Option<T>`.
    Option(Box<StavTy>),
    /// A struct or enum the host declares: the Rust type that stands for it,
    /// its name and the name of the Rust type.
    Nominal {
        /// The Rust type.
        id: TypeId,
        /// The name of the Stav type.
        name: String,
        /// The name of the Rust type, such as `Event`.
        rust_type: String,
    },
    /// An opaque type the host declares for a Rust type.
    Opaque {
        /// The Rust type.
        id: TypeId,
        /// The name of the Stav type.
        name: String,
        /// The name of the Rust type, such as `Dir`.
        rust_type: String,
    },
    /// A byte sequence, represented by `Box<[u8]>`.
    Bytes,
}

impl fmt::Display for StavTy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bytes => f.write_str("Bytes"),
            Self::Str => f.write_str("Str"),
            Self::Int => f.write_str("Int"),
            Self::Float => f.write_str("Float"),
            Self::Bool => f.write_str("Bool"),
            Self::Data => f.write_str("Data"),
            Self::List(t) => write!(f, "List<{t}>"),
            Self::Set(t) => write!(f, "Set<{t}>"),
            Self::Map(t) => write!(f, "Map<Str, {t}>"),
            Self::Option(t) => write!(f, "Option<{t}>"),
            Self::Nominal { name, .. } | Self::Opaque { name, .. } => f.write_str(name),
        }
    }
}

impl StavTy {
    /// Returns the type of the Rust type `T`, which stands for the Stav type
    /// `name`.
    pub fn nominal<T: 'static>(name: impl Into<String>) -> Self {
        Self::Nominal {
            id: TypeId::of::<T>(),
            name: name.into(),
            rust_type: rust_name::<T>(),
        }
    }

    /// Returns the first opaque type below this one, or `None` when this
    /// type holds none at depth. An opaque type at the top is not nested.
    pub(crate) fn nested_opaque(&self) -> Option<&StavTy> {
        match self {
            Self::List(item) | Self::Set(item) | Self::Map(item) | Self::Option(item) => item
                .nested_opaque()
                .or_else(|| matches!(**item, Self::Opaque { .. }).then_some(item)),
            _ => None,
        }
    }

    /// Returns every nominal and opaque type inside this one.
    pub(crate) fn leaves(&self) -> Vec<&StavTy> {
        match self {
            Self::Bytes | Self::Str | Self::Int | Self::Float | Self::Bool | Self::Data => {
                Vec::new()
            }
            Self::List(t) | Self::Set(t) | Self::Map(t) | Self::Option(t) => t.leaves(),
            Self::Nominal { .. } | Self::Opaque { .. } => vec![self],
        }
    }
}

/// A value that crosses the boundary between Stav and the host: data, or a
/// capability.
#[derive(Clone)]
#[non_exhaustive]
pub enum HostValue {
    /// A value of a data type.
    Data(Value),
    /// A capability of an opaque type.
    Capability(Capability<dyn Any + Send + Sync>),
}

impl fmt::Debug for HostValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Data(value) => value.fmt(f),
            Self::Capability(_) => f.write_str("Capability(..)"),
        }
    }
}

impl PartialEq for HostValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Data(a), Self::Data(b)) => a == b,
            (Self::Capability(a), Self::Capability(b)) => Arc::ptr_eq(&a.0, &b.0),
            _ => false,
        }
    }
}

impl From<Value> for HostValue {
    fn from(value: Value) -> Self {
        Self::Data(value)
    }
}

impl<T: Any + Send + Sync> From<Capability<T>> for HostValue {
    fn from(capability: Capability<T>) -> Self {
        Self::Capability(Capability(capability.0))
    }
}

/// An opaque value the host hands to a call: the authority to do one thing,
/// such as reading below one directory.
///
/// Stav code can receive a capability and pass it on, and can never create
/// one. Its type is opaque: it has no fields, no literal and no conversion,
/// and it cannot be stored in a struct field or a sum payload, compared, or
/// turned into `Data`. A host function receives it by value and reads
/// through it: the type dereferences to `&T` and never to `&mut T`. A type
/// that needs interior state holds a lock or an atomic.
///
/// Stav keeps no list of capabilities. Every one is defined by its host.
pub struct Capability<T: ?Sized>(Arc<T>);

impl<T: Send + Sync + 'static> Capability<T> {
    /// Returns a capability for `value`.
    pub fn new(value: T) -> Self {
        Self(Arc::new(value))
    }
}

impl<T: Send + Sync + 'static> Capability<T> {
    /// Returns this capability with its Rust type erased, as a call takes it
    /// in [`Arg::Capability`](crate::Arg::Capability).
    pub(crate) fn erase(self) -> Capability<dyn Any + Send + Sync> {
        Capability(self.0)
    }
}

impl<T: ?Sized> Clone for Capability<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T: ?Sized> Deref for Capability<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for Capability<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Capability").field(&self.0).finish()
    }
}

/// A Rust type that stands for a Stav type at the boundary with the host.
///
/// The built-in types implement it: `String` is `Str`, `i64` is `Int`, `f64`
/// is `Float`, `bool` is `Bool`, `Box<[u8]>` is `Bytes`, `Vec<T>` is `List<T>`, `BTreeSet<T>` is
/// `Set<T>` for an ordered `T`, `BTreeMap<String, T>` is `Map<Str, T>`, `Option<T>` is
/// `Option<T>`, and [`Value`] is `Data`, for a type the program declares
/// itself. [`Capability<T>`] implements it for an opaque type `T`. The other
/// integer and float types are `Int` and `Float` too, and a value that does
/// not fit them is `E0618`.
///
/// A struct or enum of the host implements it by hand, as a type alias, an
/// instantiated generic type or a newtype also does. The implementation gives
/// the declaration of the type and both conversions, which must agree. The
/// host declares the type to a module with `ModuleBuilder::ty`, which writes
/// the declaration into the module. Structs are nominal and belong to the
/// file that declares them, so this is the only way a Rust type stands for a
/// Stav type, and a host function's signature is correct by construction.
pub trait StavType: Sized + Send + Sync + 'static {
    /// The Stav type.
    fn ty() -> StavTy;

    /// The declaration the type adds to its module, or `None` for a built-in
    /// type.
    fn declaration() -> Option<String>;

    /// Reads a value of the Stav type. The checker has already seen that the
    /// value has that type, so this fails only where the Stav type is wider
    /// than the Rust one, as `Int` is wider than `u8`. The message is
    /// reported with `E0618`.
    fn from_stav(value: HostValue) -> Result<Self, String>;

    /// Writes a value of the Rust type as a value of the Stav type. This
    /// fails where the value has no Stav form, as a `u64` beyond `Int` and an
    /// infinite float have none. The evaluator checks the result against the
    /// declared type, so a function that returns a wrong value is `E0618`
    /// too.
    fn to_stav(self) -> Result<HostValue, String>;

    /// Checks the storage needed by a typed adapter before conversion.
    /// Lists and maps report their nesting depth and element count to
    /// `check(depth, elements, payload_bytes)` before visiting children.
    /// Bytes report their payload length. Options preserve the depth of
    /// their contents. Custom converters need not report any storage.
    ///
    /// # Errors
    ///
    /// Propagates an error returned by the caller's storage check.
    fn check_stav_storage<E>(
        &self,
        _depth: u32,
        _check: &mut dyn FnMut(u32, usize, usize) -> Result<(), E>,
    ) -> Result<(), E> {
        Ok(())
    }
}

/// Returns the name of the Rust type `T` without any path, as `String` for
/// `alloc::string::String` and `Vec<Wrapper<String>>` for a type whose
/// arguments carry paths.
pub(crate) fn rust_name<T: ?Sized>() -> String {
    let mut name = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, name: &mut String| {
        name.push_str(word.rsplit("::").next().unwrap_or(word));
        word.clear();
    };
    for c in std::any::type_name::<T>().chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == ':' {
            word.push(c);
        } else {
            flush(&mut word, &mut name);
            name.push(c);
        }
    }
    flush(&mut word, &mut name);
    name
}

fn expected(ty: &str) -> String {
    format!("expected `{ty}`")
}

fn data(value: Value) -> HostValue {
    HostValue::Data(value)
}

fn from_items<T: StavType>(values: Vec<Value>) -> Result<Vec<T>, String> {
    values.into_iter().map(|v| T::from_stav(data(v))).collect()
}

fn check_items<'a, T: StavType, E>(
    items: impl ExactSizeIterator<Item = &'a T>,
    depth: u32,
    check: &mut dyn FnMut(u32, usize, usize) -> Result<(), E>,
) -> Result<(), E> {
    let depth = depth.saturating_add(1);
    check(depth, items.len(), 0)?;
    for (i, item) in items.enumerate() {
        if i != 0 && i.is_multiple_of(4096) {
            check(depth, 0, 0)?;
        }
        item.check_stav_storage(depth, check)?;
    }
    Ok(())
}

fn to_values<T: StavType>(items: Vec<T>, what: &str) -> Result<Vec<Value>, String> {
    items
        .into_iter()
        .map(T::to_stav)
        .map(|v| match v? {
            HostValue::Data(value) => Ok(value),
            HostValue::Capability(_) => Err(format!("{what} cannot hold a capability")),
        })
        .collect()
}

impl StavType for i64 {
    fn ty() -> StavTy {
        StavTy::Int
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::Int(i)) => Ok(i),
            _ => Err(expected("Int")),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(data(Value::Int(self)))
    }
}

macro_rules! narrow_int {
    ($($t:ty),* $(,)?) => {$(
        impl StavType for $t {
            fn ty() -> StavTy {
                StavTy::Int
            }

            fn declaration() -> Option<String> {
                None
            }

            fn from_stav(value: HostValue) -> Result<Self, String> {
                match value {
                    HostValue::Data(Value::Int(i)) => Self::try_from(i)
                        .map_err(|_| format!("`{i}` does not fit the Rust type `{}`", rust_name::<Self>())),
                    _ => Err(expected("Int")),
                }
            }

            fn to_stav(self) -> Result<HostValue, String> {
                i64::try_from(self)
                    .map(|i| data(Value::Int(i)))
                    .map_err(|_| format!("`{self}` does not fit `Int`"))
            }
        }
    )*};
}

narrow_int!(i8, i16, i32, isize, u8, u16, u32, u64, usize);

macro_rules! float_type {
    ($($t:ty),* $(,)?) => {$(
        impl StavType for $t {
            fn ty() -> StavTy {
                StavTy::Float
            }

            fn declaration() -> Option<String> {
                None
            }

            fn from_stav(value: HostValue) -> Result<Self, String> {
                match value {
                    HostValue::Data(Value::Float(f)) if f.is_finite() => {
                        let f = f as Self;
                        if f.is_finite() {
                            Ok(f)
                        } else {
                            Err("expected a finite `Float` that fits".to_owned())
                        }
                    }
                    _ => Err("expected a finite `Float`".to_owned()),
                }
            }

            fn to_stav(self) -> Result<HostValue, String> {
                let f = f64::from(self);
                if f.is_finite() {
                    Ok(data(Value::Float(f)))
                } else {
                    Err("a `Float` must be finite".to_owned())
                }
            }
        }
    )*};
}

float_type!(f32, f64);

impl StavType for bool {
    fn ty() -> StavTy {
        StavTy::Bool
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::Bool(b)) => Ok(b),
            _ => Err(expected("Bool")),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(data(Value::Bool(self)))
    }
}

impl StavType for String {
    fn ty() -> StavTy {
        StavTy::Str
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::Str(s)) => Ok(s),
            _ => Err(expected("Str")),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(data(Value::Str(self)))
    }
}

impl StavType for Box<[u8]> {
    fn ty() -> StavTy {
        StavTy::Bytes
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::Bytes(bytes)) => Ok(bytes.into_boxed_slice()),
            _ => Err(expected("Bytes")),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(data(Value::Bytes(self.into_vec())))
    }

    fn check_stav_storage<E>(
        &self,
        depth: u32,
        check: &mut dyn FnMut(u32, usize, usize) -> Result<(), E>,
    ) -> Result<(), E> {
        check(depth, 0, self.len())
    }
}

impl StavType for Value {
    fn ty() -> StavTy {
        StavTy::Data
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(value) => Ok(value),
            HostValue::Capability(_) => Err("a capability is not `Data`".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(data(self))
    }

    fn check_stav_storage<E>(
        &self,
        depth: u32,
        check: &mut dyn FnMut(u32, usize, usize) -> Result<(), E>,
    ) -> Result<(), E> {
        if let Value::Bytes(bytes) = self {
            check(depth, 0, bytes.len())?;
        }
        Ok(())
    }
}

impl<T: StavType> StavType for Vec<T> {
    fn ty() -> StavTy {
        StavTy::List(Box::new(T::ty()))
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::List(items)) => from_items(items),
            _ => Err("expected a list".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(data(Value::List(to_values(self, "a list")?)))
    }

    fn check_stav_storage<E>(
        &self,
        depth: u32,
        check: &mut dyn FnMut(u32, usize, usize) -> Result<(), E>,
    ) -> Result<(), E> {
        check_items(self.iter(), depth, check)
    }
}

impl<T: StavType + Ord> StavType for BTreeSet<T> {
    fn ty() -> StavTy {
        StavTy::Set(Box::new(T::ty()))
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::Set(items)) => from_items(items).map(BTreeSet::from_iter),
            _ => Err("expected a set".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        let items = self.into_iter().collect::<Vec<_>>();
        Ok(data(Value::Set(to_values(items, "a set")?)))
    }
}

impl<T: StavType> StavType for BTreeMap<String, T> {
    fn ty() -> StavTy {
        StavTy::Map(Box::new(T::ty()))
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::Map(entries)) => entries
                .into_iter()
                .map(|(k, v)| Ok((k, T::from_stav(data(v))?)))
                .collect(),
            _ => Err("expected a map".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        let entries = self
            .into_iter()
            .map(|(k, v)| Ok((k, v.to_stav()?)))
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        let entries = entries
            .into_iter()
            .map(|(k, v)| match v {
                HostValue::Data(v) => Ok((k, v)),
                HostValue::Capability(_) => Err("a map cannot hold a capability".to_owned()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(data(Value::Map(entries)))
    }

    fn check_stav_storage<E>(
        &self,
        depth: u32,
        check: &mut dyn FnMut(u32, usize, usize) -> Result<(), E>,
    ) -> Result<(), E> {
        check_items(self.values(), depth, check)
    }
}

impl<T: StavType> StavType for Option<T> {
    fn ty() -> StavTy {
        StavTy::Option(Box::new(T::ty()))
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::None) => Ok(None),
            value => T::from_stav(value).map(Some),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        match self {
            None => Ok(data(Value::None)),
            Some(value) => value.to_stav(),
        }
    }

    fn check_stav_storage<E>(
        &self,
        depth: u32,
        check: &mut dyn FnMut(u32, usize, usize) -> Result<(), E>,
    ) -> Result<(), E> {
        match self {
            Some(value) => value.check_stav_storage(depth, check),
            None => Ok(()),
        }
    }
}

impl<T: Any + Send + Sync> StavType for Capability<T> {
    fn ty() -> StavTy {
        StavTy::Opaque {
            id: TypeId::of::<T>(),
            name: rust_name::<T>(),
            rust_type: rust_name::<T>(),
        }
    }

    fn declaration() -> Option<String> {
        None
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Capability(capability) => capability
                .0
                .downcast::<T>()
                .map(Capability)
                .map_err(|_| format!("expected a capability of `{}`", rust_name::<T>())),
            HostValue::Data(_) => Err("expected a capability".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(HostValue::Capability(Capability(self.0)))
    }
}

/// A failure of the host: one that a host function returns to stop the
/// evaluation, or one that the validation of the host finds in what was
/// registered.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostError {
    /// A host function failed. The evaluation reports it as `E0618`, at the
    /// call, with the message. `HostError::from` builds it from a `&str` or a
    /// `String`.
    Message(String),
    /// The module registers two functions, or two types, of one name.
    Duplicate {
        /// The import path of the module.
        module: String,
        /// The name registered twice.
        name: String,
    },
    /// A function of the module takes or returns a capability inside
    /// another type.
    NestedCapability {
        /// The import path of the module.
        module: String,
        /// The name of the function.
        function: String,
        /// The name of the Rust type.
        rust_type: String,
    },
    /// A function of the module takes or returns a Rust type that no host
    /// module declares.
    UndeclaredType {
        /// The import path of the module.
        module: String,
        /// The name of the function.
        function: String,
        /// The name of the Rust type.
        rust_type: String,
    },
    /// The version of the module is empty, longer than 64 characters, or has
    /// a character other than an ASCII graphic one.
    InvalidVersion {
        /// The import path of the module.
        module: String,
        /// The version.
        version: String,
    },
    /// The method is registered where no opaque type of its module receives
    /// it: no opaque type was declared before it, or its first parameter is
    /// not a capability of that type.
    NoReceiver {
        /// The import path of the module.
        module: String,
        /// The name of the method.
        method: String,
    },
    /// A function, a method or a type of the module is registered under a
    /// name that a Stav program cannot write: one that is not an identifier
    /// of the case of its kind, a reserved word, or the name of a built-in
    /// type.
    InvalidName {
        /// The import path of the module.
        module: String,
        /// The name.
        name: String,
    },
    /// The module declares a Stav type for a Rust type that is already
    /// declared, in this module or in another. A Rust type stands for one
    /// Stav type.
    DuplicateRustType {
        /// The import path of the module.
        module: String,
        /// The name of the Rust type.
        rust_type: String,
    },
    /// A module is both a plain entry of [`HostBuilder::host_modules`] and
    /// built with [`HostBuilder::module`], and a program would read the
    /// plain one.
    ///
    /// [`HostBuilder::host_modules`]: crate::HostBuilder::host_modules
    /// [`HostBuilder::module`]: crate::HostBuilder::module
    ModuleTwice {
        /// The import path of the module.
        path: String,
    },
    /// A module is registered under `pkg/`, the namespace of the packages
    /// a root locks. The namespace is reserved as `std` is.
    ReservedNamespace {
        /// The import path of the module.
        path: String,
    },
    /// The loader lists a standard module for an interface but has no
    /// source for it.
    MissingStd {
        /// The name of the module, without `std/`.
        name: String,
    },
    /// A source that an interface would hold has a line comment that starts
    /// with `#! `, which the interface would read as a directive.
    DirectiveInSource {
        /// The name of the source: a prelude file, a module path or an
        /// implicit part.
        source: String,
    },
    /// A value of a symbol type is empty or contains whitespace, so an
    /// interface cannot write it.
    InvalidSymbolValue {
        /// The name of the symbol type.
        symbol: String,
        /// The value.
        value: String,
    },
    /// Two sources that an interface would hold are of different editions,
    /// and an interface has one edition.
    MixedEditions {
        /// The name of the first source, a prelude file, a module path or
        /// an implicit part.
        first: String,
        /// The edition of the first source.
        first_edition: Edition,
        /// The name of the first source of another edition.
        second: String,
        /// The edition of the second source.
        second_edition: Edition,
    },
    /// An implicit part has a name that an interface cannot write: an empty
    /// one, one that starts or ends with whitespace or holds the end of a
    /// line, or the name of an earlier part.
    InvalidPartName {
        /// The name of the part.
        name: String,
    },
    /// A name that [`Host::push_data_part`] marked is no longer the name of
    /// an implicit part, so an interface could hold the text of the part
    /// under another name.
    ///
    /// [`Host::push_data_part`]: crate::Host::push_data_part
    StaleDataPart {
        /// The marked name.
        name: String,
    },
    /// The interface of a host has an error, so no tool could read it. A
    /// program that the host checks can have such an error: an implicit part
    /// may import a package, which an interface does not hold.
    UnreadableInterface {
        /// The path of the host module or the name of the implicit part that
        /// has the error, or `None` for the header and the prelude.
        section: Option<String>,
        /// What the error is.
        reason: String,
    },
}

impl From<&str> for HostError {
    fn from(message: &str) -> Self {
        Self::Message(message.to_owned())
    }
}

impl From<String> for HostError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(message) => f.write_str(message),
            Self::Duplicate { module, name } => {
                write!(
                    f,
                    "module `{module}` registers two functions or types named `{name}`"
                )
            }
            Self::NestedCapability {
                module,
                function,
                rust_type,
            } => write!(
                f,
                "function `{module}::{function}` takes or returns `{rust_type}` inside another type; a capability crosses as a whole argument or result"
            ),
            Self::UndeclaredType {
                module,
                function,
                rust_type,
            } => write!(
                f,
                "function `{module}::{function}` takes or returns `{rust_type}`, which no host module declares"
            ),
            Self::InvalidVersion { module, version } => write!(
                f,
                "module `{module}` has the version `{version}`, which is not 1 to 64 ASCII graphic characters"
            ),
            Self::NoReceiver { module, method } => write!(
                f,
                "method `{module}::{method}` follows no opaque type, or does not take it as its first parameter"
            ),
            Self::InvalidName { module, name } => write!(
                f,
                "module `{module}` registers `{name}`, which is not a name a Stav program can write"
            ),
            Self::DuplicateRustType { module, rust_type } => write!(
                f,
                "module `{module}` declares a type for `{rust_type}`, which is already declared"
            ),
            Self::ModuleTwice { path } => write!(
                f,
                "module `{path}` is both in `host_modules` and built with `HostBuilder::module`"
            ),
            Self::ReservedNamespace { path } => write!(
                f,
                "module `{path}` is under `pkg/`, which names the locked packages of a root"
            ),
            Self::MissingStd { name } => {
                write!(f, "the loader lists `std/{name}` but has no source for it")
            }
            Self::DirectiveInSource { source } => write!(
                f,
                "`{source}` has a line comment that starts with `#! `, which an interface would read as a directive"
            ),
            Self::InvalidSymbolValue { symbol, value } => write!(
                f,
                "the value {value:?} of the symbol type `{symbol}` is empty or contains whitespace, which an interface cannot write"
            ),
            Self::MixedEditions {
                first,
                first_edition,
                second,
                second_edition,
            } => write!(
                f,
                "`{first}` is of edition {} and `{second}` of edition {}, but an interface has one edition",
                first_edition.number(),
                second_edition.number()
            ),
            Self::InvalidPartName { name } => write!(
                f,
                "an interface cannot write the implicit part {name:?}: a name is not empty, neither starts nor ends with whitespace, stands on one line and names one part"
            ),
            Self::StaleDataPart { name } => write!(
                f,
                "`{name}` is marked as a part whose text comes from data, but no implicit part has that name"
            ),
            Self::UnreadableInterface {
                section: Some(section),
                reason,
            } => write!(f, "an interface cannot hold `{section}`: {reason}"),
            Self::UnreadableInterface {
                section: None,
                reason,
            } => write!(f, "the interface of the host has an error: {reason}"),
        }
    }
}

impl std::error::Error for HostError {}

/// What a host function may do while it runs.
///
/// A host function only reads. It must not change anything the program or its
/// user relies on, such as a file, a buffer or a message queue, because a
/// call written in a program may run once, never, or in another order than
/// the text suggests: `&&`, `||`, `??`, `if` and `match` evaluate only what
/// they select, and a contribution that loses the merge is never evaluated.
/// A program that wants something changed returns the change as a value, for
/// example a list of edits, and the host applies it after the call returns.
/// Logging and metrics are allowed, because nothing depends on them.
pub struct CallCx<'a> {
    deadline: Option<std::time::Instant>,
    cancelled: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    record: Option<&'a Recorder>,
    string_bytes: u64,
}

impl<'a> CallCx<'a> {
    /// Returns the context of a call the evaluator makes.
    pub(crate) fn new(
        deadline: Option<std::time::Instant>,
        cancelled: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
        record: Option<&'a Recorder>,
        string_bytes: u64,
    ) -> Self {
        Self {
            deadline,
            cancelled,
            record,
            string_bytes,
        }
    }

    /// Returns the context of a call that no evaluator makes: no deadline,
    /// no cancellation and no record, with `string_bytes` as the limit of
    /// one string. A test of a host function uses it to call the function
    /// outside an evaluation.
    pub fn detached(string_bytes: u64) -> CallCx<'static> {
        CallCx::new(None, None, None, string_bytes)
    }

    /// Returns the limit in bytes of one string value of the call, which
    /// the evaluator reports as `E0612`. A host function that reads a
    /// string from outside the program refuses one that is larger.
    pub fn string_limit(&self) -> u64 {
        self.string_bytes
    }

    /// Returns whether the host cancelled the call. A host function that
    /// blocks should poll this, and return an error of its own when it is
    /// set, rather than finish work whose result nothing will use.
    pub fn cancelled(&self) -> bool {
        self.cancelled
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Returns the deadline of the call, when the host gave one. A host
    /// function that blocks should poll it for the same reason as
    /// [`CallCx::cancelled`].
    pub fn deadline(&self) -> Option<std::time::Instant> {
        self.deadline
    }

    /// Records that the function read something outside its arguments, such
    /// as a file, under `name` and with the digest of what it read. The
    /// record of the evaluation or the call lists the read, so a host that
    /// caches can key on the inputs and the reads. A function that records a
    /// read is marked [`HostFn::deterministic`] with `false`.
    pub fn record_input(&self, name: impl Into<String>, digest: Digest) {
        if let Some(record) = self.record {
            record.input(Input {
                name: name.into(),
                digest,
            });
        }
    }
}

/// A typed Rust function that Stav code calls.
///
/// `HostFn::new` takes a closure `Fn(A1, ..., An) -> Result<R, HostError>`
/// of up to twelve parameters, or one that takes a [`CallCx`] first:
/// `Fn(&CallCx, A1, ..., An) -> Result<R, HostError>`. Each `Ai` implements
/// [`StavType`] and is received by value. A capability is received as
/// [`Capability<T>`], which implements [`StavType`] for an opaque type `T` the
/// host declares with `ModuleBuilder::opaque`, and which dereferences to `&T`.
/// `R` implements [`StavType`]. An argument that does not fit its Rust type,
/// such as an `Int` beyond `u8`, stops the evaluation with `E0618`, as a
/// returned error does. A panic inside the function is caught and reported as
/// `E0615`.
///
/// `M` is the signature of the closure, as a `fn` pointer type, which
/// [`HostFn::new`] infers. A host that names a `HostFn` in a type writes it
/// as `HostFn<F, fn(&CallCx<'_>, String) -> Result<i64, HostError>>`, or
/// `HostFn<F, fn(String) -> Result<i64, HostError>>` for a closure that takes
/// no [`CallCx`].
///
/// A closure whose body returns only an error names its `Ok` and `Err` types,
/// as `Err::<i64, HostError>(..)`, because nothing else tells the compiler.
///
/// # Examples
///
/// ```
/// use stav::{CallCx, HostError, HostFn};
///
/// let slugify = HostFn::new(|s: String| Ok(s.replace(' ', "-")))
///     .cost(|args: &(String,)| args.0.len() as u64);
/// let now = HostFn::new(|_: &CallCx| Err::<i64, HostError>("no clock yet".into()));
/// ```
pub struct HostFn<F, M: 'static>
where
    F: sealed::Sealed<M>,
{
    function: F,
    deterministic: bool,
    cost: sealed::Cost<<F as sealed::Sealed<M>>::Args>,
    doc: Option<String>,
    marker: PhantomData<fn() -> M>,
}

impl<F, M> HostFn<F, M>
where
    F: HostFunction<M>,
{
    /// Returns the function, marked as deterministic and with the default
    /// cost.
    pub fn new(function: F) -> Self {
        Self {
            function,
            deterministic: true,
            cost: None,
            doc: None,
            marker: PhantomData,
        }
    }

    /// Sets the doc comment of the function, without the `##` markers,
    /// which [`Host::interface`](crate::Host::interface) writes above its
    /// signature and editors show on hover.
    pub fn doc(mut self, text: impl Into<String>) -> Self {
        self.doc = Some(text.into());
        self
    }

    /// Sets the fuel one call charges, computed from the arguments as a
    /// borrowed tuple, such as `&(String,)` or `&(Capability<Dir>, String)`,
    /// in parameter order. The default is 1 plus the size of the arguments.
    /// The cost and the function receive independently converted arguments.
    /// Each owned copy of a byte payload counts toward the memory limit,
    /// as does the size of the result.
    pub fn cost<C>(mut self, cost: C) -> Self
    where
        C: Fn(&<F as sealed::Sealed<M>>::Args) -> u64 + Send + Sync + 'static,
    {
        self.cost = Some(Box::new(cost));
        self
    }

    /// Marks whether the result depends on nothing but the arguments. The
    /// default is `true`. A function that reads a clock, a file or anything
    /// else outside its arguments is `false`: a program that names it reports
    /// [`Checked::may_be_nondeterministic`], so its inputs alone are no cache
    /// key for an evaluation.
    ///
    /// [`Checked::may_be_nondeterministic`]: crate::Checked::may_be_nondeterministic
    pub fn deterministic(mut self, yes: bool) -> Self {
        self.deterministic = yes;
        self
    }

    pub(crate) fn register(self) -> (ErasedFn, bool, Option<String>) {
        (
            self.function.into_callable(self.cost),
            self.deterministic,
            self.doc,
        )
    }
}

/// A closure that [`HostFn::new`] takes.
///
/// It is implemented for every closure of up to twelve parameters, each of a
/// type that implements [`StavType`], that returns `Result<R, HostError>`
/// for an `R` that implements [`StavType`], and that takes a [`CallCx`] as
/// its first parameter or does not. `M` is the signature of the closure as a
/// `fn` pointer type. It cannot be implemented for anything else.
pub trait HostFunction<M>: sealed::Sealed<M> {}

impl<F, M> HostFunction<M> for F where F: sealed::Sealed<M> {}

/// Implements the host functions of one arity, with a [`CallCx`] as the
/// first parameter and without one.
macro_rules! host_functions {
    ($($t:ident => $i:tt),+) => {
        host_functions!(@cx $($t => $i),+);
        host_functions!(@nocx $($t => $i),+);
    };
    (@cx $($t:ident => $i:tt),+) => {
        impl<F, R, $($t),+> sealed::Sealed<fn(&CallCx<'_>, $($t),+) -> Result<R, HostError>> for F
        where
            F: for<'c, 'a> Fn(&'c CallCx<'a>, $($t),+) -> Result<R, HostError>
                + Send
                + Sync
                + 'static,
            $($t: StavType,)+
            R: StavType,
        {
            type Args = ($($t,)+);

            fn into_callable(
                self,
                cost: sealed::Cost<Self::Args>,
            ) -> ErasedFn {
                host_functions!(@register self, cost, fn(&CallCx<'_>, $($t),+) -> Result<R, HostError>)
            }
        }

        impl<F, R, $($t),+> sealed::Callable
            for sealed::Erased<F, ($($t,)+), fn(&CallCx<'_>, $($t),+) -> Result<R, HostError>>
        where
            F: for<'c, 'a> Fn(&'c CallCx<'a>, $($t),+) -> Result<R, HostError>
                + Send
                + Sync
                + 'static,
            $($t: StavType,)+
            R: StavType,
        {
            host_functions!(@calls self, cx, args => (self.function)(cx, $(args.$i),+));

            fn signature(&self) -> (Vec<StavTy>, StavTy) {
                (vec![$($t::ty()),+], R::ty())
            }
        }

        host_functions!(@convert $($t => $i),+);
    };
    (@nocx $($t:ident => $i:tt),+) => {
        impl<F, R, $($t),+> sealed::Sealed<fn($($t),+) -> Result<R, HostError>> for F
        where
            F: Fn($($t),+) -> Result<R, HostError> + Send + Sync + 'static,
            $($t: StavType,)+
            R: StavType,
        {
            type Args = ($($t,)+);

            fn into_callable(
                self,
                cost: sealed::Cost<Self::Args>,
            ) -> ErasedFn {
                host_functions!(@register self, cost, fn($($t),+) -> Result<R, HostError>)
            }
        }

        impl<F, R, $($t),+> sealed::Callable
            for sealed::Erased<F, ($($t,)+), fn($($t),+) -> Result<R, HostError>>
        where
            F: Fn($($t),+) -> Result<R, HostError> + Send + Sync + 'static,
            $($t: StavType,)+
            R: StavType,
        {
            host_functions!(@calls self, _cx, args => (self.function)($(args.$i),+));

            fn signature(&self) -> (Vec<StavTy>, StavTy) {
                (vec![$($t::ty()),+], R::ty())
            }
        }
    };
    (@register $this:ident, $cost:ident, $signature:ty) => {
        sealed::Erased::<Self, Self::Args, $signature>::register(
            $this,
            $cost,
            sealed::Erased::<Self, Self::Args, $signature>::convert,
        )
    };
    (@calls $this:ident, $cx:ident, $args:ident => $invoke:expr) => {
        fn call(&$this, $cx: &CallCx<'_>, values: Vec<HostValue>, check: Option<&mut StorageCheck<'_>>) -> Result<HostValue, AdapterError> {
            let $args = Self::convert(values)?;
            typed_value(($invoke)?, check)
        }
    };
    (@convert $($t:ident => $i:tt),+) => {
        impl<F, M: 'static, $($t),+> sealed::Erased<F, ($($t,)+), M>
        where
            $($t: StavType,)+
        {
            fn convert(args: Vec<HostValue>) -> Result<($($t,)+), HostError> {
                let mut args = args.into_iter();
                Ok(($($t::from_stav(args.next().ok_or("missing host function argument")?)?,)+))
            }
        }
    };
}

host_functions!(T1 => 0);
host_functions!(T1 => 0, T2 => 1);
host_functions!(T1 => 0, T2 => 1, T3 => 2);
host_functions!(T1 => 0, T2 => 1, T3 => 2, T4 => 3);
host_functions!(T1 => 0, T2 => 1, T3 => 2, T4 => 3, T5 => 4);
host_functions!(T1 => 0, T2 => 1, T3 => 2, T4 => 3, T5 => 4, T6 => 5);
host_functions!(T1 => 0, T2 => 1, T3 => 2, T4 => 3, T5 => 4, T6 => 5, T7 => 6);
host_functions!(T1 => 0, T2 => 1, T3 => 2, T4 => 3, T5 => 4, T6 => 5, T7 => 6, T8 => 7);
host_functions!(T1 => 0, T2 => 1, T3 => 2, T4 => 3, T5 => 4, T6 => 5, T7 => 6, T8 => 7, T9 => 8);
host_functions!(T1 => 0, T2 => 1, T3 => 2, T4 => 3, T5 => 4, T6 => 5, T7 => 6, T8 => 7, T9 => 8, T10 => 9);
host_functions!(T1 => 0, T2 => 1, T3 => 2, T4 => 3, T5 => 4, T6 => 5, T7 => 6, T8 => 7, T9 => 8, T10 => 9, T11 => 10);
host_functions!(T1 => 0, T2 => 1, T3 => 2, T4 => 3, T5 => 4, T6 => 5, T7 => 6, T8 => 7, T9 => 8, T10 => 9, T11 => 10, T12 => 11);

impl<F, R> sealed::Sealed<fn(&CallCx<'_>) -> Result<R, HostError>> for F
where
    F: for<'c, 'a> Fn(&'c CallCx<'a>) -> Result<R, HostError> + Send + Sync + 'static,
    R: StavType,
{
    type Args = ();

    fn into_callable(self, cost: sealed::Cost<Self::Args>) -> ErasedFn {
        sealed::Erased::<Self, (), fn(&CallCx<'_>) -> Result<R, HostError>>::register(
            self,
            cost,
            |_| Ok(()),
        )
    }
}

impl<F, R> sealed::Callable for sealed::Erased<F, (), fn(&CallCx<'_>) -> Result<R, HostError>>
where
    F: for<'c, 'a> Fn(&'c CallCx<'a>) -> Result<R, HostError> + Send + Sync + 'static,
    R: StavType,
{
    fn call(
        &self,
        cx: &CallCx<'_>,
        _args: Vec<HostValue>,
        check: Option<&mut StorageCheck<'_>>,
    ) -> Result<HostValue, AdapterError> {
        typed_value((self.function)(cx)?, check)
    }

    fn signature(&self) -> (Vec<StavTy>, StavTy) {
        (Vec::new(), R::ty())
    }
}

impl<F, R> sealed::Sealed<fn() -> Result<R, HostError>> for F
where
    F: Fn() -> Result<R, HostError> + Send + Sync + 'static,
    R: StavType,
{
    type Args = ();

    fn into_callable(self, cost: sealed::Cost<Self::Args>) -> ErasedFn {
        sealed::Erased::<Self, (), fn() -> Result<R, HostError>>::register(self, cost, |_| Ok(()))
    }
}

impl<F, R> sealed::Callable for sealed::Erased<F, (), fn() -> Result<R, HostError>>
where
    F: Fn() -> Result<R, HostError> + Send + Sync + 'static,
    R: StavType,
{
    fn call(
        &self,
        _cx: &CallCx<'_>,
        _args: Vec<HostValue>,
        check: Option<&mut StorageCheck<'_>>,
    ) -> Result<HostValue, AdapterError> {
        typed_value((self.function)()?, check)
    }

    fn signature(&self) -> (Vec<StavTy>, StavTy) {
        (Vec::new(), R::ty())
    }
}

/// A host function that an interface declares, which has no body to call.
struct Declared;

impl sealed::Callable for Declared {
    fn call(
        &self,
        _cx: &CallCx<'_>,
        _args: Vec<HostValue>,
        _check: Option<&mut StorageCheck<'_>>,
    ) -> Result<HostValue, AdapterError> {
        Err(HostError::Message(
            "the function is declared by a host interface and has no body; evaluate with the application"
                .to_owned(),
        ).into())
    }

    fn signature(&self) -> (Vec<StavTy>, StavTy) {
        (Vec::new(), StavTy::Data)
    }
}

impl ErasedFn {
    /// Returns a function that fails whenever it is called, for a host
    /// function that an interface declares.
    pub(crate) fn declared() -> Self {
        Self {
            callable: Arc::new(Declared),
            cost: None,
        }
    }
}

#[cfg(test)]
#[path = "host_fn_tests.rs"]
mod tests;
