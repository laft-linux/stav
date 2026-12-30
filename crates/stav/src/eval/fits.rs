//! Whether a value a host passes fits the type it is passed for.

use std::collections::{BTreeMap, BTreeSet};

use super::input::{Failure, Input, kind};
use super::{Eval, R, Stop, grow};
use crate::check::SUGGESTIONS;
use crate::check::suggest::did_you_mean;
use crate::check::types::{Type, TypeId};
use crate::span::{SourceSpan, Span};
use crate::value::{AttrPath, Value};

/// Checks storage and, for record fields, the supplied names before a scan.
type StorageCheck<'a> = dyn FnMut(u32, usize, usize, Option<(TypeId, usize)>) -> super::R<()> + 'a;

/// A place in a value that does not fit its type.
#[derive(Debug, Clone)]
pub(crate) struct Misfit {
    pub(crate) code: &'static str,
    /// The path of the place, empty for the value itself.
    pub(crate) path: Vec<String>,
    /// Whether this is about the key of the entry at the path.
    pub(crate) key: bool,
    /// The place in the document, or that of the check without one.
    pub(crate) span: Span,
    pub(crate) reason: String,
    pub(crate) help: Option<String>,
}

impl Misfit {
    /// Returns the reason with the path in front of it.
    pub(crate) fn text(&self) -> String {
        let path = &self.path[..self.path.len() - usize::from(self.key)];
        match path {
            [] => self.reason.clone(),
            _ => format!(
                "at `{}`, {}",
                AttrPath::new(path.iter().cloned()),
                self.reason
            ),
        }
    }
}

/// Why the check of a value ends early.
enum Unfit {
    Misfit(Box<Misfit>),
    Stopped(Stop),
}

impl From<Stop> for Unfit {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
    }
}

impl From<Unfit> for Failure {
    fn from(unfit: Unfit) -> Self {
        match unfit {
            Unfit::Misfit(misfit) => Self::Mismatch(misfit.text()),
            Unfit::Stopped(stop) => Self::Stopped(stop),
        }
    }
}

type Fits = Result<(), Unfit>;

struct Storage<'a, 'b, 'n> {
    /// The part of the input that is checked.
    input: Input<'n>,
    callback: Option<&'a mut StorageCheck<'b>>,
    /// The misfits found so far, when the check does not end at the first.
    found: Option<Vec<Misfit>>,
    /// The bytes that the misfits found so far take.
    bytes: u64,
}

impl Storage<'_, '_, '_> {
    /// Reports `misfit`, which ends the check unless all are asked for.
    fn report(&mut self, eval: &Eval<'_>, mut misfit: Misfit, at: SourceSpan) -> Fits {
        if !misfit.key {
            misfit.span = self.input.at(at).span;
        }
        let Some(found) = &mut self.found else {
            return Err(Unfit::Misfit(Box::new(misfit)));
        };
        let help = misfit.help.as_ref().map_or(0, String::len);
        let path = misfit.path.iter().map(String::len).sum::<usize>();
        let text = path + misfit.reason.len() + help;
        self.bytes = self.bytes.saturating_add(MISFIT + text as u64);
        found.push(misfit);
        eval.check_cancelled(at)?;
        eval.check_budget(0, self.bytes, at).map_err(Unfit::Stopped)
    }

    /// Reports the unknown `key`, which is the entry at `index`.
    fn wrong_key<'c>(
        &mut self,
        eval: &Eval<'_>,
        path: &[Step<'_>],
        (index, key): (usize, &str),
        reason: String,
        candidates: impl Iterator<Item = &'c str>,
        at: SourceSpan,
    ) -> Fits {
        let mut wrong = misfit("E0302", path, reason);
        wrong.path.push(key.to_owned());
        wrong.key = true;
        wrong.span = self.input.key_at(index, at).span;
        wrong.help = self.suggest(key, candidates);
        self.report(eval, wrong, at)
    }

    /// Returns a help line with the candidates close to `name`, unless the
    /// check has found so many misfits that comparing names takes too long.
    fn suggest<'c>(&self, name: &str, candidates: impl Iterator<Item = &'c str>) -> Option<String> {
        let found = self.found.as_ref().map_or(0, Vec::len);
        (found < SUGGESTIONS).then(|| did_you_mean(name, candidates))?
    }

    /// Reports a value that does not fit for `reason`.
    fn misfit(
        &mut self,
        eval: &Eval<'_>,
        path: &[Step<'_>],
        reason: impl Into<String>,
        at: SourceSpan,
    ) -> Fits {
        self.report(eval, misfit("E0401", path, reason), at)
    }

    fn check(
        &mut self,
        depth: u32,
        slots: usize,
        bytes: usize,
        fields: Option<(TypeId, usize)>,
    ) -> Fits {
        if let Some(check) = &mut self.callback {
            check(depth, slots, bytes, fields).map_err(Unfit::Stopped)?;
        }
        Ok(())
    }

    fn set(&mut self, eval: &Eval<'_>, len: usize, depth: u32, at: SourceSpan) -> Fits {
        if self.callback.is_some() {
            // Conversion scans all supplied elements but stores only distinct ones.
            eval.check_collection(len, depth, at)
                .map_err(Unfit::Stopped)?;
            self.check(depth, usize::from(len != 0), 0, None)?;
        }
        Ok(())
    }
}

