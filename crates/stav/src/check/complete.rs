//! What a tool such as an editor offers to complete at a position of a
//! checked program.

use crate::check::decls::{
    BUILTIN_TYPE_NAMES, FileScope, GlobalKind, LetState, TypeItem, UNRESERVED_TYPE_NAMES, ValueItem,
};
use crate::check::model::{Fact, FieldRef, LetFact, Target};
use crate::check::types::{StructId, SumId, SymbolId, Type, TypeId};
use crate::lexer::lex;
use crate::span::Span;
use crate::syntax::{NodeKind, SyntaxElement, SyntaxNode, SyntaxToken};
use crate::token::TokenKind;

use super::Checked;
use super::builtins;
use super::load::{FileId, Origin};

/// A candidate that completion offers at a position.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Completion {
    /// The text to insert: a name, a field, a variant or a block kind.
    pub label: String,
    /// What the candidate is.
    pub kind: CompletionKind,
    /// The declaration as [`Checked::describe`] shows it.
    pub detail: String,
    /// The doc comment of the declaration, without the `##` markers.
    pub doc: Option<String>,
}

/// What a [`Completion`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompletionKind {
    /// A field of a struct or a payload field of a variant.
    Field,
    /// The kind of a block statement, from a `block` clause.
    BlockKind,
    /// A variant of a sum type.
    Variant,
    /// A function, declared or built in.
    Function,
    /// A top-level `let` or a local binding.
    Binding,
    /// An import alias.
    Module,
    /// A type.
    Type,
    /// A value of a symbol type that the host offers, written as a word or
    /// as a string literal.
    Value,
}

/// What a body of statements sets: the fields of a struct or the payload
/// fields of a variant.
#[derive(Clone, Copy)]
enum BodyTarget {
    Struct(StructId),
    Variant(SumId, usize),
}

impl Checked {
    /// Returns what can be written at the byte `offset` of `file`.
    ///
    /// The position decides the candidates. After `.` or `?.` they are the
    /// declarations of a module, the variants of a sum type or the fields
    /// of a struct value. At the start of a statement they are the fields
    /// and block kinds of the body, and in a type the types in scope.
    /// Elsewhere they are the names in scope, and when the expected type is
    /// a sum, its variants come first. A word that is being typed at the
    /// offset is not used to filter: every candidate of the position is
    /// returned, in a stable order.
    ///
    /// The program does not have to parse, so completion works on the line
    /// that is being typed.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec, analyze};
    ///
    /// let source = "type Level = debug | info\nstruct Root { level: Level = info }\nlet l = Level.";
    /// let loader = MemoryLoader::new().with_file("app/main.stav", source);
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let analyzed = analyze(&Host::new(loader), &root);
    /// let file = analyzed.files().next().unwrap().0;
    /// let found = analyzed.complete(file, source.len());
    /// let labels: Vec<&str> = found.iter().map(|c| c.label.as_str()).collect();
    /// assert_eq!(labels, ["debug", "info"]);
    /// ```
    pub fn complete(&self, file: FileId, offset: usize) -> Vec<Completion> {
        let Some(root) = self.syntax(file) else {
            return Vec::new();
        };
        if in_text(root, offset) {
            return Vec::new();
        }
        let mut tokens = Vec::new();
        collect_tokens(root, offset, &mut tokens);
        if tokens
            .last()
            .is_some_and(|t| t.span().end == offset && is_prefix(*t))
        {
            tokens.pop();
        }
        let Some(prev) = tokens.last().copied() else {
            return self.statement(file, root);
        };
        if names_something(prev, offset) {
            return Vec::new();
        }
        let parent = prev.parent();
        match (prev.kind(), parent.kind()) {
            (TokenKind::Dot, NodeKind::AttrPath) => self.attr_path(file, parent, prev),
            (TokenKind::Dot, NodeKind::TypePath) => self.qualified_types(file, parent, prev),
            (TokenKind::Dot | TokenKind::QuestionDot, _) => self.member(file, parent, prev),
            (
                TokenKind::Colon,
                NodeKind::Field | NodeKind::Param | NodeKind::Let | NodeKind::Binding,
            )
            | (TokenKind::Arrow, NodeKind::FnDecl | NodeKind::Lambda | NodeKind::FnType)
            | (TokenKind::Lt | TokenKind::Comma, NodeKind::TypeArgList)
            | (TokenKind::LParen | TokenKind::Comma, NodeKind::FnType) => {
                self.types_in_scope(file, prev)
            }
            (
                TokenKind::LBrace | TokenKind::Newline | TokenKind::Comma,
                NodeKind::Body | NodeKind::File,
            ) => self.statement(file, parent),
            (
                TokenKind::LBrace | TokenKind::Newline | TokenKind::Comma,
                NodeKind::Map | NodeKind::StructLit,
            ) => self.literal_fields(file, parent),
            (TokenKind::LBrace | TokenKind::Newline, NodeKind::Struct | NodeKind::TypeDecl) => {
                Vec::new()
            }
            (TokenKind::LBrace | TokenKind::Newline, NodeKind::MatchExpr) => {
                self.scrutinee_variants(file, parent)
            }
            _ => {
                let mut found = self.expected_values(file, prev);
                let own = defined_let(prev);
                found.extend(
                    self.names_in_scope(file, root, offset)
                        .into_iter()
                        .filter(|c| {
                            c.kind != CompletionKind::Binding || Some(&c.label) != own.as_ref()
                        }),
                );
                dedup(found)
            }
        }
    }

