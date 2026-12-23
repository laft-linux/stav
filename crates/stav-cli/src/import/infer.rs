//! Inferring the types and the names of a program from a document.
//!
//! Types belong to places. The root is a place, and so is each field of a
//! struct, while all values of a map share one place, and so do all elements
//! of a list. The type of a place follows from all values that the document
//! has there.

use std::collections::{HashMap, HashSet};

use stav::TokenKind;

use super::document::{Object, Value};

/// The largest number of characters of a name that is made from a key.
const MAX_NAME: usize = 64;

/// The built-in types that a program may declare anew, with a warning.
const SHADOWED_TYPES: [&str; 3] = ["Bytes", "FnName", "Result"];

/// The type of a place.
#[derive(Debug, PartialEq)]
pub(crate) enum Type {
    Data,
    Str,
    Bool,
    Int,
    Float,
    Option(Box<Type>),
    List(Box<Type>),
    /// A map from strings to values of the type.
    Map(Box<Type>),
    /// The struct with this index in [`Schema::structs`].
    Struct(usize),
}

/// The structs of a program, the root first and the others in the order in
/// which the document reaches them.
#[derive(Debug)]
pub(crate) struct Schema<'a> {
    pub(crate) structs: Vec<Struct<'a>>,
    /// The number of fields that all struct values of the program have
    /// together. It can be the square of the size of the document, whose
    /// objects lack most of them.
    pub(crate) parts: u64,
}

/// A struct that a place of the document gives.
#[derive(Debug)]
pub(crate) struct Struct<'a> {
    pub(crate) name: String,
    pub(crate) fields: Vec<Field<'a>>,
    /// The index of the field with each key.
    index: HashMap<&'a str, usize>,
}

impl<'a> Struct<'a> {
    /// Returns the field with the key `key`.
    pub(crate) fn field(&self, key: &str) -> Option<&Field<'a>> {
        self.index.get(key).map(|&index| &self.fields[index])
    }
}

/// A field of a [`Struct`].
#[derive(Debug)]
pub(crate) struct Field<'a> {
    pub(crate) key: &'a str,
    pub(crate) name: String,
    pub(crate) ty: Type,
    /// The name of the blocks that hold the entries of the field.
    pub(crate) block: Option<String>,
}

/// Infers the program of a document, whose root struct is named `root`.
pub(crate) fn infer<'a>(document: &'a Object, root: &str) -> Schema<'a> {
    let mut inference = Inference {
        structs: Vec::new(),
        parts: 0,
        names: Names::default(),
    };
    let name = inference.names.take(root.to_owned(), "");
    inference.structure(name, &[document]);
    Schema {
        structs: inference.structs,
        parts: inference.parts,
    }
}

/// Returns the kind of the token that `text` is, when it is a single word.
fn word(text: &str) -> Option<TokenKind> {
    let lexed = stav::lex(text);
    match lexed.tokens[..] {
        [token, _] if lexed.diagnostics.is_empty() => Some(token.kind),
        _ => None,
    }
}

/// Returns whether `text` can be written as a name.
pub(crate) fn is_name(text: &str) -> bool {
    matches!(word(text), Some(TokenKind::Ident | TokenKind::TypeIdent))
}

/// Returns whether `text` has the form of a name, which a keyword has too.
fn is_identifier(text: &str) -> bool {
    let mut bytes = text.bytes();
    let plain = bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_');
    is_name(text) || plain && word(text).is_some()
}

/// Returns whether a program can declare a struct named `text`.
pub(crate) fn is_struct_name(text: &str) -> bool {
    word(text) == Some(TokenKind::TypeIdent) && !stav::is_builtin_type_name(text)
}

/// Names that are taken.
#[derive(Default)]
struct Names {
    taken: HashSet<String>,
    /// The suffix to try next for each name that was wanted again. The ones
    /// below it are taken.
    next: HashMap<String, usize>,
}

impl Names {
    /// Takes `name`, or the first free one of `name` with `separator` and 2,
    /// 3 and so on.
    fn take(&mut self, name: String, separator: &str) -> String {
        if self.taken.insert(name.clone()) {
            return name;
        }
        let next = self.next.entry(name.clone()).or_insert(2);
        loop {
            let candidate = format!("{name}{separator}{next}");
            *next += 1;
            if self.taken.insert(candidate.clone()) {
                return candidate;
            }
        }
    }
}

