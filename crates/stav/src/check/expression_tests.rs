use super::*;
use crate::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, Signature, check};

const PRELUDE: &str = "
type Action = close | go(to: Int where 0..=9)
struct Window { id: Int, title: Str = \"\" }
";

const SHAPES: &str = "
type Shape = dot | circle(r: Int)
fn round(r: Int) -> Shape = circle(r)
fn half(n: Int) -> Int = 10 / n
let unit = 1
";

const MAIN: &str = "import \"./shapes.stav\" as shapes
let gap = 8
let names = [\"web\", \"mail\"]
fn twice(n: Int) -> Int = n * 2
fn maybe(n: Int) -> Option<Int> = if n > 2 { none } else { n }
fn first(windows: List<Window>) -> Str = windows[0].title
struct Local { shape: shapes.Shape = shapes.round(1) }
port = gap
";

fn program(main: &str, entries: &[&str]) -> Checked {
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file("app/shapes.stav", SHAPES);
    let mut host = Host::new(loader);
    host.prelude
        .push(crate::Source::new("prelude.stav", PRELUDE));
    host.prelude.push(crate::Source::new(
        "root.stav",
        "struct Root { port: Int = 0 }",
    ));
    let entries = entries.iter().map(Into::into).collect();
    let root = RootSpec::new("Root", entries, vec![ImportRoot::new("app")]);
    check(&host, &root).unwrap_or_else(|errors| panic!("{errors}"))
}

fn main_program() -> Checked {
    program(MAIN, &["app/main.stav"])
}

fn with(expression: &Expression) -> Result<CheckedExpression, Diagnostics> {
    main_program().with_expression(expression, &CheckOptions::default())
}

fn value(expression: &Expression, args: Vec<Arg>) -> Result<Value, Diagnostics> {
    let limits = Limits::default();
    let prepared = with(expression)?.prepare(&limits)?;
    prepared.call(&CallOptions::from(&limits), args)
}

fn json(expression: &Expression, args: Vec<Arg>) -> String {
    let value = value(expression, args).unwrap_or_else(|errors| panic!("{errors}"));
    value
        .render(crate::Format::Json)
        .unwrap()
        .split_whitespace()
        .collect()
}

fn text(text: &str) -> Expression {
    Expression::new(text)
}

/// Returns every error with its code, its file, its place, its message and
/// every label and help.
fn shown(errors: &Diagnostics) -> Vec<String> {
    let one = |found: &FileDiagnostic| {
        let d = &found.diagnostic;
        let file = found
            .file
            .map_or("", |file| errors.file_name(file).unwrap());
        let mut line = format!(
            "{} {file} {}..{} {}",
            d.code, d.span.start, d.span.end, d.message
        );
        for label in &d.labels {
            let file = label.file.or(found.file);
            let file = file.map_or("", |file| errors.file_name(file).unwrap());
            line.push_str(&format!(" [{file} {}]", label.message));
        }
        for note in &d.notes {
            line.push_str(&format!(" / {note}"));
        }
        if let Some(help) = &d.help {
            line.push_str(&format!(" ({help})"));
        }
        line
    };
    errors.iter().map(one).collect()
}

fn refused(expression: &Expression) -> Vec<String> {
    shown(
        &with(expression)
            .map(|checked| checked.ty().to_owned())
            .unwrap_err(),
    )
}

#[test]
fn an_expression_uses_the_names_of_the_entry_and_its_parameters() {
    let fields = [("id", Value::Int(3)), ("title", Value::Str("a".into()))];
    let window = Value::Map(fields.map(|(key, value)| (key.into(), value)).into());
    let expression = text("twice(gap) + shapes.unit + len(windows) + Window { id = 1 }.id")
        .param("windows", "List<Window>");
    let windows = Value::List(vec![window.clone(), window]);
    assert_eq!(json(&expression, vec![Arg::Value(windows)]), "20");
    let hiding = text("names + 1").param("names", "Int");
    assert_eq!(json(&hiding, vec![Arg::Value(Value::Int(1))]), "2");
}

#[test]
fn an_expression_without_an_entry_file_sees_the_prelude() {
    let checked = program(MAIN, &[]);
    let opts = CheckOptions::default();
    let expression = checked.with_expression(&text("Window { id = len([1]) }"), &opts);
    assert_eq!(expression.unwrap().ty(), "Window");
    let errors = checked.with_expression(&text("gap"), &opts).unwrap_err();
    assert_eq!(
        shown(&errors),
        ["E0302 <expression> 0..3 unknown name `gap`"]
    );
}

#[test]
fn an_expected_type_gives_a_variant_and_an_empty_list_their_type() {
    assert!(refused(&text("close"))[0].starts_with("E0302 <expression> 0..5"));
    assert_eq!(json(&text("close").expect("Action"), vec![]), r#""close""#);
    assert_eq!(json(&text("[]").expect("List<Window>"), vec![]), "[]");
    assert_eq!(
        json(&text("go(3)").expect("Action"), vec![]),
        r#"{"go":{"to":3}}"#
    );
    assert_eq!(
        refused(&text("1").expect("Str")),
        ["E0401 <expression> 0..1 expected `Str`, found `Int`"]
    );
}

#[test]
fn the_type_of_an_expression_is_known_without_its_module() {
    assert_eq!(with(&text("Local {}.shape")).unwrap().ty(), "Shape");
    let checked = with(&text("fn(n: Int where 0.., s: Shape) = [s]").param("x", "Int"));
    assert!(
        checked.is_err(),
        "the entry does not name `Shape` without its module"
    );
    let checked = with(&text("fn(n: Int where 0.., s: shapes.Shape) = [s]")).unwrap();
    let function = checked.function().unwrap();
    assert_eq!(function.params, ["Int", "Shape"]);
    assert_eq!(function.result, "List<Shape>");
    assert_eq!(
        with(&text("first")).unwrap().ty(),
        "Fn(List<Window>) -> Str"
    );
    assert_eq!(with(&text("gap")).unwrap().function(), None);
}

#[test]
fn a_function_is_no_value_and_can_be_called_with_a_parameter() {
    let errors = with(&text(" twice")).unwrap().prepare(&Limits::default());
    assert_eq!(
        shown(&errors.unwrap_err()),
        [
            "E0412 <expression> 1..6 a `Data` value cannot hold `Fn(Int) -> Int` (functions, parts and capabilities are not data)"
        ]
    );
    let expression = text("(twice)(x)").param("x", "Int");
    let prepared = with(&expression)
        .unwrap()
        .prepare(&Limits::default())
        .unwrap();
    let limits = Limits::default();
    let call = |n| prepared.call(&CallOptions::from(&limits), vec![Arg::Value(Value::Int(n))]);
    assert_eq!(call(2).unwrap(), Value::Int(4));
    assert_eq!(call(5).unwrap(), Value::Int(10));
}

#[test]
fn a_text_that_is_not_one_expression_is_an_error_at_its_place() {
    for (source, expected) in [
        (
            "1\nport = 2",
            "E0210 <expression> 2..6 expected the end of the expression, found `port`",
        ),
        (
            "1, 2",
            "E0210 <expression> 1..2 expected the end of the expression, found `,`",
        ),
        (
            "(1",
            "E0210 <expression> 0..1 unclosed `(` (add `)` to close it)",
        ),
        (
            "",
            "E0210 <expression> 0..0 expected an expression, found the end of the file",
        ),
        (
            "nmaes",
            "E0302 <expression> 0..5 unknown name `nmaes` (did you mean `names`?)",
        ),
        (
            "self.port",
            "E0606 <expression> 0..9 `self` cannot be used in an expression (pass the value as a parameter instead)",
        ),
    ] {
        assert_eq!(refused(&text(source)), [expected], "{source:?}");
    }
    let open = refused(&text("\"abc"));
    assert_eq!(open.len(), 1, "{open:?}");
    assert!(open[0].contains(" <expression> 0.."), "{open:?}");
}

#[test]
fn an_expression_reads_like_one_and_not_like_a_file() {
    assert_eq!(json(&text("\n  gap +\n    1 # more\n\n"), vec![]), "9");
    assert_eq!(json(&text("#! edition 99\ngap"), vec![]), "8");
}

#[test]
fn a_file_cannot_be_included_by_an_expression() {
    let errors = refused(&text("part { include \"./shapes.stav\" }").expect("Part<Window>"));
    assert_eq!(
        errors,
        ["E0701 <expression> 7..30 an expression cannot include a file"]
    );
}

#[test]
fn wrong_parameters_and_types_are_named_without_a_file() {
    for (expression, expected) in [
        (
            text("1").param("a b", "Int"),
            "`a b` is no name for a parameter",
        ),
        (
            text("1").param("if", "Int"),
            "`if` is no name for a parameter",
        ),
        (text("1").param("", "Int"), "`` is no name for a parameter"),
        (
            text("1").param("a", "Int").param("a", "Str"),
            "the parameter `a` is given twice",
        ),
        (
            text("a").param("a", "Windw"),
            "the type of the parameter `a` is wrong: unknown type `Windw` (did you mean `Window`?)",
        ),
        (
            text("1").param("a", "Int }"),
            "the type of the parameter `a` is wrong: expected the end of the type, found `}`",
        ),
        (
            text("1").expect("List<"),
            "the expected type is wrong: expected a type, found the end of the file",
        ),
        (
            text("1").expect("Int where nope"),
            "the expected type is wrong: unknown predicate `nope`",
        ),
    ] {
        let found = refused(&expression);
        assert_eq!(found, [format!("E0826  0..0 {expected}")]);
    }
}

#[test]
fn no_label_of_a_failed_evaluation_is_about_the_call_that_the_host_made() {
    let failed = |expression: &Expression, args| shown(&value(expression, args).unwrap_err());
    assert_eq!(
        failed(&text(" 1 / (gap - 8)"), vec![]),
        ["E0603 <expression> 3..4 division by zero"]
    );
    let inner = failed(&text("shapes.half(0)"), vec![]);
    assert_eq!(inner.len(), 1);
    assert!(inner[0].starts_with("E0603 app/shapes.stav"), "{inner:?}");
    assert!(
        inner[0].ends_with("[<expression> in this call of `half`]"),
        "{inner:?}"
    );
    let refined = failed(&text("gap").expect("Int where ..=3"), vec![]);
    assert_eq!(refined.len(), 1);
    assert!(
        refined[0].starts_with("E0803 <expression> 0..3"),
        "{refined:?}"
    );
    assert!(!refined[0].contains("this call"), "{refined:?}");
    let argument = text("x").param("x", "Int");
    assert_eq!(
        failed(&argument, vec![Arg::Value(Value::Bool(true))]),
        [
            "E0824 <expression> 0..0 the value for the parameter `x` of `<expression>` does not fit `Int`: expected `Int`, found a `Bool`"
        ]
    );
}

#[test]
fn a_program_with_errors_gives_its_own() {
    let host =
        Host::new(MemoryLoader::new().with_file("app/main.stav", "struct Root { a: Nt = 1 }"));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let analyzed = crate::analyze(&host, &root);
    let errors = analyzed.with_expression(&text("1"), &CheckOptions::default());
    assert!(shown(&errors.unwrap_err())[0].starts_with("E0302 app/main.stav"));
}

#[test]
fn an_expression_gives_what_a_function_with_its_body_gives() {
    let limits = Limits::default();
    let opts = CallOptions::from(&limits);
    let window = "Window { id = x, title = \"a\" }";
    for (body, ty) in [
        ("x + gap", "Int"),
        ("go(x)", "Action"),
        ("go(x + 20)", "Action"),
        (window, "Window"),
        ("[for n in range(0, x) if n > 1 -> n]", "List<Int>"),
        ("if x > 100 { none } else { names[x] }", "Option<Str>"),
        ("try maybe(x)", "Option<Int>"),
        ("{ \"a\" = x }", "Map<Str, Int where ..=2>"),
        ("names[7]", "Str"),
        ("shapes.half(x - 3)", "Int"),
        ("(let y = x * 2 in y + 1)", "Int"),
        ("toFloat(x) / 0.0", "Float"),
    ] {
        let main = format!("{MAIN}fn body(x: Int) -> {ty} = {body}\n");
        let program = program(&main, &["app/main.stav"]);
        let expression = text(body).param("x", "Int").expect(ty);
        let expression = program.with_expression(&expression, &CheckOptions::default());
        let prepared = expression
            .unwrap_or_else(|e| panic!("{e}"))
            .prepare(&limits)
            .unwrap();
        let args = || vec![Arg::Value(Value::Int(3))];
        let ours = prepared.call(&opts, args());
        let ready = program.prepare(&limits).unwrap();
        let signature = Signature::new().param(crate::Param::of::<i64>());
        let address = ready.function_dyn("body", &signature);
        let theirs = match address {
            Ok(function) => function.call(&opts, args()),
            Err(crate::LookupError::Mismatch { found, .. }) => ready
                .function_dyn("body", &found)
                .unwrap()
                .call(&opts, args()),
            Err(error) => panic!("{error}"),
        };
        let code = |errors: &Diagnostics| errors.iter().next().unwrap().diagnostic.code;
        match (ours, theirs) {
            (Ok(ours), Ok(theirs)) => assert_eq!(ours, theirs, "{body}"),
            (Err(ours), Err(theirs)) => assert_eq!(code(&ours), code(&theirs), "{body}"),
            (ours, theirs) => panic!("{body}: {ours:?} and {theirs:?}"),
        }
    }
}

#[test]
fn a_refinement_can_call_a_function_of_the_program() {
    let main = "fn even(n: Int) -> Bool = n % 2 == 0\nport = 1\n";
    let checked = program(main, &["app/main.stav"]);
    let limits = Limits::default();
    let run = |expression: Expression, args: Vec<Arg>| {
        let checked = checked.with_expression(&expression, &CheckOptions::default())?;
        checked
            .prepare(&limits)?
            .call(&CallOptions::from(&limits), args)
    };
    let expected = text("4").expect("Int where even");
    assert_eq!(run(expected, vec![]).unwrap(), Value::Int(4));
    let param = text("x").param("x", "Int where even");
    let args = vec![Arg::Value(Value::Int(2))];
    assert_eq!(run(param, args).unwrap(), Value::Int(2));
    let lambda = text("(fn(a: Int where even) = a)(6)");
    assert_eq!(run(lambda, vec![]).unwrap(), Value::Int(6));
    let odd = run(text("3").expect("Int where even"), vec![]).unwrap_err();
    assert_eq!(
        shown(&odd),
        [
            "E0803 <expression> 0..1 value violates a refinement [<expression> `even` is false for 3] \
          / constraint declared in the expected type"
        ]
    );
}

#[test]
fn the_text_of_a_long_type_is_cut() {
    let main = "struct Pair<A, B> { a: A, b: B }\n\
                fn both<T>(x: T) -> Pair<T, T> = Pair { a = x, b = x }\nport = 1\n";
    let checked = program(main, &["app/main.stav"]);
    let nested = format!("{}1{}", "both(".repeat(40), ")".repeat(40));
    let found = checked.with_expression(&text(&nested), &CheckOptions::default());
    let ty = found.unwrap().ty().to_owned();
    assert!(ty.len() < 5000 && ty.ends_with("..."), "{}", ty.len());
    let lambda = format!("fn(x: Int) = {nested}");
    let found = checked.with_expression(&text(&lambda), &CheckOptions::default());
    let found = found.unwrap();
    assert!(found.function().unwrap().result.len() < 5000);
    assert!(found.prepare(&Limits::default()).is_err());
}

#[test]
fn an_expression_that_reads_an_opaque_field_is_refused() {
    let main = "struct Sys { package: Int = 1, n: Int = 2 }\nlet sys = Sys {}\n\
                fn rd(s: Sys) -> Int = s.n\nport = 1\n";
    let loader = MemoryLoader::new().with_file("app/main.stav", main);
    let mut host = Host::new(loader);
    let root = "struct Root { port: Int = 0 }";
    host.prelude.push(crate::Source::new("root.stav", root));
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    root.opaque.push(crate::FieldName::new("Sys", "package"));
    let checked = check(&host, &root).unwrap();
    for source in ["sys", "1 + rd(sys)", "sys.package"] {
        let found = checked.with_expression(&text(source), &CheckOptions::default());
        let errors = found.unwrap_err();
        let found: Vec<_> = errors.iter().collect();
        assert_eq!(found.len(), 1, "{errors}");
        let diagnostic = &found[0].diagnostic;
        assert_eq!(diagnostic.code, "E0619");
        assert!(diagnostic.message.contains("`Sys.package`"), "{errors}");
        assert!(source[diagnostic.span.range()].contains("sys"));
    }
}

#[test]
fn an_argument_that_violates_its_type_names_the_parameter() {
    let expression = text("twice(3) + x").param("x", "Int where ..=2");
    let errors = value(&expression, vec![Arg::Value(Value::Int(3))]).unwrap_err();
    assert_eq!(
        shown(&errors),
        [
            "E0824 <expression> 0..0 the value for the parameter `x` of `<expression>` does not fit \
          `Int`: 3 is not in ..=2 / constraint declared in the type of the parameter `x`"
        ]
    );
}

#[test]
fn an_error_in_a_type_of_the_host_has_no_file() {
    let main = "fn low(n: Int, m: Int) -> Bool = n > m\nport = 1\n";
    let checked = program(main, &["app/main.stav"]);
    let limits = Limits::default();
    let expression = text("1").expect("Int where low(1 / 0)");
    let checked = checked.with_expression(&expression, &CheckOptions::default());
    let prepared = checked.unwrap().prepare(&limits).unwrap();
    let errors = prepared
        .call(&CallOptions::from(&limits), vec![])
        .unwrap_err();
    let found = shown(&errors);
    assert_eq!(found.len(), 1);
    assert!(
        found[0].starts_with("E0603  0..0 the expected type is wrong: division by zero"),
        "{found:?}"
    );
    assert!(!found[0].contains("[<the"), "{found:?}");
}

#[test]
fn the_same_mistake_in_two_types_and_the_expression_is_reported_three_times() {
    let expression = text("Windw {}").param("x", "Windw").param("y", "Windw");
    let found = refused(&expression);
    assert_eq!(found.len(), 3, "{found:?}");
}
