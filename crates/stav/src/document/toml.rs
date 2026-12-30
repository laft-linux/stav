//! Reading TOML 1.1 on the events of its parser.
//!
//! The parser gives the tokens of a document in order, with their places. The
//! rules that need more than that are here: which tables a key or a header may
//! add to, how deep they nest, and which values a Stav type holds.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use toml_datetime::Datetime;
use toml_parser::decoder::{Encoding, ScalarKind};
use toml_parser::lexer::Token;
use toml_parser::parser::{EventReceiver, ValidateWhitespace, parse_document};
use toml_parser::{ErrorSink, Expected, ParseError, Raw, Source, Span as Place};

use super::{Data, Entry, MAX_DEPTH, Node, Unread};
use crate::diagnostic::Diagnostic;
use crate::span::Span;

type Read<T> = Result<T, Unread>;

/// The key of an entry, with its place.
type Key = (Rc<str>, Span);

/// The position of an entry in its table, and the place of its key.
type Found = (usize, Span);

/// The bytes that one element takes in a list or a hash map that grows, which
/// is at most twice as large as what it holds.
const fn grown<T>() -> u64 {
    2 * size_of::<T>() as u64
}

/// Reads a document, and returns its root with the bytes that reading it took.
/// A byte order mark at its start means nothing.
///
/// # Errors
///
/// Refuses anything that is not TOML, a key or a table that is defined twice, a
/// date that does not exist, a number that no Stav type holds and nesting
/// beyond [`MAX_DEPTH`] levels. Stops when reading takes more than `budget`
/// bytes.
pub fn read(text: &str, budget: u64) -> Result<(Node, u64), Unread> {
    let source = Source::new(text);
    let first = RefCell::new(None);
    let mut reader = Reader {
        text,
        first: &first,
        bytes: 0,
        budget,
        start: 0,
        tables: vec![Table {
            kind: Kind::Defined,
            span: Span { start: 0, end: 0 },
            level: 1,
            entries: Vec::new(),
        }],
        index: HashMap::new(),
        current: 0,
        path: Vec::new(),
        targets: Vec::new(),
        open: Vec::new(),
    };
    let mut tokens = Vec::new();
    for token in source.lex() {
        reader.hold(grown::<Token>())?;
        tokens.push(token);
    }
    let mut errors = |error: ParseError| {
        first.borrow_mut().get_or_insert_with(|| syntax(&error));
    };
    let mut events = ValidateWhitespace::new(&mut reader, source);
    parse_document(&tokens, &mut events, &mut errors);
    drop(tokens);
    match first.take() {
        Some(refusal) => Err(refusal),
        None => {
            reader.index = HashMap::new();
            Ok((reader.finish(0), reader.bytes))
        }
    }
}

/// How a table came to be, which decides what may add to it.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// The root, an inline table, or a table with a header of its own.
    Defined,
    /// Named only by the headers of tables inside it, so that its own header
    /// may follow.
    Implied,
    /// Named by a dotted key.
    Dotted,
}

struct Table {
    kind: Kind,
    span: Span,
    /// The level of the table, where the root has level 1.
    level: usize,
    entries: Vec<(Key, Held)>,
}

/// What a key of a table holds. Tables are numbers in [`Reader::tables`],
/// because a later line can add to them.
enum Held {
    Value(Node),
    Table(usize),
    /// The tables of an array of tables, at least one.
    Tables(Vec<usize>),
}

/// A value that the document has not closed yet.
enum Open {
    List {
        items: Vec<Node>,
        level: usize,
        start: usize,
    },
    /// An inline table, which is the current table until it closes. The
    /// number is that of the current table before it.
    Table(usize),
}

struct Reader<'a> {
    text: &'a str,
    /// The first reason to refuse the document. The events after it mean
    /// nothing.
    first: &'a RefCell<Option<Unread>>,
    /// The bytes taken so far.
    bytes: u64,
    budget: u64,
    /// Where the header that is being read starts.
    start: usize,
    tables: Vec<Table>,
    /// The position of each key among the entries of its table, and its first
    /// place.
    index: HashMap<(usize, Rc<str>), Found>,
    /// The table that the next key belongs to.
    current: usize,
    /// The parts of the key or header that is being read.
    path: Vec<Key>,
    /// The entries that wait for their values, as a table and a position.
    targets: Vec<(usize, usize)>,
    open: Vec<Open>,
}

