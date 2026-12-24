//! Evaluating `match` expressions.

use super::env::{Env, Slot, bind};
use super::expr::Cx;
use super::val::Val;
use super::{Eval, R, grow};
use crate::ast::{self, Expr, LiteralKind, MatchArm, Pattern, UnaryOp};
use crate::check::model::{Fact, PatternFact, UnitId};
use crate::check::types::TypeId;
use crate::lexer::parse_int;
use crate::span::SourceSpan;

/// Whether a value matches a pattern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Matched {
    Yes,
    No,
    /// The pattern tests an unknown value.
    Unknown,
}

impl From<bool> for Matched {
    fn from(matched: bool) -> Self {
        if matched { Matched::Yes } else { Matched::No }
    }
}

impl<'c> Eval<'c> {
    pub(crate) fn match_expr(
        &mut self,
        cx: &Cx<'_>,
        m: ast::MatchExpr<'c>,
        at: SourceSpan,
    ) -> R<Val> {
        let Some(scrutinee) = m.scrutinee() else {
            return Err(self.bug(cx.file, at.span, "a `match` has no scrutinee"));
        };
        let value = self.expr(cx, scrutinee)?;
        let ty = match self.fact(cx.unit, scrutinee.syntax().index()) {
            Fact::Expr(fact) => fact.ty,
            _ => TypeId::ERROR,
        };
        for (i, arm) in m.arms().enumerate() {
            let Some(pattern) = arm.pattern() else {
                continue;
            };
            let mut env = cx.env.clone();
            match self.matches(cx.unit, pattern, &value, ty, &mut env) {
                Matched::Yes => {}
                Matched::No => continue,
                Matched::Unknown => {
                    return self.left_out(cx.unit, m.arms().skip(i).map(MatchArm::syntax));
                }
            }
            let inner = cx.with_env(env);
            if let Some(guard) = arm.guard() {
                match self.truth(&inner, guard)? {
                    Some(true) => {}
                    Some(false) => continue,
                    None => {
                        return self.left_out(cx.unit, m.arms().skip(i).map(MatchArm::syntax));
                    }
                }
            }
            return match arm.value() {
                Some(e) => self.expr(&inner, e),
                None => Err(self.bug(cx.file, at.span, "an arm has no value")),
            };
        }
        Err(self.bug(cx.file, at.span, "no arm of an exhaustive `match` matched"))
    }

    /// Returns whether `value` matches `pattern`, binding its names in
    /// `env` when it does. The value has the type `ty`. A name matches every
    /// value but `none`. So every pattern tests an unknown value, except for
    /// `_` and for a name when no value of the type is `none`.
    pub(super) fn matches(
        &self,
        unit: UnitId,
        pattern: Pattern<'c>,
        value: &Val,
        ty: TypeId,
        env: &mut Env,
    ) -> Matched {
        grow(|| {
            let fact = self.fact(unit, pattern.syntax().index());
            match pattern {
                Pattern::Wildcard(_) => Matched::Yes,
                Pattern::Or(or) => {
                    for alternative in or.alternatives() {
                        let mut inner = env.clone();
                        match self.matches(unit, alternative, value, ty, &mut inner) {
                            Matched::Yes => {
                                *env = inner;
                                return Matched::Yes;
                            }
                            Matched::No => {}
                            Matched::Unknown => return Matched::Unknown,
                        }
                    }
                    Matched::No
                }
                _ if matches!(value, Val::Unknown) => match fact {
                    Fact::Pattern(PatternFact::Binder(id)) if self.c.types.excludes_none(ty) => {
                        *env = bind(env, *id, Slot::Ready(Val::Unknown));
                        Matched::Yes
                    }
                    _ => Matched::Unknown,
                },
                Pattern::Literal(literal) => literal
                    .expr()
                    .is_some_and(|e| literal_matches(e, value))
                    .into(),
                Pattern::Name(_) => match fact {
                    Fact::Pattern(PatternFact::Binder(id)) => {
                        if value.is_none() {
                            return Matched::No;
                        }
                        *env = bind(env, *id, Slot::Ready(value.clone()));
                        Matched::Yes
                    }
                    Fact::Pattern(PatternFact::Variant { variant, .. }) => {
                        variant_fields(value, *variant).is_some().into()
                    }
                    _ => Matched::No,
                },
                Pattern::Variant(pattern) => {
                    let Fact::Pattern(PatternFact::Variant {
                        variant,
                        fields,
                        sum,
                    }) = fact
                    else {
                        return Matched::No;
                    };
                    let Some(payload) = variant_fields(value, *variant) else {
                        return Matched::No;
                    };
                    let mut matched = Matched::Yes;
                    for (field_pattern, (index, local)) in pattern.fields().zip(fields) {
                        let Some(field) = payload.get(*index) else {
                            return Matched::No;
                        };
                        match (local, field_pattern.pattern()) {
                            (Some(id), _) => *env = bind(env, *id, Slot::Ready(field.clone())),
                            (None, Some(nested)) => {
                                let ty = self
                                    .c
                                    .types
                                    .sum(*sum)
                                    .variants
                                    .get(*variant)
                                    .and_then(|v| v.fields.as_ref()?.get(*index))
                                    .map_or(TypeId::ERROR, |f| f.ty);
                                match self.matches(unit, nested, field, ty, env) {
                                    Matched::Yes => {}
                                    Matched::No => return Matched::No,
                                    Matched::Unknown => matched = Matched::Unknown,
                                }
                            }
                            (None, None) => {}
                        }
                    }
                    matched
                }
            }
        })
    }
}

/// Returns the payload of `value` when it is the variant with index
/// `variant`.
pub(super) fn variant_fields(value: &Val, variant: usize) -> Option<&[Val]> {
    match value {
        Val::Tag(_, _, index) if *index as usize == variant => Some(&[]),
        Val::Variant(v) if v.index as usize == variant => Some(&v.fields),
        _ => None,
    }
}

fn literal_matches(e: Expr<'_>, value: &Val) -> bool {
    match e {
        Expr::Literal(literal) => {
            let text = literal.token().map_or("", |t| t.text());
            match literal.kind() {
                Some(LiteralKind::None) => value.is_none(),
                Some(LiteralKind::True) => matches!(value, Val::Bool(true)),
                Some(LiteralKind::False) => matches!(value, Val::Bool(false)),
                Some(LiteralKind::Int) => {
                    matches!((value, parse_int(text)), (Val::Int(v), Some(p)) if *v == p)
                }
                _ => false,
            }
        }
        Expr::Unary(unary) if unary.op() == Some(UnaryOp::Neg) => match unary.operand() {
            Some(Expr::Literal(literal)) => {
                let text = literal.token().map_or("", |t| t.text());
                let negated = parse_int(text).and_then(i64::checked_neg);
                matches!((value, negated), (Val::Int(v), Some(p)) if *v == p)
            }
            _ => false,
        },
        Expr::Str(string) => match (value, string.value()) {
            (Val::Str(v), Some(text)) => **v == *text,
            _ => false,
        },
        _ => false,
    }
}
