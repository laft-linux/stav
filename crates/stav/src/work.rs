//! Counters for tests and fuzz targets: the work of a walk, which a test
//! holds to the size of its input, what the last evaluation was charged, and
//! which evaluator of expressions it uses.

use std::cell::Cell;

thread_local! {
    #[cfg(test)]
    static WORK: Cell<u64> = const { Cell::new(0) };
    static SPENT: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
    #[cfg(test)]
    static RUNS: Cell<u64> = const { Cell::new(0) };
    #[cfg(test)]
    static REFUSED: Cell<u64> = const { Cell::new(0) };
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

/// Runs `f` with the machine used for everything that it can run, or for
/// nothing. Returns its result with the number of units that the machine ran.
#[cfg(test)]
pub(crate) fn forcing<T>(machine: bool, f: impl FnOnce() -> T) -> (T, u64) {
    let runs = RUNS.get();
    let value = with_machine(machine, f);
    (value, RUNS.get() - runs)
}

fn with_machine<T>(machine: bool, f: impl FnOnce() -> T) -> T {
    let before = FORCED.replace(Some(machine));
    let value = f();
    FORCED.set(before);
    value
}

/// Runs `f`, which evaluates a program once, with the machine used for
/// everything that it can run, or for nothing. Returns its result with the
/// steps and bytes that the evaluation was charged.
///
/// Only a fuzz target sees this function.
#[cfg(fuzzing)]
pub fn evaluating<T>(machine: bool, f: impl FnOnce() -> T) -> (T, (u64, u64)) {
    take_spent();
    let value = with_machine(machine, f);
    (value, take_spent())
}

/// Returns whether the evaluations that start now use the machine for
/// everything or for nothing, when a test says so.
pub(crate) fn forced() -> Option<bool> {
    FORCED.get()
}

/// Notes a unit that the compiler refused.
#[cfg(test)]
pub(crate) fn note_refusal() {
    REFUSED.set(REFUSED.get() + 1);
}

/// Returns how many units the compiler refused on this thread since the last
/// call of this function.
#[cfg(test)]
pub(crate) fn take_refusals() -> u64 {
    REFUSED.take()
}

/// Notes that the machine ran a unit. Without all of its inputs it refused
/// the unit.
#[cfg(test)]
pub(crate) fn note_run(ran: bool) {
    match ran {
        true => RUNS.set(RUNS.get() + 1),
        false => note_refusal(),
    }
}
