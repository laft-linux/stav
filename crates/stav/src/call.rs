//! The call API: a checked program whose top-level bindings are evaluated
//! once, and typed handles to its functions.

use std::any::TypeId as RustTypeId;
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use crate::check::Checked;
use crate::check::address::AddressError;
use crate::check::decls::{FnSig, GlobalKind};
use crate::check::load::Origin;
use crate::check::types::{GlobalId, Type, TypeId};
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic, Label, NamedSource};
use crate::eval::frozen::Frozen;
use crate::eval::input::{Failure, Input};
use crate::eval::val::Val;
use crate::eval::{Eval, Limits, Stop};
use crate::host_fn::{Capability, HostValue, StavTy, StavType};
use crate::record::Record;
use crate::span::{SourceSpan, Span};
use crate::value::Value;

/// A checked program whose top-level bindings are evaluated, ready to be
/// called.
///
/// A program is built by [`Checked::prepare`]. Its functions are reached
/// through [`Program::function`], which checks the signature once, so that a
/// call cannot fail for a reason a lookup can find.
#[derive(Debug)]
pub struct Program {
    pub(crate) checked: Checked,
    /// The value of every top-level `let` that has a value form, evaluated
    /// once, in an owned form a call copies when it reads it.
    pub(crate) frozen: BTreeMap<GlobalId, Frozen>,
    /// The record of each frozen value, merged into a call that reads it.
    pub(crate) records: BTreeMap<GlobalId, Record>,
    /// The union of the records of the frozen values, in top-level order.
    pub(crate) record: Record,
    /// The top-level `let`s whose value has no owned form, such as a function,
    /// which every call evaluates.
    pub(crate) unfrozen: Vec<GlobalId>,
}

/// A call that failed, with the record of what it read before it failed.
#[derive(Debug, Clone)]
pub struct CallError {
    /// The diagnostics that stopped the call.
    pub diagnostics: Diagnostics,
    /// What the call read before it failed.
    pub record: Record,
}

/// The options of one call or evaluation: the limits, which are
/// deterministic, and a deadline and a cancellation token, which are not.
///
/// The evaluations of a [`Checked`](crate::Checked) take these options or
/// `&Limits`, which gives neither a deadline nor a token.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct CallOptions<'a> {
    /// The limits of the work, and of the evaluation of every top-level
    /// binding it reads.
    pub limits: Limits,
    /// The moment after which the work stops with `E0616`.
    pub deadline: Option<std::time::Instant>,
    /// A token that the host trips from another thread to stop the call with
    /// `E0616`. A host function that blocks polls it through
    /// [`CallCx`](crate::CallCx).
    pub cancel: Option<&'a CancelToken>,
    /// Whether an evaluation leaves out where its attributes came from, for a
    /// host that only reads the value. [`Evaluated::spans`],
    /// [`Evaluated::contributions`] and [`Evaluated::priority`] then find
    /// nothing, and an error about the value, such as one of rendering it,
    /// names no place.
    ///
    /// [`Evaluated::spans`]: crate::Evaluated::spans
    /// [`Evaluated::contributions`]: crate::Evaluated::contributions
    /// [`Evaluated::priority`]: crate::Evaluated::priority
    pub without_origins: bool,
}

impl From<&Limits> for CallOptions<'_> {
    /// Returns options with these limits, no deadline and no token.
    fn from(limits: &Limits) -> Self {
        Self {
            limits: *limits,
            deadline: None,
            cancel: None,
            without_origins: false,
        }
    }
}

impl<'a> From<&CallOptions<'a>> for CallOptions<'a> {
    fn from(opts: &CallOptions<'a>) -> Self {
        *opts
    }
}

/// Stops an evaluation or a call from another thread.
///
/// A call checks the token between evaluation steps, and again when a host
/// function returns, so a token tripped while no host function runs stops
/// the call within a step. A host function that blocks polls
/// [`CallCx::cancelled`](crate::CallCx::cancelled) itself.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl CancelToken {
    /// Returns a token that no call has been stopped by yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops every call that holds this token.
    pub fn cancel(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Returns whether the token was tripped.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Returns the flag a call checks.
    pub(crate) fn flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        self.0.clone()
    }
}

/// Why a lookup found no usable function.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LookupError {
    /// No function has this address.
    NotFound {
        /// The address that was looked up.
        address: String,
    },
    /// Two entry files give the address two different functions.
    Ambiguous {
        /// The address that was looked up.
        address: String,
    },
    /// The signature of the handle is not the declared signature.
    Mismatch {
        /// The address that was looked up.
        address: String,
        /// The signature the handle asked for.
        expected: Signature,
        /// The signature the program declares.
        found: Signature,
    },
    /// The function's result is an opaque type, and a capability never leaves
    /// the call.
    ReturnsCapability {
        /// The address that was looked up.
        address: String,
    },
    /// The function's result is a function or a part, which no value holds.
    ReturnsNoValue {
        /// The address that was looked up.
        address: String,
    },
    /// The function has type parameters, so a handle cannot fix its
    /// signature.
    Generic {
        /// The address that was looked up.
        address: String,
    },
}

impl fmt::Display for LookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { address } => write!(f, "there is no function `{address}`"),
            Self::Ambiguous { address } => {
                write!(f, "`{address}` names two functions of the entry files")
            }
            Self::Mismatch {
                address,
                expected,
                found,
            } => write!(
                f,
                "the handle for `{address}` is `{expected}`, but the function is `{found}`"
            ),
            Self::ReturnsCapability { address } => write!(
                f,
                "`{address}` returns an opaque type, which no call can hand back"
            ),
            Self::ReturnsNoValue { address } => write!(
                f,
                "`{address}` returns a function or a part, which no value holds"
            ),
            Self::Generic { address } => write!(
                f,
                "`{address}` is generic, so a handle cannot fix its type arguments"
            ),
        }
    }
}

impl std::error::Error for LookupError {}

