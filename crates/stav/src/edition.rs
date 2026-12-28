//! Editions of the language, and the `#! edition` directive that declares
//! the edition of a source file.
//!
//! The directive is read before a file is lexed, because lexing depends on
//! the edition. The rules that find it are the same in every edition: it
//! is a line comment that starts with `#! edition` and is the first thing
//! on its line after any spaces and tabs, among the leading lines of the
//! file, which hold nothing but comments and blank lines.

use std::cmp::Ordering;
use std::ops::RangeInclusive;

use crate::diagnostic::Diagnostic;
use crate::lexer::{directive, lex_as};
use crate::span::Span;
use crate::token::{TokenKind, Tokens};

/// An edition of the language that this release of Stav reads.
///
/// Every source file has one edition, which decides what its text means.
/// A file declares it with a `#! edition <N>` directive among its leading
/// lines, and a file without the directive is of [`Edition::FIRST`]. A
/// release of Stav reads every edition from [`Edition::FIRST`] to
/// [`Edition::LATEST`], so a value of this type is always one that the
/// release reads.
///
/// ```
/// use stav::Edition;
///
/// assert_eq!(Edition::new(1), Some(Edition::FIRST));
/// assert_eq!(Edition::FIRST.number(), 1);
/// assert_eq!(Edition::new(0), None);
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Edition(u32);

impl Edition {
    /// Edition 1, the edition of every file without a directive.
    pub const FIRST: Edition = Edition(1);

    /// The newest edition that this release reads.
    pub const LATEST: Edition = Edition(1);

    /// The edition after the latest one, which exists only in the unit
    /// tests of this crate, so that they can exercise a second edition.
    #[cfg(test)]
    pub(crate) const PROBE: Edition = Edition(Self::LATEST.0 + 1);

    /// Returns the edition with the given number, or `None` when this
    /// release does not read it.
    pub fn new(number: u32) -> Option<Edition> {
        (Self::FIRST.0..=newest().0)
            .contains(&number)
            .then_some(Edition(number))
    }

    /// Returns the number of the edition, as a directive writes it.
    pub fn number(self) -> u32 {
        self.0
    }

    /// Returns the edition after this one, or `None` when this is the
    /// newest edition that the release reads.
    pub fn next(self) -> Option<Edition> {
        self.0.checked_add(1).and_then(Edition::new)
    }

    /// Returns whether `/` of two `Int`s rounds toward negative infinity in
    /// the files of this edition, instead of toward zero. Only the probe
    /// edition of the unit tests does.
    pub(crate) fn floors_division(self) -> bool {
        self > Self::LATEST
    }

    /// Returns whether contributions of one priority with different `Int`
    /// values give the largest of them, instead of a conflict, at a path
    /// whose merge this edition decides. Only the probe edition of the unit
    /// tests does.
    pub(crate) fn larger_int_wins(self) -> bool {
        self > Self::LATEST
    }
}

/// Returns the newest edition that this build reads, which is the probe
/// edition in the unit tests of this crate.
pub(crate) fn newest() -> Edition {
    if cfg!(test) {
        Edition(Edition::LATEST.0 + 1)
    } else {
        Edition::LATEST
    }
}

/// Returns the edition that the `#! edition` directive of `text` declares,
/// or [`Edition::FIRST`] when the text has no directive.
///
/// The directive is a line comment among the leading lines of the text,
/// before anything but comments and blank lines, that starts with
/// `#! edition`, is the first thing on its line after any spaces and tabs,
/// and names the edition with a decimal number. Only `text` is read, so a
/// host can learn the edition of a file before it checks it.
///
/// # Errors
///
/// Returns `E0730` for a malformed directive, a second one, or one after
/// the leading lines, and `E0731` for an edition that this release does
/// not read. When the text has several errors, the first one is returned.
///
/// ```
/// use stav::{Edition, edition};
///
/// assert_eq!(edition("#! edition 1\nport = 80\n")?, Edition::FIRST);
/// assert_eq!(edition("port = 80\n")?, Edition::FIRST);
/// assert_eq!(edition("#! edition 99\n").unwrap_err().code, "E0731");
/// # Ok::<(), stav::Diagnostic>(())
/// ```
#[allow(
    clippy::result_large_err,
    reason = "the public API returns a single Diagnostic by value"
)]
pub fn edition(text: &str) -> Result<Edition, Diagnostic> {
    let header = header(text);
    let tokens = lex_as(text, header.edition.unwrap_or(Edition::FIRST));
    let first = header
        .diagnostics
        .into_iter()
        .chain(misplaced(text, &tokens, header.end))
        .min_by_key(|d| d.span.start);
    match first {
        Some(error) => Err(error),
        None => Ok(header.edition.unwrap_or(Edition::FIRST)),
    }
}