    /// Returns the fields and block kinds of the body `node`, a `Body` or a
    /// `File`.
    fn statement(&self, file: FileId, node: SyntaxNode<'_>) -> Vec<Completion> {
        match self.body_target(file, node) {
            Some(BodyTarget::Struct(structure)) => {
                let mut found = self.fields(structure);
                found.extend(self.block_kinds(structure));
                found
            }
            Some(BodyTarget::Variant(sum, variant)) => self.payload(sum, variant),
            None => Vec::new(),
        }
    }

    /// Returns what the body `node` sets, from the block, `part` or file it
    /// belongs to.
    fn body_target(&self, file: FileId, node: SyntaxNode<'_>) -> Option<BodyTarget> {
        match node.kind() {
            NodeKind::File => {
                let mut units = self.units.iter().filter(|unit| unit.file == file);
                if let Some(target) = units.clone().find_map(|unit| unit.target) {
                    return Some(BodyTarget::Struct(target));
                }
                let entry = self
                    .entries
                    .iter()
                    .any(|unit| self.units.get(unit.index()).is_some_and(|u| u.file == file));
                units.next()?;
                entry.then_some(self.root?).map(BodyTarget::Struct)
            }
            NodeKind::Body => {
                let parent = node.parent()?;
                match parent.kind() {
                    NodeKind::Block => match self.fact_of(file, parent.index())?.1 {
                        Fact::Block(block) => match block.target {
                            Target::Struct(s) => Some(BodyTarget::Struct(s)),
                            Target::Variant { sum, variant } => {
                                Some(BodyTarget::Variant(sum, variant))
                            }
                            Target::Map { .. } => None,
                        },
                        _ => None,
                    },
                    NodeKind::PartExpr => match self.fact_of(file, parent.index())?.1 {
                        Fact::Expr(expr) => match self.types.get(self.types.peel(expr.ty)) {
                            Type::Part(s) => Some(BodyTarget::Struct(*s)),
                            _ => None,
                        },
                        _ => None,
                    },
                    _ => self.body_target(file, enclosing_body(parent)?),
                }
            }
            _ => None,
        }
    }

    /// Returns the fields the attribute path before `dot` reaches.
    fn attr_path(
        &self,
        file: FileId,
        path: SyntaxNode<'_>,
        dot: SyntaxToken<'_>,
    ) -> Vec<Completion> {
        let Some(BodyTarget::Struct(mut structure)) =
            enclosing_body(path).and_then(|body| self.body_target(file, body))
        else {
            return Vec::new();
        };
        let steps = path
            .children_with_tokens()
            .filter_map(|element| match element {
                SyntaxElement::Token(token)
                    if token.span().end <= dot.span().start && is_word(token.kind()) =>
                {
                    Some(token.text())
                }
                _ => None,
            });
        for step in steps {
            let Some((_, field)) = self.types.structure(structure).field(step) else {
                return Vec::new();
            };
            match self.struct_of(field.ty) {
                Some(next) => structure = next,
                None => return Vec::new(),
            }
        }
        self.fields(structure)
    }

    /// Returns the types of the module that qualifies the type path `path`
    /// before `dot`.
    fn qualified_types(
        &self,
        file: FileId,
        path: SyntaxNode<'_>,
        dot: SyntaxToken<'_>,
    ) -> Vec<Completion> {
        let qualifier = path
            .children_with_tokens()
            .find_map(|element| match element {
                SyntaxElement::Token(token)
                    if token.span().end <= dot.span().start && is_word(token.kind()) =>
                {
                    Some(token.text())
                }
                _ => None,
            });
        match qualifier.and_then(|name| self.value_item(file, name)) {
            Some(ValueItem::Module(Some(module))) => {
                self.types_of_scope(self.scopes.get(module.index()))
            }
            _ => Vec::new(),
        }
    }

