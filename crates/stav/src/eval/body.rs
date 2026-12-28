//! Evaluating bodies into contributions.
//!
//! A body does not build a value. Each attribute statement contributes its
//! value at a path, with a priority, and each block marks the attribute it
//! maps to as present. A struct or map literal on the right side of an
//! attribute contributes each field or key it sets, so that it merges with
//! contributions from elsewhere. After splitting literals, a child that
//! reads `self` becomes a deferred contribution, evaluated only if it wins
//! the merge, once the values it reads are known.

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use super::env::{Env, LateLet, Slot, bind, identity};
use super::expr::Cx;
use super::merge::{Frame, NodeId, Seg};
use super::possible::Possible;
use super::val::{Holds, Nested, PartId, PartVal, Val};
use super::whole::Whole;
use super::{Eval, R, Stop, grow};
use crate::ast::{self, Expr, Key, Stmt};
use crate::check::FileId;
use crate::check::model::{
    AttrFact, BlockFact, BlockRule, Callee, Fact, IncludeFact, LabelFact, LetFact, Meaning,
    OpaqueFact, Priority, Read, ReadKind, SelfRead, Step, Target, UnitId,
};
use crate::check::types::{Type, TypeId};
use crate::span::{SourceSpan, Span};

/// The priority of a contribution, ordered from lowest to highest.
///
/// [`Evaluated::priority`](crate::Evaluated::priority) returns the
/// priority that won the merge of an attribute, and
/// [`Contribution::priority`](crate::Contribution) that of one
/// contribution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Prio {
    /// The default declared with the field in its struct.
    Declared,
    /// A right side written as `default(...)`.
    Default,
    /// A plain assignment or a block. An entry of a struct or map literal
    /// takes the priority of the statement that holds the literal.
    Plain,
    /// A right side written as `force(...)`.
    Force,
    /// A right side written as `exact(...)`, which replaces every lower
    /// contribution at or under its path.
    Exact,
}

impl Prio {
    /// Returns the name of the priority that diagnostics use: `declared
    /// default`, `default`, `plain`, `force` or `exact`.
    pub fn name(self) -> &'static str {
        match self {
            Prio::Declared => "declared default",
            Prio::Default => "default",
            Prio::Plain => "plain",
            Prio::Force => "force",
            Prio::Exact => "exact",
        }
    }

    /// The priority just above `self`.
    pub(crate) fn successor(self) -> Prio {
        match self {
            Prio::Declared => Prio::Default,
            Prio::Default => Prio::Plain,
            Prio::Plain => Prio::Force,
            Prio::Force | Prio::Exact => Prio::Exact,
        }
    }
}

impl From<Priority> for Prio {
    fn from(p: Priority) -> Self {
        match p {
            Priority::Default => Prio::Default,
            Priority::Plain => Prio::Plain,
            Priority::Force => Prio::Force,
            Priority::Exact => Prio::Exact,
        }
    }
}

/// What a contribution contributes.
#[derive(Debug, Clone)]
pub(crate) enum Kind {
    Value(Val),
    /// An expression suspended until it participates in the merge.
    Deferred(Rc<Deferred>),
    /// The attribute is present: a block, or a struct or map value, sets
    /// it, even when it sets nothing inside it.
    Present,
    /// A struct or map literal that sets the attribute and everything inside
    /// it, until something else contributes there.
    Whole(Rc<Whole>),
    /// A tagged block selects the variant with this index.
    Select(u32),
    /// A deferred contribution whose value has been evaluated and merged
    /// in as contributions of its own.
    Spent,
    /// An unchecked contribution: it has a priority but no value, and the
    /// merge stops with `E0619` where it would need one.
    Unchecked(Rc<Unchecked>),
    /// The right side is `absent`: the entry is left out when no higher
    /// contribution at or under its path outranks it.
    Absent,
    /// The right side is `remove(x)`: `x` is removed from the list or set
    /// when no contribution of a higher priority merged into it.
    Remove(Removal),
    /// A whole value that is unknown and whose type is a struct, a map, a
    /// sum with payload or an `Option`. The merge knows its priority, but
    /// not whether it is `none` or which paths under its own it supplies.
    Unknown,
    /// A contribution that an evaluation may or may not make, because it
    /// depends on an unknown value. The merge never uses its value.
    Possible(Possible),
}

impl Kind {
    /// Returns the suspended expression of the contribution, if it has one.
    pub(crate) fn deferred(&self) -> Option<&Rc<Deferred>> {
        match self {
            Kind::Deferred(deferred) | Kind::Remove(Removal::Deferred(deferred)) => Some(deferred),
            _ => None,
        }
    }
}

/// The `x` of a right side `remove(x)`.
#[derive(Debug, Clone)]
pub(crate) enum Removal {
    Value(Val),
    Deferred(Rc<Deferred>),
}

/// What is known of an unchecked contribution.
#[derive(Debug)]
pub(crate) struct Unchecked {
    /// The first read of an unchecked right-hand side or default, or the
    /// place that writes an opaque field.
    pub(crate) read: Arc<Read>,
    /// Whether it is a whole value at its path, which may be `none` and
    /// may be late. A contribution to an opaque field is not.
    pub(crate) whole: bool,
}

impl Unchecked {
    /// Returns the contribution of an unchecked definition, or of the entry
    /// of a split literal that writes an opaque field, whose read is `read`.
    pub(crate) fn new(read: &Arc<Read>) -> Self {
        Self {
            read: read.clone(),
            whole: read.kind != ReadKind::Contribution,
        }
    }
}

/// The work a suspended contribution performs when it participates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeferredForm {
    /// Evaluates a value, retaining explicit fields unless it reads `self`.
    Value,
    /// Resolves computed map keys and contributes recursively suspended children.
    MapLiteral,
}

/// The paths of the blocks around a statement, outermost first. The statements
/// of a block share them.
pub(crate) type Blocks = Rc<[Rc<[Seg]>]>;

/// A suspended right side, including read-free declared defaults.
#[derive(Debug, Clone)]
pub(crate) struct Deferred {
    /// Whether evaluation builds a value or resolves a map literal's keys.
    pub(crate) form: DeferredForm,
    pub(crate) unit: UnitId,
    /// The node index of the expression.
    pub(crate) node: usize,
    pub(crate) env: super::env::Env,
    /// The paths of the blocks around the statement, outermost first,
    /// which the depths of `self` reads index.
    pub(crate) frames: Blocks,
    /// The type of the attribute.
    pub(crate) ty: TypeId,
    pub(crate) reads: Vec<SelfRead>,
}

impl Deferred {
    /// Whether this contribution evaluates a genuine late whole value.
    pub(crate) fn is_late(&self) -> bool {
        self.form == DeferredForm::Value && !self.reads.is_empty()
    }
}

/// One contribution to an attribute.
#[derive(Debug, Clone)]
pub(crate) struct Contrib {
    pub(crate) prio: Prio,
    pub(crate) kind: Kind,
    pub(crate) file: FileId,
    pub(crate) span: Span,
    /// The `include` statements the contribution came through, innermost
    /// first.
    pub(crate) via: Option<Rc<Vec<SourceSpan>>>,
    /// The order of the contribution: contributions to one attribute
    /// concatenate and are reported in this order.
    pub(crate) seq: u32,
    /// Where the parts of the contribution's value were written, when a
    /// literal built it, for the spans of the attributes inside the value.
    pub(crate) parts: Option<Rc<Parts>>,
    /// Whether every field of the value was supplied by a late whole.
    pub(crate) complete: bool,
    /// The instance declaring a default, preserved through literal splitting.
    pub(crate) default_owner: Option<NodeId>,
    /// The body whose statement made the contribution, by its index in
    /// [`Bodies`]. A declared default has none, and so has a contribution
    /// of a part until the part is included into a block of the root.
    pub(crate) body: Option<u32>,
    /// Whether the contribution is the whole right side of an attribute that
    /// can be written with the next higher priority.
    pub(crate) raisable: bool,
}

/// One part of a value that a literal wrote.
#[derive(Debug, Clone)]
pub(crate) struct Written {
    /// The span of the element, entry or argument that wrote the part.
    pub(crate) span: Span,
    /// Where the parts inside it were written, when a literal built it.
    pub(crate) parts: Option<Rc<Parts>>,
}

