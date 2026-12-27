//! Renaming a declaration in every file of a program without changing what
//! the program means.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::builtins::Builtin;
use super::decls::GlobalKind;
use super::load::{self, FileId, Origin};
use super::model::{Callee, Fact, Meaning};
use super::references::Occurrence;
use super::{Checked, check_unstopped};
use crate::ast;
use crate::diagnostic::Severity;
use crate::parser::parse;
use crate::span::{SourceSpan, Span};
use crate::syntax::NodeKind;
use crate::token::TokenKind;

/// The text between the name of a field and the name that gives its value.
const BINDS: &str = " = ";

/// A change of the text of one file of a checked program.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Edit {
    /// The file to change.
    pub file: FileId,
    /// The bytes to replace, in the text that was checked. An empty span
    /// inserts.
    pub span: Span,
    /// The text to put there.
    pub text: String,
}

/// Why a declaration cannot be renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameError {
    /// The reason, which starts lowercase and has no trailing period.
    pub message: String,
    /// The place in the text that was checked that stands in the way, when
    /// there is one.
    pub place: Option<SourceSpan>,
}

impl fmt::Display for RenameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RenameError {}

fn refuse<T>(message: impl Into<String>, place: Option<SourceSpan>) -> Result<T, RenameError> {
    Err(RenameError {
        message: message.into(),
        place,
    })
}

/// What a renamed name declares, as far as the rules for renaming differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// A binding or a parameter.
    Binding,
    Function,
    ImportAlias,
    /// A struct or a sum type.
    Type,
}

/// The edits of a rename, by the name that each one renames.
pub(super) type Edits = BTreeMap<(FileId, Span), Edit>;

impl Checked {
    /// Returns the declaration that a rename of the name at the byte
    /// `offset` of `file` renames, as [`Occurrence::declaration`] gives it.
    /// The offset may also be the end of the name.
    ///
    /// The `level` of `Heading { level }` names a field and a binding. The
    /// declaration is then that of the binding, because fields cannot be
    /// renamed.
    ///
    /// # Errors
    ///
    /// Returns the reason when no name there can be renamed.
    pub fn rename_target(&self, file: FileId, offset: usize) -> Result<SourceSpan, RenameError> {
        let mut refused = None;
        let mut found = BTreeSet::new();
        for name in self.occurrences(file) {
            if !(name.span.start..=name.span.end).contains(&offset) {
                continue;
            }
            match self.renamed_kind(name.declaration) {
                Ok(_) => {
                    found.insert(name.declaration);
                }
                Err(error) => refused = Some(error),
            }
        }
        match (found.pop_first(), refused) {
            (Some(_), _) if !found.is_empty() => {
                refuse("the name belongs to more than one declaration", None)
            }
            (Some(declaration), _) => Ok(declaration),
            (None, Some(error)) => Err(error),
            (None, None) => refuse("no declaration of this program has a name here", None),
        }
    }

    /// Returns the edits that rename what `declaration` declares to `name`,
    /// in every file of the program, ordered by file and place. A file that
    /// the program reads in several roles is given once, under its first
    /// [`FileId`].
    ///
    /// Bindings, parameters, functions, structs, sum types and import
    /// aliases can be renamed. Where a name also stands for a field that
    /// keeps its name, the short form is written out: with a renamed
    /// binding `level`, `Heading { level }` becomes
    /// `Heading { level = rank }`.
    ///
    /// The edited program is checked again before the edits are returned.
    /// Every name in it belongs to the declaration that it belonged to
    /// before, so the program evaluates to the same value. New warnings are
    /// no reason to refuse.
    ///
    /// # Errors
    ///
    /// Returns the reason when the program has errors or holds code that
    /// was not checked, when the declaration cannot be renamed, such as a
    /// field, the root struct or a declaration of the host, when `name` is
    /// no name or is a keyword, when the edited program has errors or gives
    /// a name another meaning, and when the program may read the name from
    /// data or write it into its value.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec, analyze};
    ///
    /// let source = "struct Root { port: Int }\nlet base = 80\nport = base + 1\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = analyze(&host, &root);
    /// let file = checked.files().next().unwrap().0;
    /// let declaration = checked.rename_target(file, source.find("base").unwrap())?;
    /// let edits = checked.rename(declaration, "first")?;
    /// let places: Vec<usize> = edits.iter().map(|edit| edit.span.start).collect();
    /// assert_eq!(places, [30, 47]);
    /// assert!(checked.rename(declaration, "let").is_err());
    /// # Ok::<(), stav::RenameError>(())
    /// ```
    pub fn rename(&self, declaration: SourceSpan, name: &str) -> Result<Vec<Edit>, RenameError> {
        let kind = self.renamed_kind(declaration)?;
        if self.text_at(declaration) == name {
            return Ok(Vec::new());
        }
        let (edits, _) = self.renamed(kind, declaration, name)?;
        Ok(edits.into_values().collect())
    }

