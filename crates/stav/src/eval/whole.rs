//! Struct and map literals that stay in one piece in the merge.
//!
//! A literal contributes to every attribute inside it. For most of these
//! attributes it is the only contribution, so a literal of plain values enters
//! the merge as one contribution, a [`Whole`], which already holds its final
//! value. When something else contributes at or inside its attribute, the
//! literal is split into the contributions of its parts, one level at a time.
//!
//! This second way to merge a literal is there for speed only. It makes a
//! large table of settings several times faster. The value, the places that
//! wrote it, and the steps and bytes charged are those of the split literal.
//! An evaluation that fails runs once more with every literal split, so the
//! errors are those of the split literals too.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use super::body::{Blocks, Body, Contrib, Kind, Pending, Prio, SplitSize};
use super::env::Env;
use super::expr::Cx;
use super::merge::{NodeId, SpanBuilder, SpanNode, SpanTree};
use super::val::{MapVal, Seq, StructVal, Val};
use super::{Eval, R, collection_bytes};
use crate::ast::{self, Expr, Key, LiteralKind, StrPart};
use crate::check::FileId;
use crate::check::model::{ExprFact, Fact, Meaning, UnitId};
use crate::check::types::{StructId, Type, TypeId};
use crate::diagnostic::FileDiagnostic;
use crate::lexer::{parse_float, parse_int};
use crate::span::{SourceSpan, Span};
use crate::value::{AttrPath, Value};

/// How deep the literals nest that stay whole. A split of deeper ones is rare
/// and needs a stack that grows.
const LEVELS: usize = 12;

/// The most fields of a struct whose literals stay whole.
const FIELDS: usize = 64;

/// A literal as one contribution.
#[derive(Debug)]
pub(crate) struct Whole {
    unit: UnitId,
    /// The node of the literal.
    node: usize,
    /// The type of the attribute.
    ty: TypeId,
    /// The final value, with the declared defaults of the fields that the
    /// literal leaves out.
    value: Val,
    /// What merging the split literal charges after its evaluation.
    merging: Cost,
    /// The declared defaults that fill fields, by struct and field.
    defaults: Vec<(StructId, usize)>,
    /// How many attributes of a refined type are `none`.
    nones: u64,
    /// Shared with the spans of the result.
    rows: Arc<Rows>,
}

/// Steps and bytes that are counted before they are charged.
#[derive(Debug, Clone, Copy, Default)]
struct Cost {
    steps: u64,
    bytes: u64,
}

impl Cost {
    fn add(&mut self, steps: u64, bytes: u64) {
        self.steps = self.steps.saturating_add(steps);
        self.bytes = self.bytes.saturating_add(bytes);
    }

    /// Adds what a collection of `len` elements costs.
    fn collection(&mut self, len: usize) {
        let len = len as u64;
        self.add(len.saturating_add(len / 4), collection_bytes(len));
    }

    /// Adds what reading or writing a text of `len` bytes costs.
    fn text(&mut self, len: usize) {
        self.steps = self.steps.saturating_add(len as u64 / 64);
    }
}

/// Where the parts of a literal were written. The parts of each struct, map
/// and list lie next to each other, in the order of its value.
#[derive(Debug, Clone, Default)]
struct Rows {
    list: Vec<Row>,
    /// Where the parts of the literal itself start.
    top: u32,
}

/// Where one part of a literal was written, and where the parts inside it
/// start.
#[derive(Debug, Clone, Copy)]
struct Row {
    start: u32,
    end: u32,
    inside: u32,
}

impl Row {
    /// A field that the literal leaves out.
    const UNSET: Row = Row {
        start: u32::MAX,
        end: 0,
        inside: 0,
    };

    fn new(span: Span, inside: u32) -> Option<Self> {
        Some(Self {
            start: u32::try_from(span.start).ok()?,
            end: u32::try_from(span.end).ok()?,
            inside,
        })
    }

    fn span(self) -> Option<Span> {
        (self.start != u32::MAX).then_some(Span {
            start: self.start as usize,
            end: self.end as usize,
        })
    }
}

