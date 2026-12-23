//! Checks that the refinements inside a value hold on every path that gives
//! it a type, and that no path checks a value again for the same type.

use stav::{
    Arg, AttrPath, CallOptions, Checked, Diagnostics, Host, HostBuilder, HostFn, HostValue,
    HostValues, ImportRoot, Limits, MemoryLoader, Param, RootSpec, Signature, StavTy, StavType,
    Value, check,
};

const NAMES: &str = "\
type Key = Str where nonEmpty
type Pick = nothing | one(site: Site) | many(ports: List<Int where 1..>)
let site: Site = Site { port = 1 }
let sites: List<Site> = []
let pick: Pick = nothing
";

/// A struct of the host whose fields have refinements.
struct Site(Value);

impl StavType for Site {
    fn ty() -> StavTy {
        StavTy::nominal::<Site>("Site")
    }

    fn declaration() -> Option<String> {
        Some(
            "struct Site {\n  port: Int where 1..\n  tags: List<Key> = []\n  \
             ports: Map<Key, Int> = {}\n}\n"
                .to_owned(),
        )
    }

    fn from_stav(_: HostValue) -> Result<Self, String> {
        Err("no function takes a `Site`".to_owned())
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(HostValue::Data(self.0))
    }
}

fn root() -> RootSpec {
    RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    )
}

fn program(source: &str) -> Result<Checked, Diagnostics> {
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    check(&Host::new(loader), &root())
}

fn checked(source: &str) -> Checked {
    program(source).unwrap_or_else(|errors| panic!("{source}\ndoes not check:\n{errors}"))
}

fn codes<T>(result: Result<T, Diagnostics>) -> Vec<&'static str> {
    result.err().map_or_else(Vec::new, |errors| {
        errors.iter().map(|e| e.diagnostic.code).collect()
    })
}

fn site(port: i64, tag: &str, key: &str) -> Value {
    Value::Map(vec![
        ("port".to_owned(), Value::Int(port)),
        (
            "tags".to_owned(),
            Value::List(vec![Value::Str(tag.to_owned())]),
        ),
        (
            "ports".to_owned(),
            Value::Map(vec![(key.to_owned(), Value::Int(1))]),
        ),
    ])
}

fn variant(name: &str, field: &str, value: Value) -> Value {
    Value::Variant {
        ty: "Pick".to_owned(),
        name: name.to_owned(),
        fields: Some(vec![(field.to_owned(), value)]),
    }
}

/// Builds a host whose module `ns/names` has the declarations of `NAMES` and
/// a function `find`, which returns `found`.
fn names(source: &str, found: Value) -> Host {
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/names")
        .source(NAMES)
        .ty::<Site>()
        .function("find", HostFn::new(move || Ok(Site(found.clone()))));
    builder.build().expect("the host is valid")
}

const READS: &str = "import \"ns/names\" as names\n\
                     struct Root { n: Int = names.site.port + len(names.sites), \
                     pick: names.Pick = names.pick }\n";

#[test]
fn a_host_value_holds_the_refinements_of_the_fields_inside_it() {
    let host = names(READS, Value::None);
    let checked = check(&host, &root()).expect("the program checks");
    let given = |name: &str, value: Value| {
        let values = HostValues::new().with("ns/names", name, value);
        codes(checked.eval_with(&Limits::default(), &values))
    };
    let bad = [site(0, "a", "a"), site(1, "", "a"), site(1, "a", "")];
    assert!(given("site", site(1, "a", "a")).is_empty());
    assert!(given("sites", Value::List(vec![site(1, "a", "a")])).is_empty());
    assert!(given("pick", variant("one", "site", site(1, "a", "a"))).is_empty());
    for bad in bad {
        assert_eq!(given("site", bad.clone()), ["E0803"], "{bad:?}");
        let sites = Value::List(vec![site(1, "a", "a"), bad.clone()]);
        assert_eq!(given("sites", sites), ["E0803"], "{bad:?}");
        let pick = variant("one", "site", bad.clone());
        assert_eq!(given("pick", pick), ["E0803"], "{bad:?}");
    }
    let ports = |port| variant("many", "ports", Value::List(vec![Value::Int(port)]));
    assert!(given("pick", ports(1)).is_empty());
    assert_eq!(given("pick", ports(0)), ["E0803"]);
}

