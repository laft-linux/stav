//! Edits that remove a diagnostic, each known to work.

use std::collections::{BTreeMap, BTreeSet};

use super::Checked;
use super::load::{FileId, Origin};
use super::rename::{Edit, Edits, Moved};
use crate::diagnostic::{Diagnostics, FileDiagnostic, Proposal};
use crate::span::SourceSpan;

/// How many bytes of source one call checks again. Every fix takes a check of
/// the whole program, so a large program with many mistakes would otherwise
/// take a time that grows with the square of its size.
const RECHECKED: usize = 8 << 20;

/// The proposals of a program, by the first role of their file and the start
/// of their diagnostic.
type Proposed<'c> = BTreeMap<(FileId, usize), Vec<&'c Proposal>>;

/// A change of the text of a program that removes one of its diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    /// The index of the diagnostic in [`Checked::errors`], or in
    /// [`Checked::warnings`] for a program without errors.
    pub diagnostic: usize,
    /// What the fix does, in one line, such as ``write `port` ``.
    pub title: String,
    /// The edits, ordered by file and place. They do not overlap, and they
    /// apply together or not at all.
    pub edits: Vec<Edit>,
}

impl Checked {
    /// Returns the fixes of the diagnostics that the check found, in the
    /// order of the diagnostics. Several fixes of one diagnostic are
    /// alternatives.
    ///
    /// A name with exactly one close candidate, a help that says all of what
    /// to write, and a `let` that nothing reads have a fix. Each one was
    /// tried: the edited program is checked again, in every role of its
    /// files. The diagnostic is gone, no new one appears, and every name that
    /// was resolved still belongs to the same declaration. A diagnostic that
    /// was only held back is not new: an error of syntax holds back the errors
    /// of the checker, and any error holds back `W0303`. A fix edits no file
    /// of a package, of the standard modules or of the host.
    ///
    /// Every fix takes a check of the whole program, so this stops once it
    /// has checked some megabytes of source, and the diagnostics after that
    /// have no fix. [`Checked::fixes_of`] returns the fixes of chosen
    /// diagnostics.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec, analyze};
    ///
    /// let source = "struct Root { port: Int }\nprot = 80\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let fixes = analyze(&host, &root).fixes();
    /// assert_eq!(fixes[0].title, "write `port`");
    /// let edit = &fixes[0].edits[0];
    /// assert_eq!((&source[edit.span.range()], edit.text.as_str()), ("prot", "port"));
    /// ```
    pub fn fixes(&self) -> Vec<Fix> {
        self.fixes_of(0..self.found().len())
    }

    /// Returns what [`Checked::fixes`] returns, for the given diagnostics
    /// alone and without the cost of the others. Each one is an index in
    /// [`Checked::errors`], or in [`Checked::warnings`] for a program without
    /// errors. An index past the end has no fix.
    pub fn fixes_of(&self, diagnostics: impl IntoIterator<Item = usize>) -> Vec<Fix> {
        let proposed = self.proposed();
        let mut left = RECHECKED;
        let mut fixes = Vec::new();
        for diagnostic in diagnostics {
            fixes.extend(self.fixes_within(diagnostic, &proposed, &mut left));
        }
        fixes
    }

    /// Returns the diagnostics that a [`Fix`] counts.
    fn found(&self) -> &Diagnostics {
        self.errors.as_ref().unwrap_or(&self.warnings)
    }

