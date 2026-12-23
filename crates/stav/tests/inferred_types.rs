//! Checks that a type which nobody wrote has no refinements: the common type
//! of several expressions and the type arguments of a call.

use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, Value, check};

const DECLARED: &str = "\
type Pos = Int where 1..
type Small = Int where ..=5
struct Two<A, B> { a: A, b: B }
struct Named { a: Pos, b: Int = 0 }
type Pick<T> = nothing | one(v: T)
struct Holder { f: FnName<Fn(Int) -> Pos> }
struct Root { out: List<Int> = [] }
fn id<T>(x: T) -> T = x
fn second<T>(x: T, y: T) -> T = y
fn app<T>(f: Fn(T) -> Int, x: T) -> T = x
fn loose(x: Two<Int, Int>) -> Int = x.a
fn strict(x: Two<Pos, Pos>) -> Int = x.a
fn same(n: Int) -> Int = n
fn positive(n: Pos) -> Int = n
let p: Two<Pos, Pos> = { a = 1, b = 2 }
let q: Two<Pos, Pos> = { a = 3, b = 4 }
let z: Two<Int, Int> = { a = 0, b = 0 }
let maybe: Option<Two<Pos, Pos>> = p
let missing: Option<Two<Pos, Pos>> = none
let start: Pos = 1
let yes = true
let no = false
";

/// Evaluates `source` after the shared declarations, and returns the numbers
/// of `out`, or the codes of the errors.
fn run(source: &str) -> Result<Vec<i64>, Vec<&'static str>> {
    let text = format!("{DECLARED}{source}\n");
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", text));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let found = check(&host, &root).and_then(|checked| checked.eval(&Limits::default()));
    let evaluated = found.map_err(|errors| {
        let errors = errors.iter().filter(|e| e.diagnostic.code.starts_with('E'));
        errors.map(|e| e.diagnostic.code).collect::<Vec<_>>()
    })?;
    let Some(Value::List(items)) = evaluated.value().get("out") else {
        panic!("`out` is a list");
    };
    let numbers = items.iter().map(|item| match item {
        Value::Int(n) => *n,
        other => panic!("{other:?} is no number"),
    });
    Ok(numbers.collect())
}

/// Asserts that every program in `sources` gives `expected`.
fn all_give(sources: &[&str], expected: Result<Vec<i64>, Vec<&'static str>>) {
    for source in sources {
        assert_eq!(run(source), expected, "{source}");
    }
}

/// Asserts that the value of each expression, all of the type `Two`, can be
/// updated to break the refinements that the values in it have.
fn updates_freely(expressions: &[&str]) {
    for expression in expressions {
        for field in ["a", "b"] {
            let source = format!(
                "let x = {expression}\nlet y = x with {{ {field} = 0 }}\nout = [y.{field}]"
            );
            assert_eq!(run(&source), Ok(vec![0]), "{source}");
        }
    }
}

#[test]
fn branches_have_no_refinements_in_any_order() {
    updates_freely(&[
        "if yes { p } else { z }",
        "if yes { z } else { p }",
        "if yes { p } else { q }",
        "if no { p } else if no { z } else { q }",
        "if no { z } else if no { q } else { p }",
        "match no { true => p, false => z }",
        "match no { true => z, false => p }",
        "maybe ?? z",
        "missing ?? z",
        "maybe ?? q",
        "if yes { p } else { fail(\"no\") }",
        "(let w = if yes { p } else { z } in w)",
    ]);
}

#[test]
fn elements_of_a_list_literal_have_no_refinements() {
    updates_freely(&[
        "[p, z][0]",
        "[z, p][1]",
        "[p, z, q][2]",
        "[p, q][1]",
        "[[p], [z]][0][0]",
        "[[p], []][0][0]",
        "[maybe, none][0] ?? p",
        "[fn(n: Int) = p, fn(n: Int) = z][0](1)",
    ]);
}

#[test]
fn values_of_a_map_literal_have_no_refinements() {
    updates_freely(&[
        "values({ k = p, l = z })[1]",
        "values({ k = z, l = p })[1]",
        "values({ k = p, l = q })[0]",
        "get({ k = p }, \"none\") ?? z",
    ]);
}

#[test]
fn joined_lists_and_maps_have_no_refinements() {
    updates_freely(&[
        "([p] ++ [z])[1]",
        "([z] ++ [p])[1]",
        "([p] ++ [q])[0]",
        "values(union({ k = p }, { l = z }))[1]",
    ]);
    let declared = "let m: Map<Str, Two<Pos, Pos>> = { k = p }\nlet l: List<Two<Pos, Pos>> = [p]\n";
    for joined in ["(l ++ [z])[1]", "values(union(m, { l = z }))[1]"] {
        let source = format!("{declared}out = [({joined} with {{ a = 0 }}).a]");
        assert_eq!(run(&source), Ok(vec![0]), "{source}");
    }
}

#[test]
fn a_fold_has_no_refinements_of_its_start() {
    updates_freely(&[
        "fold([1], p, fn(a, i) = z)",
        "fold([1], z, fn(a, i) = p)",
        "fold([1], p, fn(a, i) = a with { a = 0 })",
    ]);
    all_give(
        &[
            "out = [fold([1, 2], start, fn(a, i) = a - i)]",
            "let s: Small = fold([1, 2], start, fn(a, i) = a - i)\nout = [s]",
        ],
        Ok(vec![-2]),
    );
    all_give(
        &["let s: Pos = fold([1, 2], start, fn(a, i) = a - i)\nout = [s]"],
        Err(vec!["E0803"]),
    );
}

