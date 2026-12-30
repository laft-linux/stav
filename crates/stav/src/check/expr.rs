//! Typing expressions.
//!
//! Checking is bidirectional. [`Checker::expr`] takes the type the
//! position of an expression requires, when there is one, and the
//! expression either uses it, for example to resolve a variant name, or
//! synthesizes its own type, which is then coerced to the expected one.

use std::borrow::Cow;
use std::sync::Arc;

use super::builtins::{self, Builtin};
use super::decls::{GlobalKind, LetState, TypeItem, ValueItem};
use super::first::FirstSpans;
use super::load::FileId;
use super::load::{Origin, join_relative};
use super::model::{ExprFact, Fact, LetFact, LocalId, Meaning, Read, ReadKind, SelfRead, Target};
use super::suggest::{Suggestion, last_span};
use super::totality::Node;
use super::types::{GlobalId, HostId, StructId, SumId, SymbolId, Type, TypeId};
use super::{Binding, BodyCx, Checker, Cx, DollarBinding, DollarName, Frame, SelfMode};
use crate::ast::{self, BinaryOp, Expr, Key, LiteralKind, StrKind, StrPart, UnaryOp};
use crate::diagnostic::Diagnostic;
use crate::eval::grow;
use crate::lexer::{is_ident_char, single_token};
use crate::span::Span;
use crate::syntax::SyntaxToken;
use crate::token::TokenKind;

/// The type supplied by the enclosing expression. A hint guides inference
/// while allowing a method receiver to synthesize its own opaque type.
#[derive(Clone, Copy)]
pub(super) enum Expected {
    /// Check against the type, or synthesize when it is absent.
    Check(Option<TypeId>),
    /// Use this type where inference needs context.
    Hint(TypeId),
    /// The type that a call which reads a document or data reads into. Any
    /// other expression synthesizes its type.
    Read(TypeId),
}

impl Expected {
    /// The type available for contextual inference.
    pub(super) fn ty(self) -> Option<TypeId> {
        match self {
            Self::Check(ty) => ty,
            Self::Hint(ty) => Some(ty),
            Self::Read(_) => None,
        }
    }

    /// The type the result must fit.
    pub(super) fn required(self) -> Option<TypeId> {
        match self {
            Self::Check(ty) => ty,
            Self::Hint(_) | Self::Read(_) => None,
        }
    }
}

/// What a static path such as `alias.Type.variant` names.
#[derive(Debug, Clone, Copy)]
pub(super) enum PathItem {
    Module(Option<super::FileId>),
    Type(TypeItem),
    Value(GlobalId),
    /// A host function of an imported host module.
    Host(HostId),
    Variant(SumId, usize),
    /// A path whose error has been reported.
    Error,
}

/// Returns whether a binding that reads the `self` of the body `top` can be
/// used in `cx`.
fn reads_allowed(cx: &Cx, top: Option<u32>) -> bool {
    match &cx.self_mode {
        SelfMode::Body(body) => Some(body.top) == top,
        SelfMode::Default(_) => top.is_none(),
        SelfMode::Forbidden(_) => false,
    }
}

impl<'p> Checker<'p> {
    /// Checks `e` against `expected`, or synthesizes its type when nothing
    /// is expected, and records what the evaluator needs to know about it.
    /// Returns the type of the expression in its position.
    pub(super) fn expr(&mut self, cx: &mut Cx, e: Expr<'p>, expected: Option<TypeId>) -> TypeId {
        self.expr_in_context(cx, e, Expected::Check(expected))
    }

    /// Checks or synthesizes the expression in the supplied context.
    pub(super) fn expr_in_context(
        &mut self,
        cx: &mut Cx,
        e: Expr<'p>,
        context: Expected,
    ) -> TypeId {
        if cx.unchecked.is_some() || self.watch.stopped() {
            return TypeId::ERROR;
        }
        let start = cx.reads.len();
        let (ty, meaning) = grow(|| self.expr_kind(cx, e, context));
        let expected = context.required();
        if matches!(meaning, Meaning::Plain)
            && cx.reads.len() == start
            && expected.is_none_or(|expected| expected == ty)
        {
            self.plain_fact(cx, e, ty);
            return ty;
        }
        let reads = cx.reads[start..].into();
        self.coerce(cx, e, ty, meaning, expected, reads)
    }

    fn coerce(
        &mut self,
        cx: &Cx,
        e: Expr<'p>,
        ty: TypeId,
        meaning: Meaning,
        expected: Option<TypeId>,
        reads: Box<[SelfRead]>,
    ) -> TypeId {
        let result = match expected {
            None => ty,
            Some(exp) => {
                let inner = self.types.unwrap_option(exp);
                let data_target = inner.unwrap_or(self.types.peel(exp));
                let fits = self.types.fits(ty, exp)
                    || self.unify_for_coerce(ty, exp)
                    || inner.is_some_and(|inner| {
                        self.types.fits(ty, inner) || self.unify_for_coerce(ty, inner)
                    })
                    || (data_target == TypeId::DATA && !self.types.has_code(ty));
                if !fits {
                    if data_target == TypeId::DATA && self.types.has_code(ty) {
                        self.error(
                            cx.file,
                            Diagnostic::error(
                                "E0412",
                                e.syntax().span(),
                                format!(
                                    "a `Data` value cannot hold `{}`",
                                    self.types.show_plain(ty)
                                ),
                            )
                            .with_help("functions, parts and capabilities are not data"),
                        );
                    } else {
                        let help = if self.types.is_refined(exp) {
                            None
                        } else {
                            self.quoted_literal_help(cx, e, data_target)
                        };
                        self.mismatch_with_help(cx.file, e.syntax().span(), exp, ty, help);
                    }
                }
                exp
            }
        };
        match (meaning, reads) {
            (Meaning::Plain, reads) if reads.is_empty() => self.plain_fact(cx, e, ty),
            (meaning, reads) => {
                self.fact(cx, e.syntax(), Fact::Expr(ExprFact { ty, meaning, reads }));
            }
        }
        result
    }

    /// Records that `e` has the type `ty`, means what its syntax says and
    /// reads nothing.
    fn plain_fact(&mut self, cx: &Cx, e: Expr<'p>, ty: TypeId) {
        if let Some(unit) = self.units.get_mut(cx.unit.index()) {
            unit.facts.set_plain(e.syntax().index(), ty);
        }
    }

    /// Unifies `found` with `expected` when either contains an inference
    /// variable, so that a generic call's arguments bind its type
    /// parameters.
    fn unify_for_coerce(&mut self, found: TypeId, expected: TypeId) -> bool {
        (self.types.contains_var(found) || self.types.contains_var(expected))
            && self.unify(found, expected)
    }

    /// Returns a hint for a string whose text would be a value of the type
    /// `want` without its quotes.
    fn quoted_literal_help(&self, cx: &Cx, e: Expr<'p>, want: TypeId) -> Option<Suggestion> {
        let Expr::Str(string) = e else { return None };
        let text = string.value()?;
        let without_quotes =
            |text: String| Suggestion::replace(format!("write `{text}`, without quotes"), text);
        let unquoted = match self.types.get(want) {
            Type::Int => single_token(&text) == Some(TokenKind::Int),
            Type::Float => single_token(&text) == Some(TokenKind::Float),
            Type::Bool => matches!(text.as_str(), "true" | "false"),
            Type::Sum(s) => {
                self.take_suggestion()?;
                let sum = self.types.sum(*s);
                let (_, variant) = sum.variant(&text)?;
                if variant.fields.is_some() {
                    return None;
                }
                let bound = |name: &str| {
                    cx.lookup(name).is_some() || self.lookup_value(cx.file, name).is_some()
                };
                if bound(&text) {
                    let item = self.lookup_type(cx.file, &sum.name)?;
                    let named = !bound(&sum.name)
                        && matches!(self.expand_alias(item), TypeItem::Sum(found) if found == *s);
                    return named
                        .then(|| format!("{}.{text}", sum.name.show()))
                        .map(without_quotes);
                }
                true
            }
            _ => false,
        };
        unquoted.then(|| without_quotes(text))
    }

    /// Reports that a value of type `found` is not accepted where
    /// `expected` is.
    pub(super) fn mismatch(
        &mut self,
        file: super::FileId,
        span: Span,
        expected: TypeId,
        found: TypeId,
    ) {
        self.mismatch_with_help(file, span, expected, found, None);
    }

    fn mismatch_with_help(
        &mut self,
        file: super::FileId,
        span: Span,
        expected: TypeId,
        found: TypeId,
        help: Option<Suggestion>,
    ) {
        if self.types.has_error(expected) || self.types.has_error(found) {
            return;
        }
        let (e, f) = (
            self.types.show_plain(self.types.resolve(expected)),
            self.types.show_plain(self.types.resolve(found)),
        );
        let mut diagnostic =
            Diagnostic::error("E0401", span, format!("expected `{e}`, found `{f}`"));
        if let Some((at, note)) = &self.signature_note
            && *at == span
        {
            diagnostic = diagnostic.with_note(note.clone());
        }
        if e == f {
            let names: Vec<String> = [expected, found]
                .iter()
                .filter_map(|t| self.types.origin(*t))
                .map(|file| self.program.file(file).name.clone())
                .collect();
            if let [a, b] = names.as_slice() {
                diagnostic = diagnostic.with_note(format!(
                    "the expected `{e}` is declared in `{a}`, the found one in `{b}`"
                ));
            }
        } else if found == TypeId::INT && self.types.peel(expected) == TypeId::FLOAT {
            diagnostic = diagnostic.with_help("convert it with `toFloat(...)`");
        }
        self.suggest(file, diagnostic, span, help);
    }

    /// Returns the type that literals and names are resolved against: the
    /// expected type without refinements and without `Option`.
    pub(super) fn look_through(&self, expected: Option<TypeId>) -> Option<TypeId> {
        let expected = expected?;
        Some(
            self.types
                .unwrap_option(expected)
                .unwrap_or_else(|| self.types.peel(expected)),
        )
    }

