//! Whether the work of a check goes on.

use std::cell::Cell;
use std::time::Instant;

use crate::call::CancelToken;
use crate::check::CheckOptions;
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic};
use crate::span::Span;

/// How many questions one look at the clock and the token answers.
const QUESTIONS: u32 = 64;

/// The work ended early, because the host said so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stopped;

/// The deadline and the token of a check.
///
/// Every stage of the check asks its watch whether to stop, once for each
/// piece of its work. After that it only has to end soon, because nobody
/// reads its result.
#[derive(Debug)]
pub(crate) struct Watch<'a> {
    deadline: Option<Instant>,
    cancel: Option<&'a CancelToken>,
    /// The questions left before the next look, and none once it is stopped.
    left: Cell<u32>,
    stopped: Cell<bool>,
    /// The number of questions after which a test stops the work.
    #[cfg(any(test, fuzzing))]
    fuse: Cell<Option<usize>>,
}

impl<'a> Watch<'a> {
    /// Returns the watch of work that nothing stops.
    pub(crate) const fn never() -> Self {
        Self {
            deadline: None,
            cancel: None,
            left: Cell::new(QUESTIONS),
            stopped: Cell::new(false),
            #[cfg(any(test, fuzzing))]
            fuse: Cell::new(None),
        }
    }

    /// Returns a watch that stops the work at a question.
    #[cfg(any(test, fuzzing))]
    pub(crate) fn fused(questions: usize) -> Self {
        Self {
            left: Cell::new(0),
            fuse: Cell::new(Some(questions)),
            ..Self::never()
        }
    }

    pub(crate) fn new(opts: &CheckOptions<'a>) -> Self {
        Self {
            deadline: opts.deadline,
            cancel: opts.cancel,
            ..Self::never()
        }
    }

    /// Returns whether to stop. This is cheap enough for every token, and it
    /// looks at the clock and the token only now and then.
    #[inline]
    pub(crate) fn stopped(&self) -> bool {
        match self.left.get() {
            0 => self.stopped_now(),
            left => {
                self.left.set(left - 1);
                false
            }
        }
    }

    /// Returns the items until it is time to stop.
    pub(crate) fn each<I: IntoIterator>(&self, items: I) -> impl Iterator<Item = I::Item> {
        items.into_iter().take_while(|_| !self.stopped())
    }

    /// Returns whether to stop, after a look at the clock and the token. For
    /// a piece of work that takes long by itself.
    #[cold]
    #[inline(never)]
    pub(crate) fn stopped_now(&self) -> bool {
        #[cfg(any(test, fuzzing))]
        self.burn();
        let passed = || self.deadline.is_some_and(|end| Instant::now() >= end);
        if self.stopped.get() || self.is_cancelled() || passed() {
            self.stopped.set(true);
            self.left.set(0);
            return true;
        }
        self.left.set(self.questions());
        false
    }

    /// Returns [`Stopped`] when a question was answered with it, or would be
    /// now.
    pub(crate) fn finished(&self) -> Result<(), Stopped> {
        match self.stopped_now() {
            true => Err(Stopped),
            false => Ok(()),
        }
    }

    /// Returns how many questions the next look answers.
    #[cfg(not(any(test, fuzzing)))]
    fn questions(&self) -> u32 {
        QUESTIONS
    }

    /// Returns how many questions the next look answers. A test looks at each.
    #[cfg(any(test, fuzzing))]
    fn questions(&self) -> u32 {
        match self.fuse.get() {
            Some(_) => 0,
            None => QUESTIONS,
        }
    }

    /// Stops the work when the fuse of a test is burnt down.
    #[cfg(any(test, fuzzing))]
    fn burn(&self) {
        if let Some(questions) = self.fuse.get() {
            self.fuse.set(questions.checked_sub(1));
            self.stopped.set(self.stopped.get() || questions == 0);
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancel.is_some_and(CancelToken::is_cancelled)
    }

    /// Returns the only diagnostic of a check that stopped.
    pub(crate) fn diagnostics(&self) -> Diagnostics {
        let message = match self.is_cancelled() {
            true => "the host cancelled the check",
            false => "the check passed its deadline",
        };
        Diagnostics {
            files: Vec::new(),
            items: vec![FileDiagnostic {
                file: None,
                diagnostic: Diagnostic::error("E0616", Span { start: 0, end: 0 }, message),
            }],
        }
    }
}

/// Checks `root` and stops at a question, for a fuzz target. Returns whether
/// the check ended before it.
#[cfg(fuzzing)]
pub fn check_stopping_at(host: &crate::Host, root: &crate::RootSpec, questions: usize) -> bool {
    crate::check::run(host, root, false, &Watch::fused(questions)).is_ok()
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
