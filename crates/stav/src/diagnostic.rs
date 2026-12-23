//! Errors and warnings reported about source text.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::check::FileId;
use crate::span::Span;

/// How serious a [`Diagnostic`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// The program is invalid and cannot be evaluated.
    Error,
    /// The program is valid, but probably not what its author meant.
    Warning,
}

/// A secondary location that a [`Diagnostic`] points at, for example the
/// other end of a dependency cycle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// The file of the location, or `None` for the file of the diagnostic.
    pub file: Option<FileId>,
    /// The source text the label is about.
    pub span: Span,
    /// What the location has to do with the diagnostic.
    pub message: String,
}

/// An error or a warning found in source text.
///
/// Every diagnostic has a stable code such as `E0105` that keeps its meaning
/// across releases, the span of the offending text and a message that says
/// what is wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// The stable code, for example `E0105` for an error or `W0302` for a
    /// warning.
    pub code: &'static str,
    /// Whether the diagnostic is an error or a warning.
    pub severity: Severity,
    /// What is wrong, starting lowercase and without a trailing period.
    pub message: String,
    /// The source text the diagnostic is about.
    pub span: Span,
    /// A suggested fix, when one can be given.
    pub help: Option<String>,
    /// Further locations that explain the diagnostic.
    pub labels: Vec<Label>,
    /// Further explanations that belong to no location.
    pub notes: Vec<String>,
}

impl Diagnostic {
    /// Returns an error with the given code, location and message.
    pub fn error(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: Severity::Error,
            message: message.into(),
            span,
            help: None,
            labels: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// Returns a warning with the given code, location and message.
    pub fn warning(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            ..Self::error(code, span, message)
        }
    }

    /// Returns whether an evaluation or a validation stopped here because it
    /// reached one of its [`Limits`], with `E0611`, `E0612` or `E0617`.
    /// [`Checked::validate`] reports a limit in this way, although it is no
    /// error of the program.
    ///
    /// [`Limits`]: crate::Limits
    /// [`Checked::validate`]: crate::Checked::validate
    pub fn is_limit(&self) -> bool {
        matches!(self.code, "E0611" | "E0612" | "E0617")
    }

    /// Returns the diagnostic with a suggested fix.
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    /// Returns the diagnostic with a suggested fix, if there is one.
    pub fn with_optional_help(mut self, help: Option<String>) -> Self {
        self.help = help;
        self
    }

    /// Returns the diagnostic with one more secondary location.
    pub fn with_label(
        mut self,
        file: Option<FileId>,
        span: Span,
        message: impl Into<String>,
    ) -> Self {
        self.labels.push(Label {
            file,
            span,
            message: message.into(),
        });
        self
    }

    /// Returns the diagnostic with one more note.
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }
}

/// Edits of the file of a diagnostic that carry out its help. Whether they
/// work is not known yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Proposal {
    code: &'static str,
    message: String,
    pub(crate) span: Span,
    pub(crate) title: String,
    /// The bytes to replace and the text for each, in source order.
    pub(crate) edits: Vec<(Span, String)>,
}

impl Proposal {
    pub(crate) fn new(diagnostic: &Diagnostic, title: String, edits: Vec<(Span, String)>) -> Self {
        Self {
            code: diagnostic.code,
            message: diagnostic.message.clone(),
            span: diagnostic.span,
            title,
            edits,
        }
    }

    pub(crate) fn is_for(&self, diagnostic: &Diagnostic) -> bool {
        self.code == diagnostic.code
            && self.span == diagnostic.span
            && self.message == diagnostic.message
    }
}

/// A [`Diagnostic`] together with the file it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiagnostic {
    /// The file the diagnostic's span refers to, or `None` for a problem
    /// with the program as a whole, such as a missing root struct.
    pub file: Option<FileId>,
    /// The diagnostic.
    pub diagnostic: Diagnostic,
}

/// The name and text of a file that diagnostics refer to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NamedSource {
    pub(crate) name: String,
    /// The text, which a checked program shares with its syntax tree.
    pub(crate) text: Arc<str>,
    /// Which section of a host interface the file is.
    pub(crate) section: Option<InterfaceSection>,
}

/// Which section of a host interface a file of a program is.
///
/// The interface is one file on disk, but a program that is checked against
/// it has each section as a file of its own. The text of that file has the
/// lines of the interface, with the other sections blanked, so a span in it
/// is a span in the interface. A part can have any name, also the name of
/// another file, so the name of a file does not tell what the file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InterfaceSection {
    /// The header and the prelude. The file has the name that
    /// [`Host::from_interface`](crate::Host::from_interface) received.
    Prelude,
    /// A host module or a standard module. The file has the import path of
    /// the module as its name.
    Module,
    /// An implicit part. The file has the name of the part.
    Part,
}

