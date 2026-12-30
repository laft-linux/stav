//! Lexical analysis, turning source text into tokens.
//!
//! The lexer is lossless. Every byte of the source belongs to exactly one
//! token, including whitespace, comments and line feeds, so concatenating the
//! text of all tokens reproduces the source.
//!
//! # Strings
//!
//! A string is a sequence of tokens rather than a single token, so that a
//! parser can see its parts:
//!
//! ```text
//! string = start { StrText | StrEscape | StrLayout | Error | interpolation } [ end ]
//! interpolation = InterpStart { token } [ InterpEnd ]
//! ```
//!
//! The start is one of [`TokenKind::StrStart`], [`TokenKind::MStrStart`],
//! [`TokenKind::RawStrStart`] and [`TokenKind::RawMStrStart`], and the end is
//! [`TokenKind::StrEnd`] or [`TokenKind::MStrEnd`]. The delimiters of a raw
//! string include its hashes, when it has any, so `r#"` is one start token
//! and `"#` one end token. The tokens of an
//! interpolation are ordinary tokens and may contain further strings. The
//! end tokens are missing only when the string is unterminated, which is
//! always reported.
//!
//! The value of a string is the concatenation of its [`TokenKind::StrText`]
//! tokens, the characters its [`TokenKind::StrEscape`] tokens stand for and
//! the values of its interpolations. [`TokenKind::StrLayout`] tokens are
//! skipped. For multi-line strings, the lexer has already split off the
//! indentation of the closing delimiter from every line, so the value needs
//! no further processing.
//!
//! A single-line string and its interpolations end at the end of the line.
//! An interpolation inside a multi-line string may span several lines.

use std::borrow::Cow;

use crate::check::MAX_SOURCE_LIMIT;
use crate::check::load::size;
use crate::diagnostic::Diagnostic;
use crate::edition::{self, Edition};
use crate::span::Span;
use crate::token::{Token, TokenKind, Tokens};
use crate::watch::Watch;

pub(crate) const MAX_IDENT_LEN: usize = 255;

/// The tokens and lexical errors of one source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lexed {
    /// Every token of the source in order. Spans are contiguous and start at
    /// offset zero. The last token is always [`TokenKind::Eof`].
    pub tokens: Vec<Token>,
    /// The lexical errors, ordered by the start of their span.
    pub diagnostics: Vec<Diagnostic>,
}

/// Returns whether `value` reads as one word that a symbol type accepts,
/// such as `x86_64`, `Utility` or `name@1.2`.
pub(crate) fn is_symbol_word(value: &str) -> bool {
    matches!(
        single_token(value),
        Some(TokenKind::Ident | TokenKind::TypeIdent | TokenKind::SymWord)
    )
}

/// Returns the kind when the entire text lexes as one token without diagnostics.
pub(crate) fn single_token(text: &str) -> Option<TokenKind> {
    let lexed = lex(text);
    match lexed.tokens.as_slice() {
        [token, end]
            if lexed.diagnostics.is_empty()
                && end.kind == TokenKind::Eof
                && token.span.end == text.len() =>
        {
            Some(token.kind)
        }
        _ => None,
    }
}

/// Returns the text after `#! ` of the comment at `comment` in `text`, or
/// `None` when the comment is no directive.
///
/// A directive is a line comment that starts with `#! ` and is the first
/// thing on its line after any spaces and tabs. Indentation never decides
/// whether a comment is a directive, so laying out a file cannot change
/// which of its comments are directives.
pub(crate) fn directive(text: &str, comment: Span) -> Option<&str> {
    let line = text[..comment.start].rfind('\n').map_or(0, |i| i + 1);
    text[line..comment.start]
        .bytes()
        .all(|b| matches!(b, b' ' | b'\t'))
        .then(|| text[comment.range()].strip_prefix("#! "))
        .flatten()
}

/// The bytes that the lexer reads between two looks whether to stop.
const PIECE: usize = 4096;

/// Returns how many tokens a list has room for at first. Memory that is never
/// written costs nothing, while a list that grows is copied, so there is room for
/// dense source, unless it is large.
fn expected_tokens(source: &str) -> usize {
    match source.len() {
        len @ ..=1_048_576 => len * 3 / 4 + 1,
        len => len / 4,
    }
}

/// Splits `source` into tokens.
///
/// Lexing never fails and never panics. Text that cannot be lexed becomes
/// [`TokenKind::Error`] tokens or tokens with a diagnostic, and lexing
/// continues after it.
///
/// The `#! edition` directive among the leading lines is read before the
/// rest of the text, which is lexed under the edition it declares. A
/// malformed, repeated or misplaced directive is reported as `E0730`, and
/// an edition that this release does not read as `E0731`. A text whose
/// directive is repeated or cannot be read reports the errors of its
/// directives alone, because the rest of it may be written for another
/// edition.
///
/// # Examples
///
/// ```
/// use stav::{TokenKind, lex};
///
/// let source = "port = 8080 # default\n";
/// let lexed = lex(source);
/// assert!(lexed.diagnostics.is_empty());
///
/// let kinds: Vec<TokenKind> = lexed
///     .tokens
///     .iter()
///     .map(|t| t.kind)
///     .filter(|k| !k.is_trivia())
///     .collect();
/// assert_eq!(
///     kinds,
///     [TokenKind::Ident, TokenKind::Eq, TokenKind::Int, TokenKind::Newline, TokenKind::Eof],
/// );
///
/// let text: String = lexed.tokens.iter().map(|t| t.text(source)).collect();
/// assert_eq!(text, source);
/// ```
pub fn lex(source: &str) -> Lexed {
    let (source, too_large) = readable(source);
    let (tokens, mut diagnostics, _) = lex_file(source, &Watch::never());
    diagnostics.extend(too_large);
    Lexed {
        tokens: tokens.iter().collect(),
        diagnostics,
    }
}

/// Returns the text to read for `source`. An index into a text that is longer
/// than [`MAX_SOURCE_LIMIT`] may not fit 32 bits, so such a text is read as an
/// empty one, with an error.
pub(crate) fn readable(source: &str) -> (&str, Option<Diagnostic>) {
    readable_within(source, MAX_SOURCE_LIMIT)
}

fn readable_within(source: &str, limit: usize) -> (&str, Option<Diagnostic>) {
    if source.len() <= limit {
        return (source, None);
    }
    let error = Diagnostic::error(
        "E0706",
        Span { start: 0, end: 0 },
        format!("the text is larger than {}", size(limit)),
    );
    ("", Some(error))
}

/// Lexes `source` under the edition that its `#! edition` directive
/// declares, which is read first, and returns that edition, or `None` when
/// the directive is repeated or cannot be read. The diagnostics of such a file are those
/// of its directives alone, because the rest of its text may be written for
/// an edition that this release does not read. When `watch` stops it, the
/// tokens are those found until then.
pub(crate) fn lex_file(
    source: &str,
    watch: &Watch<'_>,
) -> (Tokens, Vec<Diagnostic>, Option<Edition>) {
    let header = edition::header(source);
    let lexer = finished(source, header.edition.unwrap_or(Edition::FIRST), watch);
    let mut diagnostics = match header.edition {
        Some(_) => lexer.diagnostics,
        None => Vec::new(),
    };
    diagnostics.extend(header.diagnostics);
    diagnostics.extend(edition::misplaced(source, &lexer.tokens, header.end));
    diagnostics.sort_by_key(|d| d.span.start);
    (lexer.tokens, diagnostics, header.edition)
}

