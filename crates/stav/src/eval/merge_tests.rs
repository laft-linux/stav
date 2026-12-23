//! Tests for merging values that share their parts.

use std::fmt::Write as _;

use crate::work::measured;
use crate::{AttrPath, Checked, Host, ImportRoot, Limits, MemoryLoader, Priority, RootSpec, Value};

/// Returns a program with the value `v{levels}`, which has two parts that
/// are the same value of the level below, then the statements of `rest`.
/// `{T}` in `rest` stands for the type of the value and `{v}` for its name.
fn doubled(levels: usize, rest: &str) -> Checked {
    let mut ty = "Int".to_owned();
    let mut source = "struct Pair<T> { a: T, b: T }\nlet v0 = 1\n".to_owned();
    for i in 1..=levels {
        ty = format!("Pair<{ty}>");
        writeln!(
            source,
            "let v{i}: {ty} = Pair {{ a = v{0}, b = v{0} }}",
            i - 1
        )
        .unwrap();
    }
    source.push_str(
        &rest
            .replace("{T}", &ty)
            .replace("{v}", &format!("v{levels}")),
    );
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    crate::check(&host, &root).unwrap_or_else(|e| panic!("{e}"))
}

fn eval(program: &Checked, steps: u64) -> Result<Value, String> {
    let limits = Limits {
        steps,
        ..Limits::default()
    };
    match program.eval(&limits) {
        Ok(evaluated) => Ok(evaluated.value().clone()),
        Err(errors) => Err(errors.iter().map(|e| e.diagnostic.code).collect()),
    }
}

/// The ways in which a program gives a root field a value.
const PLACES: [&str; 5] = [
    "struct Root { r: {T} }\nr = {v}\n",
    "struct Root { r: {T} = {v} }\n",
    "struct Root { r: Map<Str, {T}> }\nr { x = {v} }\n",
    "struct Root { r: Option<{T}> }\nlet p: Part<Root> = part { r = {v} }\ninclude p\n",
    "struct In { x: {T} = {v} }\nstruct Root { r: In }\nr { }\n",
];

#[test]
fn the_step_limit_bounds_the_merge_of_a_shared_value() {
    for place in PLACES {
        let program = doubled(16, place);
        let (result, work) = measured(|| eval(&program, 1000));
        assert_eq!(result, Err("E0611".to_owned()), "{place}");
        assert!(work < 5000, "{work} contributions for {place}");
    }
}

#[test]
fn a_shared_value_is_merged_with_exactly_the_steps_it_needs() {
    for (place, steps) in PLACES.into_iter().zip([154, 153, 156, 220, 155]) {
        let program = doubled(5, place);
        let whole = eval(&program, 100_000).unwrap();
        assert_eq!(eval(&program, steps), Ok(whole), "{place}");
        assert_eq!(
            eval(&program, steps - 1),
            Err("E0611".to_owned()),
            "{place}"
        );
    }
}

#[test]
fn a_shared_value_that_loses_is_split_within_the_step_limit() {
    for rest in [
        "struct Root { r: Option<{T}>, n: Int = 1 }\nr = {v}\nr = force(none)\n",
        "struct Root { r: Map<Str, {T}>, n: Int = 1 }\nr.x = {v}\nr.x = force(absent)\n",
    ] {
        let program = doubled(8, rest);
        assert!(eval(&program, 1000).is_ok(), "{rest}");
        let (result, work) = measured(|| eval(&program, 500));
        assert_eq!(result, Err("E0611".to_owned()), "{rest}");
        assert!(work < 100, "{work} parts for {rest}");
    }
    let unused = "struct Root { r: Option<{T}> = {v}, n: Int = 1 }\nr = none\n";
    assert!(eval(&doubled(8, unused), 100).is_ok());
}

#[test]
fn a_part_that_two_values_repeat_is_compared_once() {
    let rest = "struct Root { r: Bool, s: Bool, t: Bool }
r = {v} == {other}
s = [{v}] == [{other}]
t = [{v}, {other}] == [{other}, {v}]
";
    let source = |levels: usize| {
        let mut other = "let o0 = 1\n".to_owned();
        let mut ty = "Int".to_owned();
        for i in 1..=levels {
            ty = format!("Pair<{ty}>");
            writeln!(
                other,
                "let o{i}: {ty} = Pair {{ a = o{0}, b = o{0} }}",
                i - 1
            )
            .unwrap();
        }
        other + &rest.replace("{other}", &format!("o{levels}"))
    };
    let (short, long) = (doubled(4, &source(4)), doubled(16, &source(16)));
    let (_, short) = measured(|| eval(&short, 100_000).unwrap());
    let (value, long) = measured(|| eval(&long, 100_000).unwrap());
    let Value::Struct { fields, .. } = value else {
        panic!("the root is a struct");
    };
    assert!(fields.iter().all(|(_, value)| *value == Value::Bool(true)));
    assert!(long <= 5 * short, "{short} then {long}");
}

