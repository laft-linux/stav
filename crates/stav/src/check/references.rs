//! Which declaration each name of a checked file belongs to, for tools that
//! find every use of a name.

use std::collections::{BTreeMap, BTreeSet};

use super::Checked;
use super::decls::{GlobalKind, TypeItem, ValueItem};
use super::load::FileId;
use super::model::{Callee, Fact, Meaning, PatternFact, Target, Unit, UnitId};
use super::types::{GlobalId, ParamDef, StructId, SumId, Type, TypeId};
use crate::ast::{self, Expr, Key, StrPart};
use crate::span::{SourceSpan, Span};
use crate::syntax::{NodeKind, SyntaxNode, SyntaxToken};

/// A name in a file and the declaration it belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct Occurrence {
    /// The bytes of the name, without the quotes of a name written as a
    /// string.
    pub span: Span,
    /// The name that the declaration declares. For the name of the
    /// declaration itself, this is the occurrence.
    pub declaration: SourceSpan,
}

impl Checked {
    /// Returns every name of `file` that belongs to a declaration, with that
    /// declaration, in source order: the names of `let` bindings, loop and
    /// pattern bindings, parameters, functions, types, fields, variants and
    /// import aliases, where they are declared and where they are used.
    ///
    /// A name can belong to several declarations and then occurs once for
    /// each. `Heading { level }` names the field and the binding `level`,
    /// and a part file that is included under two structs names the fields
    /// of both. A use through an import alias belongs to the alias, and what
    /// follows the alias to the declaration in the module, so two aliases of
    /// one module are told apart.
    ///
    /// The kind of a block belongs to the field that the block contributes
    /// to, also where a `block` clause gives it a name of its own.
    ///
    /// Names that the checker could not resolve are left out, and so are
    /// names that the language or the host provides without a declaration in
    /// a file. A file with errors has the names that were resolved in spite
    /// of them.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec, SourceSpan, Span, analyze};
    ///
    /// let source = "struct Root { port: Int = 80 }\nport = 443\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = analyze(&host, &root);
    /// let file = checked.files().next().unwrap().0;
    /// let declared = SourceSpan { file, span: Span { start: 14, end: 18 } };
    /// let uses: Vec<&str> = checked
    ///     .occurrences(file)
    ///     .iter()
    ///     .filter(|found| found.declaration == declared)
    ///     .map(|found| &source[found.span.range()])
    ///     .collect();
    /// assert_eq!(uses, ["port", "port"]);
    /// ```
    pub fn occurrences(&self, file: FileId) -> Vec<Occurrence> {
        let Some(parsed) = self.program.files.get(file.index()).map(|f| &f.parsed) else {
            return Vec::new();
        };
        let units: Vec<(UnitId, &Unit)> = self
            .units
            .iter()
            .enumerate()
            .filter(|(_, unit)| unit.file == file)
            .map(|(index, unit)| (UnitId::new(index), unit))
            .collect();
        let mut names = Names {
            checked: self,
            file,
            units: &units,
            type_refs: self
                .type_refs
                .iter()
                .filter(|(f, _, _)| *f == file)
                .map(|(_, index, item)| (*index, *item))
                .collect(),
            found: BTreeSet::new(),
        };
        names.declarations();
        for index in 0..parsed.tree.node_count() {
            if let Some(node) = parsed.tree.node(index) {
                names.node(node);
            }
        }
        names.found.into_iter().collect()
    }
}

/// The names found so far in one file.
struct Names<'a> {
    checked: &'a Checked,
    file: FileId,
    /// The units of the file: one for each role that it is checked in.
    units: &'a [(UnitId, &'a Unit)],
    type_refs: BTreeMap<usize, TypeItem>,
    found: BTreeSet<Occurrence>,
}

/// What a name before a dot names, when it is no value.
enum Qualifier {
    Module,
    Type(TypeItem),
}

/// Returns the text of a name written as a word or a plain string, and its
/// span without quotes.
fn written(key: Key<'_>) -> Option<(String, Span)> {
    let text = ast::static_key(key)?;
    let span = match key {
        Key::Name(token) => token.span(),
        Key::Str(string) => {
            let mut parts = string.parts().filter_map(|part| match part {
                StrPart::Text(token) | StrPart::Escape(token) => Some(token.span()),
                StrPart::Interp(_) => None,
            });
            let first = parts.next()?;
            Span {
                start: first.start,
                end: parts.last().unwrap_or(first).end,
            }
        }
    };
    Some((text.into_owned(), span))
}

