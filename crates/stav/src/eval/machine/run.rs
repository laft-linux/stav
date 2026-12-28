//! The loop of the machine, and everything that stops it.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::super::call::{Through, in_call};
use super::super::env::{Env, Slot, bind};
use super::super::expr::Cx;
use super::super::pattern::variant_fields;
use super::super::val::{Holds, MapVal, Seq, Size, Val};
use super::super::{Called, Eval, R, SHOWN_CALLS, Stop};
use super::code::{
    Code, DefaultOf, Info, Kind, Label, NO_BLOCK, Op, Refined, Reg, Role, Test, WINDOW, Work,
    cell_float, float_cell,
};
use super::unknown::{Step, unknown};
use super::{Frame, Machine};
use crate::ast::BinaryOp;
use crate::check::decls::GlobalKind;
use crate::check::model::{LocalId, UnitId};
use crate::check::types::GlobalId;
use crate::span::{SourceSpan, Span};

/// How many steps pass between two looks at the clock. Reading it for every
/// block takes several times as long as the work of a short loop.
const CLOCK_STEPS: u64 = 4096;

/// The flag of a call that nobody can cancel.
static NEVER: AtomicBool = AtomicBool::new(false);

/// Where a run is.
pub(super) struct Place<'k, 'f> {
    pub(super) code: &'k Code,
    /// The next instruction, or the one that stopped the loop.
    pub(super) pc: usize,
    /// The first cell of the window.
    pub(super) base: usize,
    /// The first register of the second stack.
    pub(super) vals: usize,
    /// The nesting around the frame.
    nest: u32,
    pub(super) steps: u64,
    /// The block whose entries are counted one by one, with how many are.
    pub(super) careful: Option<(u32, u16)>,
    /// What the outermost frame of the run is evaluated in.
    around: &'f Cx<'f>,
    /// The calls that wait for the frame that runs, innermost last.
    frames: Vec<Frame<'k>>,
}

impl<'k, 'f> Place<'k, 'f> {
    fn info(&self) -> Option<&'k Info> {
        self.code.infos.get(self.pc)
    }

    /// Returns what the frame is evaluated in, when it is the outermost one.
    fn outermost(&self) -> Option<&'f Cx<'f>> {
        self.frames.is_empty().then_some(self.around)
    }

    /// Goes on after the call of `frame`.
    fn go_back(&mut self, frame: Frame<'k>) {
        self.code = frame.code;
        self.pc = frame.pc + 1;
        self.base = frame.base;
        self.nest = frame.nest;
        self.careful = self.careful.map(|_| COUNTED);
    }
}

/// What the careful mode has left of the blocks before a jump into other code.
pub(super) const COUNTED: (u32, u16) = (NO_BLOCK, 0);

/// Why the loop stopped.
enum Exit {
    /// The unit has this value.
    Done(Val),
    /// The `Charge` at the place needs a closer look.
    Block,
    /// The next entry of the careful block is past a limit.
    Limit,
    /// The instruction at the place cannot give a result.
    Failed,
    /// The instruction at the place needs more than registers.
    Outside,
    /// The instruction at the place depends on an unknown value.
    Unknown,
}

