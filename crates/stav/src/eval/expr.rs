//! Evaluating expressions.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::rc::Rc;

use super::body::{Parts, Written, elements};
use super::builtins::length;
use super::env::{Env, Slot, bind, lookup};
use super::machine::divide;
#[cfg(test)]
use super::machine::is_walked;
use super::merge::{Frame, Seg};
use super::val::{FnVal, Key as MapKey, PathVal, RefVal, SymbolVal, Val, VariantVal};
use super::{Eval, R, Stop, grow};
use crate::ast::{self, BinaryOp, Expr, Key, LiteralKind, StrPart, UnaryOp};
use crate::check::FileId;
use crate::check::builtins::Builtin;
use crate::check::model::{Callee, Fact, LetFact, LocalId, Meaning, Read, SelfRead, UnitId};
use crate::check::suggest::did_you_mean;
use crate::check::types::{StructId, SumId, SymbolId, Type, TypeId};
use crate::diagnostic::Diagnostic;
use crate::edition::Edition;
use crate::lexer::{parse_float, parse_int};
use crate::span::{SourceSpan, Span};
use crate::syntax::{SyntaxNode, SyntaxToken};

/// The context an expression is evaluated in.
pub(crate) struct Cx<'f> {
    pub(crate) unit: UnitId,
    pub(crate) file: FileId,
    pub(crate) env: Env,
    /// The blocks `self` reads resolve against, outermost first. Empty
    /// where `self` cannot be read.
    pub(crate) frames: &'f [Frame],
}

impl<'f> Cx<'f> {
    pub(crate) fn with_env(&self, env: Env) -> Cx<'f> {
        Cx {
            unit: self.unit,
            file: self.file,
            env,
            frames: self.frames,
        }
    }

    pub(crate) fn at(&self, span: Span) -> SourceSpan {
        SourceSpan {
            file: self.file,
            span,
        }
    }
}

