//! Counters for tests: the work of a walk, which a test holds to the size of
//! its input, and what the last evaluation was charged.

use std::cell::Cell;

thread_local! {
    static WORK: Cell<u64> = const { Cell::new(0) };
    static SPENT: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

/// Counts one unit of work on this thread.
pub(crate) fn count() {
    WORK.set(WORK.get() + 1);
}

/// Runs `f` and returns its result with the units of work it counted.
pub(crate) fn measured<T>(f: impl FnOnce() -> T) -> (T, u64) {
    let before = WORK.get();
    let value = f();
    (value, WORK.get() - before)
}

/// Notes the steps and bytes that an evaluation was charged when it ended.
pub(crate) fn note_spent(steps: u64, bytes: u64) {
    SPENT.set((steps, bytes));
}

/// Returns the steps and bytes of the last evaluation that ended on this
/// thread, and forgets them.
pub(crate) fn take_spent() -> (u64, u64) {
    SPENT.take()
}
