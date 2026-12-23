//! Values while a program is evaluated.
//!
//! Evaluation works on [`Val`], which shares its parts through reference
//! counting so that copying a value is cheap, refers to declarations by
//! their identifiers, and can hold functions and parts. The final value is
//! converted to the public [`Value`] once merging is done.

use std::any::Any;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ops::Range;
use std::rc::Rc;

use super::body::Pending;
use super::env::Env;
use super::grow;
use super::merge::Seg;
use crate::check::model::UnitId;
use crate::check::types::{GlobalId, HostId, StructId, SumId, SymbolId, Types};
use crate::check::{FileId, ImportRoot};
use crate::host_fn::Capability;
use crate::span::Span;
use crate::value::Value;

/// A value during evaluation.
#[derive(Debug, Clone)]
pub(crate) enum Val {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Rc<str>),
    Bytes(Rc<Vec<u8>>),
    Path(Rc<PathVal>),
    Symbol(Rc<SymbolVal>),
    Ref(Rc<RefVal>),
    List(Rc<Seq>),
    /// Elements in canonical order, without duplicates.
    Set(Rc<Seq>),
    /// Entries in canonical key order. Keys are strings or nullary
    /// variants.
    Map(Rc<MapVal>),
    Struct(Rc<StructVal>),
    /// A variant without payload: its sum type, its declaration and the
    /// variant's index.
    Tag(SumId, SumId, u32),
    /// A variant with payload.
    Variant(Rc<VariantVal>),
    Fn(Rc<FnVal>),
    /// The name of a top-level function, as its canonical address.
    FnName(Rc<str>),
    Part(Rc<PartVal>),
    /// A capability of an opaque type.
    Capability(Capability<dyn Any + Send + Sync>),
    /// A value that only the application can supply. Only a validation makes
    /// one, and it never reaches a [`Value`].
    Unknown,
}

/// How far a value depends on an unknown one. Only a validation tracks it,
/// and an evaluation leaves every value at [`Holds::Known`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Holds {
    /// Nothing about the value is unknown.
    #[default]
    Known,
    /// A function or a part inside the value captured an unknown value.
    Captured,
    /// The value is unknown, or an unknown value is inside it.
    Unknown,
}

/// A path literal resolved inside its import root.
#[derive(Debug)]
pub(crate) struct PathVal {
    pub(crate) root: usize,
    /// The normalized path inside the root, empty for the root itself.
    pub(crate) rel: String,
}

/// A value of a host symbol type, with the place that produced it.
#[derive(Debug)]
pub(crate) struct SymbolVal {
    pub(crate) ty: SymbolId,
    pub(crate) text: String,
    pub(crate) file: FileId,
    pub(crate) span: Span,
}

/// A reference label, with the place that wrote it.
#[derive(Debug)]
pub(crate) struct RefVal {
    pub(crate) target: StructId,
    pub(crate) label: String,
    pub(crate) file: FileId,
    pub(crate) span: Span,
}

/// The elements of a list or set.
#[derive(Debug)]
pub(crate) struct Seq {
    pub(crate) items: Vec<Val>,
    pub(crate) depth: u32,
    /// See [`Val::size`].
    pub(crate) size: u64,
    pub(crate) holds: Holds,
}

#[derive(Debug)]
pub(crate) struct MapVal {
    pub(crate) entries: Vec<(Val, Val)>,
    pub(crate) depth: u32,
    /// See [`Val::size`].
    pub(crate) size: u64,
    pub(crate) holds: Holds,
}

#[derive(Debug)]
pub(crate) struct StructVal {
    pub(crate) id: StructId,
    /// The declaration both this value and a value of another
    /// instantiation share.
    pub(crate) decl: StructId,
    pub(crate) fields: Vec<Val>,
    /// Which fields were set, as opposed to taken from their declared
    /// defaults. Contributing the value contributes only the set ones.
    pub(crate) set: Vec<bool>,
    pub(crate) depth: u32,
    /// See [`Val::size`].
    pub(crate) size: u64,
    pub(crate) holds: Holds,
}

