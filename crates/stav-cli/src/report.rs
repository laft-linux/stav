//! Writing diagnostics to standard error, for people or for programs.
//!
//! People get each diagnostic with its code and message, the source lines
//! it points at, its labels, notes and help. Programs get one JSON object
//! per diagnostic and line.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::rc::Rc;

use codespan_reporting::diagnostic as cs;
use codespan_reporting::files::{self, SimpleFile};
use codespan_reporting::term::termcolor::{BufferWriter, ColorChoice, StandardStream, WriteColor};
use codespan_reporting::term::{self, Config};
use serde::Serialize;
use stav::packages::in_package_cache;
use stav::{
    Checked, Contribution, Diagnostic, Diagnostics, Edit, FileDiagnostic, FileId, Fix,
    InterfaceSection, Marks, Severity, Span,
};

use crate::cache::Cache;
use crate::entry::STDIN_NAME;
use crate::excerpt::Excerpts;
use crate::fmt;
use crate::source::read_regular_file;

/// The form diagnostics are written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum MessageFormat {
    /// Source excerpts with the spans underlined, for people.
    Human,
    /// One JSON object per diagnostic and line, for programs.
    Json,
}

/// When diagnostics for people are colored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Color {
    /// When the stream is a terminal, `NO_COLOR` is unset or empty, and
    /// `TERM` is not `dumb`.
    Auto,
    /// Always, even when `NO_COLOR` is set.
    Always,
    /// Never.
    Never,
}

/// The file of the host interface that a program is checked against. A
/// section of it has the lines of the interface but a name of its own, so a
/// location in one is shown in this file.
#[derive(Debug, Clone)]
pub(crate) struct InterfaceFile {
    /// The path of the file.
    pub(crate) path: String,
    /// The lines of the file before the interface: one for the cached copy
    /// of a URL, which starts with what is needed to revalidate it.
    pub(crate) lines_before: usize,
}

/// Writes diagnostics to standard error in one [`MessageFormat`], and
/// the explanation of an attribute that `why` gives to standard output.
///
/// People get a bounded number of errors for each run of a command, however
/// many files and stages they come from. A clone counts into the same run.
#[derive(Clone)]
pub(crate) struct Emitter {
    format: MessageFormat,
    color: ColorChoice,
    stdout_color: ColorChoice,
    interface: Option<InterfaceFile>,
    /// Whether the command takes `--max-source-size`.
    size_option: bool,
    /// The most errors that people get in one run, or 0 for all of them.
    max_errors: usize,
    /// The errors of this run so far, those left out included.
    errors: Rc<Cell<usize>>,
}

impl Emitter {
    /// Returns an emitter that writes in `format`, colored as `color` asks,
    /// and shows people the first `max_errors` errors, or all of them for 0.
    pub(crate) fn new(format: MessageFormat, color: Color, max_errors: usize) -> Self {
        let wanted = || {
            std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
                && std::env::var_os("TERM").is_none_or(|value| value != "dumb")
        };
        let choice = |terminal: bool| match color {
            Color::Always => ColorChoice::Always,
            Color::Never => ColorChoice::Never,
            Color::Auto if terminal && wanted() => ColorChoice::Always,
            Color::Auto => ColorChoice::Never,
        };
        Self {
            format,
            color: choice(io::stderr().is_terminal()),
            stdout_color: choice(io::stdout().is_terminal()),
            interface: None,
            size_option: false,
            max_errors,
            errors: Rc::default(),
        }
    }

    /// Ends a run: says how many of its errors were left out, if any, and
    /// starts to count again.
    ///
    /// # Errors
    ///
    /// Returns an error when standard error cannot be written.
    pub(crate) fn finish(&self) -> io::Result<()> {
        let errors = self.errors.take();
        if self.max_errors == 0 || errors <= self.max_errors {
            return Ok(());
        }
        let left_out = errors - self.max_errors;
        let were = if left_out == 1 {
            "error is"
        } else {
            "errors are"
        };
        writeln!(
            io::stderr().lock(),
            "{left_out} more {were} not shown, and `--max-errors 0` shows all of them"
        )
    }

    /// Returns whether the diagnostics are for programs.
    pub(crate) fn is_json(&self) -> bool {
        self.format == MessageFormat::Json
    }

    /// Returns an emitter for a command that takes `--max-source-size`.
    pub(crate) fn with_size_option(&self) -> Self {
        Self {
            size_option: true,
            ..self.clone()
        }
    }

