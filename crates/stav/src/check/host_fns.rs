//! The host functions the modules of a program expose, and their signatures
//! in the types the checker uses.

use std::any::TypeId as RustTypeId;
use std::collections::BTreeMap;
use std::fmt;

use super::Checker;
use super::decls::TypeItem;
use super::load::{FileId, Origin};
use super::types::{HostId, OpaqueId, Type, TypeId};
use crate::host_fn::{ErasedFn, StavTy};
use crate::span::SourceSpan;

/// A host function that a Stav program may call.
pub(crate) struct HostFn {
    /// The import path of its module.
    pub(crate) module: String,
    /// The name the host registered it under.
    pub(crate) name: String,
    /// The types of the parameters, in order.
    pub(crate) params: Vec<TypeId>,
    /// The type of the result.
    pub(crate) result: TypeId,
    /// Whether the result depends on nothing but the arguments.
    pub(crate) deterministic: bool,
    /// The closure the evaluator calls.
    pub(crate) callable: ErasedFn,
    /// The doc comment the host or the interface gave it.
    pub(crate) doc: Option<String>,
    /// The name of its declaration in an interface.
    pub(crate) definition: Option<SourceSpan>,
}

/// The host functions of the host modules a program imports: one table per
/// import path, and no entry for a module that it does not import.
#[derive(Default)]
pub(crate) struct HostFns {
    functions: Vec<HostFn>,
    by_module: BTreeMap<String, BTreeMap<String, HostId>>,
    /// The methods of each opaque type, by name.
    methods: BTreeMap<(OpaqueId, String), HostId>,
    /// The types the host declared, with the module that declares each, for
    /// matching a signature against the Rust types of a handle.
    declared: Vec<crate::host_builder::RegisteredType>,
}

impl HostFns {
    /// Returns the function `name` of the module at `module`, if the host
    /// registered one.
    pub(crate) fn find(&self, module: &str, name: &str) -> Option<HostId> {
        self.by_module.get(module)?.get(name).copied()
    }

    /// Returns the names of the functions of the module at `module`.
    pub(crate) fn names(&self, module: &str) -> impl Iterator<Item = &str> {
        self.by_module
            .get(module)
            .into_iter()
            .flat_map(|names| names.keys().map(String::as_str))
    }

    /// Adds a function that an interface declares, as a method of
    /// `receiver` when it has one, and returns its identifier.
    pub(crate) fn push(&mut self, function: HostFn, receiver: Option<OpaqueId>) -> HostId {
        let id = HostId::new(self.functions.len());
        let name = function.name.clone();
        match receiver {
            Some(opaque) => {
                self.methods.insert((opaque, name), id);
            }
            None => {
                self.by_module
                    .entry(function.module.clone())
                    .or_default()
                    .insert(name, id);
            }
        }
        self.functions.push(function);
        id
    }

    /// Returns the function with the identifier `id`.
    pub(crate) fn function(&self, id: HostId) -> &HostFn {
        &self.functions[id.index()]
    }

    /// Returns every host function, in the order of registration.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &HostFn> {
        self.functions.iter()
    }

    /// Returns the types the host declared, with the module of each.
    pub(crate) fn declared(&self) -> &[crate::host_builder::RegisteredType] {
        &self.declared
    }

    /// Returns the method `name` of the opaque type `opaque`, if the host
    /// registered one.
    pub(crate) fn method(&self, opaque: OpaqueId, name: &str) -> Option<HostId> {
        self.methods.get(&(opaque, name.to_owned())).copied()
    }

    /// Returns the names of the methods of the opaque type `opaque`.
    pub(crate) fn method_names(&self, opaque: OpaqueId) -> impl Iterator<Item = &str> {
        self.methods
            .keys()
            .filter(move |(owner, _)| *owner == opaque)
            .map(|(_, name)| name.as_str())
    }
}

impl fmt::Debug for HostFns {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(
                self.by_module
                    .iter()
                    .map(|(module, names)| (module, names.keys())),
            )
            .finish()
    }
}