/// Splits `source` into tokens as a file of `edition` reads it, whatever
/// its own directive says.
pub(crate) fn lex_as(source: &str, edition: Edition) -> Tokens {
    finished(source, edition, &Watch::never()).tokens
}

/// Splits `source` into tokens as an expression or a type of `edition`, where
/// no statement starts, and returns the lexical errors too.
pub(crate) fn lex_fragment(
    source: &str,
    edition: Edition,
    watch: &Watch<'_>,
) -> (Tokens, Vec<Diagnostic>) {
    let mut lexer = Lexer::new(source, edition, watch);
    lexer.block_labels.scope.statements = false;
    lexer.run();
    lexer.diagnostics.sort_by_key(|d| d.span.start);
    (lexer.tokens, lexer.diagnostics)
}

/// Lexes `source` under `edition` and returns the finished lexer.
fn finished<'a>(source: &'a str, edition: Edition, watch: &'a Watch<'a>) -> Lexer<'a> {
    let mut lexer = Lexer::new(source, edition, watch);
    lexer.run();
    lexer
}

struct Lexer<'a> {
    src: &'a str,
    watch: &'a Watch<'a>,
    /// The edition whose keywords the lexer reads.
    edition: Edition,
    bytes: &'a [u8],
    pos: usize,
    tokens: Tokens,
    diagnostics: Vec<Diagnostic>,
    /// The strings and interpolations the lexer is inside of, innermost
    /// last. Nesting is tracked here rather than by recursion so that deeply
    /// nested input cannot overflow the stack.
    modes: Vec<Mode>,
    /// The last possible closing quote before a block body on the current
    /// line. A quoted interpolation may contain further quoted strings.
    label_line: Option<(usize, Option<usize>)>,
    block_labels: BlockLabels,
    /// The index in `modes` of the outermost open single-line string. Every
    /// mode from there on ends at the next line feed.
    single_line_from: Option<usize>,
    /// Indentation tokens of multi-line strings that are deeper than the
    /// indentation of the closing `"""`, given as the token start and the
    /// length of the closing indentation. That length stays layout, and only
    /// the excess indentation beyond it becomes literal text. The splits are
    /// applied in one pass at the end, because rewriting tokens when each
    /// string closes is quadratic in the nesting depth.
    layout_splits: Vec<(usize, usize)>,
}

/// A compact label can only start a statement. Track delimiter and statement
/// context up to each byte prefix without rescanning earlier tokens.
#[derive(Default)]
struct BlockLabels {
    scope: LabelScope,
    parents: Vec<LabelScope>,
    scanned: usize,
    previous: Option<TokenKind>,
    newline: bool,
    last_body: bool,
}

impl BlockLabels {
    fn at_statement_boundary(&mut self, kinds: &[TokenKind]) -> bool {
        use TokenKind as T;
        for &kind in &kinds[self.scanned..] {
            if !kind.is_trivia() {
                self.observe(kind);
            }
        }
        self.scanned = kinds.len();
        self.scope.statements
            && self.scope.accepts_separator()
            && (self.newline || matches!(self.previous, None | Some(T::LBrace | T::Comma)))
    }

    fn observe(&mut self, k: TokenKind) {
        use TokenKind as T;
        if k == T::Newline {
            self.newline = self
                .previous
                .is_none_or(|prev| !crate::parser::continues_after(prev));
            return;
        }
        if self.newline && self.scope.accepts_separator() && !crate::parser::continues_before(k) {
            self.scope.start_element();
        }
        self.newline = false;
        match k {
            T::LBrace | T::LParen | T::LBracket | T::InterpStart => {
                let statements =
                    k == T::LBrace && self.scope.opens_body(self.previous, self.last_body);
                self.parents.push(std::mem::replace(
                    &mut self.scope,
                    LabelScope {
                        statements,
                        ..LabelScope::default()
                    },
                ));
            }
            T::RBrace | T::RParen | T::RBracket | T::InterpEnd => {
                if let Some(outer) = self.parents.pop() {
                    self.last_body = self.scope.statements;
                    self.scope = outer;
                }
            }
            T::ForKw if self.scope.head.is_none() => {
                self.scope.head = Some(k);
                self.scope.bindings = 1;
            }
            T::IfKw | T::MatchKw if self.scope.control() && self.scope.bindings == 0 => {
                if self.previous != Some(T::ElseKw) || !self.last_body {
                    self.scope.conditions += 1;
                }
            }
            T::LetKw if self.scope.head.is_some() => {
                self.scope.bindings += 1;
            }
            T::InKw => self.scope.bindings = self.scope.bindings.saturating_sub(1),
            T::Lt if self.scope.in_type_header() => self.scope.type_angles += 1,
            T::Gt if self.scope.type_angles > 0 => self.scope.type_angles -= 1,
            T::Comma if self.scope.accepts_separator() => self.scope.start_element(),
            T::Eq => self.scope.assigned = true,
            _ => {
                self.scope.head.get_or_insert(k);
            }
        }
        self.previous = Some(k);
    }
}

#[derive(Default)]
struct LabelScope {
    statements: bool,
    head: Option<TokenKind>,
    assigned: bool,
    bindings: usize,
    conditions: usize,
    type_angles: usize,
}

impl LabelScope {
    fn accepts_separator(&self) -> bool {
        self.bindings == 0 && self.type_angles == 0
    }

    // Commas and newlines inside type lists cannot separate statements.
    // In value expressions the same angle brackets are comparisons.
    fn in_type_header(&self) -> bool {
        use TokenKind as T;
        self.head == Some(T::TypeKw)
            || (!self.assigned && matches!(self.head, Some(T::StructKw | T::FnKw | T::LetKw)))
    }

    fn control(&self) -> bool {
        matches!(
            self.head,
            Some(TokenKind::IfKw | TokenKind::ForKw | TokenKind::ElseKw)
        )
    }

    fn start_element(&mut self) {
        *self = Self {
            statements: self.statements,
            ..Self::default()
        };
    }

    fn opens_body(&mut self, previous: Option<TokenKind>, last_body: bool) -> bool {
        use TokenKind as T;
        match previous {
            Some(T::PartKw) => true,
            Some(T::ElseKw) => last_body,
            _ if !self.statements || !self.accepts_separator() => false,
            _ if self.control() => {
                let complete = previous.is_some_and(|kind| {
                    !crate::parser::continues_after(kind)
                        && !matches!(
                            kind,
                            T::IfKw | T::MatchKw | T::LetKw | T::DotDot | T::DotDotEq | T::Gt
                        )
                });
                if complete && self.conditions > 0 {
                    self.conditions -= 1;
                    false
                } else {
                    complete
                }
            }
            _ => !self.assigned && matches!(self.head, Some(T::Ident | T::TypeIdent)),
        }
    }
}

