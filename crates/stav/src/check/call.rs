//! Typing calls: of top-level functions, payload variants, built-in
//! functions, symbol constructors and function values, and method calls,
//! which call the first two with their base as the first argument.

use super::builtins::{self, Builtin, PATH_CONSTRUCTOR, PRIORITY_MARKERS};
use super::decls::{GlobalKind, ValueItem};
use super::expr::{Expected, PathItem};
use super::model::{CallFact, Callee, ExprFact, Fact, Meaning, ReadKind};
use super::suggest::Suggestion;
use super::totality::Node;
use super::types::{GlobalId, HostId, ParamDef, SumId, SymbolId, Type, TypeId, Types};
use super::{Checker, Cx};
use crate::ast::{self, Expr};
use crate::diagnostic::Diagnostic;
use crate::span::Span;
use crate::syntax::SyntaxToken;

/// The base of a method call, with its type when the caller checked it
/// already: a receiver found by resolving an opaque method carries it so
/// that the argument binding does not check the base twice.
pub(super) type Receiver<'p> = (Expr<'p>, Option<TypeId>);

/// What a call calls.
#[derive(Debug, Clone, Copy)]
enum CallTarget {
    Global(GlobalId),
    Variant(SumId, usize),
    Builtin(Builtin),
    /// A host function of an imported host module.
    Host(HostId),
    Constructor(SymbolId),
    /// The `path(...)` constructor.
    Path,
    Value(TypeId),
    Error,
}

impl Types {
    /// Resolves a registered constructor when a call has no lexical binding or expected variant.
    pub(crate) fn symbol_constructor(
        &self,
        name: &str,
        builtin: Option<Builtin>,
    ) -> Option<SymbolId> {
        if name == PATH_CONSTRUCTOR
            || PRIORITY_MARKERS.contains(&name)
            || builtin.is_some_and(|b| b.utf8_input().is_none())
        {
            return None;
        }
        self.symbols
            .iter()
            .position(|s| s.constructor == name)
            .map(SymbolId::new)
    }
}

