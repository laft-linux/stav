//! Declarations: collecting the names of every file, resolving the types of
//! fields, variants and signatures, and the checks on the shape of types.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use super::builtins::{PATH_CONSTRUCTOR, PRIORITY_MARKERS};
use super::first::FirstSpans;
use super::host::Profile;
use super::load::{FileId, Origin, Role};
use super::model::{LocalDef, LocalId, Read, SelfRead, TargetMaps};
use super::suggest::{Suggestion, last_span};
use super::totality::Node;
use super::types::{
    AliasId, CheckDef, FieldDef, GlobalId, Nominal, Number, OpaqueDef, OpaqueId, ParamDef, ParamId,
    Predicate, Refinement, RefinementId, StructDef, StructId, SumDef, SumId, SymbolDef, SymbolId,
    Type, TypeId, VarId, VariantDef,
};
use super::unread::LetKey;
use super::{Checker, Cx, SelfMode, graph};
use crate::ast::{self, Expr, Item, LiteralKind, Stmt, UnaryOp};
use crate::diagnostic::Diagnostic;
use crate::eval::grow;
use crate::lexer::{parse_float, parse_int};
use crate::regular_expression::Pattern;
use crate::span::Span;
use crate::syntax::SyntaxToken;

/// The type names that only built-in types may use.
pub(crate) const BUILTIN_TYPE_NAMES: [&str; 13] = [
    "Bool", "Int", "Float", "Str", "Path", "Data", "List", "Set", "Map", "Option", "Ref", "Part",
    "Fn",
];

/// The built-in type names that a file may shadow, which the checker then
/// reports as `W0301`.
pub(crate) const UNRESERVED_TYPE_NAMES: [&str; 3] = ["FnName", "Result", "Bytes"];

/// Whether `name` is the name of a reserved built-in type, which a file
/// cannot declare.
///
/// The built-in types added after the original names, such as `FnName`, are
/// not reserved: a file may declare a type with one of those names, and the
/// declaration wins with warning `W0301`.
///
/// ```
/// assert!(stav::is_builtin_type_name("Bool"));
/// assert!(!stav::is_builtin_type_name("Drivers"));
/// assert!(!stav::is_builtin_type_name("FnName"));
/// ```
pub fn is_builtin_type_name(name: &str) -> bool {
    BUILTIN_TYPE_NAMES.contains(&name)
}

/// What unifying two types has done so far.
#[derive(Default)]
struct Trail {
    /// The variables bound, each with its former binding.
    bound: Vec<(VarId, Option<TypeId>)>,
    /// The pairs that unified, so that a part which occurs often is unified
    /// once.
    unified: BTreeSet<(TypeId, TypeId)>,
}

/// A name in the value namespace of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ValueItem {
    /// A top-level function or `let`.
    Global(GlobalId),
    /// An import alias, with the module or `None` when it failed to load.
    Module(Option<FileId>),
}

/// A name in the type namespace of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TypeItem {
    /// A declared struct.
    Struct(StructId),
    /// A declared sum type.
    Sum(SumId),
    /// A symbol type of the host.
    Symbol(SymbolId),
    /// An opaque type of the host.
    Opaque(OpaqueId),
    /// A type alias.
    Alias(AliasId),
}

/// A type alias and how far the type it names is resolved.
#[derive(Debug, Clone)]
pub(crate) struct Alias<'p> {
    /// The declared name.
    pub(crate) name: String,
    /// The file that declares it.
    pub(crate) file: FileId,
    /// The span of the name.
    pub(crate) span: Span,
    /// The type as written.
    pub(crate) ty: ast::Type<'p>,
    /// The type parameters of the declaration.
    pub(crate) params: Vec<ParamId>,
    /// How far the type is resolved.
    pub(crate) state: AliasState,
    /// The doc comment of the declaration.
    pub(crate) doc: Option<String>,
}

/// A type alias as a checked program keeps it, for tools.
#[derive(Debug, Clone)]
pub(crate) struct AliasDef {
    pub(crate) name: String,
    pub(crate) file: FileId,
    pub(crate) span: Span,
    /// The type the alias names, once it is resolved.
    pub(crate) ty: Option<TypeId>,
    /// The doc comment of the declaration.
    pub(crate) doc: Option<String>,
}

/// The generic declaration whose types are being resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeclKey {
    Struct(StructId),
    Sum(SumId),
}

/// How far the type of an alias is resolved.
#[derive(Debug, Clone, Copy)]
pub(crate) enum AliasState {
    /// Not resolved yet.
    Pending,
    /// Being resolved, so a use now refers to the alias itself.
    InProgress,
    /// Resolved to this type.
    Done(TypeId),
}

/// The names a file declares or imports.
#[derive(Debug, Clone, Default)]
pub(crate) struct FileScope {
    /// The functions, `let` declarations and import aliases, by name.
    pub(crate) values: Values,
    /// The structs, sum types and symbol types, by name.
    pub(crate) types: BTreeMap<String, TypeItem>,
}

/// The functions, `let` declarations and import aliases of a file by name.
/// They are looked up far more often than they are listed, so they are kept in
/// no order, and [`Values::sorted`] is the only way to list them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Values(HashMap<String, ValueItem>);

impl Values {
    pub(crate) fn get(&self, name: &str) -> Option<&ValueItem> {
        self.0.get(name)
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    /// Adds an item in place of one that has the same name.
    fn insert(&mut self, name: String, item: ValueItem) {
        self.0.insert(name, item);
    }

    /// Returns every item in the order of the names.
    pub(crate) fn sorted(&self) -> Vec<(&str, &ValueItem)> {
        let mut items: Vec<_> = self.0.iter().map(|(name, item)| (&**name, item)).collect();
        items.sort_unstable_by_key(|(name, _)| *name);
        items
    }
}

/// A top-level function or `let`.
#[derive(Debug, Clone)]
pub(crate) struct Global {
    /// The declared name.
    pub(crate) name: String,
    /// The file that declares it.
    pub(crate) file: FileId,
    /// The span of the name.
    pub(crate) span: Span,
    /// The node index of the declaration, or that of the body of a function
    /// without one, which only an added expression is.
    pub(crate) node: usize,
    pub(crate) kind: GlobalKind,
}

/// Whether a top-level declaration is a function or a `let`, with what
/// is known about it.
#[derive(Debug, Clone)]
pub(crate) enum GlobalKind {
    /// A function and its signature.
    Fn(FnSig),
    /// A `let` and its type.
    Let(LetGlobal),
}

/// The signature of a top-level function.
#[derive(Debug, Clone)]
pub(crate) struct FnSig {
    /// The type parameters of the declaration.
    pub(crate) type_params: Vec<ParamId>,
    /// The parameters in declaration order.
    pub(crate) params: Arc<[ParamDef]>,
    /// The type of the function as a value, once it was asked for.
    pub(crate) ty: Option<TypeId>,
    /// The declared return type.
    pub(crate) ret: TypeId,
    /// The type of the body expression before it is coerced to `ret`.
    pub(crate) body_ret: TypeId,
    /// The locals the parameters are bound to in the body.
    pub(crate) binds: Vec<LocalId>,
    /// The read of an opaque field that leaves the body and the parameter
    /// defaults unchecked.
    pub(crate) unchecked: Option<Arc<Read>>,
}

/// A top-level `let`.
#[derive(Debug, Clone)]
pub(crate) struct LetGlobal {
    /// The type annotation, with its refinements.
    pub(crate) annotation: Option<TypeId>,
    /// How far its value is checked.
    pub(crate) state: LetState,
    /// The start of the declaration, for finding forward references.
    pub(crate) start: usize,
    /// The read of an opaque field that leaves the value unchecked.
    pub(crate) unchecked: Option<Arc<Read>>,
}

/// How far the type of a top-level `let` is known.
#[derive(Debug, Clone)]
pub(crate) enum LetState {
    /// The value is not checked yet.
    Pending,
    /// The value is being checked, so a use now depends on itself.
    InProgress,
    /// The value is checked: its type and the `self` fields it reads.
    Done { ty: TypeId, reads: Vec<SelfRead> },
}

/// A predicate that calls a function, resolved once every signature is
/// known.
pub(crate) struct PendingPredicate<'p> {
    /// The file the refinement is written in.
    pub(crate) file: FileId,
    /// The refinement the predicate belongs to.
    pub(crate) refinement: RefinementId,
    /// The type the refinement restricts.
    pub(crate) base: TypeId,
    /// The predicate as written.
    pub(crate) node: ast::NamedPredicate<'p>,
    /// The declaration that depends on the predicate function.
    pub(crate) owner: Option<Node>,
}

/// The arguments of a predicate call after the refined value, with the
/// parameter types they are checked against. They are checked once every
/// top-level `let` is, so that checking them never recurses through a
/// chain of `let` values.
pub(crate) struct PredicateArgs<'p> {
    /// The file the refinement is written in.
    pub(crate) file: FileId,
    /// The declaration that depends on what the arguments use.
    pub(crate) owner: Option<Node>,
    /// The binding whose type holds the refinement.
    pub(crate) reader: Option<LetKey>,
    /// Each argument with the type of its parameter.
    pub(crate) args: Vec<(Expr<'p>, TypeId)>,
}

fn token_name(token: Option<SyntaxToken<'_>>) -> Option<(&str, Span)> {
    token.map(|t| (t.text(), t.span()))
}

/// What [`Checker::changed`] does to a type.
#[derive(Clone, Copy)]
enum Change<'a> {
    /// Replaces the type parameters by the arguments at the same places.
    Params(&'a [ParamId], &'a [TypeId]),
    /// Removes the refinements.
    Unrefined,
}

impl<'p> Checker<'p> {
    /// Declares the opaque types of every host module the program imports
    /// in that module's file scope, so that a program can name them.
    pub(super) fn declare_opaque_types(&mut self) {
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
        for decl in self.host.registry.types.clone() {
            if !decl.opaque {
                continue;
            }
            let file = files.get(decl.module.as_str()).copied();
            let id = OpaqueId::new(self.types.opaques.len());
            self.types.opaques.push(OpaqueDef {
                name: decl.name.clone(),
                rust: Some(decl.id),
                file,
                span: None,
                doc: None,
            });
            let Some(file) = file else {
                continue;
            };
            if let Some(item) = self.scopes[file.index()].types.get(&decl.name).copied() {
                let span = match item {
                    TypeItem::Struct(s) => self.types.structure(s).span,
                    TypeItem::Sum(s) => self.types.sum(s).span,
                    TypeItem::Alias(a) => self.aliases[a.index()].span,
                    _ => Span { start: 0, end: 0 },
                };
                self.error(
                    file,
                    Diagnostic::error(
                        "E0306",
                        span,
                        format!(
                            "`{}` is declared here and registered as an opaque type by the host",
                            decl.name
                        ),
                    )
                    .with_help("rename the declaration or the opaque type"),
                );
                continue;
            }
            Arc::make_mut(&mut self.scopes[file.index()])
                .types
                .insert(decl.name, TypeItem::Opaque(id));
        }
    }

    /// Collects the names every file declares and imports, and builds the
    /// prelude scope.
    pub(super) fn declare(&mut self) {
        for (i, symbol) in self.host.symbols.iter().enumerate() {
            self.types.symbols.push(SymbolDef {
                name: symbol.name.clone(),
                words: symbol.words,
                strings: symbol.strings,
                constructor: symbol.constructor.clone(),
                values: symbol.values.clone(),
                complete: symbol.complete,
            });
            self.prelude
                .types
                .entry(symbol.name.clone())
                .or_insert(TypeItem::Symbol(SymbolId::new(i)));
        }
        let program = self.program;
        for i in 0..program.files.len() {
            self.declare_file(FileId::new(i));
        }
        for &file in &program.prelude {
            let scope = self.scopes[file.index()].clone();
            for (name, item) in scope.values.sorted() {
                if !self.prelude.values.contains(name) {
                    self.prelude.values.insert(name.to_owned(), *item);
                }
            }
            for (name, item) in &scope.types {
                self.prelude.types.entry(name.clone()).or_insert(*item);
            }
        }
        for (i, file) in program.files.iter().enumerate() {
            if file.role == Role::Part {
                continue;
            }
            self.check_prelude_shadowing(FileId::new(i));
        }
    }

