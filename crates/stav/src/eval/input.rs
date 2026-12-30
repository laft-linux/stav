//! Values of host module declarations supplied for one evaluation.

use std::collections::{BTreeMap, btree_map::Entry};
use std::path::Component;
use std::rc::Rc;

use super::call::Field;
use super::fits::Step;
use super::val::{Key, PathVal, Val};
use super::{Eval, R, Stop, grow};
use crate::check::types::{FieldDef, GlobalId, Type, TypeId};
use crate::check::{FileId, decls};
use crate::diagnostic::{Diagnostic, FileDiagnostic};
use crate::document::{Data, Node};
use crate::host_fn::HostValue;
use crate::span::{SourceSpan, Span};
use crate::value::Value;

/// Where an external value comes from, which decides how it identifies struct
/// fields.
#[derive(Clone, Copy)]
pub(crate) enum Input<'n> {
    /// Host values use source names, including hidden fields.
    Host,
    /// JSON and TOML objects use visible output keys.
    Document,
    /// A part of a data document, which keeps its place and reports every
    /// violation there.
    Placed(FileId, &'n Node),
}

impl<'n> Input<'n> {
    /// Returns the key accepted for this field, if it can be supplied.
    pub(super) fn key(self, field: &FieldDef) -> Option<&str> {
        match self {
            Self::Host => Some(&field.name),
            Self::Document | Self::Placed(..) => field.output_key(),
        }
    }

    /// Returns the place of the value, or `at` when it has none of its own.
    pub(super) fn at(self, at: SourceSpan) -> SourceSpan {
        match self {
            Self::Placed(file, node) => SourceSpan {
                file,
                span: node.span,
            },
            _ => at,
        }
    }

    /// Returns the item at `index` of a list.
    pub(super) fn item(self, index: usize) -> Self {
        self.part(|node| match &node.data {
            Data::List(items) => items.get(index),
            _ => None,
        })
    }

    /// Returns the entry at `index` of a table.
    pub(super) fn entry(self, index: usize) -> Self {
        self.part(|node| match &node.data {
            Data::Table(entries) => entries.get(index).map(|entry| &entry.node),
            _ => None,
        })
    }

    /// Returns whether this is a date or a time in a data document.
    pub(super) fn is_time(self) -> bool {
        matches!(self, Self::Placed(_, node) if matches!(node.data, Data::Time(_)))
    }

    fn part(self, part: impl FnOnce(&'n Node) -> Option<&'n Node>) -> Self {
        match self {
            // A value that stands for a struct has the place of its field.
            Self::Placed(file, node) => Self::Placed(file, part(node).unwrap_or(node)),
            other => other,
        }
    }

    /// Returns the place of the key at `index`, or `at` when it has none.
    pub(super) fn key_at(self, index: usize, at: SourceSpan) -> SourceSpan {
        match self {
            Self::Placed(file, node) => match &node.data {
                Data::Table(entries) => SourceSpan {
                    file,
                    span: entries.get(index).map_or(node.span, |entry| entry.at),
                },
                _ => at,
            },
            _ => at,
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
        self.tables.errors.push(FileDiagnostic {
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
                let shown = self.c.types.show_plain(ty);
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
        input: Input<'_>,
    ) -> Result<Val, Failure> {
        if depth > self.depth {
            return Err(self.too_deep(at));
        }
        grow(|| {
            let types = &self.c.types;
            let shown = || types.show_plain(ty);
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
                (Type::Str, Value::Str(s)) => self.new_str(s.as_str(), at).map_err(Stopped)?,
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
                                    types.show(f)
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
                (Type::Path, Value::Path { root, rel }) => self.known_path(root, rel)?,
                (Type::Symbol(s), Value::Str(text) | Value::Symbol { text, .. }) => {
                    self.symbol(s, text, at).map_err(Stopped)?
                }
                (Type::Ref(t), Value::Str(label) | Value::Ref(label)) => {
                    self.reference(t, label.clone(), at)
                }
                (Type::List(t), Value::List(items)) => {
                    let out = self.input_items(items, at, |eval, i, item| {
                        eval.convert_part(t, item, at, depth + 1, input.item(i), Step::Index(i))
                    })?;
                    self.new_list(out, at).map_err(Stopped)?
                }
                (Type::Set(t), Value::Set(items) | Value::List(items)) => {
                    self.input_set(items, at, |eval, i, item| {
                        eval.convert_part(t, item, at, depth + 1, input.item(i), Step::Index(i))
                    })?
                }
                (Type::Map(k, v), Value::Map(entries)) => {
                    let mut out = self.input_items(entries, at, |eval, i, (key, item)| {
                        let name = eval.input_key(k, key)?;
                        if !matches!(input, Input::Host) {
                            let refined = eval.refine_part(k, &name, input.key_at(i, at), input);
                            if refined.is_err() {
                                eval.tables.reading.push(key.clone());
                            }
                            refined?;
                        }
                        let (step, inside) = (Step::Name(key), input.entry(i));
                        let value = eval.convert_part(v, item, at, depth + 1, inside, step)?;
                        Ok((name, value))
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
                    let broken = self.tables.errors.len();
                    let completed = self.with_input_field_slots(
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
                                    Some((i, item)) => {
                                        let key = input.key(field).unwrap_or_default();
                                        Ok(Field::Ready(eval.convert_field(
                                            field.ty,
                                            item,
                                            at,
                                            depth + 1,
                                            input.entry(i),
                                            Step::Name(key),
                                        )?))
                                    }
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
                            // The defaults and the checks of a struct are for
                            // fields that satisfy their types.
                            if eval.tables.errors.len() > broken {
                                return Ok(None);
                            }
                            let every = matches!(input, Input::Placed(..));
                            let completed = eval.complete_fields(s, out, at, every);
                            completed.map(Some).map_err(Stopped)
                        },
                    )?;
                    match completed {
                        Some((values, set)) => {
                            self.new_struct_set(s, values, set, at).map_err(Stopped)?
                        }
                        None => Val::Unknown,
                    }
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
                                sum.name.show()
                            )));
                        }
                    }
                }
                (Type::Sum(s), Value::Variant { name, fields, .. }) => {
                    let sum = types.sum(s);
                    let Some((index, variant)) = sum.variant(name) else {
                        return Err(Mismatch(format!(
                            "`{name}` is no variant of `{}`",
                            sum.name.show()
                        )));
                    };
                    let input = input.entry(0);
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
                                            let (i, item) = item.ok_or_else(|| {
                                                Mismatch(format!(
                                                    "the field `{}` of `{name}` is missing",
                                                    param.name
                                                ))
                                            })?;
                                            let step = Step::Name(&param.name);
                                            let inside = input.entry(i);
                                            eval.convert_field(
                                                param.ty,
                                                item,
                                                at,
                                                depth + 1,
                                                inside,
                                                step,
                                            )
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
                (Type::Data, _) => self.data(value, at, depth, false, input)?,
                _ => return Err(wrong(found)),
            };
            Ok(val)
        })
    }

