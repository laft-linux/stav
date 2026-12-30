//! The compiler: one pass over the syntax tree of an expression and the facts
//! that the checker recorded for it.
//!
//! The entries of a block are written in the order in which their steps count,
//! which is the order in which the pass meets the expressions. There is code
//! for every expression that the checker accepts. What the compiler does not
//! expect breaks an invariant of the checker, and stops the evaluation.

use std::borrow::Cow;

use super::super::Eval;
use super::super::env::{Env, Slot, lookup};
use super::super::expr::Cx;
use super::code::{
    BLOCK, Block, Call, Callback, Code, DefaultOf, Entry, GivesUp, Info, Kind, Label, Like, Made,
    NO_BLOCK, Near, Op, Open, Operand, PASSAGE, Refined, Reg, Register, Role, Site, Slice, Test,
    Tested, Then, Unfinished, WINDOW, Way, Work, float_cell,
};
use super::far::Far;
use crate::ast::{self, BinaryOp, Expr, Key, LiteralKind, Pattern, StrPart, UnaryOp};
use crate::check::FileId;
use crate::check::builtins::Builtin;
use crate::check::decls::{FnSig, GlobalKind};
use crate::check::model::{CallFact, Callee, Fact, LetFact, LocalId, Meaning, PatternFact, UnitId};
use crate::check::types::{GlobalId, HostId, ParamDef, StructId, SumId, Type, TypeId, Types};
use crate::lexer::{parse_float, parse_int};
use crate::span::Span;
use crate::syntax::SyntaxNode;

/// How many nodes the compiler reads between two looks at the cancellation
/// flag.
const CHECK_NODES: u32 = 256;

/// Why there is no code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    /// The syntax tree lacks a part that a program without errors has.
    Incomplete,
    /// The checker recorded something else than the expression needs.
    NoFacts,
    /// The checker found no type.
    Untyped,
    /// A value has another type than its place.
    Misfit,
    /// A table has more entries than an index can count.
    TooLarge,
    /// The unit makes a value that captures its environment, so the code has
    /// to keep one.
    Captured,
    /// The host cancelled the call. Another one may compile the unit.
    Cancelled,
}

impl Refusal {
    /// Returns the invariant that is broken, or `None` for a cancelled call.
    pub(super) fn broken(self) -> Option<&'static str> {
        match self {
            Self::Incomplete => Some("an expression is incomplete"),
            Self::NoFacts => Some("an expression has other facts than its code needs"),
            Self::Untyped => Some("an expression has no type"),
            Self::Misfit => Some("a value does not have the type of its place"),
            Self::TooLarge => Some("an expression has too many parts"),
            Self::Captured => Some("the environment of a captured value is missing"),
            Self::Cancelled => None,
        }
    }
}

type C<T> = Result<T, Refusal>;

/// Where a unit finds the locals that it does not bind itself.
pub(super) enum Inputs<'a> {
    /// In its environment, whose locals it reads as it needs them.
    Free,
    /// They are the parameters of this function, whose body is the unit.
    Function(&'a FnSig),
}

/// Returns how a register holds a value of the type `ty`, or `None` after an
/// error of the checker.
fn kind(types: &Types, ty: TypeId) -> Option<Kind> {
    match types.get(types.peel(types.resolve(ty))) {
        Type::Bool => Some(Kind::Bool),
        Type::Int => Some(Kind::Int),
        Type::Float => Some(Kind::Float),
        Type::Error => None,
        _ => Some(Kind::Val),
    }
}

/// The first registers of the two stacks that hold nothing.
#[derive(Clone, Copy)]
struct Next {
    cells: usize,
    vals: usize,
}

/// The instructions whose jump waits for its place.
type Jumps = Vec<usize>;

/// What a loop runs over.
enum Source {
    /// The numbers between two registers.
    Range(Register, Register),
    /// The collection in a register of the second stack.
    Items(Register),
}

/// The callback of a loop.
#[derive(Clone, Copy)]
enum Called<'c> {
    /// It runs without a value for the function.
    InPlace(Expr<'c>),
    /// The function is in a register, from an expression of this type.
    Value(Register, TypeId),
}

/// Returns the work that gives the value of a name.
fn meant(meaning: &Meaning) -> C<Work> {
    Ok(match *meaning {
        Meaning::SelfField(ref read) => Work::SelfField(**read),
        Meaning::Variant { sum, variant } => Work::Variant(sum, variant, None),
        Meaning::FnName(g) => Work::FnName(g),
        Meaning::Host(id) => Work::HostFn(id),
        Meaning::Local(id) => Work::Late(id),
        Meaning::Path { .. } => Work::Path(meaning.clone()),
        _ => return Err(Refusal::NoFacts),
    })
}

/// A loop that is being compiled.
struct Each {
    /// The next number or index.
    counter: Register,
    end: Register,
    /// The collection, unless the loop runs over a `range`.
    items: Option<Register>,
    /// The first instruction that runs for each item.
    body: u32,
    /// The jumps out of the loop.
    done: Jumps,
}

/// Where a `try` in a callback that runs in place goes with its value.
struct Around {
    /// The result of the callback.
    dst: (Register, Kind),
    /// The registers that the body does not write.
    vals: usize,
    /// What is open around the body.
    open: Unfinished,
    /// The jumps to the end of the body.
    jumps: Jumps,
}

struct Compiler<'e, 'c> {
    eval: &'e mut Eval<'c>,
    unit: UnitId,
    code: &'e mut Code,
    /// The locals in scope, innermost last.
    locals: Vec<(LocalId, Register, Kind)>,
    /// Whether a local has the register of the second stack at an index.
    named: Vec<bool>,
    /// The locals that are evaluated for each read, in order.
    late: Vec<LocalId>,
    next: Next,
    /// The nesting of the expression being compiled.
    depth: u16,
    /// The callback being compiled.
    label: Label,
    /// The callbacks around the expression, innermost last.
    around: Vec<Around>,
    /// How a `try` outside them leaves the unit.
    leave: fn(Register) -> Op<Register>,
    unfinished: Unfinished,
    /// The indices of the `Charge` of the open block and of the block.
    open: Option<(usize, u32)>,
    /// In the code of a validation, the way of an instruction that depends on
    /// an unknown value.
    way: u32,
    /// The way that ends the callback or the unit around the expression.
    level: u32,
    /// Whether a `try` was compiled.
    returns: bool,
    nodes: u32,
}

/// Compiles the expression `e` of `cx` to `code`, whose storage is used again.
pub(super) fn compile<'c>(
    eval: &mut Eval<'c>,
    cx: &Cx<'_>,
    e: Expr<'c>,
    inputs: &Inputs<'_>,
    code: &mut Code,
) -> C<()> {
    match compile_as(eval, cx, e, (inputs, false), code) {
        Err(Refusal::Captured) => compile_as(eval, cx, e, (inputs, true), code),
        done => done,
    }
}

/// Compiles `e` to code that `keeps` an environment or has none.
fn compile_as<'c>(
    eval: &mut Eval<'c>,
    cx: &Cx<'_>,
    e: Expr<'c>,
    (inputs, keeps): (&Inputs<'_>, bool),
    code: &mut Code,
) -> C<()> {
    code.reset(cx, e.syntax().span(), e.syntax().edition());
    // A call in other code expects the declared result of a function.
    let ty = match inputs {
        Inputs::Function(sig) => sig.ret,
        Inputs::Free => eval.static_type(cx.unit, e.syntax().index()),
    };
    let result = kind(&eval.c.types, ty).ok_or(Refusal::Untyped)?;
    let leave = match inputs {
        Inputs::Function(sig) if eval.is_refined(sig.ret) => |a| Op::ReturnRefined(a, Kind::Val),
        Inputs::Function(_) => Op::ReturnVal,
        Inputs::Free => Op::Leave,
    };
    (code.keeps, code.result) = (keeps, result);
    if eval.validation.is_some() {
        // The first way ends the unit.
        let end = Way {
            skipped: Slice { start: 0, end: 0 },
            then: Then::Return,
            level: 0,
        };
        code.unsure.get_or_insert_default().ways.push(end);
    }
    let mut compiler = Compiler {
        eval,
        unit: cx.unit,
        code,
        locals: Vec::new(),
        named: Vec::new(),
        late: Vec::new(),
        next: Next { cells: 0, vals: 0 },
        depth: 0,
        label: 0,
        around: Vec::new(),
        leave,
        unfinished: Unfinished::default(),
        open: None,
        way: 0,
        level: 0,
        returns: false,
        nodes: 0,
    };
    compiler.inputs(e.syntax(), inputs, &cx.env)?;
    if keeps && matches!(inputs, Inputs::Function(_)) {
        compiler.emit(Op::Scope, e.syntax().span())?;
        compiler.unfinished.envs = 1;
        compiler.bind(0, e.syntax().span())?;
    }
    let (reg, _) = compiler.operand_as(e, result)?;
    compiler.forget(Unfinished::default(), e.syntax().span())?;
    let end = match inputs {
        Inputs::Function(sig) if compiler.eval.is_refined(sig.ret) => {
            Op::ReturnRefined(reg, result)
        }
        _ if result == Kind::Val => Op::ReturnVal(reg),
        _ => Op::Return(reg),
    };
    compiler.emit(end, e.syntax().span())?;
    compiler.close();
    if compiler.returns && compiler.validates() {
        let early = compiler.register(Kind::Val)?;
        compiler.arrive(0, (early, Kind::Val), Unfinished::default())?;
        compiler.emit(leave(early), e.syntax().span())?;
        compiler.close();
    }
    Ok(())
}

