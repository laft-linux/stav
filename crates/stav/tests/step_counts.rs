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

/// Returns the statements `rest` for a value of `levels` pairs named `name`.
/// `{v}` stands for its name, `{T}` for its type and `{P}` for the type whose
/// numbers are `Pos`.
fn fill(levels: usize, rest: &str, name: &str) -> String {
    let ty = pairs(levels);
    rest.replace("{P}", &ty.replace("Int", "Pos"))
        .replace("{T}", &ty)
        .replace("{v}", name)
}

/// Returns the steps of `rest` for a value of `levels` pairs, and checks that they are the same
/// for a value with shared parts and for one without.
#[track_caller]
fn steps(levels: usize, rest: &str) -> u64 {
    let start = format!("{PAIR}{}{}", shared(levels), separate(levels));
    let steps_of = |name: &str| fewest(&format!("{start}{}", fill(levels, rest, name)));
    let shared = steps_of("v");
    assert_eq!(shared, steps_of("w"), "{rest}");
    shared
}

/// Checks that `rest` stops at the default limits for a value with as many
/// parts as 40 pairs have.
#[track_caller]
fn assert_stops(rest: &str) {
    let source = format!("{PAIR}{}{}", shared(40), fill(40, rest, "v"));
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

/// The ways in which a value is checked against a type with refinements.
const CHECKS: [&str; 6] = [
    "let x: {P} = {v}\n",
    "let x: List<{P}> = [{v}]\n",
    "fn f(x: {P}) -> Int = 1\nlet x = f({v})\n",
    "fn f(x: {T}) -> {P} = x\nlet x = f({v})\n",
    "fn f(x: {P}) -> {P} = x\nlet x = f({v})\n",
    "fn any(x: {P}) -> Bool = true\nlet x: {T} where any = {v}\n",
];

/// Refinements that take steps of their own at each place, and some that the
/// evaluation takes only once.
const REFINEMENTS: [&str; 4] = [
    "1..",
    "p\nfn p(n: Int) -> Bool = fold(range(0, 9), true, fn(ok, i) = ok)",
    "p\nfn p(n: Int) -> Bool = matches(\"ab\", \"[a-z]+\")",
    "p\nstruct S { x: Int = fold(range(0, 9), 0, fn(n, i) = n) }\n\
     fn p(n: Int) -> Bool = S {}.x == 0",
];

#[test]
fn a_check_costs_the_same_for_shared_and_separate_parts() {
    for refinement in REFINEMENTS {
        let types = format!("type Pos = Int where {refinement}\nstruct Root {{ n: Int = 1 }}\n");
        for check in CHECKS {
            let cost = |levels| steps(levels, &format!("{types}{check}"));
            assert!(
                cost(5) - cost(4) >= parts(5) - parts(4),
                "{check}{refinement}"
            );
        }
    }
}

#[test]
fn a_check_costs_a_step_for_each_part() {
    let root = "type Pos = Int where 1..\nstruct Root { n: Int = 1 }\n";
    let with = steps(5, &format!("{root}let x: {{P}} = {{v}}\n"));
    let without = steps(5, &format!("{root}let x: {{T}} = {{v}}\n"));
    assert_eq!(with - without, parts(5));
}

#[test]
fn a_check_of_the_final_value_costs_the_same_for_shared_and_separate_parts() {
    let pos = "type Pos = Int where 1..\n";
    for (rest, around) in [
        ("struct Root { r: List<{T}> }\nr = [{v}]\n", 2),
        ("struct Root { r: {T} }\nr = {v}\n", 1),
    ] {
        let refined = rest.replace("{T}", "{P}");
        let cost = steps(5, &format!("{pos}{refined}")) - steps(5, &format!("{pos}{rest}"));
        assert_eq!(cost, parts(5) + around, "{rest}");
    }
}

#[test]
fn a_check_stops_at_the_step_limit() {
    let types = "type Pos = Int where 1..\nstruct Root { n: Int = 1 }\n";
    for check in CHECKS {
        assert_stops(&format!("{types}{check}"));
    }
}

#[test]
fn a_check_costs_what_is_not_known_of_a_part_at_its_place() {
    let source = "struct Two<A, B> { a: A, b: B }\nstruct Root { n: Int = 1 }\n\
                  fn slow(n: Int) -> Bool = fold(range(0, 50), true, fn(ok, i) = ok)\n\
                  fn any(n: Int) -> Bool = true\n\
                  let l = [1, 2]\nlet m = [1, 2]\n\
                  let s: Two<List<Int where slow>, List<Int>> = Two { a = l, b = SECOND }\n\
                  let t: Two<List<Int where slow && any>, List<Int where slow && any>> = s\n";
    assert_eq!(
        fewest(&source.replace("SECOND", "l")),
        fewest(&source.replace("SECOND", "m"))
    );
}
