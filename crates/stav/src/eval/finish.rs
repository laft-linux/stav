//! Checks on the final value: refinements, references, and the symbols the
//! host validates.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::builtins::length;
use super::env::Env;
use super::expr::Cx;
use super::merge::{Frame, Merge, NodeId, Seg, Selected, SpanTree};
use super::val::{RefVal, Size, Val};
use super::{Eval, R, Spent, Stop, grow};
use crate::check::FileId;
use crate::check::contents::parts;
use crate::check::decls::GlobalKind;
use crate::check::model::Fact;
use crate::check::suggest::did_you_mean;
use crate::check::types::{
    GlobalId, Number, ParamDef, Predicate, RefinementId, StructId, SumId, Type, TypeId, Types,
    range_text,
};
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
        let selected: Vec<NodeId> = found
            .iter()
            .filter_map(|(selected, _)| match selected {
                Selected::Node(n) => Some(*n),
                _ => None,
            })
            .collect();
        for n in self.outermost(&selected) {
            self.final_refinements(n)?;
        }
        let mut symbols = Vec::new();
        if let Some((_, root)) = found
            .iter()
            .find(|(selected, _)| matches!(selected, Selected::Node(NodeId::ROOT)))
        {
            self.charge_copy(root, self.node_at(NodeId::ROOT))?;
            let spans = self.walk_spans(&[NodeId::ROOT]);
            // Nothing reads the contributions any more, and the value takes
            // the memory that they free.
            self.tables.merge = Merge::default();
            let value = self.public(root, &mut symbols)?;
            return Ok((value, spans, symbols));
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
                Selected::Node(n) | Selected::Absent(_, n) => Some(*n),
                Selected::Missing(..) => None,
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
                        self.charge_copy(value, self.node_at(n))?;
                        self.check_capabilities(value)?;
                        roots.push(n);
                    }
                }
                Selected::Absent(_, n) if copies.next_if_eq(&n).is_some() => {
                    self.charge_copy(&Val::None, self.node_at(n))?;
                }
                _ => {}
            }
        }
        let value = self.partial(root, &ends)?;
        let mut roots: Vec<(Vec<u32>, NodeId)> = roots
            .into_iter()
            .map(|n| (self.field_indexes(n), n))
            .collect();
        roots.sort_by(|a, b| a.0.cmp(&b.0));
        let roots: Vec<NodeId> = roots.into_iter().map(|(_, n)| n).collect();
        for &n in &roots {
            if let Some(value) = self.final_value(n) {
                let mut path = self.attr_path(n).keys().to_vec();
                self.collect_symbols(&value, &mut path, &mut symbols)?;
            }
        }
        Ok((value, self.walk_spans(&roots), symbols))
    }

    /// Returns the public form of the value of the root, checks its references
    /// and collects its symbols.
    pub(super) fn public(&mut self, root: &Val, symbols: &mut Vec<Symbol>) -> R<Value> {
        self.check_capabilities(root)?;
        let value = root.to_value(&self.c.types, &self.c.spec.import_roots);
        let types = &self.c.types;
        let named = |found: &Type| matches!(found, Type::Ref(_) | Type::Symbol(_) | Type::Data);
        if self.root_ty.is_none_or(|ty| contains(types, ty, named)) {
            self.check_refs(root, Some(&value))?;
            self.collect_symbols(root, &mut Vec::new(), symbols)?;
        }
        Ok(value)
    }

    /// Returns the struct value of type `s` with only the fields that lead
    /// to the ends of the selected paths, relative to it, each under its
    /// key.
    fn partial(&mut self, s: StructId, ends: &[(&[Seg], End<'_>)]) -> R<Value> {
        let def = self.c.types.structure(s);
        let size = Size::scalar(def.name.len() as u64);
        self.hold(size.bytes(), self.root_span())?;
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
            if here.is_empty() {
                continue;
            }
            let names = field.name.len() + field.key.as_ref().map_or(0, String::len);
            self.hold(names as u64, self.root_span())?;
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
                fields.push((key, grow(|| self.partial(next, &inner))?));
            }
        }
        Ok(Value::Struct {
            name: def.name.to_string(),
            fields,
        })
    }

    /// Checks the refinements of a value against `ty` and stops at the
    /// first violation. A struct or variant inside the value was checked for
    /// the type it was built with, so only the refinements that `ty` adds to
    /// that type are checked in it.
    #[inline]
    pub(crate) fn refine(&mut self, ty: TypeId, value: &Val, at: SourceSpan) -> R<()> {
        if !self.is_refined(ty) {
            return Ok(());
        }
        self.refine_to(ty, &Known::default(), value, at, Depth::Values)
    }

    /// Checks the refinements of `ty` that are about `value` itself, and not
    /// those of its parts.
    pub(super) fn refine_top(&mut self, ty: TypeId, value: &Val, at: SourceSpan) -> R<()> {
        if !self.is_refined(ty) {
            return Ok(());
        }
        self.refine_to(ty, &Known::default(), value, at, Depth::Top)
    }

    /// Checks, as [`Eval::refine`] does, only the refinements that `ty` adds
    /// to `known`, the types that `value` was checked for.
    pub(crate) fn refine_beyond(
        &mut self,
        ty: TypeId,
        known: impl IntoIterator<Item = TypeId>,
        value: &Val,
        at: SourceSpan,
    ) -> R<()> {
        if !self.is_refined(ty) {
            return Ok(());
        }
        let known = self.known(known);
        self.refine_to(ty, &known, value, at, Depth::Values)
    }

    /// Checks the structs and variants in `value`, which was checked for the
    /// type `known`, before they take the types that `ty` gives them. The
    /// refinements of `ty` outside them are left to whatever uses the value.
    pub(crate) fn refine_nominals(
        &mut self,
        ty: TypeId,
        known: TypeId,
        value: &Val,
        at: SourceSpan,
    ) -> R<()> {
        if !self.is_refined(ty) {
            return Ok(());
        }
        let known = self.known([known]);
        self.refine_to(ty, &known, value, at, Depth::Nominals)
    }

    fn refine_to(
        &mut self,
        ty: TypeId,
        known: &Known,
        value: &Val,
        at: SourceSpan,
        depth: Depth,
    ) -> R<()> {
        if !self.is_refined(ty) {
            return Ok(());
        }
        let mut walk = Walk::default();
        let known = &mut known.clone();
        if let Err(stop) = self.refinements(ty, known, value, at, depth, &mut walk) {
            return Err(self.keep_found(stop, walk.found.into_iter().take(1)));
        }
        match walk.found.into_iter().next() {
            Some(first) => Err(Stop::Stop(Box::new(first))),
            None => Ok(()),
        }
    }

    /// Checks every refinement of the final value, attribute by attribute,
    /// so that each violation points at the contribution that set it.
    pub(super) fn final_refinements(&mut self, root: NodeId) -> R<()> {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if let Some(whole) = self.whole_literal(n) {
                let errors = self.refine_whole(&whole, self.node_at(n))?;
                self.tables.errors.extend(errors);
                continue;
            }
            let Some(value) = self.final_value(n) else {
                continue;
            };
            let ty = self.node_type(n);
            let at = self.node_at(n);
            let mut walk = Walk::default();
            let inside = self.inside_nodes(n);
            let depth = if inside.is_empty() {
                Depth::Fields
            } else {
                Depth::Top
            };
            let inner = self
                .c
                .types
                .unwrap_option(ty)
                .unwrap_or_else(|| self.c.types.peel(ty));
            let mut checked = match self.is_refined(ty) {
                true => self.refinements(ty, &mut Known::default(), &value, at, depth, &mut walk),
                false => Ok(()),
            };
            if let (Ok(()), Depth::Top, Type::Map(key, _)) =
                (&checked, depth, self.c.types.get(inner))
            {
                checked = self.entry_keys(n, *key, &value, &mut walk);
            }
            if let Err(stop) = checked {
                return Err(self.keep_found(stop, walk.found));
            }
            self.tables.errors.extend(walk.found);
            if let Type::Struct(id) = self.c.types.get(inner)
                && !matches!(value, Val::None | Val::Unknown)
            {
                let mut found = Vec::new();
                self.tables.finalizing.push(n);
                let frames = [Frame::Node(n)];
                let checked = self.struct_checks(*id, &frames, at, &mut found);
                self.tables.finalizing.pop();
                let found = found.into_iter().map(|diagnostic| FileDiagnostic {
                    file: Some(at.file),
                    diagnostic,
                });
                if let Err(stop) = checked {
                    return Err(self.keep_found(stop, found));
                }
                self.tables.errors.extend(found);
            }
            stack.extend(inside.into_iter().rev());
        }
        Ok(())
    }

    /// Checks the refinements that the type `ty` of an attribute has for
    /// `value` and for every attribute inside it, as
    /// [`Eval::final_refinements`] does, and returns the violations. It
    /// charges nothing for `none`.
    pub(super) fn refine_attributes(
        &mut self,
        ty: TypeId,
        value: &Val,
        at: SourceSpan,
    ) -> R<Vec<FileDiagnostic>> {
        let mut walk = Walk::default();
        self.refine_attribute(ty, value, at, &mut walk)?;
        Ok(walk.found)
    }

    fn refine_attribute(
        &mut self,
        ty: TypeId,
        value: &Val,
        at: SourceSpan,
        walk: &mut Walk,
    ) -> R<()> {
        if value.is_none() || !self.is_refined(ty) {
            return Ok(());
        }
        let c = self.c;
        let types = &c.types;
        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        let known = &mut Known::default();
        match (types.get(inner), value) {
            (Type::Struct(s), Val::Struct(v)) => {
                self.refinements(ty, known, value, at, Depth::Top, walk)?;
                for (field, value) in types.structure(*s).fields.iter().zip(&v.fields) {
                    self.refine_attribute(field.ty, value, at, walk)?;
                }
            }
            (Type::Map(key_ty, value_ty), Val::Map(map)) if !map.entries.is_empty() => {
                self.refinements(ty, known, value, at, Depth::Top, walk)?;
                if matches!(types.get(*key_ty), Type::Refined(..)) {
                    for (key, _) in &map.entries {
                        let known = &mut Known::default();
                        self.refinements(*key_ty, known, key, at, Depth::Top, walk)?;
                    }
                }
                for (_, value) in &map.entries {
                    self.refine_attribute(*value_ty, value, at, walk)?;
                }
            }
            _ => self.refinements(ty, known, value, at, Depth::Fields, walk)?,
        }
        Ok(())
    }

    /// Checks the refinements of the key type `ty` on the keys of the merged
    /// map `n`, each at the place that `entry_at` returns. Of an unknown map,
    /// it checks the keys that every evaluation gives it.
    fn entry_keys(&mut self, n: NodeId, ty: TypeId, map: &Val, walk: &mut Walk) -> R<()> {
        if !matches!(self.c.types.get(ty), Type::Refined(..)) {
            return Ok(());
        }
        let keys = match map {
            Val::Map(map) => map.entries.iter().map(|(key, _)| key.clone()).collect(),
            Val::Unknown => self.certain_keys(n, ty)?,
            _ => Vec::new(),
        };
        for key in keys {
            let at = self.entry_at(n, &key.text(&self.c.types));
            self.refinements(ty, &mut Known::default(), &key, at, Depth::Top, walk)?;
        }
        Ok(())
    }

    /// Checks the refinements of `ty` on `value` to the given depth, apart
    /// from those that `known` holds, and adds to `known` what the predicates
    /// at the top of `ty` establish. An unknown value is checked unless it
    /// may be `none`.
    ///
    /// Each part that this visits costs a step. Within one `walk`, the inside
    /// of a value that others share is checked once for each type, and every
    /// further visit charges what that check took.
    fn refinements(
        &mut self,
        ty: TypeId,
        known: &mut Known,
        value: &Val,
        at: SourceSpan,
        depth: Depth,
        walk: &mut Walk,
    ) -> R<()> {
        self.charge(1, at)?;
        if value.is_none() || matches!(value, Val::Unknown) && !self.c.types.excludes_none(ty) {
            return Ok(());
        }
        let mut current = self.c.types.resolve(ty);
        loop {
            match self.c.types.get(current).clone() {
                Type::Refined(base, refinement) => {
                    if depth != Depth::Nominals
                        && let Some(diagnostic) =
                            self.violation(refinement, known, value, at, walk)?
                    {
                        walk.found.push(diagnostic);
                        return Ok(());
                    }
                    current = base;
                }
                Type::Option(inner) => current = inner,
                _ => break,
            }
            current = self.c.types.resolve(current);
        }
        let deep = depth == Depth::Fields;
        if depth == Depth::Top || !deep && known.shapes.contains(&current) {
            return Ok(());
        }
        if !self.is_refined(current) {
            return Ok(());
        }
        let shared = value.shared_address();
        let key = shared.map(|address| (address, current, depth, known.clone()));
        let Some(key) = key else {
            return self.refinements_inside(current, known, value, at, depth, walk);
        };
        if let Some(inside) = walk.seen.get(&key) {
            walk.found.extend(inside.violation.clone());
            return self.charge_again(inside.spent, at);
        }
        let before = self.spent();
        let found = walk.found.len();
        self.refinements_inside(current, known, value, at, depth, walk)?;
        let inside = Inside {
            spent: self.spent().since(before),
            violation: walk.found.get(found).cloned(),
        };
        walk.seen.insert(key, inside);
        Ok(())
    }

    /// Checks the refinements that `ty`, a type without a refinement or an
    /// option at its top, has for the parts of `value`.
    fn refinements_inside(
        &mut self,
        ty: TypeId,
        known: &Known,
        value: &Val,
        at: SourceSpan,
        depth: Depth,
        walk: &mut Walk,
    ) -> R<()> {
        let deep = depth == Depth::Fields;
        match (self.c.types.get(ty).clone(), value) {
            (Type::List(t) | Type::Set(t), Val::List(s) | Val::Set(s)) => {
                let known = self.known_inside(known, |ty| match ty {
                    Type::List(t) | Type::Set(t) => Some(*t),
                    _ => None,
                });
                for item in &s.items {
                    grow(|| self.refinements(t, &mut known.clone(), item, at, depth, walk))?;
                }
            }
            (Type::Map(k, v), Val::Map(m)) => {
                let known_keys = self.known_inside(known, |ty| match ty {
                    Type::Map(k, _) => Some(*k),
                    _ => None,
                });
                let known = self.known_inside(known, |ty| match ty {
                    Type::Map(_, v) => Some(*v),
                    _ => None,
                });
                for (key, item) in &m.entries {
                    self.refinements(k, &mut known_keys.clone(), key, at, depth, walk)?;
                    grow(|| self.refinements(v, &mut known.clone(), item, at, depth, walk))?;
                }
            }
            (Type::Struct(s), Val::Struct(v))
                if deep || s != v.id && self.struct_decl(s) == v.decl =>
            {
                let depth = if deep { depth } else { Depth::Values };
                for (i, item) in v.fields.iter().enumerate() {
                    let types = &self.c.types;
                    let Some(field) = types.structure(s).fields.get(i).map(|f| f.ty) else {
                        break;
                    };
                    let mut known = if deep {
                        Known::default()
                    } else {
                        let ids = known.shapes.iter().filter_map(|&ty| types.as_struct(ty));
                        let ids = ids.filter(|&id| self.struct_decl(id) == v.decl);
                        self.known(
                            ids.chain([v.id])
                                .filter_map(|id| types.structure(id).fields.get(i))
                                .map(|f| f.ty),
                        )
                    };
                    grow(|| self.refinements(field, &mut known, item, at, depth, walk))?;
                }
            }
            (Type::Sum(s), Val::Variant(v)) if deep || s != v.sum && self.sum_decl(s) == v.decl => {
                let depth = if deep { depth } else { Depth::Values };
                for (i, item) in v.fields.iter().enumerate() {
                    let types = &self.c.types;
                    let payload = |id: SumId| {
                        let variant = types.sum(id).variants.get(v.index as usize)?;
                        variant.fields.as_ref()?.get(i).map(|param| param.ty)
                    };
                    let Some(param) = payload(s) else {
                        break;
                    };
                    let mut known = if deep {
                        Known::default()
                    } else {
                        let ids = known.shapes.iter().filter_map(|&ty| types.as_sum(ty));
                        let ids = ids.filter(|&id| self.sum_decl(id) == v.decl);
                        self.known(ids.chain([v.sum]).filter_map(payload))
                    };
                    grow(|| self.refinements(param, &mut known, item, at, depth, walk))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Returns the declaration that the struct type `s` instantiates.
    fn struct_decl(&self, s: StructId) -> StructId {
        self.c.types.structs[s.index()].decl.unwrap_or(s)
    }

    /// Returns the declaration that the sum type `s` instantiates.
    fn sum_decl(&self, s: SumId) -> SumId {
        self.c.types.sums[s.index()].decl.unwrap_or(s)
    }

    /// Returns what a value satisfies that was checked for each of `types`.
    fn known(&self, types: impl IntoIterator<Item = TypeId>) -> Known {
        let mut known = Known::default();
        for ty in types {
            self.learn(&mut known, ty);
        }
        known
    }

    /// Adds to `known` what a value satisfies that was checked for `ty`,
    /// with the parameter types of its predicates, which it was checked for
    /// as well.
    fn learn(&self, known: &mut Known, ty: TypeId) {
        let mut current = self.c.types.resolve(ty);
        loop {
            match self.c.types.get(current) {
                Type::Refined(base, refinement) => {
                    let all = (*refinement, usize::MAX);
                    if !known.refinements.contains(&all) {
                        known.refinements.push(all);
                        let def = &self.c.types.refinements[refinement.index()];
                        for predicate in &def.predicates {
                            if let Predicate::Call { function, .. } = predicate
                                && let Some(param) = self.parameters(*function).first()
                            {
                                grow(|| self.learn(known, param.ty));
                            }
                        }
                    }
                    current = *base;
                }
                Type::Option(inner) => current = *inner,
                _ => break,
            }
            current = self.c.types.resolve(current);
        }
        if !known.shapes.contains(&current) {
            known.shapes.push(current);
        }
    }

    /// Returns whether a refinement is anywhere inside `ty`, which may be
    /// recursive.
    pub(crate) fn is_refined(&self, ty: TypeId) -> bool {
        self.c.contents.is_refined(ty)
    }

    /// Returns whether an instantiation of a generic type is anywhere inside
    /// `ty`.
    pub(crate) fn is_instantiated(&self, ty: TypeId) -> bool {
        self.c.contents.is_instantiated(ty)
    }

    /// Returns what is known of the parts of a value that `part` picks from
    /// its types.
    fn known_inside(&self, known: &Known, part: impl Fn(&Type) -> Option<TypeId>) -> Known {
        let types = &self.c.types;
        self.known(known.shapes.iter().filter_map(|&ty| part(types.get(ty))))
    }

    /// Returns the diagnostic of the first predicate of a refinement that
    /// `value` violates, apart from the predicates that `known` holds. A
    /// function that is a predicate checks the value against its parameter
    /// first, and what it checked is added to `known`.
    fn violation(
        &mut self,
        refinement: RefinementId,
        known: &mut Known,
        value: &Val,
        at: SourceSpan,
        walk: &mut Walk,
    ) -> R<Option<FileDiagnostic>> {
        let refinements = &self.c.types.refinements;
        let def = &refinements[refinement.index()];
        let (file, span) = (def.file, def.span);
        let mut calls = false;
        for (index, predicate) in def.predicates.iter().enumerate() {
            if known.refinements.iter().any(|&(other, count)| {
                other == refinement && index < count
                    || !predicate.has_arguments()
                        && refinements[other.index()]
                            .predicates
                            .iter()
                            .take(count)
                            .any(|other| other == predicate)
            }) {
                continue;
            }
            if let Predicate::Call { function, .. } = predicate
                && let Some(param) = self.parameters(*function).first()
            {
                calls = true;
                let outer = std::mem::take(&mut walk.found);
                self.enter(at)?;
                let checked = match self.is_refined(param.ty) {
                    true => {
                        grow(|| self.refinements(param.ty, known, value, at, Depth::Values, walk))
                    }
                    false => Ok(()),
                };
                self.leave();
                let found = std::mem::replace(&mut walk.found, outer);
                if let Err(stop) = checked {
                    return Err(self.keep_found(stop, found.into_iter().take(1)));
                }
                if let Some(first) = found.into_iter().next() {
                    return Ok(Some(first));
                }
                self.learn(known, param.ty);
            }
            let Some(detail) = self.predicate(predicate, value, file, at)? else {
                if calls {
                    known.refinements.push((refinement, index + 1));
                }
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

    /// Returns the parameters of the function `g`.
    fn parameters(&self, g: GlobalId) -> &'c [ParamDef] {
        match &self.c.globals[g.index()].kind {
            GlobalKind::Fn(sig) => &sig.params,
            GlobalKind::Let(_) => &[],
        }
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
        let (file, name) = (def.file, &def.name);
        for check in &def.checks {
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
            match self.unit(&cx, e)? {
                Val::Bool(true) | Val::Unknown => continue,
                Val::Bool(false) => {}
                _ => return Err(self.bug(file, e.syntax().span(), "a check is not a `Bool`")),
            }
            let e = self.expr_at(unit, check.message)?;
            let failure = |message: String| {
                Diagnostic::error(
                    "E0806",
                    at.span,
                    format!("a check of `{name}` fails", name = name.show()),
                )
                .with_label(Some(at.file), at.span, message)
                .with_label(Some(file), check.span, "check declared here")
            };
            let message = match self.statement_unit(&cx, e) {
                Ok(Val::Str(message)) => message.to_string(),
                Ok(Val::Unknown) => UNKNOWN_MESSAGE.to_owned(),
                Ok(_) => return Err(self.bug(file, e.syntax().span(), "a message is not a `Str`")),
                Err(stop) => {
                    if matches!(&stop, Stop::Stop(stop) if stop.diagnostic.is_limit()) {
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
        self.charge_copy(value, at)?;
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
        self.charge_texts([value], at)?;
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
                if !x.is_outside(*start, *end, *inclusive) {
                    return Ok(None);
                }
                let range = range_text(*start, *end, *inclusive);
                Ok(Some(if *measured {
                    format!("the length {x} is not in {range}")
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
                if let Ok(compiled) = self.pattern(pattern, at)?
                    && self.is_match(&compiled, text, at)?
                {
                    return Ok(None);
                }
                Ok(Some(format!(
                    "{} does not match `{pattern}`",
                    self.describe_value(value, at)?
                )))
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
                let params = self.parameters(*function).iter().skip(1);
                for (&node, param) in args.iter().zip(params) {
                    let e = self.expr_at(unit, node)?;
                    let value = self.unit(&cx, e)?;
                    self.refine(param.ty, &value, cx.at(e.syntax().span()))?;
                    values.push(value);
                }
                let name = self.c.globals[function.index()].name.clone();
                match self.call_global(*function, &values, at)? {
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
    pub(super) fn check_refs(&mut self, root: &Val, public: Option<&Value>) -> R<()> {
        self.refs_inside(root, &mut Vec::new(), root, public, &mut BTreeMap::new())
    }

    /// Checks the references inside `value`, where `path` is its path inside
    /// `root`. `targets` keeps the labels that a reference to each struct may
    /// name.
    fn refs_inside(
        &mut self,
        value: &Val,
        path: &mut Vec<String>,
        root: &Val,
        public: Option<&Value>,
        targets: &mut BTreeMap<StructId, Option<BTreeSet<String>>>,
    ) -> R<()> {
        let types = &self.c.types;
        let mut nested = |key: Option<String>, item: &Val| {
            let depth = path.len();
            path.extend(key);
            let checked = grow(|| self.refs_inside(item, path, root, public, targets));
            path.truncate(depth);
            checked
        };
        match value {
            Val::Ref(r) => {
                let labels = targets
                    .entry(r.target)
                    .or_insert_with(|| self.target_labels(root, public, r.target));
                match labels {
                    Some(labels) if !labels.contains(&r.label) => self.dangling(r, path, labels)?,
                    _ => {}
                }
            }
            Val::List(s) | Val::Set(s) => {
                for item in &s.items {
                    nested(None, item)?;
                }
            }
            Val::Map(m) => {
                for (key, item) in &m.entries {
                    nested(Some(key.text(types)), item)?;
                }
            }
            Val::Struct(s) => {
                for (f, item) in types.structure(s.id).fields.iter().zip(&s.fields) {
                    nested(Some(f.name.clone()), item)?;
                }
            }
            Val::Variant(v) => {
                let variant = types.sum(v.sum).variants.get(v.index as usize);
                let params = variant.and_then(|v| v.fields.as_ref());
                for (p, item) in params.into_iter().flatten().zip(&v.fields) {
                    nested(Some(p.name.clone()), item)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Reports the reference `r` at `path`, which names none of `labels`. The
    /// report counts as a copied part with the text of its path and label.
    fn dangling(&mut self, r: &RefVal, path: &[String], labels: &BTreeSet<String>) -> R<()> {
        let text = path.iter().map(String::len).sum::<usize>() + r.label.len();
        let at = SourceSpan {
            file: r.file,
            span: r.span,
        };
        self.hold(Size::scalar(text as u64).bytes(), at)?;
        let (kind, name) = self.target_kind(r.target);
        let help = did_you_mean(&r.label, labels.iter().map(String::as_str));
        let subject = if path.is_empty() {
            "a reference".to_owned()
        } else {
            format!("`{}`", AttrPath::new(path.iter().cloned()))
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
        self.tables.errors.push(FileDiagnostic {
            file: Some(r.file),
            diagnostic,
        });
        Ok(())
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
        if public.is_none() && self.c.is_from_older_interface() {
            return None;
        }
        let mut labels = BTreeSet::new();
        if let Some(steps) = self.c.ref_target(target) {
            let mut current = Some(root.clone());
            for step in steps {
                current = match current {
                    Some(Val::Struct(s)) => s.fields.get(step).cloned(),
                    Some(Val::Unknown) => return None,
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
    /// the struct, as a message shows them.
    fn target_kind(&self, target: StructId) -> (String, String) {
        let name = self.c.types.structure(target).name.show();
        let mut kind = name.clone();
        if let Some(steps) = self.c.ref_target(target) {
            let mut current = self.root;
            for step in steps {
                let Some(s) = current else {
                    break;
                };
                let Some(field) = self.c.types.structure(s).fields.get(step) else {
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

    /// Collects the symbols inside `value` with the path of the value
    /// that holds each, where `path` is the path of `value`. Each counts as a
    /// copied part with its text and the text of its type and path.
    fn collect_symbols(
        &mut self,
        value: &Val,
        path: &mut Vec<String>,
        out: &mut Vec<Symbol>,
    ) -> R<()> {
        let types = &self.c.types;
        let mut nested = |key: String, item: &Val, path: &mut Vec<String>| {
            path.push(key);
            let collected = grow(|| self.collect_symbols(item, path, out));
            path.pop();
            collected
        };
        match value {
            Val::Symbol(s) => {
                let at = SourceSpan {
                    file: s.file,
                    span: s.span,
                };
                let ty = types.symbols.get(s.ty.index());
                let ty = ty.map_or("", |def| def.name.as_str());
                let keys = path.iter().map(String::len).sum::<usize>();
                let text = ty.len() + s.text.len() + keys;
                self.hold(Size::scalar(text as u64).bytes(), at)?;
                out.push(Symbol {
                    ty: ty.to_owned(),
                    text: s.text.clone(),
                    path: AttrPath::new(path.iter().cloned()),
                    at,
                });
            }
            Val::List(s) | Val::Set(s) => {
                for (i, item) in s.items.iter().enumerate() {
                    nested(i.to_string(), item, path)?;
                }
            }
            Val::Map(m) => {
                for (key, item) in &m.entries {
                    nested(key.text(types), item, path)?;
                }
            }
            Val::Struct(s) => {
                let def = types.structure(s.id);
                for (f, item) in def.fields.iter().zip(&s.fields) {
                    nested(f.name.clone(), item, path)?;
                }
            }
            Val::Variant(v) => {
                let Some(variant) = types.sum(v.sum).variants.get(v.index as usize) else {
                    return Ok(());
                };
                path.push(variant.name.clone());
                for (p, item) in variant.fields.iter().flatten().zip(&v.fields) {
                    nested(p.name.clone(), item, path)?;
                }
                path.pop();
            }
            _ => {}
        }
        Ok(())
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

/// What a value satisfies already, because it was checked for other types.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct Known {
    /// The refinements at the top of those types, each with how many of its
    /// predicates are known to hold, counted from the first.
    refinements: Vec<(RefinementId, usize)>,
    /// Those types without the refinements and options at their top.
    shapes: Vec<TypeId>,
}

/// One check of a value: what it found and what it has been through.
#[derive(Debug, Default)]
struct Walk {
    found: Vec<FileDiagnostic>,
    /// The checks of the insides of shared values, by the address of the
    /// value, the type and the depth it was checked for, and what was known of
    /// it.
    seen: HashMap<(usize, TypeId, Depth, Known), Inside>,
}

/// The check of the inside of a value that others share.
#[derive(Debug)]
struct Inside {
    /// What the check took.
    spent: Spent,
    /// The first violation it found. One is enough for the places that hold
    /// the value again, whose number can double with each level.
    violation: Option<FileDiagnostic>,
}

/// How far into a value refinements are checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Depth {
    /// Only the refinements of the type itself.
    Top,
    /// Also those of the elements of collections and options, of the keys of
    /// maps, and those that the fields of a struct or variant gain, when it
    /// was built for another instantiation of its type.
    Values,
    /// Also those of the fields of every struct and variant inside.
    Fields,
    /// Only those that the fields of structs and variants gain, wherever in
    /// the value they are.
    Nominals,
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

/// Returns whether a type that `is_match` accepts is anywhere inside `ty`,
/// which may be recursive.
fn contains(types: &Types, ty: TypeId, is_match: impl Fn(&Type) -> bool) -> bool {
    let mut reached = BTreeSet::from([ty]);
    let mut pending = vec![ty];
    while let Some(next) = pending.pop() {
        if is_match(types.get(next)) {
            return true;
        }
        parts(types, types.get(next), &mut |part| {
            if reached.insert(part) {
                pending.push(part);
            }
        });
    }
    false
}

#[cfg(test)]
#[path = "finish_tests.rs"]
mod tests;
