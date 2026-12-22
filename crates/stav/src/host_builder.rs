//! The builder a host registers its functions with, and the validation of
//! what was registered.

use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::check::{
    Host, HostModule, ImplicitRefs, Loader, MAX_SOURCE_LEN, Source, SymbolType,
    decls::BUILTIN_TYPE_NAMES,
};
use crate::edition::Edition;
use crate::host_fn::{ErasedFn, HostError, HostFn, HostFunction, StavTy, StavType, rust_name};
use crate::lexer::MAX_IDENT_LEN;
use crate::token::TokenKind;

/// Builds a host: the loader, the prelude, the symbol types and the host
/// modules with their functions and opaque types.
///
/// Every method is infallible. [`HostBuilder::build`] validates what was
/// registered, once, and returns a typed [`HostError`] for a mistake of the
/// host. [`Host::new`] builds a host that registers nothing without a
/// builder.
///
/// # Examples
///
/// ```
/// use stav::{HostBuilder, HostFn, MemoryLoader};
///
/// let mut builder = HostBuilder::new(MemoryLoader::new());
/// builder
///     .module("app/text")
///     .function(
///         "words",
///         HostFn::new(|s: String| Ok(s.split_whitespace().count() as i64)),
///     );
/// let host = builder.build()?;
/// assert_eq!(host.host_modules.len(), 1);
/// # Ok::<(), stav::HostError>(())
/// ```
pub struct HostBuilder {
    /// Files whose declarations are in scope, unqualified, in every file.
    pub prelude: Vec<Source>,
    /// Part files included at the start of the root body, before every entry
    /// file.
    pub implicit_parts: Vec<Source>,
    /// The domain types the host validates after evaluation.
    pub symbols: Vec<SymbolType>,
    /// The modules the host supplies as plain source, beside the ones built
    /// with [`HostBuilder::module`].
    pub host_modules: Vec<HostModule>,
    /// Labels that references may name although no block declares them.
    pub implicit_refs: Vec<ImplicitRefs>,
    /// The largest source file the host accepts, in bytes, as
    /// [`Host::max_source_len`] describes it.
    pub max_source_len: usize,
    data_parts: BTreeSet<String>,
    modules: Vec<Module>,
    loader: Box<dyn Loader>,
}

impl HostBuilder {
    /// Returns a builder that reads files through `loader` and registers
    /// nothing.
    pub fn new(loader: impl Loader + 'static) -> Self {
        Self {
            prelude: Vec::new(),
            implicit_parts: Vec::new(),
            symbols: Vec::new(),
            host_modules: Vec::new(),
            implicit_refs: Vec::new(),
            max_source_len: MAX_SOURCE_LEN,
            data_parts: BTreeSet::new(),
            modules: Vec::new(),
            loader: Box::new(loader),
        }
    }

    /// Adds `part` to [`HostBuilder::implicit_parts`] and marks it as a
    /// part whose text comes from data, as [`Host::push_data_part`] does.
    pub fn push_data_part(&mut self, part: Source) {
        self.data_parts.insert(part.name.clone());
        self.implicit_parts.push(part);
    }

