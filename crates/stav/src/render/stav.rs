//! Data documents checked against the declarations of a configuration root.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::Path;

use crate::check::builtins::{Builtin, PATH_CONSTRUCTOR, PRIORITY_MARKERS};
use crate::check::decls::TypeItem;
use crate::check::load::{File, Origin, Role, locate};
use crate::check::types::{StructId, Type, TypeId, Types};
use crate::value::Quoted;
use crate::{
    AttrPath, Checked, Diagnostic, Diagnostics, FileDiagnostic, Limits, RelPath, SourceSpan, Span,
    Value,
};

impl Checked {
    /// Renders a complete root value as formatted Stav source at `destination`.
    ///
    /// Paths are relative to the destination file. Declare the root under its
    /// configured name in the host prelude. The schema supplies hidden defaults
    /// and checks. Verification uses the sources and host registrations
    /// captured at check time.
    /// The destination must lie inside an import root. Rendering performs no
    /// file writes. The caller must not write the output over a file the
    /// checked program loads.
    ///
    /// A `Data` field can represent plain shapes. Inside `Data`, rendering refuses
    /// structs, variants, sets outside canonical order and maps whose literal would
    /// change the key order. The declared type of each top-level field, after
    /// unwrapping `Option`, determines its assignment. Scalars and all-nullary
    /// sums use plain assignments. Composite types and `Data` use `exact(...)`
    /// for every value, including scalars and `none`. Rendering refuses a shadowed priority marker
    /// or a value that implicit parts would change with these priorities.
    ///
    /// Variants with payloads use constructor calls with named arguments.
    /// A variant uses its type qualifier when its bare name would resolve to
    /// another meaning or produce a warning. A shadowed qualifier prevents rendering.
    /// The relative spelling of each path must be valid for `path(...)`.
    /// A path component containing a backslash or colon has no portable spelling.
    /// Equal floating-point zeros both render as `0.0`, so a check that
    /// requires the sign of negative zero makes rendering fail.
    ///
    /// # Errors
    ///
    /// Returns E0704 when the destination names a current or legacy package manifest or lock.
    /// Returns E0807 for an unsupported schema or value, or when evaluation
    /// changes the value or would call a nondeterministic host function.
    /// E0807 also identifies the field that exceeds the document size limit,
    /// including its formatted layout.
    /// Unsupported types include host symbols, references and function names.
    /// Checking and evaluation errors include their source locations in the schema or the generated document.
    ///
    /// # Panics
    ///
    /// If a registered host function or its cost callback panics during
    /// verification, evaluation reports E0615 and the renderer returns that error.
    /// A panic in another captured callback propagates to the caller. For
    /// example, a hidden default can invoke a host symbol parser.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source};
    ///
    /// let mut host = Host::new(MemoryLoader::new().with_file("app/in.stav", "port = 8080"));
    /// host.prelude.push(Source::new("schema.stav", "struct Root { port: Int }"));
    /// let root = RootSpec::new("Root", vec!["app/in.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = stav::check(&host, &root)?;
    /// let limits = Limits::default();
    /// let evaluated = checked.eval(&limits)?;
    /// let source = checked.render_stav(Path::new("app/out.stav"), evaluated.value(), &limits)?;
    /// assert_eq!(source, "port = 8080\n");
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn render_stav(
        &self,
        destination: &Path,
        value: &Value,
        limits: &Limits,
    ) -> Result<String, Diagnostics> {
        // Small-stack callers need room for the bounded parser, formatter and verification.
        const STACK_SIZE: usize = 8 * 1024 * 1024;
        stacker::maybe_grow(STACK_SIZE, STACK_SIZE, || {
            self.render_document(destination, value, limits)
        })
    }

