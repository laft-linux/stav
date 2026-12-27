//! Proof that a document gives a value, without an evaluation.
//!
//! The reader compares a document with the value that it was written from,
//! and bounds what an evaluation of the document would be charged. The bound
//! follows the rules that [`Limits`] documents for the literals of a
//! document. A change to what the evaluator charges for them belongs here
//! too. The tests evaluate documents under exactly the bound.

use super::read::{Elements, Entries, Fields, Pending, Place, Reader, open};
use super::scan::{Read, Text};
use super::schema::{Extent, Kind, Schema};
use crate::eval::{Limits, collection_bytes};
use crate::value::Value;

/// Returns limits that the evaluation of `text` to `value` fits, or `None`
/// when the reader does not read `value` from it.
pub(super) fn limits_for(schema: &Schema, text: &str, value: &Value) -> Option<Limits> {
    let (mut reader, root) = open(schema, text).ok()?;
    let mut added = Extent::default();
    compare(&mut reader, root, value, &mut added).ok()?;
    let Extent { parts, text, depth } = reader.extent().and(added);
    // The exact(...) of a root field and the root itself nest around a value.
    let depth = depth
        .saturating_add(root.node.added.depth)
        .saturating_add(4);

    // Every part is an element of a collection that its literal builds and of
    // one that the merge builds. It is one contribution, whose path has at most
    // `depth` steps, and one part of the output.
    let part = depth
        .saturating_mul(24)
        .saturating_add(2 * collection_bytes(1) + 768 + 256);
    // A key counts as text, as a string, in a path and in the output.
    let value_bytes = parts
        .saturating_add(1)
        .saturating_mul(part)
        .saturating_add(text.saturating_mul(4))
        .saturating_add(schema.patterns.bytes);

    // Each struct around a part may check it against its type again, with its
    // key, and the final value is checked once more.
    let checks = depth;
    let steps = parts
        .saturating_add(1)
        .saturating_mul(checks.saturating_mul(2).saturating_add(16));
    let texts = checks.saturating_mul(schema.rules).saturating_add(8);
    let steps = steps
        .saturating_add((text / 64).saturating_mul(texts))
        .saturating_add(schema.patterns.steps)
        .saturating_add(
            (text.saturating_mul(schema.width) / 16)
                .saturating_add(parts)
                .saturating_mul(texts),
        );
    Some(Limits {
        steps,
        value_bytes,
        string_bytes: text,
        collection_len: parts,
        depth: u32::try_from(depth).unwrap_or(u32::MAX),
    })
}

/// Reads the value at `place` and fails when it is not `value`. Counts in
/// `added` what the types of the values bring beside the text.
fn compare<'de>(
    reader: &mut Reader<'de>,
    place: Place<'de>,
    value: &Value,
    added: &mut Extent,
) -> Read<()> {
    let start = reader.scan.pos;
    let node = place.node;
    let same = match (&node.kind, value) {
        _ if reader.is_none(place)? => matches!(value, Value::None),
        (Kind::Bool, Value::Bool(value)) => reader.scan.boolean()? == *value,
        (Kind::Int, Value::Int(value)) => reader.int(place)? == *value,
        (Kind::Float, Value::Float(value)) => reader.float(place)? == *value,
        (Kind::Bytes, Value::Bytes(value)) => reader.scan.byte_literal()? == *value,
        (Kind::Str, Value::Str(value)) => match reader.string(node)? {
            Text::Plain(text) => text == value,
            Text::Decoded => reader.scan.scratch == *value,
        },
        (Kind::List(item), Value::List(values)) => {
            return reader.list(place, *item, false, |items| elements(items, values, added));
        }
        (Kind::Set(item), Value::Set(values)) => {
            return reader.list(place, *item, true, |items| elements(items, values, added));
        }
        (Kind::Map(keys, item), Value::Map(values)) => {
            return reader.map(place, *keys, *item, |map| entries(map, values, added));
        }
        (Kind::Struct(all), Value::Struct { fields: values, .. }) => {
            *added = added.and(node.added);
            return reader.structure(place, all, |all| fields(all, values, added));
        }
        (
            Kind::Sum(variants),
            Value::Variant {
                name,
                fields: values,
                ..
            },
        ) => {
            *added = added.and(node.added);
            let chosen = reader.variant(place, variants)?;
            let same = *chosen.variant.name == **name;
            match (&chosen.variant.params, values) {
                (Some(params), Some(values)) if same => {
                    return reader
                        .payload(place, &chosen, params, |all| fields(all, values, added));
                }
                (None, None) => same,
                _ => false,
            }
        }
        _ => false,
    };
    match same {
        true => Ok(()),
        false => differs(reader, start),
    }
}

#[cold]
fn differs<T>(reader: &mut Reader<'_>, start: usize) -> Read<T> {
    reader
        .scan
        .fail_from(start, "the document holds another value")
}

fn elements(items: &mut Elements<'_, '_>, values: &[Value], added: &mut Extent) -> Read<()> {
    let start = items.reader.scan.pos;
    for value in values {
        if !items.advance()? {
            return differs(items.reader, start);
        }
        compare(items.reader, items.place, value, added)?;
    }
    match items.advance()? {
        true => differs(items.reader, start),
        false => Ok(()),
    }
}

fn entries(map: &mut Entries<'_, '_>, values: &[(String, Value)], added: &mut Extent) -> Read<()> {
    let start = map.reader.scan.pos;
    for (key, value) in values {
        if !map.advance()? || map.key() != key {
            return differs(map.reader, start);
        }
        map.unread = false;
        if let Some(keys) = map.keys {
            *added = added.and(keys.added);
        }
        compare(map.reader, map.place, value, added)?;
    }
    match map.advance()? {
        true => differs(map.reader, start),
        false => Ok(()),
    }
}

fn fields(all: &mut Fields<'_, '_>, values: &[(String, Value)], added: &mut Extent) -> Read<()> {
    let start = all.reader.scan.pos;
    for (key, value) in values {
        let same = all.advance()? == Some(key);
        match all.unread.take() {
            Some(Pending::Given(field)) if same => {
                all.value(field, |reader, place| compare(reader, place, value, added))?;
            }
            _ => return differs(all.reader, start),
        }
    }
    match all.advance()? {
        Some(_) => differs(all.reader, start),
        None => Ok(()),
    }
}

#[cfg(test)]
#[path = "proof_tests.rs"]
mod tests;