impl<'c> Eval<'c> {
    /// Runs `code`, whose inputs are in the windows at `base` and `vals`, and
    /// returns its value.
    pub(super) fn run_code<'k>(
        &mut self,
        machine: &mut Machine,
        code: &'k Code,
        (base, vals): (usize, usize),
        around: &Cx<'_>,
    ) -> R<Val>
    where
        'c: 'k,
    {
        let callers = machine.callers.len();
        let opened = machine.opened();
        if code.keeps {
            machine.side().envs.push(around.env.clone());
        }
        let mut at = Place {
            code,
            pc: 0,
            base,
            vals,
            nest: self.nesting,
            steps: self.steps,
            // A validation leaves blocks in the middle, so it counts nothing ahead.
            careful: code.unsure.is_some().then_some(COUNTED),
            around,
            frames: Vec::new(),
        };
        let result = loop {
            let exit = match at.careful {
                None => self.spin::<false, false>(machine, &mut at),
                Some(_) if at.code.unsure.is_some() => self.spin::<true, true>(machine, &mut at),
                Some(_) => self.spin::<true, false>(machine, &mut at),
            };
            let next = match exit {
                Exit::Done(value) => {
                    self.steps = at.steps;
                    break Ok(value);
                }
                Exit::Outside => self.instruction(machine, &mut at),
                Exit::Unknown => self.give_up(machine, &mut at),
                Exit::Block | Exit::Limit | Exit::Failed => {
                    let calls = self.show_calls(&at.frames, &at);
                    let next = match exit {
                        Exit::Block => self.open_block(&mut machine.clock, &mut at),
                        Exit::Limit => Err(self.past_limit(&at)),
                        _ => Err(self.failed(&machine.cells, &at)),
                    };
                    self.tables.calls.truncate(calls);
                    next
                }
            };
            if let Err(stop) = next {
                break Err(stop);
            }
        };
        machine.callers.truncate(callers);
        if let Some(side) = &mut machine.side {
            side.truncate(opened);
        }
        result
    }

    /// Adds the calls of `frames`, and the callbacks around the place, to
    /// those that a diagnostic names. Returns how many there were.
    fn show_calls(&mut self, frames: &[Frame<'_>], at: &Place<'_, '_>) -> usize {
        let before = self.tables.calls.len();
        let shown = &frames[frames.len().saturating_sub(SHOWN_CALLS)..];
        for frame in shown {
            let (Some(&Op::Call { call, .. }), Some(info)) =
                (frame.code.ops.get(frame.pc), frame.code.infos.get(frame.pc))
            else {
                continue;
            };
            self.show_callbacks(frame.code, info.label);
            if let Some(call) = frame.code.calls.get(call as usize) {
                let called = Called::Function(call.function);
                self.tables
                    .calls
                    .push((called, source(frame.code, info.at.span())));
            }
        }
        // The entry that a limit stops at can come before the instruction.
        let block = at.careful.and_then(|(block, counted)| {
            let block = at.code.blocks.get(block as usize)?;
            (counted < block.len).then_some(block.label)
        });
        let label = block.or(at.info().map(|info| info.label));
        self.show_callbacks(at.code, label.unwrap_or_default());
        before
    }

    #[inline]
    fn show_callbacks(&mut self, code: &Code, mut label: Label) {
        if label == 0 {
            return;
        }
        let first = self.tables.calls.len();
        while let Some(callback) = (label as usize)
            .checked_sub(1)
            .and_then(|index| code.rare.callbacks.get(index))
        {
            self.tables
                .calls
                .push((Called::Lambda, source(code, callback.at)));
            label = callback.around;
        }
        self.tables.calls[first..].reverse();
    }

    /// Runs `work`, which is no part of the loop, for the instruction at the
    /// place and where it stands.
    fn outside<T>(
        &mut self,
        machine: &mut Machine,
        at: &mut Place<'_, '_>,
        work: impl FnOnce(&mut Self, SourceSpan) -> R<T>,
    ) -> R<T> {
        let Some(info) = at.info() else {
            return Err(self.no_end(at));
        };
        let nesting = self.nesting;
        let inside = at.nest.saturating_add(u32::from(info.depth));
        let place = source(at.code, info.at.span());
        let calls = self.show_calls(&at.frames, at);
        self.steps = at.steps;
        self.nesting = inside;
        // What runs inside takes the storage above this window.
        self.tables.machine.swap(machine);
        self.tables.machine.top = at.base + at.code.cells;
        let result = work(self, place);
        self.tables.machine.swap(machine);
        self.tables.calls.truncate(calls);
        // An expression past the depth limit does not leave its level.
        self.nesting = nesting + self.nesting.saturating_sub(inside);
        at.steps = self.steps;
        result
    }

    /// Runs an instruction that the loop leaves to the functions of [`Eval`].
    #[inline(never)]
    fn instruction<'k>(&mut self, machine: &mut Machine, at: &mut Place<'k, '_>) -> R<()> {
        let code = at.code;
        let (base, vals) = (at.base, at.vals);
        let read = |machine: &mut Machine, reg: usize, kind, last| match kind {
            Kind::Val => match machine.vals.get_mut(vals + reg) {
                Some(value) if last => std::mem::replace(value, Val::None),
                Some(value) => value.clone(),
                None => Val::None,
            },
            _ if machine.unknown.get(base + reg) == Some(&true) => Val::Unknown,
            kind => kind.value(machine.cells.get(base + reg).copied().unwrap_or_default()),
        };
        let Some(&op) = code.ops.get(at.pc) else {
            return Err(self.no_end(at));
        };
        let (dst, kind, value) = match op {
            Op::Global(dst, kind, g) => {
                let around = at.outermost().map_or(&[][..], |cx| cx.frames);
                let value = self.outside(machine, at, |eval, place| {
                    eval.global(GlobalId::new(g as usize), place, around)
                })?;
                (dst, kind, value)
            }
            Op::Refine(reg, _, refined) => {
                let Some(&refined) = code.rare.refined.get(refined as usize) else {
                    return Err(self.no_end(at));
                };
                let value = read(machine, usize::from(reg), refined.kind, false);
                self.outside(machine, at, |eval, place| {
                    eval.refine_as(refined, &value, place)
                })?;
                at.pc += 1;
                return Ok(());
            }
            Op::Range(start, end) => {
                let cell = |reg| machine.cells.get(base + usize::from(reg)).copied();
                let (Some(start), Some(end)) = (cell(start), cell(end)) else {
                    return Err(self.no_end(at));
                };
                self.outside(machine, at, |eval, place| {
                    eval.charge_range(start, end, place)
                })?;
                at.pc += 1;
                return Ok(());
            }
            Op::Default(dst, _, default) => {
                let Some(&DefaultOf {
                    unit,
                    node,
                    kind,
                    once,
                }) = code.rare.defaults.get(default as usize)
                else {
                    return Err(self.no_end(at));
                };
                let value = self.outside(machine, at, |eval, _| {
                    if once {
                        return Ok(eval.default_fragment(unit, node)?.value);
                    }
                    let e = eval.expr_at(unit, node)?;
                    let cx = Cx {
                        unit,
                        file: eval.unit_file(unit),
                        env: Env::default(),
                        frames: &[],
                    };
                    eval.unit(&cx, e)
                })?;
                (dst, kind, value)
            }
            Op::OpenMap => {
                machine.side().maps.push(BTreeMap::new());
                at.pc += 1;
                return Ok(());
            }
            Op::Scope => {
                machine.side().envs.push(Env::default());
                at.pc += 1;
                return Ok(());
            }
            Op::Bind(reg, kind, local) => {
                let value = read(machine, usize::from(reg), kind, false);
                let Some(env) = machine.side().envs.last() else {
                    return Err(self.no_end(at));
                };
                let env = bind(env, LocalId(local), Slot::Ready(value));
                machine.side().envs.push(env);
                at.pc += 1;
                return Ok(());
            }
            Op::Forget(open, count) => {
                machine.forget(open, count);
                at.pc += 1;
                return Ok(());
            }
            Op::Release { from, len } => {
                let released = machine.vals.iter_mut().skip(vals + from as usize);
                released
                    .take(len.into())
                    .for_each(|value| *value = Val::None);
                at.pc += 1;
                return Ok(());
            }
            Op::Fetch {
                dst,
                kind,
                last,
                from,
            } => (dst, kind, read(machine, from as usize, kind, last)),
            Op::Store { from, kind, to } => {
                let value = read(machine, usize::from(from), kind, true);
                if machine.put((base, vals), to, kind, value).is_none() {
                    return Err(self.no_end(at));
                }
                at.pc += 1;
                return Ok(());
            }
            Op::Leave(reg) => {
                self.steps = at.steps;
                let value = read(machine, usize::from(reg), Kind::Val, true);
                return Err(Stop::Return(value));
            }
            Op::Unchecked(g) => {
                let g = GlobalId::new(g as usize);
                self.outside(machine, at, |eval, place| eval.checked_fn(g, place))?;
                return Err(self.no_end(at));
            }
            Op::Matches(dst, tested) => {
                let unsure = code.unsure.as_deref();
                let Some(tested) = unsure.and_then(|u| u.tested.get(tested as usize)) else {
                    return Err(self.no_end(at));
                };
                let value = read(machine, tested.reg as usize, tested.kind, false);
                (dst, Kind::Bool, self.test(machine, at, tested, &value)?)
            }
            Op::Call {
                dst, args, call, ..
            } => {
                let Some(call) = code.calls.get(call as usize) else {
                    return Err(self.no_end(at));
                };
                let (mut cells, mut vals) = (usize::from(args).., usize::from(call.vals)..);
                let args = call.args.iter().filter_map(|&kind| {
                    let reg = match kind {
                        Kind::Val => vals.next(),
                        _ => cells.next(),
                    };
                    Some(read(machine, reg?, kind, true))
                });
                let args: Vec<Val> = args.collect();
                let value = self.outside(machine, at, |eval, place| {
                    eval.call_global(call.function, &args, place)
                })?;
                (dst, call.result, value)
            }
            Op::Run(dst, kind, site) => {
                let Some(site) = code.rare.sites.get(site as usize) else {
                    return Err(self.no_end(at));
                };
                if let Work::Whole(id) = site.work
                    && code.unsure.is_none()
                    && let Some(value) = self.quick_struct(id, code.args(site), machine, at)
                {
                    machine.vals[vals + usize::from(dst)] = value;
                    at.pc += 1;
                    return Ok(());
                }
                if code.unsure.is_none()
                    && let work = (code, &site.work)
                    && let Some(value) = self.quick_work(work, code.args(site), machine, at)
                {
                    if machine.put((base, vals), dst.into(), kind, value).is_none() {
                        return Err(self.no_end(at));
                    }
                    at.pc += 1;
                    return Ok(());
                }
                let args = code.args(site).iter();
                let args = args.map(|arg| read(machine, arg.reg as usize, arg.kind, arg.last));
                let args: Vec<Val> = args.collect();
                let around = at.outermost();
                let value = self.outside(machine, at, |eval, place| {
                    if code.unsure.is_some()
                        && let Some(result) = eval.unknown_work(&site.work, &args, place)
                    {
                        return result;
                    }
                    eval.work((code, &site.work), args, around, place)
                })?;
                (dst, kind, value)
            }
            Op::ReturnRefined(reg, _) => {
                let value = read(machine, usize::from(reg), code.result, true);
                let body = source(code, code.span);
                let Some(frame) = at.frames.pop() else {
                    return Err(self.no_end(at));
                };
                if code.vals != 0 {
                    at.vals = machine.release(at.vals, frame.code);
                }
                at.go_back(frame);
                // The check belongs to the call, which waits for it.
                at.pc = frame.pc;
                let (dst, function) = match frame.code.ops.get(frame.pc) {
                    Some(&Op::Call { dst, call, .. }) => (dst, frame.code.calls.get(call as usize)),
                    _ => return Err(self.no_end(at)),
                };
                let ty =
                    function.and_then(|call| match &self.c.globals[call.function.index()].kind {
                        GlobalKind::Fn(sig) => Some(sig.ret),
                        GlobalKind::Let(_) => None,
                    });
                let Some(ty) = ty else {
                    return Err(self.no_end(at));
                };
                self.outside(machine, at, |eval, place| {
                    let checked = eval.refine(ty, &value, body);
                    checked.map_err(|stop| in_call(stop, place))
                })?;
                (dst, code.result, value)
            }
            _ => return Err(self.no_end(at)),
        };
        if machine
            .put((at.base, at.vals), dst.into(), kind, value)
            .is_none()
        {
            return Err(self.no_end(at));
        }
        at.pc += 1;
        Ok(())
    }

    /// Checks a value against a type as its role asks.
    fn refine_as(&mut self, refined: Refined, value: &Val, at: SourceSpan) -> R<()> {
        let Refined { ty, role, .. } = refined;
        let through = |ty| Through {
            ty,
            // Only the places of written arguments are looked up in it.
            place: (UnitId::new(0), at.file),
            args: &[],
        };
        match role {
            Role::Value => self.refine(ty, value, at),
            Role::Argument { through: f, index } => {
                self.refine_argument(through(f), index, ty, value, at)
            }
            Role::Result { through: f, body } => {
                if let Some(span) = body {
                    let body = SourceSpan { span, ..at };
                    self.refine(ty, value, body)
                        .map_err(|stop| in_call(stop, at))?;
                }
                self.refine_through(through(f), None, ty, value, at)
            }
        }
    }

    /// Returns the error for code that the compiler does not write.
    pub(super) fn no_end(&self, at: &Place<'_, '_>) -> Stop {
        let span = at.info().map_or(at.code.span, |info| info.at.span());
        self.bug(at.code.file, span, "an instruction cannot run")
    }

    /// Runs instructions until one needs more than registers.
    ///
    /// The careful form counts each entry of a block just before the
    /// instruction that comes after it, so that a limit strikes at the entry
    /// and what comes before the entry happens first.
    ///
    /// The form for a validation asks [`unknown`] about each instruction first,
    /// and is always careful.
    ///
    /// It is never part of [`Eval::run_code`], whose own values took registers
    /// from the loop: recursive calls then ran a tenth more instructions.
    #[inline(never)]
    fn spin<'k, const CAREFUL: bool, const VALIDATES: bool>(
        &self,
        machine: &mut Machine,
        at: &mut Place<'k, '_>,
    ) -> Exit
    where
        'c: 'k,
    {
        let cancel = self.cancel.as_deref().unwrap_or(&NEVER);
        let limit = match self.deadline {
            Some(_) => self.limits.steps.min(machine.clock),
            None => self.limits.steps,
        };
        // The place is written back only where the loop ends, because a call
        // that goes through memory waits for it.
        let (mut code, mut pc) = (at.code, at.pc);
        let (mut base, mut vals, mut nest) = (at.base, at.vals, at.nest);
        // What is left is one number, where the steps and their limit are two.
        let mut left = limit.saturating_sub(at.steps);
        let mut total = at.steps + left;
        let fits = |left: u64, n: u16, room: i64, depth: u16| {
            let next = left.checked_sub(u64::from(n));
            next.filter(|_| i64::from(depth) <= room && !cancel.load(Ordering::Relaxed))
        };
        let exit = 'frame: loop {
            let end = base + WINDOW;
            if machine.cells.len() < end {
                // Twice the size, so that deep calls seldom grow the stack.
                machine.cells.resize(end * 2, 0);
            }
            let window = machine.cells.get_mut(base..end);
            let Some(r) = window.and_then(|w| <&mut [i64; WINDOW]>::try_from(w).ok()) else {
                break Exit::Failed;
            };
            if VALIDATES && machine.unknown.len() < end {
                machine.unknown.resize(end * 2, false);
            }
            let marks = machine.unknown.get_mut(base..end);
            let mut marks = marks.and_then(|m| <&mut [bool; WINDOW]>::try_from(m).ok());
            let ops = code.ops.as_slice();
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
            let room = i64::from(self.depth) - i64::from(nest);
            // A call, a return and a round of a loop mostly go on with a block.
            // Counting it here takes an eighth off the cycles of a recursive
            // function.
            macro_rules! open_block {
                () => {
                    if !CAREFUL && let Some(&Op::Charge { steps: n, depth }) = ops.get(pc) {
                        match fits(left, n, room, depth) {
                            Some(next) => (left, pc) = (next, pc + 1),
                            None => break Exit::Block,
                        }
                    }
                };
            }
            open_block!();
            break loop {
                let Some(&op) = ops.get(pc) else {
                    break Exit::Failed;
                };
                if CAREFUL {
                    (at.code, at.pc, at.steps) = (code, pc, total - left);
                    (at.base, at.vals, at.nest) = (base, vals, nest);
                    let fits = self.count_entries(at);
                    left = limit.saturating_sub(at.steps);
                    total = at.steps + left;
                    if !fits {
                        break 'frame Exit::Limit;
                    }
                }
                if VALIDATES && let Some(marks) = marks.as_deref_mut() {
                    match unknown(op, marks, r, &mut machine.vals[vals..]) {
                        Step::Usual => {}
                        Step::Done => {
                            pc += 1;
                            continue;
                        }
                        Step::Jump(to) => {
                            pc = to as usize;
                            continue;
                        }
                        Step::GiveUp => break Exit::Unknown,
                    }
                }
                match op {
                    Op::Charge { steps: n, depth } => match fits(left, n, room, depth) {
                        Some(next) if !CAREFUL => left = next,
                        // The block fits, but a part of it may not run.
                        Some(_) if VALIDATES => match code.infos.get(pc) {
                            Some(info) => at.careful = Some((info.block, 0)),
                            None => break Exit::Failed,
                        },
                        _ => break Exit::Block,
                    },
                    Op::Load(dst, k) => r!(dst) = i64::from(k),
                    Op::Const(dst, index) => {
                        set!(dst, code.rare.consts.get(index as usize).copied())
                    }
                    Op::Move(dst, a) => r!(dst) = r!(a),
                    Op::Add(dst, a, b) => set!(dst, r!(a).checked_add(r!(b))),
                    Op::Sub(dst, a, b) => set!(dst, r!(a).checked_sub(r!(b))),
                    Op::Mul(dst, a, b) => set!(dst, r!(a).checked_mul(r!(b))),
                    Op::Div(dst, a, b) => {
                        set!(dst, divide(r!(a), r!(b), code.edition.floors_division()));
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
                    Op::Loop { counter, end, to } => {
                        let next = r!(counter).wrapping_add(1);
                        r!(counter) = next;
                        if next < r!(end) {
                            pc = to as usize;
                            open_block!();
                            continue;
                        }
                    }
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
                    Op::Global(dst, kind, g) => {
                        // Reading a value again costs nothing, and only the
                        // records of a preparation note it.
                        let value = match self.globals.get(GlobalId::new(g as usize)) {
                            Some(value) if self.tables.records.is_empty() => value,
                            _ => break Exit::Outside,
                        };
                        if kind == Kind::Val {
                            copy(value, &mut machine.vals, vals + usize::from(dst));
                            pc += 1;
                            continue;
                        }
                        match kind.cell(value) {
                            Some(value) => r!(dst) = value,
                            None => break Exit::Outside,
                        }
                    }
                    Op::Call {
                        dst, args, call, ..
                    } => {
                        let Some(call) = code.calls.get(call as usize) else {
                            break Exit::Failed;
                        };
                        let cells = match VALIDATES {
                            true => &self.c.validated,
                            false => &self.c.cells,
                        };
                        let Some(callee) = cells.compiled(call.function) else {
                            break Exit::Outside;
                        };
                        at.frames.push(Frame {
                            code,
                            pc,
                            base,
                            nest,
                            dst,
                        });
                        if callee.vals != 0 {
                            let first = vals + usize::from(call.vals);
                            machine.enter(first, callee.vals, vals);
                            vals = first;
                        }
                        code = callee;
                        pc = 0;
                        base += usize::from(args);
                        nest = nest.saturating_add(u32::from(call.depth));
                        if CAREFUL {
                            at.careful = Some(COUNTED);
                        }
                        continue 'frame;
                    }
                    Op::Return(a) => {
                        let value = r!(a);
                        let unknown = match marks.as_deref() {
                            Some(marks) if VALIDATES => marks[usize::from(a)],
                            _ => false,
                        };
                        let Some(frame) = at.frames.pop() else {
                            break Exit::Done(match unknown {
                                true => Val::Unknown,
                                false => code.result.value(value),
                            });
                        };
                        if code.vals != 0 {
                            vals = machine.release(vals, frame.code);
                        }
                        Frame {
                            code,
                            base,
                            nest,
                            ..
                        } = frame;
                        pc = frame.pc + 1;
                        if CAREFUL {
                            at.careful = Some(COUNTED);
                        }
                        match machine.cells.get_mut(base + usize::from(frame.dst)) {
                            Some(slot) => *slot = value,
                            None => break Exit::Failed,
                        }
                        if VALIDATES {
                            let mark = machine.unknown.get_mut(base + usize::from(frame.dst));
                            mark.into_iter().for_each(|mark| *mark = unknown);
                        }
                        continue 'frame;
                    }
                    Op::ReturnVal(a) => {
                        let from = vals + usize::from(a);
                        let Some(frame) = at.frames.pop() else {
                            break Exit::Done(machine.take(from));
                        };
                        vals = machine.give_back(vals, &frame, from);
                        Frame {
                            code,
                            base,
                            nest,
                            ..
                        } = frame;
                        pc = frame.pc + 1;
                        if CAREFUL {
                            at.careful = Some(COUNTED);
                        }
                        continue 'frame;
                    }
                    Op::ReturnRefined(a, _) => {
                        if !at.frames.is_empty() {
                            break Exit::Outside;
                        }
                        break Exit::Done(match code.result {
                            Kind::Val => machine.take(vals + usize::from(a)),
                            _ if VALIDATES
                                && marks.as_deref().is_some_and(|m| m[usize::from(a)]) =>
                            {
                                Val::Unknown
                            }
                            kind => kind.value(r!(a)),
                        });
                    }
                    Op::JumpNone { to, .. }
                    | Op::JumpNotVariant { to, .. }
                    | Op::JumpUnlike { to, .. } => {
                        if jumps(op, code, &machine.vals[vals..]) {
                            pc = to as usize;
                            continue;
                        }
                    }
                    Op::OpenText | Op::Text(_) | Op::Piece(..) => {
                        if !self.write(
                            op,
                            code,
                            r,
                            machine.vals.get(vals..),
                            &mut machine.side.get_or_insert_default().texts,
                        ) {
                            break Exit::Failed;
                        }
                    }
                    // Loops over numbers go around the slower `shuffle`.
                    Op::Item {
                        dst,
                        kind,
                        from,
                        index,
                    } if kind != Kind::Val => {
                        let from = machine.vals.get(vals + usize::from(from));
                        set!(dst, from.and_then(|from| item_cell(from, r!(index), kind)));
                    }
                    Op::Push { to, value, kind } if kind != Kind::Val => {
                        let to = machine.vals.get_mut(vals + usize::from(to));
                        if to.and_then(|to| push_cell(to, r!(value), kind)).is_none() {
                            break Exit::Failed;
                        }
                    }
                    Op::Nothing(..)
                    | Op::Copy(..)
                    | Op::Take(..)
                    | Op::Box(..)
                    | Op::Unbox(..)
                    | Op::Field { .. }
                    | Op::Payload { .. }
                    | Op::Open { .. }
                    | Op::Push { .. }
                    | Op::PushEntry { .. }
                    | Op::Length(..)
                    | Op::Item { .. }
                    | Op::Entry { .. } => {
                        if shuffle(op, r, &mut machine.vals[vals..]).is_none() {
                            break Exit::Failed;
                        }
                    }
                    Op::Known { .. } | Op::Mix(..) | Op::Unknown(..) | Op::JumpUnknown { .. } => {
                        break Exit::Failed;
                    }
                    Op::Run(..)
                    | Op::Range(..)
                    | Op::Refine(..)
                    | Op::Default(..)
                    | Op::OpenMap
                    | Op::Never
                    | Op::Forget(..)
                    | Op::Scope
                    | Op::Bind(..)
                    | Op::Release { .. }
                    | Op::Fetch { .. }
                    | Op::Store { .. }
                    | Op::Leave(_)
                    | Op::Matches(..)
                    | Op::Unchecked(_) => {
                        break Exit::Outside;
                    }
                }
                pc += 1;
            };
        };
        (at.code, at.pc, at.steps) = (code, pc, total - left);
        (at.base, at.vals, at.nest) = (base, vals, nest);
        exit
    }

    /// Opens a text, or adds a piece to the innermost open one. Returns `false`, with nothing
    /// added, when the text gets longer than a string can be.
    #[inline(never)]
    fn write(
        &self,
        op: Op,
        code: &Code,
        cells: &[i64; WINDOW],
        vals: Option<&[Val]>,
        texts: &mut Vec<String>,
    ) -> bool {
        if let Op::OpenText = op {
            texts.push(String::new());
            return true;
        }
        let Some(text) = texts.last_mut() else {
            return false;
        };
        let before = text.len();
        match op {
            Op::Text(piece) => match code.rare.texts.get(piece as usize) {
                Some(&piece) => text.push_str(code.text(piece)),
                None => return false,
            },
            Op::Piece(reg, Kind::Val) => match vals.and_then(|vals| vals.get(usize::from(reg))) {
                Some(Val::Str(piece)) => text.push_str(piece),
                Some(value) => text.push_str(&value.text(&self.c.types)),
                None => return false,
            },
            Op::Piece(reg, kind) => {
                text.push_str(&kind.value(cells[usize::from(reg)]).text(&self.c.types));
            }
            _ => return false,
        }
        let fits = u64::try_from(text.len()).is_ok_and(|len| len <= self.limits.string_bytes);
        if !fits {
            text.truncate(before);
        }
        fits
    }

    /// Counts the entries of the careful block that come before the
    /// instruction at the place. Returns whether they all fit the limits.
    fn count_entries(&self, at: &mut Place<'_, '_>) -> bool {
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
    fn open_block(&mut self, clock: &mut u64, at: &mut Place<'_, '_>) -> R<()> {
        let (Some(&Op::Charge { steps, depth }), Some(info)) =
            (at.code.ops.get(at.pc), at.code.infos.get(at.pc))
        else {
            return Err(self.no_end(at));
        };
        self.steps = at.steps;
        let place = source(at.code, info.at.span());
        if self
            .cancel
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            self.check_cancelled(place)?;
        }
        if self.deadline.is_some() && at.steps >= *clock {
            self.check_cancelled(place)?;
            *clock = at.steps.saturating_add(CLOCK_STEPS);
        }
        let next = at.steps.saturating_add(u64::from(steps));
        let fits =
            next <= self.limits.steps && at.nest.saturating_add(u32::from(depth)) <= self.depth;
        at.careful = match fits && at.code.unsure.is_none() {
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
    fn past_limit(&mut self, at: &Place<'_, '_>) -> Stop {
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
        let place = source(at.code, entry.at.span());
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
            Ok(()) => self.bug(at.code.file, entry.at.span(), "a limit does not strike"),
        }
    }

    /// Returns the failure of the instruction at the place, after giving back
    /// the steps of the expressions that did not run.
    #[cold]
    #[inline(never)]
    fn failed(&mut self, cells: &[i64], at: &Place<'_, '_>) -> Stop {
        self.steps = at.steps;
        let (Some(op), Some(info)) = (at.code.ops.get(at.pc), at.info()) else {
            return self.no_end(at);
        };
        if at.careful.is_none() && info.block != NO_BLOCK {
            let after = at.code.block(info.block).len() - usize::from(info.before);
            self.steps = self.steps.saturating_sub(after as u64);
        }
        let place = source(at.code, info.at.span());
        let int = |reg: u8| {
            let cell = cells.get(at.base + usize::from(reg));
            Val::Int(cell.copied().unwrap_or_default())
        };
        let float = |reg: u8| {
            let cell = cells.get(at.base + usize::from(reg));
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
                    Ok(_) => self.bug(at.code.file, info.at.span(), "a negation does not fail"),
                };
            }
            Op::Text(_) | Op::Piece(..) => {
                return match self.reserve_str(usize::MAX, place) {
                    Err(stop) => stop,
                    Ok(()) => self.bug(at.code.file, info.at.span(), "a text is not written"),
                };
            }
            _ => return self.no_end(at),
        };
        match self.arithmetic(operator, &a, &b, place, at.code.edition) {
            Err(stop) => stop,
            Ok(_) => self.bug(at.code.file, info.at.span(), "an operation does not fail"),
        }
    }
}

