//! The program that a session checks, and the way back from a location in
//! it to the text that the user typed or loaded.

use std::collections::BTreeMap;

use stav::ast::{Item, Stmt};
use stav::{
    Checked, Diagnostic, Diagnostics, FileDiagnostic, FileId, Severity, Span, TokenKind, lex,
};

use super::SESSION;

/// The length of the names that a program adds.
const NAME_LEN: usize = 64;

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

    /// Returns the part that belongs to a program.
    fn code(&self) -> &str {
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

    /// Parses the text as one expression.
    ///
    /// # Errors
    ///
    /// Returns the syntax errors, or an error at what follows the expression.
    pub(super) fn parse_expression(&self) -> Result<(), Diagnostics> {
        let source = format!("{BINDING}{}", self.code());
        let parsed = stav::parse(&source);
        let mut errors = parsed.diagnostics.clone();
        let mut items = parsed.file().items();
        if errors.is_empty()
            && let (Some(first), Some(_)) = (items.next(), items.next())
        {
            let end = first.syntax().span().end;
            let start = end + source[end..].find(',').unwrap_or(0);
            errors.push(Diagnostic::error(
                "E0210",
                Span {
                    start,
                    end: start + 1,
                },
                "expected the end of the expression, found `,`",
            ));
        }
        let place = |offset: usize| offset.saturating_sub(BINDING.len()) + self.from;
        let typed = |span: Span| Span {
            start: place(span.start),
            end: place(span.end),
        };
        for error in &mut errors {
            error.span = typed(error.span);
            for label in &mut error.labels {
                label.span = typed(label.span);
            }
        }
        self.found(errors)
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
            for error in &mut errors {
                for text in std::iter::once(&mut error.message).chain(&mut error.help) {
                    for place in ["start", "end"] {
                        *text = text.replace(
                            &format!("{place} of the file"),
                            &format!("{place} of the input"),
                        );
                    }
                }
            }
        }
        let mut files = Diagnostics::default();
        let file = Some(files.add_file(&self.name, &self.text));
        let located = |diagnostic| FileDiagnostic { file, diagnostic };
        Err(files.with_items(errors.into_iter().map(located)))
    }
}

