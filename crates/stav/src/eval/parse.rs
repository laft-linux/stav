//! The `parseJson`, `parseToml` and `fromData` builtins.

use super::input::{Failure, Input};
use super::val::Val;
use super::{Eval, R};
use crate::check::builtins::Builtin;
use crate::check::types::{SumId, Type, TypeId, Types};
use crate::document::toml::read as read_toml;
use crate::document::{Data, Node, Unread};
use crate::span::{SourceSpan, Span};
use crate::value::{AttrPath, Value, drop_all};

/// The size of one value of a decoded document.
const NODE: u64 = size_of::<Value>() as u64;

/// The size of one key of a decoded object.
const KEY: u64 = size_of::<String>() as u64;

impl Eval<'_> {
    /// Decodes the document in the argument of `b` and converts it to
    /// `parsed`, giving `ok` with the value or `err` with the reason.
    pub(crate) fn parse(
        &mut self,
        b: Builtin,
        values: Vec<Val>,
        result: SumId,
        parsed: TypeId,
        at: SourceSpan,
    ) -> R<Val> {
        let Some(value) = values.into_iter().next() else {
            return Err(self.bug(at.file, at.span, "a parse has no argument"));
        };
        let Val::Str(text) = &value else {
            return Err(self.bug(at.file, at.span, "the argument of a parse is not a string"));
        };
        let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
        self.charge(len / 64 + 1, at)?;
        let decoded = match b {
            Builtin::ParseToml => {
                super::grow(|| toml_document(text, self.depth, self.value_budget()))
            }
            _ => super::grow(|| {
                json_document(text, self.depth, self.value_budget(), &self.c.types, parsed)
            }),
        };
        let (document, spent) = match decoded {
            Ok(decoded) => decoded,
            Err(DocError::Syntax(reason)) => return self.parse_err(result, reason, at),
            Err(DocError::NoType(NoType { path, reason })) => {
                return self.parse_err(result, misfit(&path, reason), at);
            }
            Err(DocError::TooDeep) => return Err(self.depth_stop(at)),
            Err(DocError::TooLarge) => return Err(self.size_limit(at)),
        };
        let mut kept = Kept::default();
        kept.push(document);
        self.allocate(spent.bytes, at)?;
        self.charge(spent.values, at)?;
        self.read(kept, result, parsed, at)
    }

    /// Converts the data in the argument to `parsed`, giving `ok` with the
    /// value or `err` with the reason.
    ///
    /// The data reads as the document it is written as, except that a path
    /// and a byte sequence keep their types.
    pub(crate) fn read_data(
        &mut self,
        values: Vec<Val>,
        result: SumId,
        parsed: TypeId,
        at: SourceSpan,
    ) -> R<Val> {
        let Some(value) = values.into_iter().next() else {
            return Err(self.bug(at.file, at.span, "a read of data has no argument"));
        };
        self.charge_copy(&value, at)?;
        let mut kept = Kept::default();
        kept.push(value.to_value(&self.c.types, &self.c.spec.import_roots));
        self.read(kept, result, parsed, at)
    }

    /// Converts the one value in `kept` to `parsed`, giving `ok` with the
    /// value or `err` with the reason.
    fn read(&mut self, mut kept: Kept, result: SumId, parsed: TypeId, at: SourceSpan) -> R<Val> {
        let document = &mut kept.0[0];
        let fits = self
            .conform(parsed, document, at)
            .map_err(Failure::Stopped)
            .and_then(|()| self.fits(parsed, document, at, Input::Document));
        if self.met_unknown_symbol() && !matches!(fits, Err(Failure::Stopped(_))) {
            return Ok(Val::Unknown);
        }
        let outcome = fits.and_then(|()| self.convert(parsed, document, at, 0, Input::Document));
        let converted = match outcome {
            Ok(converted) => converted,
            Err(Failure::Mismatch(reason)) => return self.parse_err(result, reason, at),
            Err(Failure::Stopped(stop)) => return Err(stop),
        };
        self.refine(parsed, &converted, at)?;
        self.new_variant(result, 0, Some(vec![converted]), at)
    }

    /// Gives `err(reason)` for a document that does not fit.
    fn parse_err(&mut self, result: SumId, reason: String, at: SourceSpan) -> R<Val> {
        self.text_variant(result, 1, reason, at)
    }

    /// Prepares a decoded document or data for `fits` and `convert`: a
    /// variant with payload is written as an object with one entry, the way
    /// JSON output writes it, and becomes a variant again.
    fn conform(&mut self, ty: TypeId, value: &mut Value, at: SourceSpan) -> R<()> {
        super::grow(|| {
            let types = &self.c.types;
            let expected = types.get(types.peel(ty)).clone();
            if expected != Type::Data {
                self.open(&expected, value, at)?;
            }
            match (expected, &mut *value) {
                (Type::Option(_), Value::None) => Ok(()),
                (Type::Option(inner), _) => self.conform(inner, value, at),
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "document integers round to the nearest Float"
                )]
                (Type::Float, Value::Int(i)) => {
                    *value = Value::Float(*i as f64);
                    Ok(())
                }
                (Type::Sum(s), _) => {
                    let Some([(name, payload)]) = entries(value).map(|e| e.as_mut_slice()) else {
                        return Ok(());
                    };
                    let name = name.clone();
                    let Some((_, variant)) = types.sum(s).variant(&name) else {
                        return Ok(());
                    };
                    let Some(fields) = &variant.fields else {
                        return Ok(());
                    };
                    let Some(entries) = entries(payload) else {
                        return Ok(());
                    };
                    for (key, item) in entries.iter_mut() {
                        if let Some(field) = fields.iter().find(|f| f.name == *key) {
                            self.conform(field.ty, item, at)?;
                        }
                    }
                    let fields = match std::mem::replace(payload, Value::None) {
                        Value::Map(entries)
                        | Value::Struct {
                            fields: entries, ..
                        } => entries,
                        _ => Vec::new(),
                    };
                    let ty = &types.sum(s).name;
                    self.hold(ty.len() as u64, at)?;
                    *value = Value::Variant {
                        ty: ty.to_string(),
                        name,
                        fields: Some(fields),
                    };
                    Ok(())
                }
                (Type::Struct(s), _) => {
                    let def = types.structure(s);
                    if let Some(entries) = entries(value) {
                        for (name, item) in entries.iter_mut() {
                            if let Some(field) =
                                def.fields.iter().find(|f| f.output_key() == Some(name))
                            {
                                self.conform(field.ty, item, at)?;
                            }
                        }
                    }
                    Ok(())
                }
                (Type::List(inner) | Type::Set(inner), Value::List(items) | Value::Set(items)) => {
                    for item in items {
                        self.conform(inner, item, at)?;
                    }
                    Ok(())
                }
                (Type::Map(_, inner), Value::Map(entries)) => {
                    for (_, item) in entries.iter_mut() {
                        self.conform(inner, item, at)?;
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        })
    }
}

