//! Values while a program is evaluated.
//!
//! Evaluation works on [`Val`], which shares its parts through reference
//! counting so that copying a value is cheap, refers to declarations by
//! their identifiers, and can hold functions and parts. The final value is
//! converted to the public [`Value`] once merging is done.

use std::any::Any;
use std::cmp::Ordering;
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

/// How large a value is when nothing in it is shared. A part that the value
/// repeats counts at each place, so the size can be far larger than what was
/// built.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Size {
    /// The number of parts of the value, with itself.
    pub(crate) parts: u64,
    /// The bytes of its strings, byte sequences and keys, and of the names of
    /// its types, fields and variants.
    pub(crate) text: u64,
}

impl Size {
    /// The bytes that a part takes in another form, beside those of its text.
    /// A field of a struct took 150 bytes in the output, and an element of a
    /// list up to 450 with the record of where it was written.
    const PART: u64 = 256;

    /// Returns the size of a value without parts.
    pub(crate) fn scalar(text: u64) -> Self {
        Self { parts: 1, text }
    }

    /// Returns the bytes that `value_bytes` counts for the value in another
    /// form.
    pub(crate) fn bytes(self) -> u64 {
        self.parts
            .saturating_mul(Self::PART)
            .saturating_add(self.text)
    }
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
    pub(crate) size: Size,
    pub(crate) holds: Holds,
}

#[derive(Debug)]
pub(crate) struct MapVal {
    pub(crate) entries: Vec<(Val, Val)>,
    pub(crate) depth: u32,
    pub(crate) size: Size,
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
    /// defaults, or `None` when all were. Contributing the value contributes
    /// only the set ones.
    pub(crate) set: Option<Rc<[bool]>>,
    pub(crate) depth: u32,
    pub(crate) size: Size,
    pub(crate) holds: Holds,
}

impl StructVal {
    /// Returns whether the field `index` was set.
    pub(crate) fn sets(&self, index: usize) -> bool {
        let set = self.set.as_ref().and_then(|set| set.get(index));
        set.is_none_or(|&set| set)
    }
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
    pub(crate) size: Size,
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
    if value.nests() {
        work.push(Work::Value(value));
    }
}

