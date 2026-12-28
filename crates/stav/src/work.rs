//! Counters for tests and fuzz targets: the work of a walk over a value, which
//! a test holds to the size of its input, the units that the machine ran, and
//! what the last evaluation was charged.

use std::cell::Cell;

thread_local! {
    #[cfg(test)]
    static WORK: Cell<u64> = const { Cell::new(0) };
    static SPENT: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    static SPLIT: Cell<bool> = const { Cell::new(false) };
    #[cfg(test)]
    static RUNS: Cell<u64> = const { Cell::new(0) };
}

/// Counts one unit of work on this thread.
#[cfg(test)]
pub(crate) fn count() {
    WORK.set(WORK.get() + 1);
}

/// Runs `f` and returns its result with the units of work it counted.
#[cfg(test)]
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

/// Returns whether [`split`] runs on this thread.
pub(crate) fn is_splitting() -> bool {
    SPLIT.get()
}

/// Runs `f` with every literal split into the contributions of its parts, as
/// an evaluation does that finds an error.
pub(crate) fn split<T>(f: impl FnOnce() -> T) -> T {
    SPLIT.set(true);
    let value = f();
    SPLIT.set(false);
    value
}

/// Notes that the machine ran a unit.
#[cfg(test)]
pub(crate) fn note_run() {
    RUNS.set(RUNS.get() + 1);
}

/// Runs `f` and returns its result with the number of units that the machine
/// ran.
#[cfg(test)]
pub(crate) fn counting_runs<T>(f: impl FnOnce() -> T) -> (T, u64) {
    let before = RUNS.get();
    let value = f();
    (value, RUNS.get() - before)
}

/// Runs `f`, which evaluates a program once. Returns its result with the steps
/// and bytes that the evaluation was charged.
///
/// Only a fuzz target sees this function.
#[cfg(fuzzing)]
pub fn charged<T>(f: impl FnOnce() -> T) -> (T, (u64, u64)) {
    take_spent();
    let value = f();
    (value, take_spent())
}

/// Runs `f`, which evaluates a program, with every literal split into the
/// contributions of its parts.
///
/// Only a fuzz target sees this function.
#[cfg(fuzzing)]
pub fn splitting<T>(f: impl FnOnce() -> T) -> T {
    split(f)
}