enum Mode {
    /// Inside `#{ }`, counting the `{` that are still open within it.
    Interp {
        open_braces: u32,
    },
    Str(StrFrame),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StrForm {
    Plain,
    Multi,
    Raw,
    RawMulti,
}

impl StrFrame {
    /// Returns the length of the opening delimiter, hashes included.
    fn opener_len(&self) -> usize {
        self.form.opener_len() + self.hashes
    }

    /// Returns the closing delimiter, hashes included.
    fn closer(&self) -> String {
        let quotes = if self.form.is_multi() { "\"\"\"" } else { "\"" };
        format!("{quotes}{}", "#".repeat(self.hashes))
    }
}

impl StrForm {
    fn opener_len(self) -> usize {
        match self {
            Self::Plain => 1,
            Self::Raw => 2,
            Self::Multi => 3,
            Self::RawMulti => 4,
        }
    }

    fn is_multi(self) -> bool {
        matches!(self, Self::Multi | Self::RawMulti)
    }

    fn is_raw(self) -> bool {
        matches!(self, Self::Raw | Self::RawMulti)
    }
}

struct StrFrame {
    form: StrForm,
    /// The number of `#` between the `r` and the quotes of a raw string.
    hashes: usize,
    start: usize,
    /// The lines of a multi-line string that started inside its literal
    /// text, in order.
    lines: Vec<Line>,
    bad_opener: bool,
}

/// A line of a multi-line string and the end of its leading whitespace.
#[derive(Clone, Copy)]
struct Line {
    start: usize,
    indent_end: usize,
}

impl<'a> Lexer<'a> {
    /// Returns a lexer at the start of `source`.
    fn new(source: &'a str, edition: Edition, watch: &'a Watch<'a>) -> Self {
        Self {
            src: source,
            watch,
            edition,
            bytes: source.as_bytes(),
            pos: 0,
            tokens: Tokens::with_capacity(expected_tokens(source)),
            diagnostics: Vec::new(),
            modes: Vec::new(),
            single_line_from: None,
            layout_splits: Vec::new(),
            label_line: None,
            block_labels: BlockLabels {
                scope: LabelScope {
                    statements: true,
                    ..LabelScope::default()
                },
                ..BlockLabels::default()
            },
        }
    }

    fn run(&mut self) {
        if let Some(cr) = self.src.find('\r') {
            // One error covers every carriage return in the file, because
            // they nearly always come from line endings throughout it.
            self.error(
                "E0114",
                cr,
                cr + 1,
                "carriage return is not allowed".to_owned(),
                Some("save the file with LF line endings".to_owned()),
            );
        }
        if self.src.starts_with('\u{feff}') {
            self.pos = '\u{feff}'.len_utf8();
            self.push(TokenKind::Error, 0);
            self.error(
                "E0101",
                0,
                self.pos,
                "byte order mark is not allowed".to_owned(),
                Some("save the file as UTF-8 without a byte order mark".to_owned()),
            );
        }
        while self.pos < self.bytes.len() && !self.watch.stopped_now() {
            let piece = self.bytes.len().min(self.pos + PIECE);
            while self.pos < piece {
                match self.modes.last() {
                    _ if self.single_line_from.is_some() && self.peek(0) == Some(b'\n') => {
                        self.end_single_line_strings();
                    }
                    Some(Mode::Str(frame)) => {
                        let (form, hashes) = (frame.form, frame.hashes);
                        match form {
                            StrForm::Plain | StrForm::Raw => self.lex_single_line(form, hashes),
                            StrForm::Multi | StrForm::RawMulti => self.lex_multi_line(form, hashes),
                        }
                    }
                    Some(Mode::Interp { .. }) => self.lex_code(),
                    None => {
                        self.lex_plain(piece);
                        if self.pos < piece {
                            self.lex_code();
                        }
                    }
                }
            }
        }
        while let Some(mode) = self.pop_mode() {
            if let Mode::Str(frame) = mode {
                self.unterminated(&frame, false);
            }
        }
        self.apply_layout_splits();
        self.tokens.end(self.bytes.len());
    }

    /// Lexes tokens outside strings up to `piece`, or up to the first one that
    /// takes more than a look at its bytes and at the one or two after it.
    /// Most of a text goes through this loop, which is there for speed only,
    /// because [`Lexer::lex_code`] lexes the same tokens.
    fn lex_plain(&mut self, piece: usize) {
        let bytes = self.bytes;
        let byte = |at: usize| bytes.get(at).copied().unwrap_or(0);
        let mut pos = self.pos;
        while pos < piece {
            let start = pos;
            let first = bytes[pos];
            pos += 1;
            let kind = match PLAIN[usize::from(first)] {
                Plain::Space => {
                    while matches!(byte(pos), b' ' | b'\t') {
                        pos += 1;
                    }
                    TokenKind::Whitespace
                }
                Plain::Word => {
                    while is_ident_char(byte(pos)) {
                        pos += 1;
                    }
                    let more = match byte(pos) {
                        b'-' => is_ident_char(byte(pos + 1)),
                        b'.' => byte(pos + 1).is_ascii_digit(),
                        b':' => is_lower(byte(pos + 1)),
                        b'@' | b'{' | b'"' | b'#' => true,
                        _ => pos - start > MAX_IDENT_LEN,
                    };
                    if more {
                        break;
                    }
                    match TokenKind::keyword(self.slice(start, pos), self.edition) {
                        Some(keyword) => keyword,
                        None if first.is_ascii_uppercase() => TokenKind::TypeIdent,
                        None => TokenKind::Ident,
                    }
                }
                Plain::Digit => {
                    while byte(pos).is_ascii_digit() {
                        pos += 1;
                    }
                    let len = pos - start;
                    let padded = first == b'0' && len > 1;
                    if padded || len > SHORT_INT || byte(pos) == b'.' || is_ident_char(byte(pos)) {
                        break;
                    }
                    TokenKind::Int
                }
                Plain::Quote => {
                    while BYTES[usize::from(byte(pos))] & TEXT != 0 && pos < bytes.len() {
                        pos += 1;
                    }
                    let empty = pos == start + 1;
                    if byte(pos) != b'"' || (empty && byte(pos + 1) == b'"') {
                        break;
                    }
                    self.tokens.push(TokenKind::StrStart, start);
                    if !empty {
                        self.tokens.push(TokenKind::StrText, start + 1);
                    }
                    self.tokens.push(TokenKind::StrEnd, pos);
                    pos += 1;
                    self.pos = pos;
                    continue;
                }
                Plain::Sign(kind) => kind,
                Plain::Short(kind) if !is_sign_rest(byte(pos)) => kind,
                Plain::Short(_) | Plain::Other => break,
            };
            self.tokens.push(kind, start);
            self.pos = pos;
        }
    }

