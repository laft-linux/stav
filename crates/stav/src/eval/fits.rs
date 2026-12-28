//! Whether a value a host passes fits the type it is passed for.

use std::collections::{BTreeMap, BTreeSet};

use super::input::{Failure, Input, kind};
use super::{Eval, grow};
use crate::check::types::{Type, TypeId};
use crate::span::SourceSpan;
use crate::value::{AttrPath, Value};

/// Checks storage and, for record fields, the supplied names before a scan.
type StorageCheck<'a> = dyn FnMut(u32, usize, usize, Option<(TypeId, usize)>) -> super::R<()> + 'a;

struct Storage<'a, 'b> {
    input: Input,
    callback: Option<&'a mut StorageCheck<'b>>,
}

impl Storage<'_, '_> {
    fn check(
        &mut self,
        depth: u32,
        slots: usize,
        bytes: usize,
        fields: Option<(TypeId, usize)>,
    ) -> Result<(), Failure> {
        if let Some(check) = &mut self.callback {
            check(depth, slots, bytes, fields).map_err(Failure::Stopped)?;
        }
        Ok(())
    }

    fn set(
        &mut self,
        eval: &Eval<'_>,
        len: usize,
        depth: u32,
        at: SourceSpan,
    ) -> Result<(), Failure> {
        if self.callback.is_some() {
            // Conversion scans all supplied elements but stores only distinct ones.
            eval.check_collection(len, depth, at)
                .map_err(Failure::Stopped)?;
            self.check(depth, usize::from(len != 0), 0, None)?;
        }
        Ok(())
    }
}

/// How many names are compared one by one. An index of so few takes longer to
/// build than all comparisons take.
const FEW: usize = 16;

/// The supplied values of a struct or a variant, by name.
pub(super) enum Supplied<'a, 'b> {
    /// The values as they were supplied.
    Few(&'b [(String, Value)]),
    /// An index with all declared names.
    Many(BTreeMap<&'a str, Option<&'b Value>>),
}

impl<'b> Supplied<'_, 'b> {
    /// Returns the first value supplied for `name`.
    pub(super) fn get(&self, name: &str) -> Option<&'b Value> {
        match self {
            Self::Few(given) => {
                let found = given.iter().find(|(key, _)| key == name);
                found.map(|(_, value)| value)
            }
            Self::Many(by_name) => by_name.get(name).copied().flatten(),
        }
    }
}

