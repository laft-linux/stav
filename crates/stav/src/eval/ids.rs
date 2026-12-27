//! Short lists of the contributions of an attribute.

use std::ops::Deref;

/// A list of indexes of contributions.
///
/// Most attributes have one or two contributions, and a merge keeps a few
/// lists for each attribute. So a list holds two indexes itself, and allocates
/// for more only.
#[derive(Debug, Clone)]
pub(super) enum Ids {
    /// The number of the indexes, and the indexes.
    Few(u8, [u32; 2]),
    Many(Box<Spilled>),
}

/// More indexes than a list holds itself, behind one pointer, which keeps an
/// empty list as small as a short one.
#[derive(Debug, Clone)]
pub(super) struct Spilled(Vec<u32>);

impl Default for Ids {
    fn default() -> Self {
        Self::Few(0, [0; 2])
    }
}

impl Deref for Ids {
    type Target = [u32];

    fn deref(&self) -> &[u32] {
        match self {
            Self::Few(len, ids) => &ids[..usize::from(*len)],
            Self::Many(ids) => &ids.0,
        }
    }
}

impl Ids {
    pub(super) fn push(&mut self, id: u32) {
        match self {
            Self::Few(len, ids) if usize::from(*len) < ids.len() => {
                ids[usize::from(*len)] = id;
                *len += 1;
            }
            Self::Few(_, ids) => {
                let mut all = Vec::with_capacity(8);
                all.extend(*ids);
                all.push(id);
                *self = Self::Many(Box::new(Spilled(all)));
            }
            Self::Many(ids) => ids.0.push(id),
        }
    }

    /// Keeps the indexes that `keep` accepts, in their order.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(u32) -> bool) {
        match self {
            Self::Few(..) => *self = self.iter().copied().filter(|&id| keep(id)).collect(),
            Self::Many(ids) => ids.0.retain(|&id| keep(id)),
        }
    }

    pub(super) fn sort_by_key<K: Ord>(&mut self, mut key: impl FnMut(u32) -> K) {
        match self {
            Self::Few(len, ids) => ids[..usize::from(*len)].sort_by_key(|&id| key(id)),
            Self::Many(ids) => ids.0.sort_by_key(|&id| key(id)),
        }
    }
}

impl Extend<u32> for Ids {
    fn extend<I: IntoIterator<Item = u32>>(&mut self, ids: I) {
        ids.into_iter().for_each(|id| self.push(id));
    }
}

impl FromIterator<u32> for Ids {
    fn from_iter<I: IntoIterator<Item = u32>>(ids: I) -> Self {
        let mut list = Self::default();
        list.extend(ids);
        list
    }
}

impl<'a> IntoIterator for &'a Ids {
    type Item = &'a u32;
    type IntoIter = std::slice::Iter<'a, u32>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
#[path = "ids_tests.rs"]
mod tests;
