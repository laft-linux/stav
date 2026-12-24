//! Calls of functions, variants, constructors and function values, and
//! complete struct values with their defaults.

use std::collections::HashMap;
use std::rc::Rc;

use super::Stop;
use super::body::Written;
use super::env::{Env, Slot, bind};
use super::expr::Cx;
use super::merge::Frame;
use super::val::{FnVal, MapVal, Seq, StructVal, Val, VariantVal};
use super::{Called, Eval, R, grow};
use crate::ast;
use crate::check::FileId;
use crate::check::decls::GlobalKind;
use crate::check::model::{CallFact, Callee, Fact, Meaning, Read, UnitId};
use crate::check::types::{GlobalId, HostId, ParamDef, StructId, Type, TypeId};
use crate::diagnostic::{Diagnostic, Label};
use crate::host_fn::{AdapterError, CallCx, HostValue};
use crate::record::Call;
use crate::span::SourceSpan;
use crate::syntax::NodeKind;

/// A struct value being built, whose defaults may read its other fields
/// through `self`.
#[derive(Debug)]
pub(crate) struct Building {
    id: StructId,
    fields: Vec<Field>,
}

/// A field of a struct value being built.
#[derive(Debug, Clone)]
pub(crate) enum Field {
    Ready(Val),
    Pending,
    Busy,
}

/// The expression through which a function value is called. The refinements
/// of its type hold for the arguments and the result, besides those that the
/// function declares.
#[derive(Clone, Copy)]
pub(crate) struct Through<'a> {
    /// The type of the expression.
    pub(crate) ty: TypeId,
    /// The unit and the file of the call.
    pub(crate) place: (UnitId, FileId),
    /// The nodes of the arguments, which are none when a built-in function
    /// makes the call.
    pub(crate) args: &'a [Option<usize>],
}

impl<'c> Eval<'c> {
    /// Evaluates a call. With `parts`, a call of a variant with payload
    /// also records where each argument was written.
    pub(crate) fn call(
        &mut self,
        cx: &Cx<'_>,
        call: ast::Call<'c>,
        fact: &CallFact,
        at: SourceSpan,
        parts: Option<&mut Vec<(String, Written)>>,
    ) -> R<Val> {
        match fact.callee {
            Callee::Global(g) => {
                if self.validation.is_some() && self.unchecked_fn(g).is_some() {
                    for node in fact.args.iter().flatten() {
                        let e = self.expr_at(cx.unit, *node)?;
                        self.expr(cx, e)?;
                    }
                    return Ok(Val::Unknown);
                }
                self.checked_fn(g, at)?;
                let sig = match &self.c.globals[g.index()].kind {
                    GlobalKind::Fn(sig) => sig,
                    GlobalKind::Let(_) => {
                        return Err(self.bug(
                            cx.file,
                            at.span,
                            "a call of a `let` is not a function",
                        ));
                    }
                };
                let file = self.c.globals[g.index()].file;
                let (args, _) =
                    self.arguments(cx, (file, &sig.params), &fact.args, at, None, false)?;
                let value = self.call_global(g, args, at)?;
                self.returned(value, sig.ret, (fact.body_ret, fact.ret), at)
            }
            Callee::Variant { sum, variant } => {
                let def = &self.c.types.sum(sum).variants[variant];
                let Some(params) = &def.fields else {
                    return self.new_variant(sum, variant, None, at);
                };
                let file = self.c.types.sum(sum).file;
                let payload = self.arguments(cx, (file, params), &fact.args, at, parts, true)?;
                self.new_variant_set(sum, variant, Some(payload), at)
            }
            Callee::Builtin(b) => self.builtin(cx, b, &fact.args, at, fact.ret),
            Callee::Host(h) => {
                let function = self.c.host_fns.function(h);
                let params = &function.params;
                if fact.args.len() != params.len() {
                    return Err(self.bug(
                        cx.file,
                        at.span,
                        "a host call has the wrong number of arguments",
                    ));
                }
                let mut args = Vec::with_capacity(params.len());
                let mut cost_inputs = Vec::new();
                for (param, node) in params.iter().zip(&fact.args) {
                    let Some(node) = *node else {
                        return Err(self.bug(
                            cx.file,
                            at.span,
                            "a host call has an argument without a value",
                        ));
                    };
                    let e = self.expr_at(cx.unit, node)?;
                    let value = self.expr(cx, e)?;
                    if self.validation.is_some() {
                        continue;
                    }
                    let value_at = cx.at(e.syntax().span());
                    args.push(self.host_value(*param, &value, value_at)?);
                    if function.callable.cost.is_some() {
                        cost_inputs.push((value, value_at));
                    }
                }
                if self.validation.is_some() {
                    return Ok(Val::Unknown);
                }
                self.host_call(h, args, cost_inputs, at)
            }
            Callee::Constructor(s) => {
                let Some(Some(node)) = fact.args.first() else {
                    return Err(self.bug(cx.file, at.span, "a constructor has no argument"));
                };
                let e = self.expr_at(cx.unit, *node)?;
                match self.expr(cx, e)? {
                    Val::Str(text) => self.symbol(s, &text, cx.at(e.syntax().span())),
                    Val::Unknown => Ok(Val::Unknown),
                    _ => Err(self.bug(cx.file, at.span, "a constructor argument is not a string")),
                }
            }
            Callee::Value => {
                let Some(callee) = call.callee() else {
                    return Err(self.bug(cx.file, at.span, "a call has no callee"));
                };
                let f = match self.expr(cx, callee)? {
                    Val::Fn(f) => Some(f),
                    Val::Unknown => None,
                    _ => {
                        return Err(self.bug(cx.file, at.span, "a called value is not a function"));
                    }
                };
                let mut args = Vec::new();
                for node in fact.args.iter().flatten() {
                    let e = self.expr_at(cx.unit, *node)?;
                    args.push(self.expr(cx, e)?);
                }
                match f {
                    Some(f) => {
                        let through = Through {
                            ty: self.static_type(cx.unit, callee.syntax().index()),
                            place: (cx.unit, cx.file),
                            args: &fact.args,
                        };
                        self.apply(&f, args, through, at)
                    }
                    None => Ok(Val::Unknown),
                }
            }
        }
    }