    fn declare_file(&mut self, id: FileId) {
        let file = self.program.file(id);
        let mut scope = FileScope::default();
        // Most declarations of a file are functions and `let`s.
        let declared = file.parsed.file().items().count();
        scope.values.0.reserve(file.imports.len() + declared);
        for link in &file.imports {
            if let Some(first) = self.first_place(id, &scope, &link.alias) {
                self.duplicate(id, &link.alias, link.alias_span, first);
                continue;
            }
            scope
                .values
                .insert(link.alias.clone(), ValueItem::Module(link.target));
        }
        let mut type_spans: HashMap<&str, Span> = HashMap::new();
        let items = file
            .parsed
            .file()
            .items()
            .filter(|_| file.role != Role::Part);
        for item in items {
            if self.watch.stopped() {
                return;
            }
            match item {
                Item::Struct(decl) => {
                    let Some((name, span)) = token_name(decl.name()) else {
                        continue;
                    };
                    if !self.type_name_ok(id, name, span, &type_spans) {
                        continue;
                    }
                    type_spans.insert(name, span);
                    let sid = StructId::new(self.types.structs.len());
                    let params = self.decl_type_params(id, decl.type_params());
                    self.types.structs.push(StructDef {
                        name: name.into(),
                        file: id,
                        span,
                        fields: Vec::new(),
                        order: Vec::new(),
                        blocks: Vec::new(),
                        text: 0,
                        checks: Vec::new(),
                        doc: ast::doc_comment(decl.syntax()),
                        params,
                        decl: None,
                        args: Vec::new(),
                        filled: false,
                    });
                    scope.types.insert(name.to_owned(), TypeItem::Struct(sid));
                }
                Item::Type(decl) => {
                    let Some((name, span)) = token_name(decl.name()) else {
                        continue;
                    };
                    if !self.type_name_ok(id, name, span, &type_spans) {
                        continue;
                    }
                    type_spans.insert(name, span);
                    if let Some(ty) = decl.aliased() {
                        let alias = AliasId::new(self.aliases.len());
                        let params = self.decl_type_params(id, decl.type_params());
                        self.aliases.push(Alias {
                            name: name.to_owned(),
                            file: id,
                            span,
                            ty,
                            params,
                            state: AliasState::Pending,
                            doc: ast::doc_comment(decl.syntax()),
                        });
                        scope.types.insert(name.to_owned(), TypeItem::Alias(alias));
                        continue;
                    }
                    let sid = SumId::new(self.types.sums.len());
                    let params = self.decl_type_params(id, decl.type_params());
                    self.types.sums.push(SumDef {
                        name: name.into(),
                        file: id,
                        span,
                        variants: Vec::new(),
                        order: Vec::new(),
                        doc: ast::doc_comment(decl.syntax()),
                        node: decl.syntax().index(),
                        params,
                        decl: None,
                        args: Vec::new(),
                        filled: false,
                        builtin: false,
                    });
                    scope.types.insert(name.to_owned(), TypeItem::Sum(sid));
                }
                Item::Fn(decl) if decl.is_signature() && self.is_interface_module(id) => {}
                Item::Fn(decl) => {
                    let Some((name, span)) = token_name(decl.name()) else {
                        continue;
                    };
                    self.check_marker_name(id, name, span);
                    if name == PATH_CONSTRUCTOR {
                        self.error(
                            id,
                            Diagnostic::error("E0709", span, "`path` is the path constructor")
                                .with_help(
                                    "choose another name, because a call of `path(...)` always builds a path",
                                ),
                        );
                    }
                    if let Some(first) = self.first_place(id, &scope, name) {
                        self.duplicate(id, name, span, first);
                        continue;
                    }
                    let g = GlobalId::new(self.globals.len());
                    let type_params = self.decl_type_params(id, decl.type_params());
                    self.globals.push(Global {
                        name: name.to_owned(),
                        file: id,
                        span,
                        node: decl.syntax().index(),
                        kind: GlobalKind::Fn(FnSig {
                            type_params,
                            params: Arc::new([]),
                            ty: None,
                            ret: TypeId::ERROR,
                            body_ret: TypeId::ERROR,
                            binds: Vec::new(),
                            unchecked: None,
                        }),
                    });
                    scope.values.insert(name.to_owned(), ValueItem::Global(g));
                }
                Item::Stmt(Stmt::Let(decl)) => {
                    let Some((name, span)) = token_name(decl.name()) else {
                        continue;
                    };
                    if let Some(first) = self.first_place(id, &scope, name) {
                        self.duplicate(id, name, span, first);
                        continue;
                    }
                    let g = GlobalId::new(self.globals.len());
                    self.globals.push(Global {
                        name: name.to_owned(),
                        file: id,
                        span,
                        node: decl.syntax().index(),
                        kind: GlobalKind::Let(LetGlobal {
                            annotation: None,
                            state: LetState::Pending,
                            start: decl.syntax().span().start,
                            unchecked: None,
                        }),
                    });
                    scope.values.insert(name.to_owned(), ValueItem::Global(g));
                }
                Item::Import(_) | Item::Stmt(_) | Item::Opaque(_) => {}
            }
        }
        self.scopes[id.index()] = Arc::new(scope);
    }

    /// Returns where the function, `let` or import alias `name` of `scope`,
    /// which is the one of `file`, is declared.
    fn first_place(&self, file: FileId, scope: &FileScope, name: &str) -> Option<Span> {
        match scope.values.get(name)? {
            ValueItem::Global(g) => Some(self.globals[g.index()].span),
            ValueItem::Module(_) => {
                let mut links = self.program.file(file).imports.iter();
                Some(links.find(|link| link.alias == name)?.alias_span)
            }
        }
    }

    fn type_name_ok(
        &mut self,
        file: FileId,
        name: &str,
        span: Span,
        seen: &HashMap<&str, Span>,
    ) -> bool {
        if BUILTIN_TYPE_NAMES.contains(&name) {
            self.error(
                file,
                Diagnostic::error(
                    "E0301",
                    span,
                    format!("`{name}` is the name of a built-in type"),
                )
                .with_help("choose another name"),
            );
            return false;
        }
        if UNRESERVED_TYPE_NAMES.contains(&name) {
            self.report(
                Some(file),
                Diagnostic::warning(
                    "W0301",
                    span,
                    format!("`{name}` is also the name of a built-in type"),
                )
                .with_help("the declaration shadows the built-in type in this file"),
            );
        }
        if let Some(&first) = seen.get(name) {
            self.duplicate(file, name, span, first);
            return false;
        }
        true
    }

    /// Reports a function or payload variant named after a priority
    /// marker, because a bare call of that name is always the marker.
    fn check_marker_name(&mut self, file: FileId, name: &str, span: Span) {
        if PRIORITY_MARKERS.contains(&name) {
            self.error(
                file,
                Diagnostic::error("E0301", span, format!("`{name}` is a priority marker"))
                    .with_help(
                        "choose another name, because a call of this name is always the marker",
                    ),
            );
        }
    }

    pub(super) fn duplicate(&mut self, file: FileId, name: &str, span: Span, first: Span) {
        self.error(
            file,
            Diagnostic::error(
                "E0306",
                span,
                format!("`{name}` is declared more than once"),
            )
            .with_label(None, first, "first declared here")
            .with_help("rename or remove one of the declarations"),
        );
    }

    /// Reports declarations that reuse a name of the prelude or of a host
    /// symbol type.
    fn check_prelude_shadowing(&mut self, file: FileId) {
        let scope = self.scopes[file.index()].clone();
        for (name, item) in &scope.types {
            let Some(found) = self.prelude.types.get(name) else {
                continue;
            };
            if found == item {
                continue;
            }
            let span = match item {
                TypeItem::Struct(s) => self.types.structure(*s).span,
                TypeItem::Sum(s) => self.types.sum(*s).span,
                TypeItem::Alias(a) => self.aliases[a.index()].span,
                TypeItem::Symbol(_) | TypeItem::Opaque(_) => continue,
            };
            self.shadows_prelude(file, name, span);
        }
        for (name, item) in scope.values.sorted() {
            let ValueItem::Global(g) = item else {
                continue;
            };
            if self
                .prelude
                .values
                .get(name)
                .is_some_and(|found| found != item)
            {
                let span = self.globals[g.index()].span;
                self.shadows_prelude(file, name, span);
            }
        }
    }

    fn shadows_prelude(&mut self, file: FileId, name: &str, span: Span) {
        self.error(
            file,
            Diagnostic::error(
                "E0304",
                span,
                format!("`{name}` is already declared by the prelude"),
            )
            .with_help("choose another name"),
        );
    }

    /// Resolves the types of every field, variant, signature and annotated
    /// top-level `let`.
    pub(super) fn resolve_declarations(&mut self) {
        let program = self.program;
        for (i, file) in program.files.iter().enumerate() {
            let id = FileId::new(i);
            if file.role == Role::Part {
                continue;
            }
            let scope = self.scopes[i].clone();
            for item in file.parsed.file().items() {
                if self.watch.stopped() {
                    return;
                }
                match item {
                    Item::Struct(decl) => {
                        let Some(name) = decl.name() else { continue };
                        let Some(TypeItem::Struct(sid)) = scope.types.get(name.text()).copied()
                        else {
                            continue;
                        };
                        if self.types.structure(sid).span != name.span() {
                            continue;
                        }
                        self.resolve_struct(id, sid, decl);
                    }
                    Item::Type(decl) => {
                        let Some(name) = decl.name() else { continue };
                        match scope.types.get(name.text()).copied() {
                            Some(TypeItem::Sum(sid)) if self.types.sum(sid).span == name.span() => {
                                if !self.types.sum(sid).filled {
                                    self.resolve_sum(id, sid, decl);
                                }
                            }
                            Some(TypeItem::Alias(alias))
                                if self.aliases[alias.index()].span == name.span() =>
                            {
                                self.resolve_alias(alias);
                            }
                            _ => {}
                        }
                    }
                    Item::Fn(decl) => {
                        let Some(ValueItem::Global(g)) = decl
                            .name()
                            .and_then(|n| scope.values.get(n.text()).copied())
                        else {
                            continue;
                        };
                        if self.globals[g.index()].node == decl.syntax().index() {
                            self.resolve_fn(id, g, decl);
                        }
                    }
                    Item::Stmt(Stmt::Let(decl)) => {
                        let Some(ValueItem::Global(g)) = decl
                            .name()
                            .and_then(|n| scope.values.get(n.text()).copied())
                        else {
                            continue;
                        };
                        if self.globals[g.index()].node != decl.syntax().index() {
                            continue;
                        }
                        if let Some(ty) = decl.ty() {
                            let ty = self.resolve_type(id, ty, Some(Node::Global(g)));
                            if let GlobalKind::Let(l) = &mut self.globals[g.index()].kind {
                                l.annotation = Some(ty);
                            }
                        }
                    }
                    Item::Import(_) | Item::Stmt(_) | Item::Opaque(_) => {}
                }
            }
        }
        self.fill_pending();
        self.check_pending_predicates();
    }