    fn lex_code(&mut self) {
        use TokenKind as T;

        let start = self.pos;
        let b = self.bytes[start];
        let next = self.peek(1);
        let (kind, len) = match b {
            b' ' | b'\t' => {
                self.eat_while(|b| b == b' ' || b == b'\t');
                return self.push(T::Whitespace, start);
            }
            b'\n' => (T::Newline, 1),
            b'#' => return self.lex_comment(),
            b'"' if self.at("\"\"\"") => return self.open_string(StrForm::Multi, 0),
            b'"' => return self.open_string(StrForm::Plain, 0),
            b'b' if self.at("b\"") || self.at("b64\"") => {
                let base64 = next == Some(b'6');
                let quote = start + if base64 { 3 } else { 1 };
                if self.block_labels.at_statement_boundary(self.tokens.kinds())
                    && self.block_label_at(quote)
                {
                    return self.lex_word();
                }
                return self.lex_bytes(base64);
            }
            b'r' => {
                if let Some((form, hashes)) = self.raw_string() {
                    return self.open_string(form, hashes);
                }
                return self.lex_word();
            }
            b'0'..=b'9' => return self.lex_number(),
            b if is_ident_start(char::from(b)) => return self.lex_word(),
            b'.' if self.at("./") || self.at("../") => return self.lex_path(),
            b'.' if self.at("..=") => (T::DotDotEq, 3),
            b'.' if next == Some(b'.') => (T::DotDot, 2),
            b'.' => (T::Dot, 1),
            b'?' if next == Some(b'.') => (T::QuestionDot, 2),
            b'?' if next == Some(b'?') => (T::QuestionQuestion, 2),
            b'{' => {
                if let Some(Mode::Interp { open_braces }) = self.modes.last_mut() {
                    *open_braces = open_braces.saturating_add(1);
                }
                (T::LBrace, 1)
            }
            b'}' => match self.modes.last_mut() {
                Some(Mode::Interp { open_braces: 0 }) => {
                    self.pop_mode();
                    (T::InterpEnd, 1)
                }
                Some(Mode::Interp { open_braces }) => {
                    *open_braces -= 1;
                    (T::RBrace, 1)
                }
                _ => (T::RBrace, 1),
            },
            b'[' => (T::LBracket, 1),
            b']' => (T::RBracket, 1),
            b'(' => (T::LParen, 1),
            b')' => (T::RParen, 1),
            b',' => (T::Comma, 1),
            b':' => (T::Colon, 1),
            b'=' if next == Some(b'=') => (T::EqEq, 2),
            b'=' if next == Some(b'>') => (T::FatArrow, 2),
            b'=' => (T::Eq, 1),
            b'-' if next == Some(b'>') => (T::Arrow, 2),
            b'-' => (T::Minus, 1),
            b'+' if next == Some(b'+') => (T::PlusPlus, 2),
            b'+' => (T::Plus, 1),
            b'*' => (T::Star, 1),
            b'/' => (T::Slash, 1),
            b'%' => (T::Percent, 1),
            b'<' if next == Some(b'=') => (T::LtEq, 2),
            b'<' => (T::Lt, 1),
            b'>' if next == Some(b'=') => (T::GtEq, 2),
            b'>' => (T::Gt, 1),
            b'!' if next == Some(b'=') => (T::NotEq, 2),
            b'!' => (T::Bang, 1),
            b'&' if next == Some(b'&') => (T::AndAnd, 2),
            b'|' if next == Some(b'|') => (T::OrOr, 2),
            b'|' => (T::Pipe, 1),
            _ => return self.lex_unexpected(self.current()),
        };
        self.pos += len;
        self.push(kind, start);
    }

    fn block_label_at(&mut self, quote: usize) -> bool {
        let rest = &self.src[quote + 1..];
        if rest.starts_with("\"\"") {
            return true;
        }
        let mut chars = rest.char_indices();
        while let Some((offset, ch)) = chars.next() {
            match ch {
                '"' => {
                    return rest[offset + 1..]
                        .trim_start_matches([' ', '\t'])
                        .starts_with('{');
                }
                '\n' => break,
                '\\' => {
                    if matches!(chars.next(), None | Some((_, '\n'))) {
                        break;
                    }
                }
                '#' if rest[offset + 1..].starts_with('{') => {
                    return self.interpolated_block_label_at(quote);
                }
                _ => {}
            }
        }
        false
    }

    fn interpolated_block_label_at(&mut self, quote: usize) -> bool {
        if self.label_line.is_none_or(|(end, _)| quote >= end) {
            let line = self.src[quote..].split('\n').next().unwrap_or_default();
            let closing = line.match_indices('"').rfind(|(index, _)| {
                line[index + 1..]
                    .trim_start_matches([' ', '\t'])
                    .starts_with('{')
            });
            self.label_line = Some((quote + line.len(), closing.map(|(index, _)| quote + index)));
        }
        self.label_line
            .is_some_and(|(_, close)| close.is_some_and(|end| end > quote))
    }

    fn lex_bytes(&mut self, base64: bool) {
        let start = self.pos;
        self.pos += if base64 { 4 } else { 2 };
        let body_start = self.pos;
        while let Some(byte) = self.peek(0) {
            match byte {
                b'"' | b'\n' => break,
                // Consume an invalid escape as a unit so its quote does not
                // start another literal while recovering.
                b'\\' if !base64 => {
                    self.pos += 1;
                    if !matches!(self.peek(0), None | Some(b'\n')) {
                        self.bump_char();
                    }
                }
                _ => self.bump_char(),
            }
        }
        let body = self.slice(body_start, self.pos);
        let closed = self.peek(0) == Some(b'"');
        self.pos += usize::from(closed);
        self.push(TokenKind::Bytes, start);
        let (result, message, help) = if base64 {
            (
                crate::bytes::base64(body),
                "invalid base64 byte literal",
                "use the standard base64 alphabet and include the required padding",
            )
        } else {
            (
                crate::bytes::escaped(body),
                "invalid character or escape in byte literal",
                "write printable ASCII directly and other bytes as a backslash, x and two hex digits",
            )
        };
        if let Err(range) = result {
            self.error(
                "E0115",
                body_start + range.start,
                body_start + range.end,
                message.to_owned(),
                Some(help.to_owned()),
            );
        } else if !closed {
            self.error(
                "E0115",
                start,
                body_start,
                "unterminated byte literal".to_owned(),
                Some("close the literal with a double quote before the end of the line".to_owned()),
            );
        }
    }

    /// Returns the text up to the next `'` on the line, when that `'` ends
    /// a string in single quotes that starts at the current position. A `#`
    /// may start a comment and a `"` a string, so neither may stand between
    /// the quotes, and inside an interpolation a brace may end it.
    fn single_quoted(&self) -> Option<&'a str> {
        let rest = self.src.get(self.pos + 1..)?;
        let in_interp = matches!(self.modes.last(), Some(Mode::Interp { .. }));
        let end = rest.find(|c| {
            matches!(c, '\'' | '"' | '#' | '\n') || (in_interp && matches!(c, '{' | '}'))
        })?;
        rest[end..].starts_with('\'').then(|| &rest[..end])
    }

    fn lex_unexpected(&mut self, c: char) {
        let start = self.pos;
        let single_quoted = (c == '\'').then(|| self.single_quoted()).flatten();
        self.pos += c.len_utf8();
        if let Some(text) = single_quoted {
            self.pos = start + text.len() + 2;
        }
        self.push(TokenKind::Error, start);
        let end = self.pos;
        match c {
            // Every carriage return is already covered by one file-level error.
            '\r' => {}
            '@' => self.error(
                "E0105",
                start,
                end,
                "`@` is only allowed inside a symbol word".to_owned(),
                Some("write the name and version without spaces, like `name@1.2`".to_owned()),
            ),
            '&' => self.error(
                "E0113",
                start,
                end,
                "unexpected character `&`".to_owned(),
                Some("write `&&` for logical and".to_owned()),
            ),
            c if c.is_whitespace() => self.error(
                "E0102",
                start,
                end,
                format!("invalid whitespace character U+{:04X}", c as u32),
                Some("use spaces or tabs".to_owned()),
            ),
            c => {
                self.error(
                    "E0113",
                    start,
                    end,
                    format!("unexpected character {}", describe_char(c)),
                    single_quoted.map(single_quotes_help),
                );
            }
        }
    }

