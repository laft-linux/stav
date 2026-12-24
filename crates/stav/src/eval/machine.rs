//! A register machine for expressions.
//!
//! A unit is one expression in one checked role, such as the body of a
//! function. [`compile`] turns a unit into instructions for registers without
//! tags, because the checker knows the type of every expression, and [`run`]
//! runs them.
//!
//! Expressions have two evaluators, this machine and the walk over the syntax
//! tree, [`Eval::expr`]. Every unit is compiled at its first run. Code that can
//! run again, such as that of a function, is kept for all evaluations of a
//! program. The code of a statement outside a loop runs once in an evaluation
//! and is not kept, so it takes no memory. The walk runs a unit that is one
//! literal or name, which costs less than starting the machine.
//!
//! In a validation a value can be unknown, so it has code of its own, which
//! says where an unknown value leads. [`unknown`] and one more form of the loop
//! run that code, and an evaluation carries none of it.
//!
//! Nothing but time tells the two apart. The machine charges the same steps
//! and bytes at the same places, stops where the walk stops, and gives the
//! same diagnostics. Three things keep them equal:
//!
//! - The functions of the walk do most of the work that charges or builds,
//!   and [`Op::Run`](code::Op::Run) calls them. The machine has code of its
//!   own for what is frequent and small: numbers, jumps, loops, calls, the
//!   pieces of lists and texts, and reads of fields and elements. It counts
//!   the steps of a run of expressions at once, and [`run`] says how it stays
//!   exact when one of them stops the evaluation.
//! - The tests run programs with each of the two alone and compare the
//!   complete records, also under limits that strike on the way.
//! - The fuzz targets `machine` and `validator` do the same for arbitrary
//!   programs.

mod code;
mod compile;
mod far;
mod run;
mod unknown;
mod work;

pub(crate) use self::code::{Cells, Code};
pub(super) use self::run::divide;

use std::collections::BTreeMap;
use std::rc::Rc;

use self::code::{Cell, Kind, Open, PASSAGE, Reg, Register, WINDOW};
use self::compile::{Inputs, Refusal, compile};
use super::env::{Env, Slot, lookup};
use super::expr::Cx;
use super::val::{Key, Val};
use super::{Eval, R, Stop, grow};
use crate::ast::Expr;
use crate::check::builtins::Builtin;
use crate::check::decls::GlobalKind;
use crate::check::model::{CallFact, Callee, Fact, Meaning};
use crate::check::types::GlobalId;
use crate::host_fn::HostValue;
use crate::span::SourceSpan;

/// The storage of the machine in one evaluation.
#[derive(Debug, Default)]
pub(crate) struct Machine<'k> {
    /// The windows of the frames, which overlap where a caller keeps nothing.
    cells: Vec<i64>,
    /// Which of the cells are unknown. Only a validation writes it.
    unknown: Vec<bool>,
    /// The values that take more than a cell. Each frame has as many as its
    /// code says, so that what it held is released with it.
    vals: Vec<Val>,
    /// The first value of each caller whose callee has values.
    callers: Vec<usize>,
    /// The texts that are being written, innermost last.
    texts: Vec<String>,
    /// The maps that are being built, innermost last.
    maps: Vec<BTreeMap<Key, Val>>,
    /// The converted arguments of host calls, innermost last.
    hosted: Vec<HostValue>,
    /// The environments of the code that keeps one, innermost last.
    envs: Vec<Env>,
    /// The first cell that no frame uses.
    top: usize,
    /// The calls that wait for the frame that runs, innermost last. They belong
    /// to one run, so [`Machine::swap`] leaves them.
    frames: Vec<Frame<'k>>,
    /// The step at which the clock is read next, for a call with a deadline.
    clock: u64,
}