    fn render_document(
        &self,
        destination: &Path,
        value: &Value,
        limits: &Limits,
    ) -> Result<String, Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        let error = |at: Option<SourceSpan>, message: String, help: &str| {
            self.diagnostics([FileDiagnostic {
                file: at.map(|at| at.file),
                diagnostic: Diagnostic::error(
                    "E0807",
                    at.map_or(Span { start: 0, end: 0 }, |at| at.span),
                    message,
                )
                .with_help(help),
            }])
        };
        let (Some(id), Some(ty)) = (self.root, self.root_ty) else {
            return Err(error(
                None,
                "a library schema has no root value".into(),
                "check a configuration with a root struct",
            ));
        };
        let def = self.types.structure(id);
        let at = SourceSpan {
            file: def.file,
            span: def.span,
        };
        let root_name = self.spec.root_struct.as_deref().unwrap_or(&def.name);
        let prelude_root = match self.prelude.types.get(root_name) {
            Some(TypeItem::Struct(s)) => *s == id,
            Some(TypeItem::Alias(a)) => {
                self.aliases[a.index()]
                    .ty
                    .and_then(|ty| self.types.as_struct(ty))
                    == Some(id)
            }
            _ => false,
        };
        if !prelude_root {
            return Err(error(
                Some(at),
                format!("the root `{root_name}` must be declared in the prelude"),
                "declare the root in the prelude",
            ));
        }
        let (root, rel) = locate(&self.spec.import_roots, destination).ok_or_else(|| {
            error(
                Some(at),
                "the destination path is outside the import roots".into(),
                "choose a destination inside an import root",
            )
        })?;
        validate_schema(&self.types, self.types.get(ty), at)
            .map_err(|(at, message, help)| error(Some(at), message, &help))?;
        let mut writer = Writer {
            types: &self.types,
            checked: self,
            root: self.spec.import_roots[root].path(),
            root_value: value,
            document: &rel,
            source: String::new(),
        };
        let Value::Struct { name, fields } = value else {
            return Err(error(
                Some(at),
                format!("the root {} value must be a struct", kind(value)),
                "pass a struct value of the checked root type",
            ));
        };
        if name != &def.name {
            return Err(error(
                Some(at),
                format!("struct `{name}` does not match root `{}`", def.name),
                "pass a value of the checked root type",
            ));
        }
        let layout_error = |errors: Vec<Diagnostic>| {
            error(
                Some(at),
                errors.first().map_or_else(
                    || "cannot format the root value".into(),
                    |first| format!("cannot format the root value: {}", first.message),
                ),
                "check the literal spellings and nesting of the root value",
            )
        };
        let source = match writer.fields(id, fields, 0) {
            Ok(()) => crate::format::format_bounded(&writer.source, crate::MAX_SOURCE_LEN)
                .map_err(layout_error)?,
            Err(Refusal::SizeLimit) => None,
            Err(Refusal::Invalid { message, help }) => return Err(error(Some(at), message, &help)),
        };
        let Some(source) = source else {
            let visible: Vec<_> = def
                .fields
                .iter()
                .filter(|f| f.output_key().is_some())
                .collect();
            let longest = visible
                .iter()
                .map(|f| f.name.as_str())
                .max_by_key(|name| name.chars().count())
                .unwrap_or_default();
            let index = writer.overflow_field(longest).map_err(layout_error)?;
            let field = visible.get(index);
            let location = field.map_or(at, |field| SourceSpan {
                file: def.file,
                span: field.span,
            });
            let label = field.map_or_else(
                || def.name.clone(),
                |field| format!("{}.{}", def.name, field.name),
            );
            return Err(error(
                Some(location),
                format!(
                    "the root value exceeds the source file size limit of {} bytes at field `{label}`",
                    crate::MAX_SOURCE_LEN
                ),
                "reduce the size of the root value",
            ));
        };