    /// Returns an emitter for a program that is checked against
    /// `interface`.
    pub(crate) fn with_interface(&self, interface: InterfaceFile) -> Self {
        Self {
            interface: Some(interface),
            ..self.clone()
        }
    }

    /// Writes one diagnostic that belongs to no file.
    ///
    /// # Errors
    ///
    /// Returns an error when standard error cannot be written.
    pub(crate) fn diagnostic(&self, diagnostic: &Diagnostic) -> io::Result<()> {
        self.emit(&Sources::default(), None, diagnostic, &[])
    }

    /// Reports a file that is no program, such as `a package lock`, selected as
    /// program source.
    ///
    /// # Errors
    ///
    /// Returns an error when standard error cannot be written.
    pub(crate) fn document_refusal(
        &self,
        entry: &Path,
        kind: &str,
        action: &str,
    ) -> io::Result<()> {
        self.diagnostic(
            &Diagnostic::error(
                "E0704",
                Span { start: 0, end: 0 },
                format!("{kind} cannot be {action}: `{}`", entry.display()),
            )
            .with_help("use `stav check` to check it"),
        )
    }

    /// Writes every diagnostic of a program, in order.
    ///
    /// # Errors
    ///
    /// Returns an error when standard error cannot be written.
    pub(crate) fn diagnostics(&self, diagnostics: &Diagnostics) -> io::Result<()> {
        self.write(diagnostics, |_| true, &[])
    }

    /// Writes the diagnostics of `checked` that `shown` selects, in order.
    /// Programs get the fixes with them, and people do not wait for those.
    ///
    /// # Errors
    ///
    /// Returns an error when standard error cannot be written.
    pub(crate) fn checked(
        &self,
        checked: &Checked,
        shown: impl Fn(&FileDiagnostic) -> bool,
    ) -> io::Result<()> {
        let fixes = match self.format {
            MessageFormat::Human => Vec::new(),
            MessageFormat::Json => checked.fixes(),
        };
        let diagnostics = checked.errors().unwrap_or(checked.warnings());
        self.write(diagnostics, shown, &fixes)
    }

    fn write(
        &self,
        diagnostics: &Diagnostics,
        shown: impl Fn(&FileDiagnostic) -> bool,
        fixes: &[Fix],
    ) -> io::Result<()> {
        let mut sources = Sources::of(diagnostics, self.interface.as_ref());
        for fix in fixes {
            for edit in &fix.edits {
                sources.add(diagnostics, edit.file, self.interface.as_ref());
            }
        }
        for (index, item) in diagnostics.iter().enumerate() {
            if !shown(item) {
                continue;
            }
            let fixes = fixes.iter().filter(|fix| fix.diagnostic == index);
            let fixes: Vec<&Fix> = fixes.collect();
            let file = item.file.map(FileId::index);
            // The library names the setting of a host, which a command either
            // offers as an option or not at all.
            let raisable = |help: &String| help.contains("raise the limit");
            if item.diagnostic.code == "E0706"
                && item.diagnostic.help.as_ref().is_some_and(raisable)
            {
                let help = match self.size_option {
                    true => "split the file, or raise the limit with `--max-source-size`",
                    false => "split the file",
                };
                let diagnostic = item.diagnostic.clone().with_help(help);
                self.emit(&sources, file, &diagnostic, &fixes)?;
                continue;
            }
            self.emit(&sources, file, &item.diagnostic, &fixes)?;
        }
        Ok(())
    }

    /// Writes what a validation found: its errors as [`Self::diagnostics`]
    /// does, and a limit that stopped it as a note, because the program may
    /// still be right.
    ///
    /// # Errors
    ///
    /// Returns an error when standard error cannot be written.
    pub(crate) fn validation(&self, diagnostics: &Diagnostics) -> io::Result<()> {
        let sources = Sources::of(diagnostics, self.interface.as_ref());
        for item in diagnostics.iter() {
            let file = item.file.map(FileId::index);
            if !item.diagnostic.is_limit() {
                self.emit(&sources, file, &item.diagnostic, &[])?;
                continue;
            }
            let note = Diagnostic {
                message: format!("validation stopped here: {}", item.diagnostic.message),
                help: None,
                ..item.diagnostic.clone()
            }
            .with_note("the application evaluates the file in full, under its own limits");
            self.emit_as(cs::Severity::Note, &sources, file, &note, &[])?;
        }
        Ok(())
    }