impl Eval<'_> {
    /// Gives a value of data the form it has in a document, without its
    /// content: a set for a list is a list, a variant is its name or an
    /// object with one entry, and a symbol or a reference is a string.
    fn open(&mut self, expected: &Type, value: &mut Value, at: SourceSpan) -> R<()> {
        match value {
            Value::Set(items) if matches!(expected, Type::List(_)) => {
                *value = Value::List(std::mem::take(items));
            }
            Value::Symbol { text, .. } | Value::Ref(text) => {
                *value = Value::Str(std::mem::take(text));
            }
            Value::Variant { name, fields, .. } => {
                let name = std::mem::take(name);
                *value = match fields.take() {
                    None => Value::Str(name),
                    Some(fields) => {
                        self.hold(NODE + KEY, at)?;
                        Value::Map(vec![(name, Value::Map(fields))])
                    }
                };
            }
            _ => {}
        }
        Ok(())
    }
}

/// Why a document gives no value.
enum DocError {
    /// The text does not follow the syntax of the format.
    Syntax(String),
    /// The document holds a value that no Stav type has.
    NoType(NoType),
    /// The document nests deeper than the depth limit.
    TooDeep,
    /// The values of the document exceed the size limit.
    TooLarge,
}

/// A decoded value that no Stav type holds: where it is, and why.
struct NoType {
    path: Vec<String>,
    reason: String,
}