    /// Gives the result of a call, which was checked for the type `declared`,
    /// the types of the call: `body`, that of the body, and then `ret`.
    pub(super) fn returned(
        &mut self,
        value: Val,
        declared: TypeId,
        (body, ret): (TypeId, TypeId),
        at: SourceSpan,
    ) -> R<Val> {
        self.refine_nominals(ret, declared, &value, at)?;
        // The declared result decides, but where it is `Data` only the type of
        // the body names the instantiations inside the value.
        let value = if body == TypeId::ERROR || body == ret {
            value
        } else {
            self.instantiate(value, body, at)?
        };
        self.instantiate(value, ret, at)
    }

    /// Returns the stop of a panic in the code of a host function, which is
    /// `E0615` with the panic's message when it carries one.
    fn host_panic(
        &self,
        module: &str,
        name: &str,
        payload: &(dyn std::any::Any + Send),
        at: SourceSpan,
    ) -> super::Stop {
        let reason = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("no message");
        self.stop(
            at,
            Diagnostic::error(
                "E0615",
                at.span,
                format!("the host function `{module}::{name}` panicked: {reason}"),
            ),
        )
    }

    /// Converts the value of one argument of a host function to the form the
    /// closure receives.
    pub(super) fn host_value(&mut self, ty: TypeId, value: &Val, at: SourceSpan) -> R<HostValue> {
        if matches!(self.c.types.get(self.c.types.peel(ty)), Type::Opaque(_)) {
            let Val::Capability(capability) = value else {
                return Err(self.bug(
                    at.file,
                    at.span,
                    "an opaque parameter received a value that is no capability",
                ));
            };
            return Ok(HostValue::Capability(capability.clone()));
        }
        match self.host_view(ty, value, at) {
            Ok(value) => Ok(HostValue::Data(value)),
            Err(super::input::Failure::Stopped(stop)) => Err(stop),
            Err(super::input::Failure::Mismatch(reason)) => Err(self.bug(
                at.file,
                at.span,
                &format!("the argument of a host function does not fit its parameter: {reason}"),
            )),
        }
    }

    /// Standard list and map adapters build slots before converting their children.
    pub(crate) fn checks_typed_storage(&self, ty: TypeId) -> bool {
        let types = &self.c.types;
        let ty = types.unwrap_option(ty).unwrap_or(ty);
        match types.get(types.peel(ty)) {
            Type::List(item) | Type::Map(_, item) => self.may_hold_bytes(*item, true),
            _ => false,
        }
    }

    /// Returns whether the checked type can hold bytes in its stored fields.
    /// Typed adapters can also receive bytes through a declared `Data` element.
    pub(crate) fn may_hold_bytes(&self, ty: TypeId, include_data: bool) -> bool {
        self.c.byte_types.may_hold_bytes(ty, include_data)
    }

