//! A deterministic automaton for the patterns that match much text.
//!
//! The matcher of the parent module follows every live state at each byte. An
//! automaton follows one, which stands for all of them, and works out each
//! step only once. It cannot tell where a group matched, and it is only worth
//! its set-up for a pattern that reads more than a few short strings. So a
//! pattern gets one after [`WARM`] bytes.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use regex_automata::hybrid::dfa::{Cache, DFA};
use regex_automata::nfa::thompson::NFA;
use regex_automata::{Anchored, Input};

use super::matcher::VISITS;
use crate::watch::Stopped;

/// How many bytes a pattern reads before it gets an automaton.
const WARM: usize = 1024;

/// How many states the pattern may have. Working out a step visits all of them
/// at worst, and [`VISITS`] steps lie between two questions whether to stop.
const MAX_STATES: usize = 512;

/// How many bytes the steps of one automaton may take. A pattern that needs
/// more of them twice goes back to the matcher, which needs little memory.
const MAX_STEPS_SIZE: usize = 1 << 18;

/// How many patterns keep their steps at the same time.
const KEPT: usize = 4;

/// The automaton of a pattern, once it has one.
#[derive(Debug, Default)]
pub(super) struct Automaton {
    /// The bytes that the pattern read so far.
    read: AtomicUsize,
    /// It is `None` for a pattern that cannot have one.
    dfa: OnceLock<Option<Arc<DFA>>>,
}

/// The steps that the automatons of the last patterns worked out.
#[derive(Debug, Default)]
pub(super) struct Steps {
    kept: Vec<(Arc<DFA>, Cache)>,
    oldest: usize,
}

impl Automaton {
    /// Returns whether `nfa`, which is anchored at both ends, matches `text`,
    /// or `None` when the matcher has to answer that. Asks `stop` each time
    /// it read another [`VISITS`] bytes.
    pub(super) fn is_match(
        &self,
        nfa: &NFA,
        text: &[u8],
        steps: &mut Steps,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Option<bool>, Stopped> {
        let dfa = match self.dfa.get() {
            Some(dfa) => dfa,
            None => {
                let before = self.read.fetch_add(text.len(), Ordering::Relaxed);
                if before.saturating_add(text.len()) < WARM {
                    return Ok(None);
                }
                self.build(nfa)
            }
        };
        let Some(dfa) = dfa else {
            return Ok(None);
        };
        let cache = steps.of(dfa);
        let input = Input::new(text).anchored(Anchored::Yes);
        let Ok(mut state) = dfa.start_state_forward(cache, &input) else {
            return Ok(None);
        };
        for part in text.chunks(VISITS) {
            if stop() {
                return Err(Stopped);
            }
            for &byte in part {
                state = match dfa.next_state(cache, state, byte) {
                    Ok(state) if state.is_dead() => return Ok(Some(false)),
                    Ok(state) if !state.is_quit() => state,
                    _ => return Ok(None),
                };
            }
        }
        let end = dfa.next_eoi_state(cache, state);
        Ok(end.ok().map(|state| state.is_match()))
    }

    /// Returns the automaton of `nfa`, which it makes when there is none.
    pub(super) fn build(&self, nfa: &NFA) -> &Option<Arc<DFA>> {
        self.dfa.get_or_init(|| {
            if nfa.states().len() > MAX_STATES {
                return None;
            }
            let config = DFA::config()
                .unicode_word_boundary(true)
                .cache_capacity(MAX_STEPS_SIZE)
                .minimum_cache_clear_count(Some(1));
            let dfa = DFA::builder().configure(config).build_from_nfa(nfa.clone());
            dfa.ok().map(Arc::new)
        })
    }
}

impl Steps {
    /// Returns the steps of `dfa`, in place of those of the pattern that came
    /// first when too many have some.
    fn of(&mut self, dfa: &Arc<DFA>) -> &mut Cache {
        let known = self
            .kept
            .iter()
            .position(|(kept, _)| Arc::ptr_eq(kept, dfa));
        let place = known.unwrap_or_else(|| {
            let new = (dfa.clone(), dfa.create_cache());
            if self.kept.len() < KEPT {
                self.kept.push(new);
                return self.kept.len() - 1;
            }
            let place = self.oldest;
            self.oldest = (place + 1) % KEPT;
            self.kept[place] = new;
            place
        });
        &mut self.kept[place].1
    }
}