    /// Adds the default expressions of every struct and sum that occurs in
    /// `types` to the call graph, for the termination rule.
    pub(super) fn depend_on_type_defaults(
        &mut self,
        owner: Node,
        types: &[TypeId],
        file: FileId,
        span: Span,
    ) {
        let mut work: Vec<TypeId> = types.to_vec();
        let mut covered = self.calls.covered.remove(&owner).unwrap_or_default();
        let mut seen = BTreeSet::new();
        let mut settled = true;
        while let Some(ty) = work.pop() {
            let ty = self.types.peel(self.types.resolve(ty));
            if !seen.insert(ty) {
                continue;
            }
            #[cfg(test)]
            crate::work::count();
            let nominal = match self.types.get(ty) {
                Type::List(t)
                | Type::Set(t)
                | Type::Option(t)
                | Type::Refined(t, _)
                | Type::FnName(t) => {
                    work.push(*t);
                    continue;
                }
                Type::Map(k, v) => {
                    work.extend([*k, *v]);
                    continue;
                }
                Type::Fn(params, ret) => {
                    work.extend(params.iter().chain([ret]));
                    continue;
                }
                Type::Var(_) => {
                    settled = false;
                    continue;
                }
                Type::Struct(s) => Nominal::Struct(*s),
                Type::Sum(s) => Nominal::Sum(*s),
                _ => continue,
            };
            if covered.contains(&nominal) {
                continue;
            }
            match nominal {
                Nominal::Struct(s) => {
                    let def = &self.types.structs[s.index()];
                    let decl = def.decl.unwrap_or(s);
                    self.calls
                        .depend(owner, Node::StructDefaults(decl), file, span);
                    work.extend(def.args.iter().copied());
                    work.extend(def.fields.iter().map(|field| field.ty));
                }
                Nominal::Sum(s) => {
                    let def = &self.types.sums[s.index()];
                    let decl = def.decl.unwrap_or(s);
                    if !self.types.sums[decl.index()].builtin {
                        self.calls
                            .depend(owner, Node::SumDefaults(decl), file, span);
                    }
                    work.extend(def.args.iter().copied());
                    for variant in &def.variants {
                        if let Some(fields) = &variant.fields {
                            work.extend(fields.iter().map(|field| field.ty));
                        }
                    }
                }
            }
        }
        if settled {
            covered.extend(seen.into_iter().filter_map(|ty| match self.types.get(ty) {
                Type::Struct(s) => Some(Nominal::Struct(*s)),
                Type::Sum(s) => Some(Nominal::Sum(*s)),
                _ => None,
            }));
        }
        self.calls.covered.insert(owner, covered);
    }

    /// Returns the instantiation of a generic sum that the expected type
    /// names, or the declaration itself.
    pub(super) fn variant_instantiation(&self, s: SumId, want: Option<TypeId>) -> Option<SumId> {
        if self.types.sums[s.index()].params.is_empty() {
            return Some(s);
        }
        let want = want?;
        match self.types.get(self.types.peel(want)) {
            Type::Sum(spec) if self.types.sums[spec.index()].decl == Some(s) => Some(*spec),
            _ => None,
        }
    }

    /// Creates the type parameters of a declaration, reporting duplicate
    /// and reserved names.
    fn decl_type_params(
        &mut self,
        file: FileId,
        list: Option<ast::TypeParamList<'p>>,
    ) -> Vec<ParamId> {
        let mut out = Vec::new();
        let mut seen: BTreeMap<String, Span> = BTreeMap::new();
        for token in list.into_iter().flat_map(ast::TypeParamList::params) {
            let name = token.text().to_owned();
            if let Some(&first) = seen.get(&name) {
                self.duplicate(file, &name, token.span(), first);
                continue;
            }
            if BUILTIN_TYPE_NAMES.contains(&name.as_str()) {
                self.error(
                    file,
                    Diagnostic::error(
                        "E0301",
                        token.span(),
                        format!("`{name}` is the name of a built-in type"),
                    )
                    .with_help("choose another name for the type parameter"),
                );
                continue;
            }
            seen.insert(name.clone(), token.span());
            out.push(self.types.fresh_param(name));
        }
        out
    }

    /// Makes the type parameters `params` the names in scope for type
    /// resolution, and returns the scope it replaced.
    pub(super) fn push_params(&mut self, params: &[ParamId]) -> Vec<(String, TypeId)> {
        let saved = std::mem::take(&mut self.param_scope);
        self.param_scope = params
            .iter()
            .map(|p| {
                (
                    self.types.param_name(*p).to_owned(),
                    self.types.intern(Type::Param(*p)),
                )
            })
            .collect();
        saved
    }

    pub(super) fn pop_params(&mut self, saved: Vec<(String, TypeId)>) {
        self.param_scope = saved;
    }

    /// Returns the type arguments of a declaration's own parameters.
    fn decl_args(&mut self, params: &[ParamId]) -> Vec<TypeId> {
        params
            .iter()
            .map(|p| self.types.intern(Type::Param(*p)))
            .collect()
    }

    fn resolve_struct(&mut self, file: FileId, sid: StructId, decl: ast::StructDecl<'p>) {
        let params = self.types.structs[sid.index()].params.clone();
        let saved = self.push_params(&params);
        let decl_args = self.decl_args(&params);
        self.decl_stack.push((DeclKey::Struct(sid), decl_args));
        let owner = Some(Node::StructDefaults(sid));
        let mut fields: Vec<FieldDef> = Vec::new();
        let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
        let mut keys: BTreeMap<Cow<'_, str>, (&str, Span)> = BTreeMap::new();
        for field in decl.fields() {
            let Some((name, span)) = token_name(field.name()) else {
                continue;
            };
            if let Some(&first) = seen.get(name) {
                self.duplicate(file, name, span, first);
                continue;
            }
            seen.insert(name, span);
            let hidden = field.hidden();
            let mut key = None;
            if let Some(literal) = field.key() {
                if literal
                    .parts()
                    .any(|part| matches!(part, ast::StrPart::Interp(_)))
                {
                    self.error(
                        file,
                        Diagnostic::error(
                            "E0309",
                            literal.syntax().span(),
                            format!("the key of `{name}` must be a string without interpolation"),
                        )
                        .with_help("a key is known without evaluating anything"),
                    );
                } else {
                    key = literal.value();
                }
            }
            if !hidden {
                let key = key.clone().map_or(Cow::Borrowed(name), Cow::Owned);
                if let Some(&(first, at)) = keys.get(&key) {
                    let mut diagnostic = Diagnostic::error(
                        "E0308",
                        span,
                        format!("`{name}` has the key `{key}`, which `{first}` has too"),
                    );
                    diagnostic = diagnostic.with_label(None, at, "first used here");
                    self.error(
                        file,
                        diagnostic.with_help("give one of the two fields another key"),
                    );
                } else {
                    keys.insert(key, (name, span));
                }
            }
            let opaque = self.opaque_requested(sid, name);
            let ty = match field.ty() {
                Some(ty) if !opaque => self.resolve_type(file, ty, owner),
                _ => TypeId::ERROR,
            };
            self.check_field_type(file, ty, field.ty().map_or(span, |t| t.syntax().span()));
            fields.push(FieldDef {
                name: name.to_owned(),
                span,
                ty,
                ty_span: field.ty().map_or(span, |t| t.syntax().span()),
                default: field.default().map(|d| d.syntax().index()),
                block: field.block_kind().map(|k| k.text().to_owned()),
                doc: ast::doc_comment(field.syntax()),
                opaque,
                key,
                hidden,
            });
        }
        let checks = decl
            .checks()
            .filter_map(|check| {
                let condition = check.condition()?.syntax().index();
                let message = check.message()?.syntax().index();
                Some(CheckDef {
                    condition,
                    message,
                    span: check.syntax().span(),
                })
            })
            .collect();
        self.types
            .hold(Nominal::Struct(sid), fields.iter().map(|field| field.ty));
        let def = &mut self.types.structs[sid.index()];
        def.fill(fields);
        def.checks = checks;
        self.decl_stack.pop();
        self.pop_params(saved);
    }

    fn check_field_type(&mut self, file: FileId, ty: TypeId, span: Span) {
        if self.types.has_code_outside_args(ty) {
            self.error(
                file,
                Diagnostic::error(
                    "E0412",
                    span,
                    format!("a field cannot hold `{}`", self.types.show(ty)),
                )
                .with_help(
                    "functions, parts and capabilities are not data, so pass them as parameters instead",
                ),
            );
        }
    }

    fn resolve_sum(&mut self, file: FileId, sid: SumId, decl: ast::TypeDecl<'p>) {
        let params = self.types.sums[sid.index()].params.clone();
        let saved = self.push_params(&params);
        let decl_args = self.decl_args(&params);
        self.decl_stack.push((DeclKey::Sum(sid), decl_args));
        let owner = Some(Node::SumDefaults(sid));
        let mut variants: Vec<VariantDef> = Vec::new();
        let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
        for variant in decl.variants() {
            let Some((name, span)) = token_name(variant.name()) else {
                continue;
            };
            if let Some(&first) = seen.get(name) {
                self.duplicate(file, name, span, first);
                continue;
            }
            seen.insert(name, span);
            if variant.params().is_some() {
                self.check_marker_name(file, name, span);
            }
            if BUILTIN_TYPE_NAMES.contains(&name) {
                self.error(
                    file,
                    Diagnostic::error(
                        "E0301",
                        span,
                        format!("the variant `{name}` is named like a built-in type"),
                    )
                    .with_help("Stav has no union types, so a sum with payloads, such as `| int(v: Int) | str(v: Str)`, holds one of several types"),
                );
            }
            let fields = variant.params().map(|params| {
                let params = self.resolve_params(file, params, owner, None);
                for (param, node) in params.iter().zip(
                    variant
                        .params()
                        .into_iter()
                        .flat_map(ast::ParamList::params),
                ) {
                    let span = node.ty().map_or(param.span, |t| t.syntax().span());
                    self.check_field_type(file, param.ty, span);
                }
                params
            });
            variants.push(VariantDef {
                name: name.to_owned(),
                span,
                fields,
                doc: ast::doc_comment(variant.syntax()),
            });
        }
        let payloads = variants
            .iter()
            .filter_map(|variant| variant.fields.as_ref());
        self.types
            .hold(Nominal::Sum(sid), payloads.flatten().map(|field| field.ty));
        self.types.sums[sid.index()].fill(variants);
        self.decl_stack.pop();
        self.pop_params(saved);
    }

    /// Resolves the parameters of a function, a variant or a lambda,
    /// reporting duplicate names and parameters without a type.
    pub(super) fn resolve_params(
        &mut self,
        file: FileId,
        params: ast::ParamList<'p>,
        owner: Option<Node>,
        inferred: Option<&[TypeId]>,
    ) -> Vec<ParamDef> {
        let mut out: Vec<ParamDef> = Vec::new();
        let mut seen = FirstSpans::default();
        for (index, param) in params.params().enumerate() {
            let Some((name, span)) = token_name(param.name()) else {
                continue;
            };
            if let Some(first) = seen.note(Cow::Borrowed(name), span) {
                self.duplicate(file, name, span, first);
                continue;
            }
            let ty = match param.ty() {
                Some(ty) => self.resolve_type(file, ty, owner),
                None => {
                    let expected = inferred.and_then(|ps| ps.get(index)).copied();
                    match expected {
                        Some(ty) if !self.types.has_error(ty) => ty,
                        // The call reports a lambda with more parameters than
                        // the function type it is checked against.
                        _ if inferred.is_some_and(|ps| index >= ps.len()) => TypeId::ERROR,
                        _ => {
                            self.error(
                                file,
                                Diagnostic::error(
                                    "E0430",
                                    span,
                                    format!("parameter `{name}` needs a type annotation"),
                                )
                                .with_help(format!("write `{name}: Type`")),
                            );
                            TypeId::ERROR
                        }
                    }
                }
            };
            out.push(ParamDef {
                name: name.to_owned(),
                span,
                ty,
                ty_span: param.ty().map_or(span, |t| t.syntax().span()),
                default: param.default().map(|d| d.syntax().index()),
            });
        }
        out
    }

    fn resolve_fn(&mut self, file: FileId, g: GlobalId, decl: ast::FnDecl<'p>) {
        let type_params = match &self.globals[g.index()].kind {
            GlobalKind::Fn(sig) => sig.type_params.clone(),
            GlobalKind::Let(_) => Vec::new(),
        };
        let saved = self.push_params(&type_params);
        let owner = Some(Node::Global(g));
        let params = decl
            .params()
            .map(|p| self.resolve_params(file, p, owner, None))
            .unwrap_or_default();
        let ret = match decl.return_type() {
            Some(ty) => self.resolve_type(file, ty, owner),
            None => TypeId::ERROR,
        };
        if let GlobalKind::Fn(sig) = &mut self.globals[g.index()].kind {
            sig.params = params.into();
            sig.ty = None;
            sig.ret = ret;
        }
        self.pop_params(saved);
    }