/// A frame that waits for the result of its call.
#[derive(Debug, Clone, Copy)]
struct Frame<'k> {
    code: &'k Code,
    /// The index of the [`code::Op::Call`].
    pc: usize,
    base: usize,
    /// The nesting around the frame.
    nest: u32,
    /// The register of the frame that receives the result.
    dst: Reg,
}

// None of these is part of the loop of the machine, which gets slower for
// numbers when it copies and drops values itself.
impl Machine<'_> {
    /// Exchanges the storage with the one of `other`. While a run has it, the
    /// evaluation has the empty one, and lending it to a run inside puts it
    /// back.
    fn swap(&mut self, other: &mut Machine<'_>) {
        std::mem::swap(&mut self.cells, &mut other.cells);
        std::mem::swap(&mut self.unknown, &mut other.unknown);
        std::mem::swap(&mut self.vals, &mut other.vals);
        std::mem::swap(&mut self.callers, &mut other.callers);
        std::mem::swap(&mut self.texts, &mut other.texts);
        std::mem::swap(&mut self.maps, &mut other.maps);
        std::mem::swap(&mut self.hosted, &mut other.hosted);
        std::mem::swap(&mut self.envs, &mut other.envs);
        std::mem::swap(&mut self.clock, &mut other.clock);
    }

    /// Drops this many of the innermost that are open.
    fn forget(&mut self, open: Open, count: u32) {
        let kept = |len: usize| len.saturating_sub(count as usize);
        match open {
            Open::Texts => self.texts.truncate(kept(self.texts.len())),
            Open::Maps => self.maps.truncate(kept(self.maps.len())),
            Open::Hosted => self.hosted.truncate(kept(self.hosted.len())),
            Open::Envs => self.envs.truncate(kept(self.envs.len())),
        }
    }

    /// Writes a value to the register `dst` of the frame whose windows start
    /// at `base` and `vals`. Returns `None` when it is of another kind.
    fn put(
        &mut self,
        (base, vals): (usize, usize),
        dst: Register,
        kind: Kind,
        value: Val,
    ) -> Option<()> {
        if kind == Kind::Val {
            *self.vals.get_mut(vals + dst as usize)? = value;
            return Some(());
        }
        let cell = base + dst as usize;
        if matches!(value, Val::Unknown) {
            if self.unknown.len() <= cell {
                self.unknown.resize(cell + 1, false);
            }
            self.unknown[cell] = true;
            return Some(());
        }
        // A cell past the marks is known.
        if let Some(mark) = self.unknown.get_mut(cell) {
            *mark = false;
        }
        let value = kind.cell(&value)?;
        // The window of a call in the loop does not reach past the first
        // registers.
        if self.cells.len() <= cell {
            self.cells.resize(cell + 1, 0);
        }
        self.cells[cell] = value;
        Some(())
    }

    /// Makes a frame of `len` values from the value `first` on, for a caller
    /// whose values start at `caller`.
    #[inline(never)]
    fn enter(&mut self, first: usize, len: usize, caller: usize) {
        self.callers.push(caller);
        self.vals.resize_with(first + len, || Val::None);
    }

    /// Moves a value out of its register.
    #[inline(never)]
    fn take(&mut self, from: usize) -> Val {
        self.vals
            .get_mut(from)
            .map_or(Val::None, |value| std::mem::replace(value, Val::None))
    }

    /// Releases the values from `first` on, those of a frame that returns to
    /// `caller`. Returns where the values of the caller start.
    #[inline(never)]
    fn release(&mut self, first: usize, caller: &Code) -> usize {
        let vals = self.callers.pop().unwrap_or(first);
        self.vals.truncate(first);
        self.vals.resize_with(vals + caller.vals, || Val::None);
        vals
    }

    /// Does what [`Machine::release`] does, and moves the value `from` to the
    /// register that the caller wants it in.
    #[inline(never)]
    fn give_back(&mut self, first: usize, caller: &Frame<'_>, from: usize) -> usize {
        let value = self.take(from);
        let vals = self.release(first, caller.code);
        if let Some(slot) = self.vals.get_mut(vals + usize::from(caller.dst)) {
            *slot = value;
        }
        vals
    }
}