/// What reading a document built.
struct Spent {
    bytes: u64,
    values: u64,
}

/// The values of a document that is read or converted, which drop without
/// recursing through the stack whatever stops the work.
#[derive(Default)]
struct Kept(Vec<Value>);

impl Kept {
    fn push(&mut self, value: Value) {
        self.0.push(value);
    }

    fn into_inner(mut self) -> Vec<Value> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        drop_all(std::mem::take(&mut self.0));
    }
}

/// The entries of an object that is read, kept as [`Kept`] keeps values.
#[derive(Default)]
struct KeptEntries(Vec<(String, Value)>);

impl KeptEntries {
    fn push(&mut self, key: String, value: Value) {
        self.0.push((key, value));
    }

    fn into_inner(mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for KeptEntries {
    fn drop(&mut self) {
        drop_all(
            std::mem::take(&mut self.0)
                .into_iter()
                .map(|(_, value)| value),
        );
    }
}

fn no_type(path: &[String], reason: impl Into<String>) -> NoType {
    NoType {
        path: path.to_vec(),
        reason: reason.into(),
    }
}

fn misfit(path: &[String], reason: impl Into<String>) -> String {
    let reason = reason.into();
    if path.is_empty() {
        reason
    } else {
        format!("at `{}`, {reason}", AttrPath::new(path.iter().cloned()))
    }
}

/// A JSON document being read.
struct Json<'a> {
    text: &'a [u8],
    types: &'a Types,
    target: TypeId,
    /// The position of the next byte to read.
    at: usize,
    /// The path of the value being read.
    path: Vec<String>,
    /// What the values read so far built.
    spent: Spent,
    /// The bytes of values that may still be read.
    budget: u64,
    /// The depth limit in force.
    depth: u32,
}

/// Reads a JSON document into values, stopping at the depth and size
/// limits.
fn json_document(
    text: &str,
    depth: u32,
    budget: u64,
    types: &Types,
    target: TypeId,
) -> Result<(Value, Spent), DocError> {
    let mut json = Json {
        text: text.as_bytes(),
        types,
        target,
        at: 0,
        path: Vec::new(),
        spent: Spent {
            bytes: 0,
            values: 0,
        },
        budget,
        depth,
    };
    let value = json.document()?;
    Ok((value, json.spent))
}

impl Json<'_> {
    /// Reads a value, then the end of the text.
    fn document(&mut self) -> Result<Value, DocError> {
        self.ws();
        self.node(NODE)?;
        let mut top = Kept::default();
        top.push(self.value(1)?);
        self.ws();
        if self.at < self.text.len() {
            return Err(self.syntax("trailing characters"));
        }
        Ok(top.into_inner().remove(0))
    }

    /// Reads the value that starts at the position, which nests `depth`
    /// levels.
    fn value(&mut self, depth: u32) -> Result<Value, DocError> {
        if depth > self.depth {
            return Err(DocError::TooDeep);
        }
        self.spent.values += 1;
        super::grow(|| match self.peek() {
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => {
                let text = self.string()?;
                self.node(text.len() as u64)?;
                Ok(Value::Str(text))
            }
            Some(b't') => self.word("true", Value::Bool(true)),
            Some(b'f') => self.word("false", Value::Bool(false)),
            Some(b'n') => self.word("null", Value::None),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => Err(self.syntax("expected a value")),
        })
    }

