//! The value of a root struct from a data document.

use std::borrow::Cow;
use std::path::PathBuf;

use super::finish::Symbol;
use super::input::{Failure, Input};
use super::merge::{SpanBuilder, SpanNode, SpanTree};
use super::parse::{KEY, NO_TIME, NODE, Shorthands};
use super::{Eval, Evaluated, Priority, R, grow};
use crate::call::CallOptions;
use crate::check::decls::TypeItem;
use crate::check::suggest::did_you_mean;
use crate::check::types::{StructId, Type, TypeId};
use crate::check::{Checked, FileId, load};
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic, NamedSource};
use crate::document::toml::read as read_toml;
use crate::document::{Data, Node, Unread};
use crate::span::{SourceSpan, Span};
use crate::value::Value;

/// The format of a [`Document`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DocumentFormat {
    /// TOML 1.1.
    Toml,
}

/// A data document that [`Checked::eval_document`] reads.
#[derive(Debug, Clone)]
pub struct Document {
    format: DocumentFormat,
    name: PathBuf,
    text: String,
    /// The structs and fields of the short forms.
    shorthands: Vec<(String, String)>,
}

impl Document {
    /// Returns the document `text`. Messages call it `name`, which can be any
    /// path, because nothing looks it up.
    pub fn new(format: DocumentFormat, name: impl Into<PathBuf>, text: impl Into<String>) -> Self {
        Self {
            format,
            name: name.into(),
            text: text.into(),
            shorthands: Vec::new(),
        }
    }

    /// Lets a value that is no table stand for a struct named `structure` in
    /// which only `field` is set, wherever the document has such a struct.
    ///
    /// The field must not hold a struct or a map, and every other field that a
    /// document can set needs a default or an `Option` type. A struct has at
    /// most one shorthand.
    #[must_use]
    pub fn shorthand(mut self, structure: impl Into<String>, field: impl Into<String>) -> Self {
        self.shorthands.push((structure.into(), field.into()));
        self
    }
}

/// The start of a file, for an error that has no place in it.
const START: Span = Span { start: 0, end: 0 };

