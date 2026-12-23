//! Types, declarations of structs and sum types, and refinements.

use std::any::TypeId as RustTypeId;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::load::FileId;
use super::name::{Cut, Name, SHOWN};
use crate::span::Span;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub(crate) struct $name(pub(crate) u32);

        impl $name {
            /// Returns the identifier of the item at `index`.
            ///
            /// Every list of items stays below 2^32 entries, since sources
            /// are limited in size and each item comes from its source.
            pub(crate) fn new(index: usize) -> Self {
                debug_assert!(u32::try_from(index).is_ok(), "fewer than 2^32 items exist");
                Self(index as u32)
            }

            pub(crate) fn index(self) -> usize {
                self.0 as usize
            }
        }
    };
}

id!(
    /// An interned [`Type`].
    TypeId
);
id!(
    /// A declared struct.
    StructId
);
id!(
    /// A declared sum type.
    SumId
);
id!(
    /// A host symbol type.
    SymbolId
);
id!(
    /// An opaque type the host declares.
    OpaqueId
);
id!(
    /// A refinement: the predicates of one `where` clause.
    RefinementId
);
id!(
    /// A top-level function or `let` of a file.
    GlobalId
);
id!(
    /// A type alias.
    AliasId
);
id!(
    /// A host function of a checked program.
    HostId
);
id!(
    /// A type parameter of a generic declaration.
    ParamId
);
id!(
    /// A type inferred at a generic call site.
    VarId
);

/// A type. Types are interned, so equal types have equal [`TypeId`]s.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Type {
    /// The type of an expression whose type could not be determined because
    /// of an error that has already been reported. It is compatible with
    /// every type, so that one error does not cause others.
    Error,
    Bool,
    Int,
    Float,
    Str,
    Bytes,
    Path,
    Data,
    List(TypeId),
    Set(TypeId),
    Map(TypeId, TypeId),
    Option(TypeId),
    Ref(StructId),
    Part(StructId),
    Fn(Vec<TypeId>, TypeId),
    /// The name of a top-level function of type `Fn`.
    FnName(TypeId),
    /// A type parameter of a generic declaration, abstract in its body.
    Param(ParamId),
    /// A type inferred at a generic call site.
    Var(VarId),
    Struct(StructId),
    Sum(SumId),
    Symbol(SymbolId),
    /// A host's opaque type: the type of a capability.
    Opaque(OpaqueId),
    /// A type restricted by the predicates of a refinement. Refinements are
    /// checked when the program is evaluated, so they play no part in type
    /// compatibility.
    Refined(TypeId, RefinementId),
}

/// A field of a struct.
#[derive(Debug, Clone)]
pub(crate) struct FieldDef {
    pub(crate) name: String,
    pub(crate) span: Span,
    /// The declared type, with its refinements.
    pub(crate) ty: TypeId,
    /// The span of the type as written.
    pub(crate) ty_span: Span,
    /// The node index of the default expression in the declaring file.
    pub(crate) default: Option<usize>,
    /// The block kind of a `block kind` clause.
    pub(crate) block: Option<String>,
    pub(crate) doc: Option<String>,
    /// Whether the root leaves the field opaque, so that its type, default
    /// and refinement are not checked.
    pub(crate) opaque: bool,
    /// The key declared with `as` for this field in the evaluated struct.
    pub(crate) key: Option<String>,
    /// Whether the field is declared `hidden`, so that it is in no output.
    pub(crate) hidden: bool,
}

impl FieldDef {
    /// Returns whether the field has neither a default nor an `Option`
    /// type, so that the final value must set it.
    pub(crate) fn is_required(&self, types: &Types) -> bool {
        self.default.is_none() && !matches!(types.get(types.peel(self.ty)), Type::Option(_))
    }

    /// Returns the field's key in the evaluated struct, or `None` for a hidden field.
    pub(crate) fn output_key(&self) -> Option<&str> {
        (!self.hidden).then(|| self.key.as_deref().unwrap_or(&self.name))
    }
}

/// A `check condition : message` clause of a struct.
#[derive(Debug, Clone)]
pub(crate) struct CheckDef {
    /// The node index of the condition expression in the declaring file.
    pub(crate) condition: usize,
    /// The node index of the message expression in the declaring file.
    pub(crate) message: usize,
    /// The span of the whole clause.
    pub(crate) span: Span,
}

/// A struct declaration.
#[derive(Debug, Clone)]
pub(crate) struct StructDef {
    pub(crate) name: Name,
    pub(crate) file: FileId,
    pub(crate) span: Span,
    pub(crate) fields: Vec<FieldDef>,
    /// The [`name_order`] of the fields.
    pub(crate) order: Vec<u32>,
    /// The indexes of the fields with a block kind, in the order of the kinds.
    pub(crate) blocks: Vec<u32>,
    /// The length in bytes of the names and keys of the fields.
    pub(crate) text: u64,
    pub(crate) checks: Vec<CheckDef>,
    pub(crate) doc: Option<String>,
    /// The type parameters of the declaration, empty for a non-generic
    /// struct and for one instantiation of a generic struct.
    pub(crate) params: Vec<ParamId>,
    /// The generic declaration this struct instantiates, for an
    /// instantiation.
    pub(crate) decl: Option<StructId>,
    /// The type arguments of an instantiation.
    pub(crate) args: Vec<TypeId>,
    /// Whether the fields are filled in, which an instantiation created
    /// before its declaration was resolved is not yet.
    pub(crate) filled: bool,
}

impl StructDef {
    /// Sets the fields, once their types are resolved.
    pub(crate) fn fill(&mut self, fields: Vec<FieldDef>) {
        self.order = name_order(&fields, |field| &field.name);
        self.blocks = (0..)
            .zip(&fields)
            .filter(|(_, field)| field.block.is_some())
            .map(|(index, _)| index)
            .collect();
        self.blocks.sort_by_key(|&i| &fields[i as usize].block);
        let text = |field: &FieldDef| field.name.len() + field.key.as_ref().map_or(0, String::len);
        self.text = fields.iter().map(|field| text(field) as u64).sum();
        self.fields = fields;
        self.filled = true;
    }

