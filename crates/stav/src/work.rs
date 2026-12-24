//! Counters for tests: the work of a walk, which a test holds to the size of
//! its input, and what the last evaluation was charged.

use std::cell::Cell;

thread_local! {
    static WORK: Cell<u64> = const { Cell::new(0) };
    static SPENT: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
    static RUNS: Cell<u64> = const { Cell::new(0) };
    static REFUSED: Cell<u64> = const { Cell::new(0) };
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

/// Runs `f` with the machine used for everything that it can run, or for
/// nothing. Returns its result with the number of units that the machine ran.
pub(crate) fn forcing<T>(machine: bool, f: impl FnOnce() -> T) -> (T, u64) {
    let (before, runs) = (FORCED.replace(Some(machine)), RUNS.get());
    let value = f();
    FORCED.set(before);
    (value, RUNS.get() - runs)
}

/// Returns whether the evaluations that start now use the machine for
/// everything or for nothing, when a test says so.
pub(crate) fn forced() -> Option<bool> {
    FORCED.get()
}

/// Notes a unit that the compiler refused.
pub(crate) fn note_refusal() {
    REFUSED.set(REFUSED.get() + 1);
}

/// Returns how many units the compiler refused on this thread since the last
/// call of this function.
pub(crate) fn take_refusals() -> u64 {
    REFUSED.take()
}

/// Notes that the machine ran a unit. Without all of its inputs it refused
/// the unit.
pub(crate) fn note_run(ran: bool) {
    match ran {
        true => RUNS.set(RUNS.get() + 1),
        false => note_refusal(),
    }
}
