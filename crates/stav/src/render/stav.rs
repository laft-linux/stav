//! Stav source checked against the declarations of a configuration root.

use std::collections::BTreeSet;
use std::fmt::Write;
use std::path::Path;

use crate::check::builtins::{Builtin, PATH_CONSTRUCTOR, PRIORITY_MARKERS};
use crate::check::decls::TypeItem;
use crate::check::load::{File, Origin, Role, locate, reserved_source_error};
use crate::check::model::{Fact, Step};
use crate::check::questions_value;
use crate::check::types::{FieldDef, StructId, Type, TypeId, Types, VariantDef};
use crate::edition::Edition;
use crate::eval::NO_GROW_DEPTH;
use crate::token::TokenKind;
use crate::value::{Quoted, string_literal};
use crate::{
    AttrPath, Checked, Diagnostic, Diagnostics, FileDiagnostic, Limits, RelPath, SourceSpan, Span,
    Value,
};

// Small-stack callers need room for the bounded parser and formatter.
const PARSE_STACK: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Output {
    Data,
    Source,
    Expression,
}

impl Checked {
    /// Renders a complete root value as formatted Stav source at `destination`,
    /// a file of `edition`.
    ///
    /// The text means the value in a file of `edition`. A document of an
    /// edition after the first starts with its `#! edition` directive, and
    /// is checked under that edition and under the editions that the root
    /// accepts. A field name that the edition reads as a keyword is written
    /// as a quoted key.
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
    /// Host symbols use a single word when accepted, then a string literal
    /// when accepted, and otherwise their declared constructor.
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
    /// Unsupported types include references and function names. E0807 also
    /// reports a name that `edition` reads as a keyword where the text
    /// cannot quote it, such as a variant or a payload field.
    /// Returns E0732 when the root does not accept `edition`.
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
    /// use stav::{Edition, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source};
    ///
    /// let mut host = Host::new(MemoryLoader::new().with_file("app/in.stav", "port = 8080"));
    /// host.prelude.push(Source::new("schema.stav", "struct Root { port: Int }"));
    /// let root = RootSpec::new("Root", vec!["app/in.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = stav::check(&host, &root)?;
    /// let limits = Limits::default();
    /// let evaluated = checked.eval(&limits)?;
    /// let out = Path::new("app/out.stav");
    /// let source = checked.render_stav(out, evaluated.value(), &limits, Edition::FIRST)?;
    /// assert_eq!(source, "port = 8080\n");
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn render_stav(
        &self,
        destination: &Path,
        value: &Value,
        limits: &Limits,
        edition: Edition,
    ) -> Result<String, Diagnostics> {
        self.render_document(destination, value, limits, Output::Data, edition)
    }

    /// Writes an editable configuration at normal priority, for a file of
    /// `edition`.
    ///
    /// Each struct supplies its visible fields in declaration order and may
    /// omit fields that the program fills. Struct fields and labelled entries
    /// use block statements. Paths are relative to `destination`.
    /// The caller receives formatted text and chooses where to store it.
    ///
    /// # Errors
    ///
    /// Returns the checking and evaluation diagnostics of the document.
    /// Returns E0807 if a written field changes during merging, or if the
    /// schema or value cannot be written. The destination, edition and
    /// verification rules of [`Self::render_stav`] apply. A struct field
    /// whose name `edition` reads as a keyword cannot start a block, and is
    /// E0807 too.
    ///
    /// # Panics
    ///
    /// Panics in captured callbacks propagate as described in [`Self::render_stav`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use stav::{Edition, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source, Value};
    ///
    /// let mut host = Host::new(MemoryLoader::new().with_file("app/in.stav", ""));
    /// host.prelude.push(Source::new("schema.stav", "struct Root { port: Int = 80, tls: Bool = false }"));
    /// let spec = RootSpec::new("Root", vec!["app/in.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = stav::check(&host, &spec)?;
    /// let settings = Value::Struct { name: "Root".into(), fields: vec![("tls".into(), Value::Bool(true))] };
    /// let out = Path::new("app/out.stav");
    /// let source = checked.render_stav_source(out, &settings, &Limits::default(), Edition::FIRST)?;
    /// assert_eq!(source, "tls = true\n");
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn render_stav_source(
        &self,
        destination: &Path,
        value: &Value,
        limits: &Limits,
        edition: Edition,
    ) -> Result<String, Diagnostics> {
        self.render_document(destination, value, limits, Output::Source, edition)
    }

