//! Reading data documents into Rust types through serde.
//!
//! The data model is the one of [`Value`]. Every value is checked against the
//! schema while it is read, and [`Reader::seed`] checks one that its type
//! leaves unread, so a document is checked as a whole whatever becomes of it.
//!
//! After a call into the code of a type, the position is either where the
//! value starts, because nothing was read, or where it ends. The accessors of
//! collections and structs keep to this by reading the rest of their value
//! after the visitor returns, also when it returns an error. An error of the
//! document itself stays in [`Scanner::failed`] and ends all reading.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::marker::PhantomData;

use serde::de::value::SeqDeserializer;
use serde::de::{
    self, DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, IntoDeserializer, MapAccess,
    SeqAccess, VariantAccess, Visitor,
};
use serde::forward_to_deserialize_any;

use super::scan::{Frame, Read, Scanner, Text};
use super::schema::{Extent, Field, Kind, Node, Omitted, Rule, Schema, Variant};
use super::{DataError, LENIENT};
use crate::check::builtins::Builtin;
use crate::check::types::Number;
use crate::edition::Edition;
use crate::eval::grow;
use crate::regular_expression::Scratch;
use crate::span::Span;
use crate::value::Value;

/// Reads the document `text` into a `T`.
pub(super) fn document<T: DeserializeOwned>(schema: &Schema, text: &str) -> Read<T> {
    let (mut reader, root) = open(schema, text)?;
    reader.seed(PhantomData::<T>, root)
}

/// Returns a reader of the document `text`, and the place of its root.
pub(super) fn open<'de>(schema: &'de Schema, text: &'de str) -> Read<(Reader<'de>, Place<'de>)> {
    let mut reader = Reader {
        nodes: &schema.nodes,
        edition: schema.edition,
        scan: Scanner::new(text, schema.edition),
        in_default: false,
        scratch: Scratch::default(),
    };
    if !text.starts_with(&schema.directive) {
        let line = schema.directive.trim_end();
        return reader
            .scan
            .fail_from(0, format!("the document does not start with `{line}`"));
    }
    reader.scan.pos = schema.directive.len();
    let root = &schema.nodes[schema.nodes.len() - 1];
    let mut place = Place::new(root, 1);
    place.document = true;
    Ok((reader, place))
}

/// Checks that `text` is a value of `node` and nothing else, which the
/// default of a field must be, and returns its extent.
pub(super) fn check_default(
    nodes: &[Node],
    node: usize,
    edition: Edition,
    text: &str,
) -> Read<Extent> {
    let mut reader = Reader {
        nodes,
        edition,
        scan: Scanner::new(text, edition),
        in_default: true,
        scratch: Scratch::default(),
    };
    reader.check(Place::of_default(&nodes[node]))?;
    match reader.scan.peek() {
        None => Ok(reader.extent()),
        Some(_) => reader.scan.expected("the end of the value"),
    }
}

pub(super) struct Reader<'de> {
    nodes: &'de [Node],
    edition: Edition,
    pub(super) scan: Scanner<'de>,
    /// Whether the text is the default of a field. It is known to be valid,
    /// and a place in it means nothing to the reader of a document.
    in_default: bool,
    /// The memory of a match of a refinement.
    scratch: Scratch,
}

/// A value of a document, which the scanner stands at.
#[derive(Clone, Copy)]
pub(super) struct Place<'de> {
    pub(super) node: &'de Node,
    /// The nesting of the value, as the parser counts it.
    depth: u32,
    /// Whether the value stands directly in parentheses.
    parens: bool,
    /// Whether the value is the whole value of a root field.
    attribute: bool,
    /// Whether the value is the value of a map entry, and was not yet handed
    /// to a wrapper such as an `Option`.
    entry: bool,
    /// Whether the value is the root, which has no braces.
    document: bool,
}

impl<'de> Place<'de> {
    fn new(node: &'de Node, depth: u32) -> Self {
        Self {
            node,
            depth,
            parens: false,
            attribute: false,
            entry: false,
            document: false,
        }
    }

    fn of_default(node: &'de Node) -> Self {
        Self {
            attribute: true,
            ..Self::new(node, 1)
        }
    }

    fn inner(self) -> Self {
        Self {
            entry: false,
            ..self
        }
    }
}

impl<'de> Reader<'de> {
    /// Returns the extent of what was read so far.
    pub(super) fn extent(&self) -> Extent {
        Extent {
            parts: self.scan.entered,
            text: self.scan.pos as u64,
            depth: u64::from(self.scan.deepest),
        }
    }