/// Returns whether `e` is one literal or name, whose value is there without
/// an instruction. Starting the machine for one costs more than the value.
fn is_leaf(e: Expr<'_>) -> bool {
    match e {
        Expr::Literal(_) | Expr::Name(_) | Expr::Symbol(_) => true,
        Expr::Str(string) => string.syntax().children().next().is_none(),
        _ => false,
    }
}

/// Returns whether `e` is a literal of values, which a statement outside a
/// loop builds from its parts.
fn is_literal(e: Expr<'_>) -> bool {
    matches!(e, Expr::List(_) | Expr::Map(_) | Expr::StructLit(_))
}

/// Returns whether the walk evaluates `e` when it is alone or the value of a
/// statement.
#[cfg(test)]
pub(super) fn is_walked(e: Expr<'_>) -> bool {
    is_leaf(e) || is_literal(e)
}

/// Returns the values that `code` reads from the environment. One that is
/// evaluated for each read has none.
fn inputs<'v>(code: &'v Code, env: &'v Env) -> impl Iterator<Item = Option<&'v Val>> {
    let ids = code.inputs.iter();
    ids.map(|(id, _)| match lookup(env, *id) {
        Some(Slot::Ready(value)) => Some(value),
        _ => None,
    })
}

/// Returns the next register that can hold an input, and advances `next`.
fn inhabited<'r, T>(registers: &'r mut [T], first: usize, next: &mut usize) -> Option<&'r mut T> {
    if *next == PASSAGE {
        *next = WINDOW;
    }
    *next += 1;
    registers.get_mut(first + *next - 1)
}