    /// Returns the host module of `path`, created if it is not registered
    /// yet. A module registered twice keeps one set of functions and types.
    pub fn module(&mut self, path: impl Into<String>) -> ModuleBuilder<'_> {
        let path = path.into();
        let index = match self.modules.iter().position(|m| m.path == path) {
            Some(index) => index,
            None => {
                self.modules.push(Module {
                    path,
                    version: None,
                    pieces: Vec::new(),
                    opaques: Vec::new(),
                    last_opaque: None,
                    functions: Vec::new(),
                });
                self.modules.len() - 1
            }
        };
        ModuleBuilder {
            builder: self,
            index,
        }
    }

    /// Validates the registered host and returns it. It refuses a module
    /// under `pkg/`, the namespace of locked packages, and a module that is
    /// both a plain entry of [`HostBuilder::host_modules`] and built with
    /// [`HostBuilder::module`]. In every built module, it then refuses
    /// an invalid version, a name a Stav program cannot write, a type or a
    /// Rust type that is declared twice, and then, function by function, an
    /// unwritable name, a method that no opaque type of its module receives,
    /// a function registered twice under one name, and a function whose Rust
    /// type no host module declares. A host that registers nothing always
    /// builds.
    ///
    /// # Errors
    ///
    /// Returns the first mistake of the host it finds, as a [`HostError`].
    pub fn build(self) -> Result<Host, HostError> {
        let Self {
            prelude,
            implicit_parts,
            symbols,
            mut host_modules,
            implicit_refs,
            max_source_len,
            data_parts,
            modules,
            loader,
        } = self;
        if let Some(path) = modules
            .iter()
            .map(|module| &module.path)
            .find(|path| host_modules.iter().any(|m| &m.path == *path))
        {
            return Err(HostError::ModuleTwice { path: path.clone() });
        }
        if let Some(path) = host_modules
            .iter()
            .map(|module| &module.path)
            .chain(modules.iter().map(|module| &module.path))
            .find(|path| path.split_once('/').is_some_and(|(ns, _)| ns == "pkg"))
        {
            return Err(HostError::ReservedNamespace { path: path.clone() });
        }
        host_modules.extend(
            modules
                .iter()
                .map(|module| HostModule {
                    path: module.path.clone(),
                    source: module.source(),
                })
                .collect::<Vec<_>>(),
        );
        let versions = modules
            .iter()
            .filter_map(|module| {
                module
                    .version
                    .clone()
                    .map(|version| (module.path.clone(), version))
            })
            .collect();
        let mut registry = validate(modules)?;
        registry.versions = versions;
        Ok(Host {
            prelude,
            implicit_parts,
            symbols,
            host_modules,
            implicit_refs,
            max_source_len,
            loader,
            data_parts,
            registry: registry.into(),
        })
    }
}

impl fmt::Debug for HostBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostBuilder")
            .field("prelude", &self.prelude)
            .field("implicit_parts", &self.implicit_parts)
            .field("data_parts", &self.data_parts)
            .field("symbols", &self.symbols)
            .field("host_modules", &self.host_modules)
            .field("implicit_refs", &self.implicit_refs)
            .field("max_source_len", &self.max_source_len)
            .field("modules", &self.modules)
            .finish_non_exhaustive()
    }
}

/// Builds a host module: a namespace of Stav declarations, host functions and
/// opaque types, which Stav code imports as `import "app/text" as text`.
pub struct ModuleBuilder<'h> {
    builder: &'h mut HostBuilder,
    index: usize,
}