#[test]
fn the_result_of_a_host_function_holds_the_refinements_of_its_fields() {
    let source = "import \"ns/names\" as names\nstruct Root { n: Int = names.find().port }\n";
    let result = |found: Value| {
        let checked = check(&names(source, found), &root()).expect("the program checks");
        codes(checked.eval(&Limits::default()))
    };
    assert!(result(site(1, "a", "a")).is_empty());
    assert_eq!(result(site(0, "a", "a")), ["E0803"]);
    assert_eq!(result(site(1, "a", "")), ["E0803"]);
}

#[test]
fn an_argument_from_the_host_holds_the_refinements_of_its_fields() {
    let checked = checked(
        "struct Site { port: Int where 1.. }\nstruct Root { n: Int = 0 }\n\
         fn port(sites: List<Site>) -> Int = len(sites)\n",
    );
    let program = checked
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let port = program
        .function_dyn(
            "port",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`port` takes a list");
    let call = |port_given: i64| {
        let site = Value::Map(vec![("port".to_owned(), Value::Int(port_given))]);
        port.call(
            &CallOptions::default(),
            vec![Arg::Value(Value::List(vec![site]))],
        )
    };
    assert_eq!(call(1).expect("the port is in the range"), Value::Int(1));
    let errors = call(0).expect_err("the port is outside the range");
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0803");
}

/// Declarations for programs that give a value a type with more refinements
/// than the type it was built for.
const TYPES: &str = "\
type Pos = Int where 1..
type Key = Str where nonEmpty
type Named = Key
struct Box<T> { v: T }
struct Two<A, B> { a: A, b: B }
type Tree<T> = leaf(v: T) | pair(left: Box<T>, right: Box<T>)
fn wrap<T>(v: T) -> Box<T> = Box { v = v }
fn slow(n: Int) -> Bool = fold(range(0, 100), true, fn(ok, i) = ok)
struct Root { n: Int = 0 }
";

/// Returns the errors of evaluating a program with the declarations of
/// `TYPES`, after checking that validation finds the same ones.
#[track_caller]
fn errors(source: &str) -> Vec<&'static str> {
    let checked = checked(&format!("{TYPES}{source}\n"));
    let found = codes(checked.eval(&Limits::default()));
    assert_eq!(
        codes(checked.validate(&Limits::default())),
        found,
        "{source}"
    );
    found
}