impl<'c> Eval<'c> {
    /// Evaluates an expression.
    pub(crate) fn expr(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Val> {
        #[cfg(test)]
        if self.forced == Some(true) && !is_walked(e) {
            crate::work::note_refusal();
        }
        let at = cx.at(e.syntax().span());
        self.step(at)?;
        self.enter(at)?;
        let result = grow(|| self.expr_inner(cx, e, at));
        self.leave();
        result
    }

    /// Returns the value of an expression that reads an opaque field, which
    /// a validation leaves unknown. The expression is a definition of its
    /// own and never lies inside a function, so no `try` in it can return.
    ///
    /// # Errors
    ///
    /// Stops with `E0619` in an evaluation.
    pub(super) fn unchecked(&self, read: &Read) -> R<Val> {
        match self.validation {
            Some(_) => Ok(Val::Unknown),
            None => Err(self.entered(read)),
        }
    }

    /// Dispatches on the kind of expression. Every arm calls a function of
    /// its own, so that this frame stays small, because evaluation recurses
    /// through it once per nested expression.
    fn expr_inner(&mut self, cx: &Cx<'_>, e: Expr<'c>, at: SourceSpan) -> R<Val> {
        let (ty, meaning) = match self.fact(cx.unit, e.syntax().index()) {
            Fact::Expr(f) => (f.ty, &f.meaning),
            Fact::Unchecked(read) => return self.unchecked(read),
            _ => return Err(self.bug(cx.file, at.span, "an expression has no facts")),
        };
        match e {
            Expr::Literal(literal) => self.literal(cx, literal, ty, meaning, at),
            Expr::Str(string) => self.string(cx, string, meaning, at),
            Expr::Name(name) => match name.token() {
                Some(token) => self.name(cx, token, meaning, at),
                None => Err(self.bug(cx.file, at.span, "a name has no token")),
            },
            Expr::Symbol(symbol) => self.symbol_word(cx, symbol, meaning, at),
            Expr::SelfExpr(_) => Err(self.bug(cx.file, at.span, "`self` stands alone")),
            Expr::List(list) => self.list(cx, list, ty, at),
            Expr::ListComp(comp) => self.list_comp(cx, comp, ty, meaning, at),
            Expr::Map(map) => match meaning {
                Meaning::Struct(s) => self.struct_value(cx, *s, map.entries().collect(), at, None),
                _ => self.map_literal(cx, map, ty, at, None),
            },
            Expr::MapComp(comp) => self.map_comp(cx, comp, ty, meaning, at),
            Expr::StructLit(lit) => match meaning {
                Meaning::Struct(s) => self.struct_value(cx, *s, lit.entries().collect(), at, None),
                _ => Err(self.bug(cx.file, at.span, "a struct literal has no struct")),
            },
            Expr::With(with) => match meaning {
                Meaning::Struct(s) => self.with_value(cx, *s, with, at),
                _ => Err(self.bug(cx.file, at.span, "a record update has no struct type")),
            },
            Expr::Paren(paren) => match paren.expr() {
                Some(inner) => self.expr(cx, inner),
                None => Err(self.bug(cx.file, at.span, "parentheses are empty")),
            },
            Expr::Call(call) => match meaning {
                Meaning::Call(fact) => match self.loop_unit(cx, e, fact) {
                    Some(result) => result,
                    None => self.call(cx, call, fact, at, None),
                },
                Meaning::Path { .. } => self.path_value(meaning, at),
                _ => Err(self.bug(cx.file, at.span, "a call has no callee")),
            },
            Expr::Field(field) => self.field(cx, field, meaning, at),
            Expr::Index(index) => self.index(cx, index, at),
            Expr::Binary(binary) => self.binary(cx, binary, at),
            Expr::Unary(unary) => self.unary(cx, unary, at),
            Expr::If(branch) => self.if_expr(cx, branch, at),
            Expr::Match(m) => self.match_expr(cx, m, at),
            Expr::Let(l) => self.let_expr(cx, l, at),
            Expr::Lambda(lambda) => Ok(Val::Fn(Rc::new(FnVal::Lambda {
                unit: cx.unit,
                node: lambda.syntax().index(),
                env: cx.env.clone(),
            }))),
            Expr::Part(part) => self.part(cx, part),
            Expr::Try(t) => self.try_value(cx, t, meaning, at),
        }
    }

    /// Evaluates `try e`: the value inside an `ok` or a present `Option`,
    /// or an early return of the `err` or `none`.
    fn try_value(
        &mut self,
        cx: &Cx<'_>,
        t: ast::TryExpr<'c>,
        meaning: &Meaning,
        at: SourceSpan,
    ) -> R<Val> {
        let Meaning::Try { ret, result } = meaning else {
            return Err(self.bug(cx.file, at.span, "a `try` has no facts"));
        };
        let Some(operand) = t.operand() else {
            return Err(self.bug(cx.file, at.span, "`try` has no operand"));
        };
        let value = self.expr(cx, operand)?;
        if matches!(value, Val::Unknown) {
            return Err(Stop::Return(Val::Unknown));
        }
        if !result {
            return match value {
                Val::None => Err(Stop::Return(Val::None)),
                value => Ok(value),
            };
        }
        match value {
            Val::None => Err(Stop::Return(Val::None)),
            Val::Variant(v) => {
                if v.decl != self.c.types.result_sum {
                    return Err(self.bug(
                        cx.file,
                        at.span,
                        "a `try` operand is not the built-in `Result`",
                    ));
                }
                let error_index = self
                    .c
                    .types
                    .sum(v.sum)
                    .variant("err")
                    .map(|(index, _)| index)
                    .unwrap_or(1);
                if v.index as usize == error_index {
                    let value = self.rethrown(&v, *ret, at)?;
                    Err(Stop::Return(value))
                } else {
                    Ok(v.fields.first().cloned().unwrap_or(Val::None))
                }
            }
            _ => Err(self.bug(
                cx.file,
                at.span,
                "a `try` operand is not an `Option` or a `Result`",
            )),
        }
    }

    /// Returns the `err` that a `try` returns into the type `ret` for `v`, the
    /// `err` of its operand.
    pub(super) fn rethrown(&mut self, v: &VariantVal, ret: TypeId, at: SourceSpan) -> R<Val> {
        let error = v.fields.first().cloned().unwrap_or(Val::None);
        let ret = self.c.types.resolve(ret);
        let Type::Sum(s) = self.c.types.get(self.c.types.peel(ret)).clone() else {
            return Err(self.bug(
                at.file,
                at.span,
                "a `try` returns into a type that is not a `Result`",
            ));
        };
        let found = self.c.types.sum(s).variant("err");
        let index = found.map_or(1, |(index, _)| index);
        let known = self.payload_type(v.sum, v.index as usize);
        if let (Some(ty), Some(known)) = (self.payload_type(s, index), known) {
            self.refine_beyond(ty, [known], &error, at)?;
        }
        self.new_variant(s, index, Some(vec![error]), at)
    }

    fn string(
        &mut self,
        cx: &Cx<'_>,
        string: ast::Str<'c>,
        meaning: &Meaning,
        at: SourceSpan,
    ) -> R<Val> {
        let Some(text) = self.string_text(cx, string)? else {
            return Ok(Val::Unknown);
        };
        match meaning {
            Meaning::Symbol(s) => self.symbol(*s, &text, at),
            Meaning::RefLabel(t) => Ok(self.reference(*t, text, at)),
            _ => self.new_str(text, at),
        }
    }

    fn symbol_word(
        &mut self,
        cx: &Cx<'_>,
        symbol: ast::Symbol<'c>,
        meaning: &Meaning,
        at: SourceSpan,
    ) -> R<Val> {
        match meaning {
            Meaning::Symbol(s) => {
                let text = symbol.token().map_or("", |t| t.text());
                self.symbol(*s, text, at)
            }
            _ => Err(self.bug(cx.file, at.span, "a symbol word has no symbol type")),
        }
    }

    fn list(&mut self, cx: &Cx<'_>, list: ast::List<'c>, ty: TypeId, at: SourceSpan) -> R<Val> {
        let items = list
            .items()
            .map(|item| self.statement_unit(cx, item))
            .collect::<R<Vec<Val>>>()?;
        self.sequence(items, ty, at)
    }

    /// Evaluates an expression like [`Eval::expr`], and also returns
    /// where the parts of its value were written when it is a literal: a
    /// list, struct or map literal, or a call of a variant with payload.
    /// `Data` literals record nothing, because `Data` values merge by
    /// their shape.
    pub(crate) fn written(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<(Val, Option<Rc<Parts>>)> {
        let at = cx.at(e.syntax().span());
        let fact = match self.fact(cx.unit, e.syntax().index()) {
            Fact::Expr(fact) => fact,
            Fact::Unchecked(read) => return Ok((self.unchecked(read)?, None)),
            _ => return Err(self.bug(cx.file, at.span, "an expression has no facts")),
        };
        let ty = fact.ty;
        let types = &self.c.types;
        let shape = types.get(types.peel(ty));
        let recorded = match (e, &fact.meaning) {
            (Expr::Paren(_), _) => true,
            (Expr::List(_), _) => matches!(shape, Type::List(_) | Type::Set(_)),
            (Expr::Map(_), Meaning::Struct(_)) | (Expr::StructLit(_), Meaning::Struct(_)) => true,
            (Expr::Map(_), _) => matches!(shape, Type::Map(..)),
            (Expr::Call(_), Meaning::Call(call)) => match call.callee {
                Callee::Variant { sum, variant } => types
                    .sum(sum)
                    .variants
                    .get(variant)
                    .is_some_and(|v| v.fields.is_some()),
                _ => false,
            },
            _ => false,
        };
        if !recorded {
            return Ok((self.statement_unit(cx, e)?, None));
        }
        self.step(at)?;
        self.enter(at)?;
        let result = grow(|| self.written_inner(cx, e, &fact.meaning, ty, at));
        self.leave();
        result
    }

    fn written_inner(
        &mut self,
        cx: &Cx<'_>,
        e: Expr<'c>,
        meaning: &'c Meaning,
        ty: TypeId,
        at: SourceSpan,
    ) -> R<(Val, Option<Rc<Parts>>)> {
        let mut entries = Vec::new();
        let value = match (e, meaning) {
            (Expr::Paren(paren), _) => match paren.expr() {
                Some(inner) => return self.written(cx, inner),
                None => return Err(self.bug(cx.file, at.span, "parentheses are empty")),
            },
            (Expr::List(list), _) => {
                let mut elements = Vec::new();
                for item in list.items() {
                    let (value, parts) = self.written(cx, item)?;
                    let span = item.syntax().span();
                    elements.push((value, Written { span, parts }));
                }
                let items = elements.iter().map(|(v, _)| v.clone()).collect();
                let value = self.sequence(items, ty, at)?;
                return Ok((value, Some(Rc::new(Parts::Elements(elements)))));
            }
            (Expr::Map(map), Meaning::Struct(s)) => {
                self.struct_value(cx, *s, map.entries().collect(), at, Some(&mut entries))?
            }
            (Expr::StructLit(lit), Meaning::Struct(s)) => {
                self.struct_value(cx, *s, lit.entries().collect(), at, Some(&mut entries))?
            }
            (Expr::Map(map), _) => self.map_literal(cx, map, ty, at, Some(&mut entries))?,
            (Expr::Call(call), Meaning::Call(fact)) => {
                let value = self.call(cx, call, fact, at, Some(&mut entries))?;
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                let call = Written {
                    span: at.span,
                    parts: Some(Rc::new(Parts::Entries(entries))),
                };
                return Ok((value, Some(Rc::new(Parts::Payload(call)))));
            }
            _ => return Err(self.bug(cx.file, at.span, "a literal records no parts")),
        };
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        Ok((value, Some(Rc::new(Parts::Entries(entries)))))
    }

    /// Returns the elements as a set when `ty` is a set type, and as a
    /// list otherwise.
    fn sequence(&mut self, items: Vec<Val>, ty: TypeId, at: SourceSpan) -> R<Val> {
        if matches!(self.c.types.get(self.c.types.peel(ty)), Type::Set(_)) {
            self.new_set(items, at)
        } else {
            self.new_list(items, at)
        }
    }

    fn list_comp(
        &mut self,
        cx: &Cx<'_>,
        comp: ast::ListComp<'c>,
        ty: TypeId,
        meaning: &Meaning,
        at: SourceSpan,
    ) -> R<Val> {
        let Meaning::Binds(binds) = meaning else {
            return Err(self.bug(cx.file, at.span, "a comprehension has no bindings"));
        };
        let Some(source) = comp.source() else {
            return self.new_list(Vec::new(), at);
        };
        let source = self.expr(cx, source)?;
        if matches!(source, Val::Unknown) {
            return self.left_out(cx.unit, [comp.syntax()]);
        }
        let mut items = Vec::new();
        for element in elements(&source, binds.len() == 2) {
            let inner = cx.with_env(bind_element(&cx.env, binds, element));
            if let Some(guard) = comp.guard() {
                match self.truth(&inner, guard)? {
                    Some(true) => {}
                    Some(false) => continue,
                    None => return self.left_out(cx.unit, [comp.syntax()]),
                }
            }
            if let Some(value) = comp.value() {
                items.push(self.expr(&inner, value)?);
            }
        }
        self.sequence(items, ty, at)
    }

    fn if_expr(&mut self, cx: &Cx<'_>, branch: ast::IfExpr<'c>, at: SourceSpan) -> R<Val> {
        let Some(condition) = branch.condition() else {
            return Err(self.bug(cx.file, at.span, "an `if` has no condition"));
        };
        let taken = match self.truth(cx, condition)? {
            Some(true) => branch.then_branch(),
            Some(false) => branch.else_branch(),
            None => {
                let branches = [branch.then_branch(), branch.else_branch()];
                return self.left_out(cx.unit, branches.into_iter().flatten().map(Expr::syntax));
            }
        };
        match taken {
            Some(e) => self.expr(cx, e),
            None => Err(self.bug(cx.file, at.span, "an `if` has no branch")),
        }
    }

    fn let_expr(&mut self, cx: &Cx<'_>, l: ast::LetExpr<'c>, at: SourceSpan) -> R<Val> {
        let mut env = cx.env.clone();
        for binding in l.bindings() {
            let Fact::Let(LetFact::Local(id)) = self.fact(cx.unit, binding.syntax().index()) else {
                continue;
            };
            let Some(value) = binding.value() else {
                continue;
            };
            let val = self.expr(&cx.with_env(env.clone()), value)?;
            if binding.ty().is_some() {
                let ty = self.local_type(cx.unit, *id);
                self.refine(ty, &val, cx.at(value.syntax().span()))?;
            }
            env = bind(&env, *id, Slot::Ready(val));
        }
        match l.body() {
            Some(body) => self.expr(&cx.with_env(env), body),
            None => Err(self.bug(cx.file, at.span, "a `let` has no body")),
        }
    }

    /// Evaluates a condition. Returns `None` when it is unknown.
    pub(crate) fn truth(&mut self, cx: &Cx<'_>, e: Expr<'c>) -> R<Option<bool>> {
        let value = self.expr(cx, e)?;
        self.known_truth(cx, e, &value)
    }

    /// Returns the condition that `value`, the one of `e`, gives.
    pub(crate) fn known_truth(&self, cx: &Cx<'_>, e: Expr<'c>, value: &Val) -> R<Option<bool>> {
        match *value {
            Val::Bool(b) => Ok(Some(b)),
            Val::Unknown => Ok(None),
            _ => Err(self.bug(cx.file, e.syntax().span(), "a condition is not a `Bool`")),
        }
    }

    pub(crate) fn local_type(&self, unit: UnitId, id: LocalId) -> TypeId {
        self.c
            .units
            .get(unit.index())
            .and_then(|u| u.locals.get(id.index()))
            .map_or(TypeId::ERROR, |l| l.ty)
    }

    fn literal(
        &mut self,
        cx: &Cx<'_>,
        literal: ast::Literal<'c>,
        ty: TypeId,
        meaning: &Meaning,
        at: SourceSpan,
    ) -> R<Val> {
        let text = literal.token().map_or("", |t| t.text());
        let bug = || self.bug(cx.file, at.span, "a literal is malformed");
        Ok(match literal.kind().ok_or_else(bug)? {
            LiteralKind::Int => {
                let value = parse_int(text).ok_or_else(bug)?;
                if self.c.types.peel(ty) == TypeId::FLOAT {
                    #[allow(
                        clippy::cast_precision_loss,
                        reason = "an integer literal written as a float"
                    )]
                    let value = value as f64;
                    Val::Float(value)
                } else {
                    Val::Int(value)
                }
            }
            LiteralKind::Bytes => {
                let len = crate::bytes::decoded_len(text).ok_or_else(bug)?;
                let mut bytes = self.byte_buffer(len, at)?;
                crate::bytes::decode_into(text, &mut bytes)
                    .ok_or_else(|| self.bug(cx.file, at.span, "a literal is malformed"))?;
                Val::Bytes(Rc::new(bytes))
            }
            LiteralKind::Float => Val::Float(parse_float(text).ok_or_else(bug)?),
            LiteralKind::True => Val::Bool(true),
            LiteralKind::False => Val::Bool(false),
            LiteralKind::None => Val::None,
            LiteralKind::Absent => {
                return Err(self.bug(cx.file, at.span, "`absent` is evaluated as a value"));
            }
            LiteralKind::Path => match meaning {
                Meaning::Path { .. } => self.path_value(meaning, at)?,
                _ => return Err(bug()),
            },
        })
    }

