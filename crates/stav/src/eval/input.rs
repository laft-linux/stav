//! Values of host module declarations supplied for one evaluation.

use std::collections::{BTreeMap, btree_map::Entry};
use std::path::Component;
use std::rc::Rc;

use super::call::Field;
use super::val::{Key, PathVal, Val};
use super::{Eval, R, grow};
use crate::check::types::{FieldDef, GlobalId, Type, TypeId};
use crate::check::{FileId, decls};
use crate::diagnostic::{Diagnostic, FileDiagnostic};
use crate::host_fn::HostValue;
use crate::span::{SourceSpan, Span};
use crate::value::Value;

/// How an external value identifies struct fields.
#[derive(Clone, Copy)]
pub(crate) enum Input {
    /// Host values use source names, including hidden fields.
    Host,
    /// JSON and TOML objects use visible output keys.
    Document,
}

impl Input {
    /// Returns the key accepted for this field, if it can be supplied.
    pub(super) fn key(self, field: &FieldDef) -> Option<&str> {
        match self {
            Self::Host => Some(&field.name),
            Self::Document => field.output_key(),
        }
    }
}

/// The values of host module declarations for one evaluation.
///
/// A top-level `let` of a host module that has a type annotation is an
/// input of the program. The program is checked once against the
/// annotation, and every evaluation may supply a different value for it.
/// Where an evaluation supplies none, the value written in the module is
/// used. The values are inputs of the evaluation exactly like the source
/// files, so the same files and the same values always give the same
/// result.
///
/// A value is given in the shape of the annotated type. A struct may leave
/// out a field that has a default or an `Option` type, which then takes
/// its default or `none` exactly as in a struct literal. A struct value
/// names its fields as they are written in the source, also a field that
/// declares `as "Key"` or `hidden`. Values for a host
/// module that the program does not import are ignored, so one set of
/// values serves every program of a host. A value for a path that is no
/// host module, or for a name that is no annotated `let` of an imported
/// host module, is `E0614`.
///
/// # Examples
///
/// ```
/// use stav::{Host, HostModule, HostValues, ImportRoot, Limits, MemoryLoader, RootSpec, Value};
///
/// let main = "import \"build/target\" as target\n\
///             struct Root { triple: Str }\n\
///             triple = \"#{target.arch}-linux\"\n";
/// let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", main));
/// host.host_modules.push(HostModule {
///     path: "build/target".to_owned(),
///     source: "let arch: Str = \"x86_64\"\n".to_owned(),
/// });
/// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
/// let checked = stav::check(&host, &root)?;
/// for arch in ["aarch64", "riscv64"] {
///     let values = HostValues::new().with("build/target", "arch", Value::Str(arch.to_owned()));
///     let evaluated = checked.eval_with(&Limits::default(), &values)?;
///     assert_eq!(evaluated.to_canonical_json().unwrap(), format!(r#"{{"triple":"{arch}-linux"}}"#));
/// }
/// # Ok::<(), stav::Diagnostics>(())
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostValues {
    values: BTreeMap<(String, String), std::sync::Arc<Value>>,
}

impl Drop for HostValues {
    fn drop(&mut self) {
        for (_, value) in std::mem::take(&mut self.values) {
            drop_shared(value);
        }
    }
}

/// Drops a value shared with a host, without recursing through the native
/// stack when this is the last owner.
fn drop_shared(value: std::sync::Arc<Value>) {
    if let Ok(value) = std::sync::Arc::try_unwrap(value) {
        value.drop_deep();
    }
}

impl HostValues {
    /// Returns an empty set of values, which leaves every declaration at
    /// the value written in its module.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns these values with `value` for the `let` named `name` of the
    /// host module `module`, such as `build/target`.
    pub fn with(
        mut self,
        module: impl Into<String>,
        name: impl Into<String>,
        value: Value,
    ) -> Self {
        self.insert(module, name, value);
        self
    }

    /// Sets the value of the `let` named `name` of the host module
    /// `module`, in place of any value set before.
    pub fn insert(&mut self, module: impl Into<String>, name: impl Into<String>, value: Value) {
        let old = self
            .values
            .insert((module.into(), name.into()), std::sync::Arc::new(value));
        if let Some(old) = old {
            drop_shared(old);
        }
    }
}