    /// Converts a supplied field and checks its refinements as the enclosing value is built.
    fn convert_field(
        &mut self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
        depth: u32,
        input: Input<'_>,
        step: Step<'_>,
    ) -> Result<Val, Failure> {
        if !matches!(input, Input::Host) {
            return self.convert_part(ty, value, at, depth, input, step);
        }
        let field = self.convert(ty, value, at, depth, input)?;
        self.refine(ty, &field, at).map_err(Stopped)?;
        Ok(field)
    }

    /// Converts the part that `step` names of a supplied value. The parts of a
    /// document are refined one by one, so that a violation is known by its
    /// path and its place. The host refines a value after its conversion.
    fn convert_part(
        &mut self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
        depth: u32,
        input: Input<'_>,
        step: Step<'_>,
    ) -> Result<Val, Failure> {
        if matches!(input, Input::Host) {
            return self.convert(ty, value, at, depth, input);
        }
        let part = self.document_part(ty, value, at, depth, input);
        if part.is_err() {
            self.tables.reading.push(step.text());
        }
        part
    }

    /// Converts a part of a document and checks its refinements. A part of a
    /// [`Input::Placed`] document that violates one is reported and unknown.
    pub(super) fn document_part(
        &mut self,
        ty: TypeId,
        value: &Value,
        at: SourceSpan,
        depth: u32,
        input: Input<'_>,
    ) -> Result<Val, Failure> {
        let at = input.at(at);
        let before = self.tables.errors.len();
        let part = match self.convert(ty, value, at, depth, input) {
            Ok(part) if self.tables.errors.len() == before => part,
            Ok(_) => return Ok(Val::Unknown),
            Err(Stopped(stop)) => return self.violated(stop, at, input).map(|()| Val::Unknown),
            Err(mismatch) => return Err(mismatch),
        };
        self.refine_part(ty, &part, at, input)?;
        Ok(match self.tables.errors.len() == before {
            true => part,
            false => Val::Unknown,
        })
    }

    /// Checks the refinements of `ty` that are about `part` itself.
    fn refine_part(
        &mut self,
        ty: TypeId,
        part: &Val,
        at: SourceSpan,
        input: Input<'_>,
    ) -> Result<(), Failure> {
        match self.refine_top(ty, part, at) {
            Ok(()) => Ok(()),
            Err(stop) => self.violated(stop, at, input),
        }
    }