/// Where the parts of a value were written by the literal that built it.
#[derive(Debug)]
pub(crate) enum Parts {
    /// The elements of a list literal, each with its value.
    Elements(Vec<(Val, Written)>),
    /// The fields or keys that a struct or map literal sets, or the
    /// payload fields that the arguments of a variant call set, sorted by
    /// name.
    Entries(Vec<(String, Written)>),
    /// A variant call: the call itself, with its arguments as entries.
    Payload(Written),
}

impl Parts {
    /// Moves the parts inside each written part to `work`.
    fn unlink(&mut self, work: &mut Vec<Rc<Parts>>) {
        match self {
            Self::Elements(elements) => {
                work.extend(elements.iter_mut().filter_map(|(_, w)| w.parts.take()));
            }
            Self::Entries(entries) => {
                work.extend(entries.iter_mut().filter_map(|(_, w)| w.parts.take()));
            }
            Self::Payload(call) => work.extend(call.parts.take()),
        }
    }
}

/// Literals can nest as deep as values do, so their parts are dropped
/// without recursion.
impl Drop for Parts {
    fn drop(&mut self) {
        let mut work = Vec::new();
        self.unlink(&mut work);
        while let Some(parts) = work.pop() {
            if let Some(mut parts) = Rc::into_inner(parts) {
                parts.unlink(&mut work);
            }
        }
    }
}

/// A computed default fragment: its value, the literal parts that wrote it,
/// and the record of what evaluating it read.
#[derive(Debug, Clone)]
pub(crate) struct DefaultFragment {
    pub(crate) value: Val,
    pub(crate) parts: Option<Rc<Parts>>,
    pub(crate) record: crate::record::Record,
}

impl Contrib {
    pub(crate) fn with(&self, kind: Kind) -> Self {
        Self {
            kind,
            ..self.clone()
        }
    }

    /// Returns a copy for the contributions of one entry of a literal at
    /// `span`.
    fn spanning(&self, span: Span) -> Self {
        Self {
            span,
            ..self.inside()
        }
    }

    /// Returns a copy for the contributions of a part of the value.
    fn inside(&self) -> Self {
        Self {
            raisable: false,
            ..self.clone()
        }
    }

    /// Returns a copy for the contributions of the field or key `name`
    /// of the value, at the entry that wrote it when a literal recorded
    /// one.
    pub(crate) fn part(&self, name: &str) -> Self {
        let found = match self.parts.as_deref() {
            Some(Parts::Entries(entries)) => entries
                .binary_search_by(|(key, _)| key.as_str().cmp(name))
                .ok()
                .map(|i| &entries[i].1),
            _ => None,
        };
        match found {
            Some(written) => Self {
                span: written.span,
                parts: written.parts.clone(),
                ..self.clone()
            },
            None => Self {
                parts: None,
                ..self.clone()
            },
        }
    }

    /// Returns a copy for the contributions of the payload fields of a
    /// variant value, at the call that wrote it when a literal recorded
    /// one.
    pub(crate) fn payload(&self) -> Self {
        match self.parts.as_deref() {
            Some(Parts::Payload(call)) => Self {
                span: call.span,
                parts: call.parts.clone(),
                ..self.inside()
            },
            _ => Self {
                parts: None,
                ..self.inside()
            },
        }
    }

    pub(crate) fn at(&self) -> SourceSpan {
        SourceSpan {
            file: self.file,
            span: self.span,
        }
    }
}

/// A contribution with its path, relative to the body that made it.
#[derive(Debug, Clone)]
pub(crate) struct Pending {
    pub(crate) path: Vec<Seg>,
    pub(crate) contrib: Contrib,
}

impl Pending {
    /// Makes the contribution one that an evaluation may not make.
    fn make_possible(&mut self) {
        let possible = Possible::of(&self.contrib.kind, self.contrib.prio);
        self.contrib.kind = Kind::Possible(possible);
    }
}

/// A `part { }` body being evaluated.
#[derive(Debug, Default)]
pub(crate) struct PartFrame {
    /// The parts included into the body so far.
    nested: Vec<Nested>,
    /// The part files being evaluated, innermost last, by their index in
    /// `nested`.
    open: Vec<usize>,
}

/// The `part { }` expression and the environment of an evaluated part,
/// which decide its contributions.
///
/// Comparing two keys takes its steps from `left` without charging them, and
/// stops once none are left. Whoever compares keys must set `left` before and
/// charge what is gone afterwards.
#[derive(Debug)]
pub(crate) struct PartKey {
    unit: UnitId,
    node: usize,
    env: Env,
    /// The steps that comparing keys may still take.
    left: Rc<Cell<u64>>,
}

impl Ord for PartKey {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.unit, self.node)
            .cmp(&(other.unit, other.node))
            .then_with(|| identity(&self.env, &other.env, &self.left))
    }
}

impl PartialOrd for PartKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for PartKey {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for PartKey {}

/// The place a body is evaluated in.
pub(crate) struct Body {
    pub(crate) unit: UnitId,
    pub(crate) file: FileId,
    /// The path of the innermost block.
    pub(crate) base: Vec<Seg>,
    /// The paths of the blocks around the statement, outermost first.
    pub(crate) frames: Blocks,
    pub(crate) env: super::env::Env,
    pub(crate) via: Option<Rc<Vec<SourceSpan>>>,
    /// The body the statements belong to, by its index in [`Bodies`], or
    /// none inside a part that is not included into the root yet.
    pub(crate) body: Option<u32>,
    /// Keeps fallback literal children unevaluated until they fill a field.
    pub(crate) defer_values: bool,
}

impl Body {
    pub(super) fn cx(&self) -> Cx<'static> {
        Cx {
            unit: self.unit,
            file: self.file,
            env: self.env.clone(),
            frames: &[],
        }
    }

    fn contrib(&self, prio: Prio, kind: Kind, span: Span) -> Contrib {
        Contrib {
            prio,
            kind,
            file: self.file,
            span,
            via: self.via.clone(),
            seq: 0,
            parts: None,
            complete: false,
            default_owner: None,
            body: self.body,
            raisable: false,
        }
    }
}

/// The bodies whose statements contribute to the root, and the bodies that
/// each of them includes.
///
/// A body is an entry file, an implicit part, a part file included into one
/// block of the root, or a part value, which is one body however many
/// blocks it is included into. A body includes another when one of its
/// `include` statements, in a nested block too, names the other, also when
/// that part was already included into the block and adds nothing, so the
/// relation never depends on the order of statements.
#[derive(Debug, Default)]
pub(crate) struct Bodies {
    parts: BTreeMap<(Vec<Seg>, PartId), u32>,
    /// The bodies that each body includes directly.
    includes: Vec<BTreeSet<u32>>,
    /// The bodies that each body includes directly or through other
    /// bodies, for the bodies asked about since the last inclusion was
    /// recorded.
    reach: BTreeMap<u32, BTreeSet<u32>>,
}

impl Bodies {
    pub(crate) fn are_empty(&self) -> bool {
        self.parts.is_empty() && self.includes.is_empty() && self.reach.is_empty()
    }

    /// Returns a new body that no other body includes: an entry file or an
    /// implicit part.
    pub(crate) fn root(&mut self) -> u32 {
        let id = u32::try_from(self.includes.len()).unwrap_or(u32::MAX);
        self.includes.push(BTreeSet::new());
        id
    }

    /// Returns the body of the part `part` included into the block at
    /// `base` of the root. A part file has one body per block, and a part
    /// value has one body for every block.
    pub(crate) fn part(&mut self, base: &[Seg], part: PartId) -> u32 {
        let base = match part {
            PartId::File(_) => base.to_vec(),
            PartId::Value(_) => Vec::new(),
        };
        let key = (base, part);
        if let Some(&id) = self.parts.get(&key) {
            return id;
        }
        let id = self.root();
        self.parts.insert(key, id);
        id
    }

    /// Records that the body `from` includes the body `to` directly.
    pub(crate) fn include(&mut self, from: u32, to: u32) {
        if let Some(includes) = self.includes.get_mut(from as usize) {
            includes.insert(to);
        }
        self.reach.clear();
    }

    /// Returns the bodies that `from` includes, directly or through other
    /// bodies, and the number of inclusions followed to find them. The
    /// bodies are found once, so the number is zero when they were asked
    /// for before.
    pub(crate) fn reached_by(&mut self, from: u32) -> (&BTreeSet<u32>, u64) {
        let mut followed = 0u64;
        if !self.reach.contains_key(&from) {
            let mut reached = BTreeSet::new();
            let mut queue = VecDeque::from([from]);
            while let Some(body) = queue.pop_front() {
                for &next in self.includes.get(body as usize).into_iter().flatten() {
                    followed += 1;
                    if reached.insert(next) {
                        queue.push_back(next);
                    }
                }
            }
            self.reach.insert(from, reached);
        }
        (self.reach.entry(from).or_default(), followed)
    }
}

