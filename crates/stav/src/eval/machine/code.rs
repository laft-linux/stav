//! The code of the machine: its instructions, the tables that only an error
//! or a limit reads, and the cells that share a unit between evaluations.

use std::ops::{Deref, DerefMut, Range};
use std::sync::OnceLock;

use super::super::expr::Cx;
use super::super::val::Val;
use crate::ast::BinaryOp;
use crate::check::FileId;
use crate::check::builtins::Builtin;
use crate::check::model::{LocalId, Meaning, SelfRead, UnitId};
use crate::check::types::{GlobalId, HostId, StructId, SumId, SymbolId, TypeId};
use crate::edition::Edition;
use crate::span::Span;

/// A register of the window of a frame.
pub(super) type Reg = u8;

/// A register of a frame, which has as many as its code needs. An instruction
/// names only those of the window.
pub(super) type Register = u32;

/// The number of registers of a window.
pub(super) const WINDOW: usize = 256;

/// The first of the registers at the end of the window that no value stays in.
/// The values of registers past the window pass through them.
pub(super) const PASSAGE: usize = WINDOW - 4;

/// The most entries of a block, which bounds the work between two looks at
/// the cancellation flag.
pub(super) const BLOCK: usize = 256;

/// How a register holds a value. The compiler knows it for every register, so
/// no register says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Zero or one.
    Bool,
    Int,
    /// The bits of the number.
    Float,
    /// Any other value, in a register of the second stack.
    Val,
}

impl Kind {
    /// Returns the register contents of `value`, or `None` when it is of
    /// another kind.
    pub(super) fn cell(self, value: &Val) -> Option<i64> {
        match (self, value) {
            (Self::Bool, Val::Bool(b)) => Some(i64::from(*b)),
            (Self::Int, Val::Int(i)) => Some(*i),
            (Self::Float, Val::Float(f)) => Some(float_cell(*f)),
            _ => None,
        }
    }

    /// Returns the value that a register of this kind holds.
    pub(super) fn value(self, cell: i64) -> Val {
        match self {
            Self::Bool => Val::Bool(cell != 0),
            Self::Int => Val::Int(cell),
            Self::Float => Val::Float(cell_float(cell)),
            Self::Val => Val::None,
        }
    }
}

/// Returns the register contents of a float.
pub(super) fn float_cell(f: f64) -> i64 {
    f.to_bits().cast_signed()
}

/// Returns the float whose bits a register holds.
pub(super) fn cell_float(cell: i64) -> f64 {
    f64::from_bits(cell.cast_unsigned())
}

