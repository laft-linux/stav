//! Checks that a call through a function value holds the arguments and the
//! result to the function type of the expression that is called.

use stav::{
    Checked, Diagnostics, Host, HostBuilder, HostFn, ImportRoot, Limits, MemoryLoader, RootSpec,
    Value, check,
};

const DECLARED: &str = "\
type Pos = Int where 1..
struct Box<T> { v: T }
type Handler = Fn(Pos) -> Int
struct Root { out: List<Int> = [] }
fn plain(n: Int) -> Int = n
fn strict(n: Pos) -> Int = n
fn less(n: Int) -> Pos = n
fn boxed(n: Int) -> Box<Int> = { v = n }
fn content(b: Box<Int>) -> Int = b.v
fn app<T>(f: Fn(T) -> Int, x: T) -> Int = f(x)
let zero: Box<Int> = { v = 0 }
let yes = true
";

fn root() -> RootSpec {
    RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    )
}

fn checked(source: &str) -> Checked {
    let text = format!("{DECLARED}{source}\n");
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", text));
    check(&host, &root()).unwrap_or_else(|errors| panic!("{source}\n{errors}"))
}

fn eval(source: &str) -> Result<Value, Diagnostics> {
    let evaluated = checked(source).eval(&Limits::default())?;
    Ok(evaluated.value().get("out").expect("`out` is set").clone())
}

/// Asserts that each program stops with one violated refinement, also in a
/// validation.
fn all_refused(sources: &[&str]) {
    for source in sources {
        let codes = |errors: Diagnostics| {
            let errors = errors.iter().filter(|e| e.diagnostic.code.starts_with('E'));
            errors.map(|e| e.diagnostic.code).collect::<Vec<_>>()
        };
        let found = eval(source).map_err(codes);
        assert_eq!(found, Err(vec!["E0803"]), "{source}");
        let validated = checked(source).validate(&Limits::default());
        let validated = validated.map(|_| ()).map_err(codes);
        assert_eq!(validated, Err(vec!["E0803"]), "{source}");
    }
}

/// Asserts that each program gives `out` the numbers in `expected`.
fn all_give(sources: &[&str], expected: &[i64]) {
    let expected = Value::List(expected.iter().copied().map(Value::Int).collect());
    for source in sources {
        match eval(source) {
            Ok(value) => assert_eq!(value, expected, "{source}"),
            Err(errors) => panic!("{source}\n{errors}"),
        }
    }
}