        let entry = File {
            name: destination.display().to_string(),
            origin: Origin::Path { root, rel },
            role: Role::Entry,
            parsed: crate::parse(&source),
            imports: Vec::new(),
            includes: Default::default(),
        };
        let checked = self.check_rendered_entry(entry);
        if let Some(errors) = checked.errors() {
            return Err(errors.clone());
        }
        if let Some(warning) = checked.warnings().iter().find(|w| {
            w.file
                .is_some_and(|id| checked.program.file(id).role == Role::Entry)
        }) {
            return Err(checked.diagnostics([FileDiagnostic {
                file: warning.file,
                diagnostic: Diagnostic::error(
                    "E0807",
                    warning.diagnostic.span,
                    format!(
                        "the written document checks with a warning: {}",
                        warning.diagnostic.message
                    ),
                )
                .with_optional_help(warning.diagnostic.help.clone()),
            }]));
        }
        let evaluated = checked.verify_rendered_value(limits)?;
        if evaluated.value() != value {
            let path = differing_path(&self.types, ty, value, evaluated.value());
            let full = AttrPath::new(std::iter::once(name).chain(path.keys()));
            let mut diagnostic = Diagnostic::error(
                "E0807",
                at.span,
                format!("the written `{full}` evaluates to a different value"),
            )
            .with_help("make the supplied value and the winning contribution agree");
            if let Some(winner) = evaluated.contributions(&path).iter().find(|c| c.won) {
                diagnostic = diagnostic.with_label(
                    Some(winner.at.file),
                    winner.at.span,
                    "winning contribution",
                );
            }
            return Err(checked.diagnostics([FileDiagnostic {
                file: Some(at.file),
                diagnostic,
            }]));
        }
        Ok(source)
    }
}

/// Descends through the first unequal pair in the order the values are stored.
fn differing_path(
    types: &Types,
    mut ty: TypeId,
    mut expected: &Value,
    mut actual: &Value,
) -> AttrPath {
    fn first_unequal<T: PartialEq>(a: &[T], b: &[T]) -> usize {
        a.iter()
            .zip(b)
            .position(|(a, b)| a != b)
            .unwrap_or(a.len().min(b.len()))
    }

    let mut keys = Vec::new();
    loop {
        let schema = types.get(types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty)));
        let (a, b) = match (expected, actual) {
            (Value::List(a), Value::List(b)) | (Value::Set(a), Value::Set(b)) => {
                let i = first_unequal(a, b);
                keys.push(i.to_string());
                let (Some(left), Some(right)) = (a.get(i), b.get(i)) else {
                    break;
                };
                (expected, actual) = (left, right);
                ty = match schema {
                    Type::List(t) | Type::Set(t) => *t,
                    _ => TypeId::DATA,
                };
                continue;
            }
            (Value::Map(a), Value::Map(b)) => (a, b),
            (Value::Struct { name: x, fields: a }, Value::Struct { name: y, fields: b })
                if x == y =>
            {
                (a, b)
            }
            (
                Value::Variant {
                    ty: t,
                    name: x,
                    fields: Some(a),
                },
                Value::Variant {
                    ty: u,
                    name: y,
                    fields: Some(b),
                },
            ) if t == u && x == y => {
                keys.push(x.clone());
                (a, b)
            }
            _ => break,
        };
        let i = first_unequal(a, b);
        let Some((key, _)) = b.get(i).or_else(|| a.get(i)) else {
            break;
        };
        let (field, inner) = match schema {
            Type::Struct(id) => types
                .structure(*id)
                .fields
                .iter()
                .find(|f| f.output_key() == Some(key.as_str()))
                .map(|f| (&f.name, f.ty)),
            Type::Sum(id) => keys
                .last()
                .and_then(|variant| types.sum(*id).variant(variant))
                .and_then(|(_, v)| v.fields.as_ref())
                .and_then(|params| params.get(i))
                .map(|p| (&p.name, p.ty)),
            Type::Map(_, v) => Some((key, *v)),
            _ => None,
        }
        .unwrap_or((key, TypeId::DATA));
        keys.push(field.clone());
        let (Some((left_key, left)), Some((right_key, right))) = (a.get(i), b.get(i)) else {
            break;
        };
        if left_key != right_key {
            break;
        }
        (expected, actual, ty) = (left, right, inner);
    }
    AttrPath::new(keys)
}

