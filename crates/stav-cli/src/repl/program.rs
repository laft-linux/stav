//! The program that a session checks, and the way back from a location in
//! it to the text that the user typed or loaded.

use std::collections::BTreeMap;

use stav::ast::{Item, Stmt};
use stav::{Diagnostic, Diagnostics, FileDiagnostic, FileId, Severity, Span};

use super::SESSION;

/// The name that the library gives an expression in diagnostics.
const EXPRESSION: &str = "<expression>";

/// The start of a binding without its name, which stands before an
/// expression that is parsed alone.
pub(super) const BINDING: &str = "let x = ";

/// A text that the user typed or loaded.
pub(super) struct Text {
    /// The name that diagnostics give it.
    name: String,
    text: String,
    /// Where the declarations or the expression start, after a command.
    from: usize,
    /// Where the leading lines with directives end, which only count at the
    /// start of a program.
    directives: usize,
    /// Where the imports after them end, which a program holds before every
    /// other item.
    imports: usize,
}

impl Text {
    /// Returns a text with the name that diagnostics give it.
    pub(super) fn new(name: impl Into<String>, text: impl Into<String>) -> Self {
        let text = text.into();
        let directives = directives_end(&text);
        Self {
            name: name.into(),
            from: 0,
            directives,
            imports: imports_end(&text).unwrap_or(directives),
            text,
        }
    }

    /// Returns the text with its first `from` bytes, a command, left out of
    /// every program.
    pub(super) fn after_command(self, from: usize) -> Self {
        Self {
            from,
            directives: from,
            imports: from,
            ..self
        }
    }

    /// Returns the part that belongs to a program, which is all of an
    /// expression.
    pub(super) fn code(&self) -> &str {
        &self.text[self.from..]
    }

    /// Returns the text as it was typed.
    pub(super) fn as_str(&self) -> &str {
        &self.text
    }

    /// Parses the text as declarations.
    ///
    /// # Errors
    ///
    /// Returns the syntax errors.
    pub(super) fn parse(&self) -> Result<(), Diagnostics> {
        self.found(stav::parse(&self.text).diagnostics)
    }

    /// Returns the name that the first item of the text binds, when it is a
    /// `let`.
    pub(super) fn first_binding(&self) -> Option<String> {
        match stav::parse(&self.text).file().items().next()? {
            Item::Stmt(Stmt::Let(binding)) => Some(binding.name()?.text().to_owned()),
            _ => None,
        }
    }

    fn found(&self, mut errors: Vec<Diagnostic>) -> Result<(), Diagnostics> {
        if errors.is_empty() {
            return Ok(());
        }
        if self.name == SESSION {
            errors.iter_mut().for_each(reword);
        }
        let mut files = Diagnostics::default();
        let file = Some(files.add_file(&self.name, &self.text));
        let located = |diagnostic| FileDiagnostic { file, diagnostic };
        Err(files.with_items(errors.into_iter().map(located)))
    }
}

/// Says what a message about typed text calls its end.
fn reword(error: &mut Diagnostic) {
    for text in std::iter::once(&mut error.message).chain(&mut error.help) {
        for place in ["start", "end"] {
            *text = text.replace(
                &format!("{place} of the file"),
                &format!("{place} of the input"),
            );
        }
    }
}

/// The texts of a session, and one more when something is declared.
pub(super) struct Program<'a> {
    source: String,
    /// The texts in order.
    texts: Vec<&'a Text>,
    /// The parts of the texts in the order of `source`. The last one ends
    /// the last text.
    parts: Vec<Part>,
    /// Whether the last text was typed or loaded now.
    declares: bool,
}

/// A part of a text in a program.
struct Part {
    /// Where the part starts in the program.
    at: usize,
    /// The index of the text.
    text: usize,
    /// The part in the text.
    span: Span,
}

impl<'a> Program<'a> {
    /// Returns the program of `session` alone.
    pub(super) fn of(session: &'a [Text]) -> Self {
        Self::new(session.iter().collect(), false, "")
    }

    /// Returns a program that declares `text`.
    pub(super) fn declaring(session: &'a [Text], text: &'a Text) -> Self {
        Self::new(session.iter().chain([text]).collect(), true, "")
    }

    /// Returns a program that binds the expression `text`, and the name that
    /// it is bound to, for completing a name in the expression.
    #[cfg(unix)]
    pub(super) fn typing(session: &'a [Text], text: &'a Text) -> (Self, String) {
        let binding = free_name(&Self::declaring(session, text).source);
        let texts = session.iter().chain([text]).collect();
        let program = Self::new(texts, true, &format!("let {binding} = "));
        (program, binding)
    }

    /// Returns the program of `texts`, with `before` directly before the end
    /// of the last one that follows its imports. The imports of every text come
    /// first, where the language wants them.
    fn new(texts: Vec<&'a Text>, declares: bool, before: &str) -> Self {
        let mut program = Self {
            source: String::new(),
            texts,
            parts: Vec::new(),
            declares,
        };
        let count = program.texts.len();
        if let Some(first) = program.texts.first() {
            program.add(0, first.from, first.directives);
        }
        for index in 0..count {
            let text = program.texts[index];
            program.add(index, text.directives, text.imports);
        }
        for index in 0..count {
            let text = program.texts[index];
            if index > 0 {
                program.add(index, text.from, text.directives);
            }
            if index + 1 == count {
                program.source.push_str(before);
            }
            program.add(index, text.imports, text.text.len());
        }
        program
    }

