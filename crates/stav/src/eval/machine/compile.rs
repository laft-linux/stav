//! The compiler: one pass over the syntax tree of an expression and the facts
//! that the checker recorded for it.
//!
//! The entries of a block are written in the order in which the walk counts
//! them, which is the order in which the pass meets the expressions. The
//! compiler trusts a fact only as far as the instructions need no more: what
//! it does not expect, it refuses, and the walk runs the unit.

use super::super::Eval;
use super::super::expr::Cx;
use super::code::{
    BLOCK, Block, Call, Callback, Code, DefaultOf, Entry, Info, Kind, Label, NO_BLOCK, Op, Refined,
    Reg, Role, Test, WINDOW, float_cell,
};
use crate::ast::{self, BinaryOp, Expr, LiteralKind, UnaryOp};
use crate::check::builtins::Builtin;
use crate::check::decls::{FnSig, GlobalKind};
use crate::check::model::{CallFact, Callee, Fact, LetFact, LocalId, Meaning, UnitId};
use crate::check::types::{GlobalId, Type, TypeId, Types};
use crate::lexer::{parse_float, parse_int};
use crate::span::Span;
use crate::syntax::SyntaxNode;

/// How many nodes the compiler reads between two looks at the cancellation
/// flag.
const CHECK_NODES: u32 = 256;

/// Why there is no code.
pub(super) enum Refusal {
    /// The machine has no instructions for the unit.
    Unsupported,
    /// The host cancelled the call. Another one may compile the unit.
    Cancelled,
}

type C<T> = Result<T, Refusal>;

/// Where a unit finds the locals that it does not bind itself.
pub(super) enum Inputs<'a> {
    /// In its environment, whose locals it reads as it needs them.
    Free,
    /// They are the parameters of this function, whose body is the unit.
    Function(&'a FnSig),
}

/// Returns how a register holds a value of the type `ty`, or `None` for a
/// type that needs more than a register.
fn kind(types: &Types, ty: TypeId) -> Option<Kind> {
    match types.get(types.peel(types.resolve(ty))) {
        Type::Bool => Some(Kind::Bool),
        Type::Int => Some(Kind::Int),
        Type::Float => Some(Kind::Float),
        _ => None,
    }
}

/// The instructions whose jump waits for its place.
type Jumps = Vec<usize>;

struct Compiler<'e, 'c> {
    eval: &'e mut Eval<'c>,
    unit: UnitId,
    code: Code,
    /// The locals in scope, innermost last.
    locals: Vec<(LocalId, Reg, Kind)>,
    /// The first register that holds nothing.
    next: usize,
    /// The nesting of the expression being compiled.
    depth: u16,
    /// The callback being compiled.
    label: Label,
    /// The index of the `Charge` of the open block.
    open: Option<usize>,
    nodes: u32,
}

/// Compiles the expression `e` of `cx`.
pub(super) fn compile<'c>(
    eval: &mut Eval<'c>,
    cx: &Cx<'_>,
    e: Expr<'c>,
    inputs: &Inputs<'_>,
) -> C<Code> {
    let result = kind(&eval.c.types, eval.static_type(cx.unit, e.syntax().index()))
        .ok_or(Refusal::Unsupported)?;
    let mut compiler = Compiler {
        eval,
        unit: cx.unit,
        code: Code {
            ops: Vec::new(),
            infos: Vec::new(),
            blocks: Vec::new(),
            entries: Vec::new(),
            consts: Vec::new(),
            calls: Vec::new(),
            defaults: Vec::new(),
            refined: Vec::new(),
            callbacks: Vec::new(),
            inputs: Vec::new(),
            result,
            span: e.syntax().span(),
            file: cx.file,
            edition: e.syntax().edition(),
        },
        locals: Vec::new(),
        next: 0,
        depth: 0,
        label: 0,
        open: None,
        nodes: 0,
    };
    compiler.inputs(e.syntax(), inputs)?;
    let (reg, found) = compiler.operand(e)?;
    if found != result {
        return Err(Refusal::Unsupported);
    }
    let end = match inputs {
        Inputs::Function(sig) if compiler.eval.is_refined(sig.ret) => Op::ReturnRefined(reg),
        _ => Op::Return(reg),
    };
    compiler.emit(end, e.syntax().span())?;
    compiler.close();
    Ok(compiler.code)
}