impl ModuleBuilder<'_> {
    fn module_mut(&mut self) -> &mut Module {
        &mut self.builder.modules[self.index]
    }

    /// Adds Stav source to the module: declarations and top-level `let`
    /// bindings, as a plain host module holds.
    pub fn source(mut self, source: impl Into<String>) -> Self {
        self.module_mut().pieces.push(Piece::Source(source.into()));
        self
    }

    /// Sets the version of the module. The inputs of a checked program list
    /// the module with an entry text that covers the version and the
    /// signatures of its functions, so a cache keyed on the inputs misses
    /// when the host ships a new version. A host that changes what a function
    /// computes without changing its signature changes the version. The
    /// version is non-empty, at most 64 ASCII graphic characters, and
    /// anything else is refused by [`HostBuilder::build`].
    pub fn version(mut self, version: impl Into<String>) -> Self {
        self.module_mut().version = Some(version.into());
        self
    }

    /// Declares `T` to the module, writing the declaration of
    /// [`StavType::declaration`] into its source. A type whose [`StavTy`] is
    /// not nominal, or whose declaration is `None`, such as a built-in type,
    /// adds nothing.
    pub fn ty<T: StavType>(mut self) -> Self {
        let name = match T::ty() {
            StavTy::Nominal { name, .. } => Some(name),
            _ => None,
        };
        if let (Some(name), Some(declaration)) = (name, T::declaration()) {
            self.module_mut().pieces.push(Piece::Type(TypeDecl {
                name,
                id: TypeId::of::<T>(),
                rust_type: rust_name::<T>(),
                declaration,
                doc: None,
            }));
        }
        self
    }

    /// Declares the opaque type `name` for the Rust type `T`. A host
    /// function receives a value of it as a [`Capability<T>`], and the
    /// methods registered after it, until the next opaque type, are its
    /// methods.
    ///
    /// [`Capability<T>`]: crate::Capability
    pub fn opaque<T: Send + Sync + 'static>(mut self, name: impl Into<String>) -> Self {
        let module = self.module_mut();
        module.opaques.push(TypeDecl {
            name: name.into(),
            id: TypeId::of::<T>(),
            rust_type: rust_name::<T>(),
            declaration: String::new(),
            doc: None,
        });
        module.last_opaque = Some(TypeId::of::<T>());
        self
    }

    /// Sets the doc comment of the opaque type declared last with
    /// [`ModuleBuilder::opaque`], without the `##` markers, which
    /// [`Host::interface`](crate::Host::interface) writes above its
    /// declaration. Without an opaque type before it, it does nothing.
    pub fn opaque_doc(mut self, text: impl Into<String>) -> Self {
        if let Some(decl) = self.module_mut().opaques.last_mut() {
            decl.doc = Some(text.into());
        }
        self
    }

    /// Registers `function` under `name`.
    ///
    /// A host function only reads: it must not change anything that the
    /// program or its user relies on, such as a file, a buffer or a message
    /// queue, because a call written in a program may run once, never, or in
    /// another order than the text suggests: evaluation skips what it does
    /// not need, since `&&`, `||`, `??`, `if` and `match` evaluate only what
    /// they select, and a contribution that loses the merge is never
    /// evaluated. A call that fails therefore changes nothing. A program that
    /// wants something changed returns the change as a value, for example a
    /// list of edits, and the host applies it once the call returns. Logging
    /// and metrics are allowed, because nothing depends on them, and
    /// registration cannot enforce any of this.
    pub fn function<F, M>(mut self, name: impl Into<String>, function: HostFn<F, M>) -> Self
    where
        F: HostFunction<M>,
    {
        let (callable, deterministic, doc) = function.register();
        self.module_mut().functions.push(Function {
            name: name.into(),
            receiver: Receiver::Function,
            deterministic,
            callable,
            doc,
        });
        self
    }

    /// Registers `function` as the method `name` of the last opaque type
    /// declared with [`ModuleBuilder::opaque`]. Its first parameter is the
    /// receiver, a [`Capability<T>`] of that type. A method that follows no
    /// opaque type, or whose first parameter is of another type, is refused
    /// by [`HostBuilder::build`].
    ///
    /// A method is a host function in every other respect, and only reads,
    /// for the reason [`ModuleBuilder::function`] gives.
    ///
    /// [`Capability<T>`]: crate::Capability
    pub fn method<F, M>(mut self, name: impl Into<String>, function: HostFn<F, M>) -> Self
    where
        F: HostFunction<M>,
    {
        let module = self.module_mut();
        let (callable, deterministic, doc) = function.register();
        let receiver = module.last_opaque;
        module.functions.push(Function {
            name: name.into(),
            receiver: Receiver::Method(receiver),
            deterministic,
            callable,
            doc,
        });
        self
    }
}

/// A host module under construction.
#[derive(Default)]
struct Module {
    path: String,
    version: Option<String>,
    pieces: Vec<Piece>,
    opaques: Vec<TypeDecl>,
    last_opaque: Option<TypeId>,
    functions: Vec<Function>,
}

impl Module {
    /// The source of the built module: what `source` and `ty` gave it, in
    /// the order they were given, with one blank line between the pieces.
    fn source(&self) -> String {
        let pieces = self
            .pieces
            .iter()
            .map(|piece| match piece {
                Piece::Source(source) => source.as_str(),
                Piece::Type(decl) => decl.declaration.as_str(),
            })
            .map(str::trim_end)
            .collect::<Vec<_>>();
        let mut source = pieces.join("\n\n");
        if !source.is_empty() {
            source.push('\n');
        }
        source
    }

    fn types(&self) -> impl Iterator<Item = &TypeDecl> {
        self.pieces.iter().filter_map(|piece| match piece {
            Piece::Source(_) => None,
            Piece::Type(decl) => Some(decl),
        })
    }
}

/// A piece of the source of a module under construction.
enum Piece {
    Source(String),
    Type(TypeDecl),
}

