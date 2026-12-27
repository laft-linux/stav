//! The built-in functions and how calls to them are typed.
//!
//! Built-in functions are the only generic functions. Each is typed by
//! hand: the types of earlier arguments decide what later arguments are
//! checked against.

use super::expr::Expected;
use super::model::ReadKind;
use super::types::{Type, TypeId};
use super::{Checker, Cx};
use crate::ast::{self, Expr};
use crate::diagnostic::Diagnostic;
use crate::span::Span;

/// The most memory the compiled form of a regular expression may take,
/// in bytes.
const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// Compiles `pattern` into a regular expression that matches whole
/// strings. The checker validates literal patterns and the evaluator
/// compiles every pattern with this one function, so both accept the same
/// patterns.
///
/// # Errors
///
/// Returns what is wrong with the pattern: its syntax, or a compiled form
/// larger than 1 MiB.
pub(crate) fn whole_match_regex(pattern: &str) -> Result<regex::Regex, String> {
    match regex_syntax::Parser::new().parse(pattern) {
        Ok(_) => {}
        Err(regex_syntax::Error::Parse(e)) => return Err(e.kind().to_string()),
        Err(regex_syntax::Error::Translate(e)) => return Err(e.kind().to_string()),
        Err(e) => return Err(e.to_string()),
    }
    regex::RegexBuilder::new(&format!("\\A(?:{pattern})\\z"))
        .size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| match e {
            regex::Error::CompiledTooBig(_) => "its compiled form is larger than 1 MiB".to_owned(),
            e => e.to_string(),
        })
}

/// A built-in function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Builtin {
    Default,
    Force,
    Exact,
    Fail,
    ToStr,
    ToFloat,
    ToInt,
    ParseInt,
    Len,
    NonEmpty,
    Join,
    Split,
    Replace,
    Trim,
    TrimEnd,
    Lower,
    Upper,
    StartsWith,
    EndsWith,
    Contains,
    Matches,
    Captures,
    Remove,
    Lines,
    Indent,
    Map,
    Filter,
    Fold,
    Flatten,
    Sort,
    SortBy,
    Unique,
    Reverse,
    Range,
    Any,
    All,
    First,
    Last,
    Get,
    ToList,
    ToSet,
    Keys,
    Values,
    HasKey,
    MapValues,
    FilterMap,
    Union,
    Min,
    Max,
    Abs,
    ParseJson,
    ParseToml,
    ToJson,
    FromData,
    EncodeUtf8,
    DecodeUtf8,
}

const BUILTINS: [(&str, Builtin, usize); 56] = [
    ("default", Builtin::Default, 1),
    ("force", Builtin::Force, 1),
    ("exact", Builtin::Exact, 1),
    ("fail", Builtin::Fail, 1),
    ("toStr", Builtin::ToStr, 1),
    ("toFloat", Builtin::ToFloat, 1),
    ("toInt", Builtin::ToInt, 1),
    ("parseInt", Builtin::ParseInt, 1),
    ("len", Builtin::Len, 1),
    ("nonEmpty", Builtin::NonEmpty, 1),
    ("join", Builtin::Join, 2),
    ("split", Builtin::Split, 2),
    ("replace", Builtin::Replace, 3),
    ("trim", Builtin::Trim, 1),
    ("trimEnd", Builtin::TrimEnd, 1),
    ("lower", Builtin::Lower, 1),
    ("upper", Builtin::Upper, 1),
    ("startsWith", Builtin::StartsWith, 2),
    ("endsWith", Builtin::EndsWith, 2),
    ("contains", Builtin::Contains, 2),
    ("matches", Builtin::Matches, 2),
    ("captures", Builtin::Captures, 2),
    ("remove", Builtin::Remove, 1),
    ("lines", Builtin::Lines, 1),
    ("indent", Builtin::Indent, 2),
    ("map", Builtin::Map, 2),
    ("filter", Builtin::Filter, 2),
    ("fold", Builtin::Fold, 3),
    ("flatten", Builtin::Flatten, 1),
    ("sort", Builtin::Sort, 1),
    ("sortBy", Builtin::SortBy, 2),
    ("unique", Builtin::Unique, 1),
    ("reverse", Builtin::Reverse, 1),
    ("range", Builtin::Range, 2),
    ("any", Builtin::Any, 2),
    ("all", Builtin::All, 2),
    ("first", Builtin::First, 1),
    ("last", Builtin::Last, 1),
    ("get", Builtin::Get, 2),
    ("toList", Builtin::ToList, 1),
    ("toSet", Builtin::ToSet, 1),
    ("keys", Builtin::Keys, 1),
    ("values", Builtin::Values, 1),
    ("hasKey", Builtin::HasKey, 2),
    ("mapValues", Builtin::MapValues, 2),
    ("filterMap", Builtin::FilterMap, 2),
    ("union", Builtin::Union, 2),
    ("min", Builtin::Min, 2),
    ("max", Builtin::Max, 2),
    ("abs", Builtin::Abs, 1),
    ("parseJson", Builtin::ParseJson, 1),
    ("parseToml", Builtin::ParseToml, 1),
    ("encodeUtf8", Builtin::EncodeUtf8, 1),
    ("decodeUtf8", Builtin::DecodeUtf8, 1),
    ("toJson", Builtin::ToJson, 1),
    ("fromData", Builtin::FromData, 1),
];