/// Returns the fewest steps that evaluate a program with the declarations
/// of `TYPES`.
fn steps(source: &str) -> u64 {
    let checked = checked(&format!("{TYPES}{source}\n"));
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
fn a_type_with_more_refinements_checks_the_value_that_it_is_given_to() {
    let kinds = [
        ("Result<Int, Str>", "Result<Pos, Str>", "ok(0)", "ok(1)"),
        (
            "Result<Int, Str>",
            "Result<Int, Key>",
            "err(\"\")",
            "err(\"a\")",
        ),
        (
            "Result<Map<Str, Int>, Str>",
            "Result<Map<Key, Int>, Str>",
            "ok({ \"\" = 1 })",
            "ok({ a = 1 })",
        ),
        (
            "Result<List<Int>, Str>",
            "Result<List<Int> where nonEmpty, Str>",
            "ok([])",
            "ok([1])",
        ),
        ("Box<Int>", "Box<Pos>", "Box { v = 0 }", "Box { v = 1 }"),
        (
            "Box<Box<Str>>",
            "Box<Box<Named>>",
            "Box { v = Box { v = \"\" } }",
            "Box { v = Box { v = \"a\" } }",
        ),
        (
            "Option<Box<Option<Int>>>",
            "Option<Box<Option<Pos>>>",
            "Box { v = 0 }",
            "Box { v = none }",
        ),
        (
            "List<Two<Int, Str>>",
            "List<Two<Int, Key>>",
            "[Two { a = 0, b = \"a\" }, Two { a = 0, b = \"\" }]",
            "[Two { a = 0, b = \"a\" }]",
        ),
        (
            "Map<Str, Tree<Int>>",
            "Map<Str, Tree<Pos>>",
            "{ a = pair(left = Box { v = 1 }, right = Box { v = 0 }) }",
            "{ a = pair(left = Box { v = 1 }, right = Box { v = 1 }), b = leaf(v = 1) }",
        ),
    ];
    let paths = [
        "let b: NEW = a",
        "let b = let c: NEW = a in 1",
        "if true { let b: NEW = a }",
        "fn f(x: NEW) -> Int = 1\nlet b = f(a)",
        "fn f(x: OLD) -> NEW = x\nlet b = f(a)",
        "let b = (fn(x: NEW) = 1)(a)",
        "let b = map([a], fn(x: OLD) -> NEW = x)",
        "struct S { x: NEW }\nlet b = S { x = a }",
        "type P = p(x: NEW) | q\nlet b = P.p(x = a)",
        "let b: Two<Int, List<NEW>> = Two { a = 1, b = [a] }",
    ];
    for (old, new, bad, good) in kinds {
        for path in paths {
            let source = |value: &str| {
                let path = path.replace("OLD", old).replace("NEW", new);
                format!("let a: {old} = {value}\n{path}")
            };
            assert_eq!(errors(&source(bad)), ["E0803"], "{}", source(bad));
            assert!(errors(&source(good)).is_empty(), "{}", source(good));
        }
    }
}

#[test]
fn a_value_that_a_function_builds_for_another_type_is_checked() {
    assert_eq!(errors("let b: Box<Pos> = wrap(0)"), ["E0803"]);
    assert!(errors("let b: Box<Pos> = wrap(1)").is_empty());
    let retried = "fn f(r: Result<Int, Str>) -> Result<Int, Key> = ok(try r)\n";
    assert_eq!(errors(&format!("{retried}let b = f(err(\"\"))")), ["E0803"]);
    assert!(errors(&format!("{retried}let b = f(err(\"a\"))")).is_empty());
    let parsed = "let b: Result<Int, Str where ..=1> = parseJson(\"x\")";
    assert_eq!(errors(parsed), ["E0803"]);
}

#[test]
fn a_generic_type_keeps_the_refinements_of_its_declaration() {
    let bag = "struct Bag<T> { items: List<T> where nonEmpty }\n";
    assert_eq!(
        errors(&format!("{bag}let b: Bag<Int> = Bag {{ items = [] }}")),
        ["E0803"]
    );
    assert!(errors(&format!("{bag}let b: Bag<Int> = Bag {{ items = [1] }}")).is_empty());
}

#[test]
fn a_value_is_not_checked_again_for_the_refinements_it_was_built_with() {
    let slow = "type Slow = Int where slow\n";
    let plain = steps(&format!(
        "{slow}let a: Box<Slow> = Box {{ v = 1 }}\nlet b = a"
    ));
    for ty in [
        "Box<Slow>",
        "Box<Int where slow>",
        "Box<Int where 1..>",
        "Box<Int>",
    ] {
        let source = format!("{slow}let a: Box<Slow> = Box {{ v = 1 }}\nlet b: {ty} = a");
        assert!(steps(&source) < plain + 5, "{ty}");
    }

    let two = "let a: Two<Int where slow, Str> = Two { a = 1, b = \"b\" }\n";
    assert!(
        steps(&format!("{two}let b: Two<Int where slow, Key> = a"))
            < steps(&format!("{two}let b = a")) + 5
    );
    let boxed = "let a: Box<Two<Int where slow, Str>> = Box { v = Two { a = 1, b = \"b\" } }\n";
    assert!(
        steps(&format!("{boxed}let b: Box<Two<Int where slow, Key>> = a"))
            < steps(&format!("{boxed}let b = a")) + 5
    );
    let new = "let a: Box<Int> = Box { v = 1 }\n";
    assert!(steps(&format!("{new}let b: Box<Slow> = a\n{slow}")) > 100 + steps(new));
}

#[test]
fn a_result_is_checked_only_for_the_type_that_the_function_declares() {
    let kept = "let p: Box<Pos> = Box { v = 1 }\nlet z: Box<Int> = Box { v = 0 }\n";
    for source in [
        "fn f(p: Result<Int, Key>, q: Result<Int, Str>) -> Result<Int, Str> = \
         let v = try q in p\nlet a = f(ok(1), err(\"\"))",
        "fn f(p: Box<Pos>, z: Box<Int>) -> Box<Int> = \
         let x = if false { p } else { z } in x\nlet a = f(p, z)",
        "fn f(p: Box<Pos>, z: Box<Int>) -> List<Box<Int>> = \
         let x = flatten([[p], [z]]) in x\nlet a = f(p, z)",
        "fn f(p: Map<Str, Box<Pos>>, z: Map<Str, Box<Int>>) -> Map<Str, Box<Int>> = \
         let x = union(p, z) in x\nlet a = f({ p = p }, { z = z })",
        "let a = map([true, false], fn(first) = if first { p } else { z })",
        "let a = map([p, z], fn(x) = x.v == 0)",
    ] {
        assert!(errors(&format!("{kept}{source}")).is_empty(), "{source}");
    }
}

#[test]
fn a_call_checks_its_result_once() {
    let old = "type Slow = Int where slow\nlet a: Two<Int, Int> = Two { a = 1, b = 1 }\n";
    let once = steps(&format!("{old}let b: Two<Int, Slow> = a")) - steps(old);
    for (parameters, ty) in [("", "Two<Int, Slow>"), ("<T>", "Two<T, Slow>")] {
        let call = |result: &str| {
            steps(&format!(
                "{old}fn h{parameters}(x: {ty}) -> {result}\nlet b = h(a)"
            ))
        };
        let taken = call(&format!("{ty} = x")) - call("Int = 1");
        assert!(taken < once + once / 2, "{ty}: {taken} and {once}");
    }
}

#[test]
fn a_predicate_checks_its_arguments_as_a_call_does() {
    let accepts = "fn accepts(n: Int, m: Map<Key, Int>, l: List<Pos>, k: Key) -> Bool = true\n";
    for (args, expected) in [
        ("{ a = 1 }, [1], \"a\"", &[][..]),
        ("{ \"\" = 1 }, [1], \"a\"", &["E0803"]),
        ("{ a = 1 }, [0], \"a\"", &["E0803"]),
        ("{ a = 1 }, [1], \"\"", &["E0803"]),
    ] {
        for program in [
            format!("let x: Int where accepts({args}) = 1"),
            format!("struct S {{ n: Int where accepts({args}) = 1 }}\nlet s = S {{}}"),
        ] {
            assert_eq!(
                errors(&format!("{accepts}{program}")),
                expected,
                "{program}"
            );
        }
    }
}

#[test]
fn a_predicate_checks_the_value_that_it_judges() {
    let small = "fn small(n: Pos) -> Bool = 10 / n > 1\n";
    assert_eq!(
        errors(&format!("{small}let x: Int where small = 0")),
        ["E0803"]
    );
    assert!(errors(&format!("{small}let x: Int where small = 2")).is_empty());
    let boxed = "fn small(b: Box<Pos>) -> Bool = 10 / b.v > 1\n";
    let old = "let a: Box<Int> = Box { v = 0 }\n";
    assert_eq!(
        errors(&format!("{boxed}{old}let x: Box<Int> where small = a")),
        ["E0803"]
    );
}

#[test]
fn a_value_that_a_predicate_refuses_hides_no_other_error() {
    let source = "fn small(n: Int where 1..) -> Bool = n < 9\n\
                  struct Root { a: Int where small = 1, b: Int where 1.. = 1 }\na = 0\nb = 0\n";
    let checked = checked(source);
    assert_eq!(codes(checked.eval(&Limits::default())), ["E0803", "E0803"]);
    assert_eq!(
        codes(checked.validate(&Limits::default())),
        ["E0803", "E0803"]
    );
}

#[test]
fn a_predicate_whose_parameter_leads_back_to_it_is_a_cycle() {
    for source in [
        "fn a(n: Int where a) -> Bool = true",
        "fn a(n: Int where b) -> Bool = true\nfn b(n: Int where a) -> Bool = true",
        "fn a(n: Int, m: List<Int where a([])>) -> Bool = true",
        "type A = Int where a\nfn a(n: A) -> Bool = true",
        "fn a(n: Int) -> Bool = let b: Box<Int where a> = Box { v = n } in true",
        "struct S { n: Int where a(S {}) = 1 }\nfn a(n: Int, s: S) -> Bool = true",
    ] {
        let found = codes(program(&format!(
            "struct Box<T> {{ v: T }}\nstruct Root {{ n: Int = 0 }}\n{source}\n"
        )));
        assert!(found.contains(&"E0610"), "{source}: {found:?}");
    }
}

#[test]
fn a_predicate_does_not_repeat_the_checks_of_the_type_it_belongs_to() {
    let steps_of = |parameter: &str| {
        steps(&format!(
            "type Slow = Int where slow\nfn small(n: {parameter}) -> Bool = n < 9\n\
             let x: Slow where small = 1"
        ))
    };
    assert_eq!(steps_of("Slow"), steps_of("Int") + 1);
}

#[test]
fn a_value_is_not_checked_again_for_what_a_predicate_checked() {
    let plain = steps("");
    let once = steps("let x: Int where slow = 1") - plain;
    for refinement in ["f && slow", "slow && f", "g && slow", "f && g && slow"] {
        let source = format!(
            "fn f(n: Int where slow) -> Bool = true\nfn g(n: Int where f) -> Bool = true\n\
             let x: Int where {refinement} = 1"
        );
        let taken = steps(&source) - plain;
        assert!(taken < once + once / 2, "{refinement}: {taken} and {once}");
    }
    let mut chain = "fn f0(n: Int where slow) -> Bool = true\n".to_owned();
    for i in 1..=16 {
        chain.push_str(&format!(
            "fn f{i}(n: Int where f{} && slow) -> Bool = true\n",
            i - 1
        ));
    }
    let taken = steps(&format!("{chain}let x: Int where f16 && slow = 1")) - plain;
    assert!(taken < 2 * once, "{taken} and {once}");
}

#[test]
fn overlapping_selections_check_an_attribute_once() {
    let source = "struct Inner { n: Int where slow = 1, m: Map<Str where nonEmpty, Int> = {} }\n\
                  fn slow(n: Int) -> Bool = fold(range(0, 100), true, fn(ok, i) = ok)\n\
                  struct Root { inner: Inner = {} }\n";
    let evaluate = |source: &str, paths: &[AttrPath], steps: u64| {
        let mut limits = Limits::default();
        limits.steps = steps;
        checked(source).eval_selected(&limits, &HostValues::new(), paths)
    };
    let all = [
        AttrPath::new(["inner", "m"]),
        AttrPath::root(),
        AttrPath::new(["inner"]),
        AttrPath::new(["inner", "n"]),
        AttrPath::root(),
    ];
    let bad = format!("{source}inner.m = {{ \"\" = 1 }}\ninner.n = 2\n");
    for paths in [&all[..1], &all[1..2], &all[..], &all[2..4]] {
        assert_eq!(
            codes(evaluate(&bad, paths, 100_000)),
            ["E0803"],
            "{paths:?}"
        );
    }
    let fewest = |paths: &[AttrPath]| {
        (1..10_000)
            .find(|&steps| evaluate(source, paths, steps).is_ok())
            .expect("the program evaluates")
    };
    assert_eq!(fewest(&all), fewest(&all[1..2]));
}

#[test]
fn a_record_update_is_checked_for_the_type_of_the_value_it_updates() {
    let kept = "let a: Box<Int> = Box { v = 1 }\nlet b: Box<Pos> = a\n";
    assert_eq!(
        errors(&format!("{kept}let c = b with {{ v = 0 }}")),
        ["E0803"]
    );
    for source in [
        "let c = b with { v = 2 }",
        "let c = a with { v = 0 }",
        "let p: Box<Pos> = Box { v = 1 }\nlet w: Box<Int> = p\nlet c = w with { v = 0 }",
        "fn same<T>(b: Box<T>) -> Box<T> = b with { v = b.v }\nlet c: Box<Pos> = same(b)",
    ] {
        assert!(errors(&format!("{kept}{source}")).is_empty(), "{source}");
    }
    let widened = "let p: Box<Pos> = Box { v = 1 }\nlet w: Box<Int> = p\n\
                   let c: Box<Pos> = w with { v = 0 }";
    assert_eq!(errors(widened), ["E0803"]);
    let pair = "let p: Two<Int, Int> = Two { a = 0, b = 1 }\n\
                let q: Two<Int, Pos> = p\nlet r = q with { a = 5 }\n";
    assert!(errors(&format!("{pair}let s: Two<Pos, Pos> = r")).is_empty());
}

/// Returns the errors of evaluating a program with the declarations of
/// `TYPES`, and fails when it takes far longer than a walk that visits each
/// value once.
#[track_caller]
fn quick_errors(source: String) -> Vec<&'static str> {
    let (send, receive) = std::sync::mpsc::channel();
    let shown = source.lines().rev().take(3).collect::<Vec<_>>().join("\n");
    std::thread::spawn(move || {
        let checked = checked(&format!("{TYPES}{source}\n"));
        let _ = send.send(codes(checked.eval(&Limits::default())));
    });
    receive
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap_or_else(|_| panic!("the evaluation does not end in time:\n{shown}"))
}