/// A signature, as Stav writes it: the declared types of the parameters and
/// of the result.
///
/// A host builds a signature to state the contract it expects of a function
/// it calls dynamically, with [`Signature::param`] and [`Signature::returns`].
/// A parameter or a result that it leaves [`Param::Dynamic`] accepts whatever
/// the function declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    body: Box<SignatureBody>,
}

/// The parts of a [`Signature`], boxed so that an error that carries two of
/// them stays small.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SignatureBody {
    params: Vec<Param>,
    returns: Param,
}

impl Signature {
    /// Returns a signature with no parameters that accepts any result.
    pub fn new() -> Self {
        Self::of(Vec::new(), Param::Dynamic)
    }

    /// Returns a signature of `params` and `returns`.
    fn of(params: Vec<Param>, returns: Param) -> Self {
        Self {
            body: Box::new(SignatureBody { params, returns }),
        }
    }

    /// Returns this signature with one more parameter.
    pub fn param(mut self, param: Param) -> Self {
        self.body.params.push(param);
        self
    }

    /// Returns this signature with its result set to `param`.
    pub fn returns(mut self, param: Param) -> Self {
        self.body.returns = param;
        self
    }
}

impl Default for Signature {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let params: Vec<String> = self.body.params.iter().map(ToString::to_string).collect();
        write!(f, "Fn({}) -> {}", params.join(", "), self.body.returns)
    }
}

/// One parameter or result of a [`Signature`].
///
/// [`Param::Dynamic`] accepts the type the function declares, whatever it is.
/// [`Param::of`] and [`Param::capability`] name the type exactly, and a
/// function of another type fails the lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param(ParamKind);

/// The kinds of a [`Param`]. They are private, so that a host cannot name a
/// type of the program itself.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ParamKind {
    Dynamic,
    Of(StavTy),
    Declared(String),
}

impl Param {
    /// Any type the function declares.
    #[allow(
        non_upper_case_globals,
        reason = "the name is the one the API is written with"
    )]
    pub const Dynamic: Self = Self(ParamKind::Dynamic);

    /// Returns the parameter of the Stav type of `T`.
    pub fn of<T: StavType>() -> Self {
        Self(ParamKind::Of(T::ty()))
    }

    /// Returns the parameter of a capability of the opaque type `T`.
    pub fn capability<T: Send + Sync + 'static>() -> Self {
        Self(ParamKind::Of(<Capability<T>>::ty()))
    }

    /// Returns the parameter of a Stav type.
    fn of_stav(stav: StavTy) -> Self {
        Self(ParamKind::Of(stav))
    }

    /// Returns the parameter of a type of the program, rendered as Stav
    /// writes it.
    fn declared(text: String) -> Self {
        Self(ParamKind::Declared(text))
    }

    /// Returns whether a parameter of the declared type `ty` fits this one.
    pub(crate) fn fits(&self, checked: &Checked, ty: TypeId) -> bool {
        match &self.0 {
            ParamKind::Dynamic => true,
            ParamKind::Of(stav) => matches(checked, ty, stav),
            ParamKind::Declared(text) => checked.types.render_plain(ty) == *text,
        }
    }

    /// Returns whether this parameter contains an opaque type.
    fn contains_opaque(&self) -> bool {
        match &self.0 {
            ParamKind::Dynamic | ParamKind::Declared(_) => false,
            ParamKind::Of(stav) => contains_opaque(stav),
        }
    }
}

impl fmt::Display for Param {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            ParamKind::Dynamic => f.write_str("_"),
            ParamKind::Of(stav) => write!(f, "{stav}"),
            ParamKind::Declared(text) => f.write_str(text),
        }
    }
}

/// Returns whether a call can return a value of the type `ty`: it holds no
/// function, part or capability.
pub(crate) fn has_data_form(checked: &Checked, ty: TypeId) -> bool {
    !type_contains_opaque(checked, ty) && !holds_no_value(checked, ty)
}

/// Returns whether `ty` holds an opaque type anywhere.
fn type_contains_opaque(checked: &Checked, ty: TypeId) -> bool {
    let types = &checked.types;
    let mut seen = std::collections::BTreeSet::new();
    let mut work = vec![ty];
    while let Some(ty) = work.pop() {
        let ty = types.peel(ty);
        if !seen.insert(ty) {
            continue;
        }
        match types.get(ty) {
            Type::Opaque(_) => return true,
            Type::List(item) | Type::Set(item) | Type::Option(item) => work.push(*item),
            Type::Map(key, value) => {
                work.push(*key);
                work.push(*value);
            }
            _ => {}
        }
    }
    false
}

/// Returns whether `ty` holds a function or a part anywhere, which no value
/// can hold.
fn holds_no_value(checked: &Checked, ty: TypeId) -> bool {
    let types = &checked.types;
    let mut seen = std::collections::BTreeSet::new();
    let mut work = vec![ty];
    while let Some(ty) = work.pop() {
        let ty = types.peel(ty);
        if !seen.insert(ty) {
            continue;
        }
        match types.get(ty) {
            Type::Fn(..) | Type::Part(_) => return true,
            Type::List(item) | Type::Set(item) | Type::Option(item) => work.push(*item),
            Type::Map(key, value) => {
                work.push(*key);
                work.push(*value);
            }
            _ => {}
        }
    }
    false
}

/// Returns whether `ty` is an opaque type or holds one.
fn contains_opaque(ty: &StavTy) -> bool {
    ty.leaves()
        .iter()
        .any(|leaf| matches!(leaf, StavTy::Opaque { .. }))
}

/// The parameters of a typed handle: a tuple of [`StavType`] values.
///
/// It is implemented for tuples of up to twelve elements and is sealed, so a
/// host cannot hand a call a value the checker never saw. A capability
/// parameter arrives with opaque types, which no program can declare yet.
pub trait Arguments: sealed::Arguments {}

mod sealed {
    use super::{
        Arguments as TypedArguments, CallError, Eval, Function, HostValue, SourceSpan, StavTy,
        StavType, Val, Value,
    };
    use crate::check::types::Type;
    use crate::eval::input::Failure;
    use crate::host_fn::AdapterError;