/// Returns the built-in function with the given name.
pub(crate) fn lookup(name: &str) -> Option<Builtin> {
    BUILTINS
        .iter()
        .find(|(n, ..)| *n == name)
        .map(|(_, b, _)| *b)
}

/// The names whose bare calls are always priority markers.
pub(crate) const PRIORITY_MARKERS: [&str; 3] = ["default", "force", "exact"];

/// The name of the path constructor, which no binding can shadow in call
/// position.
pub(crate) const PATH_CONSTRUCTOR: &str = "path";

/// Returns the names of every built-in function.
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    BUILTINS.iter().map(|(n, ..)| *n)
}

impl Builtin {
    /// Returns the name the function is called by.
    pub(crate) fn name(self) -> &'static str {
        BUILTINS
            .iter()
            .find(|(_, b, _)| *b == self)
            .map_or("", |(n, ..)| n)
    }

    /// The expected input of a UTF-8 conversion. Host callables can shadow
    /// these two built-ins.
    pub(super) fn utf8_input(self) -> Option<TypeId> {
        match self {
            Self::EncodeUtf8 => Some(TypeId::STR),
            Self::DecodeUtf8 => Some(TypeId::BYTES),
            _ => None,
        }
    }

    fn arity(self) -> usize {
        BUILTINS
            .iter()
            .find(|(_, b, _)| *b == self)
            .map_or(0, |(.., arity)| *arity)
    }
}

/// The shapes the first argument of a built-in may take.
enum Shape {
    Str,
    List(TypeId),
    Set(TypeId),
    Map(TypeId, TypeId),
    Error,
    Other,
}

impl<'p> Checker<'p> {
    /// Returns whether `len` takes a value of type `ty`.
    pub(super) fn has_len(&self, ty: TypeId) -> bool {
        self.types.peel(ty) == TypeId::BYTES
            || !matches!(self.shape(ty), Shape::Other | Shape::Error)
    }

    fn shape(&self, ty: TypeId) -> Shape {
        match self.types.get(self.types.peel(ty)) {
            Type::Str => Shape::Str,
            Type::List(t) => Shape::List(*t),
            Type::Set(t) => Shape::Set(*t),
            Type::Map(k, v) => Shape::Map(*k, *v),
            Type::Error => Shape::Error,
            _ => Shape::Other,
        }
    }

    /// Reports a call of the priority marker `b` outside the right side of
    /// an attribute statement.
    pub(super) fn marker_outside_attribute(&mut self, cx: &mut Cx, b: Builtin, span: Span) {
        self.error(
            cx.file,
            Diagnostic::error(
                "E0441",
                span,
                format!(
                    "`{}` is a priority marker, valid only as the whole right side of an attribute",
                    b.name()
                ),
            )
            .with_help(format!("write `attribute = {}(...)`", b.name())),
        );
    }

