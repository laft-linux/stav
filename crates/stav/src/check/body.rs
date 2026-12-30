//! Bodies: attribute, block, `let`, `include`, `if` and `for` statements,
//! priority markers, and the `self` dependencies of each body.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use super::decls::{GlobalKind, ValueItem};
use super::graph;
use super::load::FileId;
use super::model::{
    AttrFact, BlockFact, BlockRule, ExprFact, Fact, FieldRef, ForFact, IncludeFact, LabelFact,
    LetFact, Meaning, OpaqueFact, Priority, Read, ReadKind, SelfRead, Step, Target, UnitId,
};
use super::opaque::written_priority;
use super::types::{StructId, Type, TypeId};
use super::{Binding, BodyCx, Checker, Cx, Frame, SelfMode};
use crate::ast::{self, Expr, Item, Key, Stmt};
use crate::diagnostic::Diagnostic;
use crate::eval::grow;
use crate::span::Span;
use crate::syntax::NodeKind;

/// The late contributions of one body and the fields they read through
/// `self`. Nodes are fields of blocks, keyed by the path of the block from
/// the top of the body and the field name.
#[derive(Debug, Clone, Default)]
pub(crate) struct SelfGraph {
    nodes: BTreeMap<(Vec<String>, String), usize>,
    labels: Vec<String>,
    edges: Vec<(usize, usize, Span)>,
}

impl SelfGraph {
    pub(super) fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Removes the edges added after the first `len`.
    pub(super) fn truncate(&mut self, len: usize) {
        self.edges.truncate(len);
    }

    fn node(&mut self, path: Vec<String>, field: String, label: String) -> usize {
        let next = self.labels.len();
        *self.nodes.entry((path, field)).or_insert_with(|| {
            self.labels.push(label);
            next
        })
    }
}

/// Where an attribute path stands: at a body target, or at a value of
/// some type.
#[derive(Clone, Copy)]
enum Place {
    Target(Target),
    Type(TypeId),
}

/// A field a body may contain: a struct field or a payload field.
struct BodyField {
    index: usize,
    name: String,
    ty: TypeId,
}

impl<'p> Checker<'p> {
    /// Returns the field `name` of a body of `target`.
    fn body_field(&self, target: Target, name: &str) -> Option<BodyField> {
        let (index, name, ty) = self.field_of(target, name)?;
        Some(BodyField {
            index,
            name: name.to_owned(),
            ty,
        })
    }

    /// Returns the index, the name and the type of the field that `name` is
    /// in a body of `target`.
    fn field_of(&self, target: Target, name: &str) -> Option<(usize, &str, TypeId)> {
        let (index, name, ty) = match target {
            Target::Struct(s) => {
                let (index, field) = self.types.structure(s).field(name)?;
                (index, &field.name, field.ty)
            }
            Target::Variant { sum, variant } => {
                let fields = self.types.sum(sum).variants[variant].fields.as_ref()?;
                let index = fields.iter().position(|field| field.name == name)?;
                (index, &fields[index].name, fields[index].ty)
            }
            Target::Map { .. } => return None,
        };
        Some((index, name, ty))
    }

    /// Returns the names of the fields of a body of `target`, each with the
    /// block kind of its field.
    fn body_names(&self, target: Target) -> impl Iterator<Item = (&str, Option<&str>)> {
        let (fields, payload) = match target {
            Target::Struct(s) => (Some(&self.types.structure(s).fields), None),
            Target::Variant { sum, variant } => {
                (None, self.types.sum(sum).variants[variant].fields.as_ref())
            }
            Target::Map { .. } => (None, None),
        };
        let fields = fields.into_iter().flatten();
        let payload = payload.into_iter().flatten();
        fields
            .map(|field| (field.name.as_str(), field.block.as_deref()))
            .chain(payload.map(|field| (field.name.as_str(), None)))
    }

    fn target_name(&self, target: Target) -> String {
        match target {
            Target::Struct(s) => self.types.structure(s).name.show(),
            Target::Variant { sum, variant } => {
                let sum = self.types.sum(sum);
                format!("{}.{}", sum.name.show(), sum.variants[variant].name)
            }
            Target::Map { key, value } => match self.types.get(self.types.peel(key)) {
                Type::Error => "a map".to_owned(),
                _ => format!(
                    "Map<{}, {}>",
                    self.types.show_plain(key),
                    self.types.show_plain(value)
                ),
            },
        }
    }

    /// Checks the statements of a body of `target`. The bindings of `let`
    /// statements stay in scope for the caller to remove.
    pub(super) fn statements(
        &mut self,
        cx: &mut Cx,
        statements: impl Iterator<Item = Stmt<'p>>,
        target: Target,
    ) {
        self.nested_statements(cx, statements, target, &mut BTreeMap::new());
    }

    /// Checks statements that contribute to the same body as the
    /// statements around them, such as those of an `if` or `for` body.
    /// `included` holds the part files the body already includes.
    fn nested_statements(
        &mut self,
        cx: &mut Cx,
        statements: impl Iterator<Item = Stmt<'p>>,
        target: Target,
        included: &mut BTreeMap<FileId, Span>,
    ) {
        for statement in statements {
            if self.watch.stopped() {
                return;
            }
            self.statement(cx, statement, target, included);
        }
    }