/// Where a place is, for the name of its struct.
#[derive(Clone, Copy)]
struct At<'a> {
    /// The key of the nearest field.
    key: &'a str,
    /// Whether the place is inside a map or a list of that field.
    collected: bool,
}

struct Inference<'a> {
    structs: Vec<Struct<'a>>,
    parts: u64,
    names: Names,
}

impl<'a> Inference<'a> {
    /// Returns the type of the place that has `values`, and that is `missing`
    /// in an object that could have it.
    fn place(&mut self, values: &[&'a Value], missing: bool, at: At<'a>) -> Type {
        let present: Vec<&Value> = values
            .iter()
            .copied()
            .filter(|value| **value != Value::Null)
            .collect();
        let null = present.len() < values.len();
        let ty = match scalar(&present) {
            Some(ty) => ty,
            None => self.collection(&present, at),
        };
        match ty {
            Type::Data if !missing => Type::Data,
            ty if missing || null => Type::Option(Box::new(ty)),
            ty => ty,
        }
    }

    /// Returns the type of `values`, none of which is `null`, when they are
    /// not all scalars of one type.
    fn collection(&mut self, values: &[&'a Value], at: At<'a>) -> Type {
        let inside = At {
            collected: true,
            ..at
        };
        let lists = values.iter().map(|value| match value {
            Value::List(items) => Some(items),
            _ => None,
        });
        if let Some(lists) = lists.collect::<Option<Vec<_>>>() {
            let items: Vec<&Value> = lists.into_iter().flatten().collect();
            return Type::List(Box::new(self.place(&items, false, inside)));
        }
        let objects = values.iter().map(|value| match value {
            Value::Object(entries) => Some(entries),
            _ => None,
        });
        let Some(objects) = objects.collect::<Option<Vec<_>>>() else {
            return Type::Data;
        };
        if is_map(&objects) {
            let items: Vec<&Value> = values_of(&objects).collect();
            return Type::Map(Box::new(self.place(&items, false, inside)));
        }
        let name = struct_name(at);
        if stav::is_builtin_type_name(&name) || SHADOWED_TYPES.contains(&&*name) {
            self.names.taken.insert(name.clone());
        }
        let name = self.names.take(name, "");
        Type::Struct(self.structure(name, &objects))
    }

    /// Adds the struct `name`, whose fields are the union of the keys of
    /// `objects`, and returns its index.
    fn structure(&mut self, name: String, objects: &[&'a Object]) -> usize {
        let mut index = HashMap::new();
        let mut places: Vec<(&str, Vec<&Value>)> = Vec::new();
        for (key, value) in objects.iter().copied().flatten() {
            let at = *index.entry(&**key).or_insert(places.len());
            if at == places.len() {
                places.push((key, Vec::new()));
            }
            places[at].1.push(value);
        }
        self.parts += places.len() as u64 * objects.len() as u64;
        let id = self.structs.len();
        self.structs.push(Struct {
            name,
            fields: Vec::new(),
            index,
        });
        let (names, mut taken) = field_names(places.iter().map(|(key, _)| *key));
        let mut fields = Vec::with_capacity(places.len());
        for ((key, values), name) in places.into_iter().zip(names) {
            let at = At {
                key,
                collected: false,
            };
            let ty = self.place(&values, values.len() < objects.len(), at);
            fields.push(Field {
                key,
                name,
                ty,
                block: None,
            });
        }
        for field in &mut fields {
            let blocks = matches!(&field.ty, Type::Map(ty) if matches!(**ty, Type::Struct(_)));
            field.block = singular(&field.name)
                .filter(|kind| blocks && is_name(kind) && taken.insert((*kind).to_owned()))
                .map(str::to_owned);
        }
        self.structs[id].fields = fields;
        id
    }
}

/// Returns the type of `values`, none of which is `null`, when they are all
/// scalars of one type or when there are none.
fn scalar(values: &[&Value]) -> Option<Type> {
    let all = |accepts: fn(&Value) -> bool| values.iter().all(|value| accepts(value));
    let number = |value: &Value| match value {
        Value::Int(number) => is_float(*number),
        value => matches!(value, Value::Float(_)),
    };
    if values.is_empty() {
        Some(Type::Data)
    } else if all(|value| matches!(value, Value::Str(_))) {
        Some(Type::Str)
    } else if all(|value| matches!(value, Value::Bool(_))) {
        Some(Type::Bool)
    } else if all(|value| matches!(value, Value::Int(_))) {
        Some(Type::Int)
    } else if all(number) {
        Some(Type::Float)
    } else {
        None
    }
}

/// Returns whether `number` is the same number, written the same, as a
/// `Float`.
fn is_float(number: i64) -> bool {
    let float = stav::Value::Float(number as f64);
    float.to_canonical_json() == stav::Value::Int(number).to_canonical_json()
}

fn values_of<'a>(objects: &[&'a Object]) -> impl Iterator<Item = &'a Value> {
    objects.iter().copied().flatten().map(|(_, value)| value)
}