    /// Returns the type `ty` written in `file` denotes, reporting unknown
    /// names and invalid types. Function predicates in refinements become
    /// dependencies of `owner`.
    pub(super) fn resolve_type(
        &mut self,
        file: FileId,
        ty: ast::Type<'p>,
        owner: Option<Node>,
    ) -> TypeId {
        grow(|| match ty {
            ast::Type::Named(named) => self.resolve_named(file, named, owner),
            ast::Type::Fn(f) => {
                let params: Vec<TypeId> = f
                    .params()
                    .map(|p| self.resolve_type(file, p, owner))
                    .collect();
                let ret = match f.return_type() {
                    Some(r) => self.resolve_type(file, r, owner),
                    None => TypeId::ERROR,
                };
                self.types.intern(Type::Fn(params, ret))
            }
            ast::Type::Refined(refined) => {
                let Some(base) = refined.base() else {
                    return TypeId::ERROR;
                };
                let base = self.resolve_type(file, base, owner);
                let id = RefinementId::new(self.types.refinements.len());
                self.types.refinements.push(Refinement {
                    file,
                    span: refined.syntax().span(),
                    predicates: Vec::new(),
                });
                let mut predicates = Vec::new();
                for predicate in refined.predicates() {
                    if let Some(p) = self.predicate(file, base, predicate, id, owner) {
                        predicates.push(p);
                    }
                }
                self.types.refinements[id.index()].predicates = predicates;
                self.types.intern(Type::Refined(base, id))
            }
        })
    }

    fn resolve_named(
        &mut self,
        file: FileId,
        named: ast::NamedType<'p>,
        owner: Option<Node>,
    ) -> TypeId {
        let Some(path) = named.path() else {
            return TypeId::ERROR;
        };
        let segments: Vec<SyntaxToken<'p>> = path.segments().collect();
        let span = path.syntax().span();
        let args: Vec<ast::Type<'p>> = named.args().collect();
        let item = match segments.as_slice() {
            [name] => {
                let name = name.text();
                if let Some((_, ty)) = self.param_scope.iter().find(|(n, _)| n == name) {
                    let ty = *ty;
                    if !args.is_empty() {
                        self.error(
                            file,
                            Diagnostic::error(
                                "E0444",
                                named.syntax().span(),
                                format!("`{name}` takes no type arguments"),
                            ),
                        );
                    }
                    return ty;
                }
                if BUILTIN_TYPE_NAMES.contains(&name) {
                    return self.builtin_type(file, name, &args, named.syntax().span(), owner);
                }
                let declared = self.lookup_type(file, name);
                if declared.is_none() && UNRESERVED_TYPE_NAMES.contains(&name) {
                    return self.builtin_type(file, name, &args, named.syntax().span(), owner);
                }
                declared
            }
            [alias, name] => match self.scopes[file.index()].values.get(alias.text()) {
                Some(ValueItem::Module(Some(module))) => {
                    self.scopes[module.index()].types.get(name.text()).copied()
                }
                Some(ValueItem::Module(None)) => return TypeId::ERROR,
                _ => {
                    self.suggest(
                        file,
                        Diagnostic::error(
                            "E0302",
                            alias.span(),
                            format!("unknown module `{}`", alias.text()),
                        ),
                        alias.span(),
                        self.suggest_module(file, alias.text()),
                    );
                    return TypeId::ERROR;
                }
            },
            _ => return TypeId::ERROR,
        };
        if let Some(item) = item {
            self.type_refs.push((file, path.syntax().index(), item));
        }
        let Some(item) = item else {
            let name = segments.last().map_or("", |t| t.text());
            let help = self.suggest_type(file, &segments);
            self.suggest(
                file,
                Diagnostic::error("E0302", span, format!("unknown type `{name}`")),
                last_span(&segments, span),
                help,
            );
            return TypeId::ERROR;
        };
        let arity = match item {
            TypeItem::Struct(s) => self.types.structs[s.index()].params.len(),
            TypeItem::Sum(s) => self.types.sums[s.index()].params.len(),
            TypeItem::Alias(a) => self.aliases[a.index()].params.len(),
            _ => 0,
        };
        if args.len() != arity {
            let message = match arity {
                0 => format!("`{}` takes no type arguments", path.syntax().text()),
                1 => format!("`{}` takes one type argument", path.syntax().text()),
                n => format!("`{}` takes {n} type arguments", path.syntax().text()),
            };
            self.error(
                file,
                Diagnostic::error("E0444", named.syntax().span(), message),
            );
            for arg in &args {
                self.resolve_type(file, *arg, owner);
            }
            return TypeId::ERROR;
        }
        let resolved: Vec<TypeId> = args
            .iter()
            .map(|arg| self.resolve_type(file, *arg, owner))
            .collect();
        let arg_spans: Vec<Span> = args.iter().map(|arg| arg.syntax().span()).collect();
        match item {
            TypeItem::Struct(s) if arity == 0 => self.types.intern(Type::Struct(s)),
            TypeItem::Struct(s) => {
                self.specialize_struct(s, &resolved, &arg_spans, file, span, true)
            }
            TypeItem::Sum(s) if arity == 0 => self.types.intern(Type::Sum(s)),
            TypeItem::Sum(s) => self.specialize_sum(s, &resolved, &arg_spans, file, span, true),
            TypeItem::Symbol(s) => self.types.intern(Type::Symbol(s)),
            TypeItem::Opaque(o) => self.types.intern(Type::Opaque(o)),
            TypeItem::Alias(alias) => {
                let Some(base) = self.resolve_alias(alias) else {
                    let name = self.aliases[alias.index()].name.clone();
                    self.error(
                        file,
                        Diagnostic::error("E0410", span, format!("`{name}` refers to itself"))
                            .with_help("an alias names another type, so it cannot contain itself"),
                    );
                    return TypeId::ERROR;
                };
                if let Some(owner) = owner {
                    self.calls.depend(owner, Node::Alias(alias), file, span);
                }
                if arity == 0 {
                    base
                } else {
                    self.check_type_args(&resolved, &arg_spans, file);
                    let params = self.aliases[alias.index()].params.clone();
                    self.substitute(base, &params, &resolved, span)
                }
            }
        }
    }

    /// Reports `E0412` for a type argument that holds a function, a part or
    /// a capability, except inside an `FnName`.
    fn check_type_args(&mut self, args: &[TypeId], spans: &[Span], file: FileId) {
        for (arg, at) in args.iter().zip(spans) {
            if self.types.has_code_outside_args(*arg) {
                self.error(
                    file,
                    Diagnostic::error(
                        "E0412",
                        *at,
                        format!("a type argument cannot be `{}`", self.types.show(*arg)),
                    )
                    .with_help("functions, parts and capabilities are not data"),
                );
                return;
            }
        }
    }

    /// Returns the instantiation of a generic struct with `args`.
    pub(super) fn specialize_struct(
        &mut self,
        decl: StructId,
        args: &[TypeId],
        arg_spans: &[Span],
        file: FileId,
        span: Span,
        check: bool,
    ) -> TypeId {
        if self.alias_depth == 0
            && let Some((_, decl_args)) = self
                .decl_stack
                .iter()
                .rev()
                .find(|(key, _)| *key == DeclKey::Struct(decl))
            && decl_args.as_slice() != args
        {
            let name = self.types.structs[decl.index()].name.clone();
            self.error(
                file,
                Diagnostic::error(
                    "E0410",
                    span,
                    format!(
                        "`{name}` refers to itself with other type arguments",
                        name = name.show()
                    ),
                )
                .with_help(
                    "a generic declaration may refer to itself only with its own type parameters",
                ),
            );
            return TypeId::ERROR;
        }
        if let Some(&id) = self.types.struct_specs.get(&(decl, args.to_vec())) {
            return self.types.intern(Type::Struct(id));
        }
        if self.types.structs.len() + self.types.sums.len() > 100_000 {
            self.error(
                file,
                Diagnostic::error(
                    "E0410",
                    span,
                    "a generic declaration is instantiated too many times",
                )
                .with_help(
                    "the declarations instantiate each other with ever larger type arguments",
                ),
            );
            return TypeId::ERROR;
        }
        if check {
            self.check_type_args(args, arg_spans, file);
        }
        let base = self.types.structs[decl.index()].clone();
        let name = self.types.instance_name(&base.name, args);
        let id = StructId::new(self.types.structs.len());
        self.types.structs.push(StructDef {
            name,
            file: base.file,
            span: base.span,
            fields: Vec::new(),
            order: Vec::new(),
            blocks: Vec::new(),
            text: 0,
            checks: Vec::new(),
            doc: base.doc.clone(),
            params: Vec::new(),
            decl: Some(decl),
            args: args.to_vec(),
            filled: false,
        });
        self.types.struct_specs.insert((decl, args.to_vec()), id);
        self.struct_pending.push(id);
        if base.filled {
            self.fill_struct(id);
        }
        self.types.intern(Type::Struct(id))
    }

    /// Returns the instantiation of a generic sum with `args`.
    pub(super) fn specialize_sum(
        &mut self,
        decl: SumId,
        args: &[TypeId],
        arg_spans: &[Span],
        file: FileId,
        span: Span,
        check: bool,
    ) -> TypeId {
        if self.alias_depth == 0
            && let Some((_, decl_args)) = self
                .decl_stack
                .iter()
                .rev()
                .find(|(key, _)| *key == DeclKey::Sum(decl))
            && decl_args.as_slice() != args
        {
            let name = self.types.sums[decl.index()].name.clone();
            self.error(
                file,
                Diagnostic::error(
                    "E0410",
                    span,
                    format!(
                        "`{name}` refers to itself with other type arguments",
                        name = name.show()
                    ),
                )
                .with_help(
                    "a generic declaration may refer to itself only with its own type parameters",
                ),
            );
            return TypeId::ERROR;
        }
        if let Some(&id) = self.types.sum_specs.get(&(decl, args.to_vec())) {
            return self.types.intern(Type::Sum(id));
        }
        if self.types.structs.len() + self.types.sums.len() > 100_000 {
            self.error(
                file,
                Diagnostic::error(
                    "E0410",
                    span,
                    "a generic declaration is instantiated too many times",
                )
                .with_help(
                    "the declarations instantiate each other with ever larger type arguments",
                ),
            );
            return TypeId::ERROR;
        }
        if check {
            self.check_type_args(args, arg_spans, file);
        }
        let base = self.types.sums[decl.index()].clone();
        let name = self.types.instance_name(&base.name, args);
        let id = SumId::new(self.types.sums.len());
        self.types.sums.push(SumDef {
            name,
            file: base.file,
            span: base.span,
            variants: Vec::new(),
            order: Vec::new(),
            doc: base.doc.clone(),
            node: base.node,
            params: Vec::new(),
            decl: Some(decl),
            args: args.to_vec(),
            filled: false,
            builtin: false,
        });
        self.types.sum_specs.insert((decl, args.to_vec()), id);
        self.sum_pending.push(id);
        if base.filled {
            self.fill_sum(id);
        }
        self.types.intern(Type::Sum(id))
    }

    /// Fills the fields of a struct instantiation from its declaration.
    fn fill_struct(&mut self, id: StructId) {
        if self.types.structs[id.index()].filled {
            return;
        }
        let Some(decl) = self.types.structs[id.index()].decl else {
            return;
        };
        if !self.types.structs[decl.index()].filled {
            self.struct_pending.push(id);
            return;
        }
        let base = self.types.structs[decl.index()].clone();
        let args = self.types.structs[id.index()].args.clone();
        self.decl_stack.push((DeclKey::Struct(decl), args.clone()));
        let mut fields = Vec::with_capacity(base.fields.len());
        for field in &base.fields {
            let mut field = field.clone();
            field.ty = self.substitute(field.ty, &base.params, &args, field.ty_span);
            fields.push(field);
        }
        let def = &mut self.types.structs[id.index()];
        def.fill(fields);
        def.checks = base.checks.clone();
        self.decl_stack.pop();
    }