    /// Adds the part of the text at `index` from `start` to `end`. Only the
    /// last part of a text may be empty.
    fn add(&mut self, index: usize, start: usize, end: usize) {
        let text = self.texts[index];
        if start == end && end < text.text.len() {
            return;
        }
        self.parts.push(Part {
            at: self.source.len(),
            text: index,
            span: Span { start, end },
        });
        self.source.push_str(&text.text[start..end]);
        self.source.push('\n');
    }

    /// Returns the text of the program.
    pub(super) fn source(&self) -> &str {
        &self.source
    }

    /// Returns where `offset` of the last text is in the program.
    #[cfg(unix)]
    pub(super) fn place(&self, offset: usize) -> Option<usize> {
        let last = self.texts.len().checked_sub(1)?;
        let part = self.parts.iter().rev().find(|part| {
            part.text == last && (part.span.start..=part.span.end).contains(&offset)
        })?;
        Some(part.at + offset - part.span.start)
    }

    /// Returns `diagnostics` with each location in the program moved to the
    /// text that it came from, and each in the expression moved to `typed`. A
    /// warning about an earlier text is left out, because it was shown with
    /// that text.
    pub(super) fn shown(&self, diagnostics: &Diagnostics, typed: Option<&Text>) -> Diagnostics {
        let session = file_of(diagnostics, SESSION);
        let expression = typed.zip(file_of(diagnostics, EXPRESSION));
        let new = self.texts.len().checked_sub(1).filter(|_| self.declares);
        let mut files = diagnostics.clone();
        let mut added: BTreeMap<Option<usize>, FileId> = BTreeMap::new();
        let mut place = |file: Option<FileId>, span: Span| {
            let (index, text, span) = match expression {
                Some((text, expression)) if file == Some(expression) => {
                    let place = |offset| offset + text.from;
                    let (start, end) = (place(span.start), place(span.end));
                    (None, text, Span { start, end })
                }
                _ if file.is_some() && file == session => match self.locate(span) {
                    Some((index, span)) => (Some(index), self.texts[index], span),
                    None => return (file, span),
                },
                _ => return (file, span),
            };
            let file = *added
                .entry(index)
                .or_insert_with(|| files.add_file(&text.name, &text.text));
            (Some(file), span)
        };
        let mut items = Vec::new();
        for found in diagnostics.iter() {
            let mut diagnostic = found.diagnostic.clone();
            if diagnostic.severity == Severity::Warning
                && found.file == session
                && self.locate(diagnostic.span).map(|(index, _)| index) != new
            {
                continue;
            }
            if diagnostic.code == "E0209" && found.file == session {
                diagnostic.message = "a session cannot contain statements".to_owned();
                diagnostic.help = Some("declare the value with `let` instead".to_owned());
            }
            if expression.is_some_and(|(_, file)| found.file == Some(file)) {
                reword(&mut diagnostic);
            }
            for label in &mut diagnostic.labels {
                let (file, span) = place(label.file.or(found.file), label.span);
                label.file = file;
                label.span = span;
            }
            let (file, span) = place(found.file, diagnostic.span);
            diagnostic.span = span;
            items.push(FileDiagnostic { file, diagnostic });
        }
        files.with_items(items)
    }

    /// Returns the index of the text that `span` of the program lies in, and
    /// where in that text.
    fn locate(&self, span: Span) -> Option<(usize, Span)> {
        let index = self.parts.partition_point(|part| part.at <= span.start);
        let part = &self.parts[index.checked_sub(1)?];
        let place = |offset: usize| (part.span.start + (offset - part.at)).min(part.span.end);
        let (start, end) = (place(span.start), place(span.end));
        Some((part.text, Span { start, end }))
    }
}

/// Returns where the last directive among the leading comments and blank
/// lines of `text` ends, or 0 when there is none.
fn directives_end(text: &str) -> usize {
    let mut end = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let content = line.trim_start();
        if !content.is_empty() && !content.starts_with('#') {
            break;
        }
        at += line.len();
        if content.starts_with("#! ") {
            end = at;
        }
    }
    end
}

/// Returns where the imports that `text` starts with end, with the comma
/// that separates them from the next item.
fn imports_end(text: &str) -> Option<usize> {
    let parsed = stav::parse(text);
    let imports = parsed.file().items();
    let last = imports
        .take_while(|item| matches!(item, Item::Import(_)))
        .last()?;
    let end = last.syntax().span().end;
    let rest = text[end..].trim_start();
    Some(match rest.strip_prefix(',') {
        Some(rest) => text.len() - rest.len(),
        None => end,
    })
}

/// Returns the file of `diagnostics` with the name `name`.
fn file_of(diagnostics: &Diagnostics, name: &str) -> Option<FileId> {
    let mut files = diagnostics.files();
    files
        .find(|(_, found)| *found == name)
        .map(|(file, _)| file)
}

/// Returns a name that `source` does not hold.
#[cfg(unix)]
fn free_name(source: &str) -> String {
    let mut name = "x".to_owned();
    while source.contains(&name) {
        name.push('x');
    }
    name
}
