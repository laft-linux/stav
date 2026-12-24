//! A register machine for the expressions that run more than once.
//!
//! A unit is one expression in one checked role, such as the body of a
//! function. [`compile`] turns a unit into instructions for registers without
//! tags, because the checker knows the type of every expression, and [`run`]
//! runs them. A unit that the machine cannot run is walked as a whole by
//! [`Eval::expr`], and so is every expression of a validation.
//!
//! Nothing but time tells the two apart. The machine charges the same steps
//! at the same places, stops where the walk stops, and gives the same
//! diagnostics. It counts the steps of a run of expressions at once, and
//! [`run`] says how it stays exact when one of them stops the evaluation.
//!
//! Most expressions of a configuration run once, and compiling one takes
//! longer than walking it. So a unit is walked at its first run and compiled
//! at its second one, over all evaluations of a program. A loop over a `range`
//! is compiled at its first run.

mod code;
mod compile;
mod run;

pub(crate) use self::code::Cells;
pub(super) use self::run::divide;

use self::code::{Cell, Code, Found, WINDOW};
use self::compile::{Inputs, Refusal, compile};
use super::env::{Slot, lookup};
use super::expr::Cx;
use super::val::Val;
use super::{Eval, R, grow};
use crate::ast::Expr;
use crate::check::builtins::Builtin;
use crate::check::decls::GlobalKind;
use crate::check::model::{CallFact, Callee, Fact, Meaning};
use crate::check::types::GlobalId;
use crate::span::SourceSpan;

/// The storage of the machine in one evaluation.
#[derive(Debug, Default)]
pub(crate) struct Machine<'c> {
    /// The windows of the frames, which overlap where a caller keeps nothing.
    cells: Vec<i64>,
    /// The first cell that no frame uses.
    top: usize,
    /// The calls that wait for the frame that runs, innermost last.
    frames: Vec<Frame<'c>>,
    /// The step at which the clock is read next, for a call with a deadline.
    clock: u64,
}

/// A frame that waits for the result of its call.
#[derive(Debug, Clone, Copy)]
struct Frame<'c> {
    code: &'c Code,
    /// The index of the [`code::Op::Call`].
    pc: usize,
    base: usize,
    /// The nesting around the frame.
    nest: u32,
    /// The register of the frame that receives the result.
    dst: code::Reg,
}