/// What a literal of a type may hold and stay whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// Numbers, booleans, strings and variants of sums without payload.
    Scalar,
    /// Lists of [`Form::Scalar`].
    List,
    Struct(StructId),
    Map(TypeId),
    /// Anything else, which is always split.
    Other,
}

/// How literals of a struct stay whole.
#[derive(Debug)]
struct Plan<'c> {
    fields: Vec<Planned<'c>>,
}

#[derive(Debug)]
struct Planned<'c> {
    name: &'c str,
    ty: TypeId,
    form: Form,
    optional: bool,
    refined: bool,
    default: Fallback,
}

/// What fills a field that a literal leaves out.
#[derive(Debug)]
enum Fallback {
    /// Nothing, so the field is `none` or missing.
    Nothing,
    /// A declared `none`.
    None(SourceSpan),
    /// A declared map without entries.
    Empty(SourceSpan),
    /// A declared scalar or list, with the places of its elements.
    Value(SourceSpan, (UnitId, usize), Val, Vec<Span>),
    /// A declared default that only a split literal can take.
    Split(SourceSpan),
}

impl Fallback {
    fn at(&self) -> Option<SourceSpan> {
        match self {
            Self::Nothing => None,
            Self::None(at) | Self::Empty(at) | Self::Value(at, ..) | Self::Split(at) => Some(*at),
        }
    }
}

/// What the literals of an evaluation that stay whole share.
#[derive(Debug, Default)]
pub(crate) struct Wholes<'c> {
    /// Whether no literal may stay whole.
    pub(crate) disabled: bool,
    /// Whether any literal stayed whole.
    pub(crate) used: bool,
    /// The literal that is being split.
    split: Option<(UnitId, usize)>,
    plans: BTreeMap<StructId, Option<Rc<Plan<'c>>>>,
}

/// A literal that is being read.
struct Draft {
    /// What the evaluation of the split literal charges.
    evaluation: Cost,
    merging: Cost,
    defaults: Vec<(StructId, usize)>,
    nones: u64,
    rows: Vec<Row>,
}

/// Returns whether `contrib` leaves the literals at and inside its attribute
/// whole. Any other contribution may replace a part of them, or all.
fn leaves_whole(contrib: &Contrib) -> bool {
    match contrib.kind {
        Kind::Present | Kind::Whole(_) | Kind::Select(_) | Kind::Spent => {
            contrib.prio != Prio::Exact
        }
        Kind::Value(Val::None) => contrib.prio == Prio::Declared,
        _ => false,
    }
}

impl<'c> Eval<'c> {
    /// Returns the literal `e` of the type `ty` as one contribution to the
    /// attribute at a path of `depth` steps. Returns `None` for one that has
    /// to be split.
    pub(crate) fn whole(
        &mut self,
        body: &Body,
        depth: usize,
        ty: TypeId,
        e: Expr<'c>,
        template: &Contrib,
    ) -> Option<Kind> {
        let node = e.syntax().index();
        if self.wholes.disabled
            || self.wholes.split == Some((body.unit, node))
            || self.validation.is_some()
            || self.tables.merge.graph_only
            || body.defer_values
            || !self.tables.parts.is_empty()
            || template.complete
            || matches!(template.prio, Prio::Exact | Prio::Declared)
            || depth + LEVELS + 4 > self.depth as usize
            || self.nesting as usize + LEVELS + 4 > self.depth as usize
        {
            return None;
        }
        let form = self.form(ty);
        let mut draft = Draft {
            evaluation: Cost::default(),
            merging: Cost::default(),
            defaults: Vec::new(),
            nones: 0,
            rows: Vec::new(),
        };
        let cx = body.cx();
        let (value, top) = self.draft(&cx, form, e, depth, 0, &mut draft)?;
        let Draft {
            evaluation,
            merging,
            mut defaults,
            nones,
            rows: list,
        } = draft;
        let steps = self.steps.checked_add(evaluation.steps)?;
        let bytes = self.bytes.checked_add(evaluation.bytes)?;
        if steps > self.limits.steps || bytes > self.limits.value_bytes {
            return None;
        }
        (self.steps, self.bytes) = (steps, bytes);
        defaults.sort_unstable();
        defaults.dedup();
        self.wholes.used = true;
        Some(Kind::Whole(Rc::new(Whole {
            unit: body.unit,
            node,
            ty,
            value,
            merging,
            defaults,
            nones,
            rows: Arc::new(Rows { list, top }),
        })))
    }