#[test]
fn type_arguments_of_a_call_have_no_refinements() {
    updates_freely(&[
        "second(p, z)",
        "second(z, p)",
        "second(p, q)",
        "id(p)",
        "id(if yes { p } else { z })",
        "id([p, z])[1]",
        "app(loose, p)",
        "app(if no { strict } else { loose }, z)",
        "app(if yes { loose } else { strict }, z)",
    ]);
    all_give(&["out = [second(p, z).a]"], Ok(vec![0]));
}

#[test]
fn a_comparison_asks_for_no_refinement() {
    all_give(
        &[
            "out = [if p == { a = 0, b = 1 } { 1 } else { 2 }]",
            "out = [if p != { a = 0, b = 1 } { 2 } else { 1 }]",
            "out = [if [p] == [{ a = 0, b = 1 }] { 1 } else { 2 }]",
            "out = [if contains([p], { a = 0, b = 1 }) { 1 } else { 2 }]",
            "let l: List<Two<Pos, Pos>> = [p]\n\
             out = [if contains(l, { a = 0, b = 1 }) { 1 } else { 2 }]",
        ],
        Ok(vec![2]),
    );
}

#[test]
fn a_literal_takes_no_refinement_from_the_expressions_beside_it() {
    all_give(
        &[
            "let x = [p, { a = 0, b = 1 }]\nout = [x[1].a]",
            "let x = [p, z with { b = 1 }]\nout = [x[1].a]",
            "let x = if no { p } else { { a = 0, b = 1 } }\nout = [x.a]",
            "let x = missing ?? { a = 0, b = 1 }\nout = [x.a]",
            "let x = { k = p, l = { a = 0, b = 1 } }\nout = [values(x)[1].a]",
            "let s: Pick<Pos> = one(1)\nlet x = [s, one(0)]\n\
             out = [match x[1] { one(v) => v, nothing => 5 }]",
            "let x = [p] ++ [{ a = 0, b = 1 }]\nout = [x[1].a]",
        ],
        Ok(vec![0]),
    );
}

#[test]
fn a_lambda_takes_no_refinement_that_nobody_wrote() {
    all_give(
        &[
            "out = map([start, 0], fn(n) = n)",
            "out = map([start] ++ [0], fn(n) = n)",
            "out = [positive(1), [positive, fn(n) = n][1](0)]",
            "let l: List<Pos> = [1]\nout = map(l ++ [0], fn(n) = n)",
        ],
        Ok(vec![1, 0]),
    );
    all_give(
        &["fn use(f: Fn(Pos) -> Int, n: Int) -> Int = f(n)\nout = [use(fn(n) = n, 0)]"],
        Err(vec!["E0803"]),
    );
}

#[test]
fn a_written_type_checks_a_value_of_an_inferred_type() {
    let ty = "Two<Pos, Pos>";
    for value in [
        "if no { p } else { z }",
        "missing ?? z",
        "[p, z][1]",
        "([p] ++ [z])[1]",
        "values({ k = p, l = z })[1]",
        "fold([1], p, fn(a, i) = z)",
        "id(z)",
        "second(p, z)",
    ] {
        for source in [
            format!("let x = {value}\nlet y: {ty} = x"),
            format!("let y: {ty} = {value}"),
            format!("let y: List<{ty}> = [{value}]"),
            format!("let x = [{value}]\nlet y: List<{ty}> = x"),
            format!("let x = {value}\nlet y: Option<{ty}> = x"),
            format!("let y: Pick<{ty}> = one({value})"),
            format!("let y: Map<Str, {ty}> = {{ k = {value} }}"),
            format!("struct Held {{ t: {ty} }}\nlet y = Held {{ t = {value} }}"),
            format!("let y = strict({value})"),
            format!("fn give() -> {ty} = {value}\nlet y = give()"),
        ] {
            assert_eq!(run(&source), Err(vec!["E0803"]), "{source}");
        }
    }
    all_give(
        &["let y: Two<Pos, Pos> = id({ a = 0, b = 1 })"],
        Err(vec!["E0803"]),
    );
}

#[test]
fn a_written_refinement_stays_with_the_expression_that_has_it() {
    all_give(
        &[
            "let y = p with { a = 0 }",
            "let x = p\nlet y = x with { a = 0 }",
            "let n: Named = { a = 1 }\nlet y = n with { a = 0 }",
            "let n: Named = { a = 1 }\nlet y = [n, n][0] with { a = 0 }",
            "let n: Named = { a = 1 }\nlet y = id(n) with { a = 0 }",
            "let l: List<Two<Pos, Pos>> = [z]",
            "let l: List<Two<Pos, Pos>> = [p]\nlet y = l[0] with { a = 0 }",
            "let y: Two<Pos, Pos> = [p, q][0] with { a = 0 }",
        ],
        Err(vec!["E0803"]),
    );
}

#[test]
fn a_function_checks_the_types_that_it_declares() {
    all_give(
        &[
            "out = [[positive, same][0](0)]",
            "out = [[same, positive][1](0)]",
            "let f = if yes { positive } else { same }\nout = [f(0)]",
            "let f = [same, fn(n: Pos) = n][1]\nout = [f(0)]",
            "let f = [same, fn(n: Int) -> Pos = n][1]\nout = [f(0)]",
            "out = map([start, 0], positive)",
        ],
        Err(vec!["E0803"]),
    );
}

#[test]
fn a_function_name_is_accepted_whatever_its_refinements() {
    all_give(
        &["let h: Holder = { f = same }\nout = [same(0)]"],
        Ok(vec![0]),
    );
}