    /// Returns the edits that rename the `kind` that `declaration` declares
    /// to `name`, which is another name, with the edited program.
    pub(super) fn renamed(
        &self,
        kind: Kind,
        declaration: SourceSpan,
        name: &str,
    ) -> Result<(Edits, Checked), RenameError> {
        let old = self.text_at(declaration);
        let mut chars = name.chars();
        if !chars.next().is_some_and(crate::lexer::is_ident_start)
            || !name.bytes().all(crate::lexer::is_ident_char)
            || name == "_"
        {
            return refuse(format!("`{name}` is not a name"), None);
        }
        if kind == Kind::Type {
            if !name.starts_with(|c: char| c.is_ascii_uppercase()) {
                return refuse("the name of a type starts with an uppercase letter", None);
            }
            self.check_host_names(old, name)?;
        }
        let edits = self.rename_edits(declaration, name);
        for edit in edits.values() {
            let place = SourceSpan {
                file: edit.file,
                span: edit.span,
            };
            if !matches!(self.program.file(edit.file).origin, Origin::Path { .. }) {
                return refuse(
                    "a file outside the program's own uses the name",
                    Some(place),
                );
            }
            let edition = self.edition(edit.file);
            if edition.is_some_and(|edition| TokenKind::keyword(name, edition).is_some()) {
                return refuse(format!("`{name}` is a keyword"), Some(place));
            }
        }
        let after = self.verify(declaration, name, &edits)?;
        Ok((edits, after))
    }

    pub(super) fn text_at(&self, at: SourceSpan) -> &str {
        self.source(at.file)
            .and_then(|text| text.get(at.span.range()))
            .unwrap_or_default()
    }

    /// Returns the first of the files that were read from where `file` was,
    /// which are its roles.
    pub(super) fn first_file(&self, file: FileId) -> FileId {
        let files = &self.program.files;
        let origin = &files[file.index()].origin;
        let first = files.iter().position(|other| other.origin == *origin);
        first.map_or(file, FileId::new)
    }

    pub(super) fn same_declaration(&self, a: SourceSpan, b: SourceSpan) -> bool {
        a.span == b.span && self.first_file(a.file) == self.first_file(b.file)
    }

    /// Returns what the name at `declaration` declares, or why it cannot be
    /// renamed to anything.
    pub(super) fn renamed_kind(&self, declaration: SourceSpan) -> Result<Kind, RenameError> {
        let SourceSpan { file, span } = declaration;
        let Some(declaring) = self.program.files.get(file.index()) else {
            return refuse("the program has no such file", None);
        };
        match &declaring.origin {
            Origin::Path { .. } => {}
            Origin::Std(name) => {
                return refuse(format!("the module `std/{name}` declares the name"), None);
            }
            Origin::Package { name, .. } => {
                return refuse(format!("the package `{name}` declares the name"), None);
            }
            Origin::HostModule(_) | Origin::Host(_) => {
                return refuse("the host declares the name", None);
            }
        }
        let kind = self.declared_kind(file, span)?;
        if let Some(errors) = &self.errors {
            let error = errors
                .iter()
                .find(|item| item.diagnostic.severity == Severity::Error);
            return refuse(
                "the program has errors",
                error.and_then(|item| {
                    Some(SourceSpan {
                        file: item.file?,
                        span: item.diagnostic.span,
                    })
                }),
            );
        }
        if let Some(place) = self.unchecked_code() {
            return refuse("a part of the program is not checked", place);
        }
        match kind {
            Kind::Function | Kind::ImportAlias if self.types.has_fn_names() => refuse(
                "the program has an `FnName` type, and its data may name functions",
                None,
            ),
            Kind::Type => match self.document_read() {
                Some(place) => refuse(
                    "the program reads data here, whose errors name types",
                    Some(place),
                ),
                None if self.is_root(declaration) => {
                    refuse("the root struct is found by its name", None)
                }
                None => Ok(kind),
            },
            _ => Ok(kind),
        }
    }

