//! The built-in `Result` and the `try` operator.

use stav::{
    Arg, CallOptions, Host, ImportRoot, Limits, MemoryLoader, Param, RootSpec, Severity, Signature,
    Value, check,
};

fn evaluate(source: &str) -> Value {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &root)
        .and_then(|checked| checked.eval(&Limits::default()))
        .map(|evaluated| evaluated.value().clone())
        .unwrap_or_else(|diagnostics| panic!("the program fails:\n{diagnostics}"))
}

fn errors(source: &str) -> stav::Diagnostics {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &root).expect_err("the program does not check")
}

#[test]
fn result_values_are_variants() {
    let source =
        "struct Root {\n  a: Result<Int, Str> = ok(1)\n  b: Result<Int, Str> = err(\"x\")\n}\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("a"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "ok".to_owned(),
            fields: Some(vec![("value".to_owned(), Value::Int(1))]),
        })
    );
    assert_eq!(
        root.get("b"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "err".to_owned(),
            fields: Some(vec![("error".to_owned(), Value::Str("x".to_owned()))]),
        })
    );
}

#[test]
fn a_result_payload_is_checked() {
    let errors = errors("struct Root { a: Result<Int, Str> = ok(\"x\") }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0401", "{errors}");
}

#[test]
fn a_function_type_argument_of_result_is_e0412() {
    let errors = errors("struct Root { a: Result<Fn(Int) -> Int, Str> }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0412", "{errors}");
}

#[test]
fn a_user_result_shadows_the_built_in_one() {
    let host = Host::new(MemoryLoader::new().with_file(
        "app/main.stav",
        "type Result = | ok | err\n\nstruct Root { a: Result = ok }\n",
    ));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = check(&host, &root).expect("the declaration shadows the built-in name");
    assert!(
        checked
            .warnings()
            .iter()
            .any(|warning| warning.diagnostic.code == "W0301"),
        "{:?}",
        checked.warnings()
    );
    let value = checked
        .eval(&Limits::default())
        .map(|evaluated| evaluated.value().clone())
        .expect("the root evaluates");
    assert_eq!(
        value.get("a"),
        Some(&Value::Variant {
            ty: "Result".to_owned(),
            name: "ok".to_owned(),
            fields: None,
        })
    );
}

#[test]
fn a_user_sum_with_ok_and_err_keeps_them() {
    let source = "type R = | ok | err\n\nstruct Root { a: R = ok, b: Result<Int, Str> = ok(1) }\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("a"),
        Some(&Value::Variant {
            ty: "R".to_owned(),
            name: "ok".to_owned(),
            fields: None,
        })
    );
    assert_eq!(
        root.get("b"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "ok".to_owned(),
            fields: Some(vec![("value".to_owned(), Value::Int(1))]),
        })
    );
}

#[test]
fn try_unwraps_ok_and_returns_err() {
    let source = "fn add(r: Result<Int, Str>, n: Int) -> Result<Int, Str> = ok((try r) + n)\n\n\
                  struct Root { a: Result<Int, Str> = add(ok(1), 2), b: Result<Int, Str> = add(err(\"x\"), 2) }\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("a"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "ok".to_owned(),
            fields: Some(vec![("value".to_owned(), Value::Int(3))]),
        })
    );
    assert_eq!(
        root.get("b"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "err".to_owned(),
            fields: Some(vec![("error".to_owned(), Value::Str("x".to_owned()))]),
        })
    );
}

#[test]
fn try_unwraps_an_option() {
    let source = "fn unwrap(o: Option<Int>) -> Option<Int> = try o\n\n\
                  struct Root { a: Option<Int> = unwrap(none), b: Option<Int> = unwrap(1) }\n";
    let root = evaluate(source);
    assert_eq!(root.get("a"), Some(&Value::None));
    assert_eq!(root.get("b"), Some(&Value::Int(1)));
}

#[test]
fn try_returns_before_the_rest_of_the_expression() {
    let source = "fn f(r: Result<Int, Str>) -> Result<Int, Str> = ok((try r) + 1 / 0)\n\n\
                  struct Root { a: Result<Int, Str> = f(err(\"x\")) }\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("a"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "err".to_owned(),
            fields: Some(vec![("error".to_owned(), Value::Str("x".to_owned()))]),
        })
    );
}

