//! What the checker records for the evaluator.
//!
//! A program is checked in units. A unit is one file checked in one
//! context: modules, entry files and prelude files have one unit each, and
//! a part file has one unit per struct it is included into. A unit stores a
//! [`Fact`] for every node of its file that the evaluator needs to
//! understand, indexed by node index.
//!
//! The declarations of a file, such as function bodies, field defaults,
//! payload defaults, parameter defaults, the arguments of predicates in
//! refinements and the values of top-level `let` declarations, are facts of
//! the unit of the declaring file. Top-level `let` values are evaluated
//! once, in the order the checker computed, so that every value comes after
//! the values it uses.
//!
//! Refinements belong to declared types. The evaluator checks the
//! refinements of the declared type of a struct field on the final value,
//! of a parameter on each argument, including arguments left to their
//! defaults, of a payload field when the variant is built, and of an
//! annotated `let` on its value.
//!
//! A parameter or payload field without default whose type is an `Option`
//! may be left out of a call, and is then `none`.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::facts::Facts;
use super::host::RelPath;
use super::load::FileId;
use super::types::{GlobalId, HostId, StructId, SumId, SymbolId, TypeId};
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
    /// A unit: a file checked in one context.
    UnitId
);
id!(
    /// A local binding of a unit: a parameter, a `let` inside a body or
    /// expression, a loop variable or a pattern binding.
    LocalId
);

/// A file checked in one context.
#[derive(Debug, Clone)]
pub(crate) struct Unit {
    pub(crate) file: FileId,
    /// The struct the top level of a part file is a body of. `None` for
    /// files that are not part files.
    pub(crate) target: Option<StructId>,
    /// What the checker learned about the nodes.
    pub(crate) facts: Facts,
    pub(crate) locals: Vec<LocalDef>,
}

/// A local binding.
#[derive(Debug, Clone)]
pub(crate) struct LocalDef {
    pub(crate) name: String,
    /// The span of the name where it is bound.
    pub(crate) span: Span,
    pub(crate) ty: TypeId,
    /// The `self` fields the value reads, directly or through other
    /// bindings. A binding that reads `self` is late.
    pub(crate) reads: Vec<SelfRead>,
    /// The body whose blocks the reads refer to, for a late binding.
    pub(crate) top: Option<u32>,
    /// The read of an opaque field that leaves the value of the binding
    /// unchecked.
    pub(crate) unchecked: Option<Arc<Read>>,
}

/// What the checker learned about one node.
#[derive(Debug, Clone)]
pub(crate) enum Fact {
    /// Nothing: the node is not one the evaluator looks up.
    None,
    Expr(ExprFact),
    Attr(AttrFact),
    Block(BlockFact),
    Include(IncludeFact),
    Let(LetFact),
    For(ForFact),
    Pattern(PatternFact),
    /// The expression or statement is an unchecked definition, or an
    /// unchecked entry of a split literal. Its other nodes have no facts
    /// the evaluator may use.
    Unchecked(Arc<Read>),
    /// An attribute or block statement that contributes to an opaque
    /// field.
    Opaque(OpaqueFact),
}

/// The first read of an opaque field in an unchecked definition, or what
/// an unchecked contribution writes for an opaque field.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Read {
    pub(crate) file: FileId,
    pub(crate) span: Span,
    /// The opaque field: its struct and the index of the field.
    pub(crate) field: (StructId, usize),
    pub(crate) kind: ReadKind,
}

/// How code reads an opaque field.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ReadKind {
    /// A field access such as `self.package` or `v?.package`.
    Field,
    /// A construction of a value of the named type, which holds the field.
    Construction(String),
    /// A use of the named binding, whose value reads the field as the read
    /// says.
    Binding(String, Arc<Read>),
    /// A top-level `let` of a host module whose type, named here, holds the
    /// field.
    HostType(String),
    /// A statement or a split literal entry that writes the field.
    Contribution,
}

/// An attribute or block statement that contributes to an opaque field.
#[derive(Debug, Clone)]
pub(crate) struct OpaqueFact {
    /// The path from the body to the opaque field, which it ends at.
    pub(crate) steps: Vec<Step>,
    /// The priority of the marker of an attribute statement, read from the
    /// syntax, or plain for a block, whose statements may carry any marker.
    pub(crate) priority: Priority,
    pub(crate) read: Arc<Read>,
}