    fn declared_kind(&self, file: FileId, span: Span) -> Result<Kind, RenameError> {
        let kept = |what: &str| {
            refuse(
                format!("{what} cannot be renamed, because its name is part of the value"),
                None,
            )
        };
        let imports = &self.program.file(file).imports;
        if imports.iter().any(|link| link.alias_span == span) {
            return Ok(Kind::ImportAlias);
        }
        for global in self.globals.iter().filter(|global| global.file == file) {
            match &global.kind {
                GlobalKind::Fn(_) if global.span == span => return Ok(Kind::Function),
                GlobalKind::Let(_) if global.span == span => return Ok(Kind::Binding),
                GlobalKind::Fn(sig) if sig.params.iter().any(|param| param.span == span) => {
                    return Ok(Kind::Binding);
                }
                _ => {}
            }
        }
        let mut units = self.units.iter().filter(|unit| unit.file == file);
        if units.any(|unit| unit.locals.iter().any(|local| local.span == span)) {
            return Ok(Kind::Binding);
        }
        for def in self.types.structs.iter().filter(|def| def.file == file) {
            if def.span == span {
                return Ok(Kind::Type);
            }
            if def.fields.iter().any(|field| field.span == span) {
                return kept("a field");
            }
        }
        for def in self.types.sums.iter().filter(|def| def.file == file) {
            if def.span == span && !def.builtin {
                return Ok(Kind::Type);
            }
            for variant in &def.variants {
                if variant.span == span {
                    return kept("a variant");
                }
                let mut fields = variant.fields.iter().flatten();
                if fields.any(|field| field.span == span) {
                    return kept("a field");
                }
            }
        }
        let mut aliases = self.aliases.iter();
        if aliases.any(|alias| alias.file == file && alias.span == span) {
            return refuse("a type alias cannot be renamed", None);
        }
        refuse("no declaration of this program has a name here", None)
    }

    fn is_root(&self, declaration: SourceSpan) -> bool {
        self.root.is_some_and(|root| {
            let def = self.types.structure(root);
            let at = SourceSpan {
                file: def.file,
                span: def.span,
            };
            self.same_declaration(at, declaration)
        })
    }

    /// Finds code that the checker left unchecked, with its place when it
    /// has one.
    fn unchecked_code(&self) -> Option<Option<SourceSpan>> {
        for unit in &self.units {
            for (index, fact) in unit.facts.iter() {
                if matches!(fact, Fact::Unchecked(_) | Fact::Opaque(_)) {
                    return Some(self.place_of(unit.file, index));
                }
            }
            if let Some(local) = unit.locals.iter().find(|local| local.unchecked.is_some()) {
                return Some(Some(SourceSpan {
                    file: unit.file,
                    span: local.span,
                }));
            }
        }
        let mut globals = self.globals.iter();
        let global = globals.find(|global| match &global.kind {
            GlobalKind::Let(value) => value.unchecked.is_some(),
            GlobalKind::Fn(_) => false,
        })?;
        Some(Some(SourceSpan {
            file: global.file,
            span: global.span,
        }))
    }

    /// Finds a call that reads a document or data into a type.
    fn document_read(&self) -> Option<SourceSpan> {
        self.units.iter().find_map(|unit| {
            let (index, _) = unit.facts.iter().find(|(_, fact)| {
                let Fact::Expr(expr) = fact else { return false };
                let Meaning::Call(call) = &expr.meaning else {
                    return false;
                };
                matches!(
                    call.callee,
                    Callee::Builtin(Builtin::ParseJson | Builtin::ParseToml | Builtin::FromData)
                )
            })?;
            self.place_of(unit.file, index)
        })
    }

