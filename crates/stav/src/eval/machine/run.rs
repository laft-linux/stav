//! The loop of the machine, and everything that stops it.

use std::sync::atomic::{AtomicBool, Ordering};

use super::super::val::Val;
use super::super::{Eval, R, Stop};
use super::Machine;
use super::code::{Code, NO_BLOCK, Op, Test, WINDOW, cell_float, float_cell};
use crate::ast::BinaryOp;
use crate::span::{SourceSpan, Span};

/// How many steps pass between two looks at the clock. Reading it for every
/// block takes several times as long as the work of a short loop.
const CLOCK_STEPS: u64 = 4096;

/// The flag of a call that nobody can cancel.
static NEVER: AtomicBool = AtomicBool::new(false);

/// Where a run is.
struct Place<'c> {
    code: &'c Code,
    /// The next instruction, or the one that stopped the loop.
    pc: usize,
    /// The first cell of the window.
    base: usize,
    /// The nesting around the frame.
    nest: u32,
    steps: u64,
    /// The block whose entries are counted one by one, with how many are.
    careful: Option<(u32, u16)>,
}

/// Why the loop stopped.
enum Exit {
    /// The unit has this value.
    Done(i64),
    /// The `Charge` at the place needs a closer look.
    Block,
    /// The next entry of the careful block is past a limit.
    Limit,
    /// The instruction at the place cannot give a result.
    Failed,
}

impl<'c> Eval<'c> {
    /// Runs `code`, whose inputs are in the window at `base`, and returns the
    /// cell of its value.
    pub(super) fn run_code(
        &mut self,
        machine: &mut Machine,
        code: &'c Code,
        base: usize,
    ) -> R<i64> {
        let mut at = Place {
            code,
            pc: 0,
            base,
            nest: self.nesting,
            steps: self.steps,
            careful: None,
        };
        loop {
            let exit = match at.careful {
                None => self.spin::<false>(machine, &mut at),
                Some(_) => self.spin::<true>(machine, &mut at),
            };
            match exit {
                Exit::Done(cell) => {
                    self.steps = at.steps;
                    return Ok(cell);
                }
                Exit::Block => self.open_block(machine, &mut at)?,
                Exit::Limit => return Err(self.past_limit(&at)),
                Exit::Failed => return Err(self.failed(machine, &at)),
            }
        }
    }

