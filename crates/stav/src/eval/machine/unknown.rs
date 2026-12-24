//! What a validation adds to the machine: registers whose value is unknown.
//!
//! A register of the second stack holds [`Val::Unknown`], and a cell has a
//! mark beside it. [`unknown`] looks at each instruction before the loop runs
//! it, so the instructions themselves know nothing of unknown operands. A
//! condition or a pattern that is unknown gives up the expression around it.
//! [`Eval::give_up`] then goes the way that the compiler wrote for the place.

use super::super::env::{Env, Slot, lookup};
use super::super::pattern::Matched;
use super::super::val::Val;
use super::super::{Eval, R, Stop};
use super::Machine;
use super::code::{Kind, Op, Open, PASSAGE, Reg, Tested, Then, WINDOW, Work};
use super::run::{COUNTED, Place, open_list};
use crate::ast::Pattern;
use crate::span::SourceSpan;

/// What the loop does with an instruction of a validation.
pub(super) enum Step {
    /// It runs it like one of an evaluation.
    Usual,
    /// The instruction is done.
    Done,
    Jump(u32),
    /// The instruction depends on an unknown value and has no result.
    GiveUp,
}

/// Does the part of `op` that an unknown operand changes. `marks` says which
/// `cells` of the window are unknown.
#[inline(never)]
pub(super) fn unknown(
    op: Op,
    marks: &mut [bool; WINDOW],
    cells: &mut [i64; WINDOW],
    vals: &mut [Val],
) -> Step {
    let is = |vals: &[Val], reg: Reg| matches!(vals.get(usize::from(reg)), Some(Val::Unknown));
    let marked = |marks: &[bool; WINDOW], reg: Reg| marks[usize::from(reg)];
    let deep = |marks: &[bool; WINDOW], vals: &[Val], reg: Reg, kind| match kind {
        Kind::Val => vals.get(usize::from(reg)).is_some_and(Val::holds_unknown),
        _ => marked(marks, reg),
    };
    let done = |unknown: bool| match unknown {
        true => Step::Done,
        false => Step::Usual,
    };
    let gives_up = |unknown: bool| match unknown {
        true => Step::GiveUp,
        false => Step::Usual,
    };
    match op {
        Op::Load(dst, _) | Op::Const(dst, _) | Op::Length(dst, _) => {
            mark((&mut *marks, &mut *vals), dst, Kind::Int, false)
        }
        Op::Global(dst, kind, _) => mark((&mut *marks, &mut *vals), dst, kind, false),
        Op::Unknown(dst, kind) => mark((&mut *marks, &mut *vals), dst, kind, true),
        Op::Move(dst, a)
        | Op::AddK(dst, a, _)
        | Op::SubK(dst, a, _)
        | Op::MulK(dst, a, _)
        | Op::RemK(dst, a, _)
        | Op::Neg(dst, a)
        | Op::NegFloat(dst, a) => {
            marks[usize::from(dst)] = marks[usize::from(a)];
            done(marks[usize::from(dst)])
        }
        Op::Add(dst, a, b)
        | Op::Sub(dst, a, b)
        | Op::Mul(dst, a, b)
        | Op::Div(dst, a, b)
        | Op::Rem(dst, a, b)
        | Op::AddFloat(dst, a, b)
        | Op::SubFloat(dst, a, b)
        | Op::MulFloat(dst, a, b)
        | Op::DivFloat(dst, a, b) => {
            marks[usize::from(dst)] = marks[usize::from(a)] || marks[usize::from(b)];
            done(marks[usize::from(dst)])
        }
        Op::Range(a, b) => {
            // The first jump of the loop looks at the bounds again.
            done(marked(marks, a) || marked(marks, b))
        }
        Op::JumpInt { a, b, .. } | Op::JumpFloat { a, b, .. } => {
            gives_up(marked(marks, a) || marked(marks, b))
        }
        Op::JumpLtK { a, .. }
        | Op::JumpGeK { a, .. }
        | Op::JumpEqK { a, .. }
        | Op::JumpNeK { a, .. } => gives_up(marked(marks, a)),
        Op::JumpNone { a, .. } | Op::JumpNotVariant { a, .. } => gives_up(is(vals, a)),
        Op::Known {
            a,
            kind,
            deep: true,
        } => match deep(marks, vals, a, kind) {
            true => Step::GiveUp,
            false => Step::Done,
        },
        Op::Known { a, kind, .. } => match (kind, marked(marks, a)) {
            (Kind::Val, _) if is(vals, a) => Step::GiveUp,
            (Kind::Bool | Kind::Int | Kind::Float, true) => Step::GiveUp,
            _ => Step::Done,
        },
        Op::JumpUnknown { a, to } => match is(vals, a) {
            true => Step::Jump(to),
            false => Step::Done,
        },
        Op::Mix(flag, a, kind) => {
            marks[usize::from(flag)] |= deep(marks, vals, a, kind);
            Step::Done
        }
        // The other pieces of the text still run.
        Op::Piece(a, kind) => done(deep(marks, vals, a, kind)),
        Op::Box(dst, a, _) => {
            let unknown = marked(marks, a);
            mark((&mut *marks, &mut *vals), dst, Kind::Val, unknown)
        }
        Op::Unbox(dst, a, kind) => {
            let unknown = is(vals, a);
            mark((&mut *marks, &mut *vals), dst, kind, unknown)
        }
        Op::Field {
            dst,
            base,
            kind,
            index,
            ..
        } => {
            let unknown = match vals.get(usize::from(base)) {
                Some(Val::Struct(s)) => {
                    matches!(s.fields.get(usize::from(index)), Some(Val::Unknown))
                }
                base => matches!(base, Some(Val::Unknown)),
            };
            mark((&mut *marks, &mut *vals), dst, kind, unknown)
        }
        Op::Payload {
            dst,
            kind,
            from,
            index,
        } => {
            let unknown = match vals.get(usize::from(from)) {
                Some(Val::Variant(v)) => {
                    matches!(v.fields.get(usize::from(index)), Some(Val::Unknown))
                }
                _ => false,
            };
            mark((&mut *marks, &mut *vals), dst, kind, unknown)
        }
        Op::Item {
            dst,
            kind,
            from,
            index,
        } => {
            let index = usize::try_from(cells[usize::from(index)]).ok();
            let unknown = match vals.get(usize::from(from)) {
                Some(Val::List(s) | Val::Set(s)) => {
                    matches!(index.and_then(|i| s.items.get(i)), Some(Val::Unknown))
                }
                _ => false,
            };
            mark((&mut *marks, &mut *vals), dst, kind, unknown)
        }
        Op::Entry {
            key,
            key_kind,
            value,
            value_kind,
            from,
            index,
        } => {
            mark((&mut *marks, &mut *vals), key, key_kind, false);
            let index = usize::try_from(cells[usize::from(index)]).ok();
            let entry = match vals.get(usize::from(from)) {
                Some(Val::Map(map)) => index.and_then(|i| map.entries.get(i)),
                _ => None,
            };
            let Some((name, Val::Unknown)) = entry else {
                return mark((&mut *marks, &mut *vals), value, value_kind, false);
            };
            // Only the value of an entry is ever unknown.
            let name = name.clone();
            match key_kind {
                Kind::Val => vals
                    .get_mut(usize::from(key))
                    .into_iter()
                    .for_each(|slot| *slot = name.clone()),
                kind => cells[usize::from(key)] = kind.cell(&name).unwrap_or_default(),
            }
            mark((&mut *marks, &mut *vals), value, value_kind, true)
        }
        Op::Push { to, value, kind } if kind != Kind::Val && marked(marks, value) => {
            let to = vals.get_mut(usize::from(to)).and_then(open_list);
            if let Some(items) = to {
                items.push(Val::Unknown);
            }
            Step::Done
        }
        _ => Step::Usual,
    }
}