    /// The evaluator and the parameter types of one typed call.
    pub struct Inputs<'a, 'p, A, R> {
        pub(super) eval: &'a mut Eval<'p>,
        pub(super) function: &'a Function<'p, A, R>,
        pub(super) values: Vec<Val>,
        pub(super) at: SourceSpan,
    }

    impl<A: TypedArguments, R: StavType> Inputs<'_, '_, A, R> {
        pub(super) fn error(&mut self, error: AdapterError) -> CallError {
            match error {
                AdapterError::Stopped(stop) => self.function.program.stopped(self.eval, stop),
                AdapterError::Host(error) => CallError {
                    diagnostics: self.function.argument_error(
                        &self.eval.c.named_sources(),
                        &error.to_string(),
                        self.at,
                    ),
                    record: self.eval.take_record(),
                },
            }
        }

        pub(super) fn push<T: StavType>(&mut self, argument: T) -> Result<(), CallError> {
            let ty = self.function.params[self.values.len()];
            let value = {
                let mut check = self.eval.typed_storage_check(self.at);
                crate::host_fn::typed_value(
                    argument,
                    self.eval.checks_typed_storage(ty).then_some(&mut check),
                )
            };
            let value = value.map_err(|error| self.error(error))?;
            self.accept(value)
        }

        #[inline]
        pub(super) fn accept(&mut self, value: HostValue) -> Result<(), CallError> {
            // A number needs neither storage nor a look at what it holds.
            if let &HostValue::Data(Value::Int(number)) = &value {
                let ty = self.function.params[self.values.len()];
                if matches!(self.eval.c.types.get(ty), Type::Int) {
                    self.values.push(Val::Int(number));
                    // Dropping the value would look for storage in it.
                    std::mem::forget(value);
                    return Ok(());
                }
            }
            self.convert(value).map_err(|error| self.error(error))
        }

        fn convert(&mut self, value: HostValue) -> Result<(), AdapterError> {
            let index = self.values.len();
            let ty = self.function.params[index];
            let eval = &mut self.eval;
            let at = self.at;
            let value = match value {
                HostValue::Capability(capability) => {
                    if !matches!(eval.c.types.get(eval.c.types.peel(ty)), Type::Opaque(_)) {
                        return Err(format!("the argument {} is a capability, but the parameter is not an opaque type", index + 1).into());
                    }
                    Val::Capability(capability)
                }
                HostValue::Data(value) => {
                    eval.host_argument(ty, &value, at)
                        .map_err(|error| match error {
                            Failure::Mismatch(reason) => {
                                format!("argument {}: {reason}", index + 1).into()
                            }
                            Failure::Stopped(stop) => AdapterError::Stopped(stop),
                        })?
                }
            };
            eval.refine(ty, &value, at).map_err(AdapterError::Stopped)?;
            self.values.push(value);
            Ok(())
        }
    }

    /// The parts of [`Arguments`] the call needs.
    pub trait Arguments {
        /// The Stav types of the elements, in order.
        fn types() -> Vec<StavTy>;

        /// The arguments as host values, in order.
        type Hosted: IntoIterator<Item = HostValue>;

        /// Converts all arguments before checking their values.
        ///
        /// # Errors
        ///
        /// Returns the first host conversion failure.
        fn to_host(self) -> Result<Self::Hosted, String>;

        /// Converts each argument using the remaining budget of the call.
        ///
        /// # Errors
        ///
        /// Returns the conversion or evaluation failure at the argument.
        fn write_checked<R: StavType>(
            self,
            inputs: &mut Inputs<'_, '_, Self, R>,
        ) -> Result<(), CallError>
        where
            Self: Sized;
    }
}

macro_rules! arguments {
    ($($t:ident => $i:tt),*) => {
        impl<$($t: crate::host_fn::StavType),*> sealed::Arguments for ($($t,)*) {
            fn types() -> Vec<crate::host_fn::StavTy> {
                vec![$($t::ty()),*]
            }

            type Hosted = [HostValue; <[usize]>::len(&[$($i),*])];

            fn to_host(self) -> Result<Self::Hosted, String> {
                Ok([$(self.$i.to_stav()?,)*])
            }

            fn write_checked<R: StavType>(self, _inputs: &mut sealed::Inputs<'_, '_, Self, R>) -> Result<(), CallError> {
                $(_inputs.push(self.$i)?;)*
                Ok(())
            }
        }

        impl<$($t: crate::host_fn::StavType),*> Arguments for ($($t,)*) {}
    };
}

arguments!();
arguments!(A1 => 0);
arguments!(A1 => 0, A2 => 1);
arguments!(A1 => 0, A2 => 1, A3 => 2);
arguments!(A1 => 0, A2 => 1, A3 => 2, A4 => 3);
arguments!(A1 => 0, A2 => 1, A3 => 2, A4 => 3, A5 => 4);
arguments!(A1 => 0, A2 => 1, A3 => 2, A4 => 3, A5 => 4, A6 => 5);
arguments!(A1 => 0, A2 => 1, A3 => 2, A4 => 3, A5 => 4, A6 => 5, A7 => 6);
arguments!(A1 => 0, A2 => 1, A3 => 2, A4 => 3, A5 => 4, A6 => 5, A7 => 6, A8 => 7);
arguments!(A1 => 0, A2 => 1, A3 => 2, A4 => 3, A5 => 4, A6 => 5, A7 => 6, A8 => 7, A9 => 8);
arguments!(A1 => 0, A2 => 1, A3 => 2, A4 => 3, A5 => 4, A6 => 5, A7 => 6, A8 => 7, A9 => 8, A10 => 9);
arguments!(A1 => 0, A2 => 1, A3 => 2, A4 => 3, A5 => 4, A6 => 5, A7 => 6, A8 => 7, A9 => 8, A10 => 9, A11 => 10);
arguments!(A1 => 0, A2 => 1, A3 => 2, A4 => 3, A5 => 4, A6 => 5, A7 => 6, A8 => 7, A9 => 8, A10 => 9, A11 => 10, A12 => 11);