    fn statement(
        &mut self,
        cx: &mut Cx,
        statement: Stmt<'p>,
        target: Target,
        included: &mut BTreeMap<FileId, Span>,
    ) {
        grow(|| match statement {
            Stmt::Let(l) => self.let_statement(cx, l),
            Stmt::Attr(attr) => self.attr(cx, attr, target),
            Stmt::Block(block) => self.block(cx, block, target),
            Stmt::Include(include) => self.include(cx, include, target, included),
            Stmt::If(branch) => {
                let definition = self.begin_definition(cx);
                self.if_statement(cx, branch, target, included);
                if let Some(read) = self.end_definition(cx, definition) {
                    self.fact(cx, branch.syntax(), Fact::Unchecked(read));
                }
            }
            Stmt::For(each) => {
                let span = each.syntax().span();
                let definition = self.begin_definition(cx);
                let source = match each.collection() {
                    Some(e) => self.structural(cx, e, None, "a `for` collection"),
                    None => TypeId::ERROR,
                };
                if let Some(read) = self.end_definition(cx, definition) {
                    self.fact(cx, each.syntax(), Fact::Unchecked(read));
                    return;
                }
                let mark = cx.scope.len();
                let names: Vec<_> = each.names().collect();
                let binds = self.iterate(cx, source, &names, span);
                self.fact(cx, each.syntax(), Fact::For(ForFact { binds }));
                if let Some(body) = each.body() {
                    self.nested_statements(cx, body.statements(), target, included);
                }
                cx.scope.truncate(mark);
            }
        })
    }

    /// Checks an `if` statement. Each branch starts from the part files
    /// included before the statement, since only one of them runs, and the
    /// statements after it see the part files of every branch.
    fn if_statement(
        &mut self,
        cx: &mut Cx,
        branch: ast::IfStmt<'p>,
        target: Target,
        included: &mut BTreeMap<FileId, Span>,
    ) {
        if let Some(condition) = branch.condition() {
            self.structural(cx, condition, Some(TypeId::BOOL), "an `if` condition");
        }
        if cx.unchecked.is_some() {
            return;
        }
        let before = included.clone();
        if let Some(body) = branch.then_body() {
            let mark = cx.scope.len();
            self.nested_statements(cx, body.statements(), target, included);
            cx.scope.truncate(mark);
        }
        let mut otherwise = before;
        match branch.else_branch() {
            _ if cx.unchecked.is_some() => {}
            Some(ast::ElseBranch::Body(body)) => {
                let mark = cx.scope.len();
                self.nested_statements(cx, body.statements(), target, &mut otherwise);
                cx.scope.truncate(mark);
            }
            Some(ast::ElseBranch::If(nested)) => {
                self.if_statement(cx, nested, target, &mut otherwise);
            }
            None => {}
        }
        for (file, span) in otherwise {
            included.entry(file).or_insert(span);
        }
    }

    /// Checks an expression that decides which contributions a body makes,
    /// where `self` is not allowed.
    pub(super) fn structural(
        &mut self,
        cx: &mut Cx,
        e: Expr<'p>,
        expected: Option<TypeId>,
        place: &'static str,
    ) -> TypeId {
        let saved = std::mem::replace(&mut cx.self_mode, SelfMode::Forbidden(place));
        let reads = std::mem::take(&mut cx.reads);
        let ty = self.expr(cx, e, expected);
        cx.self_mode = saved;
        cx.reads = reads;
        ty
    }

    fn let_statement(&mut self, cx: &mut Cx, l: ast::Let<'p>) {
        let outer = l
            .name()
            .map(|name| self.lets.enter((cx.file, name.span().start)));
        let annotation = l.ty().map(|t| self.resolve_local_type(cx, t));
        let saved = std::mem::take(&mut cx.reads);
        let definition = self.begin_definition(cx);
        let ty = match (l.value(), annotation) {
            (Some(v), Some(a)) => {
                self.expr(cx, v, Some(a));
                a
            }
            (Some(v), None) => self.expr(cx, v, None),
            (None, a) => a.unwrap_or(TypeId::ERROR),
        };
        let unchecked = self.end_definition(cx, definition);
        let reads = std::mem::replace(&mut cx.reads, saved);
        let (Some(name), Some(outer)) = (l.name(), outer) else {
            return;
        };
        self.lets.leave(outer);
        let top_level = l
            .syntax()
            .parent()
            .is_some_and(|node| node.kind() == NodeKind::File);
        if !top_level || (self.root.is_some() && !self.lets.is_module(cx.file)) {
            self.lets.declare(cx.file, name.text(), name.span());
        }
        let id = self.local(cx, name.span(), name.text(), ty, reads);
        if let Some(read) = unchecked {
            if let Some(value) = l.value() {
                self.fact(cx, value.syntax(), Fact::Unchecked(read.clone()));
            }
            self.units[cx.unit.index()].locals[id.index()].unchecked = Some(read);
        }
        cx.scope.push((name.text().to_owned(), Binding::Local(id)));
        self.fact(cx, l.syntax(), Fact::Let(LetFact::Local(id)));
    }