    fn form(&self, ty: TypeId) -> Form {
        let types = &self.c.types;
        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        let scalar = |ty: TypeId| match types.get(types.peel(ty)) {
            Type::Bool | Type::Int | Type::Float | Type::Str => true,
            Type::Sum(sum) => types.sum(*sum).is_nullary(),
            _ => false,
        };
        match types.get(inner) {
            Type::Struct(s) => Form::Struct(*s),
            Type::Map(key, value) if *types.get(types.peel(*key)) == Type::Str => Form::Map(*value),
            Type::List(item) if scalar(*item) => Form::List,
            _ if scalar(inner) => Form::Scalar,
            _ => Form::Other,
        }
    }

    /// Returns how literals of the struct `s` stay whole, or `None` when they
    /// are always split.
    fn plan(&mut self, s: StructId) -> Option<Rc<Plan<'c>>> {
        if let Some(plan) = self.wholes.plans.get(&s) {
            return plan.clone();
        }
        let plan = self.new_plan(s).map(Rc::new);
        self.wholes.plans.insert(s, plan.clone());
        plan
    }

    fn new_plan(&mut self, s: StructId) -> Option<Plan<'c>> {
        let c = self.c;
        let def = c.types.structure(s);
        if !def.filled
            || !def.checks.is_empty()
            || def.fields.is_empty()
            || def.fields.len() > FIELDS
            || def.fields.iter().any(|field| field.opaque || field.hidden)
        {
            return None;
        }
        let unit = self.file_unit(def.file)?;
        let mut fields = Vec::with_capacity(def.fields.len());
        for field in &def.fields {
            let form = self.form(field.ty);
            let default = match field.default {
                Some(node) => self.fallback(unit, def.file, node, form)?,
                None => Fallback::Nothing,
            };
            fields.push(Planned {
                name: &field.name,
                ty: field.ty,
                form,
                optional: c.types.unwrap_option(field.ty).is_some(),
                refined: self.is_refined(field.ty),
                default,
            });
        }
        Some(Plan { fields })
    }

    /// Returns what the declared default `node` gives a field, or `None` when
    /// it reads `self`.
    fn fallback(
        &mut self,
        unit: UnitId,
        file: FileId,
        node: usize,
        form: Form,
    ) -> Option<Fallback> {
        let e = self.expr_at(unit, node).ok()?;
        let at = SourceSpan {
            file,
            span: e.syntax().span(),
        };
        let Fact::Expr(ExprFact { reads, .. }) = self.fact(unit, node) else {
            return None;
        };
        if !reads.is_empty() {
            return None;
        }
        match e {
            Expr::Literal(literal) if literal.kind() == Some(LiteralKind::None) => {
                return Some(Fallback::None(at));
            }
            Expr::Map(map) if matches!(form, Form::Map(_)) && map.entries().next().is_none() => {
                return Some(Fallback::Empty(at));
            }
            _ => {}
        }
        let cx = Cx {
            unit,
            file,
            env: Env::default(),
            frames: &[],
        };
        let mut cost = Cost::default();
        let mut rows = Vec::new();
        let value = self.simple(&cx, form, e, &mut cost, &mut rows);
        Some(match value {
            Some((value, _)) => {
                let elements = rows.into_iter().filter_map(Row::span).collect();
                Fallback::Value(at, (unit, node), value, elements)
            }
            None => Fallback::Split(at),
        })
    }

    /// Reads the literal `e` for an attribute of the form `form` at a path of
    /// `depth` steps, and returns its final value with the place of its rows.
    fn draft(
        &mut self,
        cx: &Cx<'_>,
        form: Form,
        e: Expr<'c>,
        depth: usize,
        level: usize,
        draft: &mut Draft,
    ) -> Option<(Val, u32)> {
        match form {
            Form::Struct(s) if level < LEVELS => self.draft_struct(cx, s, e, depth, level, draft),
            Form::Map(ty) if level < LEVELS => self.draft_map(cx, ty, e, depth, level, draft),
            Form::Scalar | Form::List => {
                let found = self.simple(cx, form, e, &mut draft.evaluation, &mut draft.rows)?;
                let split = SplitSize::ONE.bytes(depth);
                draft.evaluation.add(1, split);
                if let Val::List(list) = &found.0 {
                    draft.merging.add(list.items.len() as u64, 0);
                    draft.merging.collection(list.items.len());
                }
                Some(found)
            }
            _ => None,
        }
    }

    fn draft_struct(
        &mut self,
        cx: &Cx<'_>,
        s: StructId,
        e: Expr<'c>,
        depth: usize,
        level: usize,
        draft: &mut Draft,
    ) -> Option<(Val, u32)> {
        let map = match e {
            Expr::Map(map) => map,
            Expr::StructLit(literal) => literal.fields()?,
            _ => return None,
        };
        let expected = Meaning::Struct(s);
        if !matches!(self.fact(cx.unit, e.syntax().index()), Fact::Expr(f) if f.meaning == expected)
        {
            return None;
        }
        let plan = self.plan(s)?;
        let count = plan.fields.len();
        let mut values = vec![Val::None; count];
        let mut rows = [Row::UNSET; FIELDS];
        let mut next = 0;
        for entry in map.entries() {
            let Key::Name(token) = entry.key()? else {
                return None;
            };
            let name = token.text();
            let index = (next..count)
                .chain(0..next)
                .find(|&i| plan.fields[i].name == name)?;
            next = index + 1;
            let field = &plan.fields[index];
            let e = entry.value()?;
            if rows[index].span().is_some() {
                return None;
            }
            let (value, inside) = if is_none(e) {
                if !field.optional || !matches!(field.default, Fallback::Nothing) {
                    return None;
                }
                draft.evaluation.add(2, SplitSize::ONE.bytes(depth + 1));
                draft.nones += u64::from(field.refined);
                (Val::None, 0)
            } else {
                if matches!(field.form, Form::Struct(_) | Form::Map(_))
                    && matches!(field.default, Fallback::Value(..) | Fallback::Split(_))
                {
                    return None;
                }
                self.draft(cx, field.form, e, depth + 1, level + 1, draft)?
            };
            values[index] = value;
            rows[index] = Row::new(entry.syntax().span(), inside)?;
        }
        for (i, field) in plan.fields.iter().enumerate() {
            if rows[i].span().is_some() {
                continue;
            }
            match &field.default {
                Fallback::Nothing if field.optional => {}
                Fallback::Nothing | Fallback::Split(_) => return None,
                Fallback::None(_) => draft.nones += u64::from(field.refined),
                Fallback::Empty(at) => {
                    draft.merging.collection(0);
                    values[i] = self.final_map(Vec::new(), *at)?;
                }
                Fallback::Value(_, _, value, _) => {
                    draft.defaults.push((s, i));
                    draft.merging.add(1, SplitSize::ONE.bytes(0));
                    if let Val::List(list) = value {
                        draft.merging.add(list.items.len() as u64, 0);
                        draft.merging.collection(list.items.len());
                    }
                    values[i] = value.clone();
                }
            }
        }
        draft.merging.collection(count);
        let at = cx.at(e.syntax().span());
        let (nested, size) = self.extent(&values, self.c.types.struct_text(s), at).ok()?;
        self.check_collection(count, nested, at).ok()?;
        let value = Val::Struct(Rc::new(StructVal {
            id: s,
            decl: self.c.types.structs[s.index()].decl.unwrap_or(s),
            fields: values,
            set: None,
            depth: nested,
            size,
            holds: super::val::Holds::Known,
        }));
        let top = draft.table(&rows[..count])?;
        Some((value, top))
    }

    fn draft_map(
        &mut self,
        cx: &Cx<'_>,
        ty: TypeId,
        e: Expr<'c>,
        depth: usize,
        level: usize,
        draft: &mut Draft,
    ) -> Option<(Val, u32)> {
        let Expr::Map(map) = e else { return None };
        let form = self.form(ty);
        if form == Form::Other {
            return None;
        }
        let mut entries: Vec<(Val, Val, Row)> = Vec::new();
        let mut sorted = true;
        for entry in map.entries() {
            let at = cx.at(entry.syntax().span());
            self.check_cancelled(at).ok()?;
            let key: Rc<str> = match entry.key()? {
                Key::Name(token) => token.text().into(),
                Key::Str(string) => self.plain_text(string)?,
            };
            draft.evaluation.add(0, key.len() as u64);
            draft.evaluation.text(key.len());
            draft.merging.text(key.len());
            let e = entry.value()?;
            if is_none(e) {
                return None;
            }
            let (value, inside) = self.draft(cx, form, e, depth + 1, level + 1, draft)?;
            sorted =
                sorted && !matches!(entries.last(), Some((Val::Str(last), ..)) if **last >= *key);
            entries.push((Val::Str(key), value, Row::new(at.span, inside)?));
        }
        if !sorted {
            entries.sort_by(|a, b| a.0.order(&b.0));
            if entries.windows(2).any(|pair| pair[0].0.equals(&pair[1].0)) {
                return None;
            }
        }
        draft.merging.collection(entries.len());
        let top = u32::try_from(draft.rows.len()).ok()?;
        draft.rows.extend(entries.iter().map(|(_, _, row)| *row));
        let entries = entries.into_iter().map(|(key, value, _)| (key, value));
        let value = self.final_map(entries.collect(), cx.at(e.syntax().span()))?;
        Some((value, top))
    }

    /// Returns the map of the sorted `entries` without charging for it.
    fn final_map(&self, entries: Vec<(Val, Val)>, at: SourceSpan) -> Option<Val> {
        let (depth, size) = self.map_extent(&entries, at).ok()?;
        self.check_collection(entries.len(), depth, at).ok()?;
        Some(Val::Map(Rc::new(MapVal {
            entries,
            depth,
            size,
            holds: super::val::Holds::Known,
        })))
    }

    /// Returns the value of a scalar, or of a list of them, with the place of
    /// the rows of its elements. Returns `None` for an expression that has to
    /// be evaluated.
    fn simple(
        &self,
        cx: &Cx<'_>,
        form: Form,
        e: Expr<'c>,
        cost: &mut Cost,
        rows: &mut Vec<Row>,
    ) -> Option<(Val, u32)> {
        if form == Form::Scalar {
            return Some((self.scalar_literal(cx, e, cost)?, 0));
        }
        let (Form::List, Expr::List(list)) = (form, e) else {
            return None;
        };
        let top = u32::try_from(rows.len()).ok()?;
        let mut items = Vec::new();
        for item in list.items() {
            items.push(self.scalar_literal(cx, item, cost)?);
            rows.push(Row::new(item.syntax().span(), 0)?);
        }
        cost.add(1, 0);
        cost.collection(items.len());
        let at = cx.at(e.syntax().span());
        let (depth, size) = self.extent(&items, 0, at).ok()?;
        self.check_collection(items.len(), depth, at).ok()?;
        let value = Val::List(Rc::new(Seq {
            items,
            depth,
            size,
            holds: super::val::Holds::Known,
        }));
        Some((value, top))
    }

    fn scalar_literal(&self, cx: &Cx<'_>, e: Expr<'c>, cost: &mut Cost) -> Option<Val> {
        let Fact::Expr(fact) = self.fact(cx.unit, e.syntax().index()) else {
            return None;
        };
        cost.add(1, 0);
        match (e, &fact.meaning) {
            (Expr::Literal(literal), Meaning::Plain) => {
                let text = literal.token()?.text();
                Some(match literal.kind()? {
                    LiteralKind::True => Val::Bool(true),
                    LiteralKind::False => Val::Bool(false),
                    LiteralKind::Int if self.c.types.peel(fact.ty) == TypeId::INT => {
                        Val::Int(parse_int(text)?)
                    }
                    LiteralKind::Float => Val::Float(parse_float(text)?),
                    _ => return None,
                })
            }
            (Expr::Str(string), Meaning::Plain) => {
                let text = self.plain_text(string)?;
                cost.add(0, text.len() as u64);
                cost.text(text.len());
                Some(Val::Str(text))
            }
            (Expr::Name(_), Meaning::Variant { sum, variant }) => {
                let decl = self.c.types.sums[sum.index()].decl.unwrap_or(*sum);
                Some(Val::Tag(*sum, decl, u32::try_from(*variant).ok()?))
            }
            _ => None,
        }
    }

    /// Returns the text of a string without interpolation that fits under the
    /// limits.
    fn plain_text(&self, string: ast::Str<'c>) -> Option<Rc<str>> {
        let mut parts = string.parts();
        let first = parts.next();
        let text: Rc<str> = match (first, parts.next()) {
            (None, _) => "".into(),
            (Some(StrPart::Text(token)), None) => token.text().into(),
            _ => string.value()?.into(),
        };
        (text.len() as u64 <= self.limits.string_bytes).then_some(text)
    }

    /// Returns the contributions of the parts of the literal `contrib`, with
    /// paths from its attribute. The first is the one of the attribute itself.
    /// The literals directly inside it can stay whole again.
    pub(crate) fn split_whole(&mut self, contrib: &Contrib) -> R<Vec<Pending>> {
        let Kind::Whole(whole) = &contrib.kind else {
            return Ok(Vec::new());
        };
        let e = self.expr_at(whole.unit, whole.node)?;
        let body = Body {
            unit: whole.unit,
            file: contrib.file,
            base: Vec::new(),
            frames: Blocks::default(),
            env: Env::default(),
            via: None,
            body: None,
            defer_values: false,
        };
        let charged = (self.steps, self.bytes);
        let outer = self.wholes.split.replace((whole.unit, whole.node));
        let mut out = Vec::new();
        let template = contrib.with(Kind::Present);
        let result = self.contribute(&body, Vec::new(), whole.ty, e, &template, &mut out);
        self.wholes.split = outer;
        (self.steps, self.bytes) = charged;
        result.map(|()| out)
    }

    /// Splits the literal at `n`.
    pub(crate) fn open_whole(&mut self, n: NodeId) -> R<()> {
        let Some(id) = self.tables.merge.whole_at(n) else {
            return Ok(());
        };
        let contrib = self.tables.merge.contrib(id).clone();
        let parts = self.split_whole(&contrib)?;
        self.tables.merge.replace_whole(n, id, parts);
        Ok(())
    }

    /// Splits every literal at or inside `n`, and returns whether there was
    /// one.
    pub(crate) fn open_inside(&mut self, n: NodeId) -> R<bool> {
        if !self.tables.merge.has_wholes() {
            return Ok(false);
        }
        let mut found = false;
        let mut stack = vec![n];
        while let Some(n) = stack.pop() {
            if self.tables.merge.whole_at(n).is_some() {
                self.open_whole(n)?;
                found = true;
            }
            stack.extend(self.tables.merge.children(n));
        }
        Ok(found)
    }

    /// Splits the literals at and inside `n` when a contribution at `n` can
    /// replace a part of them, and returns whether there was one.
    pub(crate) fn open_replaced(&mut self, n: NodeId) -> R<bool> {
        if !self.tables.merge.has_wholes() {
            return Ok(false);
        }
        let mut contribs = self.tables.merge.contribs_at(n).iter();
        if contribs.all(|&id| leaves_whole(self.tables.merge.contrib(id))) {
            return Ok(false);
        }
        self.open_inside(n)
    }

    /// Charges for the merge of the literal and returns its value.
    pub(crate) fn finish_whole(&mut self, whole: &Whole, at: SourceSpan) -> R<Val> {
        for &(s, field) in &whole.defaults {
            let key = match self.plan(s) {
                Some(plan) => match &plan.fields[field].default {
                    Fallback::Value(_, key, ..) => *key,
                    _ => continue,
                },
                None => continue,
            };
            self.default_fragment(key.0, key.1)?;
        }
        self.charge(whole.merging.steps, at)?;
        self.hold(whole.merging.bytes, at)?;
        Ok(whole.value.clone())
    }

    /// Checks the refinements of the attributes that the literal gives a
    /// value, and returns the violations.
    pub(crate) fn refine_whole(&mut self, whole: &Whole, at: SourceSpan) -> R<Vec<FileDiagnostic>> {
        self.charge(whole.nones, at)?;
        self.refine_attributes(whole.ty, &whole.value, at)
    }

    /// Adds the names and places that the parts of a whole literal have in
    /// the record of an evaluated value.
    pub(crate) fn whole_places(&self, whole: &Whole, path: AttrPath, contrib: &Contrib) -> Places {
        let mut tables = Tables::default();
        let mut structs = BTreeMap::new();
        let layout = self.layout(whole.ty, &mut tables, &mut structs);
        Places {
            path,
            file: contrib.file,
            prio: contrib.prio,
            through: contrib.via.as_deref().cloned().unwrap_or_default(),
            rows: whole.rows.clone(),
            layout,
            tables,
            built: OnceLock::new(),
        }
    }

    fn layout(
        &self,
        ty: TypeId,
        tables: &mut Tables,
        structs: &mut BTreeMap<StructId, usize>,
    ) -> Layout {
        match self.form(ty) {
            Form::Map(value) => Layout::Map(Box::new(self.layout(value, tables, structs))),
            Form::Struct(s) => {
                if let Some(&index) = structs.get(&s) {
                    return Layout::Struct(index);
                }
                let index = tables.0.len();
                structs.insert(s, index);
                tables.0.push(Vec::new());
                let plan = self.wholes.plans.get(&s).and_then(Option::as_ref);
                let fields = plan.into_iter().flat_map(|plan| &plan.fields);
                let fields = fields.map(|field| FieldPlaces {
                    name: field.name.to_owned(),
                    layout: self.layout(field.ty, tables, structs),
                    default: field.default.at(),
                    elements: match &field.default {
                        Fallback::Value(_, _, _, elements) => elements.clone(),
                        _ => Vec::new(),
                    },
                });
                let fields = fields.collect();
                tables.0[index] = fields;
                Layout::Struct(index)
            }
            _ => Layout::Leaf,
        }
    }
}