/// A typed handle to one function of a [`Program`].
pub struct Function<'p, A, R> {
    program: &'p Program,
    global: GlobalId,
    address: String,
    params: Vec<TypeId>,
    ret: TypeId,
    marker: PhantomData<fn(A) -> R>,
}

impl Checked {
    /// Evaluates every top-level `let` of every module, once and under
    /// `opts`, which are [`CallOptions`] or `&Limits`, and returns the program
    /// ready to be called. A call copies a value into its own evaluation the
    /// first time it reads it, and is charged for the copy under its own
    /// limits.
    ///
    /// A top-level binding that reads the root's `self` is not evaluated
    /// here: only a selected evaluation of the root can need it. A binding
    /// whose value holds a function or a part is not frozen either, so each
    /// call that reads it evaluates it under the call's own limits.
    ///
    /// An error in a top-level binding that this evaluates is reported here,
    /// and never by a later call.
    ///
    /// # Errors
    ///
    /// Returns the diagnostics of the evaluation of the bindings, and `E0616`
    /// when it was cancelled or passed its deadline.
    pub fn prepare<'a>(self, opts: impl Into<CallOptions<'a>>) -> Result<Program, Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        let rooted = self.root.zip(self.root_ty);
        let (result, errors, frozen, records) = {
            let mut eval = Eval::new(&self, opts.into(), rooted);
            let mut frozen = BTreeMap::new();
            let result = eval.globals_in_order(true).and_then(|()| {
                let values = eval.freeze();
                for (g, value) in &values {
                    let global = &self.globals[g.index()];
                    eval.charge_copy(
                        value,
                        SourceSpan {
                            file: global.file,
                            span: global.span,
                        },
                    )?;
                }
                for (g, value) in values {
                    if let Some(value) = Frozen::of(&value) {
                        frozen.insert(g, value);
                    }
                }
                Ok(())
            });
            let (frozen, records) = if result.is_ok() {
                let mut records = std::mem::take(&mut eval.tables.records);
                records.retain(|g, _| frozen.contains_key(g));
                (frozen, records)
            } else {
                (BTreeMap::new(), BTreeMap::new())
            };
            #[cfg(any(test, fuzzing))]
            eval.note_spent();
            (result, eval.tables.errors, frozen, records)
        };
        match result {
            Ok(()) if errors.is_empty() => {
                let mut record = Record::default();
                for g in &self.let_order {
                    if let Some(found) = records.get(g) {
                        record.merge_unique(found);
                    }
                }
                let unfrozen = self.let_order.iter().copied();
                let unfrozen = unfrozen
                    .filter(|g| self.is_evaluated_first(*g) && !frozen.contains_key(g))
                    .collect();
                Ok(Program {
                    unfrozen,
                    checked: self,
                    frozen,
                    records,
                    record,
                })
            }
            Ok(()) => Err(Diagnostics {
                files: self.named_sources(),
                items: sorted(errors),
            }),
            Err(Stop::Stop(stop)) => {
                let mut items = errors;
                items.push(*stop);
                Err(Diagnostics {
                    files: self.named_sources(),
                    items: sorted(items),
                })
            }
            Err(Stop::Return(_)) => {
                let mut items = errors;
                items.push(FileDiagnostic {
                    file: self.program.entries.first().copied(),
                    diagnostic: Diagnostic::error(
                        "E0600",
                        Span { start: 0, end: 0 },
                        "internal error: a `try` returned past its function",
                    ),
                });
                Err(Diagnostics {
                    files: self.named_sources(),
                    items: sorted(items),
                })
            }
        }
    }
}

impl Program {
    /// Returns the records of the frozen values, as one record.
    pub fn record(&self) -> &Record {
        &self.record
    }

