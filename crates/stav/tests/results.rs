//! The built-in `Result` and the `try` operator.

use stav::{
    Arg, CallOptions, Host, ImportRoot, Limits, MemoryLoader, Param, RootSpec, Signature, Value,
    check,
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