impl Reader<'_> {
    /// Takes one step, unless the document is refused already. Returns whether
    /// it still is not.
    fn step(&mut self, step: impl FnOnce(&mut Self) -> Read<()>) -> bool {
        if self.first.borrow().is_some() {
            return false;
        }
        match step(self) {
            Ok(()) => true,
            Err(refusal) => {
                *self.first.borrow_mut() = Some(refusal);
                false
            }
        }
    }

    /// Counts `bytes` that reading the document takes.
    fn hold(&mut self, bytes: u64) -> Read<()> {
        self.bytes = self.bytes.saturating_add(bytes);
        match self.bytes > self.budget {
            true => Err(Unread::TooLarge),
            false => Ok(()),
        }
    }

    /// Adds a table without entries at `level`, which has the place `span` and
    /// which the key or brace at `at` reaches.
    fn table(&mut self, kind: Kind, level: usize, span: Span, at: Span) -> Read<usize> {
        within_depth(level, at)?;
        self.hold(grown::<Table>())?;
        self.tables.push(Table {
            kind,
            span,
            level,
            entries: Vec::new(),
        });
        Ok(self.tables.len() - 1)
    }

    fn find(&self, table: usize, key: &Rc<str>) -> Option<Found> {
        self.index.get(&(table, Rc::clone(key))).copied()
    }

    /// Adds an entry that `table` does not have, and returns its position.
    fn add(&mut self, table: usize, (key, span): Key, held: Held) -> Read<usize> {
        self.hold(grown::<(Key, Held)>() + grown::<((usize, Rc<str>), Found)>())?;
        let entries = &mut self.tables[table].entries;
        let at = entries.len();
        entries.push(((Rc::clone(&key), span), held));
        self.index.insert((table, key), (at, span));
        Ok(at)
    }

    /// Returns the table that the keys of `path` lead to from `table`. The
    /// missing ones are added as `kind`, which tells a dotted key from a
    /// header, with the place of the `header` or of their key.
    fn descend(&mut self, mut table: usize, path: Vec<Key>, header: Option<Span>) -> Read<usize> {
        let kind = match header {
            Some(_) => Kind::Implied,
            None => Kind::Dotted,
        };
        for (key, span) in path {
            let Some((at, first)) = self.find(table, &key) else {
                let level = self.tables[table].level + 1;
                let next = self.table(kind, level, header.unwrap_or(span), span)?;
                self.add(table, (key, span), Held::Table(next))?;
                table = next;
                continue;
            };
            let closed = |message| Err(again(span, message, first));
            table = match (&self.tables[table].entries[at].1, kind) {
                (Held::Value(_), _) => {
                    return closed("this key has a value that is not open to further keys");
                }
                (Held::Table(next), Kind::Dotted) if self.tables[*next].kind != Kind::Defined => {
                    let next = *next;
                    self.tables[next].kind = Kind::Dotted;
                    next
                }
                (_, Kind::Dotted) => {
                    return closed("a dotted key cannot add to a table that a header defines");
                }
                (Held::Table(next), _) => *next,
                (Held::Tables(tables), _) => tables[tables.len() - 1],
            };
        }
        Ok(table)
    }

    /// Makes the table of the header that ends at `end` the current one. The
    /// header of an array of tables adds a table to it.
    fn header(&mut self, array: bool, end: usize) -> Read<()> {
        let header = Span {
            start: self.start,
            end,
        };
        let mut path = std::mem::take(&mut self.path);
        let (key, span) = path.pop().expect("a header has a key");
        let parent = self.descend(0, path, Some(header))?;
        let level = self.tables[parent].level + 1 + usize::from(array);
        let found = self.find(parent, &key);
        let known = found.map(|(at, _)| &self.tables[parent].entries[at].1);
        self.current = match (found, known) {
            (None, _) => {
                let table = self.table(Kind::Defined, level, header, span)?;
                let held = match array {
                    true => Held::Tables(vec![table]),
                    false => Held::Table(table),
                };
                self.add(parent, (key, span), held)?;
                table
            }
            (_, Some(&Held::Table(table)))
                if !array && self.tables[table].kind == Kind::Implied =>
            {
                self.tables[table].kind = Kind::Defined;
                self.tables[table].span = header;
                table
            }
            (Some((at, _)), Some(Held::Tables(_))) if array => {
                let table = self.table(Kind::Defined, level, header, span)?;
                if let Held::Tables(tables) = &mut self.tables[parent].entries[at].1 {
                    tables.push(table);
                }
                table
            }
            (Some((_, first)), _) => return Err(twice(span, first)),
        };
        Ok(())
    }

    /// Adds the entry of a key whose value follows.
    fn assign(&mut self) -> Read<()> {
        let mut path = std::mem::take(&mut self.path);
        let key = path.pop().expect("a value has a key");
        let table = self.descend(self.current, path, None)?;
        if let Some((_, first)) = self.find(table, &key.0) {
            return Err(twice(key.1, first));
        }
        let pending = Node {
            span: key.1,
            data: Data::Bool(false),
        };
        let at = self.add(table, key, Held::Value(pending))?;
        self.targets.push((table, at));
        Ok(())
    }

    /// Returns the level of a list or an inline table that opens here.
    fn level(&self) -> usize {
        match (self.open.last(), self.targets.last()) {
            (Some(Open::List { level, .. }), _) => level + 1,
            (_, Some((table, _))) => self.tables[*table].level + 1,
            _ => unreachable!("a value is in a list or has a key"),
        }
    }

    /// Puts a value that is complete into its list or its entry.
    fn put(&mut self, node: Node) -> Read<()> {
        if let Some(Open::List { items, .. }) = self.open.last_mut() {
            items.push(node);
            return self.hold(grown::<Node>());
        }
        let (table, at) = self.targets.pop().expect("a value has a key");
        self.tables[table].entries[at].1 = Held::Value(node);
        Ok(())
    }

    /// Takes a table, together with the tables inside it.
    fn finish(&mut self, table: usize) -> Node {
        let span = self.tables[table].span;
        let entries = std::mem::take(&mut self.tables[table].entries);
        let entries = entries.into_iter().map(|((key, at), held)| {
            self.index.remove(&(table, Rc::clone(&key)));
            let node = match held {
                Held::Value(node) => node,
                Held::Table(table) => self.finish(table),
                Held::Tables(tables) => {
                    let tables: Vec<Node> = tables.into_iter().map(|t| self.finish(t)).collect();
                    Node {
                        span: tables[0].span,
                        data: Data::List(tables),
                    }
                }
            };
            Entry { key, at, node }
        });
        Node {
            data: Data::Table(entries.collect()),
            span,
        }
    }

    fn key(&mut self, place: Place, encoding: Option<Encoding>) -> Read<()> {
        let span = span(place);
        if place.is_empty() {
            return Err(refusal(span, "expected a key"));
        }
        // Each part but the last has a table, and the root is a level too.
        within_depth(self.path.len() + 1, span)?;
        self.hold(span.range().len() as u64)?;
        let raw = Raw::new_unchecked(&self.text[span.range()], encoding, place);
        let mut key = Cow::Borrowed("");
        let mut error = None;
        raw.decode_key(&mut key, &mut error);
        match error {
            Some(error) => Err(syntax(&error)),
            None => {
                self.path.push((key.into(), span));
                Ok(())
            }
        }
    }

    fn scalar_value(&self, place: Place, encoding: Option<Encoding>) -> Read<Data> {
        let span = span(place);
        if place.is_empty() {
            return Err(refusal(span, "expected a value"));
        }
        let raw = Raw::new_unchecked(&self.text[span.range()], encoding, place);
        let mut text = Cow::Borrowed("");
        let mut error = None;
        let kind = raw.decode_scalar(&mut text, &mut error);
        if let Some(error) = error {
            return Err(syntax(&error));
        }
        match kind {
            ScalarKind::String => Ok(Data::Str(text.into_owned())),
            ScalarKind::Boolean(value) => Ok(Data::Bool(value)),
            ScalarKind::Integer(_) if text.is_empty() => {
                Err(refusal(span, "the integer has no digits"))
            }
            ScalarKind::Integer(radix) => i64::from_str_radix(&text, radix.value())
                .map(Data::Int)
                .map_err(|_| refusal(span, "the integer is outside the range of `Int`")),
            ScalarKind::Float if text.ends_with(['f', 'n']) => {
                Err(refusal(span, "the number is not finite"))
            }
            ScalarKind::Float => text
                .parse()
                .ok()
                .filter(|number: &f64| number.is_finite())
                .map(Data::Float)
                .ok_or_else(|| refusal(span, "the number is too large for a `Float`")),
            ScalarKind::DateTime => match text.parse::<Datetime>() {
                Ok(_) => Ok(Data::Time(text.replace(['t', ' '], "T"))),
                Err(error) => Err(refusal(span, error.to_string())),
            },
        }
    }
}