    /// Returns a handle to the function at `address`, or fails if no function
    /// has it, two entry files name different functions with it, or its
    /// signature is not `(A) -> R`.
    ///
    /// An address is `decide` for a top-level function of an entry file, and
    /// `rules.decide` for a function of a module reached through an import
    /// alias of an entry file. The signature matches nominally: `Event`
    /// matches only the type the host declares, and never a type of the same
    /// name that the program declares.
    ///
    /// # Errors
    ///
    /// Returns a [`LookupError`] that names the address.
    pub fn function<A: Arguments, R: StavType>(
        &self,
        address: &str,
    ) -> Result<Function<'_, A, R>, LookupError> {
        let checked = &self.checked;
        let global = find_function(checked, address)?;
        let GlobalKind::Fn(sig) = &checked.globals[global.index()].kind else {
            return Err(LookupError::NotFound {
                address: address.to_owned(),
            });
        };
        if !sig.type_params.is_empty() {
            return Err(LookupError::Generic {
                address: address.to_owned(),
            });
        }
        let params: Vec<TypeId> = sig.params.iter().map(|param| param.ty).collect();
        let ret = sig.ret;
        if type_contains_opaque(checked, ret) {
            return Err(LookupError::ReturnsCapability {
                address: address.to_owned(),
            });
        }
        let found = declared_signature(checked, &params, ret);
        let expected = Signature::of(
            <A as sealed::Arguments>::types()
                .into_iter()
                .map(Param::of_stav)
                .collect(),
            Param::of_stav(R::ty()),
        );
        if expected.body.returns.contains_opaque() {
            return Err(LookupError::ReturnsCapability {
                address: address.to_owned(),
            });
        }
        let args = <A as sealed::Arguments>::types();
        let fits = args.len() == params.len()
            && args
                .iter()
                .zip(&params)
                .all(|(stav, declared)| matches(checked, *declared, stav))
            && matches(checked, ret, &R::ty());
        if !fits {
            return Err(LookupError::Mismatch {
                address: address.to_owned(),
                expected,
                found,
            });
        }
        Ok(Function {
            program: self,
            global,
            address: address.to_owned(),
            params,
            ret,
            marker: PhantomData,
        })
    }

    /// Returns a dynamic handle to the function at `address`, or fails if no
    /// function has it, two entry files name different functions with it, or
    /// its signature does not satisfy `expect`.
    ///
    /// A dynamic handle serves a parameter the host has no Rust type for: the
    /// function's declared type stands, and the call takes a [`Value`]
    /// checked against it. Every parameter and the result that `expect`
    /// leaves [`Param::Dynamic`] accept whatever the function declares, and a
    /// parameter or result of another type fails the lookup, so a function
    /// whose signature changed fails when the host loads it rather than on
    /// the first call.
    ///
    /// # Errors
    ///
    /// Returns a [`LookupError`] that names the address.
    pub fn function_dyn(
        &self,
        address: &str,
        expect: &Signature,
    ) -> Result<FunctionDyn<'_>, LookupError> {
        let checked = &self.checked;
        let global = find_function(checked, address)?;
        let GlobalKind::Fn(sig) = &checked.globals[global.index()].kind else {
            return Err(LookupError::NotFound {
                address: address.to_owned(),
            });
        };
        callable(checked, sig, address)?;
        let params: Vec<(String, TypeId)> = sig
            .params
            .iter()
            .map(|param| (param.name.clone(), param.ty))
            .collect();
        let ret = sig.ret;
        let declared: Vec<TypeId> = params.iter().map(|(_, ty)| *ty).collect();
        let found = declared_signature(checked, &declared, ret);
        if expect.body.returns.contains_opaque() {
            return Err(LookupError::ReturnsCapability {
                address: address.to_owned(),
            });
        }
        let fits = expect.body.params.len() == params.len()
            && expect
                .body
                .params
                .iter()
                .zip(&params)
                .all(|(param, (_, declared))| param.fits(checked, *declared))
            && expect.body.returns.fits(checked, ret);
        if !fits {
            return Err(LookupError::Mismatch {
                address: address.to_owned(),
                expected: expect.clone(),
                found,
            });
        }
        Ok(FunctionDyn {
            program: self,
            global,
            address: address.to_owned(),
            params,
            added: false,
        })
    }

    /// Calls the function `global` that an expression is checked as, with
    /// `params`, which are its own.
    pub(crate) fn call_added(
        &self,
        global: GlobalId,
        params: &[(String, TypeId)],
        opts: &CallOptions<'_>,
        args: Vec<Arg>,
    ) -> Result<Value, Diagnostics> {
        let function = FunctionDyn {
            program: self,
            global,
            address: self.checked.globals[global.index()].name.clone(),
            params: params.to_vec(),
            added: true,
        };
        function.call(opts, args)
    }

    /// Evaluates the top-level bindings a call reads and then calls `global`
    /// with `values`, returning its raw result.
    ///
    /// # Errors
    ///
    /// Returns the diagnostics that stopped the call, with the record of what
    /// it read before it stopped.
    fn invoke(
        &self,
        eval: &mut Eval<'_>,
        global: GlobalId,
        mut values: Vec<Val>,
        at: SourceSpan,
    ) -> Result<Val, CallError> {
        if let Err(stop) = eval.globals_in_order(false) {
            return Err(self.stopped(eval, stop));
        }
        let result = eval.call_from_host(global, &values, at);
        values.clear();
        eval.tables.args = values;
        result.map_err(|stop| self.stopped(eval, stop))
    }

    /// Checks the cancellation token once more before a call reports success,
    /// and returns the record of what it read.
    fn finish(&self, eval: &mut Eval<'_>, at: SourceSpan) -> Result<Record, CallError> {
        if let Err(stop) = eval.check_cancelled(at) {
            return Err(self.stopped(eval, stop));
        }
        Ok(eval.take_record())
    }

    /// Returns the failure of a call that stopped, with the errors that did
    /// not stop it and the record of what it read.
    fn stopped(&self, eval: &mut Eval<'_>, stop: Stop) -> CallError {
        let record = eval.take_record();
        let mut items = std::mem::take(&mut eval.tables.errors);
        if let Stop::Stop(stop) = stop {
            items.push(*stop);
        }
        CallError {
            diagnostics: Diagnostics {
                files: self.checked.named_sources(),
                items: sorted(items),
            },
            record,
        }
    }
}

impl<A, R> fmt::Debug for Function<'_, A, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Function")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