    /// Reads an object, whose keys are sorted and of which a repeated key
    /// keeps its last value.
    fn object(&mut self, depth: u32) -> Result<Value, DocError> {
        self.at += 1;
        let mut entries = KeptEntries::default();
        self.ws();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Ok(Value::Map(entries.into_inner()));
        }
        loop {
            self.ws();
            if self.peek() != Some(b'"') {
                return Err(self.syntax("expected a string"));
            }
            let key = self.string()?;
            self.node(KEY.saturating_add(key.len() as u64))?;
            self.ws();
            if self.peek() != Some(b':') {
                return Err(self.syntax("expected `:`"));
            }
            self.at += 1;
            self.ws();
            self.path.push(key.clone());
            let item = self.value(depth + 1);
            self.path.pop();
            entries.push(key, item?);
            self.node(NODE)?;
            self.ws();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    return Ok(Value::Map(last_values(entries)));
                }
                _ => return Err(self.syntax("expected `,` or `}`")),
            }
        }
    }

    /// Reads an array.
    fn array(&mut self, depth: u32) -> Result<Value, DocError> {
        self.at += 1;
        let mut items = Kept::default();
        self.ws();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Ok(Value::List(items.into_inner()));
        }
        loop {
            self.ws();
            self.path.push(items.0.len().to_string());
            let item = self.value(depth + 1);
            self.path.pop();
            items.push(item?);
            self.node(NODE)?;
            self.ws();
            match self.peek() {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    return Ok(Value::List(items.into_inner()));
                }
                _ => return Err(self.syntax("expected `,` or `]`")),
            }
        }
    }

    /// Reads a string, of which the opening quote is the next byte.
    fn string(&mut self) -> Result<String, DocError> {
        self.at += 1;
        let mut out = String::new();
        let mut start = self.at;
        loop {
            match self.peek() {
                None => return Err(self.syntax("a string does not end")),
                Some(b'"') => {
                    self.push(&mut out, start);
                    self.at += 1;
                    return Ok(out);
                }
                Some(b'\\') => {
                    self.push(&mut out, start);
                    self.at += 1;
                    if self.peek() == Some(b'u') {
                        self.at += 1;
                        out.push(self.unicode()?);
                        start = self.at;
                        continue;
                    }
                    let c = match self.peek() {
                        Some(b'"') => '"',
                        Some(b'\\') => '\\',
                        Some(b'/') => '/',
                        Some(b'b') => '\u{8}',
                        Some(b'f') => '\u{c}',
                        Some(b'n') => '\n',
                        Some(b'r') => '\r',
                        Some(b't') => '\t',
                        _ => return Err(self.syntax("an escape is not valid")),
                    };
                    out.push(c);
                    self.at += 1;
                    start = self.at;
                }
                Some(0..=0x1f) => return Err(self.syntax("a string holds a control character")),
                Some(_) => self.at += 1,
            }
        }
    }

    /// Appends the bytes read since `start` to `out`.
    fn push(&self, out: &mut String, start: usize) {
        let text = std::str::from_utf8(&self.text[start..self.at])
            .expect("the document is UTF-8 and the cut is at an ASCII byte");
        out.push_str(text);
    }

    /// Reads the `\uXXXX` escape, or the pair of them, that writes one
    /// code point, with the position on the first digit.
    fn unicode(&mut self) -> Result<char, DocError> {
        let first = self.hex4()?;
        if !(0xd800..=0xdbff).contains(&first) {
            return char::from_u32(first).ok_or_else(|| self.lone_surrogate());
        }
        if !self.text[self.at..].starts_with(b"\\u") {
            return Err(self.lone_surrogate());
        }
        self.at += 2;
        let second = self.hex4()?;
        if !(0xdc00..=0xdfff).contains(&second) {
            return Err(self.lone_surrogate());
        }
        let code = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
        Ok(char::from_u32(code).expect("a surrogate pair is a code point"))
    }

    /// Gives the syntax error of a `\uXXXX` escape that is not a code
    /// point on its own.
    fn lone_surrogate(&self) -> DocError {
        self.syntax("a `\\u` escape is a lone surrogate")
    }

    /// Reads four hexadecimal digits.
    fn hex4(&mut self) -> Result<u32, DocError> {
        let mut code = 0u32;
        for _ in 0..4 {
            let digit = match self.peek() {
                Some(b'0'..=b'9') => self.text[self.at] - b'0',
                Some(b'a'..=b'f') => self.text[self.at] - b'a' + 10,
                Some(b'A'..=b'F') => self.text[self.at] - b'A' + 10,
                _ => return Err(self.syntax("a `\\u` escape is not four hexadecimal digits")),
            };
            code = code * 16 + u32::from(digit);
            self.at += 1;
        }
        Ok(code)
    }

    /// Reads `word`, which names a value.
    fn word(&mut self, word: &str, value: Value) -> Result<Value, DocError> {
        if !self.text[self.at..].starts_with(word.as_bytes()) {
            return Err(self.syntax("expected a value"));
        }
        self.at += word.len();
        Ok(value)
    }

    /// Reads a number, which is an `Int` when it is written without a
    /// fraction or an exponent.
    fn number(&mut self) -> Result<Value, DocError> {
        let start = self.at;
        if self.peek() == Some(b'-') {
            self.at += 1;
        }
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.syntax("a number is not valid")),
        }
        let mut integral = true;
        if self.peek() == Some(b'.') {
            integral = false;
            self.at += 1;
            if !self.digits() {
                return Err(self.syntax("a number is not valid"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            integral = false;
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !self.digits() {
                return Err(self.syntax("a number is not valid"));
            }
        }
        let text = std::str::from_utf8(&self.text[start..self.at]).expect("a number is ASCII");
        if integral {
            if let Ok(i) = text.parse::<i64>() {
                return Ok(Value::Int(i));
            }
            // Canonical JSON can write a Float larger than Int without an exponent.
            let expected = self.number_type();
            if expected == Some(TypeId::DATA)
                && let Ok(f) = text.parse::<f64>()
                && f.is_finite()
                && crate::render::json::ecmascript_number(f) == text
            {
                return Ok(Value::Float(f));
            }
            if expected != Some(TypeId::FLOAT) {
                return Err(DocError::NoType(no_type(
                    &self.path,
                    format!("the integer `{text}` is out of the range of `Int`"),
                )));
            }
        }
        let parsed = text.parse::<f64>();
        match parsed {
            Ok(f) if f.is_finite() => Ok(Value::Float(f)),
            _ => Err(DocError::NoType(no_type(
                &self.path,
                "the float is not finite",
            ))),
        }
    }

    /// Finds the expected number type when an integer token exceeds the Int range.
    fn number_type(&self) -> Option<TypeId> {
        let mut ty = self.target;
        let mut path = self.path.iter();
        loop {
            ty = self.types.peel(ty);
            if let Type::Option(inner) = self.types.get(ty) {
                ty = *inner;
                continue;
            }
            let Some(key) = path.next() else {
                return Some(ty);
            };
            ty = match self.types.get(ty) {
                Type::Data => return Some(ty),
                Type::List(t) | Type::Set(t) | Type::Map(_, t) => *t,
                Type::Struct(s) => {
                    self.types
                        .structure(*s)
                        .fields
                        .iter()
                        .find(|f| f.output_key() == Some(key))?
                        .ty
                }
                Type::Sum(s) => {
                    let (_, variant) = self.types.sum(*s).variant(key)?;
                    let field = path.next()?;
                    variant
                        .fields
                        .as_ref()?
                        .iter()
                        .find(|p| p.name == *field)?
                        .ty
                }
                _ => return None,
            };
        }
    }

    /// Reads the digits of a number, giving whether there was one.
    fn digits(&mut self) -> bool {
        let before = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at > before
    }

    /// Counts `bytes` of values, such as a list element or a string.
    fn node(&mut self, bytes: u64) -> Result<(), DocError> {
        let total = self.spent.bytes.saturating_add(bytes);
        if total > self.budget {
            return Err(DocError::TooLarge);
        }
        self.spent.bytes = total;
        Ok(())
    }

    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    /// Skips the whitespace of JSON.
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    /// Gives the syntax error at the position, whose column counts the
    /// characters of its line.
    fn syntax(&self, what: &str) -> DocError {
        let before = &self.text[..self.at.min(self.text.len())];
        let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
        let last = before
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |i| i + 1);
        let on_line = std::str::from_utf8(&before[last..]).expect("a line starts at a character");
        let column = on_line.chars().count() + 1;
        DocError::Syntax(format!("{what} at line {line} column {column}"))
    }
}