#[test]
fn the_string_limit_bounds_the_json_text_of_a_shared_value() {
    let program = doubled(16, "struct Root { r: Str }\nr = toJson({v})\n");
    let run = |string_bytes| {
        let limits = Limits {
            string_bytes,
            ..Limits::default()
        };
        let (result, work) = measured(|| program.eval(&limits));
        (result.map_err(|e| e.to_string()), work)
    };
    let (Ok(evaluated), _) = run(1 << 24) else {
        panic!("the text is short enough");
    };
    let Value::Struct { fields, .. } = evaluated.value() else {
        panic!("the root is a struct");
    };
    let Value::Str(text) = &fields[0].1 else {
        panic!("the field is a string");
    };
    assert!(run(text.len() as u64).0.is_ok());
    for limit in [text.len() as u64 - 1, 1000] {
        let (result, work) = run(limit);
        let error = result.unwrap_err();
        assert!(
            error.contains(&format!("a string is longer than {limit} bytes")),
            "{error}"
        );
        assert!(
            limit > 1000 || work < 2000,
            "{work} parts for {limit} bytes"
        );
    }
}

#[test]
fn a_value_that_an_exact_block_replaces_costs_the_steps_of_its_split() {
    let types = "struct Root { m: Map<Str, Map<Str, Int>>";
    let value = "{ x = { a = 1, b = 2 } }";
    for (source, steps) in [
        (
            format!("let v = {value}\n{types} }}\nm.x = exact({{}})\nm = v\n"),
            22,
        ),
        (
            format!("let v = {value}\n{types} = v }}\nm.x = exact({{}})\n"),
            21,
        ),
    ] {
        let program = doubled(0, &source);
        assert!(eval(&program, steps).is_ok(), "{source}");
        assert!(eval(&program, steps - 1).is_err(), "{source}");
    }
}

#[test]
fn the_record_of_the_contributions_to_a_field_grows_with_their_number() {
    let program = |count: usize, rest: &str, statement: &str| {
        let statements: String = (0..count)
            .map(|i| statement.replace("{i}", &i.to_string()))
            .collect();
        doubled(
            0,
            &format!("struct Root {{ r: List<Int> }}\n{rest}{statements}"),
        )
    };
    for (rest, statement) in [
        ("", "r = [{i}]\n"),
        ("r = [1]\n", "r = remove({i})\n"),
        ("r = force([1])\n", "r = [{i}]\n"),
    ] {
        let (short, long) = (
            program(400, rest, statement),
            program(1600, rest, statement),
        );
        let (_, short) = measured(|| eval(&short, 100_000).unwrap());
        let (_, long) = measured(|| eval(&long, 100_000).unwrap());
        assert!(long <= 5 * short, "{short} then {long} for {statement}");
    }
}

#[test]
fn the_record_of_many_contributions_lists_each_place_once_in_order() {
    let record = |count: usize| {
        let source = format!(
            "struct Root {{ r: List<Int> }}
             r = default([0])
             for i in range(0, {count:3}) {{ r = [i], r = remove(1), r = [i + 1] }}
             r = default(remove(2))"
        );
        let evaluated = doubled(0, &source).eval(&Limits::default()).unwrap();
        evaluated.contributions(&AttrPath::new(["r"]))
    };
    let (few, many) = (record(3), record(300));
    assert_eq!(few, many);
    let outcomes: Vec<_> = many.iter().map(|c| (c.priority, c.won)).collect();
    let (plain, default) = ((Priority::Plain, true), (Priority::Default, false));
    assert_eq!(outcomes, [plain, plain, plain, default, default]);
    let starts: Vec<usize> = many.iter().map(|c| c.at.span.start).collect();
    assert!(starts[..3].is_sorted() && starts[3..].is_sorted());
}

#[test]
fn a_part_that_only_one_value_repeats_is_compared_once() {
    let program = |levels: usize| {
        let mut types = vec!["Int".to_owned(), "List<Int>".to_owned()];
        let mut source = "let w0 = 1\nlet w1: List<Int> = [1, 1]\n".to_owned();
        for i in 2..=levels {
            let ty = format!("List<List<{}>>", types[i - 2]);
            let below = format!("[w{0}, w{0}]", i - 2);
            writeln!(source, "let w{i}: {ty} = [{below}, {below}]").unwrap();
            types.push(ty);
        }
        let last = levels - 1;
        doubled(
            0,
            &format!("{source}struct Root {{ r: Bool }}\nr = w{levels} == [w{last}, w{last}]\n"),
        )
    };
    let (_, short) = measured(|| eval(&program(4), 100_000).unwrap());
    let (_, long) = measured(|| eval(&program(16), 100_000).unwrap());
    assert!(long <= 6 * short, "{short} then {long}");
}

#[test]
fn the_string_limit_counts_the_strings_of_a_shared_value() {
    let text = "x".repeat(500);
    let program = doubled(
        0,
        &format!(
            "let s = \"{text}\"\nlet a = [s, s, s, s]\nlet b = [a, a, a, a]\nstruct Root {{ r: Str }}\nr = toJson([b, b, b, b])\n"
        ),
    );
    let limits = Limits {
        string_bytes: 1000,
        ..Limits::default()
    };
    let (result, work) = measured(|| program.eval(&limits).is_err());
    assert!(result);
    assert!(work < 60, "{work} parts");
}