    pub(crate) fn field(&self, name: &str) -> Option<(usize, &FieldDef)> {
        named(&self.fields, &self.order, |field| &field.name, name)
    }

    /// Returns the index of the first field with the block kind `kind`.
    pub(crate) fn block_field(&self, kind: &str) -> Option<usize> {
        let block = |&i: &u32| self.fields[i as usize].block.as_deref();
        let at = self.blocks.partition_point(|i| {
            #[cfg(test)]
            crate::work::count();
            block(i) < Some(kind)
        });
        let index = self.blocks.get(at)?;
        (block(index) == Some(kind)).then_some(*index as usize)
    }
}

/// The most fields or variants whose names a lookup scans. A scan takes fewer
/// instructions than a binary search for 16 names, and as many for 32.
const SCANNED: usize = 32;

/// Returns the indexes of `members` in the order of their names, or nothing
/// for at most [`SCANNED`] members.
fn name_order<T>(members: &[T], name: impl Fn(&T) -> &str) -> Vec<u32> {
    if members.len() <= SCANNED {
        return Vec::new();
    }
    let mut order: Vec<u32> = (0..).take(members.len()).collect();
    order.sort_by_key(|&i| name(&members[i as usize]));
    order
}

/// Returns the first of `members` that is named `wanted`, with its index,
/// given their [`name_order`].
fn named<'t, T>(
    members: &'t [T],
    order: &[u32],
    name: impl Fn(&T) -> &str,
    wanted: &str,
) -> Option<(usize, &'t T)> {
    if order.is_empty() {
        return members.iter().enumerate().find(|(_, member)| {
            #[cfg(test)]
            crate::work::count();
            name(member) == wanted
        });
    }
    let at = order.partition_point(|&i| {
        #[cfg(test)]
        crate::work::count();
        name(&members[i as usize]) < wanted
    });
    let index = *order.get(at)? as usize;
    (name(&members[index]) == wanted).then_some((index, &members[index]))
}

/// A parameter of a function, or a payload field of a variant.
#[derive(Debug, Clone)]
pub(crate) struct ParamDef {
    pub(crate) name: String,
    pub(crate) span: Span,
    /// The declared type, with its refinements.
    pub(crate) ty: TypeId,
    /// The span of the type as written.
    pub(crate) ty_span: Span,
    /// The node index of the default expression in the declaring file.
    pub(crate) default: Option<usize>,
}

/// A variant of a sum type.
#[derive(Debug, Clone)]
pub(crate) struct VariantDef {
    pub(crate) name: String,
    /// The span of the name, empty for a variant the checker synthesizes.
    pub(crate) span: Span,
    /// The payload fields, or `None` for a nullary variant.
    pub(crate) fields: Option<Vec<ParamDef>>,
    pub(crate) doc: Option<String>,
}

/// A sum type declaration.
#[derive(Debug, Clone)]
pub(crate) struct SumDef {
    pub(crate) name: Name,
    pub(crate) file: FileId,
    pub(crate) span: Span,
    pub(crate) variants: Vec<VariantDef>,
    /// The [`name_order`] of the variants.
    pub(crate) order: Vec<u32>,
    pub(crate) doc: Option<String>,
    /// The node index of the declaration in its file.
    pub(crate) node: usize,
    /// The type parameters of the declaration, empty for a non-generic sum
    /// and for one instantiation of a generic sum.
    pub(crate) params: Vec<ParamId>,
    /// The generic declaration this sum instantiates, for an instantiation.
    pub(crate) decl: Option<SumId>,
    /// The type arguments of an instantiation.
    pub(crate) args: Vec<TypeId>,
    /// Whether the variants are filled in.
    pub(crate) filled: bool,
    /// Whether the checker synthesizes this sum, as for the built-in
    /// `Result`.
    pub(crate) builtin: bool,
}

impl SumDef {
    /// Sets the variants, once the types of their payloads are resolved.
    pub(crate) fn fill(&mut self, variants: Vec<VariantDef>) {
        self.order = name_order(&variants, |variant| &variant.name);
        self.variants = variants;
        self.filled = true;
    }

    pub(crate) fn variant(&self, name: &str) -> Option<(usize, &VariantDef)> {
        named(&self.variants, &self.order, |variant| &variant.name, name)
    }

    /// Returns whether every variant is nullary.
    pub(crate) fn is_nullary(&self) -> bool {
        self.filled && self.variants.iter().all(|v| v.fields.is_none())
    }
}

/// A host symbol type.
#[derive(Debug, Clone)]
pub(crate) struct SymbolDef {
    pub(crate) name: String,
    pub(crate) words: bool,
    pub(crate) strings: bool,
    pub(crate) constructor: String,
    pub(crate) values: Vec<String>,
    pub(crate) complete: bool,
}

/// A number in a range predicate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Number {
    Int(i64),
    Float(f64),
}

impl Number {
    /// Returns whether the number is outside the range from `start` to `end`,
    /// where a missing bound is open. Two integers compare as integers, and
    /// any other pair as floats.
    pub(crate) fn is_outside(
        self,
        start: Option<Self>,
        end: Option<Self>,
        inclusive: bool,
    ) -> bool {
        start.is_some_and(|start| self.is_below(start))
            || end.is_some_and(|end| match inclusive {
                true => end.is_below(self),
                false => !self.is_below(end),
            })
    }

    fn is_below(self, other: Self) -> bool {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a < b,
            (a, b) => a.to_float() < b.to_float(),
        }
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "comparing an integer with a float compares as floats"
    )]
    fn to_float(self) -> f64 {
        match self {
            Self::Int(n) => n as f64,
            Self::Float(n) => n,
        }
    }
}

impl std::fmt::Display for Number {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Int(n) => write!(f, "{n}"),
            Self::Float(n) => write!(f, "{n:?}"),
        }
    }
}