/// An instruction. The first register is the one it writes, and `to` is the
/// index of the instruction that a jump goes on at.
///
/// The compiler names registers by [`Register`], and [`Op::with`] gives the
/// instruction that the machine runs.
#[derive(Debug, Copy)]
pub(super) enum Op<R = Reg> {
    /// Opens a block: counts `steps` entries, the deepest of which nests
    /// `depth` levels inside the frame.
    Charge {
        steps: u16,
        depth: u16,
    },
    Load(R, i32),
    /// Loads a constant of the pool.
    Const(R, u32),
    Move(R, R),
    Add(R, R, R),
    Sub(R, R, R),
    Mul(R, R, R),
    /// Divides and rounds as the edition of the file says.
    Div(R, R, R),
    Rem(R, R, R),
    AddK(R, R, i32),
    SubK(R, R, i32),
    MulK(R, R, i32),
    /// Gives the remainder of a division by a constant other than zero.
    RemK(R, R, i32),
    Neg(R, R),
    AddFloat(R, R, R),
    SubFloat(R, R, R),
    MulFloat(R, R, R),
    DivFloat(R, R, R),
    NegFloat(R, R),
    Jump {
        to: u32,
    },
    /// Jumps when the comparison of two integers holds.
    JumpInt {
        test: Test,
        a: R,
        b: R,
        to: u32,
    },
    /// Jumps when the comparison of two floats holds.
    JumpFloat {
        test: Test,
        a: R,
        b: R,
        to: u32,
    },
    JumpLtK {
        a: R,
        k: i16,
        to: u32,
    },
    JumpGeK {
        a: R,
        k: i16,
        to: u32,
    },
    JumpEqK {
        a: R,
        k: i16,
        to: u32,
    },
    JumpNeK {
        a: R,
        k: i16,
        to: u32,
    },
    /// Charges for a `range` that a loop runs over without building it. The
    /// bounds are in two registers.
    Range(R, R),
    /// Adds one to a register, and jumps back when it is below `end`.
    Loop {
        counter: R,
        end: R,
        to: u32,
    },
    /// Puts `none` in a register of the second stack, which releases what it
    /// held.
    Nothing(R),
    /// Copies a value of the second stack.
    Copy(R, R),
    /// Moves a value of the second stack.
    Take(R, R),
    /// Copies a number or a `Bool` to the second stack.
    Box(R, R, Kind),
    /// Copies a number or a `Bool` from the second stack.
    Unbox(R, R, Kind),
    /// Reads a field of a struct. With `optional`, `none` has the field
    /// `none`.
    Field {
        dst: R,
        base: R,
        kind: Kind,
        optional: bool,
        index: u16,
    },
    /// Starts a list, or with `pairs` a map, that only this register holds.
    Open {
        dst: R,
        pairs: bool,
        len: u32,
    },
    /// Adds a value to a list that [`Op::Open`] started.
    Push {
        to: R,
        value: R,
        kind: Kind,
    },
    /// Adds an entry to a map that [`Op::Open`] started.
    PushEntry {
        to: R,
        key: R,
        key_kind: Kind,
        value: R,
        value_kind: Kind,
    },
    /// Counts the elements or entries of a collection.
    Length(R, R),
    /// Reads the element of a list or set at an index.
    Item {
        dst: R,
        kind: Kind,
        from: R,
        index: R,
    },
    /// Reads the entry of a map at an index.
    Entry {
        key: R,
        key_kind: Kind,
        value: R,
        value_kind: Kind,
        from: R,
        index: R,
    },
    /// Starts a text that is written piece by piece.
    OpenText,
    /// Adds a constant to the innermost open text.
    Text(u32),
    /// Adds the text of a value to the innermost open text.
    Piece(R, Kind),
    /// Starts a map whose entries are ordered as they come.
    OpenMap,
    /// Reads the payload field `index` of a variant.
    Payload {
        dst: R,
        kind: Kind,
        from: R,
        index: u16,
    },
    /// Jumps when a value is not the variant with this index.
    JumpNotVariant {
        a: R,
        variant: u16,
        to: u32,
    },
    /// Jumps when a value is not this literal of a pattern.
    JumpUnlike {
        a: R,
        literal: u16,
        to: u32,
    },
    /// Forgets this many of the innermost that are open.
    Forget(Open, u32),
    /// Starts the environment of a function, which binds nothing.
    Scope,
    /// Adds the environment that also binds a local to a register.
    Bind(R, Kind, u32),
    /// Releases the values of `len` registers.
    Release {
        from: Register,
        len: u16,
    },
    /// Brings the value of a register past the window into it. The `last` read
    /// of one moves it.
    Fetch {
        dst: R,
        kind: Kind,
        last: bool,
        from: Register,
    },
    /// Moves a value to a register past the window.
    Store {
        from: R,
        kind: Kind,
        to: Register,
    },
    /// Leaves the function around the unit with a value.
    Leave(R),
    /// Fails, where the checker says that nothing comes.
    Never,
    /// Jumps when a value of the second stack is `none`.
    JumpNone {
        a: R,
        to: u32,
    },
    /// Does the work of [`Code::sites`] at an index.
    Run(R, Kind, u32),
    /// Reads a top-level `let`, by its identifier, which can evaluate it.
    Global(R, Kind, u32),
    /// Checks a register against a type with a refinement.
    Refine(R, Kind, u32),
    /// Evaluates the default of a parameter.
    Default(R, Kind, u32),
    /// Stops at the call of a function whose body the checker left unchecked,
    /// by its identifier.
    Unchecked(u32),
    /// Calls a function whose arguments are in the registers from `args` on,
    /// and those of the second stack from [`Call::vals`] on. They become the
    /// first ones of its windows.
    Call {
        dst: R,
        kind: Kind,
        args: Reg,
        call: u32,
    },
    /// Gives up when a register is unknown, or with `deep` when its value
    /// holds an unknown. This and the ones up to [`Op::Matches`] are only in
    /// the code of a validation.
    Known {
        a: R,
        kind: Kind,
        deep: bool,
    },
    /// Makes the first register unknown when the other one holds an unknown.
    Mix(R, R, Kind),
    /// Makes a register unknown.
    Unknown(R, Kind),
    /// Jumps when a value of the second stack is unknown.
    JumpUnknown {
        a: R,
        to: u32,
    },
    /// Writes whether a value matches the pattern of [`Unsure::tested`] at an
    /// index, and fills the registers of its names when it does.
    Matches(R, u32),
    /// Ends the unit with the value of a register.
    Return(R),
    /// Ends the unit with a value of the second stack.
    ReturnVal(R),
    /// Ends the unit in a function whose result type has a refinement, which
    /// the caller checks.
    ReturnRefined(R, Kind),
}

