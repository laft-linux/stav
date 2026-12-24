//! The registers past the window of a frame.
//!
//! An instruction names a register with one byte, so that it takes eight bytes
//! and the loop of the machine reads the window without checking bounds. The
//! compiler numbers registers without a limit instead. An instruction that uses
//! one past the window gets a register of the passage at its end, with an
//! [`Op::Fetch`] before the instruction and an [`Op::Store`] after it.

use super::code::{Kind, Op, PASSAGE, Reg, Register};

/// What an instruction does with a register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Use {
    Read,
    /// Reads a value and leaves none.
    Take,
    /// Reads and writes.
    Change,
    Write,
}

/// A register past the window that an instruction uses.
pub(super) struct Far {
    near: Reg,
    slot: Register,
    kind: Kind,
    used: Use,
}

impl Far {
    /// Returns the instruction that has to come before.
    pub(super) fn before(&self) -> Option<Op> {
        (self.used != Use::Write).then_some(Op::Fetch {
            dst: self.near,
            kind: self.kind,
            last: self.used != Use::Read,
            from: self.slot,
        })
    }

    /// Returns the instruction that has to come after.
    pub(super) fn after(&self) -> Option<Op> {
        match (self.used, self.kind) {
            (Use::Write | Use::Change, kind) => Some(Op::Store {
                from: self.near,
                kind,
                to: self.slot,
            }),
            // A copy that stays would keep a list from growing in place.
            (Use::Read, Kind::Val) => Some(Op::Nothing(self.near)),
            _ => None,
        }
    }
}

impl Op<Register> {
    /// Returns the instruction that the machine runs, when all of its
    /// registers are in the window.
    #[inline(always)]
    pub(super) fn inside(self) -> Op {
        self.with(|slot, _, _| slot.to_le_bytes()[0])
    }

    /// Returns the instruction that the machine runs, and adds the registers
    /// past the window that it uses to `far`.
    pub(super) fn near(self, far: &mut Vec<Far>) -> Op {
        self.with(|slot, kind, used| {
            Reg::try_from(slot).unwrap_or_else(|_| {
                let same = |far: &&Far| (far.kind == Kind::Val) == (kind == Kind::Val);
                let count = far.iter().filter(same).count();
                // No instruction uses more registers than the passage has.
                let near = Reg::try_from(PASSAGE + count).unwrap_or(Reg::MAX);
                far.push(Far {
                    near,
                    slot,
                    kind,
                    used,
                });
                near
            })
        })
    }