    /// Returns the path value of a path literal or of a call of the path
    /// constructor.
    pub(super) fn path_value(&self, meaning: &Meaning, at: SourceSpan) -> R<Val> {
        match meaning {
            Meaning::Path { root, rel } => Ok(Val::Path(Rc::new(PathVal {
                root: *root,
                rel: rel
                    .as_ref()
                    .map_or_else(String::new, |r| r.as_str().to_owned()),
            }))),
            _ => Err(self.bug(at.file, at.span, "a path has no meaning")),
        }
    }

    /// Returns the value of a string, with its escapes decoded and its
    /// interpolations evaluated. Returns `None` when one of them is unknown.
    pub(crate) fn string_text(&mut self, cx: &Cx<'_>, string: ast::Str<'c>) -> R<Option<String>> {
        let mut text = String::new();
        let mut known = true;
        for part in string.parts() {
            match part {
                StrPart::Text(token) => text.push_str(token.text()),
                StrPart::Escape(token) => match ast::unescape(token.text()) {
                    Some(c) => text.push(c),
                    None => {
                        return Err(self.bug(cx.file, token.span(), "an escape is invalid"));
                    }
                },
                StrPart::Interp(interp) => {
                    let Some(e) = interp.expr() else { continue };
                    let value = self.passing_unit(cx, e)?;
                    if value.holds_unknown() {
                        known = false;
                    } else {
                        text.push_str(&value.text(&self.c.types));
                    }
                }
            }
            self.reserve_str(text.len(), cx.at(string.syntax().span()))?;
        }
        Ok(known.then_some(text))
    }