impl<'p> Checker<'p> {
    pub(super) fn call(
        &mut self,
        cx: &mut Cx,
        call: ast::Call<'p>,
        context: Expected,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let expected = context.ty();
        let args: Vec<ast::Arg<'p>> = call.args().map(|a| a.args().collect()).unwrap_or_default();
        let span = call.syntax().span();
        let (target, receiver) = match call.callee() {
            Some(callee) => self.callee(cx, callee, want),
            None => (CallTarget::Error, None),
        };
        match target {
            CallTarget::Global(g) => {
                let GlobalKind::Fn(sig) = &self.globals[g.index()].kind else {
                    return (TypeId::ERROR, Meaning::Plain);
                };
                let (params, ret, type_params, declared_body) = (
                    sig.params.clone(),
                    sig.ret,
                    sig.type_params.clone(),
                    sig.body_ret,
                );
                let name = self.globals[g.index()].name.clone();
                if let Some(owner) = cx.owner {
                    self.calls.depend(owner, Node::Global(g), cx.file, span);
                }
                if type_params.is_empty() {
                    let slots = self.bind_args(cx, &params, &args, &name, span, receiver);
                    let body_ret = if declared_body == TypeId::ERROR {
                        ret
                    } else {
                        declared_body
                    };
                    let fact = CallFact {
                        callee: Callee::Global(g),
                        args: slots,
                        ret,
                        body_ret,
                    };
                    return (ret, Meaning::Call(fact));
                }
                let vars: Vec<TypeId> =
                    type_params.iter().map(|_| self.types.fresh_var()).collect();
                let instantiated_ret = self.substitute(ret, &type_params, &vars, span);
                if let Some(expected) = expected {
                    self.unify(instantiated_ret, expected);
                }
                let instantiated: Vec<ParamDef> = params
                    .iter()
                    .map(|param| ParamDef {
                        ty: self.substitute(param.ty, &type_params, &vars, span),
                        ..param.clone()
                    })
                    .collect();
                let slots = self.bind_args(cx, &instantiated, &args, &name, span, receiver);
                let ret = self.zonk(instantiated_ret, span);
                let body_ret = if declared_body == TypeId::ERROR {
                    ret
                } else {
                    let body = self.substitute(declared_body, &type_params, &vars, span);
                    self.zonk(body, span)
                };
                if let Some(owner) = cx.owner {
                    let mut types: Vec<TypeId> =
                        instantiated.iter().map(|param| param.ty).collect();
                    types.push(ret);
                    self.depend_on_type_defaults(owner, &types, cx.file, span);
                }
                let mut unbound = Vec::new();
                for (param, var) in type_params.iter().zip(&vars) {
                    let ty = self.types.resolve(*var);
                    if matches!(self.types.get(self.types.peel(ty)), Type::Var(_)) {
                        if self.types.contains_var(ret) {
                            unbound.push(self.types.param_name(*param).to_owned());
                        }
                    } else if self.types.has_code(ty) {
                        self.error(
                            cx.file,
                            Diagnostic::error(
                                "E0412",
                                span,
                                format!(
                                    "the type argument `{}` of `{name}` cannot be `{}`",
                                    self.types.param_name(*param),
                                    self.types.show(ty)
                                ),
                            )
                            .with_help("a type argument is a data type"),
                        );
                    }
                }
                if !unbound.is_empty() {
                    let plural = if unbound.len() == 1 { "" } else { "s" };
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0430",
                            span,
                            format!(
                                "cannot infer the type parameter{plural} {} of `{name}`",
                                unbound.join(", ")
                            ),
                        )
                        .with_help("annotate the value or pass an argument that fixes it"),
                    );
                }
                let fact = CallFact {
                    callee: Callee::Global(g),
                    args: slots,
                    ret,
                    body_ret,
                };
                (ret, Meaning::Call(fact))
            }
            CallTarget::Variant(s, index) => {
                let variant = self.types.sum(s).variants[index].clone();
                let Some(fields) = variant.fields else {
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0444",
                            span,
                            format!("the variant `{}` has no payload fields", variant.name),
                        )
                        .with_help(format!("write `{}` without parentheses", variant.name)),
                    );
                    self.synth_args(cx, &args, None);
                    return (self.types.intern(Type::Sum(s)), Meaning::Plain);
                };
                if let Some(field) = fields.iter().find_map(|f| self.held(f.ty)) {
                    let name = format!("{}.{}", self.types.sum(s).name.show(), variant.name);
                    self.read(cx, span, field, ReadKind::Construction(name));
                    return (TypeId::ERROR, Meaning::Plain);
                }
                if let Some(owner) = cx.owner {
                    let decl = self.types.sums[s.index()].decl.unwrap_or(s);
                    if !self.types.sums[decl.index()].builtin {
                        self.calls
                            .depend(owner, Node::SumDefaults(decl), cx.file, span);
                    }
                }
                let slots = self.bind_args(cx, &fields, &args, &variant.name, span, None);
                let variant_ty = self.types.intern(Type::Sum(s));
                let fact = CallFact {
                    callee: Callee::Variant {
                        sum: s,
                        variant: index,
                    },
                    args: slots,
                    ret: variant_ty,
                    body_ret: variant_ty,
                };
                (self.types.intern(Type::Sum(s)), Meaning::Call(fact))
            }
            CallTarget::Host(h) => {
                let (params, ret) = {
                    let function = self.host_fns.function(h);
                    (function.params.clone(), function.result)
                };
                let spelling = call.callee().map_or_else(
                    || "the host function".to_owned(),
                    |c| c.syntax().text().to_owned(),
                );
                let signature = self.types.intern(Type::Fn(params.clone(), ret));
                let signature = self.types.show_plain(signature);
                let note = format!("`{spelling}` has the signature `{signature}`");
                let what = format!("`{spelling}`");
                let saved = self.signature_note.replace((span, note.clone()));
                let bound = self.arity(cx, &args, params.len(), &what, span, receiver);
                if bound {
                    let mut first = 0;
                    if let Some((base, checked)) = receiver {
                        first = 1;
                        match params.first() {
                            Some(param) => match checked {
                                Some(ty) => {
                                    if !self.types.fits(ty, *param) {
                                        self.mismatch(cx.file, base.syntax().span(), *param, ty);
                                    }
                                }
                                None => {
                                    self.expr(cx, base, Some(*param));
                                }
                            },
                            None => {
                                self.expr(cx, base, Some(TypeId::ERROR));
                            }
                        }
                    }
                    for (arg, param) in args.iter().zip(&params[first..]) {
                        let Some(value) = arg.value() else { continue };
                        let at = value.syntax().span();
                        let saved = self.signature_note.replace((at, note.clone()));
                        self.expr(cx, value, Some(*param));
                        self.signature_note = saved;
                    }
                }
                self.signature_note = saved;
                let slots = positional(&args, receiver);
                let fact = CallFact {
                    callee: Callee::Host(h),
                    args: slots,
                    ret,
                    body_ret: ret,
                };
                (ret, Meaning::Call(fact))
            }
            CallTarget::Builtin(b) => {
                let ty = self.builtin(cx, b, &args, context, span, receiver);
                let fact = CallFact {
                    callee: Callee::Builtin(b),
                    args: positional(&args, receiver),
                    ret: ty,
                    body_ret: ty,
                };
                (ty, Meaning::Call(fact))
            }
            CallTarget::Constructor(s) => {
                let name = self.types.symbols[s.index()].constructor.clone();
                if self.arity(cx, &args, 1, &name, span, None)
                    && let Some(v) = args[0].value()
                {
                    self.expr(cx, v, Some(TypeId::STR));
                }
                let symbol_ty = self.types.intern(Type::Symbol(s));
                let fact = CallFact {
                    callee: Callee::Constructor(s),
                    args: positional(&args, None),
                    ret: symbol_ty,
                    body_ret: symbol_ty,
                };
                (self.types.intern(Type::Symbol(s)), Meaning::Call(fact))
            }
            CallTarget::Path => (TypeId::PATH, self.path_constructor(cx, &args, span)),
            CallTarget::Value(ty) => {
                let (params, ret) = match self.types.get(self.types.peel(ty)).clone() {
                    Type::Fn(params, ret) => (params, ret),
                    Type::Error => {
                        self.synth_args(cx, &args, None);
                        return (TypeId::ERROR, Meaning::Plain);
                    }
                    _ => {
                        let rendered = self.types.show_plain(ty);
                        self.error(
                            cx.file,
                            Diagnostic::error(
                                "E0401",
                                span,
                                format!("a value of type `{rendered}` cannot be called"),
                            ),
                        );
                        self.synth_args(cx, &args, None);
                        return (TypeId::ERROR, Meaning::Plain);
                    }
                };
                if self.arity(cx, &args, params.len(), "the function value", span, None) {
                    for (arg, param) in args.iter().zip(&params) {
                        if let Some(v) = arg.value() {
                            self.expr(cx, v, Some(*param));
                        }
                    }
                }
                let fact = CallFact {
                    callee: Callee::Value,
                    args: positional(&args, None),
                    ret,
                    body_ret: ret,
                };
                (ret, Meaning::Call(fact))
            }
            CallTarget::Error => {
                self.synth_args(cx, &args, None);
                (expected.unwrap_or(TypeId::ERROR), Meaning::Plain)
            }
        }
    }

    /// Checks that `args` and the base of a method call are `count`
    /// positional arguments, and checks them without expected types
    /// otherwise.
    pub(super) fn arity(
        &mut self,
        cx: &mut Cx,
        args: &[ast::Arg<'p>],
        count: usize,
        what: &str,
        span: Span,
        receiver: Option<Receiver<'p>>,
    ) -> bool {
        if let Some(named) = args.iter().find(|a| a.name().is_some()) {
            let mut diagnostic = Diagnostic::error(
                "E0444",
                named.syntax().span(),
                format!("{what} takes positional arguments only"),
            );
            if let Some((at, note)) = &self.signature_note
                && (*at == span || *at == named.syntax().span())
            {
                diagnostic = diagnostic.with_note(note.clone());
            }
            self.error(cx.file, diagnostic);
            self.synth_args(cx, args, receiver);
            return false;
        }
        let found = args.len() + usize::from(receiver.is_some());
        if found != count {
            let plural = if count == 1 { "" } else { "s" };
            let mut diagnostic = Diagnostic::error(
                "E0444",
                span,
                format!("{what} takes {count} argument{plural}, found {found}"),
            );
            if let Some((at, note)) = &self.signature_note
                && *at == span
            {
                diagnostic = diagnostic.with_note(note.clone());
            }
            self.error(cx.file, diagnostic);
            self.synth_args(cx, args, receiver);
            return false;
        }
        true
    }

    pub(super) fn synth_args(
        &mut self,
        cx: &mut Cx,
        args: &[ast::Arg<'p>],
        receiver: Option<Receiver<'p>>,
    ) {
        if let Some((base, None)) = receiver {
            self.expr(cx, base, Some(TypeId::ERROR));
        }
        for arg in args {
            if let Some(v) = arg.value() {
                self.expr(cx, v, Some(TypeId::ERROR));
            }
        }
    }

    /// Returns whether a binding named `marker` is in scope, so that a call
    /// of the priority marker is an error.
    pub(super) fn hides_marker(&self, cx: &Cx, marker: &str) -> bool {
        cx.lookup(marker).is_some()
            || match self.lookup_value(cx.file, marker) {
                Some(ValueItem::Global(g)) => {
                    matches!(self.globals[g.index()].kind, GlobalKind::Let(_))
                }
                Some(ValueItem::Module(_)) => true,
                None => false,
            }
    }

    /// Reports a bare call of a priority marker name while a binding of
    /// that name is in scope, and returns whether there is one. A top-level
    /// function of that name is not counted, because its declaration is
    /// already an error.
    pub(super) fn marker_shadowed(&mut self, cx: &Cx, token: SyntaxToken<'_>) -> bool {
        let name = token.text();
        let shadowed = self.hides_marker(cx, name);
        if shadowed {
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0307",
                    token.span(),
                    format!(
                        "`{name}` here is the priority marker, but a binding `{name}` is in scope"
                    ),
                )
                .with_help("rename the binding"),
            );
        }
        shadowed
    }

    /// Resolves what a call calls, and returns the base of a method call,
    /// which is its first argument.
    fn callee(
        &mut self,
        cx: &mut Cx,
        callee: Expr<'p>,
        want: Option<TypeId>,
    ) -> (CallTarget, Option<Receiver<'p>>) {
        let span = callee.syntax().span();
        let start = cx.reads.len();
        let item = match callee {
            Expr::Name(name) => {
                let Some(token) = name.token() else {
                    return (CallTarget::Error, None);
                };
                let text = token.text();
                if text == PATH_CONSTRUCTOR {
                    return (CallTarget::Path, None);
                }
                let marker = PRIORITY_MARKERS.contains(&text);
                if marker && self.marker_shadowed(cx, token) {
                    return (CallTarget::Error, None);
                }
                if !marker
                    && cx.lookup(text).is_none()
                    && let Some(ValueItem::Global(g)) = self.lookup_value(cx.file, text)
                    && matches!(self.globals[g.index()].kind, GlobalKind::Fn(_))
                {
                    if let Some(s) = want.and_then(|w| self.types.as_sum(w))
                        && self
                            .types
                            .sum(s)
                            .variant(text)
                            .is_some_and(|(_, v)| v.fields.is_some())
                    {
                        self.shadowed_variant(cx, text, token.span(), want);
                    }
                    if let Some(owner) = cx.owner {
                        self.calls
                            .depend(owner, Node::Global(g), cx.file, token.span());
                    }
                    let sig = match &self.globals[g.index()].kind {
                        GlobalKind::Fn(sig) => sig,
                        GlobalKind::Let(_) => unreachable!("checked above"),
                    };
                    let params: Vec<TypeId> = sig.params.iter().map(|p| p.ty).collect();
                    let ty = self.types.intern(Type::Fn(params, sig.ret));
                    let reads = cx.reads[start..].to_vec();
                    self.fact(
                        cx,
                        callee.syntax(),
                        Fact::Expr(ExprFact {
                            ty,
                            meaning: Meaning::Global(g),
                            reads,
                        }),
                    );
                    return (CallTarget::Global(g), None);
                }
                if !marker
                    && (cx.lookup(text).is_some() || self.lookup_value(cx.file, text).is_some())
                {
                    let (ty, meaning) = self.expr_kind_name_callee(cx, token, want);
                    let target = match meaning {
                        Meaning::Global(g)
                            if matches!(self.globals[g.index()].kind, GlobalKind::Fn(_)) =>
                        {
                            CallTarget::Global(g)
                        }
                        _ => CallTarget::Value(ty),
                    };
                    let reads = cx.reads[start..].to_vec();
                    self.fact(
                        cx,
                        callee.syntax(),
                        Fact::Expr(ExprFact { ty, meaning, reads }),
                    );
                    return (target, None);
                }
                if !marker
                    && let Some(s) = want.and_then(|w| self.types.as_sum(w))
                    && let Some((index, _)) = self.types.sum(s).variant(text)
                {
                    return (CallTarget::Variant(s, index), None);
                }
                let builtin = builtins::lookup(text);
                if let Some(id) = self.types.symbol_constructor(text, builtin) {
                    return (CallTarget::Constructor(id), None);
                }
                if let Some(b) = builtin {
                    return (CallTarget::Builtin(b), None);
                }
                if self.lookup_type(cx.file, text).is_some() {
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0401",
                            span,
                            format!("`{text}` is a type, not a function"),
                        )
                        .with_help(format!("write `{text} {{ ... }}` for a struct value")),
                    );
                    return (CallTarget::Error, None);
                }
                if self.used_too_early(cx, text, span) {
                    return (CallTarget::Error, None);
                }
                let mut candidates: Vec<String> = cx.scope.names().map(str::to_owned).collect();
                candidates.extend(self.value_names(cx.file));
                candidates.extend(builtins::names().map(str::to_owned));
                candidates.push(PATH_CONSTRUCTOR.to_owned());
                candidates.extend(self.types.symbols.iter().map(|s| s.constructor.clone()));
                if let Some(s) = want.and_then(|w| self.types.as_sum(w)) {
                    candidates.extend(self.types.sum(s).variants.iter().map(|v| v.name.clone()));
                }
                let help = if marker {
                    let help = format!("`{text}` is reserved for a priority marker");
                    Some(Suggestion::only_help(help))
                } else {
                    self.did_you_mean(text, candidates.iter().map(String::as_str))
                };
                self.suggest(
                    cx.file,
                    Diagnostic::error("E0302", span, format!("unknown function `{text}`")),
                    span,
                    help,
                );
                return (CallTarget::Error, None);
            }
            Expr::Field(field) => {
                let Some(item) = self.static_path(cx, callee) else {
                    return self.method(cx, field);
                };
                Some(item)
            }
            _ => None,
        };
        let target = match item {
            Some(PathItem::Value(g))
                if matches!(self.globals[g.index()].kind, GlobalKind::Fn(_)) =>
            {
                if let Some(owner) = cx.owner {
                    self.calls.depend(owner, Node::Global(g), cx.file, span);
                }
                let sig = match &self.globals[g.index()].kind {
                    GlobalKind::Fn(sig) => sig,
                    GlobalKind::Let(_) => unreachable!("checked above"),
                };
                let params: Vec<TypeId> = sig.params.iter().map(|p| p.ty).collect();
                let ty = self.types.intern(Type::Fn(params, sig.ret));
                let reads = cx.reads[start..].to_vec();
                self.fact(
                    cx,
                    callee.syntax(),
                    Fact::Expr(ExprFact {
                        ty,
                        meaning: Meaning::Global(g),
                        reads,
                    }),
                );
                CallTarget::Global(g)
            }
            Some(PathItem::Value(g)) => {
                let (ty, meaning) = self.global_value(cx, g, span);
                let reads = cx.reads[start..].to_vec();
                self.fact(
                    cx,
                    callee.syntax(),
                    Fact::Expr(ExprFact { ty, meaning, reads }),
                );
                CallTarget::Value(ty)
            }
            Some(PathItem::Host(h)) => {
                let (ty, meaning) = self.host_value(h);
                let reads = cx.reads[start..].to_vec();
                self.fact(
                    cx,
                    callee.syntax(),
                    Fact::Expr(ExprFact { ty, meaning, reads }),
                );
                CallTarget::Host(h)
            }
            Some(PathItem::Variant(s, index)) => match self.variant_instantiation(s, want) {
                Some(s) => CallTarget::Variant(s, index),
                None => {
                    let name = self.types.sums[s.index()].name.clone();
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0430",
                            span,
                            format!(
                                "cannot infer the type arguments of `{name}`",
                                name = name.show()
                            ),
                        )
                        .with_help("annotate the value with the instantiated type"),
                    );
                    CallTarget::Error
                }
            },
            Some(PathItem::Error) => CallTarget::Error,
            Some(PathItem::Type(_) | PathItem::Module(_)) => {
                self.error(
                    cx.file,
                    Diagnostic::error("E0401", span, "this is not a function"),
                );
                CallTarget::Error
            }
            None => CallTarget::Value(self.expr(cx, callee, None)),
        };
        (target, None)
    }

    /// Resolves the method call `base.name(...)`, which calls the function
    /// or the built-in `name` with `base` as its first argument. A callee
    /// that is no method call, or a name that is no function, returns no
    /// base: the call is typed as the field read followed by a call, or it
    /// failed.
    fn method(
        &mut self,
        cx: &mut Cx,
        field: ast::FieldExpr<'p>,
    ) -> (CallTarget, Option<Receiver<'p>>) {
        let (Some(base), Some(member)) = (field.base(), field.field()) else {
            return (CallTarget::Error, None);
        };
        let callee = Expr::Field(field);
        if field.is_optional() || matches!(base, Expr::SelfExpr(_)) {
            return (CallTarget::Value(self.expr(cx, callee, None)), None);
        }
        let text = member.text();
        let span = member.span();
        let marker = PRIORITY_MARKERS.contains(&text);
        if marker {
            if !self.marker_shadowed(cx, member)
                && let Some(b) = builtins::lookup(text)
            {
                self.marker_outside_attribute(cx, b, callee.syntax().span());
            }
            self.expr(cx, base, Some(TypeId::ERROR));
            return (CallTarget::Error, None);
        }
        let found = self.lookup_value(cx.file, text);
        if let Some(ValueItem::Global(g)) = found
            && matches!(self.globals[g.index()].kind, GlobalKind::Fn(_))
        {
            return (CallTarget::Global(g), Some((base, None)));
        }
        let builtin = builtins::lookup(text);
        let context = if let Some(b) = builtin {
            let Some(input) = b.utf8_input() else {
                return (CallTarget::Builtin(b), Some((base, None)));
            };
            Expected::Hint(input)
        } else {
            Expected::Check(None)
        };
        let ty = self.expr_in_context(cx, base, context);
        if let Type::Opaque(opaque) = self.types.get(self.types.peel(ty)).clone()
            && let Some(h) = self.host_fns.method(opaque, text)
        {
            if !self.host_fns.function(h).deterministic {
                self.nondeterministic = true;
            }
            return (CallTarget::Host(h), Some((base, Some(ty))));
        }
        if let Some(b) = builtin {
            return (CallTarget::Builtin(b), Some((base, Some(ty))));
        }
        self.unknown_method(cx, base, text, span, found, ty);
        (CallTarget::Error, None)
    }

    /// Reports a method call whose name is no top-level function and no
    /// built-in, and checks its base.
    fn unknown_method(
        &mut self,
        cx: &mut Cx,
        base: Expr<'p>,
        text: &str,
        span: Span,
        found: Option<ValueItem>,
        ty: TypeId,
    ) {
        let opaque = match self.types.get(self.types.peel(ty)) {
            Type::Opaque(opaque) => Some(*opaque),
            _ => None,
        };
        let names_a_fn = |name: &str| {
            matches!(
                self.lookup_value(cx.file, name),
                Some(ValueItem::Global(g))
                    if matches!(self.globals[g.index()].kind, GlobalKind::Fn(_))
            )
        };
        let no_arguments = base
            .syntax()
            .parent()
            .and_then(|field| field.parent())
            .and_then(ast::Call::cast)
            .and_then(ast::Call::args)
            .is_some_and(|list| list.args().next().is_none());
        let help = if matches!(found, Some(ValueItem::Module(_))) {
            Some(Suggestion::only_help(format!(
                "`{text}` is an import, and a method call names a top-level `fn` or a built-in"
            )))
        } else if found.is_some() || cx.lookup(text).is_some() {
            Some(Suggestion::only_help(format!(
                "`{text}` is a binding in scope, and a method call names a top-level `fn` or a built-in"
            )))
        } else {
            let mut candidates: Vec<String> = self
                .value_names(cx.file)
                .into_iter()
                .filter(|n| names_a_fn(n))
                .collect();
            candidates.extend(builtins::names().map(str::to_owned));
            if let Some(opaque) = opaque {
                candidates.extend(self.host_fns.method_names(opaque).map(str::to_owned));
            }
            self.did_you_mean(text, candidates.iter().map(String::as_str))
                .or_else(|| {
                    (no_arguments
                        && matches!(text, "length" | "size" | "count")
                        && self.has_len(ty)
                        && !names_a_fn("len"))
                    .then(|| Suggestion::replace("the built-in is `len`", "len"))
                })
        };
        let noun = if opaque.is_some() {
            "method"
        } else {
            "function"
        };
        let mut diagnostic = Diagnostic::error("E0302", span, format!("unknown {noun} `{text}`"));
        if self.types.as_struct(ty).is_some_and(|s| {
            self.types
                .structure(s)
                .fields
                .iter()
                .any(|f| f.name == text)
        }) {
            diagnostic = diagnostic.with_note(format!(
                "`{}` has a field `{text}`, which is not a function",
                base.syntax().text()
            ));
        }
        self.suggest(cx.file, diagnostic, span, help);
    }

    fn expr_kind_name_callee(
        &mut self,
        cx: &mut Cx,
        token: SyntaxToken<'p>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let name = token.text();
        let span = token.span();
        match self.lexical(cx, name, span) {
            Some(found) => {
                if let Some(s) = want.and_then(|w| self.types.as_sum(w))
                    && self
                        .types
                        .sum(s)
                        .variant(name)
                        .is_some_and(|(_, v)| v.fields.is_some())
                {
                    self.shadowed_variant(cx, name, span, want);
                }
                found
            }
            None => (TypeId::ERROR, Meaning::Plain),
        }
    }

    /// Matches the arguments of a call to the parameters, with the base
    /// of a method call as the first, checks each against its parameter,
    /// and returns the argument of every parameter.
    fn bind_args(
        &mut self,
        cx: &mut Cx,
        params: &[ParamDef],
        args: &[ast::Arg<'p>],
        what: &str,
        span: Span,
        receiver: Option<Receiver<'p>>,
    ) -> Vec<Option<usize>> {
        let mut slots: Vec<Option<usize>> = vec![None; params.len()];
        let mut filled = vec![false; params.len()];
        let offset = usize::from(receiver.is_some());
        if let Some((base, checked)) = receiver {
            match params.first() {
                Some(param) => {
                    slots[0] = Some(base.syntax().index());
                    filled[0] = true;
                    match checked {
                        Some(ty) => {
                            if !self.types.fits(ty, param.ty) {
                                self.mismatch(cx.file, base.syntax().span(), param.ty, ty);
                            }
                        }
                        None => {
                            self.expr(cx, base, Some(param.ty));
                        }
                    }
                }
                None => {
                    self.expr(cx, base, Some(TypeId::ERROR));
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0444",
                            base.syntax().span(),
                            format!("`{what}` takes no arguments, found 1"),
                        ),
                    );
                }
            }
        }
        for (i, arg) in args.iter().enumerate() {
            let value = arg.value();
            let index = match arg.name() {
                None if i + offset < params.len() => Some(i + offset),
                None if i + offset > params.len() => None,
                None => {
                    let plural = if params.len() == 1 { "" } else { "s" };
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0444",
                            arg.syntax().span(),
                            format!(
                                "`{what}` takes {} argument{plural}, found {}",
                                params.len(),
                                args.len() + offset
                            ),
                        ),
                    );
                    None
                }
                Some(name) => match params.iter().position(|p| p.name == name.text()) {
                    Some(index) => Some(index),
                    None => {
                        let help =
                            self.did_you_mean(name.text(), params.iter().map(|p| p.name.as_str()));
                        self.suggest(
                            cx.file,
                            Diagnostic::error(
                                "E0302",
                                name.span(),
                                format!("`{what}` has no parameter `{}`", name.text()),
                            ),
                            name.span(),
                            help,
                        );
                        None
                    }
                },
            };
            let index = index.filter(|&index| {
                if filled[index] {
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0204",
                            arg.syntax().span(),
                            format!("argument `{}` is given more than once", params[index].name),
                        ),
                    );
                    false
                } else {
                    true
                }
            });
            let Some(v) = value else { continue };
            match index {
                Some(index) => {
                    filled[index] = true;
                    self.expr(cx, v, Some(params[index].ty));
                    slots[index] = Some(v.syntax().index());
                }
                None => {
                    self.expr(cx, v, Some(TypeId::ERROR));
                }
            }
        }
        let missing: Vec<String> = params
            .iter()
            .zip(&filled)
            .filter(|(p, filled)| {
                !**filled && p.default.is_none() && self.types.unwrap_option(p.ty).is_none()
            })
            .map(|(p, _)| format!("`{}`", p.name))
            .collect();
        if !missing.is_empty() {
            let plural = if missing.len() == 1 { "" } else { "s" };
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0444",
                    span,
                    format!(
                        "`{what}` is missing the argument{plural} {}",
                        missing.join(", ")
                    ),
                ),
            );
        }
        slots
    }
}

/// Returns the node index of every positional argument, with the base of
/// a method call first.
fn positional(args: &[ast::Arg<'_>], receiver: Option<Receiver<'_>>) -> Vec<Option<usize>> {
    receiver
        .iter()
        .map(|(base, _)| Some(base.syntax().index()))
        .chain(args.iter().map(|a| a.value().map(|v| v.syntax().index())))
        .collect()
}