impl fmt::Debug for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Module")
            .field("path", &self.path)
            .field("version", &self.version)
            .field("pieces", &self.pieces.len())
            .field("opaques", &self.opaques)
            .field(
                "functions",
                &self.functions.iter().map(|f| &f.name).collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// A type a module declares, with the Rust type that stands for it.
struct TypeDecl {
    name: String,
    id: TypeId,
    rust_type: String,
    declaration: String,
    doc: Option<String>,
}

impl fmt::Debug for TypeDecl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypeDecl")
            .field("name", &self.name)
            .field("rust_type", &self.rust_type)
            .finish()
    }
}

/// A function a module registers, before validation.
struct Function {
    name: String,
    receiver: Receiver,
    deterministic: bool,
    callable: ErasedFn,
    doc: Option<String>,
}

/// Whether a registered function is a plain function or a method, and of
/// which opaque type.
enum Receiver {
    Function,
    Method(Option<TypeId>),
}

/// The functions and types a built host registered. The checker and the
/// evaluator read it.
#[derive(Default)]
pub(crate) struct Registry {
    /// The functions, in the order the host registered them.
    pub functions: Vec<RegisteredFunction>,
    /// The types, in the order the host declared them.
    pub types: Vec<RegisteredType>,
    /// The version of each module that has one, by import path.
    pub versions: BTreeMap<String, String>,
    /// Whether the host was built from an interface, whose host modules
    /// declare their functions and opaque types in their sources.
    pub interface: bool,
    /// Whether a Stav wrote the interface that left out the implicit parts
    /// and the implicit reference targets of the host.
    pub older_interface: bool,
    /// The host modules that an interface lets packages import.
    pub package_modules: Vec<String>,
}

impl fmt::Debug for Registry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Registry")
            .field("functions", &self.functions.len())
            .field("types", &self.types.len())
            .finish_non_exhaustive()
    }
}

/// A function of a built host.
pub(crate) struct RegisteredFunction {
    /// The import path of its module.
    pub module: String,
    /// The name under which the host registered it.
    pub name: String,
    /// The Rust type whose opaque type receives the method.
    pub receiver: Option<TypeId>,
    /// The Stav types of the parameters.
    pub params: Vec<StavTy>,
    /// The Stav type of the result.
    pub result: StavTy,
    /// Whether the result depends on nothing but the arguments.
    pub deterministic: bool,
    /// The function, in the form the evaluator calls.
    pub callable: ErasedFn,
    /// The doc comment the host gave it.
    pub doc: Option<String>,
}

/// A type a built host declares.
#[derive(Debug, Clone)]
pub(crate) struct RegisteredType {
    /// The import path of its module.
    pub module: String,
    /// The name under which the host declared it.
    pub name: String,
    /// The Rust type that stands for it.
    pub id: TypeId,
    /// Whether it is an opaque type.
    pub opaque: bool,
    /// The doc comment the host gave an opaque type.
    pub doc: Option<String>,
}

/// Where a host module declared a Rust type.
struct Declared {
    opaque: bool,
}

/// Returns whether a Stav program can write `name`: an identifier the lexer
/// reads as one word of the case of its kind, uppercase for a type, that is
/// no reserved word and, for a type, no built-in type name.
fn writable_name(name: &str, uppercase: bool) -> bool {
    let Some((first, rest)) = name.as_bytes().split_first() else {
        return false;
    };
    let starts_kind = if uppercase {
        first.is_ascii_uppercase()
    } else {
        first.is_ascii_lowercase() || *first == b'_'
    };
    starts_kind
        && name.len() <= MAX_IDENT_LEN
        && is_ident_rest(rest)
        && TokenKind::keyword(name, Edition::FIRST).is_none()
        && !(uppercase && BUILTIN_TYPE_NAMES.contains(&name))
}

/// Returns whether `rest` continues an identifier the way the lexer reads
/// one: `-` only before an identifier character, `.` only before a digit.
fn is_ident_rest(rest: &[u8]) -> bool {
    let is_char = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while let Some(&b) = rest.get(i) {
        let next = rest.get(i + 1).copied();
        if is_char(b) {
            i += 1;
        } else if (b == b'-' && next.is_some_and(is_char))
            || (b == b'.' && next.is_some_and(|b| b.is_ascii_digit()))
        {
            i += 2;
        } else {
            return false;
        }
    }
    true
}