    /// Returns a value of a symbol type, with the text the host's parser
    /// makes of it. The value is unknown in a validation against an
    /// interface, which has no such parser.
    pub(crate) fn symbol(&mut self, ty: SymbolId, text: &str, at: SourceSpan) -> R<Val> {
        if self.validation.as_ref().is_some_and(|v| v.interface) {
            return Ok(Val::Unknown);
        }
        let Some(def) = self.c.symbols.get(ty.index()) else {
            return Err(self.bug(at.file, at.span, "a symbol type is unknown"));
        };
        if def.complete && !def.values.iter().any(|v| v == text) {
            return Err(self.stop(
                at,
                Diagnostic::error(
                    "E0613",
                    at.span,
                    format!(
                        "`{text}` is not a valid `{}`: it is not one of its values",
                        def.name
                    ),
                )
                .with_optional_help(did_you_mean(text, def.values.iter().map(String::as_str))),
            ));
        }
        match (def.parse)(text) {
            Ok(canonical) => Ok(Val::Symbol(Rc::new(SymbolVal {
                ty,
                text: canonical,
                file: at.file,
                span: at.span,
            }))),
            Err(reason) => Err(self.stop(
                at,
                Diagnostic::error(
                    "E0613",
                    at.span,
                    format!("`{text}` is not a valid `{}`: {reason}", def.name),
                ),
            )),
        }
    }

    pub(crate) fn reference(&self, target: StructId, label: String, at: SourceSpan) -> Val {
        Val::Ref(Rc::new(RefVal {
            target,
            label,
            file: at.file,
            span: at.span,
        }))
    }