/// Returns a range as a refinement writes it, such as `1..=8`.
pub(crate) fn range_text(start: Option<Number>, end: Option<Number>, inclusive: bool) -> String {
    let bound = |bound: Option<Number>| bound.map(|n| n.to_string()).unwrap_or_default();
    let dots = if inclusive { "..=" } else { ".." };
    format!("{}{dots}{}", bound(start), bound(end))
}

/// One predicate of a refinement.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Predicate {
    /// A range on the value of a number, or on the length of a string or
    /// collection when `length` is set.
    Range {
        start: Option<Number>,
        end: Option<Number>,
        inclusive: bool,
        length: bool,
    },
    /// The length is at least one.
    NonEmpty,
    /// The whole string matches the regular expression.
    Matches(String),
    /// A call of a function that returns `Bool`, with the value as first
    /// argument and the node indexes of the extra arguments.
    Call {
        function: GlobalId,
        args: Vec<usize>,
    },
}

impl Predicate {
    /// Returns whether the predicate calls a function with more arguments
    /// than the value. They are nodes of the file of the refinement, so two
    /// such predicates are equal only within one refinement.
    pub(crate) fn has_arguments(&self) -> bool {
        matches!(self, Self::Call { args, .. } if !args.is_empty())
    }
}

/// The predicates of one `where` clause, checked when the program is
/// evaluated.
#[derive(Debug, Clone)]
pub(crate) struct Refinement {
    pub(crate) file: FileId,
    pub(crate) span: Span,
    pub(crate) predicates: Vec<Predicate>,
}

/// The type table and every declaration of a program.
#[derive(Debug, Clone)]
pub(crate) struct Types {
    list: Vec<Type>,
    /// For each type, whether it names a type parameter or an inference
    /// variable, itself or in its arguments. All other types stay as they
    /// are when parameters and variables are replaced.
    open: Vec<bool>,
    /// For each type, whether it contains the error type outside the
    /// arguments of an instantiation.
    erroneous: Vec<bool>,
    index: HashMap<Type, TypeId>,
    pub(crate) structs: Vec<StructDef>,
    pub(crate) sums: Vec<SumDef>,
    pub(crate) symbols: Vec<SymbolDef>,
    pub(crate) opaques: Vec<OpaqueDef>,
    pub(crate) refinements: Vec<Refinement>,
    /// The names of the type parameters, by identifier.
    pub(crate) params: Vec<String>,
    /// The binding of each inference variable, or `None` while unbound.
    pub(crate) vars: Vec<Option<TypeId>>,
    /// The instantiations of generic structs, by declaration and arguments.
    pub(crate) struct_specs: BTreeMap<(StructId, Vec<TypeId>), StructId>,
    /// The instantiations of generic sums, by declaration and arguments.
    pub(crate) sum_specs: BTreeMap<(SumId, Vec<TypeId>), SumId>,
    /// The built-in `Result` sum, which no file declares.
    pub(crate) result_sum: SumId,
    code: Code,
}

/// A declaration of a struct or a sum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Nominal {
    Struct(StructId),
    Sum(SumId),
}

/// The declarations known so far to hold a function, a part or a capability.
/// A chain of declarations is followed once, not once for each field.
#[derive(Debug, Clone, Default)]
struct Code {
    marked: BTreeSet<Nominal>,
    /// For each declaration, those with a field that holds it.
    holders: BTreeMap<Nominal, Vec<Nominal>>,
    /// The types whose answer to [`Types::has_code`] no longer changes.
    known: BTreeMap<TypeId, bool>,
}

impl Code {
    fn holds(&self, nominal: Nominal) -> bool {
        self.marked.contains(&nominal)
    }

    fn mark(&mut self, nominal: Nominal) {
        let mut work = vec![nominal];
        while let Some(nominal) = work.pop() {
            if self.marked.insert(nominal) {
                work.extend(self.holders.get(&nominal).into_iter().flatten());
            }
        }
    }
}

/// Whether the stored fields of a type can contain bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteContent {
    None,
    ThroughData,
    Explicit,
}

/// Byte reachability by type identifier, for argument checks even with zero fuel.
#[derive(Debug)]
pub(crate) struct ByteTypes(Vec<ByteContent>);

impl ByteTypes {
    /// Classifies the finalized types. A 1,024-field record with identical field
    /// types contributes one reverse edge instead of 1,024 visits per query.
    pub(super) fn new(types: &Types) -> Self {
        let mut parents = vec![Vec::new(); types.list.len()];
        for (index, ty) in types.list.iter().enumerate() {
            let parent = TypeId::new(index);
            let mut edge = |child: TypeId| {
                let users = &mut parents[child.index()];
                if users.last() != Some(&parent) {
                    users.push(parent);
                }
            };
            match ty {
                Type::List(item) | Type::Option(item) | Type::Map(_, item) => edge(*item),
                // Argument classification resolves leading variables before
                // peeling refinements. A variable exposed by peeling ends that walk.
                Type::Refined(base, _) if !matches!(types.get(*base), Type::Var(_)) => edge(*base),
                Type::Var(var) => {
                    if let Some(binding) = types.vars[var.index()] {
                        edge(binding);
                    }
                }
                Type::Struct(id) => {
                    for field in &types.structure(*id).fields {
                        edge(field.ty);
                    }
                }
                Type::Sum(id) => {
                    for variant in &types.sum(*id).variants {
                        for field in variant.fields.iter().flatten() {
                            edge(field.ty);
                        }
                    }
                }
                _ => {}
            }
        }

        // Mark explicit Bytes first. Any type reached only on the second pass
        // requires a Data value to hold bytes. Each parent list is visited once
        // at most, including in recursive components.
        let mut content = vec![ByteContent::None; parents.len()];
        let mut pending = Vec::new();
        for (seed, kind) in [
            (TypeId::BYTES, ByteContent::Explicit),
            (TypeId::DATA, ByteContent::ThroughData),
        ] {
            content[seed.index()] = kind;
            pending.push(seed);
            while let Some(child) = pending.pop() {
                for &parent in &parents[child.index()] {
                    if content[parent.index()] == ByteContent::None {
                        content[parent.index()] = kind;
                        pending.push(parent);
                    }
                }
            }
        }
        Self(content)
    }