#[test]
fn try_returns_from_a_lambda_with_a_declared_return() {
    let source = "fn f(r: Result<Int, Str>) -> Result<Int, Str> =\n  (fn() -> Result<Int, Str> = ok(try r))()\n\n\
                  struct Root { a: Result<Int, Str> = f(ok(1)), b: Result<Int, Str> = f(err(\"x\")) }\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("a"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "ok".to_owned(),
            fields: Some(vec![("value".to_owned(), Value::Int(1))]),
        })
    );
    assert_eq!(
        root.get("b"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "err".to_owned(),
            fields: Some(vec![("error".to_owned(), Value::Str("x".to_owned()))]),
        })
    );
}

#[test]
fn try_applies_to_the_whole_postfix_chain() {
    let source = "struct S { name: Option<Str> = none }\n\n\
                  fn find() -> Option<S> = S { name = \"a\" }\n\n\
                  fn outer() -> Option<Str> = try find()?.name\n\n\
                  fn inner() -> Option<Str> = (try find()).name\n\n\
                  struct Root { a: Option<Str> = outer(), b: Option<Str> = inner() }\n";
    let root = evaluate(source);
    assert_eq!(root.get("a"), Some(&Value::Str("a".to_owned())));
    assert_eq!(root.get("b"), Some(&Value::Str("a".to_owned())));
}

#[test]
fn try_outside_a_function_is_e0446() {
    let errors =
        errors("let r: Result<Int, Str> = ok(1)\n\nlet x = try r\n\nstruct Root { a: Int = 0 }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0446", "{errors}");
}

#[test]
fn try_in_a_field_default_is_e0446() {
    let errors =
        errors("let r: Result<Int, Str> = ok(1)\n\nstruct Root { a: Result<Int, Str> = try r }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0446", "{errors}");
}

#[test]
fn try_in_a_parameter_default_is_e0446() {
    let errors = errors(
        "let outer: Result<Int, Str> = ok(1)\n\nfn f(r: Result<Int, Str> = try outer) -> Result<Int, Str> = r\n\nstruct Root { a: Int = 0 }\n",
    );
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0446", "{errors}");
}

#[test]
fn try_in_a_part_body_is_e0446() {
    let errors = errors(
        "let r: Result<Int, Str> = ok(1)\n\nstruct Root { a: Result<Int, Str> = ok(1) }\n\nfn build() -> Part<Root> = part { a = try r }\n",
    );
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0446", "{errors}");
}

#[test]
fn try_in_a_lambda_without_a_return_type_is_e0446() {
    let errors = errors(
        "fn f(r: Result<Int, Str>) -> Result<Int, Str> = (fn() = try r)()\n\nstruct Root { a: Int = 0 }\n",
    );
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0446", "{errors}");
}

#[test]
fn try_in_a_function_of_another_return_is_e0446() {
    let errors = errors("fn f(r: Result<Int, Str>) -> Int = try r\n\nstruct Root { a: Int = 0 }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0446", "{errors}");
}

#[test]
fn try_with_another_error_type_is_e0446() {
    let errors = errors(
        "fn f(r: Result<Int, Str>) -> Result<Int, Int> = ok(try r)\n\nstruct Root { a: Int = 0 }\n",
    );
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0446", "{errors}");
}

#[test]
fn try_on_a_user_sum_is_e0446() {
    let errors = errors(
        "type R = | ok | err\n\nfn f(r: R) -> Result<Int, Str> = ok(try r)\n\nstruct Root { a: Int = 0 }\n",
    );
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0446", "{errors}");
}

#[test]
fn try_is_reserved() {
    let errors = errors("let try = 1\n\nstruct Root { a: Int = 0 }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0210", "{errors}");
}

#[test]
fn a_dynamic_handle_returns_a_result_value() {
    let source = "fn find(name: Str) -> Result<Int, Str> = if name == \"\" { err(\"empty\") } else { ok(1) }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let find = program
        .function_dyn(
            "find",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`find` returns a `Result`");
    assert_eq!(
        find.call(
            &CallOptions::default(),
            vec![Arg::Value(Value::Str("x".to_owned()))]
        )
        .expect("the call succeeds"),
        Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "ok".to_owned(),
            fields: Some(vec![("value".to_owned(), Value::Int(1))]),
        }
    );
}

