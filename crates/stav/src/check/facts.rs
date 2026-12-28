//! The facts of a unit, in little memory.
//!
//! Most nodes of a file have no fact, and most of the others only have a
//! type, which a few types share among them. So each node holds the place of
//! its fact, and expressions that differ in nothing hold the same one.

use std::collections::BTreeMap;

use super::model::{ExprFact, Fact, Meaning};
use super::types::TypeId;

/// The facts of the nodes of one file, by node index.
#[derive(Debug, Clone)]
pub(crate) struct Facts {
    /// For each node, one more than the place of its fact in `list`, and
    /// zero for a node without one.
    places: Vec<u32>,
    list: Pieces,
    /// The entry of `places` for the expressions of each type that mean what
    /// their syntax says and read nothing.
    plain: BTreeMap<TypeId, u32>,
    /// The entry of `plain` that was used last.
    last: Option<(TypeId, u32)>,
}

/// Facts in pieces of the same length. A list in one piece copies all of them
/// when it grows, and a large program has many.
#[derive(Debug, Clone, Default)]
struct Pieces(Vec<Vec<Fact>>);

/// How many facts a piece holds.
const PIECE: usize = 128;

impl Pieces {
    fn get(&self, index: usize) -> Option<&Fact> {
        self.0.get(index / PIECE)?.get(index % PIECE)
    }

    fn get_mut(&mut self, index: usize) -> Option<&mut Fact> {
        self.0.get_mut(index / PIECE)?.get_mut(index % PIECE)
    }

    /// Adds a fact, and returns how many there are then.
    fn push(&mut self, fact: Fact) -> u32 {
        let full = self.0.last().is_none_or(|last| last.len() == PIECE);
        if full {
            let room = if self.0.is_empty() { 4 } else { PIECE };
            self.0.push(Vec::with_capacity(room));
        }
        let before = (self.0.len() - 1) * PIECE;
        let Some(last) = self.0.last_mut() else {
            return 0;
        };
        last.push(fact);
        (before + last.len()) as u32
    }
}

impl Facts {
    /// Returns the facts of `len` nodes, before any is known.
    pub(crate) fn new(len: usize) -> Self {
        Self {
            places: vec![0; len],
            list: Pieces::default(),
            plain: BTreeMap::new(),
            last: None,
        }
    }

    /// Returns the fact of the node at `index`, or `None` for a node that has
    /// none.
    pub(crate) fn get(&self, index: usize) -> Option<&Fact> {
        let place = self.places.get(index)?.checked_sub(1)?;
        self.list.get(place as usize)
    }

    /// Returns the type of the expression at `index`, or `None` when the node
    /// has no fact of an expression.
    pub(crate) fn expr_type(&self, index: usize) -> Option<TypeId> {
        match self.get(index)? {
            Fact::Expr(expr) => Some(expr.ty),
            _ => None,
        }
    }

    /// Replaces the fact of the node at `index`. An `index` after the last node
    /// is ignored.
    pub(crate) fn set(&mut self, index: usize, fact: Fact) {
        if index >= self.places.len() {
            return;
        }
        if let Some(ty) = plain_type(&fact) {
            self.places[index] = self.plain_place(ty, fact);
            return;
        }
        let own = self.places[index].checked_sub(1);
        match own.and_then(|place| self.list.get_mut(place as usize)) {
            Some(old) if plain_type(old).is_none() => *old = fact,
            _ => {
                self.places[index] = self.list.push(fact);
            }
        }
    }

    /// Replaces the fact of the node at `index` by that of an expression of
    /// type `ty` that means what its syntax says and reads nothing.
    pub(crate) fn set_plain(&mut self, index: usize, ty: TypeId) {
        if let Some(place) = self.places.get_mut(index)
            && let Some((last, known)) = self.last
            && last == ty
        {
            *place = known;
            return;
        }
        let fact = ExprFact {
            ty,
            meaning: Meaning::Plain,
            reads: Box::default(),
        };
        self.set(index, Fact::Expr(fact));
    }

    /// Returns each fact with the index of its node, in the order of the
    /// nodes.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, &Fact)> {
        (0..self.places.len()).filter_map(|index| Some((index, self.get(index)?)))
    }

    fn plain_place(&mut self, ty: TypeId, fact: Fact) -> u32 {
        if let Some((last, place)) = self.last
            && last == ty
        {
            return place;
        }
        let list = &mut self.list;
        let place = *self.plain.entry(ty).or_insert_with(|| list.push(fact));
        self.last = Some((ty, place));
        place
    }
}

/// Returns the type of an expression whose fact holds nothing else.
fn plain_type(fact: &Fact) -> Option<TypeId> {
    match fact {
        Fact::Expr(ExprFact {
            ty,
            meaning: Meaning::Plain,
            reads,
        }) if reads.is_empty() => Some(*ty),
        _ => None,
    }
}

#[cfg(test)]
#[path = "facts_tests.rs"]
mod tests;