    fn proposed(&self) -> Proposed<'_> {
        let files = self.program.files.iter().enumerate();
        let syntax = files.flat_map(|(index, file)| {
            let proposals = file.proposals.iter();
            proposals.map(move |proposal| (FileId::new(index), proposal))
        });
        let checked = self.proposals.iter().map(|(file, found)| (*file, found));
        let mut proposed = Proposed::new();
        for (file, proposal) in syntax.chain(checked) {
            let place = (self.first_file(file), proposal.span.start);
            let known = proposed.entry(place).or_default();
            if !known.contains(&proposal) {
                known.push(proposal);
            }
        }
        proposed
    }

    fn fixes_within(
        &self,
        diagnostic: usize,
        proposed: &Proposed<'_>,
        left: &mut usize,
    ) -> Vec<Fix> {
        let Some(item) = self.found().items.get(diagnostic) else {
            return Vec::new();
        };
        let Some(file) = item.file.map(|file| self.first_file(file)) else {
            return Vec::new();
        };
        if !matches!(self.program.file(file).origin, Origin::Path { .. }) {
            return Vec::new();
        }
        let mut fixes = Vec::new();
        let mut add = |title: String, edits: Edits| {
            fixes.push(Fix {
                diagnostic,
                title,
                edits: edits.into_values().collect(),
            });
        };
        if item.diagnostic.code == "W0303"
            && self.may_recheck(left)
            && let Some((title, edits)) = self.marked_unread(item, file)
        {
            add(title, edits);
        }
        let place = (file, item.diagnostic.span.start);
        for proposal in proposed.get(&place).into_iter().flatten() {
            if !proposal.is_for(&item.diagnostic) || !self.may_recheck(left) {
                continue;
            }
            let edits = proposal.edits.iter().map(|(span, text)| {
                let (span, text) = (*span, text.clone());
                ((file, span), Edit { file, span, text })
            });
            let edits = edits.collect();
            let moved = self.moved(&edits);
            let works = self.edited(&moved, true).is_ok_and(|after| {
                self.removes(item, &moved, &after) && self.keeps_names(&moved, &after)
            });
            if works {
                add(proposal.title.clone(), edits);
            }
        }
        fixes
    }

    /// Takes the size of the program from `left`, or returns `false` when
    /// nothing is left.
    fn may_recheck(&self, left: &mut usize) -> bool {
        let files = self.program.files.iter();
        let size: usize = files.map(|file| file.parsed.tree.root().text().len()).sum();
        let may = *left > 0;
        *left = left.saturating_sub(size);
        may
    }

    /// Returns the edits that put `_` before the name of the binding that
    /// `item` says nothing reads, and before the names that read it.
    fn marked_unread(&self, item: &FileDiagnostic, file: FileId) -> Option<(String, Edits)> {
        let declaration = SourceSpan {
            file,
            span: item.diagnostic.span,
        };
        let old = self.text_at(declaration);
        let new = format!("_{old}");
        let kind = self.renamed_kind(declaration).ok()?;
        let (edits, after) = self.renamed(kind, declaration, &new).ok()?;
        self.removes(item, &self.moved(&edits), &after)
            .then(|| (format!("rename `{old}` to `{new}`"), edits))
    }

    /// Returns whether the edited program `after` has the diagnostics of this
    /// one without `item`, and no others.
    fn removes(&self, item: &FileDiagnostic, moved: &Moved<'_>, after: &Checked) -> bool {
        let key = |item: &FileDiagnostic, start: usize| {
            let found = &item.diagnostic;
            let file = item.file.map(|file| self.first_file(file));
            (file, start, found.code, found.message.clone())
        };
        let own = |item: &FileDiagnostic| key(item, item.diagnostic.span.start);
        let fixed = own(item);
        let before: BTreeSet<_> = self.reported().map(own).collect();
        let known = |found: &FileDiagnostic| {
            let start = found.diagnostic.span.start;
            let start = found.file.map_or(start, |file| moved.before(file, start));
            let found = key(found, start);
            let (file, _, code, _) = found;
            found != fixed
                && (before.contains(&found)
                    // An error hides what nothing reads.
                    || (code == "W0303" && self.errors.is_some())
                    // The file was not there to be captured.
                    || (code == "E0807"
                        && before.iter().any(|other| (other.0, other.1) == (file, start))))
        };
        self.same_files(after) && after.reported().all(known)
    }

    /// Returns every diagnostic, with those that are not shown because a file
    /// does not load or parse.
    fn reported(&self) -> impl Iterator<Item = &FileDiagnostic> {
        self.found().iter().chain(&self.withheld)
    }

    fn same_files(&self, after: &Checked) -> bool {
        let files = |checked: &Checked| {
            let files = checked.program.files.iter();
            files
                .map(|file| (file.origin.clone(), file.role))
                .collect::<Vec<_>>()
        };
        files(self) == files(after)
    }

    /// Returns whether every name that resolved belongs to the same
    /// declaration in the edited program `after`.
    fn keeps_names(&self, moved: &Moved<'_>, after: &Checked) -> bool {
        self.files().all(|(file, _)| {
            let found: BTreeSet<_> = after.occurrences(file).into_iter().collect();
            self.occurrences(file).into_iter().all(|name| {
                let at = SourceSpan {
                    file,
                    span: name.span,
                };
                // A binding that the fix replaces is lost on purpose, and
                // the names that read it are looked for like any other.
                (name.declaration == at && moved.replaces(at))
                    || found.contains(&moved.occurrence(file, name, false))
            })
        })
    }
}