    /// Gives the value at `place` to `seed`, and checks it when `seed` does
    /// not read it.
    fn seed<S: DeserializeSeed<'de>>(&mut self, seed: S, place: Place<'de>) -> Read<S::Value> {
        let start = self.scan.pos;
        let result = seed.deserialize(Data {
            reader: self,
            place,
        });
        if self.scan.failed.is_none() && self.scan.pos == start {
            self.check(place)?;
        }
        self.ok()?;
        let end = self.scan.pos;
        result.map_err(|e| e.or_at(Span { start, end }))
    }

    /// Checks the value at `place` and drops it.
    fn check(&mut self, place: Place<'de>) -> Read<()> {
        Data {
            reader: self,
            place,
        }
        .deserialize_any(Unread)
    }

    /// Returns the failure of the document, if it has failed.
    fn ok(&self) -> Read<()> {
        match &self.scan.failed {
            None => Ok(()),
            Some(failed) => Err(repeated(failed)),
        }
    }

    /// Starts to read the value at `place`, and returns whether it is `none`.
    pub(super) fn is_none(&mut self, place: Place<'de>) -> Read<bool> {
        self.scan.enter(place.depth)?;
        Ok(place.node.optional && self.scan.eat_none())
    }

    pub(super) fn int(&mut self, place: Place<'de>) -> Read<i64> {
        let start = self.scan.pos;
        match self.scan.number(place.depth, "an integer")? {
            Number::Int(n) => {
                self.rules(place.node, Number::Int(n), "", start)?;
                Ok(n)
            }
            Number::Float(_) => self
                .scan
                .fail_from(start, "expected an integer, found a float"),
        }
    }

    pub(super) fn float(&mut self, place: Place<'de>) -> Read<f64> {
        let start = self.scan.pos;
        match self.scan.number(place.depth, "a float")? {
            Number::Float(n) => {
                self.rules(place.node, Number::Float(n), "", start)?;
                Ok(n)
            }
            Number::Int(_) => self.scan.fail_from(
                start,
                "expected a float, which has a fraction or an exponent, found an integer",
            ),
        }
    }

    pub(super) fn string(&mut self, node: &Node) -> Read<Text<'de>> {
        let start = self.scan.pos;
        let text = self.scan.string()?;
        if !node.rules.is_empty() {
            let string = match text {
                Text::Plain(text) => text,
                Text::Decoded => &self.scan.scratch,
            };
            let unmatched = node.rules.iter().find_map(|rule| match rule {
                Rule::Matches(pattern) if !self.scratch.is_match(pattern, string) => {
                    Some(format!("the string does not match `{}`", pattern.text()))
                }
                _ => None,
            });
            if let Some(message) = unmatched {
                return self.scan.fail_from(start, message);
            }
            let length = string.chars().count();
            self.length(node, length, start)?;
        }
        Ok(text)
    }

    /// Applies the rules of `node` to the length of the value from `start`.
    fn length(&mut self, node: &Node, length: usize, start: usize) -> Read<()> {
        let length = i64::try_from(length).unwrap_or(i64::MAX);
        self.rules(node, Number::Int(length), "the length ", start)
    }

    fn rules(&mut self, node: &Node, number: Number, measured: &str, start: usize) -> Read<()> {
        if node.rules.is_empty() {
            return Ok(());
        }
        let broken = node.rules.iter().find_map(|r| r.refuse(number, measured));
        match broken {
            Some(message) => self.scan.fail_from(start, message),
            None => Ok(()),
        }
    }

    /// Reads the name of a variant, and the `(` of its payload if it has one.
    pub(super) fn variant(
        &mut self,
        place: Place<'de>,
        variants: &'de [Variant],
    ) -> Read<Chosen<'de>> {
        let start = self.scan.pos;
        let (first, second) = self.scan.variant_name("a variant")?;
        let (type_name, name) = match second {
            Some(second) => (Some(first), second),
            None => (None, first),
        };
        let found = variants.iter().position(|v| *v.name == *name);
        let Some(index) = found else {
            self.scan.pos = start;
            return self.scan.expected("a variant of the declared type");
        };
        let variant = &variants[index];
        if variant.unwritable {
            return self
                .scan
                .fail_from(start, format!("the variant `{name}` is a keyword"));
        }
        let written = match place.attribute {
            true => &variant.attribute_type,
            false => &variant.nested_type,
        };
        if written.as_deref() != type_name {
            let written = written.as_ref().map(|name| format!("{name}."));
            return self.scan.fail_from(
                start,
                format!(
                    "a data document writes this variant as `{}{name}`",
                    written.unwrap_or_default()
                ),
            );
        }
        let depth = place.depth + u32::from(type_name.is_some());
        self.scan.enter(depth)?;
        if variant.params.is_some() {
            if !self.scan.opens_args(place.parens) {
                return self.scan.expected("the `(` of the payload");
            }
            self.scan.enter(depth + 1)?;
        }
        Ok(Chosen {
            index,
            variant,
            bare: type_name.is_none(),
            depth: depth + 2,
        })
    }

    /// Reads the payload of `chosen` with `read`, and then what `read` left.
    pub(super) fn payload<T>(
        &mut self,
        place: Place<'de>,
        chosen: &Chosen<'de>,
        params: &'de [Field],
        read: impl FnOnce(&mut Fields<'_, 'de>) -> Read<T>,
    ) -> Read<T> {
        grow(|| {
            let mut fields = Fields::new(self, params, Frame::Parens, chosen.depth);
            let result = read(&mut fields);
            fields.finish()?;
            let (given, start) = (fields.given, fields.start);
            let removal = place.attribute && chosen.bare && given == 1;
            if removal && *chosen.variant.name == *Builtin::Remove.name() {
                return self.scan.fail_from(
                    start,
                    "a data document gives `remove` more than one argument here, because the language reads `remove` with one as a removal",
                );
            }
            result
        })
    }

    pub(super) fn structure<T>(
        &mut self,
        place: Place<'de>,
        fields: &'de [Field],
        read: impl FnOnce(&mut Fields<'_, 'de>) -> Read<T>,
    ) -> Read<T> {
        grow(|| {
            let frame = match place.document {
                true => Frame::Document,
                false => {
                    self.scan.expect(b'{')?;
                    Frame::Braces
                }
            };
            let mut fields = Fields::new(self, fields, frame, place.depth + 1);
            let result = read(&mut fields);
            fields.finish()?;
            result
        })
    }

    pub(super) fn map<T>(
        &mut self,
        place: Place<'de>,
        keys: Option<usize>,
        value: usize,
        read: impl FnOnce(&mut Entries<'_, 'de>) -> Read<T>,
    ) -> Read<T> {
        grow(|| {
            let start = self.scan.pos;
            self.scan.expect(b'{')?;
            let nodes = self.nodes;
            let mut entries = Entries {
                reader: self,
                keys: keys.map(|keys| &nodes[keys]),
                place: Place::new(&nodes[value], place.depth + 1),
                last: None,
                len: 0,
                ended: false,
                unread: false,
            };
            let result = read(&mut entries);
            let len = entries.finish()?;
            self.length(place.node, len, start)?;
            result
        })
    }

    pub(super) fn list<T>(
        &mut self,
        place: Place<'de>,
        item: usize,
        set: bool,
        read: impl FnOnce(&mut Elements<'_, 'de>) -> Read<T>,
    ) -> Read<T> {
        grow(|| {
            let start = self.scan.pos;
            self.scan.expect(b'[')?;
            let mut elements = Elements {
                place: Place::new(&self.nodes[item], place.depth + 1),
                reader: self,
                set,
                last: None,
                len: 0,
                ended: false,
            };
            let result = read(&mut elements);
            let len = elements.finish()?;
            self.length(place.node, len, start)?;
            result
        })
    }

    /// Reads the element at `place` and returns where it stands in the order of
    /// its set. The type of the application reads the element again.
    fn set_order(&mut self, place: Place<'de>) -> Read<Order<'de>> {
        Ok(match &place.node.kind {
            Kind::Bool => Order::Number(i64::from(self.scan.boolean()?)),
            Kind::Int => Order::Number(self.int(place)?),
            Kind::Sum(variants) => Order::Variant(self.variant(place, variants)?.index),
            _ => Order::Text(self.scan.quoted_key()?),
        })
    }

    /// Gives what stands for an omitted field to `seed`. A type that does not
    /// take it is an error of the text from `start`.
    fn omitted<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
        field: &'de Field,
        start: usize,
    ) -> Read<S::Value> {
        let span = Span {
            start,
            end: self.scan.pos,
        };
        let result = match &field.omitted {
            Omitted::Default(text, _) => {
                let mut reader = Reader {
                    nodes: self.nodes,
                    edition: self.edition,
                    scan: Scanner::new(text, self.edition),
                    in_default: true,
                    scratch: Scratch::default(),
                };
                reader.seed(seed, Place::of_default(&self.nodes[field.node]))
            }
            _ => seed.deserialize(&Value::None).map_err(de::Error::custom),
        };
        result.map_err(|e| DataError::at(span, e.message().to_owned()))
    }
}