    fn expr_kind(&mut self, cx: &mut Cx, e: Expr<'p>, context: Expected) -> (TypeId, Meaning) {
        let partial = std::mem::take(&mut cx.partial);
        let expected = context.ty();
        let want = self.look_through(expected);
        match e {
            Expr::Literal(literal) => self.literal(cx, literal, expected, want),
            Expr::Str(string) => self.string(cx, string, want),
            Expr::Name(name) => match name.token() {
                Some(token) => self.name(cx, token, expected, want),
                None => (TypeId::ERROR, Meaning::Plain),
            },
            Expr::Symbol(symbol) => self.symbol_word(cx, symbol, want),
            Expr::SelfExpr(node) => {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0303",
                        node.syntax().span(),
                        "`self` must be followed by a field",
                    )
                    .with_help("write `self.<field>`"),
                );
                (TypeId::ERROR, Meaning::Plain)
            }
            Expr::List(list) => self.list(cx, list, expected, want),
            Expr::ListComp(comp) => self.list_comp(cx, comp, want),
            Expr::Map(map) => self.map_literal(cx, map, expected, want, partial),
            Expr::MapComp(comp) => self.map_comp(cx, comp, want),
            Expr::StructLit(lit) => self.struct_lit(cx, lit, want, partial),
            Expr::With(with) => self.with_expr(cx, with, expected, partial),
            Expr::Paren(paren) => match paren.expr() {
                Some(inner) => {
                    cx.partial = partial;
                    (self.expr_in_context(cx, inner, context), Meaning::Plain)
                }
                None => (TypeId::ERROR, Meaning::Plain),
            },
            Expr::Call(call) => self.call(cx, call, context, want),
            Expr::Field(field) => self.field(cx, field, expected),
            Expr::Index(index) => self.index(cx, index),
            Expr::Binary(binary) => self.binary(cx, binary, expected),
            Expr::Unary(unary) => self.unary(cx, unary, want),
            Expr::If(branch) => self.if_expr(cx, branch, context),
            Expr::Match(m) => self.match_expr(cx, m, context),
            Expr::Let(l) => self.let_expr(cx, l, context),
            Expr::Lambda(lambda) => self.lambda(cx, lambda, want),
            Expr::Part(part) => self.part_expr(cx, part, want),
            Expr::Try(t) => self.try_expr(cx, t),
        }
    }

    /// Checks `try e`, which unwraps an `Option` or a `Result` and returns
    /// the error or `none` from the enclosing function.
    fn try_expr(&mut self, cx: &mut Cx, t: ast::TryExpr<'p>) -> (TypeId, Meaning) {
        let Some(operand) = t.operand() else {
            return (TypeId::ERROR, Meaning::Plain);
        };
        let Some(ret) = cx.return_ty else {
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0446",
                    t.syntax().span(),
                    "`try` is allowed only inside a function or a lambda with a declared return type",
                )
                .with_help("write the enclosing function, or a lambda with `-> Type`"),
            );
            self.expr(cx, operand, None);
            return (TypeId::ERROR, Meaning::Plain);
        };
        let expected = if self.types.unwrap_option(ret).is_some() {
            let inner = self.types.fresh_var();
            Some(self.types.intern(Type::Option(inner)))
        } else if let Some((_, error)) = self.types.result_parts(ret) {
            let value = self.types.fresh_var();
            Some(self.specialize_sum(
                self.types.result_sum,
                &[value, error],
                &[],
                cx.file,
                t.syntax().span(),
                false,
            ))
        } else {
            None
        };
        let ty = self.expr(cx, operand, expected);
        let found = self.units[cx.unit.index()]
            .facts
            .expr_type(operand.syntax().index())
            .unwrap_or(ty);
        let wrong = self.types.has_error(found);
        let list_or_map = matches!(
            self.types.get(self.types.peel(found)),
            Type::List(_) | Type::Map(..)
        );
        if wrong && !list_or_map {
            return (TypeId::ERROR, Meaning::Plain);
        }
        if let Some(inner) = self.types.unwrap_option(found) {
            if self.types.unwrap_option(ret).is_none() {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0446",
                        t.syntax().span(),
                        "`try` on an `Option` needs the enclosing function to return an `Option`",
                    )
                    .with_help("return `Option<T>` from the enclosing function"),
                );
            }
            return (inner, Meaning::Try { ret, result: false });
        }
        if let Some((ok, error)) = self.types.result_parts(found) {
            let Some((_, returned)) = self.types.result_parts(ret) else {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0446",
                        t.syntax().span(),
                        "`try` on a `Result` needs the enclosing function to return a `Result`",
                    )
                    .with_help("return `Result<_, E>` with the same error type"),
                );
                return (TypeId::ERROR, Meaning::Plain);
            };
            if !self.types.same(error, returned) {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0446",
                        t.syntax().span(),
                        format!(
                            "`try` returns `{}`, but the enclosing function returns `{}`",
                            self.types.show_plain(error),
                            self.types.show_plain(returned)
                        ),
                    )
                    .with_help("make the error types the same"),
                );
            }
            return (ok, Meaning::Try { ret, result: true });
        }
        self.error(
            cx.file,
            Diagnostic::error(
                "E0446",
                t.syntax().span(),
                match wrong {
                    true => "`try` needs an `Option` or a `Result`, found a collection".to_owned(),
                    false => format!(
                        "`try` needs an `Option` or a `Result`, found `{}`",
                        self.types.show_plain(ty)
                    ),
                },
            )
            .with_help("wrap the value in an `Option` or return the built-in `Result`"),
        );
        (TypeId::ERROR, Meaning::Plain)
    }

    fn literal(
        &mut self,
        cx: &Cx,
        literal: ast::Literal<'p>,
        expected: Option<TypeId>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let span = literal.syntax().span();
        let Some(kind) = literal.kind() else {
            return (TypeId::ERROR, Meaning::Plain);
        };
        match kind {
            LiteralKind::Int if want == Some(TypeId::FLOAT) => (TypeId::FLOAT, Meaning::Plain),
            LiteralKind::Int => (TypeId::INT, Meaning::Plain),
            LiteralKind::Bytes => (TypeId::BYTES, Meaning::Plain),
            LiteralKind::Float => (TypeId::FLOAT, Meaning::Plain),
            LiteralKind::True | LiteralKind::False => (TypeId::BOOL, Meaning::Plain),
            LiteralKind::Path => {
                let text = literal.token().map_or("", |t| t.text());
                (TypeId::PATH, self.path_literal(cx, text, span))
            }
            LiteralKind::Absent => {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0449",
                        span,
                        "`absent` deletes an entry of a map, so it is valid only as the value of a map entry",
                    )
                    .with_help("write `services.web = absent`, or give an entry of a map literal the value `absent`"),
                );
                (expected.unwrap_or(TypeId::ERROR), Meaning::Plain)
            }
            LiteralKind::None => match expected {
                Some(exp) if self.types.unwrap_option(exp).is_some() => {
                    (self.types.peel(exp), Meaning::Plain)
                }
                Some(_) if want == Some(TypeId::DATA) => (TypeId::DATA, Meaning::Plain),
                Some(exp) if matches!(self.types.get(self.types.resolve(exp)), Type::Var(_)) => {
                    (exp, Meaning::Plain)
                }
                Some(exp) => {
                    if !self.types.has_error(exp) {
                        let ty = self.types.show_plain(exp);
                        self.error(
                            cx.file,
                            Diagnostic::error(
                                "E0401",
                                span,
                                format!("expected `{ty}`, found `none`"),
                            )
                            .with_help(format!("make the type `Option<{ty}>`")),
                        );
                    }
                    (exp, Meaning::Plain)
                }
                None => {
                    self.cannot_infer(cx, span, "none");
                    (TypeId::ERROR, Meaning::Plain)
                }
            },
        }
    }

    fn cannot_infer(&mut self, cx: &Cx, span: Span, what: &str) {
        let help = match what {
            "[]" => "add an annotation: `let xs: List<Str> = []`",
            "{}" => "add an annotation: `let m: Map<Str, Int> = {}`",
            _ => "add a type annotation",
        };
        self.error(
            cx.file,
            Diagnostic::error("E0430", span, format!("cannot infer the type of `{what}`"))
                .with_help(help),
        );
    }

    fn path_literal(&mut self, cx: &Cx, text: &str, span: Span) -> Meaning {
        let file = self.program.file(cx.file);
        let Origin::Path { root, rel } = &file.origin else {
            let diagnostic = match &file.origin {
                Origin::Package { name, .. } => Diagnostic::error(
                    "E0702",
                    span,
                    format!(
                        "the path `{text}` is in the package `{name}`, which has no import root"
                    ),
                )
                .with_help("declare the path in a file of the program and pass it to the package"),
                Origin::Std(_) | Origin::HostModule(_) | Origin::Host(_) => Diagnostic::error(
                    "E0702",
                    span,
                    format!("the path `{text}` in `{}` has no import root", file.name),
                ),
                Origin::Path { .. } => unreachable!("a file with an import root is not an error"),
            };
            self.error(cx.file, diagnostic);
            return Meaning::Plain;
        };
        match join_relative(rel, text) {
            Some(parts) => Meaning::Path {
                root: *root,
                rel: super::RelPath::from_parts(parts.iter().map(String::as_str)).map(Box::new),
            },
            None => {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0702",
                        span,
                        format!("the path `{text}` leaves its import root"),
                    ),
                );
                Meaning::Plain
            }
        }
    }

    /// Checks the call `path(...)`, whose one argument is a plain string
    /// literal, and returns the meaning of the call.
    pub(super) fn path_constructor(
        &mut self,
        cx: &mut Cx,
        args: &[ast::Arg<'p>],
        span: Span,
    ) -> Meaning {
        let file = cx.file;
        let invalid = |this: &mut Self, span: Span, message: String, help: &str| {
            this.error(
                file,
                Diagnostic::error("E0709", span, message).with_help(help),
            );
        };
        let literal = "`path(...)` takes one plain string literal";
        let help = "write the path as written, as in `path(\"./src/a.txt\")`";
        if let Some(named) = args.iter().find(|arg| arg.name().is_some()) {
            invalid(
                self,
                named.syntax().span(),
                format!("{literal}, found a named argument"),
                help,
            );
            self.synth_args(cx, args, None);
            return Meaning::Plain;
        }
        if args.len() != 1 {
            invalid(
                self,
                span,
                format!("{literal}, found {} arguments", args.len()),
                help,
            );
            self.synth_args(cx, args, None);
            return Meaning::Plain;
        }
        let arg = &args[0];
        let Some(value) = arg.value() else {
            invalid(self, arg.syntax().span(), literal.to_owned(), help);
            return Meaning::Plain;
        };
        let Expr::Str(string) = value else {
            self.synth_args(cx, std::slice::from_ref(arg), None);
            invalid(
                self,
                value.syntax().span(),
                format!("{literal}, found an expression"),
                help,
            );
            return Meaning::Plain;
        };
        let at = string.syntax().span();
        let Some(text) = self.plain_path_text(string) else {
            let what = match string.kind() {
                Some(StrKind::Multi | StrKind::RawMulti) => "a multi-line string",
                Some(StrKind::Plain | StrKind::Raw) => "a string that interpolates",
                None => "a string",
            };
            invalid(self, at, format!("{literal}, found {what}"), help);
            return Meaning::Plain;
        };
        let Some(text) = text else {
            // An invalid escape is already reported by the lexer.
            return Meaning::Plain;
        };
        if text.is_empty() {
            invalid(
                self,
                at,
                "the path of `path(...)` is empty".to_owned(),
                help,
            );
        } else if text.starts_with('/') {
            invalid(
                self,
                at,
                format!("the path `{text}` of `path(...)` is absolute"),
                help,
            );
        } else if text.chars().any(|c| c.is_control()) {
            invalid(
                self,
                at,
                "the path of `path(...)` contains a control character".to_owned(),
                help,
            );
        } else {
            return self.path_literal(cx, &text, at);
        }
        Meaning::Plain
    }

    /// Returns the text of a string that is a plain single-line string, and
    /// `None` for any other string. The text is `None` when an escape is
    /// invalid.
    fn plain_path_text(&self, string: ast::Str<'p>) -> Option<Option<String>> {
        if !matches!(string.kind(), Some(StrKind::Plain | StrKind::Raw)) {
            return None;
        }
        if string
            .parts()
            .any(|part| matches!(part, StrPart::Interp(_)))
        {
            return None;
        }
        Some(string.value())
    }

    /// Checks the interpolations of a string.
    pub(super) fn interpolations(&mut self, cx: &mut Cx, string: ast::Str<'p>) {
        let escapes = string.kind() == Some(StrKind::Plain);
        for part in string.parts() {
            if escapes
                && let StrPart::Text(text) = part
                && text.text().as_bytes().contains(&b'$')
            {
                self.dollar_names(cx, text);
            }
            let StrPart::Interp(interp) = part else {
                continue;
            };
            let Some(e) = interp.expr() else { continue };
            let ty = self.expr(cx, e, None);
            if !self.types.is_text(ty) {
                let rendered = self.types.show_plain(ty);
                let help = match self.types.get(self.types.peel(ty)) {
                    Type::List(_) => "join the elements with `join(...)`",
                    Type::Option(_) => "unwrap the value with `??` or a `match`",
                    _ => "convert the value to a string first",
                };
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0421",
                        e.syntax().span(),
                        format!("cannot interpolate a value of type `{rendered}`"),
                    )
                    .with_help(help),
                );
            }
        }
    }

    /// Finds every `${name}` in `text` whose `name` is a binding in scope.
    /// The warning waits until every top-level `let` is checked, because the
    /// text is no use of the binding and must not cause its check.
    fn dollar_names(&mut self, cx: &Cx, text: SyntaxToken<'p>) {
        for (at, _) in text.text().match_indices("${") {
            let rest = &text.text()[at + 2..];
            let len = rest.bytes().take_while(|&b| is_ident_char(b)).count();
            if rest.as_bytes().get(len) != Some(&b'}') {
                continue;
            }
            let name = &rest[..len];
            let binding = if let Some(id) = cx.lookup(name) {
                let local = &self.units[cx.unit.index()].locals[id.index()];
                if !local.reads.is_empty() && !reads_allowed(cx, local.top) {
                    continue;
                }
                DollarBinding::Local(local.ty)
            } else if let Some(ValueItem::Global(g)) = self.lookup_value(cx.file, name) {
                let global = &self.globals[g.index()];
                let GlobalKind::Let(l) = &global.kind else {
                    continue;
                };
                if global.file == cx.file && cx.limit.is_some_and(|limit| l.start >= limit) {
                    continue;
                }
                DollarBinding::Global {
                    global: g,
                    late: reads_allowed(cx, self.entry_tops.get(&global.file).copied()),
                }
            } else {
                continue;
            };
            let start = text.span().start + at;
            self.dollar_names.push(DollarName {
                file: cx.file,
                span: Span {
                    start,
                    end: start + len + 3,
                },
                name: name.to_owned(),
                binding,
            });
        }
    }

    /// Reports `W0116` for each `${name}` that would insert a value if it
    /// were an interpolation.
    pub(super) fn report_dollar_names(&mut self) {
        for found in std::mem::take(&mut self.dollar_names) {
            let ty = match found.binding {
                DollarBinding::Local(ty) => ty,
                DollarBinding::Global { global, late } => {
                    let GlobalKind::Let(l) = &self.globals[global.index()].kind else {
                        continue;
                    };
                    match &l.state {
                        LetState::Done { ty, reads } if late || reads.is_empty() => *ty,
                        _ => continue,
                    }
                }
            };
            let ty = self.types.resolve(ty);
            if self.types.has_error(ty) || !self.types.is_text(ty) {
                continue;
            }
            let name = &found.name;
            let diagnostic = Diagnostic::warning(
                "W0116",
                found.span,
                format!("`${{{name}}}` is plain text and does not insert `{name}`"),
            )
            .with_help(format!("write `#{{{name}}}` to insert the value"));
            self.report(Some(found.file), diagnostic);
        }
    }

    fn string(
        &mut self,
        cx: &mut Cx,
        string: ast::Str<'p>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        self.interpolations(cx, string);
        let Some(want) = want else {
            return (TypeId::STR, Meaning::Plain);
        };
        match self.types.get(want).clone() {
            Type::Symbol(s) => {
                let def = &self.types.symbols[s.index()];
                if def.strings {
                    if let Some(text) = string.value() {
                        self.complete_symbol(cx.file, s, &text, string.syntax().span());
                    }
                    return (want, Meaning::Symbol(s));
                }
                let (name, ctor) = (def.name.clone(), def.constructor.clone());
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0401",
                        string.syntax().span(),
                        format!("`{name}` does not accept string literals"),
                    )
                    .with_help(format!("convert the string with `{ctor}(...)`")),
                );
                (want, Meaning::Plain)
            }
            Type::Ref(target) => (want, Meaning::RefLabel(target)),
            _ => (TypeId::STR, Meaning::Plain),
        }
    }

    fn symbol_word(
        &mut self,
        cx: &Cx,
        symbol: ast::Symbol<'p>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let span = symbol.syntax().span();
        if let Some(want) = want {
            if let Type::Symbol(s) = self.types.get(want) {
                let s = *s;
                if self.types.symbols[s.index()].words {
                    self.complete_symbol(cx.file, s, symbol.syntax().text(), span);
                    return (want, Meaning::Symbol(s));
                }
                let name = self.types.symbols[s.index()].name.clone();
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0420",
                        span,
                        format!("`{name}` does not accept symbol words"),
                    ),
                );
                return (want, Meaning::Plain);
            }
            if want == TypeId::ERROR {
                return (TypeId::ERROR, Meaning::Plain);
            }
        }
        self.error(
            cx.file,
            Diagnostic::error(
                "E0420",
                span,
                format!(
                    "the symbol word `{}` is only valid where a symbol type is expected",
                    symbol.syntax().text()
                ),
            ),
        );
        (TypeId::ERROR, Meaning::Plain)
    }

    /// Resolves an identifier in expression position, where `expected` is
    /// the type the position requires and `want` the type that literals
    /// and names resolve against.
    fn name(
        &mut self,
        cx: &mut Cx,
        token: SyntaxToken<'p>,
        expected: Option<TypeId>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let name = token.text();
        let span = token.span();
        if let Some((want, f)) = self.fn_name_type(want)
            && cx.lookup(name).is_none()
        {
            match self.lookup_value(cx.file, name) {
                Some(ValueItem::Global(g))
                    if matches!(self.globals[g.index()].kind, GlobalKind::Fn(_)) =>
                {
                    return self.fn_name(cx, g, want, f, span, name);
                }
                None => {
                    let candidates = self.value_names(cx.file);
                    let help = self.did_you_mean(name, candidates.iter().map(String::as_str));
                    self.suggest(
                        cx.file,
                        Diagnostic::error(
                            "E0445",
                            span,
                            format!(
                                "`{name}` names no top-level function of type `{}`",
                                self.types.show(f)
                            ),
                        ),
                        span,
                        help,
                    );
                    return (TypeId::ERROR, Meaning::Plain);
                }
                _ => {}
            }
        }
        if let Some(found) = self.literal_past_binding(cx, name, span, expected, want) {
            return found;
        }
        if let Some(found) = self.lexical(cx, name, span) {
            self.shadowed_variant(cx, name, span, want);
            return found;
        }
        if let Some(want) = want {
            match self.types.get(want).clone() {
                Type::Sum(s) => {
                    if let Some((index, variant)) = self.types.sum(s).variant(name) {
                        if variant.fields.is_some() {
                            self.error(
                                cx.file,
                                Diagnostic::error(
                                    "E0444",
                                    span,
                                    format!("the variant `{name}` needs its payload fields"),
                                )
                                .with_help(format!("write `{name}(...)`")),
                            );
                        }
                        return (
                            want,
                            Meaning::Variant {
                                sum: s,
                                variant: index,
                            },
                        );
                    }
                }
                Type::Symbol(s) => {
                    self.complete_symbol(cx.file, s, name, span);
                    return (want, Meaning::Symbol(s));
                }
                Type::Ref(target) => return (want, Meaning::RefLabel(target)),
                Type::Error => return (TypeId::ERROR, Meaning::Plain),
                _ => {}
            }
        }
        if self.lookup_type(cx.file, name).is_some() {
            self.error(
                cx.file,
                Diagnostic::error("E0401", span, format!("`{name}` is a type, not a value")),
            );
            return (TypeId::ERROR, Meaning::Plain);
        }
        if !self.used_too_early(cx, name, span) {
            self.unknown_name(cx, name, span, expected);
        }
        (TypeId::ERROR, Meaning::Plain)
    }

    /// Returns the expected type of an `FnName<F>` position and its `F`.
    fn fn_name_type(&self, want: Option<TypeId>) -> Option<(TypeId, TypeId)> {
        let want = want?;
        match self.types.get(self.types.peel(want)) {
            Type::FnName(f) => Some((want, *f)),
            _ => None,
        }
    }

    /// Checks that `g` is a top-level function of exactly the type `f` and
    /// that the call API can name it, and returns its name as a value.
    fn fn_name(
        &mut self,
        cx: &mut Cx,
        g: GlobalId,
        want: TypeId,
        f: TypeId,
        span: Span,
        written: &str,
    ) -> (TypeId, Meaning) {
        let (name, matches, found, broken, generic) = {
            let global = &self.globals[g.index()];
            let GlobalKind::Fn(sig) = &global.kind else {
                return (TypeId::ERROR, Meaning::Plain);
            };
            let broken = sig.params.iter().any(|p| self.types.has_error(p.ty))
                || self.types.has_error(sig.ret);
            (
                global.name.clone(),
                super::address::fn_sig_matches(&self.types, sig, f),
                super::address::fn_sig_text(&self.types, sig),
                broken,
                !sig.type_params.is_empty(),
            )
        };
        if generic {
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0445",
                    span,
                    format!("`{name}` is generic, so it has no single function type"),
                )
                .with_help("write the name of a function with no type parameters"),
            );
            return (TypeId::ERROR, Meaning::Plain);
        }
        if broken {
            return (TypeId::ERROR, Meaning::Plain);
        }
        if !matches {
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0445",
                    span,
                    format!("`{name}` is `{found}`, not `{}`", self.types.show(f)),
                )
                .with_help("name a top-level function of exactly this type"),
            );
            return (TypeId::ERROR, Meaning::Plain);
        }
        if super::address::address_of(self.program, &self.globals, g).is_none() {
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0445",
                    span,
                    format!("`{written}` names no function with an address for the call API"),
                )
                .with_help(
                    "import its module from an entry file, or give the function a unique name",
                ),
            );
            return (TypeId::ERROR, Meaning::Plain);
        }
        (want, Meaning::FnName(g))
    }

    /// Resolves a name to the literal it spells when a lexical binding
    /// has the name but its type fits neither `want` nor `expected`, so
    /// that the binding could not have been meant: a nullary variant of the
    /// expected sum type, a symbol or a reference. Reports `W0302`.
    fn literal_past_binding(
        &mut self,
        cx: &Cx,
        name: &str,
        span: Span,
        expected: Option<TypeId>,
        want: Option<TypeId>,
    ) -> Option<(TypeId, Meaning)> {
        let want = want?;
        let literal = match self.types.get(want) {
            Type::Sum(s) => {
                let s = *s;
                let (index, variant) = self.types.sum(s).variant(name)?;
                if variant.fields.is_some() {
                    return None;
                }
                let what = format!("the variant of `{}`", self.types.sum(s).name.show());
                (
                    what,
                    Meaning::Variant {
                        sum: s,
                        variant: index,
                    },
                )
            }
            Type::Symbol(s) => {
                let what = format!("a `{}`", self.types.symbols[s.index()].name);
                (what, Meaning::Symbol(*s))
            }
            Type::Ref(target) => ("a reference".to_owned(), Meaning::RefLabel(*target)),
            _ => return None,
        };
        let binding = self.binding_type(cx, name)?;
        let accepted = binding.is_some_and(|ty| {
            self.types.fits(ty, want) || expected.is_some_and(|e| self.types.fits(ty, e))
        });
        if accepted {
            return None;
        }
        let (what, meaning) = literal;
        let binding = match binding {
            Some(ty) if matches!(self.types.get(ty), Type::Fn(..)) => {
                format!("the function of type `{}`", self.types.show_plain(ty))
            }
            Some(ty) => format!("the binding of type `{}`", self.types.show_plain(ty)),
            None => "the module".to_owned(),
        };
        self.report(
            Some(cx.file),
            Diagnostic::warning("W0302", span, format!("`{name}` is {what}, not {binding}"))
                .with_help("rename the binding, or give it a type that fits"),
        );
        if let Meaning::Symbol(s) = meaning {
            self.complete_symbol(cx.file, s, name, span);
        }
        Some((want, meaning))
    }

    /// Reports the literal `text` at `span` when the symbol type `s` lists
    /// every value it has and `text` is not one of them.
    fn complete_symbol(&mut self, file: FileId, s: SymbolId, text: &str, span: Span) {
        let def = &self.types.symbols[s.index()];
        if !def.complete || def.values.iter().any(|v| v == text) {
            return;
        }
        let name = def.name.clone();
        let help = self.did_you_mean(text, def.values.iter().map(String::as_str));
        self.suggest(
            file,
            Diagnostic::error(
                "E0450",
                span,
                format!("`{text}` is not one of the values of `{name}`"),
            ),
            self.unquoted(file, span),
            help,
        );
    }

    /// Returns the type of the lexical binding of `name` without using it:
    /// `None` when there is no binding, and `Some(None)` for a binding that
    /// is not a value, such as a module. A top-level `let` that is used
    /// before its declaration or inside its own value counts as a binding
    /// of every type, with or without an annotation, so that using it
    /// reports the error instead of resolving to a symbol or reference.
    fn binding_type(&mut self, cx: &Cx, name: &str) -> Option<Option<TypeId>> {
        if let Some(id) = cx.lookup(name) {
            return Some(Some(self.units[cx.unit.index()].locals[id.index()].ty));
        }
        let g = match self.lookup_value(cx.file, name)? {
            ValueItem::Global(g) => g,
            ValueItem::Module(_) => return Some(None),
        };
        let global = &self.globals[g.index()];
        let ty = match &global.kind {
            GlobalKind::Fn(_) => self.fn_type(g),
            GlobalKind::Let(l) => {
                let too_early =
                    global.file == cx.file && cx.limit.is_some_and(|limit| l.start >= limit);
                match (&l.state, l.annotation) {
                    _ if too_early => TypeId::ERROR,
                    (LetState::InProgress, _) => TypeId::ERROR,
                    (_, Some(annotation)) => annotation,
                    (LetState::Done { ty, .. }, None) => *ty,
                    (LetState::Pending, None) => self.let_type(g).0,
                }
            }
        };
        Some(Some(ty))
    }

    /// Reports a name that resolves to nothing but is a binding of an
    /// enclosing `let ... in` expression that is not visible yet, and
    /// returns whether it is one.
    pub(super) fn used_too_early(&mut self, cx: &Cx, name: &str, span: Span) -> bool {
        if !cx.scope.is_pending(name) {
            return false;
        }
        self.error(
            cx.file,
            Diagnostic::error(
                "E0305",
                span,
                format!("`{name}` is used in its own definition or before it"),
            )
            .with_help("a binding can only use the bindings before it"),
        );
        true
    }

    fn unknown_name(&mut self, cx: &Cx, name: &str, span: Span, expected: Option<TypeId>) {
        let want = self.look_through(expected);
        let mut candidates: Vec<String> = Vec::new();
        if self.may_suggest() {
            candidates.extend(cx.scope.names().map(str::to_owned));
            candidates.extend(self.value_names(cx.file));
        }
        let mut message = format!("unknown name `{name}`");
        if want.is_some_and(|w| self.types.same(w, TypeId::BOOL)) {
            candidates.extend(["true".to_owned(), "false".to_owned()]);
        }
        if let Some(s) = want.and_then(|w| self.types.as_sum(w)) {
            let sum = self.types.sum(s);
            candidates.extend(sum.variants.iter().map(|v| v.name.clone()));
            message = format!(
                "unknown name `{name}`, which is not a variant of `{}`",
                sum.name.show()
            );
        }
        let help = self
            .did_you_mean(name, candidates.iter().map(String::as_str))
            .or_else(|| {
                (matches!(name, "null" | "nil")
                    && expected.is_some_and(|e| self.types.unwrap_option(e).is_some()))
                .then(|| Suggestion::replace("the absent value is `none`", "none"))
            });
        self.suggest(
            cx.file,
            Diagnostic::error("E0302", span, message),
            span,
            help,
        );
    }

    /// Warns when a binding hides a variant of the expected sum type.
    pub(super) fn shadowed_variant(
        &mut self,
        cx: &Cx,
        name: &str,
        span: Span,
        want: Option<TypeId>,
    ) {
        let Some(s) = want.and_then(|w| self.types.as_sum(w)) else {
            return;
        };
        if self.types.sum(s).variant(name).is_none() {
            return;
        }
        let sum = self.types.sum(s).name.clone();
        self.report(
            Some(cx.file),
            Diagnostic::warning(
                "W0302",
                span,
                format!(
                    "`{name}` refers to a binding, not to the variant of `{sum}`",
                    sum = sum.show()
                ),
            )
            .with_help(format!(
                "rename the binding, or write `{sum}.{name}` for the variant",
                sum = sum.show()
            )),
        );
    }

    /// Resolves a name to a lexical binding: a local, a top-level function
    /// or `let`, or a prelude declaration. Returns `None` when no binding
    /// has the name.
    pub(super) fn lexical(
        &mut self,
        cx: &mut Cx,
        name: &str,
        span: Span,
    ) -> Option<(TypeId, Meaning)> {
        if let Some(id) = cx.lookup(name) {
            let local = &self.units[cx.unit.index()].locals[id.index()];
            let (ty, reads, top) = (local.ty, local.reads.clone(), local.top);
            let key = (cx.file, local.span.start);
            let unchecked = local.unchecked.clone();
            self.lets.read(key);
            if let Some(read) = unchecked {
                self.binding_read(cx, name, span, read);
                return Some((TypeId::ERROR, Meaning::Plain));
            }
            self.use_late(cx, name, span, &reads, top);
            return Some((ty, Meaning::Local(id)));
        }
        match self.lookup_value(cx.file, name)? {
            ValueItem::Global(g) => Some(self.global_value(cx, g, span)),
            ValueItem::Module(_) => {
                self.error(
                    cx.file,
                    Diagnostic::error("E0401", span, format!("`{name}` is a module, not a value"))
                        .with_help(format!(
                            "write `{name}.<name>` to use one of its declarations"
                        )),
                );
                Some((TypeId::ERROR, Meaning::Plain))
            }
        }
    }

    /// Returns the type that the function `g` has as a value.
    pub(super) fn fn_type(&mut self, g: GlobalId) -> TypeId {
        let GlobalKind::Fn(sig) = &mut self.globals[g.index()].kind else {
            return TypeId::ERROR;
        };
        *sig.ty.get_or_insert_with(|| {
            let params = sig.params.iter().map(|p| p.ty).collect();
            self.types.intern(Type::Fn(params, sig.ret))
        })
    }

    /// Returns the type of a top-level function or `let` used as a value,
    /// and records the dependency.
    pub(super) fn global_value(
        &mut self,
        cx: &mut Cx,
        g: GlobalId,
        span: Span,
    ) -> (TypeId, Meaning) {
        let generic = match &self.globals[g.index()].kind {
            GlobalKind::Fn(sig) if !sig.type_params.is_empty() => {
                Some(self.globals[g.index()].name.clone())
            }
            _ => None,
        };
        if let Some(name) = generic {
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0444",
                    span,
                    format!("`{name}` is generic, so it needs a call to fix its type arguments"),
                )
                .with_help("call it with arguments, or wrap the call in a lambda"),
            );
            return (TypeId::ERROR, Meaning::Plain);
        }
        let global = &self.globals[g.index()];
        let ty = match &global.kind {
            GlobalKind::Fn(_) => self.fn_type(g),
            GlobalKind::Let(l) => {
                let name = global.name.clone();
                self.lets.read((global.file, global.span.start));
                if global.file == cx.file && cx.limit.is_some_and(|limit| l.start >= limit) {
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0305",
                            span,
                            format!("`{name}` is used in its own definition or before it"),
                        )
                        .with_help("a `let` can only use the declarations before it"),
                    );
                    return (TypeId::ERROR, Meaning::Plain);
                }
                let file = global.file;
                let (ty, reads) = self.let_type(g);
                if let GlobalKind::Let(l) = &self.globals[g.index()].kind
                    && let Some(read) = l.unchecked.clone()
                {
                    self.binding_read(cx, &name, span, read);
                    return (TypeId::ERROR, Meaning::Plain);
                }
                let top = self.entry_tops.get(&file).copied();
                self.use_late(cx, &name, span, &reads, top);
                ty
            }
        };
        if let Some(owner) = cx.owner {
            self.calls.depend(owner, Node::Global(g), cx.file, span);
        }
        (ty, Meaning::Global(g))
    }

    /// Records the `self` reads of a late binding used in `cx`, or reports
    /// that `self` is not available there.
    fn use_late(
        &mut self,
        cx: &mut Cx,
        name: &str,
        span: Span,
        reads: &[SelfRead],
        top: Option<u32>,
    ) {
        if reads.is_empty() {
            return;
        }
        match &cx.self_mode {
            _ if reads_allowed(cx, top) => cx.reads.extend_from_slice(reads),
            SelfMode::Forbidden(place) => {
                let place = *place;
                let mut diagnostic = Diagnostic::error(
                    "E0606",
                    span,
                    format!("`{name}` reads `self`, which cannot be used in {place}"),
                );
                if place == "a map literal key" {
                    diagnostic = diagnostic.with_help("compute the key without `self`");
                }
                self.error(cx.file, diagnostic);
            }
            _ => self.error(
                cx.file,
                Diagnostic::error(
                    "E0606",
                    span,
                    format!("`{name}` reads `self` of another body"),
                ),
            ),
        }
    }

    /// Returns the type of a top-level `let` and the `self` fields it
    /// reads, checking its value on first use.
    pub(super) fn let_type(&mut self, g: GlobalId) -> (TypeId, Vec<SelfRead>) {
        let global = &self.globals[g.index()];
        let GlobalKind::Let(l) = &global.kind else {
            return (TypeId::ERROR, Vec::new());
        };
        match &l.state {
            LetState::Done { ty, reads } => return (*ty, reads.clone()),
            LetState::InProgress => {
                let name = global.name.clone();
                let (file, span) = (global.file, global.span);
                let annotation = l.annotation;
                self.error(
                    file,
                    Diagnostic::error("E0305", span, format!("`{name}` depends on itself")),
                );
                return (annotation.unwrap_or(TypeId::ERROR), Vec::new());
            }
            LetState::Pending => {}
        }
        let (file, node, annotation, start) = (global.file, global.node, l.annotation, l.start);
        let outer = self.lets.enter((file, global.span.start));
        self.set_let_state(g, LetState::InProgress);
        let unit = self.file_unit(file);
        let self_mode = self.top_level_self_mode(file);
        let mut cx = Cx::new(unit, file, self_mode, Some(Node::Global(g)));
        cx.limit = Some(start);
        let decl = self
            .program
            .file(file)
            .parsed
            .tree
            .node(node)
            .and_then(ast::Let::cast);
        let value = decl.and_then(ast::Let::value);
        let mark = self.begin_definition(&mut cx);
        let host = matches!(self.program.file(file).origin, Origin::HostModule(_));
        if let (true, Some(annotation), Some(ty)) = (host, annotation, decl.and_then(ast::Let::ty))
            && let Some(field) = self.held(annotation)
        {
            let name = self.types.show_plain(annotation);
            self.read(&mut cx, ty.syntax().span(), field, ReadKind::HostType(name));
        }
        let ty = match (value, annotation) {
            (Some(value), Some(annotation)) => {
                self.expr(&mut cx, value, Some(annotation));
                annotation
            }
            (Some(value), None) => self.expr(&mut cx, value, None),
            (None, annotation) => annotation.unwrap_or(TypeId::ERROR),
        };
        if let Some(read) = self.end_definition(&mut cx, mark) {
            if let Some(value) = value {
                self.fact(&cx, value.syntax(), Fact::Unchecked(read.clone()));
            }
            if let GlobalKind::Let(l) = &mut self.globals[g.index()].kind {
                l.unchecked = Some(read);
            }
        }
        if let Some(decl) = decl {
            self.fact(&cx, decl.syntax(), Fact::Let(LetFact::Global(g)));
        }
        self.lets.leave(outer);
        let reads = cx.reads;
        self.set_let_state(
            g,
            LetState::Done {
                ty,
                reads: reads.clone(),
            },
        );
        (ty, reads)
    }

    fn set_let_state(&mut self, g: GlobalId, state: LetState) {
        if let GlobalKind::Let(l) = &mut self.globals[g.index()].kind {
            l.state = state;
        }
    }

    /// Returns where `self` refers to in a top-level `let` of `file`.
    pub(super) fn top_level_self_mode(&mut self, file: super::FileId) -> SelfMode {
        match (self.role(file), self.root) {
            (super::Role::Entry, Some(root)) => SelfMode::Body(BodyCx {
                top: self.entry_top(file),
                frames: vec![Frame {
                    target: Target::Struct(root),
                    path: Vec::new(),
                }],
                graph: super::body::SelfGraph::default(),
            }),
            _ => SelfMode::Forbidden("a module"),
        }
    }

    pub(super) fn entry_top(&mut self, file: super::FileId) -> u32 {
        if let Some(&top) = self.entry_tops.get(&file) {
            return top;
        }
        let top = self.new_top();
        self.entry_tops.insert(file, top);
        top
    }

    fn list(
        &mut self,
        cx: &mut Cx,
        list: ast::List<'p>,
        expected: Option<TypeId>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let want =
            want.filter(|want| !matches!(self.types.get(self.types.resolve(*want)), Type::Var(_)));
        let items: Vec<Expr<'p>> = self.watch.each(list.items()).collect();
        let elem = want.and_then(|w| match self.types.get(w) {
            Type::List(t) | Type::Set(t) => Some(*t),
            Type::Data => Some(TypeId::DATA),
            _ => None,
        });
        if let (Some(elem), Some(want)) = (elem, want) {
            for item in &items {
                self.expr(cx, *item, Some(elem));
            }
            return (want, Meaning::Plain);
        }
        if let Some(want) = want
            && !matches!(self.types.get(want), Type::Error)
        {
            let found = if items.is_empty() {
                "an empty list"
            } else {
                "a list"
            };
            self.literal_mismatch(cx, list.syntax().span(), want, found);
            for item in &items {
                self.expr(cx, *item, Some(TypeId::ERROR));
            }
            return (TypeId::ERROR, Meaning::Plain);
        }
        let Some((first, rest)) = items.split_first() else {
            if expected.is_none() {
                self.cannot_infer(cx, list.syntax().span(), "[]");
                return (TypeId::ERROR, Meaning::Plain);
            }
            return (self.types.list(TypeId::ERROR), Meaning::Plain);
        };
        let elem = self.expr(cx, *first, None);
        let elem = self.unrefined(elem);
        for item in rest {
            self.expr(cx, *item, Some(elem));
        }
        (self.types.list(elem), Meaning::Plain)
    }

    /// Binds the loop names of a `for` statement or a comprehension to the
    /// elements of a collection of type `source`. Two names over a list or
    /// a set bind the position, from 0, and the element.
    pub(super) fn iterate(
        &mut self,
        cx: &mut Cx,
        source: TypeId,
        names: &[SyntaxToken<'p>],
        span: Span,
    ) -> Vec<LocalId> {
        let (map, types) = match self.types.get(self.types.peel(source)).clone() {
            Type::List(t) | Type::Set(t) if names.len() == 2 => (false, vec![TypeId::INT, t]),
            Type::List(t) | Type::Set(t) => (false, vec![t]),
            Type::Map(k, v) => (true, vec![k, v]),
            Type::Error => (false, vec![TypeId::ERROR; names.len()]),
            _ => {
                let ty = self.types.show_plain(source);
                self.error(
                    cx.file,
                    Diagnostic::error("E0401", span, format!("cannot iterate over `{ty}`"))
                        .with_help("iterate over a `List`, a `Set` or a `Map`"),
                );
                (false, vec![TypeId::ERROR; names.len()])
            }
        };
        if types.len() != names.len() {
            let message = if map {
                "iterating over a map binds a key and a value"
            } else {
                "iterating over a list or a set binds one value, or the position and the value"
            };
            let help = if map {
                "write `for key, value in ...`"
            } else {
                "write `for x in ...` or `for i, x in ...`"
            };
            self.error(
                cx.file,
                Diagnostic::error("E0401", span, message).with_help(help),
            );
        }
        let mut binds = Vec::new();
        for (i, token) in names.iter().enumerate() {
            let ty = types.get(i).copied().unwrap_or(TypeId::ERROR);
            let id = self.local(cx, token.span(), token.text(), ty, Vec::new());
            cx.scope.push((token.text().to_owned(), Binding::Local(id)));
            binds.push(id);
        }
        binds
    }

    fn list_comp(
        &mut self,
        cx: &mut Cx,
        comp: ast::ListComp<'p>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let mark = cx.scope.len();
        let source = match comp.source() {
            Some(source) => self.expr(cx, source, None),
            None => TypeId::ERROR,
        };
        let names: Vec<SyntaxToken<'p>> = comp.names().collect();
        let binds = self.iterate(cx, source, &names, comp.syntax().span());
        if let Some(guard) = comp.guard() {
            self.expr(cx, guard, Some(TypeId::BOOL));
        }
        let elem = want.and_then(|w| match self.types.get(w) {
            Type::List(t) | Type::Set(t) => Some((*t, w)),
            Type::Data => Some((TypeId::DATA, TypeId::DATA)),
            _ => None,
        });
        let ty = match (comp.value(), elem) {
            (Some(value), Some((elem, ty))) => {
                self.expr(cx, value, Some(elem));
                ty
            }
            (Some(value), None) => {
                let elem = self.expr(cx, value, None);
                self.types.list(elem)
            }
            (None, _) => TypeId::ERROR,
        };
        cx.scope.truncate(mark);
        (ty, Meaning::Binds(binds.into()))
    }

    fn map_comp(
        &mut self,
        cx: &mut Cx,
        comp: ast::MapComp<'p>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let mark = cx.scope.len();
        let source = match comp.source() {
            Some(source) => self.expr(cx, source, None),
            None => TypeId::ERROR,
        };
        let names: Vec<SyntaxToken<'p>> = comp.names().collect();
        let binds = self.iterate(cx, source, &names, comp.syntax().span());
        if let Some(guard) = comp.guard() {
            self.expr(cx, guard, Some(TypeId::BOOL));
        }
        let (want_key, want_value) = match want.map(|w| self.types.get(w).clone()) {
            Some(Type::Map(k, v)) => (Some(k), Some(v)),
            Some(Type::Data) => (Some(TypeId::STR), Some(TypeId::DATA)),
            _ => (None, None),
        };
        let (key_ty, key_meaning) = match comp.key() {
            Some(Key::Str(string)) => {
                self.interpolations(cx, string);
                (TypeId::STR, None)
            }
            Some(Key::Name(token)) => {
                let want_key = want_key.map(|k| self.types.peel(k));
                let (ty, meaning) = self.name(cx, token, want_key, want_key);
                (ty, Some(meaning))
            }
            None => (TypeId::ERROR, None),
        };
        let key_span = comp.key().map_or(comp.syntax().span(), Key::span);
        if !self.types.is_map_key(key_ty) {
            let ty = self.types.show_plain(key_ty);
            self.error(
                cx.file,
                Diagnostic::error("E0411", key_span, format!("`{ty}` cannot be a map key"))
                    .with_help("map keys are `Str` or a sum type whose variants have no fields"),
            );
        } else if let Some(k) = want_key
            && !self.types.fits(key_ty, k)
        {
            self.mismatch(cx.file, key_span, k, key_ty);
        }
        let value_ty = match comp.value() {
            Some(value) => self.expr(cx, value, want_value),
            None => TypeId::ERROR,
        };
        cx.scope.truncate(mark);
        let ty = match want {
            Some(w) if want_key.is_some() => w,
            _ => self.types.map(key_ty, value_ty),
        };
        let meaning = match key_meaning {
            Some(key) => Meaning::MapCompKey {
                binds,
                key: Box::new(key),
            },
            None => Meaning::Binds(binds.into()),
        };
        (ty, meaning)
    }

    /// Reports a list or map literal where `want`, a type that no such
    /// literal can be, is expected. The literal is not inferred on its own
    /// first, because an empty literal would then fit any type and the
    /// elements could not use the expected type to resolve names.
    fn literal_mismatch(&mut self, cx: &Cx, span: Span, want: TypeId, found: &str) {
        let expected = match (self.types.has_error(want), self.types.get(want)) {
            (false, _) => format!("`{}`", self.types.show_plain(want)),
            // A built-in function leaves the result of its argument open.
            (true, Type::Fn(..)) => "a function".to_owned(),
            (true, _) => return,
        };
        self.error(
            cx.file,
            Diagnostic::error("E0401", span, format!("expected {expected}, found {found}")),
        );
    }

    fn map_literal(
        &mut self,
        cx: &mut Cx,
        map: ast::Map<'p>,
        expected: Option<TypeId>,
        want: Option<TypeId>,
        partial: bool,
    ) -> (TypeId, Meaning) {
        let want =
            want.filter(|want| !matches!(self.types.get(self.types.resolve(*want)), Type::Var(_)));
        let entries: Vec<ast::MapEntry<'p>> = map.entries().collect();
        let span = map.syntax().span();
        if let Some(want) = want
            && !matches!(
                self.types.get(want),
                Type::Struct(_) | Type::Map(..) | Type::Data | Type::Error
            )
        {
            let found = if entries.is_empty() {
                "an empty map"
            } else {
                "a map"
            };
            self.literal_mismatch(cx, span, want, found);
            for entry in &entries {
                if let Some(value) = entry.value() {
                    self.expr(cx, value, Some(TypeId::ERROR));
                }
            }
            return (TypeId::ERROR, Meaning::Plain);
        }
        match want.map(|w| self.types.get(w).clone()) {
            Some(Type::Struct(s)) => {
                if !partial && self.constructs(cx, s, span) {
                    return (TypeId::ERROR, Meaning::Plain);
                }
                self.struct_entries(cx, s, &entries, span, partial, true);
                return (want.unwrap_or(TypeId::ERROR), Meaning::Struct(s));
            }
            Some(Type::Map(k, v)) => {
                self.map_entries(cx, k, v, &entries, partial);
                return (want.unwrap_or(TypeId::ERROR), Meaning::Plain);
            }
            Some(Type::Data) => {
                // A struct value inside `Data` becomes data when it is built
                // and cannot merge with other contributions, so it must be
                // complete even where a contribution may be partial.
                self.map_entries(cx, TypeId::STR, TypeId::DATA, &entries, false);
                return (TypeId::DATA, Meaning::Plain);
            }
            Some(Type::Error) => {
                for entry in &entries {
                    if let Some(value) = entry.value() {
                        self.expr(cx, value, Some(TypeId::ERROR));
                    }
                }
                return (TypeId::ERROR, Meaning::Plain);
            }
            _ => {}
        }
        let Some(first) = entries.first().and_then(|e| e.value()) else {
            if expected.is_none() {
                self.cannot_infer(cx, span, "{}");
                return (TypeId::ERROR, Meaning::Plain);
            }
            return (self.types.map(TypeId::STR, TypeId::ERROR), Meaning::Plain);
        };
        let value = self.expr(cx, first, None);
        let value = self.unrefined(value);
        self.check_map_keys(cx, TypeId::STR, &entries);
        for entry in &entries[1..] {
            if let Some(v) = entry.value() {
                self.expr(cx, v, Some(value));
            }
        }
        (self.types.map(TypeId::STR, value), Meaning::Plain)
    }

    fn map_entries(
        &mut self,
        cx: &mut Cx,
        key: TypeId,
        value: TypeId,
        entries: &[ast::MapEntry<'p>],
        partial: bool,
    ) {
        self.check_map_keys(cx, key, entries);
        for entry in entries {
            if let Some(v) = entry.value() {
                if partial {
                    self.contribution(cx, v, value, true);
                } else {
                    self.expr(cx, v, Some(value));
                }
            }
        }
    }

    /// Checks the keys of map literal entries against the key type and
    /// reports duplicates.
    fn check_map_keys(&mut self, cx: &mut Cx, key: TypeId, entries: &[ast::MapEntry<'p>]) {
        let sum = self.types.as_sum(key);
        let mut seen = FirstSpans::default();
        for entry in self.watch.each(entries) {
            let Some(k) = entry.key() else { continue };
            let text = match k {
                Key::Name(token) => Some(Cow::Borrowed(token.text())),
                Key::Str(string) => {
                    let saved = std::mem::replace(
                        &mut cx.self_mode,
                        SelfMode::Forbidden("a map literal key"),
                    );
                    self.interpolations(cx, string);
                    cx.self_mode = saved;
                    string.content()
                }
            };
            let Some(text) = text else { continue };
            if let Some(s) = sum
                && self.types.sum(s).variant(&text).is_none()
            {
                let def = self.types.sum(s);
                let help = self.did_you_mean(&text, def.variants.iter().map(|v| v.name.as_str()));
                let name = def.name.clone();
                self.suggest(
                    cx.file,
                    Diagnostic::error(
                        "E0302",
                        k.span(),
                        format!("`{text}` is not a variant of `{name}`", name = name.show()),
                    ),
                    self.unquoted(cx.file, k.span()),
                    help,
                );
            }
            if let Some(first) = seen.note(text.clone(), k.span()) {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0306",
                        k.span(),
                        format!("the key `{text}` is given more than once"),
                    )
                    .with_label(None, first, "first given here"),
                );
            }
        }
    }

    /// Checks the entries of a struct literal of `s`. A complete literal
    /// must set every required field.
    fn struct_entries(
        &mut self,
        cx: &mut Cx,
        s: StructId,
        entries: &[ast::MapEntry<'p>],
        span: Span,
        partial: bool,
        complete: bool,
    ) {
        let mut set = FirstSpans::default();
        for entry in entries {
            let Some(key) = entry.key() else { continue };
            let name = ast::static_key(key);
            let value = entry.value();
            let Some(name) = name else {
                self.error(
                    cx.file,
                    Diagnostic::error("E0401", key.span(), "a field name cannot be interpolated"),
                );
                if let Some(v) = value {
                    self.expr(cx, v, None);
                }
                continue;
            };
            if let Some(first) = set.note(name.clone(), key.span()) {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0306",
                        key.span(),
                        format!("the field `{name}` is given more than once"),
                    )
                    .with_label(None, first, "first given here"),
                );
            }
            let def = self.types.structure(s);
            let found = def.field(&name);
            if partial
                && let (Some((index, field)), Some(v)) = (found, value)
                && field.opaque
            {
                let read = Read {
                    file: cx.file,
                    span: entry.syntax().span(),
                    field: (s, index),
                    kind: ReadKind::Contribution,
                };
                self.fact(cx, v.syntax(), Fact::Unchecked(Arc::new(read)));
                continue;
            }
            let field_ty = match found {
                Some((_, field)) => Some(field.ty),
                None => {
                    let help = self.did_you_mean(&name, def.fields.iter().map(|f| f.name.as_str()));
                    let struct_name = def.name.clone();
                    self.suggest(
                        cx.file,
                        Diagnostic::error(
                            "E0302",
                            key.span(),
                            format!(
                                "`{struct_name}` has no field `{name}`",
                                struct_name = struct_name.show()
                            ),
                        ),
                        self.unquoted(cx.file, key.span()),
                        help,
                    );
                    None
                }
            };
            if let Some(v) = value {
                let ty = field_ty.unwrap_or(TypeId::ERROR);
                if partial {
                    self.contribution(cx, v, ty, false);
                } else {
                    self.expr(cx, v, Some(ty));
                }
            }
        }
        if let Some(owner) = cx.owner {
            let decl = self.types.structs[s.index()].decl.unwrap_or(s);
            self.calls
                .depend(owner, Node::StructDefaults(decl), cx.file, span);
        }
        if partial || !complete {
            return;
        }
        let def = self.types.structure(s);
        let missing: Vec<String> = def
            .fields
            .iter()
            .filter(|f| f.is_required(&self.types) && !set.contains(&f.name))
            .map(|f| format!("`{}`", f.name))
            .collect();
        if !missing.is_empty() {
            let name = def.name.clone();
            let fields = missing.join(", ");
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0801",
                    span,
                    format!(
                        "the `{name}` value is missing the required fields {fields}",
                        name = name.show()
                    ),
                )
                .with_help("set them, or give the fields defaults"),
            );
        }
    }

    /// Records a read when a literal builds a value of the struct `s`,
    /// which holds an opaque field. Returns whether it does.
    fn constructs(&mut self, cx: &mut Cx, s: StructId, span: Span) -> bool {
        let Some(field) = self.held_by_struct(s) else {
            return false;
        };
        let name = self.types.structure(s).name.show();
        self.read(cx, span, field, ReadKind::Construction(name));
        true
    }

    /// Checks `base with { field = value }`: a copy of the struct `base`
    /// whose named fields are replaced, with the same type.
    fn with_expr(
        &mut self,
        cx: &mut Cx,
        with: ast::WithExpr<'p>,
        expected: Option<TypeId>,
        partial: bool,
    ) -> (TypeId, Meaning) {
        let span = with.syntax().span();
        let (Some(base), Some(fields)) = (with.base(), with.fields()) else {
            return (TypeId::ERROR, Meaning::Plain);
        };
        let ty = self.expr(cx, base, expected);
        let peeled = self.types.peel(ty);
        if matches!(self.types.get(peeled), Type::Error) {
            return (TypeId::ERROR, Meaning::Plain);
        }
        let Type::Struct(s) = self.types.get(peeled).clone() else {
            let shown = self.types.show_plain(ty);
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0401",
                    span,
                    format!("a record update needs a struct, found `{shown}`"),
                )
                .with_help("write `value with { field = value }` on a struct value"),
            );
            for entry in fields.entries() {
                if let Some(v) = entry.value() {
                    self.expr(cx, v, None);
                }
            }
            return (TypeId::ERROR, Meaning::Plain);
        };
        if !partial && self.constructs(cx, s, span) {
            return (TypeId::ERROR, Meaning::Plain);
        }
        let entries: Vec<ast::MapEntry<'p>> = fields.entries().collect();
        self.struct_entries(cx, s, &entries, span, partial, false);
        (self.types.intern(Type::Struct(s)), Meaning::Struct(s))
    }

    fn struct_lit(
        &mut self,
        cx: &mut Cx,
        lit: ast::StructLit<'p>,
        want: Option<TypeId>,
        partial: bool,
    ) -> (TypeId, Meaning) {
        let entries: Vec<ast::MapEntry<'p>> = lit.entries().collect();
        let span = lit.syntax().span();
        let item = lit.type_path().and_then(|path| {
            let segments: Vec<SyntaxToken<'p>> = path.segments().collect();
            self.type_path(cx, &segments, path.syntax().span())
        });
        let Some(item) = item else {
            for entry in &entries {
                if let Some(v) = entry.value() {
                    self.expr(cx, v, Some(TypeId::ERROR));
                }
            }
            return (TypeId::ERROR, Meaning::Plain);
        };
        let s = match item {
            TypeItem::Struct(decl) => {
                if self.types.structs[decl.index()].params.is_empty() {
                    decl
                } else {
                    if want.is_some_and(|want| self.types.has_error(want)) {
                        for entry in &entries {
                            if let Some(v) = entry.value() {
                                self.expr(cx, v, Some(TypeId::ERROR));
                            }
                        }
                        return (TypeId::ERROR, Meaning::Plain);
                    }
                    let specialized =
                        want.and_then(|want| match self.types.get(self.types.peel(want)) {
                            Type::Struct(s) if self.types.structs[s.index()].decl == Some(decl) => {
                                Some(*s)
                            }
                            _ => None,
                        });
                    match specialized {
                        Some(s) => s,
                        None => {
                            let name = self.types.structs[decl.index()].name.clone();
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
                            for entry in &entries {
                                if let Some(v) = entry.value() {
                                    self.expr(cx, v, Some(TypeId::ERROR));
                                }
                            }
                            return (TypeId::ERROR, Meaning::Plain);
                        }
                    }
                }
            }
            TypeItem::Alias(alias) => {
                let Some(ty) = self.resolve_alias(alias) else {
                    let name = self.aliases[alias.index()].name.clone();
                    self.error(
                        cx.file,
                        Diagnostic::error("E0410", span, format!("`{name}` refers to itself")),
                    );
                    for entry in &entries {
                        if let Some(v) = entry.value() {
                            self.expr(cx, v, Some(TypeId::ERROR));
                        }
                    }
                    return (TypeId::ERROR, Meaning::Plain);
                };
                let peeled = self.types.peel(ty);
                let Type::Struct(resolved) = self.types.get(peeled).clone() else {
                    let path = lit
                        .type_path()
                        .map_or(String::new(), |p| p.syntax().text().to_owned());
                    self.error(
                        cx.file,
                        Diagnostic::error("E0401", span, format!("`{path}` is not a struct")),
                    );
                    return (TypeId::ERROR, Meaning::Plain);
                };
                let params = self.aliases[alias.index()].params.clone();
                if params.is_empty() {
                    resolved
                } else {
                    if want.is_some_and(|want| self.types.has_error(want)) {
                        for entry in &entries {
                            if let Some(v) = entry.value() {
                                self.expr(cx, v, Some(TypeId::ERROR));
                            }
                        }
                        return (TypeId::ERROR, Meaning::Plain);
                    }
                    let Some(want) = want else {
                        let name = self.aliases[alias.index()].name.clone();
                        self.error(
                            cx.file,
                            Diagnostic::error(
                                "E0430",
                                span,
                                format!("cannot infer the type arguments of `{name}`"),
                            )
                            .with_help("annotate the value with the instantiated type"),
                        );
                        for entry in &entries {
                            if let Some(v) = entry.value() {
                                self.expr(cx, v, Some(TypeId::ERROR));
                            }
                        }
                        return (TypeId::ERROR, Meaning::Plain);
                    };
                    let vars: Vec<TypeId> = params.iter().map(|_| self.types.fresh_var()).collect();
                    let structure = self.types.intern(Type::Struct(resolved));
                    let substituted = self.substitute(structure, &params, &vars, span);
                    if !self.unify(substituted, want) {
                        let name = self.aliases[alias.index()].name.clone();
                        self.error(
                            cx.file,
                            Diagnostic::error(
                                "E0430",
                                span,
                                format!("cannot infer the type arguments of `{name}`"),
                            )
                            .with_help("annotate the value with the instantiated type"),
                        );
                        for entry in &entries {
                            if let Some(v) = entry.value() {
                                self.expr(cx, v, Some(TypeId::ERROR));
                            }
                        }
                        return (TypeId::ERROR, Meaning::Plain);
                    }
                    let zonked = self.zonk(substituted, span);
                    match self.types.get(self.types.peel(zonked)).clone() {
                        Type::Struct(s) => s,
                        _ => {
                            let name = self.aliases[alias.index()].name.clone();
                            self.error(
                                cx.file,
                                Diagnostic::error(
                                    "E0430",
                                    span,
                                    format!("cannot instantiate `{name}` as a struct"),
                                ),
                            );
                            return (TypeId::ERROR, Meaning::Plain);
                        }
                    }
                }
            }
            _ => {
                let path = lit
                    .type_path()
                    .map_or(String::new(), |p| p.syntax().text().to_owned());
                self.error(
                    cx.file,
                    Diagnostic::error("E0401", span, format!("`{path}` is not a struct")),
                );
                return (TypeId::ERROR, Meaning::Plain);
            }
        };
        if !partial && self.constructs(cx, s, span) {
            return (TypeId::ERROR, Meaning::Plain);
        }
        self.struct_entries(cx, s, &entries, span, partial, true);
        (self.types.intern(Type::Struct(s)), Meaning::Struct(s))
    }

    /// Resolves a written type name such as `Name` or `alias.Name`.
    fn type_path(&mut self, cx: &Cx, segments: &[SyntaxToken<'p>], span: Span) -> Option<TypeItem> {
        let found = match segments {
            [name] => self.lookup_type(cx.file, name.text()),
            [alias, name] => match self.lookup_value(cx.file, alias.text()) {
                Some(ValueItem::Module(Some(m))) => {
                    self.scopes[m.index()].types.get(name.text()).copied()
                }
                Some(ValueItem::Module(None)) => return None,
                _ => None,
            },
            _ => None,
        };
        if found.is_none() {
            let name = segments.last().map_or("", |t| t.text());
            let candidates: Vec<String> = match self.may_suggest() {
                true => self.scopes[cx.file.index()]
                    .types
                    .keys()
                    .chain(self.prelude.types.keys())
                    .cloned()
                    .collect(),
                false => Vec::new(),
            };
            let help = self.did_you_mean(name, candidates.iter().map(String::as_str));
            self.suggest(
                cx.file,
                Diagnostic::error("E0302", span, format!("unknown type `{name}`")),
                last_span(segments, span),
                help,
            );
        }
        found
    }

    /// Resolves a static path: a module alias, a type, a member of a module
    /// or a qualified variant. Returns `None` for an expression that is not
    /// a static path, such as a local binding or a field of a value.
    pub(super) fn static_path(&mut self, cx: &Cx, e: Expr<'p>) -> Option<PathItem> {
        match e {
            Expr::Name(name) => {
                let token = name.token()?;
                let text = token.text();
                if cx.lookup(text).is_some() {
                    return None;
                }
                match self.lookup_value(cx.file, text) {
                    Some(ValueItem::Module(m)) => Some(PathItem::Module(m)),
                    Some(ValueItem::Global(_)) => None,
                    None => self
                        .lookup_type(cx.file, text)
                        .map(|item| PathItem::Type(self.expand_alias(item))),
                }
            }
            Expr::Field(field) if !field.is_optional() => {
                let base = field.base()?;
                let member = field.field()?;
                let text = member.text();
                match grow(|| self.static_path(cx, base))? {
                    PathItem::Module(None) | PathItem::Error => Some(PathItem::Error),
                    PathItem::Module(Some(m)) => {
                        let scope = &self.scopes[m.index()];
                        if let Some(ValueItem::Global(g)) = scope.values.get(text) {
                            return Some(PathItem::Value(*g));
                        }
                        if let Some(&t) = scope.types.get(text) {
                            return Some(PathItem::Type(self.expand_alias(t)));
                        }
                        if let Some(host) = self.host_function(m, text) {
                            return Some(PathItem::Host(host));
                        }
                        let values = match self.may_suggest() {
                            true => scope.values.sorted(),
                            false => Vec::new(),
                        };
                        let candidates: Vec<String> = values
                            .into_iter()
                            .filter(|(_, v)| matches!(v, ValueItem::Global(_)))
                            .map(|(n, _)| n.to_owned())
                            .chain(scope.types.keys().cloned())
                            .chain(
                                self.host_module(m)
                                    .into_iter()
                                    .flat_map(|module| self.host_fns.names(module))
                                    .map(str::to_owned),
                            )
                            .collect();
                        let help = self.did_you_mean(text, candidates.iter().map(String::as_str));
                        let module = base.syntax().text().to_owned();
                        self.suggest(
                            cx.file,
                            Diagnostic::error(
                                "E0302",
                                member.span(),
                                format!("module `{module}` has no declaration `{text}`"),
                            ),
                            member.span(),
                            help,
                        );
                        Some(PathItem::Error)
                    }
                    PathItem::Type(TypeItem::Sum(s)) => {
                        let sum = self.types.sum(s);
                        if let Some((index, _)) = sum.variant(text) {
                            return Some(PathItem::Variant(s, index));
                        }
                        let help =
                            self.did_you_mean(text, sum.variants.iter().map(|v| v.name.as_str()));
                        let name = sum.name.clone();
                        self.suggest(
                            cx.file,
                            Diagnostic::error(
                                "E0302",
                                member.span(),
                                format!("`{name}` has no variant `{text}`", name = name.show()),
                            ),
                            member.span(),
                            help,
                        );
                        Some(PathItem::Error)
                    }
                    PathItem::Type(_) => {
                        let name = base.syntax().text().to_owned();
                        self.error(
                            cx.file,
                            Diagnostic::error(
                                "E0401",
                                member.span(),
                                format!("the type `{name}` has no members"),
                            ),
                        );
                        Some(PathItem::Error)
                    }
                    PathItem::Value(_) | PathItem::Host(_) | PathItem::Variant(..) => None,
                }
            }
            _ => None,
        }
    }

    fn field(
        &mut self,
        cx: &mut Cx,
        field: ast::FieldExpr<'p>,
        expected: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let span = field.syntax().span();
        let Some(base) = field.base() else {
            return (TypeId::ERROR, Meaning::Plain);
        };
        let Some(member) = field.field() else {
            if !matches!(base, Expr::SelfExpr(_)) && self.static_path(cx, base).is_none() {
                self.expr(cx, base, None);
            }
            return (TypeId::ERROR, Meaning::Plain);
        };
        if let Expr::SelfExpr(_) = base {
            return self.self_field(cx, field, member);
        }
        let item = self.static_path(cx, Expr::Field(field));
        if let Some((want, f)) = self.fn_name_type(self.look_through(expected))
            && let Some(PathItem::Value(g)) = item
            && matches!(self.globals[g.index()].kind, GlobalKind::Fn(_))
        {
            let written = field.syntax().text().to_string();
            return self.fn_name(cx, g, want, f, span, &written);
        }
        if let Some(item) = item {
            return self.path_value(cx, item, span, self.look_through(expected));
        }
        let base_ty = self.expr(cx, base, None);
        let name = member.text();
        let optional = field.is_optional();
        let peeled = self.types.peel(base_ty);
        let (struct_ty, wrap) = match self.types.get(peeled).clone() {
            Type::Error => return (TypeId::ERROR, Meaning::Plain),
            Type::Option(inner) if optional => (inner, true),
            Type::Option(_) => {
                let ty = self.types.show_plain(base_ty);
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0401",
                        member.span(),
                        format!("a value of type `{ty}` may be `none`"),
                    )
                    .with_help(format!(
                        "write `?.{name}` to read the field of a present value"
                    )),
                );
                return (TypeId::ERROR, Meaning::Plain);
            }
            _ if optional => {
                let ty = self.types.show_plain(base_ty);
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0401",
                        member.span(),
                        format!("`?.` needs an `Option`, found `{ty}`"),
                    )
                    .with_help(format!("write `.{name}`")),
                );
                (peeled, false)
            }
            _ => (peeled, false),
        };
        let Some(s) = self.types.as_struct(struct_ty) else {
            if !self.types.has_error(struct_ty) {
                let ty = self.types.show_plain(struct_ty);
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0401",
                        member.span(),
                        format!("a value of type `{ty}` has no fields"),
                    ),
                );
            }
            return (TypeId::ERROR, Meaning::Plain);
        };
        let def = self.types.structure(s);
        let Some((index, f)) = def.field(name) else {
            let help = self.did_you_mean(name, def.fields.iter().map(|f| f.name.as_str()));
            let struct_name = def.name.clone();
            self.suggest(
                cx.file,
                Diagnostic::error(
                    "E0302",
                    member.span(),
                    format!(
                        "`{struct_name}` has no field `{name}`",
                        struct_name = struct_name.show()
                    ),
                ),
                member.span(),
                help,
            );
            return (TypeId::ERROR, Meaning::Plain);
        };
        if f.opaque {
            self.read(cx, field.syntax().span(), (s, index), ReadKind::Field);
            return (TypeId::ERROR, Meaning::Plain);
        }
        let mut ty = f.ty;
        if wrap {
            ty = self.types.option(ty);
        }
        (
            ty,
            Meaning::Field {
                index,
                structure: s,
                optional,
            },
        )
    }

    /// Returns the type of a host function used as a value, and its meaning.
    pub(super) fn host_value(&mut self, h: HostId) -> (TypeId, Meaning) {
        let function = self.host_fns.function(h);
        let (params, result) = (function.params.clone(), function.result);
        if !function.deterministic {
            self.nondeterministic = true;
        }
        (
            self.types.intern(Type::Fn(params, result)),
            Meaning::Host(h),
        )
    }

    /// Returns the value a static path names in expression position.
    fn path_value(
        &mut self,
        cx: &mut Cx,
        item: PathItem,
        span: Span,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        match item {
            PathItem::Value(g) => self.global_value(cx, g, span),
            PathItem::Host(h) => self.host_value(h),
            PathItem::Variant(s, index) => {
                let Some(s) = self.variant_instantiation(s, want) else {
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
                    return (TypeId::ERROR, Meaning::Plain);
                };
                let variant = &self.types.sum(s).variants[index];
                if variant.fields.is_some() {
                    let name = variant.name.clone();
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0444",
                            span,
                            format!("the variant `{name}` needs its payload fields"),
                        )
                        .with_help(format!("write `{name}(...)`")),
                    );
                }
                (
                    self.types.intern(Type::Sum(s)),
                    Meaning::Variant {
                        sum: s,
                        variant: index,
                    },
                )
            }
            PathItem::Type(_) => {
                self.error(
                    cx.file,
                    Diagnostic::error("E0401", span, "a type is not a value"),
                );
                (TypeId::ERROR, Meaning::Plain)
            }
            PathItem::Module(_) => {
                self.error(
                    cx.file,
                    Diagnostic::error("E0401", span, "a module is not a value"),
                );
                (TypeId::ERROR, Meaning::Plain)
            }
            PathItem::Error => (TypeId::ERROR, Meaning::Plain),
        }
    }

    fn self_field(
        &mut self,
        cx: &mut Cx,
        field: ast::FieldExpr<'p>,
        member: SyntaxToken<'p>,
    ) -> (TypeId, Meaning) {
        let name = member.text();
        let span = field.syntax().span();
        if field.is_optional() {
            self.error(
                cx.file,
                Diagnostic::error("E0401", span, "`self` is never `none`")
                    .with_help(format!("write `self.{name}`")),
            );
        }
        let found = match &cx.self_mode {
            SelfMode::Forbidden(place) => {
                let place = *place;
                let help = if place == "a map literal key" {
                    "compute the key without `self`"
                } else {
                    "pass the value as a parameter instead"
                };
                self.error(
                    cx.file,
                    Diagnostic::error("E0606", span, format!("`self` cannot be used in {place}"))
                        .with_help(help),
                );
                return (TypeId::ERROR, Meaning::Plain);
            }
            SelfMode::Default(s) => self
                .types
                .structure(*s)
                .field(name)
                .map(|(index, f)| (0, *s, index, f.ty)),
            SelfMode::Body(body) => {
                body.frames
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(depth, frame)| {
                        let Target::Struct(s) = frame.target else {
                            return None;
                        };
                        self.types
                            .structure(s)
                            .field(name)
                            .map(|(index, f)| (depth, s, index, f.ty))
                    })
            }
        };
        let Some((depth, structure, index, ty)) = found else {
            let candidates: Vec<String> = match &cx.self_mode {
                SelfMode::Default(s) => self
                    .types
                    .structure(*s)
                    .fields
                    .iter()
                    .map(|f| f.name.clone())
                    .collect(),
                SelfMode::Body(body) => body
                    .frames
                    .iter()
                    .filter_map(|f| match f.target {
                        Target::Struct(s) => Some(s),
                        _ => None,
                    })
                    .flat_map(|s| {
                        self.types
                            .structure(s)
                            .fields
                            .iter()
                            .map(|f| f.name.clone())
                    })
                    .collect(),
                SelfMode::Forbidden(_) => Vec::new(),
            };
            let help = self.did_you_mean(name, candidates.iter().map(String::as_str));
            self.suggest(
                cx.file,
                Diagnostic::error(
                    "E0303",
                    member.span(),
                    format!("no enclosing block has a field `{name}`"),
                ),
                member.span(),
                help,
            );
            return (TypeId::ERROR, Meaning::Plain);
        };
        if self.is_opaque(structure, index) {
            self.read(cx, span, (structure, index), ReadKind::Field);
            return (TypeId::ERROR, Meaning::Plain);
        }
        let read = SelfRead {
            depth,
            structure,
            field: index,
        };
        cx.reads.push(read);
        (ty, Meaning::SelfField(Box::new(read)))
    }

    fn index(&mut self, cx: &mut Cx, index: ast::IndexExpr<'p>) -> (TypeId, Meaning) {
        let base = match index.base() {
            Some(b) => self.expr(cx, b, None),
            None => TypeId::ERROR,
        };
        if let Some((start, end)) = index.slice() {
            return self.slice(cx, index.syntax().span(), base, [start, end]);
        }
        let (key, value) = match self.types.get(self.types.peel(base)).clone() {
            Type::List(t) => (TypeId::INT, t),
            Type::Map(k, v) => (k, v),
            Type::Error => (TypeId::ERROR, TypeId::ERROR),
            _ => {
                let ty = self.types.show_plain(base);
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0401",
                        index.syntax().span(),
                        format!("cannot index a value of type `{ty}`"),
                    ),
                );
                (TypeId::ERROR, TypeId::ERROR)
            }
        };
        if let Some(i) = index.index() {
            self.expr(cx, i, Some(key));
        }
        (value, Meaning::Plain)
    }

    /// Types a slice, `base[start..end]`, which preserves the base type.
    fn slice(
        &mut self,
        cx: &mut Cx,
        span: Span,
        base: TypeId,
        bounds: [Option<Expr<'p>>; 2],
    ) -> (TypeId, Meaning) {
        let ty = match self.types.get(self.types.peel(base)).clone() {
            Type::List(_) | Type::Str | Type::Bytes => self.types.peel(base),
            Type::Error => TypeId::ERROR,
            _ => {
                let ty = self.types.show_plain(base);
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0401",
                        span,
                        format!("cannot slice a value of type `{ty}`"),
                    ),
                );
                TypeId::ERROR
            }
        };
        for bound in bounds.into_iter().flatten() {
            self.expr(cx, bound, Some(TypeId::INT));
        }
        (ty, Meaning::Plain)
    }

    fn binary(
        &mut self,
        cx: &mut Cx,
        binary: ast::BinaryExpr<'p>,
        expected: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let Some((op, token, lhs, rhs)) = binary.parts() else {
            return (TypeId::ERROR, Meaning::Plain);
        };
        let span = token.span();
        let ty = match op {
            BinaryOp::And | BinaryOp::Or => {
                self.expr(cx, lhs, Some(TypeId::BOOL));
                self.expr(cx, rhs, Some(TypeId::BOOL));
                TypeId::BOOL
            }
            BinaryOp::Eq | BinaryOp::NotEq => {
                let l = self.expr(cx, lhs, None);
                if self.types.has_code(l) {
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0401",
                            span,
                            "functions, parts and capabilities cannot be compared",
                        ),
                    );
                    self.expr(cx, rhs, None);
                } else {
                    let l = self.unrefined(l);
                    self.expr(cx, rhs, Some(l));
                }
                TypeId::BOOL
            }
            BinaryOp::Lt | BinaryOp::LtEq | BinaryOp::Gt | BinaryOp::GtEq => {
                let l = self.expr(cx, lhs, None);
                self.expr(cx, rhs, Some(l));
                if !self.types.is_ordered(l) {
                    let ty = self.types.show_plain(l);
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0401",
                            span,
                            format!("values of type `{ty}` cannot be ordered"),
                        )
                        .with_help("order numbers, strings or sum types without payloads"),
                    );
                }
                TypeId::BOOL
            }
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem => {
                let l = self.expr(cx, lhs, None);
                let r = self.expr(cx, rhs, None);
                self.arithmetic(cx, op, l, r, span)
            }
            BinaryOp::Concat => {
                let l = self.expr(cx, lhs, None);
                match self.types.get(self.types.peel(l)) {
                    Type::List(_) | Type::Str | Type::Bytes => {
                        let l = self.unrefined(l);
                        self.expr(cx, rhs, Some(l));
                        l
                    }
                    Type::Error => {
                        self.expr(cx, rhs, None);
                        TypeId::ERROR
                    }
                    _ => {
                        self.expr(cx, rhs, None);
                        let ty = self.types.show_plain(l);
                        self.error(
                            cx.file,
                            Diagnostic::error(
                                "E0401",
                                span,
                                format!("`++` joins strings, byte sequences or lists, not `{ty}`"),
                            ),
                        );
                        TypeId::ERROR
                    }
                }
            }
            BinaryOp::Coalesce => self.coalesce(cx, lhs, rhs, expected, span),
        };
        (ty, Meaning::Plain)
    }

    /// Types `lhs ?? rhs`, the value inside an `Option` or a `Result`, or the
    /// right side.
    fn coalesce(
        &mut self,
        cx: &mut Cx,
        lhs: Expr<'p>,
        rhs: Expr<'p>,
        expected: Option<TypeId>,
        span: Span,
    ) -> TypeId {
        if self.reads_data(cx, lhs) {
            let fallback = self.expr(cx, rhs, expected);
            let read = expected
                .filter(|e| !self.types.contains_var(*e))
                .unwrap_or_else(|| self.unrefined(fallback));
            let l = self.expr_in_context(cx, lhs, Expected::Read(read));
            if self.types.has_error(l) {
                return TypeId::ERROR;
            }
            // A variant of the program can have the name of a reader.
            return match self.types.result_parts(l) {
                Some(_) => read,
                None => self.no_fallback(cx, l, span),
            };
        }
        let l = self.expr(cx, lhs, None);
        let l = self.types.resolve(l);
        let inner = self
            .types
            .unwrap_option(l)
            .or_else(|| self.types.result_parts(l).map(|(value, _)| value));
        let Some(inner) = inner else {
            self.expr(cx, rhs, None);
            return self.no_fallback(cx, l, span);
        };
        let target = expected
            .filter(|e| self.types.fits(inner, *e))
            .unwrap_or_else(|| self.unrefined(inner));
        self.expr(cx, rhs, Some(target))
    }

    /// Reports the type `l` on the left of `??`, which has no fallback.
    fn no_fallback(&mut self, cx: &Cx, l: TypeId, span: Span) -> TypeId {
        if !self.types.has_error(l) {
            let ty = self.types.show_plain(l);
            let message =
                format!("the left side of `??` must be an `Option` or a `Result`, found `{ty}`");
            self.error(cx.file, Diagnostic::error("E0401", span, message));
        }
        TypeId::ERROR
    }

    /// Returns whether `e` calls the built-in `parseJson`, `parseToml` or
    /// `fromData`, as a function or as a method.
    fn reads_data(&self, cx: &Cx, e: Expr<'p>) -> bool {
        let mut e = e;
        while let Expr::Paren(paren) = e {
            let Some(inner) = paren.expr() else {
                return false;
            };
            e = inner;
        }
        let Expr::Call(call) = e else { return false };
        let shadow = |name: &str| self.lookup_value(cx.file, name);
        let name = match call.callee() {
            Some(Expr::Name(name)) => name.token().filter(|token| {
                cx.lookup(token.text()).is_none() && shadow(token.text()).is_none()
            }),
            Some(Expr::Field(field)) if !field.is_optional() => {
                let on_value = match field.base() {
                    Some(Expr::Name(base)) => base.token().is_some_and(|token| {
                        let text = token.text();
                        cx.lookup(text).is_some()
                            || matches!(shadow(text), Some(ValueItem::Global(_)))
                    }),
                    Some(Expr::SelfExpr(_)) | None => false,
                    Some(_) => true,
                };
                // Only a function hides a built-in that is called as a method.
                field.field().filter(|token| {
                    on_value
                        && !matches!(shadow(token.text()), Some(ValueItem::Global(g))
                            if matches!(self.globals[g.index()].kind, GlobalKind::Fn(_)))
                })
            }
            _ => None,
        };
        name.is_some_and(|token| builtins::lookup(token.text()).is_some_and(Builtin::reads_data))
    }

    fn arithmetic(&mut self, cx: &Cx, op: BinaryOp, l: TypeId, r: TypeId, span: Span) -> TypeId {
        let (pl, pr) = (self.types.peel(l), self.types.peel(r));
        if self.types.has_error(pl) || self.types.has_error(pr) {
            return TypeId::ERROR;
        }
        let symbol = match op {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            _ => "%",
        };
        match (pl, pr) {
            (TypeId::INT, TypeId::INT) => {
                if op == BinaryOp::Div {
                    self.int_divisions.insert((cx.file, span.start));
                }
                TypeId::INT
            }
            (TypeId::FLOAT, TypeId::FLOAT) if op != BinaryOp::Rem => TypeId::FLOAT,
            (TypeId::INT, TypeId::FLOAT) | (TypeId::FLOAT, TypeId::INT) if op != BinaryOp::Rem => {
                self.error(
                    cx.file,
                    Diagnostic::error("E0431", span, "cannot mix `Int` and `Float` in arithmetic")
                        .with_help("convert the `Int` with `toFloat(...)`"),
                );
                TypeId::ERROR
            }
            _ => {
                let what = if op == BinaryOp::Rem {
                    "two `Int` values"
                } else {
                    "two `Int` or two `Float` values"
                };
                let help = (op == BinaryOp::Add && pl == TypeId::STR && pr == TypeId::STR)
                    .then(|| Suggestion::replace("join strings with `++`", "++"));
                let (l, r) = (self.types.show_plain(l), self.types.show_plain(r));
                self.suggest(
                    cx.file,
                    Diagnostic::error(
                        "E0401",
                        span,
                        format!("`{symbol}` needs {what}, found `{l}` and `{r}`"),
                    ),
                    span,
                    help,
                );
                TypeId::ERROR
            }
        }
    }

    fn unary(
        &mut self,
        cx: &mut Cx,
        unary: ast::UnaryExpr<'p>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let (Some(op), Some(operand)) = (unary.op(), unary.operand()) else {
            return (TypeId::ERROR, Meaning::Plain);
        };
        let ty = match op {
            UnaryOp::Not => self.expr(cx, operand, Some(TypeId::BOOL)),
            UnaryOp::Neg => {
                let numeric = want.filter(|w| matches!(*w, TypeId::INT | TypeId::FLOAT));
                let ty = self.expr(cx, operand, numeric);
                let peeled = self.types.peel(ty);
                if !matches!(peeled, TypeId::INT | TypeId::FLOAT | TypeId::ERROR) {
                    let rendered = self.types.show_plain(ty);
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0401",
                            unary.syntax().span(),
                            format!("cannot negate a value of type `{rendered}`"),
                        ),
                    );
                    TypeId::ERROR
                } else {
                    peeled
                }
            }
        };
        (ty, Meaning::Plain)
    }

    fn if_expr(
        &mut self,
        cx: &mut Cx,
        branch: ast::IfExpr<'p>,
        context: Expected,
    ) -> (TypeId, Meaning) {
        if let Some(condition) = branch.condition() {
            self.expr(cx, condition, Some(TypeId::BOOL));
        }
        let (then, otherwise) = (branch.then_branch(), branch.else_branch());
        let ty = match context.required() {
            Some(exp) => {
                for e in [then, otherwise].into_iter().flatten() {
                    self.expr(cx, e, Some(exp));
                }
                exp
            }
            None => {
                let ty = then.map_or(TypeId::ERROR, |e| self.expr_in_context(cx, e, context));
                let ty = self.unrefined(ty);
                if let Some(e) = otherwise {
                    self.expr(cx, e, Some(ty));
                }
                ty
            }
        };
        (ty, Meaning::Plain)
    }

    fn let_expr(
        &mut self,
        cx: &mut Cx,
        l: ast::LetExpr<'p>,
        context: Expected,
    ) -> (TypeId, Meaning) {
        let mark = cx.scope.len();
        let bindings: Vec<ast::Binding<'p>> = l.bindings().collect();
        for binding in &bindings {
            if let Some(name) = binding.name() {
                cx.scope.push((name.text().to_owned(), Binding::Pending));
            }
        }
        for binding in &bindings {
            let reads_start = cx.reads.len();
            let outer = binding
                .name()
                .map(|name| self.lets.enter((cx.file, name.span().start)));
            let annotation = binding.ty().map(|t| self.resolve_local_type(cx, t));
            let ty = match (binding.value(), annotation) {
                (Some(v), Some(a)) => {
                    self.expr(cx, v, Some(a));
                    a
                }
                (Some(v), None) => self.expr(cx, v, None),
                (None, a) => a.unwrap_or(TypeId::ERROR),
            };
            let (Some(name), Some(outer)) = (binding.name(), outer) else {
                continue;
            };
            self.lets.leave(outer);
            self.lets.declare(cx.file, name.text(), name.span());
            let reads = cx.reads[reads_start..].to_vec();
            let id = self.local(cx, name.span(), name.text(), ty, reads);
            cx.scope.push((name.text().to_owned(), Binding::Local(id)));
            self.fact(cx, binding.syntax(), Fact::Let(LetFact::Local(id)));
        }
        let mut ty = TypeId::ERROR;
        if let Some(body) = l.body() {
            let returned = self.expr_in_context(cx, body, context);
            ty = self.units[cx.unit.index()]
                .facts
                .expr_type(body.syntax().index())
                .unwrap_or(returned);
        }
        cx.scope.truncate(mark);
        (ty, Meaning::Plain)
    }

    fn lambda(
        &mut self,
        cx: &mut Cx,
        lambda: ast::Lambda<'p>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let unknown = want == Some(TypeId::ERROR);
        let expected = if unknown {
            Some((Vec::new(), TypeId::ERROR))
        } else {
            want.and_then(|w| match self.types.get(w) {
                Type::Fn(params, ret) => Some((params.clone(), *ret)),
                _ => None,
            })
        };
        let params = match lambda.params() {
            Some(list) => self.resolve_params(
                cx.file,
                list,
                cx.owner,
                expected.as_ref().map(|(p, _)| p.as_slice()),
            ),
            None => Vec::new(),
        };
        self.local_types_resolved();
        for param in &params {
            if param.default.is_some() {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0444",
                        param.span,
                        format!(
                            "the lambda parameter `{}` cannot have a default",
                            param.name
                        ),
                    )
                    .with_help("a function value is always called with every argument"),
                );
            }
        }
        let expected_ret = want.and_then(|w| match self.types.get(w) {
            Type::Fn(_, ret) if !self.types.has_error(*ret) => Some(*ret),
            _ => None,
        });
        let declared_ret = lambda.return_type().map(|t| self.resolve_local_type(cx, t));
        let ret = declared_ret.or(expected_ret);
        let saved = std::mem::replace(&mut cx.self_mode, SelfMode::Forbidden("a lambda"));
        let saved_return = std::mem::replace(&mut cx.return_ty, declared_ret);
        let mark = cx.scope.len();
        let mut binds = Vec::new();
        for param in &params {
            let id = self.local(cx, param.span, &param.name, param.ty, Vec::new());
            cx.scope.push((param.name.clone(), Binding::Local(id)));
            binds.push(id);
        }
        let body_ty = match lambda.body() {
            Some(body) => self.expr(cx, body, ret),
            None => TypeId::ERROR,
        };
        cx.scope.truncate(mark);
        cx.self_mode = saved;
        cx.return_ty = saved_return;
        let ret = ret.unwrap_or(body_ty);
        let ty = self
            .types
            .intern(Type::Fn(params.iter().map(|p| p.ty).collect(), ret));
        if let Some((want_params, want_ret)) = expected.as_ref()
            && !unknown
            && params.len() > want_params.len()
        {
            let names: Vec<String> = want_params
                .iter()
                .map(|p| self.types.show_plain(*p))
                .collect();
            let ret = if self.types.has_error(*want_ret) {
                "...".to_owned()
            } else {
                self.types.show_plain(*want_ret)
            };
            let plural = |n: usize| if n == 1 { "" } else { "s" };
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0401",
                    lambda.syntax().span(),
                    format!(
                        "expected a function `Fn({}) -> {ret}` with {} parameter{}, found a lambda with {} parameter{}",
                        names.join(", "),
                        want_params.len(),
                        plural(want_params.len()),
                        params.len(),
                        plural(params.len())
                    ),
                ),
            );
            return (TypeId::ERROR, Meaning::Binds(binds.into()));
        }
        (ty, Meaning::Binds(binds.into()))
    }

    /// Returns the type `ty` written inside a body or an expression
    /// denotes, with the function predicates of its refinements resolved
    /// and its references checked.
    pub(super) fn resolve_local_type(&mut self, cx: &Cx, ty: ast::Type<'p>) -> TypeId {
        let resolved = self.resolve_type(cx.file, ty, cx.owner);
        self.local_types_resolved();
        resolved
    }

    /// Resolves the function predicates and checks the references of the
    /// types resolved inside a body, which declarations did not cover.
    fn local_types_resolved(&mut self) {
        self.check_pending_predicates();
        self.check_ref_uses();
    }

    fn part_expr(
        &mut self,
        cx: &mut Cx,
        part: ast::PartExpr<'p>,
        want: Option<TypeId>,
    ) -> (TypeId, Meaning) {
        let target = want.and_then(|w| match self.types.get(w) {
            Type::Part(s) => Some(*s),
            _ => None,
        });
        let Some(s) = target else {
            if want != Some(TypeId::ERROR) {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0435",
                        part.syntax().span(),
                        "the struct of this `part` is unknown",
                    )
                    .with_help("give the binding or the function a type such as `Part<S>`"),
                );
            }
            return (TypeId::ERROR, Meaning::Plain);
        };
        if let Some(body) = part.body() {
            let saved = cx.return_ty.take();
            self.top_body(cx, body.statements(), s);
            cx.return_ty = saved;
        }
        (want.unwrap_or(TypeId::ERROR), Meaning::Plain)
    }

    /// Checks the statements of a body that starts a new `self` scope: a
    /// `part { }` expression or a part file.
    pub(super) fn top_body(
        &mut self,
        cx: &mut Cx,
        statements: impl Iterator<Item = ast::Stmt<'p>>,
        s: StructId,
    ) {
        let top = self.new_top();
        let body = BodyCx {
            top,
            frames: vec![Frame {
                target: Target::Struct(s),
                path: Vec::new(),
            }],
            graph: super::body::SelfGraph::default(),
        };
        let saved_mode = std::mem::replace(&mut cx.self_mode, SelfMode::Body(body));
        let saved_reads = std::mem::take(&mut cx.reads);
        let mark = cx.scope.len();
        self.statements(cx, statements, Target::Struct(s));
        cx.scope.truncate(mark);
        let mode = std::mem::replace(&mut cx.self_mode, saved_mode);
        cx.reads = saved_reads;
        if let SelfMode::Body(body) = mode {
            self.self_cycles(cx.file, &body.graph);
        }
    }
}