impl<'a> Names<'a> {
    fn add(&mut self, span: Span, declaration: Option<SourceSpan>) {
        if let Some(declaration) = declaration
            && span.start < span.end
            && declaration.span.start < declaration.span.end
        {
            self.found.insert(Occurrence { span, declaration });
        }
    }

    fn declare(&mut self, span: Span) {
        let file = self.file;
        self.add(span, Some(SourceSpan { file, span }));
    }

    /// Adds the names that the file declares.
    fn declarations(&mut self) {
        let checked = self.checked;
        let file = self.file;
        for global in checked.globals.iter().filter(|g| g.file == file) {
            self.declare(global.span);
            if let GlobalKind::Fn(sig) = &global.kind {
                self.declare_params(&sig.params);
            }
        }
        for def in &checked.types.structs {
            if def.file == file && def.decl.is_none() {
                self.declare(def.span);
                for field in &def.fields {
                    self.declare(field.span);
                }
            }
        }
        for def in &checked.types.sums {
            if def.file == file && def.decl.is_none() && !def.builtin {
                self.declare(def.span);
                for variant in &def.variants {
                    self.declare(variant.span);
                    self.declare_params(variant.fields.as_deref().unwrap_or_default());
                }
            }
        }
        for alias in checked.aliases.iter().filter(|a| a.file == file) {
            self.declare(alias.span);
        }
        for def in &checked.types.opaques {
            if let (Some(f), Some(span)) = (def.file, def.span)
                && f == file
            {
                self.declare(span);
            }
        }
        for function in checked.host_fns.iter() {
            if let Some(at) = function.definition
                && at.file == file
            {
                self.declare(at.span);
            }
        }
        for link in &checked.program.file(file).imports {
            self.declare(link.alias_span);
        }
        for (_, unit) in self.units {
            for local in &unit.locals {
                self.declare(local.span);
            }
        }
    }

    fn declare_params(&mut self, params: &[ParamDef]) {
        for param in params {
            self.declare(param.span);
        }
    }

    /// Adds the names written directly in `node`.
    fn node(&mut self, node: SyntaxNode<'a>) {
        match node.kind() {
            NodeKind::TypePath => {
                if let Some(path) = ast::TypePath::cast(node) {
                    let words: Vec<_> = path.segments().collect();
                    let item = self.type_refs.get(&node.index()).copied().or_else(|| {
                        match node.parent()?.kind() {
                            NodeKind::StructLit => self.written_type(&words),
                            _ => None,
                        }
                    });
                    self.type_words(&words, item);
                }
            }
            NodeKind::FnDecl => {
                if let Some(word) = ast::FnDecl::cast(node).and_then(ast::FnDecl::receiver) {
                    self.type_words(&[word], self.written_type(&[word]));
                }
            }
            NodeKind::Field => {
                if let Some(field) = ast::Field::cast(node)
                    && let (Some(name), Some(kind)) = (field.name(), field.block_kind())
                {
                    let file = self.file;
                    let span = name.span();
                    self.add(kind.span(), Some(SourceSpan { file, span }));
                }
            }
            NodeKind::NamedPredicate => self.predicate(node),
            NodeKind::NamePat | NodeKind::VariantPat => self.pattern(node),
            NodeKind::Name | NodeKind::FieldExpr => self.value(node),
            NodeKind::Arg => self.argument(node),
            NodeKind::MapEntry => self.entry(node),
            NodeKind::MapComp => {
                let Some(Key::Name(key)) = ast::MapComp::cast(node).and_then(ast::MapComp::key)
                else {
                    return;
                };
                for &(_, unit) in self.units {
                    if let Some(Meaning::MapCompKey { key: meaning, .. }) = meaning(unit, node) {
                        self.add(key.span(), self.named(unit, meaning));
                    }
                }
            }
            NodeKind::AttrPath => {
                let Some((attr, path)) = node.parent().zip(ast::AttrPath::cast(node)) else {
                    return;
                };
                for &(id, unit) in self.units {
                    if let Some(target) = self.enclosing(id, unit, attr) {
                        self.attribute(target, path);
                    }
                }
            }
            NodeKind::Block => {
                let Some(block) = ast::Block::cast(node) else {
                    return;
                };
                for &(id, unit) in self.units {
                    if let Some(target) = self.enclosing(id, unit, node) {
                        self.block(unit, target, block);
                    }
                }
            }
            _ => {}
        }
    }