    /// Resolves a sum declaration that a key type uses before its own item
    /// is reached, and fills the instantiation the key names.
    fn ensure_sum_resolved(&mut self, sid: SumId) {
        let Some(def) = self.types.sums.get(sid.index()) else {
            return;
        };
        let decl = def.decl.unwrap_or(sid);
        if self.types.sums[decl.index()].filled {
            if sid != decl && !self.types.sums[sid.index()].filled {
                self.fill_sum(sid);
            }
            return;
        }
        if self
            .decl_stack
            .iter()
            .any(|(key, _)| *key == DeclKey::Sum(decl))
        {
            return;
        }
        let file = self.types.sums[decl.index()].file;
        let node = self.types.sums[decl.index()].node;
        let Some(decl_ast) = self
            .program
            .file(file)
            .parsed
            .tree
            .node(node)
            .and_then(ast::TypeDecl::cast)
        else {
            return;
        };
        self.resolve_sum(file, decl, decl_ast);
        if sid != decl && !self.types.sums[sid.index()].filled {
            self.fill_sum(sid);
        }
    }

    /// Fills the variants of a sum instantiation from its declaration.
    fn fill_sum(&mut self, id: SumId) {
        if self.types.sums[id.index()].filled {
            return;
        }
        let Some(decl) = self.types.sums[id.index()].decl else {
            return;
        };
        if !self.types.sums[decl.index()].filled {
            self.sum_pending.push(id);
            return;
        }
        let base = self.types.sums[decl.index()].clone();
        let args = self.types.sums[id.index()].args.clone();
        self.decl_stack.push((DeclKey::Sum(decl), args.clone()));
        let mut variants = Vec::with_capacity(base.variants.len());
        for variant in &base.variants {
            let mut variant = variant.clone();
            if let Some(fields) = &mut variant.fields {
                for field in fields {
                    field.ty = self.substitute(field.ty, &base.params, &args, field.ty_span);
                }
            }
            variants.push(variant);
        }
        self.types.sums[id.index()].fill(variants);
        self.decl_stack.pop();
    }

    fn fill_pending(&mut self) {
        loop {
            let next = self
                .struct_pending
                .pop()
                .map(DeclKey::Struct)
                .or_else(|| self.sum_pending.pop().map(DeclKey::Sum));
            let Some(next) = next else { break };
            match next {
                DeclKey::Struct(id) if !self.types.structs[id.index()].filled => {
                    self.fill_struct(id)
                }
                DeclKey::Sum(id) if !self.types.sums[id.index()].filled => self.fill_sum(id),
                _ => {}
            }
        }
    }

    /// Unifies two types, binding inference variables to types without
    /// refinements, and undoes every binding if they do not unify.
    pub(super) fn unify(&mut self, a: TypeId, b: TypeId) -> bool {
        if a == b {
            return true;
        }
        let mut trail = Trail::default();
        let ok = self.unify_in(a, b, &mut trail);
        if !ok {
            for (var, old) in trail.bound.into_iter().rev() {
                self.types.vars[var.index()] = old;
            }
        }
        ok
    }

    fn unify_in(&mut self, a: TypeId, b: TypeId, trail: &mut Trail) -> bool {
        let (a, b) = (self.types.resolve(a), self.types.resolve(b));
        let (a, b) = (self.types.peel(a), self.types.peel(b));
        if a == b || trail.unified.contains(&(a, b)) {
            return true;
        }
        #[cfg(test)]
        crate::work::count();
        if self.types.has_error(a) || self.types.has_error(b) {
            return true;
        }
        let ok = match (self.types.get(a).clone(), self.types.get(b).clone()) {
            (Type::Var(var), _) => {
                let old = self.types.vars[var.index()];
                self.types.vars[var.index()] = Some(self.unrefined(b));
                trail.bound.push((var, old));
                true
            }
            (_, Type::Var(var)) => {
                let old = self.types.vars[var.index()];
                self.types.vars[var.index()] = Some(self.unrefined(a));
                trail.bound.push((var, old));
                true
            }
            (Type::List(x), Type::List(y))
            | (Type::Set(x), Type::Set(y))
            | (Type::Option(x), Type::Option(y))
            | (Type::FnName(x), Type::FnName(y)) => self.unify_in(x, y, trail),
            (Type::Map(k1, v1), Type::Map(k2, v2)) => {
                self.unify_in(k1, k2, trail) && self.unify_in(v1, v2, trail)
            }
            (Type::Fn(p1, r1), Type::Fn(p2, r2)) => {
                p1.len() == p2.len()
                    && p1
                        .iter()
                        .zip(&p2)
                        .all(|(x, y)| self.unify_in(*x, *y, trail))
                    && self.unify_in(r1, r2, trail)
            }
            (Type::Struct(x), Type::Struct(y)) => {
                self.unify_nominal(true, x.index(), y.index(), trail)
            }
            (Type::Sum(x), Type::Sum(y)) => self.unify_nominal(false, x.index(), y.index(), trail),
            (Type::Param(x), Type::Param(y)) => x == y,
            _ => false,
        };
        if ok {
            trail.unified.insert((a, b));
        }
        ok
    }

    /// Unifies two struct or sum types, which must instantiate the same
    /// declaration with arguments that unify.
    fn unify_nominal(&mut self, is_struct: bool, x: usize, y: usize, trail: &mut Trail) -> bool {
        if x == y {
            return true;
        }
        if is_struct {
            let first = &self.types.structs[x];
            let second = &self.types.structs[y];
            let (Some(decl_x), Some(decl_y)) = (first.decl, second.decl) else {
                return false;
            };
            if decl_x != decl_y || first.args.len() != second.args.len() {
                return false;
            }
            let args_x = first.args.clone();
            let args_y = second.args.clone();
            return args_x
                .iter()
                .zip(&args_y)
                .all(|(a, b)| self.unify_in(*a, *b, trail));
        }
        let first = &self.types.sums[x];
        let second = &self.types.sums[y];
        let (Some(decl_x), Some(decl_y)) = (first.decl, second.decl) else {
            return false;
        };
        if decl_x != decl_y || first.args.len() != second.args.len() {
            return false;
        }
        let args_x = first.args.clone();
        let args_y = second.args.clone();
        args_x
            .iter()
            .zip(&args_y)
            .all(|(a, b)| self.unify_in(*a, *b, trail))
    }

    /// Returns `ty` with every inference variable resolved and every
    /// instantiation rebuilt from its resolved arguments.
    pub(super) fn zonk(&mut self, ty: TypeId, span: Span) -> TypeId {
        self.substitute(ty, &[], &[], span)
    }

    /// Returns `ty` with the type parameters `params` replaced by `args`.
    pub(super) fn substitute(
        &mut self,
        ty: TypeId,
        params: &[ParamId],
        args: &[TypeId],
        span: Span,
    ) -> TypeId {
        let change = Change::Params(params, args);
        self.changed(ty, change, span, &mut BTreeMap::new())
    }

    /// Returns `ty` without its refinements at every depth, for a type that
    /// nobody wrote. The refinements inside a declaration stay.
    pub(super) fn unrefined(&mut self, ty: TypeId) -> TypeId {
        let span = Span { start: 0, end: 0 };
        self.changed(ty, Change::Unrefined, span, &mut BTreeMap::new())
    }

    /// Applies `change` to `ty`, whose parts `done` holds with what they
    /// became, so that a part which occurs often is rebuilt once.
    fn changed(
        &mut self,
        ty: TypeId,
        change: Change<'_>,
        span: Span,
        done: &mut BTreeMap<TypeId, TypeId>,
    ) -> TypeId {
        let ty = self.types.resolve(ty);
        let open = self.types.is_open(ty);
        let known = match change {
            Change::Params(..) if !open => return ty,
            Change::Unrefined if !open => self.unrefined.get(&ty),
            _ => done.get(&ty),
        };
        if let Some(&replaced) = known {
            return replaced;
        }
        #[cfg(test)]
        crate::work::count();
        let replaced = grow(|| match self.types.get(ty).clone() {
            Type::Param(p) => match change {
                Change::Params(params, args) => params
                    .iter()
                    .position(|param| *param == p)
                    .and_then(|index| args.get(index).copied())
                    .map(|arg| self.types.resolve(arg))
                    .unwrap_or(ty),
                Change::Unrefined => ty,
            },
            Type::List(t) => {
                let t = self.changed(t, change, span, done);
                self.types.list(t)
            }
            Type::Set(t) => {
                let t = self.changed(t, change, span, done);
                self.types.set(t)
            }
            Type::Option(t) => {
                let t = self.changed(t, change, span, done);
                self.types.intern(Type::Option(t))
            }
            Type::Map(k, v) => {
                let k = self.changed(k, change, span, done);
                let v = self.changed(v, change, span, done);
                self.types.map(k, v)
            }
            Type::Fn(ps, ret) => {
                let ps: Vec<TypeId> = ps
                    .iter()
                    .map(|p| self.changed(*p, change, span, done))
                    .collect();
                let ret = self.changed(ret, change, span, done);
                self.types.intern(Type::Fn(ps, ret))
            }
            Type::FnName(f) => {
                let f = self.changed(f, change, span, done);
                self.types.intern(Type::FnName(f))
            }
            Type::Refined(base, refinement) => {
                let base = self.changed(base, change, span, done);
                match change {
                    Change::Params(..) => self.types.intern(Type::Refined(base, refinement)),
                    Change::Unrefined => base,
                }
            }
            Type::Struct(s) => {
                let def = self.types.structs[s.index()].clone();
                if let Some(decl) = def.decl {
                    let current = def.args.clone();
                    let next: Vec<TypeId> = current
                        .iter()
                        .map(|arg| self.changed(*arg, change, span, done))
                        .collect();
                    if next == current {
                        ty
                    } else {
                        self.specialize_struct(decl, &next, &[], def.file, span, false)
                    }
                } else {
                    ty
                }
            }
            Type::Sum(s) => {
                let def = self.types.sums[s.index()].clone();
                if let Some(decl) = def.decl {
                    let current = def.args.clone();
                    let next: Vec<TypeId> = current
                        .iter()
                        .map(|arg| self.changed(*arg, change, span, done))
                        .collect();
                    if next == current {
                        ty
                    } else {
                        self.specialize_sum(decl, &next, &[], def.file, span, false)
                    }
                } else {
                    ty
                }
            }
            _ => ty,
        });
        if open {
            done.insert(ty, replaced);
        } else {
            self.unrefined.insert(ty, replaced);
        }
        replaced
    }

    /// Returns the type an alias names, resolving it on first use, or
    /// `None` while it is being resolved, when a use refers to the alias
    /// itself.
    pub(super) fn resolve_alias(&mut self, alias: AliasId) -> Option<TypeId> {
        match self.aliases[alias.index()].state {
            AliasState::Done(ty) => return Some(ty),
            AliasState::InProgress => return None,
            AliasState::Pending => {}
        }
        self.aliases[alias.index()].state = AliasState::InProgress;
        let Alias {
            file, ty, params, ..
        } = self.aliases[alias.index()].clone();
        let saved = self.push_params(&params);
        self.alias_depth += 1;
        let resolved = if self.unknown_variant_like(alias) {
            TypeId::ERROR
        } else {
            self.resolve_type(file, ty, Some(Node::Alias(alias)))
        };
        self.alias_depth -= 1;
        self.pop_params(saved);
        self.aliases[alias.index()].state = AliasState::Done(resolved);
        Some(resolved)
    }

    /// Reports an alias of a bare type name that names no type, such as
    /// `type Color = Red`, which was most likely meant as a sum with one
    /// variant.
    fn unknown_variant_like(&mut self, alias: AliasId) -> bool {
        let Alias { name, file, ty, .. } = self.aliases[alias.index()].clone();
        let ast::Type::Named(named) = ty else {
            return false;
        };
        let Some(path) = named.path() else {
            return false;
        };
        let segments: Vec<SyntaxToken<'p>> = path.segments().collect();
        let [variant] = segments.as_slice() else {
            return false;
        };
        let text = variant.text();
        if named.args().next().is_some()
            || BUILTIN_TYPE_NAMES.contains(&text)
            || UNRESERVED_TYPE_NAMES.contains(&text)
            || self.param_scope.iter().any(|(name, _)| name == text)
            || self.lookup_type(file, text).is_some()
        {
            return false;
        }
        self.error(
            file,
            Diagnostic::error("E0302", variant.span(), format!("unknown type `{text}`")).with_help(
                format!(
                    "write `type {name} = | {text}` to declare a sum with one variant `{text}`"
                ),
            ),
        );
        true
    }