#[derive(Debug)]
pub(crate) struct VariantVal {
    pub(crate) sum: SumId,
    /// The declaration both this value and a value of another
    /// instantiation share.
    pub(crate) decl: SumId,
    pub(crate) index: u32,
    pub(crate) fields: Vec<Val>,
    /// Which payload fields were given, as opposed to defaulted.
    pub(crate) set: Vec<bool>,
    pub(crate) depth: u32,
    /// See [`Val::size`].
    pub(crate) size: u64,
    pub(crate) holds: Holds,
}

/// One thing waiting to be dropped without recursing through the native
/// stack: a value, or the root of an environment trie.
enum Work {
    Value(Val),
    Env(Rc<super::env::Node>),
}

/// Drops the elements of a collection without recursing through the native
/// stack, so that a value at the depth limit is released on any stack.
fn drop_items(items: impl IntoIterator<Item = Val>) {
    let mut work = Vec::new();
    for item in items {
        queue(item, &mut work);
    }
    drop_work(work);
}

/// Drops an environment trie and everything its bindings hold without
/// recursing through the native stack.
pub(crate) fn drop_env(root: Rc<super::env::Node>) {
    drop_work(vec![Work::Env(root)]);
}

fn drop_work(mut work: Vec<Work>) {
    use super::env::Slot;
    while let Some(item) = work.pop() {
        match item {
            Work::Value(value) => match value {
                Val::List(rc) | Val::Set(rc) => {
                    if let Ok(mut seq) = Rc::try_unwrap(rc) {
                        for item in seq.items.drain(..) {
                            queue(item, &mut work);
                        }
                    }
                }
                Val::Map(rc) => {
                    if let Ok(mut map) = Rc::try_unwrap(rc) {
                        for (key, item) in map.entries.drain(..) {
                            queue(key, &mut work);
                            queue(item, &mut work);
                        }
                    }
                }
                Val::Struct(rc) => {
                    if let Ok(mut structure) = Rc::try_unwrap(rc) {
                        for item in structure.fields.drain(..) {
                            queue(item, &mut work);
                        }
                    }
                }
                Val::Variant(rc) => {
                    if let Ok(mut variant) = Rc::try_unwrap(rc) {
                        for item in variant.fields.drain(..) {
                            queue(item, &mut work);
                        }
                    }
                }
                Val::Fn(rc) => {
                    if let Ok(FnVal::Lambda { env, .. }) = Rc::try_unwrap(rc)
                        && let Some(root) = env.into_root()
                    {
                        work.push(Work::Env(root));
                    }
                }
                _ => {}
            },
            Work::Env(rc) => {
                if let Ok(node) = Rc::try_unwrap(rc) {
                    match node {
                        super::env::Node::Branch { children, .. } => {
                            for child in children.into_iter().flatten() {
                                work.push(Work::Env(child));
                            }
                        }
                        super::env::Node::Leaf(slot) => match slot {
                            Slot::Ready(value) => queue(value, &mut work),
                            Slot::Late(late) => {
                                if let Ok(late) = Rc::try_unwrap(late)
                                    && let Some(root) = late.env.into_root()
                                {
                                    work.push(Work::Env(root));
                                }
                            }
                        },
                    }
                }
            }
        }
    }
}

/// Adds a value that holds others to the drop worklist, and drops one that
/// does not.
fn queue(value: Val, work: &mut Vec<Work>) {
    match value {
        Val::List(_)
        | Val::Set(_)
        | Val::Map(_)
        | Val::Struct(_)
        | Val::Variant(_)
        | Val::Fn(_) => {
            work.push(Work::Value(value));
        }
        _ => {}
    }
}