    /// Returns the instruction with the names that `name` gives its registers.
    #[inline(always)]
    fn with(self, mut name: impl FnMut(Register, Kind, Use) -> Reg) -> Op {
        use Kind::Val;
        use Use::{Change, Read, Take, Write};
        /// The kind of a register whose number the instruction does not look at.
        const CELL: Kind = Kind::Int;
        macro_rules! cells {
            ($op:ident, $dst:expr, $a:expr) => {
                Op::$op(name($dst, CELL, Write), name($a, CELL, Read))
            };
            ($op:ident, $dst:expr, $a:expr, constant $k:expr) => {
                Op::$op(name($dst, CELL, Write), name($a, CELL, Read), $k)
            };
            ($op:ident, $dst:expr, $a:expr, $b:expr) => {
                Op::$op(
                    name($dst, CELL, Write),
                    name($a, CELL, Read),
                    name($b, CELL, Read),
                )
            };
        }
        match self {
            Op::Charge { steps, depth } => Op::Charge { steps, depth },
            Op::Load(dst, k) => Op::Load(name(dst, CELL, Write), k),
            Op::Const(dst, index) => Op::Const(name(dst, CELL, Write), index),
            Op::Move(dst, a) => cells!(Move, dst, a),
            Op::Add(dst, a, b) => cells!(Add, dst, a, b),
            Op::Sub(dst, a, b) => cells!(Sub, dst, a, b),
            Op::Mul(dst, a, b) => cells!(Mul, dst, a, b),
            Op::Div(dst, a, b) => cells!(Div, dst, a, b),
            Op::Rem(dst, a, b) => cells!(Rem, dst, a, b),
            Op::AddK(dst, a, k) => cells!(AddK, dst, a, constant k),
            Op::SubK(dst, a, k) => cells!(SubK, dst, a, constant k),
            Op::MulK(dst, a, k) => cells!(MulK, dst, a, constant k),
            Op::RemK(dst, a, k) => cells!(RemK, dst, a, constant k),
            Op::Neg(dst, a) => cells!(Neg, dst, a),
            Op::AddFloat(dst, a, b) => cells!(AddFloat, dst, a, b),
            Op::SubFloat(dst, a, b) => cells!(SubFloat, dst, a, b),
            Op::MulFloat(dst, a, b) => cells!(MulFloat, dst, a, b),
            Op::DivFloat(dst, a, b) => cells!(DivFloat, dst, a, b),
            Op::NegFloat(dst, a) => cells!(NegFloat, dst, a),
            Op::Jump { to } => Op::Jump { to },
            Op::JumpInt { test, a, b, to } => {
                let (a, b) = (name(a, CELL, Read), name(b, CELL, Read));
                Op::JumpInt { test, a, b, to }
            }
            Op::JumpFloat { test, a, b, to } => {
                let (a, b) = (name(a, CELL, Read), name(b, CELL, Read));
                Op::JumpFloat { test, a, b, to }
            }
            Op::JumpLtK { a, k, to } => {
                let a = name(a, CELL, Read);
                Op::JumpLtK { a, k, to }
            }
            Op::JumpGeK { a, k, to } => {
                let a = name(a, CELL, Read);
                Op::JumpGeK { a, k, to }
            }
            Op::JumpEqK { a, k, to } => {
                let a = name(a, CELL, Read);
                Op::JumpEqK { a, k, to }
            }
            Op::JumpNeK { a, k, to } => {
                let a = name(a, CELL, Read);
                Op::JumpNeK { a, k, to }
            }
            Op::Range(a, b) => Op::Range(name(a, CELL, Read), name(b, CELL, Read)),
            Op::Loop { counter, end, to } => Op::Loop {
                counter: name(counter, CELL, Change),
                end: name(end, CELL, Read),
                to,
            },
            Op::Nothing(dst) => Op::Nothing(name(dst, Val, Write)),
            Op::Copy(dst, a) => Op::Copy(name(dst, Val, Write), name(a, Val, Read)),
            Op::Take(dst, a) => Op::Take(name(dst, Val, Write), name(a, Val, Take)),
            Op::Box(dst, a, kind) => Op::Box(name(dst, Val, Write), name(a, kind, Read), kind),
            Op::Unbox(dst, a, kind) => Op::Unbox(name(dst, kind, Write), name(a, Val, Read), kind),
            Op::Field {
                dst,
                base,
                kind,
                optional,
                index,
            } => Op::Field {
                dst: name(dst, kind, Write),
                base: name(base, Val, Read),
                kind,
                optional,
                index,
            },
            Op::Open { dst, pairs, len } => {
                let dst = name(dst, Val, Write);
                Op::Open { dst, pairs, len }
            }
            Op::Push { to, value, kind } => Op::Push {
                to: name(to, Val, Change),
                value: name(value, kind, Take),
                kind,
            },
            Op::PushEntry {
                to,
                key,
                key_kind,
                value,
                value_kind,
            } => Op::PushEntry {
                to: name(to, Val, Change),
                key: name(key, key_kind, Take),
                key_kind,
                value: name(value, value_kind, Take),
                value_kind,
            },
            Op::Length(dst, a) => Op::Length(name(dst, CELL, Write), name(a, Val, Read)),
            Op::Item {
                dst,
                kind,
                from,
                index,
            } => Op::Item {
                dst: name(dst, kind, Write),
                kind,
                from: name(from, Val, Read),
                index: name(index, CELL, Read),
            },
            Op::Entry {
                key,
                key_kind,
                value,
                value_kind,
                from,
                index,
            } => Op::Entry {
                key: name(key, key_kind, Write),
                key_kind,
                value: name(value, value_kind, Write),
                value_kind,
                from: name(from, Val, Read),
                index: name(index, CELL, Read),
            },
            Op::OpenText => Op::OpenText,
            Op::Text(text) => Op::Text(text),
            Op::Piece(a, kind) => Op::Piece(name(a, kind, Read), kind),
            Op::OpenMap => Op::OpenMap,
            Op::Payload {
                dst,
                kind,
                from,
                index,
            } => Op::Payload {
                dst: name(dst, kind, Write),
                kind,
                from: name(from, Val, Read),
                index,
            },
            Op::JumpNotVariant { a, variant, to } => {
                let a = name(a, Val, Read);
                Op::JumpNotVariant { a, variant, to }
            }
            Op::JumpUnlike { a, literal, to } => {
                let a = name(a, Val, Read);
                Op::JumpUnlike { a, literal, to }
            }
            Op::Forget(open, count) => Op::Forget(open, count),
            Op::Scope => Op::Scope,
            Op::Bind(a, kind, id) => Op::Bind(name(a, kind, Read), kind, id),
            Op::Release { from, len } => Op::Release { from, len },
            Op::Fetch {
                dst,
                kind,
                last,
                from,
            } => Op::Fetch {
                dst: name(dst, kind, Write),
                kind,
                last,
                from,
            },
            Op::Store { from, kind, to } => Op::Store {
                from: name(from, kind, Take),
                kind,
                to,
            },
            Op::Leave(a) => Op::Leave(name(a, Val, Take)),
            Op::Never => Op::Never,
            Op::JumpNone { a, to } => {
                let a = name(a, Val, Read);
                Op::JumpNone { a, to }
            }
            Op::Run(dst, kind, site) => Op::Run(name(dst, kind, Write), kind, site),
            Op::Global(dst, kind, g) => Op::Global(name(dst, kind, Write), kind, g),
            Op::Refine(a, kind, refined) => Op::Refine(name(a, kind, Read), kind, refined),
            Op::Default(dst, kind, of) => Op::Default(name(dst, kind, Write), kind, of),
            Op::Unchecked(g) => Op::Unchecked(g),
            Op::Call {
                dst,
                kind,
                args,
                call,
            } => Op::Call {
                dst: name(dst, kind, Write),
                kind,
                args,
                call,
            },
            Op::Known { a, kind, deep } => {
                let a = name(a, kind, Read);
                Op::Known { a, kind, deep }
            }
            Op::Mix(flag, a, kind) => Op::Mix(name(flag, CELL, Change), name(a, kind, Read), kind),
            Op::Unknown(dst, kind) => Op::Unknown(name(dst, kind, Write), kind),
            Op::JumpUnknown { a, to } => {
                let a = name(a, Val, Read);
                Op::JumpUnknown { a, to }
            }
            Op::Matches(dst, tested) => Op::Matches(name(dst, CELL, Write), tested),
            Op::Return(a) => Op::Return(name(a, CELL, Read)),
            Op::ReturnVal(a) => Op::ReturnVal(name(a, Val, Take)),
            Op::ReturnRefined(a, kind) => Op::ReturnRefined(name(a, kind, Take), kind),
        }
    }
}