    /// Writes each contribution to standard output: its priority and
    /// whether it takes part in the value, above the source excerpt that
    /// wrote it, with a label on every `include` it came through.
    ///
    /// # Errors
    ///
    /// Returns an error when standard output cannot be written.
    pub(crate) fn why(
        &self,
        diagnostics: &Diagnostics,
        contributions: &[Contribution],
    ) -> io::Result<()> {
        let mut sources = Sources::default();
        for file in contributions
            .iter()
            .flat_map(|c| std::iter::once(c.at.file).chain(c.through.iter().map(|at| at.file)))
        {
            sources.add(diagnostics, file, None);
        }
        let stdout = StandardStream::stdout(self.stdout_color);
        let mut out = stdout.lock();
        for contribution in contributions {
            let at = contribution.at.file.index();
            let mut labels = vec![cs::Label::primary(at, contribution.at.span.range())];
            labels.extend(
                contribution
                    .through
                    .iter()
                    .filter(|through| sources.0.contains_key(&through.file.index()))
                    .map(|through| {
                        cs::Label::secondary(through.file.index(), through.span.range())
                            .with_message("included here")
                    }),
            );
            let outcome = if contribution.won {
                "takes part in the value"
            } else {
                "lost"
            };
            let note = cs::Diagnostic::new(cs::Severity::Note)
                .with_message(format!("{}, {outcome}", contribution.priority.name()))
                .with_labels(labels);
            render(&mut out, &sources, note)?;
        }
        Ok(())
    }

    /// Writes diagnostics about one source text that stands alone, such as
    /// the syntax errors of a file that is formatted.
    ///
    /// # Errors
    ///
    /// Returns an error when standard error cannot be written.
    pub(crate) fn source(
        &self,
        name: &str,
        text: &str,
        diagnostics: &[Diagnostic],
    ) -> io::Result<()> {
        let sources = Sources(BTreeMap::from([(0, Shown::new(name, text))]));
        for diagnostic in diagnostics {
            self.emit(&sources, Some(0), diagnostic, &[])?;
        }
        Ok(())
    }

    fn emit(
        &self,
        sources: &Sources<'_>,
        file: Option<usize>,
        diagnostic: &Diagnostic,
        fixes: &[&Fix],
    ) -> io::Result<()> {
        let severity = match diagnostic.severity {
            Severity::Error => cs::Severity::Error,
            Severity::Warning => cs::Severity::Warning,
        };
        self.emit_as(severity, sources, file, diagnostic, fixes)
    }

    fn emit_as(
        &self,
        severity: cs::Severity,
        sources: &Sources<'_>,
        file: Option<usize>,
        diagnostic: &Diagnostic,
        fixes: &[&Fix],
    ) -> io::Result<()> {
        if severity == cs::Severity::Error && self.format == MessageFormat::Human {
            let errors = self.errors.get() + 1;
            self.errors.set(errors);
            if self.max_errors != 0 && errors > self.max_errors {
                return Ok(());
            }
        }
        let file = file.filter(|file| sources.0.contains_key(file));
        let repaired = file.and_then(|file| repair_help(sources.0.get(&file)?, diagnostic));
        let diagnostic = repaired.as_ref().unwrap_or(diagnostic);
        match self.format {
            MessageFormat::Human => {
                // Standard error has no buffer of its own, and a diagnostic
                // is written in some hundred pieces.
                let stream = BufferWriter::stderr(self.color);
                let mut out = stream.buffer();
                render(
                    &mut out,
                    sources,
                    human(severity, sources, file, diagnostic),
                )?;
                stream.print(&out)
            }
            MessageFormat::Json => {
                let json = json(severity, sources, file, diagnostic, fixes);
                let mut line = serde_json::to_string(&json).map_err(io::Error::other)?;
                line.push('\n');
                io::stderr().lock().write_all(line.as_bytes())
            }
        }
    }
}

/// Returns `diagnostic` with a help that names `stav fmt`, when it is about
/// a byte order mark or the line ends of `shown` and `stav fmt` repairs them.
fn repair_help(shown: &Shown<'_>, diagnostic: &Diagnostic) -> Option<Diagnostic> {
    let help = match diagnostic.code {
        "E0101" => "run `stav fmt`, which removes the byte order mark",
        "E0114" => "run `stav fmt`, which writes LF line endings",
        _ => return None,
    };
    let (name, text) = (*shown.file.name(), *shown.file.source());
    let selectable = name == STDIN_NAME || {
        // A section of a host interface and the text of a session are not
        // what the disk holds, and a downloaded package must not change.
        let path = Path::new(name);
        let same = |source: String| source == text;
        read_regular_file(path, text.len()).is_ok_and(same)
            && !Cache::discover().is_ok_and(|cache| in_package_cache(path, &cache.pkgs()))
    };
    (selectable && fmt::repairs(text)).then(|| diagnostic.clone().with_help(help))
}