#[test]
fn a_value_shared_many_times_is_checked_within_the_step_limit() {
    let types = [
        ("Pair<X>", "Pair { a = v, b = v }"),
        ("List<X>", "[v, v]"),
        ("Map<Str, X>", "{ a = v, b = v }"),
        (
            "Tree<X>",
            "pair(left = Box { v = v }, right = Box { v = v })",
        ),
        ("Pair<Option<X>>", "Pair { a = v, b = v }"),
        ("Pair<X> where any", "Pair { a = v, b = v }"),
    ];
    let levels = [
        (10, "1", &[][..]),
        (10, "0", &["E0803"]),
        (40, "1", &["E0611"]),
    ];
    for ((ty, value), (levels, leaf, expected)) in
        types.iter().flat_map(|ty| levels.map(|level| (*ty, level)))
    {
        let mut shared =
            "struct Pair<T> { a: T, b: T }\ntype O0 = Int\ntype N0 = Pos\nlet v0: O0 = LEAF\n"
                .to_owned();
        for i in 1..=levels {
            let below = i - 1;
            let plain = ty.replace(" where any", "");
            shared.push_str(&format!(
                "type O{i} = {}\ntype N{i} = {}\nlet v{i}: O{i} = {}\n",
                plain.replace('X', &format!("O{below}")),
                ty.replace('X', &format!("N{below}"))
                    .replace("any", &format!("any{i}")),
                value
                    .replace("= v", &format!("= v{below}"))
                    .replace("[v, v]", &format!("[v{below}, v{below}]")),
            ));
            shared.push_str(&format!("fn any{i}(x: O{i}) -> Bool = true\n"));
        }
        for path in [
            "let w: NEW = v",
            "fn f(x: NEW) -> Int = 1\nlet w = f(v)",
            "fn f(x: OLD) -> NEW = x\nlet w = f(v)",
            "struct S { x: NEW = v }\nlet w = S {}",
            "fn f<T>(x: Pair<T>, y: NEW) -> Pair<T> = x\nlet w = f(Pair { a = 1, b = 1 }, v)",
            "let u: Box<OLD> = Box { v = v }\nlet w: Box<NEW> = u with { v = v }",
        ] {
            let path = path
                .replace("= v\n", &format!("= v{levels}\n"))
                .replace("v)", &format!("v{levels})"))
                .replace("{ v = v }", &format!("{{ v = v{levels} }}"))
                .replace("= v }", &format!("= v{levels} }}"))
                .replace("OLD", &format!("O{levels}"))
                .replace("NEW", &format!("N{levels}"));
            let path = match path.strip_suffix("= v") {
                Some(start) => format!("{start}= v{levels}"),
                None => path,
            };
            let source = format!("{shared}{path}").replace("LEAF", leaf);
            assert_eq!(quick_errors(source), expected, "{ty}: {path}");
        }
    }
}