impl Draft {
    fn table(&mut self, rows: &[Row]) -> Option<u32> {
        let top = u32::try_from(self.rows.len()).ok()?;
        self.rows.extend_from_slice(rows);
        Some(top)
    }
}

fn is_none(e: Expr<'_>) -> bool {
    matches!(e, Expr::Literal(literal) if literal.kind() == Some(LiteralKind::None))
}

/// Where the parts of a literal that stayed whole were written. The record of
/// a value holds this in place of a node for each part, and makes the nodes
/// when something asks for one of them.
#[derive(Debug, Clone)]
pub(crate) struct Places {
    pub(crate) path: AttrPath,
    pub(crate) file: FileId,
    pub(crate) prio: Prio,
    pub(crate) through: Vec<SourceSpan>,
    rows: Arc<Rows>,
    layout: Layout,
    tables: Tables,
    pub(crate) built: OnceLock<Box<SpanTree>>,
}

/// The fields of the structs inside a literal.
#[derive(Debug, Clone, Default)]
struct Tables(Vec<Vec<FieldPlaces>>);

#[derive(Debug, Clone)]
enum Layout {
    Leaf,
    Map(Box<Layout>),
    /// A struct, by its position in [`Tables`].
    Struct(usize),
}

#[derive(Debug, Clone)]
struct FieldPlaces {
    name: String,
    layout: Layout,
    default: Option<SourceSpan>,
    elements: Vec<Span>,
}