impl<'c> Eval<'c> {
    /// Evaluates the implicit parts and the entry files, in order, and
    /// returns their contributions with paths from the root.
    pub(crate) fn bodies(&mut self) -> R<Vec<Pending>> {
        let nodes = |&unit: &UnitId| {
            self.c
                .program
                .file(self.unit_file(unit))
                .parsed
                .tree
                .node_count()
        };
        let mut out = Vec::with_capacity(self.c.entries.iter().map(nodes).sum::<usize>() / 2);
        let validates = self.validation.is_some();
        if validates && self.c.is_from_older_interface() {
            let at = self.root_span();
            self.unknown_part(at, &mut out);
        }
        for &unit in &self.c.implicit_parts {
            let file = self.unit_file(unit);
            if validates && self.c.data_parts.contains(&self.c.program.file(file).name) {
                let span = Span { start: 0, end: 0 };
                self.unknown_part(SourceSpan { file, span }, &mut out);
                continue;
            }
            let body = self.tables.bodies.root();
            self.part_file(unit, Vec::new(), None, Some(body), &mut out)?;
        }
        for &unit in &self.c.entries {
            let file = self.unit_file(unit);
            let mut body = Body {
                unit,
                file,
                base: Vec::new(),
                frames: Blocks::from([Rc::default()]),
                env: Env::default(),
                via: None,
                body: Some(self.tables.bodies.root()),
                defer_values: false,
            };
            let statements = self
                .c
                .program
                .file(file)
                .parsed
                .file()
                .items()
                .filter_map(|item| match item {
                    ast::Item::Stmt(Stmt::Let(_)) => None,
                    ast::Item::Stmt(s) => Some(s),
                    _ => None,
                });
            for statement in statements {
                self.statement(&mut body, statement, &mut out)?;
            }
        }
        for (seq, pending) in out.iter_mut().enumerate() {
            pending.contrib.seq = u32::try_from(seq).unwrap_or(u32::MAX);
        }
        Ok(out)
    }

    /// Adds an implicit part of the root whose text is unknown, so that it
    /// may contribute anything and may include any body.
    fn unknown_part(&mut self, at: SourceSpan, out: &mut Vec<Pending>) {
        self.include_possibly();
        out.push(Pending {
            path: Vec::new(),
            contrib: Contrib {
                prio: Prio::Exact,
                kind: Kind::Possible(Possible::Anything),
                file: at.file,
                span: at.span,
                via: None,
                seq: 0,
                parts: None,
                complete: false,
                default_owner: None,
                body: Some(self.tables.bodies.root()),
                raisable: false,
            },
        });
    }

    /// Evaluates the statements of a part file included at `base`, as the
    /// body `id` when it is included into the root.
    fn part_file(
        &mut self,
        unit: UnitId,
        base: Vec<Seg>,
        via: Option<Rc<Vec<SourceSpan>>>,
        id: Option<u32>,
        out: &mut Vec<Pending>,
    ) -> R<()> {
        let file = self.unit_file(unit);
        let mut body = Body {
            unit,
            file,
            frames: Blocks::from([base.as_slice().into()]),
            base,
            env: Env::default(),
            via,
            body: id,
            defer_values: false,
        };
        let statements = self
            .c
            .program
            .file(file)
            .parsed
            .file()
            .items()
            .filter_map(|item| match item {
                ast::Item::Stmt(s) => Some(s),
                _ => None,
            });
        for statement in statements {
            self.statement(&mut body, statement, out)?;
        }
        Ok(())
    }

    /// Evaluates the statements of a nested body. Its `let` bindings end
    /// with it.
    fn statements(
        &mut self,
        body: &mut Body,
        statements: impl Iterator<Item = Stmt<'c>>,
        out: &mut Vec<Pending>,
    ) -> R<()> {
        let env = body.env.clone();
        for statement in statements {
            grow(|| self.statement(body, statement, out))?;
        }
        body.env = env;
        Ok(())
    }

    fn statement(&mut self, body: &mut Body, statement: Stmt<'c>, out: &mut Vec<Pending>) -> R<()> {
        let node = statement.syntax();
        let at = SourceSpan {
            file: body.file,
            span: node.span(),
        };
        self.step(at)?;
        if let Fact::Unchecked(read) = self.fact(body.unit, node.index()) {
            if self.validation.is_none() {
                return Err(self.entered(read));
            }
            self.anything(body, node.span(), out);
            return Ok(());
        }
        match statement {
            Stmt::Let(l) => self.let_statement(body, l),
            Stmt::Attr(attr) => self.attr(body, attr, out),
            Stmt::Block(block) => self.block(body, block, out),
            Stmt::Include(include) => self.include(body, include, out),
            Stmt::If(branch) => self.if_statement(body, branch, out),
            Stmt::For(each) => {
                let Fact::For(fact) = self.fact(body.unit, node.index()) else {
                    return Err(self.bug(body.file, node.span(), "a `for` statement has no facts"));
                };
                let Some(collection) = each.collection() else {
                    return Ok(());
                };
                let source = self.passing_unit(&body.cx(), collection)?;
                if matches!(source, Val::Unknown) {
                    return self.possibly(body, out, |eval, body, out| {
                        for &id in &fact.binds {
                            body.env = bind(&body.env, id, Slot::Ready(Val::Unknown));
                        }
                        match each.body() {
                            Some(inner) => eval.statements(body, inner.statements(), out),
                            None => Ok(()),
                        }
                    });
                }
                let env = body.env.clone();
                self.loops += 1;
                for (key, value) in elements(&source, fact.binds.len() == 2) {
                    body.env = env.clone();
                    let mut binds = fact.binds.iter();
                    if let (Some(&id), Some(value)) = (binds.next(), key) {
                        body.env = bind(&body.env, id, Slot::Ready(value));
                    }
                    if let (Some(&id), Some(value)) = (binds.next(), value) {
                        body.env = bind(&body.env, id, Slot::Ready(value));
                    }
                    if let Some(inner) = each.body() {
                        self.statements(body, inner.statements(), out)?;
                    }
                }
                self.loops -= 1;
                if self.loops == 0 {
                    self.tables.looped.clear();
                }
                body.env = env;
                Ok(())
            }
        }
    }

    fn let_statement(&mut self, body: &mut Body, l: ast::Let<'c>) -> R<()> {
        let node = l.syntax();
        let Fact::Let(LetFact::Local(id)) = self.fact(body.unit, node.index()) else {
            return Ok(());
        };
        let Some(value) = l.value() else {
            return Ok(());
        };
        let local = &self.c.units[body.unit.index()].locals[id.index()];
        if local.unchecked.is_some() {
            return Ok(());
        }
        let annotation = l.ty().map(|_| local.ty);
        let slot = if local.reads.is_empty() {
            let val = self.statement_unit(&body.cx(), value)?;
            if let Some(ty) = annotation {
                self.refine(
                    ty,
                    &val,
                    SourceSpan {
                        file: body.file,
                        span: value.syntax().span(),
                    },
                )?;
            }
            Slot::Ready(val)
        } else {
            Slot::Late(Rc::new(LateLet {
                unit: body.unit,
                node: value.syntax().index(),
                env: body.env.clone(),
                annotation,
            }))
        };
        body.env = bind(&body.env, *id, slot);
        Ok(())
    }

    fn attr(&mut self, body: &mut Body, attr: ast::Attr<'c>, out: &mut Vec<Pending>) -> R<()> {
        let node = attr.syntax();
        let fact = match self.fact(body.unit, node.index()) {
            Fact::Attr(fact) => fact,
            Fact::Opaque(opaque) => {
                self.opaque_contribution(body, opaque, node.span(), out);
                return Ok(());
            }
            _ => return Err(self.bug(body.file, node.span(), "an attribute has no facts")),
        };
        let mut path = body.base.clone();
        path.extend(fact.steps.iter().map(|step| match step {
            Step::Field(i) => Seg::Field(u32::try_from(*i).unwrap_or(u32::MAX)),
            Step::Key(k) => Seg::Key(k.as_str().into()),
        }));
        let value = self.expr_at(body.unit, fact.value)?;
        let span = value.syntax().span();
        let prio = Prio::from(fact.priority);
        if fact.removal {
            return self.removal(body, path, fact, value, prio, out);
        }
        let template = Contrib {
            complete: prio == Prio::Exact,
            raisable: fact.raisable,
            ..body.contrib(prio, Kind::Present, span)
        };
        self.contribute(body, path, fact.ty, value, &template, out)
    }