impl Eval<'_> {
    /// Finds the declaration of every supplied value, and reports the
    /// values that name no annotated `let` of a host module.
    pub(crate) fn host_inputs(
        &mut self,
        values: &HostValues,
    ) -> BTreeMap<GlobalId, std::sync::Arc<Value>> {
        let mut found = BTreeMap::new();
        for ((module, name), value) in &values.values {
            let files = self.c.host_module_files(module);
            if files.is_empty() {
                if !self.c.program.host_modules.contains(module) {
                    self.input_error(
                        None,
                        Span { start: 0, end: 0 },
                        format!(
                            "a value is given for `{name}` of `{module}`, which is no host module"
                        ),
                    );
                }
                continue;
            }
            let declared = self.c.globals.iter().enumerate().find(|(_, g)| {
                g.name == *name
                    && files.contains(&g.file)
                    && matches!(&g.kind, decls::GlobalKind::Let(l) if l.annotation.is_some())
            });
            match declared {
                Some((i, _)) => {
                    found.insert(GlobalId::new(i), value.clone());
                }
                None => self.input_error(
                    files.first().copied(),
                    Span { start: 0, end: 0 },
                    format!(
                        "a value is given for `{name}`, which is no annotated `let` of `{module}`"
                    ),
                ),
            }
        }
        found
    }

    fn input_error(&mut self, file: Option<FileId>, span: Span, message: String) {
        self.errors.push(FileDiagnostic {
            file,
            diagnostic: Diagnostic::error("E0614", span, message)
                .with_help("give values only for top-level `let` declarations of host modules that have a type"),
        });
    }

    /// Converts the value supplied for the top-level `let` `g` to its
    /// annotated type and checks its refinements.
    pub(crate) fn host_input(&mut self, g: GlobalId, value: &Value) -> R<Val> {
        let global = &self.c.globals[g.index()];
        let at = SourceSpan {
            file: global.file,
            span: global.span,
        };
        let name = global.name.clone();
        let Some(ty) = self.c.let_annotation(g) else {
            return Err(self.bug(at.file, at.span, "a host input has no annotation"));
        };
        let converted = match self.convert(ty, value, at, 0, Input::Host) {
            Ok(v) => v,
            Err(Mismatch(detail)) => {
                let shown = self.c.types.render_plain(ty);
                return Err(self.fail(
                    at,
                    "E0614",
                    format!("the value given for `{name}` is not a `{shown}`: {detail}"),
                ));
            }
            Err(Stopped(stop)) => return Err(stop),
        };
        self.refine(ty, &converted, at)?;
        Ok(converted)
    }

    /// Returns the failure of a value that nests deeper than the depth
    /// limit.
    pub(super) fn too_deep(&self, at: SourceSpan) -> Failure {
        Stopped(
            self.fail(
                at,
                "E0617",
                format!("a value nests more than {} levels deep", self.depth),
            )
            .with_help("make the value shallower, or raise the depth limit"),
        )
    }

    pub(crate) fn convert(
        &mut self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
        depth: u32,
        input: Input,
    ) -> Result<Val, Failure> {
        if depth > self.depth {
            return Err(self.too_deep(at));
        }
        grow(|| {
            let types = &self.c.types;
            let shown = || types.render_plain(ty);
            let wrong = |what: &str| Mismatch(format!("expected `{}`, found {what}", shown()));
            let found = kind(value);
            let val = match (types.get(ty).clone(), value) {
                (Type::Refined(base, _), _) => return self.convert(base, value, at, depth, input),
                (Type::Option(_), Value::None) => Val::None,
                (Type::Option(inner), _) => return self.convert(inner, value, at, depth, input),
                (Type::Bool, Value::Bool(b)) => Val::Bool(*b),
                (Type::Int, Value::Int(i)) => Val::Int(*i),
                (Type::Float, Value::Float(f)) if f.is_finite() => Val::Float(*f),
                (Type::Bytes, Value::Bytes(bytes)) => self.new_bytes(bytes, at).map_err(Stopped)?,
                (Type::Str, Value::Str(s)) => self.new_str(s.clone(), at).map_err(Stopped)?,
                (Type::FnName(f), Value::Str(address)) => {
                    match crate::check::address::find_function(
                        &self.c.program,
                        &self.c.globals,
                        address,
                    ) {
                        Err(crate::check::address::AddressError::NotFound) => {
                            return Err(Mismatch(format!("`{address}` names no function")));
                        }
                        Err(crate::check::address::AddressError::Ambiguous) => {
                            return Err(Mismatch(format!("`{address}` names two functions")));
                        }
                        Ok(g) => {
                            let crate::check::decls::GlobalKind::Fn(sig) =
                                &self.c.globals[g.index()].kind
                            else {
                                return Err(Mismatch(format!("`{address}` names no function")));
                            };
                            if !crate::check::address::fn_sig_matches(&self.c.types, sig, f) {
                                return Err(Mismatch(format!(
                                    "`{address}` is `{}`, not `{}`",
                                    crate::check::address::fn_sig_text(&self.c.types, sig),
                                    types.render(f)
                                )));
                            }
                            let canonical = self
                                .c
                                .address_of(g)
                                .ok_or_else(|| Mismatch(format!("`{address}` has no address")))?;
                            self.new_fn_name(canonical, at).map_err(Stopped)?
                        }
                    }
                }
                (Type::Path, Value::Path { root, rel }) => {
                    let joined = root.join(rel);
                    self.path_input(&joined).ok_or_else(|| {
                        Mismatch(format!(
                            "`{}` is not inside an import root",
                            joined.display()
                        ))
                    })?
                }
                (Type::Symbol(s), Value::Str(text) | Value::Symbol { text, .. }) => {
                    self.symbol(s, text, at).map_err(Stopped)?
                }
                (Type::Ref(t), Value::Str(label) | Value::Ref(label)) => {
                    self.reference(t, label.clone(), at)
                }
                (Type::List(t), Value::List(items)) => {
                    let out = self.input_items(items, at, |eval, item| {
                        eval.convert(t, item, at, depth + 1, input)
                    })?;
                    self.new_list(out, at).map_err(Stopped)?
                }
                (Type::Set(t), Value::Set(items) | Value::List(items)) => {
                    self.input_set(items, at, |eval, item| {
                        eval.convert(t, item, at, depth + 1, input)
                    })?
                }
                (Type::Map(k, v), Value::Map(entries)) => {
                    let mut out = self.input_items(entries, at, |eval, (key, item)| {
                        Ok((
                            eval.input_key(k, key)?,
                            eval.convert(v, item, at, depth + 1, input)?,
                        ))
                    })?;
                    self.sort_by(&mut out, at, |a, b| a.0.order(&b.0))
                        .map_err(Stopped)?;
                    if out.windows(2).any(|w| w[0].0.equals(&w[1].0)) {
                        return Err(Mismatch("a key appears twice".to_owned()));
                    }
                    self.new_map(out, at).map_err(Stopped)?
                }
                (Type::Struct(s), Value::Struct { fields, .. } | Value::Map(fields)) => {
                    let def = types.structure(s);
                    let (values, set) = self.with_input_field_slots(
                        ty,
                        def.fields.len(),
                        fields.len(),
                        at,
                        |eval| {
                            let out = eval.input_fields(
                                &def.fields,
                                fields,
                                &def.name,
                                at,
                                |field| input.key(field),
                                |eval, field, given| match given {
                                    Some(item) => Ok(Field::Ready(eval.convert_field(
                                        field.ty,
                                        item,
                                        at,
                                        depth + 1,
                                        input,
                                    )?)),
                                    None if field.default.is_some()
                                        || types.unwrap_option(field.ty).is_some() =>
                                    {
                                        Ok(Field::Pending)
                                    }
                                    None => Err(Mismatch(format!(
                                        "the field `{}` is missing",
                                        field.name
                                    ))),
                                },
                            )?;
                            eval.complete_fields(s, out, at).map_err(Stopped)
                        },
                    )?;
                    self.new_struct_set(s, values, set, at).map_err(Stopped)?
                }
                (Type::Sum(s), Value::Str(name)) => {
                    let sum = self.c.types.sum(s);
                    match sum.variant(name) {
                        Some((index, v)) if v.fields.is_none() => {
                            self.new_variant(s, index, None, at).map_err(Stopped)?
                        }
                        _ => {
                            return Err(Mismatch(format!(
                                "`{name}` is no variant without fields of `{}`",
                                sum.name
                            )));
                        }
                    }
                }
                (Type::Sum(s), Value::Variant { name, fields, .. }) => {
                    let sum = types.sum(s);
                    let Some((index, variant)) = sum.variant(name) else {
                        return Err(Mismatch(format!(
                            "`{name}` is no variant of `{}`",
                            sum.name
                        )));
                    };
                    let payload = match (&variant.fields, fields) {
                        (None, None) => None,
                        (Some(params), Some(given)) => {
                            let out = self.with_input_field_slots(
                                ty,
                                params.len(),
                                given.len(),
                                at,
                                |eval| {
                                    eval.input_fields(
                                        params,
                                        given,
                                        name,
                                        at,
                                        |param| Some(&param.name),
                                        |eval, param, item| {
                                            let item = item.ok_or_else(|| {
                                                Mismatch(format!(
                                                    "the field `{}` of `{name}` is missing",
                                                    param.name
                                                ))
                                            })?;
                                            eval.convert_field(param.ty, item, at, depth + 1, input)
                                        },
                                    )
                                },
                            )?;
                            Some(out)
                        }
                        (None, Some(_)) => return Err(Mismatch(format!("`{name}` has no fields"))),
                        (Some(_), None) => {
                            return Err(Mismatch(format!("`{name}` needs its fields")));
                        }
                    };
                    self.new_variant(s, index, payload, at).map_err(Stopped)?
                }
                (Type::Data, _) => self.data(value, at, depth, false)?,
                _ => return Err(wrong(found)),
            };
            Ok(val)
        })
    }

    /// Checks a supplied document field's refinements as the enclosing value is built.
    fn convert_field(
        &mut self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
        depth: u32,
        input: Input,
    ) -> Result<Val, Failure> {
        let field = self.convert(ty, value, at, depth, input)?;
        if matches!(input, Input::Document) {
            self.refine(ty, &field, at).map_err(Stopped)?;
        }
        Ok(field)
    }

    /// Checks the minimum collection cost before reserving storage.
    fn input_slot_cost(&self, len: usize, at: SourceSpan) -> Result<(u64, u64), Failure> {
        self.check_cancelled(at).map_err(Stopped)?;
        self.check_collection(len, 1, at).map_err(Stopped)?;
        let slots = len as u64;
        let bytes = slots.saturating_mul(16);
        let steps = slots.saturating_add(bytes / 64);
        // The constructor checks element steps, then storage, then allocation steps.
        self.check_budget(slots, bytes, at).map_err(Stopped)?;
        self.check_budget(steps, 0, at).map_err(Stopped)?;
        Ok((steps, bytes))
    }

    /// Holds the parent's slot budget while converting its children. The
    /// constructor charges those slots when it builds the finished value.
    fn with_input_slots<T>(
        &mut self,
        len: usize,
        at: SourceSpan,
        build: impl FnOnce(&mut Self) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let (steps, bytes) = self.input_slot_cost(len, at)?;
        self.with_held_cost(steps, bytes, build)
    }

    fn with_held_cost<T>(
        &mut self,
        steps: u64,
        bytes: u64,
        build: impl FnOnce(&mut Self) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let bytes = bytes.min(self.value_budget());
        let steps = steps.min(self.limits.steps.saturating_sub(self.steps));
        self.bytes += bytes;
        self.steps += steps;
        let result = build(self);
        self.steps -= steps;
        self.bytes -= bytes;
        result
    }

    fn input_items<T, U>(
        &mut self,
        items: &[T],
        at: SourceSpan,
        mut convert: impl FnMut(&mut Self, &T) -> Result<U, Failure>,
    ) -> Result<Vec<U>, Failure> {
        self.with_input_slots(items.len(), at, |eval| {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                eval.loop_check(i, at).map_err(Stopped)?;
                out.push(convert(eval, item)?);
            }
            Ok(out)
        })
    }

    /// Declared slots cover the same number of supplied names. Bound the
    /// remaining scan for records that can carry bytes.
    fn with_input_field_slots<T>(
        &mut self,
        ty: TypeId,
        declared: usize,
        supplied: usize,
        at: SourceSpan,
        build: impl FnOnce(&mut Self) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        self.with_input_slots(declared, at, |eval| {
            let steps = eval
                .surplus_field_steps(ty, declared, supplied, at)
                .map_err(Stopped)?;
            eval.charge(steps, at).map_err(Stopped)?;
            build(eval)
        })
    }

    /// Checks the supplied field count and returns the name scans beyond the
    /// declared slots. Only explicitly byte-bearing types charge these scans.
    pub(super) fn surplus_field_steps(
        &self,
        ty: TypeId,
        declared: usize,
        supplied: usize,
        at: SourceSpan,
    ) -> R<u64> {
        if supplied > declared && self.may_hold_bytes(ty, false) {
            self.check_collection(supplied, 1, at)?;
            Ok((supplied - declared) as u64)
        } else {
            Ok(0)
        }
    }

    fn input_fields<T, U>(
        &mut self,
        declared: &[T],
        given: &[(String, Value)],
        owner: &str,
        at: SourceSpan,
        name: impl Fn(&T) -> Option<&str>,
        mut convert: impl FnMut(&mut Self, &T, Option<&Value>) -> Result<U, Failure>,
    ) -> Result<Vec<U>, Failure> {
        let by_name = self.index_input_fields(
            declared.iter().filter_map(&name),
            given,
            owner,
            &[],
            at,
            |_| false,
        )?;
        let mut out = Vec::with_capacity(declared.len());
        for (i, field) in declared.iter().enumerate() {
            self.loop_check(i, at).map_err(Stopped)?;
            out.push(convert(
                self,
                field,
                name(field).and_then(|key| by_name.get(key).copied().flatten()),
            )?);
        }
        Ok(out)
    }

    fn input_set(
        &mut self,
        items: &[Value],
        at: SourceSpan,
        mut convert: impl FnMut(&mut Self, &Value) -> Result<Val, Failure>,
    ) -> Result<Val, Failure> {
        self.reserve(items.len() as u64, at).map_err(Stopped)?;
        let mut unique = BTreeMap::new();
        for item in items {
            let value =
                self.with_input_slots(unique.len().max(1), at, |eval| convert(eval, item))?;
            let next = unique.len() + 1;
            if let Entry::Vacant(entry) = unique.entry(Key(value)) {
                self.input_slot_cost(next, at)?;
                entry.insert(());
            }
        }
        self.input_slot_cost(unique.len(), at)?;
        let items = unique.into_keys().map(|key| key.0).collect();
        self.new_set(items, at).map_err(Stopped)
    }

    /// Converts a value to the form a host function receives: the fields of
    /// a struct under the names Stav writes them, with every field, including
    /// the ones the output hides. The inverse of [`Eval::convert`] for the
    /// types a host function can take.
    pub(crate) fn host_view(
        &mut self,
        ty: TypeId,
        value: &Val,
        at: SourceSpan,
        depth: u32,
    ) -> Result<Value, Failure> {
        self.host_view_inner(ty, value, at, depth, self.charges_boundary_copies(ty))
    }

    fn host_view_inner(
        &mut self,
        ty: TypeId,
        value: &Val,
        at: SourceSpan,
        depth: u32,
        charge: bool,
    ) -> Result<Value, Failure> {
        if depth > self.depth {
            return Err(self.too_deep(at));
        }
        grow(|| {
            let types = &self.c.types;
            let ty = types.peel(ty);
            if let Type::Option(inner) = types.get(ty)
                && !matches!(value, Val::None)
            {
                return self.host_view_inner(*inner, value, at, depth, charge);
            }
            if charge && ty != TypeId::DATA {
                self.step(at).map_err(Stopped)?;
                self.allocate(16, at).map_err(Stopped)?;
            }
            let value = match (types.get(ty).clone(), value) {
                (Type::Option(_), Val::None) => Value::None,
                (Type::Bool, Val::Bool(b)) => Value::Bool(*b),
                (Type::Int, Val::Int(i)) => Value::Int(*i),
                (Type::Float, Val::Float(f)) => Value::Float(*f),
                (Type::Bytes, Val::Bytes(bytes)) => {
                    self.check_cancelled(at).map_err(Stopped)?;
                    self.allocate(bytes.len() as u64, at).map_err(Stopped)?;
                    Value::Bytes(bytes.to_vec())
                }
                (Type::Str, Val::Str(s)) => {
                    if charge {
                        self.allocate(s.len() as u64, at).map_err(Stopped)?;
                    }
                    Value::Str(s.to_string())
                }
                (Type::Path, Val::Path(p)) => Value::Path {
                    root: self
                        .c
                        .spec
                        .import_roots
                        .get(p.root)
                        .map(|r| r.path().to_path_buf())
                        .unwrap_or_default(),
                    rel: p.rel.clone(),
                },
                (Type::Ref(_), Val::Ref(label)) => Value::Ref(label.label.clone()),
                (Type::Symbol(s), Val::Symbol(v)) => Value::Symbol {
                    ty: self
                        .c
                        .types
                        .symbols
                        .get(s.index())
                        .map_or_else(String::new, |d| d.name.clone()),
                    text: v.text.clone(),
                },
                (Type::List(inner), Val::List(seq)) => {
                    Value::List(self.host_items(seq.items.iter(), at, charge, |eval, item| {
                        eval.host_view_inner(inner, item, at, depth + 1, charge)
                    })?)
                }
                (Type::Set(inner), Val::Set(seq)) => {
                    Value::Set(self.host_items(seq.items.iter(), at, charge, |eval, item| {
                        eval.host_view_inner(inner, item, at, depth + 1, charge)
                    })?)
                }
                (Type::Map(_key, inner), Val::Map(map)) => {
                    let entries =
                        self.host_items(map.entries.iter(), at, charge, |eval, (k, v)| {
                            Ok((
                                k.text(types),
                                eval.host_view_inner(inner, v, at, depth + 1, charge)?,
                            ))
                        })?;
                    Value::Map(entries)
                }
                (Type::Struct(s), Val::Struct(v)) => {
                    let def = types.structure(s);
                    let out = self.host_items(
                        def.fields.iter().zip(&v.fields),
                        at,
                        charge,
                        |eval, (field, value)| {
                            Ok((
                                field.name.clone(),
                                eval.host_view_inner(field.ty, value, at, depth + 1, charge)?,
                            ))
                        },
                    )?;
                    Value::Struct {
                        name: def.name.clone(),
                        fields: out,
                    }
                }
                (Type::Sum(s), Val::Tag(..)) => Value::Variant {
                    ty: self.c.types.sum(s).name.clone(),
                    name: value.text(&self.c.types),
                    fields: None,
                },
                (Type::Sum(s), Val::Variant(v)) => {
                    let def = types.sum(s);
                    let variant = def.variants.get(v.index as usize);
                    let fields = variant
                        .and_then(|v| v.fields.as_deref())
                        .unwrap_or_default();
                    let out = self.host_items(
                        fields.iter().zip(&v.fields),
                        at,
                        charge,
                        |eval, (field, value)| {
                            Ok((
                                field.name.clone(),
                                eval.host_view_inner(field.ty, value, at, depth + 1, charge)?,
                            ))
                        },
                    )?;
                    Value::Variant {
                        ty: def.name.clone(),
                        name: variant.map_or_else(String::new, |v| v.name.clone()),
                        fields: Some(out),
                    }
                }
                (Type::Data, _) => {
                    if charge {
                        self.charge_copies(value, super::CopyTarget::Output, at)
                            .map_err(Stopped)?;
                    }
                    value.to_value(&self.c.types, &self.c.spec.import_roots)
                }
                _ => {
                    return Err(Mismatch(format!(
                        "the value is not `{}`",
                        types.render_plain(ty)
                    )));
                }
            };
            Ok(value)
        })
    }

    /// Converts the value of one argument of a call the host makes to the
    /// form the function takes.
    pub(crate) fn host_argument(
        &mut self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
    ) -> Result<Val, Failure> {
        self.convert(ty, value, at, 0, Input::Host)
    }

    /// Converts the result of a call the host makes to the form the host
    /// receives.
    pub(crate) fn host_result(
        &mut self,
        ty: TypeId,
        value: &Val,
        at: SourceSpan,
    ) -> Result<HostValue, Failure> {
        if matches!(self.c.types.get(self.c.types.peel(ty)), Type::Opaque(_)) {
            return match value {
                Val::Capability(capability) => Ok(HostValue::Capability(capability.clone())),
                _ => Err(Failure::Mismatch(
                    "the value is not a capability".to_owned(),
                )),
            };
        }
        self.host_view(ty, value, at, 0).map(HostValue::Data)
    }

    /// Returns the size of a value the way the cost of a host call counts
    /// it: one unit per scalar, one per byte of a string, byte sequence or symbol, and
    /// the sum of the parts of a collection, a struct or a variant.
    pub(crate) fn host_value_size(value: &HostValue) -> u64 {
        fn size(value: &Value) -> u64 {
            grow(|| match value {
                Value::None | Value::Bool(_) | Value::Int(_) | Value::Float(_) => 8,
                Value::Bytes(bytes) => bytes.len() as u64,
                Value::Str(text) | Value::Ref(text) => text.len() as u64,
                Value::Path { root, rel } => (root.as_os_str().len() + rel.len()) as u64,
                Value::Symbol { ty, text } => (ty.len() + text.len()) as u64,
                Value::List(items) | Value::Set(items) => {
                    items.iter().map(size).fold(8, u64::saturating_add)
                }
                Value::Map(entries) => entries
                    .iter()
                    .map(|(key, value)| (key.len() as u64).saturating_add(size(value)))
                    .fold(8, u64::saturating_add),
                Value::Struct { name, fields } => fields
                    .iter()
                    .map(|(key, value)| (key.len() as u64).saturating_add(size(value)))
                    .fold(name.len() as u64, u64::saturating_add),
                Value::Variant { ty, name, fields } => fields
                    .iter()
                    .flatten()
                    .map(|(key, value)| (key.len() as u64).saturating_add(size(value)))
                    .fold((ty.len() + name.len()) as u64, u64::saturating_add),
            })
        }
        match value {
            HostValue::Data(value) => size(value),
            HostValue::Capability(_) => 8,
        }
    }

    /// Reserves space for all children before allocating the vector. Each
    /// child charges its own node while later siblings' slots are held.
    fn host_items<I: ExactSizeIterator, T>(
        &mut self,
        items: I,
        at: SourceSpan,
        charge: bool,
        mut convert: impl FnMut(&mut Self, I::Item) -> Result<T, Failure>,
    ) -> Result<Vec<T>, Failure> {
        let len = items.len();
        if charge {
            self.check_cancelled(at).map_err(Stopped)?;
            self.check_budget(len as u64, (len as u64).saturating_mul(16), at)
                .map_err(Stopped)?;
        }
        let mut out = Vec::with_capacity(len);
        for (index, item) in items.enumerate() {
            let value = if charge {
                let siblings = (len - index - 1) as u64;
                self.with_held_cost(siblings, siblings.saturating_mul(16), |eval| {
                    convert(eval, item)
                })?
            } else {
                convert(self, item)?
            };
            out.push(value);
        }
        Ok(out)
    }

    /// Converts a map key: a string, or the name of a variant without
    /// fields of a sum key type.
    fn input_key(&mut self, ty: TypeId, key: &str) -> Result<Val, Failure> {
        let types = &self.c.types;
        match types.get(types.peel(ty)) {
            Type::Sum(s) => {
                let s = *s;
                let sum = types.sum(s);
                match sum.variant(key) {
                    Some((index, v)) if v.fields.is_none() => Ok(Val::Tag(
                        s,
                        types.sums[s.index()].decl.unwrap_or(s),
                        u32::try_from(index).unwrap_or(u32::MAX),
                    )),
                    _ => Err(Mismatch(format!(
                        "the key `{key}` is no variant of `{}`",
                        sum.name
                    ))),
                }
            }
            _ => Ok(Val::Str(key.into())),
        }
    }

    /// Why a byte value under a host-supplied set cannot be converted.
    pub(super) const BYTES_IN_SET: &'static str = "a set element cannot contain `Bytes`";

    /// Converts a value of type `Data`: maps, structs and variants become
    /// maps, and symbols, references and paths become strings.
    fn data(
        &mut self,
        value: &Value,
        at: SourceSpan,
        depth: u32,
        in_set: bool,
    ) -> Result<Val, Failure> {
        if depth > self.depth {
            return Err(self.too_deep(at));
        }
        grow(|| {
            let entries = |this: &mut Self, entries: &[(String, Value)]| -> Result<Val, Failure> {
                let mut out = this.input_items(entries, at, |eval, (key, item)| {
                    Ok((
                        Val::Str(key.as_str().into()),
                        eval.data(item, at, depth + 1, in_set)?,
                    ))
                })?;
                this.sort_by(&mut out, at, |a, b| a.0.order(&b.0))
                    .map_err(Stopped)?;
                if out.windows(2).any(|w| w[0].0.equals(&w[1].0)) {
                    return Err(Mismatch("a key appears twice".to_owned()));
                }
                this.new_map(out, at).map_err(Stopped)
            };
            Ok(match value {
                Value::None => Val::None,
                Value::Bool(b) => Val::Bool(*b),
                Value::Int(i) => Val::Int(*i),
                Value::Float(f) if f.is_finite() => Val::Float(*f),
                Value::Float(_) => return Err(Mismatch("a float is not finite".to_owned())),
                Value::Bytes(_) if in_set => return Err(Mismatch(Self::BYTES_IN_SET.to_owned())),
                Value::Bytes(bytes) => self.new_bytes(bytes, at).map_err(Stopped)?,
                Value::Str(s) | Value::Symbol { text: s, .. } | Value::Ref(s) => {
                    self.new_str(s.clone(), at).map_err(Stopped)?
                }
                Value::Path { rel, .. } => self
                    .new_str(crate::render::path_text(rel), at)
                    .map_err(Stopped)?,
                Value::List(items) => {
                    let out = self.input_items(items, at, |eval, item| {
                        eval.data(item, at, depth + 1, in_set)
                    })?;
                    self.new_list(out, at).map_err(Stopped)?
                }
                Value::Set(items) => {
                    self.input_set(items, at, |eval, item| eval.data(item, at, depth + 1, true))?
                }
                Value::Map(fields) | Value::Struct { fields, .. } => entries(self, fields)?,
                Value::Variant {
                    name, fields: None, ..
                } => self.new_str(name.clone(), at).map_err(Stopped)?,
                Value::Variant {
                    name,
                    fields: Some(fields),
                    ..
                } => {
                    let payload = self.with_input_slots(1, at, |eval| entries(eval, fields))?;
                    self.new_map(vec![(Val::Str(name.as_str().into()), payload)], at)
                        .map_err(Stopped)?
                }
            })
        })
    }

    /// Returns the path value of an absolute or relative path inside one
    /// of the import roots.
    pub(super) fn path_input(&self, path: &std::path::Path) -> Option<Val> {
        self.c
            .spec
            .import_roots
            .iter()
            .enumerate()
            .find_map(|(root, r)| {
                let inside = path.strip_prefix(r.path()).ok()?;
                let mut parts = Vec::new();
                for component in inside.components() {
                    match component {
                        Component::Normal(part) => parts.push(part.to_str()?),
                        _ => return None,
                    }
                }
                Some(Val::Path(Rc::new(PathVal {
                    root,
                    rel: parts.join("/"),
                })))
            })
    }
}

/// Why a supplied value could not be converted.
pub(crate) enum Failure {
    /// The value does not fit the type, for the reason given.
    Mismatch(String),
    /// Building the value crossed a limit.
    Stopped(super::Stop),
}

use Failure::{Mismatch, Stopped};

/// Describes the kind of a value for a diagnostic.
pub(super) fn kind(value: &Value) -> &'static str {
    match value {
        Value::None => "`none`",
        Value::Bool(_) => "a `Bool`",
        Value::Int(_) => "an `Int`",
        Value::Float(_) => "a `Float`",
        Value::Str(_) => "a `Str`",
        Value::Bytes(_) => "a `Bytes`",
        Value::Path { .. } => "a `Path`",
        Value::Symbol { .. } => "a symbol",
        Value::Ref(_) => "a reference",
        Value::List(_) => "a list",
        Value::Set(_) => "a set",
        Value::Map(_) => "a map",
        Value::Struct { .. } => "a struct",
        Value::Variant { .. } => "a variant",
    }
}