/// Sorts the entries of an object by key, keeping the last value of a key
/// that appears more than once.
fn last_values(entries: KeptEntries) -> Vec<(String, Value)> {
    let mut sorted = entries.into_inner();
    sorted.reverse();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::with_capacity(sorted.len());
    let mut dropped = Kept::default();
    let mut i = 0;
    while i < sorted.len() {
        let mut j = i + 1;
        while j < sorted.len() && sorted[j].0 == sorted[i].0 {
            dropped.push(std::mem::replace(&mut sorted[j].1, Value::None));
            j += 1;
        }
        out.push(std::mem::replace(
            &mut sorted[i],
            (String::new(), Value::None),
        ));
        i = j;
    }
    out
}

/// Reads a TOML document into values, or gives the reason why it has none.
fn toml_document(text: &str, depth: u32, budget: u64) -> Result<(Value, Spent), DocError> {
    let (root, bytes) = read_toml(text, budget).map_err(|unread| match unread {
        Unread::Refused(refused) => DocError::Syntax(placed(text, refused.span, &refused.message)),
        Unread::TooLarge => DocError::TooLarge,
    })?;
    let mut spent = Spent { bytes, values: 0 };
    let value = plain(root, &mut Vec::new(), &mut spent, depth)?;
    match spent.bytes > budget {
        true => Err(DocError::TooLarge),
        false => Ok((value, spent)),
    }
}