#[test]
fn try_handles_none_ok_and_err_operands() {
    let source = "fn no_value() -> Option<Int> = try none

                  fn a_value() -> Result<Int, Str> = ok(try ok(1))

                  fn an_error() -> Result<Int, Str> = err(try err(\"x\"))

                  struct Root { a: Option<Int> = no_value(), b: Result<Int, Str> = a_value(), c: Result<Int, Str> = an_error() }
";
    let root = evaluate(source);
    assert_eq!(root.get("a"), Some(&Value::None));
    assert_eq!(
        root.get("b"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "ok".to_owned(),
            fields: Some(vec![("value".to_owned(), Value::Int(1))]),
        })
    );
    assert_eq!(
        root.get("c"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "err".to_owned(),
            fields: Some(vec![("error".to_owned(), Value::Str("x".to_owned()))]),
        })
    );
}

#[test]
fn a_line_break_after_try_is_allowed() {
    let source = "fn f(r: Result<Int, Str>) -> Result<Int, Str> = ok(try\n  r)\n\n                  struct Root { a: Result<Int, Str> = f(ok(2)) }\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("a"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "ok".to_owned(),
            fields: Some(vec![("value".to_owned(), Value::Int(2))]),
        })
    );
}

#[test]
fn try_in_an_attribute_is_e0446() {
    let errors = errors(
        "let r: Result<Int, Str> = ok(1)\n\nstruct Root { a: Result<Int, Str> = ok(1) }\n\na = try r\n",
    );
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0446", "{errors}");
}

#[test]
fn a_generic_result_keeps_its_parameter() {
    let source = "fn wrap<T>(r: Result<T, Str>) -> Result<T, Str> = ok(try r)\n\n                  struct Root { a: Result<Int, Str> = wrap(ok(1)), b: Result<Int, Str> = wrap(err(\"x\")) }\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("a"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "ok".to_owned(),
            fields: Some(vec![("value".to_owned(), Value::Int(1))]),
        })
    );
    assert_eq!(
        root.get("b"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "err".to_owned(),
            fields: Some(vec![("error".to_owned(), Value::Str("x".to_owned()))]),
        })
    );
}

#[test]
fn a_result_in_data_is_a_value() {
    let source = "let r: Result<Int, Str> = ok(1)\n\nstruct Root { d: Data = r }\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("d"),
        Some(&Value::Variant {
            ty: "Result<Int, Str>".to_owned(),
            name: "ok".to_owned(),
            fields: Some(vec![("value".to_owned(), Value::Int(1))]),
        })
    );
}

fn evaluation_errors(source: &str) -> stav::Diagnostics {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &root)
        .expect("the program checks")
        .eval(&Limits::default())
        .expect_err("the program fails at evaluation")
}

/// The value of each field of the root, which has the types of `fields`.
fn fields(declarations: &str, fields: &[(&str, &str)]) -> Vec<Value> {
    let mut source = format!("{declarations}\nstruct Root {{\n");
    for (i, (ty, _)) in fields.iter().enumerate() {
        source.push_str(&format!("  f{i}: {ty}\n"));
    }
    source.push_str("}\n");
    for (i, (_, value)) in fields.iter().enumerate() {
        source.push_str(&format!("f{i} = {value}\n"));
    }
    let root = evaluate(&source);
    (0..fields.len())
        .map(|i| root.get(&format!("f{i}")).expect("the field").clone())
        .collect()
}

/// The code, message and marked text of the only error in `source`.
fn only_error(source: &str) -> (String, String, String) {
    let errors = errors(source);
    let mut found = errors
        .iter()
        .filter(|item| item.diagnostic.severity == Severity::Error);
    let error = &found.next().expect("one error").diagnostic;
    assert!(found.next().is_none(), "{errors}");
    let marked = &source[error.span.start..error.span.end];
    (
        error.code.to_owned(),
        error.message.clone(),
        marked.to_owned(),
    )
}