    /// Returns the struct, sum or symbol type that an alias names, or the
    /// alias itself when it names another kind of type. Every other item
    /// is returned as it is.
    pub(super) fn expand_alias(&self, item: TypeItem) -> TypeItem {
        let TypeItem::Alias(alias) = item else {
            return item;
        };
        let AliasState::Done(ty) = self.aliases[alias.index()].state else {
            return item;
        };
        match self.types.get(self.types.peel(ty)) {
            Type::Struct(s) => TypeItem::Struct(*s),
            Type::Sum(s) => TypeItem::Sum(*s),
            Type::Symbol(s) => TypeItem::Symbol(*s),
            Type::Opaque(o) => TypeItem::Opaque(*o),
            _ => item,
        }
    }

    /// Looks a type name up in a file, then in the prelude, then in the
    /// built-in `Result`.
    pub(super) fn lookup_type(&self, file: FileId, name: &str) -> Option<TypeItem> {
        self.scopes[file.index()]
            .types
            .get(name)
            .or_else(|| self.prelude.types.get(name))
            .copied()
            .or_else(|| (name == "Result").then_some(TypeItem::Sum(self.types.result_sum)))
    }

    fn suggest_type(&self, file: FileId, segments: &[SyntaxToken<'_>]) -> Option<Suggestion> {
        if !self.may_suggest() {
            return None;
        }
        let name = segments.last().map_or("", |t| t.text());
        let candidates: Vec<&str> = if segments.len() == 2 {
            match self.scopes[file.index()].values.get(segments[0].text()) {
                Some(ValueItem::Module(Some(m))) => self.scopes[m.index()]
                    .types
                    .keys()
                    .map(String::as_str)
                    .collect(),
                _ => Vec::new(),
            }
        } else {
            self.scopes[file.index()]
                .types
                .keys()
                .chain(self.prelude.types.keys())
                .map(String::as_str)
                .chain(BUILTIN_TYPE_NAMES)
                .chain(UNRESERVED_TYPE_NAMES)
                .chain(self.param_scope.iter().map(|(name, _)| name.as_str()))
                .collect()
        };
        self.did_you_mean(name, candidates)
    }

    fn suggest_module(&self, file: FileId, name: &str) -> Option<Suggestion> {
        if !self.may_suggest() {
            return None;
        }
        let values = self.scopes[file.index()].values.sorted();
        let candidates = values
            .into_iter()
            .filter(|(_, item)| matches!(item, ValueItem::Module(_)))
            .map(|(name, _)| name);
        self.did_you_mean(name, candidates)
    }

    fn builtin_type(
        &mut self,
        file: FileId,
        name: &str,
        args: &[ast::Type<'p>],
        span: Span,
        owner: Option<Node>,
    ) -> TypeId {
        let arity = match name {
            "List" | "Set" | "Option" | "Ref" | "Part" | "FnName" => 1,
            "Map" => 2,
            "Fn" => {
                self.error(
                    file,
                    Diagnostic::error("E0444", span, "`Fn` needs parameter and return types")
                        .with_help("write `Fn(A, B) -> R`"),
                );
                return TypeId::ERROR;
            }
            _ => 0,
        };
        if args.len() != arity {
            let message = match arity {
                0 => format!("`{name}` takes no type arguments"),
                1 => format!("`{name}` takes one type argument"),
                _ => format!("`{name}` takes two type arguments"),
            };
            self.error(file, Diagnostic::error("E0444", span, message));
            return TypeId::ERROR;
        }
        let resolved: Vec<TypeId> = args
            .iter()
            .map(|a| self.resolve_type(file, *a, owner))
            .collect();
        let arg_span = |i: usize| args.get(i).map_or(span, |a| a.syntax().span());
        match name {
            "Bool" => TypeId::BOOL,
            "Int" => TypeId::INT,
            "Float" => TypeId::FLOAT,
            "Str" => TypeId::STR,
            "Bytes" => TypeId::BYTES,
            "Path" => TypeId::PATH,
            "Data" => TypeId::DATA,
            "List" => self.types.list(resolved[0]),
            "Set" => {
                if let Type::Sum(s) = self.types.get(self.types.peel(resolved[0])).clone() {
                    self.ensure_sum_resolved(s);
                }
                if !self.types.is_key(resolved[0]) {
                    self.not_key(file, resolved[0], arg_span(0), "a set element");
                    return TypeId::ERROR;
                }
                self.types.set(resolved[0])
            }
            "Map" => {
                if let Type::Sum(s) = self.types.get(self.types.peel(resolved[0])).clone() {
                    self.ensure_sum_resolved(s);
                }
                if !self.types.is_map_key(resolved[0]) {
                    self.not_key(file, resolved[0], arg_span(0), "a map key");
                    return TypeId::ERROR;
                }
                self.types.map(resolved[0], resolved[1])
            }
            "Option" => {
                if self.types.unwrap_option(resolved[0]).is_some() {
                    self.error(
                        file,
                        Diagnostic::error("E0413", span, "options cannot be nested")
                            .with_help("use a single `Option`"),
                    );
                    return TypeId::ERROR;
                }
                if resolved[0] == TypeId::ERROR {
                    return TypeId::ERROR;
                }
                self.types.intern(Type::Option(resolved[0]))
            }
            "Ref" | "Part" => {
                let Some(target) = self.types.as_struct(resolved[0]) else {
                    if !self.types.has_error(resolved[0]) {
                        self.error(
                            file,
                            Diagnostic::error(
                                "E0401",
                                arg_span(0),
                                format!(
                                    "`{name}` needs a struct type, found `{}`",
                                    self.types.show(resolved[0])
                                ),
                            ),
                        );
                    }
                    return TypeId::ERROR;
                };
                if name == "Ref" {
                    self.ref_uses.push((file, span, target));
                    self.types.intern(Type::Ref(target))
                } else {
                    self.types.intern(Type::Part(target))
                }
            }
            "FnName" => {
                if self.types.has_error(resolved[0]) {
                    return TypeId::ERROR;
                }
                if !matches!(self.types.get(self.types.peel(resolved[0])), Type::Fn(..)) {
                    self.error(
                        file,
                        Diagnostic::error(
                            "E0401",
                            arg_span(0),
                            format!(
                                "`FnName` needs a function type, found `{}`",
                                self.types.show(resolved[0])
                            ),
                        )
                        .with_help("write `FnName<Fn(A) -> R>`"),
                    );
                    return TypeId::ERROR;
                }
                self.types.intern(Type::FnName(resolved[0]))
            }
            _ => TypeId::ERROR,
        }
    }

    fn not_key(&mut self, file: FileId, ty: TypeId, span: Span, what: &str) {
        if self.types.has_error(ty) {
            return;
        }
        let help = if what == "a map key" {
            "map keys are `Str` or a sum type whose variants have no fields"
        } else {
            "set elements are `Bool`, `Int`, `Str`, `Path`, sum types without fields, symbol types or `Ref<T>`"
        };
        self.error(
            file,
            Diagnostic::error(
                "E0411",
                span,
                format!("`{}` cannot be {what}", self.types.show(ty)),
            )
            .with_help(help),
        );
    }

    fn predicate(
        &mut self,
        file: FileId,
        base: TypeId,
        predicate: ast::Predicate<'p>,
        refinement: RefinementId,
        owner: Option<Node>,
    ) -> Option<Predicate> {
        let span = predicate.syntax().span();
        let plain = self.types.peel(base);
        let kind = self.types.get(plain).clone();
        let measured = matches!(
            kind,
            Type::Str | Type::List(_) | Type::Set(_) | Type::Map(..)
        );
        if kind == Type::Error {
            return None;
        }
        match predicate {
            ast::Predicate::Range(range) => {
                let numeric = matches!(kind, Type::Int | Type::Float);
                if !numeric && !measured {
                    self.error(
                        file,
                        Diagnostic::error(
                            "E0401",
                            span,
                            format!(
                                "a range applies to numbers, strings and collections, not `{}`",
                                self.types.show(base)
                            ),
                        ),
                    );
                    return None;
                }
                let start = self.bound(file, range.start(), &kind)?;
                let end = self.bound(file, range.end(), &kind)?;
                Some(Predicate::Range {
                    start,
                    end,
                    inclusive: range.is_inclusive(),
                    length: measured,
                })
            }
            ast::Predicate::Named(named) => {
                let segments: Vec<SyntaxToken<'p>> = named.segments().collect();
                let args: Vec<ast::Arg<'p>> =
                    named.args().map(|a| a.args().collect()).unwrap_or_default();
                match (segments.as_slice(), named.args().is_some()) {
                    ([name], false) if name.text() == "nonEmpty" => {
                        if !measured {
                            self.error(
                                file,
                                Diagnostic::error(
                                    "E0401",
                                    span,
                                    format!(
                                        "`nonEmpty` applies to strings and collections, not `{}`",
                                        self.types.show(base)
                                    ),
                                ),
                            );
                            return None;
                        }
                        Some(Predicate::NonEmpty)
                    }
                    ([name], true) if name.text() == "matches" => {
                        if kind != Type::Str {
                            self.error(
                                file,
                                Diagnostic::error(
                                    "E0401",
                                    span,
                                    format!(
                                        "`matches` applies to strings, not `{}`",
                                        self.types.show(base)
                                    ),
                                ),
                            );
                            return None;
                        }
                        let pattern = match args.as_slice() {
                            [arg] if arg.name().is_none() => match arg.value() {
                                Some(Expr::Str(s)) => s.value().map(|v| (v, s.syntax().span())),
                                _ => None,
                            },
                            _ => None,
                        };
                        let Some((pattern, pattern_span)) = pattern else {
                            self.error(
                                file,
                                Diagnostic::error(
                                    "E0401",
                                    span,
                                    "`matches` in a refinement takes one string literal",
                                )
                                .with_help("write `matches(r\"pattern\")`"),
                            );
                            return None;
                        };
                        if self.check_regex(file, &pattern, pattern_span) {
                            Some(Predicate::Matches(pattern))
                        } else {
                            None
                        }
                    }
                    _ => {
                        self.pending_predicates.push(PendingPredicate {
                            file,
                            refinement,
                            base,
                            node: named,
                            owner,
                        });
                        None
                    }
                }
            }
        }
    }

    /// Reports an invalid regular expression and returns whether it is
    /// valid.
    pub(super) fn check_regex(&mut self, file: FileId, pattern: &str, span: Span) -> bool {
        if self.watch.stopped_now() {
            return true;
        }
        let Err(error) = Pattern::new(pattern) else {
            return true;
        };
        self.error(
            file,
            Diagnostic::error(
                "E0415",
                span,
                format!("invalid regular expression: {error}"),
            ),
        );
        false
    }

    fn bound(
        &mut self,
        file: FileId,
        expr: Option<Expr<'p>>,
        kind: &Type,
    ) -> Option<Option<Number>> {
        let Some(expr) = expr else {
            return Some(None);
        };
        let (negative, literal) = match expr {
            Expr::Literal(l) => (false, l),
            Expr::Unary(u) if u.op() == Some(UnaryOp::Neg) => match u.operand() {
                Some(Expr::Literal(l)) => (true, l),
                _ => return None,
            },
            _ => return None,
        };
        let text = literal.token()?.text();
        let number = match literal.kind()? {
            LiteralKind::Int => {
                let value = parse_int(text)?;
                Number::Int(if negative {
                    value.checked_neg()?
                } else {
                    value
                })
            }
            LiteralKind::Float => {
                let value = parse_float(text)?;
                Number::Float(if negative { -value } else { value })
            }
            _ => return None,
        };
        match (kind, number) {
            (Type::Float, Number::Int(i)) => {
                #[allow(clippy::cast_precision_loss, reason = "bounds are small literals")]
                let value = i as f64;
                Some(Some(Number::Float(value)))
            }
            (Type::Float, n) | (Type::Int, n @ Number::Int(_)) => Some(Some(n)),
            (_, n @ Number::Int(_)) if !matches!(kind, Type::Int) => Some(Some(n)),
            _ => {
                let what = if matches!(kind, Type::Int) {
                    "a range on `Int` needs integer bounds"
                } else {
                    "a range on a length needs integer bounds"
                };
                self.error(file, Diagnostic::error("E0401", expr.syntax().span(), what));
                None
            }
        }
    }

    /// Resolves the predicates that call functions, once every signature
    /// is known. A type resolved inside a body calls it right after, so
    /// that the predicates of its refinements are resolved too.
    pub(super) fn check_pending_predicates(&mut self) {
        let pending = std::mem::take(&mut self.pending_predicates);
        for p in pending {
            if let Some(predicate) = self.function_predicate(&p) {
                self.types.refinements[p.refinement.index()]
                    .predicates
                    .push(predicate);
            }
        }
    }

    fn function_predicate(&mut self, p: &PendingPredicate<'p>) -> Option<Predicate> {
        let file = p.file;
        let segments: Vec<SyntaxToken<'p>> = p.node.segments().collect();
        let span = p.node.syntax().span();
        let found = match segments.as_slice() {
            [name] => self.lookup_value(file, name.text()),
            [alias, name] => match self.scopes[file.index()].values.get(alias.text()) {
                Some(ValueItem::Module(Some(m))) => {
                    self.scopes[m.index()].values.get(name.text()).copied()
                }
                Some(ValueItem::Module(None)) => return None,
                _ => None,
            },
            _ => None,
        };
        let name = segments.last().map_or("", |t| t.text());
        let Some(ValueItem::Global(g)) = found else {
            let candidates: Vec<String> = self.value_names(file);
            let help = self.did_you_mean(
                name,
                candidates
                    .iter()
                    .map(String::as_str)
                    .chain(["nonEmpty", "matches"]),
            );
            self.suggest(
                file,
                Diagnostic::error("E0302", span, format!("unknown predicate `{name}`")),
                last_span(&segments, span),
                help,
            );
            return None;
        };
        let GlobalKind::Fn(sig) = &self.globals[g.index()].kind else {
            self.error(
                file,
                Diagnostic::error("E0401", span, format!("`{name}` is not a function")),
            );
            return None;
        };
        let sig = sig.clone();
        let base = self.types.show_plain(p.base);
        let args: Vec<ast::Arg<'p>> = p
            .node
            .args()
            .map(|a| a.args().collect())
            .unwrap_or_default();
        let fits = sig
            .params
            .first()
            .is_some_and(|first| self.types.fits(p.base, first.ty))
            && self.types.fits(sig.ret, TypeId::BOOL)
            && sig.params.len() == args.len() + 1;
        if !fits {
            let mut expected: Vec<String> = vec![base];
            expected.extend(args.iter().map(|_| "...".to_owned()));
            self.error(
                file,
                Diagnostic::error(
                    "E0401",
                    span,
                    format!(
                        "the predicate `{name}` must be a function of type `Fn({}) -> Bool`",
                        expected.join(", ")
                    ),
                ),
            );
            return None;
        }
        if let Some(owner) = p.owner {
            self.calls.depend(owner, Node::Global(g), file, span);
        }
        let mut checked = Vec::new();
        let mut nodes = Vec::new();
        for (arg, param) in args.iter().zip(sig.params.iter().skip(1)) {
            if arg.name().is_some() {
                self.error(
                    file,
                    Diagnostic::error(
                        "E0444",
                        arg.syntax().span(),
                        "predicate arguments are positional",
                    ),
                );
            }
            if let Some(value) = arg.value() {
                checked.push((value, param.ty));
                nodes.push(value.syntax().index());
            }
        }
        // A declaration that a binding only instantiates is read whether or
        // not the binding is.
        let reader = match p.owner {
            Some(Node::Global(g)) => self.lets.reader().or_else(|| {
                let global = &self.globals[g.index()];
                matches!(global.kind, GlobalKind::Let(_))
                    .then_some((global.file, global.span.start))
            }),
            None => self.lets.reader(),
            _ => None,
        };
        self.predicate_args.push(PredicateArgs {
            file,
            owner: p.owner,
            reader,
            args: checked,
        });
        Some(Predicate::Call {
            function: g,
            args: nodes,
        })
    }

    /// Checks the queued arguments of predicate calls.
    pub(super) fn check_predicate_args(&mut self) {
        for queued in std::mem::take(&mut self.predicate_args) {
            let unit = self.file_unit(queued.file);
            let mut cx = Cx::new(
                unit,
                queued.file,
                SelfMode::Forbidden("a refinement"),
                queued.owner,
            );
            let outer = self.lets.read_by(queued.reader);
            for (value, ty) in queued.args {
                let definition = self.begin_definition(&mut cx);
                self.expr(&mut cx, value, Some(ty));
                if let Some(read) = self.end_definition(&mut cx, definition) {
                    self.fact(&cx, value.syntax(), super::model::Fact::Unchecked(read));
                }
            }
            self.lets.leave(outer);
        }
    }

    /// Looks a value name up in a file and then in the prelude.
    pub(super) fn lookup_value(&self, file: FileId, name: &str) -> Option<ValueItem> {
        self.scopes[file.index()]
            .values
            .get(name)
            .or_else(|| self.prelude.values.get(name))
            .copied()
    }

    /// Returns the names of the value namespace of a file and the prelude,
    /// the candidates of a suggestion, or none once suggestions are spent.
    pub(super) fn value_names(&self, file: FileId) -> Vec<String> {
        if !self.may_suggest() {
            return Vec::new();
        }
        [&*self.scopes[file.index()], &self.prelude]
            .into_iter()
            .flat_map(|scope| scope.values.sorted())
            .map(|(name, _)| name.to_owned())
            .collect()
    }

    /// Returns the struct named `name` among the structs of the prelude
    /// and the entry files, as the root struct is found: the first item of
    /// that name that is a struct. An alias that the prelude or an entry
    /// file declares names the struct it stands for.
    pub(super) fn entry_struct(&mut self, name: &str) -> Option<StructId> {
        let prelude = self.prelude.types.get(name).copied();
        let entries = self
            .program
            .entries
            .iter()
            .map(|entry| self.scopes[entry.index()].types.get(name).copied());
        let items: Vec<TypeItem> = std::iter::once(prelude).chain(entries).flatten().collect();
        items
            .into_iter()
            .find_map(|item| match self.expand_alias(item) {
                TypeItem::Struct(s) => Some(s),
                TypeItem::Alias(alias) => {
                    let ty = self.resolve_alias(alias)?;
                    match self.types.get(self.types.peel(ty)) {
                        Type::Struct(s) => Some(*s),
                        _ => None,
                    }
                }
                _ => None,
            })
    }

    /// Finds the root struct.
    pub(super) fn find_root(&mut self, name: Option<&str>) {
        let Some(name) = name else {
            // A library root has no root struct, and its entries are
            // modules rather than bodies.
            self.root = None;
            return;
        };
        let found = self.entry_struct(name);
        if found.is_none() {
            let file = self.program.entries.first().copied();
            self.report(
                file,
                Diagnostic::error(
                    "E0710",
                    Span { start: 0, end: 0 },
                    format!("there is no root struct `{name}`"),
                )
                .with_help(format!(
                    "declare `struct {name} {{ ... }}` in the entry file"
                )),
            );
        }
        if let Some(root) = found
            && !self.types.structs[root.index()].params.is_empty()
        {
            let file = self.program.entries.first().copied();
            self.report(
                file,
                Diagnostic::error(
                    "E0444",
                    Span { start: 0, end: 0 },
                    format!("the root struct `{name}` cannot have type parameters"),
                )
                .with_help("declare a root struct with no type parameters"),
            );
            self.root = None;
            return;
        }
        self.root = found;
    }

    /// Checks the shape of the declared types: no recursive type without a
    /// value (and none at all under `config`), valid
    /// `block` clauses, and a unique target map for every `Ref<T>`.
    pub(super) fn check_structure(&mut self) {
        for check in [
            Self::check_recursion,
            Self::check_block_clauses,
            Self::check_ref_targets,
        ] {
            check(self);
            if self.watch.stopped_now() {
                return;
            }
        }
    }

    /// Returns the structs and sums a type contains, with the type, through
    /// collections and options but not through references.
    fn contained(&self, ty: TypeId, out: &mut Vec<usize>) {
        let structs = self.types.structs.len();
        match self.types.get(ty) {
            Type::Struct(s) => out.push(s.index()),
            Type::Sum(s) => out.push(structs + s.index()),
            Type::List(t) | Type::Set(t) | Type::Option(t) | Type::Refined(t, _) => {
                grow(|| self.contained(*t, out));
            }
            Type::Map(k, v) => {
                grow(|| self.contained(*k, out));
                grow(|| self.contained(*v, out));
            }
            _ => {}
        }
    }

    /// Returns the struct or sum that must have a finite value before `ty`
    /// has one, or `None` when `ty` always has one: a collection, an option
    /// and a map have the empty value.
    fn needed_for_value(&self, ty: TypeId) -> Option<usize> {
        match self.types.get(self.types.peel(ty)) {
            Type::Struct(s) => Some(s.index()),
            Type::Sum(s) => Some(self.types.structs.len() + s.index()),
            // A function or a part field is `E0412`, which reports it once.
            _ => None,
        }
    }

    /// Returns, for every struct and sum, whether it has a finite value: a
    /// struct when every field has one, and a sum when one variant's payload
    /// has one. A type that never enters the set has no value that stops the
    /// recursion.
    fn valued(&self) -> Vec<bool> {
        let structs = self.types.structs.len();
        let total = structs + self.types.sums.len();
        // Each struct body and variant payload, with the struct or sum it
        // belongs to and the number of its fields that have no value yet.
        let mut bodies: Vec<(usize, usize)> = Vec::new();
        // The bodies with a field that needs each struct or sum, once for
        // each such field.
        let mut waiting: Vec<Vec<usize>> = vec![Vec::new(); total];
        let mut found = Vec::new();
        let mut add = |owner: usize, fields: &mut dyn Iterator<Item = TypeId>| {
            let mut missing = 0;
            for ty in fields {
                #[cfg(test)]
                crate::work::count();
                if let Some(needed) = self.needed_for_value(ty) {
                    waiting[needed].push(bodies.len());
                    missing += 1;
                }
            }
            bodies.push((owner, missing));
            if missing == 0 {
                found.push(owner);
            }
        };
        for (i, s) in self.types.structs.iter().enumerate() {
            add(i, &mut s.fields.iter().map(|f| f.ty));
        }
        for (i, s) in self.types.sums.iter().enumerate() {
            for v in &s.variants {
                add(structs + i, &mut v.fields.iter().flatten().map(|f| f.ty));
            }
        }
        let mut has = vec![false; total];
        while let Some(node) = found.pop() {
            if std::mem::replace(&mut has[node], true) {
                continue;
            }
            for &body in &waiting[node] {
                #[cfg(test)]
                crate::work::count();
                let (owner, missing) = &mut bodies[body];
                *missing -= 1;
                if *missing == 0 {
                    found.push(*owner);
                }
            }
        }
        has
    }

    /// Returns whether a default expression is `none`, `[]` or `{}`, the only
    /// defaults that a field of a recursive type may have.
    fn trivial_default(&self, file: FileId, node: usize) -> bool {
        let Some(mut e) = self
            .program
            .file(file)
            .parsed
            .tree
            .node(node)
            .and_then(Expr::cast)
        else {
            return false;
        };
        while let Expr::Paren(paren) = e {
            let Some(inner) = paren.expr() else {
                return false;
            };
            e = inner;
        }
        match e {
            Expr::Literal(literal) => literal.kind() == Some(LiteralKind::None),
            Expr::List(list) => list.items().next().is_none(),
            Expr::Map(map) => map.entries().next().is_none(),
            _ => false,
        }
    }

    fn check_recursion(&mut self) {
        let structs = self.types.structs.len();
        let total = structs + self.types.sums.len();
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); total];
        let mut spans: BTreeMap<(usize, usize), (FileId, Span)> = BTreeMap::new();
        for (i, s) in self.types.structs.iter().enumerate() {
            for field in &s.fields {
                let mut out = Vec::new();
                self.contained(field.ty, &mut out);
                for t in out {
                    adj[i].push(t);
                    spans.entry((i, t)).or_insert((s.file, field.span));
                }
            }
        }
        for (i, s) in self.types.sums.iter().enumerate() {
            for variant in &s.variants {
                for field in variant.fields.iter().flatten() {
                    let mut out = Vec::new();
                    self.contained(field.ty, &mut out);
                    for t in out {
                        adj[structs + i].push(t);
                        spans
                            .entry((structs + i, t))
                            .or_insert((s.file, field.span));
                    }
                }
            }
        }
        for list in &mut adj {
            list.sort_unstable();
            list.dedup();
        }
        let components = graph::components(&adj);
        let mut component_of = vec![0usize; total];
        for (id, component) in components.iter().enumerate() {
            for &node in component {
                component_of[node] = id;
            }
        }
        let cyclic = |node: usize| {
            let component = &components[component_of[node]];
            component.len() > 1 || adj[node].contains(&node)
        };
        let has_value = self.valued();
        let script = self.profile == Profile::Script;
        let name = |i: usize| {
            if i < structs {
                self.types.structs[i].name.clone()
            } else {
                self.types.sums[i - structs].name.clone()
            }
        };
        let mut errors = Vec::new();
        for cycle in graph::cycles_of(&adj, &components) {
            let mut cycle = cycle;
            let mut unguarded = None;
            // Under `script`, a cycle is allowed when every type in it has a
            // value that holds no value of the cycle.
            if script {
                let component = &components[component_of[cycle[0]]];
                if component.iter().all(|&node| has_value[node]) {
                    continue;
                }
                // Report a type that has no finite value, rather than a type
                // in the same component that has one, and point at the field
                // that needs it without an empty value.
                if let Some(&unvalued) = component.iter().find(|&&node| !has_value[node]) {
                    unguarded = self
                        .unguarded_field(unvalued, &has_value)
                        .map(|(span, ty, field, variant)| (unvalued, span, ty, field, variant));
                    if unguarded.is_none()
                        && let Some(found) = graph::cycle_through(&adj, component, unvalued)
                    {
                        cycle = found;
                    }
                }
            }
            if let Some((unvalued, span, ty, field, variant)) = unguarded {
                let owner = name(unvalued);
                let file = if unvalued < structs {
                    self.types.structs[unvalued].file
                } else {
                    self.types.sums[unvalued - structs].file
                };
                let shown = self.types.show_plain(ty);
                let note = match variant {
                    Some(variant) => format!(
                        "the field `{field}` of the variant `{variant}` has type `{shown}`, which has no value either, and every variant needs a value"
                    ),
                    None => {
                        format!("the field `{field}` has type `{shown}`, which has no value either")
                    }
                };
                let mut diagnostic = Diagnostic::error(
                    "E0410",
                    span,
                    format!("`{owner}` has no value that stops the recursion", owner = owner.show()),
                )
                .with_note(note)
                .with_note(
                    "a recursive type needs a value that holds no value of the type, such as `none`, `[]`, `{}` or a sum of another variant",
                )
                .with_help("give the field an empty value, or refer to other values by label with `Ref<T>`");
                for (hop, hop_span) in self.import_chain(file) {
                    diagnostic = diagnostic.with_label(Some(hop), hop_span, "imported here");
                }
                errors.push((file, diagnostic));
                continue;
            }
            let first = cycle[0];
            let next = cycle.get(1).copied().unwrap_or(first);
            let Some(&(file, span)) = spans.get(&(first, next)) else {
                continue;
            };
            let mut chain: Vec<String> = cycle.iter().map(|&i| name(i).to_string()).collect();
            chain.push(name(first).to_string());
            let mut diagnostic = Diagnostic::error(
                "E0410",
                span,
                format!("`{}` contains itself", name(first).show()),
            )
            .with_note(format!("cycle: {}", chain.join(" -> ")))
            .with_help(
                "values must be finite trees, so refer to other values by label with `Ref<T>`",
            );
            if script {
                diagnostic = diagnostic.with_note(
                    "a recursive type needs a value that holds no value of the type, such as `none`, `[]` or a sum of another variant",
                );
            } else {
                diagnostic = diagnostic.with_note(
                    "the `script` profile allows a recursive type that stops at a value",
                );
            }
            for (hop, hop_span) in self.import_chain(file) {
                diagnostic = diagnostic.with_label(Some(hop), hop_span, "imported here");
            }
            errors.push((file, diagnostic));
        }
        if script {
            for s in &self.types.structs {
                for field in &s.fields {
                    self.recursive_default(
                        s.file,
                        field.ty,
                        field.default,
                        field.span,
                        &cyclic,
                        &mut errors,
                    );
                }
            }
            for s in &self.types.sums {
                for field in s.variants.iter().flat_map(|v| v.fields.iter().flatten()) {
                    self.recursive_default(
                        s.file,
                        field.ty,
                        field.default,
                        field.span,
                        &cyclic,
                        &mut errors,
                    );
                }
            }
        }
        for (file, diagnostic) in errors {
            self.error(file, diagnostic);
        }
    }