/// Written by hand because a derived one looks at each field, which copying a
/// unit would do for each instruction.
impl<R: Copy> Clone for Op<R> {
    fn clone(&self) -> Self {
        *self
    }
}

impl Op {
    /// Returns whether an unknown operand leaves the instruction without a
    /// result, which only happens in the code of a validation.
    pub(super) fn can_give_up(self) -> bool {
        matches!(
            self,
            Op::JumpInt { .. }
                | Op::JumpFloat { .. }
                | Op::JumpLtK { .. }
                | Op::JumpGeK { .. }
                | Op::JumpEqK { .. }
                | Op::JumpNeK { .. }
                | Op::JumpNone { .. }
                | Op::JumpNotVariant { .. }
                | Op::Known { .. }
        )
    }
}

/// How the code of a validation goes on when an instruction depends on an
/// unknown value.
#[derive(Debug, Clone, Default)]
pub(super) struct Unsure {
    /// The instructions that can give up, in order.
    pub(super) places: Vec<GivesUp>,
    pub(super) ways: Vec<Way>,
    /// The nodes that the ways leave out.
    pub(super) skipped: Vec<usize>,
    pub(super) tested: Vec<Tested>,
}

/// An instruction that can give up.
#[derive(Debug, Clone, Copy)]
pub(super) struct GivesUp {
    pub(super) pc: usize,
    /// The index of its way.
    pub(super) way: u32,
    /// What is open at the instruction.
    pub(super) open: Unfinished,
}

/// What giving up the value of an expression leads to.
#[derive(Debug, Clone, Copy)]
pub(super) struct Way {
    /// The part of [`Unsure::skipped`] that does not run.
    pub(super) skipped: Slice,
    pub(super) then: Then,
    /// The way that ends the function around the expression, which a `try` in
    /// the skipped nodes may do.
    pub(super) level: u32,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Then {
    /// The expression around this one, whose way this is, is unknown too.
    Up(u32),
    /// A register is unknown, and the code goes on at `to` with what is
    /// `kept` of the open texts, maps and environments.
    Give {
        dst: Register,
        kind: Kind,
        to: u32,
        kept: Unfinished,
    },
    /// The function around the expression ends.
    Return,
}

/// A pattern that a validation tests.
#[derive(Debug, Clone)]
pub(super) struct Tested {
    pub(super) node: usize,
    pub(super) reg: Register,
    pub(super) kind: Kind,
    /// The type of the value.
    pub(super) ty: TypeId,
    /// The registers of the names that it binds.
    pub(super) binds: Vec<(LocalId, Register, Kind)>,
}

/// A comparison. The others swap the operands of one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Test {
    Lt,
    Le,
    Eq,
    Ne,
}

/// A place in a file, in half the storage of a [`Span`]. The size of a source
/// is limited, so its offsets fit.
#[derive(Debug, Clone, Copy)]
pub(super) struct Near {
    start: u32,
    end: u32,
}

impl Near {
    pub(super) fn new(span: Span) -> Self {
        Self {
            start: span.start as u32,
            end: span.end as u32,
        }
    }

    pub(super) fn span(self) -> Span {
        Span {
            start: self.start as usize,
            end: self.end as usize,
        }
    }
}

/// What an instruction needs only when it stops.
#[derive(Debug, Clone, Copy)]
pub(super) struct Info {
    /// The place of an error of the instruction.
    pub(super) at: Near,
    /// The block that the instruction runs in, or [`NO_BLOCK`] after a join,
    /// where every entry before it is counted.
    pub(super) block: u32,
    /// How many entries of the block count before the evaluation does what the
    /// instruction does.
    pub(super) before: u16,
    /// The nesting of the expression inside the frame.
    pub(super) depth: u16,
    /// The callback that the instruction is part of.
    pub(super) label: Label,
}