    /// Runs instructions until one needs more than registers.
    ///
    /// The careful form counts each entry of a block just before the
    /// instruction that comes after it, so that a limit strikes at the entry
    /// and what comes before the entry happens first.
    fn spin<const CAREFUL: bool>(&self, machine: &mut Machine, at: &mut Place<'c>) -> Exit {
        let cancel = self.cancel.as_deref().unwrap_or(&NEVER);
        let limit = match self.deadline {
            Some(_) => self.limits.steps.min(machine.clock),
            None => self.limits.steps,
        };
        let ops = at.code.ops.as_slice();
        let window = machine.cells.get_mut(at.base..at.base + WINDOW);
        let Some(r) = window.and_then(|w| <&mut [i64; WINDOW]>::try_from(w).ok()) else {
            return Exit::Failed;
        };
        let (mut pc, mut steps) = (at.pc, at.steps);
        macro_rules! r {
            ($reg:expr) => {
                r[usize::from($reg)]
            };
        }
        macro_rules! set {
            ($dst:expr, $value:expr) => {
                match $value {
                    Some(value) => r!($dst) = value,
                    None => break Exit::Failed,
                }
            };
        }
        macro_rules! set_float {
            ($dst:expr, $value:expr) => {{
                let value: f64 = $value;
                if !value.is_finite() {
                    break Exit::Failed;
                }
                r!($dst) = float_cell(value);
            }};
        }
        let exit = loop {
            let Some(&op) = ops.get(pc) else {
                break Exit::Failed;
            };
            if CAREFUL {
                at.pc = pc;
                at.steps = steps;
                if !self.count_entries(at) {
                    return Exit::Limit;
                }
                steps = at.steps;
            }
            match op {
                Op::Charge { steps: n, depth } => {
                    let next = steps.saturating_add(u64::from(n));
                    if CAREFUL
                        || next > limit
                        || at.nest.saturating_add(u32::from(depth)) > self.depth
                        || cancel.load(Ordering::Relaxed)
                    {
                        break Exit::Block;
                    }
                    steps = next;
                }
                Op::Load(dst, k) => r!(dst) = i64::from(k),
                Op::Const(dst, index) => set!(dst, at.code.consts.get(index as usize).copied()),
                Op::Move(dst, a) => r!(dst) = r!(a),
                Op::Add(dst, a, b) => set!(dst, r!(a).checked_add(r!(b))),
                Op::Sub(dst, a, b) => set!(dst, r!(a).checked_sub(r!(b))),
                Op::Mul(dst, a, b) => set!(dst, r!(a).checked_mul(r!(b))),
                Op::Div(dst, a, b) => {
                    set!(dst, divide(r!(a), r!(b), at.code.edition.floors_division()));
                }
                Op::Rem(dst, a, b) => {
                    let by = r!(b);
                    set!(dst, (by != 0).then(|| r!(a).wrapping_rem(by)));
                }
                Op::AddK(dst, a, k) => set!(dst, r!(a).checked_add(i64::from(k))),
                Op::SubK(dst, a, k) => set!(dst, r!(a).checked_sub(i64::from(k))),
                Op::MulK(dst, a, k) => set!(dst, r!(a).checked_mul(i64::from(k))),
                Op::RemK(dst, a, k) => {
                    set!(dst, (k != 0).then(|| r!(a).wrapping_rem(i64::from(k))));
                }
                Op::Neg(dst, a) => set!(dst, r!(a).checked_neg()),
                Op::AddFloat(dst, a, b) => {
                    set_float!(dst, cell_float(r!(a)) + cell_float(r!(b)));
                }
                Op::SubFloat(dst, a, b) => {
                    set_float!(dst, cell_float(r!(a)) - cell_float(r!(b)));
                }
                Op::MulFloat(dst, a, b) => {
                    set_float!(dst, cell_float(r!(a)) * cell_float(r!(b)));
                }
                Op::DivFloat(dst, a, b) => {
                    set_float!(dst, cell_float(r!(a)) / cell_float(r!(b)));
                }
                Op::NegFloat(dst, a) => r!(dst) = float_cell(-cell_float(r!(a))),
                Op::Jump { to } => {
                    pc = to as usize;
                    continue;
                }
                Op::JumpInt { test, a, b, to } => {
                    if holds(test, r!(a).cmp(&r!(b))) {
                        pc = to as usize;
                        continue;
                    }
                }
                Op::JumpFloat { test, a, b, to } => {
                    let order = cell_float(r!(a)).partial_cmp(&cell_float(r!(b)));
                    if holds(test, order.unwrap_or(std::cmp::Ordering::Equal)) {
                        pc = to as usize;
                        continue;
                    }
                }
                Op::JumpLtK { a, k, to } => {
                    if r!(a) < i64::from(k) {
                        pc = to as usize;
                        continue;
                    }
                }
                Op::JumpGeK { a, k, to } => {
                    if r!(a) >= i64::from(k) {
                        pc = to as usize;
                        continue;
                    }
                }
                Op::JumpEqK { a, k, to } => {
                    if r!(a) == i64::from(k) {
                        pc = to as usize;
                        continue;
                    }
                }
                Op::JumpNeK { a, k, to } => {
                    if r!(a) != i64::from(k) {
                        pc = to as usize;
                        continue;
                    }
                }
                Op::Return(a) => break Exit::Done(r!(a)),
            }
            pc += 1;
        };
        at.pc = pc;
        at.steps = steps;
        exit
    }

    /// Counts the entries of the careful block that come before the
    /// instruction at the place. Returns whether they all fit the limits.
    fn count_entries(&self, at: &mut Place<'c>) -> bool {
        let (Some((block, counted)), Some(info)) = (&mut at.careful, at.code.infos.get(at.pc))
        else {
            return true;
        };
        let entries = at.code.block(*block);
        // An instruction of another block comes after the whole of this one.
        let before = match info.block == *block && !matches!(at.code.ops[at.pc], Op::Charge { .. })
        {
            true => usize::from(info.before),
            false => entries.len(),
        };
        while usize::from(*counted) < before {
            let Some(entry) = entries.get(usize::from(*counted)) else {
                break;
            };
            if at.steps >= self.limits.steps
                || at.nest.saturating_add(u32::from(entry.depth)) > self.depth
            {
                return false;
            }
            at.steps += 1;
            *counted += 1;
        }
        true
    }