    /// Contributes `remove(x)` at `path`: the value of `x`, or its suspended
    /// expression when it reads `self`.
    fn removal(
        &mut self,
        body: &Body,
        path: Vec<Seg>,
        fact: &AttrFact,
        x: Expr<'c>,
        prio: Prio,
        out: &mut Vec<Pending>,
    ) -> R<()> {
        let (ty, reads) = (fact.ty, &fact.reads);
        let span = x.syntax().span();
        let kind = if let Fact::Unchecked(read) = self.fact(body.unit, x.syntax().index()) {
            match self.validation {
                Some(_) => Kind::Remove(Removal::Value(Val::Unknown)),
                None => Kind::Unchecked(Rc::new(Unchecked::new(read))),
            }
        } else if reads.is_empty() {
            let (value, _) = self.written(&body.cx(), x)?;
            Kind::Remove(Removal::Value(value))
        } else {
            Kind::Remove(Removal::Deferred(Rc::new(Deferred {
                form: DeferredForm::Value,
                unit: body.unit,
                node: x.syntax().index(),
                env: body.env.clone(),
                frames: body.frames.clone(),
                ty,
                reads: reads.to_vec(),
            })))
        };
        out.push(Pending {
            path,
            contrib: body.contrib(prio, kind, span),
        });
        Ok(())
    }