/// The type, meaning and `self` reads of an expression. There is one for almost
/// every name and call of a program, so what few of them have is behind a
/// pointer.
#[derive(Debug, Clone)]
pub(crate) struct ExprFact {
    /// The type of the value the expression produces, before coercion.
    pub(crate) ty: TypeId,
    pub(crate) meaning: Meaning,
    /// The `self` fields this expression reads, including through bindings.
    pub(crate) reads: Box<[SelfRead]>,
}

/// What an expression node stands for, where the syntax alone does not
/// tell.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Meaning {
    /// The node means what its syntax says.
    Plain,
    /// A local binding.
    Local(LocalId),
    /// A top-level function or `let`.
    Global(GlobalId),
    /// The name of a top-level function, used where an `FnName` is
    /// expected.
    FnName(GlobalId),
    /// A host function of an imported host module.
    Host(HostId),
    /// A nullary variant.
    Variant { sum: SumId, variant: usize },
    /// An identifier, symbol word or string literal read as a literal of a
    /// symbol type.
    Symbol(SymbolId),
    /// An identifier or string literal read as the label of a reference.
    RefLabel(StructId),
    /// A field of a struct value. With `optional`, the access is `?.`.
    Field {
        index: usize,
        structure: StructId,
        optional: bool,
    },
    /// The field `field` of the merged value of the enclosing block that
    /// [`SelfRead::depth`] names.
    SelfField(Box<SelfRead>),
    /// A path literal, resolved inside its import root. An empty `rel`
    /// names the import root itself.
    Path {
        root: usize,
        rel: Option<Box<RelPath>>,
    },
    /// A call.
    Call(Box<CallFact>),
    /// A map or struct literal checked as a value of a struct.
    Struct(StructId),
    /// A list or map comprehension, or a lambda, with the locals it binds.
    Binds(Box<[LocalId]>),
    /// `try e`, with the return type of the enclosing function that an
    /// error or `none` returns from, and whether the operand is a `Result`.
    Try { ret: TypeId, result: bool },
    /// A map comprehension whose key is an identifier, with what the
    /// identifier means.
    MapCompKey {
        binds: Vec<LocalId>,
        key: Box<Meaning>,
    },
}

/// What a call calls and which argument fills each parameter.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CallFact {
    pub(crate) callee: Callee,
    /// For each parameter in declaration order, the node index of the
    /// argument expression, or `None` when the default applies.
    pub(crate) args: Vec<Option<usize>>,
    /// The type the call produces, with its type arguments fixed.
    pub(crate) ret: TypeId,
    /// The type of the callee's body before it is coerced to `ret`, with
    /// the call's type arguments fixed.
    pub(crate) body_ret: TypeId,
}

/// The function a call calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Callee {
    /// A top-level function.
    Global(GlobalId),
    /// A built-in function.
    Builtin(super::builtins::Builtin),
    /// A host function of an imported host module.
    Host(HostId),
    /// The constructor of a symbol type.
    Constructor(SymbolId),
    /// A payload variant.
    Variant { sum: SumId, variant: usize },
    /// The function value the callee expression evaluates to. Every
    /// argument is positional.
    Value,
}

/// A read of `self.field`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SelfRead {
    /// The enclosing block, counted from the outermost block of the body
    /// the read belongs to: the root body of an entry file, the top level
    /// of a part file or a `part { }` body. In a field default, zero is the
    /// struct being defaulted.
    pub(crate) depth: usize,
    pub(crate) structure: StructId,
    pub(crate) field: usize,
}

/// The priority of a contribution written in a body, lowest first. The
/// declared default of a field ranks below all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Priority {
    Default,
    Plain,
    Force,
    Exact,
}

/// One step of an attribute path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// A struct field, or a payload field in a tagged block body. Stepping
    /// through an `Option` field makes the option present.
    Field(usize),
    /// A map key: the key text, or the variant name for a map keyed by a
    /// sum type.
    Key(String),
}

/// The maps that references name, found from the root struct. A field is
/// written as its struct and its position there.
#[derive(Debug, Default)]
pub(crate) struct TargetMaps {
    /// The field that led to each struct, for every struct except the root
    /// that was reached.
    pub(crate) parents: Vec<Option<(StructId, usize)>>,
    /// The field that maps labels to each struct, or `None` for a struct with
    /// more than one such field.
    pub(crate) maps: BTreeMap<StructId, Option<(StructId, usize)>>,
}

