//! A register machine for expressions.
//!
//! A unit is one expression in one checked role, such as the body of a
//! function. [`compile`] turns a unit into instructions for registers without
//! tags, because the checker knows the type of every expression, and [`run`]
//! runs them.
//!
//! Every unit is compiled at its first run. Code that can run again, such as
//! that of a function, is kept for all evaluations of a program. The code of a
//! statement outside a loop runs once in an evaluation and is not kept, so it
//! takes no memory. [`Eval::direct`] gives the value of a unit that is one
//! literal or name, which costs less than starting the machine, and builds a
//! literal that such a statement writes, whose parts are units of their own.
//!
//! In a validation a value can be unknown, so it has code of its own, which
//! says where an unknown value leads. [`unknown`] and one more form of the loop
//! run that code, and an evaluation carries none of it.
//!
//! An evaluation charges a step for each expression it enters, in the order in
//! which the program writes them, and a limit, a token or a deadline can stop it
//! at any of them. The machine has code of its own for what is frequent and
//! small: numbers, jumps, loops, calls, the pieces of lists and texts, and reads
//! of fields and elements. It counts the steps of a run of expressions at once,
//! and [`run`] says how it stays exact when one of them stops the evaluation.
//! [`Op::Run`](code::Op::Run) does everything else that charges or builds.
//!
//! The tests compare programs with recorded results, also under limits that
//! strike on the way.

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
use super::{Eval, R, Stop, Tables, grow};
use crate::ast::Expr;
use crate::check::decls::FnSig;
use crate::check::model::Fact;
use crate::check::types::GlobalId;
use crate::host_fn::HostValue;
use crate::span::SourceSpan;

/// The storage of the machine in one evaluation.
#[derive(Debug, Default)]
pub(crate) struct Machine {
    /// The windows of the frames, which overlap where a caller keeps nothing.
    cells: Vec<i64>,
    /// Which of the cells are unknown. Only a validation writes it.
    unknown: Vec<bool>,
    /// The values that take more than a cell. Each frame has as many as its
    /// code says, so that what it held is released with it.
    vals: Vec<Val>,
    /// The first value of each caller whose callee has values.
    callers: Vec<usize>,
    /// What is open, once a run opened something.
    side: Option<Box<Side>>,
    /// The first cell that no frame uses.
    top: usize,
    /// The step at which the clock is read next, for a call with a deadline.
    clock: u64,
}

/// The parts of values that are being built. Few runs need them, so each
/// evaluation of a call moves one pointer in place of their lists.
#[derive(Debug, Default)]
struct Side {
    /// The texts that are being written, innermost last.
    texts: Vec<String>,
    /// The maps that are being built, innermost last.
    maps: Vec<BTreeMap<Key, Val>>,
    /// The converted arguments of host calls, innermost last.
    hosted: Vec<HostValue>,
    /// The environments of the code that keeps one, innermost last.
    envs: Vec<Env>,
}

impl Side {
    /// Drops what was opened after the first `kept` of each kind.
    fn truncate(&mut self, [texts, maps, hosted, envs]: [usize; 4]) {
        self.texts.truncate(texts);
        self.maps.truncate(maps);
        self.hosted.truncate(hosted);
        self.envs.truncate(envs);
    }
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

thread_local! {
    /// The empty tables of the last call that ended on this thread.
    static SPARE: std::cell::Cell<Option<Box<Tables>>> = const { std::cell::Cell::new(None) };
}

/// The most entries of a list that a thread keeps for its next call.
const KEPT: usize = 1024;

/// Returns empty tables for a call, with the storage of the last one, so that a
/// short call does not spend its time on allocating it.
pub(crate) fn spare() -> Box<Tables> {
    let spare = SPARE.try_with(std::cell::Cell::take);
    spare.ok().flatten().unwrap_or_default()
}

/// Empties the tables and keeps them for the next call of this thread, unless
/// their storage grew large. The cells keep their numbers, because the code of
/// a frame writes each of its cells before it reads it.
pub(crate) fn keep(mut tables: Box<Tables>) {
    if !tables.are_empty() {
        *tables = Tables {
            machine: std::mem::take(&mut tables.machine),
            calls: std::mem::take(&mut tables.calls),
            args: std::mem::take(&mut tables.args),
            ..Tables::default()
        };
    }
    tables.calls.clear();
    let Machine {
        cells,
        unknown,
        vals,
        callers,
        side,
        top,
        clock,
    } = &mut tables.machine;
    unknown.clear();
    vals.clear();
    callers.clear();
    if let Some(side) = side {
        side.truncate([0; 4]);
    }
    (*top, *clock) = (0, 0);
    let largest = cells.capacity().max(vals.capacity());
    if largest.max(callers.capacity()) <= KEPT {
        // A thread that ends has no next call.
        let _ = SPARE.try_with(|spare| spare.set(Some(tables)));
    }
}

// None of these is part of the loop of the machine, which gets slower for
// numbers when it copies and drops values itself.
impl Machine {
    /// Exchanges the storage with the one of `other`. While a run has it, the
    /// evaluation has the empty one, and lending it to a run inside puts it
    /// back.
    fn swap(&mut self, other: &mut Machine) {
        std::mem::swap(&mut self.cells, &mut other.cells);
        std::mem::swap(&mut self.unknown, &mut other.unknown);
        std::mem::swap(&mut self.vals, &mut other.vals);
        std::mem::swap(&mut self.callers, &mut other.callers);
        std::mem::swap(&mut self.side, &mut other.side);
        std::mem::swap(&mut self.clock, &mut other.clock);
    }