    /// Returns whether the type can store bytes, optionally through `Data`.
    pub(crate) fn may_hold_bytes(&self, ty: TypeId, include_data: bool) -> bool {
        match self.0.get(ty.index()) {
            Some(ByteContent::Explicit) => true,
            Some(ByteContent::ThroughData) => include_data,
            _ => false,
        }
    }
}

/// An opaque type a host module declares.
#[derive(Debug, Clone)]
pub(crate) struct OpaqueDef {
    /// The name of the type, such as `Dir`.
    pub(crate) name: String,
    /// The Rust type that stands for it, or `None` for a type that an
    /// interface declares.
    pub(crate) rust: Option<RustTypeId>,
    /// The host module file, when the program imports it.
    pub(crate) file: Option<FileId>,
    /// Where an interface declares it.
    pub(crate) span: Option<Span>,
    /// The doc comment of its declaration in an interface.
    pub(crate) doc: Option<String>,
}

impl TypeId {
    pub(crate) const ERROR: Self = Self(0);
    pub(crate) const BOOL: Self = Self(1);
    pub(crate) const INT: Self = Self(2);
    pub(crate) const FLOAT: Self = Self(3);
    pub(crate) const STR: Self = Self(4);
    pub(crate) const PATH: Self = Self(5);
    pub(crate) const DATA: Self = Self(6);
    pub(crate) const BYTES: Self = Self(7);
}

impl Types {
    /// Resolves a visible attribute and any variant selected by its last step.
    pub(crate) fn attribute_type(
        &self,
        mut ty: TypeId,
        path: &crate::AttrPath,
    ) -> Option<(TypeId, Option<&VariantDef>)> {
        let mut steps = path.keys().iter();
        while let Some(key) = steps.next() {
            let inner = self.unwrap_option(ty).unwrap_or_else(|| self.peel(ty));
            ty = match self.get(inner) {
                Type::Struct(id) => {
                    let (_, field) = self.structure(*id).field(key)?;
                    if field.hidden || field.opaque {
                        return None;
                    }
                    field.ty
                }
                Type::Map(k, v) => {
                    if let Some(id) = self.as_sum(*k) {
                        self.sum(id).variant(key)?;
                    }
                    *v
                }
                Type::List(t) | Type::Set(t) => {
                    crate::value::index(key)?;
                    *t
                }
                Type::Sum(id) => {
                    let (_, variant) = self.sum(*id).variant(key)?;
                    let fields = variant.fields.as_ref()?;
                    let Some(next) = steps.next() else {
                        return Some((ty, Some(variant)));
                    };
                    fields.iter().find(|f| f.name == *next)?.ty
                }
                _ => return None,
            };
        }
        Some((ty, None))
    }

    pub(crate) fn new() -> Self {
        let mut types = Self {
            list: Vec::new(),
            open: Vec::new(),
            erroneous: Vec::new(),
            index: HashMap::new(),
            structs: Vec::new(),
            sums: Vec::new(),
            symbols: Vec::new(),
            opaques: Vec::new(),
            refinements: Vec::new(),
            params: Vec::new(),
            vars: Vec::new(),
            struct_specs: BTreeMap::new(),
            sum_specs: BTreeMap::new(),
            result_sum: SumId::new(0),
            code: Code::default(),
        };
        for ty in [
            Type::Error,
            Type::Bool,
            Type::Int,
            Type::Float,
            Type::Str,
            Type::Path,
            Type::Data,
            Type::Bytes,
        ] {
            types.intern(ty);
        }
        let value = types.fresh_param("T".to_owned());
        let error = types.fresh_param("E".to_owned());
        let value_ty = types.intern(Type::Param(value));
        let error_ty = types.intern(Type::Param(error));
        let span = Span { start: 0, end: 0 };
        let result = SumId::new(types.sums.len());
        types.sums.push(SumDef {
            name: "Result".into(),
            file: FileId::new(0),
            span,
            variants: vec![
                VariantDef {
                    name: "ok".to_owned(),
                    span,
                    fields: Some(vec![ParamDef {
                        name: "value".to_owned(),
                        span,
                        ty: value_ty,
                        ty_span: span,
                        default: None,
                    }]),
                    doc: None,
                },
                VariantDef {
                    name: "err".to_owned(),
                    span,
                    fields: Some(vec![ParamDef {
                        name: "error".to_owned(),
                        span,
                        ty: error_ty,
                        ty_span: span,
                        default: None,
                    }]),
                    doc: None,
                },
            ],
            order: Vec::new(),
            doc: None,
            node: 0,
            params: vec![value, error],
            decl: None,
            args: Vec::new(),
            filled: true,
            builtin: true,
        });
        types.result_sum = result;
        types
    }

    pub(crate) fn intern(&mut self, ty: Type) -> TypeId {
        if let Some(&id) = self.index.get(&ty) {
            return id;
        }
        let id = TypeId::new(self.list.len());
        let any = |flags: &[bool], ids: &[TypeId]| ids.iter().any(|id| flags[id.index()]);
        let parts = match &ty {
            Type::List(t)
            | Type::Set(t)
            | Type::Option(t)
            | Type::Refined(t, _)
            | Type::FnName(t) => vec![*t],
            Type::Map(k, v) => vec![*k, *v],
            Type::Fn(params, ret) => params.iter().chain([ret]).copied().collect(),
            _ => Vec::new(),
        };
        self.open.push(match &ty {
            Type::Param(_) | Type::Var(_) => true,
            Type::Struct(s) => any(&self.open, &self.structs[s.index()].args),
            Type::Sum(s) => any(&self.open, &self.sums[s.index()].args),
            _ => any(&self.open, &parts),
        });
        self.erroneous.push(
            ty == Type::Error || !matches!(ty, Type::FnName(_)) && any(&self.erroneous, &parts),
        );
        self.list.push(ty.clone());
        self.index.insert(ty, id);
        id
    }