impl<'c> Compiler<'_, 'c> {
    /// Gives a register to every local that the unit reads and does not bind.
    fn inputs(&mut self, root: SyntaxNode<'c>, inputs: &Inputs<'_>) -> C<()> {
        let typed: Vec<(LocalId, TypeId)> = match inputs {
            Inputs::Function(sig) => {
                // A call in other code expects the declared result.
                let ret = kind(&self.eval.c.types, sig.ret);
                if ret.is_some_and(|ret| ret != self.code.result) {
                    return Err(Refusal::Unsupported);
                }
                let types = sig.params.iter().map(|param| param.ty);
                sig.binds.iter().copied().zip(types).collect()
            }
            Inputs::Free => {
                let free = self.free(root)?;
                let ty = |id| self.eval.local_type(self.unit, id);
                free.into_iter().map(|id| (id, ty(id))).collect()
            }
        };
        for (id, ty) in typed {
            let kind = kind(&self.eval.c.types, ty);
            let reg = self.register()?;
            self.code.inputs.push((id, kind));
            if let Some(kind) = kind {
                self.locals.push((id, reg, kind));
            }
        }
        Ok(())
    }

    /// Returns the locals that the unit reads and does not bind.
    fn free(&mut self, root: SyntaxNode<'c>) -> C<Vec<LocalId>> {
        let (mut read, mut bound) = (Vec::new(), Vec::new());
        let mut work = vec![root];
        while let Some(node) = work.pop() {
            self.count_node()?;
            match self.eval.fact(self.unit, node.index()) {
                Fact::Expr(fact) => match &fact.meaning {
                    Meaning::Local(id) => read.push(*id),
                    Meaning::Binds(ids) => bound.extend(ids),
                    _ => {}
                },
                Fact::Let(LetFact::Local(id)) => bound.push(*id),
                _ => {}
            }
            work.extend(node.children());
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

    /// Takes the next register.
    fn register(&mut self) -> C<Reg> {
        // The last one stays free, so that `next` always fits a window.
        if self.next + 1 >= WINDOW {
            return Err(Refusal::Unsupported);
        }
        let reg = Reg::try_from(self.next).map_err(|_| Refusal::Unsupported)?;
        self.next += 1;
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
            self.open = Some(self.code.ops.len());
            let label = self.label;
            self.code.blocks.push(Block {
                first,
                len: 0,
                label,
            });
            self.emit(Op::Charge { steps: 0, depth: 0 }, at)?;
        }
        if let Some(block) = self.code.blocks.last_mut() {
            block.len += 1;
        }
        self.code.entries.push(Entry { at, depth });
        Ok(())
    }

    /// Ends the open block, so that what follows is counted on its own.
    fn close(&mut self) {
        let Some(charge) = self.open.take() else {
            return;
        };
        let Some(block) = index(self.code.blocks.len()).ok().map(|len| len - 1) else {
            return;
        };
        let entries = self.code.block(block);
        let steps = u16::try_from(entries.len()).unwrap_or(u16::MAX);
        let depth = entries.iter().map(|e| e.depth).max().unwrap_or(0);
        if let Some(op) = self.code.ops.get_mut(charge) {
            *op = Op::Charge { steps, depth };
        }
    }

    fn emit(&mut self, op: Op, at: Span) -> C<()> {
        let (block, before) = match (self.open, self.code.blocks.last()) {
            (Some(_), Some(block)) => (index(self.code.blocks.len())? - 1, block.len),
            _ => (NO_BLOCK, 0),
        };
        self.code.ops.push(op);
        self.code.infos.push(Info {
            at,
            block,
            before,
            depth: self.depth,
            label: self.label,
        });
        Ok(())
    }

    /// Emits a jump whose place is not known yet, which ends the block.
    fn jump(&mut self, op: Op, at: Span) -> C<Jumps> {
        self.emit(op, at)?;
        self.close();
        Ok(vec![self.code.ops.len() - 1])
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
                    | Op::JumpNeK { to, .. },
                ) => *to = here,
                _ => return Err(Refusal::Unsupported),
            }
        }
        Ok(())
    }

    /// Counts the expression `e` and compiles its parts one level deeper.
    fn nested<T>(&mut self, e: Expr<'c>, parts: impl FnOnce(&mut Self) -> C<T>) -> C<T> {
        self.count_node()?;
        self.depth = self.depth.checked_add(1).ok_or(Refusal::Unsupported)?;
        self.entry(e.syntax().span(), self.depth)?;
        let result = super::super::grow(|| parts(self));
        self.depth -= 1;
        result
    }

    /// Returns what the checker says about an expression.
    fn meaning(&self, e: Expr<'c>) -> C<(TypeId, &'c Meaning)> {
        match self.eval.fact(self.unit, e.syntax().index()) {
            Fact::Expr(fact) => Ok((fact.ty, &fact.meaning)),
            _ => Err(Refusal::Unsupported),
        }
    }

    /// Returns the register of a local of the unit.
    fn local(&self, id: LocalId) -> C<(Reg, Kind)> {
        self.locals
            .iter()
            .rev()
            .find(|(local, ..)| *local == id)
            .map(|&(_, reg, kind)| (reg, kind))
            .ok_or(Refusal::Unsupported)
    }

    /// Compiles `e` and returns the register that holds its value: the one of
    /// the local that it names, or a new one.
    fn operand(&mut self, e: Expr<'c>) -> C<(Reg, Kind)> {
        match (e, self.meaning(e)?.1) {
            (Expr::Name(_), Meaning::Local(id)) => {
                let id = *id;
                self.nested(e, |c| c.local(id))
            }
            (Expr::Paren(paren), _) => {
                let inner = paren.expr().ok_or(Refusal::Unsupported)?;
                self.nested(e, |c| c.operand(inner))
            }
            _ => {
                let reg = self.register()?;
                let kind = self.into(e, reg)?;
                Ok((reg, kind))
            }
        }
    }

    /// Compiles `e` so that its value ends in `dst`.
    ///
    /// Each path through the code writes `dst` with its last instruction, so
    /// `dst` can be a register that `e` reads.
    fn into(&mut self, e: Expr<'c>, dst: Reg) -> C<Kind> {
        let (ty, meaning) = self.meaning(e)?;
        let next = self.next;
        let found = match e {
            Expr::Literal(literal) => self.nested(e, |c| c.literal(literal, ty, dst)),
            Expr::Name(_) | Expr::Paren(_) => match (e, meaning) {
                (Expr::Paren(paren), _) => {
                    let inner = paren.expr().ok_or(Refusal::Unsupported)?;
                    self.nested(e, |c| c.into(inner, dst))
                }
                (_, Meaning::Local(id)) => self.nested(e, |c| {
                    let (reg, kind) = c.local(*id)?;
                    c.emit(Op::Move(dst, reg), e.syntax().span())?;
                    Ok(kind)
                }),
                (_, Meaning::Global(g)) => self.global(e, *g, ty, dst),
                _ => Err(Refusal::Unsupported),
            },
            Expr::Field(_) => match meaning {
                Meaning::Global(g) => self.global(e, *g, ty, dst),
                _ => Err(Refusal::Unsupported),
            },
            Expr::Call(_) => match meaning {
                Meaning::Call(fact) => self.nested(e, |c| c.call(fact, e.syntax().span(), dst)),
                _ => Err(Refusal::Unsupported),
            },
            Expr::Binary(binary) => match binary.op() {
                Some(
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem,
                ) => self.nested(e, |c| c.arithmetic(binary, dst)),
                _ => self.truth(e, dst),
            },
            Expr::Unary(unary) => match unary.op() {
                Some(UnaryOp::Neg) => self.nested(e, |c| {
                    let operand = unary.operand().ok_or(Refusal::Unsupported)?;
                    let (reg, kind) = c.operand(operand)?;
                    let op = match kind {
                        Kind::Int => Op::Neg(dst, reg),
                        Kind::Float => Op::NegFloat(dst, reg),
                        Kind::Bool => return Err(Refusal::Unsupported),
                    };
                    c.emit(op, e.syntax().span())?;
                    Ok(kind)
                }),
                Some(UnaryOp::Not) => self.truth(e, dst),
                None => Err(Refusal::Unsupported),
            },
            Expr::If(branch) => self.nested(e, |c| c.conditional(branch, dst)),
            Expr::Let(l) => self.nested(e, |c| c.bindings(l, dst)),
            _ => Err(Refusal::Unsupported),
        }?;
        self.next = next;
        if kind(&self.eval.c.types, ty) != Some(found) {
            return Err(Refusal::Unsupported);
        }
        Ok(found)
    }

    fn literal(&mut self, literal: ast::Literal<'c>, ty: TypeId, dst: Reg) -> C<Kind> {
        let at = literal.syntax().span();
        let text = literal.token().map_or("", |t| t.text());
        let kind = kind(&self.eval.c.types, ty);
        let (cell, found) = match literal.kind() {
            Some(LiteralKind::Int) => {
                let value = parse_int(text).ok_or(Refusal::Unsupported)?;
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
                let value = parse_float(text).ok_or(Refusal::Unsupported)?;
                (float_cell(value), Kind::Float)
            }
            Some(LiteralKind::True) => (1, Kind::Bool),
            Some(LiteralKind::False) => (0, Kind::Bool),
            _ => return Err(Refusal::Unsupported),
        };
        let op = match i32::try_from(cell) {
            Ok(small) => Op::Load(dst, small),
            Err(_) => {
                self.code.consts.push(cell);
                Op::Const(dst, index(self.code.consts.len())? - 1)
            }
        };
        self.emit(op, at)?;
        Ok(found)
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

    /// Counts a literal that is part of an instruction.
    fn counted(&mut self, e: Expr<'c>) -> C<()> {
        self.nested(e, |_| Ok(()))
    }

    fn arithmetic(&mut self, binary: ast::BinaryExpr<'c>, dst: Reg) -> C<Kind> {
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
            return Err(Refusal::Unsupported);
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
            _ => return Err(Refusal::Unsupported),
        };
        self.emit(op, at)?;
        Ok(kind)
    }

    /// Compiles a read of a top-level `let`, which has the type `ty`.
    fn global(&mut self, e: Expr<'c>, g: GlobalId, ty: TypeId, dst: Reg) -> C<Kind> {
        let kind = kind(&self.eval.c.types, ty).ok_or(Refusal::Unsupported)?;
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
    fn refine(&mut self, reg: Reg, kind: Kind, ty: TypeId, at: Span) -> C<()> {
        if self.eval.is_refined(ty) {
            let role = Role::Value;
            self.check(reg, Refined { ty, kind, role }, at)?;
        }
        Ok(())
    }

    fn check(&mut self, reg: Reg, refined: Refined, at: Span) -> C<()> {
        self.code.refined.push(refined);
        let refined = index(self.code.refined.len())? - 1;
        self.emit(Op::Refine(reg, refined), at)?;
        self.close();
        Ok(())
    }

    /// Compiles a call of a built-in that runs a callback for each number of
    /// a `range`, which is not built.
    fn builtin(&mut self, b: Builtin, args: &[Option<usize>], at: Span, dst: Reg) -> C<Kind> {
        let args = args.iter().copied().map(|node| {
            let node = node.ok_or(Refusal::Unsupported)?;
            let e = self.eval.expr_at(self.unit, node);
            e.map_err(|_| Refusal::Unsupported)
        });
        let args = args.collect::<C<Vec<Expr<'c>>>>()?;
        let (range, start, f) = match (b, args.as_slice()) {
            (Builtin::Fold, &[range, start, f]) => (range, Some(start), f),
            (Builtin::Any | Builtin::All, &[range, f]) => (range, None, f),
            _ => return Err(Refusal::Unsupported),
        };
        let (counter, end) = (self.register()?, self.register()?);
        self.range(range, counter, end)?;
        // The body can read `dst`, so the result moves there at the end.
        let acc = self.register()?;
        let kind = match start {
            Some(start) => self.into(start, acc)?,
            None => {
                self.emit(Op::Load(acc, i32::from(b == Builtin::All)), at)?;
                Kind::Bool
            }
        };
        self.counted(f)?;
        let empty = Op::JumpInt {
            test: Test::Le,
            a: end,
            b: counter,
            to: 0,
        };
        let mut done = self.jump(empty, at)?;
        let body = index(self.code.ops.len())?;
        let given = match start {
            Some(_) => vec![(acc, kind), (counter, Kind::Int)],
            None => vec![(counter, Kind::Int)],
        };
        self.callback(f, &given, (acc, kind), at)?;
        if start.is_none() {
            let (a, k, to) = (acc, 0, 0);
            let decided = match b {
                Builtin::Any => Op::JumpNeK { a, k, to },
                _ => Op::JumpEqK { a, k, to },
            };
            done.append(&mut self.jump(decided, at)?);
        }
        let to = body;
        self.emit(Op::Loop { counter, end, to }, at)?;
        self.land(&done)?;
        self.emit(Op::Move(dst, acc), at)?;
        Ok(kind)
    }

    /// Compiles the bounds of a call of `range`, and its charges.
    fn range(&mut self, e: Expr<'c>, start: Reg, end: Reg) -> C<()> {
        let (Expr::Call(_), Meaning::Call(fact)) = (e, self.meaning(e)?.1) else {
            return Err(Refusal::Unsupported);
        };
        let (Callee::Builtin(Builtin::Range), &[Some(from), Some(to)]) =
            (fact.callee, fact.args.as_slice())
        else {
            return Err(Refusal::Unsupported);
        };
        self.nested(e, |c| {
            for (node, reg) in [(from, start), (to, end)] {
                let bound = c.eval.expr_at(c.unit, node);
                let bound = bound.map_err(|_| Refusal::Unsupported)?;
                if c.into(bound, reg)? != Kind::Int {
                    return Err(Refusal::Unsupported);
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
        f: Expr<'c>,
        given: &[(Reg, Kind)],
        (dst, result): (Reg, Kind),
        at: Span,
    ) -> C<()> {
        let checked = self.eval.c;
        let types = &checked.types;
        let (through, meaning) = self.meaning(f)?;
        let Type::Fn(asked, asked_ret) = types.get(types.peel(through)) else {
            return Err(Refusal::Unsupported);
        };
        let (own, ret, body): (Vec<TypeId>, _, _) = match (f, meaning) {
            (Expr::Lambda(lambda), Meaning::Binds(ids)) => {
                let Type::Fn(_, ret) = types.get(through) else {
                    return Err(Refusal::Unsupported);
                };
                let own = ids.iter().map(|&id| self.eval.local_type(self.unit, id));
                let body = lambda.body().ok_or(Refusal::Unsupported)?;
                (own.collect(), *ret, Some((ids, body)))
            }
            (Expr::Name(_), Meaning::Global(g)) => match &checked.globals[g.index()].kind {
                GlobalKind::Fn(sig) if sig.unchecked.is_none() => {
                    (sig.params.iter().map(|p| p.ty).collect(), sig.ret, None)
                }
                _ => return Err(Refusal::Unsupported),
            },
            _ => return Err(Refusal::Unsupported),
        };
        let fits = own.len() == given.len()
            && asked.len() == given.len()
            && kind(types, ret) == Some(result)
            && own
                .iter()
                .zip(given)
                .all(|(&ty, given)| kind(types, ty) == Some(given.1));
        if !fits {
            return Err(Refusal::Unsupported);
        }
        for (index, (&ty, &(reg, kind))) in own.iter().zip(given).enumerate() {
            if self.eval.is_refined(ty) || self.eval.is_refined(asked[index]) {
                let role = Role::Argument { through, index };
                self.check(reg, Refined { ty, kind, role }, at)?;
            }
        }
        if let Some((ids, body)) = body {
            let around = self.label;
            self.code.callbacks.push(Callback { at, around });
            let label = Label::try_from(self.code.callbacks.len());
            self.label = label.map_err(|_| Refusal::Unsupported)?;
            let scope = self.locals.len();
            let params = ids.iter().zip(given);
            self.locals
                .extend(params.map(|(&id, &(reg, kind))| (id, reg, kind)));
            let found = self.into(body, dst)?;
            self.locals.truncate(scope);
            self.close();
            self.label = around;
            if found != result {
                return Err(Refusal::Unsupported);
            }
        } else if let &Meaning::Global(function) = meaning {
            let next = self.next;
            let args = Reg::try_from(next).map_err(|_| Refusal::Unsupported)?;
            for &(reg, _) in given {
                let arg = self.register()?;
                self.emit(Op::Move(arg, reg), at)?;
            }
            self.next = next;
            self.code.calls.push(Call {
                function,
                args: given.iter().map(|given| given.1).collect(),
                result,
                depth: self.depth,
            });
            let call = index(self.code.calls.len())? - 1;
            self.emit(Op::Call { dst, args, call }, at)?;
            self.close();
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
    fn call(&mut self, fact: &'c CallFact, at: Span, dst: Reg) -> C<Kind> {
        let checked = self.eval.c;
        let g = match fact.callee {
            Callee::Global(g) => g,
            Callee::Builtin(b) => return self.builtin(b, &fact.args, at, dst),
            _ => return Err(Refusal::Unsupported),
        };
        let GlobalKind::Fn(sig) = &checked.globals[g.index()].kind else {
            return Err(Refusal::Unsupported);
        };
        let result = kind(&checked.types, sig.ret).ok_or(Refusal::Unsupported)?;
        if sig.unchecked.is_some() {
            self.emit(Op::Unchecked(index(g.index())?), at)?;
            self.close();
            return Ok(result);
        }
        let first = Reg::try_from(self.next).map_err(|_| Refusal::Unsupported)?;
        let mut args = Vec::with_capacity(sig.params.len());
        for (i, param) in sig.params.iter().enumerate() {
            let expected = kind(&checked.types, param.ty).ok_or(Refusal::Unsupported)?;
            let reg = self.register()?;
            let place = match (fact.args.get(i).copied().flatten(), param.default) {
                (Some(node), _) => {
                    let e = self
                        .eval
                        .expr_at(self.unit, node)
                        .map_err(|_| Refusal::Unsupported)?;
                    if self.into(e, reg)? != expected {
                        return Err(Refusal::Unsupported);
                    }
                    e.syntax().span()
                }
                (None, Some(node)) => {
                    let file = checked.globals[g.index()].file;
                    let unit = self.eval.file_unit(file).ok_or(Refusal::Unsupported)?;
                    let kind = expected;
                    self.code.defaults.push(DefaultOf { unit, node, kind });
                    let default = index(self.code.defaults.len())? - 1;
                    self.emit(Op::Default(reg, default), at)?;
                    self.close();
                    at
                }
                (None, None) => return Err(Refusal::Unsupported),
            };
            self.refine(reg, expected, param.ty, place)?;
            args.push(expected);
        }
        self.code.calls.push(Call {
            function: g,
            args,
            result,
            depth: self.depth,
        });
        let call = index(self.code.calls.len())? - 1;
        let args = first;
        self.emit(Op::Call { dst, args, call }, at)?;
        self.close();
        if self.eval.is_refined(fact.ret) {
            // The result was checked for its declared type, so the type that
            // the call gives it costs one look at a value without parts.
            self.entry(at, 0)?;
        }
        Ok(result)
    }

    fn conditional(&mut self, branch: ast::IfExpr<'c>, dst: Reg) -> C<Kind> {
        let (Some(condition), Some(then), Some(otherwise)) = (
            branch.condition(),
            branch.then_branch(),
            branch.else_branch(),
        ) else {
            return Err(Refusal::Unsupported);
        };
        let skip = self.branch(condition, false)?;
        let kind = self.into(then, dst)?;
        let end = self.jump(Op::Jump { to: 0 }, then.syntax().span())?;
        self.land(&skip)?;
        if self.into(otherwise, dst)? != kind {
            return Err(Refusal::Unsupported);
        }
        self.land(&end)?;
        Ok(kind)
    }

    fn bindings(&mut self, l: ast::LetExpr<'c>, dst: Reg) -> C<Kind> {
        let scope = self.locals.len();
        for binding in l.bindings() {
            let Fact::Let(LetFact::Local(id)) = self.eval.fact(self.unit, binding.syntax().index())
            else {
                return Err(Refusal::Unsupported);
            };
            let value = binding.value().ok_or(Refusal::Unsupported)?;
            let ty = self.eval.local_type(self.unit, *id);
            let reg = self.register()?;
            let found = self.into(value, reg)?;
            if binding.ty().is_some() {
                self.refine(reg, found, ty, value.syntax().span())?;
            }
            if kind(&self.eval.c.types, ty) != Some(found) {
                return Err(Refusal::Unsupported);
            }
            self.locals.push((*id, reg, found));
        }
        let kind = self.into(l.body().ok_or(Refusal::Unsupported)?, dst)?;
        self.locals.truncate(scope);
        Ok(kind)
    }

    /// Compiles a condition whose value is needed.
    fn truth(&mut self, e: Expr<'c>, dst: Reg) -> C<Kind> {
        let at = e.syntax().span();
        let fails = self.branch(e, false)?;
        self.emit(Op::Load(dst, 1), at)?;
        let end = self.jump(Op::Jump { to: 0 }, at)?;
        self.land(&fails)?;
        self.emit(Op::Load(dst, 0), at)?;
        self.land(&end)?;
        Ok(Kind::Bool)
    }

    /// Compiles a condition into jumps that are taken when it gives `when`.
    /// The code goes on after it when it does not.
    fn branch(&mut self, e: Expr<'c>, when: bool) -> C<Jumps> {
        let at = e.syntax().span();
        let next = self.next;
        let jumps = match e {
            Expr::Paren(paren) => {
                let inner = paren.expr().ok_or(Refusal::Unsupported)?;
                self.nested(e, |c| c.branch(inner, when))
            }
            Expr::Unary(unary) if unary.op() == Some(UnaryOp::Not) => {
                let inner = unary.operand().ok_or(Refusal::Unsupported)?;
                self.nested(e, |c| c.branch(inner, !when))
            }
            Expr::Binary(binary) => {
                let (op, op_at, lhs, rhs) = parts(binary)?;
                self.nested(e, |c| match op {
                    BinaryOp::And | BinaryOp::Or => {
                        // The value of the left side that decides the result.
                        let decides = op == BinaryOp::Or;
                        let mut decided = c.branch(lhs, decides)?;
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
                    return Err(Refusal::Unsupported);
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
        if let Some(k) = self.constant::<i16>(rhs) {
            let (a, kind) = self.operand(lhs)?;
            if kind != Kind::Int {
                return Err(Refusal::Unsupported);
            }
            self.counted(rhs)?;
            if equality {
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
                _ => return Err(Refusal::Unsupported),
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
            let b = self.register()?;
            self.emit(Op::Load(b, i32::from(k)), at)?;
            return self.compare(op, (a, b), kind, when, at);
        }
        let (a, kind) = self.operand(lhs)?;
        let (b, other) = self.operand(rhs)?;
        if kind != other {
            return Err(Refusal::Unsupported);
        }
        if equality {
            self.entry(at, 0)?;
        }
        self.compare(op, (a, b), kind, when, at)
    }

    /// Emits the jump of a comparison of two registers.
    fn compare(
        &mut self,
        op: BinaryOp,
        (a, b): (Reg, Reg),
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
            _ => return Err(Refusal::Unsupported),
        };
        let to = 0;
        self.jump(
            match kind {
                Kind::Float => Op::JumpFloat { test, a, b, to },
                Kind::Int | Kind::Bool => Op::JumpInt { test, a, b, to },
            },
            at,
        )
    }
}

/// Returns the operator with its place, and the operands.
fn parts(binary: ast::BinaryExpr<'_>) -> C<(BinaryOp, Span, Expr<'_>, Expr<'_>)> {
    let token = binary.op_token().ok_or(Refusal::Unsupported)?;
    match (binary.op(), binary.lhs(), binary.rhs()) {
        (Some(op), Some(lhs), Some(rhs)) => Ok((op, token.span(), lhs, rhs)),
        _ => Err(Refusal::Unsupported),
    }
}

fn index(at: usize) -> C<u32> {
    u32::try_from(at).map_err(|_| Refusal::Unsupported)
}
