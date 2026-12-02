//! Function names as data: `FnName<F>`.

use stav::{
    Arg, CallOptions, Host, ImportRoot, Limits, MemoryLoader, Param, RootSpec, Signature, Value,
    check,
};

const DECIDE: &str = "fn decide(n: Int) -> Bool = n > 0\n";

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
fn a_function_name_is_data_and_renders_as_its_address() {
    let source = format!("{DECIDE}\nstruct Root {{ next: FnName<Fn(Int) -> Bool> = decide }}\n");
    let root = evaluate(&source);
    assert_eq!(root.get("next"), Some(&Value::Str("decide".to_owned())));
}

#[test]
fn a_function_name_is_compared_by_its_address() {
    let source = format!(
        "{DECIDE}\nfn same(a: FnName<Fn(Int) -> Bool>, b: FnName<Fn(Int) -> Bool>) -> Bool = a == b\n\n\
         struct Root {{ same: Bool = same(decide, decide) }}\n"
    );
    let root = evaluate(&source);
    assert_eq!(root.get("same"), Some(&Value::Bool(true)));
}

#[test]
fn a_function_name_can_hold_a_module_function() {
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", "import \"./rules.stav\" as rules\n\nstruct Root { next: FnName<Fn(Int) -> Bool> = rules.decide }\n")
        .with_file("app/rules.stav", DECIDE);
    let host = Host::new(loader);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let value = check(&host, &root)
        .and_then(|checked| checked.eval(&Limits::default()))
        .map(|evaluated| evaluated.value().clone())
        .expect("the program checks and evaluates");
    assert_eq!(
        value.get("next"),
        Some(&Value::Str("rules.decide".to_owned()))
    );
}

#[test]
fn the_first_alias_of_an_entry_names_the_function() {
    let loader = MemoryLoader::new()
        .with_file(
            "app/main.stav",
            "import \"./rules.stav\" as rules\nimport \"./rules.stav\" as r\n\n\
             struct Root { next: FnName<Fn(Int) -> Bool> = r.decide }\n",
        )
        .with_file("app/rules.stav", DECIDE);
    let host = Host::new(loader);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let value = check(&host, &root)
        .and_then(|checked| checked.eval(&Limits::default()))
        .map(|evaluated| evaluated.value().clone())
        .expect("the program checks and evaluates");
    assert_eq!(
        value.get("next"),
        Some(&Value::Str("rules.decide".to_owned()))
    );
}

