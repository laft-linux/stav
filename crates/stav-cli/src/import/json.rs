//! Reading JSON as RFC 8259 defines it.
//!
//! Unlike a general reader, this one refuses a key that an object has twice,
//! and never turns a large integer into a float.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::rc::Rc;

use stav::Span;

use super::document::{MAX_DEPTH, Object, Refusal, Value, float, integer, refusal};

type Read<T> = Result<T, Refusal>;

/// Reads a document whose root is an object. A byte order mark at its start
/// means nothing.
///
/// # Errors
///
/// Refuses anything that is not JSON, another root, a duplicate key, a number
/// that no Stav type holds and nesting beyond [`MAX_DEPTH`] levels.
pub(crate) fn read(text: &str) -> Read<Object> {
    let mut reader = Reader {
        text,
        pos: if text.starts_with('\u{feff}') { 3 } else { 0 },
    };
    reader.space();
    let start = reader.pos;
    if reader.peek().is_none() {
        return reader.fail("the document is empty");
    }
    let root = reader.value(1)?;
    reader.space();
    if reader.peek().is_some() {
        return reader.fail("expected the end of the document");
    }
    match root {
        Value::Object(root) => Ok(root),
        _ => Err(refusal(
            Span {
                start,
                end: start + 1,
            },
            "the root of the document is not an object",
        )),
    }
}

