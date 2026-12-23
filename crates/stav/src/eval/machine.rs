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
//! at its second one, over all evaluations of a program.

mod code;
mod compile;
mod run;

pub(crate) use self::code::Cells;
pub(super) use self::run::divide;

use self::code::{Code, Found, WINDOW};
use self::compile::{Inputs, Refusal, compile};
use super::env::{Slot, lookup};
use super::expr::Cx;
use super::val::Val;
use super::{Eval, R, grow};
use crate::ast::Expr;
use crate::check::model::LocalId;

/// The storage of the machine in one evaluation.
#[derive(Debug, Default)]
pub(crate) struct Machine {
    /// The windows of the frames, which overlap where a caller keeps nothing.
    cells: Vec<i64>,
    /// The first cell that no frame uses.
    top: usize,
    /// The step at which the clock is read next, for a call with a deadline.
    clock: u64,
}

impl<'c> Eval<'c> {
    /// Evaluates an expression that can run again, like [`Eval::expr`].
    pub(crate) fn unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        let code = self.code(cx, e, &Inputs::Free);
        let inputs = |code: &'c Code| {
            code.inputs
                .iter()
                .map(|(id, _)| match lookup(&cx.env, *id) {
                    Some(Slot::Ready(value)) => Some(value),
                    _ => None,
                })
        };
        match code.and_then(|code| self.start(code, inputs(code))) {
            Some(result) => result,
            None => self.expr(cx, e),
        }
    }

    /// Evaluates an expression that runs again only when a loop around its
    /// statement does, like [`Eval::expr`].
    pub(crate) fn statement_unit(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        if self.loops == 0 && self.forced.is_none() {
            return self.expr(cx, e);
        }
        self.unit(cx, e)
    }

    /// Runs the body `e` of a function with `args` for the locals `params`.
    /// Returns `None` when the body has to be walked.
    pub(crate) fn function_unit(
        &mut self,
        cx: &Cx<'_>,
        e: Expr<'c>,
        params: &[LocalId],
        args: &[Val],
    ) -> Option<R<Val>> {
        let code = self.code(cx, e, &Inputs::Params(params))?;
        self.start(code, args.iter().map(Some))
    }

    /// Returns the code of the unit `e`, compiling it when that pays.
    fn code(&mut self, cx: &Cx<'_>, e: Expr<'c>, inputs: &Inputs<'_>) -> Option<&'c Code> {
        if self.validation.is_some() {
            return None;
        }
        let checked = self.c;
        let node = (e.syntax().index(), e.syntax().tree().node_count());
        let cell = checked
            .cells
            .node((cx.unit.index(), checked.units.len()), node)?;
        match cell.find(self.forced) {
            Found::Code(code) => Some(code),
            Found::Walk => None,
            Found::Compile => match compile(self, cx, e, inputs) {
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
        let result = loaded.then(|| grow(|| self.run_code(&mut machine, code, base)));
        machine.top = base;
        self.machine = machine;
        Some(result?.map(|cell| code.result.value(cell)))
    }
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