impl<'c> Compiler<'_, 'c> {
    /// Gives a register to every local that the unit reads and does not bind.
    fn inputs(&mut self, root: SyntaxNode<'c>, inputs: &Inputs<'_>, env: &Env) -> C<()> {
        match inputs {
            Inputs::Function(sig) => {
                for (&id, param) in sig.binds.iter().zip(sig.params.iter()) {
                    self.input(id, param.ty)?;
                }
            }
            Inputs::Free => {
                let mut free = self.free(root)?;
                let late = |id: &LocalId| matches!(lookup(env, *id), Some(Slot::Late(_)));
                self.late = free.extract_if(.., |id| late(id)).collect();
                for id in free {
                    self.input(id, self.eval.local_type(self.unit, id))?;
                }
            }
        }
        Ok(())
    }

    fn input(&mut self, id: LocalId, ty: TypeId) -> C<()> {
        let kind = self.kind(ty)?;
        let reg = self.register(kind)?;
        self.code.inputs.push((id, kind));
        self.name(id, reg, kind);
        Ok(())
    }

    /// Brings a local into scope.
    fn name(&mut self, id: LocalId, reg: Register, kind: Kind) {
        self.locals.push((id, reg, kind));
        if kind == Kind::Val {
            let reg = reg as usize;
            if self.named.len() <= reg {
                self.named.resize(reg + 1, false);
            }
            self.named[reg] = true;
        }
    }

    /// Ends the locals after the first `scope`.
    fn unname(&mut self, scope: usize) {
        for &(_, reg, kind) in self.locals.get(scope..).unwrap_or_default() {
            if kind == Kind::Val {
                self.named[reg as usize] = false;
            }
        }
        self.locals.truncate(scope);
    }

    /// Adds the locals after the first `scope` to the environment, when the
    /// code keeps one.
    fn bind(&mut self, scope: usize, at: Span) -> C<()> {
        if !self.code.keeps {
            return Ok(());
        }
        for index in scope..self.locals.len() {
            let (id, reg, kind) = self.locals[index];
            self.unfinished.envs += 1;
            self.emit(Op::Bind(reg, kind, id.0), at)?;
        }
        Ok(())
    }

    /// Forgets what is open beyond `kept`.
    fn forget(&mut self, kept: Unfinished, at: Span) -> C<()> {
        let now = self.unfinished.beyond(kept);
        for (what, open) in [
            (Open::Texts, now.texts),
            (Open::Maps, now.maps),
            (Open::Hosted, now.hosted),
            (Open::Envs, now.envs),
        ] {
            if open != 0 {
                self.add(Op::Forget(what, open), at);
            }
        }
        Ok(())
    }

    /// Ends the environments that were added after there were `kept`.
    fn unbind(&mut self, kept: u32, at: Span) -> C<()> {
        let envs = kept;
        let kept = Unfinished {
            envs,
            ..self.unfinished
        };
        self.forget(kept, at)?;
        self.unfinished = kept;
        Ok(())
    }

    /// Returns the locals that the unit reads and does not bind. An unchecked
    /// definition reads none, because it is never evaluated.
    fn free(&mut self, root: SyntaxNode<'c>) -> C<Vec<LocalId>> {
        let (mut read, mut bound) = (Vec::new(), Vec::new());
        let nodes = root.subtree();
        let mut next = nodes.end;
        while next > nodes.start {
            next -= 1;
            let node = next;
            self.count_node()?;
            match self.eval.fact(self.unit, node) {
                Fact::Expr(fact) => match &fact.meaning {
                    Meaning::Local(id) => read.push(*id),
                    Meaning::Binds(ids) => bound.extend(ids),
                    Meaning::MapCompKey { binds, key } => {
                        bound.extend(binds);
                        if let Meaning::Local(id) = key.as_ref() {
                            read.push(*id);
                        }
                    }
                    _ => {}
                },
                Fact::Let(LetFact::Local(id)) => bound.push(*id),
                Fact::For(fact) => bound.extend(&fact.binds),
                Fact::Pattern(PatternFact::Binder(id)) => bound.push(*id),
                Fact::Pattern(PatternFact::Variant { fields, .. }) => {
                    bound.extend(fields.iter().filter_map(|&(_, id)| id));
                }
                Fact::Unchecked(_) => {
                    let unchecked = root.tree().node(node).ok_or(Refusal::Incomplete)?;
                    next = unchecked.subtree().start;
                }
                _ => {}
            }
        }
        bound.sort_unstable();
        read.sort_unstable();
        read.dedup();
        read.retain(|id| bound.binary_search(id).is_err());
        Ok(read)
    }

    fn count_node(&mut self) -> C<()> {
        if self.nodes.is_multiple_of(CHECK_NODES) && self.eval.is_cancelled() {
            return Err(Refusal::Cancelled);
        }
        self.nodes += 1;
        Ok(())
    }

    fn kind(&self, ty: TypeId) -> C<Kind> {
        kind(&self.eval.c.types, ty).ok_or(Refusal::Untyped)
    }

    /// Returns the kind of the value that `e` gives. The type of a name, a
    /// literal, a call or of parentheses can be the one that is expected
    /// there, such as an `Option` for a number.
    fn kind_of(&self, e: Expr<'c>) -> C<Kind> {
        let (ty, meaning) = self.meaning(e)?;
        match (e, meaning) {
            (Expr::Paren(paren), _) => self.kind_of(paren.expr().ok_or(Refusal::Incomplete)?),
            (Expr::Name(_), Meaning::Local(id)) if !self.is_late(*id) => Ok(self.local(*id)?.1),
            (Expr::Call(_), Meaning::Call(fact)) => self.kind(fact.ret),
            (Expr::Literal(literal), _) => Ok(match literal.kind() {
                Some(LiteralKind::Int) if self.kind(ty)? != Kind::Float => Kind::Int,
                Some(LiteralKind::Int | LiteralKind::Float) => Kind::Float,
                Some(LiteralKind::True | LiteralKind::False) => Kind::Bool,
                _ => Kind::Val,
            }),
            _ => self.kind(ty),
        }
    }

    /// Takes the next register of the stack for `kind`.
    fn register(&mut self, kind: Kind) -> C<Register> {
        let (next, most) = match kind {
            Kind::Val => (&mut self.next.vals, &mut self.code.vals),
            _ => (&mut self.next.cells, &mut self.code.cells),
        };
        if *next == PASSAGE {
            *next = WINDOW;
        }
        let reg = index(*next)?;
        *next += 1;
        *most = (*most).max(*next);
        Ok(reg)
    }

    /// Adds a step to the open block, or to a new one.
    fn entry(&mut self, at: Span, depth: u16) -> C<()> {
        let full = |block: &Block| usize::from(block.len) == BLOCK;
        if self.open.is_some() && self.code.blocks.last().is_some_and(full) {
            self.close();
        }
        if self.open.is_none() {
            let first = index(self.code.entries.len())?;
            self.open = Some((self.code.ops.len(), index(self.code.blocks.len())?));
            let label = self.label;
            self.code.blocks.push(Block {
                first,
                len: 0,
                label,
            });
            self.add(Op::Charge { steps: 0, depth: 0 }, at);
        }
        if let Some(block) = self.code.blocks.last_mut() {
            block.len += 1;
        }
        self.code.entries.push(Entry {
            at: Near::new(at),
            depth,
        });
        Ok(())
    }

    /// Ends the open block, so that what follows is counted on its own.
    fn close(&mut self) {
        let Some((charge, block)) = self.open.take() else {
            return;
        };
        let entries = self.code.block(block);
        let steps = u16::try_from(entries.len()).unwrap_or(u16::MAX);
        let depth = entries.iter().map(|e| e.depth).max().unwrap_or(0);
        if let Some(op) = self.code.ops.get_mut(charge) {
            *op = Op::Charge { steps, depth };
        }
    }

    fn validates(&self) -> bool {
        self.code.unsure.is_some()
    }

    /// Notes the nodes of expressions that do not run when an unknown value
    /// decides about them.
    fn skipped(&mut self, nodes: impl IntoIterator<Item = Expr<'c>>) -> C<Slice> {
        self.skipped_nodes(nodes.into_iter().map(Expr::syntax))
    }

    fn skipped_nodes(&mut self, nodes: impl Iterator<Item = SyntaxNode<'c>>) -> C<Slice> {
        let Some(unsure) = &mut self.code.unsure else {
            return Ok(Slice { start: 0, end: 0 });
        };
        let start = index(unsure.skipped.len())?;
        unsure.skipped.extend(nodes.map(SyntaxNode::index));
        let end = index(unsure.skipped.len())?;
        Ok(Slice { start, end })
    }

    /// Lets the instructions that follow leave out the nodes `skipped` when
    /// they depend on an unknown value. Returns the way that they had before,
    /// which the caller puts back. Only a validation has ways.
    fn leaves_out(&mut self, skipped: Slice, then: Then) -> C<u32> {
        let (before, level) = (self.way, self.level);
        if let Some(unsure) = &mut self.code.unsure {
            self.way = index(unsure.ways.len())?;
            unsure.ways.push(Way {
                skipped,
                then,
                level,
            });
        }
        Ok(before)
    }

    /// Does what [`Compiler::leaves_out`] does for an expression whose value
    /// is unknown then, up to [`Compiler::arrives`].
    fn gives_up(&mut self, skipped: Slice) -> C<u32> {
        self.leaves_out(skipped, Then::Return)
    }

    /// Lets the way that [`Compiler::gives_up`] began go on here with an
    /// unknown in `dst`, and puts back the one `before`.
    fn arrives(&mut self, before: u32, dst: (Register, Kind)) -> C<()> {
        if self.validates() {
            self.arrive(self.way, dst, self.unfinished)?;
            self.way = before;
        }
        Ok(())
    }

    fn arrive(&mut self, way: u32, (dst, kind): (Register, Kind), kept: Unfinished) -> C<()> {
        self.close();
        let to = index(self.code.ops.len())?;
        let ways = self.code.unsure.as_mut().map(|unsure| &mut unsure.ways);
        if let Some(way) = ways.and_then(|ways| ways.get_mut(way as usize)) {
            way.then = Then::Give {
                dst,
                kind,
                to,
                kept,
            };
        }
        Ok(())
    }

    /// Gives up when the register is unknown, or with `deep` when it holds an
    /// unknown.
    fn known(&mut self, (a, kind): (Register, Kind), deep: bool, at: Span) -> C<()> {
        match self.validates() {
            true => self.emit(Op::Known { a, kind, deep }, at),
            false => Ok(()),
        }
    }

    /// Gives up when what a loop runs over is unknown.
    fn known_source(&mut self, source: &Source, deep: bool, at: Span) -> C<()> {
        match *source {
            // The first jump of the loop looks at the bounds.
            Source::Range(..) => Ok(()),
            Source::Items(items) => self.known((items, Kind::Val), deep, at),
        }
    }

    /// Adds an instruction, with those that move the registers past the window
    /// that it uses.
    #[inline(always)]
    fn emit(&mut self, op: Op<Register>, at: Span) -> C<()> {
        // Neither stack of the unit has left the window so far.
        if self.code.cells.max(self.code.vals) <= WINDOW {
            self.add(op.inside(), at);
            return Ok(());
        }
        self.emit_far(op, at)
    }

    #[cold]
    #[inline(never)]
    fn emit_far(&mut self, op: Op<Register>, at: Span) -> C<()> {
        let mut far = Vec::new();
        let op = op.near(&mut far);
        for op in far.iter().filter_map(Far::before) {
            self.add(op, at);
        }
        self.add(op, at);
        // The value of a jump stays in the passage until the next one comes.
        let jumps = matches!(
            op,
            Op::JumpNone { .. }
                | Op::JumpNotVariant { .. }
                | Op::JumpUnlike { .. }
                | Op::JumpUnknown { .. }
        );
        for op in far.iter().filter_map(Far::after).filter(|_| !jumps) {
            self.add(op, at);
        }
        Ok(())
    }

    fn add(&mut self, op: Op, at: Span) {
        if let Some(unsure) = &mut self.code.unsure
            && op.can_give_up()
        {
            unsure.places.push(GivesUp {
                pc: self.code.ops.len(),
                way: self.way,
                open: self.unfinished,
            });
        }
        let (block, before) = match (self.open, self.code.blocks.last()) {
            (Some((_, open)), Some(block)) => (open, block.len),
            _ => (NO_BLOCK, 0),
        };
        self.code.ops.push(op);
        self.code.infos.push(Info {
            at: Near::new(at),
            block,
            before,
            depth: self.depth,
            label: self.label,
        });
    }

    /// Emits a jump whose place is not known yet, which ends the block.
    fn jump(&mut self, op: Op<Register>, at: Span) -> C<Jumps> {
        self.emit(op, at)?;
        self.close();
        Ok(vec![self.code.ops.len() - 1])
    }

    /// Emits a jump that is always taken, like [`Compiler::jump`].
    fn skip(&mut self, at: Span) -> C<usize> {
        self.emit(Op::Jump { to: 0 }, at)?;
        self.close();
        Ok(self.code.ops.len() - 1)
    }

    /// Lets `jumps` go on at the next instruction, which starts a block.
    fn land(&mut self, jumps: &[usize]) -> C<()> {
        self.close();
        let here = index(self.code.ops.len())?;
        for &jump in jumps {
            match self.code.ops.get_mut(jump) {
                Some(
                    Op::Jump { to }
                    | Op::JumpInt { to, .. }
                    | Op::JumpFloat { to, .. }
                    | Op::JumpLtK { to, .. }
                    | Op::JumpGeK { to, .. }
                    | Op::JumpEqK { to, .. }
                    | Op::JumpNeK { to, .. }
                    | Op::JumpNone { to, .. }
                    | Op::JumpNotVariant { to, .. }
                    | Op::JumpUnknown { to, .. }
                    | Op::JumpUnlike { to, .. },
                ) => *to = here,
                _ => return Err(Refusal::NoFacts),
            }
        }
        Ok(())
    }

    /// Counts the expression `e`, which needs no instruction of its own.
    fn counted(&mut self, e: Expr<'c>) -> C<()> {
        self.count_node()?;
        let depth = self.depth.checked_add(1).ok_or(Refusal::TooLarge)?;
        self.entry(e.syntax().span(), depth)
    }

    /// Counts the expression `e` and compiles its parts one level deeper.
    fn nested<T>(&mut self, e: Expr<'c>, parts: impl FnOnce(&mut Self) -> C<T>) -> C<T> {
        self.counted(e)?;
        self.depth += 1;
        let result = super::super::grow(|| parts(self));
        self.depth -= 1;
        result
    }

    /// Returns what the checker says about an expression.
    fn meaning(&self, e: Expr<'c>) -> C<(TypeId, &'c Meaning)> {
        match self.eval.fact(self.unit, e.syntax().index()) {
            Fact::Expr(fact) => Ok((fact.ty, &fact.meaning)),
            _ => Err(Refusal::NoFacts),
        }
    }

    /// Returns whether a local is evaluated for each read.
    fn is_late(&self, id: LocalId) -> bool {
        self.late.binary_search(&id).is_ok()
    }

    /// Returns the register of a local of the unit.
    fn local(&self, id: LocalId) -> C<(Register, Kind)> {
        // The checker numbers the locals in the order in which they are bound.
        let found = self.locals.binary_search_by_key(&id, |local| local.0);
        let local = found.ok().and_then(|index| self.locals.get(index));
        local
            .map(|&(_, reg, kind)| (reg, kind))
            .ok_or(Refusal::NoFacts)
    }

    /// Compiles `e` and returns the register that holds its value: the one of
    /// the local that it names, or a new one.
    fn operand(&mut self, e: Expr<'c>) -> C<(Register, Kind)> {
        match (e, self.meaning(e)?.1) {
            (Expr::Name(_), Meaning::Local(id)) if !self.is_late(*id) => {
                self.counted(e)?;
                self.local(*id)
            }
            (Expr::Paren(paren), _) => {
                let inner = paren.expr().ok_or(Refusal::Incomplete)?;
                self.nested(e, |c| c.operand(inner))
            }
            _ => {
                let kind = self.kind_of(e)?;
                let reg = self.register(kind)?;
                self.into(e, reg)?;
                Ok((reg, kind))
            }
        }
    }

    /// Compiles `e` like [`Compiler::operand`], into a register for `want`.
    fn operand_as(&mut self, e: Expr<'c>, want: Kind) -> C<(Register, Kind)> {
        if self.kind_of(e)? == want {
            return self.operand(e);
        }
        let reg = self.register(want)?;
        self.fill(e, want, reg)?;
        Ok((reg, want))
    }

    /// Compiles `e` like [`Compiler::into`], into a register for `want`. A
    /// number is also a value of an `Option` and of a type parameter.
    fn fill(&mut self, e: Expr<'c>, want: Kind, dst: Register) -> C<()> {
        let found = self.kind_of(e)?;
        if found == want {
            self.into(e, dst)?;
            return Ok(());
        }
        let next = self.next;
        let reg = self.register(found)?;
        self.into(e, reg)?;
        self.convert((reg, found), want, dst, e.syntax().span())?;
        self.next = next;
        Ok(())
    }

    /// Copies a register to one of another kind.
    fn convert(
        &mut self,
        (reg, found): (Register, Kind),
        want: Kind,
        dst: Register,
        at: Span,
    ) -> C<()> {
        let op = match (found, want) {
            (Kind::Val, Kind::Val) => Op::Take(dst, reg),
            (found, want) if found == want => Op::Move(dst, reg),
            (found, Kind::Val) => Op::Box(dst, reg, found),
            (Kind::Val, want) => Op::Unbox(dst, reg, want),
            _ => return Err(Refusal::Misfit),
        };
        self.emit(op, at)
    }

    /// Returns a register as an operand of [`Op::Run`]. A register that no
    /// local has is read once.
    fn given(&self, (reg, kind): (Register, Kind)) -> Operand {
        let named = || self.named.get(reg as usize) == Some(&true);
        Operand {
            reg,
            kind,
            last: kind == Kind::Val && !named(),
        }
    }

    /// Emits work that [`Eval::work`] does, and ends the block, because it
    /// charges on its own.
    fn run(&mut self, work: Work, args: &[Operand], dst: (Register, Kind), at: Span) -> C<()> {
        let start = index(self.code.rare.operands.len())?;
        self.code.rare.operands.extend_from_slice(args);
        let end = index(self.code.rare.operands.len())?;
        let args = Slice { start, end };
        self.code.rare.sites.push(Site { work, args });
        let site = index(self.code.rare.sites.len())? - 1;
        match Reg::try_from(dst.0) {
            Ok(reg) => self.add(Op::Run(reg, dst.1, site), at),
            Err(_) => self.emit(Op::Run(dst.0, dst.1, site), at)?,
        }
        self.close();
        Ok(())
    }

    /// Compiles `e` so that its value ends in `dst`.
    ///
    /// Each path through the code writes `dst` with its last instruction, so
    /// `dst` can be a register that `e` reads.
    fn into(&mut self, e: Expr<'c>, dst: Register) -> C<Kind> {
        let (ty, meaning) = self.meaning(e)?;
        let next = self.next;
        let found = match e {
            Expr::Literal(_) | Expr::Call(_) if matches!(meaning, Meaning::Path { .. }) => {
                self.named(e, meaning, ty, dst)
            }
            Expr::Literal(literal) => self.nested(e, |c| c.literal(literal, ty, dst)),
            Expr::Name(_) | Expr::Paren(_) => match (e, meaning) {
                (Expr::Paren(paren), _) => {
                    let inner = paren.expr().ok_or(Refusal::Incomplete)?;
                    self.nested(e, |c| c.into(inner, dst))
                }
                (_, Meaning::Local(id)) if self.is_late(*id) => self.named(e, meaning, ty, dst),
                (_, Meaning::Local(id)) => self.nested(e, |c| {
                    let (reg, kind) = c.local(*id)?;
                    let op = match kind {
                        Kind::Val => Op::Copy(dst, reg),
                        _ => Op::Move(dst, reg),
                    };
                    c.emit(op, e.syntax().span())?;
                    Ok(kind)
                }),
                (_, Meaning::Global(g)) => self.global(e, *g, ty, dst),
                (Expr::Name(name), Meaning::Symbol(id)) => self.nested(e, |c| {
                    let text = name.token().map_or("", |t| t.text());
                    c.word(text, Made::Symbol(*id), e, dst)
                }),
                (Expr::Name(name), Meaning::RefLabel(target)) => self.nested(e, |c| {
                    let text = name.token().map_or("", |t| t.text());
                    c.word(text, Made::Reference(*target), e, dst)
                }),
                _ => self.named(e, meaning, ty, dst),
            },
            Expr::Field(_) => match meaning {
                Meaning::Global(g) => self.global(e, *g, ty, dst),
                Meaning::Field {
                    index, optional, ..
                } => {
                    let (index, optional) = (*index, *optional);
                    self.nested(e, |c| c.field(e, (index, optional), ty, dst))
                }
                _ => self.named(e, meaning, ty, dst),
            },
            Expr::List(list) => self.nested(e, |c| c.list(list, ty, dst)),
            Expr::ListComp(comp) => match meaning {
                Meaning::Binds(ids) => self.nested(e, |c| c.list_comp(comp, ids, ty, dst)),
                _ => Err(Refusal::NoFacts),
            },
            Expr::MapComp(comp) => {
                let binds = match meaning {
                    Meaning::Binds(ids) => (&**ids, None),
                    Meaning::MapCompKey { binds, key } => (binds.as_slice(), Some(key.as_ref())),
                    _ => return Err(Refusal::NoFacts),
                };
                self.nested(e, |c| c.map_comp(comp, binds, ty, dst))
            }
            Expr::Str(string) => {
                let made = match meaning {
                    Meaning::Symbol(id) => Made::Symbol(*id),
                    Meaning::RefLabel(target) => Made::Reference(*target),
                    _ => Made::Str,
                };
                self.nested(e, |c| c.string(string, made, dst))?;
                Ok(Kind::Val)
            }
            Expr::Symbol(symbol) => match meaning {
                Meaning::Symbol(id) => self.nested(e, |c| {
                    let text = symbol.token().map_or("", |t| t.text());
                    c.word(text, Made::Symbol(*id), e, dst)
                }),
                _ => Err(Refusal::NoFacts),
            },
            Expr::Index(index) => self.nested(e, |c| c.indexed(index, ty, dst)),
            Expr::Map(map) => match meaning {
                Meaning::Struct(id) => self.nested(e, |c| {
                    let given = c.fields(*id, map.entries().collect(), None)?;
                    c.structure(*id, given, e.syntax().span(), dst)
                }),
                _ => self.nested(e, |c| c.map(map, ty, dst)),
            },
            Expr::StructLit(lit) => match meaning {
                Meaning::Struct(id) => self.nested(e, |c| {
                    let given = c.fields(*id, lit.entries().collect(), None)?;
                    c.structure(*id, given, e.syntax().span(), dst)
                }),
                _ => Err(Refusal::NoFacts),
            },
            Expr::With(with) => match meaning {
                Meaning::Struct(id) => self.nested(e, |c| c.update(*id, with, dst)),
                _ => Err(Refusal::NoFacts),
            },
            Expr::Call(_) => match meaning {
                Meaning::Call(fact) => {
                    self.nested(e, |c| c.call((e, fact), e.syntax().span(), dst))
                }
                _ => Err(Refusal::NoFacts),
            },
            Expr::Binary(binary) => match binary.op() {
                Some(
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem,
                ) => self.nested(e, |c| c.arithmetic(binary, dst)),
                Some(BinaryOp::Coalesce) => self.nested(e, |c| c.coalesce(binary, ty, dst)),
                Some(BinaryOp::Concat) => self.nested(e, |c| c.concat(binary, dst)),
                _ => self.truth(e, dst),
            },
            Expr::Unary(unary) => match unary.op() {
                Some(UnaryOp::Neg) => self.nested(e, |c| {
                    let operand = unary.operand().ok_or(Refusal::Incomplete)?;
                    let (reg, kind) = c.operand(operand)?;
                    let op = match kind {
                        Kind::Int => Op::Neg(dst, reg),
                        Kind::Float => Op::NegFloat(dst, reg),
                        Kind::Bool | Kind::Val => return Err(Refusal::Misfit),
                    };
                    c.emit(op, e.syntax().span())?;
                    Ok(kind)
                }),
                Some(UnaryOp::Not) => self.truth(e, dst),
                None => Err(Refusal::Incomplete),
            },
            Expr::Lambda(_) | Expr::Part(_) => {
                if !self.code.keeps {
                    return Err(Refusal::Captured);
                }
                let (node, at) = (e.syntax().index(), e.syntax().span());
                let work = match e {
                    Expr::Part(_) => Work::Part(self.unit, node),
                    _ => Work::Lambda(self.unit, node),
                };
                self.nested(e, |c| c.run(work, &[], (dst, Kind::Val), at))?;
                Ok(Kind::Val)
            }
            Expr::Match(m) => self.nested(e, |c| c.choice(m, ty, dst)),
            Expr::Try(t) => match meaning {
                &Meaning::Try { ret, result } => {
                    self.nested(e, |c| c.attempt(t, (ret, result), ty, dst))
                }
                _ => Err(Refusal::NoFacts),
            },
            Expr::If(branch) => self.nested(e, |c| c.conditional(branch, ty, dst)),
            Expr::Let(l) => self.nested(e, |c| c.bindings(l, ty, dst)),
            _ => Err(Refusal::NoFacts),
        }?;
        self.next = next;
        if self.kind_of(e)? != found {
            return Err(Refusal::Misfit);
        }
        Ok(found)
    }

    fn literal(&mut self, literal: ast::Literal<'c>, ty: TypeId, dst: Register) -> C<Kind> {
        let at = literal.syntax().span();
        let text = literal.token().map_or("", |t| t.text());
        let kind = kind(&self.eval.c.types, ty);
        let (cell, found) = match literal.kind() {
            Some(LiteralKind::Int) => {
                let value = parse_int(text).ok_or(Refusal::Incomplete)?;
                if kind == Some(Kind::Float) {
                    #[allow(
                        clippy::cast_precision_loss,
                        reason = "an integer literal written as a float"
                    )]
                    let value = value as f64;
                    (float_cell(value), Kind::Float)
                } else {
                    (value, Kind::Int)
                }
            }
            Some(LiteralKind::Float) => {
                let value = parse_float(text).ok_or(Refusal::Incomplete)?;
                (float_cell(value), Kind::Float)
            }
            Some(LiteralKind::True) => (1, Kind::Bool),
            Some(LiteralKind::False) => (0, Kind::Bool),
            Some(LiteralKind::Bytes) => {
                let len = crate::bytes::decoded_len(text).ok_or(Refusal::Incomplete)?;
                let mut bytes = Vec::with_capacity(len);
                crate::bytes::decode_into(text, &mut bytes).ok_or(Refusal::Incomplete)?;
                self.run(Work::Bytes(bytes.into()), &[], (dst, Kind::Val), at)?;
                return Ok(Kind::Val);
            }
            Some(LiteralKind::None) => {
                self.emit(Op::Nothing(dst), at)?;
                return Ok(Kind::Val);
            }
            _ => return Err(Refusal::Incomplete),
        };
        self.load(dst, cell, at)?;
        Ok(found)
    }

    /// Compiles a name of a variant without payload, of a function, of a field
    /// of `self` or of a local that is evaluated for each read.
    fn named(&mut self, e: Expr<'c>, meaning: &Meaning, ty: TypeId, dst: Register) -> C<Kind> {
        let work = meant(meaning)?;
        let (kind, at) = (self.kind(ty)?, e.syntax().span());
        self.nested(e, |c| c.run(work, &[], (dst, kind), at))?;
        Ok(kind)
    }

    /// Compiles a name whose text is the value.
    fn word(&mut self, text: &str, made: Made, e: Expr<'c>, dst: Register) -> C<Kind> {
        let (work, at) = (self.word_of(text, made)?, e.syntax().span());
        self.run(work, &[], (dst, Kind::Val), at)?;
        Ok(Kind::Val)
    }

    fn load(&mut self, dst: Register, cell: i64, at: Span) -> C<()> {
        let op = match i32::try_from(cell) {
            Ok(small) => Op::Load(dst, small),
            Err(_) => {
                self.code.rare.consts.push(cell);
                Op::Const(dst, index(self.code.rare.consts.len())? - 1)
            }
        };
        self.emit(op, at)
    }

    /// Compiles a field access, and releases a base that nothing else holds.
    fn field(
        &mut self,
        e: Expr<'c>,
        (field, optional): (usize, bool),
        ty: TypeId,
        dst: Register,
    ) -> C<Kind> {
        let Expr::Field(access) = e else {
            return Err(Refusal::NoFacts);
        };
        let (base, found) = self.operand(access.base().ok_or(Refusal::Incomplete)?)?;
        let kind = self.kind(ty)?;
        if found != Kind::Val || (optional && kind != Kind::Val) {
            return Err(Refusal::NoFacts);
        }
        self.member((dst, kind), base, (field, optional), e.syntax().span())?;
        if self.given((base, found)).last {
            self.emit(Op::Nothing(base), e.syntax().span())?;
        }
        Ok(kind)
    }

    /// Reads the part of a struct at an index.
    fn member(
        &mut self,
        (dst, kind): (Register, Kind),
        base: Register,
        (field, optional): (usize, bool),
        at: Span,
    ) -> C<()> {
        let Ok(index) = u16::try_from(field) else {
            return self.far_member((dst, kind), base, (field, optional), at);
        };
        let op = Op::Field {
            dst,
            base,
            kind,
            optional,
            index,
        };
        self.emit(op, at)
    }

    /// Reads the part of a struct or a variant at an index that no instruction
    /// has room for.
    fn far_member(
        &mut self,
        dst: (Register, Kind),
        reg: Register,
        (index, optional): (usize, bool),
        at: Span,
    ) -> C<()> {
        let (kind, last) = (Kind::Val, false);
        let work = Work::Member { index, optional };
        self.run(work, &[Operand { reg, kind, last }], dst, at)
    }

    /// Compiles the values that a literal or a record update of the struct
    /// `id` gives, each followed by the refinement of its field. Returns the
    /// index of the field of each. The fields of an update are not checked when
    /// its `base` is unknown.
    fn fields(
        &mut self,
        id: StructId,
        entries: Vec<ast::MapEntry<'c>>,
        base: Option<Register>,
    ) -> C<(Vec<usize>, Vec<Operand>)> {
        let checked = self.eval.c;
        let (mut fields, mut values) = (Vec::new(), Vec::new());
        for entry in entries {
            let (Some(key), Some(value)) = (entry.key(), entry.value()) else {
                return Err(Refusal::NoFacts);
            };
            let name = self.field_name(key)?;
            let field = checked.types.structure(id).field(&name);
            let (field, def) = field.ok_or(Refusal::NoFacts)?;
            let found = self.operand(value)?;
            let at = value.syntax().span();
            let unchecked = match base {
                Some(a) if self.validates() && self.eval.is_refined(def.ty) => {
                    self.jump(Op::JumpUnknown { a, to: 0 }, at)?
                }
                _ => Vec::new(),
            };
            self.refine(found.0, found.1, def.ty, at)?;
            if !unchecked.is_empty() {
                self.land(&unchecked)?;
            }
            fields.push(field);
            values.push(self.given(found));
        }
        Ok((fields, values))
    }

    /// Returns the name of a field that a literal sets. A limit applies to
    /// the length of one that is a string.
    fn field_name(&mut self, key: Key<'c>) -> C<Cow<'c, str>> {
        let string = match key {
            Key::Name(token) => return Ok(Cow::Borrowed(token.text())),
            Key::Str(string) => string,
        };
        let name = string.value().ok_or(Refusal::Incomplete)?;
        let (at, before) = (string.syntax().span(), self.unfinished);
        let start = self.code.rare.chars.len();
        self.code.rare.chars.push_str(&name);
        self.open_text(at)?;
        self.text(start, at)?;
        self.forget(before, at)?;
        self.unfinished = before;
        Ok(Cow::Owned(name))
    }

    fn structure(
        &mut self,
        id: StructId,
        (fields, values): (Vec<usize>, Vec<Operand>),
        at: Span,
        dst: Register,
    ) -> C<Kind> {
        let def = self.eval.c.types.structure(id);
        let whole = def.checks.is_empty() && fields.iter().copied().eq(0..def.fields.len());
        let work = match whole {
            true => Work::Whole(id),
            false => Work::Struct(id, fields),
        };
        self.run(work, &values, (dst, Kind::Val), at)?;
        Ok(Kind::Val)
    }

    fn update(&mut self, id: StructId, with: ast::WithExpr<'c>, dst: Register) -> C<Kind> {
        let (Some(base), Some(fields)) = (with.base(), with.fields()) else {
            return Err(Refusal::Incomplete);
        };
        let base = self.operand_as(base, Kind::Val)?;
        let base = self.given(base);
        let entries = fields.entries().collect();
        let (fields, mut values) = self.fields(id, entries, Some(base.reg))?;
        values.insert(0, base);
        let at = with.syntax().span();
        self.run(Work::With(id, fields), &values, (dst, Kind::Val), at)?;
        Ok(Kind::Val)
    }

    /// Compiles `a ?? b`, whose right side runs only for `none` or an `err`.
    fn coalesce(&mut self, binary: ast::BinaryExpr<'c>, ty: TypeId, dst: Register) -> C<Kind> {
        let (_, at, lhs, rhs) = parts(binary)?;
        let kind = self.kind(ty)?;
        let left = self.register(Kind::Val)?;
        self.fill(lhs, Kind::Val, left)?;
        let skipped = self.skipped([rhs])?;
        let way = self.gives_up(skipped)?;
        let types = &self.eval.c.types;
        let ok = types
            .as_sum(types.resolve(self.meaning(lhs)?.0))
            .and_then(|sum| types.sum(sum).variant("ok"));
        let (a, to) = (left, 0);
        let absent = match ok {
            None => {
                let absent = self.jump(Op::JumpNone { a, to }, at)?;
                self.convert((left, Kind::Val), kind, dst, at)?;
                absent
            }
            Some((variant, _)) => {
                let variant = u16::try_from(variant).map_err(|_| Refusal::NoFacts)?;
                let absent = self.jump(Op::JumpNotVariant { a, variant, to }, at)?;
                let read = Op::Payload {
                    dst,
                    kind,
                    from: left,
                    index: 0,
                };
                self.emit(read, at)?;
                self.emit(Op::Nothing(left), at)?;
                absent
            }
        };
        let end = self.skip(at)?;
        self.land(&absent)?;
        self.fill(rhs, kind, dst)?;
        self.land(&[end])?;
        self.arrives(way, (dst, kind))?;
        Ok(kind)
    }

    /// Returns the value of an `Int` literal that fits an instruction.
    fn constant<T: TryFrom<i64>>(&self, e: Expr<'c>) -> Option<T> {
        let Expr::Literal(literal) = e else {
            return None;
        };
        let (ty, _) = self.meaning(e).ok()?;
        if literal.kind() != Some(LiteralKind::Int)
            || kind(&self.eval.c.types, ty) != Some(Kind::Int)
        {
            return None;
        }
        T::try_from(parse_int(literal.token()?.text())?).ok()
    }

    fn arithmetic(&mut self, binary: ast::BinaryExpr<'c>, dst: Register) -> C<Kind> {
        let (op, at, lhs, rhs) = parts(binary)?;
        let (a, kind) = self.operand(lhs)?;
        let constant = self
            .constant::<i32>(rhs)
            .filter(|&k| kind == Kind::Int && k != 0)
            .and_then(|k| match op {
                BinaryOp::Add => Some(Op::AddK(dst, a, k)),
                BinaryOp::Sub => Some(Op::SubK(dst, a, k)),
                BinaryOp::Mul => Some(Op::MulK(dst, a, k)),
                BinaryOp::Rem => Some(Op::RemK(dst, a, k)),
                _ => None,
            });
        if let Some(op) = constant {
            self.counted(rhs)?;
            self.emit(op, at)?;
            return Ok(kind);
        }
        let (b, other) = self.operand(rhs)?;
        if kind != other {
            return Err(Refusal::Misfit);
        }
        let op = match (kind, op) {
            (Kind::Int, BinaryOp::Add) => Op::Add(dst, a, b),
            (Kind::Int, BinaryOp::Sub) => Op::Sub(dst, a, b),
            (Kind::Int, BinaryOp::Mul) => Op::Mul(dst, a, b),
            (Kind::Int, BinaryOp::Div) => Op::Div(dst, a, b),
            (Kind::Int, BinaryOp::Rem) => Op::Rem(dst, a, b),
            (Kind::Float, BinaryOp::Add) => Op::AddFloat(dst, a, b),
            (Kind::Float, BinaryOp::Sub) => Op::SubFloat(dst, a, b),
            (Kind::Float, BinaryOp::Mul) => Op::MulFloat(dst, a, b),
            (Kind::Float, BinaryOp::Div) => Op::DivFloat(dst, a, b),
            _ => return Err(Refusal::Misfit),
        };
        self.emit(op, at)?;
        Ok(kind)
    }

    /// Compiles a read of a top-level `let`, which has the type `ty`.
    fn global(&mut self, e: Expr<'c>, g: GlobalId, ty: TypeId, dst: Register) -> C<Kind> {
        let kind = self.kind(ty)?;
        let op = Op::Global(dst, kind, index(g.index())?);
        self.nested(e, |c| {
            c.emit(op, e.syntax().span())?;
            // Evaluating the binding charges on its own.
            c.close();
            Ok(kind)
        })
    }

    /// Compiles the check of a register against `ty`, when it has a
    /// refinement.
    fn refine(&mut self, reg: Register, kind: Kind, ty: TypeId, at: Span) -> C<()> {
        if self.eval.is_refined(ty) {
            let role = Role::Value;
            self.check(reg, Refined { ty, kind, role }, at)?;
        }
        Ok(())
    }

    fn check(&mut self, reg: Register, refined: Refined, at: Span) -> C<()> {
        self.code.rare.refined.push(refined);
        let index = index(self.code.rare.refined.len())? - 1;
        self.emit(Op::Refine(reg, refined.kind, index), at)?;
        self.close();
        Ok(())
    }

    /// Compiles a call of a built-in.
    fn builtin(&mut self, b: Builtin, fact: &CallFact, at: Span, dst: Register) -> C<Kind> {
        let args = fact.args.iter().copied().map(|node| {
            let node = node.ok_or(Refusal::NoFacts)?;
            let e = self.eval.expr_at(self.unit, node);
            e.map_err(|_| Refusal::NoFacts)
        });
        let args = args.collect::<C<Vec<Expr<'c>>>>()?;
        match (b, args.as_slice()) {
            (Builtin::Fold, &[from, start, f]) => self.fold((from, Some(start), f), b, at, dst),
            (Builtin::Any | Builtin::All, &[from, f]) => self.fold((from, None, f), b, at, dst),
            (
                Builtin::Map
                | Builtin::Filter
                | Builtin::SortBy
                | Builtin::MapValues
                | Builtin::FilterMap,
                &[from, f],
            ) => self.gather((from, f), b, at, dst),
            _ => {
                let kind = self.kind(fact.ret)?;
                let mut values = Vec::with_capacity(args.len());
                for &arg in &args {
                    let value = self.operand(arg)?;
                    values.push(self.given(value));
                }
                let spans = args.iter().map(|arg| arg.syntax().span()).collect();
                let (builtin, ret) = (b, fact.ret);
                let work = Work::Builtin {
                    builtin,
                    ret,
                    spans,
                };
                self.run(work, &values, (dst, kind), at)?;
                Ok(kind)
            }
        }
    }

    /// Compiles `fold`, or `any` and `all`, which have no start value.
    fn fold(
        &mut self,
        (from, start, f): (Expr<'c>, Option<Expr<'c>>, Expr<'c>),
        b: Builtin,
        at: Span,
        dst: Register,
    ) -> C<Kind> {
        let source = self.source(from, false)?;
        let asked = self.asked(f)?;
        let kind = match start {
            Some(_) => self.kind(*asked.first().ok_or(Refusal::NoFacts)?)?,
            None => Kind::Bool,
        };
        // The body can read `dst`, so the result moves there at the end.
        let acc = self.register(kind)?;
        match start {
            Some(start) => self.fill(start, kind, acc)?,
            None => self.emit(Op::Load(acc, i32::from(b == Builtin::All)), at)?,
        }
        let f = self.called(f)?;
        let way = self.gives_up(Slice { start: 0, end: 0 })?;
        self.known_source(&source, true, at)?;
        self.known((acc, kind), true, at)?;
        self.known_callee(f, at)?;
        let mut each = self.each(source, at)?;
        let item = self.kind(*asked.last().ok_or(Refusal::NoFacts)?)?;
        let item = (self.item(&each, item, at)?, item);
        let given = match start {
            Some(_) => vec![(acc, kind), item],
            None => vec![item],
        };
        self.callback(f, &given, (acc, kind), at)?;
        self.known((acc, kind), true, at)?;
        if start.is_none() {
            let (a, k, to) = (acc, 0, 0);
            let decided = match b {
                Builtin::Any => Op::JumpNeK { a, k, to },
                _ => Op::JumpEqK { a, k, to },
            };
            each.done.append(&mut self.jump(decided, at)?);
        }
        self.next_item(&each, at)?;
        self.finish(&each, &[item], at)?;
        self.convert((acc, kind), kind, dst, at)?;
        self.arrives(way, (dst, kind))?;
        Ok(kind)
    }

    /// Compiles a built-in that builds a collection from the results of its
    /// callback.
    fn gather(
        &mut self,
        (from, f): (Expr<'c>, Expr<'c>),
        b: Builtin,
        at: Span,
        dst: Register,
    ) -> C<Kind> {
        let source = self.source(from, false)?;
        let (types, called) = (self.meaning(f)?.0, self.called(f)?);
        let pairs = matches!(b, Builtin::MapValues | Builtin::FilterMap);
        let out = self.register(Kind::Val)?;
        let keyed = pairs || b == Builtin::SortBy;
        self.emit(
            Op::Open {
                dst: out,
                pairs: keyed,
                len: 0,
            },
            at,
        )?;
        let way = self.gives_up(Slice { start: 0, end: 0 })?;
        self.known_source(&source, true, at)?;
        self.known_callee(called, at)?;
        let each = self.each(source, at)?;
        let mut given = Vec::new();
        for ty in self.asked(f)? {
            given.push(self.kind(ty)?);
        }
        let given = match (pairs, given.as_slice()) {
            (true, &[key, value]) => {
                let (key, value) = self.entry_of(&each, (key, value), at)?;
                vec![key, value]
            }
            (false, &[item]) => vec![(self.item(&each, item, at)?, item)],
            _ => return Err(Refusal::Misfit),
        };
        let through = self.eval.c.types.peel(types);
        let Type::Fn(_, ret) = self.eval.c.types.get(through) else {
            return Err(Refusal::Misfit);
        };
        let result = self.kind(*ret)?;
        let result = (self.register(result)?, result);
        self.callback(called, &given, result, at)?;
        self.known(result, true, at)?;
        let skip = match b {
            Builtin::Filter | Builtin::FilterMap => {
                let (a, k, to) = (result.0, 0, 0);
                self.jump(Op::JumpEqK { a, k, to }, at)?
            }
            _ => Vec::new(),
        };
        let ((key, key_kind), (value, value_kind)) = match b {
            Builtin::MapValues => (given[0], result),
            Builtin::FilterMap => (given[0], given[1]),
            Builtin::SortBy => (result, given[0]),
            Builtin::Map => (result, result),
            _ => (given[0], given[0]),
        };
        let push = match keyed {
            true => Op::PushEntry {
                to: out,
                key,
                key_kind,
                value,
                value_kind,
            },
            false => Op::Push {
                to: out,
                value,
                kind: value_kind,
            },
        };
        self.emit(push, at)?;
        if !skip.is_empty() {
            self.land(&skip)?;
        }
        self.next_item(&each, at)?;
        self.finish(&each, &given, at)?;
        let work = match b {
            Builtin::MapValues | Builtin::FilterMap => Work::Map,
            Builtin::SortBy => Work::SortBy,
            _ => Work::List,
        };
        let out = self.given((out, Kind::Val));
        self.run(work, &[out], (dst, Kind::Val), at)?;
        self.arrives(way, (dst, Kind::Val))?;
        Ok(Kind::Val)
    }

    fn known_callee(&mut self, f: Called<'c>, at: Span) -> C<()> {
        match f {
            Called::Value(f, _) => self.known((f, Kind::Val), true, at),
            Called::InPlace(_) => Ok(()),
        }
    }

    /// Counts the callback `f`, or evaluates it when it is not a lambda that is
    /// written here or a function by its name.
    fn called(&mut self, f: Expr<'c>) -> C<Called<'c>> {
        let (ty, meaning) = self.meaning(f)?;
        let globals = &self.eval.c.globals;
        let in_place = match (f, meaning) {
            (Expr::Lambda(_), _) => true,
            (Expr::Name(_), Meaning::Global(g)) => {
                matches!(&globals[g.index()].kind, GlobalKind::Fn(sig) if sig.unchecked.is_none())
            }
            _ => false,
        };
        if in_place {
            self.counted(f)?;
            return Ok(Called::InPlace(f));
        }
        Ok(Called::Value(self.operand_as(f, Kind::Val)?.0, ty))
    }

    /// Returns the types of the arguments that the called expression `f`
    /// takes.
    fn asked(&self, f: Expr<'c>) -> C<Vec<TypeId>> {
        let types = &self.eval.c.types;
        match types.get(types.peel(self.meaning(f)?.0)) {
            Type::Fn(asked, _) => Ok(asked.clone()),
            _ => Err(Refusal::NoFacts),
        }
    }

    /// Compiles what a loop runs over. A `range` is not built, unless the loop
    /// also reads `positions`.
    fn source(&mut self, e: Expr<'c>, positions: bool) -> C<Source> {
        if let (Expr::Call(_), Meaning::Call(fact)) = (e, self.meaning(e)?.1)
            && fact.callee == Callee::Builtin(Builtin::Range)
            && !positions
        {
            let (counter, end) = (self.register(Kind::Int)?, self.register(Kind::Int)?);
            self.range(e, counter, end)?;
            return Ok(Source::Range(counter, end));
        }
        let (reg, kind) = self.operand(e)?;
        match kind {
            Kind::Val => Ok(Source::Items(reg)),
            _ => Err(Refusal::Misfit),
        }
    }

    /// Starts a loop over `source`. What follows runs for each item.
    fn each(&mut self, source: Source, at: Span) -> C<Each> {
        let (counter, end, items) = match source {
            Source::Range(counter, end) => (counter, end, None),
            Source::Items(items) => {
                let (counter, end) = (self.register(Kind::Int)?, self.register(Kind::Int)?);
                self.emit(Op::Load(counter, 0), at)?;
                self.emit(Op::Length(end, items), at)?;
                (counter, end, Some(items))
            }
        };
        let empty = Op::JumpInt {
            test: Test::Le,
            a: end,
            b: counter,
            to: 0,
        };
        let done = self.jump(empty, at)?;
        Ok(Each {
            counter,
            end,
            items,
            body: index(self.code.ops.len())?,
            done,
        })
    }

    /// Returns the register with the item of the loop.
    fn item(&mut self, each: &Each, kind: Kind, at: Span) -> C<Register> {
        let index = each.counter;
        let op = match (each.items, kind) {
            (None, Kind::Int) => return Ok(index),
            (None, Kind::Val) => {
                let dst = self.register(kind)?;
                self.emit(Op::Box(dst, index, Kind::Int), at)?;
                return Ok(dst);
            }
            (None, _) => return Err(Refusal::Misfit),
            (Some(from), kind) => Op::Item {
                dst: self.register(kind)?,
                kind,
                from,
                index,
            },
        };
        self.emit(op, at)?;
        match op {
            Op::Item { dst, .. } => Ok(dst),
            _ => Err(Refusal::Misfit),
        }
    }

    /// Returns the registers with the key and the value of the loop over a
    /// map.
    fn entry_of(
        &mut self,
        each: &Each,
        (key_kind, value_kind): (Kind, Kind),
        at: Span,
    ) -> C<((Register, Kind), (Register, Kind))> {
        let from = each.items.ok_or(Refusal::Misfit)?;
        let (key, value) = (self.register(key_kind)?, self.register(value_kind)?);
        let op = Op::Entry {
            key,
            key_kind,
            value,
            value_kind,
            from,
            index: each.counter,
        };
        self.emit(op, at)?;
        Ok(((key, key_kind), (value, value_kind)))
    }

    /// Goes back to the start of the loop while it has items.
    fn next_item(&mut self, each: &Each, at: Span) -> C<()> {
        let (counter, end, to) = (each.counter, each.end, each.body);
        if counter.max(end) as usize >= WINDOW {
            // The counter has to be stored before the jump.
            self.emit(Op::AddK(counter, counter, 1), at)?;
            let (test, a, b) = (Test::Lt, counter, end);
            self.emit(Op::JumpInt { test, a, b, to }, at)?;
        } else {
            self.emit(Op::Loop { counter, end, to }, at)?;
        }
        self.close();
        Ok(())
    }

    /// Ends the loop, and releases the items `last` and what it ran over.
    fn finish(&mut self, each: &Each, last: &[(Register, Kind)], at: Span) -> C<()> {
        self.land(&each.done)?;
        let items = each.items.map(|items| (items, Kind::Val));
        for reg in last.iter().copied().chain(items) {
            if self.given(reg).last {
                self.emit(Op::Nothing(reg.0), at)?;
            }
        }
        Ok(())
    }

    /// Compiles a list or a set literal.
    fn list(&mut self, list: ast::List<'c>, ty: TypeId, dst: Register) -> C<Kind> {
        let at = list.syntax().span();
        let out = self.register(Kind::Val)?;
        let items: Vec<Expr<'c>> = list.items().collect();
        let len = index(items.len())?;
        self.emit(
            Op::Open {
                dst: out,
                pairs: false,
                len,
            },
            at,
        )?;
        for item in items {
            self.push(out, item, at)?;
        }
        self.sequence(out, ty, at, dst)
    }

    /// Compiles `e` and adds its value to the list in `out`.
    fn push(&mut self, out: Register, e: Expr<'c>, at: Span) -> C<()> {
        let (next, kind) = (self.next, self.kind_of(e)?);
        let value = self.register(kind)?;
        self.into(e, value)?;
        let to = out;
        self.emit(Op::Push { to, value, kind }, at)?;
        self.next = next;
        Ok(())
    }

    /// Finishes the list in `out` as a value of the type `ty`.
    fn sequence(&mut self, out: Register, ty: TypeId, at: Span, dst: Register) -> C<Kind> {
        let types = &self.eval.c.types;
        let work = match types.get(types.peel(ty)) {
            Type::Set(_) => Work::Set,
            _ => Work::List,
        };
        let out = self.given((out, Kind::Val));
        self.run(work, &[out], (dst, Kind::Val), at)?;
        Ok(Kind::Val)
    }

    /// Compiles a list comprehension.
    fn list_comp(
        &mut self,
        comp: ast::ListComp<'c>,
        ids: &[LocalId],
        ty: TypeId,
        dst: Register,
    ) -> C<Kind> {
        let at = comp.syntax().span();
        let (Some(from), Some(value)) = (comp.source(), comp.value()) else {
            return Err(Refusal::Incomplete);
        };
        let source = self.source(from, ids.len() == 2)?;
        let out = self.register(Kind::Val)?;
        self.emit(
            Op::Open {
                dst: out,
                pairs: false,
                len: 0,
            },
            at,
        )?;
        let skipped = self.skipped_nodes([comp.syntax()].into_iter())?;
        let way = self.gives_up(skipped)?;
        self.known_source(&source, false, at)?;
        self.elements((source, from), ids, comp.guard(), at, |c| {
            c.push(out, value, at)
        })?;
        let kind = self.sequence(out, ty, at, dst)?;
        self.arrives(way, (dst, kind))?;
        Ok(kind)
    }

    /// Compiles a map comprehension.
    fn map_comp(
        &mut self,
        comp: ast::MapComp<'c>,
        (ids, meaning): (&[LocalId], Option<&'c Meaning>),
        ty: TypeId,
        dst: Register,
    ) -> C<Kind> {
        let at = comp.syntax().span();
        let (Some(from), Some(key), Some(value)) = (comp.source(), comp.key(), comp.value()) else {
            return Err(Refusal::Incomplete);
        };
        let sum = self.key_sum(ty);
        let source = self.source(from, ids.len() == 2)?;
        let skipped = self.skipped_nodes([comp.syntax()].into_iter())?;
        let way = self.gives_up(skipped)?;
        self.known_source(&source, false, at)?;
        self.open_map(at)?;
        self.elements((source, from), ids, comp.guard(), at, |c| {
            let into = c.register(Kind::Val)?;
            match (key, meaning) {
                (Key::Name(_), Some(Meaning::Local(id))) if !c.late.contains(id) => {
                    let local = c.local(*id)?;
                    match local.1 {
                        Kind::Val => c.emit(Op::Copy(into, local.0), key.span())?,
                        kind => c.emit(Op::Box(into, local.0, kind), key.span())?,
                    }
                }
                (Key::Name(_), Some(Meaning::Global(g))) => {
                    let op = Op::Global(into, Kind::Val, index(g.index())?);
                    c.emit(op, key.span())?;
                    c.close();
                }
                (Key::Name(name), Some(meaning)) => {
                    let work = match *meaning {
                        Meaning::Symbol(id) => c.word_of(name.text(), Made::Symbol(id))?,
                        Meaning::RefLabel(to) => c.word_of(name.text(), Made::Reference(to))?,
                        _ => meant(meaning)?,
                    };
                    c.run(work, &[], (into, Kind::Val), key.span())?;
                }
                (key, _) => c.key(key, sum, into)?,
            }
            c.known((into, Kind::Val), false, key.span())?;
            c.entry_with(into, value, (key.span(), true), key.span())
        })?;
        let kind = self.close_map(None, dst, at)?;
        self.arrives(way, (dst, kind))?;
        Ok(kind)
    }

    /// Compiles a map literal.
    fn map(&mut self, map: ast::Map<'c>, ty: TypeId, dst: Register) -> C<Kind> {
        let at = map.syntax().span();
        let sum = self.key_sum(ty);
        self.open_map(at)?;
        // A text in a key can be unknown, which leaves the whole map unknown.
        let written = |entry: ast::MapEntry<'c>| match entry.key() {
            Some(Key::Str(string)) => string.value().is_some(),
            _ => true,
        };
        let flag = match map.entries().all(written) {
            true => None,
            false => self.flag(at)?,
        };
        for entry in map.entries() {
            let (Some(key), Some(value)) = (entry.key(), entry.value()) else {
                return Err(Refusal::Incomplete);
            };
            let next = self.next;
            let into = self.register(Kind::Val)?;
            self.key(key, sum, into)?;
            if let Some(flag) = flag {
                self.emit(Op::Mix(flag, into, Kind::Val), at)?;
            }
            self.entry_with(into, value, (key.span(), false), at)?;
            self.next = next;
        }
        self.close_map(flag, dst, at)
    }

    /// Returns a register that becomes unknown when a part of the value that is
    /// being built is. Only a validation has one.
    fn flag(&mut self, at: Span) -> C<Option<Register>> {
        if !self.validates() {
            return Ok(None);
        }
        let flag = self.register(Kind::Bool)?;
        self.emit(Op::Load(flag, 0), at)?;
        Ok(Some(flag))
    }

    /// Returns the operand for a register of [`Compiler::flag`].
    fn flagged(&self, flag: Option<Register>) -> Option<Operand> {
        flag.map(|flag| self.given((flag, Kind::Bool)))
    }

    /// Returns the sum type whose variants are the keys of the map type `ty`.
    fn key_sum(&self, ty: TypeId) -> Option<SumId> {
        let types = &self.eval.c.types;
        match types.get(types.peel(ty)) {
            Type::Map(key, _) => types.as_sum(*key),
            _ => None,
        }
    }

    /// Compiles the text of a key of a map.
    fn key(&mut self, key: Key<'c>, sum: Option<SumId>, dst: Register) -> C<()> {
        let made = Made::Key(sum);
        match key {
            Key::Name(token) => {
                let work = self.word_of(token.text(), made)?;
                self.run(work, &[], (dst, Kind::Val), key.span())
            }
            Key::Str(string) => self.string(string, made, dst),
        }
    }

    /// Compiles the value of an entry, and adds it with the key in a register
    /// to the open map.
    fn entry_with(
        &mut self,
        name: Register,
        value: Expr<'c>,
        (key, computed): (Span, bool),
        at: Span,
    ) -> C<()> {
        let value = self.operand(value)?;
        let args = [self.given((name, Kind::Val)), self.given(value)];
        let work = Work::Insert { key, computed };
        self.run(work, &args, (name, Kind::Val), at)
    }

    /// Compiles a string, whose text becomes what `made` says.
    fn string(&mut self, string: ast::Str<'c>, made: Made, dst: Register) -> C<()> {
        let at = string.syntax().span();
        let mut start = self.code.rare.chars.len();
        let mut open = false;
        let mut flag = None;
        for part in string.parts() {
            match part {
                StrPart::Text(token) => self.code.rare.chars.push_str(token.text()),
                StrPart::Escape(token) => {
                    let c = ast::unescape(token.text());
                    self.code.rare.chars.push(c.ok_or(Refusal::Incomplete)?);
                }
                StrPart::Interp(part) => {
                    if !open {
                        self.open_text(at)?;
                        flag = self.flag(at)?;
                    }
                    open = true;
                    self.text(start, at)?;
                    let next = self.next;
                    let (reg, kind) = self.operand(part.expr().ok_or(Refusal::Incomplete)?)?;
                    if let Some(flag) = flag {
                        self.emit(Op::Mix(flag, reg, kind), at)?;
                    }
                    self.emit(Op::Piece(reg, kind), at)?;
                    if self.given((reg, kind)).last && kind == Kind::Val {
                        self.emit(Op::Nothing(reg), at)?;
                    }
                    self.next = next;
                    start = self.code.rare.chars.len();
                }
            }
        }
        // Only a new string checks the length on its own.
        if !open && matches!(made, Made::Str | Made::Key(None)) {
            let work = Work::Literal(self.since(start)?, made);
            return self.run(work, &[], (dst, Kind::Val), at);
        }
        if !open {
            self.open_text(at)?;
        }
        self.text(start, at)?;
        self.unfinished.texts -= 1;
        let flag = self.flagged(flag);
        self.run(Work::Made(made), flag.as_slice(), (dst, Kind::Val), at)
    }

    fn open_text(&mut self, at: Span) -> C<()> {
        self.unfinished.texts += 1;
        self.add(Op::OpenText, at);
        Ok(())
    }

    fn open_map(&mut self, at: Span) -> C<()> {
        self.unfinished.maps += 1;
        self.add(Op::OpenMap, at);
        Ok(())
    }

    fn close_map(&mut self, flag: Option<Register>, dst: Register, at: Span) -> C<Kind> {
        self.unfinished.maps -= 1;
        let flag = self.flagged(flag);
        self.run(Work::Entries, flag.as_slice(), (dst, Kind::Val), at)?;
        Ok(Kind::Val)
    }

    /// Returns the constant text that was written after `start`.
    fn since(&self, start: usize) -> C<Slice> {
        Ok(Slice {
            start: index(start)?,
            end: index(self.code.rare.chars.len())?,
        })
    }

    /// Returns the work that makes a value of `text`.
    fn word_of(&mut self, text: &str, made: Made) -> C<Work> {
        let start = self.code.rare.chars.len();
        self.code.rare.chars.push_str(text);
        Ok(Work::Literal(self.since(start)?, made))
    }

    /// Adds the constant text that was written after `start` to the open text.
    fn text(&mut self, start: usize, at: Span) -> C<()> {
        if start == self.code.rare.chars.len() {
            return Ok(());
        }
        let text = self.since(start)?;
        self.code.rare.texts.push(text);
        let text = index(self.code.rare.texts.len())? - 1;
        self.add(Op::Text(text), at);
        Ok(())
    }

    /// Compiles a loop that runs `body` with the locals `ids` for each element
    /// of `source`, the value of `from`, that the guard lets through.
    fn elements(
        &mut self,
        (source, from): (Source, Expr<'c>),
        ids: &[LocalId],
        guard: Option<Expr<'c>>,
        at: Span,
        body: impl FnOnce(&mut Self) -> C<()>,
    ) -> C<()> {
        let types = &self.eval.c.types;
        let map = matches!(types.get(types.peel(self.meaning(from)?.0)), Type::Map(..));
        let each = self.each(source, at)?;
        let kinds = ids.iter().map(|&id| {
            let ty = self.eval.local_type(self.unit, id);
            self.kind(ty)
        });
        let kinds = kinds.collect::<C<Vec<Kind>>>()?;
        let given = match *kinds.as_slice() {
            [key, value] if map => {
                let (key, value) = self.entry_of(&each, (key, value), at)?;
                vec![key, value]
            }
            [Kind::Int, item] if each.items.is_some() => {
                let index = self.register(Kind::Int)?;
                self.emit(Op::Move(index, each.counter), at)?;
                vec![(index, Kind::Int), (self.item(&each, item, at)?, item)]
            }
            [item] if !map => vec![(self.item(&each, item, at)?, item)],
            _ => return Err(Refusal::Misfit),
        };
        let (scope, envs) = (self.locals.len(), self.unfinished.envs);
        for (&id, &(reg, kind)) in ids.iter().zip(&given) {
            self.name(id, reg, kind);
        }
        self.bind(scope, at)?;
        let skip = match guard {
            Some(guard) => self.branch(guard, false)?,
            None => Vec::new(),
        };
        body(self)?;
        if !skip.is_empty() {
            self.land(&skip)?;
        }
        self.unname(scope);
        self.unbind(envs, at)?;
        self.next_item(&each, at)?;
        self.finish(&each, &given, at)
    }

    /// Compiles an index or a slice.
    fn indexed(&mut self, e: ast::IndexExpr<'c>, ty: TypeId, dst: Register) -> C<Kind> {
        let at = e.syntax().span();
        let base = self.operand(e.base().ok_or(Refusal::Incomplete)?)?;
        let mut args = vec![self.given(base)];
        let work = match (e.slice(), e.index()) {
            (Some((start, end)), _) => {
                for bound in [start, end] {
                    // A bound that is left out keeps the place of the other.
                    let bound = match bound {
                        Some(bound) => self.operand(bound)?,
                        None => (self.register(Kind::Int)?, Kind::Int),
                    };
                    args.push(self.given(bound));
                }
                let (start, end) = (start.is_some(), end.is_some());
                Work::Slice { start, end }
            }
            (None, Some(key)) => {
                let key = self.operand(key)?;
                args.push(self.given(key));
                Work::Index
            }
            (None, None) => return Err(Refusal::Incomplete),
        };
        let kind = self.kind(ty)?;
        self.run(work, &args, (dst, kind), at)?;
        Ok(kind)
    }

    /// Compiles `++`.
    fn concat(&mut self, binary: ast::BinaryExpr<'c>, dst: Register) -> C<Kind> {
        let (_, _, lhs, rhs) = parts(binary)?;
        let (a, b) = (self.operand(lhs)?, self.operand(rhs)?);
        let args = [self.given(a), self.given(b)];
        let at = binary.syntax().span();
        self.run(Work::Concat, &args, (dst, Kind::Val), at)?;
        Ok(Kind::Val)
    }

    /// Compiles the bounds of a call of `range`, and its charges.
    fn range(&mut self, e: Expr<'c>, start: Register, end: Register) -> C<()> {
        let (Expr::Call(_), Meaning::Call(fact)) = (e, self.meaning(e)?.1) else {
            return Err(Refusal::NoFacts);
        };
        let (Callee::Builtin(Builtin::Range), &[Some(from), Some(to)]) =
            (fact.callee, fact.args.as_slice())
        else {
            return Err(Refusal::NoFacts);
        };
        self.nested(e, |c| {
            for (node, reg) in [(from, start), (to, end)] {
                let bound = c.eval.expr_at(c.unit, node);
                let bound = bound.map_err(|_| Refusal::NoFacts)?;
                if c.into(bound, reg)? != Kind::Int {
                    return Err(Refusal::NoFacts);
                }
            }
            c.emit(Op::Range(start, end), e.syntax().span())?;
            c.close();
            Ok(())
        })
    }

    /// Compiles one call of the callback `f` of a built-in at `at`, with the
    /// arguments in the registers `given`.
    fn callback(
        &mut self,
        f: Called<'c>,
        given: &[(Register, Kind)],
        (dst, result): (Register, Kind),
        at: Span,
    ) -> C<()> {
        let f = match f {
            Called::InPlace(f) => f,
            Called::Value(f, ty) => {
                let mut args = vec![Operand {
                    reg: f,
                    kind: Kind::Val,
                    last: false,
                }];
                // An accumulator is replaced by the result.
                args.extend(given.iter().map(|&(reg, kind)| Operand {
                    reg,
                    kind,
                    last: (reg, kind) == (dst, result) && kind == Kind::Val,
                }));
                return self.run(Work::Each(self.unit, ty), &args, (dst, result), at);
            }
        };
        let checked = self.eval.c;
        let types = &checked.types;
        let (through, meaning) = self.meaning(f)?;
        let Type::Fn(asked, asked_ret) = types.get(types.peel(through)) else {
            return Err(Refusal::Misfit);
        };
        let (own, ret, body): (Vec<TypeId>, _, _) = match (f, meaning) {
            (Expr::Lambda(lambda), Meaning::Binds(ids)) => {
                let Type::Fn(_, ret) = types.get(through) else {
                    return Err(Refusal::Misfit);
                };
                let own = ids.iter().map(|&id| self.eval.local_type(self.unit, id));
                let body = lambda.body().ok_or(Refusal::Incomplete)?;
                (own.collect(), *ret, Some((ids, body)))
            }
            (Expr::Name(_), Meaning::Global(g)) => match &checked.globals[g.index()].kind {
                GlobalKind::Fn(sig) if sig.unchecked.is_none() => {
                    (sig.params.iter().map(|p| p.ty).collect(), sig.ret, None)
                }
                _ => return Err(Refusal::Misfit),
            },
            _ => return Err(Refusal::Misfit),
        };
        let fits = own.len() == given.len()
            && asked.len() == given.len()
            && kind(types, ret) == Some(result)
            && own
                .iter()
                .zip(given)
                .all(|(&ty, given)| kind(types, ty) == Some(given.1));
        if !fits {
            return Err(Refusal::Misfit);
        }
        for (index, (&ty, &(reg, kind))) in own.iter().zip(given).enumerate() {
            if self.eval.is_refined(ty) || self.eval.is_refined(asked[index]) {
                let role = Role::Argument { through, index };
                self.check(reg, Refined { ty, kind, role }, at)?;
            }
        }
        if let Some((ids, body)) = body {
            let around = self.label;
            self.code.rare.callbacks.push(Callback { at, around });
            self.label = index(self.code.rare.callbacks.len())?;
            let scope = self.locals.len();
            for (&id, &(reg, kind)) in ids.iter().zip(given) {
                self.name(id, reg, kind);
            }
            let envs = self.unfinished.envs;
            self.bind(scope, at)?;
            self.around.push(Around {
                dst: (dst, result),
                vals: self.next.vals,
                open: self.unfinished,
                jumps: Vec::new(),
            });
            let next = self.next;
            let level = self.level;
            let way = self.gives_up(Slice { start: 0, end: 0 })?;
            self.level = self.way;
            self.fill(body, result, dst)?;
            self.next = next;
            let jumps = self.around.pop().map(|around| around.jumps);
            self.land(&jumps.unwrap_or_default())?;
            self.level = level;
            self.arrives(way, (dst, result))?;
            self.unname(scope);
            self.unbind(envs, at)?;
            self.label = around;
        } else if let &Meaning::Global(function) = meaning {
            let next = self.next;
            for &(reg, kind) in given {
                let arg = self.register(kind)?;
                let op = match kind {
                    Kind::Val => Op::Copy(arg, reg),
                    _ => Op::Move(arg, reg),
                };
                self.emit(op, at)?;
            }
            self.next = next;
            let args = given.iter().map(|given| given.1).collect();
            self.enter(function, args, next, (dst, result), at)?;
        }
        if self.eval.is_refined(*asked_ret) {
            let body = body.map(|(_, body)| body.syntax().span());
            let role = Role::Result { through, body };
            let (ty, kind) = (ret, result);
            self.check(dst, Refined { ty, kind, role }, at)?;
        }
        Ok(())
    }

    /// Compiles a call of a named function. The arguments are evaluated in
    /// the order of the parameters, each followed by its refinement.
    fn call(&mut self, (e, fact): (Expr<'c>, &'c CallFact), at: Span, dst: Register) -> C<Kind> {
        let checked = self.eval.c;
        let g = match fact.callee {
            Callee::Global(g) => g,
            Callee::Builtin(b) => return self.builtin(b, fact, at, dst),
            Callee::Variant { sum, variant } => {
                return self.variant((sum, variant), fact, at, dst);
            }
            Callee::Constructor(id) => {
                let node = fact.args.first().copied().flatten();
                let e = self.eval.expr_at(self.unit, node.ok_or(Refusal::NoFacts)?);
                let e = e.map_err(|_| Refusal::NoFacts)?;
                let text = self.operand_as(e, Kind::Val)?;
                let (text, at) = (self.given(text), e.syntax().span());
                self.run(Work::Symbol(id), &[text], (dst, Kind::Val), at)?;
                return Ok(Kind::Val);
            }
            Callee::Value => return self.through_value(e, fact, at, dst),
            Callee::Host(id) => return self.host_call(id, fact, at, dst),
        };
        let GlobalKind::Fn(sig) = &checked.globals[g.index()].kind else {
            return Err(Refusal::NoFacts);
        };
        let (result, wanted) = (self.kind(sig.ret)?, self.kind(fact.ret)?);
        if sig.unchecked.is_some() && self.validates() {
            let next = self.next;
            for node in fact.args.iter().flatten() {
                let arg = self.eval.expr_at(self.unit, *node);
                self.operand(arg.map_err(|_| Refusal::NoFacts)?)?;
                self.next = next;
            }
            self.emit(Op::Unknown(dst, wanted), at)?;
            return Ok(wanted);
        }
        if sig.unchecked.is_some() {
            self.emit(Op::Unchecked(index(g.index())?), at)?;
            self.close();
            return Ok(wanted);
        }
        let returned = match result == wanted {
            true => dst,
            false => self.register(result)?,
        };
        let free = self.next;
        let mut args = Vec::with_capacity(sig.params.len());
        for (i, param) in sig.params.iter().enumerate() {
            let node = fact.args.get(i).copied().flatten();
            let file = checked.globals[g.index()].file;
            args.push(self.argument(param, node, (file, false), at)?.1);
        }
        let (dst, wanted_dst) = (returned, dst);
        self.enter(g, args, free, (dst, result), at)?;
        let (ret, body) = (fact.ret, fact.body_ret);
        let refined = self.eval.is_refined(ret);
        if refined && result != Kind::Val {
            // The result was checked for its declared type, so the type that
            // the call gives it costs one look at a value without parts.
            self.entry(at, 0)?;
        } else if refined || self.eval.is_instantiated(ret) || self.eval.is_instantiated(body) {
            let declared = sig.ret;
            let work = Work::Returned {
                declared,
                body,
                ret,
            };
            let value = self.given((dst, result));
            self.run(work, &[value], (dst, result), at)?;
        }
        if result != wanted {
            self.convert((dst, result), wanted, wanted_dst, at)?;
        }
        Ok(wanted)
    }

    /// Compiles an argument, or the default of `param` that `file` declares and
    /// that is evaluated `once` or for each call, and its refinement.
    fn argument(
        &mut self,
        param: &ParamDef,
        node: Option<usize>,
        (file, once): (FileId, bool),
        at: Span,
    ) -> C<(Register, Kind)> {
        let kind = self.kind(param.ty)?;
        let reg = self.register(kind)?;
        let place = match (node, param.default) {
            (Some(node), _) => {
                let e = self.eval.expr_at(self.unit, node);
                let e = e.map_err(|_| Refusal::NoFacts)?;
                self.fill(e, kind, reg)?;
                e.syntax().span()
            }
            (None, Some(node)) => {
                let unit = self.eval.file_unit(file).ok_or(Refusal::NoFacts)?;
                self.code.rare.defaults.push(DefaultOf {
                    unit,
                    node,
                    kind,
                    once,
                });
                let default = index(self.code.rare.defaults.len())? - 1;
                self.emit(Op::Default(reg, kind, default), at)?;
                self.close();
                at
            }
            // The value of a parameter that can be left out without a default.
            (None, None) if kind == Kind::Val => {
                self.emit(Op::Nothing(reg), at)?;
                at
            }
            (None, None) => return Err(Refusal::NoFacts),
        };
        self.refine(reg, kind, param.ty, place)?;
        Ok((reg, kind))
    }

    /// Compiles a call of a function value.
    fn through_value(&mut self, e: Expr<'c>, fact: &CallFact, at: Span, dst: Register) -> C<Kind> {
        let Expr::Call(call) = e else {
            return Err(Refusal::Incomplete);
        };
        let callee = call.callee().ok_or(Refusal::Incomplete)?;
        let ty = self.meaning(callee)?.0;
        let callee = self.operand(callee)?;
        let mut args = vec![self.given(callee)];
        for node in fact.args.iter().flatten() {
            let arg = self.eval.expr_at(self.unit, *node);
            let arg = self.operand(arg.map_err(|_| Refusal::NoFacts)?)?;
            args.push(self.given(arg));
        }
        let kind = self.kind(fact.ret)?;
        let work = Work::Apply(self.unit, e.syntax().index(), ty);
        self.run(work, &args, (dst, kind), at)?;
        Ok(kind)
    }

    /// Compiles a call of a host function. Each argument is converted before
    /// the next one is evaluated.
    fn host_call(&mut self, id: HostId, fact: &CallFact, at: Span, dst: Register) -> C<Kind> {
        let function = self.eval.c.host_fns.function(id);
        let costs = function.callable.cost.is_some();
        if fact.args.len() != function.params.len() {
            return Err(Refusal::NoFacts);
        }
        let hosted = self.unfinished.hosted;
        let (mut values, mut spans) = (Vec::new(), Vec::new());
        for (&param, node) in function.params.iter().zip(&fact.args) {
            let e = self.eval.expr_at(self.unit, node.ok_or(Refusal::NoFacts)?);
            let e = e.map_err(|_| Refusal::NoFacts)?;
            let next = self.next;
            let value = self.operand(e)?;
            if self.validates() {
                self.next = next;
                continue;
            }
            let value = self.given(value);
            let span = e.syntax().span();
            let once = Operand {
                last: value.last && !costs,
                ..value
            };
            let nothing = (self.register(Kind::Val)?, Kind::Val);
            self.run(Work::Hosted(param), &[once], nothing, span)?;
            self.unfinished.hosted += 1;
            if costs {
                values.push(value);
                spans.push(span);
            }
        }
        self.unfinished.hosted = hosted;
        let kind = self.kind(fact.ret)?;
        if self.validates() {
            self.emit(Op::Unknown(dst, kind), at)?;
            return Ok(kind);
        }
        self.run(Work::HostCall(id, spans), &values, (dst, kind), at)?;
        Ok(kind)
    }

    /// Compiles a call of a variant.
    fn variant(
        &mut self,
        (sum, variant): (SumId, usize),
        fact: &CallFact,
        at: Span,
        dst: Register,
    ) -> C<Kind> {
        let checked = self.eval.c;
        let def = checked.types.sum(sum);
        let params = def.variants.get(variant).ok_or(Refusal::NoFacts)?;
        let mut args = Vec::new();
        let mut given = None;
        if let Some(params) = &params.fields {
            let nodes = params.iter().enumerate();
            let nodes = nodes.map(|(i, _)| fact.args.get(i).copied().flatten());
            let nodes: Vec<Option<usize>> = nodes.collect();
            for (param, &node) in params.iter().zip(&nodes) {
                let arg = self.argument(param, node, (def.file, true), at)?;
                args.push(self.given(arg));
            }
            given = Some(nodes.iter().map(Option::is_some).collect());
        }
        let work = Work::Variant(sum, variant, given);
        self.run(work, &args, (dst, Kind::Val), at)?;
        Ok(Kind::Val)
    }

    /// Compiles a `match`: the tests of each arm jump to the next one.
    fn choice(&mut self, m: ast::MatchExpr<'c>, ty: TypeId, dst: Register) -> C<Kind> {
        let at = m.syntax().span();
        let scrutinee = m.scrutinee().ok_or(Refusal::Incomplete)?;
        let kind = self.kind(ty)?;
        let of = self.meaning(scrutinee)?.0;
        let value = self.operand(scrutinee)?;
        let mut ends = Vec::new();
        let mut fails = Vec::new();
        let mut skipped = self.skipped_nodes(m.arms().map(ast::MatchArm::syntax))?;
        let way = self.gives_up(Slice { start: 0, end: 0 })?;
        let whole = self.way;
        for arm in m.arms() {
            // An arm that is not decided leaves out itself and the ones after it.
            self.leaves_out(skipped, Then::Up(whole))?;
            skipped.start += 1;
            let (Some(pattern), Some(result)) = (arm.pattern(), arm.value()) else {
                return Err(Refusal::Incomplete);
            };
            let (scope, next) = (self.locals.len(), self.next);
            let envs = self.unfinished.envs;
            fails = match self.validates() {
                true => self.tested(pattern, value, of)?,
                false => self.pattern(pattern, value, of)?,
            };
            self.bind(scope, at)?;
            if let Some(guard) = arm.guard() {
                let mut refused = self.branch(guard, false)?;
                if self.unfinished.envs != envs {
                    // Only a guard fails with the names in the environment.
                    let through = self.skip(at)?;
                    self.land(&refused)?;
                    let bound = self.unfinished;
                    self.unbind(envs, at)?;
                    self.unfinished = bound;
                    refused = vec![self.skip(at)?];
                    self.land(&[through])?;
                }
                fails.append(&mut refused);
            }
            self.fill(result, kind, dst)?;
            self.release(scope, at)?;
            self.unbind(envs, at)?;
            ends.push(self.skip(at)?);
            self.land(&fails)?;
            // A test can fail after an earlier one took a value.
            if (arm.guard().is_some() || fails.len() > 1) && self.next.vals > next.vals {
                self.release_from(next.vals, at)?;
            }
            self.next = next;
            if fails.is_empty() {
                break;
            }
        }
        if !fails.is_empty() {
            self.add(Op::Never, at);
        }
        self.land(&ends)?;
        self.way = whole;
        self.arrives(way, (dst, kind))?;
        if self.given(value).last {
            self.emit(Op::Nothing(value.0), at)?;
        }
        Ok(kind)
    }

    /// Moves the locals `found` to the registers that `names` has for them.
    fn renamed(
        &mut self,
        found: &[(LocalId, Register, Kind)],
        names: &[(LocalId, Register, Kind)],
        at: Span,
    ) -> C<()> {
        if found.len() != names.len() {
            return Err(Refusal::Misfit);
        }
        for &(id, dst, kind) in names {
            let from = found
                .iter()
                .find(|&&(local, _, k)| (local, k) == (id, kind));
            let &(_, from, _) = from.ok_or(Refusal::Misfit)?;
            let op = match kind {
                Kind::Val => Op::Copy(dst, from),
                _ => Op::Move(dst, from),
            };
            self.emit(op, at)?;
        }
        Ok(())
    }

    /// Compiles a pattern of a validation, which [`Eval::matches`] tests,
    /// because an unknown part decides nothing before the others are tested.
    fn tested(
        &mut self,
        pattern: Pattern<'c>,
        (reg, kind): (Register, Kind),
        ty: TypeId,
    ) -> C<Jumps> {
        self.count_node()?;
        if let Pattern::Wildcard(_) = pattern {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        self.names(pattern, &mut names);
        let mut binds = Vec::with_capacity(names.len());
        for id in names {
            let kind = self.kind(self.eval.local_type(self.unit, id))?;
            binds.push((id, self.register(kind)?, kind));
        }
        for &(id, reg, kind) in &binds {
            self.name(id, reg, kind);
        }
        let matches = self.register(Kind::Bool)?;
        let unsure = self.code.unsure.get_or_insert_default();
        let tested = index(unsure.tested.len())?;
        unsure.tested.push(Tested {
            node: pattern.syntax().index(),
            reg,
            kind,
            ty,
            binds,
        });
        let (at, a) = (pattern.syntax().span(), matches);
        self.emit(Op::Matches(a, tested), at)?;
        self.jump(Op::JumpEqK { a, k: 0, to: 0 }, at)
    }

    /// Adds the names that `pattern` binds, in order.
    fn names(&self, pattern: Pattern<'c>, names: &mut Vec<LocalId>) {
        match (pattern, self.eval.fact(self.unit, pattern.syntax().index())) {
            // Each alternative binds the same ones.
            (Pattern::Or(or), _) => {
                if let Some(first) = or.alternatives().next() {
                    self.names(first, names);
                }
            }
            (Pattern::Name(_), Fact::Pattern(PatternFact::Binder(id))) => names.push(*id),
            (Pattern::Variant(parts), Fact::Pattern(PatternFact::Variant { fields, .. })) => {
                for (part, &(_, local)) in parts.fields().zip(fields) {
                    match (local, part.pattern()) {
                        (Some(id), _) => names.push(id),
                        (None, Some(nested)) => super::super::grow(|| self.names(nested, names)),
                        (None, None) => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// Compiles the tests of `pattern` on a value of the type `ty`, and binds
    /// its names. Returns the jumps that are taken when it does not match.
    fn pattern(
        &mut self,
        pattern: Pattern<'c>,
        (reg, kind): (Register, Kind),
        ty: TypeId,
    ) -> C<Jumps> {
        self.count_node()?;
        let at = pattern.syntax().span();
        match (pattern, self.eval.fact(self.unit, pattern.syntax().index())) {
            (Pattern::Wildcard(_), _) => Ok(Vec::new()),
            (Pattern::Or(or), _) => {
                let scope = self.locals.len();
                let (mut matched, mut fails) = (Vec::new(), Vec::new());
                let mut names = None;
                for alternative in or.alternatives() {
                    self.land(&fails)?;
                    fails = self.pattern(alternative, (reg, kind), ty)?;
                    let found = self.locals.get(scope..).unwrap_or_default().to_vec();
                    self.unname(scope);
                    match &names {
                        None => names = Some(found),
                        Some(names) => self.renamed(&found, names, at)?,
                    }
                    matched.push(self.skip(at)?);
                }
                for (id, reg, kind) in names.unwrap_or_default() {
                    self.name(id, reg, kind);
                }
                // The last alternative fails after the jump that ends it.
                self.land(&fails)?;
                let fails = vec![self.skip(at)?];
                self.land(&matched)?;
                Ok(fails)
            }
            (Pattern::Literal(literal), _) => {
                let like = like(literal.expr().ok_or(Refusal::Incomplete)?)?;
                self.unlike((reg, kind), like, at)
            }
            (Pattern::Name(_), Fact::Pattern(PatternFact::Binder(id))) => {
                let fails = match kind == Kind::Val && !self.eval.c.types.excludes_none(ty) {
                    true => self.jump(Op::JumpNone { a: reg, to: 0 }, at)?,
                    false => Vec::new(),
                };
                let into = self.kind(self.eval.local_type(self.unit, *id))?;
                let dst = self.register(into)?;
                let op = match (kind, into) {
                    (Kind::Val, Kind::Val) => Op::Copy(dst, reg),
                    (Kind::Val, into) => Op::Unbox(dst, reg, into),
                    (kind, Kind::Val) => Op::Box(dst, reg, kind),
                    (kind, into) if kind == into => Op::Move(dst, reg),
                    _ => return Err(Refusal::NoFacts),
                };
                self.emit(op, at)?;
                self.name(*id, dst, into);
                Ok(fails)
            }
            (
                Pattern::Name(_) | Pattern::Variant(_),
                Fact::Pattern(PatternFact::Variant {
                    sum,
                    variant,
                    fields,
                }),
            ) if kind == Kind::Val => {
                let mut fails = match u16::try_from(*variant) {
                    Ok(variant) => {
                        let (a, to) = (reg, 0);
                        self.jump(Op::JumpNotVariant { a, variant, to }, at)?
                    }
                    Err(_) => self.fails(Work::Is(*variant), reg, at)?,
                };
                let Pattern::Variant(pattern) = pattern else {
                    return Ok(fails);
                };
                let variant = self.eval.c.types.sum(*sum).variants.get(*variant);
                let payload = variant.and_then(|v| v.fields.as_ref());
                for (part, &(field, local)) in pattern.fields().zip(fields) {
                    let nested = part.pattern();
                    let def = payload.and_then(|defs| defs.get(field));
                    let ty = match (local, nested) {
                        (Some(id), _) => self.eval.local_type(self.unit, id),
                        (None, Some(_)) => def.ok_or(Refusal::NoFacts)?.ty,
                        (None, None) => continue,
                    };
                    let kind = self.kind(ty)?;
                    let dst = self.register(kind)?;
                    match u16::try_from(field) {
                        Ok(index) => {
                            let from = reg;
                            let read = Op::Payload {
                                dst,
                                kind,
                                from,
                                index,
                            };
                            self.emit(read, at)?;
                        }
                        Err(_) => self.far_member((dst, kind), reg, (field, false), at)?,
                    }
                    match (local, nested) {
                        (Some(id), _) => self.name(id, dst, kind),
                        (None, Some(nested)) => {
                            fails.append(&mut self.pattern(nested, (dst, kind), ty)?);
                        }
                        (None, None) => {}
                    }
                }
                Ok(fails)
            }
            _ => Err(Refusal::NoFacts),
        }
    }

    /// Compiles a jump that is taken when the test `work` of a value fails.
    fn fails(&mut self, work: Work, reg: Register, at: Span) -> C<Jumps> {
        let (kind, last) = (Kind::Val, false);
        let a = self.register(Kind::Bool)?;
        self.run(work, &[Operand { reg, kind, last }], (a, Kind::Bool), at)?;
        self.jump(Op::JumpEqK { a, k: 0, to: 0 }, at)
    }

    /// Compiles a jump that is taken when a value is not `like`.
    fn unlike(&mut self, (a, kind): (Register, Kind), like: Like, at: Span) -> C<Jumps> {
        let to = 0;
        let cell = match (kind, &like) {
            (Kind::Val, _) => {
                let Ok(literal) = u16::try_from(self.code.rare.likes.len()) else {
                    return self.fails(Work::Like(like), a, at);
                };
                self.code.rare.likes.push(like);
                return self.jump(Op::JumpUnlike { a, literal, to }, at);
            }
            (Kind::Int, &Like::Int(value)) => value,
            (Kind::Bool, &Like::Bool(value)) => i64::from(value),
            _ => return Err(Refusal::Misfit),
        };
        if let Ok(k) = i16::try_from(cell) {
            return self.jump(Op::JumpNeK { a, k, to }, at);
        }
        let b = self.register(Kind::Int)?;
        self.load(b, cell, at)?;
        let test = Test::Ne;
        self.jump(Op::JumpInt { test, a, b, to }, at)
    }

    /// Compiles `try e`: the value inside, or a jump to the end of the callback
    /// or function around it.
    fn attempt(
        &mut self,
        t: ast::TryExpr<'c>,
        (ret, result): (TypeId, bool),
        ty: TypeId,
        dst: Register,
    ) -> C<Kind> {
        let at = t.syntax().span();
        let kind = self.kind(ty)?;
        let operand = t.operand().ok_or(Refusal::Incomplete)?;
        let types = &self.eval.c.types;
        let error = types
            .as_sum(self.meaning(operand)?.0)
            .and_then(|sum| types.sum(sum).variant("err"));
        let value = self.operand_as(operand, Kind::Val)?;
        let given = self.given(value);
        let (a, to) = (value.0, 0);
        self.returns = true;
        let way = self.leaves_out(Slice { start: 0, end: 0 }, Then::Return)?;
        if !result {
            let none = self.jump(Op::JumpNone { a, to }, at)?;
            self.way = way;
            match given.last || kind != Kind::Val {
                true => self.convert(value, kind, dst, at)?,
                false => self.emit(Op::Copy(dst, a), at)?,
            }
            let end = self.skip(at)?;
            self.land(&none)?;
            let early = self.register(Kind::Val)?;
            self.emit(Op::Nothing(early), at)?;
            self.leave(early, at)?;
            self.land(&[end])?;
            return Ok(kind);
        }
        let (error, _) = error.ok_or(Refusal::NoFacts)?;
        let variant = u16::try_from(error).map_err(|_| Refusal::NoFacts)?;
        let fine = self.jump(Op::JumpNotVariant { a, variant, to }, at)?;
        self.way = way;
        let early = self.register(Kind::Val)?;
        self.run(Work::Rethrow(ret), &[given], (early, Kind::Val), at)?;
        self.leave(early, at)?;
        self.land(&fine)?;
        let read = Op::Payload {
            dst,
            kind,
            from: a,
            index: 0,
        };
        self.emit(read, at)?;
        if given.last && a != dst {
            self.emit(Op::Nothing(a), at)?;
        }
        Ok(kind)
    }

    /// Ends the callback or function around a `try` with the value in `early`.
    fn leave(&mut self, early: Register, at: Span) -> C<()> {
        let outer = self
            .around
            .last()
            .map(|around| (around.dst, around.vals, around.open));
        let kept = outer.map_or(Unfinished::default(), |outer| outer.2);
        self.forget(kept, at)?;
        let Some(((dst, kind), vals, _)) = outer else {
            self.emit((self.leave)(early), at)?;
            self.close();
            return Ok(());
        };
        if kind != Kind::Val {
            return Err(Refusal::Misfit);
        }
        self.emit(Op::Take(dst, early), at)?;
        self.release_from(vals, at)?;
        let jump = self.skip(at)?;
        if let Some(around) = self.around.last_mut() {
            around.jumps.push(jump);
        }
        Ok(())
    }

    /// Releases the registers of the second stack from `first` on.
    fn release_from(&mut self, first: usize, at: Span) -> C<()> {
        let mut from = first;
        while from < self.next.vals {
            let len = u16::try_from(self.next.vals - from).unwrap_or(u16::MAX);
            let slot = index(from)?;
            self.add(Op::Release { from: slot, len }, at);
            from += usize::from(len);
        }
        Ok(())
    }

    /// Returns the first free registers, which become the first ones of the
    /// function that is called next. Returns `None` when `args` arguments after
    /// `free` can be too many for the window.
    fn window(free: Next, args: usize) -> Option<(Reg, Reg)> {
        let next = |next: usize| match next + args <= PASSAGE {
            true => Reg::try_from(next).ok(),
            false => None,
        };
        Some((next(free.cells)?, next(free.vals)?))
    }

    /// Calls a function whose arguments are in the first registers from `free`
    /// on.
    fn enter(
        &mut self,
        function: GlobalId,
        args: Vec<Kind>,
        free: Next,
        (dst, kind): (Register, Kind),
        at: Span,
    ) -> C<()> {
        let Some((first, vals)) = Self::window(free, args.len()) else {
            let next = std::mem::replace(&mut self.next, free);
            let args = args.into_iter().map(|kind| {
                let (reg, last) = (self.register(kind)?, true);
                Ok(Operand { reg, kind, last })
            });
            let args = args.collect::<C<Vec<_>>>()?;
            self.next = next;
            return self.run(Work::Call(function), &args, (dst, kind), at);
        };
        self.code.calls.push(Call {
            function,
            args,
            vals,
            result: kind,
            depth: self.depth,
        });
        let (args, call) = (first, index(self.code.calls.len())? - 1);
        let op = Op::Call {
            dst,
            kind,
            args,
            call,
        };
        self.emit(op, at)?;
        self.close();
        Ok(())
    }

    fn conditional(&mut self, branch: ast::IfExpr<'c>, ty: TypeId, dst: Register) -> C<Kind> {
        let (Some(condition), Some(then), Some(otherwise)) = (
            branch.condition(),
            branch.then_branch(),
            branch.else_branch(),
        ) else {
            return Err(Refusal::Incomplete);
        };
        let skipped = self.skipped([then, otherwise])?;
        let way = self.gives_up(skipped)?;
        let skip = self.branch(condition, false)?;
        let kind = self.kind(ty)?;
        self.fill(then, kind, dst)?;
        let end = self.skip(then.syntax().span())?;
        self.land(&skip)?;
        self.fill(otherwise, kind, dst)?;
        self.land(&[end])?;
        self.arrives(way, (dst, kind))?;
        Ok(kind)
    }

    fn bindings(&mut self, l: ast::LetExpr<'c>, ty: TypeId, dst: Register) -> C<Kind> {
        let (scope, envs) = (self.locals.len(), self.unfinished.envs);
        for binding in l.bindings() {
            let Fact::Let(LetFact::Local(id)) = self.eval.fact(self.unit, binding.syntax().index())
            else {
                return Err(Refusal::NoFacts);
            };
            let value = binding.value().ok_or(Refusal::Incomplete)?;
            let ty = self.eval.local_type(self.unit, *id);
            let found = self.kind(ty)?;
            let reg = self.register(found)?;
            self.fill(value, found, reg)?;
            if binding.ty().is_some() {
                self.refine(reg, found, ty, value.syntax().span())?;
            }
            self.name(*id, reg, found);
            self.bind(self.locals.len() - 1, value.syntax().span())?;
        }
        let kind = self.kind(ty)?;
        self.fill(l.body().ok_or(Refusal::Incomplete)?, kind, dst)?;
        self.release(scope, l.syntax().span())?;
        self.unbind(envs, l.syntax().span())?;
        Ok(kind)
    }

    /// Ends the locals after the first `scope`, and releases their values.
    fn release(&mut self, scope: usize, at: Span) -> C<()> {
        for index in scope..self.locals.len() {
            let (_, reg, kind) = self.locals[index];
            if kind == Kind::Val {
                self.emit(Op::Nothing(reg), at)?;
            }
        }
        self.unname(scope);
        Ok(())
    }

    /// Compiles a condition whose value is needed.
    fn truth(&mut self, e: Expr<'c>, dst: Register) -> C<Kind> {
        let at = e.syntax().span();
        let way = self.gives_up(Slice { start: 0, end: 0 })?;
        let fails = self.branch(e, false)?;
        self.emit(Op::Load(dst, 1), at)?;
        let end = self.skip(at)?;
        self.land(&fails)?;
        self.emit(Op::Load(dst, 0), at)?;
        self.land(&[end])?;
        self.arrives(way, (dst, Kind::Bool))?;
        Ok(Kind::Bool)
    }

    /// Compiles a condition into jumps that are taken when it gives `when`.
    /// The code goes on after it when it does not.
    fn branch(&mut self, e: Expr<'c>, when: bool) -> C<Jumps> {
        let at = e.syntax().span();
        let next = self.next;
        let jumps = match e {
            Expr::Paren(paren) => {
                let inner = paren.expr().ok_or(Refusal::Incomplete)?;
                self.nested(e, |c| c.branch(inner, when))
            }
            Expr::Unary(unary) if unary.op() == Some(UnaryOp::Not) => {
                let inner = unary.operand().ok_or(Refusal::Incomplete)?;
                self.nested(e, |c| c.branch(inner, !when))
            }
            Expr::Binary(binary)
                if !matches!(binary.op(), Some(BinaryOp::Coalesce | BinaryOp::Concat)) =>
            {
                let (op, op_at, lhs, rhs) = parts(binary)?;
                self.nested(e, |c| match op {
                    BinaryOp::And | BinaryOp::Or => {
                        // The value of the left side that decides the result.
                        let decides = op == BinaryOp::Or;
                        let skipped = c.skipped([rhs])?;
                        let way = c.leaves_out(skipped, Then::Up(c.way))?;
                        let mut decided = c.branch(lhs, decides)?;
                        c.way = way;
                        let mut jumps = c.branch(rhs, when)?;
                        if decides == when {
                            jumps.append(&mut decided);
                        } else {
                            c.land(&decided)?;
                        }
                        Ok(jumps)
                    }
                    _ => c.comparison((op, op_at), (lhs, rhs), when),
                })
            }
            _ => {
                let (a, kind) = self.operand(e)?;
                if kind != Kind::Bool {
                    return Err(Refusal::Misfit);
                }
                let (k, to) = (0, 0);
                self.jump(
                    match when {
                        true => Op::JumpNeK { a, k, to },
                        false => Op::JumpEqK { a, k, to },
                    },
                    at,
                )
            }
        }?;
        self.next = next;
        Ok(jumps)
    }

    fn comparison(
        &mut self,
        (op, at): (BinaryOp, Span),
        (lhs, rhs): (Expr<'c>, Expr<'c>),
        when: bool,
    ) -> C<Jumps> {
        let equality = matches!(op, BinaryOp::Eq | BinaryOp::NotEq);
        let int = self.kind_of(lhs)? == Kind::Int;
        if let Some(k) = self.constant::<i16>(rhs).filter(|_| int) {
            let (a, kind) = self.operand(lhs)?;
            self.counted(rhs)?;
            if equality {
                self.known((a, kind), false, at)?;
                self.entry(at, 0)?;
            }
            let to = 0;
            // `a <= k` is `a < k + 1`.
            let (after, below) = match op {
                BinaryOp::Eq | BinaryOp::NotEq => (Some(k), (op == BinaryOp::Eq) == when),
                BinaryOp::Lt => (Some(k), when),
                BinaryOp::LtEq => (k.checked_add(1), when),
                BinaryOp::Gt => (k.checked_add(1), !when),
                BinaryOp::GtEq => (Some(k), !when),
                _ => return Err(Refusal::Misfit),
            };
            if let Some(k) = after {
                return self.jump(
                    match (equality, below) {
                        (true, true) => Op::JumpEqK { a, k, to },
                        (true, false) => Op::JumpNeK { a, k, to },
                        (false, true) => Op::JumpLtK { a, k, to },
                        (false, false) => Op::JumpGeK { a, k, to },
                    },
                    at,
                );
            }
            let b = self.register(kind)?;
            self.emit(Op::Load(b, i32::from(k)), at)?;
            return self.compare(op, (a, b), kind, when, at);
        }
        let (a, kind) = self.operand(lhs)?;
        let (b, other) = self.operand(rhs)?;
        if kind != other || kind == Kind::Val {
            let work = match equality {
                true => Work::Equal,
                false => Work::Order(op),
            };
            let args = [self.given((a, kind)), self.given((b, other))];
            let holds = self.register(Kind::Bool)?;
            self.run(work, &args, (holds, Kind::Bool), at)?;
            let (k, to) = (0, 0);
            return self.jump(
                match when == (op != BinaryOp::NotEq) {
                    true => Op::JumpNeK { a: holds, k, to },
                    false => Op::JumpEqK { a: holds, k, to },
                },
                at,
            );
        }
        if equality {
            // The step of the operator only counts for known values.
            self.known((a, kind), false, at)?;
            self.known((b, kind), false, at)?;
            self.entry(at, 0)?;
        }
        self.compare(op, (a, b), kind, when, at)
    }

    /// Emits the jump of a comparison of two registers.
    fn compare(
        &mut self,
        op: BinaryOp,
        (a, b): (Register, Register),
        kind: Kind,
        when: bool,
        at: Span,
    ) -> C<Jumps> {
        let (test, a, b) = match (op, when) {
            (BinaryOp::Eq, true) | (BinaryOp::NotEq, false) => (Test::Eq, a, b),
            (BinaryOp::Eq, false) | (BinaryOp::NotEq, true) => (Test::Ne, a, b),
            (BinaryOp::Lt, true) | (BinaryOp::GtEq, false) => (Test::Lt, a, b),
            (BinaryOp::LtEq, true) | (BinaryOp::Gt, false) => (Test::Le, a, b),
            (BinaryOp::Gt, true) | (BinaryOp::LtEq, false) => (Test::Lt, b, a),
            (BinaryOp::GtEq, true) | (BinaryOp::Lt, false) => (Test::Le, b, a),
            _ => return Err(Refusal::Misfit),
        };
        let to = 0;
        self.jump(
            match kind {
                Kind::Float => Op::JumpFloat { test, a, b, to },
                Kind::Int | Kind::Bool => Op::JumpInt { test, a, b, to },
                Kind::Val => return Err(Refusal::Misfit),
            },
            at,
        )
    }
}

/// Returns the operator with its place, and the operands.
fn parts(binary: ast::BinaryExpr<'_>) -> C<(BinaryOp, Span, Expr<'_>, Expr<'_>)> {
    let (op, token, lhs, rhs) = binary.parts().ok_or(Refusal::Incomplete)?;
    Ok((op, token.span(), lhs, rhs))
}

fn index(at: usize) -> C<u32> {
    u32::try_from(at).map_err(|_| Refusal::TooLarge)
}

/// Returns the literal of a pattern.
fn like(e: Expr<'_>) -> C<Like> {
    let number = |e: Expr<'_>| match e {
        Expr::Literal(literal) => parse_int(literal.token()?.text()),
        _ => None,
    };
    let like = match e {
        Expr::Literal(literal) => match literal.kind() {
            Some(LiteralKind::None) => Some(Like::None),
            Some(LiteralKind::True) => Some(Like::Bool(true)),
            Some(LiteralKind::False) => Some(Like::Bool(false)),
            Some(LiteralKind::Int) => number(e).map(Like::Int),
            _ => None,
        },
        Expr::Unary(unary) if unary.op() == Some(UnaryOp::Neg) => {
            let value = unary.operand().and_then(number);
            value.and_then(i64::checked_neg).map(Like::Int)
        }
        Expr::Str(string) => string.value().map(|text| Like::Str(text.into())),
        _ => None,
    };
    like.ok_or(Refusal::Incomplete)
}