/// The number of a callback in [`Code::callbacks`], or zero for none.
pub(super) type Label = u32;

/// The call of a lambda that is compiled into the loop of a built-in.
#[derive(Debug, Clone, Copy)]
pub(super) struct Callback {
    /// The place of the call of the built-in.
    pub(super) at: Span,
    /// The callback around this one.
    pub(super) around: Label,
}

/// What [`Op::Refine`] checks.
#[derive(Debug, Clone, Copy)]
pub(super) struct Refined {
    pub(super) ty: TypeId,
    pub(super) kind: Kind,
    pub(super) role: Role,
}

/// What the value of a refinement is.
#[derive(Debug, Clone, Copy)]
pub(super) enum Role {
    /// The value of a binding or an argument of a direct call.
    Value,
    /// The argument `index` that a built-in gives to a callback of the type
    /// `through`.
    Argument { through: TypeId, index: usize },
    /// The result of a callback of the type `through`. The one of a lambda
    /// was not checked yet, and names the body.
    Result { through: TypeId, body: Option<Span> },
}

/// A call of a named function.
#[derive(Debug, Clone)]
pub(super) struct Call {
    pub(super) function: GlobalId,
    pub(super) args: Vec<Kind>,
    /// The first argument of the second stack.
    pub(super) vals: Reg,
    pub(super) result: Kind,
    /// The nesting of the call inside the frame.
    pub(super) depth: u16,
}

/// What the machine keeps beside the registers while it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Open {
    /// Texts that are being written.
    Texts,
    /// Maps that are being built.
    Maps,
    /// Arguments of host functions.
    Hosted,
    /// Environments, each of which binds one local more than the one before.
    Envs,
}

/// How much is open of what the machine keeps beside the registers.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Unfinished {
    pub(super) texts: u32,
    pub(super) maps: u32,
    pub(super) hosted: u32,
    pub(super) envs: u32,
}

impl Unfinished {
    /// Returns what is open beyond `kept`.
    pub(super) fn beyond(self, kept: Self) -> Self {
        Self {
            texts: self.texts.saturating_sub(kept.texts),
            maps: self.maps.saturating_sub(kept.maps),
            hosted: self.hosted.saturating_sub(kept.hosted),
            envs: self.envs.saturating_sub(kept.envs),
        }
    }
}

/// A literal that a pattern compares with a value.
#[derive(Debug, Clone)]
pub(super) enum Like {
    None,
    Bool(bool),
    Int(i64),
    Str(Box<str>),
}

impl Like {
    /// Returns whether `value` is this literal.
    pub(super) fn holds(&self, value: &Val) -> bool {
        match (self, value) {
            (Like::None, Val::None) => true,
            (Like::Bool(a), Val::Bool(b)) => a == b,
            (Like::Int(a), Val::Int(b)) => a == b,
            (Like::Str(a), Val::Str(b)) => **a == **b,
            _ => false,
        }
    }
}

/// What a text becomes.
#[derive(Debug, Clone, Copy)]
pub(super) enum Made {
    Str,
    Symbol(SymbolId),
    Reference(StructId),
    /// A key of a map, which names a variant in a map keyed by a sum type.
    Key(Option<SumId>),
}

/// A part of [`RareLists::operands`] or of [`RareLists::chars`].
#[derive(Debug, Clone, Copy)]
pub(super) struct Slice {
    pub(super) start: u32,
    pub(super) end: u32,
}