    /// Evaluates an identifier, or a map comprehension key written as one.
    fn name(
        &mut self,
        cx: &Cx<'_>,
        token: SyntaxToken<'c>,
        meaning: &Meaning,
        at: SourceSpan,
    ) -> R<Val> {
        match meaning {
            Meaning::Local(id) => self.local(cx, *id, at),
            Meaning::Global(g) => self.global(*g, at, cx.frames),
            Meaning::FnName(g) => self.fn_name(*g, at),
            Meaning::Variant { sum, variant } => self.new_variant(*sum, *variant, None, at),
            Meaning::Symbol(s) => self.symbol(*s, token.text(), at),
            Meaning::RefLabel(t) => Ok(self.reference(*t, token.text().to_owned(), at)),
            _ => Err(self.bug(cx.file, at.span, "a name means nothing")),
        }
    }

    /// Returns the canonical address of a top-level function as a value.
    pub(crate) fn fn_name(&mut self, g: crate::check::types::GlobalId, at: SourceSpan) -> R<Val> {
        let address = self
            .c
            .address_of(g)
            .ok_or_else(|| self.bug(at.file, at.span, "a function has no address"))?;
        self.new_fn_name(address, at)
    }

    /// Returns the value of a local binding.
    pub(crate) fn local(&mut self, cx: &Cx<'_>, id: LocalId, at: SourceSpan) -> R<Val> {
        match lookup(&cx.env, id).cloned() {
            Some(Slot::Ready(v)) => Ok(v),
            Some(Slot::Late(late)) => {
                let e = self.expr_at(late.unit, late.node)?;
                let inner = Cx {
                    unit: late.unit,
                    file: self.unit_file(late.unit),
                    env: late.env.clone(),
                    frames: cx.frames,
                };
                let value = self.unit(&inner, e)?;
                if let Some(ty) = late.annotation {
                    self.refine(ty, &value, inner.at(e.syntax().span()))?;
                }
                Ok(value)
            }
            None => Err(self.bug(cx.file, at.span, "a local is not bound")),
        }
    }

    /// Reads `self.field`: the merged value of a field of an enclosing
    /// block, or of the struct a default is being evaluated for.
    pub(crate) fn self_read(&mut self, cx: &Cx<'_>, read: SelfRead, at: SourceSpan) -> R<Val> {
        let field = u32::try_from(read.field).unwrap_or(u32::MAX);
        match cx.frames.get(read.depth) {
            Some(Frame::Node(node)) => {
                let child = self.merge.child(*node, &Seg::Field(field));
                match child {
                    Some(child) => self.finalize(child),
                    None if self.under_unknown(*node) => Ok(Val::Unknown),
                    None => Ok(Val::None),
                }
            }
            Some(Frame::Building(index)) => self.building_field(*index, read.field, at),
            None => Err(self.bug(cx.file, at.span, "`self` has no block here")),
        }
    }

    fn field(
        &mut self,
        cx: &Cx<'_>,
        field: ast::FieldExpr<'c>,
        meaning: &Meaning,
        at: SourceSpan,
    ) -> R<Val> {
        match meaning {
            Meaning::Field {
                index, optional, ..
            } => {
                let Some(base) = field.base() else {
                    return Err(self.bug(cx.file, at.span, "a field access has no base"));
                };
                match self.expr(cx, base)? {
                    Val::Unknown => Ok(Val::Unknown),
                    Val::None if *optional => Ok(Val::None),
                    Val::Struct(s) => s
                        .fields
                        .get(*index)
                        .cloned()
                        .ok_or_else(|| self.bug(cx.file, at.span, "a field is missing")),
                    _ => Err(self.bug(cx.file, at.span, "a field access has no struct")),
                }
            }
            Meaning::Global(g) => self.global(*g, at, cx.frames),
            Meaning::FnName(g) => self.fn_name(*g, at),
            Meaning::Host(h) => Ok(Val::Fn(Rc::new(FnVal::Host(*h)))),
            Meaning::Variant { sum, variant } => self.new_variant(*sum, *variant, None, at),
            Meaning::SelfField(read) => self.self_read(cx, *read, at),
            _ => Err(self.bug(cx.file, at.span, "a field access means nothing")),
        }
    }

    fn index(&mut self, cx: &Cx<'_>, index: ast::IndexExpr<'c>, at: SourceSpan) -> R<Val> {
        let Some(base) = index.base() else {
            return Err(self.bug(cx.file, at.span, "an index is incomplete"));
        };
        let base = self.expr(cx, base)?;
        if let Some((start, end)) = index.slice() {
            let start = match start {
                Some(e) => Some(self.expr(cx, e)?),
                None => None,
            };
            let end = match end {
                Some(e) => Some(self.expr(cx, e)?),
                None => None,
            };
            return self.sliced(base, [start, end], at);
        }
        let Some(key) = index.index() else {
            return Err(self.bug(cx.file, at.span, "an index is incomplete"));
        };
        let key = self.expr(cx, key)?;
        self.indexed(&base, &key, at)
    }

    /// Returns the element of `base` at `key`.
    pub(super) fn indexed(&mut self, base: &Val, key: &Val, at: SourceSpan) -> R<Val> {
        self.charge_texts([key], at)?;
        match (base, key) {
            (Val::Unknown, _) | (_, Val::Unknown) => Ok(Val::Unknown),
            (Val::List(list), Val::Int(i)) => usize::try_from(*i)
                .ok()
                .and_then(|i| list.items.get(i))
                .cloned()
                .ok_or_else(|| {
                    self.fail(
                        at,
                        "E0604",
                        format!(
                            "index {i} is out of range for a list of {} elements",
                            list.items.len()
                        ),
                    )
                }),
            (Val::Map(map), key) => map_get(map, key).ok_or_else(|| {
                self.fail(
                    at,
                    "E0604",
                    format!("the map has no key `{}`", key.text(&self.c.types)),
                )
                .with_help("use `get(map, key)` for an `Option`")
            }),
            _ => Err(self.bug(at.file, at.span, "an index has the wrong types")),
        }
    }