impl EventReceiver for Reader<'_> {
    fn std_table_open(&mut self, place: Place, _: &mut dyn ErrorSink) {
        self.start = place.start();
    }

    fn std_table_close(&mut self, place: Place, _: &mut dyn ErrorSink) {
        self.step(|reader| reader.header(false, place.end()));
    }

    fn array_table_open(&mut self, place: Place, _: &mut dyn ErrorSink) {
        self.start = place.start();
    }

    fn array_table_close(&mut self, place: Place, _: &mut dyn ErrorSink) {
        self.step(|reader| reader.header(true, place.end()));
    }

    fn inline_table_open(&mut self, place: Place, _: &mut dyn ErrorSink) -> bool {
        self.step(|reader| {
            let span = span(place);
            let table = reader.table(Kind::Defined, reader.level(), span, span)?;
            reader.open.push(Open::Table(reader.current));
            reader.current = table;
            Ok(())
        })
    }

    fn inline_table_close(&mut self, place: Place, _: &mut dyn ErrorSink) {
        self.step(|reader| {
            let table = reader.current;
            let Some(Open::Table(outer)) = reader.open.pop() else {
                unreachable!("the innermost open value is the one that closes");
            };
            reader.current = outer;
            let mut node = reader.finish(table);
            node.span.end = place.end();
            reader.tables.truncate(table);
            reader.put(node)
        });
    }

    fn array_open(&mut self, place: Place, _: &mut dyn ErrorSink) -> bool {
        self.step(|reader| {
            let level = reader.level();
            within_depth(level, span(place))?;
            reader.open.push(Open::List {
                items: Vec::new(),
                level,
                start: place.start(),
            });
            Ok(())
        })
    }

    fn array_close(&mut self, place: Place, _: &mut dyn ErrorSink) {
        self.step(|reader| {
            let Some(Open::List { items, start, .. }) = reader.open.pop() else {
                unreachable!("the innermost open value is the one that closes");
            };
            reader.put(Node {
                span: Span {
                    start,
                    end: place.end(),
                },
                data: Data::List(items),
            })
        });
    }

    fn simple_key(&mut self, place: Place, encoding: Option<Encoding>, _: &mut dyn ErrorSink) {
        self.step(|reader| reader.key(place, encoding));
    }

    fn key_val_sep(&mut self, _: Place, _: &mut dyn ErrorSink) {
        self.step(Self::assign);
    }

    fn scalar(&mut self, place: Place, encoding: Option<Encoding>, _: &mut dyn ErrorSink) {
        self.step(|reader| {
            reader.hold(place.len() as u64)?;
            let data = reader.scalar_value(place, encoding)?;
            reader.put(Node {
                span: span(place),
                data,
            })
        });
    }
}