impl Drop for Seq {
    fn drop(&mut self) {
        drop_items(std::mem::take(&mut self.items));
    }
}

impl Drop for MapVal {
    fn drop(&mut self) {
        let entries = std::mem::take(&mut self.entries);
        drop_items(entries.into_iter().flat_map(|(key, item)| [key, item]));
    }
}

impl Drop for StructVal {
    fn drop(&mut self) {
        drop_items(std::mem::take(&mut self.fields));
    }
}

impl Drop for VariantVal {
    fn drop(&mut self) {
        drop_items(std::mem::take(&mut self.fields));
    }
}

/// A function value.
#[derive(Debug)]
pub(crate) enum FnVal {
    Global(GlobalId),
    /// A host function of an imported host module.
    Host(HostId),
    /// A lambda with the bindings it captured.
    Lambda {
        unit: UnitId,
        node: usize,
        env: Env,
    },
}

/// A part value: the contributions of a `part { }` body, with paths
/// relative to the part's struct, and the parts included into it.
#[derive(Debug)]
pub(crate) struct PartVal {
    /// The identity of the part. Evaluation is pure, so the `part { }`
    /// expression that made a part and the environment it was evaluated in
    /// decide its contributions. Every evaluation with an equal
    /// environment gives the same identity.
    pub(crate) id: u32,
    pub(crate) contributions: Vec<Pending>,
    /// The parts included into the body, outer ones before the ones
    /// included into them.
    pub(crate) nested: Vec<Nested>,
    /// Whether the environment of the part captured an unknown value, so
    /// that the identity of the part is not certain.
    pub(crate) holds: Holds,
}

/// The identity of an included part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PartId {
    /// A part file.
    File(FileId),
    /// A part value, by [`PartVal::id`].
    Value(u32),
}

/// A part included into the body of another part.
#[derive(Debug, Clone)]
pub(crate) struct Nested {
    /// The path of the including block, relative to the outer part.
    pub(crate) base: Vec<Seg>,
    pub(crate) part: PartId,
    /// The index of the nested part this one was included into, if any.
    pub(crate) parent: Option<usize>,
    /// The contributions of the outer part that this include made.
    pub(crate) range: Range<usize>,
}

/// A value ordered by [`Val::order`], so that map keys can be found in
/// ordered collections. Keys are strings and variants without payload,
/// whose order agrees with [`Val::equals`].
#[derive(Debug, Clone)]
pub(crate) struct Key(pub(crate) Val);

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Key {}

impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.order(&other.0)
    }
}

impl Val {
    /// Returns the address of a value that holds others. Two values with
    /// the same address are the same as long as either lives.
    pub(crate) fn address(&self) -> Option<usize> {
        match self {
            Val::List(rc) | Val::Set(rc) => Some(Rc::as_ptr(rc).addr()),
            Val::Map(rc) => Some(Rc::as_ptr(rc).addr()),
            Val::Struct(rc) => Some(Rc::as_ptr(rc).addr()),
            Val::Variant(rc) => Some(Rc::as_ptr(rc).addr()),
            _ => None,
        }
    }

    /// Returns the address of a value that several others may hold.
    pub(crate) fn shared_address(&self) -> Option<usize> {
        let count = match self {
            Val::List(rc) | Val::Set(rc) => Rc::strong_count(rc),
            Val::Map(rc) => Rc::strong_count(rc),
            Val::Struct(rc) => Rc::strong_count(rc),
            Val::Variant(rc) => Rc::strong_count(rc),
            _ => return None,
        };
        if count > 1 { self.address() } else { None }
    }

    /// Returns how deeply collections nest inside the value.
    pub(crate) fn depth(&self) -> u32 {
        match self {
            Val::List(s) | Val::Set(s) => s.depth,
            Val::Map(m) => m.depth,
            Val::Struct(s) => s.depth,
            Val::Variant(v) => v.depth,
            _ => 0,
        }
    }