/// Copies `value` to the register `to` of the second stack.
#[inline(never)]
fn copy(value: &Val, vals: &mut [Val], to: usize) {
    if let Some(slot) = vals.get_mut(to) {
        *slot = value.clone();
    }
}

/// Returns whether a jump that looks at a value of the second stack is taken.
#[inline(never)]
fn jumps(op: Op, code: &Code, vals: &[Val]) -> bool {
    let value = |a: Reg| vals.get(usize::from(a)).unwrap_or(&Val::None);
    match op {
        Op::JumpNone { a, .. } => value(a).is_none(),
        Op::JumpNotVariant { a, variant, .. } => variant_fields(value(a), variant.into()).is_none(),
        Op::JumpUnlike { a, literal, .. } => {
            let like = code.rare.likes.get(usize::from(literal));
            !like.is_some_and(|like| like.holds(value(a)))
        }
        _ => false,
    }
}

/// Returns the register contents of the element of a list or set at `index`.
#[inline(never)]
fn item_cell(from: &Val, index: i64, kind: Kind) -> Option<i64> {
    let (Val::List(s) | Val::Set(s)) = from else {
        return None;
    };
    kind.cell(s.items.get(usize::try_from(index).ok()?)?)
}

/// Returns the elements of a list that [`Op::Open`] started.
pub(super) fn open_list(list: &mut Val) -> Option<&mut Vec<Val>> {
    match list {
        Val::List(list) => Some(&mut Rc::get_mut(list)?.items),
        _ => None,
    }
}

