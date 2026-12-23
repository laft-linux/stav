//! The contributions that an evaluation may or may not make.
//!
//! A validation cannot decide a statement that depends on an unknown value,
//! so it does not know whether the contributions of its bodies are made. The
//! merge keeps them here, apart from the ones that every evaluation makes,
//! and asks which of them may change what the others decide at a path.

use std::collections::BTreeMap;

use super::body::{Kind, Prio};
use super::merge::Seg;

/// What a contribution does where an evaluation makes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Possible {
    /// It marks the attribute as present, or selects a variant, and leaves
    /// what lies inside the attribute alone.
    Mark,
    /// It sets the attribute, or removes from it, and may set or replace
    /// anything inside it.
    Whole,
    /// It deletes the entry of a map.
    Absent,
    /// It stands for contributions of every kind and priority at every path
    /// under its own.
    Anything,
}

impl Possible {
    /// Returns what a contribution of the kind `kind` and the priority
    /// `prio` does.
    pub(crate) fn of(kind: &Kind, prio: Prio) -> Self {
        match kind {
            Kind::Possible(possible) => *possible,
            Kind::Present | Kind::Select(_) if prio < Prio::Exact => Possible::Mark,
            Kind::Absent => Possible::Absent,
            _ => Possible::Whole,
        }
    }
}

/// The highest priorities of the contributions that may change an attribute.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Reach {
    /// Of those that set or delete the attribute or one that holds it.
    pub(crate) above: Option<Prio>,
    /// Of those that only mark the attribute or select its variant.
    pub(crate) mark: Option<Prio>,
    /// Of those inside the attribute.
    pub(crate) below: Option<Prio>,
}

impl Reach {
    /// Returns the highest priority of all of them.
    pub(crate) fn top(self) -> Option<Prio> {
        self.above.max(self.mark).max(self.below)
    }
}

/// The possible contributions at one path.
#[derive(Debug, Clone, Default)]
struct Spot {
    children: BTreeMap<Seg, usize>,
    whole: Option<Prio>,
    mark: Option<Prio>,
    /// The highest priority of the contributions inside.
    below: Option<Prio>,
    absent: bool,
    anything: bool,
}

/// The possible contributions to the root, by their paths.
///
/// A contribution under an unknown key lies under [`Seg::Any`]. That key may
/// be any key of the map, so the contribution counts under each of them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Possibles {
    spots: Vec<Spot>,
}

impl Possibles {
    pub(crate) fn is_empty(&self) -> bool {
        self.spots.is_empty()
    }

    /// Adds a contribution at `path`.
    pub(crate) fn add(&mut self, path: &[Seg], prio: Prio, possible: Possible) {
        let prio = match possible {
            Possible::Anything => Prio::Exact,
            _ => prio,
        };
        if self.spots.is_empty() {
            self.spots.push(Spot::default());
        }
        let mut spot = 0;
        for seg in path {
            self.spots[spot].below = self.spots[spot].below.max(Some(prio));
            spot = match self.spots[spot].children.get(seg) {
                Some(&child) => child,
                None => {
                    let child = self.spots.len();
                    self.spots.push(Spot::default());
                    self.spots[spot].children.insert(seg.clone(), child);
                    child
                }
            };
        }
        let spot = &mut self.spots[spot];
        match possible {
            Possible::Mark => spot.mark = spot.mark.max(Some(prio)),
            Possible::Whole => spot.whole = spot.whole.max(Some(prio)),
            Possible::Absent => {
                spot.whole = spot.whole.max(Some(prio));
                spot.absent = true;
            }
            Possible::Anything => {
                spot.below = Some(prio);
                spot.anything = true;
            }
        }
    }

    /// Returns the spots whose contributions may lie at `path`, and the
    /// highest priority of the contributions that set or delete the attribute
    /// at `path` or one that holds it.
    fn walk(&self, path: &[Seg]) -> (Vec<&Spot>, Option<Prio>) {
        let whole = |spots: &[&Spot]| spots.iter().filter_map(|spot| spot.whole).max();
        let mut spots: Vec<&Spot> = self.spots.first().into_iter().collect();
        let mut above = whole(&spots);
        for seg in path {
            if spots.iter().any(|spot| spot.anything) {
                above = Some(Prio::Exact);
            }
            spots = spots
                .iter()
                .flat_map(|spot| [seg, &Seg::Any].map(|seg| spot.children.get(seg)))
                .filter_map(|child| self.spots.get(*child?))
                .collect();
            above = above.max(whole(&spots));
        }
        (spots, above)
    }

    /// Returns what may change the attribute at `path`.
    pub(crate) fn reach(&self, path: &[Seg]) -> Reach {
        let (spots, above) = self.walk(path);
        Reach {
            above,
            mark: spots.iter().filter_map(|spot| spot.mark).max(),
            below: spots.iter().filter_map(|spot| spot.below).max(),
        }
    }

    /// Returns the keys that contributions inside the map at `path` lie
    /// under, with [`Seg::Any`] for an unknown one, or `None` when one of
    /// them may delete a key or set anything.
    pub(crate) fn keys(&self, path: &[Seg]) -> Option<Vec<&Seg>> {
        let spots = self.walk(path).0;
        let deletes = |&child: &usize| self.spots.get(child).is_none_or(|child| child.absent);
        let unknown = |spot: &&Spot| spot.anything || spot.children.values().any(deletes);
        (!spots.iter().any(unknown))
            .then(|| spots.iter().flat_map(|spot| spot.children.keys()).collect())
    }

    /// Returns whether a contribution at `path`, an entry of a map, may
    /// delete it.
    pub(crate) fn deletes(&self, path: &[Seg]) -> bool {
        self.walk(path).0.iter().any(|spot| spot.absent)
    }
}
