//! The scanner of data documents: one pass over the bytes of the text.
//!
//! It reads the literals and the layout that a document may hold, and knows
//! nothing about types. Its rules are those of the lexer and the parser,
//! narrowed to plain data. The values of literals come from the functions
//! that the lexer and the evaluator use.

use std::borrow::Cow;

use super::DataError;
use crate::check::types::Number;
use crate::edition::Edition;
use crate::lexer::{MAX_IDENT_LEN, is_ident_char, is_ident_start, parse_float, parse_int};
use crate::span::Span;
use crate::token::TokenKind;
use crate::{MAX_DEPTH, ast, bytes};

pub(super) type Read<T> = Result<T, DataError>;

/// What encloses a run of elements, which decides what separates them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Frame {
    /// The document itself, up to the end of its text.
    Document,
    Braces,
    Brackets,
    /// The arguments of a variant, which only commas separate.
    Parens,
}

impl Frame {
    fn close(self) -> Option<u8> {
        match self {
            Self::Document => None,
            Self::Braces => Some(b'}'),
            Self::Brackets => Some(b']'),
            Self::Parens => Some(b')'),
        }
    }
}

/// The text of a string literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Text<'de> {
    /// Part of the document, because the literal has no escapes.
    Plain(&'de str),
    /// The contents of [`Scanner::scratch`].
    Decoded,
}

#[derive(Debug)]
pub(super) struct Scanner<'de> {
    pub(super) text: &'de str,
    pub(super) pos: usize,
    /// The edition whose keywords the document may not use as names.
    edition: Edition,
    /// The text of the last string literal with escapes.
    pub(super) scratch: String,
    /// The first failure of the document. It stays when the code that asked
    /// for a value drops the error.
    pub(super) failed: Option<DataError>,
    /// The last offset whose line and column were asked for, with both.
    marker: (usize, usize, usize),
    /// How often [`Scanner::enter`] was called, which is at least once for
    /// each value.
    pub(super) entered: u64,
    /// The deepest nesting that was entered.
    pub(super) deepest: u32,
}

impl<'de> Scanner<'de> {
    pub(super) fn new(text: &'de str, edition: Edition) -> Self {
        Self {
            text,
            pos: 0,
            edition,
            scratch: String::new(),
            failed: None,
            marker: (0, 1, 1),
            entered: 0,
            deepest: 0,
        }
    }

    /// Fails the document at `span`.
    #[cold]
    pub(super) fn fail<T>(&mut self, span: Span, message: impl Into<String>) -> Read<T> {
        let error = DataError::at(span, message.into());
        self.failed.get_or_insert_with(|| error.clone());
        Err(error)
    }

    /// Fails the document at the text from `start` to the current position.
    #[cold]
    pub(super) fn fail_from<T>(&mut self, start: usize, message: impl Into<String>) -> Read<T> {
        let end = self.pos;
        self.fail(Span { start, end }, message)
    }

    /// Fails the document because the next text is not `what`.
    #[cold]
    pub(super) fn expected<T>(&mut self, what: &str) -> Read<T> {
        let start = self.pos;
        let word = self.word();
        self.pos = start;
        let (len, found, data) = match (word, self.text[start..].chars().next()) {
            (Some(word @ ("true" | "false" | "none")), _) => {
                (word.len(), format!("`{word}`"), true)
            }
            (Some(word), _) => (word.len(), format!("`{word}`"), false),
            (None, None) => (0, "the end of the document".to_owned(), true),
            (None, Some('\n')) => (1, "a line break".to_owned(), true),
            (None, Some('"')) => (1, "a string".to_owned(), true),
            (None, Some('#')) => (1, "a comment".to_owned(), false),
            (None, Some(c)) => {
                let data = c.is_ascii_digit() || "-[]{}),".contains(c);
                (c.len_utf8(), format!("`{}`", c.escape_debug()), data)
            }
        };
        let end = start + len;
        let reason = if data { "" } else { "this is not plain data: " };
        self.fail(
            Span { start, end },
            format!("{reason}expected {what}, found {found}"),
        )
    }