    fn place_of(&self, file: FileId, node: usize) -> Option<SourceSpan> {
        let node = self.program.file(file).parsed.tree.node(node)?;
        Some(SourceSpan {
            file,
            span: node.span(),
        })
    }

    /// Refuses a type name that the host or the root looks up by its text.
    fn check_host_names(&self, old: &str, name: &str) -> Result<(), RenameError> {
        let root = self.spec.root_struct.iter().map(String::as_str);
        let opaque = self.spec.opaque.iter().map(|field| field.structure());
        // The target may be an instance such as `Group<Int>`.
        let implicit = self.implicit_refs.iter().flat_map(|(_, refs)| {
            refs.target
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        });
        for known in root.chain(opaque).chain(implicit) {
            if known == old || known == name {
                return refuse(
                    format!("the application looks up the type `{known}` by its name"),
                    None,
                );
            }
        }
        Ok(())
    }

    fn rename_edits(&self, declaration: SourceSpan, name: &str) -> Edits {
        let mut edits = Edits::new();
        for (file, _) in self.files() {
            for found in self.occurrences(file) {
                if !self.same_declaration(found.declaration, declaration) {
                    continue;
                }
                let file = self.first_file(file);
                let (span, text) = match self.is_short(file, found.span) {
                    true => {
                        let end = found.span.end;
                        (Span { start: end, end }, format!("{BINDS}{name}"))
                    }
                    false => (found.span, name.to_owned()),
                };
                edits.insert((file, found.span), Edit { file, span, text });
            }
        }
        edits
    }

    /// Returns whether the name at `span` is a whole entry of a struct
    /// literal or a whole field pattern, and so names a field too.
    fn is_short(&self, file: FileId, span: Span) -> bool {
        let node = self.syntax(file).and_then(|root| root.cover(span.start));
        node.is_some_and(|node| {
            node.ancestors()
                .take_while(|outer| outer.span() == span)
                .any(|outer| match outer.kind() {
                    NodeKind::MapEntry => true,
                    NodeKind::FieldPat => {
                        ast::FieldPat::cast(outer).is_some_and(|field| field.pattern().is_none())
                    }
                    _ => false,
                })
        })
    }

    /// Checks the edited program and returns it, once it has compared what each name of it belongs
    /// to with what the name belonged to before.
    fn verify(
        &self,
        declaration: SourceSpan,
        name: &str,
        edits: &Edits,
    ) -> Result<Checked, RenameError> {
        let moved = self.moved(edits);
        let after = self.edited(&moved, false).or_else(|file| {
            let span = Span { start: 0, end: 0 };
            refuse(
                "the file would grow past its largest size",
                Some(SourceSpan { file, span }),
            )
        })?;
        let place = |file: FileId, offset: usize| {
            let start = moved.before(file, offset);
            SourceSpan {
                file,
                span: Span { start, end: start },
            }
        };
        if let Some(errors) = &after.errors {
            let error = errors
                .iter()
                .find(|item| item.diagnostic.severity == Severity::Error);
            return refuse(
                format!(
                    "with the name `{name}`, the program has an error: {}",
                    error.map_or("", |item| item.diagnostic.message.as_str())
                ),
                error.and_then(|item| Some(place(item.file?, item.diagnostic.span.start))),
            );
        }
        for (file, _) in self.files() {
            let expected: BTreeSet<Occurrence> = self
                .occurrences(file)
                .into_iter()
                .map(|found| {
                    let renamed = self.same_declaration(found.declaration, declaration);
                    moved.occurrence(file, found, renamed)
                })
                .collect();
            let found: BTreeSet<Occurrence> = after.occurrences(file).into_iter().collect();
            if let Some(changed) = expected.symmetric_difference(&found).next() {
                return refuse(
                    format!("with the name `{name}`, a name would belong to another declaration"),
                    Some(place(file, changed.span.start)),
                );
            }
        }
        Ok(after)
    }

