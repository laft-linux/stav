//! Checks that every walk over a value costs a step for each part it visits,
//! and every copy of a value bytes for each part it holds, whether or not the
//! parts share memory.

use std::sync::mpsc;
use std::time::Duration;

use stav::{
    AttrPath, CallOptions, Checked, Host, HostBuilder, HostFn, HostValues, ImportRoot, Limits,
    MemoryLoader, RootSpec, SymbolType, Value, check,
};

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

/// Checks the root `Root` of `source`.
fn checked(source: &str) -> Checked {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    checked_with(&host, source)
}

fn checked_with(host: &Host, source: &str) -> Checked {
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(host, &root).unwrap_or_else(|e| panic!("{source}\n{e}"))
}

/// Returns the error codes of evaluating `program` within `steps`.
fn eval(program: &Checked, steps: u64) -> Result<(), Vec<&'static str>> {
    let mut limits = Limits::default();
    limits.steps = steps;
    let result = program.eval(&limits);
    result
        .map(drop)
        .map_err(|e| e.iter().map(|e| e.diagnostic.code).collect())
}

/// Returns the fewest steps that `program` evaluates with, and checks that
/// one less is an error of the step limit.
fn fewest(program: &Checked) -> u64 {
    let (mut low, mut high) = (0, 1 << 14);
    while low < high {
        let middle = u64::midpoint(low, high);
        match eval(program, middle) {
            Ok(()) => high = middle,
            Err(codes) => {
                assert_eq!(codes, ["E0611"]);
                low = middle + 1;
            }
        }
    }
    low
}