fn span(place: Place) -> Span {
    Span {
        start: place.start(),
        end: place.end(),
    }
}

fn within_depth(level: usize, span: Span) -> Read<()> {
    match level > MAX_DEPTH {
        true => Err(refusal(
            span,
            format!("the document is nested deeper than {MAX_DEPTH} levels"),
        )),
        false => Ok(()),
    }
}

/// Refuses a document because of `span`.
fn refusal(span: Span, message: impl Into<String>) -> Unread {
    Unread::Refused(Box::new(Diagnostic::error("", span, message)))
}

/// Refuses the key at `span` because of what it named at `first`.
fn again(span: Span, message: &str, first: Span) -> Unread {
    let refused = Diagnostic::error("", span, message);
    Unread::Refused(Box::new(refused.with_label(
        None,
        first,
        "first given here",
    )))
}

fn twice(span: Span, first: Span) -> Unread {
    again(span, "the document defines this key twice", first)
}

/// Turns an error of the parser into a refusal that says what it expected.
fn syntax(error: &ParseError) -> Unread {
    let mut message = error.description().to_owned();
    for (index, expected) in error.expected().unwrap_or_default().iter().enumerate() {
        message.push_str(if index == 0 { ", expected " } else { ", " });
        match expected {
            Expected::Literal("\n") => message.push_str("newline"),
            Expected::Literal(text) => message.push_str(&format!("`{text}`")),
            Expected::Description(text) => message.push_str(text),
            _ => {}
        }
    }
    let place = error.unexpected().or(error.context()).unwrap_or_default();
    refusal(span(place), message)
}

#[cfg(test)]
#[path = "toml_tests.rs"]
mod tests;