    /// Returns the number of parts of the value, with itself. A part that the
    /// value repeats counts at each place, so the number can be far larger
    /// than what was built. An unknown value counts as one part.
    pub(crate) fn size(&self) -> u64 {
        match self {
            Val::List(s) | Val::Set(s) => s.size,
            Val::Map(m) => m.size,
            Val::Struct(s) => s.size,
            Val::Variant(v) => v.size,
            _ => 1,
        }
    }

    /// Returns how far the value depends on an unknown one.
    pub(crate) fn holds(&self) -> Holds {
        match self {
            Val::Unknown => Holds::Unknown,
            Val::List(s) | Val::Set(s) => s.holds,
            Val::Map(m) => m.holds,
            Val::Struct(s) => s.holds,
            Val::Variant(v) => v.holds,
            Val::Part(p) => p.holds,
            Val::Fn(f) => match f.as_ref() {
                FnVal::Lambda { env, .. } => env.holds().min(Holds::Captured),
                _ => Holds::Known,
            },
            _ => Holds::Known,
        }
    }

    /// Returns whether the value is unknown or has an unknown value inside
    /// it.
    pub(crate) fn holds_unknown(&self) -> bool {
        self.holds() == Holds::Unknown
    }

    pub(crate) fn is_none(&self) -> bool {
        matches!(self, Val::None)
    }

    /// Returns whether a capability is anywhere in the value. The checker
    /// keeps capabilities out of data, so this only holds for a value that
    /// would otherwise reach a rendered value.
    pub(crate) fn has_capability(&self) -> bool {
        let mut work = vec![self];
        while let Some(value) = work.pop() {
            match value {
                Val::Capability(_) => return true,
                Val::List(s) | Val::Set(s) => work.extend(&s.items),
                Val::Map(m) => {
                    for (key, item) in &m.entries {
                        work.push(key);
                        work.push(item);
                    }
                }
                Val::Struct(s) => work.extend(&s.fields),
                Val::Variant(v) => work.extend(&v.fields),
                _ => {}
            }
        }
        false
    }

    /// Returns whether two values are structurally equal. Symbols and
    /// references compare by their text, not by where they were written.
    pub(crate) fn equals(&self, other: &Val) -> bool {
        self.try_equals(other, &mut |a, b| Ok::<_, std::convert::Infallible>(a == b))
            .unwrap_or_else(|never| match never {})
    }

    /// Compares byte payloads through the caller so an evaluation can charge
    /// and cancel a comparison inside a collection.
    pub(crate) fn try_equals<E>(
        &self,
        other: &Val,
        bytes_equal: &mut impl FnMut(&[u8], &[u8]) -> Result<bool, E>,
    ) -> Result<bool, E> {
        self.equals_in(
            other,
            &mut Comparison {
                bytes_equal,
                compared_bytes: 0,
                equal: BTreeSet::new(),
            },
        )
    }