impl Places {
    /// Returns the nodes of the parts of the literal, below a first node that
    /// stands for its attribute, whose value is `value`.
    pub(crate) fn tree(&self, value: Option<&Value>) -> &SpanTree {
        self.built.get_or_init(|| {
            let mut builder = SpanBuilder::default();
            let top = builder.add_node(SpanNode::default());
            if let Some(value) = value {
                self.add_inside(&mut builder, top, &self.layout, self.rows.top, value);
            }
            Box::new(builder.tree)
        })
    }

    /// Adds the nodes of the parts of `value`, whose rows start at `top`, to
    /// the node `slot`. The literals that stay whole nest a few levels only.
    fn add_inside(
        &self,
        builder: &mut SpanBuilder,
        slot: usize,
        layout: &Layout,
        top: u32,
        value: &Value,
    ) {
        let mut children: Vec<(Cow<'_, str>, usize)> = Vec::new();
        let rows = self.rows.list.get(top as usize..).unwrap_or_default();
        match (layout, value) {
            (Layout::Map(layout), Value::Map(entries)) => {
                for ((key, value), row) in entries.iter().zip(rows) {
                    let own = row.span().map(|span| self.own(span));
                    let node = builder.add_placed(own, Some(self.prio));
                    self.add_inside(builder, node, layout, row.inside, value);
                    children.push((key.as_str().into(), node));
                }
            }
            (Layout::Struct(index), Value::Struct { fields, .. }) => {
                let table = &self.tables.0[*index];
                for ((field, (_, value)), row) in table.iter().zip(fields).zip(rows) {
                    let own = row.span().map(|span| self.own(span));
                    let merges = !matches!(field.layout, Layout::Leaf);
                    let wins = own.is_none() || merges;
                    let declared = field.default.map(|at| (at, Prio::Declared, wins, None));
                    let prio = own.map(|_| self.prio);
                    let prio = prio.or(field.default.map(|_| Prio::Declared));
                    let node = builder.add_placed(own.into_iter().chain(declared), prio);
                    match (own, field.default) {
                        (Some(_), _) => {
                            self.add_inside(builder, node, &field.layout, row.inside, value);
                        }
                        (None, Some(at)) => add_elements(
                            builder,
                            node,
                            field.elements.iter().map(|&span| {
                                let at = SourceSpan { span, ..at };
                                (at, Prio::Declared, true, None)
                            }),
                        ),
                        (None, None) => {}
                    }
                    children.push((field.name.as_str().into(), node));
                }
            }
            (Layout::Leaf, Value::List(items)) => {
                let rows = rows.iter().take(items.len());
                let places = rows.filter_map(|row| Some(self.own(row.span()?)));
                return add_elements(builder, slot, places);
            }
            _ => {}
        }
        builder.add_children(slot, &mut children);
    }

    fn own(&self, span: Span) -> Placement<'_> {
        let file = self.file;
        let at = SourceSpan { file, span };
        (at, self.prio, true, Some(&self.through))
    }
}

/// A place that wrote an attribute, its priority, whether it won, and the
/// `include` statements that it came through.
type Placement<'a> = (SourceSpan, Prio, bool, Option<&'a Vec<SourceSpan>>);

/// Adds the nodes of the elements of a list, by their places, to `slot`.
fn add_elements<'a>(
    builder: &mut SpanBuilder,
    slot: usize,
    places: impl Iterator<Item = Placement<'a>>,
) {
    let mut children = Vec::new();
    for (i, place) in places.enumerate() {
        let node = builder.add_placed([place], Some(place.1));
        children.push((i.to_string().into(), node));
    }
    builder.add_children(slot, &mut children);
}

#[cfg(test)]
#[path = "whole_tests.rs"]
mod tests;