    /// Returns the first field of the struct or sum `node` whose type is a
    /// struct or sum without a finite value, with its span, type and name.
    /// Such a field is why `node` has no value either.
    fn unguarded_field(
        &self,
        node: usize,
        has: &[bool],
    ) -> Option<(Span, TypeId, String, Option<String>)> {
        let structs = self.types.structs.len();
        let fields: Vec<(TypeId, Span, String, Option<String>)> = if node < structs {
            self.types.structs[node]
                .fields
                .iter()
                .map(|field| (field.ty, field.span, field.name.clone(), None))
                .collect()
        } else {
            self.types.sums[node - structs]
                .variants
                .iter()
                .flat_map(|variant| {
                    variant.fields.iter().flatten().map(|field| {
                        (
                            field.ty,
                            field.span,
                            field.name.clone(),
                            Some(variant.name.clone()),
                        )
                    })
                })
                .collect()
        };
        fields
            .into_iter()
            .find(|(ty, _, _, _)| match self.types.get(self.types.peel(*ty)) {
                Type::Struct(s) => !has[s.index()],
                Type::Sum(s) => !has[structs + s.index()],
                _ => false,
            })
            .map(|(ty, span, name, variant)| (span, ty, name, variant))
    }

    /// Reports `E0410` when a field whose type takes part in a cycle has a
    /// default other than `none`, `[]` or `{}`, because that default would
    /// build another value of the recursive type.
    fn recursive_default(
        &self,
        file: FileId,
        ty: TypeId,
        default: Option<usize>,
        span: Span,
        cyclic: &impl Fn(usize) -> bool,
        errors: &mut Vec<(FileId, Diagnostic)>,
    ) {
        let Some(node) = default else {
            return;
        };
        let mut contained = Vec::new();
        self.contained(ty, &mut contained);
        if !contained.iter().any(|&node| cyclic(node)) || self.trivial_default(file, node) {
            return;
        }
        let span = self
            .program
            .file(file)
            .parsed
            .tree
            .node(node)
            .map_or(span, |node| node.span());
        errors.push((
            file,
            Diagnostic::error(
                "E0410",
                span,
                "a recursive type has a default that builds another value",
            )
            .with_note("a field of a recursive type may default only to `none`, `[]` or `{}`")
            .with_help("remove the default, or let the type stop at an empty value"),
        ));
    }