#[test]
fn a_fallback_replaces_an_err() {
    let declarations = "struct Reason { code: Int }\n\
         fn good() -> Result<Int, Str> = ok(1)\n\
         fn bad() -> Result<Int, Str> = err(\"no\")\n\
         fn odd() -> Result<Int, Reason> = err(Reason { code = 4 })\n\
         fn inner(found: Bool) -> Result<Option<Int>, Str> = ok(if found { 3 } else { none })\n\
         let lost: Option<Int> = none\n";
    let int = Value::Int;
    assert_eq!(
        fields(
            declarations,
            &[
                ("Int", "good() ?? 2"),
                ("Int", "bad() ?? 2"),
                ("Int", "odd() ?? 2"),
                ("Int", "bad() ?? bad() ?? 5"),
                ("Int", "lost ?? good() ?? 5"),
                ("Option<Int>", "inner(true) ?? 9"),
                ("Option<Int>", "inner(false) ?? 9"),
                ("Int", "(inner(false) ?? none) ?? 9"),
                ("List<Int>", "[for r in [good(), bad()] -> r ?? 0]"),
            ],
        ),
        [
            int(1),
            int(2),
            int(2),
            int(5),
            int(1),
            int(3),
            Value::None,
            int(9),
            Value::List(vec![int(1), int(0)]),
        ]
    );
}

#[test]
fn a_fallback_runs_only_for_an_err() {
    let source = |result: &str| {
        format!("struct Root {{ n: Int }}\nlet r: Result<Int, Str> = {result}\nn = r ?? (1 / 0)\n")
    };
    assert_eq!(evaluate(&source("ok(1)")).get("n"), Some(&Value::Int(1)));
    let errors = evaluation_errors(&source("err(\"no\")"));
    let error = errors.iter().next().expect("one error");
    assert_eq!(error.diagnostic.code, "E0603", "{errors}");
}