/// Returns the smallest limit of `value_bytes` that `program` evaluates with,
/// and checks that one less is an error of that limit.
fn fewest_bytes(program: &Checked) -> u64 {
    let (mut low, mut high) = (0, 1 << 24);
    while low < high {
        let middle = u64::midpoint(low, high);
        let mut limits = Limits::default();
        limits.value_bytes = middle;
        match program.eval(&limits) {
            Ok(_) => high = middle,
            Err(errors) => {
                assert_eq!(
                    errors
                        .iter()
                        .next()
                        .expect("an error has a diagnostic")
                        .diagnostic
                        .code,
                    "E0612"
                );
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
    least(levels, rest, fewest)
}

/// Returns the bytes of `rest` as [`steps`] returns its steps.
#[track_caller]
fn bytes(levels: usize, rest: &str) -> u64 {
    least(levels, rest, fewest_bytes)
}

#[track_caller]
fn least(levels: usize, rest: &str, fewest: fn(&Checked) -> u64) -> u64 {
    let start = format!("{PAIR}{}{}", shared(levels), separate(levels));
    let of = |name: &str| fewest(&checked(&format!("{start}{}", fill(levels, rest, name))));
    let shared = of("v");
    assert_eq!(shared, of("w"), "{rest}");
    shared
}

/// Checks that `rest` stops at the default limits for a value with as many
/// parts as 40 pairs have.
#[track_caller]
fn assert_stops(rest: &str) {
    assert_stops_within(rest, Limits::default().steps, "E0611");
}

/// Checks that the default limit of `value_bytes` stops `rest` when the steps
/// do not, for a value with as many parts as 40 pairs have.
#[track_caller]
fn assert_stops_at_bytes(rest: &str) {
    assert_stops_within(rest, u64::MAX, "E0612");
}

#[track_caller]
fn assert_stops_within(rest: &str, steps: u64, code: &'static str) {
    let source = format!("{PAIR}{}{}", shared(40), fill(40, rest, "v"));
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || send.send(eval(&checked(&source), steps)));
    let found = receive
        .recv_timeout(Duration::from_secs(20))
        .unwrap_or_else(|_| panic!("the evaluation does not end in time:\n{rest}"));
    assert_eq!(found, Err(vec![code]), "{rest}");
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
fn a_split_counts_bytes_for_each_contribution_and_its_path() {
    // The steps of the path of each value. That of a payload starts at the
    // variant.
    for ((rest, split), outside) in SPLITS.into_iter().zip([1, 2, 2, 1, 3]) {
        let cost = |levels| bytes(levels, &format!("{rest}{split}")) - bytes(levels, rest);
        let deepest = parts(5) - parts(4);
        assert_eq!(
            cost(5) - cost(4),
            deepest * (768 + 24 * (outside + 5)),
            "{split}"
        );
    }
    for rest in MERGES {
        bytes(5, rest);
    }
}

#[test]
fn a_split_stops_at_a_limit_before_it_starts() {
    let splits = SPLITS.map(|(rest, split)| format!("{rest}{split}"));
    for rest in splits.iter().map(String::as_str).chain(MERGES) {
        assert_stops(rest);
        assert_stops_at_bytes(rest);
    }
}

#[test]
fn a_field_left_to_its_default_costs_a_step_in_a_split() {
    let program = |fields: usize| {
        let fields: String = (0..fields).map(|i| format!("f{i}: Int = 0, ")).collect();
        let rest = format!(
            "struct S {{ {fields} }}\nstruct Root {{ r: Option<S> }}\nlet s = S {{}}\nr = force(none)\n"
        );
        fewest(&checked(&format!("{rest}r = s\n"))) - fewest(&checked(&rest))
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
        fewest(&checked(&source.replace("SECOND", "l"))),
        fewest(&checked(&source.replace("SECOND", "m")))
    );
}

/// The ways in which a value is turned into another form.
const OUTPUTS: [&str; 2] = [
    "struct Root { r: List<{T}> }\nr = [{v}]\n",
    "struct Root { r: Str }\nr = toJson({v})\n",
];

#[test]
fn an_output_costs_a_step_for_each_part() {
    let plain = "struct Root { r: Int }\nr = len([{v}])\n";
    let list = steps(5, OUTPUTS[0]) - steps(4, OUTPUTS[0]);
    let without = steps(5, plain) - steps(4, plain);
    assert_eq!(list - without, parts(5) - parts(4));
    steps(5, OUTPUTS[1]);
}

#[test]
fn an_output_counts_bytes_for_each_part() {
    let plain = "struct Root { r: Int }\nr = len([{v}])\n";
    let built = bytes(6, plain) - bytes(5, plain);
    for output in OUTPUTS {
        let part = (bytes(6, output) - bytes(5, output) - built) / (parts(6) - parts(5));
        assert!((256..320).contains(&part), "{part} bytes for {output}");
    }
}

#[test]
fn small_nested_collections_count_more_than_their_elements() {
    let program = |element: &str| {
        checked(&format!(
            "struct Root {{ r: Int }}\nr = len([for i in range(0, 1000) -> {element}])\n"
        ))
    };
    let nested = program("[[[i]]]");
    let mut limits = Limits::default();
    // The range, the outer list and three lists for each number have 5000 elements.
    limits.value_bytes = 2 * 5000 * 16;
    assert!(program("i").eval(&limits).is_ok());
    let errors = nested.eval(&limits).unwrap_err();
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0612");
    assert_eq!(
        fewest_bytes(&nested) - fewest_bytes(&program("i")),
        3000 * (128 + 16)
    );
}

#[test]
fn an_output_stops_at_a_limit_before_it_starts() {
    for output in OUTPUTS {
        assert_stops(output);
        assert_stops_at_bytes(output);
    }
}

#[test]
fn an_output_counts_its_text_at_each_place() {
    let cost = |text: &str| {
        let source = format!(
            "let s = \"{text}\"\nlet m = {{ \"{text}\" = s }}\nstruct Root {{ r: List<Map<Str, Str>> }}\nr = [m, m, m]\n"
        );
        fewest_bytes(&checked(&source))
    };
    // The literals of the value and the key, then six copies.
    let text = "x".repeat(1000);
    let per_byte = (cost(&text) - cost("")) / 1000;
    assert!((7..=8).contains(&per_byte), "{per_byte}");
}

/// Returns `levels` nested lists of `Data`, bound to `v`, in which a list
/// holds one below it twice, or in which each is built at its place.
fn lists(levels: usize, separate: bool) -> String {
    if separate {
        let text = (0..levels).fold("1".to_owned(), |below, _| format!("[{below}, {below}]"));
        return format!("let v: Data = {text}\n");
    }
    let mut source = "let v0: Data = 1\n".to_owned();
    for i in 1..=levels {
        source.push_str(&format!("let v{i}: Data = [v{0}, v{0}]\n", i - 1));
    }
    source + &format!("let v: Data = v{levels}\n")
}

#[test]
fn an_argument_of_a_host_function_costs_a_step_for_each_part() {
    let program = |lists: &str, rest: &str| {
        let source = format!("import \"ns/host\" as h\n{lists}{rest}");
        let mut host =
            HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", source.as_str()));
        host.module("ns/host")
            .function("take", HostFn::new(|_: Value| Ok(1i64)).cost(|_| 1));
        checked_with(&host.build().expect("the host builds"), &source)
    };
    let call = "struct Root { r: Int = h.take(v) }\n";
    for separate in [false, true] {
        let lists = lists(5, separate);
        let without = fewest(&program(&lists, "struct Root { r: Int = 1 }\n"));
        // The function takes the value, and so does the closure of its cost.
        assert_eq!(fewest(&program(&lists, call)), without + 2 * parts(5) + 2);
        let without = fewest_bytes(&program(&lists, "struct Root { r: Int = 1 }\n"));
        assert_eq!(
            fewest_bytes(&program(&lists, call)),
            without + 2 * 256 * parts(5)
        );
    }
    let program = program(&lists(40, false), call);
    assert_eq!(eval(&program, Limits::default().steps), Err(vec!["E0611"]));
    assert_eq!(eval(&program, u64::MAX), Err(vec!["E0612"]));
}

#[test]
fn a_prepared_value_and_a_result_cost_a_step_for_each_part() {
    let library = |source: &str| {
        let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
        let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
        check(&host, &root).unwrap_or_else(|e| panic!("{e}"))
    };
    let errors = library(&lists(40, false))
        .prepare(&Limits::default())
        .expect_err("the value has too many parts");
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0612");

    let body = (1..=40).fold("let v0: Data = n in ".to_owned(), |text, i| {
        text + &format!("let v{i}: Data = [v{0}, v{0}] in ", i - 1)
    });
    let program = library(&format!("fn f(n: Int) -> Data = {body} v40\n"))
        .prepare(&Limits::default())
        .unwrap();
    let f = program.function::<(i64,), Value>("f").unwrap();
    for (steps, code) in [(Limits::default().steps, "E0611"), (u64::MAX, "E0612")] {
        let mut options = CallOptions::default();
        options.limits.steps = steps;
        let error = f.call(&options, (1,)).unwrap_err();
        assert_eq!(error.iter().next().unwrap().diagnostic.code, code);
    }
}

#[test]
fn a_validation_stops_at_the_step_limit() {
    let source = format!(
        "{}struct Root {{ r: List<Data> }}\nr = [v]\n",
        lists(40, false)
    );
    let errors = checked(&source).validate(&Limits::default()).unwrap_err();
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0611");
}

/// The ways in which two values are compared for equality.
const COMPARISONS: [&str; 4] = [
    "struct Root { r: Bool }\nr = v == {v}\n",
    "struct Root { r: Bool }\nr = {v} == {v}\n",
    "struct Root { r: Bool }\nr = [{v}] != [{v}]\n",
    "struct Root { r: Bool }\nr = contains([{v}], {v})\n",
];

#[test]
fn a_comparison_costs_a_step_for_each_part() {
    let plain = "struct Root { r: Bool }\nr = len([{v}, {v}]) == 0\n";
    for comparison in COMPARISONS {
        assert_eq!(
            steps(5, comparison) - steps(4, comparison),
            steps(5, plain) - steps(4, plain) + parts(5) - parts(4),
            "{comparison}"
        );
    }
}

#[test]
fn a_comparison_stops_at_the_step_limit() {
    for comparison in COMPARISONS {
        assert_stops(comparison);
    }
}

/// The ways in which a program reads a string `s`, with how often it does.
const READS: [(&str, u64); 11] = [
    ("s == t", 1),
    ("[s] == [t]", 1),
    ("{ \"#{s}\" = 1 } == { \"#{t}\" = 1 }", 5),
    ("s < t", 2),
    ("contains([s], t)", 2),
    ("contains(toSet([s]), t)", 2),
    ("sort([s, t]) == []", 2),
    ("unique([s, t]) == []", 2),
    ("startsWith(s, \"b\")", 1),
    ("matches(s, \"b\")", 1),
    ("len(s) == 1", 1),
];

#[test]
fn reading_a_string_costs_a_step_for_each_64_bytes() {
    for (read, times) in READS {
        let cost = |blocks: usize| {
            let text = "x".repeat(64 * blocks);
            let program = |rest: &str| {
                fewest(&checked(&format!(
                    "let s = \"{text}\"\nlet t = \"{text}\"\n{rest}"
                )))
            };
            program(&format!("struct Root {{ r: Bool = {read} }}\n"))
                - program("struct Root { r: Bool = true }\n")
        };
        assert_eq!(cost(9) - cost(1), 8 * times, "{read}");
    }
}

#[test]
fn a_refinement_costs_a_step_for_each_64_bytes_of_a_string() {
    for refinement in ["matches(r\"x*\")", "1..", "nonEmpty"] {
        let cost = |blocks: usize| {
            let text = "x".repeat(64 * blocks);
            let program = |ty: &str| {
                fewest(&checked(&format!(
                    "type Text = Str where {refinement}\nstruct Root {{ n: Int = 1 }}\nlet s: {ty} = \"{text}\"\n"
                )))
            };
            program("Text") - program("Str")
        };
        assert_eq!(cost(9) - cost(1), 8, "{refinement}");
    }
}

#[test]
fn a_comparison_ends_at_the_first_difference() {
    let program = |first: i64| {
        checked(&format!(
            "let a = [{first}, 1, 1, 1]\nstruct Root {{ r: Bool }}\nr = a == [2, 1, 1, 1]\n"
        ))
    };
    assert_eq!(fewest(&program(2)), fewest(&program(1)) + 3);
}

#[test]
fn a_part_that_captures_a_repeated_value_stops_at_the_step_limit() {
    assert_stops(
        "struct Root { l: List<Int> = [] }\nfn one(x: {T}) -> Part<Root> = part { l = [1] }\ninclude one({v})\ninclude one({v})\n",
    );
}

#[test]
fn a_merge_of_lists_or_sets_costs_a_step_for_each_part_it_reads() {
    for (ty, value) in [("Set", "toSet(range(0, 100))"), ("List", "range(0, 100)")] {
        let cost = |count: usize| {
            let rest = "xs = s\n".repeat(count);
            fewest(&checked(&format!(
                "struct Root {{ xs: {ty}<Int> }}\nlet s = {value}\n{rest}"
            )))
        };
        assert!(cost(5) - cost(4) > 100, "{ty}");
    }
}

#[test]
fn a_merged_list_costs_the_same_for_one_and_for_several_contributions() {
    let more = |len: usize, fewest: fn(&Checked) -> u64| {
        let source = format!(
            "struct Root {{ x: List<Int> = [] }}\nlet v = [{}]\nx = v\n",
            vec!["1"; len].join(", ")
        );
        fewest(&checked(&format!("{source}x = []\n"))) - fewest(&checked(&source))
    };
    for fewest in [fewest, fewest_bytes] {
        assert_eq!(more(10, fewest), more(400, fewest));
    }
}

#[test]
fn a_repeated_part_that_violates_its_type_does_so_at_each_place() {
    let codes = |value: &str| {
        let program = checked(&format!(
            "type Pos = Int where 1..\nfn p(xs: List<Pos>) -> Bool = fail(\"p ran\")\nlet a = [0]\n\
             struct Root {{ x: List<List<Int> where p> }}\nx = {value}\n"
        ));
        eval(&program, Limits::default().steps)
    };
    assert_eq!(codes("[a, a]"), Err(vec!["E0803", "E0803"]));
    assert_eq!(codes("[a, a]"), codes("[[0], [0]]"));
}

#[test]
fn a_check_that_builds_bytes_costs_the_same_for_a_repeated_part() {
    let source = "fn p(s: Str) -> Bool = len(encodeUtf8(toJson(s))) > 0\n\
                  let a = [\"some text\"]\nlet b = [\"some text\"]\n\
                  struct Root { n: Int = 1 }\nlet x: List<List<Str where p>> = [a, SECOND]\n";
    assert_eq!(
        fewest(&checked(&source.replace("SECOND", "a"))),
        fewest(&checked(&source.replace("SECOND", "b")))
    );
}

/// Returns a type `A{levels}` whose name doubles with each level, and `rest`.
fn long_name(levels: usize, rest: &str) -> Checked {
    let mut source = "struct Two<A, B> { a: Option<A>, b: Option<B> }\ntype A0 = Int\n".to_owned();
    for i in 1..=levels {
        source.push_str(&format!("type A{i} = Two<A{0}, A{0}>\n", i - 1));
    }
    checked(&(source + &rest.replace("{T}", &format!("A{levels}"))))
}

#[test]
fn an_output_counts_the_names_of_its_types_and_fields() {
    let cost = |ty: &str, field: &str| {
        fewest_bytes(&checked(&format!(
            "struct {ty} {{ {field}: Int = 1 }}\nlet v = {ty} {{}}\nstruct Root {{ r: List<{ty}> }}\nr = [v, v, v]\n"
        )))
    };
    let long = "x".repeat(100);
    let plain = cost("S", "f");
    assert_eq!(cost(&format!("S{long}"), "f"), plain + 300);
    assert_eq!(cost("S", &format!("f{long}")), plain + 300);

    let list = "struct Root { r: List<{T}> }\nr = [{}, {}]\n";
    let cost = |levels| fewest_bytes(&long_name(levels, list));
    // The name of level `n` has `2^n` times the 3 of `Int`, and 7 for each
    // pair of brackets with `Two`, a comma and a space.
    let name = |levels: u32| 3 * 2u64.pow(levels) + 7 * (2u64.pow(levels) - 1);
    assert_eq!(cost(6) - cost(5), 2 * (name(6) - name(5)));
}

#[test]
fn a_type_name_that_doubles_stops_at_the_byte_limit() {
    let list = "struct Root { r: List<{T}> }\nr = [{}]\n";
    let text = "struct Root { r: Str }\nlet v: {T} = Two {}\nr = toJson(v)\n";
    let field = "struct Root { r: {T} }\nr { a = {} }\n";
    for rest in [list, text, field] {
        let found = eval(&long_name(40, rest), Limits::default().steps);
        assert_eq!(found, Err(vec!["E0612"]), "{rest}");
    }
    let paths = [AttrPath::new(["r", "a", "a", "b"])];
    let errors = long_name(40, field)
        .eval_selected(&Limits::default(), &HostValues::new(), &paths)
        .unwrap_err();
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0612");
}

#[test]
fn a_generic_call_counts_each_part_of_an_instantiated_result() {
    let cost = |ty: &str, rest: &str| {
        let checked = checked(&format!(
            "struct Box<T> {{ v: T }}\nstruct Int1 {{ v: Int }}\nfn id<T>(x: T) -> T = x\n\
             struct Root {{ n: Int = 1 }}\n{}\n",
            rest.replace("{T}", ty)
        ));
        (fewest(&checked), fewest_bytes(&checked))
    };
    let shared = "let b: {T} = {}\nlet v: List<{T}> = [b, b, b]\n";
    let separate = "let v: List<{T}> = [{}, {}, {}]\n";
    for values in [shared, separate] {
        let values = values.replace("{}", "{ v = 1 }");
        let call = |ty: &str| {
            let with = cost(ty, &format!("{values}let y = id(v)"));
            let without = cost(ty, &format!("{values}let y = v"));
            (with.0 - without.0, with.1 - without.1)
        };
        // The list, its three structs and their three fields.
        let (steps, bytes) = call("Int1");
        let names = "Box<Int>v".len() as u64 * 3;
        assert_eq!(call("Box<Int>"), (steps + 7, bytes + 7 * 256 + names));
    }
}

#[test]
fn a_generic_call_with_a_shared_value_stops_at_the_step_limit() {
    let body = "struct Root { n: Int = 1 }\nfn id<T>(x: T) -> T = x\nlet v0: Option<A0> = 1\n";
    let mut source = body.to_owned();
    for i in 1..=40 {
        source.push_str(&format!(
            "let v{i}: Option<A{i}> = Two {{ a = v{0}, b = v{0} }}\n",
            i - 1
        ));
    }
    source.push_str("let y = id(v40)\n");
    let found = eval(&long_name(40, &source), Limits::default().steps);
    assert_eq!(found, Err(vec!["E0611"]));
}

#[test]
fn a_type_name_that_the_output_does_not_hold_is_not_spelled_out() {
    let rest = "struct Kept { a: Int = 1, hidden b: Int = 2 }\n\
                struct Hides<T> { x: Option<T>, hidden y: Int = 1 }\n\
                struct Root { r: Option<Hides<{T}>>, k: Kept = {} }\n";
    let evaluated = long_name(40, rest).eval(&Limits::default()).unwrap();
    assert_eq!(
        evaluated.to_canonical_json().unwrap(),
        r#"{"k":{"a":1},"r":null}"#
    );
    let hidden = evaluated.value_at(&AttrPath::new(["k", "b"])).unwrap_err();
    assert!(hidden.to_string().contains("hidden field"), "{hidden}");
}

/// Returns the bytes that one more copy of `statement` counts.
fn bytes_of_one_more(start: &str, statement: &str) -> u64 {
    let cost = |times| {
        fewest_bytes(&checked(&format!(
            "{start}for i in range(0, {times}) {{\n{statement}\n}}\n"
        )))
    };
    cost(4) - cost(3)
}

#[test]
fn a_merge_of_data_counts_each_collection_it_reads() {
    for (kind, value) in [
        ("list", "range(0, 1000)"),
        ("set", "toSet(range(0, 1000))"),
        ("map", "{ for i in range(0, 1000) -> \"#{i}\" = i }"),
    ] {
        let start = format!("struct Root {{ x: Data }}\nlet v = {value}\n");
        let bytes = bytes_of_one_more(&start, "x = v");
        assert!(bytes >= 16 * 1000, "{bytes} bytes for a {kind}");
        let mut limits = Limits::default();
        limits.value_bytes = 1 << 20;
        let program = |times| {
            checked(&format!(
                "{start}for i in range(0, {times}) {{\nx = v\n}}\n"
            ))
        };
        assert!(program(1).eval(&limits).is_ok(), "{kind}");
        let errors = program(100).eval(&limits).unwrap_err();
        assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0612");
    }
}

#[test]
fn a_computed_key_counts_its_bytes_each_time() {
    let items =
        "struct Item { n: Int = 0 }\nstruct Root { items: Map<Str, Item> = {} block item }\n";
    for statement in ["item \"#{k}\" {}", "items = { \"#{k}\" = {} }"] {
        let cost = |len: usize| {
            let start = format!("{items}let k = \"{}\"\n", "k".repeat(len));
            bytes_of_one_more(&start, statement)
        };
        assert!(cost(1010) - cost(10) >= 1000, "{statement}");
    }
}

#[test]
fn a_parsed_variant_counts_the_name_of_its_type_first() {
    let mut source = "type T0 = Int\n".to_owned();
    for i in 1..=40 {
        source.push_str(&format!("type T{i} = Result<T{0}, T{0}>\n", i - 1));
    }
    source.push_str("struct Root { r: Bool = true }\n");
    source.push_str(
        "let p: Result<T40, Str> = parseJson(\"{\\\"err\\\":{\\\"error\\\":\\\"\\\"}}\")\n",
    );
    let found = eval(&checked(&source), Limits::default().steps);
    assert_eq!(found, Err(vec!["E0612"]));
}

#[test]
fn only_a_reference_that_names_nothing_counts_its_path() {
    let program = |label: &str| {
        checked(&format!(
            "struct Item {{ refs: List<Ref<Item>> = [] }}\n\
             struct Root {{ items: Map<Str, Item> = {{}} block item }}\n\
             item db {{}}\nitem \"{}\" {{\n refs = [for i in range(0, 100) -> {label}]\n}}\n",
            "k".repeat(1000)
        ))
    };
    let mut limits = Limits::default();
    limits.value_bytes = fewest_bytes(&program("db")) + 10_000;
    let errors = program("no").eval(&limits).unwrap_err();
    let codes: Vec<_> = errors.iter().map(|e| e.diagnostic.code).collect();
    assert_eq!(codes.last(), Some(&"E0612"), "{codes:?}");
    assert!((2..12).contains(&codes.len()), "{codes:?}");
    let errors = program("no").eval(&Limits::default()).unwrap_err();
    assert_eq!(errors.iter().count(), 100);
}

#[test]
fn each_symbol_counts_the_path_of_its_value() {
    let program = |key: usize| {
        let source = format!(
            "struct Item {{ on: List<Token> }}\nstruct Root {{ items: Map<Str, Item> }}\n\
             items = {{ \"{}\" = Item {{ on = [for i in range(0, 100) -> token(\"a\")] }} }}\n",
            "k".repeat(key)
        );
        let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", &source));
        host.symbols.push(SymbolType {
            name: "Token".into(),
            words: false,
            strings: true,
            constructor: "token".into(),
            parse: |text| Ok(text.to_owned()),
            values: Vec::new(),
            complete: false,
            values_from: None,
        });
        fewest_bytes(&checked_with(&host, &source))
    };
    assert!(program(1010) - program(10) >= 100 * 1000);
}