/// The texts of a session and one more, with what gives the value of that
/// one.
pub(super) struct Program<'a> {
    source: String,
    /// The texts in order. The last one was typed or loaded now.
    texts: Vec<&'a Text>,
    /// The parts of the texts in the order of `source`. The last one ends
    /// the last text.
    parts: Vec<Part>,
    /// The binding of the expression, when the last text is one.
    binding: Option<String>,
    /// The function that returns the value that the program asks for.
    result: Option<String>,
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
    /// Returns a program that declares `text`, and asks for the value of
    /// `binding` when there is one.
    pub(super) fn declaring(session: &'a [Text], text: &'a Text, binding: Option<&str>) -> Self {
        let mut program = Self::new(session, text, "");
        if let Some(binding) = binding {
            let [result] = free_names(&program.source);
            program.ask(result, binding);
        }
        program
    }

    /// Returns a program that asks for the value of the expression `text`.
    pub(super) fn evaluating(session: &'a [Text], text: &'a Text) -> Self {
        let (mut program, result) = Self::with_expression(session, text);
        if let Some(binding) = program.binding.clone() {
            program.ask(result, &binding);
        }
        program
    }

    /// Returns a program that binds the expression `text`, for its type.
    pub(super) fn typing(session: &'a [Text], text: &'a Text) -> Self {
        Self::with_expression(session, text).0
    }

    /// Returns a program that binds the expression `text`, with a free name.
    fn with_expression(session: &'a [Text], text: &'a Text) -> (Self, String) {
        let [binding, result] = free_names(&Self::new(session, text, BINDING).source);
        let mut program = Self::new(session, text, &format!("let {binding} = "));
        program.binding = Some(binding);
        (program, result)
    }

    /// Returns the program of `session` and `text`, with `before` directly
    /// before the end of `text` that follows its imports. The imports of
    /// every text come first, where the language wants them.
    fn new(session: &'a [Text], text: &'a Text, before: &str) -> Self {
        let texts: Vec<&Text> = session.iter().chain([text]).collect();
        let last = texts.len() - 1;
        let mut program = Self {
            source: String::new(),
            texts,
            parts: Vec::new(),
            binding: None,
            result: None,
        };
        program.add(0, program.texts[0].from, program.texts[0].directives);
        for index in 0..=last {
            let text = program.texts[index];
            program.add(index, text.directives, text.imports);
        }
        for index in 0..=last {
            let text = program.texts[index];
            if index > 0 {
                program.add(index, text.from, text.directives);
            }
            if index == last {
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

    fn ask(&mut self, result: String, binding: &str) {
        self.source
            .push_str(&format!("fn {result}() -> Data = {binding}\n"));
        self.result = Some(result);
    }

    /// Returns the text of the program.
    pub(super) fn source(&self) -> &str {
        &self.source
    }

    /// Returns where `offset` of the last text is in the program, and the name
    /// that binds the text when it is an expression.
    #[cfg(unix)]
    pub(super) fn place(&self, offset: usize) -> Option<(usize, Option<&str>)> {
        let last = self.texts.len() - 1;
        let part = self.parts.iter().rev().find(|part| {
            part.text == last && (part.span.start..=part.span.end).contains(&offset)
        })?;
        Some((part.at + offset - part.span.start, self.binding.as_deref()))
    }

    /// Returns the name of the function that returns the value that the
    /// program asks for.
    pub(super) fn result(&self) -> Option<&str> {
        self.result.as_deref()
    }

    /// Returns the type of the expression, as Stav writes it.
    pub(super) fn type_of(&self, checked: &Checked) -> Option<String> {
        let binding = self.binding.as_deref()?;
        let (file, _) = checked.files().find(|(_, name)| *name == SESSION)?;
        let equals = self.parts.last()?.at.checked_sub("= ".len())?;
        let node = checked.syntax(file)?.cover(equals)?;
        let declaration = checked.describe(node)?.detail;
        let ty = declaration.strip_prefix(&format!("let {binding}: "))?;
        Some(ty.to_owned())
    }

    /// Returns whether the only errors are that the value has no data form.
    pub(super) fn lacks_data_form(&self, diagnostics: &Diagnostics) -> bool {
        let end = self
            .parts
            .last()
            .map_or(0, |part| part.at + part.span.end - part.span.start);
        let mut errors = diagnostics
            .iter()
            .filter(|found| found.diagnostic.severity == Severity::Error);
        errors.all(|found| {
            found.diagnostic.code == "E0412"
                && found.file == session_file(diagnostics)
                && found.diagnostic.span.start > end
        })
    }

    /// Returns `diagnostics` with each location in the program moved to the
    /// text that it came from. A location in what the program adds becomes
    /// the whole of the last text. A warning about an earlier text is left
    /// out, because it was shown with that text.
    pub(super) fn shown(&self, diagnostics: &Diagnostics) -> Diagnostics {
        let session = session_file(diagnostics);
        let last = self.texts.len() - 1;
        let mut files = diagnostics.clone();
        let mut added: BTreeMap<usize, FileId> = BTreeMap::new();
        let mut place = |file: Option<FileId>, span: Span| {
            if file.is_none() || file != session {
                return (file, span);
            }
            let (index, span) = self.locate(span);
            let text = self.texts[index];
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
                && self.locate(diagnostic.span).0 != last
            {
                continue;
            }
            if diagnostic.code == "E0209" && found.file == session {
                diagnostic.message = "a session cannot contain statements".to_owned();
                diagnostic.help = Some("declare the value with `let` instead".to_owned());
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
    fn locate(&self, span: Span) -> (usize, Span) {
        let index = self.parts.partition_point(|part| part.at <= span.start);
        if let Some(index) = index.checked_sub(1) {
            let part = &self.parts[index];
            let place = |offset: usize| part.span.start + (offset - part.at);
            if place(span.start) <= part.span.end {
                let (start, end) = (place(span.start), place(span.end).min(part.span.end));
                return (part.text, Span { start, end });
            }
        }
        let last = self.texts.len() - 1;
        let text = self.texts[last];
        let start = text.text.len() - text.code().trim_start().len();
        let end = text.text.trim_end().len().max(start);
        (last, Span { start, end })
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

/// Returns the file of `diagnostics` that is the session.
fn session_file(diagnostics: &Diagnostics) -> Option<FileId> {
    let mut files = diagnostics.files();
    files
        .find(|(_, name)| *name == SESSION)
        .map(|(file, _)| file)
}

/// Returns names that `source` does not hold and that are not close enough
/// to a name in it to be suggested for it.
fn free_names<const N: usize>(source: &str) -> [String; N] {
    let long: Vec<&str> = lex(source)
        .tokens
        .iter()
        .filter(|token| {
            matches!(
                token.kind,
                TokenKind::Ident | TokenKind::TypeIdent | TokenKind::SymWord
            )
        })
        .map(|token| token.text(source))
        .filter(|name| name.len() >= NAME_LEN / 2)
        .collect();
    let mut free = (0..)
        .map(candidate)
        .filter(|name| !long.iter().any(|written| is_close(written, name)));
    std::array::from_fn(|_| free.next().expect("the candidates do not end"))
}

/// Returns the name that repeats the digits of `number` in base 26, written
/// as letters.
fn candidate(number: usize) -> String {
    let mut digits = String::new();
    let mut rest = number;
    loop {
        digits.push(char::from(b'a' + (rest % 26) as u8));
        rest /= 26;
        if rest == 0 {
            break;
        }
    }
    digits.chars().cycle().take(NAME_LEN).collect()
}

/// Returns whether `added` may be suggested for `written`, which takes at
/// most a third of its length in edits. Every edit changes one letter, so
/// the letters that the names do not share are a lower bound.
fn is_close(written: &str, added: &str) -> bool {
    let count = |name: &str, letter: u8| name.bytes().filter(|&b| b == letter).count();
    let shared: usize = (b'a'..=b'z')
        .map(|letter| count(written, letter).min(count(added, letter)))
        .sum();
    written.len().max(added.len()) - shared <= written.len() / 3
}
