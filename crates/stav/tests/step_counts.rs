//! Checks that every walk over a value costs a step for each part it visits,
//! whether or not the parts share memory.

use std::sync::mpsc;
use std::time::Duration;

use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, check};

/// A struct whose type shows how deep its value nests.
const PAIR: &str = "struct Pair<T> { a: T, b: T }\n";

/// Returns `Int` inside `levels` pairs.
fn pairs(levels: usize) -> String {
    format!("{}Int{}", "Pair<".repeat(levels), ">".repeat(levels))
}

/// Returns the number of parts of a value of `levels` pairs, with itself.
fn parts(levels: u32) -> u64 {
    2u64.pow(levels + 1) - 1
}

/// Returns the binding `v` of a value whose two parts are one value of the
/// level below.
fn shared(levels: usize) -> String {
    let mut source = "let v0 = 1\n".to_owned();
    for i in 1..=levels {
        let below = i - 1;
        let ty = pairs(i);
        source.push_str(&format!(
            "let v{i}: {ty} = Pair {{ a = v{below}, b = v{below} }}\n"
        ));
    }
    source + &format!("let v = v{levels}\n")
}

/// Returns the binding `w` of the value of [`shared`], with each part built
/// at its place.
fn separate(levels: usize) -> String {
    let text = (0..levels).fold("1".to_owned(), |below, _| {
        format!("Pair {{ a = {below}, b = {below} }}")
    });
    format!("let w: {} = {text}\n", pairs(levels))
}

/// Returns the error codes of evaluating `source` within `steps`.
fn eval(source: &str, steps: u64) -> Result<(), Vec<&'static str>> {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap_or_else(|e| panic!("{source}\n{e}"));
    let mut limits = Limits::default();
    limits.steps = steps;
    let result = checked.eval(&limits);
    result
        .map(drop)
        .map_err(|e| e.iter().map(|e| e.diagnostic.code).collect())
}

/// Returns the fewest steps that `source` evaluates with, and checks that one
/// less is an error of the step limit.
fn fewest(source: &str) -> u64 {
    let (mut low, mut high) = (0, 1 << 20);
    while low < high {
        let middle = u64::midpoint(low, high);
        match eval(source, middle) {
            Ok(()) => high = middle,
            Err(codes) => {
                assert_eq!(codes, ["E0611"], "{source}");
                low = middle + 1;
            }
        }
    }
    low
}

/// Returns the steps of `rest`, in which `{v}` stands for a value of
/// `levels` pairs and `{T}` for its type, and checks that they are the same
/// for a value with shared parts and for one without.
#[track_caller]
fn steps(levels: usize, rest: &str) -> u64 {
    let start = format!("{PAIR}{}{}", shared(levels), separate(levels));
    let steps_of = |name: &str| {
        let rest = rest.replace("{T}", &pairs(levels)).replace("{v}", name);
        fewest(&format!("{start}{rest}"))
    };
    let shared = steps_of("v");
    assert_eq!(shared, steps_of("w"), "{rest}");
    shared
}

/// Checks that `rest` stops at the default limits for a value with as many
/// parts as 40 pairs have.
#[track_caller]
fn assert_stops(rest: &str) {
    let source = format!("{PAIR}{}{rest}", shared(40))
        .replace("{T}", &pairs(40))
        .replace("{v}", "v");
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || send.send(eval(&source, Limits::default().steps)));
    let found = receive
        .recv_timeout(Duration::from_secs(20))
        .unwrap_or_else(|_| panic!("the evaluation does not end in time:\n{rest}"));
    assert_eq!(found, Err(vec!["E0611"]), "{rest}");
}

/// The ways in which a value is split into contributions. Each row has the
/// statements without the split, then with it.
const SPLITS: [(&str, &str); 5] = [
    (
        "struct Root { r: Option<{T}> }\nr = force(none)\n",
        "r = {v}\n",
    ),
    (
        "struct Root { r: Map<Str, {T}> }\nr.x = force(absent)\n",
        "r.x = {v}\n",
    ),
    (
        "struct Root { m: Map<Str, {T}> }\nm = exact({})\n",
        "m.x = {v}\n",
    ),
    (
        "type S = off | on(p: Option<{T}> = none, q: Int = 0)\nstruct Root { s: S }\n\
         s on { q = 1 }\ns = force(off)\n",
        "s = on(p = {v})\n",
    ),
    (
        "type S = off | on(p: {T})\nstruct Root { s: S = off }\ns = force(off)\n",
        "s on { p = {v} }\n",
    ),
];

/// The ways in which a value that wins is split and merged again.
const MERGES: [&str; 5] = [
    "struct Root { r: {T} }\nr = {v}\n",
    "struct Root { r: {T} = {v} }\n",
    "struct Root { r: Option<{T}> }\nlet p: Part<Root> = part { r = {v} }\ninclude p\n",
    "struct Root { r: {T}, n: Bool = true }\nr = if self.n { {v} } else { {v} }\n",
    "type S = off | on(p: {T})\nstruct Root { s: S }\ns on { p = {v} }\n",
];

#[test]
fn a_merge_costs_the_same_for_shared_and_separate_parts() {
    for rest in MERGES {
        assert!(steps(5, rest) > 2 * parts(5), "{rest}");
    }
}

#[test]
fn a_value_that_loses_costs_a_step_for_each_part_it_splits_into() {
    for (rest, split) in SPLITS {
        let cost = |levels| steps(levels, &format!("{rest}{split}")) - steps(levels, rest);
        assert_eq!(cost(5) - cost(4), parts(5) - parts(4), "{split}");
    }
}

#[test]
fn a_split_stops_at_the_step_limit_before_it_starts() {
    for (rest, split) in SPLITS {
        assert_stops(&format!("{rest}{split}"));
    }
    for rest in MERGES {
        assert_stops(rest);
    }
}

#[test]
fn a_field_left_to_its_default_costs_a_step_in_a_split() {
    let program = |fields: usize| {
        let fields: String = (0..fields).map(|i| format!("f{i}: Int = 0, ")).collect();
        let rest = format!(
            "struct S {{ {fields} }}\nstruct Root {{ r: Option<S> }}\nlet s = S {{}}\nr = force(none)\n"
        );
        fewest(&format!("{rest}r = s\n")) - fewest(&rest)
    };
    assert_eq!(program(9) - program(4), 5);
}