fn validate(modules: Vec<Module>) -> Result<Registry, HostError> {
    let mut declared: BTreeMap<TypeId, Declared> = BTreeMap::new();
    for module in &modules {
        if let Some(version) = &module.version {
            let valid = !version.is_empty()
                && version.len() <= 64
                && version.chars().all(|c| c.is_ascii_graphic());
            if !valid {
                return Err(HostError::InvalidVersion {
                    module: module.path.clone(),
                    version: version.clone(),
                });
            }
        }
        let mut taken = BTreeSet::new();
        for (decl, opaque) in module
            .types()
            .map(|d| (d, false))
            .chain(module.opaques.iter().map(|d| (d, true)))
        {
            if !writable_name(&decl.name, true) {
                return Err(HostError::InvalidName {
                    module: module.path.clone(),
                    name: decl.name.clone(),
                });
            }
            if !taken.insert(decl.name.clone()) {
                return Err(HostError::Duplicate {
                    module: module.path.clone(),
                    name: decl.name.clone(),
                });
            }
            if declared.contains_key(&decl.id) {
                return Err(HostError::DuplicateRustType {
                    module: module.path.clone(),
                    rust_type: decl.rust_type.clone(),
                });
            }
            declared.insert(decl.id, Declared { opaque });
        }
    }

    let mut registry = Registry::default();
    for module in modules {
        let path = module.path.clone();
        for (decl, opaque) in module
            .types()
            .map(|d| (d, false))
            .chain(module.opaques.iter().map(|d| (d, true)))
        {
            registry.types.push(RegisteredType {
                module: path.clone(),
                name: decl.name.clone(),
                id: decl.id,
                opaque,
                doc: decl.doc.clone(),
            });
        }
        let mut methods = BTreeSet::new();
        let mut functions = BTreeSet::new();
        for function in module.functions {
            if !writable_name(&function.name, false) {
                return Err(HostError::InvalidName {
                    module: path.clone(),
                    name: function.name.clone(),
                });
            }
            let Function {
                name,
                receiver,
                deterministic,
                callable,
                doc,
            } = function;
            let (params, result) = callable.signature();
            let receiver = match receiver {
                Receiver::Method(Some(receiver)) => {
                    let receives = matches!(params.first(), Some(StavTy::Opaque { id, .. }) if *id == receiver);
                    if !receives {
                        return Err(HostError::NoReceiver {
                            module: path.clone(),
                            method: name.clone(),
                        });
                    }
                    if !methods.insert((name.clone(), receiver)) {
                        return Err(HostError::Duplicate {
                            module: path.clone(),
                            name: name.clone(),
                        });
                    }
                    Some(receiver)
                }
                Receiver::Method(None) => {
                    return Err(HostError::NoReceiver {
                        module: path.clone(),
                        method: name.clone(),
                    });
                }
                Receiver::Function => {
                    if !functions.insert(name.clone()) {
                        return Err(HostError::Duplicate {
                            module: path.clone(),
                            name: name.clone(),
                        });
                    }
                    None
                }
            };
            for ty in params.iter().chain(std::iter::once(&result)) {
                if let Some(nested) = ty.nested_opaque() {
                    let StavTy::Opaque { rust_type, .. } = nested else {
                        continue;
                    };
                    return Err(HostError::NestedCapability {
                        module: path.clone(),
                        function: name.clone(),
                        rust_type: rust_type.clone(),
                    });
                }
            }
            for leaf in params
                .iter()
                .chain(std::iter::once(&result))
                .flat_map(StavTy::leaves)
            {
                let (id, rust_type, opaque) = match leaf {
                    StavTy::Nominal { id, rust_type, .. } => (id, rust_type, false),
                    StavTy::Opaque { id, rust_type, .. } => (id, rust_type, true),
                    _ => continue,
                };
                match declared.get(id) {
                    Some(decl) if decl.opaque == opaque => {}
                    _ => {
                        return Err(HostError::UndeclaredType {
                            module: path.clone(),
                            function: name.clone(),
                            rust_type: rust_type.clone(),
                        });
                    }
                }
            }
            registry.functions.push(RegisteredFunction {
                module: path.clone(),
                name,
                receiver,
                params,
                result,
                deterministic,
                callable,
                doc,
            });
        }
    }
    Ok(registry)
}

#[cfg(test)]
#[path = "host_builder_tests.rs"]
mod tests;