impl<A: Arguments, R: StavType> Function<'_, A, R> {
    /// Returns the declared types of the parameters, rendered without their
    /// refinements: a struct or a sum by its name, and a collection with its
    /// arguments.
    pub fn params(&self) -> Vec<String> {
        self.params
            .iter()
            .map(|ty| self.program.checked.types.render_plain(*ty))
            .collect()
    }

    /// Calls the function with `args`, under `opts`.
    ///
    /// # Errors
    ///
    /// Returns `E0618` when an argument does not fit its parameter's type or
    /// the result does not fit the Rust type of the handle, and the errors of
    /// the evaluation.
    pub fn call(&self, opts: &CallOptions<'_>, args: A) -> Result<R, Diagnostics> {
        self.call_recorded(opts, args)
            .map(|(value, _)| value)
            .map_err(|error| error.diagnostics)
    }

    /// Calls the function with `args`, under `opts`, and returns the result
    /// with the record of what the call depended on.
    ///
    /// # Errors
    ///
    /// Returns a [`CallError`] that carries the same diagnostics as [`call`]
    /// and the record of what the call read before it failed.
    ///
    /// [`call`]: Function::call
    pub fn call_recorded(&self, opts: &CallOptions<'_>, args: A) -> Result<(R, Record), CallError> {
        let checked = &self.program.checked;
        let global = &checked.globals[self.global.index()];
        let at = SourceSpan {
            file: global.file,
            span: global.span,
        };
        let files = || checked.named_sources();
        let mut eval = Eval::of_call(self.program, *opts);
        let mut inputs = sealed::Inputs {
            values: std::mem::take(&mut eval.tables.args),
            eval: &mut eval,
            function: self,
            at,
        };
        if self
            .params
            .iter()
            .any(|ty| inputs.eval.checks_typed_storage(*ty))
        {
            args.write_checked(&mut inputs)?;
        } else {
            let wanted = args
                .to_host()
                .map_err(|reason| inputs.error(reason.into()))?;
            for value in wanted {
                inputs.accept(value)?;
            }
        }
        let values = inputs.values;
        let raw = self.program.invoke(&mut eval, self.global, values, at)?;
        let value = match eval.host_result(self.ret, &raw, at) {
            Ok(HostValue::Data(value)) => value,
            Ok(HostValue::Capability(_)) => {
                return Err(CallError {
                    diagnostics: self.result_error(&files(), "it is a capability", at),
                    record: eval.take_record(),
                });
            }
            Err(Failure::Mismatch(reason)) => {
                return Err(CallError {
                    diagnostics: self.result_error(&files(), &reason, at),
                    record: eval.take_record(),
                });
            }
            Err(Failure::Stopped(stop)) => {
                let items = match stop {
                    Stop::Stop(stop) => vec![*stop],
                    Stop::Return(_) => Vec::new(),
                };
                return Err(CallError {
                    diagnostics: Diagnostics {
                        files: files(),
                        items,
                    },
                    record: eval.take_record(),
                });
            }
        };
        let record = self.program.finish(&mut eval, at)?;
        eval.retire();
        match R::from_stav(HostValue::Data(value)) {
            Ok(value) => Ok((value, record)),
            Err(reason) => Err(CallError {
                diagnostics: self.result_error(
                    &files(),
                    &format!("it does not fit the Rust type of the handle: {reason}"),
                    at,
                ),
                record,
            }),
        }
    }

    /// Returns the `E0618` a call stops with when an argument does not fit.
    fn argument_error(&self, files: &[NamedSource], reason: &str, at: SourceSpan) -> Diagnostics {
        Diagnostics {
            files: files.to_vec(),
            items: vec![FileDiagnostic {
                file: Some(at.file),
                diagnostic: Diagnostic::error(
                    "E0618",
                    at.span,
                    format!("an argument of `{}` does not fit: {reason}", self.address),
                ),
            }],
        }
    }

    /// Returns the `E0618` a call stops with when the result does not fit the
    /// Rust type of the handle.
    fn result_error(&self, files: &[NamedSource], reason: &str, at: SourceSpan) -> Diagnostics {
        Diagnostics {
            files: files.to_vec(),
            items: vec![FileDiagnostic {
                file: Some(at.file),
                diagnostic: Diagnostic::error(
                    "E0618",
                    at.span,
                    format!(
                        "the result of `{}` cannot be handed to the host: {reason}",
                        self.address
                    ),
                ),
            }],
        }
    }
}

/// A dynamic handle to one function of a [`Program`].
///
/// A host uses it when it has no Rust type for a parameter, such as the
/// settings an editor passes to a plugin. The contract is checked once, at
/// [`Program::function_dyn`], and each argument is checked against its
/// parameter's type before the call evaluates anything.
pub struct FunctionDyn<'p> {
    program: &'p Program,
    global: GlobalId,
    address: String,
    params: Vec<(String, TypeId)>,
    /// Whether this is an expression that a host added.
    added: bool,
}

/// One argument of a dynamic call: a value, or a capability.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Arg {
    /// A data value, checked against the parameter's type.
    Value(Value),
    /// A capability of an opaque type, which only a parameter typed
    /// [`Param::capability`] takes.
    Capability(Capability<dyn std::any::Any + Send + Sync>),
}

impl<T: std::any::Any + Send + Sync> From<Capability<T>> for Arg {
    fn from(capability: Capability<T>) -> Self {
        Self::Capability(capability.erase())
    }
}

impl fmt::Debug for FunctionDyn<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FunctionDyn")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

