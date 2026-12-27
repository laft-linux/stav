//! The facts of a unit, in little memory.
//!
//! Most nodes of a file have no fact, and most of the others only have a
//! type, which a few types share among them. So each node holds the place of
//! its fact, and expressions that differ in nothing hold the same one.

use std::collections::BTreeMap;

use super::model::{ExprFact, Fact, Meaning};
use super::types::TypeId;
use crate::numbers::Numbers;

/// The facts of the nodes of one file, by node index.
#[derive(Debug, Clone)]
pub(crate) struct Facts {
    /// For each node, one more than the place of its fact in `list`, and
    /// zero for a node without one.
    places: Numbers,
    list: Vec<Fact>,
    /// The entry of `places` for the expressions of each type that mean what
    /// their syntax says and read nothing.
    plain: BTreeMap<TypeId, usize>,
    /// The entry of `plain` that was used last.
    last: Option<(TypeId, usize)>,
}

impl Facts {
    /// Returns the facts of `len` nodes, before any is known.
    pub(crate) fn new(len: usize) -> Self {
        Self {
            places: Numbers::zeros(len),
            list: Vec::new(),
            plain: BTreeMap::new(),
            last: None,
        }
    }

    /// Returns the fact of the node at `index`, or `None` for a node that has
    /// none.
    pub(crate) fn get(&self, index: usize) -> Option<&Fact> {
        if index >= self.places.len() {
            return None;
        }
        self.list.get(self.places.get(index).checked_sub(1)?)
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
            let place = self.plain_place(ty, fact);
            self.places.set(index, place);
            return;
        }
        let own = self.places.get(index).checked_sub(1);
        match own.and_then(|place| self.list.get_mut(place)) {
            Some(old) if plain_type(old).is_none() => *old = fact,
            _ => {
                self.list.push(fact);
                self.places.set(index, self.list.len());
            }
        }
    }

    /// Returns each fact with the index of its node, in the order of the
    /// nodes.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, &Fact)> {
        (0..self.places.len()).filter_map(|index| Some((index, self.get(index)?)))
    }

    fn plain_place(&mut self, ty: TypeId, fact: Fact) -> usize {
        if let Some((last, place)) = self.last
            && last == ty
        {
            return place;
        }
        let list = &mut self.list;
        let place = *self.plain.entry(ty).or_insert_with(|| {
            list.push(fact);
            list.len()
        });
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
