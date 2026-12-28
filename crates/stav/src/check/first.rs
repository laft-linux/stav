//! Finding names that are written twice.

use std::borrow::Cow;
use std::collections::hash_map::{Entry, HashMap};

use crate::span::Span;

/// The place where each name of a list is written first.
#[derive(Default)]
pub(super) struct FirstSpans<'a> {
    /// The first names, which a list seldom has more of.
    few: Vec<(Cow<'a, str>, Span)>,
    others: HashMap<Cow<'a, str>, Span>,
}

impl<'a> FirstSpans<'a> {
    /// How many names are compared one after the other.
    const FEW: usize = 8;

    /// Returns the place of `name` when it was noted before, and notes `span`
    /// as its place otherwise.
    pub(super) fn note(&mut self, name: Cow<'a, str>, span: Span) -> Option<Span> {
        if let Some((_, first)) = self.few.iter().find(|(known, _)| *known == name) {
            return Some(*first);
        }
        if self.few.len() < Self::FEW {
            self.few.push((name, span));
            return None;
        }
        match self.others.entry(name) {
            Entry::Occupied(first) => Some(*first.get()),
            Entry::Vacant(place) => {
                place.insert(span);
                None
            }
        }
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.few.iter().any(|(known, _)| known == name) || self.others.contains_key(name)
    }
}