impl Checked {
    /// Evaluates a data document as the value of the root struct, under `opts`
    /// as [`Checked::eval`] takes them.
    ///
    /// The document gives the value that `parseToml` gives for its text at the
    /// type of the root struct. The statements of the entries do not run,
    /// and the top-level `let` bindings are evaluated for each document. One
    /// checked schema serves any number of documents. The spans of the result
    /// and of the errors point into the document, and its declared defaults
    /// keep their places in the schema.
    ///
    /// # Errors
    ///
    /// Returns the errors of a program that does not check, and `E0710` for a
    /// library root. A shorthand that names no struct or no field is `E0302`,
    /// and one that cannot work is `E0809`. A document that is larger than the
    /// host allows for a source file is `E0706`, and one that breaks the rules
    /// of its format or holds a date or a time is `E0809`.
    ///
    /// All names and types that are wrong are reported together: an unknown
    /// key or variant with `E0302`, a value of another type with `E0401`, a
    /// missing field with `E0801`, an invalid symbol with `E0613` and a field
    /// that the root leaves opaque with `E0619`. When
    /// there are none, every value that violates a refinement is `E0803`, and
    /// every `check` clause that fails is `E0806`. The checks of a struct with
    /// a violation inside are left out. Evaluating the defaults and the checks
    /// can fail as [`Checked::eval`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Document, DocumentFormat, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source};
    ///
    /// let mut host = Host::new(MemoryLoader::new());
    /// let schema = "struct Mount { path: Str, writable: Bool = false }\n\
    ///               struct Settings { jobs: Int where 1..=64 = 4, mounts: List<Mount> = [] }\n";
    /// host.prelude.push(Source::new("schema.stav", schema));
    /// let root = RootSpec::new("Settings", Vec::new(), vec![ImportRoot::new("app")]);
    /// let schema = stav::check(&host, &root)?;
    /// let read = |text: &str| {
    ///     let document = Document::new(DocumentFormat::Toml, "settings.toml", text)
    ///         .shorthand("Mount", "path");
    ///     schema.eval_document(&document, &Limits::default())
    /// };
    ///
    /// let settings = read("mounts = ['/srv', { path = '/tmp', writable = true }]")?;
    /// assert_eq!(
    ///     settings.to_canonical_json().unwrap(),
    ///     r#"{"jobs":4,"mounts":[{"path":"/srv","writable":false},{"path":"/tmp","writable":true}]}"#,
    /// );
    ///
    /// let errors = read("job = 8\nmounts = [1]").unwrap_err().to_string();
    /// assert!(errors.contains("`Settings` has no field `job`"));
    /// assert!(errors.contains("--> settings.toml:2:11"));
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn eval_document<'a>(
        &self,
        document: &Document,
        opts: impl Into<CallOptions<'a>>,
    ) -> Result<Evaluated, Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        let rooted = self.rooted()?;
        let refuse = |diagnostic: Diagnostic| {
            self.diagnostics([FileDiagnostic {
                file: None,
                diagnostic,
            }])
        };
        let shorthands = self.shorthands(document).map_err(|error| refuse(*error))?;
        let name = document.name.display().to_string();
        if document.text.len() > self.max_source_len {
            return Err(refuse(load::too_large(&name, self.max_source_len)));
        }
        let mut files = self.named_sources();
        let file = FileId::new(files.len());
        files.push(NamedSource {
            name,
            text: document.text.as_str().into(),
            section: None,
        });
        let mut eval = Eval::new(self, opts.into(), Some(rooted));
        let result = eval.document(document, file, rooted.1, &shorthands);
        self.evaluated(eval, result, files)
    }

    /// Finds the fields that the shorthands of `document` name, or says why one
    /// cannot work.
    fn shorthands(&self, document: &Document) -> Result<Shorthands, Box<Diagnostic>> {
        let mut found = Shorthands::new();
        for (structure, field) in &document.shorthands {
            let (s, index) = self
                .shorthand(structure, field)
                .map_err(|(code, reason, help)| {
                    let message = format!("the shorthand `{structure}.{field}` {reason}");
                    Box::new(Diagnostic::error(code, START, message).with_optional_help(help))
                })?;
            if found.insert(s, index).is_some() {
                let message = format!("`{structure}` has more than one shorthand");
                return Err(Box::new(Diagnostic::error("E0809", START, message)));
            }
        }
        Ok(found)
    }

    /// Finds the field of a shorthand, or returns the code, the reason and the
    /// help for one that cannot work.
    fn shorthand(
        &self,
        structure: &str,
        field: &str,
    ) -> Result<(StructId, usize), (&'static str, String, Option<String>)> {
        let types = &self.types;
        let s = self.named_struct(structure).ok_or_else(|| {
            let help = did_you_mean(structure, types.structs.iter().map(|def| &*def.name));
            ("E0302", "names no struct".to_owned(), help)
        })?;
        let def = types.structure(s);
        let (index, declared) = def.field(field).ok_or_else(|| {
            let visible = def.fields.iter().filter(|field| !field.hidden);
            let help = did_you_mean(field, visible.map(|field| field.name.as_str()));
            ("E0302", "names no field".to_owned(), help)
        })?;
        let unusable = |reason: String| Err(("E0809", reason, None));
        if declared.hidden {
            return unusable("names a hidden field".to_owned());
        }
        let inner = types.unwrap_option(declared.ty);
        let inner = inner.unwrap_or_else(|| types.peel(declared.ty));
        if matches!(
            types.get(inner),
            Type::Struct(_) | Type::Map(..) | Type::Param(_)
        ) {
            let shown = types.show_plain(declared.ty);
            return unusable(format!("names a `{shown}`, which a table writes too"));
        }
        let mut fields = def.fields.iter().enumerate();
        match fields.find(|(i, other)| *i != index && other.is_required(types)) {
            Some((_, other)) => {
                unusable(format!("leaves out `{}`, which has no default", other.name))
            }
            None => Ok((def.decl.unwrap_or(s), index)),
        }
    }

    /// Returns the struct that the prelude or an entry file names `name`.
    fn named_struct(&self, name: &str) -> Option<StructId> {
        let entries = self.program.entries.iter();
        let scopes = entries.filter_map(|entry| self.scopes.get(entry.index()));
        let items = scopes.map(|scope| scope.types.get(name));
        std::iter::once(self.prelude.types.get(name))
            .chain(items)
            .flatten()
            .find_map(|item| match item {
                TypeItem::Struct(s) => Some(*s),
                TypeItem::Alias(alias) => {
                    let ty = self.aliases[alias.index()].ty?;
                    self.types.as_struct(self.types.peel(ty))
                }
                _ => None,
            })
    }
}

