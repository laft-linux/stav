//! Record update: `value with { field = value }`.

use stav::{CallOptions, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Value, check};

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

const ITEM: &str = "struct Item { name: Str, tags: List<Str> = [], count: Int = 0 }\n";

#[test]
fn a_record_update_replaces_the_named_fields() {
    let source = format!(
        "{ITEM}struct Root {{\n  a: Item = Item {{ name = \"a\", tags = [\"x\"], count = 1 }}\n  \
         b: Item = self.a with {{ count = 2 }}\n  c: Item = self.a with {{ tags = [\"y\"] }}\n}}\n"
    );
    let root = evaluate(&source);
    let item = |name: &str, tags: &[&str], count: i64| Value::Struct {
        name: "Item".to_owned(),
        fields: vec![
            ("name".to_owned(), Value::Str(name.to_owned())),
            (
                "tags".to_owned(),
                Value::List(tags.iter().map(|t| Value::Str((*t).to_owned())).collect()),
            ),
            ("count".to_owned(), Value::Int(count)),
        ],
    };
    assert_eq!(root.get("b"), Some(&item("a", &["x"], 2)));
    assert_eq!(root.get("c"), Some(&item("a", &["y"], 1)));
}

#[test]
fn a_record_update_replaces_a_list_wholesale() {
    let source = format!(
        "{ITEM}struct Root {{\n  a: Item = Item {{ name = \"a\", tags = [\"x\", \"z\"] }}\n  \
         b: Item = self.a with {{ tags = [\"y\"] }}\n}}\n"
    );
    let root = evaluate(&source);
    let Some(Value::Struct { fields, .. }) = root.get("b") else {
        panic!("`b` is a struct");
    };
    assert_eq!(
        fields.iter().find(|(k, _)| k == "tags").map(|(_, v)| v),
        Some(&Value::List(vec![Value::Str("y".to_owned())]))
    );
}

#[test]
fn a_record_update_names_a_missing_field() {
    let source = "struct S { count: Int = 0 }\n\nstruct Root { a: S = S {} with { cuont = 1 } }\n";
    let errors = errors(source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0302", "{errors}");
    assert!(
        first.diagnostic.message.contains("has no field `cuont`"),
        "{}",
        first.diagnostic.message
    );
    assert!(
        first
            .diagnostic
            .help
            .as_deref()
            .is_some_and(|help| help.contains("count")),
        "{errors}"
    );
}

#[test]
fn a_record_update_needs_a_struct() {
    let source = "struct Root { a: Int = 1 with { x = 1 } }\n";
    let errors = errors(source);
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.code,
        "E0401",
        "{errors}"
    );
}

#[test]
fn a_function_named_with_still_works() {
    let source = "fn with(feature: Str, enabled: Bool) -> Str = if enabled { feature } else { \"\" }\n\
                  struct Root { a: Str = with(\"x\", true) }\n";
    assert_eq!(evaluate(source).get("a"), Some(&Value::Str("x".to_owned())));
}

#[test]
fn a_record_update_threads_state_through_fold() {
    let source = "struct Count { blank: Int = 0, text: Int = 0 }\n\n\
                  struct Root {\n  lines: List<Str> = [\"\", \"a\", \"\"]\n  \
                  counts: Count = fold(self.lines, Count {}, fn(c: Count, line: Str) = \
                  if trim(line) == \"\" { c with { blank = c.blank + 1 } } else { c with { text = c.text + 1 } })\n}\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("counts").and_then(|c| c.get("blank")),
        Some(&Value::Int(2))
    );
    assert_eq!(
        root.get("counts").and_then(|c| c.get("text")),
        Some(&Value::Int(1))
    );
}

#[test]
fn a_function_named_with_in_the_library_fixture_still_works() {
    let source = include_str!("fixtures/format/formatted/library.stav");
    let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the fixture checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let with = program
        .function::<(String, bool), String>("with")
        .expect("`with` takes a `Str` and a `Bool`");
    assert_eq!(
        with.call(&CallOptions::default(), ("ssl".to_owned(), true))
            .expect("the call succeeds"),
        "--with-ssl"
    );
}

#[test]
fn a_record_update_runs_the_refinements_and_checks() {
    let refinement = "struct S { n: Int where 1..=9 = 1 }\n\n\
                      struct Root { a: S = S {} with { n = 10 } }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", refinement));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let diagnostics = check(&host, &root)
        .expect("the program checks")
        .eval(&Limits::default())
        .expect_err("ten is outside the refinement");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0803",
        "{diagnostics}"
    );
    let source = "struct S { n: Int = 1, check self.n != 5 : \"five\" }\n\n\
                  struct Root { a: S = S {} with { n = 5 } }\n";
    let diagnostics = {
        let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
        let root = RootSpec::new(
            "Root",
            vec!["app/main.stav".into()],
            vec![ImportRoot::new("app")],
        );
        check(&host, &root)
            .expect("the program checks")
            .eval(&Limits::default())
            .expect_err("the check fails")
    };
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0806",
        "{diagnostics}"
    );
}

#[test]
fn a_record_update_in_a_condition_needs_parentheses() {
    let bare = "struct S { n: Int = 0 }\nstruct Root { s: S = S {}\n  \
                a: Int = if s with { n = 1 } { 1 } else { 2 } }\n";
    assert!(
        !stav::parse(bare).diagnostics.is_empty(),
        "the condition needs parentheses"
    );
    let wrapped = "struct S { n: Int = 0 }\nstruct Root { s: S = S {}\n  \
                   a: Int = if (s with { n = 1 }) { 1 } else { 2 } }\n";
    assert!(
        stav::parse(wrapped).diagnostics.is_empty(),
        "parentheses make the condition parse"
    );
}

#[test]
fn a_map_literal_base_takes_the_expected_struct() {
    let source = "struct S { n: Int = 0 }\n\nstruct Root { a: S = { n = 1 } with { n = 2 } }\n";
    let root = evaluate(source);
    assert_eq!(root.get("a").and_then(|a| a.get("n")), Some(&Value::Int(2)));
}
