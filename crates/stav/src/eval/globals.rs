//! The values of the top-level bindings that an evaluation has read.

use std::collections::BTreeMap;

use super::val::Val;
use crate::check::types::GlobalId;

/// The values of the top-level `let`s that are evaluated so far.
///
/// An evaluation of a root reads most of them, so it has a place for each. A
/// call of a prepared program reads a few of what may be thousands, and must
/// not cost more in a large program, so it keeps only those that it reads.
pub(crate) enum Globals {
    All(Vec<Option<Val>>),
    Read(BTreeMap<GlobalId, Val>),
}

impl Globals {
    /// Returns a place for each of `count` bindings.
    pub(crate) fn all(count: usize) -> Self {
        #[cfg(test)]
        (0..count).for_each(|_| crate::work::count());
        Self::All(vec![None; count])
    }

    #[inline]
    pub(crate) fn get(&self, g: GlobalId) -> Option<&Val> {
        match self {
            Self::All(values) => values.get(g.index())?.as_ref(),
            Self::Read(values) => values.get(&g),
        }
    }

    pub(crate) fn set(&mut self, g: GlobalId, value: Val) {
        match self {
            Self::All(values) => {
                if let Some(place) = values.get_mut(g.index()) {
                    *place = Some(value);
                }
            }
            Self::Read(values) => {
                values.insert(g, value);
            }
        }
    }

    /// Returns a copy of every value.
    pub(crate) fn copied(&self) -> BTreeMap<GlobalId, Val> {
        match self {
            Self::All(values) => {
                let ready = values.iter().enumerate();
                ready
                    .filter_map(|(index, value)| Some((GlobalId::new(index), value.clone()?)))
                    .collect()
            }
            Self::Read(values) => values.clone(),
        }
    }
}