    /// Keeps the error of a part of a document that violates its type, which
    /// is placed at the part. Any other error stops the evaluation.
    fn violated(&mut self, stop: Stop, at: SourceSpan, input: Input<'_>) -> Result<(), Failure> {
        match stop {
            Stop::Stop(error)
                if matches!(input, Input::Placed(..))
                    && matches!(error.diagnostic.code, "E0803" | "E0806")
                    && (error.file, error.diagnostic.span) == (Some(at.file), at.span) =>
            {
                self.tables.errors.push(*error);
                Ok(())
            }
            stop => Err(Stopped(stop)),
        }
    }

    /// Checks the minimum collection cost before reserving storage.
    fn input_slot_cost(&self, len: usize, at: SourceSpan) -> Result<(u64, u64), Failure> {
        self.check_cancelled(at).map_err(Stopped)?;
        self.check_collection(len, 1, at).map_err(Stopped)?;
        let slots = len as u64;
        let bytes = super::collection_bytes(slots);
        let steps = slots.saturating_add(slots / 4);
        // The storage is checked between the steps of the elements and those of
        // their bytes. The constructor charges all steps before the storage.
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
        mut convert: impl FnMut(&mut Self, usize, &T) -> Result<U, Failure>,
    ) -> Result<Vec<U>, Failure> {
        self.with_input_slots(items.len(), at, |eval| {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                eval.loop_check(i, at).map_err(Stopped)?;
                out.push(convert(eval, i, item)?);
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
        mut convert: impl FnMut(&mut Self, &T, Option<(usize, &Value)>) -> Result<U, Failure>,
    ) -> Result<Vec<U>, Failure> {
        let names = declared.iter().filter_map(&name);
        let by_name = self.index_input_fields(names, given, at, |_, key| {
            Err(Mismatch(format!("`{owner}` has no field `{key}`")))
        })?;
        let mut out = Vec::with_capacity(declared.len());
        for (i, field) in declared.iter().enumerate() {
            self.loop_check(i, at).map_err(Stopped)?;
            out.push(convert(
                self,
                field,
                name(field).and_then(|key| by_name.get(key)),
            )?);
        }
        Ok(out)
    }

    fn input_set(
        &mut self,
        items: &[Value],
        at: SourceSpan,
        mut convert: impl FnMut(&mut Self, usize, &Value) -> Result<Val, Failure>,
    ) -> Result<Val, Failure> {
        self.reserve(items.len() as u64, at).map_err(Stopped)?;
        let mut unique = BTreeMap::new();
        for (i, item) in items.iter().enumerate() {
            let value =
                self.with_input_slots(unique.len().max(1), at, |eval| convert(eval, i, item))?;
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
    ) -> Result<Value, Failure> {
        self.charge_copy(value, at).map_err(Stopped)?;
        match (self.c.types.get(ty), value) {
            (Type::Int, Val::Int(i)) => Ok(Value::Int(*i)),
            (Type::Bool, Val::Bool(b)) => Ok(Value::Bool(*b)),
            (Type::Str, Val::Str(s)) => Ok(Value::Str(s.to_string())),
            _ => self.host_form(ty, value, at, 0),
        }
    }

    /// Returns the form of `value` that a host function receives, for a value
    /// that was charged for.
    fn host_form(
        &self,
        ty: TypeId,
        value: &Val,
        at: SourceSpan,
        depth: u32,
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
                return self.host_form(*inner, value, at, depth);
            }
            let form = |ty, value: &Val| self.host_form(ty, value, at, depth + 1);
            let items = |ty, items: &[Val]| -> Result<Vec<Value>, Failure> {
                items.iter().map(|item| form(ty, item)).collect()
            };
            let value = match (types.get(ty).clone(), value) {
                (Type::Option(_), Val::None) => Value::None,
                (Type::Bool, Val::Bool(b)) => Value::Bool(*b),
                (Type::Int, Val::Int(i)) => Value::Int(*i),
                (Type::Float, Val::Float(f)) => Value::Float(*f),
                (Type::Bytes, Val::Bytes(bytes)) => Value::Bytes(bytes.to_vec()),
                (Type::Str, Val::Str(s)) => Value::Str(s.to_string()),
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
                (Type::List(inner), Val::List(seq)) => Value::List(items(inner, &seq.items)?),
                (Type::Set(inner), Val::Set(seq)) => Value::Set(items(inner, &seq.items)?),
                (Type::Map(_, inner), Val::Map(map)) => Value::Map(
                    map.entries
                        .iter()
                        .map(|(k, v)| Ok((k.text(types), form(inner, v)?)))
                        .collect::<Result<_, Failure>>()?,
                ),
                (Type::Struct(s), Val::Struct(v)) => {
                    let def = types.structure(s);
                    Value::Struct {
                        name: def.name.to_string(),
                        fields: def
                            .fields
                            .iter()
                            .zip(&v.fields)
                            .map(|(field, value)| Ok((field.name.clone(), form(field.ty, value)?)))
                            .collect::<Result<_, Failure>>()?,
                    }
                }
                (Type::Sum(s), Val::Tag(..)) => Value::Variant {
                    ty: self.c.types.sum(s).name.to_string(),
                    name: value.text(&self.c.types),
                    fields: None,
                },
                (Type::Sum(s), Val::Variant(v)) => {
                    let def = types.sum(s);
                    let variant = def.variants.get(v.index as usize);
                    let fields = variant
                        .and_then(|v| v.fields.as_deref())
                        .unwrap_or_default();
                    Value::Variant {
                        ty: def.name.to_string(),
                        name: variant.map_or_else(String::new, |v| v.name.clone()),
                        fields: Some(
                            fields
                                .iter()
                                .zip(&v.fields)
                                .map(|(field, value)| {
                                    Ok((field.name.clone(), form(field.ty, value)?))
                                })
                                .collect::<Result<_, Failure>>()?,
                        ),
                    }
                }
                (Type::Data, _) => value.to_value(&self.c.types, &self.c.spec.import_roots),
                _ => {
                    return Err(Mismatch(format!(
                        "the value is not `{}`",
                        types.show_plain(ty)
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
        match (self.c.types.get(ty), value) {
            (Type::Int, Value::Int(i)) => Ok(Val::Int(*i)),
            (Type::Bool, Value::Bool(b)) => Ok(Val::Bool(*b)),
            (Type::Str, Value::Str(s)) => self.new_str(s.as_str(), at).map_err(Stopped),
            _ => self.convert(ty, value, at, 0, Input::Host),
        }
    }

    /// Converts the result of a call the host makes to the form the host
    /// receives.
    pub(crate) fn host_result(
        &mut self,
        ty: TypeId,
        value: &Val,
        at: SourceSpan,
    ) -> Result<HostValue, Failure> {
        let ty = self.c.types.peel(ty);
        if let (Type::Int, &Val::Int(number)) = (self.c.types.get(ty), value) {
            self.charge_copy(value, at).map_err(Stopped)?;
            return Ok(HostValue::Data(Value::Int(number)));
        }
        if matches!(self.c.types.get(ty), Type::Opaque(_)) {
            return match value {
                Val::Capability(capability) => Ok(HostValue::Capability(capability.clone())),
                _ => Err(Failure::Mismatch(
                    "the value is not a capability".to_owned(),
                )),
            };
        }
        self.host_view(ty, value, at).map(HostValue::Data)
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
                        sum.name.show()
                    ))),
                }
            }
            _ => Ok(Val::Str(key.into())),
        }
    }

    /// Why a byte value under a host-supplied set cannot be converted.
    pub(super) const BYTES_IN_SET: &'static str = "a set element cannot contain `Bytes`";

    /// Converts a value of type `Data`: maps, structs and variants become
    /// maps, and symbols and references become strings. A path of the host
    /// becomes a string too, while one that the program read stays a path.
    fn data(
        &mut self,
        value: &Value,
        at: SourceSpan,
        depth: u32,
        in_set: bool,
        input: Input<'_>,
    ) -> Result<Val, Failure> {
        if depth > self.depth {
            return Err(self.too_deep(at));
        }
        grow(|| {
            let entries = |this: &mut Self, entries: &[(String, Value)]| -> Result<Val, Failure> {
                let mut out = this.input_items(entries, at, |eval, _, (key, item)| {
                    Ok((
                        Val::Str(key.as_str().into()),
                        eval.data(item, at, depth + 1, in_set, input)?,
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
                Value::Path { root, rel } if !matches!(input, Input::Host) => {
                    self.known_path(root, rel)?
                }
                Value::Path { rel, .. } => self
                    .new_str(crate::render::path_text(rel), at)
                    .map_err(Stopped)?,
                Value::List(items) => {
                    let out = self.input_items(items, at, |eval, _, item| {
                        eval.data(item, at, depth + 1, in_set, input)
                    })?;
                    self.new_list(out, at).map_err(Stopped)?
                }
                Value::Set(items) => self.input_set(items, at, |eval, _, item| {
                    eval.data(item, at, depth + 1, true, input)
                })?,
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

    /// Returns the path value of `rel` inside `root`, which has to be inside
    /// one of the import roots.
    fn known_path(&self, root: &std::path::Path, rel: &str) -> Result<Val, Failure> {
        let joined = root.join(rel);
        self.path_input(&joined).ok_or_else(|| {
            Mismatch(format!(
                "`{}` is not inside an import root",
                joined.display()
            ))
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

impl From<Stop> for Failure {
    fn from(stop: Stop) -> Self {
        Self::Stopped(stop)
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