    /// Evaluates a slice of a list, string or byte sequence. A bound left out is the
    /// start or the end of the collection.
    pub(super) fn sliced(&mut self, base: Val, bounds: [Option<Val>; 2], at: SourceSpan) -> R<Val> {
        if [Some(&base), bounds[0].as_ref(), bounds[1].as_ref()]
            .into_iter()
            .flatten()
            .any(|v| matches!(v, Val::Unknown))
        {
            return Ok(Val::Unknown);
        }
        let unit = match &base {
            Val::Bytes(_) => "bytes",
            Val::Str(_) => "characters",
            _ => "elements",
        };
        let len = length(&base);
        let [start, end] = bounds;
        let start = start.unwrap_or(Val::Int(0));
        let end = end.unwrap_or(Val::Int(len));
        let (Val::Int(start), Val::Int(end)) = (&start, &end) else {
            return Err(self.bug(at.file, at.span, "a slice has the wrong bounds"));
        };
        let out_of_range = || {
            self.stop(
                at,
                Diagnostic::error(
                    "E0604",
                    at.span,
                    format!("the slice {start}..{end} is out of range for {len} {unit}"),
                )
                .with_help(format!(
                    "the bounds must satisfy 0 <= start <= end <= {len}"
                )),
            )
        };
        let (Ok(start), Ok(end)) = (usize::try_from(*start), usize::try_from(*end)) else {
            return Err(out_of_range());
        };
        if start > end || end > usize::try_from(len).unwrap_or(usize::MAX) {
            return Err(out_of_range());
        }
        match &base {
            Val::Bytes(bytes) => self.new_bytes(&bytes[start..end], at),
            Val::List(list) => self.new_list(list.items[start..end].to_vec(), at),
            Val::Str(s) => {
                let text: String = s.chars().skip(start).take(end - start).collect();
                self.new_str(text, at)
            }
            _ => Err(self.bug(at.file, at.span, "a slice has the wrong base")),
        }
    }

    /// Evaluates a map literal. With `parts`, it also records where each
    /// entry was written.
    fn map_literal(
        &mut self,
        cx: &Cx<'_>,
        map: ast::Map<'c>,
        ty: TypeId,
        at: SourceSpan,
        mut parts: Option<&mut Vec<(String, Written)>>,
    ) -> R<Val> {
        let key_sum = match self.c.types.get(self.c.types.peel(ty)) {
            Type::Map(k, _) => self.c.types.as_sum(*k),
            _ => None,
        };
        let mut entries: BTreeMap<MapKey, Val> = BTreeMap::new();
        let mut known = true;
        for entry in map.entries() {
            let (Some(key), Some(value)) = (entry.key(), entry.value()) else {
                continue;
            };
            let Some(text) = self.key_text(cx, key)? else {
                known = false;
                self.statement_unit(cx, value)?;
                continue;
            };
            let name = parts.is_some().then(|| text.clone());
            let key_at = cx.at(key.span());
            let key = self.map_key(key_sum, text, key_at)?;
            let value = match (parts.as_deref_mut(), name) {
                (Some(parts), Some(name)) => {
                    let (value, inner) = self.written(cx, value)?;
                    let span = entry.syntax().span();
                    parts.push((name, Written { span, parts: inner }));
                    value
                }
                _ => self.statement_unit(cx, value)?,
            };
            self.step(at)?;
            self.insert(&mut entries, (key, value), false, key_at)?;
        }
        if !known {
            return Ok(Val::Unknown);
        }
        self.new_map(entries.into_iter().map(|(k, v)| (k.0, v)).collect(), at)
    }

    /// Adds an entry to a map, whose key can be `computed` by a comprehension.
    pub(super) fn insert(
        &self,
        entries: &mut BTreeMap<MapKey, Val>,
        (key, value): (Val, Val),
        computed: bool,
        at: SourceSpan,
    ) -> R<()> {
        match entries.entry(MapKey(key)) {
            Entry::Vacant(slot) => {
                slot.insert(value);
                Ok(())
            }
            Entry::Occupied(slot) => {
                let key = slot.key().0.text(&self.c.types);
                let message = match computed {
                    true => format!("the comprehension produces the key `{key}` more than once"),
                    false => format!("the key `{key}` is given more than once"),
                };
                Err(self.fail(at, "E0605", message))
            }
        }
    }

    /// Returns the key of a map entry: the variant of that name for a map
    /// keyed by a sum type, or the string.
    pub(super) fn map_key(
        &mut self,
        sum: Option<SumId>,
        text: impl AsRef<str> + Into<Rc<str>>,
        at: SourceSpan,
    ) -> R<Val> {
        let Some(sum) = sum else {
            return self.new_str(text, at);
        };
        let def = self.c.types.sum(sum);
        let text = text.as_ref();
        match def.variant(text) {
            Some((index, _)) => self.new_variant(sum, index, None, at),
            None => Err(self.fail(
                at,
                "E0604",
                format!("`{text}` is not a variant of `{}`", def.name.show()),
            )),
        }
    }

