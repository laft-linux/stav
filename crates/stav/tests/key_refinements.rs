//! Checks that the refinement of the key type of a map holds for its keys
//! wherever the refinement of an element type holds for the elements of a
//! list.

use stav::{
    Arg, CallOptions, Checked, Diagnostics, Host, HostModule, HostValues, ImportRoot, Limits,
    MemoryLoader, Param, RootSpec, Signature, Span, Value, check,
};

const KEY: &str = "type Key = Str where nonEmpty\n";

fn checked(source: &str) -> Checked {
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let mut host = Host::new(loader);
    host.host_modules = vec![HostModule {
        path: "ns/names".to_owned(),
        source: format!("{KEY}let list: List<Key> = []\nlet map: Map<Key, Int> = {{}}\n"),
    }];
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &root).unwrap_or_else(|errors| panic!("{source}\ndoes not check:\n{errors}"))
}

fn found(errors: &Diagnostics) -> Vec<(&'static str, Span)> {
    errors
        .iter()
        .map(|e| (e.diagnostic.code, e.diagnostic.span))
        .collect()
}

fn eval_errors(source: &str) -> Vec<(&'static str, Span)> {
    match checked(source).eval(&Limits::default()) {
        Ok(_) => panic!("{source}\nevaluates"),
        Err(errors) => found(&errors),
    }
}

/// Each program uses `T` for a collection type and `V` for a value of it.
const EXPRESSIONS: [(&str, &str); 17] = [
    ("argument", "fn f(x: T) -> Int = 1\nn = f(V)"),
    ("named argument", "fn f(x: T) -> Int = 1\nn = f(x = V)"),
    ("parameter default", "fn f(x: T = V) -> Int = 1\nn = f()"),
    ("result", "fn f() -> T = V\nn = len(f())"),
    ("lambda parameter", "n = (fn(x: T) = 1)(V)"),
    ("lambda result", "n = len((fn() -> T = V)())"),
    ("top-level let", "let x: T = V"),
    ("expression let", "n = let x: T = V in 1"),
    ("statement let", "if true { let x: T = V }"),
    ("payload", "type P = p(x: T) | q\nlet x = P.p(x = V)"),
    (
        "payload default",
        "type P = p(x: T = V) | q\nlet x: P = p()",
    ),
    ("struct literal", "struct S { x: T }\nlet s = S { x = V }"),
    ("struct default", "struct S { x: T = V }\nlet s = S {}"),
    (
        "record update",
        "struct S { x: T = E }\nlet s = S {}\nlet u = s with { x = V }",
    ),
    ("list element", "let x: List<T> = [E, V]"),
    ("map value", "let x: Map<Str, T> = { a = V }"),
    ("option", "let x: Option<T> = V"),
];

