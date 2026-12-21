//! Frozen top-level values.
//!
//! A prepared program keeps the value of every top-level `let` that has a
//! value form. The values live in [`Frozen`], an owned form with no `Rc` and
//! no `Cell`, so that a prepared program can be shared between threads. A
//! call copies a frozen value into its own evaluation the first time it reads
//! it, and is charged for the copy as for any value it builds.

use std::rc::Rc;

use super::val::{PathVal, RefVal, SymbolVal, Val};
use super::{Eval, R, grow};
use crate::check::FileId;
use crate::check::types::{StructId, SumId, SymbolId};
use crate::span::{SourceSpan, Span};

/// The value of a top-level `let`, in an owned form that can cross threads.
#[derive(Debug, Clone)]
pub(crate) enum Frozen {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    /// The canonical address of a top-level function.
    FnName(String),
    Path {
        root: usize,
        rel: String,
    },
    Symbol {
        ty: SymbolId,
        text: String,
        file: FileId,
        span: Span,
    },
    Ref {
        target: StructId,
        label: String,
        file: FileId,
        span: Span,
    },
    List(Vec<Frozen>),
    Set(Vec<Frozen>),
    Map(Vec<(Frozen, Frozen)>),
    Struct {
        id: StructId,
        fields: Vec<Frozen>,
        set: Vec<bool>,
    },
    Tag(SumId, u32),
    Variant {
        sum: SumId,
        index: u32,
        fields: Vec<Frozen>,
        set: Vec<bool>,
    },
}

impl Drop for Frozen {
    fn drop(&mut self) {
        match self {
            Frozen::List(items) | Frozen::Set(items) => drop_values(std::mem::take(items)),
            Frozen::Map(entries) => {
                let entries = std::mem::take(entries);
                drop_values(entries.into_iter().flat_map(|(key, item)| [key, item]));
            }
            Frozen::Struct { fields, .. } => drop_values(std::mem::take(fields)),
            Frozen::Variant { fields, .. } => drop_values(std::mem::take(fields)),
            _ => {}
        }
    }
}

/// Drops frozen values without recursing through the native stack, so that
/// a program with a value at the depth limit is released on any stack.
fn drop_values(items: impl IntoIterator<Item = Frozen>) {
    let mut work = Vec::new();
    for item in items {
        queue(item, &mut work);
    }
    while let Some(mut item) = work.pop() {
        match &mut item {
            Frozen::List(items) | Frozen::Set(items) => {
                for child in items.drain(..) {
                    queue(child, &mut work);
                }
            }
            Frozen::Map(entries) => {
                for (key, value) in entries.drain(..) {
                    queue(key, &mut work);
                    queue(value, &mut work);
                }
            }
            Frozen::Struct { fields, .. } => {
                for child in fields.drain(..) {
                    queue(child, &mut work);
                }
            }
            Frozen::Variant { fields, .. } => {
                for child in fields.drain(..) {
                    queue(child, &mut work);
                }
            }
            _ => {}
        }
        drop(item);
    }
}

fn queue(value: Frozen, work: &mut Vec<Frozen>) {
    match value {
        Frozen::List(_)
        | Frozen::Set(_)
        | Frozen::Map(_)
        | Frozen::Struct { .. }
        | Frozen::Variant { .. } => work.push(value),
        _ => {}
    }
}