    /// Counts the block that the `Charge` at the place opens, or lets the
    /// loop count its entries one by one when they do not all fit.
    #[cold]
    #[inline(never)]
    fn open_block(&mut self, machine: &mut Machine, at: &mut Place<'c>) -> R<()> {
        let (Some(&Op::Charge { steps, depth }), Some(info)) =
            (at.code.ops.get(at.pc), at.code.infos.get(at.pc))
        else {
            return Err(self.failed(machine, at));
        };
        self.steps = at.steps;
        let place = source(at.code, info.at);
        if self
            .cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            self.check_cancelled(place)?;
        }
        if self.deadline.is_some() && at.steps >= machine.clock {
            self.check_cancelled(place)?;
            machine.clock = at.steps.saturating_add(CLOCK_STEPS);
        }
        let next = at.steps.saturating_add(u64::from(steps));
        let fits =
            next <= self.limits.steps && at.nest.saturating_add(u32::from(depth)) <= self.depth;
        at.careful = match fits {
            true => {
                at.steps = next;
                None
            }
            false => Some((info.block, 0)),
        };
        at.pc += 1;
        Ok(())
    }

    /// Returns the failure of the entry that the careful block counts next.
    #[cold]
    #[inline(never)]
    fn past_limit(&mut self, at: &Place<'c>) -> Stop {
        self.steps = at.steps;
        let entry = at
            .careful
            .and_then(|(block, counted)| at.code.block(block).get(usize::from(counted)).copied());
        let Some(entry) = entry else {
            return self.bug(
                at.code.file,
                Span { start: 0, end: 0 },
                "a limit has no place",
            );
        };
        let place = source(at.code, entry.at);
        let nesting = self.nesting;
        self.nesting = at
            .nest
            .saturating_add(u32::from(entry.depth))
            .saturating_sub(1);
        let failed = self.charge(1, place).and_then(|()| self.enter(place));
        // Each expression around the one that did not fit leaves its own
        // level, and that one leaves none.
        self.nesting = match self.nesting > self.depth {
            true => nesting + 1,
            false => nesting,
        };
        match failed {
            Err(stop) => stop,
            Ok(()) => self.bug(at.code.file, entry.at, "a limit does not strike"),
        }
    }

    /// Returns the failure of the instruction at the place, after giving back
    /// the steps of the expressions that did not run.
    #[cold]
    #[inline(never)]
    fn failed(&mut self, machine: &Machine, at: &Place<'c>) -> Stop {
        self.steps = at.steps;
        let bug = Span { start: 0, end: 0 };
        let (Some(op), Some(info)) = (at.code.ops.get(at.pc), at.code.infos.get(at.pc)) else {
            return self.bug(at.code.file, bug, "the code of a unit has no end");
        };
        if at.careful.is_none() && info.block != NO_BLOCK {
            let after = at.code.block(info.block).len() - usize::from(info.before);
            self.steps = self.steps.saturating_sub(after as u64);
        }
        let place = source(at.code, info.at);
        let int = |reg: u8| {
            let cell = machine.cells.get(at.base + usize::from(reg));
            Val::Int(cell.copied().unwrap_or_default())
        };
        let float = |reg: u8| {
            let cell = machine.cells.get(at.base + usize::from(reg));
            Val::Float(cell_float(cell.copied().unwrap_or_default()))
        };
        let (operator, a, b) = match *op {
            Op::Add(_, a, b) => (BinaryOp::Add, int(a), int(b)),
            Op::Sub(_, a, b) => (BinaryOp::Sub, int(a), int(b)),
            Op::Mul(_, a, b) => (BinaryOp::Mul, int(a), int(b)),
            Op::Div(_, a, b) => (BinaryOp::Div, int(a), int(b)),
            Op::Rem(_, a, b) => (BinaryOp::Rem, int(a), int(b)),
            Op::AddK(_, a, k) => (BinaryOp::Add, int(a), Val::Int(k.into())),
            Op::SubK(_, a, k) => (BinaryOp::Sub, int(a), Val::Int(k.into())),
            Op::MulK(_, a, k) => (BinaryOp::Mul, int(a), Val::Int(k.into())),
            Op::AddFloat(_, a, b) => (BinaryOp::Add, float(a), float(b)),
            Op::SubFloat(_, a, b) => (BinaryOp::Sub, float(a), float(b)),
            Op::MulFloat(_, a, b) => (BinaryOp::Mul, float(a), float(b)),
            Op::DivFloat(_, a, b) => (BinaryOp::Div, float(a), float(b)),
            Op::Neg(_, a) => {
                return match self.negate(int(a), place) {
                    Err(stop) => stop,
                    Ok(_) => self.bug(at.code.file, info.at, "a negation does not fail"),
                };
            }
            _ => return self.bug(at.code.file, info.at, "an instruction cannot run"),
        };
        match self.arithmetic(operator, &a, &b, place, at.code.edition) {
            Err(stop) => stop,
            Ok(_) => self.bug(at.code.file, info.at, "an operation does not fail"),
        }
    }
}

fn source(code: &Code, span: Span) -> SourceSpan {
    SourceSpan {
        file: code.file,
        span,
    }
}

#[inline(always)]
fn holds(test: Test, order: std::cmp::Ordering) -> bool {
    match test {
        Test::Lt => order.is_lt(),
        Test::Le => order.is_le(),
        Test::Eq => order.is_eq(),
        Test::Ne => order.is_ne(),
    }
}

/// Returns the quotient of two integers, rounded toward negative infinity or
/// toward zero, or `None` when there is none.
pub(crate) fn divide(x: i64, y: i64, floors: bool) -> Option<i64> {
    let quotient = x.checked_div(y)?;
    if floors && x.wrapping_rem(y) != 0 && (x < 0) != (y < 0) {
        Some(quotient - 1)
    } else {
        Some(quotient)
    }
}
