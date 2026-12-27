//! What values of each type can hold, for questions that every call asks.

use super::types::{Type, TypeId, Types};

/// How a value of a type can hold bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteContent {
    None,
    ThroughData,
    Explicit,
}

/// What lies anywhere inside each type of a checked program, by type.
///
/// It is found once, in time that grows with the size of the types, so that an
/// argument check and a call only look it up.
#[derive(Debug)]
pub(crate) struct Contents {
    bytes: Vec<ByteContent>,
    refined: Vec<bool>,
    instantiated: Vec<bool>,
}

impl Contents {
    /// Classifies the finalized types.
    pub(super) fn new(types: &Types) -> Self {
        // Mark explicit bytes first. Any type reached only on the second pass
        // requires a `Data` value to hold them.
        let users = Users::new(types, byte_parts);
        let mut bytes = vec![ByteContent::None; types.list.len()];
        for (seed, kind) in [
            (TypeId::BYTES, ByteContent::Explicit),
            (TypeId::DATA, ByteContent::ThroughData),
        ] {
            users.mark(&mut bytes, [seed], ByteContent::None, kind);
        }
        let users = Users::new(types, parts);
        let holding = |is_match: &dyn Fn(&Type) -> bool| {
            let mut found = vec![false; types.list.len()];
            let all = types.list.iter().enumerate();
            let seeds = all.filter(|(_, ty)| is_match(ty));
            users.mark(&mut found, seeds.map(|(i, _)| TypeId::new(i)), false, true);
            found
        };
        Self {
            bytes,
            refined: holding(&|ty| matches!(ty, Type::Refined(..))),
            instantiated: holding(&|ty| match ty {
                Type::Struct(id) => types.structure(*id).decl.is_some(),
                Type::Sum(id) => types.sum(*id).decl.is_some(),
                _ => false,
            }),
        }
    }

    /// Returns whether the type can store bytes, optionally through `Data`.
    pub(crate) fn may_hold_bytes(&self, ty: TypeId, include_data: bool) -> bool {
        match self.bytes.get(ty.index()) {
            Some(ByteContent::Explicit) => true,
            Some(ByteContent::ThroughData) => include_data,
            _ => false,
        }
    }

    /// Returns whether a refinement is anywhere inside `ty`.
    pub(crate) fn is_refined(&self, ty: TypeId) -> bool {
        self.refined.get(ty.index()).copied().unwrap_or(false)
    }

    /// Returns whether an instantiation of a generic type is anywhere inside
    /// `ty`.
    pub(crate) fn is_instantiated(&self, ty: TypeId) -> bool {
        self.instantiated.get(ty.index()).copied().unwrap_or(false)
    }
}

/// The types that each type is a part of.
struct Users {
    /// Where the users of a type start in `list`, by type, and the end.
    first: Vec<usize>,
    list: Vec<TypeId>,
}

impl Users {
    /// Turns around the relation that `parts` lists for a type.
    fn new(types: &Types, parts: impl Fn(&Types, &Type, &mut dyn FnMut(TypeId))) -> Self {
        let mut first = vec![0; types.list.len() + 1];
        for ty in &types.list {
            parts(types, ty, &mut |part| first[part.index()] += 1);
        }
        let mut end = 0;
        for count in &mut first {
            end += *count;
            *count = end;
        }
        let mut list = vec![TypeId::ERROR; end];
        for (index, ty) in types.list.iter().enumerate() {
            parts(types, ty, &mut |part| {
                let place = &mut first[part.index()];
                *place -= 1;
                list[*place] = TypeId::new(index);
            });
        }
        Self { first, list }
    }

    /// Changes the mark of each of `seeds`, and of every type that holds one,
    /// from `free` to `mark`. The users of a type are visited once, also in
    /// recursive types.
    fn mark<M: Copy + PartialEq>(
        &self,
        marks: &mut [M],
        seeds: impl IntoIterator<Item = TypeId>,
        free: M,
        mark: M,
    ) {
        let mut pending: Vec<TypeId> = seeds.into_iter().collect();
        for seed in &pending {
            marks[seed.index()] = mark;
        }
        while let Some(ty) = pending.pop() {
            for &user in &self.list[self.first[ty.index()]..self.first[ty.index() + 1]] {
                if marks[user.index()] == free {
                    marks[user.index()] = mark;
                    pending.push(user);
                }
            }
        }
    }
}

/// Calls `part` for every type that a value of `ty` has values of.
pub(crate) fn parts(types: &Types, ty: &Type, part: &mut dyn FnMut(TypeId)) {
    match ty {
        Type::List(item) | Type::Set(item) | Type::Option(item) | Type::Refined(item, _) => {
            part(*item);
        }
        Type::Map(key, value) => {
            part(*key);
            part(*value);
        }
        Type::Var(var) => {
            if let Some(binding) = types.vars[var.index()] {
                part(binding);
            }
        }
        Type::Struct(id) => {
            let fields = &types.structure(*id).fields;
            fields.iter().for_each(|field| part(field.ty));
        }
        Type::Sum(id) => {
            let variants = types.sum(*id).variants.iter();
            let fields = variants.flat_map(|variant| variant.fields.iter().flatten());
            fields.for_each(|field| part(field.ty));
        }
        _ => {}
    }
}

/// Calls `part` for the types in `ty` through which a value can hold bytes.
///
/// The classification of an argument resolves leading variables before it
/// peels refinements, and a variable that peeling exposes ends that walk.
fn byte_parts(types: &Types, ty: &Type, part: &mut dyn FnMut(TypeId)) {
    match ty {
        Type::Set(_) => {}
        Type::Refined(base, _) if matches!(types.get(*base), Type::Var(_)) => {}
        Type::Map(_, value) => part(*value),
        _ => parts(types, ty, part),
    }
}