    /// Returns the members of the receiver of the field expression `node`,
    /// whose dot is `dot`.
    fn member(&self, file: FileId, node: SyntaxNode<'_>, dot: SyntaxToken<'_>) -> Vec<Completion> {
        if node.kind() != NodeKind::FieldExpr {
            return Vec::new();
        }
        let Some(receiver) = node
            .children()
            .find(|child| child.span().end <= dot.span().start)
        else {
            return Vec::new();
        };
        if receiver.kind() == NodeKind::SelfExpr {
            let found = self
                .self_structs(file, node)
                .into_iter()
                .flat_map(|structure| self.fields(structure))
                .collect();
            return dedup(found);
        }
        if let Some(module) = self.module_named(file, receiver) {
            return self.module_members(module);
        }
        if let Some((_, Fact::Expr(expr))) = self.fact_of(file, receiver.index())
            && let Some(structure) = self.struct_of(expr.ty)
        {
            return self.fields(structure);
        }
        match self.type_named(file, receiver) {
            Some(TypeItem::Sum(sum)) => self.variants(sum),
            _ => Vec::new(),
        }
    }

    /// Returns the structs whose fields `self` reads at `node`, innermost
    /// first: the struct whose field default it is in, or the struct of
    /// every body around it up to the file or `part` that holds them. It is
    /// empty where `self` cannot be used, in a function, a lambda or a
    /// default of a parameter or payload field.
    fn self_structs(&self, file: FileId, node: SyntaxNode<'_>) -> Vec<StructId> {
        let mut found = Vec::new();
        for ancestor in node.ancestors() {
            match ancestor.kind() {
                NodeKind::Field => {
                    return ancestor
                        .parent()
                        .and_then(|owner| self.struct_declared_by(file, owner))
                        .into_iter()
                        .collect();
                }
                NodeKind::Body
                    if ancestor.parent().is_some_and(|p| {
                        matches!(p.kind(), NodeKind::Block | NodeKind::PartExpr)
                    }) =>
                {
                    if let Some(BodyTarget::Struct(structure)) = self.body_target(file, ancestor) {
                        found.push(structure);
                    }
                }
                NodeKind::PartExpr => return found,
                NodeKind::File => {
                    if let Some(BodyTarget::Struct(structure)) = self.body_target(file, ancestor) {
                        found.push(structure);
                    }
                }
                NodeKind::FnDecl | NodeKind::Lambda | NodeKind::Param => return Vec::new(),
                _ => {}
            }
        }
        found
    }

    /// Returns the struct that the `Struct` node `node` of `file` declares.
    fn struct_declared_by(&self, file: FileId, node: SyntaxNode<'_>) -> Option<StructId> {
        let span = node.span();
        self.types
            .structs
            .iter()
            .position(|def| def.file == file && def.decl.is_none() && contains(span, def.span))
            .map(StructId::new)
    }

    /// Returns the module that `node`, a bare name, names in `file`.
    fn module_named(&self, file: FileId, node: SyntaxNode<'_>) -> Option<FileId> {
        if node.kind() != NodeKind::Name {
            return None;
        }
        match self.value_item(file, node.text())? {
            ValueItem::Module(module) => module,
            ValueItem::Global(_) => None,
        }
    }

    /// Returns the type that `node` names in `file`: a bare type name, or
    /// one qualified by an import alias.
    fn type_named(&self, file: FileId, node: SyntaxNode<'_>) -> Option<TypeItem> {
        match node.kind() {
            NodeKind::Name => self.type_item(file, node.text()),
            NodeKind::FieldExpr => {
                let mut children = node.children();
                let module = self.module_named(file, children.next()?)?;
                let name = node
                    .children_with_tokens()
                    .filter_map(|element| match element {
                        SyntaxElement::Token(token) if is_word(token.kind()) => Some(token.text()),
                        _ => None,
                    });
                let name = name.last()?;
                self.scopes.get(module.index())?.types.get(name).copied()
            }
            _ => None,
        }
    }

    fn value_item(&self, file: FileId, name: &str) -> Option<ValueItem> {
        self.scopes
            .get(file.index())
            .and_then(|scope| scope.values.get(name))
            .or_else(|| self.prelude.values.get(name))
            .copied()
    }

    fn type_item(&self, file: FileId, name: &str) -> Option<TypeItem> {
        self.scopes
            .get(file.index())
            .and_then(|scope| scope.types.get(name))
            .or_else(|| self.prelude.types.get(name))
            .copied()
            .or_else(|| (name == "Result").then_some(TypeItem::Sum(self.types.result_sum)))
    }