#[test]
fn a_read_takes_its_type_from_the_expression_around_it() {
    let declarations = "struct Item { name: Str, size: Int = 7 }\n\
         fn data(x: Data) -> Data = x\n\
         fn same<T>(x: T) -> T = x\n";
    let int = Value::Int;
    let map = |entries: &[(&str, i64)]| {
        Value::Map(
            entries
                .iter()
                .map(|(key, value)| ((*key).to_owned(), int(*value)))
                .collect(),
        )
    };
    let values = fields(
        declarations,
        &[
            (
                "Map<Str, Int>",
                r#"parseJson("{") ?? parseToml("a = 1") ?? {}"#,
            ),
            ("Map<Str, Int>", r#"parseJson("{") ?? parseToml("a") ?? {}"#),
            ("Int", "(fromData(data(4)) ?? 0) + 1"),
            ("Int", r#"(fromData(data("x")) ?? 0) + 1"#),
            ("Int", "(data(4).fromData() ?? 0) + 1"),
            ("Int", "((fromData(data(4))) ?? 0) + 1"),
            ("Int", "same(fromData(data(4)) ?? 0)"),
            ("Option<Int>", "fromData(data(4)) ?? none"),
            ("Data", "fromData(data(4)) ?? {}"),
            (
                "Int",
                r#"(parseJson("{ \"name\": \"a\" }") ?? Item { name = "b" }).size"#,
            ),
        ],
    );
    assert_eq!(
        values,
        [
            map(&[("a", 1)]),
            map(&[]),
            int(5),
            int(1),
            int(5),
            int(5),
            int(4),
            int(4),
            int(4),
            int(7),
        ]
    );
}

#[test]
fn a_function_named_like_a_read_keeps_its_types() {
    let declarations = "fn parseJson(s: Str) -> Result<List<Int>, Str> = ok([len(s)])\n\
         fn first(xs: List<Int>) -> Int = len(xs)\n";
    assert_eq!(
        fields(
            declarations,
            &[
                ("Int", r#"first(parseJson("abc") ?? [])"#),
                ("Int", r#"len("abc".parseJson() ?? [])"#),
            ]
        ),
        [Value::Int(1), Value::Int(1)]
    );
}

#[test]
fn a_fallback_that_does_not_fit_is_one_error() {
    let cases = [
        (
            "struct Root { n: Int }\nn = 1 ?? 2\n",
            "E0401",
            "the left side of `??` must be an `Option` or a `Result`, found `Int`",
            "??",
        ),
        (
            "struct Root { n: Int }\nlet r: Result<Int, Str> = ok(1)\nn = r ?? \"a\"\n",
            "E0401",
            "expected `Int`, found `Str`",
            "\"a\"",
        ),
        (
            "struct Root { d: Data, n: Int }\nfn f(d: Data) -> Int = let v = fromData(d) ?? {} in 1\n",
            "E0430",
            "cannot infer the type of `{}`",
            "{}",
        ),
        (
            "struct Root { n: Int }\nfn f(d: Data) -> Int = fromData(d) ?? \"a\"\n",
            "E0401",
            "expected `Int`, found `Str`",
            "\"a\"",
        ),
        (
            "struct Root { n: Int }\nfn f<T>(d: Data, x: T) -> T = fromData(d) ?? x\n",
            "E0430",
            "`fromData` cannot give a `T` that holds a type parameter",
            "fromData(d)",
        ),
        (
            "type Result = | ok(value: Int) | err(error: Str)\nstruct Root { n: Int }\nlet r: Result = ok(1)\nn = r ?? 2\n",
            "E0401",
            "the left side of `??` must be an `Option` or a `Result`, found `Result`",
            "??",
        ),
    ];
    for (source, code, message, marked) in cases {
        let found = only_error(source);
        assert_eq!(
            (found.0.as_str(), found.1.as_str(), found.2.as_str()),
            (code, message, marked),
            "{source}"
        );
    }
}

#[test]
fn a_fallback_is_held_to_the_refinement_that_is_expected() {
    let source = "type Port = Int where 1..=65535\nstruct Root { p: Port }\nlet r: Result<Int, Str> = err(\"no\")\np = r ?? 0\n";
    let errors = evaluation_errors(source);
    let error = &errors.iter().next().expect("one error").diagnostic;
    assert_eq!(error.code, "E0803", "{errors}");
    assert_eq!(&source[error.span.start..error.span.end], "r ?? 0");
}

#[test]
fn a_fallback_reads_a_type_that_a_generic_function_infers() {
    let root = evaluate(
        "fn apply<A, B>(x: A, f: Fn(A) -> B) -> B = f(x)\n\
         fn mk(b: Bool) -> Result<Int, Str> = if b { ok(4) } else { err(\"x\") }\n\
         fn some(b: Bool) -> Option<Int> = if b { 5 } else { none }\n\
         struct Root { a: List<Int> }\n\
         a = [\n\
           apply(mk(true), fn(r) = r ?? 0),\n\
           apply(mk(false), fn(r) = (r ?? 1) + 1),\n\
           apply(some(true), fn(r) = r ?? 0),\n\
           apply(some(false), fn(r) = r ?? 3),\n\
         ]\n",
    );
    let expected = [4, 2, 5, 3].map(Value::Int).to_vec();
    assert_eq!(root.get("a"), Some(&Value::List(expected)));
}

#[test]
fn a_name_of_a_reader_that_the_program_declares_is_no_reader() {
    let kinds = "type Kind = parseJson(text: Str) | ok(v: Str)\n";
    let main = "import \"./kinds.stav\" as k\nstruct Root { n: Int }\n\
                n = k.Kind.parseJson(text = \"x\") ?? 1\n";
    let files = MemoryLoader::new().with_file("app/main.stav", main);
    let host = Host::new(files.with_file("app/kinds.stav", kinds));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let errors = check(&host, &root).expect_err("a variant has no fallback");
    let shown: Vec<_> = errors
        .iter()
        .map(|e| (e.diagnostic.code, &*e.diagnostic.message))
        .collect();
    let message = "the left side of `??` must be an `Option` or a `Result`, found `Kind`";
    assert_eq!(shown, [("E0401", message)]);

    let root = evaluate(
        "let parseJson = 3\nstruct Root { a: Int }\na = (\"4\".parseJson() ?? 1) + parseJson\n",
    );
    assert_eq!(root.get("a"), Some(&Value::Int(7)));
}
