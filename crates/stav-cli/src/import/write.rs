//! Writing a document as a program with the inferred types.

use std::fmt::Write;

use stav::{MAX_SOURCE_LEN, string_literal};

use super::document::{Object, Value};
use super::infer::{Field, Schema, Type, is_name};

/// The number of characters in the widest line that the formatter writes for a
/// list or a map.
const MAX_WIDTH: usize = 100;

/// The program would be larger than a source file may be.
#[derive(Debug)]
pub(crate) struct TooLarge;

type Written = Result<(), TooLarge>;

/// Writes the program of `document`, which is ready to be formatted, and
/// returns it with a lower bound of its size after that.
///
/// # Errors
///
/// Stops as soon as the formatted program must be larger than a source file
/// may be.
pub(crate) fn write(document: &Object, schema: &Schema<'_>) -> Result<(String, usize), TooLarge> {
    let mut writer = Writer {
        schema,
        out: String::new(),
        margins: 0,
    };
    writer.declarations()?;
    writer.out.push('\n');
    writer.statements(document, 0, 0)?;
    let least = writer.out.len() + writer.margins;
    Ok((writer.out, least))
}

struct Writer<'a> {
    schema: &'a Schema<'a>,
    out: String,
    /// A lower bound of the spaces that the formatter adds to break lines
    /// that are too long. They can be most of a deeply nested program.
    margins: usize,
}

impl<'a> Writer<'a> {
    fn fits(&self) -> Written {
        match self.out.len() + self.margins > MAX_SOURCE_LEN {
            true => Err(TooLarge),
            false => Ok(()),
        }
    }

    fn declarations(&mut self) -> Written {
        for (index, structure) in self.schema.structs.iter().enumerate() {
            if index > 0 {
                self.out.push('\n');
            }
            let _ = write!(self.out, "struct {} {{", structure.name);
            for field in &structure.fields {
                let _ = write!(self.out, "\n{}: ", field.name);
                self.ty(&field.ty);
                if field.key != field.name {
                    let _ = write!(self.out, " as {}", string_literal(field.key));
                }
                if let Some(kind) = &field.block {
                    let _ = write!(self.out, " block {kind}");
                }
                self.fits()?;
            }
            if !structure.fields.is_empty() {
                self.out.push('\n');
            }
            self.out.push_str("}\n");
        }
        Ok(())
    }

    fn ty(&mut self, ty: &Type) {
        let (open, inner) = match ty {
            Type::Data => return self.out.push_str("Data"),
            Type::Str => return self.out.push_str("Str"),
            Type::Bool => return self.out.push_str("Bool"),
            Type::Int => return self.out.push_str("Int"),
            Type::Float => return self.out.push_str("Float"),
            Type::Struct(id) => return self.out.push_str(&self.schema.structs[*id].name),
            Type::Option(inner) => ("Option<", inner),
            Type::List(inner) => ("List<", inner),
            Type::Map(inner) => ("Map<Str, ", inner),
        };
        self.out.push_str(open);
        self.ty(inner);
        self.out.push('>');
    }

    /// Writes the statements of a body that is the struct `id`, each on its
    /// lines, with an empty line around the blocks of each field of the root.
    fn statements(&mut self, object: &Object, id: usize, level: usize) -> Written {
        let mut last = None;
        for (key, value) in object {
            let field = self.field(id, key);
            let block = is_block(field, value);
            if level == 0 && last.is_some_and(|last| last || block) {
                self.out.push('\n');
            }
            last = Some(block);
            match block {
                true => self.blocks(field, value, level)?,
                false => {
                    self.entry(&field.name, value, &field.ty, level)?;
                    self.out.push('\n');
                }
            }
        }
        Ok(())
    }

    fn field(&self, id: usize, key: &str) -> &'a Field<'a> {
        self.schema.structs[id]
            .field(key)
            .expect("a struct has a field for every key of its objects")
    }

    /// Writes the block of a struct, or one for each struct of a map.
    fn blocks(&mut self, field: &Field<'_>, value: &Value, level: usize) -> Written {
        let (Value::Object(object), ty) = (value, unwrapped(&field.ty)) else {
            unreachable!("only an object is written as a block");
        };
        if let Type::Struct(id) = ty {
            self.out.push_str(&field.name);
            return self.body(object, *id, level);
        }
        let (Some(kind), Type::Map(entry)) = (&field.block, ty) else {
            unreachable!("only a map of structs has a kind of block");
        };
        for (label, value) in object {
            let (Value::Object(object), Type::Struct(id)) = (value, &**entry) else {
                unreachable!("a map of structs holds only objects");
            };
            self.out.push_str(kind);
            self.out.push(' ');
            self.key(label);
            self.body(object, *id, level)?;
        }
        Ok(())
    }

