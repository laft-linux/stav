//! The work of [`Op::Run`](super::code::Op::Run), which charges or builds.

use std::rc::Rc;

use super::super::call::{Field, Through};
use super::super::env::Env;
use super::super::expr::Cx;
use super::super::pattern::variant_fields;
use super::super::val::{FnVal, Holds, Seq, Size, StructVal, Val};
use super::super::{Eval, R, collection_bytes};
use super::Machine;
use super::code::{Code, Kind, Made, Operand, Work};
use super::run::Place;
use crate::ast::{BinaryOp, Expr};
use crate::check::model::{Fact, Meaning, UnitId};
use crate::check::types::{StructId, TypeId};
use crate::span::SourceSpan;

impl<'c> Eval<'c> {
    /// Builds a struct as [`Eval::new_struct`] does when nothing can stop it.
    /// Returns `None` before any change when something can.
    ///
    /// It needs no place, no labels and no list of operands. Without them, and
    /// without marks for a struct whose fields are all set, a loop that
    /// replaces a struct takes 180 instead of 290 ms for 3,000,000 rounds.
    pub(super) fn quick_struct(
        &mut self,
        id: StructId,
        args: &[Operand],
        machine: &mut Machine,
        at: &mut Place<'_, '_>,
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
                    let value = vals.get(arg.reg as usize)?;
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
            let reg = arg.reg as usize;
            fields.push(match arg.kind {
                Kind::Val if arg.last => std::mem::replace(vals.get_mut(reg)?, Val::None),
                Kind::Val => vals.get(reg)?.clone(),
                kind => kind.value(*cells.get(reg)?),
            });
        }
        Some(Val::Struct(Rc::new(StructVal {
            id,
            decl: self.c.types.structs[id.index()].decl.unwrap_or(id),
            set: None,
            fields,
            depth,
            size,
            holds: Holds::Known,
        })))
    }

    /// Does what [`Eval::work`] does for a short text of the source, a part of a
    /// value or a comparison of two short texts, when nothing can stop it.
    /// Returns `None` before any change for other work, and when something can.
    ///
    /// Like [`Eval::quick_struct`] it needs neither a place nor a list of
    /// operands, which take several times as long as the work itself.
    pub(super) fn quick_work(
        &mut self,
        (code, work): (&Code, &Work),
        args: &[Operand],
        machine: &mut Machine,
        at: &mut Place<'_, '_>,
    ) -> Option<Val> {
        let vals = machine.vals.get_mut(at.vals..)?;
        match *work {
            Work::Literal(text, Made::Str) => {
                let text = code.text(text);
                let len = text.len() as u64;
                let bytes = self.bytes.saturating_add(len);
                let limits = &self.limits;
                if len >= 64 || len > limits.string_bytes || bytes > limits.value_bytes {
                    return None;
                }
                self.bytes = bytes;
                Some(Val::Str(text.into()))
            }
            Work::Member {
                index,
                optional: false,
            } => {
                let [arg] = args else { return None };
                match vals.get(arg.reg as usize)? {
                    Val::Struct(s) if !arg.last => s.fields.get(index).cloned(),
                    _ => None,
                }
            }
            Work::Equal => {
                let [a, b] = args else { return None };
                if a.kind != Kind::Val || b.kind != Kind::Val {
                    return None;
                }
                let (first, second) = (vals.get(a.reg as usize)?, vals.get(b.reg as usize)?);
                let (Val::Str(x), Val::Str(y)) = (first, second) else {
                    return None;
                };
                // Longer texts take more than the one step of the pair.
                let steps = at.steps.saturating_add(1);
                let stops = steps > self.limits.steps
                    || x.len() >= 64
                    || self.deadline.is_some()
                    || self.is_cancelled();
                if stops {
                    return None;
                }
                let equal = x == y;
                at.steps = steps;
                for arg in args.iter().filter(|arg| arg.last) {
                    vals[arg.reg as usize] = Val::None;
                }
                Some(Val::Bool(equal))
            }
            _ => None,
        }
    }

    /// Does `work` with the values of its operands. Only the outermost code of
    /// a run has something `around` it, and only that code can read `self`.
    pub(super) fn work(
        &mut self,
        (code, work): (&Code, &Work),
        args: Vec<Val>,
        around: Option<&Cx<'_>>,
        at: SourceSpan,
    ) -> R<Val> {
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
            Work::Literal(text, made) => self.made(code.text(text), made, at),
            Work::Made(made) => {
                let text = self.tables.machine.side().texts.pop();
                let text = text.ok_or_else(|| self.wrong(at))?;
                self.made(text, made, at)
            }
            Work::Bytes(ref bytes) => self.new_bytes(bytes, at),
            Work::FnName(g) => self.fn_name(g, at),
            Work::Symbol(id) => match args.into_iter().next() {
                Some(Val::Str(text)) => self.symbol(id, &text, at),
                _ => Err(self.wrong(at)),
            },
            Work::Call(g) => self.call_global(g, &args, at),
            Work::Member { index, optional } => {
                let part = match args.first() {
                    Some(Val::Struct(s)) => s.fields.get(index).cloned(),
                    Some(Val::Variant(v)) => v.fields.get(index).cloned(),
                    Some(Val::None) if optional => Some(Val::None),
                    _ => None,
                };
                part.ok_or_else(|| self.wrong(at))
            }
            Work::Is(variant) => {
                let of = args
                    .first()
                    .and_then(|value| variant_fields(value, variant));
                Ok(Val::Bool(of.is_some()))
            }
            Work::Like(ref like) => Ok(Val::Bool(args.first().is_some_and(|v| like.holds(v)))),
            Work::Variant(sum, variant, ref given) => {
                let payload = given.as_ref().map(|given| (args, given.clone()));
                self.new_variant_set(sum, variant, payload, at)
            }
            Work::Lambda(unit, node) => {
                let env = self.captured(at)?;
                Ok(Val::Fn(Rc::new(FnVal::Lambda { unit, node, env })))
            }
            Work::Part(unit, node) => {
                let Expr::Part(part) = self.expr_at(unit, node)? else {
                    return Err(self.wrong(at));
                };
                let cx = Cx {
                    unit,
                    file: at.file,
                    env: self.captured(at)?,
                    frames: &[],
                };
                self.part(&cx, part)
            }
            Work::SelfField(read) => {
                let cx = around.ok_or_else(|| self.wrong(at))?;
                self.self_read(cx, read, at)
            }
            Work::Late(id) => {
                let cx = around.ok_or_else(|| self.wrong(at))?;
                self.local(cx, id, at)
            }
            Work::Path(ref meaning) => self.path_value(meaning, at),
            Work::HostFn(id) => Ok(Val::Fn(Rc::new(FnVal::Host(id)))),
            Work::Apply(unit, node, ty) => {
                let args_at = match self.fact(unit, node) {
                    Fact::Expr(fact) => match &fact.meaning {
                        Meaning::Call(call) => &call.args[..],
                        _ => return Err(self.wrong(at)),
                    },
                    _ => return Err(self.wrong(at)),
                };
                self.applied_to(args, (ty, unit, args_at), at)
            }
            Work::Each(unit, ty) => self.applied_to(args, (ty, unit, &[]), at),
            Work::Hosted(ty) => {
                let value = args.first().ok_or_else(|| self.wrong(at))?;
                let value = self.host_value(ty, value, at)?;
                self.tables.machine.side().hosted.push(value);
                Ok(Val::None)
            }
            Work::HostCall(id, ref spans) => {
                let count = self.c.host_fns.function(id).params.len();
                let first = self.tables.machine.side().hosted.len().checked_sub(count);
                let first = first.ok_or_else(|| self.wrong(at))?;
                let given = self.tables.machine.side().hosted.split_off(first);
                let spans = spans.iter().map(|&span| SourceSpan { span, ..at });
                self.host_call(id, given, args.into_iter().zip(spans), at)
            }
            Work::Rethrow(ret) => match args.first() {
                Some(Val::Variant(v)) => self.rethrown(v, ret, at),
                _ => Err(self.wrong(at)),
            },
            Work::Insert { key, computed } => {
                self.step(at)?;
                let [Some(name), Some(value)] = two(args) else {
                    return Err(self.wrong(at));
                };
                let mut maps = std::mem::take(&mut self.tables.machine.side().maps);
                let entries = maps.last_mut().ok_or_else(|| self.wrong(at))?;
                let key = SourceSpan { span: key, ..at };
                let result = self.insert(entries, (name, value), computed, key);
                self.tables.machine.side().maps = maps;
                result.map(|()| Val::None)
            }
            Work::Entries => {
                let entries = self.tables.machine.side().maps.pop().unwrap_or_default();
                self.new_map(entries.into_iter().map(|(k, v)| (k.0, v)).collect(), at)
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

    /// Returns the environment that a value made here captures.
    fn captured(&self, at: SourceSpan) -> R<Env> {
        let side = self.tables.machine.side.as_ref();
        let env = side.and_then(|side| side.envs.last().cloned());
        env.ok_or_else(|| self.wrong(at))
    }

    /// Calls the first of `args` with the others.
    fn applied_to(
        &mut self,
        args: Vec<Val>,
        (ty, unit, args_at): (TypeId, UnitId, &[Option<usize>]),
        at: SourceSpan,
    ) -> R<Val> {
        let through = Through {
            ty,
            place: (unit, at.file),
            args: args_at,
        };
        let mut args = args.into_iter();
        match args.next() {
            Some(Val::Fn(f)) => self.apply(&f, args.collect(), through, at),
            _ => Err(self.bug(at.file, at.span, "a called value is not a function")),
        }
    }

    /// Makes a value of a text. Its length is checked when it was written in
    /// pieces.
    fn made<T: AsRef<str> + Into<Rc<str>>>(
        &mut self,
        text: T,
        made: Made,
        at: SourceSpan,
    ) -> R<Val> {
        match made {
            Made::Str => self.new_str(text, at),
            Made::Symbol(id) => self.symbol(id, text.as_ref(), at),
            Made::Reference(target) => Ok(self.reference(target, text.as_ref().to_owned(), at)),
            Made::Key(sum) => self.map_key(sum, text, at),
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

fn two(args: Vec<Val>) -> [Option<Val>; 2] {
    let mut args = args.into_iter();
    [args.next(), args.next()]
}