/// Adds what a register holds to a list that [`Op::Open`] started.
#[inline(never)]
fn push_cell(to: &mut Val, cell: i64, kind: Kind) -> Option<()> {
    let items = open_list(to)?;
    match kind {
        Kind::Int => items.push(Val::Int(cell)),
        kind => items.push(kind.value(cell)),
    }
    Some(())
}

/// Runs an instruction that moves a value to or from the second stack.
/// Returns `None` for a value that the checker promised otherwise.
#[inline(never)]
fn shuffle(op: Op, cells: &mut [i64; WINDOW], vals: &mut [Val]) -> Option<()> {
    let read = |cells: &[i64; WINDOW], vals: &mut [Val], reg: Reg, kind: Kind| {
        let reg = usize::from(reg);
        Some(match kind {
            Kind::Val => std::mem::replace(vals.get_mut(reg)?, Val::None),
            kind => kind.value(cells[reg]),
        })
    };
    let write = |cells: &mut [i64; WINDOW], vals: &mut [Val], dst: Reg, kind: Kind, value: &Val| {
        let dst = usize::from(dst);
        match kind {
            Kind::Val => *vals.get_mut(dst)? = value.clone(),
            kind => cells[dst] = kind.cell(value)?,
        }
        Some(())
    };
    let take = |vals: &mut [Val], reg: Reg| {
        let value = vals.get_mut(usize::from(reg))?;
        Some(std::mem::replace(value, Val::None))
    };
    let (dst, value) = match op {
        Op::Nothing(dst) => (dst, Val::None),
        Op::Copy(dst, a) => (dst, vals.get(usize::from(a))?.clone()),
        Op::Take(dst, a) => (dst, take(vals, a)?),
        Op::Box(dst, a, kind) => (dst, kind.value(cells[usize::from(a)])),
        Op::Unbox(dst, a, kind) => {
            cells[usize::from(dst)] = kind.cell(vals.get(usize::from(a))?)?;
            return Some(());
        }
        Op::Field {
            dst,
            base,
            kind,
            optional,
            index,
        } => match vals.get(usize::from(base))? {
            Val::Struct(s) => {
                let value = s.fields.get(usize::from(index))?;
                if kind != Kind::Val {
                    cells[usize::from(dst)] = kind.cell(value)?;
                    return Some(());
                }
                (dst, value.clone())
            }
            Val::None if optional => (dst, Val::None),
            _ => return None,
        },
        Op::Payload {
            dst,
            kind,
            from,
            index,
        } => {
            let Val::Variant(v) = vals.get(usize::from(from))? else {
                return None;
            };
            let value = v.fields.get(usize::from(index))?;
            if kind != Kind::Val {
                cells[usize::from(dst)] = kind.cell(value)?;
                return Some(());
            }
            (dst, value.clone())
        }
        Op::Open { dst, pairs, len } => (dst, open(pairs, len as usize)),
        Op::Push { to, value, kind } => {
            let value = read(cells, vals, value, kind)?;
            open_list(vals.get_mut(usize::from(to))?)?.push(value);
            return Some(());
        }
        Op::PushEntry {
            to,
            key,
            key_kind,
            value,
            value_kind,
        } => {
            let key = read(cells, vals, key, key_kind)?;
            let value = read(cells, vals, value, value_kind)?;
            let Val::Map(map) = vals.get_mut(usize::from(to))? else {
                return None;
            };
            Rc::get_mut(map)?.entries.push((key, value));
            return Some(());
        }
        Op::Length(dst, a) => {
            let len = match vals.get(usize::from(a))? {
                Val::List(s) | Val::Set(s) => s.items.len(),
                Val::Map(m) => m.entries.len(),
                _ => return None,
            };
            cells[usize::from(dst)] = i64::try_from(len).ok()?;
            return Some(());
        }
        Op::Item {
            dst,
            kind,
            from,
            index,
        } => {
            let index = usize::try_from(cells[usize::from(index)]).ok()?;
            let (Val::List(s) | Val::Set(s)) = vals.get(usize::from(from))? else {
                return None;
            };
            let item = s.items.get(index)?;
            if kind != Kind::Val {
                cells[usize::from(dst)] = kind.cell(item)?;
                return Some(());
            }
            (dst, item.clone())
        }
        Op::Entry {
            key,
            key_kind,
            value,
            value_kind,
            from,
            index,
        } => {
            let index = usize::try_from(cells[usize::from(index)]).ok()?;
            let Val::Map(map) = vals.get(usize::from(from))? else {
                return None;
            };
            // The clone keeps the map while its entry is written beside it.
            let map = Rc::clone(map);
            let (k, v) = map.entries.get(index)?;
            write(cells, vals, key, key_kind, k)?;
            write(cells, vals, value, value_kind, v)?;
            return Some(());
        }
        _ => return None,
    };
    *vals.get_mut(usize::from(dst))? = value;
    Some(())
}

/// Starts a collection with room for `len` parts. What it takes of the limits
/// is counted when it is complete.
fn open(pairs: bool, len: usize) -> Val {
    let (depth, size, holds) = (0, Size::scalar(0), Holds::Known);
    match pairs {
        true => Val::Map(Rc::new(MapVal {
            entries: Vec::with_capacity(len),
            depth,
            size,
            holds,
        })),
        false => Val::List(Rc::new(Seq {
            items: Vec::with_capacity(len),
            depth,
            size,
            holds,
        })),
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