    fn attr(&mut self, cx: &mut Cx, attr: ast::Attr<'p>, target: Target) {
        let Some(path) = attr.path() else { return };
        let keys: Vec<Key<'p>> = path.keys().collect();
        let mut place = Place::Target(target);
        let mut steps = Vec::new();
        let mut owner = target;
        let mut set = None;
        let mut i = 0;
        let ty = loop {
            let Some(key) = keys.get(i) else {
                break match place {
                    Place::Type(ty) => Some(ty),
                    Place::Target(_) => None,
                };
            };
            let Some(text) = ast::static_key(*key) else {
                break None;
            };
            match place {
                Place::Target(Target::Map { key: k, value }) => {
                    if let Some(s) = self.types.as_sum(k)
                        && self.types.sum(s).variant(&text).is_none()
                    {
                        let sum = self.types.sum(s);
                        let help =
                            self.did_you_mean(&text, sum.variants.iter().map(|v| v.name.as_str()));
                        let name = sum.name.clone();
                        self.suggest(
                            cx.file,
                            Diagnostic::error(
                                "E0302",
                                key.span(),
                                format!(
                                    "`{text}` is not a variant of `{name}`",
                                    name = name.show()
                                ),
                            ),
                            self.unquoted(cx.file, key.span()),
                            help,
                        );
                        break None;
                    }
                    steps.push(Step::Key(text.into_owned()));
                    set = None;
                    place = Place::Type(value);
                    i += 1;
                }
                Place::Target(t) => {
                    let Some((index, _, field_ty)) = self.field_of(t, &text) else {
                        let help =
                            self.did_you_mean(&text, self.body_names(t).map(|(name, _)| name));
                        let name = self.target_name(t);
                        self.suggest(
                            cx.file,
                            Diagnostic::error(
                                "E0302",
                                key.span(),
                                format!("`{name}` has no field `{text}`"),
                            ),
                            self.unquoted(cx.file, key.span()),
                            help,
                        );
                        break None;
                    };
                    owner = t;
                    steps.push(Step::Field(index));
                    set = match t {
                        Target::Struct(s) => Some(FieldRef::Struct(s, index)),
                        Target::Variant { sum, variant } => Some(FieldRef::Payload {
                            sum,
                            variant,
                            index,
                        }),
                        Target::Map { .. } => None,
                    };
                    if let Target::Struct(s) = t
                        && self.is_opaque(s, index)
                    {
                        let read = Read {
                            file: cx.file,
                            span: attr.syntax().span(),
                            field: (s, index),
                            kind: ReadKind::Contribution,
                        };
                        self.field_ref(cx.file, &path, set);
                        let fact = OpaqueFact {
                            steps,
                            priority: attr.value().map_or(Priority::Plain, written_priority),
                            read: Arc::new(read),
                        };
                        self.fact(cx, attr.syntax(), Fact::Opaque(fact));
                        return;
                    }
                    place = Place::Type(field_ty);
                    i += 1;
                }
                Place::Type(ty) => {
                    let inner = self
                        .types
                        .unwrap_option(ty)
                        .unwrap_or_else(|| self.types.peel(ty));
                    match self.types.get(inner).clone() {
                        Type::Struct(s) => place = Place::Target(Target::Struct(s)),
                        Type::Map(k, v) => place = Place::Target(Target::Map { key: k, value: v }),
                        Type::Error => break None,
                        _ => {
                            let prefix: Vec<_> = keys[..i]
                                .iter()
                                .filter_map(|key| ast::static_key(*key))
                                .collect();
                            let rendered = self.types.show_plain(ty);
                            self.error(
                                cx.file,
                                Diagnostic::error(
                                    "E0436",
                                    key.span(),
                                    format!("`{}` is a value of type `{rendered}`, which has no attribute `{text}`", prefix.join(".")),
                                )
                                .with_help("attribute paths go through struct fields and map keys"),
                            );
                            break None;
                        }
                    }
                }
            }
        };
        let Some(value) = attr.value() else { return };
        let Some((priority, value)) = self.marker(cx, value) else {
            return;
        };
        let raisable = match priority {
            Priority::Default => true,
            Priority::Plain => !self.hides_marker(cx, "force"),
            Priority::Force => !self.hides_marker(cx, "exact"),
            Priority::Exact => false,
        };
        let entry = matches!(steps.last(), Some(Step::Key(_)));
        let removal = ty.and_then(|ty| self.removal(cx, value, ty));
        let value = removal.unwrap_or(value);
        let saved = std::mem::take(&mut cx.reads);
        let definition = self.begin_definition(cx);
        let mut unchecked = match removal {
            Some(_) => {
                self.removal_argument(cx, value, ty.unwrap_or(TypeId::ERROR));
                false
            }
            None if priority == Priority::Exact => {
                self.definition(cx, value, ty.unwrap_or(TypeId::ERROR))
            }
            None => self.contribution(cx, value, ty.unwrap_or(TypeId::ERROR), entry),
        };
        if let Some(read) = self.end_definition(cx, definition) {
            self.fact(cx, value.syntax(), Fact::Unchecked(read));
            unchecked = true;
        }
        let reads = std::mem::replace(&mut cx.reads, saved);
        let reads = if unchecked { Vec::new() } else { reads };
        let Some(ty) = ty else { return };
        self.field_ref(cx.file, &path, set);
        if !reads.is_empty() {
            let names: Vec<String> = keys.iter().filter_map(|key| key_text(*key)).collect();
            let owner = self.target_name(owner);
            self.late_contribution(cx, &names, owner, &reads, value.syntax().span());
        }
        self.fact(
            cx,
            attr.syntax(),
            Fact::Attr(AttrFact {
                steps,
                ty,
                priority,
                value: value.syntax().index(),
                reads,
                removal: removal.is_some(),
                raisable,
            }),
        );
    }

    /// Records the field the path of a checked attribute ends at, for tools.
    fn field_ref(&mut self, file: FileId, path: &ast::AttrPath<'p>, set: Option<FieldRef>) {
        if let Some(set) = set {
            self.field_refs.push((file, path.syntax().index(), set));
        }
    }

