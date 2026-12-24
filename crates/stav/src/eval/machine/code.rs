//! The code of the machine: its instructions, the tables that only an error
//! or a limit reads, and the cells that share a unit between evaluations.

use std::ops::Range;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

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

/// The number of registers of a window.
pub(super) const WINDOW: usize = 256;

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
#[derive(Debug, Clone, Copy)]
pub(super) enum Op {
    /// Opens a block: counts `steps` entries, the deepest of which nests
    /// `depth` levels inside the frame.
    Charge {
        steps: u16,
        depth: u16,
    },
    Load(Reg, i32),
    /// Loads a constant of the pool.
    Const(Reg, u32),
    Move(Reg, Reg),
    Add(Reg, Reg, Reg),
    Sub(Reg, Reg, Reg),
    Mul(Reg, Reg, Reg),
    /// Divides and rounds as the edition of the file says.
    Div(Reg, Reg, Reg),
    Rem(Reg, Reg, Reg),
    AddK(Reg, Reg, i32),
    SubK(Reg, Reg, i32),
    MulK(Reg, Reg, i32),
    /// Gives the remainder of a division by a constant other than zero.
    RemK(Reg, Reg, i32),
    Neg(Reg, Reg),
    AddFloat(Reg, Reg, Reg),
    SubFloat(Reg, Reg, Reg),
    MulFloat(Reg, Reg, Reg),
    DivFloat(Reg, Reg, Reg),
    NegFloat(Reg, Reg),
    Jump {
        to: u32,
    },
    /// Jumps when the comparison of two integers holds.
    JumpInt {
        test: Test,
        a: Reg,
        b: Reg,
        to: u32,
    },
    /// Jumps when the comparison of two floats holds.
    JumpFloat {
        test: Test,
        a: Reg,
        b: Reg,
        to: u32,
    },
    JumpLtK {
        a: Reg,
        k: i16,
        to: u32,
    },
    JumpGeK {
        a: Reg,
        k: i16,
        to: u32,
    },
    JumpEqK {
        a: Reg,
        k: i16,
        to: u32,
    },
    JumpNeK {
        a: Reg,
        k: i16,
        to: u32,
    },
    /// Charges for a `range` that a loop runs over without building it. The
    /// bounds are in two registers.
    Range(Reg, Reg),
    /// Adds one to a register, and jumps back when it is below `end`.
    Loop {
        counter: Reg,
        end: Reg,
        to: u32,
    },
    /// Puts `none` in a register of the second stack, which releases what it
    /// held.
    Nothing(Reg),
    /// Copies a value of the second stack.
    Copy(Reg, Reg),
    /// Moves a value of the second stack.
    Take(Reg, Reg),
    /// Copies a number or a `Bool` to the second stack.
    Box(Reg, Reg, Kind),
    /// Copies a number or a `Bool` from the second stack.
    Unbox(Reg, Reg, Kind),
    /// Reads a field of a struct. With `optional`, `none` has the field
    /// `none`.
    Field {
        dst: Reg,
        base: Reg,
        kind: Kind,
        optional: bool,
        index: u16,
    },
    /// Starts a list, or with `pairs` a map, that only this register holds.
    Open {
        dst: Reg,
        pairs: bool,
        len: u32,
    },
    /// Adds a value to a list that [`Op::Open`] started.
    Push {
        to: Reg,
        value: Reg,
        kind: Kind,
    },
    /// Adds an entry to a map that [`Op::Open`] started.
    PushEntry {
        to: Reg,
        key: Reg,
        key_kind: Kind,
        value: Reg,
        value_kind: Kind,
    },
    /// Counts the elements or entries of a collection.
    Length(Reg, Reg),
    /// Reads the element of a list or set at an index.
    Item {
        dst: Reg,
        kind: Kind,
        from: Reg,
        index: Reg,
    },
    /// Reads the entry of a map at an index.
    Entry {
        key: Reg,
        key_kind: Kind,
        value: Reg,
        value_kind: Kind,
        from: Reg,
        index: Reg,
    },
    /// Starts a text that is written piece by piece.
    OpenText,
    /// Adds a constant to the innermost open text.
    Text(u32),
    /// Adds the text of a value to the innermost open text.
    Piece(Reg, Kind),
    /// Starts a map whose entries are ordered as they come.
    OpenMap,
    /// Reads the payload field `index` of a variant.
    Payload {
        dst: Reg,
        kind: Kind,
        from: Reg,
        index: u16,
    },
    /// Jumps when a value is not the variant with this index.
    JumpNotVariant {
        a: Reg,
        variant: u16,
        to: u32,
    },
    /// Jumps when a value is not this literal of a pattern.
    JumpUnlike {
        a: Reg,
        literal: u16,
        to: u32,
    },
    /// Forgets the innermost of what is open.
    Forget(Unfinished),
    /// Starts the environment of a function, which binds nothing.
    Scope,
    /// Adds the environment that also binds a local to a register.
    Bind(Reg, Kind, u32),
    /// Releases the values of the registers from the first to before the
    /// second.
    Release(Reg, Reg),
    /// Leaves the function around the unit with a value.
    Leave(Reg),
    /// Fails, where the checker says that nothing comes.
    Never,
    /// Jumps when a value of the second stack is `none`.
    JumpNone {
        a: Reg,
        to: u32,
    },
    /// Does the work of [`Code::sites`] at an index.
    Run(Reg, Kind, u32),
    /// Reads a top-level `let`, by its identifier, which can evaluate it.
    Global(Reg, Kind, u32),
    /// Checks a register against a type with a refinement.
    Refine(Reg, u32),
    /// Evaluates the default of a parameter.
    Default(Reg, u32),
    /// Stops at the call of a function whose body the checker left unchecked,
    /// by its identifier.
    Unchecked(u32),
    /// Calls a function whose arguments are in the registers from `args` on,
    /// and those of the second stack from [`Call::vals`] on. They become the
    /// first ones of its windows.
    Call {
        dst: Reg,
        args: Reg,
        call: u32,
    },
    /// Ends the unit with the value of a register.
    Return(Reg),
    /// Ends the unit with a value of the second stack.
    ReturnVal(Reg),
    /// Ends the unit in a function whose result type has a refinement, which
    /// the caller checks.
    ReturnRefined(Reg),
}