impl Frozen {
    /// Returns the frozen form of `value`, or `None` when its value holds a
    /// function, a part or a capability.
    pub(crate) fn of(value: &Val) -> Option<Frozen> {
        grow(|| {
            Some(match value {
                Val::None => Frozen::None,
                Val::Bool(b) => Frozen::Bool(*b),
                Val::Int(i) => Frozen::Int(*i),
                Val::Float(f) => Frozen::Float(*f),
                Val::Bytes(bytes) => Frozen::Bytes(bytes.to_vec()),
                Val::Str(s) => Frozen::Str(s.to_string()),
                Val::FnName(s) => Frozen::FnName(s.to_string()),
                Val::Path(p) => Frozen::Path {
                    root: p.root,
                    rel: p.rel.clone(),
                },
                Val::Symbol(s) => Frozen::Symbol {
                    ty: s.ty,
                    text: s.text.clone(),
                    file: s.file,
                    span: s.span,
                },
                Val::Ref(r) => Frozen::Ref {
                    target: r.target,
                    label: r.label.clone(),
                    file: r.file,
                    span: r.span,
                },
                Val::List(s) => Frozen::List(values(&s.items)?),
                Val::Set(s) => Frozen::Set(values(&s.items)?),
                Val::Map(m) => Frozen::Map(
                    m.entries
                        .iter()
                        .map(|(key, item)| Some((Frozen::of(key)?, Frozen::of(item)?)))
                        .collect::<Option<Vec<_>>>()?,
                ),
                Val::Struct(s) => Frozen::Struct {
                    id: s.id,
                    fields: values(&s.fields)?,
                    set: s.set.clone(),
                },
                Val::Tag(sum, _, index) => Frozen::Tag(*sum, *index),
                Val::Variant(v) => Frozen::Variant {
                    sum: v.sum,
                    index: v.index,
                    fields: values(&v.fields)?,
                    set: v.set.clone(),
                },
                Val::Fn(_) | Val::Part(_) | Val::Capability(_) => return None,
            })
        })
    }

    /// Builds the value in `eval`, charging the copy under its limits.
    pub(crate) fn to_val(&self, eval: &mut Eval<'_>, at: SourceSpan) -> R<Val> {
        grow(|| {
            Ok(match self {
                Frozen::None => Val::None,
                Frozen::Bool(b) => Val::Bool(*b),
                Frozen::Int(i) => Val::Int(*i),
                Frozen::Float(f) => Val::Float(*f),
                Frozen::Bytes(bytes) => eval.new_bytes(bytes, at)?,
                Frozen::Str(s) => eval.new_str(s.clone(), at)?,
                Frozen::FnName(s) => eval.new_fn_name(s.clone(), at)?,
                Frozen::Path { root, rel } => Val::Path(Rc::new(PathVal {
                    root: *root,
                    rel: rel.clone(),
                })),
                Frozen::Symbol {
                    ty,
                    text,
                    file,
                    span,
                } => Val::Symbol(Rc::new(SymbolVal {
                    ty: *ty,
                    text: text.clone(),
                    file: *file,
                    span: *span,
                })),
                Frozen::Ref {
                    target,
                    label,
                    file,
                    span,
                } => Val::Ref(Rc::new(RefVal {
                    target: *target,
                    label: label.clone(),
                    file: *file,
                    span: *span,
                })),
                Frozen::List(items) => {
                    let items = to_vals(eval, items, at)?;
                    eval.new_list(items, at)?
                }
                Frozen::Set(items) => {
                    let items = to_vals(eval, items, at)?;
                    eval.new_set(items, at)?
                }
                Frozen::Map(entries) => {
                    let mut out = Vec::with_capacity(entries.len());
                    for (i, (key, item)) in entries.iter().enumerate() {
                        eval.loop_check(i, at)?;
                        out.push((key.to_val(eval, at)?, item.to_val(eval, at)?));
                    }
                    eval.new_map(out, at)?
                }
                Frozen::Struct { id, fields, set } => {
                    let fields = to_vals(eval, fields, at)?;
                    eval.new_struct_set(*id, fields, set.clone(), at)?
                }
                Frozen::Tag(sum, index) => Val::Tag(
                    *sum,
                    eval.c.types.sums[sum.index()].decl.unwrap_or(*sum),
                    *index,
                ),
                Frozen::Variant {
                    sum,
                    index,
                    fields,
                    set,
                } => {
                    let fields = to_vals(eval, fields, at)?;
                    eval.new_variant_set(*sum, *index as usize, Some((fields, set.clone())), at)?
                }
            })
        })
    }

