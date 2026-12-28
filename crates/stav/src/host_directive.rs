//! Reading the host interface named by a source directive.

use crate::lexer::{directive, lex_file};
use crate::watch::Watch;
use crate::{Diagnostic, Span, TokenKind};

/// The host interface named by a leading `#! host` line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostDirective<'a> {
    /// The reference as written in the source.
    pub reference: HostRef<'a>,
    /// The byte range of the directive line.
    pub span: Span,
    /// The byte range of the reference within the line.
    pub reference_span: Span,
}

/// A host interface reference borrowed from source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRef<'a> {
    /// An installed interface name such as `app` or `app/plugin`.
    Name(&'a str),
    /// A relative file path beginning with `./` or `../`, with its original spelling.
    Path(&'a str),
    /// An `https://` reference as written, for the caller to validate during lookup.
    Url(&'a str),
}

impl<'a> HostRef<'a> {
    /// Reads an interface reference, such as the value of a `stav.host.stav` field.
    ///
    /// # Errors
    ///
    /// Reports `E0729` at `span` if the reference has no valid form.
    pub fn parse(text: &'a str, span: Span) -> Result<Self, Box<Diagnostic>> {
        if is_name(text) {
            return Ok(Self::Name(text));
        }
        if let Some(rest) = text.strip_prefix("https://")
            && !rest.is_empty()
            && !rest.contains(|c: char| c.is_whitespace() || c.is_control())
        {
            return Ok(Self::Url(text));
        }
        if text.starts_with("./") || text.starts_with("../") {
            if text.contains('\0') {
                return Err(Box::new(
                    Diagnostic::error("E0729", span, "the host interface path contains a NUL byte")
                        .with_help("remove the NUL byte from the filename"),
                ));
            }
            if matches!(
                text.rsplit(std::path::is_separator).next(),
                Some("" | "." | "..")
            ) {
                return Err(Box::new(
                    Diagnostic::error("E0729", span, "the host interface path names a directory")
                        .with_help("write the path to the host interface file"),
                ));
            }
            return Ok(Self::Path(text));
        }
        let message = match text {
            "" => "the reference to a host interface is empty".to_owned(),
            _ => format!("`{text}` is not a reference to a host interface"),
        };
        let diagnostic = Diagnostic::error("E0729", span, message).with_help(
            "write a name such as `app` or `app/plugin`, a relative path that starts with `./` or `../`, or an `https://` URL without user information",
        );
        Err(Box::new(diagnostic))
    }
}

/// Returns the host directive among the leading comments and blank lines, or
/// `None` when the text has none. Reads only `text` and leaves resolution to
/// the caller.
///
/// # Errors
///
/// Returns `E0729` for a misplaced or repeated directive or an unrecognized
/// reference form. A relative path must start with `./` or `../`, contain no
/// NUL byte and end in a component other than `.`, `..` or the empty string.
///
/// An `https://` prefix followed by nonempty text free of whitespace and
/// control characters yields [`HostRef::Url`]. The caller validates the URL
/// with its fetcher during interface lookup. Both `stav check` and the
/// language server report `E0729` at lookup if the URL fails validation.
///
/// ```
/// use stav::{HostRef, host_directive};
///
/// let directive = host_directive("#! host app/plugin")?.expect("the file names a host");
/// assert_eq!(directive.reference, HostRef::Name("app/plugin"));
/// # Ok::<(), stav::Diagnostic>(())
/// ```
#[allow(
    clippy::result_large_err,
    reason = "the public API returns a single Diagnostic by value"
)]
pub fn host_directive(text: &str) -> Result<Option<HostDirective<'_>>, Diagnostic> {
    // A directive names its host in one comment, and few files have one.
    let mut marks = text.match_indices('#');
    let names_host = |(at, _)| {
        let words = text[at..].strip_prefix("#!");
        words.is_some_and(|words| words.trim_start().starts_with("host"))
    };
    if !marks.any(names_host) {
        return Ok(None);
    }
    let mut leading = true;
    let mut found = None;
    for token in lex_file(text, &Watch::never()).0.iter() {
        match token.kind {
            TokenKind::Whitespace | TokenKind::Newline | TokenKind::DocComment => {}
            TokenKind::Error if blank_carriage_return(text, token.span) => {}
            TokenKind::Comment => {
                let Some(argument) = host_argument(text, token.span) else {
                    continue;
                };
                if found.is_some() {
                    return Err(Diagnostic::error(
                        "E0729",
                        token.span,
                        "the file names its host twice",
                    )
                    .with_help("remove one of the `#! host` directives"));
                }
                if !leading {
                    return Err(Diagnostic::error(
                        "E0729",
                        token.span,
                        "`#! host` stands after the leading lines of the file",
                    )
                    .with_help(
                        "move it to the top of the file, where only comments and blank lines may stand before it",
                    ));
                }
                found = Some(HostDirective {
                    reference: HostRef::parse(&text[argument.range()], argument)
                        .map_err(|error| *error)?,
                    span: token.span,
                    reference_span: argument,
                });
            }
            _ => leading = false,
        }
    }
    Ok(found)
}

/// Returns the span of the reference of a comment that is a `#! host`
/// directive, or `None` when the comment is no such directive.
fn host_argument(text: &str, comment: Span) -> Option<Span> {
    let words = directive(text, comment)?.trim_start();
    let after = words.strip_prefix("host")?;
    if !after.is_empty() && !after.starts_with(char::is_whitespace) {
        return None;
    }
    let argument = after.trim();
    let start = comment.end - after.trim_start().len();
    Some(Span {
        start,
        end: start + argument.len(),
    })
}

/// Returns whether the token at `span` is a carriage return that is all
/// that stands on its line after any spaces and tabs, which makes the line
/// blank.
fn blank_carriage_return(text: &str, span: Span) -> bool {
    &text[span.range()] == "\r" && matches!(text.as_bytes().get(span.end), None | Some(b'\n'))
}

/// Returns whether `text` is the name of an installed interface: one or
/// two segments separated by `/`, each matching `[a-z][a-z0-9-]{0,63}`.
fn is_name(text: &str) -> bool {
    let is_segment = |segment: &str| {
        segment.len() <= 64
            && segment.starts_with(|c: char| c.is_ascii_lowercase())
            && segment
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    match text.split_once('/') {
        Some((app, root)) => is_segment(app) && is_segment(root),
        None => is_segment(text),
    }
}