impl Slice {
    pub(super) fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

/// Work that charges or builds, which [`Eval::work`](super::super::Eval::work) does.
#[derive(Debug, Clone)]
pub(super) struct Site {
    pub(super) work: Work,
    /// The operands, a part of [`RareLists::operands`].
    pub(super) args: Slice,
}

/// A value that [`Op::Run`] reads.
#[derive(Debug, Clone, Copy)]
pub(super) struct Operand {
    pub(super) reg: Register,
    pub(super) kind: Kind,
    /// Whether nothing reads the register again, so that the value moves.
    pub(super) last: bool,
}

/// What [`Op::Run`] does with its operands.
#[derive(Debug, Clone)]
pub(super) enum Work {
    /// Builds a struct without checks from all of its fields, in order.
    Whole(StructId),
    /// Builds a struct whose fields are given at these indices, and fills in
    /// the others.
    Struct(StructId, Vec<usize>),
    /// Copies the struct in the first operand with other values for the
    /// fields at these indices.
    With(StructId, Vec<usize>),
    /// Makes a value of a text that the source gives, a part of
    /// [`RareLists::chars`].
    Literal(Slice, Made),
    /// Makes a value of the innermost open text, and closes it.
    Made(Made),
    Bytes(Box<[u8]>),
    FnName(GlobalId),
    /// Makes a symbol of a string.
    Symbol(SymbolId),
    /// Calls a function with more arguments than the window has room for.
    Call(GlobalId),
    /// Reads the part of a struct or a variant at an index that no
    /// instruction has room for. With `optional`, `none` has the part `none`.
    Member {
        index: usize,
        optional: bool,
    },
    /// Returns whether the operand is the variant with this index.
    Is(usize),
    /// Returns whether the operand is this literal of a pattern.
    Like(Like),
    /// Makes a lambda, a node of the unit, with the innermost environment.
    Lambda(UnitId, usize),
    /// Evaluates a `part { }`, a node of the unit, with the innermost
    /// environment.
    Part(UnitId, usize),
    HostFn(HostId),
    /// Makes the value of a path literal.
    Path(Meaning),
    /// Reads a field of a block or struct around the unit.
    SelfField(SelfRead),
    /// Evaluates a local whose binding reads `self`, as each read of it does.
    Late(LocalId),
    /// Calls the first operand, an expression of this type, as the call at this
    /// node of the unit does.
    Apply(UnitId, usize, TypeId),
    /// Calls the first operand, an expression of this type, for an element.
    Each(UnitId, TypeId),
    /// Converts an argument of a host function to its parameter type, and
    /// keeps it for the call.
    Hosted(TypeId),
    /// Calls a host function with the arguments that are kept. The operands
    /// are the values at these places, when the function has a cost of its
    /// own.
    HostCall(HostId, Vec<Span>),
    /// Builds a variant. Those with payload say which fields are given.
    Variant(SumId, usize, Option<Vec<bool>>),
    /// Makes the `err` of a `try` one of the type that it returns into.
    Rethrow(TypeId),
    /// Adds an entry, whose key is at a place and can be `computed` by a
    /// comprehension, to the innermost open map.
    Insert {
        key: Span,
        computed: bool,
    },
    /// Makes a map of the innermost open map, and closes it.
    Entries,
    /// Finishes a list that the loop or the literal built.
    List,
    /// Makes a set of the elements of such a list.
    Set,
    /// Makes a map of the entries of a map that a loop built.
    Map,
    /// Sorts the values of such a map by their keys, and makes a list of
    /// them.
    SortBy,
    /// Reads the element at an index or a key.
    Index,
    /// Copies a part of a list, a string or bytes, between the bounds that are
    /// given.
    Slice {
        start: bool,
        end: bool,
    },
    /// Joins two lists, strings or byte sequences.
    Concat,
    /// Applies a built-in that calls no function value.
    Builtin {
        builtin: Builtin,
        ret: TypeId,
        /// The places of the arguments.
        spans: Vec<Span>,
    },
    /// Compares two values with `==`.
    Equal,
    /// Compares two values with `<`, `<=`, `>` or `>=`.
    Order(BinaryOp),
    /// Gives the result of a call, which has the type `declared`, the types
    /// of the call.
    Returned {
        declared: TypeId,
        body: TypeId,
        ret: TypeId,
    },
}

/// The default of a parameter or of a payload field.
#[derive(Debug, Clone, Copy)]
pub(super) struct DefaultOf {
    pub(super) unit: UnitId,
    pub(super) node: usize,
    pub(super) kind: Kind,
    /// Whether it is evaluated once, as those of payload fields are.
    pub(super) once: bool,
}

/// The block of an instruction that has none.
pub(super) const NO_BLOCK: u32 = u32::MAX;

/// Entries that are counted at once.
#[derive(Debug, Clone, Copy)]
pub(super) struct Block {
    /// The index of the first entry.
    pub(super) first: u32,
    pub(super) len: u16,
    /// The callback that the block is part of.
    pub(super) label: Label,
}

/// One step of a block.
#[derive(Debug, Clone, Copy)]
pub(super) struct Entry {
    pub(super) at: Near,
    /// The nesting of the expression inside the frame, or zero for a step
    /// that enters no expression, such as that of `==`.
    pub(super) depth: u16,
}

/// The lists that the code of most small functions has no use for. They are
/// empty when there are none.
#[derive(Debug, Default)]
pub(super) struct Rare(Option<Box<RareLists>>);

/// What [`Rare`] holds.
#[derive(Debug, Clone, Default)]
pub(super) struct RareLists {
    pub(super) consts: Vec<i64>,
    pub(super) defaults: Vec<DefaultOf>,
    pub(super) refined: Vec<Refined>,
    pub(super) callbacks: Vec<Callback>,
    pub(super) sites: Vec<Site>,
    /// The operands of all sites.
    pub(super) operands: Vec<Operand>,
    /// All constant texts, one after the other.
    pub(super) chars: String,
    /// The parts of [`RareLists::chars`] that [`Op::Text`] adds.
    pub(super) texts: Vec<Slice>,
    pub(super) likes: Vec<Like>,
}

impl RareLists {
    const EMPTY: &Self = &Self {
        consts: Vec::new(),
        defaults: Vec::new(),
        refined: Vec::new(),
        callbacks: Vec::new(),
        sites: Vec::new(),
        operands: Vec::new(),
        chars: String::new(),
        texts: Vec::new(),
        likes: Vec::new(),
    };