    /// Checks the cumulative minimum cost of the intermediate Rust conversion.
    /// The evaluator charges the corresponding constructors once it consumes it.
    pub(crate) fn typed_storage_check(
        &self,
        at: SourceSpan,
    ) -> impl FnMut(u32, usize, usize) -> R<()> + '_ {
        let mut check = self.argument_storage_check(at);
        move |depth, slots, payload| check(depth, slots, payload, None)
    }

    /// Shares the cost of stored values and surplus field scans across arguments.
    pub(crate) fn argument_storage_check(
        &self,
        at: SourceSpan,
    ) -> impl FnMut(u32, usize, usize, Option<(TypeId, usize)>) -> R<()> + '_ {
        let mut steps = 0u64;
        let mut bytes = 0u64;
        move |depth, slots, payload, fields| {
            self.check_cancelled(at)?;
            self.check_collection(slots, depth, at)?;
            let storage = (slots as u64)
                .saturating_mul(16)
                .saturating_add(payload as u64);
            steps = steps.saturating_add(slots as u64);
            bytes = bytes.saturating_add(storage);
            self.check_budget(steps, bytes, at)?;
            steps = steps.saturating_add(storage / 64);
            self.check_budget(steps, 0, at)?;
            if let Some((ty, supplied)) = fields {
                steps = steps.saturating_add(self.surplus_field_steps(ty, slots, supplied, at)?);
                self.check_budget(steps, 0, at)?;
            }
            Ok(())
        }
    }

    /// Calls the host function `id` with `args`, and converts its result to
    /// a value of the declared result type. It charges the cost the host
    /// declared, or 1 plus the size of the arguments. A host error is
    /// `E0618` and a panic in the host, which is caught here, is `E0615`.
    pub(super) fn host_call(
        &mut self,
        id: HostId,
        args: Vec<HostValue>,
        cost_inputs: impl IntoIterator<Item = (Val, SourceSpan)>,
        at: SourceSpan,
    ) -> R<Val> {
        let function = self.c.host_fns.function(id);
        if self.require_determinism && !function.deterministic {
            return Err(self.stop(
                at,
                Diagnostic::error(
                    "E0807",
                    at.span,
                    format!(
                        "verification would call the nondeterministic host function `{}::{}`",
                        function.module, function.name
                    ),
                )
                .with_help("use a deterministic function in the verified document"),
            ));
        }
        let (module, name, result, callable) = (
            function.module.clone(),
            function.name.clone(),
            function.result,
            function.callable.clone(),
        );
        let cost = if let Some(cost) = &callable.cost {
            let mut copies = Vec::with_capacity(args.len());
            for (&param, (value, value_at)) in function.params.iter().zip(cost_inputs) {
                copies.push(self.host_value(param, &value, value_at)?);
            }
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cost(copies))) {
                Ok(Ok(cost)) => cost,
                Ok(Err(error)) => {
                    return Err(self.stop(
                        at,
                        Diagnostic::error(
                            "E0618",
                            at.span,
                            format!("the arguments of `{module}::{name}` do not fit: {error}"),
                        ),
                    ));
                }
                Err(payload) => return Err(self.host_panic(&module, &name, payload.as_ref(), at)),
            }
        } else {
            args.iter()
                .map(Eval::host_value_size)
                .fold(1, u64::saturating_add)
        };
        self.charge(cost, at)?;
        if !function.deterministic {
            self.record.call(Call {
                function: format!("{module}.{name}"),
                at,
            });
        }
        let called = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let cx = CallCx::new(
                self.deadline,
                self.cancel.clone(),
                Some(&self.record),
                self.limits.string_bytes,
            );
            let mut check = self.typed_storage_check(at);
            callable.call_checked(
                &cx,
                args,
                self.checks_typed_storage(result).then_some(&mut check),
            )
        }));
        // A token tripped while the host ran stops the call with `E0616`,
        // whatever the host returned.
        self.check_cancelled(at)?;
        let value = match called {
            Ok(Ok(HostValue::Data(value))) => value,
            Ok(Ok(HostValue::Capability(capability))) => {
                if matches!(self.c.types.get(self.c.types.peel(result)), Type::Opaque(_)) {
                    return Ok(Val::Capability(capability));
                }
                return Err(self.stop(
                    at,
                    Diagnostic::error(
                        "E0618",
                        at.span,
                        format!(
                            "the host function `{module}::{name}` returned a capability where its result is no opaque type"
                        ),
                    ),
                ));
            }
            Ok(Err(AdapterError::Stopped(stop))) => return Err(stop),
            Ok(Err(AdapterError::Host(error))) => {
                return Err(self.stop(
                    at,
                    Diagnostic::error(
                        "E0618",
                        at.span,
                        format!("the host function `{module}::{name}` failed: {error}"),
                    ),
                ));
            }
            Err(payload) => return Err(self.host_panic(&module, &name, payload.as_ref(), at)),
        };
        match self.convert(result, &value, at, 0, super::input::Input::Host) {
            Ok(value) => Ok(value),
            Err(super::input::Failure::Stopped(stop)) => Err(stop),
            Err(super::input::Failure::Mismatch(reason)) => {
                let ty = self.c.types.show_plain(result);
                Err(self.stop(
                    at,
                    Diagnostic::error(
                        "E0618",
                        at.span,
                        format!(
                            "the host function `{module}::{name}` returned a value that does not fit `{ty}`: {reason}"
                        ),
                    ),
                ))
            }
        }
    }

    /// Evaluates the arguments of a call in parameter order, filling in the
    /// defaults of the parameters without arguments, and checks each
    /// against the refinements of its parameter. Returns the values and
    /// whether each was given. With `parts`, it also records where each
    /// argument was written, by the name of its parameter.
    fn arguments(
        &mut self,
        cx: &Cx<'_>,
        (declared_in, params): (crate::check::FileId, &'c [ParamDef]),
        args: &[Option<usize>],
        at: SourceSpan,
        mut parts: Option<&mut Vec<(String, Written)>>,
        cache_defaults: bool,
    ) -> R<(Vec<Val>, Vec<bool>)> {
        let mut values = Vec::with_capacity(params.len());
        let mut given = Vec::with_capacity(params.len());
        for (i, param) in params.iter().enumerate() {
            given.push(args.get(i).copied().flatten().is_some());
            let (value, value_at) = match args.get(i).copied().flatten() {
                Some(node) => {
                    let e = self.expr_at(cx.unit, node)?;
                    let value = match parts.as_deref_mut() {
                        Some(parts) => {
                            let (value, inner) = self.written(cx, e)?;
                            let span = e
                                .syntax()
                                .parent()
                                .filter(|arg| arg.kind() == NodeKind::Arg)
                                .map_or(e.syntax().span(), |arg| arg.span());
                            parts.push((param.name.clone(), Written { span, parts: inner }));
                            value
                        }
                        None => self.expr(cx, e)?,
                    };
                    (value, cx.at(e.syntax().span()))
                }
                None => match param.default {
                    Some(node) => {
                        let Some(unit) = self.file_unit(declared_in) else {
                            return Err(self.bug(cx.file, at.span, "a declaration has no unit"));
                        };
                        let e = self.expr_at(unit, node)?;
                        let inner = Cx {
                            unit,
                            file: declared_in,
                            env: Env::default(),
                            frames: &[],
                        };
                        (
                            if cache_defaults {
                                self.default_fragment(unit, node)?.value
                            } else {
                                self.unit(&inner, e)?
                            },
                            at,
                        )
                    }
                    None => (Val::None, at),
                },
            };
            self.refine(param.ty, &value, value_at)?;
            values.push(value);
        }
        Ok((values, given))
    }

    /// Stops with `E0619` when the body of the function `g`, called at
    /// `at`, reads an opaque field.
    pub(super) fn checked_fn(&self, g: GlobalId, at: SourceSpan) -> R<()> {
        let Some(read) = self.unchecked_fn(g) else {
            return Ok(());
        };
        let mut stop = self.entered(read);
        if let Stop::Stop(stop) = &mut stop {
            stop.diagnostic.labels.push(Label {
                file: Some(at.file),
                span: at.span,
                message: format!("in this call of `{}`", self.c.globals[g.index()].name),
            });
        }
        Err(stop)
    }

    /// Returns the first read of an opaque field in the body of the function
    /// `g`.
    fn unchecked_fn(&self, g: GlobalId) -> Option<&'c Read> {
        match &self.c.globals[g.index()].kind {
            GlobalKind::Fn(sig) => sig.unchecked.as_deref(),
            GlobalKind::Let(_) => None,
        }
    }

    /// Returns what [`Eval::retype`] makes of `value`, counted as a copy.
    /// Without an instantiation in `ty` the value has its type already.
    fn instantiate(&mut self, value: Val, ty: TypeId, at: SourceSpan) -> R<Val> {
        if !self.is_instantiated(ty) {
            return Ok(value);
        }
        self.charge_copy(&value, at)?;
        self.retype(&value, ty, &mut HashMap::new(), at)
    }

    /// Returns `value` with the struct and sum instantiations of `ty`, so
    /// that a value a generic function built has the caller's concrete
    /// type. `seen` holds what a shared value became for each type, so that
    /// the result shares what `value` does.
    fn retype(
        &self,
        value: &Val,
        ty: TypeId,
        seen: &mut HashMap<(usize, TypeId), Val>,
        at: SourceSpan,
    ) -> R<Val> {
        grow(|| {
            let ty = self.c.types.resolve(ty);
            let inner = self
                .c
                .types
                .unwrap_option(ty)
                .unwrap_or_else(|| self.c.types.peel(ty));
            let shared = value.shared_address().map(|address| (address, inner));
            if let Some(done) = shared.and_then(|key| seen.get(&key)) {
                return Ok(done.clone());
            }
            let retyped = match (value, self.c.types.get(inner).clone()) {
                (Val::Struct(v), Type::Struct(s)) => {
                    let decl = self.c.types.structs[s.index()].decl.unwrap_or(s);
                    if v.decl != decl {
                        return Ok(value.clone());
                    }
                    let fields = self
                        .c
                        .types
                        .structure(s)
                        .fields
                        .iter()
                        .zip(&v.fields)
                        .map(|(field, item)| self.retype(item, field.ty, seen, at))
                        .collect::<R<Vec<Val>>>()?;
                    let (_, size) = self.extent(&fields, self.c.types.struct_text(s), at)?;
                    Val::Struct(Rc::new(StructVal {
                        id: s,
                        decl,
                        fields,
                        set: v.set.clone(),
                        depth: v.depth,
                        size,
                        holds: v.holds,
                    }))
                }
                (Val::Variant(v), Type::Sum(s)) => {
                    let decl = self.c.types.sums[s.index()].decl.unwrap_or(s);
                    if v.decl != decl {
                        return Ok(value.clone());
                    }
                    let fields: Vec<Val> = self
                        .c
                        .types
                        .sum(s)
                        .variants
                        .get(v.index as usize)
                        .and_then(|variant| variant.fields.as_ref())
                        .map(|defs| {
                            defs.iter()
                                .zip(&v.fields)
                                .map(|(field, item)| self.retype(item, field.ty, seen, at))
                                .collect::<R<_>>()
                        })
                        .transpose()?
                        .unwrap_or_default();
                    let names = self.c.types.variant_text(s, v.index);
                    let (_, size) = self.extent(&fields, names, at)?;
                    Val::Variant(Rc::new(VariantVal {
                        sum: s,
                        decl,
                        index: v.index,
                        fields,
                        set: v.set.clone(),
                        depth: v.depth,
                        size,
                        holds: v.holds,
                    }))
                }
                (&Val::Tag(sum, decl, index), Type::Sum(s)) => {
                    let target = self.c.types.sums[s.index()].decl.unwrap_or(s);
                    if decl != target {
                        Val::Tag(sum, decl, index)
                    } else {
                        Val::Tag(s, decl, index)
                    }
                }
                (Val::List(seq), Type::List(item)) => {
                    let items = seq
                        .items
                        .iter()
                        .map(|value| self.retype(value, item, seen, at))
                        .collect::<R<Vec<Val>>>()?;
                    let (_, size) = self.extent(&items, 0, at)?;
                    Val::List(Rc::new(Seq {
                        items,
                        depth: seq.depth,
                        size,
                        holds: seq.holds,
                    }))
                }
                (Val::Set(seq), Type::Set(item)) => {
                    let items = seq
                        .items
                        .iter()
                        .map(|value| self.retype(value, item, seen, at))
                        .collect::<R<Vec<Val>>>()?;
                    let (_, size) = self.extent(&items, 0, at)?;
                    Val::Set(Rc::new(Seq {
                        items,
                        depth: seq.depth,
                        size,
                        holds: seq.holds,
                    }))
                }
                (Val::Map(map), Type::Map(key, item)) => {
                    let entries = map
                        .entries
                        .iter()
                        .map(|(k, v)| {
                            Ok((
                                self.retype(k, key, seen, at)?,
                                self.retype(v, item, seen, at)?,
                            ))
                        })
                        .collect::<R<Vec<_>>>()?;
                    let (_, size) = self.map_extent(&entries, at)?;
                    Val::Map(Rc::new(MapVal {
                        entries,
                        depth: map.depth,
                        size,
                        holds: map.holds,
                    }))
                }
                (value, _) => value.clone(),
            };
            if let Some(key) = shared {
                seen.insert(key, retyped.clone());
            }
            Ok(retyped)
        })
    }

    /// Calls a top-level function with its arguments in parameter order,
    /// each checked against its parameter.
    pub(crate) fn call_global(&mut self, g: GlobalId, args: Vec<Val>, at: SourceSpan) -> R<Val> {
        let global = &self.c.globals[g.index()];
        let GlobalKind::Fn(sig) = &global.kind else {
            return Err(self.bug(at.file, at.span, "a called declaration is not a function"));
        };
        self.calls.push((Called::Function(g), at));
        let (result, body_at) = match self.function_unit(g, &args) {
            Some(result) => result,
            None => {
                let (mut cx, body) = match self.function_body(g) {
                    Ok(found) => found,
                    Err(stop) => {
                        self.calls.pop();
                        return Err(stop);
                    }
                };
                for (&id, value) in sig.binds.iter().zip(args) {
                    cx.env = bind(&cx.env, id, Slot::Ready(value));
                }
                (self.expr(&cx, body), cx.at(body.syntax().span()))
            }
        };
        self.calls.pop();
        let value = match result {
            Ok(value) => value,
            Err(Stop::Return(value)) => value,
            Err(stop) => return Err(stop),
        };
        self.refine(sig.ret, &value, body_at)
            .map_err(|stop| in_call(stop, at))?;
        Ok(value)
    }

    /// Returns the body of the function `g`, with a context without bindings.
    pub(super) fn function_body(&self, g: GlobalId) -> R<(Cx<'static>, ast::Expr<'c>)> {
        let global = &self.c.globals[g.index()];
        let (file, at) = (global.file, global.span);
        let Some(unit) = self.file_unit(file) else {
            return Err(self.bug(file, at, "a function has no unit"));
        };
        let body = self
            .tree(file)
            .node(global.node)
            .and_then(ast::FnDecl::cast)
            .and_then(ast::FnDecl::body);
        let Some(body) = body else {
            return Err(self.bug(file, at, "a function has no body"));
        };
        let cx = Cx {
            unit,
            file,
            env: Env::default(),
            frames: &[],
        };
        Ok((cx, body))
    }

    /// Returns the type that the expression `node` was checked to have.
    pub(crate) fn static_type(&self, unit: UnitId, node: usize) -> TypeId {
        match self.fact(unit, node) {
            Fact::Expr(fact) => fact.ty,
            _ => TypeId::ERROR,
        }
    }

    /// Returns the type that the called expression gives the argument `index`,
    /// or the result without one.
    fn asked(&self, through: Through<'_>, index: Option<usize>) -> Option<TypeId> {
        let types = &self.c.types;
        let Type::Fn(params, ret) = types.get(types.peel(through.ty)) else {
            return None;
        };
        match index {
            Some(index) => params.get(index).copied(),
            None => Some(*ret),
        }
    }

    /// Adds the type of the called expression to a violated refinement that
    /// it asks for.
    fn called_as(&self, mut stop: Stop, through: Through<'_>) -> Stop {
        if let Stop::Stop(stop) = &mut stop
            && stop.diagnostic.code == "E0803"
        {
            let ty = self.c.types.show(through.ty);
            stop.diagnostic
                .notes
                .push(format!("the function is called as `{ty}`"));
        }
        stop
    }

    /// Checks the argument `index` against the parameter type `own` of the
    /// function, then against what the called expression adds.
    pub(super) fn refine_argument(
        &mut self,
        through: Through<'_>,
        index: usize,
        own: TypeId,
        value: &Val,
        at: SourceSpan,
    ) -> R<()> {
        self.refine(own, value, at).map_err(|stop| {
            let types = &self.c.types;
            match self.asked(through, Some(index)) {
                Some(asked) if types.resolve(asked) == types.resolve(own) => {
                    self.called_as(stop, through)
                }
                _ => stop,
            }
        })?;
        self.refine_through(through, Some(index), own, value, at)
    }

    /// Checks `value`, which the called function checked for its own type
    /// `own`, against what the type of the called expression adds. The value
    /// is the argument `index`, or the result without one.
    pub(super) fn refine_through(
        &mut self,
        through: Through<'_>,
        index: Option<usize>,
        own: TypeId,
        value: &Val,
        at: SourceSpan,
    ) -> R<()> {
        let Some(asked) = self.asked(through, index) else {
            return Ok(());
        };
        let types = &self.c.types;
        if types.resolve(asked) == types.resolve(own) || !self.is_refined(asked) {
            return Ok(());
        }
        let node = index.and_then(|index| through.args.get(index).copied().flatten());
        let at = match node {
            Some(node) => SourceSpan {
                file: through.place.1,
                span: self.expr_at(through.place.0, node)?.syntax().span(),
            },
            None => at,
        };
        self.refine_beyond(asked, [own], value, at)
            .map_err(|stop| self.called_as(stop, through))
    }

    /// Calls a function value with every argument positional, `through` an
    /// expression.
    pub(crate) fn apply(
        &mut self,
        f: &FnVal,
        args: Vec<Val>,
        through: Through<'_>,
        at: SourceSpan,
    ) -> R<Val> {
        match f {
            FnVal::Global(g) if self.validation.is_some() && self.unchecked_fn(*g).is_some() => {
                Ok(Val::Unknown)
            }
            FnVal::Global(g) => {
                self.checked_fn(*g, at)?;
                if let GlobalKind::Fn(sig) = &self.c.globals[g.index()].kind {
                    for (i, (param, value)) in sig.params.iter().zip(&args).enumerate() {
                        self.refine_argument(through, i, param.ty, value, at)?;
                    }
                    let value = self.call_global(*g, args, at)?;
                    self.refine_through(through, None, sig.ret, &value, at)?;
                    return Ok(value);
                }
                self.call_global(*g, args, at)
            }
            FnVal::Host(_) if self.validation.is_some() => Ok(Val::Unknown),
            FnVal::Host(h) => {
                let function = self.c.host_fns.function(*h);
                let params = &function.params;
                if args.len() != params.len() {
                    return Err(self.bug(
                        at.file,
                        at.span,
                        "a call of a host value has the wrong number of arguments",
                    ));
                }
                let mut values = Vec::with_capacity(args.len());
                for (i, (param, value)) in params.iter().zip(&args).enumerate() {
                    values.push(self.host_value(*param, value, at)?);
                    self.refine_through(through, Some(i), *param, value, at)?;
                }
                let args = args.into_iter().map(|value| (value, at));
                let value = self.host_call(*h, values, args, at)?;
                self.refine_through(through, None, function.result, &value, at)?;
                Ok(value)
            }
            FnVal::Lambda { unit, node, env } => {
                let file = self.unit_file(*unit);
                let lambda = self.tree(file).node(*node).and_then(ast::Lambda::cast);
                let Some(body) = lambda.and_then(ast::Lambda::body) else {
                    return Err(self.bug(at.file, at.span, "a function value has no body"));
                };
                let Fact::Expr(fact) = self.fact(*unit, *node) else {
                    return Err(self.bug(at.file, at.span, "a function value has no facts"));
                };
                let Meaning::Binds(binds) = &fact.meaning else {
                    return Err(self.bug(at.file, at.span, "a function value has no parameters"));
                };
                let mut inner = env.clone();
                for (i, (&id, value)) in binds.iter().zip(args).enumerate() {
                    let ty = self.local_type(*unit, id);
                    self.refine_argument(through, i, ty, &value, at)?;
                    inner = bind(&inner, id, Slot::Ready(value));
                }
                self.calls.push((Called::Lambda, at));
                let cx = Cx {
                    unit: *unit,
                    file,
                    env: inner,
                    frames: &[],
                };
                let result = self.unit(&cx, body);
                self.calls.pop();
                let value = match result {
                    Ok(value) => value,
                    Err(Stop::Return(value)) => value,
                    Err(stop) => return Err(stop),
                };
                if let Type::Fn(_, ret) = self.c.types.get(fact.ty) {
                    let body_at = cx.at(body.syntax().span());
                    self.refine(*ret, &value, body_at)
                        .map_err(|stop| in_call(stop, at))?;
                    self.refine_through(through, None, *ret, &value, at)?;
                }
                Ok(value)
            }
        }
    }

    /// Builds a complete struct value: the fields a literal sets, and the
    /// declared defaults of the others, which may read the value through
    /// `self`.
    ///
    /// With `parts`, it also records where each field the literal sets was
    /// written.
    pub(crate) fn struct_value(
        &mut self,
        cx: &Cx<'_>,
        id: StructId,
        entries: Vec<ast::MapEntry<'c>>,
        at: SourceSpan,
        mut parts: Option<&mut Vec<(String, Written)>>,
    ) -> R<Val> {
        let count = self.c.types.structure(id).fields.len();
        let mut fields = vec![Field::Pending; count];
        for entry in entries {
            let (Some(key), Some(value)) = (entry.key(), entry.value()) else {
                continue;
            };
            let name = self.static_name(cx, key)?;
            let Some((index, _)) = self.c.types.structure(id).field(&name) else {
                return Err(self.bug(
                    cx.file,
                    key.span(),
                    "a struct literal names an unknown field",
                ));
            };
            let ty = self.c.types.structure(id).fields[index].ty;
            let value_at = cx.at(value.syntax().span());
            let value = match parts.as_deref_mut() {
                Some(parts) => {
                    let (value, inner) = self.written(cx, value)?;
                    let span = entry.syntax().span();
                    parts.push((name, Written { span, parts: inner }));
                    value
                }
                None => self.statement_unit(cx, value)?,
            };
            self.refine(ty, &value, value_at)?;
            fields[index] = Field::Ready(value);
        }
        self.build(id, fields, at)
    }

    /// Evaluates `base with { field = value }`: a copy of the struct value
    /// with the named fields replaced, and the same set flags. `id` is the
    /// type that `base` has in the program, which the new values must
    /// satisfy. The value may have been built for another one.
    pub(crate) fn with_value(
        &mut self,
        cx: &Cx<'_>,
        id: StructId,
        with: ast::WithExpr<'c>,
        at: SourceSpan,
    ) -> R<Val> {
        let (Some(base), Some(fields)) = (with.base(), with.fields()) else {
            return Err(self.bug(cx.file, at.span, "a record update is incomplete"));
        };
        let base = match self.expr(cx, base)? {
            Val::Struct(base) => base,
            Val::Unknown => {
                for value in fields.entries().filter_map(ast::MapEntry::value) {
                    self.expr(cx, value)?;
                }
                return Ok(Val::Unknown);
            }
            _ => return Err(self.bug(cx.file, at.span, "a record update has no struct")),
        };
        let mut replaced = Vec::new();
        for entry in fields.entries() {
            let (Some(key), Some(value)) = (entry.key(), entry.value()) else {
                continue;
            };
            let name = self.static_name(cx, key)?;
            let Some((index, _)) = self.c.types.structure(id).field(&name) else {
                return Err(self.bug(
                    cx.file,
                    key.span(),
                    "a record update names an unknown field",
                ));
            };
            let ty = self.c.types.structure(id).fields[index].ty;
            let value_at = cx.at(value.syntax().span());
            let value = self.expr(cx, value)?;
            self.refine(ty, &value, value_at)?;
            replaced.push((index, value));
        }
        self.updated(&base, id, replaced, at)
    }

    /// Returns a copy of `base` with other values for some fields, which were
    /// checked for the struct `id`.
    pub(super) fn updated(
        &mut self,
        base: &StructVal,
        id: StructId,
        given: impl IntoIterator<Item = (usize, Val)>,
        at: SourceSpan,
    ) -> R<Val> {
        let mut values = base.fields.clone();
        let mut set = base.set.to_vec();
        let mut replaced = vec![false; values.len()];
        for (index, value) in given {
            values[index] = value;
            set[index] = true;
            replaced[index] = true;
        }
        let types = &self.c.types;
        let (new, old) = (
            &types.structure(id).fields,
            &types.structure(base.id).fields,
        );
        let mut fields = replaced.iter().zip(new.iter().zip(old));
        let id = if fields.all(|(&replaced, (new, old))| !replaced || new.ty == old.ty) {
            base.id
        } else {
            for (i, (new, old)) in new.iter().zip(old).enumerate() {
                if !replaced[i] && set[i] {
                    self.refine_beyond(new.ty, [old.ty], &values[i], at)?;
                }
            }
            id
        };
        let fields: Vec<Field> = values.into_iter().map(Field::Ready).collect();
        let values = self.checked_fields(id, fields, &set, at)?;
        self.new_struct_set(id, values, set, at)
    }

    /// Builds a struct value from the fields a literal sets, evaluating
    /// the defaults of the others and checking them against the
    /// refinements of their fields.
    pub(crate) fn build(&mut self, id: StructId, fields: Vec<Field>, at: SourceSpan) -> R<Val> {
        let (values, set) = self.complete_fields(id, fields, at)?;
        self.new_struct_set(id, values, set, at)
    }

    /// Resolves pending fields and checks the struct before its slots are charged.
    pub(super) fn complete_fields(
        &mut self,
        id: StructId,
        fields: Vec<Field>,
        at: SourceSpan,
    ) -> R<(Vec<Val>, Vec<bool>)> {
        let set: Vec<bool> = fields
            .iter()
            .map(|f| matches!(f, Field::Ready(_)))
            .collect();
        let values = self.checked_fields(id, fields, &set, at)?;
        Ok((values, set))
    }

    fn checked_fields(
        &mut self,
        id: StructId,
        fields: Vec<Field>,
        set: &[bool],
        at: SourceSpan,
    ) -> R<Vec<Val>> {
        let count = fields.len();
        let index = self.caches.building.len();
        self.caches.building.push(Building { id, fields });
        let mut values = Vec::with_capacity(count);
        for (i, &given) in set.iter().enumerate() {
            let value = self.building_field(index, i, at).and_then(|v| {
                if !given {
                    let ty = self.c.types.structure(id).fields[i].ty;
                    self.refine(ty, &v, at)?;
                }
                Ok(v)
            });
            match value {
                Ok(v) => values.push(v),
                Err(e) => {
                    self.caches.building.truncate(index);
                    return Err(e);
                }
            }
        }
        let mut found = Vec::new();
        let frames = [Frame::Building(index)];
        let checked = self.struct_checks(id, &frames, at, &mut found);
        self.caches.building.truncate(index);
        if let Err(stop) = checked {
            let first = found.into_iter().next();
            let first = first.and_then(|first| match self.stop(at, first) {
                Stop::Stop(first) => Some(*first),
                Stop::Return(_) => None,
            });
            return Err(self.keep_found(stop, first));
        }
        if let Some(first) = found.into_iter().next() {
            return Err(self.stop(at, first));
        }
        Ok(values)
    }

    /// Returns a field of a struct value being built, evaluating its
    /// default on first use.
    pub(crate) fn building_field(&mut self, index: usize, field: usize, at: SourceSpan) -> R<Val> {
        let Some(building) = self.caches.building.get(index) else {
            return Err(self.bug(at.file, at.span, "a struct under construction is gone"));
        };
        let id = building.id;
        let def = self.c.types.structure(id);
        let Some(field_def) = def.fields.get(field) else {
            return Err(self.bug(at.file, at.span, "a field is missing"));
        };
        match building.fields.get(field).cloned() {
            Some(Field::Ready(v)) => return Ok(v),
            Some(Field::Busy) => {
                return Err(self.fail(
                    at,
                    "E0607",
                    format!(
                        "the defaults of `{}` read each other through `self` in a cycle",
                        def.name.show()
                    ),
                ));
            }
            _ => {}
        }
        self.caches.building[index].fields[field] = Field::Busy;
        let value = match field_def.default {
            Some(node) => {
                if self.default_is_late(id, field)? {
                    let file = def.file;
                    let Some(unit) = self.file_unit(file) else {
                        return Err(self.bug(at.file, at.span, "a declaration has no unit"));
                    };
                    let e = self.expr_at(unit, node)?;
                    let frames = [Frame::Building(index)];
                    let cx = Cx {
                        unit,
                        file,
                        env: Env::default(),
                        frames: &frames,
                    };
                    self.unit(&cx, e)?
                } else {
                    self.complete_default(id, field)?
                }
            }
            None if self.c.types.unwrap_option(field_def.ty).is_some() => Val::None,
            None => {
                return Err(self.stop(
                    at,
                    Diagnostic::error(
                        "E0801",
                        at.span,
                        format!(
                            "the `{}` value is missing the required field `{}`",
                            def.name.show(),
                            field_def.name
                        ),
                    )
                    .with_help("set the field, or give it a default"),
                ));
            }
        };
        if let Some(building) = self.caches.building.get_mut(index)
            && let Some(slot) = building.fields.get_mut(field)
        {
            *slot = Field::Ready(value.clone());
        }
        Ok(value)
    }

    /// Returns whether the default of a field reads `self`.
    pub(crate) fn default_is_late(&mut self, id: StructId, field: usize) -> R<bool> {
        Ok(!self.default_reads(id, field).is_empty())
    }

    /// Returns the complete value of a field default that does not read
    /// `self`, evaluated once.
    pub(crate) fn complete_default(&mut self, id: StructId, field: usize) -> R<Val> {
        let def = self.c.types.structure(id);
        let file = def.file;
        let span = def.span;
        let (Some(node), Some(unit)) = (
            def.fields.get(field).and_then(|f| f.default),
            self.file_unit(file),
        ) else {
            return Err(self.bug(file, span, "a default is missing"));
        };
        self.default_fragment(unit, node)
            .map(|fragment| fragment.value)
    }
}

/// Adds to the stop of a check of a result the call that produced it.
pub(super) fn in_call(mut stop: Stop, call: SourceSpan) -> Stop {
    if let Stop::Stop(stop) = &mut stop {
        stop.diagnostic.labels.push(Label {
            file: Some(call.file),
            span: call.span,
            message: "the result of this call".to_owned(),
        });
    }
    stop
}