impl FunctionDyn<'_> {
    /// Returns the declared types of the parameters, rendered without their
    /// refinements: a struct or a sum by its name, and a collection with its
    /// arguments.
    pub fn params(&self) -> Vec<String> {
        self.params
            .iter()
            .map(|(_, ty)| self.program.checked.types.render_plain(*ty))
            .collect()
    }

    /// Calls the function with `args`, under `opts`.
    ///
    /// # Errors
    ///
    /// Returns `E0824` when an argument does not fit its parameter's type,
    /// and the errors of the evaluation. For parameters that explicitly
    /// contain `Bytes`, a resource limit can stop validation before it reaches
    /// a mismatch inside a collection.
    pub fn call(&self, opts: &CallOptions<'_>, args: Vec<Arg>) -> Result<Value, Diagnostics> {
        self.call_recorded(opts, args)
            .map(|(value, _)| value)
            .map_err(|error| error.diagnostics)
    }

    /// Calls the function with `args`, under `opts`, and returns the result
    /// with the record of what the call depended on.
    ///
    /// # Errors
    ///
    /// Returns a [`CallError`] that carries the same diagnostics as [`call`]
    /// and the record of what the call read before it failed.
    ///
    /// [`call`]: FunctionDyn::call
    pub fn call_recorded(
        &self,
        opts: &CallOptions<'_>,
        args: Vec<Arg>,
    ) -> Result<(Value, Record), CallError> {
        let checked = &self.program.checked;
        let global = &checked.globals[self.global.index()];
        let at = SourceSpan {
            file: global.file,
            span: global.span,
        };
        let files = || checked.named_sources();
        if args.len() != self.params.len() {
            return Err(CallError {
                diagnostics: Diagnostics {
                    files: files(),
                    items: vec![FileDiagnostic {
                        file: Some(at.file),
                        diagnostic: Diagnostic::error(
                            "E0824",
                            at.span,
                            format!(
                                "the call of `{}` has {} arguments, but the function takes {}",
                                self.address,
                                args.len(),
                                self.params.len()
                            ),
                        ),
                    }],
                },
                record: Record::default(),
            });
        }
        let mut eval = Eval::of_call(self.program, *opts);
        // The check of a whole argument finds the best error, and bounds the
        // cost of bytes. All other arguments that convert pass it too.
        let first = self
            .params
            .iter()
            .any(|(_, ty)| eval.may_hold_bytes(*ty, false));
        let validated = |eval: &mut Eval<'_>| {
            self.validate_arguments(eval, &args, at)
                .map_err(|diagnostics| CallError {
                    diagnostics,
                    record: eval.take_record(),
                })
        };
        if first {
            validated(&mut eval)?;
        }
        let values = match self.convert_arguments(&mut eval, &args, at) {
            Err(error) if !first => {
                validated(&mut Eval::of_call(self.program, *opts))?;
                return Err(error);
            }
            result => result?,
        };
        let raw = self.program.invoke(&mut eval, self.global, values, at)?;
        // The result is the value the language produces: each struct field
        // under its key, and no hidden field.
        eval.charge_copy(&raw, at)
            .map_err(|stop| self.program.stopped(&mut eval, stop))?;
        let value = raw.to_value(&checked.types, &checked.spec.import_roots);
        let record = self.program.finish(&mut eval, at)?;
        eval.retire();
        Ok((value, record))
    }

    /// Converts the arguments and checks their refinements, one after the
    /// other.
    fn convert_arguments(
        &self,
        eval: &mut Eval<'_>,
        args: &[Arg],
        at: SourceSpan,
    ) -> Result<Vec<Val>, CallError> {
        let checked = &self.program.checked;
        let files = || checked.named_sources();
        let stopped = |eval: &mut Eval<'_>, stop: Stop| CallError {
            diagnostics: Diagnostics {
                files: files(),
                items: match stop {
                    Stop::Stop(stop) => vec![*stop],
                    Stop::Return(_) => Vec::new(),
                },
            },
            record: eval.take_record(),
        };
        let mut values = std::mem::take(&mut eval.tables.args);
        for ((name, ty), arg) in self.params.iter().zip(args) {
            let converted = match arg {
                Arg::Value(value) => eval.host_argument(*ty, value, at),
                Arg::Capability(capability) if self.takes(*ty, capability) => {
                    Ok(Val::Capability(capability.clone()))
                }
                Arg::Capability(_) => Err(Failure::Mismatch("a capability".to_owned())),
            };
            let value = match converted {
                Ok(value) => value,
                Err(Failure::Mismatch(reason)) => {
                    return Err(CallError {
                        diagnostics: self.argument_error(&files(), &reason, at),
                        record: eval.take_record(),
                    });
                }
                Err(Failure::Stopped(stop)) => {
                    return Err(stopped(eval, self.violated(name, *ty, stop, at)));
                }
            };
            if let Err(stop) = eval.refine(*ty, &value, at) {
                return Err(stopped(eval, self.violated(name, *ty, stop, at)));
            }
            values.push(value);
        }
        Ok(values)
    }

    /// Names the parameter in the error of an argument of an expression that
    /// violates its type. An argument has no place in the text of the
    /// expression, while that of a function is shown at its declaration.
    fn violated(&self, name: &str, ty: TypeId, mut stop: Stop, at: SourceSpan) -> Stop {
        if self.added
            && let Stop::Stop(error) = &mut stop
            && matches!(error.diagnostic.code, "E0803" | "E0806")
            && (error.file, error.diagnostic.span) == (Some(at.file), at.span)
        {
            let found = &mut error.diagnostic;
            let own = |label: &Label| (label.file, label.span) == (Some(at.file), at.span);
            let detail = found.labels.iter().find(|label| own(label));
            let detail = detail.map_or(&found.message, |label| &label.message);
            found.message = self.unfit(name, ty, detail);
            found.code = "E0824";
        }
        stop
    }

    /// Returns the message for an argument that does not fit for `detail`.
    fn unfit(&self, name: &str, ty: TypeId, detail: &str) -> String {
        let shown = self.program.checked.types.show_plain(ty);
        format!(
            "the value for the parameter `{name}` of `{}` does not fit `{shown}`: {detail}",
            self.address
        )
    }

    /// Returns whether a parameter of the type `ty` takes this capability.
    fn takes(&self, ty: TypeId, capability: &Capability<dyn std::any::Any + Send + Sync>) -> bool {
        let types = &self.program.checked.types;
        match types.get(types.peel(ty)) {
            Type::Opaque(opaque) => types.opaque(*opaque).rust == Some(capability.type_id()),
            _ => false,
        }
    }

    /// Checks whether every argument fits its parameter, before any is
    /// converted.
    fn validate_arguments(
        &self,
        eval: &Eval<'_>,
        args: &[Arg],
        at: SourceSpan,
    ) -> Result<(), Diagnostics> {
        let checked = &self.program.checked;
        let files = || checked.named_sources();
        // Byte-bearing parameters share a noncharging storage check. Other
        // parameters retain mismatch precedence even with an exhausted budget.
        let mut storage = eval.argument_storage_check(at);
        for ((name, ty), arg) in self.params.iter().zip(args) {
            match arg {
                Arg::Value(value) => {
                    let fits = if eval.may_hold_bytes(*ty, false) {
                        eval.fits_with_storage(*ty, value, at, &mut storage)
                    } else {
                        eval.fits(*ty, value, at, Input::Host)
                    };
                    fits.map_err(|failure| self.fits_error(&files(), name, *ty, failure, at))?;
                }
                Arg::Capability(capability) => {
                    let Type::Opaque(opaque) = checked.types.get(checked.types.peel(*ty)).clone()
                    else {
                        return Err(self.fits_error(
                            &files(),
                            name,
                            *ty,
                            Failure::Mismatch(
                                "the parameter is not an opaque type, so it takes a value"
                                    .to_owned(),
                            ),
                            at,
                        ));
                    };
                    if checked.types.opaque(opaque).rust != Some(capability.type_id()) {
                        return Err(self.fits_error(
                            &files(),
                            name,
                            *ty,
                            Failure::Mismatch(
                                "the capability is of another opaque type".to_owned(),
                            ),
                            at,
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Returns the `E0824` a call stops with when an argument does not fit.
    fn fits_error(
        &self,
        files: &[NamedSource],
        name: &str,
        ty: TypeId,
        failure: Failure,
        at: SourceSpan,
    ) -> Diagnostics {
        let detail = match failure {
            Failure::Mismatch(detail) => detail,
            Failure::Stopped(stop) => {
                let items = match stop {
                    Stop::Stop(stop) => vec![*stop],
                    Stop::Return(_) => Vec::new(),
                };
                return Diagnostics {
                    files: files.to_vec(),
                    items,
                };
            }
        };
        let message = self.unfit(name, ty, &detail);
        Diagnostics {
            files: files.to_vec(),
            items: vec![FileDiagnostic {
                file: Some(at.file),
                diagnostic: Diagnostic::error("E0824", at.span, message),
            }],
        }
    }

    /// Returns the `E0618` a call stops with when an argument cannot be
    /// converted although it fits, as for a symbol whose text does not parse.
    fn argument_error(&self, files: &[NamedSource], reason: &str, at: SourceSpan) -> Diagnostics {
        Diagnostics {
            files: files.to_vec(),
            items: vec![FileDiagnostic {
                file: Some(at.file),
                diagnostic: Diagnostic::error(
                    "E0618",
                    at.span,
                    format!("an argument of `{}` does not fit: {reason}", self.address),
                ),
            }],
        }
    }
}

/// Returns the reason why no dynamic handle can call the function at
/// `address`, whatever its parameters are.
pub(crate) fn callable(checked: &Checked, sig: &FnSig, address: &str) -> Result<(), LookupError> {
    let address = || address.to_owned();
    if !sig.type_params.is_empty() {
        return Err(LookupError::Generic { address: address() });
    }
    if type_contains_opaque(checked, sig.ret) {
        return Err(LookupError::ReturnsCapability { address: address() });
    }
    if holds_no_value(checked, sig.ret) {
        return Err(LookupError::ReturnsNoValue { address: address() });
    }
    Ok(())
}

/// Returns the function that `address` names among the entry files.
fn find_function(checked: &Checked, address: &str) -> Result<GlobalId, LookupError> {
    match crate::check::address::find_function(&checked.program, &checked.globals, address) {
        Ok(global) => Ok(global),
        Err(AddressError::NotFound) => Err(LookupError::NotFound {
            address: address.to_owned(),
        }),
        Err(AddressError::Ambiguous) => Err(LookupError::Ambiguous {
            address: address.to_owned(),
        }),
    }
}

/// Returns the declared signature of a function as Stav writes it.
fn declared_signature(checked: &Checked, params: &[TypeId], ret: TypeId) -> Signature {
    Signature::of(
        params
            .iter()
            .map(|ty| Param::declared(checked.types.render_plain(*ty)))
            .collect(),
        Param::declared(checked.types.render_plain(ret)),
    )
}

/// Returns whether the declared type of a function is exactly the Stav type
/// of a Rust type, nominally, with no conversion.
fn matches(checked: &Checked, declared: TypeId, stav: &StavTy) -> bool {
    let types = &checked.types;
    match (types.get(types.peel(declared)), stav) {
        (Type::Bool, StavTy::Bool)
        | (Type::Int, StavTy::Int)
        | (Type::Float, StavTy::Float)
        | (Type::Bytes, StavTy::Bytes)
        | (Type::Str, StavTy::Str)
        | (Type::Data, StavTy::Data) => true,
        (Type::List(item), StavTy::List(stav)) => matches(checked, *item, stav),
        (Type::Set(item), StavTy::Set(stav)) => matches(checked, *item, stav),
        (Type::Option(item), StavTy::Option(stav)) => matches(checked, *item, stav),
        (Type::Map(key, value), StavTy::Map(stav)) => {
            types.peel(*key) == TypeId::STR && matches(checked, *value, stav)
        }
        (Type::Struct(s), StavTy::Nominal { id, .. }) => {
            match declared_struct(checked, Type::Struct(*s)) {
                Some((module, name)) => declared_nominal(checked, *id) == Some((module, name)),
                None => false,
            }
        }
        (Type::Sum(s), StavTy::Nominal { id, .. }) => match declared_struct(checked, Type::Sum(*s))
        {
            Some((module, name)) => declared_nominal(checked, *id) == Some((module, name)),
            None => false,
        },
        (Type::Opaque(o), StavTy::Opaque { id, .. }) => checked.types.opaque(*o).rust == Some(*id),
        _ => false,
    }
}

/// Returns the module and name a Rust type was declared under, as a host
/// registered it.
fn declared_nominal(checked: &Checked, id: RustTypeId) -> Option<(String, String)> {
    checked
        .host_fns
        .declared()
        .iter()
        .find(|decl| decl.id == id)
        .map(|decl| (decl.module.clone(), decl.name.clone()))
}

/// Returns the module a declared struct or sum belongs to and its name, or
/// `None` when a plain file of the program declares it, which never matches
/// a type the host declared.
fn declared_struct(checked: &Checked, ty: Type) -> Option<(String, String)> {
    let (file, name) = match ty {
        Type::Struct(s) => {
            let def = checked.types.structure(s);
            (def.file, def.name.clone())
        }
        Type::Sum(s) => {
            let def = checked.types.sum(s);
            (def.file, def.name.clone())
        }
        _ => None?,
    };
    match &checked.program.file(file).origin {
        Origin::HostModule(path) => Some((path.clone(), name.to_string())),
        _ => None,
    }
}

/// Sorts the diagnostics of a call the way the checker sorts its own.
fn sorted(mut items: Vec<FileDiagnostic>) -> Vec<FileDiagnostic> {
    items.sort_by_key(|d| (d.file, d.diagnostic.span.start, d.diagnostic.span.end));
    items
}

#[cfg(test)]
#[path = "call_tests.rs"]
mod tests;