/// What the leading lines of a text say about its edition.
pub(crate) struct Header {
    /// The edition of the text, or `None` when its directive cannot be
    /// read or is repeated.
    pub(crate) edition: Option<Edition>,
    /// The offset of the first byte after the leading lines.
    pub(crate) end: usize,
    /// The span of the first edition directive, if the text has one.
    pub(crate) directive: Option<Span>,
    /// The errors of the directives among the leading lines.
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// Reads the edition directives among the leading lines of `text`. Only
/// spaces, tabs, line feeds and comments are read, so the result does not
/// depend on how any edition lexes the rest of the text. A line that holds
/// only a carriage return is blank.
pub(crate) fn header(text: &str) -> Header {
    let mut header = Header {
        edition: Some(Edition::FIRST),
        end: text.len(),
        directive: None,
        diagnostics: Vec::new(),
    };
    let mut start = 0;
    while start < text.len() {
        let end = text[start..].find('\n').map_or(text.len(), |i| start + i);
        let content = text[start..end].trim_start_matches([' ', '\t']);
        let span = Span {
            start: end - content.len(),
            end,
        };
        if !matches!(content, "" | "\r") && !content.starts_with('#') {
            header.end = span.start;
            break;
        }
        if let Some(words) = arguments(text, span) {
            match header.directive {
                None => {
                    header.directive = Some(span);
                    match read(&words, span) {
                        Ok(edition) => header.edition = Some(edition),
                        Err(error) => {
                            header.edition = None;
                            header.diagnostics.push(*error);
                        }
                    }
                }
                Some(first) => {
                    header.edition = None;
                    header.diagnostics.push(
                        Diagnostic::error("E0730", span, "the file declares its edition twice")
                            .with_label(None, first, "the edition is declared here first")
                            .with_help("remove one of the `#! edition` directives"),
                    );
                }
            }
        }
        start = end + 1;
    }
    header
}

/// Returns an `E0730` error for every edition directive of `tokens` that
/// stands at or after `end`, the end of the leading lines.
pub(crate) fn misplaced<'t>(
    text: &'t str,
    tokens: &'t Tokens,
    end: usize,
) -> impl Iterator<Item = Diagnostic> + 't {
    let comments = tokens.kinds().iter().enumerate();
    comments
        .filter(|(_, kind)| **kind == TokenKind::Comment)
        .map(|(index, _)| tokens.span(index))
        .filter(move |span| span.start >= end && arguments(text, *span).is_some())
        .map(|span| {
            Diagnostic::error(
                "E0730",
                span,
                "`#! edition` stands after the leading lines of the file",
            )
            .with_help(
                "move it to the top of the file, where only comments and blank lines may stand before it",
            )
        })
}

/// Returns the words after `edition`, each with its offset in the comment,
/// when the comment at `comment` in `text` is an edition directive.
fn arguments(text: &str, comment: Span) -> Option<Vec<(usize, &str)>> {
    directive(text, comment)?;
    let mut words = words(&text[comment.range()]).into_iter().skip(1);
    let (_, keyword) = words.next()?;
    (keyword == "edition").then(|| words.collect())
}

/// Reads the edition that the words of a directive name, where `comment`
/// is the span of the directive.
fn read(words: &[(usize, &str)], comment: Span) -> Result<Edition, Box<Diagnostic>> {
    let start = comment.start;
    let span = |offset: usize, word: &str| Span {
        start: start + offset,
        end: start + offset + word.len(),
    };
    let error = |span: Span, message: String, help: &str| {
        Box::new(Diagnostic::error("E0730", span, message).with_help(help))
    };
    let [(offset, number), rest @ ..] = words else {
        return Err(error(
            comment,
            "the edition directive names no edition".to_owned(),
            "write the edition after it, such as `#! edition 1`",
        ));
    };
    let (offset, number) = (*offset, *number);
    let well_formed =
        number.bytes().all(|b| b.is_ascii_digit()) && (number == "0" || !number.starts_with('0'));
    if !well_formed {
        return Err(error(
            span(offset, number),
            format!("`{number}` is not an edition number"),
            "write the edition as a decimal number without a sign or a leading zero, such as `#! edition 1`",
        ));
    }
    if let (Some(&(first, _)), Some(&(last, word))) = (rest.first(), rest.last()) {
        return Err(error(
            Span {
                start: start + first,
                end: span(last, word).end,
            },
            "the edition directive has text after the edition".to_owned(),
            "remove the text after the edition number",
        ));
    }
    number
        .parse()
        .ok()
        .and_then(Edition::new)
        .ok_or_else(|| Box::new(unread(number, span(offset, number))))
}

/// Returns the `E0731` error for the edition `number`, which this release
/// does not read.
pub(crate) fn unread(number: &str, span: Span) -> Diagnostic {
    let read = describe(&(Edition::FIRST..=newest()));
    let help = match number {
        "0" => "editions are numbered from 1",
        _ => "a newer release of Stav reads newer editions",
    };
    Diagnostic::error(
        "E0731",
        span,
        format!("this release of Stav reads {read}, not edition {number}"),
    )
    .with_help(help)
}

/// Returns the `E0732` error for a file of `edition` at `span`, whose
/// program accepts only the editions `accepted`.
pub(crate) fn excluded(
    edition: Edition,
    accepted: &RangeInclusive<Edition>,
    span: Span,
) -> Diagnostic {
    let help = match accepted.is_empty() {
        true => "the host of the program accepts no edition, so it refuses every file".to_owned(),
        false => format!(
            "write the file in an edition that the program accepts, or have its host accept edition {}",
            edition.0
        ),
    };
    Diagnostic::error(
        "E0732",
        span,
        format!(
            "this program accepts {}, not edition {}",
            describe(accepted),
            edition.0
        ),
    )
    .with_help(help)
}

/// Describes the editions of `range`, such as `editions 1 to 2`.
fn describe(range: &RangeInclusive<Edition>) -> String {
    let (first, last) = (range.start().0, range.end().0);
    match first.cmp(&last) {
        Ordering::Less => format!("editions {first} to {last}"),
        Ordering::Equal => format!("only edition {first}"),
        Ordering::Greater => "no edition".to_owned(),
    }
}

/// Returns the words of `line` that whitespace separates, each with its
/// offset.
fn words(line: &str) -> Vec<(usize, &str)> {
    let mut words = Vec::new();
    let mut word = None;
    for (i, c) in line.char_indices().chain([(line.len(), ' ')]) {
        match (word, c.is_whitespace()) {
            (None, false) => word = Some(i),
            (Some(start), true) => {
                words.push((start, &line[start..i]));
                word = None;
            }
            _ => {}
        }
    }
    words
}

#[cfg(test)]
#[path = "edition_tests.rs"]
mod tests;
