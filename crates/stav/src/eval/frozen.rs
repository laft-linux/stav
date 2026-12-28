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
        set: Option<Vec<bool>>,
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
                    set: s.set.as_ref().map(|set| set.to_vec()),
                },
                Val::Tag(sum, _, index) => Frozen::Tag(*sum, *index),
                Val::Variant(v) => Frozen::Variant {
                    sum: v.sum,
                    index: v.index,
                    fields: values(&v.fields)?,
                    set: v.set.clone(),
                },
                Val::Fn(_) | Val::Part(_) | Val::Capability(_) | Val::Unknown => return None,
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
    ///
    /// The slots of each collection are priced before its elements are
    /// read, so a copy that its slot counts put over the budget is refused
    /// after reading no more elements than the remaining steps allow.
    pub(crate) fn check(&self, eval: &Eval<'_>, at: SourceSpan) -> R<()> {
        let mut cost = Cost::default();
        let depth = self.cost(eval, at, &mut cost)?;
        eval.check_collection(cost.max_len, depth, at)?;
        eval.check_string(cost.max_string, at)
    }

    /// Adds what copying the value charges to `cost`, stopping as soon as
    /// the sum exceeds the budget, and returns the depth of the value.
    fn cost(&self, eval: &Eval<'_>, at: SourceSpan, cost: &mut Cost) -> R<u32> {
        grow(|| {
            Ok(match self {
                Frozen::Bytes(bytes) => {
                    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
                    cost.add(eval, len / 64, len, at)?;
                    0
                }
                Frozen::Str(text) | Frozen::FnName(text) => {
                    eval.check_string(text.len(), at)?;
                    cost.max_string = cost.max_string.max(text.len());
                    let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
                    cost.add(eval, len / 64, len, at)?;
                    0
                }
                Frozen::List(items)
                | Frozen::Set(items)
                | Frozen::Struct { fields: items, .. }
                | Frozen::Variant { fields: items, .. } => {
                    cost.slots(eval, items.len(), at)?;
                    if matches!(self, Frozen::Set(_)) {
                        cost.texts(eval, items, at)?;
                    }
                    let mut depth = 0u32;
                    for (i, item) in items.iter().enumerate() {
                        eval.loop_check(i, at)?;
                        depth = depth.max(item.cost(eval, at, cost)?);
                    }
                    depth.saturating_add(1)
                }
                Frozen::Map(entries) => {
                    cost.slots(eval, entries.len(), at)?;
                    cost.texts(eval, entries.iter().map(|(key, _)| key), at)?;
                    let mut depth = 0u32;
                    for (i, (key, item)) in entries.iter().enumerate() {
                        eval.loop_check(i, at)?;
                        for value in [key, item] {
                            depth = depth.max(value.cost(eval, at, cost)?);
                        }
                    }
                    depth.saturating_add(1)
                }
                _ => 0,
            })
        })
    }
}

/// The steps and bytes that copying the parts of a frozen value priced so
/// far charges, and the longest collection and string among them.
#[derive(Default)]
struct Cost {
    steps: u64,
    bytes: u64,
    max_len: usize,
    max_string: usize,
}

impl Cost {
    /// Adds `steps` and `bytes`, and stops when the sum no longer fits the
    /// remaining budget.
    fn add(&mut self, eval: &Eval<'_>, steps: u64, bytes: u64, at: SourceSpan) -> R<()> {
        self.steps = self.steps.saturating_add(steps);
        self.bytes = self.bytes.saturating_add(bytes);
        eval.check_budget(self.steps, self.bytes, at)
    }

    /// Adds the slots of a collection of `len` values.
    fn slots(&mut self, eval: &Eval<'_>, len: usize, at: SourceSpan) -> R<()> {
        eval.check_collection(len, 0, at)?;
        self.max_len = self.max_len.max(len);
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        self.add(
            eval,
            len.saturating_add(len / 4),
            super::collection_bytes(len),
            at,
        )
    }

    /// Adds the steps of reading the elements of a set or the keys of a map,
    /// as [`Eval::charge_texts`] counts them.
    fn texts<'f>(
        &mut self,
        eval: &Eval<'_>,
        items: impl IntoIterator<Item = &'f Frozen>,
        at: SourceSpan,
    ) -> R<()> {
        let steps = items
            .into_iter()
            .map(|item| match item {
                Frozen::Str(text) | Frozen::FnName(text) => text.len(),
                Frozen::Path { rel, .. } => rel.len(),
                Frozen::Symbol { text, .. } => text.len(),
                Frozen::Ref { label, .. } => label.len(),
                _ => 0,
            })
            .fold(0u64, |steps, len| steps.saturating_add(len as u64 / 64));
        self.add(eval, steps, 0, at)
    }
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
