//! The work of [`Op::Run`](super::code::Op::Run), which the functions of the
//! walk do, so that both charge the same.

use std::rc::Rc;

use super::super::call::Field;
use super::super::val::{Holds, Seq, Size, StructVal, Val};
use super::super::{Eval, R, collection_bytes};
use super::Machine;
use super::code::{Kind, Operand, Work};
use super::run::Place;
use crate::ast::BinaryOp;
use crate::check::types::StructId;
use crate::span::SourceSpan;

impl<'c> Eval<'c> {
    /// Builds a struct as [`Eval::new_struct`] does when nothing can stop it.
    /// Returns `None` before any change when something can.
    ///
    /// It needs no place, no labels and no list of operands. Together with
    /// the shared marks of [`Eval::all_set`] it takes a loop that replaces a
    /// struct from 290 to 180 ms for 3,000,000 rounds.
    pub(super) fn quick_struct(
        &mut self,
        id: StructId,
        args: &[Operand],
        machine: &mut Machine<'c>,
        at: &mut Place<'c, '_>,
    ) -> Option<Val> {
        let cells = machine.cells.get(at.base..)?;
        let vals = machine.vals.get_mut(at.vals..)?;
        let len = args.len() as u64;
        let steps = at.steps.saturating_add(len + len / 4);
        let bytes = self.bytes.saturating_add(collection_bytes(len));
        let mut depth = 0;
        let mut size = Size::scalar(self.c.types.struct_text(id));
        for arg in args {
            let inner = match arg.kind {
                Kind::Val => {
                    let value = vals.get(usize::from(arg.reg))?;
                    depth = depth.max(value.depth());
                    self.size(value)
                }
                _ => Size::scalar(0),
            };
            size.parts = size.parts.saturating_add(inner.parts);
            size.text = size.text.saturating_add(inner.text);
        }
        let depth = depth.saturating_add(1);
        let stops = steps > self.limits.steps
            || bytes > self.limits.value_bytes
            || len > self.limits.collection_len
            || depth > self.depth
            || self.deadline.is_some()
            || self.is_cancelled();
        if stops {
            return None;
        }
        at.steps = steps;
        self.bytes = bytes;
        let mut fields = Vec::with_capacity(args.len());
        for arg in args {
            let reg = usize::from(arg.reg);
            fields.push(match arg.kind {
                Kind::Val if arg.last => std::mem::replace(vals.get_mut(reg)?, Val::None),
                Kind::Val => vals.get(reg)?.clone(),
                kind => kind.value(*cells.get(reg)?),
            });
        }
        Some(Val::Struct(Rc::new(StructVal {
            id,
            decl: self.c.types.structs[id.index()].decl.unwrap_or(id),
            set: self.all_set(fields.len()),
            fields,
            depth,
            size,
            holds: Holds::Known,
        })))
    }

    /// Does `work` with the values of its operands.
    pub(super) fn work(&mut self, work: &Work, args: Vec<Val>, at: SourceSpan) -> R<Val> {
        match *work {
            Work::Whole(id) => self.new_struct(id, args, at),
            Work::Struct(id, ref fields) => {
                let def = self.c.types.structure(id);
                let mut values = vec![Field::Pending; def.fields.len()];
                for (&field, value) in fields.iter().zip(args) {
                    if let Some(slot) = values.get_mut(field) {
                        *slot = Field::Ready(value);
                    }
                }
                self.build(id, values, at)
            }
            Work::With(id, ref fields) => {
                let mut args = args.into_iter();
                let Some(Val::Struct(base)) = args.next() else {
                    return Err(self.bug(at.file, at.span, "a record update has no struct"));
                };
                self.updated(&base, id, fields.iter().copied().zip(args), at)
            }
            Work::List => match args.into_iter().next() {
                Some(Val::List(list)) => self.finish_list(list, at),
                _ => Err(self.wrong(at)),
            },
            Work::Set => {
                let mut list = self.built(args, at)?;
                self.new_set(std::mem::take(&mut list.items), at)
            }
            Work::Map | Work::SortBy => {
                let Some(Val::Map(map)) = args.into_iter().next() else {
                    return Err(self.wrong(at));
                };
                let mut map = Rc::try_unwrap(map).map_err(|_| self.wrong(at))?;
                let mut entries = std::mem::take(&mut map.entries);
                if matches!(work, Work::SortBy) {
                    return self.sorted(entries, at);
                }
                entries.shrink_to_fit();
                self.new_map(entries, at)
            }
            Work::Index => {
                let [base, key] = self.two(&args, at)?;
                self.indexed(base, key, at)
            }
            Work::Slice { start, end } => {
                let mut args = args.into_iter();
                let base = args.next().ok_or_else(|| self.wrong(at))?;
                let start = args.next().filter(|_| start);
                let end = args.next().filter(|_| end);
                self.sliced(base, [start, end], at)
            }
            Work::Concat => {
                let [a, b] = self.two(&args, at)?;
                self.concat(a, b, at)
            }
            Work::Builtin {
                builtin,
                ret,
                ref spans,
            } => {
                let spans = spans.iter().map(|&span| SourceSpan { span, ..at });
                let spans: Vec<SourceSpan> = spans.collect();
                self.applied(builtin, args, &spans, ret, at)
            }
            Work::Equal => {
                let [a, b] = self.two(&args, at)?;
                Ok(Val::Bool(self.equals(a, b, at)?))
            }
            Work::Order(op) => {
                let [a, b] = self.two(&args, at)?;
                self.charge_texts([a, b], at)?;
                let order = a.order(b);
                Ok(Val::Bool(match op {
                    BinaryOp::Lt => order.is_lt(),
                    BinaryOp::LtEq => order.is_le(),
                    BinaryOp::Gt => order.is_gt(),
                    _ => order.is_ge(),
                }))
            }
            Work::Returned {
                declared,
                body,
                ret,
            } => {
                let value = args.into_iter().next().unwrap_or(Val::None);
                self.returned(value, declared, (body, ret), at)
            }
        }
    }

    /// Returns the list that a loop built.
    fn built(&self, args: Vec<Val>, at: SourceSpan) -> R<Seq> {
        match args.into_iter().next() {
            Some(Val::List(list)) => Rc::try_unwrap(list).map_err(|_| self.wrong(at)),
            _ => Err(self.wrong(at)),
        }
    }

    fn two<'v>(&self, args: &'v [Val], at: SourceSpan) -> R<&'v [Val; 2]> {
        let two = args.try_into();
        two.map_err(|_| self.bug(at.file, at.span, "an operator is incomplete"))
    }
}