    /// Contributes the value of `e` at `path`: a struct or map literal one
    /// contribution per field or key it sets, a struct or map value one
    /// per field or key it has, and any other value as a whole. The
    /// contributions copy `template` with their own kinds. Literal children
    /// are split recursively. Declared defaults suspend every expression,
    /// while statement values suspend only expressions that read `self`.
    pub(crate) fn contribute(
        &mut self,
        body: &Body,
        path: Vec<Seg>,
        ty: TypeId,
        e: Expr<'c>,
        template: &Contrib,
        out: &mut Vec<Pending>,
    ) -> R<()> {
        grow(|| {
            let cx = &body.cx();
            let types = &self.c.types;
            let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
            let meaning = match self.fact(cx.unit, e.syntax().index()) {
                Fact::Expr(f) => Some(&f.meaning),
                Fact::Unchecked(_) if self.validation.is_some() => {
                    return self.decompose(path, ty, Val::Unknown, template, out);
                }
                Fact::Unchecked(read) => {
                    out.push(Pending {
                        path,
                        contrib: template.with(Kind::Unchecked(Rc::new(Unchecked::new(read)))),
                    });
                    return Ok(());
                }
                _ => None,
            };
            if self.tables.merge.graph_only
                && let (Expr::Call(_), Some(Meaning::Call(call))) = (e, meaning)
                && let Callee::Variant { sum, variant } = call.callee
            {
                let variant = u32::try_from(variant).unwrap_or(u32::MAX);
                out.push(Pending {
                    path: path.clone(),
                    contrib: template.with(Kind::Select(variant)),
                });
                let params = self.c.types.sum(sum).variants[variant as usize]
                    .fields
                    .as_deref()
                    .unwrap_or_default();
                for (i, (param, argument)) in params.iter().zip(&call.args).enumerate() {
                    let Some(node) = argument else { continue };
                    let value = self.expr_at(body.unit, *node)?;
                    let mut sub = inside(&path, Seg::Variant(variant));
                    sub.push(Seg::Field(u32::try_from(i).unwrap_or(u32::MAX)));
                    let template = template.spanning(value.syntax().span());
                    self.contribute(body, sub, param.ty, value, &template, out)?;
                }
                return Ok(());
            }
            if matches!(e, Expr::Map(_) | Expr::StructLit(_))
                && let Some(kind) = self.whole(body, path.len(), ty, e, template)
            {
                out.push(Pending {
                    path,
                    contrib: template.with(kind),
                });
                return Ok(());
            }
            match (e, types.get(inner).clone()) {
                (Expr::Paren(paren), _) => {
                    if let Some(e) = paren.expr() {
                        return self.contribute(body, path, ty, e, template, out);
                    }
                    Ok(())
                }
                (Expr::StructLit(_) | Expr::Map(_), Type::Struct(s))
                    if meaning == Some(&Meaning::Struct(s)) && !template.complete =>
                {
                    out.push(Pending {
                        path: path.clone(),
                        contrib: template.with(Kind::Present),
                    });
                    let entries: Vec<ast::MapEntry<'c>> = match e {
                        Expr::StructLit(lit) => lit.entries().collect(),
                        Expr::Map(map) => map.entries().collect(),
                        _ => Vec::new(),
                    };
                    for entry in entries {
                        let (Some(key), Some(value)) = (entry.key(), entry.value()) else {
                            continue;
                        };
                        let name = self.static_name(cx, key)?;
                        let def = self.c.types.structure(s);
                        let Some((index, field)) = def.field(&name) else {
                            return Err(self.bug(
                                cx.file,
                                key.span(),
                                "a struct literal names an unknown field",
                            ));
                        };
                        let field_ty = field.ty;
                        let index = u32::try_from(index).unwrap_or(u32::MAX);
                        let sub = inside(&path, Seg::Field(index));
                        let template = template.spanning(entry.syntax().span());
                        self.contribute(body, sub, field_ty, value, &template, out)?;
                    }
                    Ok(())
                }
                (Expr::Map(map), Type::Map(_, _)) if !template.complete => {
                    let mut reads = Vec::new();
                    let mut computed_keys = false;
                    if body.defer_values {
                        for entry in map.entries() {
                            if !matches!(entry.key(), Some(Key::Str(string)) if string.value().is_none())
                            {
                                continue;
                            }
                            computed_keys = true;
                            let Some(value) = entry.value() else { continue };
                            match self.fact(body.unit, value.syntax().index()) {
                                Fact::Expr(fact) => reads.extend(fact.reads.iter().cloned()),
                                // Resolving the keys contributes an unchecked
                                // entry at its own path, as a statement does.
                                Fact::Unchecked(_) => {}
                                _ => {
                                    return Err(self.bug(
                                        body.file,
                                        value.syntax().span(),
                                        "an expression has no facts",
                                    ));
                                }
                            }
                        }
                    }
                    if computed_keys {
                        out.push(Pending {
                            path: path.clone(),
                            contrib: template.with(Kind::Deferred(Rc::new(Deferred {
                                form: DeferredForm::MapLiteral,
                                unit: body.unit,
                                node: e.syntax().index(),
                                env: body.env.clone(),
                                frames: body.frames.clone(),
                                ty,
                                reads,
                            }))),
                        });
                    }
                    self.contribute_map(body, path, map, template, out, !body.defer_values)
                }
                _ => {
                    let reads = match self.fact(body.unit, e.syntax().index()) {
                        Fact::Expr(fact) => &fact.reads,
                        _ => {
                            return Err(self.bug(
                                body.file,
                                e.syntax().span(),
                                "an expression has no facts",
                            ));
                        }
                    };
                    if matches!(e, Expr::Literal(literal) if literal.kind() == Some(ast::LiteralKind::Absent))
                    {
                        out.push(Pending {
                            path,
                            contrib: template.with(Kind::Absent),
                        });
                        return Ok(());
                    }
                    if body.defer_values
                        && matches!(e, Expr::Literal(literal) if literal.kind() == Some(ast::LiteralKind::None))
                    {
                        out.push(Pending {
                            path,
                            contrib: template.with(Kind::Value(Val::None)),
                        });
                        return Ok(());
                    }
                    if body.defer_values || !reads.is_empty() {
                        let deferred = Deferred {
                            form: DeferredForm::Value,
                            unit: body.unit,
                            node: e.syntax().index(),
                            env: body.env.clone(),
                            frames: body.frames.clone(),
                            ty,
                            reads: reads.to_vec(),
                        };
                        out.push(Pending {
                            path,
                            contrib: template.with(Kind::Deferred(Rc::new(deferred))),
                        });
                        return Ok(());
                    }
                    let (value, parts) = self.written(cx, e)?;
                    let template = Contrib {
                        parts,
                        ..template.clone()
                    };
                    self.decompose(path, ty, value, &template, out)
                }
            }
        })
    }

    /// Exposes literal keys statically and resolves computed keys only at runtime.
    /// Runtime resolution checks all keys but contributes only the computed entries
    /// when literal entries have already been split from a declared default.
    fn contribute_map(
        &mut self,
        body: &Body,
        path: Vec<Seg>,
        map: ast::Map<'c>,
        template: &Contrib,
        out: &mut Vec<Pending>,
        resolve_computed: bool,
    ) -> R<()> {
        let cx = body.cx();
        let Fact::Expr(fact) = self.fact(body.unit, map.syntax().index()) else {
            return Err(self.bug(body.file, map.syntax().span(), "a map literal has no facts"));
        };
        let types = &self.c.types;
        let inner = types
            .unwrap_option(fact.ty)
            .unwrap_or_else(|| types.peel(fact.ty));
        let Type::Map(_, value_ty) = types.get(inner) else {
            return Err(self.bug(
                body.file,
                map.syntax().span(),
                "a map literal has a non-map type",
            ));
        };
        let value_ty = *value_ty;
        let mut keys = BTreeSet::new();
        out.push(Pending {
            path: path.clone(),
            contrib: template.with(Kind::Present),
        });
        for entry in map.entries() {
            let (Some(key), Some(value)) = (entry.key(), entry.value()) else {
                continue;
            };
            let computed = matches!(key, Key::Str(string) if string.value().is_none());
            if computed && !resolve_computed {
                continue;
            }
            let known = if body.defer_values
                && let Key::Str(string) = key
            {
                let cache_key = (body.unit, string.syntax().index());
                if let Some(found) = self.tables.caches.defaults.get(&cache_key) {
                    self.record.reuse_fragment(cache_key, &found.record);
                    match &found.value {
                        Val::Str(text) => Some(text.to_string()),
                        Val::Unknown => None,
                        _ => {
                            return Err(self.bug(
                                cx.file,
                                string.syntax().span(),
                                "a cached key is not a string",
                            ));
                        }
                    }
                } else {
                    self.record.push_scope();
                    let evaluated = self.key_text(&cx, key);
                    let record = self.record.pop_scope();
                    let text = evaluated?;
                    self.record.first_fragment(cache_key);
                    self.tables.caches.defaults.insert(
                        cache_key,
                        DefaultFragment {
                            value: text
                                .as_deref()
                                .map_or(Val::Unknown, |text| Val::Str(text.into())),
                            parts: None,
                            record,
                        },
                    );
                    text
                }
            } else {
                self.key_text(&cx, key)?
            };
            let Some(name) = known else {
                let sub = inside(&path, Seg::Any);
                let start = out.len();
                self.contribute(body, sub, value_ty, value, template, out)?;
                for pending in &mut out[start..] {
                    pending.make_possible();
                }
                continue;
            };
            self.allocate(name.len() as u64, cx.at(key.span()))?;
            if !keys.insert(name.clone()) {
                return Err(self.fail(
                    cx.at(key.span()),
                    "E0605",
                    format!("the key `{name}` is given more than once"),
                ));
            }
            if body.defer_values && resolve_computed && !computed {
                continue;
            }
            let sub = inside(&path, Seg::Key(name.into()));
            let template = template.spanning(entry.syntax().span());
            self.contribute(body, sub, value_ty, value, &template, out)?;
        }
        Ok(())
    }

    /// Exposes computed entries without resolving their keys. Written reads
    /// remain on the map contribution, while omitted defaults get instance frames.
    pub(crate) fn computed_instances(
        &mut self,
        deferred: &Deferred,
        template: &Contrib,
    ) -> R<Vec<Pending>> {
        let file = self.unit_file(deferred.unit);
        let Expr::Map(map) = self.expr_at(deferred.unit, deferred.node)? else {
            return Err(self.bug(
                file,
                template.span,
                "a suspended map literal has a non-map shape",
            ));
        };
        let types = &self.c.types;
        let inner = types
            .unwrap_option(deferred.ty)
            .unwrap_or_else(|| types.peel(deferred.ty));
        let Type::Map(_, value_ty) = *types.get(inner) else {
            return Err(self.bug(
                file,
                template.span,
                "a suspended map literal has a non-map type",
            ));
        };
        let body = Body {
            unit: deferred.unit,
            file,
            base: Vec::new(),
            frames: deferred.frames.clone(),
            env: deferred.env.clone(),
            via: template.via.clone(),
            body: template.body,
            defer_values: true,
        };
        let mut out = Vec::new();
        let entries = map.entries().filter(
            |entry| matches!(entry.key(), Some(Key::Str(string)) if string.value().is_none()),
        );
        for (i, entry) in entries.enumerate() {
            let Some(value) = entry.value() else { continue };
            let path = vec![Seg::Placeholder(u32::try_from(i).unwrap_or(u32::MAX))];
            let template = template.spanning(entry.syntax().span());
            self.contribute(&body, path, value_ty, value, &template, &mut out)?;
        }
        for pending in &mut out {
            if let Kind::Deferred(deferred) = &mut pending.contrib.kind {
                Rc::make_mut(deferred).reads.clear();
            }
        }
        Ok(out)
    }

    /// Contributes a value at `path`: a struct or map one contribution per
    /// field or key, anything else as a whole. When the template records
    /// where the parts of the value were written, the contribution of
    /// each field or key is placed at the entry that wrote it.
    ///
    /// Each part that this visits costs a step and each contribution its
    /// bytes, charged before the first contribution, because a value that
    /// others share can have far more parts than were built.
    pub(crate) fn decompose(
        &mut self,
        path: Vec<Seg>,
        ty: TypeId,
        value: Val,
        template: &Contrib,
        out: &mut Vec<Pending>,
    ) -> R<()> {
        let size = self.split_size(ty, &value, template.complete, &mut HashMap::new());
        self.charge(size.parts, template.at())?;
        self.hold(size.bytes(path.len()), template.at())?;
        out.reserve(usize::try_from(size.contribs).unwrap_or(0));
        self.split(path, ty, value, template, out);
        Ok(())
    }

    /// Returns the size of what [`Eval::split`] makes. `seen` holds the size
    /// for each value that others share, by its address and type.
    fn split_size(
        &self,
        ty: TypeId,
        value: &Val,
        complete: bool,
        seen: &mut HashMap<(usize, TypeId), SplitSize>,
    ) -> SplitSize {
        let mut size = SplitSize::ONE;
        if !matches!(value, Val::Struct(_) | Val::Map(_)) {
            return size;
        }
        let types = &self.c.types;
        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        let shared = value.shared_address().map(|address| (address, inner));
        if let Some(&size) = shared.and_then(|key| seen.get(&key)) {
            return size;
        }
        #[cfg(test)]
        crate::work::count();
        grow(|| match (value, types.get(inner)) {
            (Val::Struct(v), Type::Struct(s)) if types.same_struct_decl(v.id, *s) => {
                let fields = types.structure(*s).fields.iter().zip(&v.fields);
                for (i, (field, value)) in fields.enumerate() {
                    if complete || v.sets(i) {
                        size.add(0, self.split_size(field.ty, value, complete, seen));
                    } else {
                        size.parts = size.parts.saturating_add(1);
                    }
                }
            }
            (Val::Map(m), Type::Map(_, ty)) => {
                for (key, value) in &m.entries {
                    let key = self.size(key).text;
                    size.add(key, self.split_size(*ty, value, complete, seen));
                }
            }
            _ => {}
        });
        if let Some(key) = shared {
            seen.insert(key, size);
        }
        size
    }

    /// Adds the contributions that [`Eval::decompose`] makes.
    fn split(
        &self,
        path: Vec<Seg>,
        ty: TypeId,
        value: Val,
        template: &Contrib,
        out: &mut Vec<Pending>,
    ) {
        #[cfg(test)]
        crate::work::count();
        grow(|| {
            let types = &self.c.types;
            let option = types.unwrap_option(ty);
            let inner = option.unwrap_or_else(|| types.peel(ty));
            match (&value, types.get(inner)) {
                (Val::Struct(v), Type::Struct(s)) if types.same_struct_decl(v.id, *s) => {
                    out.push(Pending {
                        path: path.clone(),
                        contrib: template.with(Kind::Present),
                    });
                    let template = &template.inside();
                    let def = types.structure(*s);
                    for (i, (field, val)) in def.fields.iter().zip(&v.fields).enumerate() {
                        if !template.complete && !v.sets(i) {
                            continue;
                        }
                        let sub = inside(&path, Seg::Field(u32::try_from(i).unwrap_or(u32::MAX)));
                        let part = template.parts.as_ref().map(|_| template.part(&field.name));
                        let template = part.as_ref().unwrap_or(template);
                        self.split(sub, field.ty, val.clone(), template, out);
                    }
                }
                (Val::Map(m), Type::Map(_, value_ty)) => {
                    out.push(Pending {
                        path: path.clone(),
                        contrib: template.with(Kind::Present),
                    });
                    let template = &template.inside();
                    for (key, val) in &m.entries {
                        let text = key.text(types);
                        let part = template.parts.as_ref().map(|_| template.part(&text));
                        let template = part.as_ref().unwrap_or(template);
                        let sub = inside(&path, Seg::Key(text.into()));
                        self.split(sub, *value_ty, val.clone(), template, out);
                    }
                }
                (Val::Unknown, shape) => {
                    let splits = match shape {
                        Type::Struct(_) | Type::Map(..) => true,
                        Type::Sum(s) => !types.sum(*s).is_nullary(),
                        _ => false,
                    };
                    let kind = if option.is_some() || splits {
                        Kind::Unknown
                    } else {
                        Kind::Value(value)
                    };
                    out.push(Pending {
                        path,
                        contrib: template.with(kind),
                    });
                }
                _ => out.push(Pending {
                    path,
                    contrib: template.with(Kind::Value(value)),
                }),
            }
        })
    }

    /// Adds the unchecked contribution of a statement that writes an opaque
    /// field. In a validation nothing is known of the statement but that it
    /// contributes inside the field, where it may set or delete anything. It
    /// then counts as a removal, which conflicts with no whole value.
    fn opaque_contribution(
        &self,
        body: &Body,
        opaque: &OpaqueFact,
        span: Span,
        out: &mut Vec<Pending>,
    ) {
        let mut path = body.base.clone();
        path.extend(opaque.steps.iter().map(|step| match step {
            Step::Field(i) => Seg::Field(u32::try_from(*i).unwrap_or(u32::MAX)),
            Step::Key(k) => Seg::Key(k.as_str().into()),
        }));
        let prio = Prio::from(opaque.priority);
        let kind = if self.validation.is_some() {
            out.push(Pending {
                path: path.clone(),
                contrib: body.contrib(prio, Kind::Possible(Possible::Anything), span),
            });
            Kind::Remove(Removal::Value(Val::Unknown))
        } else {
            Kind::Unchecked(Rc::new(Unchecked {
                read: opaque.read.clone(),
                whole: false,
            }))
        };
        out.push(Pending {
            path,
            contrib: body.contrib(prio, kind, span),
        });
    }

    /// Returns the text of a key: an identifier, or the value of a string,
    /// interpolated if it must be. Returns `None` when it is unknown.
    pub(crate) fn key_text(&mut self, cx: &Cx<'_>, key: Key<'c>) -> R<Option<String>> {
        match key {
            Key::Name(token) => Ok(Some(token.text().to_owned())),
            Key::Str(string) => self.string_text(cx, string),
        }
    }

    /// Returns the name of a field that a struct literal or a record update
    /// sets, which is never computed from a value.
    pub(crate) fn static_name(&mut self, cx: &Cx<'_>, key: Key<'c>) -> R<String> {
        self.key_text(cx, key)?
            .ok_or_else(|| self.bug(cx.file, key.span(), "a field name is unknown"))
    }

    /// Runs `bodies`, the bodies of a statement that depends on an unknown
    /// value, as code that an evaluation may or may not run. Their
    /// contributions are possible ones.
    ///
    /// # Errors
    ///
    /// Stops only at a limit. Every other error ends the bodies, because an
    /// evaluation that runs them fails, and is not reported.
    fn possibly(
        &mut self,
        body: &mut Body,
        out: &mut Vec<Pending>,
        bodies: impl FnOnce(&mut Self, &mut Body, &mut Vec<Pending>) -> R<()>,
    ) -> R<()> {
        let env = body.env.clone();
        let errors = self.tables.errors.len();
        let start = out.len();
        let outer = self.set_possible(true);
        let result = bodies(self, body, out);
        self.set_possible(outer);
        body.env = env;
        if let Err(stop) = result {
            self.tables.errors.truncate(errors);
            if matches!(&stop, Stop::Stop(stop) if stop.diagnostic.is_limit()) {
                return Err(stop);
            }
        }
        if !outer {
            for pending in &mut out[start..] {
                pending.make_possible();
            }
        }
        Ok(())
    }

    /// Records that the statement at `span` of `body` may contribute
    /// anything under the path of the body, and may include any body.
    fn anything(&mut self, body: &Body, span: Span, out: &mut Vec<Pending>) {
        self.include_possibly();
        out.push(Pending {
            path: body.base.clone(),
            contrib: body.contrib(Prio::Exact, Kind::Possible(Possible::Anything), span),
        });
    }

    /// Adds the contributions of a part that an evaluation may or may not
    /// include into `body`.
    fn possible_part(&mut self, body: &Body, part: &PartVal, out: &mut Vec<Pending>) {
        self.include_possibly();
        out.extend(part.contributions.iter().map(|pending| {
            let contrib = &pending.contrib;
            let possible = Possible::of(&contrib.kind, contrib.prio);
            Pending {
                path: body.base.iter().chain(&pending.path).cloned().collect(),
                contrib: contrib.with(Kind::Possible(possible)),
            }
        }));
    }

    fn block(&mut self, body: &mut Body, block: ast::Block<'c>, out: &mut Vec<Pending>) -> R<()> {
        let node = block.syntax();
        let fact = match self.fact(body.unit, node.index()) {
            Fact::Block(fact) => fact,
            Fact::Opaque(opaque) => {
                self.include_possibly();
                self.opaque_contribution(body, opaque, node.span(), out);
                return Ok(());
            }
            _ => return Err(self.bug(body.file, node.span(), "a block has no facts")),
        };
        let label = match (fact.rule, &fact.label, block.label()) {
            (BlockRule::Clause, Some(LabelFact::Static(text)), _) => {
                Some(Seg::Key(text.as_str().into()))
            }
            (BlockRule::Clause, _, Some(key)) => match self.key_text(&body.cx(), key)? {
                Some(text) => Some(Seg::Key(text.into())),
                None => {
                    return self.possibly(body, out, |eval, body, out| {
                        eval.block_body(body, block, fact, Some(Seg::Any), out)
                    });
                }
            },
            _ => None,
        };
        if let Some(Seg::Key(text)) = &label {
            let at = SourceSpan {
                file: body.file,
                span: node.span(),
            };
            self.allocate(text.len() as u64, at)?;
        }
        self.block_body(body, block, fact, label, out)
    }

    /// Contributes the attribute that a block maps to, and the statements of
    /// the block, where `label` is the key that the block names.
    fn block_body(
        &mut self,
        body: &mut Body,
        block: ast::Block<'c>,
        fact: &BlockFact,
        label: Option<Seg>,
        out: &mut Vec<Pending>,
    ) -> R<()> {
        let field = Seg::Field(u32::try_from(fact.field).unwrap_or(u32::MAX));
        let span = block.syntax().span();
        let mut path = body.base.clone();
        path.push(field);
        match fact.rule {
            BlockRule::Clause => {
                let Some(label) = label else {
                    return Err(self.bug(body.file, span, "a block has no label"));
                };
                path.push(label);
                out.push(Pending {
                    path: path.clone(),
                    contrib: body.contrib(Prio::Plain, Kind::Present, span),
                });
            }
            BlockRule::Field | BlockRule::MapField => out.push(Pending {
                path: path.clone(),
                contrib: body.contrib(Prio::Plain, Kind::Present, span),
            }),
            BlockRule::Tagged => {
                let Target::Variant { variant, .. } = fact.target else {
                    return Err(self.bug(body.file, span, "a tagged block has no variant"));
                };
                let variant = u32::try_from(variant).unwrap_or(u32::MAX);
                out.push(Pending {
                    path: path.clone(),
                    contrib: body.contrib(Prio::Plain, Kind::Select(variant), span),
                });
                path.push(Seg::Variant(variant));
            }
        }
        let Some(inner) = block.body() else {
            return Ok(());
        };
        let around = body.frames.iter().cloned();
        let frames = around.chain([path.as_slice().into()]).collect();
        let frames = std::mem::replace(&mut body.frames, frames);
        let base = std::mem::replace(&mut body.base, path);
        let result = self.statements(body, inner.statements(), out);
        body.frames = frames;
        body.base = base;
        result
    }

    fn include(
        &mut self,
        body: &mut Body,
        include: ast::Include<'c>,
        out: &mut Vec<Pending>,
    ) -> R<()> {
        grow(|| {
            let node = include.syntax();
            let site = SourceSpan {
                file: body.file,
                span: node.span(),
            };
            let mut chain = body.via.as_deref().cloned().unwrap_or_default();
            match self.fact(body.unit, node.index()) {
                Fact::Include(IncludeFact::File(unit)) => {
                    let unit = *unit;
                    let id = PartId::File(self.unit_file(unit));
                    if self.is_possible() {
                        self.include_possibly();
                        if self.is_included(&body.base, id) {
                            return Ok(());
                        }
                        return self.part_file(unit, body.base.clone(), None, None, out);
                    }
                    chain.insert(0, site);
                    let via = Some(Rc::new(chain));
                    let Some(frame) = self.tables.parts.last_mut() else {
                        let part = self.tables.bodies.part(&body.base, id);
                        if let Some(from) = body.body {
                            self.tables.bodies.include(from, part);
                        }
                        if !self.first_include(&body.base, id) {
                            return Ok(());
                        }
                        return self.part_file(unit, body.base.clone(), via, Some(part), out);
                    };
                    let index = frame.nested.len();
                    frame.nested.push(Nested {
                        base: body.base.clone(),
                        part: id,
                        parent: frame.open.last().copied(),
                        range: out.len()..out.len(),
                    });
                    frame.open.push(index);
                    self.part_file(unit, body.base.clone(), via, None, out)?;
                    if let Some(frame) = self.tables.parts.last_mut() {
                        frame.open.pop();
                        if let Some(nested) = frame.nested.get_mut(index) {
                            nested.range.end = out.len();
                        }
                    }
                    Ok(())
                }
                Fact::Include(IncludeFact::Value) => {
                    let Some(value) = include.value() else {
                        return Ok(());
                    };
                    let part = match self.passing_unit(&body.cx(), value)? {
                        Val::Part(part) => part,
                        Val::Unknown => {
                            self.anything(body, node.span(), out);
                            return Ok(());
                        }
                        _ => {
                            return Err(self.bug(
                                body.file,
                                node.span(),
                                "an included value is not a part",
                            ));
                        }
                    };
                    let size = u64::try_from(part.contributions.len() + part.nested.len())
                        .unwrap_or(u64::MAX);
                    self.charge(size, site)?;
                    if self.is_possible() {
                        if self.is_included(&body.base, PartId::Value(part.id)) {
                            self.include_possibly();
                        } else {
                            self.possible_part(body, &part, out);
                        }
                        return Ok(());
                    }
                    let (keep, owners) = match self.tables.parts.last_mut() {
                        Some(frame) => {
                            let own = frame.nested.len();
                            let start = out.len();
                            frame.nested.push(Nested {
                                base: body.base.clone(),
                                part: PartId::Value(part.id),
                                parent: frame.open.last().copied(),
                                range: start..start + part.contributions.len(),
                            });
                            frame.nested.extend(part.nested.iter().map(|n| {
                                let mut base = body.base.clone();
                                base.extend(n.base.iter().cloned());
                                Nested {
                                    base,
                                    part: n.part,
                                    parent: Some(n.parent.map_or(own, |p| p + own + 1)),
                                    range: start + n.range.start..start + n.range.end,
                                }
                            }));
                            (vec![true; part.contributions.len()], Vec::new())
                        }
                        None => {
                            let own = self.tables.bodies.part(&body.base, PartId::Value(part.id));
                            if let Some(from) = body.body {
                                self.tables.bodies.include(from, own);
                            }
                            if self.repeats_unknown(&body.base, PartId::Value(part.id)) {
                                self.possible_part(body, &part, out);
                                return Ok(());
                            }
                            if !self.first_include(&body.base, PartId::Value(part.id)) {
                                return Ok(());
                            }
                            let nested = match self.validation {
                                Some(_) => part.nested.as_slice(),
                                None => &[],
                            };
                            for nested in nested {
                                let mut full = body.base.clone();
                                full.extend(nested.base.iter().cloned());
                                if self.repeats_unknown(&full, nested.part) {
                                    self.possible_part(body, &part, out);
                                    return Ok(());
                                }
                            }
                            self.unseen(&body.base, &part, own)
                        }
                    };
                    chain.insert(0, site);
                    for (i, pending) in part.contributions.iter().enumerate() {
                        if !keep.get(i).copied().unwrap_or(true) {
                            continue;
                        }
                        let mut pending = self.relocate(&body.base, pending, &chain);
                        if let Some(&owner) = owners.get(i) {
                            pending.contrib.body = Some(owner);
                        }
                        out.push(pending);
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        })
    }

    /// Returns whether every evaluation includes the part `id` into the block
    /// at `base` of the root before the current statement, so that including
    /// it again adds nothing.
    fn is_included(&self, base: &[Seg], id: PartId) -> bool {
        self.tables.parts.is_empty()
            && !self.captured_unknown(id)
            && self.tables.included.contains(&(base.to_vec(), id))
    }

    /// Records that the part `id` is included into the block at `base` of
    /// the root, and returns whether it was not included there before.
    fn first_include(&mut self, base: &[Seg], id: PartId) -> bool {
        self.tables.included.insert((base.to_vec(), id))
    }

    /// Records the parts included into `part`, which is included into the
    /// block at `base` of the root as the body `own`, and the bodies that
    /// include them. Returns which of its contributions come from parts not
    /// included into their blocks before, and the body of each
    /// contribution.
    fn unseen(&mut self, base: &[Seg], part: &PartVal, own: u32) -> (Vec<bool>, Vec<u32>) {
        let mut keep = vec![true; part.contributions.len()];
        let mut owners = vec![own; part.contributions.len()];
        let mut skipped = vec![false; part.nested.len()];
        let mut bodies = Vec::with_capacity(part.nested.len());
        for (i, nested) in part.nested.iter().enumerate() {
            let mut full = base.to_vec();
            full.extend(nested.base.iter().cloned());
            let id = self.tables.bodies.part(&full, nested.part);
            let parent = nested.parent.and_then(|p| bodies.get(p).copied());
            self.tables.bodies.include(parent.unwrap_or(own), id);
            bodies.push(id);
            if let Some(range) = owners.get_mut(nested.range.clone()) {
                range.fill(id);
            }
            if nested
                .parent
                .is_some_and(|p| skipped.get(p).copied().unwrap_or(false))
            {
                skipped[i] = true;
                continue;
            }
            if !self.first_include(&full, nested.part) {
                skipped[i] = true;
                if let Some(range) = keep.get_mut(nested.range.clone()) {
                    range.fill(false);
                }
            }
        }
        (keep, owners)
    }

    /// Returns a contribution of a part, included into the block at `base`
    /// by the `include` statements of `chain`, innermost first.
    fn relocate(&self, base: &[Seg], pending: &Pending, chain: &[SourceSpan]) -> Pending {
        let mut path = base.to_vec();
        path.extend(pending.path.iter().cloned());
        let mut contrib = pending.contrib.clone();
        let mut inner = contrib.via.as_deref().cloned().unwrap_or_default();
        inner.extend(chain.iter().copied());
        contrib.via = Some(Rc::new(inner));
        let deferred = match &contrib.kind {
            Kind::Deferred(d) => Some((d, false)),
            Kind::Remove(Removal::Deferred(d)) => Some((d, true)),
            _ => None,
        };
        if let Some((d, removal)) = deferred {
            let frames = d
                .frames
                .iter()
                .map(|f| {
                    let mut full = base.to_vec();
                    full.extend(f.iter().cloned());
                    full.into()
                })
                .collect();
            let deferred = Rc::new(Deferred {
                form: d.form,
                unit: d.unit,
                node: d.node,
                env: d.env.clone(),
                frames,
                ty: d.ty,
                reads: d.reads.clone(),
            });
            contrib.kind = if removal {
                Kind::Remove(Removal::Deferred(deferred))
            } else {
                Kind::Deferred(deferred)
            };
        }
        Pending { path, contrib }
    }

    fn if_statement(
        &mut self,
        body: &mut Body,
        branch: ast::IfStmt<'c>,
        out: &mut Vec<Pending>,
    ) -> R<()> {
        let Some(condition) = branch.condition() else {
            return Ok(());
        };
        let cx = body.cx();
        let value = self.statement_unit(&cx, condition)?;
        match self.known_truth(&cx, condition, &value)? {
            Some(taken) => self.branch(body, branch, taken, out),
            None => {
                self.possibly(body, out, |eval, body, out| {
                    eval.branch(body, branch, true, out)
                })?;
                self.possibly(body, out, |eval, body, out| {
                    eval.branch(body, branch, false, out)
                })
            }
        }
    }

    /// Runs the branch of an `if` statement that its condition selects.
    fn branch(
        &mut self,
        body: &mut Body,
        branch: ast::IfStmt<'c>,
        taken: bool,
        out: &mut Vec<Pending>,
    ) -> R<()> {
        if taken {
            return match branch.then_body() {
                Some(inner) => self.statements(body, inner.statements(), out),
                None => Ok(()),
            };
        }
        match branch.else_branch() {
            Some(ast::ElseBranch::Body(inner)) => self.statements(body, inner.statements(), out),
            Some(ast::ElseBranch::If(nested)) => grow(|| self.if_statement(body, nested, out)),
            None => Ok(()),
        }
    }

    /// Evaluates a `part { }` body into a part value.
    pub(crate) fn part(&mut self, cx: &Cx<'_>, part: ast::PartExpr<'c>) -> R<Val> {
        let mut body = Body {
            unit: cx.unit,
            file: cx.file,
            base: Vec::new(),
            frames: Blocks::from([Rc::default()]),
            env: cx.env.clone(),
            via: None,
            body: None,
            defer_values: false,
        };
        let mut out = Vec::new();
        self.tables.parts.push(PartFrame::default());
        let result = match part.body() {
            Some(inner) => self.statements(&mut body, inner.statements(), &mut out),
            None => Ok(()),
        };
        let frame = self.tables.parts.pop().unwrap_or_default();
        result?;
        let left = Rc::clone(self.tables.key_steps.get_or_insert_default());
        let key = PartKey {
            unit: cx.unit,
            node: part.syntax().index(),
            env: cx.env.clone(),
            left: left.clone(),
        };
        let next = u32::try_from(self.tables.part_ids.len()).unwrap_or(u32::MAX);
        // One step past the limit, so that a walk that ends early is an error.
        let steps = (self.limits.steps.saturating_sub(self.steps)).saturating_add(1);
        left.set(steps);
        let id = *self.tables.part_ids.entry(key).or_insert(next);
        self.charge(steps - left.get(), cx.at(part.syntax().span()))?;
        let holds = cx.env.holds().min(Holds::Captured);
        if let Some(validation) = &mut self.validation {
            validation.part(id, (cx.unit, part.syntax().index()), holds);
        }
        Ok(Val::Part(Rc::new(PartVal {
            id,
            contributions: out,
            nested: frame.nested,
            holds,
        })))
    }

    /// Evaluates a read-free default fragment once, retaining its written parts.
    pub(crate) fn default_fragment(&mut self, unit: UnitId, node: usize) -> R<DefaultFragment> {
        let key = (unit, node);
        if let Some(found) = self.tables.caches.defaults.get(&key) {
            self.record.reuse_fragment(key, &found.record);
            return Ok(found.clone());
        }
        self.record.push_scope();
        let evaluated = (|| {
            let e = self.expr_at(unit, node)?;
            let cx = Cx {
                unit,
                file: self.unit_file(unit),
                env: Env::default(),
                frames: &[],
            };
            self.keep(|eval| eval.written(&cx, e))
        })();
        let record = self.record.pop_scope();
        let (value, parts) = evaluated?;
        self.record.first_fragment(key);
        let fragment = DefaultFragment {
            value,
            parts,
            record,
        };
        self.tables.caches.defaults.insert(key, fragment.clone());
        Ok(fragment)
    }

    /// Evaluates a deferred contribution with the blocks it reads, and
    /// returns its contributions relative to its attribute.
    pub(crate) fn evaluate_deferred(
        &mut self,
        deferred: &Deferred,
        frames: &[Frame],
        template: &Contrib,
    ) -> R<Vec<Pending>> {
        let file = self.unit_file(deferred.unit);
        let e = self.expr_at(deferred.unit, deferred.node)?;
        if deferred.form == DeferredForm::MapLiteral {
            let Expr::Map(map) = e else {
                return Err(self.bug(
                    file,
                    template.span,
                    "a suspended map literal has a non-map shape",
                ));
            };
            let body = Body {
                unit: deferred.unit,
                file,
                base: Vec::new(),
                frames: deferred.frames.clone(),
                env: deferred.env.clone(),
                via: template.via.clone(),
                body: template.body,
                defer_values: true,
            };
            let mut out = Vec::new();
            self.contribute_map(&body, Vec::new(), map, template, &mut out, true)?;
            return Ok(out);
        }
        let cx = Cx {
            unit: deferred.unit,
            file,
            env: deferred.env.clone(),
            frames,
        };
        let mut out = Vec::new();
        let (value, parts) = if template.prio == Prio::Declared && deferred.reads.is_empty() {
            let fragment = self.default_fragment(deferred.unit, deferred.node)?;
            (fragment.value, fragment.parts)
        } else {
            self.written(&cx, e)?
        };
        let template = Contrib {
            parts,
            complete: deferred.is_late(),
            ..template.clone()
        };
        self.decompose(Vec::new(), deferred.ty, value, &template, &mut out)?;
        Ok(out)
    }
}

/// How large the contributions are that a value splits into.
#[derive(Clone, Copy)]
pub(super) struct SplitSize {
    /// The number of parts that the split visits.
    parts: u64,
    /// The number of contributions it makes.
    contribs: u64,
    /// The bytes of their paths below the path of the value.
    paths: u64,
}

impl SplitSize {
    /// The bytes that a contribution takes with its place in the merge,
    /// beside its path. It took 450 to 900.
    const CONTRIB: u64 = 768;

    /// The size of a value without attributes inside it.
    pub(super) const ONE: Self = Self {
        parts: 1,
        contribs: 1,
        paths: 0,
    };

    /// The bytes that a step of a path takes in each contribution.
    const STEP: u64 = 24;

    /// Adds the size of a part under a key of `key` bytes.
    fn add(&mut self, key: u64, part: SplitSize) {
        self.parts = self.parts.saturating_add(part.parts);
        self.contribs = self.contribs.saturating_add(part.contribs);
        self.paths = self
            .paths
            .saturating_add(key)
            .saturating_add(part.paths)
            .saturating_add(part.contribs.saturating_mul(Self::STEP));
    }

    /// Returns the bytes that `value_bytes` counts for the split of a value
    /// whose path has `depth` steps.
    pub(super) fn bytes(self, depth: usize) -> u64 {
        let outside = Self::STEP.saturating_mul(depth as u64);
        self.contribs
            .saturating_mul(Self::CONTRIB.saturating_add(outside))
            .saturating_add(self.paths)
    }
}

/// Returns `path` with `seg` after it, in a buffer that holds no more, because
/// a split makes one for each part.
fn inside(path: &[Seg], seg: Seg) -> Vec<Seg> {
    let mut sub = Vec::with_capacity(path.len() + 1);
    sub.extend_from_slice(path);
    sub.push(seg);
    sub
}

/// Returns the elements of a collection: the values of a list or set, or
/// the keys and values of a map. With `indexed`, the elements of a list or
/// set come with their position, from 0. The elements are shared with the
/// collection, not copied.
pub(crate) fn elements(
    source: &Val,
    indexed: bool,
) -> impl Iterator<Item = (Option<Val>, Option<Val>)> + '_ {
    let (items, entries): (&[Val], &[(Val, Val)]) = match source {
        Val::List(s) | Val::Set(s) => (&s.items, &[]),
        Val::Map(m) => (&[], &m.entries),
        _ => (&[], &[]),
    };
    let items = items.iter().enumerate().map(move |(i, v)| {
        let position = i64::try_from(i).unwrap_or(i64::MAX);
        match indexed {
            true => (Some(Val::Int(position)), Some(v.clone())),
            false => (Some(v.clone()), None),
        }
    });
    let entries = entries
        .iter()
        .map(|(k, v)| (Some(k.clone()), Some(v.clone())));
    items.chain(entries)
}