    pub(super) fn moved<'e>(&self, edits: &'e Edits) -> Moved<'e> {
        let mut files: BTreeMap<FileId, Vec<(&Edit, usize)>> = BTreeMap::new();
        for edit in edits.values() {
            let placed = files.entry(edit.file).or_default();
            let start = shifted(placed.last(), edit.span.start);
            placed.push((edit, start));
        }
        let first = self.files().map(|(file, _)| self.first_file(file));
        Moved {
            first: first.collect(),
            files,
        }
    }

    /// Checks the program again with the edits of `moved`, from the sources
    /// that it was checked with. `tolerant` checks a program that does not
    /// parse too. Returns the file that would grow past its largest size, if
    /// there is one.
    pub(super) fn edited(&self, moved: &Moved<'_>, tolerant: bool) -> Result<Checked, FileId> {
        let mut program = self.program.clone();
        for (file, _) in self.files() {
            if moved.of(file).is_empty() {
                continue;
            }
            let text = moved.text(file, self.source(file).unwrap_or_default());
            if text.len() > self.max_source_len {
                return Err(file);
            }
            program.files[file.index()].parsed = parse(&text);
        }
        let host = self.captured_host();
        let (program, found) = load::reload(&host, &self.spec, &program);
        Ok(check_unstopped(
            &host,
            &self.spec,
            program,
            found,
            tolerant,
            |_| {},
        ))
    }
}

/// Where edits move the text of the files of a program.
pub(super) struct Moved<'e> {
    /// The first role of each file, by which the edits name it.
    first: Vec<FileId>,
    /// The edits of each file in order, each with the place of its new text
    /// in the edited file.
    files: BTreeMap<FileId, Vec<(&'e Edit, usize)>>,
}

impl<'e> Moved<'e> {
    fn of(&self, file: FileId) -> &[(&'e Edit, usize)] {
        let edits = self.files.get(&self.first[file.index()]);
        edits.map_or(&[], Vec::as_slice)
    }

    /// Returns whether an edit replaces exactly the text at `at`.
    pub(super) fn replaces(&self, at: SourceSpan) -> bool {
        self.of(at.file)
            .iter()
            .any(|(edit, _)| edit.span == at.span)
    }

    /// Returns `found`, a name of `file`, as the edited program has it.
    /// `renamed` says whether the edits rename its declaration.
    pub(super) fn occurrence(&self, file: FileId, found: Occurrence, renamed: bool) -> Occurrence {
        let declared = found.declaration;
        Occurrence {
            span: self.after(file, found.span, renamed),
            declaration: SourceSpan {
                file: declared.file,
                span: self.after(declared.file, declared.span, renamed),
            },
        }
    }

    fn text(&self, file: FileId, source: &str) -> String {
        let mut text = String::with_capacity(source.len());
        let mut copied = 0;
        for (edit, _) in self.of(file) {
            text.push_str(&source[copied..edit.span.start]);
            text.push_str(&edit.text);
            copied = edit.span.end;
        }
        text.push_str(&source[copied..]);
        text
    }

    /// Returns where the name at `span` is in the edited text. With
    /// `renamed`, it is the new name that the edit of the name wrote.
    fn after(&self, file: FileId, span: Span, renamed: bool) -> Span {
        let edits = self.of(file);
        let next = edits.partition_point(|(edit, _)| edit.span.end <= span.start);
        if renamed && let Some((edit, start)) = edits.get(next) {
            let kept = match edit.span.start == span.end {
                true => BINDS.len(),
                false => 0,
            };
            return Span {
                start: start + kept,
                end: start + edit.text.len(),
            };
        }
        let start = shifted(edits[..next].last(), span.start);
        Span {
            start,
            end: start + (span.end - span.start),
        }
    }

    /// Returns the byte of the text before the edits that the byte `offset`
    /// of the edited text comes from.
    pub(super) fn before(&self, file: FileId, offset: usize) -> usize {
        let edits = self.of(file);
        let next = edits.partition_point(|(_, start)| *start <= offset);
        match edits[..next].last() {
            Some((edit, start)) if offset < start + edit.text.len() => edit.span.start,
            Some((edit, start)) => edit.span.end + (offset - start - edit.text.len()),
            None => offset,
        }
    }
}

/// Returns where the byte `offset` moves to, given the last edit before it.
fn shifted(last: Option<&(&Edit, usize)>, offset: usize) -> usize {
    last.map_or(offset, |(edit, start)| {
        start + edit.text.len() + (offset - edit.span.end)
    })
}