#[test]
fn an_expression_reports_a_key_as_it_reports_a_list_element() {
    for (name, program) in EXPRESSIONS {
        let source = |collection: &str, value: &str, empty: &str| {
            let program = program
                .replace("V", value)
                .replace("[E", &format!("[{empty}"))
                .replace("= E", &format!("= {empty}"));
            format!("struct Root {{ n: Int = 0 }}\n{program}\n{KEY}type T = {collection}\n")
        };
        let list = eval_errors(&source("List<Key>", r#"["", ""]"#, "[]"));
        let map = eval_errors(&source("Map<Key, Int>", r#"{""=100}"#, "{}"));
        assert_eq!(map.len(), 1, "{name}: {map:?}");
        assert_eq!(map[0].0, "E0803", "{name}");
        assert_eq!(map[0].1.start, list[0].1.start, "{name}");
        checked(&source("Map<Key, Int>", r#"{"a"=1}"#, "{}"))
            .eval(&Limits::default())
            .unwrap_or_else(|errors| panic!("{name}: {errors}"));
    }
}

#[test]
fn a_parsed_document_with_a_key_that_breaks_its_refinement_stops_evaluation() {
    let source = |collection: &str, call: &str| {
        format!(
            "struct Root {{ n: Int = 0 }}\n{KEY}struct S {{ x: {collection} }}\n\
             let parsed: Result<S, Str> = {call}\n"
        )
    };
    for (list, map) in [
        (
            r#"parseJson("{\"x\":[\"\"]}")"#,
            r#"parseJson("{\"x\":{\"\":1}}")"#,
        ),
        (
            r#"parseToml("x = [\"\"]")"#,
            r#"parseToml("x = { \"\" = 1 }")"#,
        ),
    ] {
        let list = eval_errors(&source("List<Key>", list));
        let map = eval_errors(&source("Map<Key, Int>", map));
        assert_eq!(list.len(), 1);
        assert_eq!(map.len(), 1);
        assert_eq!((list[0].0, map[0].0), ("E0803", "E0803"));
    }
    let whole = format!(
        "struct Root {{ n: Int = 0 }}\n{KEY}\
         let parsed: Result<Map<Key, Int>, Str> = parseJson(\"{{\\\"\\\":1}}\")\n"
    );
    assert_eq!(eval_errors(&whole)[0].0, "E0803");
}

#[test]
fn a_host_value_reports_a_key_as_it_reports_a_list_element() {
    let checked = checked(
        "import \"ns/names\" as names\nstruct Root { n: Int = len(names.list) + len(names.map) }\n",
    );
    let given = |name: &str, value: Value| {
        let values = HostValues::new().with("ns/names", name, value);
        match checked.eval_with(&Limits::default(), &values) {
            Ok(_) => panic!("`{name}` is accepted"),
            Err(errors) => found(&errors),
        }
    };
    let list = given("list", Value::List(vec![Value::Str(String::new())]));
    let map = given("map", Value::Map(vec![(String::new(), Value::Int(1))]));
    assert_eq!((list.len(), map.len()), (1, 1));
    assert_eq!((list[0].0, map[0].0), ("E0803", "E0803"));
}

#[test]
fn a_call_from_the_host_checks_the_keys_of_its_arguments() {
    let loader = MemoryLoader::new().with_file(
        "app/lib.stav",
        format!("{KEY}fn count(m: Map<Key, Int>) -> Int = len(m)\n"),
    );
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&Host::new(loader), &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let count = program
        .function_dyn(
            "count",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`count` takes a map");
    let call = |key: &str| {
        let map = Value::Map(vec![(key.to_owned(), Value::Int(1))]);
        count.call(&CallOptions::default(), vec![Arg::Value(map)])
    };
    assert_eq!(call("a").expect("the key is not empty"), Value::Int(1));
    let errors = call("").expect_err("the key is empty");
    assert_eq!(found(&errors)[0].0, "E0803");
}

#[test]
fn a_predicate_on_a_key_counts_against_the_step_limit() {
    let source = |entries: &str| {
        format!(
            "fn slow(k: Str) -> Bool = fold(range(0, 1000), true, fn(ok, i) = ok)\n\
             struct Root {{ m: Map<Str where slow, Int> = {{}} }}\nm = {{ {entries} }}\n"
        )
    };
    let mut limits = Limits::default();
    limits.steps = 10_000;
    assert!(checked(&source("a = 1")).eval(&limits).is_ok());
    let entries: Vec<String> = (0..20).map(|i| format!("k{i} = 1")).collect();
    match checked(&source(&entries.join(", "))).eval(&limits) {
        Ok(_) => panic!("the predicate runs for each key"),
        Err(errors) => assert_eq!(found(&errors)[0].0, "E0611"),
    }
}

#[test]
fn a_function_that_refines_a_key_it_builds_is_a_cycle() {
    for body in [
        "let m: Map<Str where ok, Int> = { a = 1 } in true",
        "let r: Result<Map<Str where ok, Int>, Str> = parseJson(\"{}\") in true",
    ] {
        let source = format!("fn ok(k: Str) -> Bool = {body}\nstruct Root {{ n: Int = 0 }}\n");
        let loader = MemoryLoader::new().with_file("app/main.stav", source);
        let root = RootSpec::new(
            "Root",
            vec!["app/main.stav".into()],
            vec![ImportRoot::new("app")],
        );
        match check(&Host::new(loader), &root) {
            Ok(_) => panic!("the predicate calls itself"),
            Err(errors) => assert_eq!(found(&errors)[0].0, "E0610"),
        }
    }
}