impl<'c> Eval<'c> {
    /// Evaluates an expression that can run again, like [`Eval::expr`].
    pub(crate) fn unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        if is_leaf(e) {
            return self.expr(cx, e);
        }
        match self.compiled(cx, e) {
            Some(result) => result,
            None => self.expr(cx, e),
        }
    }

    /// Evaluates a part of a statement that is short and often alone, such as
    /// one in a key, like [`Eval::expr`]. A loop needs its code again, which
    /// is kept until the outermost one ends. Keeping the code of each for good
    /// took up to 5 MB.
    pub(crate) fn passing_unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        if is_leaf(e) || self.loops == 0 || self.forced == Some(false) {
            return self.statement_unit(cx, e);
        }
        let key = (cx.unit, e.syntax().index());
        let found = self.looped.binary_search_by_key(&key, |looped| looped.0);
        let code = match found {
            Ok(index) => Rc::clone(&self.looped[index].1),
            Err(index) => {
                let compile =
                    |eval: &mut Self, code: &mut Code| compile(eval, cx, e, &Inputs::Free, code);
                match self.spared(compile, |code| Rc::new(code.clone())) {
                    Ok(code) => {
                        self.looped.insert(index, (key, Rc::clone(&code)));
                        code
                    }
                    Err(why) => return self.refused(cx, e, why),
                }
            }
        };
        self.start(&code, inputs(&code, &cx.env), cx)
    }

    /// Runs the code of an expression, if it has some.
    fn compiled(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> Option<R<Val>> {
        match self.code(cx, e) {
            Ok(code) => {
                let code = code?;
                Some(self.start(code, inputs(code, &cx.env), cx))
            }
            Err(why) => Some(self.refused(cx, e, why)),
        }
    }

    /// Runs the call `e` of a built-in, which the walk has just entered, when
    /// it loops over a `range`, or over what `map` and `filter` make of one.
    /// A walk of the call around it would walk the callback for each element.
    pub(crate) fn loop_unit(
        &mut self,
        cx: &Cx<'_>,
        e: Expr<'c>,
        fact: &CallFact,
    ) -> Option<R<Val>> {
        let mut from = fact;
        while from.callee != Callee::Builtin(Builtin::Range) {
            let Callee::Builtin(
                Builtin::Fold | Builtin::Any | Builtin::All | Builtin::Map | Builtin::Filter,
            ) = from.callee
            else {
                return None;
            };
            let Fact::Expr(list) = self.fact(cx.unit, from.args.first().copied().flatten()?) else {
                return None;
            };
            let Meaning::Call(list) = &list.meaning else {
                return None;
            };
            from = list;
        }
        if std::ptr::eq(from, fact) {
            return None;
        }
        // The code counts the call itself again.
        self.steps -= 1;
        self.nesting -= 1;
        let result = self.compiled(cx, e);
        self.steps += u64::from(result.is_none());
        self.nesting += 1;
        result
    }

    /// Evaluates an expression that runs again only when a loop around its
    /// statement does, like [`Eval::expr`].
    pub(crate) fn statement_unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        // The parts of a literal are units of their own. Code for the whole of
        // a large one took up to 14 MB, and as much time as its value.
        if is_leaf(e) || (is_literal(e) && self.loops == 0) {
            return self.expr(cx, e);
        }
        self.compound(cx, e)
    }

    /// Does what [`Eval::statement_unit`] does for an expression with parts.
    /// The frame that the compiler needs is not set up for each literal.
    #[inline(never)]
    fn compound(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        if self.loops != 0 {
            return self.unit(cx, e);
        }
        if self.forced == Some(false) {
            return self.expr(cx, e);
        }
        let mut code = self.spare.take().unwrap_or_default();
        let result = match compile(self, cx, e, &Inputs::Free, &mut code) {
            Ok(()) => self.start(&code, inputs(&code, &cx.env), cx),
            Err(why) => self.refused(cx, e, why),
        };
        self.spare = code.is_small().then_some(code);
        result
    }

    /// Returns what the unit `e` gives, which has no code: the value of one that
    /// reads an opaque field, and otherwise a stop.
    fn refused(&mut self, cx: &Cx<'_>, e: Expr<'c>, why: Refusal) -> R<Val> {
        let at = cx.at(e.syntax().span());
        if let Fact::Unchecked(read) = self.fact(cx.unit, e.syntax().index()) {
            self.step(at)?;
            self.enter(at)?;
            self.leave();
            return self.unchecked(read);
        }
        Err(self.uncompiled(why, at))
    }

    /// Returns the stop for a unit at `at` that has no code.
    fn uncompiled(&self, why: Refusal, at: SourceSpan) -> Stop {
        let Some(broken) = why.broken() else {
            return self.cancelled(at);
        };
        #[cfg(test)]
        crate::work::note_refusal();
        self.bug(at.file, at.span, broken)
    }

    /// Runs the body of the function `g` with `args`, and returns its result
    /// and the place of the body. Returns `None` when it has to be walked.
    pub(crate) fn function_unit(
        &mut self,
        g: GlobalId,
        args: &[Val],
    ) -> Option<(R<Val>, SourceSpan)> {
        let checked = self.c;
        let cell = self.cells().function(g, checked.globals.len())?;
        let global = &checked.globals[g.index()];
        let found = self.found(cell, |eval, code| {
            let GlobalKind::Fn(sig) = &global.kind else {
                return Err(Refusal::NoFacts);
            };
            let (cx, body) = eval.function_body(g).map_err(|_| Refusal::Incomplete)?;
            compile(eval, &cx, body, &Inputs::Function(sig), code)
        });
        let code = match found {
            Ok(code) => code?,
            Err(why) => {
                let (file, span) = (global.file, global.span);
                let body = self.function_body(g);
                let at = body.map_or(SourceSpan { file, span }, |(cx, body)| {
                    cx.at(body.syntax().span())
                });
                return Some((Err(self.uncompiled(why, at)), at));
            }
        };
        let at = SourceSpan {
            file: code.file,
            span: code.span,
        };
        let cx = Cx {
            unit: code.unit,
            file: code.file,
            env: Env::default(),
            frames: &[],
        };
        Some((self.start(code, args.iter().map(Some), &cx), at))
    }

    /// Returns the cells of the evaluation or of the validation that runs.
    fn cells(&self) -> &'c Cells {
        match self.validation {
            Some(_) => &self.c.validated,
            None => &self.c.cells,
        }
    }

    /// Returns the code of the unit `e`, compiling it when it has none. Returns
    /// `None` when the unit has to be walked.
    fn code(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> Result<Option<&'c Code>, Refusal> {
        let checked = self.c;
        let node = (e.syntax().index(), e.syntax().tree().node_count());
        let cell = self
            .cells()
            .node((cx.unit.index(), checked.units.len()), node);
        let Some(cell) = cell else {
            return Err(Refusal::NoFacts);
        };
        self.found(cell, |eval, code| compile(eval, cx, e, &Inputs::Free, code))
    }

    /// Returns the code of `cell`, for which `compile` is called when it has
    /// none yet.
    fn found(
        &mut self,
        cell: &'c Cell,
        compile: impl FnOnce(&mut Self, &mut Code) -> Result<(), Refusal>,
    ) -> Result<Option<&'c Code>, Refusal> {
        if self.forced == Some(false) {
            return Ok(None);
        }
        if let Some(code) = cell.find() {
            return Ok(Some(code));
        }
        self.spared(compile, |code| cell.publish(code))
    }

    /// Lets `compile` write to the storage that all units share, and returns
    /// what `keep` makes of the code.
    fn spared<T>(
        &mut self,
        compile: impl FnOnce(&mut Self, &mut Code) -> Result<(), Refusal>,
        keep: impl FnOnce(&Code) -> T,
    ) -> Result<T, Refusal> {
        let mut code = self.spare.take().unwrap_or_default();
        let result = compile(self, &mut code);
        let kept = result.map(|()| keep(&code));
        self.spare = Some(code);
        kept
    }

    /// Runs `code` with `inputs` in its first registers.
    fn start<'v>(
        &mut self,
        code: &Code,
        inputs: impl Iterator<Item = Option<&'v Val>>,
        around: &Cx<'_>,
    ) -> R<Val> {
        let mut machine = Machine::default();
        self.machine.swap(&mut machine);
        let base = self.machine.top;
        if machine.cells.len() < base + code.cells {
            machine.cells.resize(base + code.cells, 0);
        }
        let vals = machine.vals.len();
        machine.vals.resize_with(vals + code.vals, || Val::None);
        let mut inputs = inputs;
        let (mut cell, mut free) = (0, 0);
        let loaded = code.inputs.iter().all(|(_, kind)| {
            let Some(value) = inputs.next().flatten() else {
                return false;
            };
            match kind {
                Kind::Val => {
                    let slot = inhabited(&mut machine.vals, vals, &mut free);
                    slot.map(|slot| *slot = value.clone())
                }
                kind if code.unsure.is_some() => {
                    let _ = inhabited(&mut machine.cells, base, &mut cell);
                    let reg = Register::try_from(cell - 1).ok();
                    reg.and_then(|reg| machine.put((base, vals), reg, *kind, value.clone()))
                }
                kind => {
                    let slot = inhabited(&mut machine.cells, base, &mut cell);
                    kind.cell(value).zip(slot).map(|(cell, slot)| *slot = cell)
                }
            }
            .is_some()
        });
        #[cfg(test)]
        crate::work::note_run(loaded);
        let result = match loaded {
            true => grow(|| self.run_code(&mut machine, code, (base, vals), around)),
            false => {
                let broken = "an input of a unit has another type";
                Err(self.bug(code.file, code.span, broken))
            }
        };
        machine.vals.truncate(vals);
        self.machine.swap(&mut machine);
        self.machine.top = base;
        result
    }
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