    pub(crate) fn get(&self, id: TypeId) -> &Type {
        self.list.get(id.index()).unwrap_or(&Type::Error)
    }

    /// Returns whether the program names an `FnName` type.
    pub(crate) fn has_fn_names(&self) -> bool {
        self.list.iter().any(|ty| matches!(ty, Type::FnName(_)))
    }

    /// Returns the opaque type the Rust type `rust` stands for, if the host
    /// declared one.
    pub(crate) fn opaque_by_rust(&self, rust: RustTypeId) -> Option<OpaqueId> {
        self.opaques
            .iter()
            .position(|opaque| opaque.rust == Some(rust))
            .map(OpaqueId::new)
    }

    /// Returns the declaration of the opaque type `id`.
    pub(crate) fn opaque(&self, id: OpaqueId) -> &OpaqueDef {
        &self.opaques[id.index()]
    }

    pub(crate) fn list(&mut self, elem: TypeId) -> TypeId {
        self.intern(Type::List(elem))
    }

    pub(crate) fn set(&mut self, elem: TypeId) -> TypeId {
        self.intern(Type::Set(elem))
    }

    pub(crate) fn map(&mut self, key: TypeId, value: TypeId) -> TypeId {
        self.intern(Type::Map(key, value))
    }

    /// Returns `Option<inner>`, or `inner` itself when it already is an
    /// option, so that options never nest.
    pub(crate) fn option(&mut self, inner: TypeId) -> TypeId {
        if matches!(self.get(self.peel(inner)), Type::Option(_)) || inner == TypeId::ERROR {
            return inner;
        }
        self.intern(Type::Option(inner))
    }

    /// Returns the type without the refinements at its top.
    pub(crate) fn peel(&self, mut id: TypeId) -> TypeId {
        while let Type::Refined(base, _) = self.get(id) {
            id = *base;
        }
        id
    }

    /// Returns whether the type has a refinement at its top, or is an
    /// `Option` whose content has one.
    pub(crate) fn is_refined(&self, id: TypeId) -> bool {
        match self.get(id) {
            Type::Refined(..) => true,
            Type::Option(inner) => self.is_refined(*inner),
            _ => false,
        }
    }

    /// Returns the type without refinements at its top, and the content
    /// type of an `Option` without its refinements.
    pub(crate) fn unwrap_option(&self, id: TypeId) -> Option<TypeId> {
        match self.get(self.peel(id)) {
            Type::Option(inner) => Some(self.peel(*inner)),
            _ => None,
        }
    }

    /// Returns whether no value of the type is `none`. A `Data` value may be
    /// `none`, and so may a value whose type is a parameter.
    pub(crate) fn excludes_none(&self, id: TypeId) -> bool {
        !matches!(
            self.get(self.peel(self.resolve(id))),
            Type::Option(_) | Type::Data | Type::Param(_) | Type::Var(_) | Type::Error
        )
    }

    /// Returns whether the type contains [`Type::Error`] anywhere.
    pub(crate) fn has_error(&self, id: TypeId) -> bool {
        self.erroneous.get(id.index()).copied().unwrap_or(true)
    }

    /// Returns whether replacing type parameters or inference variables can
    /// change the type.
    pub(crate) fn is_open(&self, id: TypeId) -> bool {
        self.open.get(id.index()).copied().unwrap_or(false)
    }

    /// Returns whether the two types are equal once refinements are left
    /// out at every depth and inference variables are resolved.
    pub(crate) fn same(&self, a: TypeId, b: TypeId) -> bool {
        self.same_in(a, b, &mut BTreeSet::new())
    }

    /// Compares two types whose parts `done` holds the pairs that are the
    /// same, so that a part which occurs often is compared once.
    fn same_in(&self, a: TypeId, b: TypeId, done: &mut BTreeSet<(TypeId, TypeId)>) -> bool {
        let (a, b) = (self.resolve(a), self.resolve(b));
        let (a, b) = (self.peel(a), self.peel(b));
        if a == b || done.contains(&(a, b)) {
            return true;
        }
        #[cfg(test)]
        crate::work::count();
        let same = match (self.get(a), self.get(b)) {
            (Type::List(x), Type::List(y))
            | (Type::Set(x), Type::Set(y))
            | (Type::Option(x), Type::Option(y)) => self.same_in(*x, *y, done),
            (Type::Map(k1, v1), Type::Map(k2, v2)) => {
                self.same_in(*k1, *k2, done) && self.same_in(*v1, *v2, done)
            }
            (Type::Fn(p1, r1), Type::Fn(p2, r2)) => {
                p1.len() == p2.len()
                    && p1.iter().zip(p2).all(|(x, y)| self.same_in(*x, *y, done))
                    && self.same_in(*r1, *r2, done)
            }
            (Type::FnName(x), Type::FnName(y)) => self.same_in(*x, *y, done),
            (Type::Param(x), Type::Param(y)) => x == y,
            (Type::Struct(x), Type::Struct(y)) => {
                self.same_nominal(true, x.index(), y.index(), done)
            }
            (Type::Sum(x), Type::Sum(y)) => self.same_nominal(false, x.index(), y.index(), done),
            _ => false,
        };
        if same {
            done.insert((a, b));
        }
        same
    }

    /// Returns whether two nominal instantiations are the same declaration
    /// with the same arguments.
    fn same_nominal(
        &self,
        is_struct: bool,
        x: usize,
        y: usize,
        done: &mut BTreeSet<(TypeId, TypeId)>,
    ) -> bool {
        if x == y {
            return true;
        }
        if is_struct {
            let first = &self.structs[x];
            let second = &self.structs[y];
            let (Some(decl_x), Some(decl_y)) = (first.decl, second.decl) else {
                return false;
            };
            if decl_x != decl_y || first.args.len() != second.args.len() {
                return false;
            }
            return first
                .args
                .iter()
                .zip(&second.args)
                .all(|(a, b)| self.same_in(*a, *b, done));
        }
        let first = &self.sums[x];
        let second = &self.sums[y];
        let (Some(decl_x), Some(decl_y)) = (first.decl, second.decl) else {
            return false;
        };
        if decl_x != decl_y || first.args.len() != second.args.len() {
            return false;
        }
        first
            .args
            .iter()
            .zip(&second.args)
            .all(|(a, b)| self.same_in(*a, *b, done))
    }