/// Writes `diagnostic` with the lines of `sources` that it points at.
fn render(
    out: &mut impl WriteColor,
    sources: &Sources<'_>,
    mut diagnostic: cs::Diagnostic<usize>,
) -> io::Result<()> {
    let config = Config::default();
    let mut notes = Vec::new();
    let excerpts = Excerpts::cut(sources, &mut diagnostic.labels, &config, &mut notes);
    diagnostic.notes.splice(0..0, notes);
    term::emit_to_write_style(out, &config, &excerpts, &diagnostic).map_err(|error| match error {
        files::Error::Io(error) => error,
        error => io::Error::other(error.to_string()),
    })
}

/// A file that diagnostics point into.
pub(crate) struct Shown<'a> {
    pub(crate) file: SimpleFile<&'a str, &'a str>,
    pub(crate) marks: Marks<'a>,
    /// The lines of the file on disk before the text.
    pub(crate) lines_before: usize,
    /// The name of the section of the host interface that the text is.
    section: Option<&'a str>,
}

impl<'a> Shown<'a> {
    fn new(name: &'a str, text: &'a str) -> Self {
        Self {
            file: SimpleFile::new(name, text),
            marks: Marks::new(text),
            lines_before: 0,
            section: None,
        }
    }
}

/// The files that diagnostics point into, keyed by the index of their
/// [`FileId`].
#[derive(Default)]
pub(crate) struct Sources<'a>(pub(crate) BTreeMap<usize, Shown<'a>>);

impl<'a> Sources<'a> {
    /// Returns the files that `diagnostics` and their labels point into.
    /// The sections of a host interface are shown as `interface`.
    fn of(diagnostics: &'a Diagnostics, interface: Option<&'a InterfaceFile>) -> Self {
        let mut sources = Self::default();
        for item in diagnostics.iter() {
            let labels = item.diagnostic.labels.iter().filter_map(|label| label.file);
            for file in item.file.into_iter().chain(labels) {
                sources.add(diagnostics, file, interface);
            }
        }
        sources
    }

    /// Adds `file` when the program holds its name and text.
    fn add(
        &mut self,
        diagnostics: &'a Diagnostics,
        file: FileId,
        interface: Option<&'a InterfaceFile>,
    ) {
        if self.0.contains_key(&file.index()) {
            return;
        }
        let (Some(name), Some(text)) = (diagnostics.file_name(file), diagnostics.source(file))
        else {
            return;
        };
        let shown = match interface.zip(diagnostics.interface_section(file)) {
            None => Shown::new(name, text),
            Some((interface, section)) => Shown {
                lines_before: interface.lines_before,
                section: (section != InterfaceSection::Prelude).then_some(name),
                ..Shown::new(&interface.path, text)
            },
        };
        self.0.insert(file.index(), shown);
    }

    /// Returns the message of the label at the location of a diagnostic in
    /// `file`, which names the section of the host interface around it.
    fn primary_message(&self, file: usize) -> String {
        let section = self.0.get(&file).and_then(|shown| shown.section);
        section.map_or_else(String::new, |section| format!("in `{section}`"))
    }

    /// Returns the message of `label`, which points into `file`. It names
    /// the section of the host interface around the label unless `primary`,
    /// the file of the diagnostic, is the same section.
    fn label_message(&self, primary: Option<usize>, file: usize, label: &stav::Label) -> String {
        match self.0.get(&file).and_then(|shown| shown.section) {
            Some(section) if primary != Some(file) => {
                format!("{} (in `{section}`)", label.message)
            }
            _ => label.message.clone(),
        }
    }

    /// Returns the one-based line and column of `offset`, counting columns
    /// in characters.
    fn position(&self, id: usize, offset: usize) -> Position {
        self.0
            .get(&id)
            .map_or(Position { line: 0, col: 0 }, |shown| {
                let (line, col) = shown.marks.line_column(offset);
                Position {
                    line: shown.lines_before + line,
                    col,
                }
            })
    }
}

/// Returns the file of a label: its own, or the file of its diagnostic.
fn label_file(sources: &Sources<'_>, file: Option<usize>, label: &stav::Label) -> Option<usize> {
    label
        .file
        .map(FileId::index)
        .or(file)
        .filter(|file| sources.0.contains_key(file))
}

