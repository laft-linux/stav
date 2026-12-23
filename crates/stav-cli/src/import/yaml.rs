//! Reading YAML 1.2 on the events of its parser.
//!
//! Plain scalars have the types of the core schema. Whatever could mean
//! something else than it says is refused, such as a tag, a merge key or a
//! second document.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::rc::Rc;

use saphyr_parser::{Event, Marker, Parser, ScalarStyle, ScanError, Span as Place};
use stav::Span;

use super::document::{MAX_DEPTH, Object, Refusal, Value, float, integer, refusal};

/// The number of values and keys that all aliases of a document may stand for.
const MAX_ALIASED: u64 = 1_000_000;

type Read<T> = Result<T, Refusal>;

/// Reads a document whose root is an object. A byte order mark at its start
/// means nothing.
///
/// # Errors
///
/// Refuses anything that is not YAML, another root, several documents, another
/// version of YAML, a tag, a merge key, a key that is a duplicate or no string,
/// a number that no Stav type holds, an alias inside its own anchor, aliases
/// that stand for more than [`MAX_ALIASED`] values and keys, and nesting beyond
/// [`MAX_DEPTH`] levels with the aliases expanded.
pub(crate) fn read(text: &str) -> Read<Object> {
    let control = |c: char| c < ' ' && !matches!(c, '\t' | '\n' | '\r');
    if let Some(start) = text.find(control) {
        let span = Span {
            start,
            end: start + 1,
        };
        return Err(refusal(
            span,
            "a control character in a document needs an escape",
        ));
    }
    let mut reader = Reader {
        text,
        nodes: Vec::new(),
        open: Vec::new(),
        anchors: HashMap::new(),
        aliased: 0,
        root: None,
    };
    for event in Parser::new_from_str(text) {
        let (event, place) = event.map_err(|error| reader.syntax(&error))?;
        reader.event(event, place)?;
    }
    match reader.root {
        Some(root) => match reader.expand(root) {
            Value::Object(root) => Ok(root),
            _ => unreachable!("another root is refused where it starts"),
        },
        None => Err(refusal(
            Span {
                start: text.len(),
                end: text.len(),
            },
            "the document is empty",
        )),
    }
}

/// A node of the document. An alias is the number of the node that it stands
/// for, so that a small document stays small until its aliases are counted.
struct Node {
    content: Content,
    /// The values and keys in the node, with its aliases expanded.
    size: u64,
    /// The levels of the node, with its aliases expanded. A scalar has none.
    depth: usize,
}

enum Content {
    Scalar(Value),
    List(Vec<usize>),
    Object(Vec<(Rc<str>, usize)>),
}

/// A list or an object that the document has not closed yet.
struct Open {
    /// The number of its anchor, or 0.
    anchor: usize,
    node: Node,
    /// The key that waits for its value.
    key: Option<Rc<str>>,
    /// The first place of each key.
    keys: HashMap<Rc<str>, Place>,
}

struct Reader<'a> {
    text: &'a str,
    nodes: Vec<Node>,
    open: Vec<Open>,
    /// The nodes of the anchors that are complete.
    anchors: HashMap<usize, usize>,
    /// The values and keys that the aliases so far stand for.
    aliased: u64,
    root: Option<usize>,
}