    fn lex_comment(&mut self) {
        let start = self.pos;
        self.eat_while(|b| b != b'\n');
        let text = self.slice(start, self.pos);
        let doc = text
            .strip_prefix("##")
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '));
        let kind = if doc {
            TokenKind::DocComment
        } else {
            TokenKind::Comment
        };
        self.push(kind, start);
    }

    fn lex_word(&mut self) {
        let start = self.pos;
        self.pos += 1;
        self.eat_word_rest();
        let ident_end = self.pos;
        if let Some(keyword) = TokenKind::keyword(self.slice(start, ident_end), self.edition) {
            return self.push(keyword, start);
        }
        if ident_end - start > MAX_IDENT_LEN {
            self.error(
                "E0104",
                start,
                ident_end,
                format!(
                    "identifier is {} bytes long, more than the limit of {MAX_IDENT_LEN}",
                    ident_end - start
                ),
                Some(format!("shorten the identifier to {MAX_IDENT_LEN} bytes")),
            );
        }
        let upper = self.bytes[start].is_ascii_uppercase();
        let kind = if self.eat_symbol_suffix(upper) {
            TokenKind::SymWord
        } else if upper {
            TokenKind::TypeIdent
        } else {
            TokenKind::Ident
        };
        self.push(kind, start);
    }

    fn eat_word_rest(&mut self) {
        loop {
            self.eat_while(is_ident_char);
            match (self.peek(0), self.peek(1)) {
                (Some(b'-'), Some(b)) if is_ident_char(b) => self.pos += 2,
                (Some(b'.'), Some(b)) if b.is_ascii_digit() => {
                    self.pos += 2;
                    self.eat_while(|b| b.is_ascii_digit());
                }
                _ => break,
            }
        }
    }

    /// Eats the `@version`, `:variant` and `{...}` suffixes of a symbol
    /// word, and returns whether it found one. A brace group follows only
    /// a lowercase word, so a constructor call written without a space,
    /// such as `Ci {..}` glued, stays a struct literal.
    fn eat_symbol_suffix(&mut self, upper: bool) -> bool {
        let mut ate = self.eat_version_or_variant_suffix();
        if !upper && self.peek(0) == Some(b'{') && self.eat_brace_group() {
            ate = true;
        }
        ate
    }

    fn eat_version_or_variant_suffix(&mut self) -> bool {
        let variant_follows =
            |lexer: &Self| lexer.peek(0) == Some(b':') && lexer.peek(1).is_some_and(is_lower);
        if self.peek(0) == Some(b'@') {
            let version_len = self.bytes[self.pos + 1..]
                .iter()
                .take_while(|&&b| is_version_char(b))
                .count();
            if version_len == 0 {
                return false;
            }
            self.pos += 1 + version_len;
            if variant_follows(self) {
                self.pos += 2;
                self.eat_while(is_variant_char);
            }
            true
        } else if variant_follows(self) {
            self.pos += 2;
            self.eat_while(is_variant_char);
            true
        } else {
            false
        }
    }

