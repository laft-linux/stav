//! The declarations that only the module sections of a host interface hold:
//! host functions, which have no body, and opaque types.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::Checker;
use super::decls::{TypeItem, ValueItem};
use super::host_fns::HostFn;
use super::load::FileId;
use super::types::{OpaqueDef, OpaqueId, Type, TypeId};
use crate::ast::{self, Item};
use crate::diagnostic::Diagnostic;
use crate::host_fn::ErasedFn;
use crate::span::{SourceSpan, Span};

impl Checker<'_> {
    /// Returns whether `file` is a module section of an interface.
    pub(super) fn is_interface_module(&self, file: FileId) -> bool {
        self.host.registry.interface && self.host_module(file).is_some()
    }

    /// Reports the forms of an interface that stand outside one, and the
    /// host functions of an interface that are not signatures, with `E0728`.
    pub(super) fn check_interface_forms(&mut self) {
        let program = self.program;
        for (index, file) in program.files.iter().enumerate() {
            let id = FileId::new(index);
            let interface = self.is_interface_module(id);
            for item in file.parsed.file().items() {
                match item {
                    Item::Opaque(decl) if !interface => self.error(
                        id,
                        Diagnostic::error(
                            "E0728",
                            decl.syntax().span(),
                            "an `opaque` declaration is only allowed in a module of a host interface",
                        ),
                    ),
                    Item::Fn(decl) => self.check_fn_form(id, decl, interface),
                    _ => {}
                }
            }
        }
    }

    fn check_fn_form(&mut self, file: FileId, decl: ast::FnDecl<'_>, interface: bool) {
        let at = decl.name().map_or(decl.syntax().span(), |name| name.span());
        let params: Vec<ast::Param<'_>> =
            decl.params().into_iter().flat_map(|l| l.params()).collect();
        if !decl.is_signature() {
            if let Some(receiver) = decl.receiver() {
                self.error(
                    file,
                    Diagnostic::error(
                        "E0728",
                        receiver.span(),
                        "a method name is only allowed for a host function of an interface",
                    )
                    .with_help("name the function without the type and the dot"),
                );
            }
            for param in params.iter().filter(|p| p.name().is_none()) {
                self.error(
                    file,
                    Diagnostic::error(
                        "E0728",
                        param.syntax().span(),
                        "a parameter without a name is only allowed for a host function of an interface",
                    )
                    .with_help("write the parameter as `name: Type`"),
                );
            }
            return;
        }
        if !interface {
            self.error(
                file,
                Diagnostic::error(
                    "E0728",
                    at,
                    "a function without a body is only allowed in a module of a host interface",
                )
                .with_help("give the function a body with `= expression`"),
            );
            return;
        }
        if let Some(list) = decl.type_params() {
            self.error(
                file,
                Diagnostic::error(
                    "E0728",
                    list.syntax().span(),
                    "a host function has no type parameters",
                ),
            );
        }
        for param in params.iter().filter(|p| p.name().is_some()) {
            self.error(
                file,
                Diagnostic::error(
                    "E0728",
                    param.syntax().span(),
                    "the parameters of a host function are types without names",
                )
                .with_help("write only the type of the parameter"),
            );
        }
    }

    /// Declares the opaque types of the module sections of an interface in
    /// the scope of their module.
    pub(super) fn declare_interface_opaques(&mut self) {
        let program = self.program;
        for (index, file) in program.files.iter().enumerate() {
            let id = FileId::new(index);
            if !self.is_interface_module(id) {
                continue;
            }
            for item in file.parsed.file().items() {
                let Item::Opaque(decl) = item else { continue };
                let Some(name) = decl.name() else { continue };
                if let Some(first) = self.type_span(id, name.text()) {
                    self.duplicate(id, name.text(), name.span(), first);
                    continue;
                }
                let opaque = OpaqueId::new(self.types.opaques.len());
                self.types.opaques.push(OpaqueDef {
                    name: name.text().to_owned(),
                    rust: None,
                    file: Some(id),
                    span: Some(name.span()),
                    doc: ast::doc_comment(decl.syntax()),
                });
                Arc::make_mut(&mut self.scopes[index])
                    .types
                    .insert(name.text().to_owned(), TypeItem::Opaque(opaque));
            }
        }
    }

    /// Returns where the type `name` of the scope of `file` is declared, if
    /// the file declares one.
    fn type_span(&self, file: FileId, name: &str) -> Option<Span> {
        Some(match self.scopes[file.index()].types.get(name).copied()? {
            TypeItem::Struct(s) => self.types.structure(s).span,
            TypeItem::Sum(s) => self.types.sum(s).span,
            TypeItem::Alias(a) => self.aliases[a.index()].span,
            TypeItem::Opaque(o) => self.types.opaque(o).span?,
            _ => return None,
        })
    }

    /// Returns where the function, `let` or import alias `name` of `file`
    /// is declared, if the file declares one.
    fn value_span(&self, file: FileId, name: &str) -> Option<Span> {
        match self.scopes[file.index()].values.get(name)? {
            ValueItem::Global(global) => Some(self.globals[global.index()].span),
            ValueItem::Module(_) => self
                .program
                .file(file)
                .imports
                .iter()
                .find(|link| link.alias == name)
                .map(|link| link.alias_span),
        }
    }

    /// Returns whether `ty` holds an opaque type inside another type.
    fn nests_opaque(&self, ty: TypeId) -> bool {
        let holds = |inner: TypeId| {
            matches!(self.types.get(inner), Type::Opaque(_)) || self.nests_opaque(inner)
        };
        match self.types.get(ty) {
            Type::List(t) | Type::Set(t) | Type::Option(t) | Type::Refined(t, _) => holds(*t),
            Type::Map(k, v) => holds(*k) || holds(*v),
            Type::Fn(params, ret) => params.iter().any(|&p| holds(p)) || holds(*ret),
            _ => false,
        }
    }

    /// Declares the host functions of the module sections of an interface,
    /// with the types their signatures name. As for a host, a function
    /// whose signature names a type of a module that the program does not
    /// import is left out.
    pub(super) fn declare_interface_functions(&mut self) {
        let program = self.program;
        for (index, file) in program.files.iter().enumerate() {
            let id = FileId::new(index);
            if !self.is_interface_module(id) {
                continue;
            }
            let Some(module) = self.host_module(id).map(str::to_owned) else {
                continue;
            };
            let mut spans: BTreeMap<(Option<OpaqueId>, String), Span> = BTreeMap::new();
            for item in file.parsed.file().items() {
                let Item::Fn(decl) = item else { continue };
                if !decl.is_signature() {
                    continue;
                }
                let Some(name) = decl.name() else { continue };
                let receiver = match decl.receiver() {
                    Some(receiver) => {
                        match self.scopes[index].types.get(receiver.text()) {
                            Some(&TypeItem::Opaque(opaque))
                                if self.types.opaque(opaque).file == Some(id) =>
                            {
                                Some(opaque)
                            }
                            _ => {
                                self.error(
                                id,
                                Diagnostic::error(
                                    "E0728",
                                    receiver.span(),
                                    format!(
                                        "`{}` is not an opaque type of this module",
                                        receiver.text()
                                    ),
                                )
                                .with_help("declare it with `opaque` in this module, before its methods"),
                            );
                                continue;
                            }
                        }
                    }
                    None => None,
                };
                let key = (receiver, name.text().to_owned());
                let first = spans.get(&key).copied().or_else(|| {
                    receiver
                        .is_none()
                        .then(|| self.value_span(id, name.text()))
                        .flatten()
                });
                if let Some(first) = first {
                    self.duplicate(id, name.text(), name.span(), first);
                    continue;
                }
                spans.insert(key, name.span());
                let mut params: Vec<TypeId> = receiver
                    .map(|opaque| self.types.intern(Type::Opaque(opaque)))
                    .into_iter()
                    .collect();
                for param in decl.params().into_iter().flat_map(|list| list.params()) {
                    params.push(match param.ty() {
                        Some(ty) => self.resolve_type(id, ty, None),
                        None => TypeId::ERROR,
                    });
                }
                let result = match decl.return_type() {
                    Some(ty) => self.resolve_type(id, ty, None),
                    None => TypeId::ERROR,
                };
                if params
                    .iter()
                    .chain([&result])
                    .any(|&ty| self.types.has_error(ty))
                {
                    continue;
                }
                let whole = usize::from(receiver.is_some());
                if params[whole..]
                    .iter()
                    .chain([&result])
                    .any(|&ty| self.nests_opaque(ty))
                {
                    self.error(
                        id,
                        Diagnostic::error(
                            "E0728",
                            name.span(),
                            "a host function takes or returns an opaque type inside another type",
                        )
                        .with_help("take or return the opaque type as a whole"),
                    );
                    continue;
                }
                self.host_fns.push(
                    HostFn {
                        module: module.clone(),
                        name: name.text().to_owned(),
                        params,
                        result,
                        deterministic: true,
                        callable: ErasedFn::declared(),
                        doc: ast::doc_comment(decl.syntax()),
                        definition: Some(SourceSpan {
                            file: id,
                            span: name.span(),
                        }),
                    },
                    receiver,
                );
            }
        }
    }
}