    /// Writes the body of a block, on one line when it holds no other block.
    fn body(&mut self, object: &Object, id: usize, level: usize) -> Written {
        self.out.push(' ');
        let mut entries = object.iter();
        if entries.any(|(key, value)| is_block(self.field(id, key), value)) {
            self.out.push_str("{\n");
            self.statements(object, id, level + 1)?;
            self.out.push('}');
            self.margins += margins(object.len(), level);
        } else {
            self.object(object, &Type::Struct(id), level)?;
        }
        self.out.push('\n');
        self.fits()
    }

    fn entry(&mut self, name: &str, value: &Value, ty: &Type, level: usize) -> Written {
        self.out.push_str(name);
        self.out.push_str(" = ");
        self.literal(value, ty, level)
    }

    fn key(&mut self, key: &str) {
        match is_name(key) {
            true => self.out.push_str(key),
            false => self.out.push_str(&string_literal(key)),
        }
    }

    /// Writes a value of the type `ty` as an expression on one line.
    fn literal(&mut self, value: &Value, ty: &Type, level: usize) -> Written {
        let ty = unwrapped(ty);
        match value {
            Value::Null => self.out.push_str("none"),
            Value::Bool(true) => self.out.push_str("true"),
            Value::Bool(false) => self.out.push_str("false"),
            // Its digits without the sign are no literal.
            Value::Int(i64::MIN) => self.out.push_str("-9223372036854775807 - 1"),
            Value::Int(number) => {
                let _ = write!(self.out, "{number}");
            }
            Value::Float(number) => {
                let _ = write!(self.out, "{number:?}");
            }
            Value::Str(text) => self.out.push_str(&string_literal(text)),
            Value::List(items) => self.list(items, ty, level)?,
            Value::Object(object) => self.object(object, ty, level)?,
        }
        self.fits()
    }

    fn list(&mut self, items: &[Value], ty: &Type, level: usize) -> Written {
        let start = self.out.len();
        let ty = match ty {
            Type::List(ty) => ty,
            _ => &Type::Data,
        };
        self.out.push('[');
        for (index, item) in items.iter().enumerate() {
            if index > 0 {
                self.out.push_str(", ");
            }
            self.literal(item, ty, level + 1)?;
        }
        self.out.push(']');
        self.close(start, items.len(), level);
        Ok(())
    }

    fn object(&mut self, object: &Object, ty: &Type, level: usize) -> Written {
        if object.is_empty() {
            self.out.push_str("{}");
            return Ok(());
        }
        let start = self.out.len();
        self.out.push_str("{ ");
        for (index, (key, value)) in object.iter().enumerate() {
            if index > 0 {
                self.out.push_str(", ");
            }
            let ty = match ty {
                Type::Struct(id) => {
                    let field = self.field(*id, key);
                    self.entry(&field.name, value, &field.ty, level + 1)?;
                    continue;
                }
                Type::Map(ty) => ty,
                _ => &Type::Data,
            };
            self.key(key);
            self.out.push_str(" = ");
            self.literal(value, ty, level + 1)?;
        }
        self.out.push_str(" }");
        self.close(start, object.len(), level);
        Ok(())
    }

    /// Counts the margins of the `lines` that what starts at `start` is broken
    /// into, when it is too wide for one line.
    fn close(&mut self, start: usize, lines: usize, level: usize) {
        if self.out[start..].chars().nth(MAX_WIDTH).is_some() {
            self.margins += margins(lines, level);
        }
    }
}

/// Returns the spaces before `lines` inside something at `level`, less the
/// comma that each may lose.
fn margins(lines: usize, level: usize) -> usize {
    lines * (2 * level + 1)
}

/// Returns the type of the values of `ty` that are present.
fn unwrapped(ty: &Type) -> &Type {
    match ty {
        Type::Option(ty) => ty,
        ty => ty,
    }
}

/// Returns whether `value` is written as blocks in the body of the struct
/// that has `field`. An empty map has no entry that a block could give.
fn is_block(field: &Field<'_>, value: &Value) -> bool {
    match value {
        Value::Object(object) if field.block.is_some() => !object.is_empty(),
        Value::Object(_) => matches!(unwrapped(&field.ty), Type::Struct(_)),
        _ => false,
    }
}