/// Converts a value of a document, counting what it builds, or names its
/// first date or time.
fn plain(
    node: Node,
    path: &mut Vec<String>,
    spent: &mut Spent,
    depth: u32,
) -> Result<Value, DocError> {
    if depth == 0 {
        return Err(DocError::TooDeep);
    }
    spent.values += 1;
    spent.bytes = spent.bytes.saturating_add(NODE);
    Ok(match node.data {
        Data::Bool(value) => Value::Bool(value),
        Data::Int(value) => Value::Int(value),
        Data::Float(value) => Value::Float(value),
        Data::Str(text) => Value::Str(text),
        Data::Time(text) => {
            return Err(DocError::NoType(no_type(
                path,
                format!("a datetime (`{text}`) has no Stav type"),
            )));
        }
        Data::List(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.into_iter().enumerate() {
                path.push(i.to_string());
                out.push(plain(item, path, spent, depth - 1)?);
                path.pop();
            }
            Value::List(out)
        }
        Data::Table(entries) => {
            let mut out = Vec::with_capacity(entries.len());
            for entry in entries {
                let key = entry.key.to_string();
                spent.bytes = spent.bytes.saturating_add(KEY + key.len() as u64);
                path.push(key.clone());
                out.push((key, plain(entry.node, path, spent, depth - 1)?));
                path.pop();
            }
            Value::Map(out)
        }
    })
}

/// Returns `message` after the line and the column of `span` in `text`. The
/// column counts the characters of the line.
fn placed(text: &str, span: Span, message: &str) -> String {
    let before = &text[..span.start];
    let line = before.matches('\n').count() + 1;
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    let column = before[start..].chars().count() + 1;
    format!("line {line}, column {column}: {message}")
}

type Entries = Vec<(String, Value)>;

/// The entries of a decoded map or struct.
fn entries(value: &mut Value) -> Option<&mut Entries> {
    match value {
        Value::Map(entries)
        | Value::Struct {
            fields: entries, ..
        } => Some(entries),
        _ => None,
    }
}
