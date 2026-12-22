//! Checks on the final value: refinements, references, and the symbols the
//! host validates.

use std::collections::{BTreeMap, BTreeSet};

use super::builtins::length;
use super::env::Env;
use super::expr::Cx;
use super::merge::{Frame, NodeId, Seg, Selected, SpanTree};
use super::val::{RefVal, Val};
use super::validate::is_limit;
use super::{Eval, R, Stop, grow};
use crate::check::FileId;
use crate::check::model::Fact;
use crate::check::suggest::did_you_mean;
use crate::check::types::{Number, Predicate, RefinementId, StructId, Type, TypeId};
use crate::diagnostic::{Diagnostic, FileDiagnostic};
use crate::span::{SourceSpan, Span};
use crate::value::{AttrPath, Value};

impl<'c> Eval<'c> {
    /// Checks the merged values of the selected attributes, and returns the
    /// value of the root that holds them, in its public form, with the span
    /// index and the symbols they hold. References are checked only when
    /// the root is selected.
    pub(crate) fn finish(
        &mut self,
        found: &[(Selected, Val)],
        paths: &[Vec<Seg>],
    ) -> R<(Value, SpanTree, Vec<Symbol>)> {
        for (selected, _) in found {
            if let Selected::Node(n) = selected {
                self.final_refinements(*n)?;
            }
        }
        let mut symbols = Vec::new();
        if let Some((_, root)) = found
            .iter()
            .find(|(selected, _)| matches!(selected, Selected::Node(NodeId::ROOT)))
        {
            if self.charges_boundary_copies(self.node_type(NodeId::ROOT)) {
                self.charge_copies(root, super::CopyTarget::Output, self.node_at(NodeId::ROOT))?;
            }
            self.check_capabilities(root)?;
            let value = root.to_value(&self.c.types, &self.c.spec.import_roots);
            self.check_refs(root, Some(&value));
            self.collect_symbols(root, &mut Vec::new(), &mut symbols);
            return Ok((value, self.walk_spans(&[NodeId::ROOT]), symbols));
        }
        let ends: Vec<(&[Seg], End<'_>)> = found
            .iter()
            .zip(paths)
            .map(|((selected, value), path)| match *selected {
                Selected::Node(_) => (path.as_slice(), End::Value(value)),
                Selected::Absent(depth, _) => (&path[..depth], End::Absent),
                Selected::Missing(depth, _) => (&path[..depth], End::Missing),
            })
            .collect();
        let Some(root) = self.root else {
            let at = SourceSpan {
                file: FileId::new(0),
                span: Span { start: 0, end: 0 },
            };
            return Err(self.bug(at.file, at.span, "a root evaluation has no root"));
        };
        let nodes: Vec<NodeId> = found
            .iter()
            .filter_map(|(selected, _)| match selected {
                Selected::Node(n) => Some(*n),
                Selected::Absent(_, n) if self.charges_boundary_copies(self.node_type(*n)) => {
                    Some(*n)
                }
                _ => None,
            })
            .collect();
        // Several paths can select the same value, including the same absent
        // option. Only the outermost selection contributes its owned copy.
        let mut copies = self.outermost(&nodes).into_iter().peekable();
        let mut roots = Vec::new();
        for (selected, value) in found {
            match *selected {
                Selected::Node(n) => {
                    if copies.next_if_eq(&n).is_some() {
                        if self.charges_boundary_copies(self.node_type(n)) {
                            self.charge_copies(value, super::CopyTarget::Output, self.node_at(n))?;
                        }
                        roots.push(n);
                    }
                    self.check_capabilities(value)?;
                }
                Selected::Absent(_, n) if copies.next_if_eq(&n).is_some() => {
                    self.charge_copies(&Val::None, super::CopyTarget::Output, self.node_at(n))?;
                }
                _ => {}
            }
        }
        let value = self.partial(root, &ends);
        let mut roots: Vec<(Vec<u32>, NodeId)> = roots
            .into_iter()
            .map(|n| (self.field_indexes(n), n))
            .collect();
        roots.sort_by(|a, b| a.0.cmp(&b.0));
        let roots: Vec<NodeId> = roots.into_iter().map(|(_, n)| n).collect();
        for &n in &roots {
            if let Some(value) = self.final_value(n) {
                let mut path = self.attr_path(n).keys().to_vec();
                self.collect_symbols(&value, &mut path, &mut symbols);
            }
        }
        Ok((value, self.walk_spans(&roots), symbols))
    }

    /// Returns the struct value of type `s` with only the fields that lead
    /// to the ends of the selected paths, relative to it, each under its
    /// key.
    fn partial(&self, s: StructId, ends: &[(&[Seg], End<'_>)]) -> Value {
        let def = self.c.types.structure(s);
        let mut fields = Vec::new();
        for (i, field) in def.fields.iter().enumerate() {
            let Some(key) = field.output_key() else {
                continue;
            };
            let key = key.to_owned();
            let seg = Seg::Field(u32::try_from(i).unwrap_or(u32::MAX));
            let here: Vec<&(&[Seg], End<'_>)> = ends
                .iter()
                .filter(|(path, _)| path.first() == Some(&seg))
                .collect();
            let at_field = |want: fn(&End<'_>) -> bool| {
                here.iter()
                    .find(|(path, end)| path.len() == 1 && want(end))
                    .map(|(_, end)| *end)
            };
            if let Some(End::Value(value)) = at_field(|e| matches!(e, End::Value(_))) {
                fields.push((
                    key.clone(),
                    value.to_value(&self.c.types, &self.c.spec.import_roots),
                ));
                continue;
            }
            if at_field(|e| matches!(e, End::Absent)).is_some() {
                fields.push((key.clone(), Value::None));
                continue;
            }
            let inner: Vec<(&[Seg], End<'_>)> = here
                .iter()
                .filter(|(path, _)| path.len() > 1)
                .map(|(path, end)| (&path[1..], *end))
                .collect();
            let types = &self.c.types;
            let ty = types
                .unwrap_option(field.ty)
                .unwrap_or_else(|| types.peel(field.ty));
            if let (false, Some(next)) = (inner.is_empty(), types.as_struct(ty)) {
                fields.push((key, grow(|| self.partial(next, &inner))));
            }
        }
        Value::Struct {
            name: def.name.clone(),
            fields,
        }
    }

    /// Checks the refinements of a value against `ty` and stops at the
    /// first violation. Struct values inside the value are checked when
    /// they reach the final value.
    pub(crate) fn refine(&mut self, ty: TypeId, value: &Val, at: SourceSpan) -> R<()> {
        let mut found = Vec::new();
        if let Err(stop) = self.refinements(ty, value, at, Depth::Values, &mut found) {
            return Err(self.keep_found(stop, found.into_iter().take(1)));
        }
        match found.into_iter().next() {
            Some(first) => Err(Stop::Stop(Box::new(first))),
            None => Ok(()),
        }
    }

    /// Checks every refinement of the final value, attribute by attribute,
    /// so that each violation points at the contribution that set it.
    pub(super) fn final_refinements(&mut self, root: NodeId) -> R<()> {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            let Some(value) = self.final_value(n) else {
                continue;
            };
            let ty = self.node_type(n);
            let at = self.node_at(n);
            let mut found = Vec::new();
            let inside = self.inside_nodes(n);
            let depth = if inside.is_empty() {
                Depth::Fields
            } else {
                Depth::Top
            };
            if let Err(stop) = self.refinements(ty, &value, at, depth, &mut found) {
                return Err(self.keep_found(stop, found));
            }
            self.errors.extend(found);
            let inner = self
                .c
                .types
                .unwrap_option(ty)
                .unwrap_or_else(|| self.c.types.peel(ty));
            if let Type::Struct(id) = self.c.types.get(inner)
                && !matches!(value, Val::None | Val::Unknown)
            {
                let mut found = Vec::new();
                self.finalizing.push(n);
                let frames = [Frame::Node(n)];
                let checked = self.struct_checks(*id, &frames, at, &mut found);
                self.finalizing.pop();
                let found = found.into_iter().map(|diagnostic| FileDiagnostic {
                    file: Some(at.file),
                    diagnostic,
                });
                if let Err(stop) = checked {
                    return Err(self.keep_found(stop, found));
                }
                self.errors.extend(found);
            }
            stack.extend(inside.into_iter().rev());
        }
        Ok(())
    }

    /// Checks the refinements of `ty` on `value` to the given depth. An
    /// unknown value is checked unless it may be `none`.
    fn refinements(
        &mut self,
        ty: TypeId,
        value: &Val,
        at: SourceSpan,
        depth: Depth,
        found: &mut Vec<FileDiagnostic>,
    ) -> R<()> {
        if value.is_none() || matches!(value, Val::Unknown) && !self.c.types.excludes_none(ty) {
            return Ok(());
        }
        let mut current = ty;
        loop {
            match self.c.types.get(current).clone() {
                Type::Refined(base, refinement) => {
                    if let Some(diagnostic) = self.violation(refinement, value, at)? {
                        found.push(diagnostic);
                        return Ok(());
                    }
                    current = base;
                }
                Type::Option(inner) => current = inner,
                _ => break,
            }
        }
        if depth == Depth::Top {
            return Ok(());
        }
        let deep = depth == Depth::Fields;
        match (self.c.types.get(current).clone(), value) {
            (Type::List(t) | Type::Set(t), Val::List(s) | Val::Set(s)) => {
                for item in &s.items {
                    grow(|| self.refinements(t, item, at, depth, found))?;
                }
            }
            (Type::Map(_, v), Val::Map(m)) => {
                for (_, item) in &m.entries {
                    grow(|| self.refinements(v, item, at, depth, found))?;
                }
            }
            (Type::Struct(s), Val::Struct(v)) if deep => {
                let fields: Vec<TypeId> = self
                    .c
                    .types
                    .structure(s)
                    .fields
                    .iter()
                    .map(|f| f.ty)
                    .collect();
                for (field, item) in fields.into_iter().zip(&v.fields) {
                    grow(|| self.refinements(field, item, at, depth, found))?;
                }
            }
            (Type::Sum(s), Val::Variant(v)) if deep => {
                let params: Vec<TypeId> = self
                    .c
                    .types
                    .sum(s)
                    .variants
                    .get(v.index as usize)
                    .and_then(|v| v.fields.as_ref())
                    .map(|f| f.iter().map(|p| p.ty).collect())
                    .unwrap_or_default();
                for (param, item) in params.into_iter().zip(&v.fields) {
                    grow(|| self.refinements(param, item, at, depth, found))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Returns the diagnostic of the first predicate of a refinement that
    /// `value` violates.
    fn violation(
        &mut self,
        refinement: RefinementId,
        value: &Val,
        at: SourceSpan,
    ) -> R<Option<FileDiagnostic>> {
        let def = &self.c.types.refinements[refinement.index()];
        let (file, span) = (def.file, def.span);
        for predicate in &def.predicates {
            let Some(detail) = self.predicate(predicate, value, file, at)? else {
                continue;
            };
            let diagnostic = Diagnostic::error("E0803", at.span, "value violates a refinement")
                .with_label(Some(at.file), at.span, detail)
                .with_label(Some(file), span, "constraint declared here");
            return Ok(Some(FileDiagnostic {
                file: Some(at.file),
                diagnostic,
            }));
        }
        Ok(None)
    }

    /// Runs the checks of the struct `id` on the value that `frames` bind
    /// `self` to, and adds each failure to `found`, also when it stops at a
    /// limit. A check that reads an opaque field is never evaluated.
    pub(crate) fn struct_checks(
        &mut self,
        id: StructId,
        frames: &[Frame],
        at: SourceSpan,
        found: &mut Vec<Diagnostic>,
    ) -> R<()> {
        let def = self.c.types.structure(id);
        let (file, name) = (def.file, def.name.clone());
        for check in def.checks.clone() {
            let Some(unit) = self.file_unit(file) else {
                return Err(self.bug(at.file, at.span, "a declaration has no unit"));
            };
            if matches!(self.fact(unit, check.condition), Fact::Unchecked(_)) {
                continue;
            }
            let cx = Cx {
                unit,
                file,
                env: Env::default(),
                frames,
            };
            let e = self.expr_at(unit, check.condition)?;
            match self.expr(&cx, e)? {
                Val::Bool(true) | Val::Unknown => continue,
                Val::Bool(false) => {}
                _ => return Err(self.bug(file, e.syntax().span(), "a check is not a `Bool`")),
            }
            let e = self.expr_at(unit, check.message)?;
            let failure = |message: String| {
                Diagnostic::error("E0806", at.span, format!("a check of `{name}` fails"))
                    .with_label(Some(at.file), at.span, message)
                    .with_label(Some(file), check.span, "check declared here")
            };
            let message = match self.expr(&cx, e) {
                Ok(Val::Str(message)) => message.to_string(),
                Ok(Val::Unknown) => UNKNOWN_MESSAGE.to_owned(),
                Ok(_) => return Err(self.bug(file, e.syntax().span(), "a message is not a `Str`")),
                Err(stop) => {
                    if matches!(&stop, Stop::Stop(stop) if is_limit(stop)) {
                        found.push(failure("the message reaches a limit".to_owned()));
                    }
                    return Err(stop);
                }
            };
            found.push(failure(message));
        }
        Ok(())
    }

    /// Returns `E0821` when a capability is in a value that would be
    /// rendered. The checker keeps capabilities out of data, so this guards
    /// against a value that slipped through.
    fn check_capabilities(&self, value: &Val) -> R<()> {
        let at = self.root_span();
        match capability_error(value, at) {
            Some(diagnostic) => Err(self.stop(at, diagnostic)),
            None => Ok(()),
        }
    }

    /// Returns the span of the root struct, or the start of the first entry
    /// file for a library root.
    pub(super) fn root_span(&self) -> SourceSpan {
        match self.root {
            Some(root) => {
                let def = self.c.types.structure(root);
                SourceSpan {
                    file: def.file,
                    span: def.span,
                }
            }
            None => {
                let file = self
                    .c
                    .program
                    .entries
                    .first()
                    .copied()
                    .unwrap_or_else(|| FileId::new(0));
                SourceSpan {
                    file,
                    span: Span { start: 0, end: 0 },
                }
            }
        }
    }

    /// Returns the text that a diagnostic shows for `value`.
    pub(super) fn describe_value(&mut self, value: &Val, at: SourceSpan) -> R<String> {
        if value.holds_unknown() {
            return Ok("a value that depends on the application".to_owned());
        }
        self.charge_byte_copies(value, super::CopyTarget::Output, at)?;
        let value = value.to_value(&self.c.types, &self.c.spec.import_roots);
        let text = value.describe();
        value.drop_deep();
        Ok(text)
    }

    /// Returns what is wrong when `value` violates `predicate`.
    fn predicate(
        &mut self,
        predicate: &'c Predicate,
        value: &Val,
        declared_in: crate::check::FileId,
        at: SourceSpan,
    ) -> R<Option<String>> {
        match predicate {
            Predicate::Range { .. } | Predicate::NonEmpty if matches!(value, Val::Unknown) => {
                Ok(None)
            }
            Predicate::Range {
                start,
                end,
                inclusive,
                length: measured,
            } => {
                let x = if *measured {
                    Number::Int(length(value))
                } else {
                    match value {
                        Val::Int(i) => Number::Int(*i),
                        Val::Float(f) => Number::Float(*f),
                        _ => return Ok(None),
                    }
                };
                let below = |a: Number, b: Number| match (a, b) {
                    (Number::Int(a), Number::Int(b)) => a < b,
                    (a, b) => float(a) < float(b),
                };
                let outside = start.is_some_and(|s| below(x, s))
                    || end.is_some_and(|e| {
                        if *inclusive {
                            below(e, x)
                        } else {
                            !below(x, e)
                        }
                    });
                if !outside {
                    return Ok(None);
                }
                let range = format!(
                    "{}{}{}",
                    start.map(number).unwrap_or_default(),
                    if *inclusive { "..=" } else { ".." },
                    end.map(number).unwrap_or_default()
                );
                Ok(Some(if *measured {
                    format!("the length {} is not in {range}", number(x))
                } else {
                    format!("{} is not in {range}", self.describe_value(value, at)?)
                }))
            }
            Predicate::NonEmpty => Ok(if length(value) == 0 {
                Some(format!("{} is empty", self.describe_value(value, at)?))
            } else {
                None
            }),
            Predicate::Matches(pattern) => {
                let Val::Str(text) = value else {
                    return Ok(None);
                };
                match self.regex(pattern, at)? {
                    Some(regex) if regex.is_match(text) => Ok(None),
                    _ => Ok(Some(format!(
                        "{} does not match `{pattern}`",
                        self.describe_value(value, at)?
                    ))),
                }
            }
            Predicate::Call { function, args } => {
                let Some(unit) = self.file_unit(declared_in) else {
                    return Err(self.bug(at.file, at.span, "a refinement has no unit"));
                };
                let mut values = vec![value.clone()];
                let cx = Cx {
                    unit,
                    file: declared_in,
                    env: Env::default(),
                    frames: &[],
                };
                for &node in args {
                    let e = self.expr_at(unit, node)?;
                    values.push(self.expr(&cx, e)?);
                }
                let name = self.c.globals[function.index()].name.clone();
                match self.call_global(*function, values, at)? {
                    Val::Bool(false) => Ok(Some(format!(
                        "`{name}` is false for {}",
                        self.describe_value(value, at)?
                    ))),
                    _ => Ok(None),
                }
            }
        }
    }

    /// Reports every reference whose label is neither a key of the target
    /// map of its struct nor an implicit target of the host. Without the
    /// public form of the root, as in a validation, it skips the references
    /// whose targets only the application knows.
    pub(super) fn check_refs(&mut self, root: &Val, public: Option<&Value>) {
        let mut targets: BTreeMap<StructId, Option<BTreeSet<String>>> = BTreeMap::new();
        let mut refs = Vec::new();
        self.collect_refs(root, &mut Vec::new(), &mut refs);
        for (field, r) in refs {
            let labels = targets
                .entry(r.target)
                .or_insert_with(|| self.target_labels(root, public, r.target));
            let Some(labels) = labels else { continue };
            if labels.contains(&r.label) {
                continue;
            }
            let (kind, name) = self.target_kind(r.target);
            let help = did_you_mean(&r.label, labels.iter().map(String::as_str));
            let subject = if field.is_empty() {
                "a reference".to_owned()
            } else {
                format!("`{field}`")
            };
            let mut diagnostic = Diagnostic::error(
                "E0802",
                r.span,
                format!(
                    "{subject} refers to `{}`, which is not a declared `{kind}`",
                    r.label
                ),
            )
            .with_optional_help(help);
            if kind != name {
                diagnostic = diagnostic.with_note(format!(
                    "references to `{name}` name the blocks of `{kind}`"
                ));
            }
            self.errors.push(FileDiagnostic {
                file: Some(r.file),
                diagnostic,
            });
        }
    }

    /// Returns the labels a reference to struct `target` may name, or `None`
    /// when they are not known: the target map is unknown, or `public` is
    /// missing and the host may add implicit targets.
    fn target_labels(
        &self,
        root: &Val,
        public: Option<&Value>,
        target: StructId,
    ) -> Option<BTreeSet<String>> {
        if public.is_none() && self.c.is_from_interface() {
            return None;
        }
        let mut labels = BTreeSet::new();
        if let Some(steps) = self.c.ref_targets.get(&target) {
            let mut current = Some(root.clone());
            for step in steps {
                current = match (current, step) {
                    (Some(Val::Struct(s)), crate::check::model::Step::Field(i)) => {
                        s.fields.get(*i).cloned()
                    }
                    (Some(Val::Unknown), _) => return None,
                    _ => None,
                };
            }
            match current {
                Some(Val::Map(map)) => {
                    labels.extend(map.entries.iter().map(|(k, _)| k.text(&self.c.types)));
                }
                Some(Val::Unknown) => return None,
                _ => {}
            }
        }
        for (targets, implicit) in &self.c.implicit_refs {
            if targets.contains(&target) {
                labels.extend((implicit.labels)(public?));
            }
        }
        Some(labels)
    }

    /// Returns the block kind of the target map of a struct and the name of
    /// the struct.
    fn target_kind(&self, target: StructId) -> (String, String) {
        let name = self.c.types.structure(target).name.clone();
        let mut kind = name.clone();
        if let Some(steps) = self.c.ref_targets.get(&target) {
            let mut current = self.root;
            for step in steps {
                let (Some(s), crate::check::model::Step::Field(i)) = (current, step) else {
                    break;
                };
                let Some(field) = self.c.types.structure(s).fields.get(*i) else {
                    break;
                };
                if let Some(block) = &field.block {
                    kind = block.clone();
                }
                let inner = self.c.types.unwrap_option(field.ty).unwrap_or(field.ty);
                current = self.c.types.as_struct(inner);
            }
        }
        (kind, name)
    }

    /// Collects the references inside `value` with the attribute path of
    /// each, where `path` is the path of `value`.
    fn collect_refs<'v>(
        &self,
        value: &'v Val,
        path: &mut Vec<String>,
        out: &mut Vec<(String, &'v RefVal)>,
    ) {
        let mut nested = |key: String, item: &'v Val, path: &mut Vec<String>| {
            path.push(key);
            grow(|| self.collect_refs(item, path, out));
            path.pop();
        };
        match value {
            Val::Ref(r) => {
                let shown = if path.is_empty() {
                    String::new()
                } else {
                    AttrPath::new(path.iter().cloned()).to_string()
                };
                out.push((shown, r));
            }
            Val::List(s) | Val::Set(s) => {
                for item in &s.items {
                    grow(|| self.collect_refs(item, path, out));
                }
            }
            Val::Map(m) => {
                for (key, item) in &m.entries {
                    nested(key.text(&self.c.types), item, path);
                }
            }
            Val::Struct(s) => {
                let def = self.c.types.structure(s.id);
                for (f, item) in def.fields.iter().zip(&s.fields) {
                    nested(f.name.clone(), item, path);
                }
            }
            Val::Variant(v) => {
                let params = self
                    .c
                    .types
                    .sum(v.sum)
                    .variants
                    .get(v.index as usize)
                    .and_then(|v| v.fields.as_ref());
                for (p, item) in params.into_iter().flatten().zip(&v.fields) {
                    nested(p.name.clone(), item, path);
                }
            }
            _ => {}
        }
    }

    /// Collects the symbols inside `value` with the path of the value
    /// that holds each, where `path` is the path of `value`.
    fn collect_symbols(&self, value: &Val, path: &mut Vec<String>, out: &mut Vec<Symbol>) {
        let mut nested = |key: String, item: &Val, path: &mut Vec<String>| {
            path.push(key);
            grow(|| self.collect_symbols(item, path, out));
            path.pop();
        };
        match value {
            Val::Symbol(s) => {
                let ty = self
                    .c
                    .types
                    .symbols
                    .get(s.ty.index())
                    .map_or_else(String::new, |d| d.name.clone());
                out.push(Symbol {
                    ty,
                    text: s.text.clone(),
                    path: AttrPath::new(path.iter().cloned()),
                    at: SourceSpan {
                        file: s.file,
                        span: s.span,
                    },
                });
            }
            Val::List(s) | Val::Set(s) => {
                for (i, item) in s.items.iter().enumerate() {
                    nested(i.to_string(), item, path);
                }
            }
            Val::Map(m) => {
                for (key, item) in &m.entries {
                    nested(key.text(&self.c.types), item, path);
                }
            }
            Val::Struct(s) => {
                let def = self.c.types.structure(s.id);
                for (f, item) in def.fields.iter().zip(&s.fields) {
                    nested(f.name.clone(), item, path);
                }
            }
            Val::Variant(v) => {
                let Some(variant) = self.c.types.sum(v.sum).variants.get(v.index as usize) else {
                    return;
                };
                path.push(variant.name.clone());
                for (p, item) in variant.fields.iter().flatten().zip(&v.fields) {
                    nested(p.name.clone(), item, path);
                }
                path.pop();
            }
            _ => {}
        }
    }
}

/// What a diagnostic shows for a message that is computed from an unknown
/// value.
pub(super) const UNKNOWN_MESSAGE: &str = "the message depends on the application";

/// A symbol of the final value: the name of its symbol type, its text,
/// the path of the value that holds it and the place that wrote it.
#[derive(Debug, Clone)]
pub(crate) struct Symbol {
    pub(crate) ty: String,
    pub(crate) text: String,
    pub(crate) path: AttrPath,
    pub(crate) at: SourceSpan,
}

/// How far into a value refinements are checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    /// Only the refinements of the type itself.
    Top,
    /// Also those of the elements of collections and options, but not the
    /// fields of structs and variants, which their own checks cover.
    Values,
    /// Also those of the fields of every struct and variant inside.
    Fields,
}

fn float(n: Number) -> f64 {
    match n {
        #[allow(clippy::cast_precision_loss, reason = "bounds are compared as floats")]
        Number::Int(i) => i as f64,
        Number::Float(f) => f,
    }
}

fn number(n: Number) -> String {
    match n {
        Number::Int(i) => i.to_string(),
        Number::Float(f) => format!("{f:?}"),
    }
}

/// Where a selected path ends, relative to the struct that holds it.
#[derive(Debug, Clone, Copy)]
enum End<'v> {
    /// At the selected attribute, with its value.
    Value(&'v Val),
    /// At an `Option` that is `none`.
    Absent,
    /// At an attribute that has no value.
    Missing,
}

/// Returns the `E0821` a value needs when it holds a capability.
fn capability_error(value: &Val, at: SourceSpan) -> Option<Diagnostic> {
    value.has_capability().then(|| {
        Diagnostic::error(
            "E0821",
            at.span,
            "a capability reaches a value that is rendered",
        )
        .with_help("use the capability inside the call that received it")
    })
}

#[cfg(test)]
#[path = "finish_tests.rs"]
mod tests;