    /// Types a call of the built-in `b` and returns its result type.
    pub(super) fn builtin(
        &mut self,
        cx: &mut Cx,
        b: Builtin,
        args: &[ast::Arg<'p>],
        context: Expected,
        span: Span,
        receiver: Option<super::call::Receiver<'p>>,
    ) -> TypeId {
        let expected = context.ty();
        let name = format!("`{}`", b.name());
        if !self.arity(cx, args, b.arity(), &name, span, receiver) {
            return match b {
                Builtin::Fail | Builtin::Default | Builtin::Force | Builtin::Exact => {
                    expected.unwrap_or(TypeId::ERROR)
                }
                _ => TypeId::ERROR,
            };
        }
        let mut values: Vec<Option<Expr<'p>>> = Vec::with_capacity(args.len() + 1);
        values.extend(receiver.map(|(base, _)| Some(base)));
        values.extend(args.iter().map(|a| a.value()));
        let mut arg = |this: &mut Self, cx: &mut Cx, i: usize, ty: Option<TypeId>| match values[i] {
            Some(e) => {
                if i == 0
                    && let Some((_, Some(found))) = receiver
                {
                    if let Some(expected) = ty
                        && !this.unify(found, expected)
                    {
                        this.mismatch(cx.file, e.syntax().span(), expected, found);
                    }
                    found
                } else {
                    this.expr(cx, e, ty)
                }
            }
            None => TypeId::ERROR,
        };
        let s = Some(TypeId::STR);
        match b {
            Builtin::Default | Builtin::Force | Builtin::Exact => {
                self.marker_outside_attribute(cx, b, span);
                arg(self, cx, 0, expected)
            }
            Builtin::Remove => {
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0449",
                        span,
                        "`remove(...)` removes elements from a list or a set, so it is valid only as the whole right side of an attribute of that type",
                    )
                    .with_help("write `ports = remove(22)`"),
                );
                arg(self, cx, 0, None);
                TypeId::ERROR
            }
            Builtin::Fail => {
                arg(self, cx, 0, s);
                expected.unwrap_or_else(|| {
                    self.error(
                        cx.file,
                        Diagnostic::error("E0430", span, "cannot infer the type of `fail(...)`")
                            .with_help("use `fail` where a type is expected"),
                    );
                    TypeId::ERROR
                })
            }
            Builtin::ToStr => {
                let t = arg(self, cx, 0, None);
                if !self.types.is_text(t) {
                    let ty = self.types.show_plain(t);
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0421",
                            span,
                            format!("cannot convert a value of type `{ty}` to a string"),
                        ),
                    );
                }
                TypeId::STR
            }
            Builtin::ToFloat => {
                arg(self, cx, 0, Some(TypeId::INT));
                TypeId::FLOAT
            }
            Builtin::ToInt => {
                arg(self, cx, 0, Some(TypeId::FLOAT));
                TypeId::INT
            }
            Builtin::ParseInt => {
                arg(self, cx, 0, s);
                self.types.option(TypeId::INT)
            }
            Builtin::Len | Builtin::NonEmpty => {
                let t = arg(self, cx, 0, None);
                let len = b == Builtin::Len;
                if matches!(self.shape(t), Shape::Other)
                    && !(len && self.types.peel(t) == TypeId::BYTES)
                {
                    let what = if len {
                        "a string, a byte sequence or a collection"
                    } else {
                        "a string or a collection"
                    };
                    self.builtin_mismatch(cx, span, &name, t, what);
                }
                if len { TypeId::INT } else { TypeId::BOOL }
            }
            Builtin::Join => {
                let list = self.types.list(TypeId::STR);
                arg(self, cx, 0, Some(list));
                arg(self, cx, 1, s);
                TypeId::STR
            }
            Builtin::Split => {
                arg(self, cx, 0, s);
                arg(self, cx, 1, s);
                self.types.list(TypeId::STR)
            }
            Builtin::Replace => {
                for i in 0..3 {
                    arg(self, cx, i, s);
                }
                TypeId::STR
            }
            Builtin::Trim | Builtin::TrimEnd | Builtin::Lower | Builtin::Upper => {
                arg(self, cx, 0, s);
                TypeId::STR
            }
            Builtin::StartsWith | Builtin::EndsWith => {
                arg(self, cx, 0, s);
                arg(self, cx, 1, s);
                TypeId::BOOL
            }
            Builtin::Contains => {
                let t = arg(self, cx, 0, None);
                let needle = match self.shape(t) {
                    Shape::Str => s,
                    Shape::List(e) | Shape::Set(e) => {
                        if self.types.has_code(e) {
                            self.error(
                                cx.file,
                                Diagnostic::error(
                                    "E0401",
                                    span,
                                    "functions, parts and capabilities cannot be compared",
                                ),
                            );
                        }
                        Some(self.unrefined(e))
                    }
                    Shape::Error => Some(TypeId::ERROR),
                    _ => {
                        self.builtin_mismatch(cx, span, &name, t, "a string, a list or a set");
                        Some(TypeId::ERROR)
                    }
                };
                arg(self, cx, 1, needle);
                TypeId::BOOL
            }
            Builtin::Matches => {
                arg(self, cx, 0, s);
                arg(self, cx, 1, s);
                if let Some(Expr::Str(pattern)) = values[1]
                    && let Some(text) = pattern.value()
                {
                    self.check_regex(cx.file, &text, pattern.syntax().span());
                }
                TypeId::BOOL
            }
            Builtin::Captures => {
                arg(self, cx, 0, s);
                arg(self, cx, 1, s);
                if let Some(Expr::Str(pattern)) = values[1]
                    && let Some(text) = pattern.value()
                {
                    self.check_regex(cx.file, &text, pattern.syntax().span());
                }
                let groups = self.types.list(TypeId::STR);
                self.types.option(groups)
            }
            Builtin::Lines => {
                arg(self, cx, 0, s);
                self.types.list(TypeId::STR)
            }
            Builtin::Indent => {
                arg(self, cx, 0, s);
                arg(self, cx, 1, Some(TypeId::INT));
                TypeId::STR
            }
            Builtin::Map | Builtin::Filter | Builtin::Any | Builtin::All => {
                let t = arg(self, cx, 0, None);
                let Some(elem) = self.list_elem(cx, span, &name, t) else {
                    arg(self, cx, 1, Some(TypeId::ERROR));
                    return TypeId::ERROR;
                };
                let f = self.fn_arg(cx, &mut arg, 1, &[elem]);
                let ret = self.fn_ret(cx, values[1], f, &[elem]);
                match b {
                    Builtin::Map => self.types.list(ret),
                    Builtin::Filter => {
                        self.bool_ret(cx, values[1], ret);
                        self.types.peel(t)
                    }
                    _ => {
                        self.bool_ret(cx, values[1], ret);
                        TypeId::BOOL
                    }
                }
            }
            Builtin::Fold => {
                let t = arg(self, cx, 0, None);
                let elem = self.list_elem(cx, span, &name, t).unwrap_or(TypeId::ERROR);
                let context = match context {
                    Expected::Check(Some(ty)) => Expected::Check(Some(self.unrefined(ty))),
                    Expected::Check(None) | Expected::Hint(_) => context,
                };
                let init =
                    values[1].map_or(TypeId::ERROR, |e| self.expr_in_context(cx, e, context));
                let init = self.unrefined(init);
                let f = self.fn_arg(cx, &mut arg, 2, &[init, elem]);
                let ret = self.fn_ret(cx, values[2], f, &[init, elem]);
                if !self.types.fits(ret, init) {
                    let span = values[2].map_or(span, |v| v.syntax().span());
                    self.mismatch(cx.file, span, init, ret);
                }
                init
            }
            Builtin::Flatten => {
                let t = arg(self, cx, 0, None);
                let inner = self.list_elem(cx, span, &name, t);
                match inner.map(|i| self.shape(i)) {
                    Some(Shape::List(e)) => self.types.list(e),
                    Some(Shape::Error) | None => TypeId::ERROR,
                    Some(_) => {
                        self.builtin_mismatch(cx, span, &name, t, "a list of lists");
                        TypeId::ERROR
                    }
                }
            }
            Builtin::SortBy => {
                let t = arg(self, cx, 0, None);
                let Some(elem) = self.list_elem(cx, span, &name, t) else {
                    arg(self, cx, 1, Some(TypeId::ERROR));
                    return TypeId::ERROR;
                };
                let f = self.fn_arg(cx, &mut arg, 1, &[elem]);
                let key = self.fn_ret(cx, values[1], f, &[elem]);
                if !self.types.is_ordered(key) {
                    let ty = self.types.show_plain(key);
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0401",
                            span,
                            format!("{name} needs keys that are ordered, found `{ty}`"),
                        ),
                    );
                }
                self.types.list(elem)
            }
            Builtin::Sort | Builtin::Unique | Builtin::Reverse | Builtin::ToSet => {
                let t = arg(self, cx, 0, None);
                let Some(elem) = self.list_elem(cx, span, &name, t) else {
                    return TypeId::ERROR;
                };
                let (ok, what) = match b {
                    Builtin::Sort => (self.types.is_ordered(elem), "ordered"),
                    Builtin::Unique | Builtin::ToSet => (self.types.is_key(elem), "a key type"),
                    _ => (true, ""),
                };
                if !ok {
                    let ty = self.types.show_plain(elem);
                    self.error(
                        cx.file,
                        Diagnostic::error(
                            "E0401",
                            span,
                            format!("{name} needs elements that are {what}, found `{ty}`"),
                        ),
                    );
                }
                if b == Builtin::ToSet {
                    self.types.set(elem)
                } else {
                    self.types.list(elem)
                }
            }
            Builtin::Range => {
                arg(self, cx, 0, Some(TypeId::INT));
                arg(self, cx, 1, Some(TypeId::INT));
                self.types.list(TypeId::INT)
            }
            Builtin::First | Builtin::Last => {
                let t = arg(self, cx, 0, None);
                match self.list_elem(cx, span, &name, t) {
                    Some(elem) => self.types.option(elem),
                    None => TypeId::ERROR,
                }
            }
            Builtin::Get => {
                let t = arg(self, cx, 0, None);
                match self.shape(t) {
                    Shape::List(e) => {
                        arg(self, cx, 1, Some(TypeId::INT));
                        self.types.option(e)
                    }
                    Shape::Map(k, v) => {
                        arg(self, cx, 1, Some(k));
                        self.types.option(v)
                    }
                    Shape::Error => {
                        arg(self, cx, 1, Some(TypeId::ERROR));
                        TypeId::ERROR
                    }
                    _ => {
                        arg(self, cx, 1, Some(TypeId::ERROR));
                        self.builtin_mismatch(cx, span, &name, t, "a list or a map");
                        TypeId::ERROR
                    }
                }
            }
            Builtin::ToList => {
                let t = arg(self, cx, 0, None);
                match self.shape(t) {
                    Shape::Set(e) => self.types.list(e),
                    Shape::Error => TypeId::ERROR,
                    _ => {
                        self.builtin_mismatch(cx, span, &name, t, "a set");
                        TypeId::ERROR
                    }
                }
            }
            Builtin::Keys
            | Builtin::Values
            | Builtin::HasKey
            | Builtin::MapValues
            | Builtin::FilterMap
            | Builtin::Union => {
                let t = arg(self, cx, 0, None);
                let (k, v) = match self.shape(t) {
                    Shape::Map(k, v) => (k, v),
                    Shape::Error => (TypeId::ERROR, TypeId::ERROR),
                    _ => {
                        self.builtin_mismatch(cx, span, &name, t, "a map");
                        (TypeId::ERROR, TypeId::ERROR)
                    }
                };
                match b {
                    Builtin::Keys => self.types.list(k),
                    Builtin::Values => self.types.list(v),
                    Builtin::HasKey => {
                        arg(self, cx, 1, Some(k));
                        TypeId::BOOL
                    }
                    Builtin::Union => {
                        let map = self.unrefined(t);
                        arg(self, cx, 1, Some(map));
                        map
                    }
                    _ => {
                        let f = self.fn_arg(cx, &mut arg, 1, &[k, v]);
                        let ret = self.fn_ret(cx, values[1], f, &[k, v]);
                        if b == Builtin::FilterMap {
                            self.bool_ret(cx, values[1], ret);
                            self.types.peel(t)
                        } else {
                            self.types.map(k, ret)
                        }
                    }
                }
            }
            Builtin::Min | Builtin::Max => {
                let t = arg(self, cx, 0, None);
                let peeled = self.types.peel(t);
                if !matches!(peeled, TypeId::INT | TypeId::FLOAT | TypeId::ERROR) {
                    self.builtin_mismatch(cx, span, &name, t, "an `Int` or a `Float`");
                    arg(self, cx, 1, Some(TypeId::ERROR));
                    return TypeId::ERROR;
                }
                arg(self, cx, 1, Some(peeled));
                peeled
            }
            Builtin::Abs => {
                arg(self, cx, 0, Some(TypeId::INT));
                TypeId::INT
            }
            Builtin::ParseJson | Builtin::ParseToml => {
                arg(self, cx, 0, s);
                self.parse_result(cx, b, expected, span)
            }
            Builtin::FromData => {
                arg(self, cx, 0, Some(TypeId::DATA));
                self.parse_result(cx, b, expected, span)
            }
            Builtin::EncodeUtf8 => {
                arg(self, cx, 0, s);
                TypeId::BYTES
            }
            Builtin::DecodeUtf8 => {
                arg(self, cx, 0, Some(TypeId::BYTES));
                self.specialize_sum(
                    self.types.result_sum,
                    &[TypeId::STR, TypeId::STR],
                    &[],
                    cx.file,
                    span,
                    false,
                )
            }
            Builtin::ToJson => {
                arg(self, cx, 0, Some(TypeId::DATA));
                TypeId::STR
            }
        }
    }

    /// Types a call of `parseJson`, `parseToml` or `fromData`, whose
    /// expected type fixes the type the document or the data is checked
    /// against, and returns its `Result`.
    fn parse_result(
        &mut self,
        cx: &mut Cx,
        b: Builtin,
        expected: Option<TypeId>,
        span: Span,
    ) -> TypeId {
        let name = format!("`{}`", b.name());
        let (argument, input) = match b {
            Builtin::FromData => ("data", "data"),
            _ => ("text", "a document"),
        };
        if expected.is_some_and(|e| self.types.has_error(e)) {
            return TypeId::ERROR;
        }
        let parts = expected
            .and_then(|e| self.types.result_parts(self.types.resolve(e)))
            .filter(|(_, error)| self.types.fits(TypeId::STR, *error));
        let Some((parsed, _)) = parts else {
            let found = expected.map_or_else(String::new, |e| {
                format!(", found `{}`", self.types.show_plain(e))
            });
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0430",
                    span,
                    format!("{name} gives a `Result<T, Str>`, and nothing says what `T` is{found}"),
                )
                .with_help(format!(
                    "annotate it, for example `let issue: Result<Issue, Str> = {}({argument})`",
                    b.name()
                )),
            );
            return TypeId::ERROR;
        };
        if self.types.has_code(parsed) {
            let ty = self.types.show(parsed);
            self.error(
                cx.file,
                Diagnostic::error("E0412", span, format!("{name} cannot give a `{ty}`")).with_help(
                    format!("the type of {input} holds no function, part or capability"),
                ),
            );
            return TypeId::ERROR;
        }
        if self.types.has_param(parsed) {
            let ty = self.types.show_plain(parsed);
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0430",
                    span,
                    format!("{name} cannot give a `{ty}` that holds a type parameter"),
                )
                .with_help(format!(
                    "{input} is checked against a type that is known where it is read"
                )),
            );
            return TypeId::ERROR;
        }
        if let Some(field) = self.held(parsed) {
            let name = self.types.show_plain(parsed);
            self.read(cx, span, field, ReadKind::Construction(name));
            return TypeId::ERROR;
        }
        if let Some(owner) = cx.owner {
            self.depend_on_type_defaults(owner, &[parsed], cx.file, span);
        }
        self.specialize_sum(
            self.types.result_sum,
            &[parsed, TypeId::STR],
            &[],
            cx.file,
            span,
            false,
        )
    }

    fn builtin_mismatch(&mut self, cx: &Cx, span: Span, name: &str, found: TypeId, what: &str) {
        if self.types.has_error(found) {
            return;
        }
        let ty = self.types.show_plain(found);
        self.error(
            cx.file,
            Diagnostic::error("E0401", span, format!("{name} needs {what}, found `{ty}`")),
        );
    }

    /// Returns the element type of a list argument.
    fn list_elem(&mut self, cx: &Cx, span: Span, name: &str, ty: TypeId) -> Option<TypeId> {
        match self.shape(ty) {
            Shape::List(e) => Some(e),
            Shape::Error => Some(TypeId::ERROR),
            _ => {
                self.builtin_mismatch(cx, span, name, ty, "a list");
                None
            }
        }
    }

    /// Checks a function argument against a function type with the given
    /// parameters and an unknown return type.
    fn fn_arg(
        &mut self,
        cx: &mut Cx,
        arg: &mut impl FnMut(&mut Self, &mut Cx, usize, Option<TypeId>) -> TypeId,
        i: usize,
        params: &[TypeId],
    ) -> TypeId {
        let expected = self.types.intern(Type::Fn(params.to_vec(), TypeId::ERROR));
        arg(self, cx, i, Some(expected))
    }

    /// Returns the return type of a function argument, after checking that
    /// it takes the given parameters.
    fn fn_ret(&mut self, cx: &Cx, value: Option<Expr<'p>>, f: TypeId, params: &[TypeId]) -> TypeId {
        let f = match value {
            Some(v) => self
                .units
                .get(cx.unit.index())
                .and_then(|u| u.facts.get(v.syntax().index()))
                .and_then(|fact| match fact {
                    super::model::Fact::Expr(e) => Some(e.ty),
                    _ => None,
                })
                .unwrap_or(f),
            None => f,
        };
        match self.types.get(self.types.peel(f)).clone() {
            Type::Fn(found, ret)
                if found.len() == params.len()
                    && found
                        .iter()
                        .zip(params)
                        .all(|(a, b)| self.types.fits(*b, *a)) =>
            {
                ret
            }
            Type::Error => TypeId::ERROR,
            _ => {
                let params: Vec<String> =
                    params.iter().map(|p| self.types.show_plain(*p)).collect();
                let found = self.types.show_plain(f);
                let span = value.map_or(Span { start: 0, end: 0 }, |v| v.syntax().span());
                self.error(
                    cx.file,
                    Diagnostic::error(
                        "E0401",
                        span,
                        format!(
                            "expected a function `Fn({}) -> ...`, found `{found}`",
                            params.join(", ")
                        ),
                    ),
                );
                TypeId::ERROR
            }
        }
    }

    fn bool_ret(&mut self, cx: &Cx, value: Option<Expr<'p>>, ret: TypeId) {
        if !self.types.fits(ret, TypeId::BOOL) {
            let span = value.map_or(Span { start: 0, end: 0 }, |v| v.syntax().span());
            let found = self.types.show_plain(ret);
            self.error(
                cx.file,
                Diagnostic::error(
                    "E0401",
                    span,
                    format!("expected a function returning `Bool`, found one returning `{found}`"),
                ),
            );
        }
    }
}