    /// Returns the argument of a right-hand side `remove(x)` at an
    /// attribute of type `ty`: a removal when a binding or a function named
    /// `remove` does not shadow the built-in. Reports `E0449` when `ty` is
    /// neither a list nor a set.
    fn removal(&mut self, cx: &mut Cx, value: Expr<'p>, ty: TypeId) -> Option<Expr<'p>> {
        let Expr::Call(call) = unparen(value) else {
            return None;
        };
        let Some(Expr::Name(name)) = call.callee() else {
            return None;
        };
        let text = name.token().map(|t| t.text())?;
        if text != "remove"
            || cx.lookup(text).is_some()
            || self.lookup_value(cx.file, text).is_some()
        {
            return None;
        }
        let args: Vec<ast::Arg<'p>> = call.args().map(|a| a.args().collect()).unwrap_or_default();
        let [arg] = args.as_slice() else {
            return None;
        };
        let argument = arg.value()?;
        if !matches!(
            self.types.get(self.types.peel(ty)),
            Type::List(_) | Type::Set(_)
        ) {
            let rendered = self.types.show_plain(ty);
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0449",
                    call.syntax().span(),
                    format!("`remove(...)` removes elements from a list or a set, but this attribute has the type `{rendered}`"),
                )
                .with_help("`remove(...)` is valid only for an attribute of type `List<T>` or `Set<T>`"),
            );
        }
        Some(argument)
    }

    /// Checks the `x` of a right-hand side `remove(x)` at an attribute of
    /// type `ty`, against the type of its elements.
    fn removal_argument(&mut self, cx: &mut Cx, argument: Expr<'p>, ty: TypeId) {
        let element = match self.types.get(self.types.peel(ty)) {
            Type::List(t) | Type::Set(t) => *t,
            _ => TypeId::ERROR,
        };
        if self.types.has_code(element) {
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0401",
                    argument.syntax().span(),
                    "functions, parts and capabilities cannot be compared",
                ),
            );
        }
        self.expr(cx, argument, Some(element));
    }

    /// Checks an expression that the merge contributes per field or key
    /// when it is a struct or map literal: the right-hand side of an
    /// attribute statement, a declared default, or an entry of such a
    /// literal. An expression that is not such a literal is a definition
    /// of its own. Returns whether it is unchecked.
    pub(super) fn contribution(
        &mut self,
        cx: &mut Cx,
        e: Expr<'p>,
        ty: TypeId,
        entry: bool,
    ) -> bool {
        if (entry || cx.partial)
            && let Expr::Literal(literal) = unparen(e)
            && literal.kind() == Some(ast::LiteralKind::Absent)
        {
            self.fact(
                cx,
                literal.syntax(),
                Fact::Expr(ExprFact {
                    ty,
                    meaning: Meaning::Plain,
                    reads: Box::default(),
                }),
            );
            return false;
        }
        if self.splits(e, ty) {
            cx.partial = true;
            self.expr(cx, e, Some(ty));
            cx.partial = false;
            return false;
        }
        self.definition(cx, e, ty)
    }

    /// Checks an expression that the merge takes as one whole value, such
    /// as the argument of `exact(...)`. Returns whether it is unchecked.
    fn definition(&mut self, cx: &mut Cx, e: Expr<'p>, ty: TypeId) -> bool {
        let definition = self.begin_definition(cx);
        self.expr(cx, e, Some(ty));
        match self.end_definition(cx, definition) {
            Some(read) => {
                self.fact(cx, e.syntax(), Fact::Unchecked(read));
                true
            }
            None => false,
        }
    }

    /// Returns whether the merge contributes `e` per field or key at an
    /// attribute of type `ty`.
    fn splits(&self, e: Expr<'p>, ty: TypeId) -> bool {
        match e {
            Expr::Paren(paren) => paren
                .expr()
                .is_some_and(|inner| grow(|| self.splits(inner, ty))),
            Expr::StructLit(_) => true,
            Expr::Map(_) => self.look_through(Some(ty)).is_some_and(|want| {
                matches!(self.types.get(want), Type::Struct(_) | Type::Map(..))
            }),
            _ => false,
        }
    }

    /// Returns the priority of a right-hand side and the contributed value:
    /// the argument of `default(...)`, `force(...)` or `exact(...)`, or the
    /// whole side.
    /// Returns `None` after reporting a marker with the wrong arguments.
    fn marker(&mut self, cx: &mut Cx, value: Expr<'p>) -> Option<(Priority, Expr<'p>)> {
        let plain = Some((Priority::Plain, value));
        let Expr::Call(call) = value else {
            return plain;
        };
        let Some(Expr::Name(name)) = call.callee() else {
            return plain;
        };
        let Some(token) = name.token() else {
            return plain;
        };
        let priority = match token.text() {
            "default" => Priority::Default,
            "force" => Priority::Force,
            "exact" => Priority::Exact,
            _ => return plain,
        };
        self.marker_shadowed(cx, token);
        let args: Vec<ast::Arg<'p>> = call.args().map(|a| a.args().collect()).unwrap_or_default();
        match args.as_slice() {
            [arg] if arg.name().is_none() => match arg.value() {
                Some(inner) => Some((priority, inner)),
                None => plain,
            },
            _ => {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0444",
                        call.syntax().span(),
                        format!("`{}` takes one positional argument", token.text()),
                    ),
                );
                self.synth_args(cx, &args, None);
                None
            }
        }
    }

    /// Adds the edges of a late contribution to the `self` graph of the
    /// body.
    fn late_contribution(
        &mut self,
        cx: &mut Cx,
        names: &[String],
        owner: String,
        reads: &[SelfRead],
        span: Span,
    ) {
        let SelfMode::Body(body) = &mut cx.self_mode else {
            return;
        };
        let Some((field, prefix)) = names.split_last() else {
            return;
        };
        let mut path = body
            .frames
            .last()
            .map(|f| f.path.clone())
            .unwrap_or_default();
        path.extend(prefix.iter().cloned());
        let label = format!("{owner}.{field}");
        let from = body.graph.node(path, field.clone(), label);
        for read in reads {
            let Some(frame) = body.frames.get(read.depth) else {
                continue;
            };
            let def = &self.types.structs[read.structure.index()];
            let Some(f) = def.fields.get(read.field) else {
                continue;
            };
            let label = format!("{}.{}", def.name.show(), f.name);
            let to = body.graph.node(frame.path.clone(), f.name.clone(), label);
            body.graph.edges.push((from, to, span));
        }
    }

    /// Reports the cycles of the `self` graph of a body.
    pub(super) fn self_cycles(&mut self, file: FileId, graph: &SelfGraph) {
        let mut adj = vec![Vec::new(); graph.labels.len()];
        for &(from, to, _) in &graph.edges {
            adj[from].push(to);
        }
        for list in &mut adj {
            list.sort_unstable();
            list.dedup();
        }
        for cycle in graph::cycles(&adj) {
            let mut diagnostic: Option<Diagnostic> = None;
            for (i, &from) in cycle.iter().enumerate() {
                let to = cycle[(i + 1) % cycle.len()];
                let Some(&(_, _, span)) =
                    graph.edges.iter().find(|(f, t, _)| *f == from && *t == to)
                else {
                    continue;
                };
                let message = format!("`{}` reads `{}`", graph.labels[from], graph.labels[to]);
                diagnostic = Some(match diagnostic {
                    None => Diagnostic::warning(
                        "W0607",
                        span,
                        "`self` dependencies form a cycle unless something overrides them",
                    )
                    .with_label(None, span, message)
                    .with_help("set one of the attributes without `self` at a higher priority"),
                    Some(d) => d.with_label(None, span, message),
                });
            }
            let Some(diagnostic) = diagnostic else {
                continue;
            };
            let mut chain: Vec<&str> = cycle.iter().map(|&n| graph.labels[n].as_str()).collect();
            chain.push(&graph.labels[cycle[0]]);
            self.error(
                file,
                diagnostic.with_note(format!("cycle: {}", chain.join(" -> "))),
            );
        }
    }

    fn block(&mut self, cx: &mut Cx, block: ast::Block<'p>, target: Target) {
        let Some(kind_token) = block.kind() else {
            return;
        };
        let kind = kind_token.text();
        let kind_span = kind_token.span();
        let label = block.label();
        let label_span = label.map_or(kind_span, Key::span);
        let label_fact = label.map(|l| match key_text(l) {
            Some(text) => LabelFact::Static(text),
            None => LabelFact::Dynamic,
        });
        let clause = match target {
            Target::Struct(s) => {
                let def = self.types.structure(s);
                def.block_field(kind).map(|index| BodyField {
                    index,
                    name: def.fields[index].name.clone(),
                    ty: def.fields[index].ty,
                })
            }
            _ => None,
        };
        let named = self.body_field(target, kind);
        if let (Target::Struct(s), Some(field)) = (target, clause.as_ref().or(named.as_ref()))
            && self.is_opaque(s, field.index)
        {
            let read = Read {
                file: cx.file,
                span: block.syntax().span(),
                field: (s, field.index),
                kind: ReadKind::Contribution,
            };
            let fact = OpaqueFact {
                steps: vec![Step::Field(field.index)],
                priority: Priority::Plain,
                read: Arc::new(read),
            };
            self.fact(cx, block.syntax(), Fact::Opaque(fact));
            return;
        }
        if let Some(Key::Str(string)) = label {
            let definition = self.begin_definition(cx);
            let saved = std::mem::replace(&mut cx.self_mode, SelfMode::Forbidden("a block label"));
            let reads = std::mem::take(&mut cx.reads);
            self.interpolations(cx, string);
            cx.self_mode = saved;
            cx.reads = reads;
            if let Some(read) = self.end_definition(cx, definition) {
                self.fact(cx, block.syntax(), Fact::Unchecked(read));
                return;
            }
        }
        let segment = match &label_fact {
            Some(LabelFact::Static(text)) => text.clone(),
            _ => format!("#{}", block.syntax().index()),
        };
        let mut keyed_by_sum = false;
        let mapped = match (&clause, &named) {
            (Some(field), _) => {
                let ty = self.types.peel(field.ty);
                match self.types.get(ty).clone() {
                    Type::Map(k, v) => {
                        let target = match self.types.as_struct(v) {
                            Some(s) => Target::Struct(s),
                            None => Target::Map {
                                key: TypeId::ERROR,
                                value: TypeId::ERROR,
                            },
                        };
                        if label.is_none() {
                            self.needs_label(cx, kind, kind_span);
                        } else if let Some(s) = self.types.as_sum(k) {
                            keyed_by_sum = true;
                            self.label_variant(cx, s, label_fact.as_ref(), label_span);
                        }
                        Some((
                            BlockRule::Clause,
                            field.index,
                            vec![field.name.clone(), segment],
                            target,
                        ))
                    }
                    _ => self.tagged(cx, field, kind, label_fact.as_ref(), label_span),
                }
            }
            (None, Some(field)) => {
                let ty = self
                    .types
                    .unwrap_option(field.ty)
                    .unwrap_or_else(|| self.types.peel(field.ty));
                match self.types.get(ty).clone() {
                    Type::Struct(s) => {
                        self.no_label(cx, kind, label, label_span);
                        Some((
                            BlockRule::Field,
                            field.index,
                            vec![field.name.clone()],
                            Target::Struct(s),
                        ))
                    }
                    Type::Map(k, v) => {
                        self.no_label(cx, kind, label, label_span);
                        Some((
                            BlockRule::MapField,
                            field.index,
                            vec![field.name.clone()],
                            Target::Map { key: k, value: v },
                        ))
                    }
                    Type::Sum(_) => self.tagged(cx, field, kind, label_fact.as_ref(), label_span),
                    Type::Error => None,
                    _ => {
                        self.unknown_block(cx, target, kind, kind_span);
                        None
                    }
                }
            }
            (None, None) => {
                self.unknown_block(cx, target, kind, kind_span);
                None
            }
        };
        let Some((rule, field, segments, body_target)) = mapped else {
            if let Some(body) = block.body() {
                self.ignored_body(cx, body);
            }
            return;
        };
        self.fact(
            cx,
            block.syntax(),
            Fact::Block(BlockFact {
                rule,
                field,
                label: label_fact,
                label_variant: keyed_by_sum || rule == BlockRule::Tagged,
                target: body_target,
            }),
        );
        let Some(body) = block.body() else { return };
        if let SelfMode::Body(b) = &mut cx.self_mode {
            let mut path = b.frames.last().map(|f| f.path.clone()).unwrap_or_default();
            path.extend(segments);
            b.frames.push(Frame {
                target: body_target,
                path,
            });
        }
        let mark = cx.scope.len();
        self.statements(cx, body.statements(), body_target);
        cx.scope.truncate(mark);
        if let SelfMode::Body(b) = &mut cx.self_mode {
            b.frames.pop();
        }
    }

    /// Checks the statements of a block that maps to nothing, without a
    /// target, so that their own errors are still found.
    fn ignored_body(&mut self, cx: &mut Cx, body: ast::Body<'p>) {
        let error = Target::Map {
            key: TypeId::ERROR,
            value: TypeId::ERROR,
        };
        let mark = cx.scope.len();
        if let SelfMode::Body(b) = &mut cx.self_mode {
            b.frames.push(Frame {
                target: error,
                path: vec![format!("#{}", body.syntax().index())],
            });
        }
        self.statements(cx, body.statements(), error);
        if let SelfMode::Body(b) = &mut cx.self_mode {
            b.frames.pop();
        }
        cx.scope.truncate(mark);
    }

    fn tagged(
        &mut self,
        cx: &Cx,
        field: &BodyField,
        kind: &str,
        label: Option<&LabelFact>,
        span: Span,
    ) -> Option<(BlockRule, usize, Vec<String>, Target)> {
        let ty = self
            .types
            .unwrap_option(field.ty)
            .unwrap_or_else(|| self.types.peel(field.ty));
        let s = self.types.as_sum(ty)?;
        if label.is_none() {
            self.needs_label(cx, kind, span);
            return None;
        }
        let variant = self.label_variant(cx, s, label, span)?;
        let name = self.types.sum(s).variants[variant].name.clone();
        Some((
            BlockRule::Tagged,
            field.index,
            vec![field.name.clone(), format!(":{name}")],
            Target::Variant { sum: s, variant },
        ))
    }

    fn label_variant(
        &mut self,
        cx: &Cx,
        s: super::types::SumId,
        label: Option<&LabelFact>,
        span: Span,
    ) -> Option<usize> {
        let sum = self.types.sum(s);
        let text = match label {
            Some(LabelFact::Static(text)) => text.clone(),
            _ => {
                let name = sum.name.clone();
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0439",
                        span,
                        format!(
                            "the label must name a variant of `{name}`",
                            name = name.show()
                        ),
                    )
                    .with_help("write the variant name without interpolation"),
                );
                return None;
            }
        };
        match sum.variant(&text) {
            Some((index, _)) => Some(index),
            None => {
                let help = self.did_you_mean(&text, sum.variants.iter().map(|v| v.name.as_str()));
                let name = sum.name.clone();
                self.suggest(
                    cx.file,
                    Diagnostic::error(
                        "E0439",
                        span,
                        format!("`{text}` is not a variant of `{name}`", name = name.show()),
                    ),
                    self.unquoted(cx.file, span),
                    help,
                );
                None
            }
        }
    }

    fn needs_label(&mut self, cx: &Cx, kind: &str, span: Span) {
        self.error(
            cx.file,
            Diagnostic::error("E0437", span, format!("the `{kind}` block needs a label"))
                .with_help(format!("write `{kind} <label> {{ ... }}`")),
        );
    }

    fn no_label(&mut self, cx: &Cx, kind: &str, label: Option<Key<'p>>, span: Span) {
        if label.is_some() {
            self.error(
                cx.file,
                Diagnostic::error("E0438", span, format!("the `{kind}` block takes no label"))
                    .with_help(format!("write `{kind} {{ ... }}`")),
            );
        }
    }

    fn unknown_block(&mut self, cx: &Cx, target: Target, kind: &str, span: Span) {
        let candidates = self
            .body_names(target)
            .flat_map(|(name, block)| [Some(name), block])
            .flatten();
        let help = self.did_you_mean(kind, candidates);
        let name = self.target_name(target);
        self.suggest(
            cx.file,
            Diagnostic::error("E0440", span, format!("`{name}` has no block `{kind}`")),
            span,
            help,
        );
    }

    fn include(
        &mut self,
        cx: &mut Cx,
        include: ast::Include<'p>,
        target: Target,
        included: &mut BTreeMap<FileId, Span>,
    ) {
        let span = include.syntax().span();
        let part_file = self
            .program
            .file(cx.file)
            .includes
            .get(&include.syntax().index())
            .copied();
        let Target::Struct(s) = target else {
            let name = self.target_name(target);
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0442",
                    span,
                    format!("a part cannot be included into a body of `{name}`"),
                ),
            );
            return;
        };
        if let Some(file) = part_file {
            if let Some(&first) = included.get(&file) {
                let name = self.program.file(file).name.clone();
                self.report(
                    Some(cx.file),
                    Diagnostic::warning(
                        "W0703",
                        span,
                        format!("`{name}` is already included into this body"),
                    )
                    .with_label(None, first, "first included here")
                    .with_help("remove one of the includes"),
                );
            }
            included.insert(file, span);
            let unit = self.part_unit(file, s);
            self.fact(cx, include.syntax(), Fact::Include(IncludeFact::File(unit)));
            return;
        }
        let Some(value) = include.value() else { return };
        if let Expr::Str(string) = value
            && string.value().is_some()
        {
            return;
        }
        let expected = self.types.intern(Type::Part(s));
        let definition = self.begin_definition(cx);
        let found = if let Expr::Part(_) = value {
            self.structural(cx, value, Some(expected), "an `include` expression")
        } else {
            self.structural(cx, value, None, "an `include` expression")
        };
        if let Some(read) = self.end_definition(cx, definition) {
            self.fact(cx, include.syntax(), Fact::Unchecked(read));
            return;
        }
        match self.types.get(self.types.peel(found)).clone() {
            Type::Part(a) if a == s => {}
            Type::Part(a) => {
                let (a, b) = (
                    self.types.structure(a).name.clone(),
                    self.types.structure(s).name.clone(),
                );
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0442",
                        value.syntax().span(),
                        format!(
                            "cannot include a `Part<{a}>` into a body of `{b}`",
                            a = a.show(),
                            b = b.show()
                        ),
                    )
                    .with_help(format!(
                        "include it into a `{a}` block, or make it a `Part<{b}>`",
                        a = a.show(),
                        b = b.show()
                    )),
                );
            }
            _ => self.mismatch(cx.file, value.syntax().span(), expected, found),
        }
        self.fact(cx, include.syntax(), Fact::Include(IncludeFact::Value));
    }

    /// Returns the unit of the part file `file` included into a body of
    /// `s`, queueing it to be checked on first use.
    pub(super) fn part_unit(&mut self, file: FileId, s: StructId) -> UnitId {
        let (unit, new) = self.unit(file, Some(s));
        if new {
            self.parts.push((unit, file, s));
        }
        unit
    }

    /// Checks the queued part file units, including the ones they queue in
    /// turn.
    pub(super) fn check_parts(&mut self) {
        let mut next = 0;
        while let Some(&(unit, file, s)) = self.parts.get(next) {
            next += 1;
            if self.watch.stopped() {
                break;
            }
            let mut cx = Cx::new(unit, file, SelfMode::Forbidden("a part file"), None);
            let statements = self
                .program
                .file(file)
                .parsed
                .file()
                .items()
                .filter_map(|item| match item {
                    Item::Stmt(stmt) => Some(stmt),
                    _ => None,
                });
            self.top_body(&mut cx, statements, s);
        }
        self.parts.clear();
    }

    /// Checks the statements of an entry file as a body of the root struct.
    pub(super) fn entry_body(&mut self, file: FileId, root: StructId) -> UnitId {
        let unit = self.file_unit(file);
        let top = self.entry_top(file);
        let body = BodyCx {
            top,
            frames: vec![Frame {
                target: Target::Struct(root),
                path: Vec::new(),
            }],
            graph: SelfGraph::default(),
        };
        let mut cx = Cx::new(unit, file, SelfMode::Body(body), None);
        let mut included = BTreeMap::new();
        for item in self.program.file(file).parsed.file().items() {
            let Item::Stmt(statement) = item else {
                continue;
            };
            if let Stmt::Let(_) = statement {
                continue;
            }
            if self.watch.stopped() {
                break;
            }
            cx.limit = Some(statement.syntax().span().start);
            self.statement(&mut cx, statement, Target::Struct(root), &mut included);
        }
        if let SelfMode::Body(body) = std::mem::replace(&mut cx.self_mode, SelfMode::Forbidden(""))
        {
            self.self_cycles(file, &body.graph);
        }
        unit
    }

    /// Checks the defaults, function bodies and top-level `let` values of
    /// every file that may declare them.
    ///
    /// Prelude files come first, and every other file after the modules it
    /// imports. Within a file, `let` values come first and in source order.
    /// A `let` value can only use earlier declarations of its file, the
    /// prelude and imported modules, so each is checked before it is used
    /// and checking never recurses through a chain of `let` values.
    pub(super) fn check_declaration_bodies(&mut self) {
        let program = self.program;
        let adj: Vec<Vec<usize>> = program
            .files
            .iter()
            .map(|file| {
                let mut targets: Vec<usize> = file
                    .imports
                    .iter()
                    .filter_map(|link| link.target.map(FileId::index))
                    .collect();
                targets.sort_unstable();
                targets.dedup();
                targets
            })
            .collect();
        let others = graph::components(&adj)
            .into_iter()
            .flatten()
            .map(FileId::new)
            .filter(|&id| !matches!(self.role(id), super::Role::Part | super::Role::Prelude));
        let order: Vec<FileId> = program.prelude.iter().copied().chain(others).collect();
        for id in order {
            self.file_declarations(id);
        }
    }

    /// Checks the clauses of a struct. One that reads an opaque field is
    /// unchecked as a whole, condition and message.
    fn struct_checks(&mut self, cx: &mut Cx, tree: &'p crate::SyntaxTree, sid: StructId) {
        let str = self.types.intern(Type::Str);
        let checks = self.types.structs[sid.index()].checks.clone();
        for check in checks {
            let mut read = None;
            for (node, ty) in [(check.condition, TypeId::BOOL), (check.message, str)] {
                let Some(e) = tree.node(node).and_then(Expr::cast) else {
                    continue;
                };
                let definition = self.begin_definition(cx);
                self.expr(cx, e, Some(ty));
                read = read.or(self.end_definition(cx, definition));
            }
            if let Some(read) = read {
                for node in [check.condition, check.message] {
                    if let Some(e) = tree.node(node).and_then(Expr::cast) {
                        self.fact(cx, e.syntax(), Fact::Unchecked(read.clone()));
                    }
                }
            }
            cx.reads.clear();
        }
    }

    fn file_declarations(&mut self, id: FileId) {
        let file = self.program.file(id);
        let unit = self.file_unit(id);
        let items: Vec<Item<'p>> = file.parsed.file().items().collect();
        for item in &items {
            if self.watch.stopped() {
                return;
            }
            if let Item::Fn(decl) = item
                && let Some(g) = self.declared_global(id, decl.name(), decl.syntax().index())
            {
                self.fn_body(g);
            }
        }
        for item in &items {
            if self.watch.stopped() {
                return;
            }
            if let Item::Stmt(Stmt::Let(decl)) = item
                && let Some(g) = self.declared_global(id, decl.name(), decl.syntax().index())
            {
                self.let_type(g);
            }
        }
        for s in 0..self.types.structs.len() {
            if self.watch.stopped() {
                return;
            }
            if self.types.structs[s].file != id || self.types.structs[s].decl.is_some() {
                continue;
            }
            let sid = StructId::new(s);
            let fields = self.types.structs[s].fields.clone();
            let params = self.types.structs[s].params.clone();
            let saved = self.push_params(&params);
            let mut cx = Cx::new(
                unit,
                id,
                SelfMode::Default(sid),
                Some(super::totality::Node::StructDefaults(sid)),
            );
            for (i, field) in fields.into_iter().enumerate() {
                let Some(e) = field
                    .default
                    .and_then(|n| file.parsed.tree.node(n))
                    .and_then(Expr::cast)
                else {
                    continue;
                };
                if field.opaque {
                    let read = Read {
                        file: id,
                        span: e.syntax().span(),
                        field: (sid, i),
                        kind: ReadKind::Contribution,
                    };
                    self.fact(&cx, e.syntax(), Fact::Unchecked(Arc::new(read)));
                    continue;
                }
                let definition = self.begin_definition(&mut cx);
                self.contribution(&mut cx, e, field.ty, false);
                if let Some(read) = self.end_definition(&mut cx, definition) {
                    self.fact(&cx, e.syntax(), Fact::Unchecked(read));
                }
                cx.reads.clear();
            }
            self.struct_checks(&mut cx, &file.parsed.tree, sid);
            self.pop_params(saved);
        }
        for s in 0..self.types.sums.len() {
            if self.watch.stopped() {
                return;
            }
            if self.types.sums[s].file != id
                || self.types.sums[s].decl.is_some()
                || self.types.sums[s].builtin
            {
                continue;
            }
            let sid = super::types::SumId::new(s);
            let variants = self.types.sums[s].variants.clone();
            let params = self.types.sums[s].params.clone();
            let saved = self.push_params(&params);
            let mut cx = Cx::new(
                unit,
                id,
                SelfMode::Forbidden("a payload default"),
                Some(super::totality::Node::SumDefaults(sid)),
            );
            for param in variants.iter().flat_map(|v| v.fields.iter().flatten()) {
                if let Some(e) = param
                    .default
                    .and_then(|n| file.parsed.tree.node(n))
                    .and_then(Expr::cast)
                {
                    let definition = self.begin_definition(&mut cx);
                    self.expr(&mut cx, e, Some(param.ty));
                    if let Some(read) = self.end_definition(&mut cx, definition) {
                        self.fact(&cx, e.syntax(), Fact::Unchecked(read));
                    }
                }
            }
            self.pop_params(saved);
        }
    }

    /// Returns the top-level function or `let` that the declaration at
    /// node `node` of `file` declares, unless the name is declared twice
    /// and another declaration owns it.
    fn declared_global(
        &self,
        file: FileId,
        name: Option<crate::syntax::SyntaxToken<'_>>,
        node: usize,
    ) -> Option<super::types::GlobalId> {
        match self.scopes[file.index()].values.get(name?.text()) {
            Some(&ValueItem::Global(g)) if self.globals[g.index()].node == node => Some(g),
            _ => None,
        }
    }

    /// Binds the parameters of a function in the scope of its body.
    pub(super) fn bind_params(
        &mut self,
        cx: &mut Cx,
        params: &[super::types::ParamDef],
    ) -> Vec<super::model::LocalId> {
        let mut binds = Vec::with_capacity(params.len());
        for param in params {
            let id = self.local(cx, param.span, &param.name, param.ty, Vec::new());
            cx.scope.push((param.name.clone(), Binding::Local(id)));
            binds.push(id);
        }
        binds
    }

    fn fn_body(&mut self, g: super::types::GlobalId) {
        let global = &self.globals[g.index()];
        let GlobalKind::Fn(sig) = &global.kind else {
            return;
        };
        let (file, node, params, ret, type_params) = (
            global.file,
            global.node,
            sig.params.clone(),
            sig.ret,
            sig.type_params.clone(),
        );
        let saved = self.push_params(&type_params);
        let unit = self.file_unit(file);
        let owner = Some(super::totality::Node::Global(g));
        let tree = &self.program.file(file).parsed.tree;
        let mut defaults = Cx::new(
            unit,
            file,
            SelfMode::Forbidden("a parameter default"),
            owner,
        );
        let definition = self.begin_definition(&mut defaults);
        let mut default_nodes = Vec::new();
        for param in params.iter() {
            if let Some(e) = param
                .default
                .and_then(|n| tree.node(n))
                .and_then(Expr::cast)
            {
                self.expr(&mut defaults, e, Some(param.ty));
                default_nodes.push(e);
            }
        }
        let mut cx = Cx::new(unit, file, SelfMode::Forbidden("a function body"), owner);
        cx.unchecked = defaults.unchecked.take();
        cx.return_ty = Some(ret);
        let binds = self.bind_params(&mut cx, &params);
        if let GlobalKind::Fn(sig) = &mut self.globals[g.index()].kind {
            sig.binds = binds;
        }
        let body = tree
            .node(node)
            .and_then(ast::FnDecl::cast)
            .and_then(ast::FnDecl::body);
        let mut body_ret = ret;
        if let Some(body) = body {
            self.expr(&mut cx, body, Some(ret));
            body_ret = self.units[cx.unit.index()]
                .facts
                .expr_type(body.syntax().index())
                .unwrap_or(ret);
        }
        if let GlobalKind::Fn(sig) = &mut self.globals[g.index()].kind {
            sig.body_ret = body_ret;
        }
        let Some(read) = self.end_definition(&mut cx, definition) else {
            self.pop_params(saved);
            return;
        };
        for e in default_nodes.iter().copied().chain(body) {
            self.fact(&cx, e.syntax(), Fact::Unchecked(read.clone()));
        }
        if let GlobalKind::Fn(sig) = &mut self.globals[g.index()].kind {
            sig.unchecked = Some(read);
        }
        self.pop_params(saved);
    }
}

/// Returns the text of a key: the identifier, or the value of a string
/// without interpolation.
fn key_text(key: Key<'_>) -> Option<String> {
    ast::static_key(key).map(Cow::into_owned)
}

/// Returns the expression without its parentheses.
fn unparen(mut e: Expr<'_>) -> Expr<'_> {
    while let Expr::Paren(paren) = e
        && let Some(inner) = paren.expr()
    {
        e = inner;
    }
    e
}