    /// Returns the type with every inference variable at its top resolved.
    pub(crate) fn resolve(&self, id: TypeId) -> TypeId {
        let mut id = id;
        let mut steps = 0;
        while let Type::Var(var) = self.get(id) {
            let Some(next) = self.vars[var.index()] else {
                return id;
            };
            if next == id {
                return id;
            }
            id = next;
            steps += 1;
            if steps > self.vars.len() {
                return id;
            }
        }
        id
    }

    /// Returns the name of a type parameter.
    pub(crate) fn param_name(&self, id: ParamId) -> &str {
        &self.params[id.index()]
    }

    /// Adds a type parameter and returns its identifier.
    pub(crate) fn fresh_param(&mut self, name: String) -> ParamId {
        let id = ParamId::new(self.params.len());
        self.params.push(name);
        id
    }

    /// Adds an inference variable and returns its type.
    pub(crate) fn fresh_var(&mut self) -> TypeId {
        let id = VarId::new(self.vars.len());
        self.vars.push(None);
        self.intern(Type::Var(id))
    }

    /// Returns whether the type holds a function, a part or a capability
    /// outside the type arguments of an instantiation, which report their
    /// own `E0412`. A declaration holds only what [`Types::hold`] recorded.
    pub(crate) fn has_code_outside_args(&self, id: TypeId) -> bool {
        self.nominals_outside_args(id)
            .is_none_or(|held| held.iter().any(|nominal| self.code.holds(*nominal)))
    }

    /// Returns the declarations that values of the type hold outside those of
    /// other declarations and outside the type arguments of an instantiation,
    /// or `None` when they hold code there.
    fn nominals_outside_args(&self, id: TypeId) -> Option<Vec<Nominal>> {
        let mut work = vec![id];
        let mut found = Vec::new();
        while let Some(id) = work.pop() {
            #[cfg(test)]
            crate::work::count();
            match self.get(self.peel(self.resolve(id))) {
                Type::Fn(..) | Type::Part(_) | Type::Opaque(_) => return None,
                Type::List(t) | Type::Set(t) | Type::Option(t) | Type::Refined(t, _) => {
                    work.push(*t);
                }
                Type::Map(k, v) => {
                    work.push(*k);
                    work.push(*v);
                }
                Type::Struct(s) if self.structs[s.index()].decl.is_none() => {
                    found.push(Nominal::Struct(*s));
                }
                Type::Sum(s) if self.sums[s.index()].decl.is_none() => {
                    found.push(Nominal::Sum(*s));
                }
                _ => {}
            }
        }
        Some(found)
    }

    /// Records the types of the fields of a declaration, which decide whether
    /// it and the declarations that hold it hold code.
    pub(crate) fn hold(&mut self, holder: Nominal, fields: impl IntoIterator<Item = TypeId>) {
        let mut holds = false;
        for ty in fields {
            let Some(held) = self.nominals_outside_args(ty) else {
                holds = true;
                continue;
            };
            for nominal in held {
                holds |= self.code.holds(nominal);
                self.code.holders.entry(nominal).or_default().push(holder);
            }
        }
        if holds {
            self.code.mark(holder);
        }
    }

    /// Returns whether the type contains an inference variable.
    pub(crate) fn contains_var(&self, id: TypeId) -> bool {
        self.contains(id, |ty| matches!(ty, Type::Var(_)))
    }

    /// Returns whether the type holds a type parameter, directly or in a
    /// generic type's arguments.
    pub(crate) fn has_param(&self, id: TypeId) -> bool {
        self.contains(id, |ty| matches!(ty, Type::Param(_)))
    }

    /// Returns whether `found` accepts the type or one of its parts. It is
    /// asked only of parts that can hold a type parameter or an inference
    /// variable. The fields of a declaration add nothing to its arguments.
    fn contains(&self, id: TypeId, found: impl Fn(&Type) -> bool) -> bool {
        let mut work = vec![id];
        let mut seen = BTreeSet::new();
        while let Some(id) = work.pop() {
            let id = self.peel(self.resolve(id));
            if !self.is_open(id) || !seen.insert(id) {
                continue;
            }
            #[cfg(test)]
            crate::work::count();
            match self.get(id) {
                ty if found(ty) => return true,
                Type::List(t)
                | Type::Set(t)
                | Type::Option(t)
                | Type::Refined(t, _)
                | Type::FnName(t) => work.push(*t),
                Type::Map(k, v) => work.extend([*k, *v]),
                Type::Fn(params, ret) => work.extend(params.iter().chain([ret])),
                Type::Struct(s) => work.extend(&self.structs[s.index()].args),
                Type::Sum(s) => work.extend(&self.sums[s.index()].args),
                _ => {}
            }
        }
        false
    }

    /// Returns whether a value of type `found` is accepted where `expected`
    /// is, without coercions. A type that contains an error is compatible
    /// with everything.
    pub(crate) fn fits(&self, found: TypeId, expected: TypeId) -> bool {
        self.has_error(found) || self.has_error(expected) || self.same(found, expected)
    }

    /// Returns whether values of the type can be set elements: `Bool`,
    /// `Int`, `Str`, `Path`, nullary sum types, symbol types and `Ref<T>`.
    pub(crate) fn is_key(&self, id: TypeId) -> bool {
        match self.get(self.peel(id)) {
            Type::Error | Type::Bool | Type::Int | Type::Str | Type::Path => true,
            Type::Symbol(_) | Type::Ref(_) => true,
            Type::Sum(s) => self.sums[s.index()].is_nullary(),
            _ => false,
        }
    }