/// The diagnostics of a program, in the order they were found, with the
/// names and texts of the files they refer to.
///
/// The [`Display`](fmt::Display) implementation renders every diagnostic
/// with its code, message and the line and column of each location.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Diagnostics {
    pub(crate) files: Vec<NamedSource>,
    pub(crate) items: Vec<FileDiagnostic>,
}

impl Diagnostics {
    /// Returns one diagnostic whose span refers to `text` in the file named `name`.
    pub fn single(name: String, text: &str, diagnostic: Diagnostic) -> Self {
        Self {
            files: vec![NamedSource {
                name,
                text: text.into(),
                section: None,
            }],
            items: vec![FileDiagnostic {
                file: Some(FileId::new(0)),
                diagnostic,
            }],
        }
    }

    /// Returns the diagnostics in the order they were found.
    pub fn iter(&self) -> impl Iterator<Item = &FileDiagnostic> {
        self.items.iter()
    }

    /// Adds `note` to every diagnostic.
    pub(crate) fn with_note_each(mut self, note: impl Into<String>) -> Self {
        let note = note.into();
        for item in &mut self.items {
            item.diagnostic.notes.push(note.clone());
        }
        self
    }

    /// Returns the number of diagnostics.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns whether there are no diagnostics.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Returns whether at least one diagnostic is an error.
    pub fn has_errors(&self) -> bool {
        self.items
            .iter()
            .any(|item| item.diagnostic.severity == Severity::Error)
    }

    /// Returns diagnostics with the files of these, and `items` in place
    /// of their diagnostics.
    ///
    /// A host uses this to add diagnostics of its own, with codes of its
    /// own, or to replace a diagnostic of Stav with its own version. The
    /// result renders exactly like the diagnostics of Stav. An item should
    /// name one of [`Diagnostics::files`]. An item whose file is not among
    /// them renders like an item without a file, with the byte range of its
    /// span in place of a line and column.
    ///
    /// # Examples
    ///
    /// A host that reports leaving an import root under a code of its own:
    ///
    /// ```
    /// use stav::{Diagnostic, FileDiagnostic, Host, ImportRoot, MemoryLoader, RootSpec};
    ///
    /// let loader = MemoryLoader::new()
    ///     .with_file("app/main.stav", "import \"../secret.stav\" as s\nstruct Root {}\n");
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let errors = stav::check(&Host::new(loader), &root).unwrap_err();
    /// let ours = errors.with_items(errors.iter().map(|item| match item.diagnostic.code {
    ///     "E0702" => FileDiagnostic {
    ///         file: item.file,
    ///         diagnostic: Diagnostic::error("H0002", item.diagnostic.span, "imports stay inside the project")
    ///             .with_help("move the file into the project"),
    ///     },
    ///     _ => item.clone(),
    /// }));
    /// assert_eq!(
    ///     ours.to_string(),
    ///     "error[H0002]: imports stay inside the project\n  --> app/main.stav:1:8\n  \
    ///      help: move the file into the project\n"
    /// );
    /// ```
    pub fn with_items(&self, items: impl IntoIterator<Item = FileDiagnostic>) -> Diagnostics {
        Diagnostics {
            files: self.files.clone(),
            items: items.into_iter().collect(),
        }
    }

    /// Adds a file that diagnostics can refer to and returns its identifier.
    ///
    /// A host that composes a file of several texts uses this, with
    /// [`Diagnostics::with_items`], to show a location in the text that it
    /// came from.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Diagnostic, Diagnostics, FileDiagnostic, Span};
    ///
    /// let mut diagnostics = Diagnostics::default();
    /// let file = Some(diagnostics.add_file("notes", "one\ntwo\n"));
    /// let diagnostic = Diagnostic::error("H0001", Span { start: 4, end: 7 }, "not a number");
    /// let shown = diagnostics.with_items([FileDiagnostic { file, diagnostic }]);
    /// assert_eq!(shown.to_string(), "error[H0001]: not a number\n  --> notes:2:1\n");
    /// ```
    pub fn add_file(&mut self, name: impl Into<String>, text: &str) -> FileId {
        self.files.push(NamedSource {
            name: name.into(),
            text: text.into(),
            section: None,
        });
        FileId::new(self.files.len() - 1)
    }

    /// Returns every file that diagnostics can refer to, with its display
    /// name, so that a host can point its own diagnostics at them.
    pub fn files(&self) -> impl Iterator<Item = (FileId, &str)> {
        self.files
            .iter()
            .enumerate()
            .map(|(i, f)| (FileId::new(i), f.name.as_str()))
    }

