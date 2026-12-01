# Embedding API sketch

Status: approved on 2026-12-01. The host builder and the registry of host
functions are implemented; nothing else here is.

This note is the public API by which a Rust program gives Stav host functions,
calls the functions of a checked program many times, and hands the program
capabilities: values that stand for exactly the authority it may use. The
signatures are written as they would stand in `crates/stav/src`, with their
documentation, so that the implementation can paste them. The prose after each
block says what is deliberate and what is left open.

The rules the API upholds, in one paragraph. A Stav program has no authority of
its own: it reads no file, clock, environment or network unless the host passes
it a value that does. Every evaluation is bounded by deterministic limits on
steps, memory and depth, and optionally by a deadline and a cancellation token,
which are not deterministic. Host functions and capabilities have Stav types,
so a wrong call fails the check before anything runs. Host functions only read:
a call written in a program may run once, never, or in another order than the
text suggests, so a program that wants something changed returns the change as
a value and the host applies it afterwards.

## Contents

1. [Profiles and roots](#1-profiles-and-roots)
2. [Host modules and functions](#2-host-modules-and-functions)
3. [Calls](#3-calls)
4. [Dynamic handles](#4-dynamic-handles)
5. [Capabilities](#5-capabilities)
6. [Records and cache keys](#6-records-and-cache-keys)
7. [Errors](#7-errors)
8. [The `stav call` command](#8-the-stav-call-command)
9. [Compatibility](#9-compatibility)
10. [Decisions](#10-decisions)

## The three examples the API is built around

```rust
// A host function.
let mut builder = HostBuilder::new(loader);
builder.module("app/text")
    .version("1.3.0")
    .function(
        "slugify",
        HostFn::new(|s: String| Ok(slugify(&s)))
            .cost(|args: &(String,)| args.0.len() as u64),
    );

// A capability.
builder.module("app/fs")
    .opaque::<Dir>("Dir")
    .method(
        "read",
        HostFn::new(|cx: &CallCx, dir: Capability<Dir>, name: String| dir.read_text(cx, &name))
            .deterministic(false),
    );
let host = builder.build()?;   // validates the host once

// A typed handle, checked once, called many times.
let root = RootSpec::library(vec!["rules.stav".into()], import_roots);
let program = stav::check(&host, &root)?.prepare(&limits)?;
let rules = program.function::<(Event,), Verdict>("decide")?;
for event in events {
    let verdict = rules.call(&opts, (event,))?;
}

let load = program.function::<(Capability<Dir>, String), String>("load")?;
let text = load.call(&opts, (Capability::new(dir), "index".to_owned()))?;
```

## 1. Profiles and roots

```rust
/// The profile of a checked root, which decides which constructs the checker
/// accepts.
///
/// Both profiles share the syntax, the types, the merge rules and the built-in
/// functions, and a file written for one is a valid file of the other with the
/// same meaning. [`Profile::Config`] is the configuration language: functions
/// cannot recurse and types cannot be recursive, so every evaluation ends by
/// construction. [`Profile::Script`] allows both, and the depth limit alone
/// stops a runaway call. `Script` is designed and not built yet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Profile {
    #[default]
    Config,
    Script,
}

impl RootSpec {
    /// Returns a library root: a program whose entry files are modules with
    /// declarations, top-level `let` bindings and imports, and which has no
    /// root struct. A library root is called through [`Program`] and has no
    /// configuration value.
    pub fn library(entries: Vec<PathBuf>, import_roots: Vec<ImportRoot>) -> Self;
}

impl Checked {
    /// Returns the profile the [`RootSpec`] named.
    pub fn profile(&self) -> Profile;

    /// Returns whether some file of the program names a host function that is
    /// marked as non-deterministic. When this is `false`, the evaluation of the
    /// whole root depends on nothing outside [`Checked::inputs`].
    pub fn may_be_nondeterministic(&self) -> bool;
}
```

`RootSpec` gains a public field `profile: Profile`, which `RootSpec::new` and
`RootSpec::library` set to `Profile::Config`. `RootSpec` is already
`#[non_exhaustive]`, so the field is additive. The profile is a property of
the checked root, never of a file: each module is checked once per root, under
that root's profile. A construct that only `Script` allows fails a `Config`
root with its ordinary code and a note naming the other profile.

`eval` on a library root fails with `E0710`, saying that a library root has no
value. `prepare` accepts both kinds of root: a configuration root has
functions too, and a host may want to call them.

## 2. Host modules and functions

### Types

```rust
/// A Rust type that stands for a Stav type at the boundary with the host.
///
/// The built-in types implement it: `String` is `Str`, `i64` is `Int`, `f64`
/// is `Float`, `bool` is `Bool`, `Vec<T>` is `List<T>`, `BTreeSet<T>` is
/// `Set<T>`, `BTreeMap<String, T>` is `Map<Str, T>`, `Option<T>` is
/// `Option<T>`, and [`Value`] is `Data`, for a type the program declares
/// itself. [`Capability<T>`] implements it for an opaque type `T`. The other
/// integer and float types are `Int` and `Float` too, and a value that does
/// not fit them is `E0618`.
///
/// A struct or enum of the host implements it with `#[derive(StavType)]`, a
/// macro of the `stav-derive` crate that `stav` re-exports under its `derive`
/// feature. The derive reads the fields and variants of the type as they are
/// written, maps the built-in types above and any type that implements
/// `StavType` itself, and refuses any other with a compile error that names the
/// field. It needs no `serde`. Anything it cannot read, such as a type alias,
/// an instantiated generic type or a newtype, implements the trait by hand.
///
/// The host declares the type to a module with [`ModuleBuilder::ty`], which
/// writes its `struct` or `type` declaration into the module. Structs are
/// nominal and belong to the file that declares them, so this is the only way a
/// Rust type stands for a Stav type, and a host function's signature is
/// correct by construction.
pub trait StavType: Sized + Send + Sync + 'static {
    /// The Stav type, as a structure the checker reads.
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
}

/// A value that crosses the boundary between Stav and the host: data, or a
/// capability.
#[non_exhaustive]
pub enum HostValue {
    Data(Value),
    Capability(Capability<dyn Any + Send + Sync>),
}

/// The Stav type of a Rust type, as a structure.
#[non_exhaustive]
pub enum StavTy {
    Str,
    Int,
    Float,
    Bool,
    Data,
    List(Box<StavTy>),
    Set(Box<StavTy>),
    Map(Box<StavTy>),
    Option(Box<StavTy>),
    Nominal { id: TypeId, name: String, rust_type: String },
    Opaque { id: TypeId, name: String, rust_type: String },
}

/// A failure of the host: one that [`HostBuilder::build`] finds in what was
/// registered, or one that a host function returns to stop the evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostError {
    /// A host function failed. The evaluation reports it as `E0618`, at the
    /// call, with the message. `HostError::from` builds it from a `&str` or a
    /// `String`.
    Message(String),
    /// The module registers two functions, or two types, of one name.
    Duplicate { module: String, name: String },
    /// A function of the module takes or returns a Rust type that no host
    /// module declares.
    UndeclaredType { module: String, function: String, rust_type: String },
    /// The version of the module is empty, longer than 64 characters, or has
    /// a character other than an ASCII graphic one.
    InvalidVersion { module: String, version: String },
    /// The method is registered where no opaque type of its module receives
    /// it: no opaque type was declared before it, or its first parameter is
    /// not a capability of that type.
    NoReceiver { module: String, method: String },
    /// A function, a method or a type is registered under a name that a Stav
    /// program cannot write: not an identifier of the case of its kind, a
    /// reserved word, or the name of a built-in type.
    InvalidName { module: String, name: String },
    /// The module declares a Rust type that is already declared, in this
    /// module or in another. A Rust type stands for one Stav type.
    DuplicateRustType { module: String, rust_type: String },
    /// A module is both a plain entry of `HostBuilder::host_modules` and
    /// built with `HostBuilder::module`, and a program would read the plain
    /// one.
    ModuleTwice { path: String },
}

impl From<&str> for HostError;
impl From<String> for HostError;
```

`StavType` is a safe trait: a wrong implementation gives `E0618` or a type
error, never undefined behaviour. The derive generates the declaration and both
conversions from one field list, so they agree by construction. Serde offers no
reflection to generate a declaration from, and a blanket implementation over
`Serialize` would conflict with the implementations of the built-in types, so
a hand-written implementation stays the general form and the derive the
convenience.

### Registering

```rust
/// What a host function may do while it runs.
///
/// A host function only reads. It must not change anything the program or its
/// user relies on, such as a file, a buffer or a message queue, because a call
/// written in a program may run once, never, or in another order than the
/// text suggests: `&&`, `||`, `??`, `if` and `match` evaluate only what they
/// select, and a contribution that loses the merge is never evaluated. A
/// program that wants something changed returns the change as a value, for
/// example a list of edits, and the host applies it after the call returns.
/// Logging and metrics are allowed, because nothing depends on them.
pub struct CallCx<'a> {/* private */}

impl CallCx<'_> {
    /// Returns whether the host cancelled the call or its deadline passed. A
    /// function that runs for long polls this between steps and returns
    /// [`HostError`] when it is set. A function that blocks delays the
    /// cancellation until it returns.
    pub fn cancelled(&self) -> bool;

    /// Returns the deadline of the call, when the host set one.
    pub fn deadline(&self) -> Option<Instant>;

    /// Records that the function read something outside its arguments, such as
    /// a file, under `name` and with the digest of what it read. The record of
    /// the evaluation or the call lists the read, so a host that caches can
    /// key on the inputs and the reads. A function that records a read is
    /// marked [`HostFn::deterministic`] with `false`.
    pub fn record_input(&self, name: impl Into<String>, digest: Digest);
}

/// The digest of something a host function read: 32 bytes, as SHA-256 gives.
///
/// A host with another algorithm pads or truncates its digest. The type is
/// compared and hashed whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    pub const fn new(bytes: [u8; 32]) -> Self;
    pub const fn as_bytes(&self) -> &[u8; 32];
}

/// A typed Rust function that Stav code calls.
///
/// `HostFn::new` takes a closure `Fn(A1, ..., An) -> Result<R, HostError>`
/// of up to twelve parameters, or one that takes a [`CallCx`] first:
/// `Fn(&CallCx, A1, ..., An) -> Result<R, HostError>`. Each `Ai` is a type
/// that implements [`StavType`] and is received by value. A capability is
/// received as [`Capability<T>`], which implements [`StavType`] for an opaque
/// type `T` the host declares with [`ModuleBuilder::opaque`], and which
/// dereferences to `&T`. `R` implements [`StavType`]. An argument that does
/// not fit its Rust type is `E0618`. A panic inside the function is caught
/// and reported as `E0615`.
///
/// `M` is the signature of the closure, as a `fn` pointer type, which
/// [`HostFn::new`] infers. A host that names a `HostFn` in a type writes it
/// as `HostFn<F, fn(String) -> Result<i64, HostError>>`. A closure whose
/// body returns only an error names its `Ok` and `Err` types, as
/// `Err::<i64, HostError>(..)`.
pub struct HostFn<F, M: 'static> {/* private */}

/// A closure that [`HostFn::new`] takes. It cannot be implemented for
/// anything else.
pub trait HostFunction<M> {}

impl<F, M> HostFn<F, M>
where
    F: HostFunction<M>,
{
    pub fn new(function: F) -> Self;

    /// Marks whether the result depends on nothing but the arguments. The
    /// default is `true`. A function that reads a clock, a file or anything
    /// else outside its arguments is `false`, and every call of it is listed
    /// in the record of the evaluation or call.
    pub fn deterministic(self, yes: bool) -> Self;

    /// Sets the fuel one call charges, computed from the arguments as a tuple
    /// of references `A`. The default is 1 plus the size of the arguments.
    /// The size of every value a function returns is charged to the memory
    /// limit on top.
    pub fn cost(self, cost: impl Fn(&A) -> u64 + Send + Sync + 'static) -> Self;
}

/// Builds a host: the loader, the prelude, the symbol types and the host
/// modules with their functions and opaque types.
///
/// Every method is infallible. [`HostBuilder::build`] validates what was
/// registered, once, and returns a typed [`HostError`] for a mistake of the
/// host. `Host::new` builds a host that registers nothing without a builder.
#[derive(Debug)]
pub struct HostBuilder {
    pub prelude: Vec<Source>,
    pub implicit_parts: Vec<Source>,
    pub symbols: Vec<SymbolType>,
    pub host_modules: Vec<HostModule>,
    pub implicit_refs: Vec<ImplicitRefs>,
    /* private: the loader and the registrations */
}

impl HostBuilder {
    pub fn new(loader: impl Loader + 'static) -> Self;

    /// Validates the registered host and returns it. The validation finds a
    /// duplicate name in a module, a function whose Rust type no host module
    /// declares, a Rust type that two modules declare, an invalid version, a
    /// name a Stav program cannot write, and a method that no opaque type of
    /// its module receives. A host that registers nothing always builds.
    pub fn build(self) -> Result<Host, HostError>;
}

/// Builds a host module: a namespace of Stav declarations, host functions and
/// opaque types, which Stav code imports as `import "app/text" as text`.
pub struct ModuleBuilder<'h> {/* private */}

impl HostBuilder {
    /// Returns the host module of `path`, created if it is not registered
    /// yet. A module registered twice keeps one set of functions and types.
    pub fn module(&mut self, path: impl Into<String>) -> ModuleBuilder<'_>;
}

impl ModuleBuilder<'_> {
    /// Adds Stav source to the module: declarations and top-level `let`
    /// bindings, as a host module has today.
    pub fn source(self, source: impl Into<String>) -> Self;

    /// Sets the version of the module. [`Checked::inputs`] lists the module
    /// under `<path>` with an entry text that covers the version and the
    /// signatures of its functions, so a cache keyed on the inputs misses when
    /// the host ships a new version. A host that changes what a function
    /// computes without changing its signature changes the version. The
    /// version is non-empty, at most 64 ASCII graphic characters, and anything
    /// else is refused by [`HostBuilder::build`].
    pub fn version(self, version: impl Into<String>) -> Self;

    /// Declares `T` to the module, with its declaration.
    pub fn ty<T: StavType>(self) -> Self;

    /// Declares the opaque type `name` for the Rust type `T`. See
    /// [Capabilities](#5-capabilities).
    pub fn opaque<T: Send + Sync + 'static>(self, name: impl Into<String>) -> Self;

    /// Registers `function` under `name`.
    pub fn function<F, M>(self, name: impl Into<String>, function: HostFn<F, M>) -> Self
    where
        F: HostFunction<M>;

    /// Registers `function` as the method `name` of the last opaque type
    /// declared with [`ModuleBuilder::opaque`]. Its first parameter is the
    /// receiver, a [`Capability<T>`] of that type. A method that follows no
    /// opaque type, or whose first parameter is of another type, is refused
    /// by [`HostBuilder::build`].
    pub fn method<F, M>(self, name: impl Into<String>, function: HostFn<F, M>) -> Self
    where
        F: HostFunction<M>;
}
```

The closure of a host function is `Fn + Send + Sync + 'static`, and every
registered value is owned, so a checked program can be shared between threads.

A closure takes `CallCx` as its first parameter only when it polls it (§5),
and omits it otherwise, so that a function which needs no call context has no
unused parameter. The two forms are one trait, `HostFunction<M>`, whose `M` is
the signature of the closure as a `fn` pointer type. Rust needs that marker:
without it, the implementations for a closure of one parameter that takes a
`CallCx` and for a closure of one Stav parameter would overlap in its eyes, and
it rejects them as conflicting. `HostFn::new` infers `M`, and only a host that
names a `HostFn` in a type writes it.

Registration never fails and never panics. A mistake in a host is a duplicate
function or type name in a module, a function whose Rust type no host module
declares, a Rust type that is declared twice, an invalid version, a name a
Stav program cannot write, a method with no opaque type before it, or a module
that is both a plain entry of `host_modules` and built with `module`. A name
that cannot be written is one the lexer does not read as a single identifier
of the case of its kind, lowercase for a function or a method and uppercase
for a type, or that is a reserved word or, for a type, the name of a built-in
type.
`HostBuilder::build` finds each of them once, before any check, and returns it
as a [`HostError`] variant that names the module and the Rust type. A host
mistake has no error code: [`check`] sees only a built host.

`Host` keeps its public fields and `Host::new`, so a host that registers no
function sees no change except that `Host` has a private field and can no
longer be built with a struct literal, and `host_modules` keeps holding the
plain source of a module. A module built with `module(...)` becomes one entry of
`host_modules` of the built host, whose source is what `source` and `ty` gave
it, in the order they were given, with a blank line between the pieces.

## 3. Calls

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    pub steps: u64,
    pub value_bytes: u64,
    pub string_bytes: u64,
    pub collection_len: u64,
    /// The deepest nesting of calls and of values. The default is 1000. Below
    /// it the evaluator never overflows the native stack, whatever the stack
    /// size of the host's thread. `E0617` reports a value or a call that goes
    /// deeper.
    pub depth: u32,
}

/// The options of one call: the limits, which are deterministic, and a
/// deadline and a cancellation token, which are not. They live here so that
/// [`Limits`] stays `Copy` and stays a valid part of a cache key.
#[derive(Debug, Clone, Copy)]
pub struct CallOptions<'a> {
    pub limits: Limits,
    pub deadline: Option<Instant>,
    pub cancel: Option<&'a CancelToken>,
}

/// Stops a call from another thread.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(/* shared flag */);

impl CancelToken {
    pub fn new() -> Self;
    pub fn cancel(&self);
    pub fn is_cancelled(&self) -> bool;
}

/// A checked program whose top-level bindings are evaluated and frozen, ready
/// to be called from any number of threads.
pub struct Program {/* private, owned, Send + Sync */}

impl Checked {
    /// Evaluates every top-level `let` of every module, once and under
    /// `limits`, and returns the program with those values frozen. A binding
    /// whose value holds a function or a part has no frozen value: each call
    /// that reads it evaluates it under the call's own limits. An error in a
    /// top-level binding that `prepare` evaluates is reported here, never in a
    /// later call; a binding that reads the root's `self` is left to a
    /// selected evaluation of the root.
    pub fn prepare(self, limits: &Limits) -> Result<Program, Diagnostics>;
}

impl Program {
    pub fn profile(&self) -> Profile;

    /// The union of the records of the frozen values: the non-deterministic
    /// calls and the reads their evaluation made.
    pub fn record(&self) -> &Record;

    /// Returns a typed handle to the function at `address`, or fails. The
    /// lookup checks once that the function exists and that its signature is
    /// `(A) -> R`, nominally: `Event` matches only the type its host module
    /// declares. A generic function has no handle.
    pub fn function<A: Arguments, R: StavType>(&self, address: &str) -> Result<Function<'_, A, R>, LookupError>;

    /// Returns a dynamic handle, for a parameter the host has no Rust type
    /// for. See [Dynamic handles](#4-dynamic-handles).
    pub fn function_dyn(&self, address: &str, expect: &Signature) -> Result<FunctionDyn<'_>, LookupError>;
}

/// The parameters of a typed handle: a tuple of [`StavType`] values, with
/// [`Capability<T>`] where the function takes an opaque type.
pub trait Arguments: Send + Sync + 'static {/* sealed */}

/// A typed handle to one function of a [`Program`].
pub struct Function<'p, A, R> {/* private */}

impl<A: Arguments, R: StavType> Function<'_, A, R> {
    /// The declared types of the parameters, as Stav writes them.
    pub fn params(&self) -> Vec<String>;

    /// Calls the function with `args`, under `opts`. Every call is independent
    /// and shares nothing with another call. A call that reads a frozen value
    /// copies it once and is charged for the copy, so the same call is charged
    /// the same whatever ran before it and on whichever thread.
    pub fn call(&self, opts: &CallOptions<'_>, args: A) -> Result<R, Diagnostics>;

    /// Calls the function and returns its record with the result, and with
    /// the error, so that a host never caches a failure that a
    /// non-deterministic read caused.
    pub fn call_recorded(&self, opts: &CallOptions<'_>, args: A) -> Result<(R, Record), CallError>;
}

/// A failed call, with the record of what the call read before it failed.
#[derive(Debug, Clone)]
pub struct CallError {
    pub diagnostics: Diagnostics,
    pub record: Record,
}

/// Why a lookup found no usable function. Every variant names the address in
/// its `Display`, and a mismatch shows the declared signature beside the
/// expected one.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum LookupError {
    /// No function has the address.
    NotFound,
    /// The address names two functions.
    Ambiguous,
    /// The function is generic, and a handle names no type arguments.
    Generic,
    /// The Rust types of the handle are not the declared signature.
    Mismatch { expected: Signature, found: Signature },
    /// The result type contains an opaque type, and a capability never leaves
    /// the call.
    ReturnsCapability,
    /// The result is a function or a part, which no value holds.
    ReturnsNoValue,
}
```

`prepare` takes [`Checked`] by value: the lowered, owned form of the program
replaces it, and a tool that only checks keeps the `Checked` it has.

An address is `decide` for a top-level function of an entry file, and
`rules.decide` for a function of a module reached through an import alias of an
entry file. An address that names no function, or two, fails the lookup. When
a module is imported under several aliases, the first entry file in root order
gives the function its canonical address.

`Arguments` is implemented for tuples of up to twelve elements, each of
[`StavType`] or `Capability<T>`, and is sealed.

## 4. Dynamic handles

A host does not always have a Rust type for a parameter. An editor passes each
plugin the settings the user wrote for it, as a `Data` value whose struct the
plugin declares and the editor never sees.

```rust
/// The contract a host expects of a function it calls dynamically.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signature {/* private */}

/// One parameter of a [`Signature`].
///
/// Its kinds are private: the Stav type of a Rust type, a capability of an
/// opaque type, and a type of the program itself, which only the program's
/// own signatures use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param(/* private */);

impl Param {
    /// Any type the function declares.
    pub const Dynamic: Self;
}

impl Param {
    /// The parameter has the Stav type of `T`.
    pub fn of<T: StavType>() -> Self;

    /// The parameter is a capability of the opaque type `T`.
    pub fn capability<T: Send + Sync + 'static>() -> Self;
}

impl Signature {
    pub fn new() -> Self;
    pub fn param(self, param: Param) -> Self;
    pub fn returns(self, param: Param) -> Self;
}

/// A handle to one function whose contract was checked at the lookup.
pub struct FunctionDyn<'p> {/* private */}

/// One argument of a dynamic call: a value, or a capability.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Arg {
    Value(Value),
    Capability(Capability<dyn Any + Send + Sync>),
}

impl<T: Any + Send + Sync> From<Capability<T>> for Arg;

impl FunctionDyn<'_> {
    /// The declared types of the parameters, as Stav writes them, for display.
    pub fn params(&self) -> Vec<String>;

    /// Calls the function. Each argument is checked against its parameter's
    /// type before the evaluation starts, and a value that does not fit is
    /// `E0824`, naming the parameter and the first path where the value
    /// differs.
    pub fn call(&self, opts: &CallOptions<'_>, args: Vec<Arg>) -> Result<Value, Diagnostics>;

    pub fn call_recorded(&self, opts: &CallOptions<'_>, args: Vec<Arg>) -> Result<(Value, Record), CallError>;
}
```

`function_dyn` checks the contract at the lookup: the arity, every parameter
the host typed with `Param::of`, and the result. `Param::Dynamic` accepts the
function's declared type, whatever it is. A mismatch fails at the lookup with
the function's actual signature, so a plugin whose signature changed fails when
the host loads it, not on its first call.

A handle, typed or dynamic, over a function whose result type contains an
opaque type is refused at the lookup with [`LookupError::ReturnsCapability`],
because a capability never leaves the call that received it. Inside the
program, functions pass capabilities to each other freely. A dynamic handle
over a function that returns a function or a part is refused with
[`LookupError::ReturnsNoValue`], because a value holds neither.

The result of a dynamic call is the value the language produces, the same
`Value` that `Evaluated::value` gives: each struct field under its key, and no
hidden field. The arguments of a call are host-shaped data, so a struct
argument names its fields as the source names them.

## 5. Capabilities

```rust
/// An opaque value the host hands to a call: the authority to do one thing,
/// such as reading below one directory.
///
/// Stav code can receive a capability and pass it on, and can never create
/// one. Its type is opaque: it has no fields, no literal and no conversion.
/// It cannot be stored in a struct field or a sum payload, compared, or turned
/// into `Data`, exactly as a function cannot. It can be a parameter, a result,
/// a `let` binding, a list element and a lambda capture. So a capability never
/// reaches a rendered value and never outlives the call that received it, and
/// both are checked before anything runs.
///
/// Stav keeps no list of capabilities. Every one is defined by its host.
pub struct Capability<T: ?Sized>(/* shared, owned */);

impl<T: Send + Sync + 'static> Capability<T> {
    pub fn new(value: T) -> Self;
}
```

For a value `a` of an opaque type that module `M` declares, `a.m(args)` calls
the method `m` that `M` registers for it, with `a` as the first argument,
which the Rust closure receives as `Capability<T>`, dereferencing to `&T`.
A method that `M` does not register
is `E0302`, with suggestions from the type's methods. A method is a host
function in every other respect.

A host narrows a capability on its own side: a `Dir` limited to one
subdirectory or to reading is another `Dir` value the host constructs, and
Stav sees one type either way.

The closure receives a `Capability<T>` by value, which dereferences to `&T`
and never to `&mut T`. A host function only reads, and a type that needs
interior state uses a lock or an atomic inside `T`. The closure cannot take
`&T` itself: Rust infers the parameter types of a closure from one
implementation per arity only when every parameter is a type of its own, and
`&T` is a type constructor over a lifetime.

## 6. Records and cache keys

```rust
/// What an evaluation or a call depended on beyond the program's inputs and
/// its arguments.
///
/// An empty record means that the result depends on nothing else, and can be
/// cached under [`Checked::inputs`] and the arguments. A record is returned
/// with a failure too, so a failure that a non-deterministic read caused is
/// never cached.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {/* private */}

/// A call of a host function marked as non-deterministic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The function's canonical address: its module path and name, such as
    /// `app/text.slugify`.
    pub function: String,
    /// The call in the program.
    pub at: SourceSpan,
}

/// Something a host function read outside its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub name: String,
    pub digest: Digest,
}

impl Record {
    /// The non-deterministic calls, in the order the evaluation made them.
    pub fn calls(&self) -> &[Call];

    /// The reads, in the order the evaluation made them, with duplicates.
    pub fn inputs(&self) -> &[Input];
}

impl Evaluated {
    /// The record of the whole evaluation.
    pub fn record(&self) -> &Record;
}
```

`Program::record()` is the union of the records of the frozen values, and the
record of a call lists the calls and reads it made itself and the records of
the frozen values it read. A call that reads none of them has an empty record.

## 7. Errors

| Code | Reported when |
|---|---|
| `E0615` | a host function panicked |
| `E0616` | the deadline passed, or the host cancelled the call |
| `E0617` | a call or a value nested deeper than `Limits::depth` |
| `E0618` | a host function returned a `HostError`, or a value crossing the boundary does not fit its Rust or Stav integer type |
| `E0824` | an argument passed as a `Value` does not fit its parameter's type |
| `E0825` | a persisted continuation no longer names a function of the expected type |

A panic is caught with `catch_unwind`, which needs `panic = "unwind"`. Under
`panic = "abort"` a panic in a host function aborts the process, as any Rust
panic does.

`E0616` is an interruption and not a result: a host must not cache it. The
deadline and the token are observed between evaluation steps, and by host
functions that poll `CallCx`.

A mistake in the host itself has no code. `HostBuilder::build` returns it as a
`HostError` before any check runs.

## 8. The `stav call` command

```sh
stav call lib/levels.stav describe --args args.json -o toml
```

- `--args` names a JSON file with one element per parameter, or `-` for
  standard input. Each element is converted to its parameter's type, and a
  mismatch is `E0824`.
- The result is written as JSON, or as TOML or YAML with `-o`, as `stav eval`
  renders values.
- The file is checked as a library root. An option that names the profile
  arrives with profiles.
- `--fuel`, `--memory` and `--wall-time` set the limits and the deadline.
- `stav call` has no host, so no host function and no capability. A program
  that imports a host module fails the check at that import, as under
  `stav eval`. It accepts `--std` and `--root-dir` as `stav eval` does.

## 9. Compatibility

Two released APIs change in a way that breaks code. `Limits` becomes
`#[non_exhaustive]` and gains `depth`: a host that builds a `Limits` with a
struct literal and no `..` adds `..Limits::default()` or sets `limits.depth`.
`Host` gains a private field, so it can no longer be built with a struct
literal: a host builds it with `Host::new` and assigns its public fields.
Both commits carry `BREAKING CHANGE:`.

Everything else is additive:

- `RootSpec::profile`, `RootSpec::library`, `Checked::profile`,
  `Checked::may_be_nondeterministic`, `Checked::prepare`.
- `Evaluated::record`, and `record` on the handles.
- `HostBuilder`, with `HostBuilder::module` on it. A host that uses `Host::new` and
  the public fields of `Host` sees no change.
- `Profile`, `StavType`, `HostFn`, `CallCx`, `HostError`, `HostBuilder`,
  `ModuleBuilder`, `Program`, `Function`, `Arguments`, `FunctionDyn`, `Arg`,
  `Signature`, `Param`, `CallOptions`, `CancelToken`, `CallError`,
  `LookupError`, `Capability`, `Record`, `Call`, `Input`, `Digest`.

No Stav program changes meaning. A program that imports a host module the host
did not register fails as it does today.

## 10. Decisions

Approved on 2026-12-01. The sketch is built on them.

1. **A host mistake is a Rust error, not a code.** Registration never fails
   and never panics. `HostBuilder::build` validates the whole host once and
   returns a typed `HostError`. `check` sees only a built host, so no code is
   added and no diagnostic without source text is needed. `Host::new` and the
   public fields of `Host` are unchanged.

2. **`prepare` takes `Checked` by value.** A tool that checks without calling
   keeps its `Checked`, and a host that calls does not pay for a copy of a
   program it will not use.

3. **No deadline and no cancellation for a whole root yet.** `eval`,
   `eval_with` and `eval_selected` are unchanged. `Evaluated::record()` covers
   the cache key, and a host that needs cancellation calls a function through
   `prepare`. One method is added when a host asks for it.

4. **The digest of a recorded read is `Digest([u8; 32])`**, a newtype over
   what SHA-256 gives. A record is compared and hashed, and a host with
   another algorithm pads or truncates.

5. **A host function receives a capability as `Capability<T>`**, which
   dereferences to `&T` and never to `&mut T`. A host function only reads,
   and a type that needs interior state holds a lock. The first form of this
   decision said `&T`. It changed when the registry was built, since Rust
   cannot infer a mix of borrowed and owned parameters from one family of
   implementations.

6. **`Arg` carries an untyped capability.** `Arg::Capability` holds a
   `Capability<dyn Any + Send + Sync>`, and `Capability<T>` converts into it.

7. **Twelve parameters at most** for the closure of a host function, for the
   tuple of a typed handle and for a dynamic call, as the stable `Fn` traits
   and the tuples of the standard library do. A function that needs more takes
   one struct.

8. **A host function may return a capability inside the program**, which is
   how a method narrows one. A handle is refused when the result type contains
   an opaque type, because a capability never leaves the call.

`HostError` is one typed enum for the build step and for a failing host
function. Its first variant, `Message`, carries the message that the
evaluation reports as `E0618`; the others name a mistake of the host.