    /// Writes the value of one attribute as a Stav expression at `destination`,
    /// a file of `edition`.
    ///
    /// The expression means the value in a file of `edition`, and holds no
    /// `#! edition` directive, because it goes into a file whose directive
    /// already stands. A field name that the edition reads as a keyword is
    /// written as a quoted key.
    ///
    /// Path steps use declared field names, map keys, decimal indices and
    /// variant names as in [`crate::Evaluated::value_at`]. The host controls
    /// the names in scope where it inserts the expression and supplies any
    /// priority marker. The expression must parse inside an `exact(...)` assignment.
    /// The expression is checked at the declared type and evaluated in the prelude
    /// under the default evaluation limits with deterministic host calls.
    /// Rendering an expression does not evaluate a document.
    ///
    /// # Errors
    ///
    /// Returns E0807 if the destination is outside the import roots, the
    /// attribute is unknown or hidden, its value has no literal of the
    /// declared type, or it needs a name that `edition` reads as a keyword
    /// where the text cannot quote it.
    ///
    /// # Panics
    ///
    /// A panic in a registered symbol parser propagates to the caller.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use stav::{AttrPath, Edition, Host, ImportRoot, MemoryLoader, RootSpec, Source, Value};
    ///
    /// let mut host = Host::new(MemoryLoader::new().with_file("app/in.stav", ""));
    /// host.prelude.push(Source::new("schema.stav", "struct Root { version: Str = \"1\" }"));
    /// let spec = RootSpec::new("Root", vec!["app/in.stav".into()], vec![ImportRoot::new("app")]);
    /// let program = stav::check(&host, &spec)?;
    /// let version = Value::Str("2".into());
    /// let (out, path) = (Path::new("app/out.stav"), AttrPath::new(["version"]));
    /// let text = program.render_stav_at(out, &path, &version, Edition::FIRST)?;
    /// assert_eq!(format!("version = exact({text})"), r#"version = exact("2")"#);
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn render_stav_at(
        &self,
        destination: &Path,
        path: &AttrPath,
        value: &Value,
        edition: Edition,
    ) -> Result<String, Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        let at = self.root.map(|id| {
            let def = self.types.structure(id);
            SourceSpan {
                file: def.file,
                span: def.span,
            }
        });
        let (ty, variant) = self
            .root_ty
            .and_then(|ty| self.types.attribute_type(ty, path))
            .ok_or_else(|| {
                self.render_error(
                    at,
                    format!("there is no visible attribute `{path}`"),
                    "use a path of declared attribute names",
                )
            })?;
        if let Some(variant) = variant
            && !matches!(value, Value::Variant { name, .. } if name == &variant.name)
        {
            return Err(self.render_error(
                at,
                format!("attribute `{path}` selects variant `{}`", variant.name),
                "supply the variant named by the path",
            ));
        }
        let (root, rel) = locate(&self.spec.import_roots, destination).ok_or_else(|| {
            self.render_error(
                at,
                format!("the destination for attribute `{path}` is outside the import roots"),
                "choose a destination inside an import root",
            )
        })?;
        if let Some(at) = at {
            validate_schema(&self.types, self.types.get(self.types.peel(ty)), at).map_err(
                |(at, message, help)| {
                    self.render_error(Some(at), format!("attribute `{path}`: {message}"), &help)
                },
            )?;
        }
        let writer = Writer {
            intent: Output::Expression,
            edition,
            types: &self.types,
            checked: self,
            root,
            root_value: value,
            document: &rel,
            source: directive(edition),
            field_ends: Vec::new(),
        };
        match stacker::maybe_grow(PARSE_STACK, PARSE_STACK, || {
            writer.expression(destination, path, ty, value)
        }) {
            Ok(text) => Ok(text),
            Err(Refusal::SizeLimit) => Err(self.render_error(
                at,
                format!("the override for `{path}` exceeds the source file size limit"),
                "reduce the size of this value",
            )),
            Err(Refusal::Invalid { message, help }) => {
                Err(self.render_error(at, format!("attribute `{path}`: {message}"), &help))
            }
        }
    }

    /// Returns the name under which the program looks up its root struct `id`.
    pub(crate) fn root_name(&self, id: StructId) -> &str {
        let declared = &self.types.structure(id).name;
        self.spec.root_struct.as_deref().unwrap_or(declared)
    }

    /// Returns whether the prelude declares the root struct `id` under the
    /// name of the root, so that every document sees it.
    pub(crate) fn prelude_declares_root(&self, id: StructId) -> bool {
        match self.prelude.types.get(self.root_name(id)) {
            Some(TypeItem::Struct(s)) => *s == id,
            Some(TypeItem::Alias(a)) => {
                self.aliases[a.index()]
                    .ty
                    .and_then(|ty| self.types.as_struct(ty))
                    == Some(id)
            }
            _ => false,
        }
    }

    /// Returns whether a document writes `variant` with the name of its type,
    /// because the bare name would mean something else or give a warning. With
    /// `attribute`, the variant is the whole value of a root field.
    pub(crate) fn qualifies_variant(&self, variant: &VariantDef, attribute: bool) -> bool {
        // A binding that fits wins name resolution. One that is skipped
        // still produces W0302. Both require a qualifier here.
        let name = variant.name.as_str();
        let reserved_call = variant.fields.as_ref().is_some_and(|params| {
            name == PATH_CONSTRUCTOR
                || PRIORITY_MARKERS.contains(&name)
                || (attribute && name == Builtin::Remove.name() && params.len() == 1)
        });
        reserved_call || self.prelude.values.contains_key(name)
    }

    fn render_error(&self, at: Option<SourceSpan>, message: String, help: &str) -> Diagnostics {
        self.diagnostics([FileDiagnostic {
            file: at.map(|at| at.file),
            diagnostic: Diagnostic::error(
                "E0807",
                at.map_or(Span { start: 0, end: 0 }, |at| at.span),
                message,
            )
            .with_help(help),
        }])
    }

    fn render_document(
        &self,
        destination: &Path,
        value: &Value,
        limits: &Limits,
        intent: Output,
        edition: Edition,
    ) -> Result<String, Diagnostics> {
        stacker::maybe_grow(PARSE_STACK, PARSE_STACK, || {
            self.write_document(destination, value, limits, intent, edition)
        })
    }

    fn write_document(
        &self,
        destination: &Path,
        value: &Value,
        limits: &Limits,
        intent: Output,
        edition: Edition,
    ) -> Result<String, Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        let (Some(id), Some(ty)) = (self.root, self.root_ty) else {
            return Err(self.render_error(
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
        let root_name = self.root_name(id);
        if !self.prelude_declares_root(id) {
            return Err(self.render_error(
                Some(at),
                format!("the root `{root_name}` must be declared in the prelude"),
                "declare the root in the prelude",
            ));
        }
        let (root, rel) = locate(&self.spec.import_roots, destination).ok_or_else(|| {
            self.render_error(
                Some(at),
                "the destination path is outside the import roots".into(),
                "choose a destination inside an import root",
            )
        })?;
        validate_schema(&self.types, self.types.get(ty), at)
            .map_err(|(at, message, help)| self.render_error(Some(at), message, &help))?;
        let mut writer = Writer {
            intent,
            edition,
            types: &self.types,
            checked: self,
            root,
            root_value: value,
            document: &rel,
            source: directive(edition),
            field_ends: Vec::new(),
        };
        let Value::Struct { name, fields } = value else {
            return Err(self.render_error(
                Some(at),
                format!("the root {} value must be a struct", kind(value)),
                "pass a struct value of the checked root type",
            ));
        };
        if **name != *def.name {
            return Err(self.render_error(
                Some(at),
                format!("struct `{name}` does not match root `{}`", def.name.show()),
                "pass a value of the checked root type",
            ));
        }
        let layout_error = |errors: Vec<Diagnostic>| {
            self.render_error(
                Some(at),
                errors.first().map_or_else(
                    || "cannot format the root value".into(),
                    |first| format!("cannot format the root value: {}", first.message),
                ),
                "check the literal spellings and nesting of the root value",
            )
        };
        let source = match writer.fields(id, fields, 0, true) {
            Ok(()) => crate::format::format_bounded(&writer.source, self.max_source_len)
                .map_err(layout_error)?,
            Err(Refusal::SizeLimit) => None,
            Err(Refusal::Invalid { message, help }) => {
                return Err(self.render_error(Some(at), message, &help));
            }
        };
        let Some(source) = source else {
            let mut supplied = fields.iter().peekable();
            let visible: Vec<_> = def
                .fields
                .iter()
                .filter(|f| {
                    f.output_key().is_some_and(|key| {
                        intent == Output::Data
                            || supplied.next_if(|(name, _)| name == key).is_some()
                    })
                })
                .collect();
            let assignments: Vec<_> = visible
                .iter()
                .zip(fields)
                .map(|(field, (_, value))| {
                    let block = intent == Output::Source
                        && match value {
                            Value::Struct { .. } => true,
                            Value::Variant { .. } => field.block.is_some(),
                            Value::Map(entries) => field.block.is_some() && !entries.is_empty(),
                            _ => false,
                        };
                    (!block).then(|| writer.spelled(&field.name))
                })
                .collect();
            let index = writer.overflow_field(&assignments).map_err(layout_error)?;
            let field = visible.get(index);
            let location = field.map_or(at, |field| SourceSpan {
                file: def.file,
                span: field.span,
            });
            let label = field.map_or_else(
                || def.name.to_string(),
                |field| format!("{}.{}", def.name.show(), field.name),
            );
            return Err(self.render_error(
                Some(location),
                format!(
                    "the root value exceeds the source file size limit of {} bytes at field `{label}`",
                    self.max_source_len
                ),
                "reduce the size of the root value",
            ));
        };

        let origin = Origin::Path { root, rel };
        let nowhere = Span { start: 0, end: 0 };
        if intent == Output::Data
            && reserved_source_error(&origin, destination, nowhere).is_none()
            && self.reads_back(&source, value, limits, edition)
        {
            return Ok(source);
        }
        let entry = File {
            name: destination.display().to_string(),
            origin,
            role: Role::Entry,
            parsed: crate::parse(&source),
            proposals: Vec::new(),
            imports: Vec::new(),
            includes: Default::default(),
        };
        let checked = self.check_rendered_entry(entry);
        if let Some(errors) = checked.errors() {
            return Err(checked.rendered_symbol_errors(errors.clone()));
        }
        if let Some(warning) = checked.warnings().iter().find(|w| {
            questions_value(&w.diagnostic)
                && w.file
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
        let evaluated = checked
            .verify_rendered_value(limits)
            .map_err(|errors| checked.rendered_symbol_errors(errors))?;
        if let Some(mut steps) = difference(&self.types, ty, value, evaluated.value(), intent) {
            steps.reverse();
            let path = AttrPath::new(steps);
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

    /// Returns whether a [`crate::DataReader`] reads `value` from the document
    /// `source`, and an evaluation of it surely fits `limits`.
    ///
    /// The evaluation would then give `value` too, so it can be left out. For
    /// 1 MB of records that saves 1.7 of 2.8 billion instructions.
    fn reads_back(&self, source: &str, value: &Value, limits: &Limits, edition: Edition) -> bool {
        let prepare = || self.data_reader(edition).ok();
        let kept = self.document_reader.get_or_init(|| (edition, prepare()));
        let other;
        let reader = match kept.0 == edition {
            true => &kept.1,
            false => {
                other = prepare();
                &other
            }
        };
        let needed = reader.as_ref().and_then(|r| r.limits_for(source, value));
        needed.is_some_and(|needed| {
            needed.steps <= limits.steps
                && needed.value_bytes <= limits.value_bytes
                && needed.string_bytes <= limits.string_bytes
                && needed.collection_len <= limits.collection_len
                && needed.depth <= limits.depth.min(NO_GROW_DEPTH)
        })
    }

    fn rendered_symbol_errors(&self, mut errors: Diagnostics) -> Diagnostics {
        let (Some(id), Some(entry)) = (self.root, self.entries.first()) else {
            return errors;
        };
        let root = self.types.structure(id);
        let unit = &self.units[entry.index()];
        let tree = &self.program.file(unit.file).parsed.tree;
        for item in &mut errors.items {
            let diagnostic = &mut item.diagnostic;
            if item.file != Some(unit.file) || !matches!(diagnostic.code, "E0450" | "E0613") {
                continue;
            }
            let field = tree
                .root()
                .children()
                .find(|node| node.span().range().contains(&diagnostic.span.start))
                .and_then(|node| match unit.facts.get(node.index())? {
                    Fact::Attr(attr) => match attr.steps.first()? {
                        Step::Field(index) => root.fields.get(*index),
                        Step::Key(_) => None,
                    },
                    Fact::Block(block) => root.fields.get(block.field),
                    _ => None,
                });
            if let Some(field) = field {
                diagnostic.code = "E0807";
                diagnostic.message = format!(
                    "field `{}.{}`: {}",
                    root.name.show(),
                    field.name,
                    diagnostic.message
                );
            }
        }
        errors
    }
}

/// Returns the first difference, collecting steps from the leaf to the root.
fn difference(
    types: &Types,
    ty: TypeId,
    expected: &Value,
    actual: &Value,
    intent: Output,
) -> Option<Vec<String>> {
    let schema = types.get(types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty)));
    let child = |key: &str, inner, left, right| {
        crate::eval::grow(|| difference(types, inner, left, right, intent)).map(|mut path| {
            path.push(key.to_owned());
            path
        })
    };
    match (expected, actual) {
        (
            Value::Struct { name, fields },
            Value::Struct {
                name: other,
                fields: result,
            },
        ) if name == other => {
            let Type::Struct(id) = schema else {
                return Some(vec![]);
            };
            let mut supplied = fields.iter().peekable();
            let mut result = result.iter();
            for field in &types.structure(*id).fields {
                let Some(key) = field.output_key() else {
                    continue;
                };
                let left = supplied.next_if(|(k, _)| k == key);
                let right = result.next();
                if intent == Output::Source && left.is_none() {
                    continue;
                }
                let (Some((_, left)), Some((k, right))) = (left, right) else {
                    return Some(vec![field.name.clone()]);
                };
                if k != key {
                    return Some(vec![field.name.clone()]);
                }
                if let Some(path) = child(&field.name, field.ty, left, right) {
                    return Some(path);
                }
            }
            None
        }
        (Value::List(a), Value::List(b)) | (Value::Set(a), Value::Set(b)) => {
            let inner = match schema {
                Type::List(t) | Type::Set(t) => *t,
                _ => TypeId::DATA,
            };
            for (i, (left, right)) in a.iter().zip(b).enumerate() {
                if let Some(mut path) = difference(types, inner, left, right, intent) {
                    path.push(i.to_string());
                    return Some(path);
                }
            }
            (a.len() != b.len()).then(|| vec![a.len().min(b.len()).to_string()])
        }
        (Value::Map(a), Value::Map(b)) => {
            let inner = match schema {
                Type::Map(_, t) => *t,
                _ => TypeId::DATA,
            };
            for ((key, left), (k, right)) in a.iter().zip(b) {
                if key != k {
                    return Some(vec![k.clone()]);
                }
                if let Some(path) = child(key, inner, left, right) {
                    return Some(path);
                }
            }
            b.get(a.len())
                .or_else(|| a.get(b.len()))
                .map(|(k, _)| vec![k.clone()])
        }
        (
            Value::Variant {
                ty: t,
                name,
                fields: Some(a),
            },
            Value::Variant {
                ty: u,
                name: n,
                fields: Some(b),
            },
        ) if t == u && n == name => {
            let Type::Sum(id) = schema else {
                return Some(vec![]);
            };
            let Some(params) = types
                .sum(*id)
                .variant(name)
                .and_then(|(_, v)| v.fields.as_ref())
            else {
                return Some(vec![]);
            };
            for (((key, left), (_, right)), param) in a.iter().zip(b).zip(params) {
                if let Some(mut path) = child(key, param.ty, left, right) {
                    path.push(name.clone());
                    return Some(path);
                }
            }
            None
        }
        _ => (expected != actual).then(Vec::new),
    }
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
                            format!(
                                "hidden field `{}.{}` has no default",
                                def.name.show(),
                                field.name
                            ),
                            format!("give `{}.{}` a default", def.name.show(), field.name),
                        ));
                    }
                    if field.opaque {
                        return Err((
                            at,
                            format!(
                                "field `{}.{}` has an opaque type",
                                def.name.show(),
                                field.name
                            ),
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
            | Type::Path
            | Type::Symbol(_) => {}
            other => {
                let why = match other {
                    Type::Ref(id) => format!(
                        "a reference to `{}` requires a target",
                        types.structure(*id).name.show()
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

/// Returns the attribute key that names the field `name` in a file of
/// `edition`, a string literal when the edition reads the name as a keyword.
pub(crate) fn field_key(name: &str, edition: Edition) -> String {
    match TokenKind::keyword(name, edition) {
        Some(_) => string_literal(name),
        None => name.to_owned(),
    }
}

/// Returns whether a document writes the value of a root field of type `ty`
/// inside `exact(...)`, where `ty` has no `Option` or refinement at its top.
pub(crate) fn takes_exact(types: &Types, ty: &Type) -> bool {
    match ty {
        Type::List(_) | Type::Map(_, _) | Type::Set(_) | Type::Struct(_) | Type::Data => true,
        Type::Sum(id) => !types.sum(*id).is_nullary(),
        _ => false,
    }
}

/// Returns the first line of a document of `edition`: its `#! edition`
/// directive after the first edition, and nothing for the first.
pub(crate) fn directive(edition: Edition) -> String {
    match edition == Edition::FIRST {
        true => String::new(),
        false => format!("#! edition {}\n", edition.number()),
    }
}

struct Writer<'a> {
    intent: Output,
    /// The edition of the file that the text goes into.
    edition: Edition,
    types: &'a Types,
    checked: &'a Checked,
    root: usize,
    root_value: &'a Value,
    document: &'a RelPath,
    source: String,
    field_ends: Vec<usize>,
}

impl Writer<'_> {
    fn expression(
        mut self,
        destination: &Path,
        path: &AttrPath,
        ty: TypeId,
        value: &Value,
    ) -> Result<String, Refusal> {
        let key = self.spelled(path.keys().first().map_or("value", String::as_str));
        self.source.push_str(&key);
        self.source.push_str(" = exact(");
        let start = self.source.len();
        self.value(value, ty, 1, true)?;
        let end = self.source.len();
        self.source.push_str(")\n");
        if self.source.len() > self.checked.max_source_len {
            return Err(Refusal::SizeLimit);
        }
        let entry = File {
            name: destination.display().to_string(),
            origin: Origin::Path {
                root: self.root,
                rel: self.document.clone(),
            },
            role: Role::Entry,
            parsed: crate::parse(&self.source),
            proposals: Vec::new(),
            imports: Vec::new(),
            includes: Default::default(),
        };
        self.checked
            .verify_rendered_expression(entry, path, value)
            .map_err(|reason| {
                Refusal::new(
                    reason,
                    "supply a value that reads back at the declared type",
                )
            })?;
        self.source.truncate(end);
        Ok(self.source.split_off(start))
    }

    /// Returns whether the edition of the text reads `name` as a keyword.
    fn reserved(&self, name: &str) -> bool {
        TokenKind::keyword(name, self.edition).is_some()
    }

    /// Returns the attribute key that names the field `name`, a string
    /// literal when the edition reads the name as a keyword.
    fn spelled(&self, name: &str) -> String {
        field_key(name, self.edition)
    }

    /// Refuses `name`, the name of `what` at a place where the text cannot
    /// quote it, when the edition reads it as a keyword.
    fn unquoted(&self, what: &str, name: &str) -> Result<(), Refusal> {
        match self.reserved(name) {
            true => Err(Refusal::new(
                format!(
                    "{what} `{name}` is a keyword of edition {}, which cannot be quoted here",
                    self.edition.number()
                ),
                format!("rename `{name}`, or write the text for an earlier edition"),
            )),
            false => Ok(()),
        }
    }

    /// Returns how many bytes the size limit of the host leaves.
    fn remaining(&self) -> usize {
        self.checked
            .max_source_len
            .saturating_sub(self.source.len())
    }

    /// Finds the first field whose formatted assignment crosses the limit.
    fn overflow_field(&self, assignments: &[Option<String>]) -> Result<usize, Vec<Diagnostic>> {
        let mut low = 0;
        let mut high = self.field_ends.len();
        while low < high {
            let mid = low + (high - low) / 2;
            let mut prefix = self.source[..self.field_ends[mid]].to_owned();
            let mut limit = self.checked.max_source_len;
            // Complete the final alignment run with its widest key. Its own
            // assignment has no padding, so its exact size can be discounted.
            if assignments[mid].is_some() {
                let before = assignments[..=mid].iter().rev().map_while(Option::as_deref);
                let after = assignments[mid + 1..].iter().map_while(Option::as_deref);
                if let Some(widest) = before.chain(after).max_by_key(|name| name.chars().count()) {
                    let extra = format!("{widest} = 0\n");
                    limit += extra.len();
                    prefix.push_str(&extra);
                }
            }
            if crate::format::format_bounded(&prefix, limit)?.is_some() {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        Ok(low)
    }

    fn end_root_field(&mut self) -> Result<(), Refusal> {
        self.source.push('\n');
        if self.source.len() > self.checked.max_source_len {
            return Err(Refusal::SizeLimit);
        }
        self.field_ends.push(self.source.len());
        Ok(())
    }

    fn quoted(&mut self, text: &str) -> Result<(), Refusal> {
        let too_large = || {
            Refusal::new(
                "the quoted text exceeds the source file size limit",
                "shorten the text or its relative path spelling",
            )
        };
        if text.len() >= self.checked.max_source_len {
            if self.intent == Output::Source || super::reject_bytes(self.root_value).is_err() {
                return Err(Refusal::SizeLimit);
            }
            return Err(too_large());
        }
        if text.len() > self.remaining() {
            return Err(Refusal::SizeLimit);
        }
        write!(self.source, "{}", Quoted(text)).map_err(|_| too_large())?;
        if self.source.len() > self.checked.max_source_len {
            return Err(Refusal::SizeLimit);
        }
        Ok(())
    }

    fn fields(
        &mut self,
        id: StructId,
        fields: &[(String, Value)],
        depth: usize,
        statements: bool,
    ) -> Result<(), Refusal> {
        let def = self.types.structure(id);
        let mut visible = def
            .fields
            .iter()
            .filter_map(|f| f.output_key().map(|key| (key, f)));
        for (i, (key, value)) in fields.iter().enumerate() {
            let field = if self.intent == Output::Source {
                visible.find(|(expected, _)| *expected == key)
            } else {
                visible.next().filter(|(expected, _)| *expected == key)
            };
            let Some((_, field)) = field else {
                return Err(Refusal::new(
                    format!(
                        "field `{key}` does not match the declared fields of `{}`",
                        def.name.show()
                    ),
                    "supply the visible output keys in declaration order",
                ));
            };
            if depth > 0 && i > 0 {
                self.source.push_str(", ");
            }
            // A nested map default can contribute keys even if this field has no default.
            let ty = self
                .types
                .unwrap_option(field.ty)
                .unwrap_or_else(|| self.types.peel(field.ty));
            if self.intent == Output::Source && statements && self.block(field, ty, value, depth)? {
                if depth == 0 {
                    self.end_root_field()?;
                }
                continue;
            }
            let key = self.spelled(&field.name);
            self.source.push_str(&key);
            self.source.push_str(" = ");
            let exact = self.intent == Output::Data
                && depth == 0
                && takes_exact(self.types, self.types.get(ty));
            if exact {
                if self.checked.prelude.values.contains_key("exact") {
                    return Err(Refusal::new(
                        format!(
                            "field `{}.{}` cannot be written because the priority marker `exact` is shadowed",
                            def.name.show(),
                            field.name
                        ),
                        "rename the binding that shadows `exact`",
                    ));
                }
                self.source.push_str("exact(");
            }
            self.value(value, field.ty, depth + 1, statements)
                .map_err(|why| match why {
                    Refusal::Invalid { message, help } => Refusal::new(
                        format!("field `{}.{}`: {}", def.name.show(), field.name, message),
                        help,
                    ),
                    Refusal::SizeLimit => Refusal::SizeLimit,
                })?;
            if exact {
                self.source.push(')');
            }
            if depth == 0 {
                self.end_root_field()?;
            }
        }
        if self.intent != Output::Source
            && let Some((key, _)) = visible.next()
        {
            return Err(Refusal::new(
                format!("struct `{}` is missing field `{key}`", def.name.show()),
                "supply every visible struct field",
            ));
        }
        Ok(())
    }

    fn block(
        &mut self,
        field: &FieldDef,
        ty: TypeId,
        value: &Value,
        depth: usize,
    ) -> Result<bool, Refusal> {
        match (field.block.as_deref(), self.types.get(ty), value) {
            (None, Type::Struct(id), Value::Struct { name, fields })
                if **name == *self.types.structure(*id).name =>
            {
                self.unquoted("block field", &field.name)?;
                self.source.push_str(&field.name);
                self.block_body(*id, fields, depth + 1)?;
            }
            (Some(kind), Type::Sum(id), Value::Variant { ty, name, fields }) => {
                let sum = self.types.sum(*id);
                let Some((_, variant)) = sum.variant(name).filter(|_| **ty == *sum.name) else {
                    return Ok(false);
                };
                self.unquoted("the block kind", kind)?;
                self.unquoted("variant", name)?;
                self.source.push_str(kind);
                self.source.push(' ');
                self.source.push_str(name);
                self.source.push_str(" {");
                self.payload(variant, fields.as_deref(), depth + 1, true)?;
                self.source.push('}');
            }
            (Some(kind), Type::Map(_, element), Value::Map(entries)) if !entries.is_empty() => {
                let Some(id) = self.types.as_struct(*element) else {
                    return Ok(false);
                };
                for (i, (label, item)) in entries.iter().enumerate() {
                    if i > 0 {
                        self.source.push_str(", ");
                    }
                    let Value::Struct { name, fields } = item else {
                        return Err(Refusal::new(
                            format!("block `{kind}` requires a struct"),
                            "supply a struct of the declared type",
                        ));
                    };
                    if **name != *self.types.structure(id).name {
                        return Err(Refusal::new(
                            format!("struct `{name}` does not match block `{kind}`"),
                            "supply a struct of the declared type",
                        ));
                    }
                    self.unquoted("the block kind", kind)?;
                    self.source.push_str(kind);
                    self.source.push(' ');
                    if label.len() > self.remaining() {
                        return Err(Refusal::SizeLimit);
                    }
                    if matches!(
                        crate::lexer::single_token(label),
                        Some(crate::TokenKind::Ident | crate::TokenKind::TypeIdent)
                    ) && !self.reserved(label)
                    {
                        self.source.push_str(label);
                    } else {
                        self.quoted(label)?;
                    }
                    self.block_body(id, fields, depth + 1)?;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn payload(
        &mut self,
        variant: &VariantDef,
        fields: Option<&[(String, Value)]>,
        depth: usize,
        statements: bool,
    ) -> Result<(), Refusal> {
        let (params, args) = match (variant.fields.as_deref(), fields) {
            (None, None) => return Ok(()),
            (Some(params), Some(args)) if params.len() == args.len() => (params, args),
            _ => {
                return Err(Refusal::new(
                    format!("variant `{}` has the wrong payload", variant.name),
                    "supply the payload declared for the variant",
                ));
            }
        };
        for (i, (param, (key, arg))) in params.iter().zip(args).enumerate() {
            if key != &param.name {
                return Err(Refusal::new(
                    format!("unknown payload field `{key}` of `{}`", variant.name),
                    "supply the declared payload fields in order",
                ));
            }
            if i > 0 {
                self.source.push_str(", ");
            }
            if statements
                && let Value::Struct { name, fields } = arg
                && let Some(id) = self
                    .types
                    .as_struct(self.types.unwrap_option(param.ty).unwrap_or(param.ty))
                && **name == *self.types.structure(id).name
            {
                self.unquoted("payload field", &param.name)?;
                self.source.push_str(&param.name);
                self.block_body(id, fields, depth + 1)?;
                continue;
            }
            if statements {
                let key = self.spelled(&param.name);
                self.source.push_str(&key);
            } else {
                self.unquoted("payload field", &param.name)?;
                self.source.push_str(&param.name);
            }
            self.source.push_str(" = ");
            self.value(arg, param.ty, depth + 1, statements)?;
        }
        Ok(())
    }

    fn block_body(
        &mut self,
        id: StructId,
        fields: &[(String, Value)],
        depth: usize,
    ) -> Result<(), Refusal> {
        if depth > crate::MAX_DEPTH {
            return Err(Refusal::new(
                "the block exceeds the source file limits",
                "reduce the nesting depth of this value",
            ));
        }
        self.source.push_str(" {");
        crate::eval::grow(|| self.fields(id, fields, depth, true))?;
        self.source.push('}');
        if self.source.len() > self.checked.max_source_len {
            return Err(Refusal::SizeLimit);
        }
        Ok(())
    }

    fn value(
        &mut self,
        value: &Value,
        ty: TypeId,
        depth: usize,
        attribute: bool,
    ) -> Result<(), Refusal> {
        let ty = if matches!(value, Value::None) {
            self.types.peel(ty)
        } else {
            self.types
                .unwrap_option(ty)
                .unwrap_or_else(|| self.types.peel(ty))
        };
        self.literal(value, self.types.get(ty), depth, attribute)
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
            | (Value::Symbol { .. }, Type::Symbol(_))
            | (Value::Path { .. }, Type::Path)
            | (Value::Variant { .. }, Type::Sum(_)) => {
                return self.value(item, element, depth, false);
            }
            // These literals can have a more specific refusal even at the wrong type.
            (Value::Path { .. } | Value::Symbol { .. } | Value::Ref(_), _) => {
                self.literal(item, expected, depth, false)?;
            }
            (Value::Float(n), _) if !n.is_finite() => self.literal(item, expected, depth, false)?,
            _ => {}
        }
        Err(Refusal::new(
            format!(
                "set element at index {index} must have type `{}`, found {}",
                self.types.show(element),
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
            (Value::Symbol { text: a, .. }, Value::Symbol { text: b, .. }) => a < b,
            (Value::Path { rel: a, .. }, Value::Path { rel: b, .. }) => a < b,
            (Value::Variant { name: a, .. }, Value::Variant { name: b, .. }) => {
                let Type::Sum(id) = element else { return false };
                let sum = self.types.sum(*id);
                matches!((sum.variant(a), sum.variant(b)), (Some((i, _)), Some((j, _))) if i < j)
            }
            _ => false,
        })
    }

    fn literal(
        &mut self,
        value: &Value,
        expected: &Type,
        depth: usize,
        attribute: bool,
    ) -> Result<(), Refusal> {
        if self.source.len() > self.checked.max_source_len {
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
                (Value::None, Type::Option(_) | Type::Data) => self.source.push_str("none"),
                (Value::Bool(b), Type::Bool | Type::Data) => {
                    self.source.push_str(if *b { "true" } else { "false" })
                }
                // The positive magnitude of the smallest integer exceeds the literal range.
                (Value::Int(i64::MIN), Type::Int | Type::Data) => {
                    self.source.push_str("(-9223372036854775807 - 1)")
                }
                (Value::Int(n), Type::Int | Type::Data) => self.source.push_str(&n.to_string()),
                (Value::Float(n), Type::Float | Type::Data) if n.is_finite() => {
                    if *n == 0.0 && self.intent != Output::Expression {
                        self.source.push_str("0.0");
                    } else {
                        self.source.push_str(&format!("{n:?}"));
                    }
                }
                (Value::Float(n), _) if !n.is_finite() => {
                    return Err(Refusal::new(
                        "a non-finite float has no literal",
                        "supply a finite float",
                    ));
                }
                (Value::Bytes(bytes), Type::Bytes | Type::Data) => {
                    let remaining = self.remaining();
                    if bytes.len() > remaining || crate::bytes::literal_len(bytes) > remaining {
                        return Err(Refusal::SizeLimit);
                    }
                    self.source.push_str(&crate::bytes::literal(bytes));
                }
                (Value::Str(s), Type::Str | Type::Data) => self.quoted(s)?,
                (Value::Path { root, rel }, _) => {
                    if root != self.checked.spec.import_roots[self.root].path()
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
                    if self.intent == Output::Expression
                        && !matches!(expected, Type::Data | Type::Path)
                    {
                        return Err(Refusal::new(
                            "the path does not fit the declared type",
                            "supply a value of the declared field type",
                        ));
                    }
                    self.source.push_str("path(");
                    self.quoted(&path)?;
                    self.source.push(')');
                }
                (Value::Symbol { ty, text }, Type::Symbol(id)) => {
                    let symbol = &self.types.symbols[id.index()];
                    if ty != &symbol.name {
                        return Err(Refusal::new(
                            format!("host symbol `{ty}` does not match `{}`", symbol.name),
                            "supply a symbol of the declared type",
                        ));
                    }
                    if text.len() > self.remaining() {
                        return Err(Refusal::SizeLimit);
                    }
                    if symbol.words && crate::lexer::is_symbol_word(text) && !self.reserved(text) {
                        self.source.push_str(text);
                    } else if symbol.strings {
                        self.quoted(text)?;
                    } else {
                        let name = symbol.constructor.as_str();
                        if !matches!(
                            crate::lexer::single_token(name),
                            Some(crate::TokenKind::Ident | crate::TokenKind::TypeIdent)
                        ) || self.reserved(name)
                        {
                            return Err(Refusal::new(
                                format!("the constructor of `{ty}` cannot be called as `{name}`"),
                                "use an identifier for the symbol constructor",
                            ));
                        }
                        self.source.push_str(name);
                        self.source.push('(');
                        self.quoted(text)?;
                        self.source.push(')');
                    }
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
                        self.value(item, inner, depth + 1, false)?;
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
                        self.value(item, inner, depth + 1, false)?;
                    }
                    self.source.push('}');
                }
                (Value::Struct { name, fields }, Type::Struct(id)) => {
                    let expected = &self.types.structure(*id).name;
                    if **name != **expected {
                        return Err(Refusal::new(
                            format!(
                                "struct `{name}` does not match `{expected}`",
                                expected = expected.show()
                            ),
                            "supply a struct of the declared type",
                        ));
                    }
                    self.source.push('{');
                    self.fields(*id, fields, depth, false)?;
                    self.source.push('}');
                }
                (Value::Variant { ty, name, fields }, Type::Sum(id)) => {
                    let sum = self.types.sum(*id);
                    let Some((_, variant)) = sum.variant(name).filter(|_| **ty == *sum.name) else {
                        return Err(Refusal::new(
                            format!(
                                "variant `{ty}.{name}` does not belong to `{}`",
                                sum.name.show()
                            ),
                            "use a variant of the declared sum type",
                        ));
                    };
                    if self.checked.qualifies_variant(variant, attribute) {
                        let qualifier = &self.types.sum(sum.decl.unwrap_or(*id)).name;
                        if self.checked.prelude.values.contains_key(&**qualifier) {
                            return Err(Refusal::new(
                                format!(
                                    "the variant qualifier `{qualifier}` is shadowed",
                                    qualifier = qualifier.show()
                                ),
                                "rename the binding that shadows the variant qualifier",
                            ));
                        }
                        self.source.push_str(qualifier);
                        self.source.push('.');
                    }
                    self.unquoted("variant", &variant.name)?;
                    self.source.push_str(&variant.name);
                    if variant.fields.is_some() {
                        self.source.push('(');
                    }
                    self.payload(variant, fields.as_deref(), depth, false)?;
                    if variant.fields.is_some() {
                        self.source.push(')');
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
