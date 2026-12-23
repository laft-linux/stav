//! A counter of work for tests that hold a walk to the size of its input.

use std::cell::Cell;

thread_local! {
    static WORK: Cell<u64> = const { Cell::new(0) };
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