impl Reader<'_> {
    fn event(&mut self, event: Event<'_>, place: Place) -> Read<()> {
        match event {
            Event::Nothing | Event::StreamStart | Event::StreamEnd | Event::DocumentEnd => Ok(()),
            Event::DocumentStart(explicit) => self.document(explicit, place),
            Event::Alias(anchor) => self.alias(anchor, place),
            Event::Scalar(text, style, anchor, tag) => {
                self.start(tag.is_some(), false, place)?;
                let value = match style {
                    ScalarStyle::Plain => self.plain(&text, place)?,
                    _ => Value::Str(text.into()),
                };
                let node = Node {
                    content: Content::Scalar(value),
                    size: 1,
                    depth: 0,
                };
                self.complete(node, anchor, place)
            }
            Event::SequenceStart(anchor, tag) => {
                self.start(tag.is_some(), false, place)?;
                self.open(Content::List(Vec::new()), anchor, place)
            }
            Event::MappingStart(anchor, tag) => {
                self.start(tag.is_some(), true, place)?;
                self.open(Content::Object(Vec::new()), anchor, place)
            }
            Event::SequenceEnd | Event::MappingEnd => {
                let open = self.open.pop().expect("a list or object that ends is open");
                self.complete(open.node, open.anchor, place)
            }
        }
    }

    fn document(&self, explicit: bool, place: Place) -> Read<()> {
        if self.root.is_some() {
            return Err(self.refuse(place, "the file has more than one document"));
        }
        if explicit {
            // The parser drops the version. Only directives start with `%`
            // before the start of a document.
            let before = &self.text[..self.byte(place.start)];
            let mut versions = before
                .trim_start_matches('\u{feff}')
                .split(['\n', '\r'])
                .filter_map(|line| line.strip_prefix("%YAML"));
            if versions.any(|version| version.split_whitespace().next() != Some("1.2")) {
                return Err(self.refuse(place, "the document is not written for YAML 1.2"));
            }
        }
        Ok(())
    }

    /// Checks what a node may be before its content is read.
    fn start(&self, tagged: bool, object: bool, place: Place) -> Read<()> {
        if tagged {
            let message = "a tag is not imported, so write the value without it";
            return Err(refusal(self.tag(place), message));
        }
        match self.open.is_empty() && !object {
            true => Err(self.refuse_start(place, "the root of the document is not an object")),
            false => Ok(()),
        }
    }

    /// Returns whether the next node is a key.
    fn at_key(&self) -> bool {
        self.open.last().is_some_and(|open| {
            open.key.is_none() && matches!(open.node.content, Content::Object(_))
        })
    }

    fn open(&mut self, content: Content, anchor: usize, place: Place) -> Read<()> {
        if self.at_key() {
            return Err(self.refuse_start(place, NO_KEY));
        }
        self.within_depth(1, place)?;
        self.open.push(Open {
            anchor,
            node: Node {
                content,
                size: 1,
                depth: 1,
            },
            key: None,
            keys: HashMap::new(),
        });
        Ok(())
    }

    /// Checks that a node with `levels` may stand here.
    fn within_depth(&self, levels: usize, place: Place) -> Read<()> {
        match self.open.len() + levels > MAX_DEPTH {
            true => Err(self.refuse_start(place, &too_deep())),
            false => Ok(()),
        }
    }

    /// Gives a node a number, and puts it where it belongs.
    fn complete(&mut self, node: Node, anchor: usize, place: Place) -> Read<()> {
        let id = self.nodes.len();
        self.nodes.push(node);
        if anchor > 0 {
            self.anchors.insert(anchor, id);
        }
        self.put(id, place)
    }

    fn alias(&mut self, anchor: usize, place: Place) -> Read<()> {
        let Some(&id) = self.anchors.get(&anchor) else {
            return Err(self.refuse(place, "the alias is inside the node of its own anchor"));
        };
        self.within_depth(self.nodes[id].depth, place)?;
        self.aliased = self.aliased.saturating_add(self.nodes[id].size);
        if self.aliased > MAX_ALIASED {
            let message = format!(
                "the aliases of the document expand to more than {MAX_ALIASED} values and keys"
            );
            return Err(self.refuse(place, &message));
        }
        self.put(id, place)
    }

    /// Puts a node into the list or object around it, as a key or as a value.
    fn put(&mut self, id: usize, place: Place) -> Read<()> {
        let at_key = self.at_key();
        let Node { size, depth, .. } = self.nodes[id];
        let Some(open) = self.open.last_mut() else {
            self.root = Some(id);
            return Ok(());
        };
        open.node.size = open.node.size.saturating_add(size);
        open.node.depth = open.node.depth.max(depth + 1);
        match &mut open.node.content {
            Content::List(items) => items.push(id),
            Content::Object(_) if at_key => {
                let Content::Scalar(Value::Str(key)) = &self.nodes[id].content else {
                    return Err(self.refuse(place, NO_KEY));
                };
                match open.keys.entry(Rc::clone(key)) {
                    Entry::Vacant(entry) => entry.insert(place),
                    Entry::Occupied(first) => {
                        let first = *first.get();
                        let refusal = self.refuse(place, "the object has this key twice");
                        return Err(Box::new(refusal.with_label(
                            None,
                            self.span(first),
                            "first given here",
                        )));
                    }
                };
                open.key = Some(Rc::clone(key));
            }
            Content::Object(entries) => {
                entries.extend(open.key.take().map(|key| (key, id)));
            }
            Content::Scalar(_) => unreachable!("a scalar holds no other node"),
        }
        Ok(())
    }

    /// Returns the value of a node. Its aliases are counted already.
    fn expand(&self, id: usize) -> Value {
        match &self.nodes[id].content {
            Content::Scalar(value) => value.clone(),
            Content::List(items) => Value::List(items.iter().map(|id| self.expand(*id)).collect()),
            Content::Object(entries) => {
                let entries = entries.iter();
                Value::Object(
                    entries
                        .map(|(key, id)| (Rc::clone(key), self.expand(*id)))
                        .collect(),
                )
            }
        }
    }

    /// Reads a plain scalar by the core schema.
    fn plain(&self, text: &str, place: Place) -> Read<Value> {
        if text == "<<" && self.at_key() {
            let message = "the merge key `<<` is not part of YAML 1.2, so write the entries out";
            return Err(self.refuse(place, message));
        }
        if text.starts_with(['|', '>']) {
            // The parser takes such a scalar inside `[]` and `{}`.
            let message = "a value that starts with `|` or `>` needs quotes here";
            return Err(self.refuse(place, message));
        }
        match text {
            "" | "~" | "null" | "Null" | "NULL" => return Ok(Value::Null),
            "true" | "True" | "TRUE" => return Ok(Value::Bool(true)),
            "false" | "False" | "FALSE" => return Ok(Value::Bool(false)),
            _ => {}
        }
        for (prefix, radix) in [("0o", 8), ("0x", 16)] {
            if let Some(digits) = text.strip_prefix(prefix)
                && !digits.is_empty()
                && digits.chars().all(|c| c.is_digit(radix))
            {
                return self.located(place, |span| integer(digits, radix, span));
            }
        }
        let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
        if matches!(unsigned, ".inf" | ".Inf" | ".INF") || matches!(text, ".nan" | ".NaN" | ".NAN")
        {
            return Err(self.refuse(place, "the number is not finite"));
        }
        match number(unsigned) {
            Some(Number::Int) => self.located(place, |span| integer(text, 10, span)),
            Some(Number::Float) => self.located(place, |span| float(text, span)),
            None => Ok(Value::Str(text.into())),
        }
    }

    /// Reads a number at `place`. Its span is only looked up for a refusal,
    /// because that takes time for all of the text before it.
    fn located(&self, place: Place, read: impl Fn(Span) -> Read<Value>) -> Read<Value> {
        read(Span { start: 0, end: 0 }).or_else(|_| read(self.span(place)))
    }

    /// Returns the byte that a place of the parser is at. The parser counts
    /// characters, so this is only for refusals.
    fn byte(&self, mark: Marker) -> usize {
        let mut starts = self.text.char_indices().map(|(start, _)| start);
        starts.nth(mark.index()).unwrap_or(self.text.len())
    }

    fn span(&self, place: Place) -> Span {
        let start = self.byte(place.start);
        let end = self.byte(place.end).max(start);
        let len = self.text[start..end].trim_end().len();
        Span {
            start,
            end: start + len,
        }
    }

    /// Returns the span of the character at `start`.
    fn char_at(&self, start: usize) -> Span {
        let next = self.text[start..].chars().next();
        Span {
            start,
            end: start + next.map_or(0, char::len_utf8),
        }
    }

    /// Returns the span of the tag in the properties of a node, which an
    /// anchor may come before.
    fn tag(&self, place: Place) -> Span {
        let mut start = self.byte(place.start);
        let word = |start: usize| {
            let rest = &self.text[start..];
            let end = match rest.starts_with("!<") {
                true => rest.find('>').map(|end| end + 1),
                false => rest.find([' ', '\t', '\n', '\r', ',', '[', ']', '{', '}']),
            };
            start + end.unwrap_or(rest.len())
        };
        if self.text[start..].starts_with('&') {
            let end = word(start);
            let rest = self.text[end..].trim_start();
            if rest.starts_with('!') {
                start = self.text.len() - rest.len();
            }
        }
        Span {
            start,
            end: word(start),
        }
    }

    fn refuse(&self, place: Place, message: &str) -> Refusal {
        refusal(self.span(place), message)
    }

    /// Refuses the document because of what starts at `place`.
    fn refuse_start(&self, place: Place, message: &str) -> Refusal {
        refusal(self.char_at(self.byte(place.start)), message)
    }

    fn syntax(&self, error: &ScanError) -> Refusal {
        let span = self.char_at(self.byte(*error.marker()));
        match error.info() {
            // The parser reads ahead of its events, up to a limit of its own.
            "recursion limit exceeded" => refusal(span, too_deep()),
            message => refusal(span, message),
        }
    }
}

const NO_KEY: &str = "the key is not a string, so write it in quotes";

fn too_deep() -> String {
    format!("the document is nested deeper than {MAX_DEPTH} levels")
}

enum Number {
    Int,
    Float,
}

/// Returns the type of a number without its sign, if `text` is one.
fn number(text: &str) -> Option<Number> {
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (text, None),
    };
    if let Some(exponent) = exponent {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        if exponent.is_empty() || !digits(exponent) {
            return None;
        }
    }
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    let empty = whole.is_empty() && fraction.is_none_or(str::is_empty);
    if empty || !digits(whole) || !digits(fraction.unwrap_or_default()) {
        return None;
    }
    Some(match (fraction, exponent) {
        (None, None) => Number::Int,
        _ => Number::Float,
    })
}

#[cfg(test)]
#[path = "yaml_tests.rs"]
mod tests;