    fn map_comp(
        &mut self,
        cx: &Cx<'_>,
        comp: ast::MapComp<'c>,
        ty: TypeId,
        meaning: &Meaning,
        at: SourceSpan,
    ) -> R<Val> {
        let (binds, key_meaning) = match meaning {
            Meaning::Binds(binds) => (binds, None),
            Meaning::MapCompKey { binds, key } => (binds, Some(key.as_ref())),
            _ => return Err(self.bug(cx.file, at.span, "a comprehension has no bindings")),
        };
        let key_sum = match self.c.types.get(self.c.types.peel(ty)) {
            Type::Map(k, _) => self.c.types.as_sum(*k),
            _ => None,
        };
        let Some(source) = comp.source() else {
            return self.new_map(Vec::new(), at);
        };
        let source = self.expr(cx, source)?;
        if matches!(source, Val::Unknown) {
            return self.left_out(cx.unit, [comp.syntax()]);
        }
        let mut entries: BTreeMap<MapKey, Val> = BTreeMap::new();
        for element in elements(&source, binds.len() == 2) {
            let inner = cx.with_env(bind_element(&cx.env, binds, element));
            if let Some(guard) = comp.guard() {
                match self.truth(&inner, guard)? {
                    Some(true) => {}
                    Some(false) => continue,
                    None => return self.left_out(cx.unit, [comp.syntax()]),
                }
            }
            let (Some(key), Some(value)) = (comp.key(), comp.value()) else {
                continue;
            };
            let key_at = inner.at(key.span());
            let key = match (key, key_meaning) {
                (Key::Name(token), Some(meaning)) => self.name(&inner, token, meaning, key_at)?,
                (key, _) => {
                    let Some(text) = self.key_text(&inner, key)? else {
                        return self.left_out(cx.unit, [comp.syntax()]);
                    };
                    self.map_key(key_sum, text, key_at)?
                }
            };
            if matches!(key, Val::Unknown) {
                return self.left_out(cx.unit, [comp.syntax()]);
            }
            let value = self.expr(&inner, value)?;
            self.step(key_at)?;
            self.insert(&mut entries, (key, value), true, key_at)?;
        }
        self.new_map(entries.into_iter().map(|(k, v)| (k.0, v)).collect(), at)
    }

    fn binary(&mut self, cx: &Cx<'_>, binary: ast::BinaryExpr<'c>, at: SourceSpan) -> R<Val> {
        let (Some(op), Some(lhs), Some(rhs)) = (binary.op(), binary.lhs(), binary.rhs()) else {
            return Err(self.bug(cx.file, at.span, "an operator is incomplete"));
        };
        let op_at = binary.op_token().map_or(at, |t| cx.at(t.span()));
        match op {
            BinaryOp::And => {
                return match self.truth(cx, lhs)? {
                    Some(true) => Ok(self.truth(cx, rhs)?.map_or(Val::Unknown, Val::Bool)),
                    Some(false) => Ok(Val::Bool(false)),
                    None => self.left_out(cx.unit, [rhs.syntax()]),
                };
            }
            BinaryOp::Or => {
                return match self.truth(cx, lhs)? {
                    Some(true) => Ok(Val::Bool(true)),
                    Some(false) => Ok(self.truth(cx, rhs)?.map_or(Val::Unknown, Val::Bool)),
                    None => self.left_out(cx.unit, [rhs.syntax()]),
                };
            }
            BinaryOp::Coalesce => {
                let left = self.expr(cx, lhs)?;
                return match left {
                    Val::None => self.expr(cx, rhs),
                    Val::Unknown => self.left_out(cx.unit, [rhs.syntax()]),
                    left => Ok(left),
                };
            }
            _ => {}
        }
        let a = self.expr(cx, lhs)?;
        let b = self.expr(cx, rhs)?;
        let concatenates =
            op == BinaryOp::Concat && matches!((&a, &b), (Val::List(_), Val::List(_)));
        if !concatenates && (a.holds_unknown() || b.holds_unknown()) {
            return Ok(Val::Unknown);
        }
        if matches!(
            op,
            BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq
        ) {
            self.charge_texts([&a, &b], op_at)?;
        }
        match op {
            BinaryOp::Eq => Ok(Val::Bool(self.equals(&a, &b, op_at)?)),
            BinaryOp::NotEq => Ok(Val::Bool(!self.equals(&a, &b, op_at)?)),
            BinaryOp::Lt => Ok(Val::Bool(a.order(&b).is_lt())),
            BinaryOp::LtEq => Ok(Val::Bool(a.order(&b).is_le())),
            BinaryOp::Gt => Ok(Val::Bool(a.order(&b).is_gt())),
            BinaryOp::GtEq => Ok(Val::Bool(a.order(&b).is_ge())),
            BinaryOp::Concat => self.concat(&a, &b, at),
            _ => self.arithmetic(op, &a, &b, op_at, binary.syntax().edition()),
        }
    }

    /// Returns `Some` when the expression at `at` is `acc ++ list` with the
    /// accumulator of the `fold` around it, and is the result of its callback.
    /// The list is then copied for each element.
    pub(crate) fn grows_accumulator(&self, at: SourceSpan) -> Option<()> {
        let unit = self.c.units.iter().position(|unit| unit.file == at.file)?;
        let unit = UnitId::new(unit);
        let mut node = self.tree(at.file).root();
        let binary = loop {
            match Expr::cast(node) {
                Some(Expr::Binary(binary)) if node.span() == at.span => break binary,
                _ => {}
            }
            let holds =
                |n: &SyntaxNode<'_>| n.span().start <= at.span.start && at.span.end <= n.span().end;
            node = node.children().find(holds)?;
        };
        let ty = self.c.types.peel(self.static_type(unit, node.index()));
        if binary.op() != Some(BinaryOp::Concat) || !matches!(self.c.types.get(ty), Type::List(_)) {
            return None;
        }
        let meaning = |node: usize| match self.fact(unit, node) {
            Fact::Expr(fact) => Some(&fact.meaning),
            _ => None,
        };
        let Meaning::Local(left) = meaning(binary.lhs()?.syntax().index())? else {
            return None;
        };
        loop {
            let inner = Some(node.index());
            node = node.parent()?;
            let is_inner = |e: Option<Expr<'_>>| e.map(|e| e.syntax().index()) == inner;
            if let Some(arm) = ast::MatchArm::cast(node) {
                if !is_inner(arm.value()) {
                    return None;
                }
                continue;
            }
            match Expr::cast(node)? {
                Expr::Paren(_) | Expr::Match(_) => {}
                Expr::If(branch) if !is_inner(branch.condition()) => {}
                Expr::Let(l) if is_inner(l.body()) => {}
                Expr::Lambda(_) => break,
                _ => return None,
            }
        }
        let Meaning::Binds(binds) = meaning(node.index())? else {
            return None;
        };
        let call = node
            .ancestors()
            .skip(1)
            .find(|n| ast::Call::cast(*n).is_some())?;
        let Meaning::Call(call) = meaning(call.index())? else {
            return None;
        };
        let grows = call.callee == Callee::Builtin(Builtin::Fold)
            && call.args.last() == Some(&Some(node.index()))
            && binds.first() == Some(left);
        grows.then_some(())
    }