    fn clear(&mut self) {
        self.consts.clear();
        self.defaults.clear();
        self.refined.clear();
        self.callbacks.clear();
        self.sites.clear();
        self.operands.clear();
        self.chars.clear();
        self.texts.clear();
        self.likes.clear();
    }

    fn is_empty(&self) -> bool {
        self.consts.is_empty()
            && self.defaults.is_empty()
            && self.refined.is_empty()
            && self.callbacks.is_empty()
            && self.sites.is_empty()
            && self.operands.is_empty()
            && self.chars.is_empty()
            && self.texts.is_empty()
            && self.likes.is_empty()
    }
}

impl Clone for Rare {
    fn clone(&self) -> Self {
        Self(self.0.as_ref().filter(|lists| !lists.is_empty()).cloned())
    }
}

impl Deref for Rare {
    type Target = RareLists;

    fn deref(&self) -> &RareLists {
        self.0.as_deref().unwrap_or(RareLists::EMPTY)
    }
}

impl DerefMut for Rare {
    fn deref_mut(&mut self) -> &mut RareLists {
        self.0.get_or_insert_default()
    }
}

/// A compiled unit: one expression in one checked role.
///
/// Its tables are as few allocations as it has kinds of parts, and the
/// compiler writes all units to the same ones.
#[derive(Debug, Clone)]
pub(crate) struct Code {
    pub(super) ops: Vec<Op>,
    /// One for each instruction.
    pub(super) infos: Vec<Info>,
    pub(super) blocks: Vec<Block>,
    pub(super) entries: Vec<Entry>,
    pub(super) calls: Vec<Call>,
    pub(super) rare: Rare,
    /// What only the code of a validation has.
    pub(super) unsure: Option<Box<Unsure>>,
    /// Whether the code keeps an environment beside its registers, because it
    /// makes a value that captures one.
    pub(super) keeps: bool,
    /// How many cells a frame has, which are those of the window at least.
    pub(super) cells: usize,
    /// How many registers of the second stack a frame has.
    pub(super) vals: usize,
    /// The locals that the first registers of the two stacks hold when the
    /// unit starts.
    pub(super) inputs: Vec<(LocalId, Kind)>,
    pub(super) result: Kind,
    /// The place of the whole unit.
    pub(super) span: Span,
    pub(super) unit: UnitId,
    pub(super) file: FileId,
    pub(super) edition: Edition,
}

impl Default for Code {
    fn default() -> Self {
        Self {
            ops: Vec::with_capacity(16),
            infos: Vec::with_capacity(16),
            blocks: Vec::with_capacity(4),
            entries: Vec::with_capacity(16),
            calls: Vec::new(),
            rare: Rare::default(),
            unsure: None,
            keeps: false,
            cells: WINDOW,
            vals: 0,
            inputs: Vec::new(),
            result: Kind::Val,
            span: Span { start: 0, end: 0 },
            unit: UnitId::new(0),
            file: FileId::new(0),
            edition: Edition::FIRST,
        }
    }
}

impl Code {
    /// Empties the code for the unit of `cx` whose expression is at `span`,
    /// and keeps its storage.
    pub(super) fn reset(&mut self, cx: &Cx<'_>, span: Span, edition: Edition) {
        self.ops.clear();
        self.infos.clear();
        self.blocks.clear();
        self.entries.clear();
        self.calls.clear();
        if let Some(lists) = &mut self.rare.0 {
            lists.clear();
        }
        if let Some(unsure) = &mut self.unsure {
            unsure.places.clear();
            unsure.ways.clear();
            unsure.skipped.clear();
            unsure.tested.clear();
        }
        self.inputs.clear();
        (self.keeps, self.result) = (false, Kind::Val);
        (self.cells, self.vals) = (WINDOW, 0);
        (self.unit, self.file) = (cx.unit, cx.file);
        (self.span, self.edition) = (span, edition);
    }