    /// Eats a flat `{...}` group at the current position and returns
    /// whether it found one. The group ends at the first `}` and holds
    /// no `{`, no line break and no `#`, which starts a line comment
    /// that cannot be closed on the line. A `}` or a line break inside
    /// a `"..."` literal is content. Anything else is left alone, so
    /// the parser reports the open brace where it starts.
    fn eat_brace_group(&mut self) -> bool {
        let mut pos = self.pos + 1;
        let mut in_string = false;
        let mut escaped = false;
        while let Some(&b) = self.bytes.get(pos) {
            if in_string {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_string = false;
                } else if b == b'\n' {
                    return false;
                }
            } else {
                match b {
                    b'"' => in_string = true,
                    b'{' | b'#' | b'\n' => return false,
                    b'}' => {
                        self.pos = pos + 1;
                        return true;
                    }
                    _ => {}
                }
            }
            pos += 1;
        }
        false
    }

    fn lex_number(&mut self) {
        let start = self.pos;
        let radix = match (self.peek(0), self.peek(1)) {
            (Some(b'0'), Some(b'x')) => 16,
            (Some(b'0'), Some(b'o')) => 8,
            (Some(b'0'), Some(b'b')) => 2,
            _ => 10,
        };
        let mut is_float = false;
        if radix != 10 {
            if self
                .peek(2)
                .is_some_and(|b| b == b'_' || is_digit_in(b, radix))
            {
                self.pos += 2;
                self.eat_while(|b| b == b'_' || is_digit_in(b, radix));
            } else {
                // Without digits the prefix letter is reported as a name
                // glued to the number `0`.
                self.pos += 1;
            }
        } else {
            self.eat_while(is_dec_or_underscore);
            if self.peek(0) == Some(b'.') && self.peek(1).is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
                self.eat_while(is_dec_or_underscore);
                is_float = true;
            }
            if matches!(self.peek(0), Some(b'e' | b'E')) {
                let sign = usize::from(matches!(self.peek(1), Some(b'+' | b'-')));
                if self.peek(1 + sign).is_some_and(|b| b.is_ascii_digit()) {
                    self.pos += 1 + sign;
                    self.eat_while(is_dec_or_underscore);
                    is_float = true;
                }
            }
        }

        if self.peek(0).is_some_and(is_ident_char) {
            self.eat_word_rest();
            self.eat_symbol_suffix(self.bytes[start].is_ascii_uppercase());
            self.push(TokenKind::Error, start);
            let text = self.slice(start, self.pos);
            return self.error(
                "E0103",
                start,
                self.pos,
                format!("`{text}` is not a valid token"),
                Some(
                    "separate the number from the name, or start the name with a letter".to_owned(),
                ),
            );
        }
        let text = self.slice(start, self.pos);
        if !separators_between_digits(text, radix) {
            self.push(TokenKind::Error, start);
            return self.error(
                "E0103",
                start,
                self.pos,
                format!("`{text}` is not a valid token"),
                Some("write `_` only between two digits".to_owned()),
            );
        }
        if radix == 10 && has_leading_zero(text) {
            self.push(
                if is_float {
                    TokenKind::Float
                } else {
                    TokenKind::Int
                },
                start,
            );
            return self.error(
                "E0106",
                start,
                self.pos,
                format!("number `{text}` has a leading zero"),
                Some(leading_zero_help(text, is_float)),
            );
        }
        if is_float {
            self.push(TokenKind::Float, start);
            if parse_float(text).is_none() {
                self.error(
                    "E0107",
                    start,
                    self.pos,
                    format!("float `{text}` is too large to be finite"),
                    None,
                );
            }
        } else {
            self.push(TokenKind::Int, start);
            if parse_int(text).is_none() {
                self.error(
                    "E0107",
                    start,
                    self.pos,
                    format!("integer `{text}` does not fit in a signed 64-bit integer"),
                    Some(format!("the largest integer is {}", i64::MAX)),
                );
            }
        }
    }

    fn push_mode(&mut self, mode: Mode) {
        let single_line = matches!(
            mode,
            Mode::Str(StrFrame {
                form: StrForm::Plain | StrForm::Raw,
                ..
            })
        );
        if single_line && self.single_line_from.is_none() {
            self.single_line_from = Some(self.modes.len());
        }
        self.modes.push(mode);
    }

    fn pop_mode(&mut self) -> Option<Mode> {
        let mode = self.modes.pop();
        if self.single_line_from == Some(self.modes.len()) {
            self.single_line_from = None;
        }
        mode
    }

    /// Ends, at a line feed, every string and interpolation from the
    /// outermost open single-line string inward. Each of those strings is
    /// unterminated, even a multi-line string nested inside an
    /// interpolation, because it lies within a single line.
    fn end_single_line_strings(&mut self) {
        let Some(from) = self.single_line_from else {
            return;
        };
        while self.modes.len() > from {
            if let Some(Mode::Str(frame)) = self.pop_mode() {
                self.unterminated(&frame, true);
            }
        }
    }

    /// Returns the raw string that starts at `pos`, which is an `r`, with
    /// the number of its hashes. The hashes come directly after the `r` and
    /// before the quotes, and any `r` followed by another `#` or by no quote
    /// is an identifier.
    fn raw_string(&self) -> Option<(StrForm, usize)> {
        let mut hashes = 0;
        while self.peek(1 + hashes) == Some(b'#') {
            hashes += 1;
        }
        let after = 1 + hashes;
        match self.peek(after) {
            Some(b'"')
                if self.peek(after + 1) == Some(b'"') && self.peek(after + 2) == Some(b'"') =>
            {
                Some((StrForm::RawMulti, hashes))
            }
            Some(b'"') => Some((StrForm::Raw, hashes)),
            _ => None,
        }
    }

    /// Returns whether the closing delimiter of the raw string `form` with
    /// `hashes` hashes starts at `pos`.
    fn at_closer(&self, form: StrForm, hashes: usize) -> bool {
        let quotes = if form.is_multi() { "\"\"\"" } else { "\"" };
        self.at(quotes)
            && self
                .bytes
                .get(self.pos + quotes.len()..self.pos + quotes.len() + hashes)
                .is_some_and(|rest| rest.iter().all(|&b| b == b'#'))
    }

    fn open_string(&mut self, form: StrForm, hashes: usize) {
        let start = self.pos;
        let frame = StrFrame {
            form,
            hashes,
            start,
            lines: Vec::new(),
            bad_opener: false,
        };
        self.pos += frame.opener_len();
        let kind = match form {
            StrForm::Plain => TokenKind::StrStart,
            StrForm::Multi => TokenKind::MStrStart,
            StrForm::Raw => TokenKind::RawStrStart,
            StrForm::RawMulti => TokenKind::RawMStrStart,
        };
        let mut frame = frame;
        self.push(kind, start);
        // Inside a single-line string, the line feed after the opener ends
        // the enclosing string instead of starting the content, so a
        // multi-line string there can never be valid. Text after the opener
        // is reported at the opener and lexed as content, so that a closing
        // `"""` on the same line still ends the string.
        if form.is_multi() && self.single_line_from.is_some() {
            if self.peek(0) != Some(b'\n') {
                frame.bad_opener = true;
                self.error(
                    "E0110",
                    start,
                    self.pos,
                    "a multi-line string cannot appear inside a single-line string".to_owned(),
                    Some(
                        "close the enclosing string before the multi-line string starts".to_owned(),
                    ),
                );
            }
        } else if form.is_multi() {
            if self.peek(0) != Some(b'\n') {
                frame.bad_opener = true;
                let rest = self.pos;
                while self.peek(0).is_some_and(|b| b != b'\n') && !self.at_closer(form, hashes) {
                    self.bump_char();
                }
                if self.pos > rest {
                    self.push(TokenKind::Error, rest);
                }
                self.bad_opener(start);
            }
            if self.peek(0) == Some(b'\n') {
                let line_feed = self.pos;
                self.pos += 1;
                self.push(TokenKind::StrLayout, line_feed);
                frame.lines.push(self.begin_line());
            }
        }
        self.push_mode(Mode::Str(frame));
    }

    fn bad_opener(&mut self, start: usize) {
        self.error(
            "E0110",
            start,
            self.pos,
            "the opening `\"\"\"` must be followed directly by a line break".to_owned(),
            Some("start the content of the string on the next line".to_owned()),
        );
    }

    fn open_interp(&mut self) {
        let start = self.pos;
        self.pos += 2;
        self.push(TokenKind::InterpStart, start);
        self.push_mode(Mode::Interp { open_braces: 0 });
    }

    fn lex_single_line(&mut self, form: StrForm, hashes: usize) {
        let start = self.pos;
        let plain = form == StrForm::Plain;
        let interp_follows = |lexer: &Self| lexer.at("#{");
        let closer_follows = |lexer: &Self| lexer.at_closer(form, hashes);
        match self.peek(0) {
            None => {}
            Some(b'"') if closer_follows(self) => {
                self.pos += 1 + hashes;
                self.push(TokenKind::StrEnd, start);
                self.pop_mode();
            }
            Some(b'\\') if plain => self.lex_escape(),
            Some(b'#') if plain && interp_follows(self) => self.open_interp(),
            Some(_) => {
                loop {
                    self.eat_text();
                    let ends = match self.peek(0) {
                        None | Some(b'\n') => true,
                        Some(b'"') => closer_follows(self),
                        Some(b'\\') => plain,
                        Some(_) => plain && interp_follows(self),
                    };
                    if ends {
                        break;
                    }
                    self.pos += 1;
                }
                self.push(TokenKind::StrText, start);
            }
        }
    }

    fn lex_escape(&mut self) {
        let start = self.pos;
        self.pos += 1;
        if matches!(self.peek(0), None | Some(b'\n')) {
            // The string is reported as unterminated, so the lone backslash
            // gets no error of its own.
            return self.push(TokenKind::StrText, start);
        }
        let c = self.current();
        self.pos += c.len_utf8();
        let valid = match c {
            '\\' | '"' | 'n' | 't' | 'r' | '0' | '#' => true,
            'u' => self.eat_unicode_escape(),
            _ => false,
        };
        self.push(TokenKind::StrEscape, start);
        if !valid {
            let text = self.slice(start, self.pos);
            let (message, help) = if c == 'u' {
                (
                    format!("invalid unicode escape `{text}`"),
                    "write `\\u{` followed by 1 to 6 hex digits of a unicode scalar value and `}`",
                )
            } else {
                (
                    format!("unknown escape `{text}`"),
                    "write `\\\\` for a literal backslash",
                )
            };
            self.error("E0109", start, self.pos, message, Some(help.to_owned()));
        }
    }

    fn eat_unicode_escape(&mut self) -> bool {
        if self.peek(0) != Some(b'{') {
            return false;
        }
        self.pos += 1;
        let digits_start = self.pos;
        self.eat_while(|b| b.is_ascii_hexdigit());
        let digits = self.slice(digits_start, self.pos);
        if self.peek(0) != Some(b'}') {
            return false;
        }
        self.pos += 1;
        digits.len() <= 6
            && u32::from_str_radix(digits, 16)
                .ok()
                .and_then(char::from_u32)
                .is_some()
    }

    fn lex_multi_line(&mut self, form: StrForm, hashes: usize) {
        let start = self.pos;
        let raw = form.is_raw();
        if self.at_closer(form, hashes) {
            return self.close_multi_line(hashes);
        }
        if !raw && self.at("#{") {
            return self.open_interp();
        }
        if !raw && self.at("\\#{") {
            self.pos += 2;
            return self.push(TokenKind::StrEscape, start);
        }
        let mut line_ended = false;
        loop {
            self.eat_text();
            let Some(b) = self.peek(0) else {
                break;
            };
            // Inside a single-line string, the line feed ends that string
            // and everything nested in it, which `run` takes care of.
            if b == b'\n' && self.single_line_from.is_some() {
                break;
            }
            if b == b'\n' {
                self.pos += 1;
                line_ended = true;
                break;
            }
            if self.at_closer(form, hashes) || (!raw && (self.at("#{") || self.at("\\#{"))) {
                break;
            }
            self.pos += 1;
        }
        if self.pos > start {
            self.push(TokenKind::StrText, start);
        }
        if line_ended {
            let line = self.begin_line();
            if let Some(Mode::Str(frame)) = self.modes.last_mut() {
                frame.lines.push(line);
            }
        }
    }

    fn begin_line(&mut self) -> Line {
        let start = self.pos;
        self.eat_while(|b| b == b' ' || b == b'\t');
        if self.pos > start {
            self.push(TokenKind::StrLayout, start);
        }
        Line {
            start,
            indent_end: self.pos,
        }
    }

    fn close_multi_line(&mut self, hashes: usize) {
        let start = self.pos;
        self.pos += 3 + hashes;
        self.push(TokenKind::MStrEnd, start);
        let Some(Mode::Str(mut frame)) = self.pop_mode() else {
            return;
        };
        match frame.lines.last().copied() {
            Some(closing) if closing.indent_end == start => {
                frame.lines.pop();
                self.strip_indentation(&frame, closing);
            }
            _ if frame.bad_opener => {}
            _ => {
                let closer = frame.closer();
                self.error(
                    "E0111",
                    start,
                    self.pos,
                    format!("the closing `{closer}` must be the first text on its line"),
                    Some(format!("move the closing `{closer}` to a line of its own")),
                );
            }
        }
    }

    /// Checks that every line of a multi-line string starts with the
    /// indentation of the closing line, and schedules that indentation to be
    /// split off as layout so that only the deeper indentation remains
    /// literal text.
    fn strip_indentation(&mut self, frame: &StrFrame, closing: Line) {
        let prefix = self.slice(closing.start, closing.indent_end);
        for line in &frame.lines {
            if self.bytes.get(line.indent_end) == Some(&b'\n') {
                continue;
            }
            let indent = self.slice(line.start, line.indent_end);
            if !indent.starts_with(prefix) {
                let first_char = self
                    .src
                    .get(line.indent_end..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(0, char::len_utf8);
                self.error(
                    "E0112",
                    line.start,
                    line.indent_end + first_char,
                    "line does not start with the indentation of the closing `\"\"\"`".to_owned(),
                    Some(format!(
                        "start every line of the string with {}",
                        describe_indent(prefix)
                    )),
                );
            } else if indent.len() > prefix.len() {
                self.layout_splits.push((line.start, prefix.len()));
            }
        }
    }

    fn apply_layout_splits(&mut self) {
        if self.layout_splits.is_empty() {
            return;
        }
        self.layout_splits.sort_unstable();
        let mut splits = self.layout_splits.iter().peekable();
        let len = self.tokens.len() + self.layout_splits.len();
        let old = std::mem::replace(&mut self.tokens, Tokens::with_capacity(len + 2));
        for (index, &kind) in old.kinds().iter().enumerate() {
            let start = old.start(index);
            match splits.next_if(|(at, _)| *at == start && kind == TokenKind::StrLayout) {
                Some((_, keep)) => {
                    if *keep > 0 {
                        self.tokens.push(TokenKind::StrLayout, start);
                    }
                    self.tokens.push(TokenKind::StrText, start + keep);
                }
                None => self.tokens.push(kind, start),
            }
        }
        debug_assert!(
            splits.next().is_none(),
            "every layout split starts at a layout token"
        );
    }

    /// Reports `frame` as unterminated. `at_line_feed` tells whether the
    /// line feed that ends a single-line string ended it, in which case the
    /// fix is to close the single-line string that was open. That is
    /// `frame` itself, unless a multi-line string was opened inside it.
    fn unterminated(&mut self, frame: &StrFrame, at_line_feed: bool) {
        let enclosed = at_line_feed && frame.form.is_multi();
        let closer = if enclosed {
            "\"".to_owned()
        } else {
            frame.closer()
        };
        let help = if at_line_feed || !frame.form.is_multi() {
            format!("close the string with `{closer}` before the end of the line")
        } else {
            format!("close the string with `{closer}` on a line of its own")
        };
        self.error(
            "E0108",
            frame.start,
            frame.start + frame.opener_len(),
            "unterminated string".to_owned(),
            Some(help),
        );
    }

    fn lex_path(&mut self) {
        let start = self.pos;
        self.pos += if self.at("./") { 2 } else { 3 };
        self.eat_while(is_path_char);
        self.push(TokenKind::Path, start);
    }

    fn current(&self) -> char {
        self.src
            .get(self.pos..)
            .and_then(|rest| rest.chars().next())
            .unwrap_or('\0')
    }

    fn peek(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn at(&self, text: &str) -> bool {
        self.bytes
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(text.as_bytes()))
    }

    fn bump_char(&mut self) {
        self.pos += self.current().len_utf8();
    }

    /// Eats the bytes that `predicate` accepts. It accepts either every byte
    /// of a character that is not ASCII or none.
    fn eat_while(&mut self, predicate: impl Fn(u8) -> bool) {
        let rest = self.bytes.get(self.pos..).unwrap_or_default();
        self.pos += rest
            .iter()
            .position(|&b| !predicate(b))
            .unwrap_or(rest.len());
    }

    /// Eats the bytes of a string that mean nothing but themselves.
    fn eat_text(&mut self) {
        self.eat_while(|b| BYTES[usize::from(b)] & TEXT != 0);
    }

    fn slice(&self, start: usize, end: usize) -> &'a str {
        self.src.get(start..end).unwrap_or_default()
    }

    /// Adds the token from `start`, where the last one ended, to `pos`.
    fn push(&mut self, kind: TokenKind, start: usize) {
        self.tokens.push(kind, start);
    }

    fn error(
        &mut self,
        code: &'static str,
        start: usize,
        end: usize,
        message: String,
        help: Option<String>,
    ) {
        self.diagnostics
            .push(Diagnostic::error(code, Span { start, end }, message).with_optional_help(help));
    }
}