    /// Returns whether values of the type can be map keys: `Str` and
    /// nullary sum types.
    pub(crate) fn is_map_key(&self, id: TypeId) -> bool {
        match self.get(self.peel(id)) {
            Type::Error | Type::Str => true,
            Type::Sum(s) => self.sums[s.index()].is_nullary(),
            _ => false,
        }
    }

    /// Returns whether the type contains a function or part type, which
    /// makes its values impossible to render.
    pub(crate) fn has_code(&mut self, id: TypeId) -> bool {
        let id = self.peel(self.resolve(id));
        let mut work = vec![id];
        let mut seen = BTreeSet::new();
        let mut settled = true;
        let mut found = false;
        while let Some(id) = work.pop() {
            let id = self.peel(self.resolve(id));
            if let Some(&known) = self.code.known.get(&id) {
                found |= known;
                if found {
                    break;
                }
                continue;
            }
            if !seen.insert(id) {
                continue;
            }
            #[cfg(test)]
            crate::work::count();
            match self.get(id) {
                Type::Fn(..) | Type::Part(_) | Type::Opaque(_) => {
                    found = true;
                    break;
                }
                Type::List(t) | Type::Set(t) | Type::Option(t) | Type::Refined(t, _) => {
                    work.push(*t);
                }
                Type::Map(k, v) => work.extend([*k, *v]),
                Type::Var(_) => settled = false,
                Type::Struct(s) => {
                    let def = &self.structs[s.index()];
                    settled &= def.filled;
                    work.extend(&def.args);
                    work.extend(def.fields.iter().map(|field| field.ty));
                }
                Type::Sum(s) => {
                    let def = &self.sums[s.index()];
                    settled &= def.filled;
                    work.extend(&def.args);
                    let payloads = def.variants.iter().filter_map(|v| v.fields.as_ref());
                    work.extend(payloads.flatten().map(|field| field.ty));
                }
                _ => {}
            }
        }
        if found {
            if !self.is_open(id) {
                self.code.known.insert(id, true);
            }
        } else if settled {
            self.code
                .known
                .extend(seen.into_iter().map(|id| (id, false)));
        }
        found
    }

    /// Returns whether values of the type are totally ordered: `Int`,
    /// `Float`, `Str` and nullary sum types.
    pub(crate) fn is_ordered(&self, id: TypeId) -> bool {
        match self.get(self.peel(id)) {
            Type::Error | Type::Int | Type::Float | Type::Str => true,
            Type::Sum(s) => self.sums[s.index()].is_nullary(),
            _ => false,
        }
    }

    /// Returns whether values of the type can be interpolated into a
    /// string.
    pub(crate) fn is_text(&self, id: TypeId) -> bool {
        match self.get(self.peel(id)) {
            Type::Error | Type::Str | Type::Int | Type::Float | Type::Bool => true,
            Type::Symbol(_) | Type::Ref(_) => true,
            Type::Sum(s) => self.sums[s.index()].is_nullary(),
            _ => false,
        }
    }

    /// Returns the struct of a struct type.
    pub(crate) fn as_struct(&self, id: TypeId) -> Option<StructId> {
        match self.get(self.peel(id)) {
            Type::Struct(s) => Some(*s),
            _ => None,
        }
    }

    /// Returns the sum of a sum type.
    pub(crate) fn as_sum(&self, id: TypeId) -> Option<SumId> {
        match self.get(self.peel(id)) {
            Type::Sum(s) => Some(*s),
            _ => None,
        }
    }

    pub(crate) fn structure(&self, id: StructId) -> &StructDef {
        &self.structs[id.index()]
    }

    /// Returns whether two struct types instantiate the same declaration,
    /// so that their values have the same fields.
    pub(crate) fn same_struct_decl(&self, a: StructId, b: StructId) -> bool {
        a == b
            || matches!(
                (self.structs[a.index()].decl, self.structs[b.index()].decl),
                (Some(x), Some(y)) if x == y
            )
    }

    /// Returns the length in bytes of the names that a value of the struct
    /// `id` carries in its other forms: its own and those of its fields.
    pub(crate) fn struct_text(&self, id: StructId) -> u64 {
        let def = self.structure(id);
        def.text.saturating_add(def.name.len() as u64)
    }

    /// Returns the length in bytes of the names that a variant of the sum
    /// `id` carries, as [`Types::struct_text`] does for a struct.
    pub(crate) fn variant_text(&self, id: SumId, index: u32) -> u64 {
        let def = self.sum(id);
        let variant = def.variants.get(index as usize);
        let fields = variant.into_iter().flat_map(|v| v.fields.iter().flatten());
        fields
            .map(|field| field.name.len())
            .chain(variant.map(|v| v.name.len()))
            .fold(def.name.len(), usize::saturating_add) as u64
    }

    pub(crate) fn sum(&self, id: SumId) -> &SumDef {
        &self.sums[id.index()]
    }

