//! The call API: a checked program whose top-level bindings are evaluated
//! once, and typed handles to its functions.

use std::any::TypeId as RustTypeId;
use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;

use crate::check::decls::GlobalKind;
use crate::check::load::Origin;
use crate::check::types::{GlobalId, Type, TypeId};
use crate::check::{Checked, FileId};
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic, NamedSource};
use crate::eval::frozen::Frozen;
use crate::eval::input::Failure;
use crate::eval::{Eval, Limits, Stop};
use crate::host_fn::{HostValue, StavTy, StavType};
use crate::record::Record;
use crate::span::SourceSpan;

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
}

/// A call that failed, with the record of what it read before it failed.
#[derive(Debug, Clone)]
pub struct CallError {
    /// The diagnostics that stopped the call.
    pub diagnostics: Diagnostics,
    /// What the call read before it failed.
    pub record: Record,
}

/// The options of one call: the limits, which are deterministic, and a
/// deadline and a cancellation token, which are not.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct CallOptions<'a> {
    /// The limits of the call, and of the evaluation of every top-level
    /// binding it reads.
    pub limits: Limits,
    /// The moment after which the call stops with `E0616`.
    pub deadline: Option<std::time::Instant>,
    /// A token that the host trips from another thread to stop the call with
    /// `E0616`. A host function that blocks polls it through
    /// [`CallCx`](crate::CallCx).
    pub cancel: Option<&'a CancelToken>,
}

/// Stops a call from another thread.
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
    fn flag(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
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
        }
    }
}

impl std::error::Error for LookupError {}

/// A signature, as Stav writes it: the declared types of the parameters and
/// of the result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub(crate) params: Vec<String>,
    pub(crate) returns: String,
}

impl fmt::Display for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Fn({}) -> {}", self.params.join(", "), self.returns)
    }
}

/// The parameters of a typed handle: a tuple of [`StavType`] values.
///
/// It is implemented for tuples of up to twelve elements and is sealed, so a
/// host cannot hand a call a value the checker never saw. A capability
/// parameter arrives with opaque types, which no program can declare yet.
pub trait Arguments: sealed::Arguments {}

mod sealed {
    use crate::host_fn::{HostValue, StavTy};

    /// The parts of [`Arguments`] the call needs.
    pub trait Arguments {
        /// The Stav types of the elements, in order.
        fn types() -> Vec<StavTy>;

        /// The elements as the values a host function receives.
        ///
        /// # Errors
        ///
        /// Returns the reason a value does not fit its Stav type, such as an
        /// `Int` beyond the range of a `u8`.
        fn to_host(self) -> Result<Vec<HostValue>, String>;
    }
}

macro_rules! arguments {
    ($($t:ident),*) => {
        impl<$($t: crate::host_fn::StavType),*> sealed::Arguments for ($($t,)*) {
            fn types() -> Vec<crate::host_fn::StavTy> {
                vec![$($t::ty()),*]
            }

            fn to_host(self) -> Result<Vec<crate::host_fn::HostValue>, String> {
                // The bindings are named after their types, so that the
                // destructuring needs no indices.
                #[allow(non_snake_case, reason = "the bindings are named after the types")]
                let ($($t,)*) = self;
                Ok(vec![$($t.to_stav()?,)*])
            }
        }

        impl<$($t: crate::host_fn::StavType),*> Arguments for ($($t,)*) {}
    };
}