pub(crate) fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

#[inline]
pub(crate) fn is_ident_char(b: u8) -> bool {
    BYTES[usize::from(b)] & WORD != 0
}

/// The most digits of a decimal number that always fits 64 bits.
const SHORT_INT: usize = 18;

/// What a token outside strings can be by its first byte alone.
#[derive(Clone, Copy)]
enum Plain {
    Space,
    Word,
    Digit,
    Quote,
    /// A token of this byte, whatever follows it.
    Sign(TokenKind),
    /// A token of this byte unless it is the start of a longer one.
    Short(TokenKind),
    Other,
}

const PLAIN: [Plain; 256] = {
    use TokenKind as T;
    let mut plain = [Plain::Other; 256];
    let mut i = 0;
    while i < plain.len() {
        plain[i] = match i as u8 {
            b' ' | b'\t' => Plain::Space,
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => Plain::Word,
            b'0'..=b'9' => Plain::Digit,
            b'"' => Plain::Quote,
            b'\n' => Plain::Sign(T::Newline),
            b'{' => Plain::Sign(T::LBrace),
            b'}' => Plain::Sign(T::RBrace),
            b'[' => Plain::Sign(T::LBracket),
            b']' => Plain::Sign(T::RBracket),
            b'(' => Plain::Sign(T::LParen),
            b')' => Plain::Sign(T::RParen),
            b',' => Plain::Sign(T::Comma),
            b':' => Plain::Sign(T::Colon),
            b'*' => Plain::Sign(T::Star),
            b'/' => Plain::Sign(T::Slash),
            b'%' => Plain::Sign(T::Percent),
            b'.' => Plain::Short(T::Dot),
            b'=' => Plain::Short(T::Eq),
            b'-' => Plain::Short(T::Minus),
            b'+' => Plain::Short(T::Plus),
            b'<' => Plain::Short(T::Lt),
            b'>' => Plain::Short(T::Gt),
            b'!' => Plain::Short(T::Bang),
            b'|' => Plain::Short(T::Pipe),
            _ => Plain::Other,
        };
        i += 1;
    }
    plain
};