    /// Applies `++` at the place of the whole expression.
    pub(super) fn concat(&mut self, a: &Val, b: &Val, at: SourceSpan) -> R<Val> {
        match (a, b) {
            (Val::Bytes(x), Val::Bytes(y)) => {
                let len = x
                    .len()
                    .checked_add(y.len())
                    .ok_or_else(|| self.size_limit(at))?;
                let mut bytes = self.byte_buffer(len, at)?;
                bytes.extend_from_slice(x);
                bytes.extend_from_slice(y);
                Ok(Val::Bytes(Rc::new(bytes)))
            }
            (Val::Str(x), Val::Str(y)) => {
                self.reserve_str(x.len().saturating_add(y.len()), at)?;
                self.new_str(format!("{x}{y}"), at)
            }
            (Val::List(x), Val::List(y)) => {
                let len = x.items.len().saturating_add(y.items.len());
                self.reserve(u64::try_from(len).unwrap_or(u64::MAX), at)?;
                let mut items = Vec::with_capacity(len);
                items.extend(x.items.iter().cloned());
                items.extend(y.items.iter().cloned());
                self.new_list(items, at)
            }
            _ => Err(self.bug(at.file, at.span, "`++` has the wrong operands")),
        }
    }

    /// Applies an arithmetic operator that a file of `edition` writes.
    pub(super) fn arithmetic(
        &mut self,
        op: BinaryOp,
        a: &Val,
        b: &Val,
        at: SourceSpan,
        edition: Edition,
    ) -> R<Val> {
        match (a, b) {
            (Val::Int(x), Val::Int(y)) => {
                let (x, y) = (*x, *y);
                if matches!(op, BinaryOp::Div | BinaryOp::Rem) && y == 0 {
                    return Err(self.fail(at, "E0603", "division by zero"));
                }
                let result = match op {
                    BinaryOp::Add => x.checked_add(y),
                    BinaryOp::Sub => x.checked_sub(y),
                    BinaryOp::Mul => x.checked_mul(y),
                    BinaryOp::Div => divide(x, y, edition.floors_division()),
                    _ => Some(x.wrapping_rem(y)),
                };
                result.map(Val::Int).ok_or_else(|| {
                    self.fail(
                        at,
                        "E0601",
                        format!("integer overflow in `{x} {} {y}`", symbol(op)),
                    )
                })
            }
            (Val::Float(x), Val::Float(y)) => {
                let (x, y) = (*x, *y);
                if op == BinaryOp::Div && y == 0.0 {
                    return Err(self.fail(at, "E0603", "division by zero"));
                }
                let result = match op {
                    BinaryOp::Add => x + y,
                    BinaryOp::Sub => x - y,
                    BinaryOp::Mul => x * y,
                    _ => x / y,
                };
                self.finite(result, at)
            }
            _ => Err(self.bug(at.file, at.span, "arithmetic has the wrong operands")),
        }
    }

    /// Returns a float, or `E0602` when it is not finite.
    pub(crate) fn finite(&self, f: f64, at: SourceSpan) -> R<Val> {
        if f.is_finite() {
            Ok(Val::Float(f))
        } else {
            Err(self.fail(at, "E0602", "the result is not a finite number"))
        }
    }

    fn unary(&mut self, cx: &Cx<'_>, unary: ast::UnaryExpr<'c>, at: SourceSpan) -> R<Val> {
        let (Some(op), Some(operand)) = (unary.op(), unary.operand()) else {
            return Err(self.bug(cx.file, at.span, "an operator is incomplete"));
        };
        let value = self.expr(cx, operand)?;
        match (op, value) {
            (_, Val::Unknown) => Ok(Val::Unknown),
            (UnaryOp::Not, Val::Bool(b)) => Ok(Val::Bool(!b)),
            (UnaryOp::Neg, value) => self.negate(value, at),
            _ => Err(self.bug(cx.file, at.span, "an operator has the wrong operand")),
        }
    }

    /// Returns the negation of a number.
    pub(super) fn negate(&self, value: Val, at: SourceSpan) -> R<Val> {
        match value {
            Val::Int(i) => i
                .checked_neg()
                .map(Val::Int)
                .ok_or_else(|| self.fail(at, "E0601", format!("integer overflow in `-({i})`"))),
            Val::Float(f) => Ok(Val::Float(-f)),
            _ => Err(self.bug(at.file, at.span, "an operator has the wrong operand")),
        }
    }
}

/// Binds the names of a loop or comprehension to one element.
pub(crate) fn bind_element(
    env: &Env,
    binds: &[LocalId],
    (key, value): (Option<Val>, Option<Val>),
) -> Env {
    let mut env = env.clone();
    let mut ids = binds.iter();
    if let (Some(&id), Some(key)) = (ids.next(), key) {
        env = bind(&env, id, Slot::Ready(key));
    }
    if let (Some(&id), Some(value)) = (ids.next(), value) {
        env = bind(&env, id, Slot::Ready(value));
    }
    env
}

/// Returns the value of a map key.
pub(crate) fn map_get(map: &super::val::MapVal, key: &Val) -> Option<Val> {
    map.entries
        .binary_search_by(|(k, _)| k.order(key))
        .ok()
        .and_then(|i| map.entries.get(i))
        .map(|(_, v)| v.clone())
}

fn symbol(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Sub => "-",
        BinaryOp::Mul => "*",
        BinaryOp::Div => "/",
        _ => "%",
    }
}