impl Drop for Seq {
    fn drop(&mut self) {
        // A list of numbers needs no list of work.
        if self.items.iter().any(Val::nests) {
            drop_items(std::mem::take(&mut self.items));
        }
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
        // A struct of numbers needs no list of work.
        if self.fields.iter().any(Val::nests) {
            drop_items(std::mem::take(&mut self.fields));
        }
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
    /// Returns whether dropping the value can drop values inside it.
    fn nests(&self) -> bool {
        matches!(
            self,
            Val::List(_)
                | Val::Set(_)
                | Val::Map(_)
                | Val::Struct(_)
                | Val::Variant(_)
                | Val::Fn(_)
        )
    }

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

    /// Returns the size of the value, without looking inside a collection. An
    /// unknown value counts as one part.
    pub(crate) fn size(&self, types: &Types, roots: &[ImportRoot]) -> Size {
        let text = match self {
            Val::List(s) | Val::Set(s) => return s.size,
            Val::Map(m) => return m.size,
            Val::Struct(s) => return s.size,
            Val::Variant(v) => return v.size,
            &Val::Tag(sum, _, index) => return Size::scalar(types.variant_text(sum, index)),
            Val::Str(text) | Val::FnName(text) => text.len(),
            Val::Bytes(bytes) => bytes.len(),
            Val::Path(p) => {
                let root = roots.get(p.root).map_or(0, |r| r.path().as_os_str().len());
                root + p.rel.len()
            }
            Val::Symbol(s) => {
                let name = types.symbols.get(s.ty.index()).map_or(0, |d| d.name.len());
                name + s.text.len()
            }
            Val::Ref(r) => r.label.len(),
            _ => 0,
        };
        Size::scalar(text as u64)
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
        self.try_equals(other, &mut |_| Ok::<_, std::convert::Infallible>(()))
            .unwrap_or_else(|never| match never {})
    }

    /// Compares as [`Val::equals`] does, and calls `charge` with the steps of
    /// each piece of work before doing it: one for a pair of parts, and one
    /// for each 64 bytes of two strings, keys or byte sequences of one length.
    pub(crate) fn try_equals<E>(
        &self,
        other: &Val,
        charge: &mut impl FnMut(u64) -> Result<(), E>,
    ) -> Result<bool, E> {
        charge(1)?;
        grow(|| {
            Ok(match (self, other) {
                (Val::None, Val::None) => true,
                (Val::Bool(a), Val::Bool(b)) => a == b,
                (Val::Int(a), Val::Int(b)) => a == b,
                #[allow(clippy::float_cmp, reason = "equality of values is exact")]
                (Val::Float(a), Val::Float(b)) => a == b,
                (Val::Str(a), Val::Str(b)) => same_text(a, b, charge)?,
                (Val::Bytes(a), Val::Bytes(b)) => {
                    if a.len() != b.len() {
                        return Ok(false);
                    }
                    for (x, y) in a.chunks(4096).zip(b.chunks(4096)) {
                        charge((x.len() as u64).div_ceil(64))?;
                        if x != y {
                            return Ok(false);
                        }
                    }
                    true
                }
                (Val::FnName(a), Val::FnName(b)) => same_text(a, b, charge)?,
                (Val::Path(a), Val::Path(b)) => {
                    a.root == b.root && same_text(&a.rel, &b.rel, charge)?
                }
                (Val::Symbol(a), Val::Symbol(b)) => {
                    a.ty == b.ty && same_text(&a.text, &b.text, charge)?
                }
                (Val::Ref(a), Val::Ref(b)) => {
                    a.target == b.target && same_text(&a.label, &b.label, charge)?
                }
                (Val::List(a), Val::List(b)) | (Val::Set(a), Val::Set(b)) => {
                    all_equal(&a.items, &b.items, charge)?
                }
                (Val::Map(a), Val::Map(b)) => {
                    if a.entries.len() != b.entries.len() {
                        return Ok(false);
                    }
                    for ((k1, v1), (k2, v2)) in a.entries.iter().zip(&b.entries) {
                        let same = match (k1, k2) {
                            (Val::Str(a), Val::Str(b)) => same_text(a, b, charge)?,
                            _ => k1.equals(k2),
                        };
                        if !same || !v1.try_equals(v2, charge)? {
                            return Ok(false);
                        }
                    }
                    true
                }
                (Val::Struct(a), Val::Struct(b)) => {
                    a.decl == b.decl && all_equal(&a.fields, &b.fields, charge)?
                }
                (Val::Tag(_, d1, i1), Val::Tag(_, d2, i2)) => d1 == d2 && i1 == i2,
                (Val::Variant(a), Val::Variant(b)) => {
                    a.decl == b.decl
                        && a.index == b.index
                        && all_equal(&a.fields, &b.fields, charge)?
                }
                _ => false,
            })
        })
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
                    let mut fields = Vec::with_capacity(s.fields.len());
                    fields.extend(def.fields.iter().zip(&s.fields).filter_map(|(f, v)| {
                        Some((f.output_key()?.to_owned(), v.project(types, roots, bytes)))
                    }));
                    Value::Struct {
                        name: def.name.to_string(),
                        fields,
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

fn same_text<E>(
    a: &str,
    b: &str,
    charge: &mut impl FnMut(u64) -> Result<(), E>,
) -> Result<bool, E> {
    if a.len() != b.len() {
        return Ok(false);
    }
    charge(a.len() as u64 / 64)?;
    Ok(a == b)
}

fn all_equal<E>(
    a: &[Val],
    b: &[Val],
    charge: &mut impl FnMut(u64) -> Result<(), E>,
) -> Result<bool, E> {
    if a.len() != b.len() {
        return Ok(false);
    }
    for (x, y) in a.iter().zip(b) {
        if !x.try_equals(y, charge)? {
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