    /// Returns whether the storage is worth keeping for the next unit. A large
    /// literal needs far more than any other one.
    pub(super) fn is_small(&self) -> bool {
        self.infos.capacity() <= 4096 && self.rare.chars.capacity() <= 65536
    }

    /// Returns the operands of a site.
    pub(super) fn args(&self, site: &Site) -> &[Operand] {
        self.rare
            .operands
            .get(site.args.range())
            .unwrap_or_default()
    }

    /// Returns a constant text.
    pub(super) fn text(&self, text: Slice) -> &str {
        self.rare.chars.get(text.range()).unwrap_or_default()
    }

    /// Returns the entries of a block.
    pub(super) fn block(&self, block: u32) -> &[Entry] {
        self.blocks
            .get(block as usize)
            .and_then(|b| {
                self.entries
                    .get(b.first as usize..b.first as usize + usize::from(b.len))
            })
            .unwrap_or_default()
    }
}

/// The code of one unit, once an evaluation compiled it.
///
/// Threads that need a unit at the same time compile it each, and the first
/// result stays. None waits for another.
#[derive(Debug, Default)]
pub(crate) struct Cell {
    code: OnceLock<Box<Code>>,
}

impl Cell {
    /// Returns the code of the unit when there is some.
    pub(super) fn find(&self) -> Option<&Code> {
        self.code.get().map(Box::as_ref)
    }

    /// Publishes a copy of the code of the unit, which takes no more storage
    /// than it needs, and returns the one that stays.
    /// Another thread may be first with the same code.
    pub(super) fn publish(&self, code: &Code) -> &Code {
        self.code.get_or_init(|| Box::new(code.clone()))
    }
}

/// How many nodes next to each other have their cells made together.
const CHUNK: usize = 32;

/// The cells of nodes next to each other.
type Chunk = OnceLock<Box<[Cell]>>;

/// The chunks of one unit of the checker.
type Nodes = OnceLock<Box<[Chunk]>>;

/// The cells of a program. They are made in chunks when a unit that can run
/// again does so for the first time, because few of the nodes of a program
/// are such units.
#[derive(Debug, Default)]
pub(crate) struct Cells {
    /// One cell for each top-level declaration, for the bodies of functions.
    functions: OnceLock<Box<[Cell]>>,
    /// For each unit of the checker, the chunks of its nodes.
    units: OnceLock<Box<[Nodes]>>,
}

fn empty<T: Default>(len: usize) -> Box<[T]> {
    (0..len).map(|_| T::default()).collect()
}

impl Cells {
    /// Returns the cell of the body of the function `g` out of `globals`
    /// declarations.
    pub(super) fn function(&self, g: GlobalId, globals: usize) -> Option<&Cell> {
        self.functions.get_or_init(|| empty(globals)).get(g.index())
    }

    /// Returns the code of the body of `g` when there is one.
    pub(super) fn compiled(&self, g: GlobalId) -> Option<&Code> {
        self.functions.get()?.get(g.index())?.find()
    }

    /// Returns the cell of the node `node` of the unit `unit` out of
    /// `units`, which has `nodes` nodes.
    pub(super) fn node(
        &self,
        (unit, units): (usize, usize),
        (node, nodes): (usize, usize),
    ) -> Option<&Cell> {
        self.units
            .get_or_init(|| empty(units))
            .get(unit)?
            .get_or_init(|| empty(nodes.div_ceil(CHUNK)))
            .get(node / CHUNK)?
            .get_or_init(|| empty(CHUNK))
            .get(node % CHUNK)
    }
}