impl Eval<'_> {
    fn document(
        &mut self,
        document: &Document,
        file: FileId,
        root: TypeId,
        shorthands: &Shorthands,
    ) -> R<(Value, SpanTree, Vec<Symbol>)> {
        self.globals_in_order(false)?;
        let at = SourceSpan { file, span: START };
        self.charge(document.text.len() as u64 / 64 + 1, at)?;
        let nothing = || Ok((Value::None, SpanTree::default(), Vec::new()));
        let DocumentFormat::Toml = document.format;
        let (node, bytes) = match read_toml(&document.text, self.value_budget()) {
            Ok(read) => read,
            Err(Unread::Refused(mut refused)) => {
                refused.code = "E0809";
                return Err(self.stop(at, *refused));
            }
            Err(Unread::TooLarge) => return Err(self.size_limit(at)),
        };
        self.allocate(bytes, at)?;
        let mut times = Vec::new();
        let mut value = self.plain(&node, at, 1, &mut times)?;
        self.conform(root, &mut value, at, shorthands)?;
        let misfits = self.misfits(root, &value, at, Input::Placed(file, &node), true)?;
        for time in &times {
            self.tables.errors.push(FileDiagnostic {
                file: Some(file),
                diagnostic: Diagnostic::error("E0809", *time, NO_TIME)
                    .with_help("write it as a string"),
            });
        }
        for misfit in misfits {
            let diagnostic = Diagnostic::error(misfit.code, misfit.span, misfit.reason);
            self.tables.errors.push(FileDiagnostic {
                file: Some(file),
                diagnostic: diagnostic.with_optional_help(misfit.help),
            });
        }
        if !self.tables.errors.is_empty() {
            return nothing();
        }
        let root = match self.document_part(root, &value, at, 0, Input::Placed(file, &node)) {
            Ok(root) => root,
            Err(Failure::Stopped(stop)) => return Err(stop),
            Err(Failure::Mismatch(reason)) => return Err(self.bug(file, START, &reason)),
        };
        if !self.tables.errors.is_empty() {
            return nothing();
        }
        self.charge_copy(&root, at)?;
        let mut symbols = Vec::new();
        let value = self.public(&root, &mut symbols)?;
        Ok((value, self.document_places(&node, file), symbols))
    }

    /// Converts a part of a document at the level `depth`, and adds the places
    /// of its dates and times to `times`.
    pub(super) fn plain(
        &mut self,
        node: &Node,
        at: SourceSpan,
        depth: u32,
        times: &mut Vec<Span>,
    ) -> R<Value> {
        if depth > self.depth {
            return Err(self.depth_stop(at));
        }
        self.charge(1, at)?;
        self.allocate(NODE, at)?;
        Ok(match &node.data {
            Data::Bool(value) => Value::Bool(*value),
            Data::Int(value) => Value::Int(*value),
            Data::Float(value) => Value::Float(*value),
            Data::Str(text) => {
                self.allocate(text.len() as u64, at)?;
                Value::Str(text.clone())
            }
            Data::Time(_) => {
                times.push(node.span);
                Value::None
            }
            Data::List(items) => {
                let items = items.iter();
                let items = items.map(|item| self.plain(item, at, depth + 1, times));
                Value::List(items.collect::<R<_>>()?)
            }
            Data::Table(entries) => {
                let mut out = Vec::with_capacity(entries.len());
                for entry in entries {
                    self.allocate(KEY + entry.key.len() as u64, at)?;
                    let value = self.plain(&entry.node, at, depth + 1, times)?;
                    out.push((entry.key.to_string(), value));
                }
                Value::Map(out)
            }
        })
    }

    /// Returns where the attributes of the root come from.
    fn document_places(&self, node: &Node, file: FileId) -> SpanTree {
        let mut builder = SpanBuilder::default();
        if let (Some(root), false) = (self.root_ty, self.without_origins) {
            let top = builder.add_node(SpanNode::default());
            self.places_inside(&mut builder, top, root, node, file);
        }
        builder.tree
    }

    /// Adds the places of the parts of the value `node` of the type `ty` to the
    /// node `slot`.
    fn places_inside(
        &self,
        builder: &mut SpanBuilder,
        slot: usize,
        ty: TypeId,
        node: &Node,
        file: FileId,
    ) {
        let types = &self.c.types;
        let ty = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        let add = |builder: &mut SpanBuilder, ty: Option<TypeId>, node: &Node| {
            let at = SourceSpan {
                file,
                span: node.span,
            };
            let place = (at, Priority::Plain, true, None);
            let slot = builder.add_placed([place], Some(Priority::Plain));
            if let Some(ty) = ty {
                grow(|| self.places_inside(builder, slot, ty, node, file));
            }
            slot
        };
        let mut children: Vec<(Cow<'_, str>, usize)> = Vec::new();
        match (types.get(ty), &node.data) {
            (Type::Struct(s), Data::Table(_)) => {
                let def = types.structure(*s);
                for field in &def.fields {
                    let key = field.name.as_str().into();
                    let written = field.output_key().and_then(|key| node.entry(key));
                    if let Some(entry) = written {
                        children.push((key, add(builder, Some(field.ty), &entry.node)));
                    } else if let Some(at) = self.declared_default(def.file, field.default) {
                        let place = (at, Priority::Declared, true, None);
                        let slot = builder.add_placed([place], Some(Priority::Declared));
                        children.push((key, slot));
                    }
                }
            }
            (Type::List(item), Data::List(items)) => {
                for (i, node) in items.iter().enumerate() {
                    children.push((i.to_string().into(), add(builder, Some(*item), node)));
                }
            }
            (Type::Map(_, item), Data::Table(entries)) => {
                for entry in entries {
                    children.push(((&*entry.key).into(), add(builder, Some(*item), &entry.node)));
                }
            }
            (Type::Data, Data::List(items)) => {
                for (i, node) in items.iter().enumerate() {
                    children.push((i.to_string().into(), add(builder, Some(ty), node)));
                }
            }
            (Type::Data, Data::Table(entries)) => {
                for entry in entries {
                    children.push(((&*entry.key).into(), add(builder, Some(ty), &entry.node)));
                }
            }
            (Type::Sum(s), Data::Table(entries)) => {
                for entry in entries {
                    let payload = add(builder, None, &entry.node);
                    let mut inside: Vec<(Cow<'_, str>, usize)> = Vec::new();
                    let variant = types.sum(*s).variant(&entry.key);
                    let params = variant.and_then(|(_, variant)| variant.fields.as_ref());
                    for param in params.into_iter().flatten() {
                        if let Some(part) = entry.node.entry(&param.name) {
                            let slot = add(builder, Some(param.ty), &part.node);
                            inside.push((param.name.as_str().into(), slot));
                        }
                    }
                    builder.add_children(payload, &mut inside);
                    children.push(((&*entry.key).into(), payload));
                }
            }
            _ => {}
        }
        builder.add_children(slot, &mut children);
    }
}

impl Eval<'_> {
    /// Returns the place of the declared default `node` of a field in `file`.
    fn declared_default(&self, file: FileId, node: Option<usize>) -> Option<SourceSpan> {
        let e = self.expr_at(self.file_unit(file)?, node?).ok()?;
        Some(SourceSpan {
            file,
            span: e.syntax().span(),
        })
    }
}

#[cfg(test)]
#[path = "document_tests.rs"]
mod tests;