enum Refusal {
    Invalid { message: String, help: String },
    SizeLimit,
}

impl Refusal {
    fn new(message: impl Into<String>, help: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
            help: help.into(),
        }
    }
}

fn validate_schema(
    types: &Types,
    root: &Type,
    at: SourceSpan,
) -> Result<(), (SourceSpan, String, String)> {
    let mut pending = vec![(root, at)];
    let mut seen_structs = BTreeSet::new();
    let mut seen_sums = BTreeSet::new();
    let base = |ty| types.get(types.peel(ty));
    while let Some((ty, at)) = pending.pop() {
        match ty {
            Type::Struct(id) if !seen_structs.insert(*id) => continue,
            Type::Sum(id) if !seen_sums.insert(*id) => continue,
            Type::Struct(id) => {
                let def = types.structure(*id);
                pending.extend(def.args.iter().map(|&arg| (base(arg), at)));
                for field in &def.fields {
                    let at = SourceSpan {
                        file: def.file,
                        span: field.span,
                    };
                    if field.hidden && field.is_required(types) {
                        return Err((
                            at,
                            format!("hidden field `{}.{}` has no default", def.name, field.name),
                            format!("give `{}.{}` a default", def.name, field.name),
                        ));
                    }
                    if field.opaque {
                        return Err((
                            at,
                            format!("field `{}.{}` has an opaque type", def.name, field.name),
                            "declare the field with a renderable data type".into(),
                        ));
                    }
                    pending.push((base(field.ty), at));
                }
            }
            Type::Sum(id) => {
                let sum = types.sum(*id);
                pending.extend(sum.args.iter().map(|&arg| (base(arg), at)));
                // Builtin payloads have synthetic spans. Their types are already in the arguments.
                if types.sum(sum.decl.unwrap_or(*id)).builtin {
                    continue;
                }
                for field in sum.variants.iter().flat_map(|v| v.fields.iter().flatten()) {
                    pending.push((
                        base(field.ty),
                        SourceSpan {
                            file: sum.file,
                            span: field.span,
                        },
                    ));
                }
            }
            Type::List(t) | Type::Set(t) | Type::Option(t) => pending.push((base(*t), at)),
            Type::Map(k, v) => pending.extend([(base(*k), at), (base(*v), at)]),
            Type::Data
            | Type::Int
            | Type::Bool
            | Type::Float
            | Type::Str
            | Type::Bytes
            | Type::Path => {}
            other => {
                let why = match other {
                    Type::Symbol(id) => format!(
                        "host symbol `{}` has no data literal",
                        types.symbols[id.index()].name
                    ),
                    Type::Ref(id) => format!(
                        "a reference to `{}` requires a target",
                        types.structure(*id).name
                    ),
                    Type::FnName(_) => "a function name requires a function declaration".into(),
                    _ => "the field type has no data literal".into(),
                };
                return Err((
                    at,
                    why,
                    "use a data type with a Stav literal in the schema".into(),
                ));
            }
        }
    }
    Ok(())
}

struct Writer<'a> {
    types: &'a Types,
    checked: &'a Checked,
    root: &'a Path,
    root_value: &'a Value,
    document: &'a RelPath,
    source: String,
}

