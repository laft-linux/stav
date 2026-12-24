//! Checks arbitrary UTF-8 as a program and evaluates it twice when it checks:
//! with the register machine for every expression that it can run, and with
//! the walk over the syntax tree for all of them. Both must give the same
//! value, places, record and diagnostics, and charge the same steps and
//! bytes, also under limits that stop the evaluation on its way. The same
//! holds for a validation. The target `validator` compares validations with
//! unknown values. The module `program` says how the input is read.

#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use stav::{Checked, ImportRoot, Limits, RootSpec};

mod program;

/// Evaluates and validates `checked` both ways. Returns the steps and bytes
/// charged for the evaluation.
fn both(checked: &Checked, limits: &Limits) -> (u64, u64) {
    let run = |machine| stav::evaluating(machine, || format!("{:?}", checked.eval(limits)));
    let (walked, ran) = (run(false), run(true));
    assert_eq!(walked, ran, "under {limits:?}");
    let run = |machine| stav::evaluating(machine, || format!("{:?}", checked.validate(limits)));
    assert_eq!(run(false), run(true), "validated under {limits:?}");
    walked.1
}

fuzz_target!(|input: &str| {
    let host = program::host(input);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let Ok(checked) = stav::check(&host, &root) else {
        return;
    };
    let mut limits = Limits::default();
    limits.steps = 200_000;
    limits.value_bytes = 16 * 1024 * 1024;
    limits.string_bytes = 1024 * 1024;
    limits.collection_len = 100_000;
    let (steps, bytes) = both(&checked, &limits);
    // The input chooses the places, so that each limit reaches all of them.
    let share = input
        .bytes()
        .fold(7u64, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into()));
    let mut fewer = limits;
    fewer.steps = share % (steps + 1);
    both(&checked, &fewer);
    let mut smaller = limits;
    smaller.value_bytes = share % (bytes + 1);
    both(&checked, &smaller);
    let mut shallow = limits;
    shallow.depth = (share % 24) as u32;
    shallow.string_bytes = share % 64;
    shallow.collection_len = share % 16;
    both(&checked, &shallow);
});