    /// Adds the words of a type path, whose last one names `item`.
    fn type_words(&mut self, words: &[SyntaxToken<'_>], item: Option<TypeItem>) {
        if let [alias, _] = words {
            self.add(alias.span(), self.alias(alias.text()));
        }
        if let Some((word, item)) = words.last().zip(item) {
            self.add(word.span(), self.type_item(item));
        }
    }

    /// Resolves a type path written where no type parameter is in scope.
    fn written_type(&self, words: &[SyntaxToken<'_>]) -> Option<TypeItem> {
        match words {
            [name] => self.lookup_type(name.text()),
            [alias, name] => match self.lookup_value(alias.text())? {
                ValueItem::Module(Some(module)) => self.member_type(module, name.text()),
                _ => None,
            },
            _ => None,
        }
    }

    fn lookup_type(&self, name: &str) -> Option<TypeItem> {
        let checked = self.checked;
        checked.scopes[self.file.index()]
            .types
            .get(name)
            .or_else(|| checked.prelude.types.get(name))
            .copied()
    }

    fn lookup_value(&self, name: &str) -> Option<ValueItem> {
        let checked = self.checked;
        checked.scopes[self.file.index()]
            .values
            .get(name)
            .or_else(|| checked.prelude.values.get(name))
            .copied()
    }

    fn member_type(&self, module: FileId, name: &str) -> Option<TypeItem> {
        self.checked.scopes[module.index()].types.get(name).copied()
    }

    fn alias(&self, name: &str) -> Option<SourceSpan> {
        let links = &self.checked.program.file(self.file).imports;
        links
            .iter()
            .find(|link| link.alias == name)
            .map(|link| SourceSpan {
                file: self.file,
                span: link.alias_span,
            })
    }

    fn predicate(&mut self, node: SyntaxNode<'_>) {
        let Some(predicate) = ast::NamedPredicate::cast(node) else {
            return;
        };
        let words: Vec<_> = predicate.segments().collect();
        let found = match words.as_slice() {
            [name] if name.text() == "nonEmpty" && predicate.args().is_none() => None,
            [name] if name.text() == "matches" && predicate.args().is_some() => None,
            [name] => self.lookup_value(name.text()),
            [alias, name] => {
                self.add(alias.span(), self.alias(alias.text()));
                match self.lookup_value(alias.text()) {
                    Some(ValueItem::Module(Some(module))) => self.checked.scopes[module.index()]
                        .values
                        .get(name.text())
                        .copied(),
                    _ => None,
                }
            }
            _ => None,
        };
        if let (Some(ValueItem::Global(global)), Some(name)) = (found, words.last()) {
            self.add(name.span(), self.global(global));
        }
    }

    fn pattern(&mut self, node: SyntaxNode<'a>) {
        let words: Vec<SyntaxToken<'_>> = match node.kind() {
            NodeKind::NamePat => ast::NamePat::cast(node).map(|p| p.segments().collect()),
            _ => ast::VariantPat::cast(node).map(|p| p.segments().collect()),
        }
        .unwrap_or_default();
        let Some((last, qualifier)) = words.split_last() else {
            return;
        };
        if !qualifier.is_empty() {
            self.type_words(qualifier, self.written_type(qualifier));
        }
        for &(_, unit) in self.units {
            match unit.facts.get(node.index()) {
                Some(Fact::Pattern(PatternFact::Binder(local))) => {
                    let binder = Meaning::Local(*local);
                    self.add(last.span(), self.named(unit, &binder));
                }
                Some(Fact::Pattern(PatternFact::Variant {
                    sum,
                    variant,
                    fields,
                })) => {
                    self.add(last.span(), self.variant(*sum, *variant));
                    for field in ast::VariantPat::cast(node)
                        .into_iter()
                        .flat_map(ast::VariantPat::fields)
                    {
                        let Some(name) = field.name() else { continue };
                        let Some(index) = self.payload_index(*sum, *variant, name.text()) else {
                            continue;
                        };
                        self.add(name.span(), self.payload(*sum, *variant, index));
                        let bound = fields.iter().find(|(i, _)| *i == index);
                        if let (None, Some((_, Some(local)))) = (field.pattern(), bound) {
                            let binder = Meaning::Local(*local);
                            self.add(name.span(), self.named(unit, &binder));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Adds the name that `node`, a name or a field access, ends with.
    fn value(&mut self, node: SyntaxNode<'a>) {
        let word = match node.kind() {
            NodeKind::Name => ast::Name::cast(node).and_then(ast::Name::token),
            _ => ast::FieldExpr::cast(node).and_then(ast::FieldExpr::field),
        };
        let Some(word) = word else { return };
        for &(_, unit) in self.units {
            let called = || {
                let call = leads(node, NodeKind::Call)?;
                match meaning(unit, call)? {
                    Meaning::Call(call) => self.callee(&call.callee),
                    _ => None,
                }
            };
            let named = match unit.facts.get(node.index()) {
                Some(Fact::Expr(expr)) => self.named(unit, &expr.meaning),
                _ => None,
            };
            let found = named.or_else(called).or_else(|| {
                if !qualifies(unit, node) {
                    return None;
                }
                match self.qualifier(node)? {
                    Qualifier::Module => self.alias(word.text()),
                    Qualifier::Type(item) => self.type_item(item),
                }
            });
            self.add(word.span(), found);
        }
    }

    fn qualifier(&self, node: SyntaxNode<'_>) -> Option<Qualifier> {
        if let Some(name) = ast::Name::cast(node) {
            let name = name.token()?.text();
            return match self.lookup_value(name) {
                Some(ValueItem::Module(_)) => Some(Qualifier::Module),
                Some(ValueItem::Global(_)) => None,
                None => self.lookup_type(name).map(Qualifier::Type),
            };
        }
        let field = ast::FieldExpr::cast(node)?;
        let Some(Expr::Name(alias)) = field.base() else {
            return None;
        };
        match self.lookup_value(alias.token()?.text())? {
            ValueItem::Module(Some(module)) => self
                .member_type(module, field.field()?.text())
                .map(Qualifier::Type),
            _ => None,
        }
    }

    fn argument(&mut self, node: SyntaxNode<'_>) {
        let Some(name) = ast::Arg::cast(node).and_then(ast::Arg::name) else {
            return;
        };
        let Some(call) = node.parent().and_then(|list| list.parent()) else {
            return;
        };
        for &(_, unit) in self.units {
            let Some(Meaning::Call(call)) = meaning(unit, call) else {
                continue;
            };
            let found = match call.callee {
                Callee::Global(global) => {
                    let def = &self.checked.globals[global.index()];
                    match &def.kind {
                        GlobalKind::Fn(sig) => sig
                            .params
                            .iter()
                            .find(|param| param.name == name.text())
                            .map(|param| SourceSpan {
                                file: def.file,
                                span: param.span,
                            }),
                        GlobalKind::Let(_) => None,
                    }
                }
                Callee::Variant { sum, variant } => self
                    .payload_index(sum, variant, name.text())
                    .and_then(|index| self.payload(sum, variant, index)),
                _ => None,
            };
            self.add(name.span(), found);
        }
    }

    /// Adds the key of an entry of a struct literal, or of a map literal
    /// whose keys are variants.
    fn entry(&mut self, node: SyntaxNode<'_>) {
        let Some((text, span)) = ast::MapEntry::cast(node)
            .and_then(ast::MapEntry::key)
            .and_then(written)
        else {
            return;
        };
        let Some(braces) = node.parent() else { return };
        for &(_, unit) in self.units {
            // The braces of a named literal and of a record update have no
            // fact of their own.
            let literal = match unit.facts.get(braces.index()) {
                Some(Fact::None) | None => braces.parent(),
                Some(_) => Some(braces),
            };
            let Some(Fact::Expr(expr)) = literal.and_then(|l| unit.facts.get(l.index())) else {
                continue;
            };
            let found = match self.body(expr.ty) {
                Some(Target::Map { key, .. }) => self.key_variant(key, &text),
                Some(target) => self.field_of(target, &text).map(|(found, _)| found),
                None => None,
            };
            self.add(span, found);
        }
    }

    /// Adds the words of an attribute path in a body of `target`, up to the
    /// first that names nothing.
    fn attribute(&mut self, mut target: Target, path: ast::AttrPath<'_>) {
        for key in path.keys() {
            let Some((text, span)) = written(key) else {
                return;
            };
            let ty = match target {
                Target::Map { key, value } => {
                    self.add(span, self.key_variant(key, &text));
                    value
                }
                _ => {
                    let Some((found, ty)) = self.field_of(target, &text) else {
                        return;
                    };
                    self.add(span, Some(found));
                    ty
                }
            };
            let Some(next) = self.body(ty) else { return };
            target = next;
        }
    }

    /// Adds the kind and the label of a block in a body of `target`.
    fn block(&mut self, unit: &Unit, target: Target, block: ast::Block<'_>) {
        let Some(kind) = block.kind() else { return };
        let clause = match target {
            Target::Struct(s) => self
                .checked
                .types
                .structure(s)
                .fields
                .iter()
                .find(|field| field.block.as_deref() == Some(kind.text()))
                .map(|field| field.name.as_str()),
            _ => None,
        };
        let Some((field, ty)) = self.field_of(target, clause.unwrap_or(kind.text())) else {
            return;
        };
        self.add(kind.span(), Some(field));
        let Some(Fact::Block(fact)) = unit.facts.get(block.syntax().index()) else {
            return;
        };
        let Some((text, span)) = block.label().and_then(written) else {
            return;
        };
        if fact.label_variant {
            let found = match fact.target {
                Target::Variant { sum, variant } => self.variant(sum, variant),
                _ => match self.body(ty) {
                    Some(Target::Map { key, .. }) => self.key_variant(key, &text),
                    _ => None,
                },
            };
            self.add(span, found);
        }
    }

    /// Returns what the body that the statement `node` belongs to is a body
    /// of, in the role of `unit`.
    fn enclosing(&self, id: UnitId, unit: &Unit, node: SyntaxNode<'_>) -> Option<Target> {
        for outer in node.ancestors().skip(1) {
            match outer.kind() {
                NodeKind::Block => {
                    return match unit.facts.get(outer.index()) {
                        Some(Fact::Block(fact)) => Some(fact.target),
                        _ => None,
                    };
                }
                NodeKind::PartExpr => {
                    let Some(Fact::Expr(expr)) = unit.facts.get(outer.index()) else {
                        return None;
                    };
                    return match self.checked.types.get(expr.ty) {
                        Type::Part(structure) => Some(Target::Struct(*structure)),
                        _ => None,
                    };
                }
                _ => {}
            }
        }
        let entry = self.checked.entries.contains(&id);
        unit.target
            .or(self.checked.root.filter(|_| entry))
            .map(Target::Struct)
    }

    /// Returns what a body or an attribute path inside a value of type `ty`
    /// is typed against.
    fn body(&self, ty: TypeId) -> Option<Target> {
        let types = &self.checked.types;
        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        match types.get(inner) {
            Type::Struct(structure) => Some(Target::Struct(*structure)),
            Type::Map(key, value) => Some(Target::Map {
                key: *key,
                value: *value,
            }),
            _ => None,
        }
    }

    /// Returns the field `name` of a body of `target`, and its type.
    fn field_of(&self, target: Target, name: &str) -> Option<(SourceSpan, TypeId)> {
        match target {
            Target::Struct(structure) => {
                let (index, field) = self.checked.types.structure(structure).field(name)?;
                Some((self.field(structure, index)?, field.ty))
            }
            Target::Variant { sum, variant } => {
                let index = self.payload_index(sum, variant, name)?;
                let field = &self.payload_fields(sum, variant)[index];
                Some((self.payload(sum, variant, index)?, field.ty))
            }
            Target::Map { .. } => None,
        }
    }

    fn key_variant(&self, key: TypeId, name: &str) -> Option<SourceSpan> {
        let sum = self.checked.types.as_sum(key)?;
        let (index, _) = self.checked.types.sum(sum).variant(name)?;
        self.variant(sum, index)
    }

    /// Returns the declaration that `meaning` names in `unit`.
    fn named(&self, unit: &Unit, meaning: &Meaning) -> Option<SourceSpan> {
        match meaning {
            Meaning::Local(local) => unit.locals.get(local.index()).map(|def| SourceSpan {
                file: unit.file,
                span: def.span,
            }),
            Meaning::Global(global) | Meaning::FnName(global) => self.global(*global),
            Meaning::Host(host) => self.checked.host_fns.function(*host).definition,
            Meaning::Variant { sum, variant } => self.variant(*sum, *variant),
            Meaning::Field {
                index, structure, ..
            } => self.field(*structure, *index),
            Meaning::SelfField(read) => self.field(read.structure, read.field),
            _ => None,
        }
    }

    fn callee(&self, callee: &Callee) -> Option<SourceSpan> {
        match callee {
            Callee::Global(global) => self.global(*global),
            Callee::Host(host) => self.checked.host_fns.function(*host).definition,
            Callee::Variant { sum, variant } => self.variant(*sum, *variant),
            Callee::Builtin(_) | Callee::Constructor(_) | Callee::Value => None,
        }
    }

    fn global(&self, global: GlobalId) -> Option<SourceSpan> {
        let def = self.checked.globals.get(global.index())?;
        Some(SourceSpan {
            file: def.file,
            span: def.span,
        })
    }

    fn type_item(&self, item: TypeItem) -> Option<SourceSpan> {
        let checked = self.checked;
        let (file, span) = match item {
            TypeItem::Struct(structure) => {
                let def = checked.types.structure(structure);
                (def.file, def.span)
            }
            TypeItem::Sum(sum) => {
                let def = checked.types.sum(sum);
                if def.builtin {
                    return None;
                }
                (def.file, def.span)
            }
            TypeItem::Alias(alias) => {
                let def = &checked.aliases[alias.index()];
                (def.file, def.span)
            }
            TypeItem::Opaque(opaque) => {
                let def = &checked.types.opaques[opaque.index()];
                def.file.zip(def.span)?
            }
            TypeItem::Symbol(_) => return None,
        };
        Some(SourceSpan { file, span })
    }

    fn field(&self, structure: StructId, index: usize) -> Option<SourceSpan> {
        let def = self.checked.types.structure(structure);
        Some(SourceSpan {
            file: def.file,
            span: def.fields.get(index)?.span,
        })
    }

    fn variant(&self, sum: SumId, index: usize) -> Option<SourceSpan> {
        let def = self.checked.types.sum(sum);
        Some(SourceSpan {
            file: def.file,
            span: def.variants.get(index)?.span,
        })
    }

    fn payload_fields(&self, sum: SumId, variant: usize) -> &'a [ParamDef] {
        let variant = self.checked.types.sum(sum).variants.get(variant);
        variant
            .and_then(|variant| variant.fields.as_deref())
            .unwrap_or_default()
    }

    fn payload_index(&self, sum: SumId, variant: usize, name: &str) -> Option<usize> {
        self.payload_fields(sum, variant)
            .iter()
            .position(|field| field.name == name)
    }

    fn payload(&self, sum: SumId, variant: usize, index: usize) -> Option<SourceSpan> {
        Some(SourceSpan {
            file: self.checked.types.sum(sum).file,
            span: self.payload_fields(sum, variant).get(index)?.span,
        })
    }
}

fn meaning<'u>(unit: &'u Unit, node: SyntaxNode<'_>) -> Option<&'u Meaning> {
    match unit.facts.get(node.index())? {
        Fact::Expr(expr) => Some(&expr.meaning),
        _ => None,
    }
}

/// Returns the parent of `node` when it is of `kind` and `node` is its first
/// child, as the callee of a call and the base of a field access are.
fn leads<'t>(node: SyntaxNode<'t>, kind: NodeKind) -> Option<SyntaxNode<'t>> {
    let parent = node.parent().filter(|parent| parent.kind() == kind)?;
    let first = parent.children().next()?;
    (first.index() == node.index()).then_some(parent)
}

/// Returns whether `node`, which has no meaning of its own, is the start of a
/// path that the checker resolved, such as the `lib` and the `lib.Level` of
/// `lib.Level.debug`.
fn qualifies(unit: &Unit, node: SyntaxNode<'_>) -> bool {
    let known = |node: SyntaxNode<'_>| matches!(unit.facts.get(node.index()), Some(Fact::Expr(_)));
    let mut path = node;
    for _ in 0..2 {
        let Some(longer) = leads(path, NodeKind::FieldExpr) else {
            return false;
        };
        if known(longer) || leads(longer, NodeKind::Call).is_some_and(known) {
            return !known(node);
        }
        path = longer;
    }
    false
}
