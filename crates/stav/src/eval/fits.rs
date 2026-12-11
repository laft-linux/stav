//! Whether a value a host passes fits the type it is passed for.

use std::collections::BTreeSet;

use super::input::{Failure, kind};
use super::{Eval, grow};
use crate::check::types::{Type, TypeId};
use crate::span::SourceSpan;
use crate::value::{AttrPath, Value};

impl Eval<'_> {
    /// Returns whether `value` fits `ty`, reporting the first place it does
    /// not.
    ///
    /// This is the check a call makes of an argument before it converts it,
    /// so it charges no step, no byte and no collection element. It reports
    /// the path inside the value where the two differ, empty for the value
    /// itself. A value that nests deeper than the depth limit does not fit.
    pub(crate) fn fits(&self, ty: TypeId, value: &Value, at: SourceSpan) -> Result<(), Failure> {
        let mut path = Vec::new();
        self.fits_at(ty, value, &mut path, at, 0)
    }

    fn fits_at(
        &self,
        ty: TypeId,
        value: &Value,
        path: &mut Vec<String>,
        at: SourceSpan,
        depth: u32,
    ) -> Result<(), Failure> {
        if depth > self.depth {
            return Err(self.too_deep(at));
        }
        grow(|| {
            let types = &self.c.types;
            match (types.get(types.peel(ty)).clone(), value) {
                (Type::Option(_), Value::None) => Ok(()),
                (Type::Option(inner), _) => self.fits_at(inner, value, path, at, depth),
                (Type::Bool, Value::Bool(_))
                | (Type::Int, Value::Int(_))
                | (Type::Str, Value::Str(_)) => Ok(()),
                (Type::FnName(f), Value::Str(address)) => {
                    match crate::check::address::find_function(
                        &self.c.program,
                        &self.c.globals,
                        address,
                    ) {
                        Err(crate::check::address::AddressError::NotFound) => {
                            Err(misfit(path, format!("`{address}` names no function")))
                        }
                        Err(crate::check::address::AddressError::Ambiguous) => {
                            Err(misfit(path, format!("`{address}` names two functions")))
                        }
                        Ok(g) => {
                            let crate::check::decls::GlobalKind::Fn(sig) =
                                &self.c.globals[g.index()].kind
                            else {
                                return Err(misfit(path, format!("`{address}` names no function")));
                            };
                            if crate::check::address::fn_sig_matches(&self.c.types, sig, f) {
                                Ok(())
                            } else {
                                Err(misfit(
                                    path,
                                    format!(
                                        "`{address}` is `{}`, not `{}`",
                                        crate::check::address::fn_sig_text(&self.c.types, sig),
                                        types.render(f)
                                    ),
                                ))
                            }
                        }
                    }
                }
                (Type::Float, Value::Float(f)) if !f.is_finite() => {
                    Err(misfit(path, "a float is not finite"))
                }
                (Type::Float, Value::Float(_)) => Ok(()),
                (Type::Path, Value::Path { root, rel }) => {
                    let joined = root.join(rel);
                    if self.path_input(&joined).is_some() {
                        Ok(())
                    } else {
                        Err(misfit(
                            path,
                            format!("`{}` is not inside an import root", joined.display()),
                        ))
                    }
                }
                (Type::Symbol(s), Value::Str(text) | Value::Symbol { text, .. }) => {
                    let Some(def) = self.c.symbols.get(s.index()) else {
                        return Err(misfit(path, "the symbol type is unknown"));
                    };
                    if def.complete && !def.values.contains(text) {
                        return Err(misfit(
                            path,
                            format!(
                                "`{text}` is not a valid `{}`: it is not one of its values",
                                def.name
                            ),
                        ));
                    }
                    match (def.parse)(text) {
                        Ok(_) => Ok(()),
                        Err(reason) => Err(misfit(
                            path,
                            format!("`{text}` is not a valid `{}`: {reason}", def.name),
                        )),
                    }
                }
                (Type::Ref(_), Value::Str(_) | Value::Ref(_)) => Ok(()),
                (Type::List(inner), Value::List(items)) => {
                    self.fits_items(inner, items, path, at, depth)
                }
                (Type::Set(inner), Value::Set(items) | Value::List(items)) => {
                    self.fits_items(inner, items, path, at, depth)
                }
                (Type::Map(key, inner), Value::Map(entries)) => {
                    let mut seen = BTreeSet::new();
                    for (name, item) in entries {
                        if let Type::Sum(s) = types.get(types.peel(key)) {
                            let sum = types.sum(*s);
                            match sum.variant(name) {
                                Some((_, variant)) if variant.fields.is_none() => {}
                                _ => {
                                    return Err(misfit(
                                        path,
                                        format!("the key `{name}` is no variant of `{}`", sum.name),
                                    ));
                                }
                            }
                        }
                        if !seen.insert(name.as_str()) {
                            return Err(misfit(path, "a key appears twice"));
                        }
                        path.push(name.clone());
                        let result = self.fits_at(inner, item, path, at, depth + 1);
                        path.pop();
                        result?;
                    }
                    Ok(())
                }
                (Type::Struct(s), Value::Struct { fields, .. } | Value::Map(fields)) => {
                    let def = types.structure(s);
                    if let Some((extra, _)) =
                        fields.iter().find(|(name, _)| def.field(name).is_none())
                    {
                        return Err(misfit(
                            path,
                            format!("`{}` has no field `{extra}`", def.name),
                        ));
                    }
                    for field in &def.fields {
                        path.push(field.name.clone());
                        let result = match fields.iter().find(|(name, _)| *name == field.name) {
                            Some((_, item)) => self.fits_at(field.ty, item, path, at, depth + 1),
                            None if field.default.is_some()
                                || types.unwrap_option(field.ty).is_some() =>
                            {
                                Ok(())
                            }
                            None => Err(misfit(
                                path,
                                format!("the field `{}` is missing", field.name),
                            )),
                        };
                        path.pop();
                        result?;
                    }
                    Ok(())
                }
                (Type::Sum(s), Value::Str(name)) => {
                    let sum = types.sum(s);
                    match sum.variant(name) {
                        Some((_, variant)) if variant.fields.is_none() => Ok(()),
                        _ => Err(misfit(
                            path,
                            format!("`{name}` is no variant without fields of `{}`", sum.name),
                        )),
                    }
                }
                (Type::Sum(s), Value::Variant { name, fields, .. }) => {
                    let sum = types.sum(s);
                    let Some((_, variant)) = sum.variant(name) else {
                        return Err(misfit(
                            path,
                            format!("`{name}` is no variant of `{}`", sum.name),
                        ));
                    };
                    match (&variant.fields, fields) {
                        (None, None) => Ok(()),
                        (None, Some(_)) => Err(misfit(path, format!("`{name}` has no fields"))),
                        (Some(_), None) => Err(misfit(path, format!("`{name}` needs its fields"))),
                        (Some(params), Some(given)) => {
                            path.push(name.clone());
                            if let Some((extra, _)) = given
                                .iter()
                                .find(|(key, _)| !params.iter().any(|param| param.name == *key))
                            {
                                return Err(misfit(
                                    path,
                                    format!("`{name}` has no field `{extra}`"),
                                ));
                            }
                            for param in params {
                                path.push(param.name.clone());
                                let result = match given.iter().find(|(key, _)| *key == param.name)
                                {
                                    Some((_, item)) => {
                                        self.fits_at(param.ty, item, path, at, depth + 1)
                                    }
                                    None => Err(misfit(
                                        path,
                                        format!(
                                            "the field `{}` of `{name}` is missing",
                                            param.name
                                        ),
                                    )),
                                };
                                path.pop();
                                result?;
                            }
                            path.pop();
                            Ok(())
                        }
                    }
                }
                (Type::Data, _) => self.fits_data(value, path, at, depth),
                _ => Err(misfit(
                    path,
                    format!(
                        "expected `{}`, found {}",
                        types.render_plain(ty),
                        kind(value)
                    ),
                )),
            }
        })
    }

    fn fits_items(
        &self,
        ty: TypeId,
        items: &[Value],
        path: &mut Vec<String>,
        at: SourceSpan,
        depth: u32,
    ) -> Result<(), Failure> {
        for (index, item) in items.iter().enumerate() {
            path.push(index.to_string());
            let result = self.fits_at(ty, item, path, at, depth + 1);
            path.pop();
            result?;
        }
        Ok(())
    }

    /// Returns whether `value` fits `Data`, which every value but a
    /// non-finite float does, wherever it stands.
    fn fits_data(
        &self,
        value: &Value,
        path: &mut Vec<String>,
        at: SourceSpan,
        depth: u32,
    ) -> Result<(), Failure> {
        if depth > self.depth {
            return Err(self.too_deep(at));
        }
        grow(|| match value {
            Value::Float(f) if !f.is_finite() => Err(misfit(path, "a float is not finite")),
            Value::None
            | Value::Bool(_)
            | Value::Int(_)
            | Value::Float(_)
            | Value::Str(_)
            | Value::Path { .. }
            | Value::Symbol { .. }
            | Value::Ref(_)
            | Value::Variant { fields: None, .. } => Ok(()),
            Value::List(items) | Value::Set(items) => {
                for (index, item) in items.iter().enumerate() {
                    path.push(index.to_string());
                    let result = self.fits_data(item, path, at, depth + 1);
                    path.pop();
                    result?;
                }
                Ok(())
            }
            Value::Map(entries)
            | Value::Struct {
                fields: entries, ..
            } => self.fits_entries(entries, path, at, depth),
            Value::Variant {
                name,
                fields: Some(fields),
                ..
            } => {
                path.push(name.clone());
                let result = self.fits_entries(fields, path, at, depth);
                path.pop();
                result
            }
        })
    }

    fn fits_entries(
        &self,
        entries: &[(String, Value)],
        path: &mut Vec<String>,
        at: SourceSpan,
        depth: u32,
    ) -> Result<(), Failure> {
        let mut seen = BTreeSet::new();
        for (name, item) in entries {
            if !seen.insert(name.as_str()) {
                return Err(misfit(path, "a key appears twice"));
            }
            path.push(name.clone());
            let result = self.fits_data(item, path, at, depth + 1);
            path.pop();
            result?;
        }
        Ok(())
    }
}

/// Returns a misfit at `path`, or of the whole value when the path is empty.
fn misfit(path: &[String], reason: impl Into<String>) -> Failure {
    let reason = reason.into();
    if path.is_empty() {
        Failure::Mismatch(reason)
    } else {
        Failure::Mismatch(format!(
            "at `{}`, {reason}",
            AttrPath::new(path.iter().cloned())
        ))
    }
}