    fn equals_in<E, F>(&self, other: &Val, run: &mut Comparison<'_, F>) -> Result<bool, E>
    where
        F: FnMut(&[u8], &[u8]) -> Result<bool, E>,
    {
        let shared = self.shared_address().or(other.shared_address()).is_some();
        let pair = self.address().zip(other.address()).filter(|_| shared);
        if pair.is_some_and(|pair| run.equal.contains(&pair)) {
            return Ok(true);
        }
        #[cfg(test)]
        crate::work::count();
        let compared_bytes = run.compared_bytes;
        let equal = grow(|| {
            Ok(match (self, other) {
                (Val::None, Val::None) => true,
                (Val::Bool(a), Val::Bool(b)) => a == b,
                (Val::Int(a), Val::Int(b)) => a == b,
                #[allow(clippy::float_cmp, reason = "equality of values is exact")]
                (Val::Float(a), Val::Float(b)) => a == b,
                (Val::Str(a), Val::Str(b)) => a == b,
                (Val::Bytes(a), Val::Bytes(b)) => {
                    run.compared_bytes += 1;
                    (run.bytes_equal)(a, b)?
                }
                (Val::FnName(a), Val::FnName(b)) => a == b,
                (Val::Path(a), Val::Path(b)) => a.root == b.root && a.rel == b.rel,
                (Val::Symbol(a), Val::Symbol(b)) => a.ty == b.ty && a.text == b.text,
                (Val::Ref(a), Val::Ref(b)) => a.target == b.target && a.label == b.label,
                (Val::List(a), Val::List(b)) | (Val::Set(a), Val::Set(b)) => {
                    all_equal(&a.items, &b.items, run)?
                }
                (Val::Map(a), Val::Map(b)) => {
                    if a.entries.len() != b.entries.len() {
                        return Ok(false);
                    }
                    for ((k1, v1), (k2, v2)) in a.entries.iter().zip(&b.entries) {
                        if !k1.equals_in(k2, run)? || !v1.equals_in(v2, run)? {
                            return Ok(false);
                        }
                    }
                    true
                }
                (Val::Struct(a), Val::Struct(b)) => {
                    a.decl == b.decl && all_equal(&a.fields, &b.fields, run)?
                }
                (Val::Tag(_, d1, i1), Val::Tag(_, d2, i2)) => d1 == d2 && i1 == i2,
                (Val::Variant(a), Val::Variant(b)) => {
                    a.decl == b.decl && a.index == b.index && all_equal(&a.fields, &b.fields, run)?
                }
                _ => false,
            })
        })?;
        if let Some(pair) = pair
            && equal
            && run.compared_bytes == compared_bytes
        {
            run.equal.insert(pair);
        }
        Ok(equal)
    }

    /// Returns whether the canonical JSON text of the value is longer than
    /// `len` bytes, reading at most about as many parts. Everything but a
    /// `none` takes at least one byte, and a string at least its length.
    pub(super) fn json_exceeds(&self, types: &Types, len: u64) -> bool {
        let mut least = 0;
        let mut work = vec![self];
        while let Some(value) = work.pop() {
            #[cfg(test)]
            crate::work::count();
            if value.is_none() {
                continue;
            }
            least += match value {
                Val::Str(text) => 1 + text.len() as u64,
                Val::Map(m) => m.entries.iter().fold(1, |sum, (key, _)| match key {
                    Val::Str(text) => sum + text.len() as u64,
                    _ => sum,
                }),
                _ => 1,
            };
            if least > len {
                return true;
            }
            match value {
                Val::List(s) | Val::Set(s) => work.extend(&s.items),
                Val::Map(m) => work.extend(m.entries.iter().map(|(_, item)| item)),
                Val::Struct(s) => {
                    let fields = types.structure(s.id).fields.iter().zip(&s.fields);
                    work.extend(fields.filter(|(def, _)| !def.hidden).map(|(_, item)| item));
                }
                Val::Variant(v) => work.extend(&v.fields),
                _ => {}
            }
        }
        false
    }

    fn rank(&self) -> u8 {
        match self {
            Val::None => 0,
            Val::Bool(_) => 1,
            Val::Int(_) => 2,
            Val::Float(_) => 3,
            Val::Str(_) => 4,
            Val::Path(_) => 5,
            Val::Symbol(_) => 6,
            Val::Ref(_) => 7,
            Val::Tag(..) => 8,
            Val::Variant(_) => 9,
            Val::List(_) => 10,
            Val::Set(_) => 11,
            Val::Map(_) => 12,
            Val::Struct(_) => 13,
            Val::Fn(_) => 14,
            Val::Part(_) => 15,
            Val::Capability(_) => 16,
            Val::FnName(_) => 17,
            Val::Bytes(_) => 18,
            Val::Unknown => 19,
        }
    }

    /// Returns the canonical order of two values: numbers by value, strings
    /// bytewise, variants in declaration order, and collections
    /// lexicographically. Sets, map keys and `sort` use this order.
    pub(crate) fn order(&self, other: &Val) -> Ordering {
        grow(|| match (self, other) {
            (Val::Bool(a), Val::Bool(b)) => a.cmp(b),
            (Val::Int(a), Val::Int(b)) => a.cmp(b),
            (Val::Float(a), Val::Float(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (Val::Bytes(a), Val::Bytes(b)) => a.cmp(b),
            (Val::Str(a), Val::Str(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Val::FnName(a), Val::FnName(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Val::Path(a), Val::Path(b)) => (a.root, &a.rel).cmp(&(b.root, &b.rel)),
            (Val::Symbol(a), Val::Symbol(b)) => (a.ty, &a.text).cmp(&(b.ty, &b.text)),
            (Val::Ref(a), Val::Ref(b)) => (a.target, &a.label).cmp(&(b.target, &b.label)),
            (Val::Tag(_, d1, i1), Val::Tag(_, d2, i2)) => (d1, i1).cmp(&(d2, i2)),
            (Val::Variant(a), Val::Variant(b)) => (a.decl, a.index)
                .cmp(&(b.decl, b.index))
                .then_with(|| order_all(&a.fields, &b.fields)),
            (Val::List(a), Val::List(b)) | (Val::Set(a), Val::Set(b)) => {
                order_all(&a.items, &b.items)
            }
            (Val::Map(a), Val::Map(b)) => {
                for ((k1, v1), (k2, v2)) in a.entries.iter().zip(&b.entries) {
                    let found = k1.order(k2).then_with(|| v1.order(v2));
                    if found != Ordering::Equal {
                        return found;
                    }
                }
                a.entries.len().cmp(&b.entries.len())
            }
            (Val::Struct(a), Val::Struct(b)) => a
                .decl
                .cmp(&b.decl)
                .then_with(|| order_all(&a.fields, &b.fields)),
            _ => self.rank().cmp(&other.rank()),
        })
    }

    /// Returns the text a value has in interpolation and `toStr`: strings
    /// as they are, numbers in decimal, floats in their shortest form that
    /// reads back as the same number, variant names, symbol texts and
    /// reference labels.
    pub(crate) fn text(&self, types: &Types) -> String {
        match self {
            Val::Str(s) => s.to_string(),
            Val::FnName(s) => s.to_string(),
            Val::Int(i) => i.to_string(),
            Val::Float(f) => format!("{f:?}"),
            Val::Bool(b) => b.to_string(),
            Val::Tag(sum, _, index) => types
                .sum(*sum)
                .variants
                .get(*index as usize)
                .map_or_else(String::new, |v| v.name.clone()),
            Val::Symbol(s) => s.text.clone(),
            Val::Ref(r) => r.label.clone(),
            _ => String::new(),
        }
    }

    /// Returns the elements of a list or set.
    pub(crate) fn items(&self) -> &[Val] {
        match self {
            Val::List(s) | Val::Set(s) => &s.items,
            _ => &[],
        }
    }

    /// Converts the value to its public form, where a struct holds each
    /// field under its key and no hidden field.
    pub(crate) fn to_value(&self, types: &Types, roots: &[ImportRoot]) -> Value {
        self.project(types, roots, <[u8]>::to_vec)
    }

    /// The JSON renderer needs only the presence of a byte sequence to report it.
    pub(super) fn json_value(&self, types: &Types, roots: &[ImportRoot]) -> Value {
        self.project(types, roots, |_| Vec::new())
    }

    fn project(&self, types: &Types, roots: &[ImportRoot], bytes: fn(&[u8]) -> Vec<u8>) -> Value {
        #[cfg(test)]
        crate::work::count();
        grow(|| {
            let fields = |defs: Vec<&str>, values: &[Val]| -> Vec<(String, Value)> {
                defs.into_iter()
                    .zip(values)
                    .map(|(name, v)| (name.to_owned(), v.project(types, roots, bytes)))
                    .collect()
            };
            match self {
                Val::None | Val::Fn(_) | Val::Part(_) | Val::Capability(_) | Val::Unknown => {
                    Value::None
                }
                Val::Bool(b) => Value::Bool(*b),
                Val::Int(i) => Value::Int(*i),
                Val::Float(f) => Value::Float(*f),
                Val::Str(s) => Value::Str(s.to_string()),
                Val::Bytes(payload) => Value::Bytes(bytes(payload)),
                Val::FnName(s) => Value::Str(s.to_string()),
                Val::Path(p) => Value::Path {
                    root: roots
                        .get(p.root)
                        .map(|r| r.path().to_path_buf())
                        .unwrap_or_default(),
                    rel: p.rel.clone(),
                },
                Val::Symbol(s) => Value::Symbol {
                    ty: types
                        .symbols
                        .get(s.ty.index())
                        .map_or_else(String::new, |d| d.name.clone()),
                    text: s.text.clone(),
                },
                Val::Ref(r) => Value::Ref(r.label.clone()),
                Val::List(s) => Value::List(
                    s.items
                        .iter()
                        .map(|v| v.project(types, roots, bytes))
                        .collect(),
                ),
                Val::Set(s) => Value::Set(
                    s.items
                        .iter()
                        .map(|v| v.project(types, roots, bytes))
                        .collect(),
                ),
                Val::Map(m) => Value::Map(
                    m.entries
                        .iter()
                        .map(|(k, v)| (k.text(types), v.project(types, roots, bytes)))
                        .collect(),
                ),
                Val::Struct(s) => {
                    let def = types.structure(s.id);
                    Value::Struct {
                        name: def.name.to_string(),
                        fields: def
                            .fields
                            .iter()
                            .zip(&s.fields)
                            .filter_map(|(f, v)| {
                                Some((f.output_key()?.to_owned(), v.project(types, roots, bytes)))
                            })
                            .collect(),
                    }
                }
                Val::Tag(sum, _, _) => {
                    let def = types.sum(*sum);
                    Value::Variant {
                        ty: def.name.to_string(),
                        name: self.text(types),
                        fields: None,
                    }
                }
                Val::Variant(v) => {
                    let def = types.sum(v.sum);
                    let variant = def.variants.get(v.index as usize);
                    let names = variant
                        .and_then(|v| v.fields.as_ref())
                        .map(|f| f.iter().map(|p| p.name.as_str()).collect())
                        .unwrap_or_default();
                    Value::Variant {
                        ty: def.name.to_string(),
                        name: variant.map_or_else(String::new, |v| v.name.clone()),
                        fields: Some(fields(names, &v.fields)),
                    }
                }
            }
        })
    }
}

/// The state of one comparison for equality.
struct Comparison<'f, F> {
    bytes_equal: &'f mut F,
    /// How many pairs of byte sequences were compared. Each costs steps, so
    /// a pair of collections that holds one is compared at every place.
    compared_bytes: u64,
    /// The pairs of collections found equal of which one or both are shared.
    /// Without them, values that share their parts take twice the work for
    /// each level.
    equal: BTreeSet<(usize, usize)>,
}

fn all_equal<E, F>(a: &[Val], b: &[Val], run: &mut Comparison<'_, F>) -> Result<bool, E>
where
    F: FnMut(&[u8], &[u8]) -> Result<bool, E>,
{
    if a.len() != b.len() {
        return Ok(false);
    }
    for (x, y) in a.iter().zip(b) {
        if !x.equals_in(y, run)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn order_all(a: &[Val], b: &[Val]) -> Ordering {
    for (x, y) in a.iter().zip(b) {
        let found = x.order(y);
        if found != Ordering::Equal {
            return found;
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
#[path = "val_tests.rs"]
mod tests;