    /// Returns the value and error types of a built-in `Result`
    /// instantiation.
    pub(crate) fn result_parts(&self, ty: TypeId) -> Option<(TypeId, TypeId)> {
        match self.get(self.peel(self.resolve(ty))) {
            Type::Sum(s) => {
                let def = &self.sums[s.index()];
                let decl = def.decl.unwrap_or(*s);
                if decl == self.result_sum && def.args.len() == 2 {
                    Some((def.args[0], def.args[1]))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Returns the type as it is written in source text.
    pub(crate) fn render(&self, id: TypeId) -> String {
        self.written(id, false, usize::MAX)
    }

    /// Returns [`Types::render`] of the type for a message, cut to a length
    /// that a reader can take in.
    pub(crate) fn show(&self, id: TypeId) -> String {
        self.written(id, false, SHOWN)
    }

    /// Returns [`Types::render_plain`] of the type for a message, cut to a
    /// length that a reader can take in.
    pub(crate) fn show_plain(&self, id: TypeId) -> String {
        self.written(id, true, SHOWN)
    }

    /// Writes the type up to about `limit` bytes, and leaves out its
    /// refinements if `plain` is set. Names of types can be far longer than
    /// the program, so nothing past the limit is put together.
    fn written(&self, id: TypeId, plain: bool, limit: usize) -> String {
        enum Piece<'t> {
            Text(&'t str),
            Name(&'t Name),
            Type(TypeId, bool),
        }
        use Piece::{Name as Named, Text};
        let mut out = Cut::new(limit);
        let mut work = vec![Piece::Type(id, plain)];
        while let Some(piece) = work.pop() {
            let (id, plain) = match piece {
                Text(text) => {
                    if !out.push(text) {
                        break;
                    }
                    continue;
                }
                Named(name) => {
                    if !name.write(&mut out) {
                        break;
                    }
                    continue;
                }
                Piece::Type(id, plain) => (id, plain),
            };
            let of = |id: TypeId| Piece::Type(id, plain);
            let start = work.len();
            match self.get(id) {
                Type::Error => work.push(Text("{unknown}")),
                Type::Bool => work.push(Text("Bool")),
                Type::Int => work.push(Text("Int")),
                Type::Float => work.push(Text("Float")),
                Type::Str => work.push(Text("Str")),
                Type::Bytes => work.push(Text("Bytes")),
                Type::Path => work.push(Text("Path")),
                Type::Data => work.push(Text("Data")),
                Type::List(t) => work.extend([Text("List<"), of(*t), Text(">")]),
                Type::Set(t) => work.extend([Text("Set<"), of(*t), Text(">")]),
                Type::Map(k, v) => {
                    work.extend([Text("Map<"), of(*k), Text(", "), of(*v), Text(">")]);
                }
                Type::Option(t) => work.extend([Text("Option<"), of(*t), Text(">")]),
                Type::Ref(s) => {
                    work.extend([Text("Ref<"), Named(&self.structure(*s).name), Text(">")]);
                }
                Type::Part(s) => {
                    work.extend([Text("Part<"), Named(&self.structure(*s).name), Text(">")]);
                }
                Type::Fn(params, ret) => {
                    work.push(Text("Fn("));
                    for (i, param) in params.iter().enumerate() {
                        if i > 0 {
                            work.push(Text(", "));
                        }
                        work.push(of(*param));
                    }
                    work.extend([Text(") -> "), of(*ret)]);
                }
                Type::FnName(f) => {
                    work.extend([Text("FnName<"), Piece::Type(*f, false), Text(">")]);
                }
                Type::Struct(s) => work.push(Named(&self.structure(*s).name)),
                Type::Sum(s) => work.push(Named(&self.sum(*s).name)),
                Type::Symbol(s) => work.push(Text(&self.symbols[s.index()].name)),
                Type::Opaque(o) => work.push(Text(
                    self.opaques
                        .get(o.index())
                        .map_or("{unknown}", |def| def.name.as_str()),
                )),
                Type::Param(p) => work.push(Text(self.param_name(*p))),
                Type::Var(_) => work.push(Text("_")),
                Type::Refined(base, _) if plain => work.push(of(*base)),
                Type::Refined(base, _) => work.extend([of(*base), Text(" where ...")]),
            }
            work[start..].reverse();
        }
        out.finish()
    }

    /// Returns [`Types::render`] of the type as a name to join.
    pub(crate) fn name_of(&self, id: TypeId) -> Name {
        let around = |before: &str, id: TypeId, after: &str| {
            Name::join(vec![before.into(), self.name_of(id), after.into()])
        };
        match self.get(id) {
            Type::List(t) => around("List<", *t, ">"),
            Type::Set(t) => around("Set<", *t, ">"),
            Type::Option(t) => around("Option<", *t, ">"),
            Type::FnName(f) => around("FnName<", *f, ">"),
            Type::Refined(base, _) => around("", *base, " where ..."),
            Type::Map(k, v) => Name::join(vec![
                "Map<".into(),
                self.name_of(*k),
                ", ".into(),
                self.name_of(*v),
                ">".into(),
            ]),
            Type::Fn(params, ret) => {
                let mut parts = vec!["Fn(".into()];
                for (i, param) in params.iter().enumerate() {
                    if i > 0 {
                        parts.push(", ".into());
                    }
                    parts.push(self.name_of(*param));
                }
                parts.extend([") -> ".into(), self.name_of(*ret)]);
                Name::join(parts)
            }
            Type::Ref(s) => Name::join(vec![
                "Ref<".into(),
                self.structure(*s).name.clone(),
                ">".into(),
            ]),
            Type::Part(s) => Name::join(vec![
                "Part<".into(),
                self.structure(*s).name.clone(),
                ">".into(),
            ]),
            Type::Struct(s) => self.structure(*s).name.clone(),
            Type::Sum(s) => self.sum(*s).name.clone(),
            _ => self.render(id).as_str().into(),
        }
    }

    /// Returns the name of an instantiation of the declaration `base`.
    pub(crate) fn instance_name(&self, base: &Name, args: &[TypeId]) -> Name {
        let mut parts = vec![base.clone(), "<".into()];
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                parts.push(", ".into());
            }
            parts.push(self.name_of(*arg));
        }
        parts.push(">".into());
        Name::join(parts)
    }

    /// Returns the type as it is written, without its refinements.
    pub(crate) fn render_plain(&self, id: TypeId) -> String {
        self.written(id, true, usize::MAX)
    }

    /// Returns the declaring file of a nominal type, for telling apart two
    /// types of the same name.
    pub(crate) fn origin(&self, id: TypeId) -> Option<FileId> {
        match self.get(self.peel(id)) {
            Type::Struct(s) => Some(self.structure(*s).file),
            Type::Sum(s) => {
                let def = &self.sums[s.index()];
                let decl = def.decl.unwrap_or(*s);
                (!self.sums[decl.index()].builtin).then_some(self.sums[decl.index()].file)
            }
            Type::Opaque(o) => self.opaques.get(o.index()).and_then(|def| def.file),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;