#[test]
fn a_misspelled_function_is_e0445() {
    let source = format!("{DECIDE}\nstruct Root {{ next: FnName<Fn(Int) -> Bool> = decid }}\n");
    let errors = errors(&source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0445", "{errors}");
    assert!(
        first.diagnostic.message.contains("decid"),
        "{}",
        first.diagnostic.message
    );
    assert!(
        first
            .diagnostic
            .notes
            .iter()
            .chain(first.diagnostic.help.iter())
            .any(|text| text.contains("decide")),
        "{errors}"
    );
}

#[test]
fn a_function_of_another_type_is_e0445() {
    let source = "fn bad(n: Str) -> Bool = n == \"\"\n\n\
                  struct Root { next: FnName<Fn(Int) -> Bool> = bad }\n";
    let errors = errors(source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0445", "{errors}");
    assert!(
        first.diagnostic.message.contains("Fn(Str) -> Bool"),
        "{}",
        first.diagnostic.message
    );
    assert!(
        first.diagnostic.message.contains("Fn(Int) -> Bool"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_function_that_no_entry_reaches_is_e0445() {
    let loader = MemoryLoader::new()
        .with_file(
            "app/main.stav",
            "import \"./middle.stav\" as middle\n\nstruct Root { ok: Bool = middle.ok() }\n",
        )
        .with_file(
            "app/middle.stav",
            "import \"./inner.stav\" as inner\n\nlet chosen: FnName<Fn(Int) -> Bool> = inner.hidden\n\nfn ok() -> Bool = true\n",
        )
        .with_file("app/inner.stav", "fn hidden(n: Int) -> Bool = n > 0\n");
    let host = Host::new(loader);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let errors = check(&host, &root).expect_err("`inner.hidden` has no address");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0445", "{errors}");
    assert!(
        first.diagnostic.message.contains("inner.hidden"),
        "{}",
        first.diagnostic.message
    );
    assert!(
        first.diagnostic.message.contains("address"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_name_that_two_entries_share_is_e0445() {
    let loader = MemoryLoader::new()
        .with_file(
            "app/a.stav",
            "fn decide(n: Int) -> Bool = n > 0\n\nlet chosen: FnName<Fn(Int) -> Bool> = decide\n",
        )
        .with_file(
            "app/b.stav",
            "fn decide(n: Int) -> Bool = n > 0\n\nlet chosen: FnName<Fn(Int) -> Bool> = decide\n",
        );
    let host = Host::new(loader);
    let root = RootSpec::library(
        vec!["app/a.stav".into(), "app/b.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let errors = check(&host, &root).expect_err("`decide` names two functions");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0445", "{errors}");
    assert!(
        first.diagnostic.message.contains("decide"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_function_name_is_data() {
    let source = format!(
        "{DECIDE}\nlet name: FnName<Fn(Int) -> Bool> = decide\n\nstruct Root {{ d: Data = name }}\n"
    );
    let root = evaluate(&source);
    assert_eq!(root.get("d"), Some(&Value::Str("decide".to_owned())));
}

#[test]
fn a_function_name_cannot_be_called() {
    let source = format!(
        "{DECIDE}\nlet name: FnName<Fn(Int) -> Bool> = decide\n\nstruct Root {{ n: Int = name(1) }}\n"
    );
    let errors = errors(&source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0401", "{errors}");
    assert!(
        first.diagnostic.message.contains("cannot be called"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_function_name_needs_a_function_type() {
    let errors = errors("struct Root { next: FnName<Int> = 1 }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0401", "{errors}");
    assert!(
        first.diagnostic.message.contains("function type"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_function_name_field_does_not_make_a_recursive_type() {
    let source = "struct Node { name: FnName<Fn(Node) -> Bool> = is_node }\n\n\
         fn is_node(n: Node) -> Bool = true\n\nstruct Root { node: Node = Node {} }\n";
    let root = evaluate(source);
    let Some(Value::Struct { fields, .. }) = root.get("node") else {
        panic!("`node` is a struct");
    };
    assert_eq!(
        fields.iter().find(|(k, _)| k == "name").map(|(_, v)| v),
        Some(&Value::Str("is_node".to_owned()))
    );
}

#[test]
fn a_declaration_shadows_the_built_in_name_with_a_warning() {
    let host = Host::new(MemoryLoader::new().with_file(
        "app/main.stav",
        "struct FnName { x: Int }\n\nstruct Root { a: FnName = FnName { x = 1 } }\n",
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
    let Some(Value::Struct { fields, .. }) = value.get("a") else {
        panic!("`a` is a struct");
    };
    assert_eq!(
        fields.iter().find(|(k, _)| k == "x").map(|(_, v)| v),
        Some(&Value::Int(1))
    );
}

fn library() -> (Host, RootSpec) {
    let source = "fn echo(name: FnName<Fn(Int) -> Bool>) -> FnName<Fn(Int) -> Bool> = name\n\n\
                  fn decide(n: Int) -> Bool = n > 0\n\n\
                  fn bad(n: Str) -> Bool = n == \"\"\n";
    let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    (host, root)
}

fn program() -> stav::Program {
    let (host, root) = library();
    check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate")
}

#[test]
fn a_dynamic_argument_takes_a_function_name() {
    let program = program();
    let echo = program
        .function_dyn(
            "echo",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`echo` takes and returns an `FnName`");
    assert_eq!(echo.params(), ["FnName<Fn(Int) -> Bool>"]);
    let value = echo
        .call(
            &CallOptions::default(),
            vec![Arg::Value(Value::Str("decide".to_owned()))],
        )
        .expect("the name resolves");
    assert_eq!(value, Value::Str("decide".to_owned()));
}

#[test]
fn a_dynamic_argument_names_its_first_bad_function_name() {
    let program = program();
    let echo = program
        .function_dyn(
            "echo",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`echo` takes and returns an `FnName`");
    let diagnostics = echo
        .call(
            &CallOptions::default(),
            vec![Arg::Value(Value::Str("decid".to_owned()))],
        )
        .expect_err("the name resolves to nothing");
    let first = diagnostics.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0824", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("name"),
        "{}",
        first.diagnostic.message
    );
    assert!(
        first.diagnostic.message.contains("decid"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_dynamic_argument_refuses_a_function_of_another_type() {
    let program = program();
    let echo = program
        .function_dyn(
            "echo",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`echo` takes and returns an `FnName`");
    let diagnostics = echo
        .call(
            &CallOptions::default(),
            vec![Arg::Value(Value::Str("bad".to_owned()))],
        )
        .expect_err("`bad` is not of the parameter's type");
    let first = diagnostics.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0824", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("Fn(Str) -> Bool"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_dynamic_argument_is_reported_at_its_path() {
    let source = "struct Job { next: FnName<Fn(Int) -> Bool> }\n\n\
                  fn run(job: Job) -> FnName<Fn(Int) -> Bool> = job.next\n";
    let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let run = program
        .function_dyn(
            "run",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`run` takes a `Job`");
    let diagnostics = run
        .call(
            &CallOptions::default(),
            vec![Arg::Value(Value::Struct {
                name: "Job".to_owned(),
                fields: vec![("next".to_owned(), Value::Str("decid".to_owned()))],
            })],
        )
        .expect_err("the field is misspelled");
    let first = diagnostics.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0824", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("next"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn an_optional_function_name_is_still_data() {
    let source = format!(
        "{DECIDE}\nlet local: FnName<Fn(Int) -> Bool> = decide\n\n\
         struct Root {{ next: Option<FnName<Fn(Int) -> Bool>> = local }}\n"
    );
    let root = evaluate(&source);
    assert_eq!(root.get("next"), Some(&Value::Str("decide".to_owned())));
}

#[test]
fn a_function_name_list_renders_each_address() {
    let source = format!(
        "{DECIDE}\nstruct Root {{ names: List<FnName<Fn(Int) -> Bool>> = [decide, decide] }}\n"
    );
    let root = evaluate(&source);
    assert_eq!(
        root.get("names"),
        Some(&Value::List(vec![
            Value::Str("decide".to_owned()),
            Value::Str("decide".to_owned()),
        ]))
    );
}

#[test]
fn two_written_aliases_of_one_function_are_equal() {
    let loader = MemoryLoader::new()
        .with_file(
            "app/main.stav",
            "import \"./rules.stav\" as rules\nimport \"./rules.stav\" as r\n\n\
             fn same(a: FnName<Fn(Int) -> Bool>, b: FnName<Fn(Int) -> Bool>) -> Bool = a == b\n\n\
             struct Root { same: Bool = same(rules.decide, r.decide) }\n",
        )
        .with_file("app/rules.stav", DECIDE);
    let host = Host::new(loader);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let value = check(&host, &root)
        .and_then(|checked| checked.eval(&Limits::default()))
        .map(|evaluated| evaluated.value().clone())
        .expect("the program checks and evaluates");
    assert_eq!(value.get("same"), Some(&Value::Bool(true)));
}

#[test]
fn a_refined_function_type_fits_the_plain_one() {
    let source = format!(
        "{DECIDE}\nlet refined: FnName<Fn(Int where 1..) -> Bool> = decide\n\
         let plain: FnName<Fn(Int) -> Bool> = refined\n\n\
         struct Root {{ next: FnName<Fn(Int) -> Bool> = plain }}\n"
    );
    let root = evaluate(&source);
    assert_eq!(root.get("next"), Some(&Value::Str("decide".to_owned())));
}

#[test]
fn a_frozen_function_name_survives_the_thaw() {
    let source = "let chosen: FnName<Fn(Int) -> Bool> = decide\n\n\
                  fn echo() -> FnName<Fn(Int) -> Bool> = chosen\n\n\
                  fn decide(n: Int) -> Bool = n > 0\n";
    let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the binding freezes");
    let echo = program
        .function_dyn("echo", &Signature::new().returns(Param::Dynamic))
        .expect("`echo` returns an `FnName`");
    assert_eq!(
        echo.call(&CallOptions::default(), vec![])
            .expect("the frozen name is copied"),
        Value::Str("decide".to_owned())
    );
}

#[test]
fn a_dynamic_argument_is_canonicalized() {
    let loader = MemoryLoader::new()
        .with_file(
            "app/lib.stav",
            "import \"./rules.stav\" as rules\nimport \"./rules.stav\" as r\n\n\
             fn echo(name: FnName<Fn(Int) -> Bool>) -> FnName<Fn(Int) -> Bool> = name\n",
        )
        .with_file("app/rules.stav", DECIDE);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let echo = program
        .function_dyn(
            "echo",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`echo` takes and returns an `FnName`");
    assert_eq!(
        echo.call(
            &CallOptions::default(),
            vec![Arg::Value(Value::Str("r.decide".to_owned()))]
        )
        .expect("the alias resolves"),
        Value::Str("rules.decide".to_owned())
    );
}

#[test]
fn an_alias_that_two_entries_bind_differently_is_e0445() {
    let loader = MemoryLoader::new()
        .with_file(
            "app/a.stav",
            "import \"./x.stav\" as rules\n\nlet chosen: FnName<Fn(Int) -> Bool> = rules.decide\n",
        )
        .with_file("app/x.stav", DECIDE)
        .with_file(
            "app/b.stav",
            "import \"./y.stav\" as rules\n\nlet chosen: FnName<Fn(Int) -> Bool> = rules.decide\n",
        )
        .with_file("app/y.stav", DECIDE);
    let host = Host::new(loader);
    let root = RootSpec::library(
        vec!["app/a.stav".into(), "app/b.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let errors = check(&host, &root).expect_err("`rules` names two modules");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0445", "{errors}");
}