/// Returns the notes of a diagnostic, followed by the messages of labels
/// that point into no known file.
fn notes<'d>(
    sources: &Sources<'_>,
    file: Option<usize>,
    diagnostic: &'d Diagnostic,
) -> Vec<&'d str> {
    let orphans = diagnostic
        .labels
        .iter()
        .filter(|label| label_file(sources, file, label).is_none())
        .map(|label| label.message.as_str());
    diagnostic
        .notes
        .iter()
        .map(String::as_str)
        .chain(orphans)
        .collect()
}

fn human(
    severity: cs::Severity,
    sources: &Sources<'_>,
    file: Option<usize>,
    diagnostic: &Diagnostic,
) -> cs::Diagnostic<usize> {
    let primary = file.map(|file| {
        cs::Label::primary(file, diagnostic.span.range())
            .with_message(sources.primary_message(file))
    });
    let secondary = diagnostic.labels.iter().filter_map(|label| {
        let at = label_file(sources, file, label)?;
        let message = sources.label_message(file, at, label);
        Some(cs::Label::secondary(at, label.span.range()).with_message(message))
    });
    let notes = notes(sources, file, diagnostic)
        .into_iter()
        .map(|note| format!("note: {note}"))
        .chain(diagnostic.help.iter().map(|help| format!("help: {help}")));
    cs::Diagnostic::new(severity)
        .with_code(diagnostic.code)
        .with_message(&diagnostic.message)
        .with_labels(primary.into_iter().chain(secondary).collect())
        .with_notes(notes.collect())
}

/// A diagnostic as one line of JSON.
#[derive(Serialize)]
struct JsonDiagnostic<'a> {
    code: &'a str,
    severity: &'a str,
    message: &'a str,
    labels: Vec<JsonLabel<'a>>,
    notes: Vec<&'a str>,
    help: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fixes: Vec<JsonFix<'a>>,
}

/// Edits that remove the diagnostic when all of them are applied.
#[derive(Serialize)]
struct JsonFix<'a> {
    title: &'a str,
    edits: Vec<JsonEdit<'a>>,
}

/// The text that takes the place of a range of a file.
#[derive(Serialize)]
struct JsonEdit<'a> {
    file: &'a str,
    start: Position,
    end: Position,
    text: &'a str,
}

/// A location of a [`JsonDiagnostic`]. The primary label marks the span
/// of the diagnostic itself. Its message is empty, or names the section of
/// the host interface that holds the span.
#[derive(Serialize)]
struct JsonLabel<'a> {
    file: &'a str,
    start: Position,
    end: Position,
    message: String,
    primary: bool,
}

/// A one-based line and column, the column counted in characters.
#[derive(Serialize)]
struct Position {
    line: usize,
    col: usize,
}

fn json<'a>(
    severity: cs::Severity,
    sources: &'a Sources<'a>,
    file: Option<usize>,
    diagnostic: &'a Diagnostic,
    fixes: &[&'a Fix],
) -> JsonDiagnostic<'a> {
    let name = |file: usize| sources.0.get(&file).map_or("", |shown| *shown.file.name());
    let label = |file: usize, span: Span, message: String, primary: bool| JsonLabel {
        file: name(file),
        start: sources.position(file, span.start),
        end: sources.position(file, span.end),
        message,
        primary,
    };
    let primary =
        file.map(|file| label(file, diagnostic.span, sources.primary_message(file), true));
    let secondary = diagnostic.labels.iter().filter_map(|l| {
        let at = label_file(sources, file, l)?;
        Some(label(at, l.span, sources.label_message(file, at, l), false))
    });
    let edit = |edit: &'a Edit| JsonEdit {
        file: name(edit.file.index()),
        start: sources.position(edit.file.index(), edit.span.start),
        end: sources.position(edit.file.index(), edit.span.end),
        text: &edit.text,
    };
    JsonDiagnostic {
        code: diagnostic.code,
        severity: match severity {
            cs::Severity::Note => "note",
            cs::Severity::Warning => "warning",
            _ => "error",
        },
        message: &diagnostic.message,
        labels: primary.into_iter().chain(secondary).collect(),
        notes: notes(sources, file, diagnostic),
        help: diagnostic.help.as_deref(),
        fixes: fixes
            .iter()
            .map(|fix| JsonFix {
                title: &fix.title,
                edits: fix.edits.iter().map(edit).collect(),
            })
            .collect(),
    }
}