    /// Returns the line and the column of `offset`, both counted from one and
    /// the column in characters.
    ///
    /// Counting starts from the last offset that was asked for, because a
    /// document with thousands of refused entries would otherwise be read
    /// from its start for each of them.
    pub(super) fn line_column(&mut self, offset: usize) -> (usize, usize) {
        let (from, line, column) = self.marker;
        let between = &self.text[from.min(offset)..from.max(offset)];
        let breaks = between.matches('\n').count();
        let line = match offset < from {
            true => line - breaks,
            false => line + breaks,
        };
        let column = match (breaks, offset < from) {
            (0, true) => column - between.chars().count(),
            (0, false) => column + between.chars().count(),
            _ => {
                let start = self.text[..offset].rfind('\n').map_or(0, |i| i + 1);
                1 + self.text[start..offset].chars().count()
            }
        };
        self.marker = (offset, line, column);
        (line, column)
    }

    fn rest(&self) -> &'de [u8] {
        &self.text.as_bytes()[self.pos..]
    }

    pub(super) fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.pos += usize::from(found);
        found
    }

    fn eat_while(&mut self, accept: impl Fn(u8) -> bool) {
        while self.peek().is_some_and(&accept) {
            self.pos += 1;
        }
    }

    /// Skips spaces, and line breaks too where the grammar ignores them, which
    /// it does directly inside parentheses.
    pub(super) fn spaces(&mut self, lines: bool) {
        self.eat_while(|b| matches!(b, b' ' | b'\t') || (lines && b == b'\n'));
    }

    pub(super) fn expect(&mut self, byte: u8) -> Read<()> {
        match self.eat(byte) {
            true => Ok(()),
            false => self.expected(&format!("`{}`", char::from(byte))),
        }
    }

    /// Moves to the next element of `frame` and returns whether there is one.
    /// Moves past the closing delimiter when there is none.
    pub(super) fn more(&mut self, frame: Frame, first: bool) -> Read<bool> {
        let (mut line, mut comma) = (false, false);
        loop {
            match self.peek() {
                Some(b' ' | b'\t') => {}
                Some(b'\n') => line = true,
                Some(b',') if !first && !comma => comma = true,
                _ => break,
            }
            self.pos += 1;
        }
        let close = frame.close();
        if self.peek() == close {
            self.pos += usize::from(close.is_some());
            return Ok(false);
        }
        if first || comma || (line && frame != Frame::Parens) {
            return Ok(true);
        }
        match frame {
            Frame::Document => self.expected("a line break"),
            Frame::Braces => self.expected("a line break, `,` or `}`"),
            Frame::Brackets => self.expected("a line break, `,` or `]`"),
            Frame::Parens => self.expected("`,` or `)`"),
        }
    }

    /// Fails when a value at `depth` nests deeper than the parser allows.
    pub(super) fn enter(&mut self, depth: u32) -> Read<()> {
        self.entered += 1;
        self.deepest = self.deepest.max(depth);
        match depth as usize > MAX_DEPTH {
            true => self.fail_from(self.pos, "the document is nested too deeply"),
            false => Ok(()),
        }
    }

    /// Reads the `=` between a key and its value.
    pub(super) fn equals(&mut self, parens: bool) -> Read<()> {
        self.spaces(parens);
        self.expect(b'=')?;
        self.spaces(true);
        Ok(())
    }

    /// Reads a name or a keyword as the lexer splits it off, without the
    /// suffixes of symbol words, which no document holds.
    pub(super) fn word(&mut self) -> Option<&'de str> {
        let start = self.pos;
        if !self.peek().is_some_and(|b| is_ident_start(char::from(b))) {
            return None;
        }
        self.pos += 1;
        loop {
            self.eat_while(is_ident_char);
            match self.rest() {
                [b'-', b, ..] if is_ident_char(*b) => self.pos += 2,
                [b'.', b, ..] if b.is_ascii_digit() => {
                    self.pos += 2;
                    self.eat_while(|b| b.is_ascii_digit());
                }
                _ => return Some(&self.text[start..self.pos]),
            }
        }
    }

    /// Reads `key` when it comes next, followed by a space or `=`.
    ///
    /// Fields stand in the order of their declaration, so this finds nearly
    /// every one without splitting off a word and searching for it. That saves
    /// 19% of the instructions of reading a 1 MiB catalog of records with many
    /// small fields, and 7% of one with few.
    pub(super) fn eat_key(&mut self, key: &str) -> bool {
        let found = self
            .rest()
            .strip_prefix(key.as_bytes())
            .is_some_and(|rest| matches!(rest.first(), Some(b' ' | b'=')));
        self.pos += if found { key.len() } else { 0 };
        found
    }

    /// Reads a key as it is written, with the quotes of a string literal where
    /// the grammar takes one.
    pub(super) fn key(&mut self, quotes: bool) -> Read<&'de str> {
        let start = self.pos;
        if quotes && self.peek() == Some(b'"') {
            self.string()?;
            return Ok(&self.text[start..self.pos]);
        }
        match self.word() {
            Some(word) if TokenKind::keyword(word, self.edition).is_none() => {
                self.short(start, word)
            }
            _ => {
                self.pos = start;
                self.expected("a name")
            }
        }
    }

    /// Reads the name of a variant, or the name of its type and its own name
    /// with a `.` between them. The grammar ignores line breaks around it.
    pub(super) fn variant_name(&mut self, what: &str) -> Read<(&'de str, Option<&'de str>)> {
        let start = self.pos;
        let Some(first) = self.word() else {
            return self.expected(what);
        };
        self.short(start, first)?;
        let end = self.pos;
        self.spaces(true);
        if !self.eat(b'.') {
            self.pos = end;
            return Ok((first, None));
        }
        self.spaces(true);
        let start = self.pos;
        match self.word() {
            Some(second) => Ok((first, Some(self.short(start, second)?))),
            None => self.expected("the name of a variant"),
        }
    }

    /// Refuses the name that starts at `start` when it is longer than the lexer
    /// allows, which matters for a value that is skipped without its schema.
    fn short(&mut self, start: usize, name: &'de str) -> Read<&'de str> {
        match name.len() > MAX_IDENT_LEN {
            true => self.fail_from(start, "the name is too long"),
            false => Ok(name),
        }
    }

    /// Moves past the `(` of a payload when it comes next.
    pub(super) fn opens_args(&mut self, parens: bool) -> bool {
        let end = self.pos;
        self.spaces(parens);
        let found = self.eat(b'(');
        if !found {
            self.pos = end;
        }
        found
    }

    /// Reads the keyword `none` when it comes next. A name such as `none.1`
    /// only starts like it.
    pub(super) fn eat_none(&mut self) -> bool {
        let start = self.pos;
        let found = self.peek() == Some(b'n') && self.word() == Some("none");
        if !found {
            self.pos = start;
        }
        found
    }

    pub(super) fn boolean(&mut self) -> Read<bool> {
        let start = self.pos;
        match self.word() {
            Some("true") => Ok(true),
            Some("false") => Ok(false),
            _ => {
                self.pos = start;
                self.expected("a boolean")
            }
        }
    }

    /// Reads a decimal number with an optional sign, or the smallest integer,
    /// which has no literal of its own, as a value at `depth`.
    pub(super) fn number(&mut self, depth: u32, what: &str) -> Read<Number> {
        if self.peek() == Some(b'(') {
            self.enter(depth + 2)?;
            return self.smallest_int(what);
        }
        let first = self.pos;
        let negative = self.eat(b'-');
        if negative {
            self.enter(depth + 1)?;
            self.spaces(true);
        }
        let start = self.pos;
        self.eat_while(|b| b.is_ascii_digit());
        let whole = &self.text[start..self.pos];
        if whole.is_empty() {
            return self.expected(what);
        }
        if whole.len() > 1 && whole.starts_with('0') {
            return self.fail_from(start, "the number has a leading zero");
        }
        let mut float = false;
        if matches!(self.rest(), [b'.', b'0'..=b'9', ..]) {
            float = true;
            self.pos += 1;
            self.eat_while(|b| b.is_ascii_digit());
        }
        let exponent = match self.rest() {
            [b'e' | b'E', b'0'..=b'9', ..] => 1,
            [b'e' | b'E', b'+' | b'-', b'0'..=b'9', ..] => 2,
            _ => 0,
        };
        if exponent > 0 {
            float = true;
            self.pos += exponent;
            self.eat_while(|b| b.is_ascii_digit());
        }
        let digits = &self.text[start..self.pos];
        if float {
            return match parse_float(digits) {
                Some(n) => Ok(Number::Float(if negative { -n } else { n })),
                None => self.fail_from(first, "the float is too large to be finite"),
            };
        }
        match parse_int(digits) {
            Some(n) => Ok(Number::Int(if negative { -n } else { n })),
            None => self.fail_from(first, "the integer does not fit in 64 bits"),
        }
    }

    fn smallest_int(&mut self, what: &str) -> Read<Number> {
        let start = self.pos;
        for part in ["(", "-", "9223372036854775807", "-", "1", ")"] {
            self.spaces(true);
            if !self.rest().starts_with(part.as_bytes()) {
                self.pos = start;
                return self.expected(what);
            }
            self.pos += part.len();
        }
        Ok(Number::Int(i64::MIN))
    }

    /// Reads a single-line string literal.
    pub(super) fn string(&mut self) -> Read<Text<'de>> {
        let start = self.pos;
        if !self.eat(b'"') {
            return self.expected("a string");
        }
        let run = self.plain_text();
        if self.eat(b'"') {
            return Ok(Text::Plain(run));
        }
        self.scratch.clear();
        self.scratch.push_str(run);
        loop {
            match self.peek() {
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(Text::Decoded);
                }
                Some(b'\\') => {
                    let c = self.escape()?;
                    self.scratch.push(c);
                }
                Some(b'#') => {
                    let start = self.pos;
                    self.pos += 2;
                    return self.fail_from(
                        start,
                        "this is not plain data: a string of a data document cannot interpolate",
                    );
                }
                Some(b'\r') => return self.expected("text without a raw carriage return"),
                _ => return self.fail_from(start, "the string is not closed on its line"),
            }
            let run = self.plain_text();
            self.scratch.push_str(run);
        }
    }

    /// Reads a string literal as a key, which outlives the next literal.
    pub(super) fn quoted_key(&mut self) -> Read<Cow<'de, str>> {
        Ok(match self.string()? {
            Text::Plain(text) => Cow::Borrowed(text),
            Text::Decoded => Cow::Owned(self.scratch.clone()),
        })
    }

    /// Reads the text of a string up to its end, an escape, an interpolation
    /// or a carriage return. A `#` without a `{` is ordinary text.
    fn plain_text(&mut self) -> &'de str {
        let start = self.pos;
        loop {
            self.pos += plain_len(self.rest());
            match self.rest() {
                [b'#', rest @ ..] if rest.first() != Some(&b'{') => self.pos += 1,
                _ => return &self.text[start..self.pos],
            }
        }
    }

    fn escape(&mut self) -> Read<char> {
        let start = self.pos;
        let digits = |rest: &[u8]| {
            let digits = rest.iter().take(7);
            digits.take_while(|b| b.is_ascii_hexdigit()).count()
        };
        let len = match self.rest() {
            [_, b'u', b'{', rest @ ..] => 4 + digits(rest),
            _ => 2,
        };
        let escape = self.text.get(start..start + len);
        match escape.and_then(ast::unescape) {
            Some(c) => {
                self.pos += len;
                Ok(c)
            }
            None => {
                self.pos += 1;
                self.fail_from(start, "the string has an invalid escape")
            }
        }
    }

    /// Returns whether a byte literal comes next, and not a name.
    pub(super) fn at_bytes(&self) -> bool {
        matches!(self.rest(), [b'b', b'"', ..] | [b'b', b'6', b'4', b'"', ..])
    }

    pub(super) fn byte_literal(&mut self) -> Read<Vec<u8>> {
        if !self.at_bytes() {
            return self.expected("a byte literal");
        }
        let start = self.pos;
        self.eat_while(|b| b != b'"');
        self.pos += 1;
        self.eat_while(|b| !matches!(b, b'"' | b'\n'));
        self.pos += usize::from(self.peek() == Some(b'"'));
        match bytes::decode(&self.text[start..self.pos]) {
            Some(bytes) => Ok(bytes),
            None => self.fail_from(start, "the byte literal is invalid"),
        }
    }

    /// Returns whether the map at `depth` that comes next has one entry, and
    /// stays in front of it.
    pub(super) fn has_one_entry(&mut self, depth: u32) -> Read<bool> {
        let start = self.pos;
        self.expect(b'{')?;
        let mut one = self.more(Frame::Braces, true)?;
        if one {
            self.string()?;
            self.equals(false)?;
            self.skip_value(depth + 1, false)?;
            one = !self.more(Frame::Braces, false)?;
        }
        self.pos = start;
        Ok(one)
    }

    /// Skips one value by the grammar of plain data, whatever its type.
    /// `parens` tells whether the value stands directly in parentheses.
    pub(super) fn skip_value(&mut self, depth: u32, parens: bool) -> Read<()> {
        self.enter(depth)?;
        match self.peek() {
            Some(b'"') => self.string().map(drop),
            Some(b'(' | b'-' | b'0'..=b'9') => self.number(depth, "a value").map(drop),
            Some(b'[') => {
                self.pos += 1;
                self.skip_elements(Frame::Brackets, depth + 1)
            }
            Some(b'{') => {
                self.pos += 1;
                self.skip_elements(Frame::Braces, depth + 1)
            }
            _ if self.at_bytes() => self.byte_literal().map(drop),
            _ => self.skip_variant(depth, parens),
        }
    }

    fn skip_elements(&mut self, frame: Frame, depth: u32) -> Read<()> {
        crate::eval::grow(|| {
            let parens = frame == Frame::Parens;
            let mut first = true;
            while self.more(frame, first)? {
                first = false;
                if frame != Frame::Brackets {
                    self.key(!parens)?;
                    self.equals(parens)?;
                }
                self.skip_value(depth, parens)?;
            }
            Ok(())
        })
    }

    fn skip_variant(&mut self, depth: u32, parens: bool) -> Read<()> {
        let start = self.pos;
        if matches!(self.word(), Some("true" | "false" | "none")) {
            return Ok(());
        }
        self.pos = start;
        let (first, second) = self.variant_name("a value")?;
        for name in [first].into_iter().chain(second) {
            if TokenKind::keyword(name, self.edition).is_some() {
                return self.fail_from(start, format!("this is not plain data: `{name}`"));
            }
        }
        let depth = depth + u32::from(second.is_some());
        self.enter(depth)?;
        match self.opens_args(parens) {
            true => {
                self.enter(depth + 1)?;
                self.skip_elements(Frame::Parens, depth + 2)
            }
            false => Ok(()),
        }
    }
}

fn ends_plain_text(b: u8) -> bool {
    (b == b'"') | (b == b'\\') | (b == b'#') | (b == b'\n') | (b == b'\r')
}

/// Returns how many bytes come before the first one that ends plain text.
///
/// Testing whole blocks without a branch for each byte lets the compiler use
/// vector instructions. On a 1 MiB document of long strings, that halves the
/// instructions of a read.
fn plain_len(bytes: &[u8]) -> usize {
    let (blocks, _) = bytes.as_chunks::<16>();
    let plain = |block: &&[u8; 16]| !block.iter().fold(false, |hit, &b| hit | ends_plain_text(b));
    let start = blocks.iter().take_while(plain).count() * 16;
    let rest = &bytes[start..];
    let end = rest.iter().position(|&b| ends_plain_text(b));
    start + end.unwrap_or(rest.len())
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
