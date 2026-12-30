//! The `parseJson`, `parseToml`, `toJson` and `fromData` builtins.

use stav::{Diagnostics, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Value, check};

fn check_source(source: &str) -> Result<stav::Checked, Diagnostics> {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &root)
}

fn evaluate(source: &str) -> Value {
    check_source(source)
        .and_then(|checked| checked.eval(&Limits::default()))
        .map(|evaluated| evaluated.value().clone())
        .unwrap_or_else(|diagnostics| panic!("the program fails:\n{diagnostics}"))
}

fn evaluation_error(source: &str) -> Diagnostics {
    check_source(source)
        .and_then(|checked| checked.eval(&Limits::default()))
        .expect_err("the program fails at evaluation")
}

fn check_error(source: &str) -> stav::Diagnostic {
    let errors = check_source(source).expect_err("the program does not check");
    errors.iter().next().expect("one error").diagnostic.clone()
}

/// A Stav string literal that holds `text`.
fn lit(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The root of a program that parses `document` into `ty` under `limits`.
fn parsed_with(limits: &Limits, kind: &str, ty: &str, document: &str) -> Value {
    let source = format!(
        "struct Root {{ r: Result<{ty}, Str> }}\nr = parse{kind}({})\n",
        lit(document)
    );
    check_source(&source)
        .expect("the program checks")
        .eval(limits)
        .map(|evaluated| evaluated.value().clone())
        .unwrap_or_else(|diagnostics| panic!("the program fails:\n{diagnostics}"))
}

/// A root with one field `r: Result<T, Str>` set to `parse<kind>(document)`.
fn parsed(kind: &str, ty: &str, document: &str) -> Value {
    evaluate(&format!(
        "struct Root {{ r: Result<{ty}, Str> }}\nr = parse{kind}({})\n",
        lit(document)
    ))
}

fn ok(outcome: &Value) -> Value {
    match outcome {
        Value::Variant { name, fields, .. } if name == "ok" => {
            fields.as_ref().expect("the variant has a payload")[0]
                .1
                .clone()
        }
        _ => panic!("not `ok`: {outcome:?}"),
    }
}

fn err(outcome: &Value) -> String {
    match outcome {
        Value::Variant { name, fields, .. } if name == "err" => {
            match &fields.as_ref().expect("the variant has a payload")[0].1 {
                Value::Str(text) => text.clone(),
                other => panic!("the error is not a string: {other:?}"),
            }
        }
        _ => panic!("not `err`: {outcome:?}"),
    }
}

fn variant(ty: &str, name: &str, fields: Option<Vec<(String, Value)>>) -> Value {
    Value::Variant {
        ty: ty.to_owned(),
        name: name.to_owned(),
        fields,
    }
}

const ISSUE: &str = "
struct Issue { number: Int, title: Str, labels: List<Str>, state: IssueState = open }
type IssueState = open | closed
struct Root { issue: Result<Issue, Str> }
";

#[test]
fn json_into_a_struct() {
    let source = format!(
        "{ISSUE}issue = parseJson({})\n",
        lit(r#"{"number": 7, "title": "a \"quote\"", "labels": ["a", "b"], "state": "closed"}"#)
    );
    let value = ok(evaluate(&source)
        .get("issue")
        .expect("the attribute is in the value"));
    assert_eq!(value.get("number"), Some(&Value::Int(7)));
    assert_eq!(
        value.get("title"),
        Some(&Value::Str("a \"quote\"".to_owned()))
    );
    assert_eq!(
        value.get("labels"),
        Some(&Value::List(vec![
            Value::Str("a".to_owned()),
            Value::Str("b".to_owned()),
        ]))
    );
    assert_eq!(
        value.get("state"),
        Some(&variant("IssueState", "closed", None))
    );
}

#[test]
fn json_scalars_collections_and_options() {
    let cases: [(&str, &str, Value); 11] = [
        ("Int", "42", Value::Int(42)),
        ("Float", "1.5e3", Value::Float(1500.0)),
        ("Bool", "true", Value::Bool(true)),
        ("Str", "\"héllo\"", Value::Str("héllo".to_owned())),
        (
            "List<Int>",
            "[1, 2]",
            Value::List(vec![Value::Int(1), Value::Int(2)]),
        ),
        (
            "Set<Int>",
            "[2, 2, 1]",
            Value::Set(vec![Value::Int(1), Value::Int(2)]),
        ),
        (
            "Map<Str, Int>",
            "{\"b\": 2, \"a\": 1}",
            Value::Map(vec![
                ("a".to_owned(), Value::Int(1)),
                ("b".to_owned(), Value::Int(2)),
            ]),
        ),
        ("Option<Int>", "null", Value::None),
        ("Option<Int>", "3", Value::Int(3)),
        ("Str", "\"\\u00e9\\n\"", Value::Str("é\n".to_owned())),
        (
            "Data",
            "{\"a\": [1, null]}",
            Value::Map(vec![(
                "a".to_owned(),
                Value::List(vec![Value::Int(1), Value::None]),
            )]),
        ),
    ];
    for (ty, document, expected) in cases {
        assert_eq!(
            ok(parsed("Json", ty, document)
                .get("r")
                .expect("the attribute is in the value")),
            expected,
            "{ty} {document}"
        );
    }
}

#[test]
fn json_into_a_variant_with_payload() {
    let source = format!(
        "
type Shape = circle(r: Int) | rect(w: Int, h: Int) | point
struct Root {{
  circle: Result<Shape, Str> = parseJson({circle})
  point: Result<Shape, Str> = parseJson({point})
  result: Result<Result<Int, Str>, Str> = parseJson({result})
}}
",
        circle = lit("{\"circle\": {\"r\": 2}}"),
        point = lit("\"point\""),
        result = lit("{\"ok\": {\"value\": 3}}"),
    );
    let root = evaluate(&source);
    assert_eq!(
        ok(root.get("circle").expect("the attribute is in the value")),
        variant(
            "Shape",
            "circle",
            Some(vec![("r".to_owned(), Value::Int(2))])
        )
    );
    assert_eq!(
        ok(root.get("point").expect("the attribute is in the value")),
        variant("Shape", "point", None)
    );
    assert_eq!(
        ok(root.get("result").expect("the attribute is in the value")),
        variant(
            "Result<Int, Str>",
            "ok",
            Some(vec![("value".to_owned(), Value::Int(3))])
        )
    );
}

#[test]
fn a_missing_field_takes_its_default_and_self_reads_the_value() {
    let source = format!(
        "{ISSUE}issue = parseJson({})\n",
        lit(r#"{"number": 1, "title": "t", "labels": []}"#)
    );
    let issue = ok(evaluate(&source)
        .get("issue")
        .expect("the attribute is in the value"));
    assert_eq!(
        issue.get("state"),
        Some(&variant("IssueState", "open", None))
    );
    let source = format!(
        "struct S {{ a: Int, b: Int = self.a + 1 }}\nstruct Root {{ s: Result<S, Str> }}\ns = parseJson({})\n",
        lit(r#"{"a": 1}"#)
    );
    let s = ok(evaluate(&source)
        .get("s")
        .expect("the attribute is in the value"));
    assert_eq!(s.get("a"), Some(&Value::Int(1)));
    assert_eq!(s.get("b"), Some(&Value::Int(2)));
}

#[test]
fn a_cycle_among_the_defaults_is_reported_when_met() {
    let source = |document: &str| {
        format!(
            "struct S {{ a: Int = self.b, b: Int = self.a }}\nstruct Root {{ s: Result<S, Str> }}\ns = parseJson({})\n",
            lit(document)
        )
    };
    assert_eq!(
        ok(evaluate(&source(r#"{"a": 1}"#))
            .get("s")
            .expect("the attribute is in the value"))
        .get("b"),
        Some(&Value::Int(1))
    );
    let errors = evaluation_error(&source("{}"));
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0607"),
        "{errors}"
    );
}

#[test]
fn the_error_names_the_first_path_that_does_not_fit() {
    let cases: [(&str, &str, &str); 5] = [
        ("Int", "\"x\"", "expected `Int`, found a `Str`"),
        (
            "Inner",
            r#"{"xs": [1, "two"]}"#,
            "at `xs.1`, expected `Int`, found a `Str`",
        ),
        (
            "Inner",
            r#"{"xs": [1], "n": 0}"#,
            "`Inner` has no field `n`",
        ),
        ("Inner", "{}", "at `xs`, the field `xs` is missing"),
        ("Inner", "[1]", "expected `Inner`, found a list"),
    ];
    for (ty, document, expected) in cases {
        let source = format!(
            "struct Inner {{ xs: List<Int> }}\nstruct Root {{ r: Result<{ty}, Str> }}\nr = parseJson({})\n",
            lit(document)
        );
        assert_eq!(
            err(evaluate(&source)
                .get("r")
                .expect("the attribute is in the value")),
            expected,
            "{ty} {document}"
        );
    }
}

#[test]
fn the_reason_names_the_place_in_a_toml_document_and_suggests_a_name() {
    let schema = "type Mode = read | write\n\
                  struct Fs { read: List<Str> = [], mode: Mode = read }\n\
                  struct Bail { filesystem: Fs = Fs {} }\n";
    let reason = |function: &str, document: &str| {
        let source = format!(
            "{schema}struct Root {{ r: Result<Bail, Str> }}\nr = {function}({})\n",
            lit(document)
        );
        err(evaluate(&source).get("r").unwrap())
    };
    for (function, document, expected) in [
        (
            "parseToml",
            "[filesystem]\nraed = []",
            "line 2, column 1: at `filesystem`, `Fs` has no field `raed`, did you mean `read`?",
        ),
        (
            "parseToml",
            "filesystem.mode = 'wirte'",
            "line 1, column 19: at `filesystem.mode`, `wirte` is no variant without fields of \
             `Mode`, did you mean `write`?",
        ),
        (
            "parseJson",
            r#"{"filesystem": {"raed": []}}"#,
            "at `filesystem`, `Fs` has no field `raed`, did you mean `read`?",
        ),
    ] {
        assert_eq!(reason(function, document), expected);
    }
}

#[test]
fn a_violation_in_a_document_names_the_path_of_the_value() {
    let schema = "struct Port { n: Int where 1..=9, low: Int = 0\n check self.low < self.n : \"low\" }\n\
                  struct All { ports: Map<Str, List<Port>> }\n";
    let labels = |function: &str, document: &str| {
        let source = format!(
            "{schema}struct Root {{ r: Result<All, Str> }}\nr = {function}({})\n",
            lit(document)
        );
        let errors = evaluation_error(&source);
        let error = &errors.iter().next().unwrap().diagnostic;
        (error.code, error.labels[0].message.clone())
    };
    for (function, wrong, low) in [
        (
            "parseToml",
            "ports.a = [{ n = 1 }, { n = 10 }]",
            "ports.a = [{ n = 1, low = 1 }]",
        ),
        (
            "parseJson",
            r#"{"ports":{"a":[{"n":1},{"n":10}]}}"#,
            r#"{"ports":{"a":[{"n":1,"low":1}]}}"#,
        ),
    ] {
        let refined = "at `ports.a.1.n`, 10 is not in 1..=9".to_owned();
        assert_eq!(labels(function, wrong), ("E0803", refined));
        let checked = "at `ports.a.0`, low".to_owned();
        assert_eq!(labels(function, low), ("E0806", checked));
    }
}

#[test]
fn a_malformed_document_is_an_error() {
    let cases: [(&str, &str, &str); 12] = [
        ("Int", "{", "expected a string at line 1 column 2"),
        ("Int", "{\"a\" 1}", "expected `:` at line 1 column 6"),
        (
            "Int",
            "{\"a\": 1 \"b\": 2}",
            "expected `,` or `}` at line 1 column 9",
        ),
        ("Int", "[1 2]", "expected `,` or `]` at line 1 column 4"),
        ("Int", "1e", "a number is not valid at line 1 column 3"),
        ("Int", "1.", "a number is not valid at line 1 column 3"),
        ("Int", "01", "trailing characters at line 1 column 2"),
        ("Int", "1 2", "trailing characters at line 1 column 3"),
        (
            "Int",
            "9223372036854775808",
            "the integer `9223372036854775808` is out of the range of `Int`",
        ),
        (
            "Int",
            "-9223372036854775809",
            "the integer `-9223372036854775809` is out of the range of `Int`",
        ),
        ("Int", "\n [x]", "expected a value at line 2 column 3"),
        ("Float", "1e400", "the float is not finite"),
    ];
    for (ty, document, expected) in cases {
        assert_eq!(
            err(parsed("Json", ty, document)
                .get("r")
                .expect("the attribute is in the value")),
            expected,
            "{document}"
        );
    }
}

#[test]
fn a_key_that_appears_twice_takes_its_last_value() {
    let document = r#"{"a": 1, "a": 2}"#;
    assert_eq!(
        ok(parsed("Json", "Map<Str, Int>", document)
            .get("r")
            .expect("the attribute is in the value"))
        .get("a"),
        Some(&Value::Int(2))
    );
    let source = format!(
        "struct S {{ a: Int }}\nstruct Root {{ r: Result<S, Str> }}\nr = parseJson({})\n",
        lit(document)
    );
    assert_eq!(
        ok(evaluate(&source)
            .get("r")
            .expect("the attribute is in the value"))
        .get("a"),
        Some(&Value::Int(2))
    );
}

#[test]
fn a_document_deeper_than_the_depth_limit_stops() {
    let mut limits = Limits::default();
    limits.depth = 20;
    for (level, too_deep) in [(18, false), (30, true)] {
        let source = format!(
            "struct Root {{ r: Result<Data, Str> }}\nr = parseJson({})\n",
            lit(&format!("{}{}", "[".repeat(level), "]".repeat(level)))
        );
        let checked = check_source(&source).expect("the program checks");
        let result = checked.eval(&limits);
        if too_deep {
            let errors = result.expect_err("the document is too deep");
            assert!(
                errors.iter().any(|d| d.diagnostic.code == "E0617"),
                "{errors}"
            );
        } else {
            result.expect("the document fits the depth");
        }
    }
}

#[test]
fn an_fn_name_in_the_document_is_checked_against_the_program() {
    let source = |document: &str| {
        format!(
            "fn double(n: Int) -> Int = n * 2\nfn text(s: Str) -> Str = s\nstruct Job {{ next: FnName<Fn(Int) -> Int> }}\nstruct Root {{ job: Result<Job, Str> }}\njob = parseJson({})\n",
            lit(document)
        )
    };
    let good = ok(evaluate(&source(r#"{"next": "double"}"#))
        .get("job")
        .unwrap());
    assert_eq!(good.get("next"), Some(&Value::Str("double".to_owned())));
    assert_eq!(
        err(evaluate(&source(r#"{"next": "nope"}"#))
            .get("job")
            .expect("the attribute is in the value")),
        "at `next`, `nope` names no function"
    );
    assert_eq!(
        err(evaluate(&source(r#"{"next": "text"}"#))
            .get("job")
            .expect("the attribute is in the value")),
        "at `next`, `text` is `Fn(Str) -> Str`, not `Fn(Int) -> Int`"
    );
}

#[test]
fn a_refinement_is_checked() {
    let source = |document: &str| {
        format!(
            "type Port = Int where valid\nfn valid(n: Int) -> Bool = n > 0\nstruct Root {{ p: Result<Port, Str> }}\np = parseJson({})\n",
            lit(document)
        )
    };
    let errors = evaluation_error(&source("0"));
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0803"),
        "{errors}"
    );
    assert_eq!(
        ok(evaluate(&source("443"))
            .get("p")
            .expect("the attribute is in the value")),
        Value::Int(443)
    );
}

#[test]
fn toml_into_a_struct_with_defaults() {
    let source = format!(
        "struct Server {{ host: Str, port: Int = 8080, tags: List<Str> = [], debug: Bool = false }}\nstruct Root {{ server: Result<Server, Str>, s: Result<S, Str> }}\nstruct S {{ a: Int = self.b, b: Int = self.a }}\nserver = parseToml({})\ns = parseToml({})\n",
        lit("host = \"h\"\nport = 443\ntags = [\"x\", \"y\"]"),
        lit("a = 1"),
    );
    let root = evaluate(&source);
    let server = ok(root.get("server").expect("the attribute is in the value"));
    assert_eq!(server.get("host"), Some(&Value::Str("h".to_owned())));
    assert_eq!(server.get("port"), Some(&Value::Int(443)));
    assert_eq!(
        server.get("tags"),
        Some(&Value::List(vec![
            Value::Str("x".to_owned()),
            Value::Str("y".to_owned()),
        ]))
    );
    assert_eq!(server.get("debug"), Some(&Value::Bool(false)));
    assert_eq!(
        ok(root.get("s").expect("the attribute is in the value")).get("b"),
        Some(&Value::Int(1))
    );

    let source = "struct S { a: Int = self.b, b: Int = self.a }\nstruct Root { s: Result<S, Str> }\ns = parseToml(\"\")\n";
    let errors = evaluation_error(source);
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0607"),
        "{errors}"
    );
}

/// Parses `document` into `W` with one field `a: ty`, since a TOML
/// document is always a table. Gives the value of `a`, or the error.
fn toml_field(ty: &str, document: &str) -> Result<Value, String> {
    let outcome = evaluate(&format!(
        "struct W {{ a: {ty} }}\nstruct Root {{ r: Result<W, Str> }}\nr = parseToml({})\n",
        lit(document)
    ))
    .get("r")
    .expect("the attribute is in the value")
    .clone();
    match &outcome {
        Value::Variant { name, .. } if name == "err" => Err(err(&outcome)),
        _ => Ok(ok(&outcome)
            .get("a")
            .expect("the attribute is in the value")
            .clone()),
    }
}

#[test]
fn toml_scalars_and_errors() {
    let cases: [(&str, &str, Result<Value, &str>); 10] = [
        ("Int", "a = 7", Ok(Value::Int(7))),
        ("Float", "a = 1.5", Ok(Value::Float(1.5))),
        (
            "Str",
            "a = 'raw\\ttext'",
            Ok(Value::Str("raw\\ttext".to_owned())),
        ),
        (
            "List<Int>",
            "a = [1, 2]",
            Ok(Value::List(vec![Value::Int(1), Value::Int(2)])),
        ),
        (
            "Map<Str, Int>",
            "[a.b]\nc = 1",
            Err("at `a.b`, expected `Int`, found a map"),
        ),
        (
            "Int",
            "a = \"x\"",
            Err("at `a`, expected `Int`, found a `Str`"),
        ),
        (
            "List<Int>",
            "a = 1",
            Err("at `a`, expected `List<Int>`, found an `Int`"),
        ),
        ("Int", "a = ", Err("line 1, column 5: ")),
        (
            "Int",
            "a = 1\na = 2",
            Err("line 2, column 1: the document defines this key twice"),
        ),
        (
            "Data",
            "a = 1979-05-27",
            Err("line 1, column 5: a date or a time has no Stav type"),
        ),
    ];
    for (ty, document, expected) in cases {
        let outcome = toml_field(ty, document);
        match expected {
            Ok(expected) => assert_eq!(outcome.unwrap(), expected, "{ty} {document:?}"),
            Err(part) => {
                let text = outcome.unwrap_err();
                assert!(text.contains(part), "{ty} {document:?}: {text}");
            }
        }
    }
    assert_eq!(
        ok(parsed(
            "Toml",
            "Map<Str, Map<Str, Int>>",
            "[a]\nb = 1\n\n[c]\nd = 2"
        )
        .get("r")
        .unwrap()),
        Value::Map(vec![
            (
                "a".to_owned(),
                Value::Map(vec![("b".to_owned(), Value::Int(1))])
            ),
            (
                "c".to_owned(),
                Value::Map(vec![("d".to_owned(), Value::Int(2))])
            ),
        ])
    );
    assert_eq!(
        ok(parsed("Toml", "Data", "[a]\nb = 1")
            .get("r")
            .expect("the attribute is in the value")),
        Value::Map(vec![(
            "a".to_owned(),
            Value::Map(vec![("b".to_owned(), Value::Int(1))]),
        )])
    );
    let source = format!(
        "struct Root {{ r: Result<List<Int>, Str> }}\nr = parseToml({})\n",
        lit("a = 1"),
    );
    assert_eq!(
        err(evaluate(&source)
            .get("r")
            .expect("the attribute is in the value")),
        "line 1, column 1: expected `List<Int>`, found a map"
    );
}

#[test]
fn toml_tables_are_nested_maps_and_arrays_of_tables_are_lists() {
    let document =
        "[[servers]]\nname = \"a\"\n\n[[servers]]\nname = \"b\"\n\n[meta]\nowner.name = \"x\"\n";
    assert_eq!(
        ok(parsed("Toml", "Data", document)
            .get("r")
            .expect("the attribute is in the value")),
        Value::Map(vec![
            (
                "meta".to_owned(),
                Value::Map(vec![(
                    "owner".to_owned(),
                    Value::Map(vec![("name".to_owned(), Value::Str("x".to_owned()))]),
                )]),
            ),
            (
                "servers".to_owned(),
                Value::List(vec![
                    Value::Map(vec![("name".to_owned(), Value::Str("a".to_owned()))]),
                    Value::Map(vec![("name".to_owned(), Value::Str("b".to_owned()))]),
                ]),
            ),
        ])
    );
    assert_eq!(
        toml_field("List<Map<Str, Str>>", "[[a]]\nn = \"1\"\n[[a]]\nn = \"2\"").unwrap(),
        Value::List(vec![
            Value::Map(vec![("n".to_owned(), Value::Str("1".to_owned()))]),
            Value::Map(vec![("n".to_owned(), Value::Str("2".to_owned()))]),
        ])
    );
}

#[test]
fn to_json_is_the_canonical_rendering() {
    let source = "
type Level = zeta | alpha
struct Inner { b: Int, a: Str }
struct Root {
  body: Str = toJson({ files = { \"#{2 + 2}\" = { content = \"hi\\n\" }, z = { content = \"x\" } } })
  same: Str = toJson([1, 1.5, none, true, Level.alpha])
  nested: Str = toJson(Inner { b = 1, a = \"s\" })
}
";
    let root = evaluate(source);
    assert_eq!(
        root.get("body"),
        Some(&Value::Str(
            "{\"files\":{\"4\":{\"content\":\"hi\\n\"},\"z\":{\"content\":\"x\"}}}".to_owned()
        ))
    );
    assert_eq!(
        root.get("same"),
        Some(&Value::Str("[1,1.5,null,true,\"alpha\"]".to_owned()))
    );
    assert_eq!(
        root.get("nested"),
        Some(&Value::Str("{\"a\":\"s\",\"b\":1}".to_owned()))
    );
}

#[test]
fn to_json_round_trips_through_parse_json() {
    let source = "
type Shape = circle(r: Int) | point
struct Inner { xs: List<Int>, shape: Shape }
struct Root {
  inner: Inner = Inner { xs = [1, 2], shape = circle(3) }
  back: Result<Inner, Str> = parseJson(toJson(self.inner))
}
";
    let root = evaluate(source);
    assert_eq!(
        ok(root.get("back").expect("the attribute is in the value")),
        *root.get("inner").expect("the attribute is in the value")
    );
}

#[test]
fn a_builtin_needs_an_annotated_result() {
    let error = check_error("let r = parseJson(\"1\")\nstruct Root { n: Int }\n");
    assert_eq!(error.code, "E0430");
    assert!(
        error.message.contains("nothing says what `T` is"),
        "{}",
        error.message
    );
    assert!(
        error
            .help
            .as_deref()
            .is_some_and(|h| h.contains("annotate it")),
        "{error:?}"
    );
    let error = check_error("struct Root { r: Int = parseToml(\"a = 1\") }\n");
    assert_eq!(error.code, "E0430");
    assert!(error.message.contains("found `Int`"), "{}", error.message);
    let error = check_error("struct Root { r: Result<Int, Int> = parseJson(\"1\") }\n");
    assert_eq!(error.code, "E0430");
    let error = check_error("struct Root { r: Result<Int, Str> = parseJson(1) }\n");
    assert_eq!(error.code, "E0401");
    let error = check_error("struct Root { r: Result<Int, Str> = toJson(1) }\n");
    assert_eq!(error.code, "E0401");
    let error = check_error("struct Root { r: Str = toJson(parseJson(\"1\")) }\n");
    assert_eq!(error.code, "E0430");
}

#[test]
fn the_parsed_type_holds_no_function() {
    for ty in [
        "Fn(Int) -> Int",
        "List<Fn(Int) -> Int>",
        "Box<Fn(Int) -> Int>",
    ] {
        let source = format!(
            "fn f() -> Int = 1\nstruct Box<T> {{ v: T }}\nstruct Root {{ r: Result<{ty}, Str> = parseJson(\"{{}}\") }}\n"
        );
        let errors = check_source(&source).expect_err("a function cannot be parsed");
        assert!(
            errors.iter().any(|d| d.diagnostic.code == "E0412"),
            "{ty}\n{errors}"
        );
        assert!(
            errors
                .iter()
                .any(|d| d.diagnostic.message.contains("parseJson")),
            "{ty}\n{errors}"
        );
    }
    let error = check_error("struct Root { r: Str = toJson(f) }\nfn f() -> Int = 1\n");
    assert_eq!(error.code, "E0412");
}

#[test]
fn a_program_can_shadow_the_builtin() {
    let source = "
fn parseJson(s: Str) -> Result<Int, Str> = ok(len(s))
struct Root { r: Result<Int, Str> }
r = parseJson(\"abc\")
";
    assert_eq!(
        ok(evaluate(source)
            .get("r")
            .expect("the attribute is in the value")),
        Value::Int(3)
    );
}

#[test]
fn try_propagates_a_parse_error() {
    let source = |document: &str| {
        format!(
            "struct Root {{ r: Result<Int, Str> }}\nfn half(s: Str) -> Result<Int, Str> = let n: Int = try parseJson(s) in ok(n / 2)\nr = half({})\n",
            lit(document)
        )
    };
    assert_eq!(
        ok(evaluate(&source("5"))
            .get("r")
            .expect("the attribute is in the value")),
        Value::Int(2)
    );
    assert_eq!(
        err(evaluate(&source("x"))
            .get("r")
            .expect("the attribute is in the value")),
        "expected a value at line 1 column 1"
    );
}

#[test]
fn a_string_reads_its_escapes() {
    let cases: [(&str, &str); 3] = [
        (
            r#""\" \\ \/ \b \f \n \r \t""#,
            "\" \\ / \u{8} \u{c} \n \r \t",
        ),
        (r#""\u00e9 \ud83d\ude00 end""#, "\u{e9} \u{1f600} end"),
        ("\"\u{e9}\u{20ac}\"", "\u{e9}\u{20ac}"),
    ];
    for (document, text) in cases {
        assert_eq!(
            ok(parsed("Json", "Str", document)
                .get("r")
                .expect("the attribute is in the value")),
            Value::Str(text.to_owned()),
            "{document}"
        );
    }
    let cases: [(&str, &str); 6] = [
        (r#""\q""#, "an escape is not valid at line 1 column 3"),
        (
            "\"a\u{0}b\"",
            "a string holds a control character at line 1 column 3",
        ),
        (
            r#""\u12""#,
            "a `\\u` escape is not four hexadecimal digits at line 1 column 6",
        ),
        (
            r#""\ud83d""#,
            "a `\\u` escape is a lone surrogate at line 1 column 8",
        ),
        (
            r#""\ud83d x""#,
            "a `\\u` escape is a lone surrogate at line 1 column 8",
        ),
        (
            r#""\udc00""#,
            "a `\\u` escape is a lone surrogate at line 1 column 8",
        ),
    ];
    for (document, expected) in cases {
        assert_eq!(
            err(parsed("Json", "Str", document)
                .get("r")
                .expect("the attribute is in the value")),
            expected,
            "{document}"
        );
    }
    assert_eq!(
        err(parsed("Json", "Str", "\"abc")
            .get("r")
            .expect("the attribute is in the value")),
        "a string does not end at line 1 column 5"
    );
}

#[test]
fn an_out_of_range_integer_names_its_path() {
    assert_eq!(
        err(parsed("Json", "List<Int>", "[1, -9223372036854775809]")
            .get("r")
            .expect("the attribute is in the value")),
        "at `1`, the integer `-9223372036854775809` is out of the range of `Int`"
    );
    assert_eq!(
        err(parsed("Json", "List<Float>", "[1e999]")
            .get("r")
            .expect("the attribute is in the value")),
        "at `0`, the float is not finite"
    );
}

#[test]
fn the_values_of_a_document_count_toward_the_size_limit() {
    let mut limits = Limits::default();
    limits.value_bytes = 100_000;
    let source = |count: usize| {
        format!(
            "struct Root {{ r: Result<List<Int>, Str> }}\nr = parseJson({})\n",
            lit(&format!("[{}]", vec!["0"; count].join(",")))
        )
    };
    let checked = check_source(&source(100)).expect("the program checks");
    checked
        .eval(&limits)
        .expect("a small document fits the size limit");
    let checked = check_source(&source(100_000)).expect("the program checks");
    let errors = checked
        .eval(&limits)
        .expect_err("the document is too large");
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0612"),
        "{errors}"
    );
}

#[test]
fn a_deep_document_parses_and_renders_on_a_small_stack() {
    let deep = |level: usize| format!("{}0{}", "[".repeat(level), "]".repeat(level));
    let source = |document: &str| {
        format!(
            "struct Root {{ d: Result<Data, Str>, j: Str = match self.d {{ ok(value) => toJson(value), err(error) => error }} }}\nd = parseJson({})\n",
            lit(document)
        )
    };
    let program = source(&deep(997));
    let rendered = deep(997);
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let evaluated = check_source(&program)
                .expect("the program checks")
                .eval(&Limits::default())
                .expect("the document parses and renders");
            assert_eq!(evaluated.value().get("j"), Some(&Value::Str(rendered)));
        })
        .expect("the thread starts")
        .join()
        .expect("neither parsing nor rendering overflows the stack");

    let mut limits = Limits::default();
    limits.depth = 100_000;
    let checked = check_source(&source(&deep(5000))).expect("the program checks");
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let evaluated = checked
                .eval(&limits)
                .expect("a document within the raised limit parses");
            assert!(evaluated.value().get("d").is_some());
        })
        .expect("the thread starts")
        .join()
        .expect("parsing a deep document does not overflow the stack");
}

/// Runs `f` on a thread with a small stack, giving its result.
fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(f)
        .expect("the thread starts")
        .join()
        .expect("nothing overflows the stack")
}

#[test]
fn a_deep_document_drops_safely_whatever_stops_the_parse() {
    let deep = |level: usize| format!("{}0{}", "[".repeat(level), "]".repeat(level));
    let mut limits = Limits::default();
    limits.depth = 100_000;

    let after = format!("[{} x]", deep(5000));
    let error = on_small_stack(move || {
        err(parsed_with(&limits, "Json", "Data", &after)
            .get("r")
            .expect("the attribute is in the value"))
    });
    assert!(error.starts_with("expected `,` or `]`"), "{error}");

    let twice = format!("{{\"a\": {}, \"a\": 1}}", deep(5000));
    let value = on_small_stack(move || {
        ok(parsed_with(&limits, "Json", "Map<Str, Int>", &twice)
            .get("r")
            .expect("the attribute is in the value"))
    });
    assert_eq!(value.get("a"), Some(&Value::Int(1)));

    let document = deep(5000);
    let program = format!(
        "struct Root {{ r: Result<Data, Str> }}\nr = parseJson({})\n",
        lit(&document)
    );
    let checked = check_source(&program).expect("the program checks");
    let mut few = limits;
    few.steps = 100;
    let errors = on_small_stack(move || {
        checked
            .eval(&few)
            .expect_err("the document costs more steps than the limit allows")
    });
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0611"),
        "{errors}"
    );

    let checked = check_source(&program).expect("the program checks");
    let mut small = limits;
    small.value_bytes = 200_000;
    let errors = on_small_stack(move || {
        checked
            .eval(&small)
            .expect_err("the document costs more bytes than the limit allows")
    });
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0612"),
        "{errors}"
    );
}

#[test]
fn a_parsed_type_holds_no_type_parameter() {
    for ty in [
        "T",
        "List<T>",
        "Option<T>",
        "Box<T>",
        "Vec2<T>",
        "Map<Str, T>",
    ] {
        let source = format!(
            "struct Box<T> {{ v: T }}\ntype Vec2<T> = | pair(a: T, b: T)\nfn mk<T>() -> Result<{ty}, Str> = parseJson(\"{{}}\")\nstruct Root {{ r: Result<Int, Str> = mk() }}\n"
        );
        let error = check_error(&source);
        assert_eq!(error.code, "E0430", "{ty}: {error:?}");
        let source = format!(
            "struct Box<T> {{ v: T }}\ntype Vec2<T> = | pair(a: T, b: T)\nfn mk<T>(n: T) -> Result<{ty}, Str> = parseJson(\"{{}}\")\nstruct Root {{ r: Int = 0 }}\nr = len(toJson(mk(1)))\n"
        );
        let error = check_error(&source);
        assert_eq!(error.code, "E0430", "{ty}: {error:?}");
        assert!(
            error
                .message
                .contains(&format!("cannot give a `{ty}` that holds a type parameter")),
            "{error:?}"
        );
    }
    let source = "
struct Box<T> { v: T }
fn mk<T>(n: T) -> Result<Int, Str> = parseToml(\"a = 1\")
struct Root { r: Int = 0 }
r = len(toJson(mk(1)))
";
    check_source(source).expect("a type without a parameter parses in a generic function");
}

#[test]
fn a_long_comment_in_a_toml_document_takes_no_memory_for_values() {
    let document = format!("# {}\na = 1\n", "x".repeat(1_200_000));
    assert_eq!(toml_field("Int", &document), Ok(Value::Int(1)));
}

#[test]
fn a_toml_document_that_builds_too_much_is_refused() {
    let source = format!(
        "struct Root {{ r: Result<Data, Str> }}\nr = parseToml(\"a = [{}]\")\n",
        "0,".repeat(20_000)
    );
    let mut limits = Limits::default();
    limits.value_bytes = 1_000_000;
    let errors = check_source(&source).unwrap().eval(&limits).unwrap_err();
    let codes: Vec<&str> = errors.iter().map(|d| d.diagnostic.code).collect();
    assert_eq!(codes, ["E0612"]);
}

#[test]
fn a_toml_document_has_at_most_200_levels() {
    let inline = |level: usize| format!("a = {}0{}", "[".repeat(level), "]".repeat(level));
    ok(parsed("Toml", "Data", &inline(199))
        .get("r")
        .expect("the attribute is in the value"));
    let error = err(parsed("Toml", "Data", &inline(200))
        .get("r")
        .expect("the attribute is in the value"));
    assert_eq!(
        error,
        "line 1, column 204: the document is nested deeper than 200 levels"
    );
    ok(parsed(
        "Json",
        "Data",
        &format!("{}0{}", "[".repeat(500), "]".repeat(500)),
    )
    .get("r")
    .expect("the attribute is in the value"));
}

#[test]
fn parsing_counts_toward_the_step_limit() {
    let mut limits = Limits::default();
    limits.steps = 1000;
    let source = format!(
        "struct Root {{ r: Result<List<Int>, Str> }}\nr = parseJson({})\n",
        lit(&format!("[{}]", vec!["1"; 5000].join(",")))
    );
    let checked = check_source(&source).expect("the program checks");
    let errors = checked
        .eval(&limits)
        .expect_err("the document is too large");
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0611"),
        "{errors}"
    );
}

#[test]
fn parsing_into_a_type_whose_default_recurses_is_refused() {
    let prelude = "struct S { x: Int = f() }\nstruct Root { n: Int }\n";
    let bodies = [
        "let r: Result<S, Str> = parseJson(\"{}\") in 1",
        "let r: Result<S, Str> = parseToml(\"\") in 1",
        "let r: Result<S, Str> = mk() in 1",
        "let o: Option<S> = none in match o { none => 0, s => (s with { x = 1 }).x }",
    ];
    for body in bodies {
        let source = format!(
            "{prelude}fn g() -> Int = {body}\nfn mk<T>() -> Result<T, Str> = parseJson(\"{{}}\")\nfn f() -> Int = g()\nn = f()\n"
        );
        let errors = check_source(&source).expect_err("the cycle is found");
        assert!(
            errors.iter().any(|d| d.diagnostic.code == "E0610"),
            "{body}\n{errors}"
        );
    }
    let plain = format!("{prelude}fn f() -> Int = 1\nn = f()\n");
    check_source(&plain).expect("a value of `S` that is never built is no occurrence");
    let alias = "
struct S { x: Int where ok = f() }
fn ok(x: Int) -> Bool = let r: Result<S, Str> = parseJson(\"{}\") in true
fn f() -> Int = if ok(1) { 1 } else { 0 }
struct Root { n: S }
n = S {}
";
    let errors = match check_source(alias) {
        Err(errors) => errors,
        Ok(_) => panic!("the cycle runs through the refinement"),
    };
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0610"),
        "{errors}"
    );
}

#[test]
fn a_document_integer_fits_a_float() {
    assert_eq!(
        ok(parsed("Json", "Float", "1").get("r").unwrap()),
        Value::Float(1.0)
    );
    assert_eq!(
        ok(parsed("Json", "Float", "9007199254740993")
            .get("r")
            .unwrap()),
        Value::Float(9_007_199_254_740_992.0)
    );
    assert_eq!(toml_field("Float", "a = 1"), Ok(Value::Float(1.0)));
}

#[test]
fn documents_read_visible_keys_and_compute_hidden_defaults() {
    let root = evaluate(
        r##"
struct Headers {
  hidden base: Str = "b"
  hidden extra: Option<Int>
  ct: Str as "Content-Type" = "t"
  f: Float = 1.0
  u: Str = "#{self.base}/u"
}
let original = Headers {}
let json: Result<Headers, Str> = parseJson(toJson(original))
let toml: Result<Headers, Str> = parseToml("Content-Type = 'other'\nf = 1")
struct Root {
  same: Bool = match json { ok(value) => value == original, err(error) => false }
  tomlFields: Bool = match toml { ok(value) => value.ct == "other" && value.f == 1.0 && value.u == "b/u" && value.extra == none, err(error) => false }
  byName: Result<Headers, Str> = parseJson(r#"{"ct": "x"}"#)
  byHidden: Result<Headers, Str> = parseToml("base = 'x'")
}
"##,
    );
    assert_eq!(root.get("same"), Some(&Value::Bool(true)));
    assert_eq!(root.get("tomlFields"), Some(&Value::Bool(true)));
    assert!(err(root.get("byName").unwrap()).contains("`ct`"));
    assert_eq!(
        err(root.get("byHidden").unwrap()),
        "line 1, column 1: `base` of `Headers` is hidden and cannot be supplied"
    );
}

#[test]
fn document_errors_use_visible_keys_and_name_required_hidden_fields() {
    let root = evaluate(
        r##"
struct Header { hidden name: Str = "internal", title: Str as "name" }
struct Required { hidden k: Str }
struct Shadowed { hidden name: Str, title: Str as "name" }
struct Root {
  distinct: Result<Header, Str> = parseJson(r#"{"name":"external"}"#)
  wrong: Result<Header, Str> = parseToml("name = 1")
  missing: Result<Required, Str> = parseJson("{}")
  shadowed: Result<Shadowed, Str> = parseJson(r#"{"name":"x"}"#)
  path: Result<Path, Str> = parseJson(r#""./file""#)
}
"##,
    );
    assert_eq!(
        ok(root.get("distinct").unwrap()).get("name"),
        Some(&Value::Str("external".into()))
    );
    assert_eq!(
        err(root.get("wrong").unwrap()),
        "line 1, column 8: at `name`, expected `Str`, found an `Int`"
    );
    assert_eq!(
        err(root.get("missing").unwrap()),
        "the hidden field `k` of `Required` has no default"
    );
    assert_eq!(
        err(root.get("shadowed").unwrap()),
        "the hidden field `name` of `Shadowed` has no default"
    );
    assert!(err(root.get("path").unwrap()).contains("`Path`"));
}

#[test]
fn a_rejected_document_check_or_field_refinement_stops_evaluation() {
    for (decl, code) in [
        (
            "struct S { n: Int, check self.n > 0 : \"positive n required\" }",
            "E0806",
        ),
        ("struct S { n: Int where 1..=10 }", "E0803"),
    ] {
        for call in [r#"parseJson("{\"n\":0}")"#, r#"parseToml("n = 0")"#] {
            let errors = evaluation_error(&format!(
                "{decl}\nlet parsed: Result<S, Str> = {call}\nstruct Root {{ n: Int = 0 }}"
            ));
            assert!(errors.iter().any(|d| d.diagnostic.code == code), "{errors}");
        }
    }
}

#[test]
fn data_keeps_the_canonical_json_of_integral_floats() {
    let root = evaluate(
        r#"
let text = toJson([1.0, 1.0e20])
let back: Result<Data, Str> = parseJson(text)
struct Root { same: Bool = match back { ok(value) => toJson(value) == text, err(error) => false } }
"#,
    );
    assert_eq!(root.get("same"), Some(&Value::Bool(true)));
}

#[test]
fn data_reads_back_as_the_type_that_is_expected() {
    let root = evaluate(
        r#"
type Shape = circle(r: Int) | point
struct Window { app: Str, at: Path, icon: Bytes, shape: Shape, seen: Set<Int>, hidden n: Int = 1 }
struct Named { app: Str, seen: List<Float>, title: Option<Str>, shape: Map<Str, Map<Str, Data>> }
struct Count { windows: Map<Str, Data> }
fn window() -> Window = Window {
  app = "term"
  at = ./main.stav
  icon = b"\xff"
  shape = circle(2)
  seen = [2, 1]
  n = 5
}
fn named(data: Data) -> Result<Named, Str> = fromData(data)
fn windows(data: Data) -> Result<Int, Str> =
  let count: Count = try fromData(data) in
  let first: Window = try fromData(count.windows["1"]) in
  ok(first.n + (match first.shape { circle(r) => r * 10, point => 0 }))
struct Root {
  same: Result<Window, Str> = fromData(window())
  nested: Result<Int, Str> = windows({ windows = { "1" = window() } })
  other: Result<Named, Str> = named({ app = "x", seen = window().seen, shape = window().shape })
  name: Result<Str, Str> = fromData(point())
  none_given: Result<Option<Int>, Str> = fromData(none)
}
fn point() -> Shape = point
"#,
    );
    let field = |name: &str| ok(root.get(name).expect("the attribute is in the value"));
    let same = field("same");
    assert_eq!(same.get("icon"), Some(&Value::Bytes(vec![0xff])));
    assert!(matches!(same.get("at"), Some(Value::Path { rel, .. }) if rel == "main.stav"));
    assert_eq!(field("nested"), Value::Int(21));
    assert_eq!(
        field("other").get("seen"),
        Some(&Value::List(vec![Value::Float(1.0), Value::Float(2.0)]))
    );
    assert_eq!(field("name"), Value::Str("point".to_owned()));
    assert_eq!(field("none_given"), Value::None);
}

#[test]
fn data_that_does_not_fit_gives_the_path_and_the_reason() {
    let root = evaluate(
        r#"
struct Item { n: Int, note: Str = "" }
fn items(data: Data) -> Result<List<Item>, Str> = fromData(data)
struct Root {
  kind: Result<List<Item>, Str> = items([{ n = 1 }, { n = "two" }])
  unknown: Result<List<Item>, Str> = items([{ n = 1, m = 2 }])
  missing: Result<List<Item>, Str> = items([{ note = "x" }])
  float: Result<Int, Str> = fromData(1.0)
}
"#,
    );
    let field = |name: &str| err(root.get(name).expect("the attribute is in the value"));
    assert_eq!(field("kind"), "at `1.n`, expected `Int`, found a `Str`");
    assert_eq!(
        field("unknown"),
        "at `0`, `Item` has no field `m`, did you mean `n`?"
    );
    assert_eq!(field("missing"), "at `0.n`, the field `n` is missing");
    assert_eq!(field("float"), "expected `Int`, found a `Float`");
}

#[test]
fn reading_data_needs_a_known_type_without_functions() {
    let error = check_error("let r = fromData(1)\nstruct Root { n: Int }\n");
    assert_eq!(error.code, "E0430");
    let error = check_error(
        "struct Root { r: Result<Fn(Int) -> Int, Str> = fromData(1) }\nfn f() -> Int = 1\n",
    );
    assert_eq!(error.code, "E0412");
    let error =
        check_error("fn f() -> Int = 1\nstruct Root { r: Result<Int, Str> = fromData(f) }\n");
    assert_eq!(error.code, "E0412");
}

#[test]
fn reading_data_counts_toward_the_limits() {
    let source = "let items = map(range(0, 2000), fn(i: Int) = \"item #{i}\")\n\
                  fn read(n: Int) -> Result<List<Str>, Str> = fromData(items)\n\
                  struct Root { r: Int = 0 }\n\
                  r = len(flatten(map(range(0, 1000), fn(i: Int) = match read(i) { ok(value) => value, err(error) => [] })))\n";
    let checked = check_source(source).expect("the program checks");
    let mut steps = Limits::default();
    steps.steps = 200_000;
    let mut bytes = Limits::default();
    bytes.value_bytes = 8 << 20;
    for (limits, code) in [(steps, "E0611"), (bytes, "E0612")] {
        let errors = checked.eval(&limits).expect_err("the limit strikes");
        assert!(errors.iter().any(|d| d.diagnostic.code == code), "{errors}");
    }
}

fn document_values() -> impl proptest::strategy::Strategy<Value = (String, String)> {
    use proptest::prelude::*;
    let leaves = prop_oneof![
        any::<i32>().prop_map(|n| ("Int".into(), n.to_string())),
        any::<bool>().prop_map(|b| ("Bool".into(), b.to_string())),
        any::<String>().prop_map(|s| ("Str".into(), stav::string_literal(&s))),
        any::<i32>().prop_map(|n| ("Float".into(), format!("{n}.0"))),
        (-1.0e21_f64..1.0e21).prop_map(|n| ("Float".into(), format!("{n:?}"))),
        Just(("Option<Int>".into(), "none".into())),
        Just(("Option<Float>".into(), "-1.0e20".into())),
        Just(("Set<Int>".into(), "[2, 1]".into())),
    ];
    leaves.prop_recursive(4, 32, 1, |inner| {
        prop_oneof![
            inner
                .clone()
                .prop_map(|(t, v)| (format!("List<{t}>"), format!("[{v}]"))),
            inner
                .clone()
                .prop_map(|(t, v)| (format!("Map<Str, {t}>"), format!("{{ key = {v} }}"))),
            inner.clone().prop_map(|(t, v)| (
                format!("Envelope<{t}>"),
                format!("Envelope {{ item = {v} }}")
            )),
            inner.prop_map(|(t, v)| (format!("Tagged<{t}>"), format!("item({v})"))),
        ]
    })
}

proptest::proptest! {
    #[test]
    fn canonical_json_reads_back_as_the_generated_type((ty, value) in document_values()) {
        let program = format!(r#"
struct Envelope<T> {{ item: T as "payload", hidden label: Str = "private" }}
type Tagged<T> = | item(value: T)
let original: {ty} = {value}
let back: Result<{ty}, Str> = parseJson(toJson(original))
let read: Result<{ty}, Str> = fromData(original)
struct Root {{ same: Bool = match back {{ ok(value) => value == original && back == read, err(error) => false }} }}
"#);
        proptest::prop_assert_eq!(evaluate(&program).get("same").cloned(), Some(Value::Bool(true)), "{}", program);
    }
}