/// A comparison. The others swap the operands of one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Test {
    Lt,
    Le,
    Eq,
    Ne,
}

/// What an instruction needs only when it stops.
#[derive(Debug, Clone, Copy)]
pub(super) struct Info {
    /// The place of an error of the instruction.
    pub(super) at: Span,
    /// The block that the instruction runs in, or [`NO_BLOCK`] after a join,
    /// where every entry before it is counted.
    pub(super) block: u32,
    /// How many entries of the block the walk counts before it does what the
    /// instruction does.
    pub(super) before: u16,
    /// The nesting of the expression inside the frame.
    pub(super) depth: u16,
    /// The callback that the instruction is part of.
    pub(super) label: Label,
}

/// The number of a callback in [`Code::callbacks`], or zero for none.
pub(super) type Label = u16;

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

/// How much is open of what the machine keeps beside the registers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Unfinished {
    /// Texts that are being written.
    pub(super) texts: u8,
    /// Maps that are being built.
    pub(super) maps: u8,
    /// Arguments of host functions.
    pub(super) hosted: u8,
    /// Environments, each of which binds one local more than the one before.
    pub(super) envs: u8,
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

/// A part of [`Code::operands`] or of [`Code::chars`].
#[derive(Debug, Clone, Copy)]
pub(super) struct Slice {
    pub(super) start: u32,
    pub(super) end: u32,
}

