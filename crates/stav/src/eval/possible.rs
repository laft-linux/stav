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
/// A contribution under an unknown key lies under [`Seg::Any`]. It may add a
/// key to the map, which is then unknown as a whole, so the merge never asks
/// about an attribute inside that map.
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

    /// Returns the spot at `path`, and the highest priority of the
    /// contributions that set or delete the attribute at `path` or one that
    /// holds it.
    fn walk(&self, path: &[Seg]) -> (Option<&Spot>, Option<Prio>) {
        let mut spot = self.spots.first();
        let mut above = spot.and_then(|spot| spot.whole);
        for seg in path {
            let Some(outer) = spot else { break };
            if outer.anything {
                above = Some(Prio::Exact);
            }
            let child = outer.children.get(seg);
            spot = child.and_then(|&child| self.spots.get(child));
            above = above.max(spot.and_then(|spot| spot.whole));
        }
        (spot, above)
    }

    /// Returns what may change the attribute at `path`.
    pub(crate) fn reach(&self, path: &[Seg]) -> Reach {
        let (spot, above) = self.walk(path);
        Reach {
            above,
            mark: spot.and_then(|spot| spot.mark),
            below: spot.and_then(|spot| spot.below),
        }
    }

    /// Returns the keys that contributions inside the map at `path` lie
    /// under, with [`Seg::Any`] for an unknown one, or `None` when one of
    /// them may delete a key or set anything.
    pub(crate) fn keys(&self, path: &[Seg]) -> Option<Vec<&Seg>> {
        let Some(spot) = self.walk(path).0 else {
            return Some(Vec::new());
        };
        let deletes = |&child: &usize| self.spots.get(child).is_none_or(|child| child.absent);
        let unknown = spot.anything || spot.children.values().any(deletes);
        (!unknown).then(|| spot.children.keys().collect())
    }
}