/// What a misfit counts beside the texts it holds, as a part of the output does.
const MISFIT: u64 = 256;

/// How many names are compared one by one. An index of so few takes longer to
/// build than all comparisons take.
const FEW: usize = 16;

/// The supplied values of a struct or a variant, by name.
pub(super) enum Supplied<'a, 'b> {
    /// The values as they were supplied.
    Few(&'b [(String, Value)]),
    /// An index with all declared names.
    Many(BTreeMap<&'a str, Option<(usize, &'b Value)>>),
}

impl<'b> Supplied<'_, 'b> {
    /// Returns the first value supplied for `name`, with its index.
    pub(super) fn get(&self, name: &str) -> Option<(usize, &'b Value)> {
        match self {
            Self::Few(given) => {
                let index = given.iter().position(|(key, _)| key == name)?;
                Some((index, &given[index].1))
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
        input: Input<'static>,
    ) -> Result<(), Failure> {
        let mut storage = Storage {
            callback: None,
            input,
            found: None,
            bytes: 0,
        };
        self.fits_at(ty, value, &mut Vec::new(), at, 0, &mut storage)
            .map_err(Failure::from)
    }

    /// Returns the places in a value of a document that do not fit `ty`, which
    /// are at most one unless `all` are asked for.
    pub(crate) fn misfits(
        &self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
        input: Input<'_>,
        all: bool,
    ) -> R<Vec<Misfit>> {
        let mut storage = Storage {
            callback: None,
            input,
            found: all.then(Vec::new),
            bytes: 0,
        };
        match self.fits_at(ty, value, &mut Vec::new(), at, 0, &mut storage) {
            Ok(()) => Ok(storage.found.unwrap_or_default()),
            Err(Unfit::Misfit(misfit)) => Ok(vec![*misfit]),
            Err(Unfit::Stopped(stop)) => Err(stop),
        }
    }

    /// Checks the minimum conversion cost before visiting a collection's children.
    pub(crate) fn fits_with_storage(
        &self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
        check: &mut StorageCheck<'_>,
    ) -> Result<(), Failure> {
        let mut storage = Storage {
            input: Input::Host,
            callback: Some(check),
            found: None,
            bytes: 0,
        };
        self.fits_at(ty, value, &mut Vec::new(), at, 0, &mut storage)
            .map_err(Failure::from)
    }

    fn fits_at<'v>(
        &'v self,
        ty: TypeId,
        value: &'v Value,
        path: &mut Vec<Step<'v>>,
        at: SourceSpan,
        depth: u32,
        storage: &mut Storage<'_, '_, '_>,
    ) -> Fits {
        if depth > self.depth {
            return Err(Unfit::Stopped(self.depth_stop(at)));
        }
        // A date or a time is refused by itself.
        if storage.input.is_time() {
            return Ok(());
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
                            let reason = format!("`{address}` names no function");
                            storage.report(self, misfit("E0302", path, reason), at)
                        }
                        Err(crate::check::address::AddressError::Ambiguous) => {
                            let reason = format!("`{address}` names two functions");
                            storage.report(self, misfit("E0302", path, reason), at)
                        }
                        Ok(g) => {
                            let crate::check::decls::GlobalKind::Fn(sig) =
                                &self.c.globals[g.index()].kind
                            else {
                                let reason = format!("`{address}` names no function");
                                return storage.report(self, misfit("E0302", path, reason), at);
                            };
                            if crate::check::address::fn_sig_matches(&self.c.types, sig, f) {
                                Ok(())
                            } else {
                                storage.misfit(
                                    self,
                                    path,
                                    format!(
                                        "`{address}` is `{}`, not `{}`",
                                        crate::check::address::fn_sig_text(&self.c.types, sig),
                                        types.show(f)
                                    ),
                                    at,
                                )
                            }
                        }
                    }
                }
                (Type::Float, Value::Float(f)) if !f.is_finite() => {
                    storage.misfit(self, path, "a float is not finite", at)
                }
                (Type::Float, Value::Float(_)) => Ok(()),
                (Type::Path, Value::Path { root, rel }) => {
                    let joined = root.join(rel);
                    if self.path_input(&joined).is_some() {
                        Ok(())
                    } else {
                        storage.misfit(
                            self,
                            path,
                            format!("`{}` is not inside an import root", joined.display()),
                            at,
                        )
                    }
                }
                (Type::Symbol(_), Value::Str(_) | Value::Symbol { .. })
                    if self.symbol_is_unknown() =>
                {
                    Ok(())
                }
                (Type::Symbol(s), Value::Str(text) | Value::Symbol { text, .. }) => {
                    let Some(def) = self.c.symbols.get(s.index()) else {
                        return storage.misfit(self, path, "the symbol type is unknown", at);
                    };
                    if def.complete && !def.values.contains(text) {
                        let reason = format!(
                            "`{text}` is not a valid `{}`: it is not one of its values",
                            def.name
                        );
                        let mut found = misfit("E0613", path, reason);
                        found.help = storage.suggest(text, def.values.iter().map(String::as_str));
                        return storage.report(self, found, at);
                    }
                    match (def.parse)(text) {
                        Ok(_) => Ok(()),
                        Err(reason) => {
                            let reason =
                                format!("`{text}` is not a valid `{}`: {reason}", def.name);
                            storage.report(self, misfit("E0613", path, reason), at)
                        }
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
                        self.loop_check(i, at).map_err(Unfit::Stopped)?;
                        if let Type::Sum(s) = types.get(types.peel(key)) {
                            let sum = types.sum(*s);
                            match sum.variant(name) {
                                Some((_, variant)) if variant.fields.is_none() => {}
                                _ => {
                                    let reason = format!(
                                        "the key `{name}` is no variant of `{}`",
                                        sum.name.show()
                                    );
                                    let variants = sum.variants.iter().map(|v| v.name.as_str());
                                    storage.wrong_key(
                                        self,
                                        path,
                                        (i, name),
                                        reason,
                                        variants,
                                        at,
                                    )?;
                                    continue;
                                }
                            }
                        }
                        if !seen.insert(name.as_str()) {
                            return storage.misfit(self, path, "a key appears twice", at);
                        }
                        path.push(Step::Name(name));
                        let outer = storage.input;
                        storage.input = outer.entry(i);
                        let result = self.fits_at(inner, item, path, at, depth + 1, storage);
                        storage.input = outer;
                        path.pop();
                        result?;
                    }
                    Ok(())
                }
                (Type::Struct(s), Value::Struct { fields, .. } | Value::Map(fields)) => {
                    let def = types.structure(s);
                    storage.check(depth + 1, def.fields.len(), 0, Some((ty, fields.len())))?;
                    let input = storage.input;
                    let owner: &str = &def.name;
                    let names = def.fields.iter().filter_map(move |f| input.key(f));
                    let by_name =
                        self.index_input_fields(names.clone(), fields, at, |i, key| {
                            let reason = match def.fields.iter().any(|f| f.hidden && f.name == key)
                            {
                                true => {
                                    format!("`{key}` of `{owner}` is hidden and cannot be supplied")
                                }
                                false => format!("`{owner}` has no field `{key}`"),
                            };
                            storage.wrong_key(self, path, (i, key), reason, names.clone(), at)
                        })?;
                    for (i, field) in def.fields.iter().enumerate() {
                        self.loop_check(i, at).map_err(Unfit::Stopped)?;
                        let optional =
                            field.default.is_some() || types.unwrap_option(field.ty).is_some();
                        let Some(key) = storage.input.key(field) else {
                            if optional {
                                continue;
                            }
                            let reason = format!(
                                "the hidden field `{}` of `{}` has no default",
                                field.name,
                                def.name.show()
                            );
                            storage.report(self, misfit("E0801", path, reason), at)?;
                            continue;
                        };
                        path.push(Step::Name(key));
                        let result = match by_name.get(key) {
                            given if field.opaque && (given.is_some() || !optional) => {
                                storage.input = given.map_or(input, |(i, _)| input.entry(i));
                                let reason =
                                    format!("the field `{key}` of `{owner}` is left opaque");
                                let result =
                                    storage.report(self, misfit("E0619", path, reason), at);
                                storage.input = input;
                                result
                            }
                            Some((i, item)) => {
                                storage.input = input.entry(i);
                                let result =
                                    self.fits_at(field.ty, item, path, at, depth + 1, storage);
                                storage.input = input;
                                result
                            }
                            None if optional => Ok(()),
                            None => {
                                let reason = format!("the field `{key}` is missing");
                                storage.report(self, misfit("E0801", path, reason), at)
                            }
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
                        found => {
                            let reason = format!(
                                "`{name}` is no variant without fields of `{}`",
                                sum.name.show()
                            );
                            let code = if found.is_some() { "E0401" } else { "E0302" };
                            let mut wrong = misfit(code, path, reason);
                            wrong.help = storage.suggest(
                                name,
                                sum.variants
                                    .iter()
                                    .filter(|v| v.fields.is_none())
                                    .map(|v| v.name.as_str()),
                            );
                            storage.report(self, wrong, at)
                        }
                    }
                }
                (Type::Sum(s), Value::Map(entries))
                    if !matches!(storage.input, Input::Host) && entries.len() == 1 =>
                {
                    let name = &entries[0].0;
                    let sum = types.sum(s);
                    match sum.variant(name) {
                        None => {
                            let reason = format!("`{name}` is no variant of `{}`", sum.name.show());
                            let variants = sum.variants.iter().map(|v| v.name.as_str());
                            storage.wrong_key(self, path, (0, name), reason, variants, at)
                        }
                        Some((_, variant))
                            if variant.fields.is_some() && storage.input.entry(0).is_time() =>
                        {
                            Ok(())
                        }
                        Some((_, variant)) => {
                            let needs = match variant.fields {
                                None => "has no fields",
                                Some(_) => "needs its fields",
                            };
                            storage.misfit(self, path, format!("`{name}` {needs}"), at)
                        }
                    }
                }
                (Type::Sum(s), Value::Variant { name, fields, .. }) => {
                    let sum = types.sum(s);
                    let Some((_, variant)) = sum.variant(name) else {
                        let reason = format!("`{name}` is no variant of `{}`", sum.name.show());
                        return storage.report(self, misfit("E0302", path, reason), at);
                    };
                    match (&variant.fields, fields) {
                        (None, None) => Ok(()),
                        (None, Some(_)) => {
                            storage.misfit(self, path, format!("`{name}` has no fields"), at)
                        }
                        (Some(_), None) => {
                            storage.misfit(self, path, format!("`{name}` needs its fields"), at)
                        }
                        (Some(params), Some(given)) => {
                            storage.check(depth + 1, params.len(), 0, Some((ty, given.len())))?;
                            path.push(Step::Name(name));
                            let outer = storage.input;
                            let input = outer.entry(0);
                            storage.input = input;
                            let names = params.iter().map(|p| p.name.as_str());
                            let by_name =
                                self.index_input_fields(names.clone(), given, at, |i, key| {
                                    let reason = format!("`{name}` has no field `{key}`");
                                    let names = names.clone();
                                    storage.wrong_key(self, path, (i, key), reason, names, at)
                                })?;
                            for (i, param) in params.iter().enumerate() {
                                self.loop_check(i, at).map_err(Unfit::Stopped)?;
                                path.push(Step::Name(&param.name));
                                let result = match by_name.get(&param.name) {
                                    Some((i, item)) => {
                                        storage.input = input.entry(i);
                                        let result = self.fits_at(
                                            param.ty,
                                            item,
                                            path,
                                            at,
                                            depth + 1,
                                            storage,
                                        );
                                        storage.input = input;
                                        result
                                    }
                                    None => {
                                        let reason = format!(
                                            "the field `{}` of `{name}` is missing",
                                            param.name
                                        );
                                        storage.report(self, misfit("E0801", path, reason), at)
                                    }
                                };
                                path.pop();
                                result?;
                            }
                            storage.input = outer;
                            path.pop();
                            Ok(())
                        }
                    }
                }
                (Type::Data, _) => self.fits_data(value, path, at, depth, false, storage),
                _ => {
                    let reason =
                        format!("expected `{}`, found {}", types.show_plain(ty), kind(value));
                    storage.misfit(self, path, reason, at)
                }
            }
        })
    }

    /// Indexes the first supplied value for each declared name, and gives each
    /// unknown name to `unknown`, which decides whether that ends the check.
    pub(super) fn index_input_fields<'a, 'b, E: From<Stop>>(
        &self,
        names: impl Iterator<Item = &'a str> + Clone,
        given: &'b [(String, Value)],
        at: SourceSpan,
        mut unknown: impl FnMut(usize, &str) -> Result<(), E>,
    ) -> Result<Supplied<'a, 'b>, E> {
        if given.len() <= FEW && names.clone().nth(FEW).is_none() {
            self.loop_check(0, at)?;
            let known = |key: &str| names.clone().any(|name| name == key);
            if given.iter().all(|(key, _)| known(key)) {
                return Ok(Supplied::Few(given));
            }
        }
        let mut by_name = BTreeMap::new();
        for (i, name) in names.enumerate() {
            self.loop_check(i, at)?;
            by_name.insert(name, None);
        }
        for (i, (key, item)) in given.iter().enumerate() {
            self.loop_check(i, at)?;
            match by_name.get_mut(key.as_str()) {
                Some(slot) => {
                    slot.get_or_insert((i, item));
                }
                None => unknown(i, key)?,
            }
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
        storage: &mut Storage<'_, '_, '_>,
    ) -> Fits {
        for (index, item) in items.iter().enumerate() {
            self.loop_check(index, at).map_err(Unfit::Stopped)?;
            path.push(Step::Index(index));
            let outer = storage.input;
            storage.input = outer.item(index);
            let result = self.fits_at(ty, item, path, at, depth + 1, storage);
            storage.input = outer;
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
        storage: &mut Storage<'_, '_, '_>,
    ) -> Fits {
        if depth > self.depth {
            return Err(Unfit::Stopped(self.depth_stop(at)));
        }
        grow(|| match value {
            Value::Float(f) if !f.is_finite() => {
                storage.misfit(self, path, "a float is not finite", at)
            }
            Value::Bytes(_) if in_set => storage.misfit(self, path, Self::BYTES_IN_SET, at),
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
                    self.loop_check(index, at).map_err(Unfit::Stopped)?;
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
        storage: &mut Storage<'_, '_, '_>,
    ) -> Fits {
        storage.check(depth + 1, entries.len(), 0, None)?;
        let mut seen = BTreeSet::new();
        for (i, (name, item)) in entries.iter().enumerate() {
            self.loop_check(i, at).map_err(Unfit::Stopped)?;
            if !seen.insert(name.as_str()) {
                return storage.misfit(self, path, "a key appears twice", at);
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
    pub(super) fn text(&self) -> String {
        match self {
            Self::Name(name) => (*name).to_owned(),
            Self::Index(index) => index.to_string(),
        }
    }
}

/// Returns the misfit of the value at `path`.
fn misfit(code: &'static str, path: &[Step<'_>], reason: impl Into<String>) -> Misfit {
    Misfit {
        code,
        path: path.iter().map(Step::text).collect(),
        key: false,
        span: Span { start: 0, end: 0 },
        reason: reason.into(),
        help: None,
    }
}