impl Slice {
    fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

/// Work that charges or builds, which the functions of the walk do.
#[derive(Debug, Clone)]
pub(super) struct Site {
    pub(super) work: Work,
    /// The operands, a part of [`Code::operands`].
    pub(super) args: Slice,
}

/// A value that [`Op::Run`] reads.
#[derive(Debug, Clone, Copy)]
pub(super) struct Operand {
    pub(super) reg: Reg,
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
    /// [`Code::chars`].
    Literal(Slice, Made),
    /// Makes a value of the innermost open text, and closes it.
    Made(Made),
    Bytes(Box<[u8]>),
    FnName(GlobalId),
    /// Makes a symbol of a string.
    Symbol(SymbolId),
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
    pub(super) at: Span,
    /// The nesting of the expression inside the frame, or zero for a step
    /// that enters no expression, such as that of `==`.
    pub(super) depth: u16,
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
    pub(super) consts: Vec<i64>,
    pub(super) calls: Vec<Call>,
    pub(super) defaults: Vec<DefaultOf>,
    pub(super) refined: Vec<Refined>,
    pub(super) callbacks: Vec<Callback>,
    pub(super) sites: Vec<Site>,
    /// The operands of all sites.
    pub(super) operands: Vec<Operand>,
    /// All constant texts, one after the other.
    pub(super) chars: String,
    /// The parts of [`Code::chars`] that [`Op::Text`] adds.
    pub(super) texts: Vec<Slice>,
    pub(super) likes: Vec<Like>,
    /// Whether the code keeps an environment beside its registers, because it
    /// makes a value that captures one.
    pub(super) keeps: bool,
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
            consts: Vec::new(),
            calls: Vec::new(),
            defaults: Vec::new(),
            refined: Vec::new(),
            callbacks: Vec::new(),
            sites: Vec::new(),
            operands: Vec::new(),
            chars: String::new(),
            texts: Vec::new(),
            likes: Vec::new(),
            keeps: false,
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
        self.consts.clear();
        self.calls.clear();
        self.defaults.clear();
        self.refined.clear();
        self.callbacks.clear();
        self.sites.clear();
        self.operands.clear();
        self.chars.clear();
        self.texts.clear();
        self.likes.clear();
        self.inputs.clear();
        (self.keeps, self.vals, self.result) = (false, 0, Kind::Val);
        (self.unit, self.file) = (cx.unit, cx.file);
        (self.span, self.edition) = (span, edition);
    }

    /// Returns the operands of a site.
    pub(super) fn args(&self, site: &Site) -> &[Operand] {
        self.operands.get(site.args.range()).unwrap_or_default()
    }

    /// Returns a constant text.
    pub(super) fn text(&self, text: Slice) -> &str {
        self.chars.get(text.range()).unwrap_or_default()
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
    /// Whether the unit ran before it was compiled.
    ran: AtomicBool,
    /// The code, or none for a unit that the machine cannot run.
    code: OnceLock<Option<Box<Code>>>,
}

/// What a cell says about its unit.
pub(super) enum Found<'c> {
    Code(&'c Code),
    /// The unit is walked, because the machine cannot run it or because this
    /// is its first run.
    Walk,
    /// The unit is worth compiling.
    Compile,
}

impl Cell {
    /// Returns what to do for a run of the unit. Most units run once, and
    /// compiling one takes longer than walking it, so it waits for the
    /// second run. `forced` compiles it at once or never.
    pub(super) fn find(&self, forced: Option<bool>) -> Found<'_> {
        if forced == Some(false) {
            return Found::Walk;
        }
        match self.code.get() {
            Some(Some(code)) => Found::Code(code),
            Some(None) => Found::Walk,
            None if forced.is_some() || self.ran.swap(true, Ordering::Relaxed) => Found::Compile,
            None => Found::Walk,
        }
    }

    /// Publishes a copy of the code of the unit, which takes no more storage
    /// than it needs, and returns the one that stays.
    pub(super) fn publish(&self, code: Option<&Code>) -> Option<&Code> {
        // An error means that another thread was first with the same code.
        let _ = self.code.set(code.map(|code| Box::new(code.clone())));
        self.code.get()?.as_deref()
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
        let cell = self.functions.get()?.get(g.index())?;
        cell.code.get()?.as_deref()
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
