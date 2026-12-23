//! Comparing the value of a program with the document that it came from.

use std::collections::HashMap;

use stav::Value as Found;

use super::document::{Object, Value};
use super::infer::{Schema, Type};

/// Returns whether `found` holds all of the document and nothing else.
///
/// The one thing it may add is a `none` for a field that its object lacks and
/// that another object of the same place has.
pub(crate) fn agrees(document: &Object, found: &Found, schema: &Schema<'_>) -> bool {
    schema.object(document, found, &Type::Struct(0))
}

impl Schema<'_> {
    fn value(&self, value: &Value, found: &Found, ty: &Type) -> bool {
        let ty = match ty {
            Type::Option(ty) => ty,
            ty => ty,
        };
        match (value, found) {
            (Value::Null, Found::None) => true,
            (Value::Bool(value), Found::Bool(found)) => value == found,
            (Value::Str(value), Found::Str(found)) => **value == **found,
            (Value::Int(value), Found::Int(found)) => value == found,
            (Value::Int(value), _) => same_number(&Found::Int(*value), found),
            (Value::Float(value), _) => same_number(&Found::Float(*value), found),
            (Value::List(items), Found::List(found)) => {
                let ty = match ty {
                    Type::List(ty) => ty,
                    _ => &Type::Data,
                };
                items.len() == found.len()
                    && items
                        .iter()
                        .zip(found)
                        .all(|(item, found)| self.value(item, found, ty))
            }
            (Value::Object(object), _) => self.object(object, found, ty),
            _ => false,
        }
    }

    fn object(&self, object: &Object, found: &Found, ty: &Type) -> bool {
        let (Found::Map(entries)
        | Found::Struct {
            fields: entries, ..
        }) = found
        else {
            return false;
        };
        let values: HashMap<&str, &Value> =
            object.iter().map(|(key, value)| (&**key, value)).collect();
        let mut matched = 0;
        let agrees = entries.iter().all(|(key, found)| {
            let (ty, optional) = match ty {
                Type::Struct(id) => match self.structs[*id].field(key) {
                    Some(field) => (&field.ty, true),
                    None => return false,
                },
                Type::Map(ty) => (&**ty, false),
                _ => (&Type::Data, false),
            };
            match values.get(&**key) {
                Some(value) => {
                    matched += 1;
                    self.value(value, found, ty)
                }
                None => optional && *found == Found::None,
            }
        });
        agrees && matched == object.len()
    }
}

/// Returns whether two values are numbers with one canonical text.
fn same_number(value: &Found, found: &Found) -> bool {
    matches!(found, Found::Int(_) | Found::Float(_))
        && value.to_canonical_json() == found.to_canonical_json()
}

#[cfg(test)]
#[path = "agree_tests.rs"]
mod tests;