impl TargetMaps {
    /// Returns the positions of the fields that lead from the root struct to
    /// the only map of `target`.
    ///
    /// A path is built for each call and never kept, because the paths of all
    /// structs in a chain are as long together as the square of its length.
    pub(crate) fn path(&self, target: StructId) -> Option<Vec<usize>> {
        let mut link = *self.maps.get(&target)?;
        let mut path = Vec::new();
        while let Some((holder, field)) = link {
            #[cfg(test)]
            crate::work::count();
            path.push(field);
            link = self.parents.get(holder.index()).copied().flatten();
        }
        path.reverse();
        Some(path)
    }
}

/// An attribute statement `path = value`.
#[derive(Debug, Clone)]
pub(crate) struct AttrFact {
    pub(crate) steps: Vec<Step>,
    /// The type of the attribute the path ends at.
    pub(crate) ty: TypeId,
    pub(crate) priority: Priority,
    /// The node index of the contributed expression, inside the priority
    /// marker if there is one.
    pub(crate) value: usize,
    /// The `self` fields the value reads. A contribution that reads `self`
    /// is late, and evaluated after merging.
    pub(crate) reads: Vec<SelfRead>,
    /// The statement is `remove(x)`, which removes elements from a list or
    /// a set, and `value` is `x`.
    pub(crate) removal: bool,
    /// Whether the statement can be written with the next higher priority.
    /// There is none above `exact`, and a binding in scope can hide the
    /// marker.
    pub(crate) raisable: bool,
}

/// The field an attribute path ends at.
#[derive(Debug, Clone, Copy)]
pub(crate) enum FieldRef {
    /// A struct field.
    Struct(StructId, usize),
    /// A payload field of a variant.
    Payload {
        sum: SumId,
        variant: usize,
        index: usize,
    },
}

/// What the body of a block statement is typed against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Struct(StructId),
    /// A map, whose attributes are its entries.
    Map {
        key: TypeId,
        value: TypeId,
    },
    /// A variant of a sum type, whose attributes are its payload fields.
    Variant {
        sum: SumId,
        variant: usize,
    },
}

/// How a block statement maps to its attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockRule {
    /// A `block kind` clause on a map field: the block adds the entry of
    /// its label.
    Clause,
    /// A field of struct type, or `Option` of one.
    Field,
    /// A map field, whose entries the body sets.
    MapField,
    /// A field of sum type: the label selects the variant, and the body
    /// sets its payload fields.
    Tagged,
}

/// The label of a block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LabelFact {
    /// A label known statically.
    Static(String),
    /// A string label with interpolation, evaluated when the statement is.
    Dynamic,
}

/// A block statement `kind label { body }`.
#[derive(Debug, Clone)]
pub(crate) struct BlockFact {
    pub(crate) rule: BlockRule,
    /// The field of the enclosing body the block contributes to.
    pub(crate) field: usize,
    pub(crate) label: Option<LabelFact>,
    /// Whether the label names a variant: of the sum type of a tagged
    /// field, or of the sum type a clause's map is keyed by.
    pub(crate) label_variant: bool,
    pub(crate) target: Target,
}

/// An `include` statement.
#[derive(Debug, Clone, Copy)]
pub(crate) enum IncludeFact {
    /// A part file, checked in the given unit.
    File(UnitId),
    /// An expression of type `Part<S>`.
    Value,
}

/// A `let` statement, a top-level `let` or a binding of a `let ... in`
/// expression.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LetFact {
    Local(LocalId),
    Global(GlobalId),
}

/// A `for` statement, with the locals its names are bound to.
#[derive(Debug, Clone)]
pub(crate) struct ForFact {
    pub(crate) binds: Vec<LocalId>,
}

/// What a pattern node matches.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PatternFact {
    /// `_`.
    Wildcard,
    /// A name that binds the value.
    Binder(LocalId),
    /// A literal, compared with the value. For an `Option` scrutinee, a
    /// literal other than `none` matches the present value.
    Literal,
    /// A variant, with the payload field each field pattern matches and the
    /// binding of a field pattern without a nested pattern.
    Variant {
        sum: SumId,
        variant: usize,
        fields: Vec<(usize, Option<LocalId>)>,
    },
    /// Alternatives.
    Or,
}