/// Returns whether a sign can go on with `b`.
fn is_sign_rest(b: u8) -> bool {
    matches!(b, b'=' | b'>' | b'+' | b'|' | b'.' | b'/')
}

/// The bit of the bytes that a name consists of.
const WORD: u8 = 1;

/// The bit of the bytes that end no run of plain text in a string.
const TEXT: u8 = 2;

/// What each byte can be a part of.
const BYTES: [u8; 256] = {
    let mut bytes = [0; 256];
    let mut i = 0;
    while i < bytes.len() {
        let b = i as u8;
        if b.is_ascii_alphanumeric() || b == b'_' {
            bytes[i] |= WORD;
        }
        if !matches!(b, b'"' | b'\\' | b'#' | b'\n') {
            bytes[i] |= TEXT;
        }
        i += 1;
    }
    bytes
};

fn is_lower(b: u8) -> bool {
    b.is_ascii_lowercase()
}

fn is_version_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~')
}

fn is_variant_char(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'
}

fn is_dec_or_underscore(b: u8) -> bool {
    b.is_ascii_digit() || b == b'_'
}

fn is_digit_in(b: u8, radix: u32) -> bool {
    char::from(b).is_digit(radix)
}

/// Returns whether every `_` in a number literal has a digit on both sides.
fn separators_between_digits(text: &str, radix: u32) -> bool {
    let bytes = text.as_bytes();
    let digit_at = |i: usize| bytes.get(i).is_some_and(|&b| is_digit_in(b, radix));
    bytes
        .iter()
        .enumerate()
        .all(|(i, &b)| b != b'_' || (i > 0 && digit_at(i - 1) && digit_at(i + 1)))
}

/// Returns whether the integer part of a decimal literal is more than the
/// single digit `0` and starts with `0`.
fn has_leading_zero(text: &str) -> bool {
    let whole = text.split(['.', 'e', 'E']).next().unwrap_or_default();
    whole.len() > 1 && whole.starts_with('0')
}

/// Returns the help for `text` in single quotes. A backslash does not mean
/// the same in every kind of string, and a control character cannot be
/// written as it is in all of them, so text with one is not repeated.
fn single_quotes_help(text: &str) -> String {
    if means_the_same_quoted(text) {
        format!("strings use double quotes: `\"{text}\"`")
    } else {
        "strings use double quotes".to_owned()
    }
}

fn means_the_same_quoted(text: &str) -> bool {
    !text.contains(|c: char| c == '\\' || c.is_control())
}

/// Returns whether `text` is in single quotes and is a string when its
/// quotes are double.
pub(crate) fn needs_double_quotes(text: &str) -> bool {
    let inner = text
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''));
    inner.is_some_and(means_the_same_quoted)
}

fn leading_zero_help(text: &str, is_float: bool) -> String {
    let digits = text.trim_start_matches(['0', '_']);
    if is_float || digits.is_empty() || !digits.bytes().all(|b| is_digit_in(b, 8) || b == b'_') {
        return "remove the leading zero".to_owned();
    }
    format!("write `0o{digits}` for an octal number, or remove the leading zero")
}

fn is_path_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+' | b'@' | b'/')
}

fn describe_indent(indent: &str) -> String {
    let count = |b: u8| indent.bytes().filter(|&x| x == b).count();
    let plural = |n: usize, word: &str| {
        if n == 1 {
            format!("1 {word}")
        } else {
            format!("{n} {word}s")
        }
    };
    match (count(b' '), count(b'\t')) {
        (spaces, 0) => plural(spaces, "space"),
        (0, tabs) => plural(tabs, "tab"),
        _ => "the same spaces and tabs as the line of the closing `\"\"\"`".to_owned(),
    }
}

/// Shows a character in backticks, or as its code point when it would be
/// invisible or misleading there.
fn describe_char(c: char) -> String {
    if c.is_control() || c.is_whitespace() || is_invisible_format(c) {
        format!("U+{:04X}", c as u32)
    } else {
        format!("`{c}`")
    }
}

/// Returns whether `c` is a Unicode format character (general category Cf)
/// or a variation selector, which render as nothing on their own.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{600}'..='\u{605}'
            | '\u{61c}'
            | '\u{6dd}'
            | '\u{70f}'
            | '\u{890}'..='\u{891}'
            | '\u{8e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
            | '\u{e0100}'..='\u{e01ef}'
    )
}

/// Returns the value of an integer literal, or `None` when it is out of
/// range or malformed.
pub(crate) fn parse_int(text: &str) -> Option<i64> {
    let (digits, radix) = match text.get(..2) {
        Some("0x") => (&text[2..], 16),
        Some("0o") => (&text[2..], 8),
        Some("0b") => (&text[2..], 2),
        _ => (text, 10),
    };
    i64::from_str_radix(&without_separators(digits), radix).ok()
}

fn without_separators(digits: &str) -> Cow<'_, str> {
    match digits.contains('_') {
        true => Cow::Owned(digits.replace('_', "")),
        false => Cow::Borrowed(digits),
    }
}

/// Returns the value of a float literal, or `None` when it is malformed or
/// not finite.
pub(crate) fn parse_float(text: &str) -> Option<f64> {
    without_separators(text)
        .parse::<f64>()
        .ok()
        .filter(|f| f.is_finite())
}

#[cfg(test)]
#[path = "lexer_tests.rs"]
mod tests;
