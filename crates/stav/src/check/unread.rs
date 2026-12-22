//! The `let` bindings that nothing reads.
//!
//! While the checker resolves names, it records which binding each name
//! reads and in the value of which binding the name stands. A binding is
//! read when a name outside the value of every binding that may be reported
//! reads it, or when a binding that is read itself does.

use std::collections::{BTreeMap, BTreeSet};

use super::Checker;
use super::decls::GlobalKind;
use super::load::{File, FileId, Role};
use crate::diagnostic::{Diagnostic, Severity};
use crate::span::Span;

/// Identifies a binding by its file and the start of its name, which is the
/// same in every struct that a part file is included under.
pub(crate) type LetKey = (FileId, usize);

/// The bindings of a program and the reads of them.
#[derive(Default)]
pub(super) struct Lets {
    /// The name and its span of every binding that a warning may name.
    declared: BTreeMap<LetKey, (String, Span)>,
    /// Every read: the innermost binding whose value or type holds it, and
    /// the binding, parameter or loop variable that is read.
    reads: Vec<(Option<LetKey>, LetKey)>,
    /// The innermost binding whose value or type is being checked.
    reader: Option<LetKey>,
    /// The files with a region that is not checked, whose reads are not all
    /// known.
    skipped: BTreeSet<FileId>,
    /// The files whose text is also loaded as a module, so that other files
    /// can read their top-level bindings.
    modules: BTreeSet<FileId>,
}

impl Lets {
    /// Returns the bindings of a program of `files`, before any is recorded.
    pub(super) fn new(files: &[File]) -> Self {
        let modules: BTreeSet<_> = files
            .iter()
            .filter(|file| file.role == Role::Module)
            .map(|file| &file.origin)
            .collect();
        Self {
            modules: files
                .iter()
                .enumerate()
                .filter(|(_, file)| modules.contains(&file.origin))
                .map(|(i, _)| FileId::new(i))
                .collect(),
            ..Self::default()
        }
    }

    /// Returns whether the text of `file` is also loaded as a module.
    pub(super) fn is_module(&self, file: FileId) -> bool {
        self.modules.contains(&file)
    }

    /// Records a binding that a warning may name, unless its name starts
    /// with `_`.
    pub(super) fn declare(&mut self, file: FileId, name: &str, span: Span) {
        if !name.starts_with('_') {
            self.declared
                .insert((file, span.start), (name.to_owned(), span));
        }
    }

    /// Records a read of `binding` at the place being checked.
    pub(super) fn read(&mut self, binding: LetKey) {
        self.reads.push((self.reader, binding));
    }

    /// Returns the binding whose value or type is being checked.
    pub(super) fn reader(&self) -> Option<LetKey> {
        self.reader
    }

    /// Starts checking the value or type of `binding`, and returns the
    /// reader to restore with [`Lets::leave`].
    pub(super) fn enter(&mut self, binding: LetKey) -> Option<LetKey> {
        self.read_by(Some(binding))
    }

    /// Attributes the reads that follow to `reader`, and returns the reader
    /// to restore with [`Lets::leave`].
    pub(super) fn read_by(&mut self, reader: Option<LetKey>) -> Option<LetKey> {
        std::mem::replace(&mut self.reader, reader)
    }

    /// Restores the reader that [`Lets::enter`] or [`Lets::read_by`]
    /// returned.
    pub(super) fn leave(&mut self, outer: Option<LetKey>) {
        self.reader = outer;
    }

    /// Records that a region of `file` is not checked.
    pub(super) fn skip(&mut self, file: FileId) {
        self.skipped.insert(file);
    }

    /// Returns the name and the span of every binding that nothing reads.
    fn unread(mut self) -> Vec<(FileId, String, Span)> {
        self.reads.sort_unstable();
        self.reads.dedup();
        let mut live = Vec::new();
        let mut by_reader: BTreeMap<LetKey, Vec<LetKey>> = BTreeMap::new();
        for (reader, binding) in self.reads {
            match reader {
                Some(reader) if self.declared.contains_key(&reader) => {
                    by_reader.entry(reader).or_default().push(binding);
                }
                _ => live.push(binding),
            }
        }
        while let Some(binding) = live.pop() {
            if self.declared.remove(&binding).is_some() {
                live.extend(by_reader.remove(&binding).unwrap_or_default());
            }
        }
        self.declared
            .into_iter()
            .filter(|((file, _), _)| !self.skipped.contains(file))
            .map(|((file, _), (name, span))| (file, name, span))
            .collect()
    }
}

impl Checker<'_> {
    /// Reports `W0303` for every binding that nothing reads, unless the
    /// program has an error, which may hide a read.
    pub(super) fn report_unread_lets(&mut self) {
        if self
            .diagnostics
            .iter()
            .any(|found| found.diagnostic.severity == Severity::Error)
        {
            return;
        }
        let mut lets = std::mem::take(&mut self.lets);
        for global in &self.globals {
            if self.root.is_some()
                && matches!(global.kind, GlobalKind::Let(_))
                && self.role(global.file) == Role::Entry
                && !lets.is_module(global.file)
            {
                lets.declare(global.file, &global.name, global.span);
            }
        }
        for (file, name, span) in lets.unread() {
            self.report(
                Some(file),
                Diagnostic::warning("W0303", span, format!("nothing reads `{name}`"))
                    .with_help(format!("remove it, or rename it to `_{name}` to keep it")),
            );
        }
    }
}