    /// Drops this many of the innermost that are open.
    fn forget(&mut self, open: Open, count: u32) {
        let kept = |len: usize| len.saturating_sub(count as usize);
        let Some(side) = &mut self.side else {
            return;
        };
        match open {
            Open::Texts => side.texts.truncate(kept(side.texts.len())),
            Open::Maps => side.maps.truncate(kept(side.maps.len())),
            Open::Hosted => side.hosted.truncate(kept(side.hosted.len())),
            Open::Envs => side.envs.truncate(kept(side.envs.len())),
        }
    }

    /// Returns what is open.
    fn side(&mut self) -> &mut Side {
        self.side.get_or_insert_default()
    }

    /// Returns how much of each kind is open.
    fn opened(&self) -> [usize; 4] {
        self.side.as_ref().map_or([0; 4], |side| {
            [
                side.texts.len(),
                side.maps.len(),
                side.hosted.len(),
                side.envs.len(),
            ]
        })
    }

    /// Writes a value to the register `dst` of the frame whose windows start
    /// at `base` and `vals`. Returns `None` when it is of another kind.
    #[inline(always)]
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
        let unknown = matches!(value, Val::Unknown);
        if unknown || !self.unknown.is_empty() {
            self.mark(cell, unknown);
        }
        if unknown {
            return Some(());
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

    /// Notes whether a cell is unknown. One past the marks is known.
    #[cold]
    fn mark(&mut self, cell: usize, unknown: bool) {
        if unknown && self.unknown.len() <= cell {
            self.unknown.resize(cell + 1, false);
        }
        if let Some(mark) = self.unknown.get_mut(cell) {
            *mark = unknown;
        }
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
    /// Evaluates an expression that can run again, whose code is kept.
    pub(crate) fn unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        if is_leaf(e) {
            return self.direct(cx, e);
        }
        match self.code(cx, e) {
            Ok(code) => self.start(code, inputs(code, &cx.env), cx),
            Err(why) => self.refused(cx, e, why),
        }
    }

    /// Evaluates a part of a statement that is short and often alone, such as
    /// one in a key. A loop needs its code again, which is kept until the
    /// outermost one ends. Keeping the code of each for good took up to 5 MB.
    pub(crate) fn passing_unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        if is_leaf(e) || self.loops == 0 {
            return self.statement_unit(cx, e);
        }
        let key = (cx.unit, e.syntax().index());
        let found = self
            .tables
            .looped
            .binary_search_by_key(&key, |looped| looped.0);
        let code = match found {
            Ok(index) => Rc::clone(&self.tables.looped[index].1),
            Err(index) => {
                let compile =
                    |eval: &mut Self, code: &mut Code| compile(eval, cx, e, &Inputs::Free, code);
                match self.spared(compile, |code| Rc::new(code.clone())) {
                    Ok(code) => {
                        self.tables.looped.insert(index, (key, Rc::clone(&code)));
                        code
                    }
                    Err(why) => return self.refused(cx, e, why),
                }
            }
        };
        self.start(&code, inputs(&code, &cx.env), cx)
    }

    /// Evaluates an expression that runs again only when a loop around its
    /// statement does.
    pub(crate) fn statement_unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        // The parts of a literal are units of their own. Code for the whole of
        // a large one took up to 14 MB, and as much time as its value.
        if is_leaf(e) || (is_literal(e) && self.loops == 0) {
            return self.direct(cx, e);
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
        self.bug(at.file, at.span, broken)
    }

    /// Runs the body of the function `g` with `args`, and returns its result
    /// and the place of the body.
    pub(crate) fn function_unit(
        &mut self,
        g: GlobalId,
        sig: &'c FnSig,
        args: &[Val],
    ) -> (R<Val>, SourceSpan) {
        let globals = &self.c.globals;
        let cell = self.cells().function(g, globals.len());
        let found = cell.ok_or(Refusal::NoFacts).and_then(|cell| {
            self.found(cell, |eval, code| {
                let (cx, body) = eval.function_body(g).map_err(|_| Refusal::Incomplete)?;
                compile(eval, &cx, body, &Inputs::Function(sig), code)
            })
        });
        let code = match found {
            Ok(code) => code,
            Err(why) => {
                let (file, span) = (globals[g.index()].file, globals[g.index()].span);
                let body = self.function_body(g);
                let at = body.map_or(SourceSpan { file, span }, |(cx, body)| {
                    cx.at(body.syntax().span())
                });
                return (Err(self.uncompiled(why, at)), at);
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
        (self.start(code, args.iter().map(Some), &cx), at)
    }

    /// Returns the cells of the evaluation or of the validation that runs.
    fn cells(&self) -> &'c Cells {
        match self.validation {
            Some(_) => &self.c.validated,
            None => &self.c.cells,
        }
    }

    /// Returns the code of the unit `e`, compiling it when it has none.
    fn code(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> Result<&'c Code, Refusal> {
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
    ) -> Result<&'c Code, Refusal> {
        if let Some(code) = cell.find() {
            return Ok(code);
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
        let mut machine = std::mem::take(&mut self.tables.machine);
        let base = machine.top;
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
        crate::work::note_run();
        let result = match loaded {
            true => grow(|| self.run_code(&mut machine, code, (base, vals), around)),
            false => {
                let broken = "an input of a unit has another type";
                Err(self.bug(code.file, code.span, broken))
            }
        };
        machine.vals.truncate(vals);
        self.tables.machine.swap(&mut machine);
        self.tables.machine.top = base;
        result
    }
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