/// Returns the fewest steps that evaluate `source`.
fn steps(source: &str) -> u64 {
    let checked = checked(source);
    let evaluates = |steps: u64| {
        let mut limits = Limits::default();
        limits.steps = steps;
        checked.eval(&limits).is_ok()
    };
    let (mut low, mut high) = (0, 100_000);
    assert!(evaluates(high), "{source}");
    while low + 1 < high {
        let middle = low + (high - low) / 2;
        if evaluates(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

#[test]
fn an_annotated_parameter_type_checks_the_argument() {
    all_refused(&[
        "let f: Fn(Pos) -> Int = fn(n: Int) = 10 - n\nout = [f(0)]",
        "let f: Handler = plain\nout = [f(0)]",
        "let f: Fn(Pos) -> Int = plain\nlet g = f\nout = [g(0)]",
        "let f: Fn(Int, Pos) -> Int = fn(a: Int, b: Int) = a + b\nout = [f(0, 0)]",
        "let f: Fn(Box<Pos>) -> Int = content\nout = [f(zero)]",
        "let f: Fn(Box<Pos>) -> Int = fn(b) = b.v\nout = [f(zero)]",
        "let f: Fn(List<Pos>) -> Int = fn(l: List<Int>) = len(l)\nout = [f([1, 0])]",
        "fn use(f: Fn(Pos) -> Int, n: Int) -> Int = f(n)\nout = [use(plain, 0)]",
        "fn g() -> Int = let f: Fn(Pos) -> Int = plain in f(0)\nout = [g()]",
    ]);
}

#[test]
fn an_annotated_result_type_checks_the_result() {
    all_refused(&[
        "let f: Fn(Int) -> Pos = plain\nout = [f(0)]",
        "let f: Fn(Int) -> Pos = fn(n: Int) -> Int = n\nout = [f(0)]",
        "let f: Fn(Int) -> Pos = fn(n) = n\nout = [f(0)]",
        "let f: Fn(Int) -> Box<Pos> = boxed\nout = [f(0).v]",
        "let f: Fn(Int) -> Box<Pos> = fn(n) = zero\nout = [f(0).v]",
        "let f: Fn(Int) -> List<Box<Pos>> = fn(n) = [zero]\nout = [len(f(0))]",
        "fn use(f: Fn(Int) -> Box<Pos>) -> Int = f(0).v\nout = [use(fn(n) = zero)]",
        "fn use(f: Fn(Int) -> Pos) -> Int = f(0)\nout = [use(plain)]",
    ]);
}

#[test]
fn a_function_from_any_expression_is_held_to_its_type() {
    all_refused(&[
        "let fs: List<Fn(Pos) -> Int> = [plain]\nout = [fs[0](0)]",
        "let fs: Map<Str, Fn(Pos) -> Int> = { k = plain }\nout = [values(fs)[0](0)]",
        "let f: Option<Fn(Pos) -> Int> = plain\nout = [(f ?? strict)(1), match f { none => 1, g => g(0) }]",
        "fn made(by: Int) -> Fn(Int) -> Pos = fn(n: Int) -> Int = n + by\nout = [made(0)(0)]",
        "fn made(by: Int) -> Fn(Pos) -> Int = fn(n: Int) = n + by\nout = [made(1)(0)]",
        "let f: Fn(Int) -> Fn(Pos) -> Int = fn(n) = plain\nout = [f(0)(0)]",
    ]);
}

#[test]
fn a_built_in_function_holds_its_argument_to_its_type() {
    let f = "let f: Fn(Pos) -> Int = plain\n";
    let is = "let is: Fn(Pos) -> Bool = fn(n: Int) = true\n";
    for call in [
        "map([0], f)",
        "[0].map(f)",
        "sortBy([0, 1], f)",
        "filter([0], is)",
        "[if any([0], is) { 1 } else { 0 }]",
        "[if all([0], is) { 1 } else { 0 }]",
        "[fold([0], 1, fold2)]",
        "values(mapValues({ k = 0 }, two))",
        "values(filterMap({ k = 0 }, isTwo))",
    ] {
        all_refused(&[&format!(
            "{f}{is}let fold2: Fn(Int, Pos) -> Int = fn(a: Int, n: Int) = a\n\
             let two: Fn(Str, Pos) -> Int = fn(k: Str, n: Int) = n\n\
             let isTwo: Fn(Str, Pos) -> Bool = fn(k: Str, n: Int) = true\nout = {call}"
        )]);
    }
    all_refused(&["let f: Fn(Int) -> Pos = plain\nout = map([0], f)"]);
}

#[test]
fn a_predicate_holds_the_functions_that_it_calls_to_their_types() {
    all_refused(&[
        "let f: Fn(Pos) -> Bool = fn(n: Int) = true\nfn fits(n: Int) -> Bool = f(n)\n\
         let n: Int where fits = 0\nout = [n]",
    ]);
}

#[test]
fn a_value_that_fits_the_type_passes() {
    all_give(
        &[
            "let f: Fn(Pos) -> Pos = plain\nout = [f(1)]",
            "let f: Fn(Box<Pos>) -> Box<Pos> = fn(b) = b\nout = [f({ v = 1 }).v]",
            "let f: Fn(Pos) -> Int = strict\nout = map([1], f)",
            "fn use(f: Fn(Int) -> Pos) -> Int = f(1)\nout = [use(fn(n) = n)]",
        ],
        &[1],
    );
}

#[test]
fn a_type_that_replaces_another_or_is_inferred_asks_for_nothing_more() {
    let f = "let f: Fn(Pos) -> Int = plain\n";
    for call in [
        "[f][0](0)",
        "(if yes { f } else { plain })(0)",
        "app(f, 0)",
        "(let g: Fn(Int) -> Int = f in g(0))",
    ] {
        all_give(&[&format!("{f}out = [{call}]")], &[0]);
        let own = "let f: Fn(Int) -> Int = strict\n";
        all_refused(&[&format!("{own}out = [{call}]")]);
    }
}

#[test]
fn a_function_name_asks_only_what_the_function_declares() {
    all_give(
        &["struct Holder { f: FnName<Fn(Pos) -> Pos> }\n\
           let h: Holder = { f = plain }\nout = [plain(0)]"],
        &[0],
    );
}

#[test]
fn a_host_function_is_held_to_the_type_of_the_value() {
    let run = |ty: &str| {
        let mut builder = HostBuilder::new(MemoryLoader::new().with_file(
            "app/main.stav",
            format!(
                "import \"ns/text\" as text\nstruct Root {{ out: Int }}\n\
                 let f: {ty} = text.words\nout = f(\"ab\")\n"
            ),
        ));
        builder
            .module("ns/text")
            .function("words", HostFn::new(|s: String| Ok(s.len() as i64)));
        let host = builder.build().expect("the host is valid");
        let checked = check(&host, &root()).unwrap_or_else(|errors| panic!("{errors}"));
        let result = checked.eval(&Limits::default());
        result
            .map(|evaluated| evaluated.value().get("out").cloned())
            .map_err(|errors| errors.iter().next().map(|e| e.diagnostic.code))
    };
    assert_eq!(run("Fn(Str) -> Int"), Ok(Some(Value::Int(2))));
    assert_eq!(
        run("Fn(Str where 1..) -> Int where 1.."),
        Ok(Some(Value::Int(2)))
    );
    assert_eq!(run("Fn(Str where 3..) -> Int"), Err(Some("E0803")));
    assert_eq!(run("Fn(Str) -> Int where 3.."), Err(Some("E0803")));
}

#[test]
fn the_error_names_the_type_that_asks() {
    let errors = |source: &str| {
        let errors = eval(source).expect_err("the value is refused");
        errors.to_string()
    };
    insta::assert_snapshot!(
        "function_type_argument",
        errors("let f: Fn(Int, Pos) -> Int = fn(a: Int, b: Int) = a + b\nout = [f(1, 0)]")
    );
    insta::assert_snapshot!(
        "function_type_result",
        errors("let f: Fn(Int) -> Pos = plain\nout = [f(0)]")
    );
    insta::assert_snapshot!(
        "function_type_of_a_lambda",
        errors("let f: Fn(Pos) -> Int = fn(n) = n\nout = [f(0)]")
    );
    insta::assert_snapshot!(
        "function_type_built_in",
        errors("let f: Fn(Pos) -> Int = plain\nout = map([1, 0], f)")
    );
}

#[test]
fn a_check_that_the_function_makes_itself_is_charged_once() {
    let slow = "fn slow(n: Int) -> Bool = fold(range(0, 100), true, fn(ok, i) = ok)\n\
                type Slow = Int where slow\n";
    let run = |declared: &str, asked: &str| {
        steps(&format!("{slow}let f: {asked} = {declared}\nout = [f(1)]"))
    };
    let own = run("fn(n: Slow) -> Slow = n", "Fn(Int) -> Int");
    assert_eq!(run("fn(n: Slow) -> Slow = n", "Fn(Slow) -> Slow"), own);
    let free = run("fn(n: Int) -> Int = n", "Fn(Int) -> Int");
    assert_eq!(run("fn(n: Int) -> Int = n", "Fn(Slow) -> Slow"), own);
    assert!(own > free + 200, "{free} then {own}");
}