impl<'c> Eval<'c> {
    /// Evaluates an expression that can run again, like [`Eval::expr`].
    pub(crate) fn unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        match self.compiled(cx, e, self.forced) {
            Some(result) => result,
            None => self.expr(cx, e),
        }
    }

    /// Runs the code of an expression, if it has some.
    fn compiled(&mut self, cx: &Cx<'_>, e: Expr<'c>, forced: Option<bool>) -> Option<R<Val>> {
        let code = self.code(cx, e, forced)?;
        let inputs = |code: &'c Code| {
            code.inputs
                .iter()
                .map(|(id, _)| match lookup(&cx.env, *id) {
                    Some(Slot::Ready(value)) => Some(value),
                    _ => None,
                })
        };
        self.start(code, inputs(code), cx.frames)
    }

    /// Runs the call `e` of a built-in, which the walk has just entered, when
    /// it loops over a `range`. Its callback runs many times, so the code pays
    /// at the first run.
    pub(crate) fn loop_unit(
        &mut self,
        cx: &Cx<'_>,
        e: Expr<'c>,
        fact: &CallFact,
    ) -> Option<R<Val>> {
        let Callee::Builtin(Builtin::Fold | Builtin::Any | Builtin::All) = fact.callee else {
            return None;
        };
        let list = fact.args.first().copied().flatten()?;
        let Fact::Expr(list) = self.fact(cx.unit, list) else {
            return None;
        };
        let Meaning::Call(list) = &list.meaning else {
            return None;
        };
        if list.callee != Callee::Builtin(Builtin::Range) {
            return None;
        }
        // The code counts the call itself again.
        self.steps -= 1;
        self.nesting -= 1;
        let result = self.compiled(cx, e, Some(self.forced.unwrap_or(true)));
        self.steps += u64::from(result.is_none());
        self.nesting += 1;
        result
    }

    /// Evaluates an expression that runs again only when a loop around its
    /// statement does, like [`Eval::expr`].
    pub(crate) fn statement_unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        if self.loops == 0 && self.forced.is_none() {
            return self.expr(cx, e);
        }
        self.unit(cx, e)
    }

    /// Runs the body of the function `g` with `args`, and returns its result
    /// and the place of the body. Returns `None` when it has to be walked.
    pub(crate) fn function_unit(
        &mut self,
        g: GlobalId,
        args: &[Val],
    ) -> Option<(R<Val>, SourceSpan)> {
        if self.validation.is_some() {
            return None;
        }
        let checked = self.c;
        let cell = checked.cells.function(g, checked.globals.len())?;
        let code = self.found(cell, self.forced, |eval| {
            let GlobalKind::Fn(sig) = &checked.globals[g.index()].kind else {
                return Err(Refusal::Unsupported);
            };
            let (cx, body) = eval.function_body(g).map_err(|_| Refusal::Unsupported)?;
            compile(eval, &cx, body, &Inputs::Function(sig))
        })?;
        let at = SourceSpan {
            file: code.file,
            span: code.span,
        };
        Some((self.start(code, args.iter().map(Some), &[])?, at))
    }

    /// Returns the code of the unit `e`, compiling it when that pays.
    fn code(&mut self, cx: &Cx<'_>, e: Expr<'c>, forced: Option<bool>) -> Option<&'c Code> {
        if self.validation.is_some() {
            return None;
        }
        let checked = self.c;
        let node = (e.syntax().index(), e.syntax().tree().node_count());
        let cell = checked
            .cells
            .node((cx.unit.index(), checked.units.len()), node)?;
        self.found(cell, forced, |eval| compile(eval, cx, e, &Inputs::Free))
    }

    /// Returns the code of `cell`, for which `compile` is called when that
    /// pays.
    fn found(
        &mut self,
        cell: &'c Cell,
        forced: Option<bool>,
        compile: impl FnOnce(&mut Self) -> Result<Code, Refusal>,
    ) -> Option<&'c Code> {
        match cell.find(forced) {
            Found::Code(code) => Some(code),
            Found::Walk => None,
            Found::Compile => match compile(self) {
                Ok(code) => cell.publish(Some(code)),
                Err(Refusal::Unsupported) => cell.publish(None),
                Err(Refusal::Cancelled) => None,
            },
        }
    }

    /// Runs `code` with `inputs` in its first registers. Returns `None`
    /// without having done anything when one of them does not fit its
    /// register, such as a binding that is evaluated for each read.
    fn start<'v>(
        &mut self,
        code: &'c Code,
        inputs: impl Iterator<Item = Option<&'v Val>>,
        around: &[super::merge::Frame],
    ) -> Option<R<Val>> {
        let mut machine = std::mem::take(&mut self.machine);
        let base = machine.top;
        if machine.cells.len() < base + WINDOW {
            machine.cells.resize(base + WINDOW, 0);
        }
        let mut cells = machine.cells.iter_mut().skip(base);
        let mut inputs = inputs;
        let loaded = code.inputs.iter().all(|(_, kind)| {
            let (value, cell) = (inputs.next().flatten(), cells.next());
            let (Some(kind), Some(cell)) = (kind, cell) else {
                return true;
            };
            match value.and_then(|value| kind.cell(value)) {
                Some(value) => {
                    *cell = value;
                    true
                }
                None => false,
            }
        });
        #[cfg(test)]
        crate::work::note_run(loaded);
        let result = loaded.then(|| grow(|| self.run_code(&mut machine, code, base, around)));
        machine.top = base;
        self.machine = machine;
        Some(result?.map(|cell| code.result.value(cell)))
    }
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