struct Reader<'a> {
    text: &'a str,
    pos: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.pos).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.pos += usize::from(found);
        found
    }

    fn eat_while(&mut self, accepts: impl Fn(u8) -> bool) -> usize {
        let start = self.pos;
        while self.peek().is_some_and(&accepts) {
            self.pos += 1;
        }
        self.pos - start
    }

    fn space(&mut self) {
        self.eat_while(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'));
    }

    fn since(&self, start: usize) -> Span {
        Span {
            start,
            end: self.pos,
        }
    }

    /// Refuses the document because of the next character.
    fn fail<T>(&self, message: &str) -> Read<T> {
        let next = self.text[self.pos..].chars().next();
        let span = Span {
            start: self.pos,
            end: self.pos + next.map_or(0, char::len_utf8),
        };
        Err(refusal(span, message))
    }

    /// Reads a value, which is at the level `depth` if it has levels.
    fn value(&mut self, depth: usize) -> Read<Value> {
        match self.peek() {
            Some(b'{' | b'[') if depth > MAX_DEPTH => self.fail(&format!(
                "the document is nested deeper than {MAX_DEPTH} levels"
            )),
            Some(b'{') => self.object(depth).map(Value::Object),
            Some(b'[') => self.list(depth).map(Value::List),
            Some(b'"') => self.string().map(Value::Str),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => self.word(),
        }
    }

    fn word(&mut self) -> Read<Value> {
        let words = [
            ("null", Value::Null),
            ("true", Value::Bool(true)),
            ("false", Value::Bool(false)),
        ];
        for (word, value) in words {
            if self.text[self.pos..].starts_with(word) {
                self.pos += word.len();
                return Ok(value);
            }
        }
        self.fail("expected a value")
    }

    fn object(&mut self, depth: usize) -> Read<Object> {
        self.pos += 1;
        let mut entries = Object::new();
        let mut keys: HashMap<Rc<str>, Span> = HashMap::new();
        self.space();
        if self.eat(b'}') {
            return Ok(entries);
        }
        loop {
            self.space();
            let start = self.pos;
            if self.peek() != Some(b'"') {
                return self.fail("expected a key in double quotes");
            }
            let key = self.string()?;
            let span = self.since(start);
            match keys.entry(Rc::clone(&key)) {
                Entry::Vacant(entry) => entry.insert(span),
                Entry::Occupied(first) => {
                    let refusal = refusal(span, "the object has this key twice");
                    return Err(Box::new(refusal.with_label(
                        None,
                        *first.get(),
                        "first given here",
                    )));
                }
            };
            self.space();
            if !self.eat(b':') {
                return self.fail("expected `:`");
            }
            self.space();
            entries.push((key, self.value(depth + 1)?));
            self.space();
            if self.eat(b'}') {
                return Ok(entries);
            }
            if !self.eat(b',') {
                return self.fail("expected `,` or `}`");
            }
        }
    }

    fn list(&mut self, depth: usize) -> Read<Vec<Value>> {
        self.pos += 1;
        let mut items = Vec::new();
        self.space();
        if self.eat(b']') {
            return Ok(items);
        }
        loop {
            self.space();
            items.push(self.value(depth + 1)?);
            self.space();
            if self.eat(b']') {
                return Ok(items);
            }
            if !self.eat(b',') {
                return self.fail("expected `,` or `]`");
            }
        }
    }

    fn number(&mut self) -> Read<Value> {
        let start = self.pos;
        self.eat(b'-');
        if !self.eat(b'0') {
            self.digits()?;
        }
        let mut whole = true;
        if self.eat(b'.') {
            whole = false;
            self.digits()?;
        }
        if self.eat(b'e') || self.eat(b'E') {
            whole = false;
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            self.digits()?;
        }
        let span = self.since(start);
        let text = &self.text[span.range()];
        match whole {
            true => integer(text, 10, span),
            false => float(text, span),
        }
    }

    fn digits(&mut self) -> Read<()> {
        match self.eat_while(|b| b.is_ascii_digit()) {
            0 => self.fail("expected a digit"),
            _ => Ok(()),
        }
    }

    fn string(&mut self) -> Read<Rc<str>> {
        let open = self.pos;
        self.pos += 1;
        let mut decoded = String::new();
        loop {
            let start = self.pos;
            self.eat_while(|b| b >= b' ' && b != b'"' && b != b'\\');
            let run = &self.text[start..self.pos];
            match self.peek() {
                Some(b'"') => {
                    self.pos += 1;
                    if decoded.is_empty() {
                        return Ok(run.into());
                    }
                    decoded.push_str(run);
                    return Ok(decoded.into());
                }
                Some(b'\\') => {
                    decoded.push_str(run);
                    decoded.push(self.escape()?);
                }
                Some(_) => return self.fail("a control character in a string needs an escape"),
                None => {
                    let quote = Span {
                        start: open,
                        end: open + 1,
                    };
                    return Err(refusal(quote, "the string is not closed"));
                }
            }
        }
    }

    fn escape(&mut self) -> Read<char> {
        let start = self.pos;
        self.pos += 1;
        let c = match self.peek() {
            Some(c @ (b'"' | b'\\' | b'/')) => char::from(c),
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                self.pos += 1;
                return self.unicode(start);
            }
            _ => return Err(refusal(self.since(start), "the escape is not valid")),
        };
        self.pos += 1;
        Ok(c)
    }

    /// Reads what follows the `\u` at `start`: one UTF-16 code unit, or the
    /// first of a pair of surrogates together with the second.
    fn unicode(&mut self, start: usize) -> Read<char> {
        let first = self.unit(start)?;
        let span = self.since(start);
        let mut units = vec![first];
        let next = self.pos;
        if (0xd800..0xdc00).contains(&first) && self.text[next..].starts_with("\\u") {
            self.pos += 2;
            units.push(self.unit(next)?);
        }
        match char::decode_utf16(units).next() {
            Some(Ok(c)) => Ok(c),
            _ => Err(refusal(
                span,
                "the escape is half of a surrogate pair without the other half",
            )),
        }
    }

    fn unit(&mut self, start: usize) -> Read<u16> {
        let digits = self.text.as_bytes().get(self.pos..self.pos + 4);
        let digits = digits.filter(|digits| digits.iter().all(u8::is_ascii_hexdigit));
        let unit = digits.map(|digits| {
            digits.iter().fold(0, |unit, digit| {
                unit * 16 + char::from(*digit).to_digit(16).unwrap_or(0) as u16
            })
        });
        match unit {
            Some(unit) => {
                self.pos += 4;
                Ok(unit)
            }
            None => Err(refusal(
                self.since(start),
                "`\\u` needs four hexadecimal digits",
            )),
        }
    }
}

#[cfg(test)]
#[path = "json_tests.rs"]
mod tests;