/// Notes whether the target of an instruction is unknown.
fn mark(
    (marks, vals): (&mut [bool; WINDOW], &mut [Val]),
    dst: Reg,
    kind: Kind,
    unknown: bool,
) -> Step {
    match kind {
        Kind::Val if unknown => {
            if let Some(slot) = vals.get_mut(usize::from(dst)) {
                *slot = Val::Unknown;
            }
        }
        Kind::Val => {}
        _ => marks[usize::from(dst)] = unknown,
    }
    match unknown {
        true => Step::Done,
        false => Step::Usual,
    }
}

impl<'c> Eval<'c> {
    /// Leaves the expression whose value the instruction at the place makes
    /// unknown, and goes on after it, or ends the function around it when the
    /// code that is left out may return from it.
    #[cold]
    #[inline(never)]
    pub(super) fn give_up<'k>(
        &mut self,
        machine: &mut Machine<'k>,
        at: &mut Place<'k, '_>,
    ) -> R<()> {
        let code = at.code;
        let found = code.unsure.as_deref().and_then(|unsure| {
            let place = unsure
                .places
                .binary_search_by_key(&at.pc, |place| place.pc as usize);
            Some((unsure, unsure.places.get(place.ok()?)?))
        });
        let Some((unsure, place)) = found else {
            return Err(self.no_end(at));
        };
        let tree = self.tree(code.file);
        let mut next = place.way;
        loop {
            let Some(way) = unsure.ways.get(next as usize) else {
                return Err(self.no_end(at));
            };
            let skipped = unsure.skipped.get(way.skipped.range()).unwrap_or_default();
            let skipped = skipped.iter().filter_map(|&node| tree.node(node));
            let returns = match self.left_out(code.unit, skipped) {
                Ok(_) => false,
                Err(Stop::Return(_)) => true,
                Err(stop) => return Err(stop),
            };
            match way.then {
                // The compiler wrote no way out of the function.
                Then::Return if next == way.level => return Err(self.no_end(at)),
                Then::Return => next = way.level,
                _ if returns => next = way.level,
                Then::Up(around) => next = around,
                Then::Give {
                    dst,
                    kind,
                    to,
                    kept,
                } => {
                    let open = place.open.beyond(kept);
                    machine.forget(Open::Texts, open.texts);
                    machine.forget(Open::Maps, open.maps);
                    machine.forget(Open::Hosted, open.hosted);
                    machine.forget(Open::Envs, open.envs);
                    // The instruction may have left a value in the passage.
                    let passage = machine.vals.iter_mut().skip(at.vals + PASSAGE);
                    let len = code.vals.saturating_sub(PASSAGE).min(WINDOW - PASSAGE);
                    passage.take(len).for_each(|value| *value = Val::None);
                    let written = machine.put((at.base, at.vals), dst, kind, Val::Unknown);
                    if written.is_none() {
                        return Err(self.no_end(at));
                    }
                    at.pc = to as usize;
                    at.careful = Some(COUNTED);
                    return Ok(());
                }
            }
        }
    }

    /// Returns the result of [`Op::Matches`] for `value`, and fills the
    /// registers of the names when the pattern matches.
    pub(super) fn test<'k>(
        &mut self,
        machine: &mut Machine<'k>,
        at: &mut Place<'k, '_>,
        tested: &Tested,
        value: &Val,
    ) -> R<Val> {
        let node = self.tree(at.code.file).node(tested.node);
        let Some(pattern) = node.and_then(Pattern::cast) else {
            return Err(self.no_end(at));
        };
        let mut env = Env::default();
        match self.matches(at.code.unit, pattern, value, tested.ty, &mut env) {
            Matched::Unknown => return Ok(Val::Unknown),
            Matched::No => return Ok(Val::Bool(false)),
            Matched::Yes => {}
        }
        for &(id, reg, kind) in &tested.binds {
            let Some(Slot::Ready(value)) = lookup(&env, id) else {
                return Err(self.no_end(at));
            };
            let written = machine.put((at.base, at.vals), reg, kind, value.clone());
            if written.is_none() {
                return Err(self.no_end(at));
            }
        }
        Ok(Val::Bool(true))
    }

    /// Returns the result of `work` when an unknown among `args` decides it,
    /// or `None` when the work runs as usual.
    pub(super) fn unknown_work(
        &mut self,
        work: &Work,
        args: &[Val],
        at: SourceSpan,
    ) -> Option<R<Val>> {
        let first = matches!(args.first(), Some(Val::Unknown));
        let any = args.iter().any(Val::holds_unknown);
        let unknown = match work {
            Work::Equal | Work::Order(_) => any,
            Work::Concat => any && !matches!(args, [Val::List(_), Val::List(_)]),
            Work::Builtin { builtin, .. } if any => {
                return self.unknown_builtin(*builtin, args, at);
            }
            Work::With(..)
            | Work::Symbol(_)
            | Work::Apply(..)
            | Work::Each(..)
            | Work::Member { .. }
            | Work::Is(_)
            | Work::Like(_) => first,
            Work::Made(_) if first => {
                self.machine.texts.pop();
                true
            }
            Work::Entries if first => {
                self.machine.maps.pop();
                true
            }
            // The map gets no entry, and is unknown at its end.
            Work::Insert { .. } if first => return Some(Ok(Val::None)),
            _ => false,
        };
        unknown.then_some(Ok(Val::Unknown))
    }
}