    /// Checks that copying the value fits the call's limits, before any
    /// allocation or string copy happens.
    pub(crate) fn check(&self, eval: &Eval<'_>, at: SourceSpan) -> R<()> {
        let mut max_len = 0;
        let mut max_string = 0;
        let (depth, steps, bytes) = self.cost(eval, at, &mut max_len, &mut max_string)?;
        eval.check_collection(max_len, depth, at)?;
        eval.check_string(max_string, at)?;
        eval.check_budget(steps, bytes, at)
    }

    /// Returns the depth, the steps and the bytes that copying the value
    /// charges, and the longest collection and string it holds.
    fn cost(
        &self,
        eval: &Eval<'_>,
        at: SourceSpan,
        max_len: &mut usize,
        max_string: &mut usize,
    ) -> R<(u32, u64, u64)> {
        grow(|| {
            Ok(match self {
                Frozen::Bytes(bytes) => (0, bytes.len() as u64 / 64, bytes.len() as u64),
                Frozen::Str(text) | Frozen::FnName(text) => {
                    eval.check_string(text.len(), at)?;
                    *max_string = (*max_string).max(text.len());
                    let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
                    (0, len / 64, len)
                }
                Frozen::List(items) | Frozen::Set(items) | Frozen::Struct { fields: items, .. } => {
                    eval.check_collection(items.len(), 0, at)?;
                    let (depth, steps, bytes) = container(eval, at, items, max_len, max_string)?;
                    *max_len = (*max_len).max(items.len());
                    collection_cost(items.len(), depth, steps, bytes)
                }
                Frozen::Variant { fields, .. } => {
                    eval.check_collection(fields.len(), 0, at)?;
                    let (depth, steps, bytes) = container(eval, at, fields, max_len, max_string)?;
                    *max_len = (*max_len).max(fields.len());
                    collection_cost(fields.len(), depth, steps, bytes)
                }
                Frozen::Map(entries) => {
                    eval.check_collection(entries.len(), 0, at)?;
                    let mut depth = 0u32;
                    let mut steps = 0u64;
                    let mut bytes = 0u64;
                    for (i, (key, item)) in entries.iter().enumerate() {
                        eval.loop_check(i, at)?;
                        for value in [key, item] {
                            let (d, s, b) = value.cost(eval, at, max_len, max_string)?;
                            depth = depth.max(d);
                            steps = steps.saturating_add(s);
                            bytes = bytes.saturating_add(b);
                        }
                    }
                    *max_len = (*max_len).max(entries.len());
                    collection_cost(entries.len(), depth, steps, bytes)
                }
                _ => (0, 0, 0),
            })
        })
    }
}

/// Returns the cost of a collection that holds `len` values of the given
/// child depth, steps and bytes.
fn collection_cost(len: usize, depth: u32, steps: u64, bytes: u64) -> (u32, u64, u64) {
    let len = u64::try_from(len).unwrap_or(u64::MAX);
    (
        depth.saturating_add(1),
        steps.saturating_add(len).saturating_add(len / 4),
        bytes.saturating_add(len.saturating_mul(16)),
    )
}

fn container(
    eval: &Eval<'_>,
    at: SourceSpan,
    items: &[Frozen],
    max_len: &mut usize,
    max_string: &mut usize,
) -> R<(u32, u64, u64)> {
    let mut depth = 0u32;
    let mut steps = 0u64;
    let mut bytes = 0u64;
    for (i, item) in items.iter().enumerate() {
        eval.loop_check(i, at)?;
        let (d, s, b) = item.cost(eval, at, max_len, max_string)?;
        depth = depth.max(d);
        steps = steps.saturating_add(s);
        bytes = bytes.saturating_add(b);
    }
    Ok((depth, steps, bytes))
}

fn values(items: &[Val]) -> Option<Vec<Frozen>> {
    items.iter().map(Frozen::of).collect()
}

fn to_vals(eval: &mut Eval<'_>, items: &[Frozen], at: SourceSpan) -> R<Vec<Val>> {
    let mut out = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        eval.loop_check(i, at)?;
        out.push(item.to_val(eval, at)?);
    }
    Ok(out)
}