impl Checker<'_> {
    /// Resolves the signature of every host function and method of every
    /// host module the program imports. A function whose signature the
    /// checker cannot express is left out: one that names a type of a module
    /// the program does not import, one that nests options or takes a set of
    /// values that are no keys, and one that holds a capability inside
    /// another type, which `HostBuilder::build` refuses already.
    pub(super) fn declare_host_functions(&mut self) {
        let files: BTreeMap<&str, FileId> = self
            .program
            .files
            .iter()
            .enumerate()
            .filter_map(|(index, file)| match &file.origin {
                Origin::HostModule(path) => Some((path.as_str(), FileId::new(index))),
                _ => None,
            })
            .collect();
        // Which module declares each Rust type, so that a nominal type of a
        // signature resolves to the type of the module that declares it, not
        // of the module that registers the function.
        let declared: BTreeMap<RustTypeId, (&str, &str)> = self
            .host
            .registry
            .types
            .iter()
            .filter(|decl| !decl.opaque)
            .map(|decl| (decl.id, (decl.module.as_str(), decl.name.as_str())))
            .collect();
        let registered: Vec<_> = self
            .host
            .registry
            .functions
            .iter()
            .filter_map(|function| {
                files.get(function.module.as_str())?;
                Some((
                    function.module.clone(),
                    function.name.clone(),
                    function.params.clone(),
                    function.result.clone(),
                    function.callable.clone(),
                    function.deterministic,
                    function.receiver,
                    function.doc.clone(),
                ))
            })
            .collect();

        let mut functions: Vec<HostFn> = Vec::with_capacity(registered.len());
        let mut by_module: BTreeMap<String, BTreeMap<String, HostId>> = BTreeMap::new();
        let mut methods: BTreeMap<(OpaqueId, String), HostId> = BTreeMap::new();
        for (module, name, params, result, callable, deterministic, receiver, doc) in registered {
            let params: Option<Vec<TypeId>> = params
                .iter()
                .map(|ty| self.host_type(ty, &files, &declared))
                .collect();
            let (Some(params), Some(result)) = (params, self.host_type(&result, &files, &declared))
            else {
                continue;
            };
            let receiver = match receiver {
                Some(rust) => match self.types.opaque_by_rust(rust) {
                    Some(opaque) => Some(opaque),
                    None => continue,
                },
                None => None,
            };
            let id = HostId::new(functions.len());
            functions.push(HostFn {
                module: module.clone(),
                name: name.clone(),
                params,
                result,
                deterministic,
                callable,
                doc,
                definition: None,
            });
            match receiver {
                Some(opaque) => {
                    methods.insert((opaque, name), id);
                }
                None => {
                    by_module.entry(module).or_default().insert(name, id);
                }
            }
        }
        self.host_fns = HostFns {
            functions,
            by_module,
            methods,
            declared: self.host.registry.types.clone(),
        };
        self.declare_interface_functions();
    }

    /// Returns the host function `name` of the module in `file`, if the file
    /// is a host module whose function the host registered.
    pub(super) fn host_function(&self, file: FileId, name: &str) -> Option<HostId> {
        self.host_fns.find(self.host_module(file)?, name)
    }

    pub(super) fn host_module(&self, file: FileId) -> Option<&str> {
        match &self.program.file(file).origin {
            Origin::HostModule(path) => Some(path),
            _ => None,
        }
    }

    /// Returns the type a signature names, as the checker uses it, or `None`
    /// when no Stav program can name it.
    fn host_type(
        &mut self,
        ty: &StavTy,
        files: &BTreeMap<&str, FileId>,
        declared: &BTreeMap<RustTypeId, (&str, &str)>,
    ) -> Option<TypeId> {
        if ty.nested_opaque().is_some() {
            return None;
        }
        Some(match ty {
            StavTy::Bytes => TypeId::BYTES,
            StavTy::Str => TypeId::STR,
            StavTy::Int => TypeId::INT,
            StavTy::Float => TypeId::FLOAT,
            StavTy::Bool => TypeId::BOOL,
            StavTy::Data => TypeId::DATA,
            StavTy::List(item) => {
                let item = self.host_type(item, files, declared)?;
                self.types.list(item)
            }
            StavTy::Set(item) => {
                let item = self.host_type(item, files, declared)?;
                if !self.types.is_key(item) {
                    return None;
                }
                self.types.set(item)
            }
            StavTy::Map(value) => {
                let value = self.host_type(value, files, declared)?;
                self.types.map(TypeId::STR, value)
            }
            StavTy::Option(item) => {
                let item = self.host_type(item, files, declared)?;
                if self.types.unwrap_option(item).is_some() {
                    return None;
                }
                self.types.option(item)
            }
            StavTy::Nominal { id, .. } => {
                let (module, name) = declared.get(id)?;
                let file = *files.get(module)?;
                match self.expand_alias(self.lookup_type(file, name)?) {
                    TypeItem::Struct(s) => self.types.intern(Type::Struct(s)),
                    TypeItem::Sum(s) => self.types.intern(Type::Sum(s)),
                    _ => return None,
                }
            }
            StavTy::Opaque { id, .. } => {
                let opaque = self.types.opaque_by_rust(*id)?;
                self.types.intern(Type::Opaque(opaque))
            }
        })
    }
}