/// Returns whether the objects of one place are maps and no structs.
fn is_map(objects: &[&Object]) -> bool {
    if objects.iter().all(|entries| entries.is_empty()) || has_records(objects) {
        return true;
    }
    let mut keys = objects.iter().copied().flatten().map(|(key, _)| key);
    let present: Vec<&Value> = values_of(objects)
        .filter(|value| **value != Value::Null)
        .collect();
    !present.is_empty() && scalar(&present).is_some() && keys.any(|key| !is_identifier(key))
}

/// Returns whether the objects of one place hold only objects, under at least
/// two different keys, and a key that all of those have.
fn has_records(objects: &[&Object]) -> bool {
    let mut first: Option<&str> = None;
    let mut several = false;
    let mut records = 0;
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (key, value) in objects.iter().copied().flatten() {
        let Value::Object(record) = value else {
            return false;
        };
        several |= **first.get_or_insert(key) != **key;
        records += 1;
        for (key, _) in record {
            *counts.entry(key).or_default() += 1;
        }
    }
    several && counts.values().any(|&count| count == records)
}

/// Returns the name of the field for each of `keys`, which are different, and
/// all of these names. A key that is a name keeps it.
fn field_names<'a>(keys: impl Iterator<Item = &'a str>) -> (Vec<String>, HashSet<String>) {
    let keys: Vec<(&str, bool)> = keys.map(|key| (key, is_name(key))).collect();
    let mut names = Names::default();
    for (key, _) in keys.iter().filter(|(_, plain)| *plain) {
        names.taken.insert((*key).to_owned());
    }
    let fields = keys
        .into_iter()
        .map(|(key, plain)| match plain {
            true => key.to_owned(),
            false => names.take(stem(key), "_"),
        })
        .collect();
    (fields, names.taken)
}

/// Returns the name that a key gives which is no name itself.
fn stem(key: &str) -> String {
    let mut stem = String::new();
    let mut gap = false;
    for c in key.chars() {
        if !c.is_ascii_alphanumeric() && c != '_' {
            gap = true;
            continue;
        }
        if gap && !stem.is_empty() {
            stem.push('_');
        }
        gap = false;
        if c != '_' || !stem.is_empty() {
            stem.push(c.to_ascii_lowercase());
        }
        if stem.len() >= MAX_NAME {
            break;
        }
    }
    stem.truncate(MAX_NAME);
    stem.truncate(stem.trim_end_matches('_').len());
    if stem.starts_with(|c: char| c.is_ascii_digit()) {
        stem.insert_str(0, "field_");
    }
    match is_name(&stem) {
        true => stem,
        false => "field".to_owned(),
    }
}

/// Returns the name of the struct at a place before a suffix makes it unique.
fn struct_name(at: At<'_>) -> String {
    let mut name = String::new();
    for word in at.key.split(|c: char| !c.is_ascii_alphanumeric()) {
        let mut chars = word.chars();
        name.extend(chars.next().map(|c| c.to_ascii_uppercase()));
        name.extend(chars.take(MAX_NAME));
        if name.len() >= MAX_NAME {
            break;
        }
    }
    name.truncate(MAX_NAME);
    if at.collected
        && let Some(one) = singular(&name)
    {
        name.truncate(one.len());
    }
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        name.insert_str(0, "Item");
    }
    name
}

/// Returns `name` without a final `s` that follows another letter.
fn singular(name: &str) -> Option<&str> {
    name.strip_suffix('s')
        .filter(|one| one.ends_with(|c: char| c.is_ascii_alphabetic() && c != 's'))
}