    /// Returns the display name of a file, for example `lib/net.stav` or
    /// `std/desktop`.
    pub fn file_name(&self, file: FileId) -> Option<&str> {
        self.files.get(file.index()).map(|f| f.name.as_str())
    }

    /// Returns which section of a host interface a file is, as
    /// [`Checked::interface_section`](crate::Checked::interface_section)
    /// does.
    pub fn interface_section(&self, file: FileId) -> Option<InterfaceSection> {
        self.files.get(file.index())?.section
    }

    /// Returns the source text of a file.
    pub fn source(&self, file: FileId) -> Option<&str> {
        self.files.get(file.index()).map(|f| &*f.text)
    }

    /// Returns where `span` of `file` is, as `name:line:column`, with the
    /// marks of each file made once into `marks`.
    fn location<'a>(
        &'a self,
        marks: &mut BTreeMap<usize, Marks<'a>>,
        file: Option<FileId>,
        span: Span,
    ) -> String {
        let Some((index, source)) =
            file.and_then(|file| Some((file.index(), self.files.get(file.index())?)))
        else {
            return format!("{}..{}", span.start, span.end);
        };
        let marks = marks
            .entry(index)
            .or_insert_with(|| Marks::new(&source.text));
        let (line, column) = marks.line_column(span.start);
        format!("{}:{line}:{column}", source.name)
    }
}

/// The bytes between two marks of the number of characters before them.
const MARKED: usize = 256;

/// A text with what finds the line and the column of an offset in it without
/// counting from the start of the line, which can hold thousands of errors.
/// [`Diagnostics`] finds the locations in its text this way, and a host that
/// writes diagnostics in a form of its own can do the same.
///
/// # Examples
///
/// ```
/// let marks = stav::Marks::new("a = 1\né = 2\n");
/// assert_eq!(marks.line_column(8), (2, 2));
/// ```
#[derive(Debug, Clone)]
pub struct Marks<'a> {
    text: &'a str,
    /// The byte offset at which each line starts.
    lines: Vec<usize>,
    /// The number of characters that start before every [`MARKED`]th byte.
    chars: Vec<usize>,
}

impl<'a> Marks<'a> {
    /// Returns the marks of `text`, which it reads once.
    pub fn new(text: &'a str) -> Self {
        let mut chars = vec![0];
        let mut before = 0;
        for chunk in text.as_bytes().as_chunks::<MARKED>().0 {
            before += char_starts(chunk);
            chars.push(before);
        }
        let lines = text.match_indices('\n').map(|(i, _)| i + 1);
        Self {
            text,
            lines: std::iter::once(0).chain(lines).collect(),
            chars,
        }
    }

    /// Returns the one-based line and column of `offset`, counting columns
    /// in characters. An offset that is past the end or inside a character
    /// has the position of the end.
    pub fn line_column(&self, offset: usize) -> (usize, usize) {
        let offset = match self.text.is_char_boundary(offset) {
            true => offset,
            false => self.text.len(),
        };
        let line = self.lines.partition_point(|&start| start <= offset);
        let start = self.lines[line - 1];
        (
            line,
            self.chars_before(offset) - self.chars_before(start) + 1,
        )
    }

    /// Returns the number of characters that start before `offset`.
    fn chars_before(&self, offset: usize) -> usize {
        let mark = offset / MARKED;
        self.chars[mark] + char_starts(&self.text.as_bytes()[mark * MARKED..offset])
    }
}

/// Returns how many characters of a text start in `bytes`, a part of it that
/// may begin or end inside a character.
fn char_starts(bytes: &[u8]) -> usize {
    let starts = |byte: &&u8| {
        #[cfg(test)]
        crate::work::count();
        **byte & 0xC0 != 0x80
    };
    bytes.iter().filter(starts).count()
}

impl fmt::Display for Diagnostics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut marks = BTreeMap::new();
        for item in &self.items {
            let d = &item.diagnostic;
            let kind = match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
            };
            writeln!(f, "{kind}[{}]: {}", d.code, d.message)?;
            if item.file.is_some() {
                writeln!(f, "  --> {}", self.location(&mut marks, item.file, d.span))?;
            }
            for label in &d.labels {
                let file = label.file.or(item.file);
                writeln!(
                    f,
                    "  label: {}: {}",
                    self.location(&mut marks, file, label.span),
                    label.message
                )?;
            }
            for note in &d.notes {
                writeln!(f, "  note: {note}")?;
            }
            if let Some(help) = &d.help {
                writeln!(f, "  help: {help}")?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for Diagnostics {}

#[cfg(test)]
#[path = "diagnostic_tests.rs"]
mod tests;