    /// Returns the fields of a struct literal `node`, from its type.
    fn literal_fields(&self, file: FileId, node: SyntaxNode<'_>) -> Vec<Completion> {
        let typed = node
            .ancestors()
            .take_while(|n| matches!(n.kind(), NodeKind::Map | NodeKind::StructLit))
            .find_map(|n| self.fact_of(file, n.index()));
        match typed {
            Some((_, Fact::Expr(expr))) => self
                .struct_of(expr.ty)
                .map(|structure| self.fields(structure))
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Returns the variants of the type that the value after `prev` is
    /// expected to have when it is a sum, or the values the host offers
    /// when it is a symbol type.
    fn expected_values(&self, file: FileId, prev: SyntaxToken<'_>) -> Vec<Completion> {
        let Some(ty) = self.expected_type(file, prev) else {
            return Vec::new();
        };
        let inner = self.types.unwrap_option(ty).unwrap_or(ty);
        if let Type::Symbol(symbol) = self.types.get(self.types.peel(inner)) {
            return self.symbol_values(*symbol);
        }
        self.types
            .as_sum(inner)
            .map(|sum| self.variants(sum))
            .unwrap_or_default()
    }

    /// Returns the values the host offers for the symbol type `symbol`: as
    /// words where the type accepts words and the value is one, and as
    /// string literals otherwise, when the type accepts them.
    fn symbol_values(&self, symbol: SymbolId) -> Vec<Completion> {
        let def = &self.types.symbols[symbol.index()];
        def.values
            .iter()
            .filter_map(|value| {
                let label = if def.words && is_symbol_word(value) {
                    value.clone()
                } else if def.strings {
                    quote(value)
                } else {
                    return None;
                };
                Some(completion(
                    &label,
                    CompletionKind::Value,
                    def.name.clone(),
                    None,
                ))
            })
            .collect()
    }

    /// Returns the type that the value after `prev` is expected to have:
    /// the value of an attribute, a field or parameter default, an
    /// annotated `let` or an argument of a call.
    fn expected_type(&self, file: FileId, prev: SyntaxToken<'_>) -> Option<TypeId> {
        let owner = prev.parent();
        match (prev.kind(), owner.kind()) {
            (TokenKind::Eq, NodeKind::Attr) => owner
                .children()
                .find(|child| child.kind() == NodeKind::AttrPath)
                .and_then(|path| {
                    self.field_refs
                        .iter()
                        .find(|(f, i, _)| *f == file && *i == path.index())
                        .map(|(_, _, found)| *found)
                })
                .and_then(|found| self.field_ref_type(found))
                .or_else(|| self.path_type(file, owner)),
            (TokenKind::Eq, NodeKind::Field) => {
                let structure = self.struct_declared_by(file, owner.parent()?)?;
                let span = owner.span();
                self.types
                    .structure(structure)
                    .fields
                    .iter()
                    .find(|field| contains(span, field.span))
                    .map(|field| field.ty)
            }
            (TokenKind::Eq, NodeKind::Let | NodeKind::Binding) => {
                match self.fact_of(file, owner.index())?.1 {
                    Fact::Let(LetFact::Global(global)) => {
                        match &self.globals.get(global.index())?.kind {
                            GlobalKind::Let(state) => match &state.state {
                                LetState::Done { ty, .. } => Some(*ty),
                                _ => None,
                            },
                            GlobalKind::Fn(_) => None,
                        }
                    }
                    Fact::Let(LetFact::Local(local)) => {
                        let (unit, _) = self.fact_of(file, owner.index())?;
                        unit.locals.get(local.index()).map(|def| def.ty)
                    }
                    _ => None,
                }
            }
            (TokenKind::Eq, NodeKind::Param) => self.param_type(file, owner),
            (TokenKind::LBracket | TokenKind::Comma, NodeKind::List) => {
                let list = self.expected_type(file, token_before(owner)?)?;
                let list = self.types.unwrap_option(list).unwrap_or(list);
                match self.types.get(self.types.peel(list)) {
                    Type::List(element) | Type::Set(element) => Some(*element),
                    _ => None,
                }
            }
            (TokenKind::LParen | TokenKind::Comma, NodeKind::ArgList) => {
                let callee = owner.parent()?.children().next()?;
                let Some((_, Fact::Expr(expr))) = self.fact_of(file, callee.index()) else {
                    return None;
                };
                let Type::Fn(params, _) = self.types.get(self.types.peel(expr.ty)) else {
                    return None;
                };
                let index = owner
                    .children_with_tokens()
                    .filter(|element| {
                        matches!(element, SyntaxElement::Token(t)
                            if t.kind() == TokenKind::Comma && t.span().end <= prev.span().end)
                    })
                    .count();
                params.get(index).copied()
            }
            _ => None,
        }
    }

    /// Returns the declared type of the parameter `param` of a function or
    /// of a payload variant.
    fn param_type(&self, file: FileId, param: SyntaxNode<'_>) -> Option<TypeId> {
        let span = param.span();
        let decl = param.parent()?.parent()?;
        match decl.kind() {
            NodeKind::FnDecl => self.globals.iter().find_map(|global| match &global.kind {
                GlobalKind::Fn(sig) if global.file == file && global.node == decl.index() => sig
                    .params
                    .iter()
                    .find(|p| contains(span, p.span))
                    .map(|p| p.ty),
                _ => None,
            }),
            NodeKind::Variant => self.types.sums.iter().find_map(|sum| {
                if sum.file != file || sum.decl.is_some() {
                    return None;
                }
                sum.variants
                    .iter()
                    .flat_map(|v| v.fields.iter().flatten())
                    .find(|field| field.span.start < field.span.end && contains(span, field.span))
                    .map(|field| field.ty)
            }),
            _ => None,
        }
    }

    /// Returns the variants of the scrutinee of the `match` expression
    /// `node`, which its arms' patterns name.
    fn scrutinee_variants(&self, file: FileId, node: SyntaxNode<'_>) -> Vec<Completion> {
        let Some(scrutinee) = node.children().next() else {
            return Vec::new();
        };
        match self.fact_of(file, scrutinee.index()) {
            Some((_, Fact::Expr(expr))) => self
                .types
                .as_sum(expr.ty)
                .map(|sum| self.variants(sum))
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Returns the type of the field that the path of the attribute
    /// statement `attr` names, read by the names of its steps, for a
    /// statement the checker could not resolve because it is unfinished.
    fn path_type(&self, file: FileId, attr: SyntaxNode<'_>) -> Option<TypeId> {
        let BodyTarget::Struct(mut structure) = self.body_target(file, enclosing_body(attr)?)?
        else {
            return None;
        };
        let path = attr
            .children()
            .find(|child| child.kind() == NodeKind::AttrPath)?;
        let mut steps = path
            .children_with_tokens()
            .filter_map(|element| match element {
                SyntaxElement::Token(token) if is_word(token.kind()) => Some(token.text()),
                _ => None,
            })
            .peekable();
        while let Some(step) = steps.next() {
            let (_, field) = self.types.structure(structure).field(step)?;
            if steps.peek().is_none() {
                return Some(field.ty);
            }
            structure = self.struct_of(field.ty)?;
        }
        None
    }

    fn field_ref_type(&self, found: FieldRef) -> Option<TypeId> {
        match found {
            FieldRef::Struct(structure, index) => self
                .types
                .structure(structure)
                .fields
                .get(index)
                .map(|field| field.ty),
            FieldRef::Payload {
                sum,
                variant,
                index,
            } => self
                .types
                .sum(sum)
                .variants
                .get(variant)?
                .fields
                .as_ref()?
                .get(index)
                .map(|field| field.ty),
        }
    }

    /// Returns the names in scope at `offset`: the locals whose binding encloses it first,
    /// innermost first, then the file's names, the prelude's and the
    /// built-in functions.
    fn names_in_scope(&self, file: FileId, root: SyntaxNode<'_>, offset: usize) -> Vec<Completion> {
        let mut locals = Vec::new();
        for unit in self.units.iter().filter(|unit| unit.file == file) {
            for local in &unit.locals {
                let Some(scope) = local_scope(root, local.span, offset) else {
                    continue;
                };
                let detail = format!("{}: {}", local.name, self.types.render(local.ty));
                locals.push((
                    scope.end - scope.start,
                    completion(&local.name, CompletionKind::Binding, detail, None),
                ));
            }
        }
        locals.sort_by_key(|(size, _)| *size);
        let mut found: Vec<Completion> = locals.into_iter().map(|(_, c)| c).collect();
        for scope in self
            .scopes
            .get(file.index())
            .into_iter()
            .chain([&self.prelude])
        {
            found.extend(self.values(scope));
        }
        for symbol in &self.types.symbols {
            if builtins::lookup(&symbol.constructor)
                .and_then(builtins::Builtin::utf8_input)
                .is_some()
            {
                found.push(completion(
                    &symbol.constructor,
                    CompletionKind::Function,
                    format!("fn {}(Str) -> {}", symbol.constructor, symbol.name),
                    None,
                ));
            }
        }
        found.extend(builtins::names().map(|name| Completion {
            label: name.to_owned(),
            kind: CompletionKind::Function,
            detail: format!("built-in function {name}"),
            doc: None,
        }));
        found.extend(self.types_of_scope(self.scopes.get(file.index())));
        found.extend(self.types_of_scope(Some(&self.prelude)));
        dedup(found)
    }

    /// Returns the types in scope in `file` at `prev`: the type parameters
    /// of the declarations around it, the built-in types, the file's and
    /// the prelude's, and the import aliases that qualify a type.
    fn types_in_scope(&self, file: FileId, prev: SyntaxToken<'_>) -> Vec<Completion> {
        let params = prev
            .parent()
            .ancestors()
            .filter_map(|node| {
                node.children()
                    .find(|child| child.kind() == NodeKind::TypeParamList)
            })
            .flat_map(|list| {
                list.children_with_tokens()
                    .filter_map(|element| match element {
                        SyntaxElement::Token(t) if t.kind() == TokenKind::TypeIdent => {
                            Some(t.text())
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|name| !BUILTIN_TYPE_NAMES.contains(name))
            .map(|name| {
                completion(
                    name,
                    CompletionKind::Type,
                    format!("type parameter {name}"),
                    None,
                )
            });
        let mut found: Vec<Completion> = params.collect();
        let scope = self.scopes.get(file.index());
        let unshadowed = UNRESERVED_TYPE_NAMES.into_iter().filter(|name| {
            !scope.is_some_and(|s| s.types.contains_key(*name))
                && !self.prelude.types.contains_key(*name)
        });
        found.extend(
            BUILTIN_TYPE_NAMES
                .into_iter()
                .chain(unshadowed)
                .map(|name| Completion {
                    label: name.to_owned(),
                    kind: CompletionKind::Type,
                    detail: format!("built-in type {name}"),
                    doc: None,
                }),
        );
        found.extend(self.types_of_scope(scope));
        found.extend(self.types_of_scope(Some(&self.prelude)));
        if let Some(scope) = scope {
            found.extend(
                self.values(scope)
                    .into_iter()
                    .filter(|c| c.kind == CompletionKind::Module),
            );
        }
        dedup(found)
    }

    fn values(&self, scope: &FileScope) -> Vec<Completion> {
        scope
            .values
            .iter()
            .filter_map(|(name, item)| match item {
                ValueItem::Global(global) => {
                    let found = self.describe_global(*global)?;
                    let kind = match self.globals.get(global.index())?.kind {
                        super::decls::GlobalKind::Fn(_) => CompletionKind::Function,
                        super::decls::GlobalKind::Let(_) => CompletionKind::Binding,
                    };
                    Some(completion(name, kind, found.detail, found.doc))
                }
                ValueItem::Module(_) => Some(completion(
                    name,
                    CompletionKind::Module,
                    format!("module {name}"),
                    None,
                )),
            })
            .collect()
    }

    fn types_of_scope(&self, scope: Option<&FileScope>) -> Vec<Completion> {
        let Some(scope) = scope else {
            return Vec::new();
        };
        scope
            .types
            .iter()
            .filter_map(|(name, item)| {
                let found = self.describe_type_item(*item)?;
                Some(completion(
                    name,
                    CompletionKind::Type,
                    found.detail,
                    found.doc,
                ))
            })
            .collect()
    }

    fn module_members(&self, module: FileId) -> Vec<Completion> {
        let Some(scope) = self.scopes.get(module.index()) else {
            return Vec::new();
        };
        let mut found: Vec<Completion> = self
            .values(scope)
            .into_iter()
            .filter(|c| c.kind != CompletionKind::Module)
            .collect();
        found.extend(self.types_of_scope(Some(scope)));
        if let Origin::HostModule(path) = &self.program.file(module).origin {
            found.extend(self.host_fns.names(path).filter_map(|name| {
                let host = self.host_fns.find(path, name)?;
                let described = self.describe_host(host);
                Some(completion(
                    name,
                    CompletionKind::Function,
                    described.detail,
                    None,
                ))
            }));
        }
        dedup(found)
    }

    fn fields(&self, structure: StructId) -> Vec<Completion> {
        let def = self.types.structure(structure);
        (0..def.fields.len())
            .filter_map(|index| {
                let found = self.describe_field(structure, index)?;
                Some(completion(
                    &def.fields[index].name,
                    CompletionKind::Field,
                    found.detail,
                    found.doc,
                ))
            })
            .collect()
    }

    fn block_kinds(&self, structure: StructId) -> Vec<Completion> {
        let def = self.types.structure(structure);
        def.fields
            .iter()
            .enumerate()
            .filter_map(|(index, field)| {
                let kind = field.block.as_ref()?;
                let found = self.describe_field(structure, index)?;
                Some(completion(
                    kind,
                    CompletionKind::BlockKind,
                    found.detail,
                    found.doc,
                ))
            })
            .collect()
    }

    fn payload(&self, sum: SumId, variant: usize) -> Vec<Completion> {
        let def = self.types.sum(sum);
        let Some(fields) = def.variants.get(variant).and_then(|v| v.fields.as_ref()) else {
            return Vec::new();
        };
        fields
            .iter()
            .map(|field| {
                let found = self.declared_field(
                    def.file,
                    (&field.name, field.span, field.ty, field.ty_span),
                    &None,
                    def.decl.is_some(),
                );
                completion(&field.name, CompletionKind::Field, found.detail, found.doc)
            })
            .collect()
    }

    fn variants(&self, sum: SumId) -> Vec<Completion> {
        let def = self.types.sum(sum);
        (0..def.variants.len())
            .filter_map(|index| {
                let found = self.describe_variant(sum, index)?;
                Some(completion(
                    &def.variants[index].name,
                    CompletionKind::Variant,
                    found.detail,
                    found.doc,
                ))
            })
            .collect()
    }

    /// Returns the struct a value of type `ty` holds, through an `Option`.
    fn struct_of(&self, ty: TypeId) -> Option<StructId> {
        let inner = self.types.unwrap_option(ty).unwrap_or(ty);
        self.types.as_struct(inner)
    }
}

fn completion(
    label: &str,
    kind: CompletionKind,
    detail: String,
    doc: Option<String>,
) -> Completion {
    Completion {
        label: label.to_owned(),
        kind,
        detail,
        doc,
    }
}

/// Keeps the first candidate of each label.
fn dedup(found: Vec<Completion>) -> Vec<Completion> {
    let mut seen = std::collections::BTreeSet::new();
    found
        .into_iter()
        .filter(|c| seen.insert(c.label.clone()))
        .collect()
}

/// Returns the last token before `node` among the tokens of its parent,
/// past trivia and line feeds.
fn token_before(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    let start = node.span().start;
    node.parent()?
        .children_with_tokens()
        .filter_map(|element| match element {
            SyntaxElement::Token(token)
                if token.span().end <= start
                    && !token.kind().is_trivia()
                    && token.kind() != TokenKind::Newline =>
            {
                Some(token)
            }
            _ => None,
        })
        .last()
}

/// Returns whether `value` reads as one word that a symbol type accepts,
/// such as `x86_64`, `Utility` or `name@1.2`.
fn is_symbol_word(value: &str) -> bool {
    let lexed = lex(value);
    lexed.diagnostics.is_empty()
        && matches!(
            lexed.tokens.as_slice(),
            [token, end] if end.kind == TokenKind::Eof
                && matches!(token.kind, TokenKind::Ident | TokenKind::TypeIdent | TokenKind::SymWord)
                && token.span.end == value.len()
        )
}

/// Returns `value` as a string literal that evaluates to it.
fn quote(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("#{", "\\#{");
    format!("\"{escaped}\"")
}

fn is_word(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::Ident | TokenKind::TypeIdent)
}

/// Returns whether `token` can be the start of a word being typed: a name,
/// or a keyword that a longer name begins with.
fn is_prefix(token: SyntaxToken<'_>) -> bool {
    is_word(token.kind()) || TokenKind::keyword(token.text()) == Some(token.kind())
}

/// Returns whether the text after `prev` up to `offset` names something
/// new: a declaration after its keyword, a binding after `for` or `as`, or
/// the label of a block statement after its kind.
fn names_something(prev: SyntaxToken<'_>, offset: usize) -> bool {
    match prev.kind() {
        TokenKind::StructKw
        | TokenKind::TypeKw
        | TokenKind::FnKw
        | TokenKind::LetKw
        | TokenKind::ForKw
        | TokenKind::AsKw => true,
        kind => {
            let parent = prev.parent();
            let statement = match parent.kind() {
                NodeKind::Block | NodeKind::AttrPath => true,
                NodeKind::Error => parent
                    .parent()
                    .is_some_and(|p| matches!(p.kind(), NodeKind::Body | NodeKind::File)),
                _ => false,
            };
            is_word(kind) && prev.span().end < offset && statement
        }
    }
}

/// Returns the name of the top-level `let` whose value holds `prev`.
fn defined_let(prev: SyntaxToken<'_>) -> Option<String> {
    let decl = prev.parent().ancestors().find(|node| {
        node.kind() == NodeKind::Let && node.parent().is_some_and(|p| p.kind() == NodeKind::File)
    })?;
    decl.children_with_tokens()
        .find_map(|element| match element {
            SyntaxElement::Token(t) if t.kind() == TokenKind::Ident => Some(t.text().to_owned()),
            _ => None,
        })
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

/// Collects the tokens of `node` that end at or before `offset`, without
/// trivia and the end of the file, in source order.
fn collect_tokens<'a>(node: SyntaxNode<'a>, offset: usize, out: &mut Vec<SyntaxToken<'a>>) {
    for element in node.children_with_tokens() {
        match element {
            SyntaxElement::Token(token) => {
                if token.span().end <= offset
                    && !token.kind().is_trivia()
                    && token.kind() != TokenKind::Eof
                {
                    out.push(token);
                }
            }
            SyntaxElement::Node(child) => {
                if child.span().start < offset {
                    collect_tokens(child, offset, out);
                }
            }
        }
    }
}

/// Returns whether `offset` is inside the text of a string or a comment,
/// where nothing is completed. The expression of an interpolation is code.
fn in_text(root: SyntaxNode<'_>, offset: usize) -> bool {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        for element in node.children_with_tokens() {
            match element {
                SyntaxElement::Node(child) => {
                    let span = child.span();
                    if span.start < offset && offset <= span.end {
                        stack.push(child);
                    }
                }
                SyntaxElement::Token(token) => {
                    let span = token.span();
                    let inside = span.start < offset && offset <= span.end;
                    let text = match token.kind() {
                        TokenKind::Comment
                        | TokenKind::DocComment
                        | TokenKind::Bytes
                        | TokenKind::StrText
                        | TokenKind::StrEscape
                        | TokenKind::StrLayout => inside,
                        TokenKind::StrStart
                        | TokenKind::MStrStart
                        | TokenKind::RawStrStart
                        | TokenKind::RawMStrStart => offset == span.end,
                        _ => false,
                    };
                    if text {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Returns the nearest `Body` or `File` around `node`, not `node` itself.
fn enclosing_body(node: SyntaxNode<'_>) -> Option<SyntaxNode<'_>> {
    node.ancestors()
        .skip(1)
        .find(|n| matches!(n.kind(), NodeKind::Body | NodeKind::File))
}

/// Returns the span in which the local bound at `name` is visible, when it
/// contains `offset`. A binding is visible after what binds it: a `let`
/// statement to the end of its body, and a binding of a `let` expression,
/// the parameters of a function, the source of a loop and the pattern of a
/// `match` arm from after their end to the end of their construct, so a
/// binder that is being typed does not see its own name.
fn local_scope(root: SyntaxNode<'_>, name: Span, offset: usize) -> Option<Span> {
    let binder = root.cover(name.start)?;
    let scope = binder.ancestors().find(|n| {
        matches!(
            n.kind(),
            NodeKind::FnDecl
                | NodeKind::Lambda
                | NodeKind::MatchArm
                | NodeKind::LetExpr
                | NodeKind::ForStmt
                | NodeKind::ListComp
                | NodeKind::MapComp
                | NodeKind::Let
        )
    })?;
    let end_of = |node: Option<SyntaxNode<'_>>| node.map_or(scope.span().start, |n| n.span().end);
    let start = match scope.kind() {
        NodeKind::Let => {
            let body = scope.parent().filter(|p| p.kind() == NodeKind::Body)?;
            let span = Span {
                start: scope.span().end,
                end: body.span().end,
            };
            return (span.start <= offset && offset <= span.end).then_some(span);
        }
        NodeKind::LetExpr => end_of(binder.ancestors().find(|n| n.kind() == NodeKind::Binding)),
        NodeKind::FnDecl | NodeKind::Lambda => {
            end_of(scope.children().find(|n| n.kind() == NodeKind::ParamList))
        }
        NodeKind::MatchArm => end_of(scope.children().next()),
        _ => {
            let after_in = scope
                .children_with_tokens()
                .skip_while(
                    |e| !matches!(e, SyntaxElement::Token(t) if t.kind() == TokenKind::InKw),
                )
                .find_map(|e| match e {
                    SyntaxElement::Node(n) => Some(n),
                    SyntaxElement::Token(_) => None,
                });
            end_of(after_in)
        }
    };
    let span = Span {
        start,
        end: scope.span().end,
    };
    (span.start < offset && offset <= span.end).then_some(span)
}
