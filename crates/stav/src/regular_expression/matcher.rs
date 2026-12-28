//! Matching an automaton against a whole string, in time that is linear in
//! the length of the string and that the host can end.
//!
//! The states that are live at a position are kept in order of priority, so
//! the first of them that ends the match gives the groups that a backtracking
//! search would find first.

use std::ops::Range;

use regex_automata::nfa::thompson::{NFA, State};
use regex_automata::util::primitives::StateID;

use super::automaton::Steps;
use crate::watch::Stopped;

/// The states that are visited before the next question whether to stop. It
/// comes after everything that the last state led to.
pub(super) const VISITS: usize = 4096;

/// The position of a group that took no part.
const NOWHERE: usize = usize::MAX;

/// The slots of the group for the whole pattern, which come first.
const WHOLE: usize = 2;

/// The memory of a match, which later matches use again.
#[derive(Debug, Default)]
pub(crate) struct Scratch {
    now: Live,
    next: Live,
    /// The round in which each state was last visited.
    seen: Vec<u64>,
    /// One round for each position of every match, so none comes twice.
    round: u64,
    stack: Vec<Job>,
    /// The positions of the groups on the way that is being followed.
    slots: Vec<usize>,
    visits: usize,
    /// The steps of the patterns that have an automaton.
    pub(super) steps: Steps,
}

/// The live states at a position in order of priority, with the positions of
/// the groups of each.
#[derive(Debug, Default)]
struct Live {
    states: Vec<StateID>,
    slots: Vec<usize>,
}

impl Live {
    fn clear(&mut self) {
        self.states.clear();
        self.slots.clear();
    }
}

#[derive(Debug)]
enum Job {
    Visit(StateID),
    /// Gives a slot the position back that it had before a group began or
    /// ended.
    Restore(usize, usize),
}

/// Runs `nfa`, which is anchored at both ends, against `text`. Returns the
/// ranges of the first `groups` groups when it matches, with `None` for a
/// group that took no part. Asks `stop` before the start and each time
/// [`VISITS`] more states were visited.
pub(super) fn run(
    nfa: &NFA,
    text: &[u8],
    groups: usize,
    scratch: &mut Scratch,
    stop: &mut dyn FnMut() -> bool,
) -> Result<Option<Vec<Option<Range<usize>>>>, Stopped> {
    if stop() {
        return Err(Stopped);
    }
    let width = groups * 2;
    scratch.begin(nfa.states().len(), width);
    scratch.follow(nfa, text, 0, nfa.start_anchored());
    for at in 0..text.len() {
        std::mem::swap(&mut scratch.now, &mut scratch.next);
        if scratch.now.states.is_empty() {
            return Ok(None);
        }
        scratch.next.clear();
        scratch.round += 1;
        for i in 0..scratch.now.states.len() {
            let next = match nfa.state(scratch.now.states[i]) {
                State::ByteRange { trans } => trans.matches(text, at).then_some(trans.next),
                State::Sparse(transitions) => transitions.matches(text, at),
                State::Dense(transitions) => transitions.matches(text, at),
                _ => None,
            };
            scratch.visits += 1;
            if let Some(next) = next {
                scratch
                    .slots
                    .copy_from_slice(&scratch.now.slots[i * width..(i + 1) * width]);
                scratch.follow(nfa, text, at + 1, next);
            }
            if scratch.visits >= VISITS {
                scratch.visits = 0;
                if stop() {
                    return Err(Stopped);
                }
            }
        }
    }
    let last = &scratch.next;
    let found = last
        .states
        .iter()
        .position(|id| matches!(nfa.state(*id), State::Match { .. }));
    Ok(found.map(|i| {
        last.slots[i * width..(i + 1) * width]
            .as_chunks()
            .0
            .iter()
            .map(|&[start, end]| (start != NOWHERE && end != NOWHERE).then_some(start..end))
            .collect()
    }))
}

impl Scratch {
    /// Prepares for a match of an automaton with `states` states that keeps
    /// `width` slots.
    fn begin(&mut self, states: usize, width: usize) {
        self.now.clear();
        self.next.clear();
        self.stack.clear();
        self.slots.clear();
        self.slots.resize(width, NOWHERE);
        self.visits = 0;
        self.round += 1;
        if self.seen.len() < states {
            self.seen.resize(states, 0);
        }
    }

    /// Adds the states that `from` leads to without reading a byte, those of
    /// the first way first.
    fn follow(&mut self, nfa: &NFA, text: &[u8], at: usize, from: StateID) {
        self.stack.push(Job::Visit(from));
        while let Some(job) = self.stack.pop() {
            let mut id = match job {
                Job::Visit(id) => id,
                Job::Restore(slot, position) => {
                    self.slots[slot] = position;
                    continue;
                }
            };
            loop {
                let seen = &mut self.seen[id.as_usize()];
                if *seen == self.round {
                    break;
                }
                *seen = self.round;
                self.visits += 1;
                match nfa.state(id) {
                    State::Look { look, next } => {
                        if !nfa.look_matcher().matches(*look, text, at) {
                            break;
                        }
                        id = *next;
                    }
                    State::Union { alternates } => {
                        let Some((first, rest)) = alternates.split_first() else {
                            break;
                        };
                        self.stack
                            .extend(rest.iter().rev().map(|id| Job::Visit(*id)));
                        id = *first;
                    }
                    State::BinaryUnion { alt1, alt2 } => {
                        self.stack.push(Job::Visit(*alt2));
                        id = *alt1;
                    }
                    State::Capture { next, slot, .. } => {
                        let slot = slot.as_usize().checked_sub(WHOLE);
                        if let Some(slot) = slot.filter(|slot| *slot < self.slots.len()) {
                            self.stack.push(Job::Restore(slot, self.slots[slot]));
                            self.slots[slot] = at;
                        }
                        id = *next;
                    }
                    State::Fail => break,
                    State::ByteRange { .. }
                    | State::Sparse(_)
                    | State::Dense(_)
                    | State::Match { .. } => {
                        self.next.states.push(id);
                        self.next.slots.extend_from_slice(&self.slots);
                        break;
                    }
                }
            }
        }
    }
}