impl Writer<'_> {
    /// Finds the first field whose formatted assignment crosses the limit.
    /// A prefix keeps the alignment of the whole document by including its
    /// widest field name. That extra assignment needs no alignment padding.
    fn overflow_field(&self, longest: &str) -> Result<usize, Vec<Diagnostic>> {
        let header = format!("{longest} = 0\n");
        let limit = crate::MAX_SOURCE_LEN + header.len();
        let mut low = 0;
        // Every assignment occupies one line before formatting. Literal line feeds
        // in strings, paths and bytes have already been escaped.
        let ends: Vec<_> = self
            .source
            .match_indices('\n')
            .map(|(end, _)| end + 1)
            .collect();
        let mut high = ends.len();
        while low < high {
            let mid = low + (high - low) / 2;
            let mut prefix = header.clone();
            prefix.push_str(&self.source[..ends[mid]]);
            if crate::format::format_bounded(&prefix, limit)?.is_some() {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        Ok(low)
    }

    fn quoted(&mut self, text: &str) -> Result<(), Refusal> {
        let too_large = || {
            Refusal::new(
                "the quoted text exceeds the source file size limit",
                "shorten the text or its relative path spelling",
            )
        };
        if text.len() >= crate::MAX_SOURCE_LEN {
            // Bytes anywhere in the document require the field and numeric limit.
            if super::reject_bytes(self.root_value).is_err() {
                return Err(Refusal::SizeLimit);
            }
            return Err(too_large());
        }
        if text.len() > crate::MAX_SOURCE_LEN.saturating_sub(self.source.len()) {
            return Err(Refusal::SizeLimit);
        }
        write!(self.source, "{}", Quoted(text)).map_err(|_| too_large())?;
        if self.source.len() > crate::MAX_SOURCE_LEN {
            return Err(Refusal::SizeLimit);
        }
        Ok(())
    }

    fn fields(
        &mut self,
        id: StructId,
        fields: &[(String, Value)],
        depth: usize,
    ) -> Result<(), Refusal> {
        let def = self.types.structure(id);
        let mut visible = def
            .fields
            .iter()
            .filter_map(|f| f.output_key().map(|key| (key, f)));
        for (i, (key, value)) in fields.iter().enumerate() {
            let Some((_, field)) = visible.next().filter(|(expected, _)| *expected == key) else {
                return Err(Refusal::new(
                    format!(
                        "field `{key}` does not match the declared fields of `{}`",
                        def.name
                    ),
                    "supply the visible output keys in declaration order",
                ));
            };
            if depth > 0 && i > 0 {
                self.source.push_str(", ");
            }
            self.source.push_str(&field.name);
            self.source.push_str(" = ");
            // A nested map default can contribute keys even if this field has no default.
            let ty = self
                .types
                .unwrap_option(field.ty)
                .unwrap_or_else(|| self.types.peel(field.ty));
            let exact = depth == 0
                && match self.types.get(ty) {
                    Type::List(_)
                    | Type::Map(_, _)
                    | Type::Set(_)
                    | Type::Struct(_)
                    | Type::Data => true,
                    Type::Sum(id) => !self.types.sum(*id).is_nullary(),
                    _ => false,
                };
            if exact {
                if self.checked.prelude.values.contains_key("exact") {
                    return Err(Refusal::new(
                        format!(
                            "field `{}.{}` cannot be written because the priority marker `exact` is shadowed",
                            def.name, field.name
                        ),
                        "rename the binding that shadows `exact`",
                    ));
                }
                self.source.push_str("exact(");
            }
            self.value(value, field.ty, depth + 1)
                .map_err(|why| match why {
                    Refusal::Invalid { message, help } => Refusal::new(
                        format!("field `{}.{}`: {}", def.name, field.name, message),
                        help,
                    ),
                    Refusal::SizeLimit => Refusal::SizeLimit,
                })?;
            if exact {
                self.source.push(')');
            }
            if depth == 0 {
                self.source.push('\n');
                if self.source.len() > crate::MAX_SOURCE_LEN {
                    return Err(Refusal::SizeLimit);
                }
            }
        }
        if let Some((key, _)) = visible.next() {
            return Err(Refusal::new(
                format!("struct `{}` is missing field `{key}`", def.name),
                "supply every visible struct field",
            ));
        }
        Ok(())
    }

    fn value(&mut self, value: &Value, ty: TypeId, depth: usize) -> Result<(), Refusal> {
        let ty = self
            .types
            .unwrap_option(ty)
            .unwrap_or_else(|| self.types.peel(ty));
        self.literal(value, self.types.get(ty), depth)
    }

    fn set_item(
        &mut self,
        item: &Value,
        index: usize,
        element: TypeId,
        depth: usize,
    ) -> Result<(), Refusal> {
        let expected = self.types.get(self.types.peel(element));
        match (item, expected) {
            (Value::Bool(_), Type::Bool)
            | (Value::Int(_), Type::Int)
            | (Value::Str(_), Type::Str)
            | (Value::Path { .. }, Type::Path)
            | (Value::Variant { .. }, Type::Sum(_)) => return self.literal(item, expected, depth),
            // These literals can have a more specific refusal even at the wrong type.
            (Value::Path { .. } | Value::Symbol { .. } | Value::Ref(_), _) => {
                self.literal(item, expected, depth)?;
            }
            (Value::Float(n), _) if !n.is_finite() => self.literal(item, expected, depth)?,
            _ => {}
        }
        Err(Refusal::new(
            format!(
                "set element at index {index} must have type `{}`, found {}",
                self.types.render(element),
                kind(item)
            ),
            "supply a set element of the expected type",
        ))
    }

    fn set_in_order(&self, items: &[Value], element: &Type) -> bool {
        items.is_sorted_by(|a, b| match (a, b) {
            (Value::Int(a), Value::Int(b)) => a < b,
            (Value::Bool(a), Value::Bool(b)) => a < b,
            (Value::Str(a), Value::Str(b)) => a < b,
            (Value::Path { rel: a, .. }, Value::Path { rel: b, .. }) => a < b,
            (Value::Variant { name: a, .. }, Value::Variant { name: b, .. }) => {
                let Type::Sum(id) = element else { return false };
                let sum = self.types.sum(*id);
                matches!((sum.variant(a), sum.variant(b)), (Some((i, _)), Some((j, _))) if i < j)
            }
            _ => false,
        })
    }

    fn literal(&mut self, value: &Value, expected: &Type, depth: usize) -> Result<(), Refusal> {
        if self.source.len() > crate::MAX_SOURCE_LEN {
            return Err(Refusal::SizeLimit);
        }
        if depth > crate::MAX_DEPTH {
            return Err(Refusal::new(
                format!("the {} exceeds the source file limits", kind(value)),
                "reduce the size or nesting depth of this value",
            ));
        }
        crate::eval::grow(|| {
            match (value, expected) {
                (Value::Set(items), Type::Set(_) | Type::Data) => {
                    let element = if let Type::Set(inner) = expected {
                        *inner
                    } else {
                        // A list literal in a Data position would read back as a list.
                        let element = match items.first() {
                            None | Some(Value::Int(_)) => TypeId::INT,
                            Some(Value::Bool(_)) => TypeId::BOOL,
                            Some(Value::Str(_)) => TypeId::STR,
                            Some(Value::Path { .. }) => TypeId::PATH,
                            Some(other) => {
                                return Err(Refusal::new(
                                    format!("the set contains an unsupported {}", kind(other)),
                                    "use a set of integers, booleans, strings or paths in Data",
                                ));
                            }
                        };
                        self.source.push_str(&format!(
                            "(let items: Set<{}> = ",
                            self.types.render(element)
                        ));
                        element
                    };
                    self.source.push('[');
                    for (i, item) in items.iter().enumerate() {
                        if i != 0 {
                            self.source.push_str(", ");
                        }
                        self.set_item(item, i, element, depth + 1)?;
                    }
                    if !self.set_in_order(items, self.types.get(self.types.peel(element))) {
                        return Err(if *expected == Type::Data {
                            Refusal::new(
                                "the set in Data requires distinct elements of one type in canonical order",
                                "supply distinct elements of one type in canonical order",
                            )
                        } else {
                            Refusal::new(
                                "the set is not in canonical order",
                                "sort the elements in canonical order and remove duplicates",
                            )
                        });
                    }
                    self.source.push(']');
                    if *expected == Type::Data {
                        self.source.push_str(" in items)");
                    }
                }
                (Value::Struct { .. } | Value::Variant { .. }, Type::Data) => {
                    return Err(Refusal::new(
                        format!("the {} in Data requires a declared type", kind(value)),
                        "declare the concrete struct or sum type in the schema",
                    ));
                }
                (Value::None, _) => self.source.push_str("none"),
                (Value::Bool(b), _) => self.source.push_str(if *b { "true" } else { "false" }),
                // The positive magnitude of the smallest integer exceeds the literal range.
                (Value::Int(i64::MIN), _) => self.source.push_str("(-9223372036854775807 - 1)"),
                (Value::Int(n), _) => self.source.push_str(&n.to_string()),
                (Value::Float(n), _) if n.is_finite() => {
                    if *n == 0.0 {
                        self.source.push_str("0.0");
                    } else {
                        self.source.push_str(&format!("{n:?}"));
                    }
                }
                (Value::Float(_), _) => {
                    return Err(Refusal::new(
                        "a non-finite float has no literal",
                        "supply a finite float",
                    ));
                }
                (Value::Bytes(bytes), _) => {
                    let remaining = crate::MAX_SOURCE_LEN - self.source.len();
                    if bytes.len() > remaining || crate::bytes::literal_len(bytes) > remaining {
                        return Err(Refusal::SizeLimit);
                    }
                    self.source.push_str(&crate::bytes::literal(bytes));
                }
                (Value::Str(s), _) => self.quoted(s)?,
                (Value::Path { root, rel }, _) => {
                    if root != self.root
                        || (!rel.is_empty() && RelPath::from_parts(rel.split('/')).is_none())
                    {
                        return Err(Refusal::new(
                            "the path is outside the destination import root or is not normalized",
                            "use a normalized path inside the destination import root",
                        ));
                    }
                    if rel.contains('\\') {
                        return Err(Refusal::new(
                            "the path contains a backslash in a component",
                            "remove the backslash or colon from the path",
                        ));
                    }
                    if rel.contains(':') {
                        return Err(Refusal::new(
                            "the path contains a colon in a component",
                            "remove the backslash or colon from the path",
                        ));
                    }
                    let path = relative_path(self.document, rel);
                    if path.chars().any(char::is_control) {
                        return Err(Refusal::new(
                            "the relative path contains a control character",
                            "remove the control character from the relative path",
                        ));
                    }
                    self.source.push_str("path(");
                    self.quoted(&path)?;
                    self.source.push(')');
                }
                (Value::Symbol { ty, .. }, _) => {
                    return Err(Refusal::new(
                        format!("host symbol `{ty}` has no data literal"),
                        "represent the symbol with a data literal",
                    ));
                }
                (Value::Ref(_), _) => {
                    return Err(Refusal::new(
                        "a reference requires a target",
                        "represent the reference with a data literal",
                    ));
                }
                (Value::List(items), Type::List(_) | Type::Data) => {
                    let inner = match expected {
                        Type::List(t) => *t,
                        _ => TypeId::DATA,
                    };
                    self.source.push('[');
                    for (i, item) in items.iter().enumerate() {
                        if i > 0 {
                            self.source.push_str(", ");
                        }
                        self.value(item, inner, depth + 1)?;
                    }
                    self.source.push(']');
                }
                (Value::Map(entries), Type::Map(..) | Type::Data) => {
                    if *expected == Type::Data
                        && !entries.windows(2).all(|pair| pair[0].0 < pair[1].0)
                    {
                        return Err(Refusal::new(
                            "the map in Data requires unique keys in string order",
                            "supply unique keys in string order",
                        ));
                    }
                    let inner = match expected {
                        Type::Map(_, v) => *v,
                        _ => TypeId::DATA,
                    };
                    self.source.push('{');
                    for (i, (key, item)) in entries.iter().enumerate() {
                        if i > 0 {
                            self.source.push_str(", ");
                        }
                        self.quoted(key)?;
                        self.source.push_str(" = ");
                        self.value(item, inner, depth + 1)?;
                    }
                    self.source.push('}');
                }
                (Value::Struct { name, fields }, Type::Struct(id)) => {
                    let expected = &self.types.structure(*id).name;
                    if name != expected {
                        return Err(Refusal::new(
                            format!("struct `{name}` does not match `{expected}`"),
                            "supply a struct of the declared type",
                        ));
                    }
                    self.source.push('{');
                    self.fields(*id, fields, depth)?;
                    self.source.push('}');
                }
                (Value::Variant { ty, name, fields }, Type::Sum(id)) => {
                    let sum = self.types.sum(*id);
                    let Some((_, variant)) = sum.variant(name).filter(|_| *ty == sum.name) else {
                        return Err(Refusal::new(
                            format!("variant `{ty}.{name}` does not belong to `{}`", sum.name),
                            "use a variant of the declared sum type",
                        ));
                    };
                    // A binding that fits wins name resolution. One that is skipped
                    // still produces W0302. Both require a qualifier here.
                    let reserved_call = variant.fields.as_ref().is_some_and(|params| {
                        name == PATH_CONSTRUCTOR
                            || PRIORITY_MARKERS.contains(&name.as_str())
                            || (depth == 1 && name == Builtin::Remove.name() && params.len() == 1)
                    });
                    if reserved_call || self.checked.prelude.values.contains_key(name) {
                        let qualifier = &self.types.sum(sum.decl.unwrap_or(*id)).name;
                        if self.checked.prelude.values.contains_key(qualifier) {
                            return Err(Refusal::new(
                                format!("the variant qualifier `{qualifier}` is shadowed"),
                                "rename the binding that shadows the variant qualifier",
                            ));
                        }
                        self.source.push_str(qualifier);
                        self.source.push('.');
                    }
                    self.source.push_str(&variant.name);
                    match (&variant.fields, fields) {
                        (None, None) => {}
                        (Some(params), Some(args)) if params.len() == args.len() => {
                            self.source.push('(');
                            for (i, (param, (key, arg))) in params.iter().zip(args).enumerate() {
                                if key != &param.name {
                                    return Err(Refusal::new(
                                        format!("unknown payload field `{key}` of `{name}`"),
                                        "supply the declared payload fields in order",
                                    ));
                                }
                                if i > 0 {
                                    self.source.push_str(", ");
                                }
                                self.source.push_str(&param.name);
                                self.source.push_str(" = ");
                                self.value(arg, param.ty, depth + 1)?;
                            }
                            self.source.push(')');
                        }
                        _ => {
                            return Err(Refusal::new(
                                format!("variant `{name}` has the wrong payload"),
                                "supply the payload declared for the variant",
                            ));
                        }
                    }
                }
                _ => {
                    return Err(Refusal::new(
                        format!("the {} value does not fit the declared type", kind(value)),
                        "supply a value of the declared field type",
                    ));
                }
            }
            Ok(())
        })
    }
}

fn relative_path(document: &RelPath, target: &str) -> String {
    let dir = document.dir();
    let parts: Vec<_> = target.split('/').filter(|p| !p.is_empty()).collect();
    let common = dir.iter().zip(&parts).take_while(|(a, b)| a == b).count();
    let mut steps = vec![".."; dir.len() - common];
    if steps.is_empty() {
        steps.push(".");
    }
    steps.extend_from_slice(&parts[common..]);
    steps.join("/")
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::None => "none",
        Value::Bool(_) => "boolean",
        Value::Int(_) => "integer",
        Value::Float(_) => "float",
        Value::Str(_) => "string",
        Value::Bytes(_) => "bytes",
        Value::Path { .. } => "path",
        Value::Symbol { .. } => "host symbol",
        Value::Ref(_) => "reference",
        Value::List(_) => "list",
        Value::Set(_) => "set",
        Value::Map(_) => "map",
        Value::Struct { .. } => "struct",
        Value::Variant { .. } => "variant",
    }
}