arguments!();
arguments!(A1);
arguments!(A1, A2);
arguments!(A1, A2, A3);
arguments!(A1, A2, A3, A4);
arguments!(A1, A2, A3, A4, A5);
arguments!(A1, A2, A3, A4, A5, A6);
arguments!(A1, A2, A3, A4, A5, A6, A7);
arguments!(A1, A2, A3, A4, A5, A6, A7, A8);
arguments!(A1, A2, A3, A4, A5, A6, A7, A8, A9);
arguments!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10);
arguments!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11);
arguments!(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12);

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
    /// `limits`, and returns the program ready to be called. A call copies a
    /// value into its own evaluation the first time it reads it, and is
    /// charged for the copy under its own limits.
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
    /// Returns the diagnostics of the evaluation of the bindings.
    pub fn prepare(self, limits: &Limits) -> Result<Program, Diagnostics> {
        let rooted = self.root.zip(self.root_ty);
        let (result, errors, frozen, records) = {
            let mut eval = Eval::new(&self, *limits, rooted, None, None);
            let result = eval.globals_in_order(true);
            let (frozen, records) = if result.is_ok() {
                let frozen: BTreeMap<GlobalId, Frozen> = eval
                    .freeze()
                    .into_iter()
                    .filter_map(|(g, value)| Some((g, Frozen::of(&value)?)))
                    .collect();
                let mut records = std::mem::take(&mut eval.records);
                records.retain(|g, _| frozen.contains_key(g));
                (frozen, records)
            } else {
                (BTreeMap::new(), BTreeMap::new())
            };
            (result, eval.errors, frozen, records)
        };
        match result {
            Ok(()) if errors.is_empty() => {
                let mut record = Record::default();
                for g in &self.let_order {
                    if let Some(found) = records.get(g) {
                        record.merge_unique(found);
                    }
                }
                Ok(Program {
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
            Err(Stop(stop)) => {
                let mut items = errors;
                items.push(*stop);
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
        let params: Vec<TypeId> = sig.params.iter().map(|param| param.ty).collect();
        let ret = sig.ret;
        let found = declared_signature(checked, &params, ret);
        let expected = Signature {
            params: <A as sealed::Arguments>::types()
                .iter()
                .map(ToString::to_string)
                .collect(),
            returns: R::ty().to_string(),
        };
        if let StavTy::Opaque { .. } = R::ty() {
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
    /// Returns `E0824` when an argument does not fit its parameter's type,
    /// the errors of the evaluation, and `E0618` when the result does not fit
    /// the Rust type of the handle.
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
        let wanted = match args.to_host() {
            Ok(values) => values,
            Err(reason) => {
                return Err(CallError {
                    diagnostics: self.argument_error(&files(), &reason, at),
                    record: Record::default(),
                });
            }
        };
        let mut eval = Eval::new(
            checked,
            opts.limits,
            checked.root.zip(checked.root_ty),
            opts.deadline,
            opts.cancel.map(CancelToken::flag),
        );
        eval.frozen = Some(&self.program.frozen);
        eval.frozen_records = Some(&self.program.records);
        let mut values = Vec::with_capacity(self.params.len());
        for (index, (ty, value)) in self.params.iter().zip(wanted).enumerate() {
            let HostValue::Data(value) = value else {
                return Err(CallError {
                    diagnostics: self.argument_error(
                        &files(),
                        &format!(
                            "the argument {} is a capability, but the parameter is not an opaque type",
                            index + 1
                        ),
                        at,
                    ),
                    record: eval.take_record(),
                });
            };
            let value = match eval.host_argument(*ty, &value, at) {
                Ok(value) => value,
                Err(Failure::Mismatch(reason)) => {
                    return Err(CallError {
                        diagnostics: self.argument_error(
                            &files(),
                            &format!("argument {}: {reason}", index + 1),
                            at,
                        ),
                        record: eval.take_record(),
                    });
                }
                Err(Failure::Stopped(stop)) => {
                    return Err(CallError {
                        diagnostics: Diagnostics {
                            files: files(),
                            items: vec![*stop.0],
                        },
                        record: eval.take_record(),
                    });
                }
            };
            if let Err(Stop(stop)) = eval.refine(*ty, &value, at) {
                return Err(CallError {
                    diagnostics: Diagnostics {
                        files: files(),
                        items: vec![*stop],
                    },
                    record: eval.take_record(),
                });
            }
            values.push(value);
        }
        if let Err(Stop(stop)) = eval.globals_in_order(false) {
            let record = eval.take_record();
            let mut items = eval.errors;
            items.push(*stop);
            return Err(CallError {
                diagnostics: Diagnostics {
                    files: files(),
                    items: sorted(items),
                },
                record,
            });
        }
        let value = match eval.call_global(self.global, values, at) {
            Ok(value) => value,
            Err(Stop(stop)) => {
                let record = eval.take_record();
                let mut items = eval.errors;
                items.push(*stop);
                return Err(CallError {
                    diagnostics: Diagnostics {
                        files: files(),
                        items: sorted(items),
                    },
                    record,
                });
            }
        };
        let value = match eval.host_result(self.ret, &value, at) {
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
                return Err(CallError {
                    diagnostics: Diagnostics {
                        files: files(),
                        items: vec![*stop.0],
                    },
                    record: eval.take_record(),
                });
            }
        };
        if let Err(Stop(stop)) = eval.check_cancelled(at) {
            let record = eval.take_record();
            let mut items = eval.errors;
            items.push(*stop);
            return Err(CallError {
                diagnostics: Diagnostics {
                    files: files(),
                    items: sorted(items),
                },
                record,
            });
        }
        let record = eval.take_record();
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

/// Returns the function that `address` names among the entry files.
fn find_function(checked: &Checked, address: &str) -> Result<GlobalId, LookupError> {
    let parts: Vec<&str> = address.split('.').collect();
    let mut found: Vec<GlobalId> = Vec::new();
    match parts.as_slice() {
        [name] => {
            for &entry in &checked.program.entries {
                found.extend(function_in(checked, entry, name));
            }
        }
        [alias, name] => {
            // An alias that two entries bind to different modules names no
            // single function, whatever those modules declare.
            let targets: std::collections::BTreeSet<FileId> = checked
                .program
                .entries
                .iter()
                .flat_map(|&entry| checked.program.file(entry).imports.iter())
                .filter(|link| link.alias == *alias)
                .filter_map(|link| link.target)
                .collect();
            if targets.len() > 1 {
                return Err(LookupError::Ambiguous {
                    address: address.to_owned(),
                });
            }
            for target in targets {
                found.extend(function_in(checked, target, name));
            }
        }
        _ => {
            return Err(LookupError::NotFound {
                address: address.to_owned(),
            });
        }
    }
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [] => Err(LookupError::NotFound {
            address: address.to_owned(),
        }),
        [global] => Ok(*global),
        _ => Err(LookupError::Ambiguous {
            address: address.to_owned(),
        }),
    }
}

/// Returns the top-level functions of `file` named `name`.
fn function_in(checked: &Checked, file: FileId, name: &str) -> Vec<GlobalId> {
    checked
        .globals
        .iter()
        .enumerate()
        .filter(|(_, global)| {
            global.file == file && global.name == name && matches!(global.kind, GlobalKind::Fn(_))
        })
        .map(|(index, _)| GlobalId::new(index))
        .collect()
}

/// Returns the declared signature of a function as Stav writes it.
fn declared_signature(checked: &Checked, params: &[TypeId], ret: TypeId) -> Signature {
    Signature {
        params: params
            .iter()
            .map(|ty| checked.types.render_plain(*ty))
            .collect(),
        returns: checked.types.render_plain(ret),
    }
}

/// Returns whether the declared type of a function is exactly the Stav type
/// of a Rust type, nominally, with no conversion.
fn matches(checked: &Checked, declared: TypeId, stav: &StavTy) -> bool {
    let types = &checked.types;
    match (types.get(types.peel(declared)), stav) {
        (Type::Bool, StavTy::Bool)
        | (Type::Int, StavTy::Int)
        | (Type::Float, StavTy::Float)
        | (Type::Str, StavTy::Str)
        | (Type::Data, StavTy::Data) => true,
        (Type::List(item), StavTy::List(stav)) => matches(checked, *item, stav),
        (Type::Set(item), StavTy::Set(stav)) => matches(checked, *item, stav),
        (Type::Option(item), StavTy::Option(stav)) => matches(checked, *item, stav),
        (Type::Map(key, value), StavTy::Map(stav)) => {
            *key == TypeId::STR && matches(checked, *value, stav)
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
        Origin::HostModule(path) => Some((path.clone(), name)),
        _ => None,
    }
}

/// Sorts the diagnostics of a call the way the checker sorts its own.
fn sorted(mut items: Vec<FileDiagnostic>) -> Vec<FileDiagnostic> {
    items.sort_by_key(|d| (d.file, d.diagnostic.span.start, d.diagnostic.span.end));
    items
}