    fn check_block_clauses(&mut self) {
        let mut errors = Vec::new();
        for s in &self.types.structs {
            let mut kinds: BTreeMap<&str, Span> = BTreeMap::new();
            for field in &s.fields {
                for kind in std::iter::once(field.name.as_str())
                    .chain(field.block.as_deref().filter(|&kind| kind != field.name))
                {
                    if let Some(&first) = kinds.get(kind) {
                        errors.push((
                            s.file,
                            Diagnostic::error(
                                "E0443",
                                field.span,
                                format!(
                                    "block name `{kind}` is used by more than one field in `{}`",
                                    s.name.show()
                                ),
                            )
                            .with_label(None, first, "first field using this name")
                            .with_help("rename the block alias or the conflicting field"),
                        ));
                    } else {
                        kinds.insert(kind, field.span);
                    }
                }
                if field.block.is_none() {
                    continue;
                }
                let ty = self.types.peel(field.ty);
                let valid = match self.types.get(ty) {
                    Type::Map(_, v) => {
                        self.types.as_struct(*v).is_some() || self.types.has_error(*v)
                    }
                    Type::Sum(_) | Type::Error => true,
                    Type::Option(inner) => self.types.as_sum(*inner).is_some(),
                    _ => self.types.has_error(ty),
                };
                if !valid {
                    errors.push((
                        s.file,
                        Diagnostic::error(
                            "E0447",
                            field.span,
                            format!(
                                "a `block` clause needs a map of structs, a sum or an optional sum, not `{}`",
                                self.types.show(field.ty)
                            ),
                        )
                        .with_help("declare the field as a map of structs, a sum or an optional sum"),
                    ));
                }
            }
        }
        for (file, diagnostic) in errors {
            self.error(file, diagnostic);
        }
    }

    fn check_ref_targets(&mut self) {
        let Some(root) = self.root else {
            // A library root can hold a reference too, and none of its
            // structs can have a target map.
            self.target_maps = Some(TargetMaps::default());
            return;
        };
        let mut targets = TargetMaps {
            parents: vec![None; self.types.structs.len()],
            maps: BTreeMap::new(),
        };
        let mut seen = vec![false; self.types.structs.len()];
        let mut queue = vec![root];
        seen[root.index()] = true;
        while let Some(s) = queue.pop() {
            for (i, field) in self.types.structure(s).fields.iter().enumerate() {
                #[cfg(test)]
                crate::work::count();
                let ty = self.types.peel(field.ty);
                match self.types.get(ty) {
                    Type::Map(k, v)
                        if field.block.is_some() && self.types.same(*k, TypeId::STR) =>
                    {
                        if let Some(t) = self.types.as_struct(*v) {
                            targets
                                .maps
                                .entry(t)
                                .and_modify(|only| *only = None)
                                .or_insert(Some((s, i)));
                        }
                    }
                    _ => {
                        let inner = self.types.unwrap_option(ty).unwrap_or(ty);
                        if let Some(next) = self.types.as_struct(inner)
                            && !seen[next.index()]
                        {
                            seen[next.index()] = true;
                            targets.parents[next.index()] = Some((s, i));
                            queue.push(next);
                        }
                    }
                }
            }
        }
        self.target_maps = Some(targets);
        self.check_ref_uses();
    }

    /// Checks that every `Ref<T>` resolved so far has exactly one target
    /// map, once the target maps are known. A type resolved inside a body
    /// calls it right after.
    pub(super) fn check_ref_uses(&mut self) {
        let Some(targets) = &self.target_maps else {
            return;
        };
        let mut errors = Vec::new();
        for (file, span, target) in std::mem::take(&mut self.ref_uses) {
            match targets.maps.get(&target) {
                Some(Some(_)) => {
                    self.ref_targets.insert(target);
                }
                found => {
                    let name = &self.types.structure(target).name;
                    let message = if found.is_some() {
                        format!(
                            "`Ref<{name}>` has more than one target map",
                            name = name.show()
                        )
                    } else {
                        format!("`Ref<{name}>` has no target map", name = name.show())
                    };
                    let help = format!(
                        "declare exactly one field `Map<Str, {name}>` with a `block` clause reachable from the root struct",
                        name = name.show()
                    );
                    errors.push((
                        file,
                        Diagnostic::error("E0414", span, message).with_help(help),
                    ));
                }
            }
        }
        for (file, diagnostic) in errors {
            self.error(file, diagnostic);
        }
    }

    /// Adds a local to the unit of `cx`.
    pub(super) fn local(
        &mut self,
        cx: &Cx,
        span: Span,
        name: &str,
        ty: TypeId,
        reads: Vec<SelfRead>,
    ) -> LocalId {
        let top = match &cx.self_mode {
            SelfMode::Body(body) if !reads.is_empty() => Some(body.top),
            _ => None,
        };
        let unit = &mut self.units[cx.unit.index()];
        let id = LocalId::new(unit.locals.len());
        unit.locals.push(LocalDef {
            name: name.to_owned(),
            span,
            ty,
            reads,
            top,
            unchecked: None,
        });
        id
    }
}