impl Eval<'_> {
    /// Returns whether `value` fits `ty`, reporting the first place it does
    /// not.
    ///
    /// This is the check a call makes of an argument before it converts it,
    /// so it charges no step, no byte and no collection element. It reports
    /// the path inside the value where the two differ, empty for the value
    /// itself. A value that nests deeper than the depth limit does not fit.
    pub(crate) fn fits(
        &self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
        input: Input,
    ) -> Result<(), Failure> {
        self.fits_at(
            ty,
            value,
            &mut Vec::new(),
            at,
            0,
            &mut Storage {
                callback: None,
                input,
            },
        )
    }

    /// Checks the minimum conversion cost before visiting a collection's children.
    pub(crate) fn fits_with_storage(
        &self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
        check: &mut StorageCheck<'_>,
    ) -> Result<(), Failure> {
        self.fits_at(
            ty,
            value,
            &mut Vec::new(),
            at,
            0,
            &mut Storage {
                input: Input::Host,
                callback: Some(check),
            },
        )
    }

    fn fits_at<'v>(
        &'v self,
        ty: TypeId,
        value: &'v Value,
        path: &mut Vec<Step<'v>>,
        at: SourceSpan,
        depth: u32,
        storage: &mut Storage<'_, '_>,
    ) -> Result<(), Failure> {
        if depth > self.depth {
            return Err(self.too_deep(at));
        }
        grow(|| {
            let types = &self.c.types;
            match (types.get(types.peel(ty)).clone(), value) {
                (Type::Option(_), Value::None) => Ok(()),
                (Type::Option(inner), _) => self.fits_at(inner, value, path, at, depth, storage),
                (Type::Bool, Value::Bool(_))
                | (Type::Int, Value::Int(_))
                | (Type::Str, Value::Str(_)) => Ok(()),
                (Type::Bytes, Value::Bytes(bytes)) => storage.check(depth, 0, bytes.len(), None),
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
                                        types.show(f)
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
                (Type::Symbol(_), Value::Str(_) | Value::Symbol { .. })
                    if self.symbol_is_unknown() =>
                {
                    Ok(())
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
                    storage.check(depth + 1, items.len(), 0, None)?;
                    self.fits_items(inner, items, path, at, depth, storage)
                }
                (Type::Set(inner), Value::Set(items) | Value::List(items)) => {
                    storage.set(self, items.len(), depth + 1, at)?;
                    self.fits_items(inner, items, path, at, depth, storage)
                }
                (Type::Map(key, inner), Value::Map(entries)) => {
                    storage.check(depth + 1, entries.len(), 0, None)?;
                    let mut seen = BTreeSet::new();
                    for (i, (name, item)) in entries.iter().enumerate() {
                        self.loop_check(i, at).map_err(Failure::Stopped)?;
                        if let Type::Sum(s) = types.get(types.peel(key)) {
                            let sum = types.sum(*s);
                            match sum.variant(name) {
                                Some((_, variant)) if variant.fields.is_none() => {}
                                _ => {
                                    return Err(misfit(
                                        path,
                                        format!(
                                            "the key `{name}` is no variant of `{}`",
                                            sum.name.show()
                                        ),
                                    ));
                                }
                            }
                        }
                        if !seen.insert(name.as_str()) {
                            return Err(misfit(path, "a key appears twice"));
                        }
                        path.push(Step::Name(name));
                        let result = self.fits_at(inner, item, path, at, depth + 1, storage);
                        path.pop();
                        result?;
                    }
                    Ok(())
                }
                (Type::Struct(s), Value::Struct { fields, .. } | Value::Map(fields)) => {
                    let def = types.structure(s);
                    storage.check(depth + 1, def.fields.len(), 0, Some((ty, fields.len())))?;
                    let by_name = self.index_input_fields(
                        def.fields.iter().filter_map(|f| storage.input.key(f)),
                        fields,
                        &def.name,
                        path,
                        at,
                        |key| def.fields.iter().any(|f| f.hidden && f.name == key),
                    )?;
                    for (i, field) in def.fields.iter().enumerate() {
                        self.loop_check(i, at).map_err(Failure::Stopped)?;
                        let optional =
                            field.default.is_some() || types.unwrap_option(field.ty).is_some();
                        let Some(key) = storage.input.key(field) else {
                            if optional {
                                continue;
                            }
                            return Err(misfit(
                                path,
                                format!(
                                    "the hidden field `{}` of `{}` has no default",
                                    field.name,
                                    def.name.show()
                                ),
                            ));
                        };
                        path.push(Step::Name(key));
                        let result = match by_name.get(key) {
                            Some(item) => {
                                self.fits_at(field.ty, item, path, at, depth + 1, storage)
                            }
                            None if optional => Ok(()),
                            None => Err(misfit(path, format!("the field `{key}` is missing"))),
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
                            format!(
                                "`{name}` is no variant without fields of `{}`",
                                sum.name.show()
                            ),
                        )),
                    }
                }
                (Type::Sum(s), Value::Variant { name, fields, .. }) => {
                    let sum = types.sum(s);
                    let Some((_, variant)) = sum.variant(name) else {
                        return Err(misfit(
                            path,
                            format!("`{name}` is no variant of `{}`", sum.name.show()),
                        ));
                    };
                    match (&variant.fields, fields) {
                        (None, None) => Ok(()),
                        (None, Some(_)) => Err(misfit(path, format!("`{name}` has no fields"))),
                        (Some(_), None) => Err(misfit(path, format!("`{name}` needs its fields"))),
                        (Some(params), Some(given)) => {
                            storage.check(depth + 1, params.len(), 0, Some((ty, given.len())))?;
                            path.push(Step::Name(name));
                            let by_name = self.index_input_fields(
                                params.iter().map(|p| p.name.as_str()),
                                given,
                                name,
                                path,
                                at,
                                |_| false,
                            )?;
                            for (i, param) in params.iter().enumerate() {
                                self.loop_check(i, at).map_err(Failure::Stopped)?;
                                path.push(Step::Name(&param.name));
                                let result = match by_name.get(&param.name) {
                                    Some(item) => {
                                        self.fits_at(param.ty, item, path, at, depth + 1, storage)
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
                (Type::Data, _) => self.fits_data(value, path, at, depth, false, storage),
                _ => Err(misfit(
                    path,
                    format!("expected `{}`, found {}", types.show_plain(ty), kind(value)),
                )),
            }
        })
    }

    /// Indexes the first supplied value for each declared name.
    /// Reports the first unknown field at its enclosing path, or cancellation.
    /// An unknown name for which `hidden` holds is reported as a hidden field
    /// that cannot be supplied.
    pub(super) fn index_input_fields<'a, 'b>(
        &self,
        names: impl Iterator<Item = &'a str> + Clone,
        given: &'b [(String, Value)],
        owner: &str,
        path: &[Step<'_>],
        at: SourceSpan,
        hidden: impl Fn(&str) -> bool,
    ) -> Result<Supplied<'a, 'b>, Failure> {
        if given.len() <= FEW && names.clone().nth(FEW).is_none() {
            self.loop_check(0, at).map_err(Failure::Stopped)?;
            let known = |key: &str| names.clone().any(|name| name == key);
            if given.iter().all(|(key, _)| known(key)) {
                return Ok(Supplied::Few(given));
            }
        }
        let mut by_name = BTreeMap::new();
        for (i, name) in names.enumerate() {
            self.loop_check(i, at).map_err(Failure::Stopped)?;
            by_name.insert(name, None);
        }
        for (i, (key, item)) in given.iter().enumerate() {
            self.loop_check(i, at).map_err(Failure::Stopped)?;
            let Some(slot) = by_name.get_mut(key.as_str()) else {
                if hidden(key) {
                    return Err(misfit(
                        path,
                        format!("`{key}` of `{owner}` is hidden and cannot be supplied"),
                    ));
                }
                return Err(misfit(path, format!("`{owner}` has no field `{key}`")));
            };
            slot.get_or_insert(item);
        }
        Ok(Supplied::Many(by_name))
    }

    fn fits_items<'v>(
        &'v self,
        ty: TypeId,
        items: &'v [Value],
        path: &mut Vec<Step<'v>>,
        at: SourceSpan,
        depth: u32,
        storage: &mut Storage<'_, '_>,
    ) -> Result<(), Failure> {
        for (index, item) in items.iter().enumerate() {
            self.loop_check(index, at).map_err(Failure::Stopped)?;
            path.push(Step::Index(index));
            let result = self.fits_at(ty, item, path, at, depth + 1, storage);
            path.pop();
            result?;
        }
        Ok(())
    }

    /// Checks a host `Data` value, preserving the path to the first mismatch.
    fn fits_data<'v>(
        &'v self,
        value: &'v Value,
        path: &mut Vec<Step<'v>>,
        at: SourceSpan,
        depth: u32,
        in_set: bool,
        storage: &mut Storage<'_, '_>,
    ) -> Result<(), Failure> {
        if depth > self.depth {
            return Err(self.too_deep(at));
        }
        grow(|| match value {
            Value::Float(f) if !f.is_finite() => Err(misfit(path, "a float is not finite")),
            Value::Bytes(_) if in_set => Err(misfit(path, Self::BYTES_IN_SET)),
            Value::Bytes(bytes) => storage.check(depth, 0, bytes.len(), None),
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
                let set = matches!(value, Value::Set(_));
                if set {
                    storage.set(self, items.len(), depth + 1, at)?;
                } else {
                    storage.check(depth + 1, items.len(), 0, None)?;
                }
                let in_set = in_set || set;
                for (index, item) in items.iter().enumerate() {
                    self.loop_check(index, at).map_err(Failure::Stopped)?;
                    path.push(Step::Index(index));
                    let result = self.fits_data(item, path, at, depth + 1, in_set, storage);
                    path.pop();
                    result?;
                }
                Ok(())
            }
            Value::Map(entries)
            | Value::Struct {
                fields: entries, ..
            } => self.fits_entries(entries, path, at, depth, in_set, storage),
            Value::Variant {
                name,
                fields: Some(fields),
                ..
            } => {
                // Conversion wraps the payload map in a single-entry variant map.
                storage.check(depth + 1, 1, 0, None)?;
                let payload_depth = depth + u32::from(storage.callback.is_some());
                path.push(Step::Name(name));
                let result = self.fits_entries(fields, path, at, payload_depth, in_set, storage);
                path.pop();
                result
            }
        })
    }

    fn fits_entries<'v>(
        &'v self,
        entries: &'v [(String, Value)],
        path: &mut Vec<Step<'v>>,
        at: SourceSpan,
        depth: u32,
        in_set: bool,
        storage: &mut Storage<'_, '_>,
    ) -> Result<(), Failure> {
        storage.check(depth + 1, entries.len(), 0, None)?;
        let mut seen = BTreeSet::new();
        for (i, (name, item)) in entries.iter().enumerate() {
            self.loop_check(i, at).map_err(Failure::Stopped)?;
            if !seen.insert(name.as_str()) {
                return Err(misfit(path, "a key appears twice"));
            }
            path.push(Step::Name(name));
            let result = self.fits_data(item, path, at, depth + 1, in_set, storage);
            path.pop();
            result?;
        }
        Ok(())
    }
}

/// A step from a value to a part of it, which only an error writes out.
#[derive(Clone, Copy)]
pub(super) enum Step<'a> {
    Name(&'a str),
    Index(usize),
}

impl Step<'_> {
    fn text(&self) -> String {
        match self {
            Self::Name(name) => (*name).to_owned(),
            Self::Index(index) => index.to_string(),
        }
    }
}

/// Returns a misfit at `path`, or of the whole value when the path is empty.
fn misfit(path: &[Step<'_>], reason: impl Into<String>) -> Failure {
    let reason = reason.into();
    if path.is_empty() {
        Failure::Mismatch(reason)
    } else {
        Failure::Mismatch(format!(
            "at `{}`, {reason}",
            AttrPath::new(path.iter().map(Step::text))
        ))
    }
}