#[test]
fn an_argument_that_a_call_returns_is_checked_as_any_other_result() {
    let old = "type Slow = Int where slow\nlet a: Two<Int, Int> = Two { a = 1, b = 1 }\n";
    let once = steps(&format!("{old}let b: Two<Int, Slow> = a")) - steps(old);
    for (parameters, ty) in [("", "Two<Int, Slow>"), ("<T>", "Two<T, Slow>")] {
        let call = |result: &str| {
            steps(&format!(
                "{old}fn h{parameters}(x: {ty}) -> {result}\nlet b = h(a)"
            ))
        };
        let taken = call(&format!("{ty} = x")) - call("Int = 1");
        assert!(
            (once..once + 10).contains(&taken),
            "{ty}: {taken} and {once}"
        );
    }
    let wider = "fn h(x: Two<Int, Int>, y: Two<Int, Pos>) -> Two<Int, Pos> = x\n\
                 let a: Two<Int, Int> = Two { a = 1, b = 0 }\n\
                 let b = h(a, Two { a = 1, b = 1 })";
    assert_eq!(errors(wider), ["E0803"]);
}

#[test]
fn what_a_predicate_checks_inside_a_value_is_not_checked_again() {
    let plain = steps("");
    let once = steps("let x: Int where slow = 1") - plain;
    let taken = steps(
        "type P = Int where slow\nfn p(n: P) -> Bool = true\n\
         fn f(xs: List<Int where p>) -> Bool = true\ntype B = List<P> where f\n\
         fn q(xs: B) -> Bool = true\n\
         fn g(xs: List<List<Int> where q>) -> Bool = true\nlet x: List<B> where g = [[1]]",
    ) - plain;
    assert!(taken < once + once / 2, "{taken} and {once}");
}