/// A variant that a document names, before its payload is read.
pub(super) struct Chosen<'de> {
    index: usize,
    pub(super) variant: &'de Variant,
    /// Whether the document writes the variant without the name of its type.
    bare: bool,
    /// The nesting of the payload values.
    depth: u32,
}

/// Where a map key or a set element stands in the canonical order.
#[derive(PartialEq, PartialOrd)]
enum Order<'de> {
    Number(i64),
    Text(Cow<'de, str>),
    Variant(usize),
}

/// The deserializer of one value.
struct Data<'r, 'de> {
    reader: &'r mut Reader<'de>,
    place: Place<'de>,
}

impl<'de> Data<'_, 'de> {
    /// Reads the value when it is a byte literal, and nothing otherwise.
    fn byte_value(&mut self) -> Read<Option<Vec<u8>>> {
        let start = self.reader.scan.pos;
        if !matches!(self.place.node.kind, Kind::Bytes) {
            return Ok(None);
        }
        if self.reader.is_none(self.place)? {
            self.reader.scan.pos = start;
            return Ok(None);
        }
        self.reader.scan.byte_literal().map(Some)
    }
}

impl<'de> Deserializer<'de> for Data<'_, 'de> {
    type Error = DataError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Read<V::Value> {
        let Self { reader, place } = self;
        if reader.is_none(place)? {
            return visitor.visit_unit();
        }
        match &place.node.kind {
            Kind::Bool => visitor.visit_bool(reader.scan.boolean()?),
            Kind::Int => visitor.visit_i64(reader.int(place)?),
            Kind::Float => visitor.visit_f64(reader.float(place)?),
            Kind::Str => match reader.string(place.node)? {
                Text::Plain(text) => visitor.visit_borrowed_str(text),
                Text::Decoded => visitor.visit_str(&reader.scan.scratch),
            },
            Kind::Bytes => visitor.visit_bytes(&reader.scan.byte_literal()?),
            Kind::List(item) => reader.list(place, *item, false, |items| visitor.visit_seq(items)),
            Kind::Set(item) => reader.list(place, *item, true, |items| visitor.visit_seq(items)),
            Kind::Map(keys, value) => {
                reader.map(place, *keys, *value, |entries| visitor.visit_map(entries))
            }
            Kind::Struct(fields) => {
                reader.structure(place, fields, |fields| visitor.visit_map(fields))
            }
            Kind::Sum(variants) => {
                let chosen = reader.variant(place, variants)?;
                let name = &*chosen.variant.name;
                match &chosen.variant.params {
                    None => visitor.visit_borrowed_str(name),
                    Some(params) => reader.payload(place, &chosen, params, |payload| {
                        visitor.visit_map(Tagged {
                            name: Some(name),
                            payload,
                        })
                    }),
                }
            }
        }
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(mut self, visitor: V) -> Read<V::Value> {
        match self.byte_value()? {
            Some(bytes) => visitor.visit_byte_buf(bytes),
            None => self.deserialize_any(visitor),
        }
    }

    fn deserialize_seq<V: Visitor<'de>>(mut self, visitor: V) -> Read<V::Value> {
        match self.byte_value()? {
            Some(bytes) => visitor.visit_seq(SeqDeserializer::new(bytes.into_iter())),
            None => self.deserialize_any(visitor),
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(mut self, len: usize, visitor: V) -> Read<V::Value> {
        match self.byte_value()? {
            Some(bytes) if bytes.len() != len => {
                Err(de::Error::invalid_length(bytes.len(), &visitor))
            }
            Some(bytes) => visitor.visit_seq(SeqDeserializer::new(bytes.into_iter())),
            None => self.deserialize_any(visitor),
        }
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        len: usize,
        visitor: V,
    ) -> Read<V::Value> {
        self.deserialize_tuple(len, visitor)
    }

    fn deserialize_str<V: Visitor<'de>>(mut self, visitor: V) -> Read<V::Value> {
        match self.byte_value()? {
            Some(_) => Err(de::Error::custom("expected a string, found bytes")),
            None => self.deserialize_any(visitor),
        }
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Read<V::Value> {
        self.deserialize_str(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Read<V::Value> {
        let Self { reader, place } = self;
        match reader.is_none(place)? {
            true => visitor.visit_none(),
            false => visitor.visit_some(Data {
                reader,
                place: place.inner(),
            }),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Read<V::Value> {
        let Self { reader, place } = self;
        let lenient = place.entry && name == LENIENT && !reader.in_default;
        let place = place.inner();
        match lenient {
            true => visitor.visit_seq(Kept {
                reader,
                place,
                read: false,
                refused: None,
            }),
            false => visitor.visit_newtype_struct(Data { reader, place }),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Read<V::Value> {
        let Self { reader, place } = self;
        let unfit = |what| {
            Err(de::Error::custom(format!(
                "expected a variant, found {what}"
            )))
        };
        if reader.is_none(place)? {
            return unfit("`none`");
        }
        match &place.node.kind {
            Kind::Sum(variants) => {
                let chosen = reader.variant(place, variants)?;
                let name = &*chosen.variant.name;
                match &chosen.variant.params {
                    None => visitor.visit_enum(name.into_deserializer()),
                    Some(params) => reader.payload(place, &chosen, params, |payload| {
                        visitor.visit_enum(Tagged {
                            name: Some(name),
                            payload,
                        })
                    }),
                }
            }
            Kind::Str => match reader.string(place.node)? {
                Text::Plain(text) => visitor.visit_enum(text.into_deserializer()),
                Text::Decoded => {
                    visitor.visit_enum(reader.scan.scratch.as_str().into_deserializer())
                }
            },
            Kind::Map(keys, value) => {
                if !reader.scan.has_one_entry(place.depth)? {
                    return unfit("a map");
                }
                reader.map(place, *keys, *value, |entries| {
                    visitor.visit_enum(Single(entries))
                })
            }
            Kind::Bool => unfit("a boolean"),
            Kind::Int => unfit("an integer"),
            Kind::Float => unfit("a float"),
            Kind::Bytes => unfit("bytes"),
            Kind::List(_) | Kind::Set(_) => unfit("a list"),
            Kind::Struct(_) => unfit("a map"),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char
        bytes unit unit_struct map struct
        identifier ignored_any
    }
}

/// The fields of a struct or the payload fields of a variant, as a map in
/// declaration order. Fields that the document omits have their place in it.
pub(super) struct Fields<'r, 'de> {
    pub(super) reader: &'r mut Reader<'de>,
    fields: &'de [Field],
    frame: Frame,
    /// The nesting of the values.
    depth: u32,
    start: usize,
    /// The index of the next field to return.
    next: usize,
    /// The index of the next field that the document gives, once its name is
    /// read.
    found: Option<usize>,
    /// How many fields the document gives, up to `found`.
    given: usize,
    ended: bool,
    pub(super) unread: Option<Pending<'de>>,
}

/// A field whose name was returned, but not its value.
#[derive(Clone, Copy)]
pub(super) enum Pending<'de> {
    Given(&'de Field),
    Omitted(&'de Field),
}

impl<'r, 'de> Fields<'r, 'de> {
    fn new(reader: &'r mut Reader<'de>, fields: &'de [Field], frame: Frame, depth: u32) -> Self {
        Self {
            start: reader.scan.pos,
            reader,
            fields,
            frame,
            depth,
            next: 0,
            found: None,
            given: 0,
            ended: false,
            unread: None,
        }
    }

    /// Moves to the value of the next visible field and returns its key.
    pub(super) fn advance(&mut self) -> Read<Option<&'de str>> {
        self.reader.ok()?;
        if let Some(Pending::Given(field)) = self.unread.take() {
            self.value(field, |reader, place| reader.check(place))?;
        }
        loop {
            if self.found.is_none() && !self.ended {
                self.find()?;
            }
            let Some(field) = self.fields.get(self.next) else {
                return Ok(None);
            };
            let given = self.found == Some(self.next);
            self.next += 1;
            if given {
                self.found = None;
                self.reader.scan.equals(self.frame == Frame::Parens)?;
                self.unread = Some(Pending::Given(field));
                return Ok(field.key.as_deref());
            }
            let Some(key) = field.key.as_deref() else {
                continue;
            };
            if matches!(field.omitted, Omitted::Required) {
                let next = self.found.map(|index| &self.fields[index].name);
                let message = match next {
                    Some(next) => format!("`{}` is missing before `{next}`", field.name),
                    None => format!("`{}` has no value", field.name),
                };
                return self.reader.scan.fail_from(self.start, message);
            }
            self.unread = Some(Pending::Omitted(field));
            return Ok(Some(key));
        }
    }

    /// Reads the name of the next field that the document gives.
    fn find(&mut self) -> Read<()> {
        let scan = &mut self.reader.scan;
        if !scan.more(self.frame, self.given == 0)? {
            self.ended = true;
            return Ok(());
        }
        self.given += 1;
        let start = scan.pos;
        let expected = self.fields.get(self.next).and_then(|f| f.written.as_ref());
        if expected.is_some_and(|name| scan.eat_key(name)) {
            self.found = Some(self.next);
        } else {
            let key = scan.key(self.frame != Frame::Parens)?;
            let is_key = |field: &Field| {
                #[cfg(test)]
                crate::work::count();
                field.written.as_deref() == Some(key)
            };
            let (before, after) = self.fields.split_at(self.next);
            let Some(index) = after.iter().position(is_key) else {
                let message = match before.iter().any(is_key) {
                    true => {
                        format!("`{key}` is given twice, or after a field that is declared later")
                    }
                    false => format!("there is no field `{key}` here"),
                };
                return scan.fail_from(start, message);
            };
            self.found = Some(self.next + index);
        }
        match self.found.is_some_and(|i| self.fields[i].key.is_none()) {
            true => scan.fail_from(start, "a data document cannot assign a hidden field"),
            false => Ok(()),
        }
    }

    /// Reads the value of a given field with `read`, and the `exact(...)`
    /// around it.
    pub(super) fn value<T>(
        &mut self,
        field: &'de Field,
        read: impl FnOnce(&mut Reader<'de>, Place<'de>) -> Read<T>,
    ) -> Read<T> {
        let reader = &mut *self.reader;
        let mut place = Place::new(&reader.nodes[field.node], self.depth);
        place.parens = self.frame == Frame::Parens;
        place.attribute = self.frame == Frame::Document;
        if !field.exact {
            return read(reader, place);
        }
        let start = reader.scan.pos;
        if reader.scan.word() != Some("exact") || !reader.scan.opens_args(false) {
            reader.scan.pos = start;
            return reader.scan.expected("`exact(...)` around the value");
        }
        reader.scan.spaces(true);
        place.parens = true;
        place.depth += 2;
        let value = read(reader, place);
        reader.ok()?;
        match reader.scan.more(Frame::Parens, false)? {
            true => reader.scan.expected("the `)` of `exact`"),
            false => value,
        }
    }

    /// Checks the fields that are left.
    fn finish(&mut self) -> Read<()> {
        while self.advance()?.is_some() {}
        Ok(())
    }

    fn next_value<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Read<S::Value> {
        match self.unread.take() {
            Some(Pending::Given(field)) => {
                self.value(field, |reader, place| reader.seed(seed, place))
            }
            Some(Pending::Omitted(field)) => self.reader.omitted(seed, field, self.start),
            None => Err(value_before_key()),
        }
    }
}

#[cold]
fn repeated(failed: &DataError) -> DataError {
    failed.clone()
}

#[cold]
fn value_before_key() -> DataError {
    de::Error::custom("a map value was read before its key")
}

impl<'de> MapAccess<'de> for Fields<'_, 'de> {
    type Error = DataError;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Read<Option<K::Value>> {
        match self.advance()? {
            Some(key) => seed.deserialize(key.into_deserializer()).map(Some),
            None => Ok(None),
        }
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Read<S::Value> {
        self.next_value(seed)
    }
}

/// The values of the fields alone, as a sequence.
impl<'de> SeqAccess<'de> for Fields<'_, 'de> {
    type Error = DataError;

    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Read<Option<S::Value>> {
        match self.advance()? {
            Some(_) => self.next_value(seed).map(Some),
            None => Ok(None),
        }
    }
}

/// The entries of a map.
pub(super) struct Entries<'r, 'de> {
    pub(super) reader: &'r mut Reader<'de>,
    /// The type of the keys, for a map whose keys are variants.
    pub(super) keys: Option<&'de Node>,
    /// Where each value stands.
    pub(super) place: Place<'de>,
    /// The last key, after its index among the variants for such a map.
    last: Option<(usize, Cow<'de, str>)>,
    len: usize,
    ended: bool,
    /// Whether the value of the last key was not read yet.
    pub(super) unread: bool,
}

impl<'de> Entries<'_, 'de> {
    /// Moves to the value of the next entry and returns whether there is one.
    pub(super) fn advance(&mut self) -> Read<bool> {
        self.reader.ok()?;
        if std::mem::take(&mut self.unread) {
            self.reader.check(self.place)?;
        }
        if self.ended {
            return Ok(false);
        }
        let scan = &mut self.reader.scan;
        if !scan.more(Frame::Braces, self.len == 0)? {
            self.ended = true;
            return Ok(false);
        }
        self.len += 1;
        let start = scan.pos;
        let key = scan.quoted_key()?;
        let index = match self.keys.map(|node| &node.kind) {
            Some(Kind::Sum(variants)) => match variants.iter().position(|v| *v.name == *key) {
                Some(index) => index,
                None => return scan.fail_from(start, "the key is not a variant of its type"),
            },
            _ => 0,
        };
        let key = (index, key);
        match self.last.as_ref().map(|last| last.cmp(&key)) {
            None | Some(Ordering::Less) => {}
            Some(Ordering::Equal) => return scan.fail_from(start, "the key is given twice"),
            Some(Ordering::Greater) => {
                return scan.fail_from(start, "the keys of the map are not in order");
            }
        }
        self.last = Some(key);
        scan.equals(false)?;
        self.unread = true;
        Ok(true)
    }

    pub(super) fn key(&self) -> &str {
        self.last.as_ref().map_or("", |(_, key)| key)
    }

    /// Checks the entries that are left, and returns how many the map has.
    fn finish(&mut self) -> Read<usize> {
        while self.advance()? {}
        Ok(self.len)
    }

    fn next_value<S: DeserializeSeed<'de>>(&mut self, seed: S, entry: bool) -> Read<S::Value> {
        if !std::mem::take(&mut self.unread) {
            return Err(value_before_key());
        }
        self.reader.seed(
            seed,
            Place {
                entry,
                ..self.place
            },
        )
    }
}

impl<'de> MapAccess<'de> for Entries<'_, 'de> {
    type Error = DataError;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Read<Option<K::Value>> {
        match self.advance()? {
            true => seed.deserialize(self.key().into_deserializer()).map(Some),
            false => Ok(None),
        }
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Read<S::Value> {
        self.next_value(seed, true)
    }
}

/// The elements of a list or a set.
pub(super) struct Elements<'r, 'de> {
    pub(super) reader: &'r mut Reader<'de>,
    /// Where each element stands.
    pub(super) place: Place<'de>,
    set: bool,
    /// The last element of a set.
    last: Option<Order<'de>>,
    len: usize,
    ended: bool,
}

impl<'de> Elements<'_, 'de> {
    /// Moves to the next element and returns whether there is one.
    pub(super) fn advance(&mut self) -> Read<bool> {
        self.reader.ok()?;
        if self.ended {
            return Ok(false);
        }
        if !self.reader.scan.more(Frame::Brackets, self.len == 0)? {
            self.ended = true;
            return Ok(false);
        }
        self.len += 1;
        if self.set {
            let start = self.reader.scan.pos;
            let order = self.reader.set_order(self.place)?;
            if self.last.as_ref().is_some_and(|last| *last >= order) {
                return self.reader.scan.fail_from(
                    start,
                    "the elements of the set are not in order, or not distinct",
                );
            }
            self.last = Some(order);
            self.reader.scan.pos = start;
        }
        Ok(true)
    }

    /// Checks the elements that are left, and returns how many there are.
    fn finish(&mut self) -> Read<usize> {
        while self.advance()? {
            self.reader.check(self.place)?;
        }
        Ok(self.len)
    }
}

impl<'de> SeqAccess<'de> for Elements<'_, 'de> {
    type Error = DataError;

    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Read<Option<S::Value>> {
        match self.advance()? {
            true => self.reader.seed(seed, self.place).map(Some),
            false => Ok(None),
        }
    }
}

/// A variant with payload, as a map with one entry or as an enum.
struct Tagged<'r, 'a, 'de> {
    name: Option<&'de str>,
    payload: &'a mut Fields<'r, 'de>,
}

impl<'de> MapAccess<'de> for Tagged<'_, '_, 'de> {
    type Error = DataError;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Read<Option<K::Value>> {
        match self.name.take() {
            Some(name) => seed.deserialize(name.into_deserializer()).map(Some),
            None => Ok(None),
        }
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Read<S::Value> {
        seed.deserialize(Payload(self.payload))
    }
}

impl<'de> EnumAccess<'de> for Tagged<'_, '_, 'de> {
    type Error = DataError;
    type Variant = Self;

    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Read<(S::Value, Self)> {
        let name = self.name.unwrap_or_default();
        Ok((seed.deserialize(name.into_deserializer())?, self))
    }
}

impl<'de> VariantAccess<'de> for Tagged<'_, '_, 'de> {
    type Error = DataError;

    fn unit_variant(self) -> Read<()> {
        match self.payload.fields.is_empty() {
            true => Ok(()),
            false => Err(de::Error::custom(format!(
                "the variant `{}` has payload fields",
                self.name.unwrap_or_default()
            ))),
        }
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Read<S::Value> {
        seed.deserialize(Payload(self.payload))
    }

    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Read<V::Value> {
        visitor.visit_seq(self.payload)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Read<V::Value> {
        visitor.visit_map(self.payload)
    }
}

/// The deserializer of the payload fields of a variant.
struct Payload<'r, 'a, 'de>(&'a mut Fields<'r, 'de>);

impl<'de> Deserializer<'de> for Payload<'_, '_, 'de> {
    type Error = DataError;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Read<V::Value> {
        visitor.visit_map(self.0)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Read<V::Value> {
        visitor.visit_seq(self.0)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Read<V::Value> {
        visitor.visit_seq(self.0)
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct tuple_struct map
        struct enum identifier ignored_any
    }
}

/// A map with one entry, read as an enum.
struct Single<'r, 'a, 'de>(&'a mut Entries<'r, 'de>);

impl<'de> EnumAccess<'de> for Single<'_, '_, 'de> {
    type Error = DataError;
    type Variant = Self;

    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Read<(S::Value, Self)> {
        self.0.advance()?;
        Ok((seed.deserialize(self.0.key().into_deserializer())?, self))
    }
}

impl<'de> VariantAccess<'de> for Single<'_, '_, 'de> {
    type Error = DataError;

    fn unit_variant(self) -> Read<()> {
        self.0.next_value(PhantomData, false)
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Read<S::Value> {
        self.0.next_value(seed, false)
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Read<V::Value> {
        let len = Some(len);
        self.0.next_value(Variants { visitor, len }, false)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Read<V::Value> {
        let len = None;
        self.0.next_value(Variants { visitor, len }, false)
    }
}

/// Gives a value to the visitor of a tuple variant of `len` elements, or of a
/// struct variant.
struct Variants<V> {
    visitor: V,
    len: Option<usize>,
}

impl<'de, V: Visitor<'de>> DeserializeSeed<'de> for Variants<V> {
    type Value = V::Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<V::Value, D::Error> {
        match self.len {
            Some(len) => deserializer.deserialize_tuple(len, self.visitor),
            None => deserializer.deserialize_any(self.visitor),
        }
    }
}

/// A map value that a [`Lenient`](super::Lenient) keeps: a sequence with the
/// value, or without it and then with the reason for the refusal.
struct Kept<'r, 'de> {
    reader: &'r mut Reader<'de>,
    place: Place<'de>,
    /// Whether the value was asked for, which happens once.
    read: bool,
    refused: Option<String>,
}

impl<'de> SeqAccess<'de> for Kept<'_, 'de> {
    type Error = DataError;

    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Read<Option<S::Value>> {
        if let Some(refused) = self.refused.take() {
            return seed.deserialize(refused.into_deserializer()).map(Some);
        }
        if std::mem::replace(&mut self.read, true) {
            return Ok(None);
        }
        let start = self.reader.scan.pos;
        let error = match self.reader.seed(seed, self.place) {
            Ok(value) => return Ok(Some(value)),
            Err(error) => error,
        };
        let scan = &mut self.reader.scan;
        scan.failed = None;
        scan.pos = start;
        scan.skip_value(self.place.depth, false)?;
        let (line, column) = scan.line_column(error.span().start);
        let message = error.message();
        self.refused = Some(format!("line {line}, column {column}: {message}"));
        Ok(None)
    }
}

/// Takes every value and reads nothing of it, so that the reader checks it.
struct Unread;

impl<'de> Visitor<'de> for Unread {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("any value")
    }

    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }

    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }

    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }

    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }

    fn visit_bytes<E>(self, _: &[u8]) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<(), A::Error> {
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, _: A) -> Result<(), A::Error> {
        Ok(())
    }
}
