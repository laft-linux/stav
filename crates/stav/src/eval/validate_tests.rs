//! Tests for validating a program without its application.

use std::collections::BTreeMap;

use crate::{
    Checked, FieldName, Host, HostBuilder, HostError, HostFn, HostModule, ImplicitRefs, ImportRoot,
    Limits, MemoryLoader, RootSpec, Source, SymbolType, check,
};

/// The interface of an application, with a field for most kinds of type.
const INTERFACE: &str = r#"#! interface 1 stav 0.1.0
#! root Config

type Port = Int where 1..=65535

struct Server {
  name: Str
  port: Port = 80
}

struct Range {
  min: Int = 0
  max: Int = 10
  check self.min <= self.max : "min exceeds max"
}

struct Site {
  server: Server = Server { name = "site" }
  n: Int = 0
}

type Action = quit | run(command: Str where nonEmpty, times: Port = 1)

struct Config {
  name: Str
  port: Port = 8080
  cols: Port = 80
  level: Int = 0
  range: Range = {}
  server: Option<Server>
  servers: Map<Str, Server> where ..=2 = {} block host
  site: Site = {}
  hosts: Map<Str, Int> where ..=1 = {}
  tags: List<Str> where ..=2 = []
  marks: Set<Str> where ..=1 = []
  action: Action = quit
  maybe: Option<Port>
  data: Data = {}
  sum: Int = self.level + 1
  sub: Server = Server { name = "sub" }
}

#! module app/ui

type Mode = dark | light

struct Theme {
  mode: Mode
  width: Int
}

let limit = 10

fn width(Str) -> Int
fn enabled() -> Bool
fn mode() -> Mode
fn host() -> Str
fn hosts() -> List<Str>
fn theme() -> Theme
fn find() -> Option<Int>
"#;

fn against(source: &str) -> Checked {
    let source = format!("import \"app/ui\" as ui\n{source}\n");
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let (host, mut root) = Host::from_interface("app.stav", INTERFACE, loader)
        .unwrap_or_else(|errors| panic!("the interface is invalid:\n{errors}"));
    root.entries.push("app/main.stav".into());
    root.import_roots.push(ImportRoot::new("app"));
    checked(&host, &root)
}

fn checked(host: &Host, root: &RootSpec) -> Checked {
    check(host, root).unwrap_or_else(|errors| panic!("the file does not check:\n{errors}"))
}

fn codes(result: Result<(), crate::Diagnostics>) -> Vec<&'static str> {
    result.err().map_or_else(Vec::new, |errors| {
        errors.iter().map(|e| e.diagnostic.code).collect()
    })
}

/// Validates a file that sets `name` against the interface.
fn errors(source: &str) -> Vec<&'static str> {
    codes(against(&format!("name = \"n\"\n{source}")).validate(&Limits::default()))
}

fn rendered(source: &str) -> String {
    against(&format!("name = \"n\"\n{source}"))
        .validate(&Limits::default())
        .expect_err("the file has an error")
        .to_string()
}

/// Returns whether validation knows the value of `expr`, which has a type
/// with equality, after the top-level declarations `lets`.
#[track_caller]
fn known(lets: &str, expr: &str) -> bool {
    let found = errors(&format!(
        "{lets}\nport = if ({expr}) == ({expr}) {{ 70000 }} else {{ 70001 }}"
    ));
    match found.as_slice() {
        [] => false,
        ["E0803"] => true,
        other => panic!("{expr} gives {other:?}"),
    }
}

/// Asserts that validation knows that `expr` has the value `value`, after
/// the top-level declarations `lets`.
#[track_caller]
fn assert_known(lets: &str, expr: &str, value: &str) {
    let found = errors(&format!(
        "{lets}\nport = if ({expr}) == ({value}) {{ 70000 }} else {{ 80 }}"
    ));
    assert_eq!(found, ["E0803"], "{expr} is not {value}");
}

/// Returns the root `Root` of the file `app/main.stav`.
fn app() -> RootSpec {
    RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    )
}

fn plain(source: &str) -> Checked {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    checked(&host, &app())
}

#[test]
fn a_known_value_that_violates_a_refinement_is_reported_at_its_place() {
    let checked = against("name = \"n\"\nport = 70000");
    let errors = checked.validate(&Limits::default()).unwrap_err();
    let found: Vec<_> = errors.iter().collect();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].diagnostic.code, "E0803");
    let span = found[0].diagnostic.span;
    let text = "import \"app/ui\" as ui\nname = \"n\"\nport = 70000\n";
    assert_eq!(&text[span.range()], "70000");
}

#[test]
fn a_value_from_a_host_function_violates_no_refinement() {
    assert!(errors("cols = ui.width(\"x\")").is_empty());
}

#[test]
fn an_unknown_winner_conflicts_with_nothing() {
    assert_eq!(errors("port = 81\nport = 82"), ["E0501"]);
    assert!(errors("port = 81\nport = ui.width(\"x\")").is_empty());
}

#[test]
fn known_winners_beside_an_unknown_one_still_conflict() {
    assert_eq!(
        errors("port = 81\nport = ui.width(\"x\")\nport = 82"),
        ["E0501"]
    );
}

#[test]
fn an_unknown_loser_leaves_the_winner_known() {
    assert_eq!(
        errors("port = ui.width(\"x\")\nport = force(70000)"),
        ["E0803"]
    );
    assert_eq!(errors("maybe = ui.find()\nmaybe = force(70000)"), ["E0803"]);
}

#[test]
fn a_statement_with_an_unknown_condition_leaves_its_body_unknown() {
    assert!(errors("if ui.enabled() { port = force(80) }\nport = 70000").is_empty());
    let source = "if ui.enabled() { name = \"x\" }";
    assert!(codes(against(source).validate(&Limits::default())).is_empty());
}

#[test]
fn a_skipped_statement_in_a_block_leaves_the_rest_of_the_file_known() {
    let block = "server { name = \"a\"\n if ui.enabled() { port = 1 } }\n";
    assert_eq!(errors(&format!("{block}port = 70000")), ["E0803"]);
    assert!(errors(&format!("{block}server {{ port = 70000 }}")).is_empty());
}

#[test]
fn a_loop_over_an_unknown_list_leaves_its_body_unknown() {
    let block = "server { for h in ui.hosts() { name = h } }\n";
    assert!(errors(block).is_empty());
    assert_eq!(errors(&format!("{block}port = 70000")), ["E0803"]);
}

#[test]
fn a_block_with_an_unknown_label_leaves_its_body_unknown() {
    assert!(errors("host \"#{ui.host()}\" { port = 70000 }").is_empty());
    assert_eq!(errors("host a { name = \"a\"\n port = 70000 }"), ["E0803"]);
}

#[test]
fn an_unknown_part_leaves_the_block_that_includes_it_unknown() {
    let source = "let p: Part<Server> = if ui.enabled() { part { name = \"a\" } } else { part { } }\n\
                  server { include p }\n";
    assert!(errors(source).is_empty());
    assert_eq!(errors(&format!("{source}port = 70000")), ["E0803"]);
    assert_eq!(errors("server { port = 81 }"), ["E0801"]);
}

#[test]
fn a_required_field_that_nothing_sets_is_reported() {
    let found = codes(against("port = 1").validate(&Limits::default()));
    assert_eq!(found, ["E0801"]);
}

#[test]
fn a_whole_value_from_the_application_is_unknown_at_every_path_under_it() {
    let make = "fn made(n: Int) -> Server = if n > 1 { Server { name = \"a\" } } else { Server { name = \"b\" } }\n";
    assert!(
        errors(&format!(
            "{make}server = made(ui.width(\"x\"))\nserver {{ port = 70000 }}"
        ))
        .is_empty()
    );
    assert_eq!(
        errors(&format!(
            "{make}server = made(ui.width(\"x\"))\nport = 70000"
        )),
        ["E0803"]
    );
}

#[test]
fn a_literal_keeps_the_known_values_beside_an_unknown_one() {
    assert_eq!(
        errors("server = Server { name = ui.host(), port = 70000 }"),
        ["E0803"]
    );
    assert_known("let l = [1, ui.width(\"x\")]", "l[0]", "1");
    assert!(!known("let l = [1, ui.width(\"x\")]", "l[1]"));
    assert_known("let m = { a = 1, b = ui.width(\"x\") }", "m[\"a\"]", "1");
    assert_known(
        "let s = Server { name = ui.host(), port = 5 }",
        "s.port",
        "5",
    );
}

#[test]
fn a_default_that_reads_an_unknown_field_is_unknown() {
    assert!(!known(
        "struct P { a: Int, b: Int = self.a + 1, c: Int = 2 }\nlet p = P { a = ui.width(\"x\") }",
        "p.b"
    ));
    assert_known(
        "struct P { a: Int, b: Int = self.a + 1, c: Int = 2 }\nlet p = P { a = ui.width(\"x\") }",
        "p.c",
        "2",
    );
}

#[test]
fn a_map_with_an_unknown_key_is_unknown_as_a_whole() {
    assert_eq!(errors("hosts = { a = 1, b = 2 }"), ["E0803"]);
    assert!(errors("hosts = { a = 1, \"#{ui.host()}\" = 2 }").is_empty());
    assert!(!known(
        "let m: Map<Str, Int> = { a = 1, \"#{ui.host()}\" = 2 }",
        "len(m)"
    ));
    assert_eq!(
        errors("let m: Map<Str, Int> = { \"#{ui.host()}\" = 1 / 0 }"),
        ["E0603"]
    );
    assert_eq!(errors("hosts = { \"#{ui.host()}\" = 1 / 0 }"), ["E0603"]);
}

#[test]
fn a_set_with_an_unknown_element_is_unknown_as_a_whole() {
    assert_eq!(errors("marks = [\"a\", \"b\"]"), ["E0803"]);
    assert!(errors("marks = [\"a\", ui.host()]").is_empty());
    assert!(errors("marks = [\"a\", \"b\"]\nmarks = [ui.host()]").is_empty());
}

#[test]
fn a_record_update_keeps_the_known_fields() {
    let lets = "let s = Server { name = ui.host(), port = 5 }";
    assert_known(lets, "(s with { port = 6 }).port", "6");
    assert!(!known(lets, "(s with { port = 6 }).name"));
    assert!(!known("let t = ui.theme()", "(t with { width = 6 }).width"));
    assert_eq!(
        errors("let t = ui.theme() with { width = 1 / 0 }"),
        ["E0603"]
    );
}

#[test]
fn slices_and_concatenations_keep_the_order_of_the_elements() {
    let lets = "let l = [1, ui.width(\"x\"), 3] ++ [4]";
    assert_known(lets, "l[0]", "1");
    assert_known(lets, "l[2..4]", "[3, 4]");
    assert_known(lets, "nonEmpty(l[4..4])", "false");
    assert_known("", "true && 1 < 2", "true");
    assert_known("let o: Option<Int> = none", "o ?? 4", "4");
}

#[test]
fn a_comprehension_runs_for_each_element_of_a_known_shape() {
    let lets = "let l = [1, ui.width(\"x\")]";
    assert_known(lets, "len([for x in l -> x + 1])", "2");
    assert_known(lets, "[for x in l -> x + 1][0]", "2");
    assert!(!known(lets, "len([for x in l if x > 0 -> x])"));
    assert!(!known("", "len([for x in ui.hosts() -> x])"));
    assert_known(lets, "len({for i, x in l -> \"#{i}\" = x})", "2");
    assert!(!known(lets, "len({for i, x in l -> \"#{x}\" = i})"));
    assert!(!known("", "len({for x in ui.hosts() -> \"#{x}\" = 1})"));
    assert!(!known(
        lets,
        "len({for i, x in l if x > 0 -> \"#{i}\" = 1})"
    ));
}

#[test]
fn a_field_of_an_unknown_value_is_unknown() {
    assert!(!known("", "ui.theme().width"));
    assert!(!known(
        "struct Box { inner: Option<Server> }\nlet b = Box { inner = Server { name = ui.host() } }",
        "b.inner?.name"
    ));
    assert_known(
        "struct Box { inner: Option<Server> }\nlet b = Box { inner = Server { name = ui.host() } }",
        "b.inner?.port",
        "80",
    );
    assert_known(
        "struct Box { inner: Option<Server>, n: Int }\nlet b = Box { n = ui.width(\"x\") }",
        "b.inner?.name",
        "none",
    );
}

#[test]
fn an_index_into_a_known_shape_works_as_in_an_evaluation() {
    let lets = "let l = [1, ui.width(\"x\")]\nlet m = { a = ui.width(\"x\") }";
    assert_eq!(errors(&format!("{lets}\nlevel = l[2]")), ["E0604"]);
    assert_eq!(errors(&format!("{lets}\nlevel = m[\"b\"]")), ["E0604"]);
    assert_eq!(errors(&format!("{lets}\nlevel = len(l[0..3])")), ["E0604"]);
    assert_known(lets, "l[0..1]", "[1]");
    assert!(!known(lets, "l[ui.width(\"x\")]"));
    assert!(!known(lets, "[1, 2][ui.width(\"x\")..2]"));
    assert!(!known(lets, "\"abc\"[0..ui.width(\"x\")]"));
    assert!(!known(lets, "ui.host()[0..1]"));
    assert!(!known(lets, "m[ui.host()]"));
}

#[test]
fn the_length_of_a_known_shape_is_known() {
    assert_known("", "len([ui.width(\"x\")])", "1");
    assert_known("", "len({ a = ui.width(\"x\") })", "1");
    assert_known("", "nonEmpty([ui.host()])", "true");
    assert!(!known("", "len(ui.hosts())"));
    assert!(!known("", "nonEmpty(ui.hosts())"));
    assert!(!known("", "len(ui.host())"));
    assert_eq!(
        errors("tags = [ui.host(), ui.host(), ui.host()]"),
        ["E0803"]
    );
    assert!(errors("tags = ui.hosts()").is_empty());
}

#[test]
fn lists_of_known_length_concatenate() {
    assert_known("", "len([ui.width(\"x\")] ++ [1])", "2");
    assert_known("", "([ui.width(\"x\")] ++ [1])[1]", "1");
    assert!(!known("", "len(ui.hosts() ++ [\"a\"])"));
    assert!(!known("", "ui.host() ++ \"a\""));
    assert_eq!(
        errors("tags = [ui.host(), \"a\"]\ntags = [\"b\"]"),
        ["E0803"]
    );
    assert!(errors("tags = ui.hosts()\ntags = [\"a\", \"b\", \"c\"]").is_empty());
}

#[test]
fn a_short_circuit_on_an_unknown_value_leaves_the_other_side_out() {
    assert_known("", "false && ui.enabled()", "false");
    assert_known("", "true || ui.enabled()", "true");
    assert!(!known("", "true && ui.enabled()"));
    assert!(!known("", "false || ui.enabled()"));
    assert!(!known("", "ui.enabled() && 1 / 0 == 1"));
    assert!(!known("", "ui.enabled() || 1 / 0 == 1"));
    assert!(!known("", "ui.find() ?? 1 / 0"));
    assert_eq!(errors("level = [0][0] / 0"), ["E0603"]);
}

#[test]
fn an_unknown_choice_runs_no_branch() {
    assert!(!known("", "if ui.enabled() { 1 / 0 } else { 1 }"));
    assert_eq!(
        errors("level = match ui.Mode.dark { dark => 1 / 0, light => 2 }"),
        ["E0603"]
    );
    assert!(errors("level = match ui.mode() { dark => 1 / 0, light => 2 }").is_empty());
    assert!(!known(
        "",
        "match 1 { n if n > ui.width(\"x\") => 1 / 0, _ => 2 }"
    ));
}

#[test]
fn a_known_variant_runs_its_arm_with_an_unknown_payload() {
    let lets = "let a: Action = run(command = ui.host(), times = 3)";
    assert_known(lets, "match a { run(times, ..) => times, quit => 0 }", "3");
    assert!(!known(
        lets,
        "match a { run(command, ..) => command, quit => \"\" }"
    ));
    assert!(!known(
        lets,
        "match a { run(command = \"x\", ..) => 1 / 0, _ => 0 }"
    ));
}

#[test]
fn a_wildcard_tests_nothing() {
    assert_known("", "match ui.mode() { _ => 1 }", "1");
    assert!(!known("", "match ui.find() { none => 1 / 0, n => n }"));
}

#[test]
fn trying_an_unknown_value_ends_its_function() {
    let lets = "fn first(o: Option<Int>) -> Option<Int> = (try o) / 0\n";
    assert!(!known(lets, "first(ui.find())"));
    assert_eq!(errors(&format!("{lets}maybe = first(1)")), ["E0603"]);
    let lets = "fn parsed(s: Str) -> Result<Int, Str> = let r: Result<Int, Str> = parseJson(s) in ok((try r) / 0)\n";
    assert!(!known(lets, "parsed(ui.host())"));
}

#[test]
fn a_call_of_an_unknown_function_evaluates_its_arguments() {
    let lets =
        "let f: Fn(Int) -> Int = if ui.enabled() { fn(n: Int) = n } else { fn(n: Int) = n + 1 }\n";
    assert!(!known(lets, "f(1)"));
    assert_eq!(errors(&format!("{lets}level = f(1 / 0)")), ["E0603"]);
}

#[test]
fn an_operator_with_an_unknown_operand_raises_nothing() {
    let lets = "let u = ui.width(\"x\")\n";
    for expr in [
        "u / 0",
        "u + 9223372036854775807",
        "u < 1",
        "!ui.enabled()",
        "-u",
        "u == 1",
        "[1, u] == [2, u]",
        "\"#{u}\"",
        "toStr(u)",
        "toFloat(u)",
        "abs(u)",
        "min(u, 1)",
        "lower(ui.host())",
        "split(ui.host(), \"\")",
        "matches(ui.host(), \"a\")",
        "join([\"a\", ui.host()], \",\")",
        "contains([1, u], 1)",
        "sort([2, u])",
        "unique([2, u])",
        "range(0, u)",
        "toSet([1, u])",
        "keys({ a = u })",
        "first([1, u])",
    ] {
        assert!(!known(lets, expr), "{expr} is known");
    }
    assert_eq!(errors("level = 1 / 0"), ["E0603"]);
}

#[test]
fn a_builtin_that_calls_a_function_stops_at_the_first_unknown_result() {
    assert!(!known("", "map([1, 2], fn(n: Int) = n + ui.width(\"x\"))"));
    assert!(!known("", "filter([1], fn(n: Int) = ui.enabled())"));
    assert!(!known("", "any([1], fn(n: Int) = ui.enabled())"));
    assert!(!known("", "all([1], fn(n: Int) = ui.enabled())"));
    assert!(!known(
        "",
        "sortBy([1, 2], fn(n: Int) = n + ui.width(\"x\"))"
    ));
    assert!(!known(
        "",
        "fold([1, 0], 1, fn(a: Int, n: Int) = a / n + ui.width(\"x\"))"
    ));
    assert!(!known(
        "",
        "mapValues({ a = 1 }, fn(k: Str, n: Int) = ui.width(k))"
    ));
    assert!(!known(
        "",
        "filterMap({ a = 1 }, fn(k: Str, n: Int) = ui.enabled())"
    ));
    assert_known("", "map([1, 2], fn(n: Int) = n + 1)", "[2, 3]");
}

#[test]
fn a_host_function_passed_as_a_value_gives_unknown() {
    assert!(!known("", "map([\"a\"], ui.width)"));
}

#[test]
fn fail_stops_whether_or_not_its_message_is_known() {
    assert!(rendered("level = fail(\"no\")").contains("evaluation failed: no"));
    let text = rendered("level = fail(ui.host())");
    assert!(text.contains("E0608"), "{text}");
    assert!(
        text.contains("the message depends on the application"),
        "{text}"
    );
}

#[test]
fn a_refinement_applies_to_the_known_elements_of_a_value() {
    let lets = "type Ports = List<Port>\n";
    assert_eq!(
        errors(&format!("{lets}let p: Ports = [ui.width(\"x\"), 70000]")),
        ["E0803"]
    );
    assert!(errors(&format!("{lets}let p: Ports = [ui.width(\"x\"), 1]")).is_empty());
    assert_eq!(
        errors("action = run(command = ui.host(), times = 70000)"),
        ["E0803"]
    );
    assert!(errors("action = run(command = ui.host())").is_empty());
}

#[test]
fn a_predicate_with_an_unknown_result_is_skipped() {
    let lets = "fn small(l: List<Int>) -> Bool = l[0] < 5\n\
                fn short(l: List<Int>) -> Bool = len(l) < 2\n";
    assert!(
        errors(&format!(
            "{lets}let l: List<Int> where small = [ui.width(\"x\")]"
        ))
        .is_empty()
    );
    let text = rendered(&format!(
        "{lets}let l: List<Int> where short = [1, ui.width(\"x\")]"
    ));
    assert!(
        text.contains("`short` is false for a value that depends on the application"),
        "{text}"
    );
}

#[test]
fn a_check_reports_only_what_every_application_fails() {
    let text = rendered("range { min = 20 }");
    assert!(
        text.contains("E0806") && text.contains("min exceeds max"),
        "{text}"
    );
    assert!(errors("range { min = ui.width(\"x\") }").is_empty());
    assert_eq!(errors("let r = Range { min = 20 }"), ["E0806"]);
    assert!(errors("let r = Range { min = ui.width(\"x\") }").is_empty());
}

#[test]
fn a_failed_check_with_an_unknown_message_says_so() {
    let source = "struct Low { n: Int, by: Str\n check self.n < 5 : \"set by #{self.by}\" }\n\
                  let l = Low { n = 6, by = ui.host() }";
    let text = rendered(source);
    assert!(text.contains("E0806"), "{text}");
    assert!(
        text.contains("the message depends on the application"),
        "{text}"
    );
}

#[test]
fn a_read_of_self_sees_the_unknown_value() {
    assert!(errors("level = ui.width(\"x\")\ncols = self.level * 0").is_empty());
    assert_eq!(errors("level = 1\ncols = self.level * 0"), ["E0803"]);
    assert!(
        errors(
            "server { name = \"a\"\n if ui.enabled() { port = 5 } }\ncols = self.server?.port ?? 0"
        )
        .is_empty()
    );
}

#[test]
fn a_removal_of_an_unknown_element_leaves_the_list_unknown() {
    let source = "tags = [\"a\", \"b\", \"c\"]\ntags = remove";
    assert!(errors(&format!("{source}(ui.host())")).is_empty());
    assert!(errors(&format!("{source}(\"c\")")).is_empty());
    assert_eq!(errors(&format!("{source}(\"d\")")), ["E0803"]);
}

#[test]
fn data_merges_the_known_shapes() {
    assert_eq!(
        errors("data = { a = 1, b = ui.width(\"x\") }\ndata = { a = 2 }"),
        ["E0501"]
    );
    assert!(errors("data = { a = 1, b = ui.width(\"x\") }\ndata = { b = 2 }").is_empty());
}

#[test]
fn a_whole_value_with_an_unknown_field_merges_the_other_fields() {
    assert_eq!(
        errors(
            "action = run(command = ui.host(), times = 5)\naction = force(run(command = \"x\", times = 70000))"
        ),
        ["E0803"]
    );
}

#[test]
fn every_let_of_a_module_of_an_interface_is_unknown() {
    assert!(!known("", "ui.limit"));
}

#[test]
fn a_program_that_does_not_check_returns_its_errors() {
    let host = Host::new(
        MemoryLoader::new().with_file("app/main.stav", "struct Root { a: Int }\na = \"x\"\n"),
    );
    let checked = crate::analyze(&host, &app());
    let expected = checked.errors().expect("the file does not check").clone();
    let found = checked.validate(&Limits::default()).unwrap_err();
    assert_eq!(found.to_string(), expected.to_string());
}

#[test]
fn a_root_with_opaque_fields_is_not_evaluated() {
    let host = Host::new(MemoryLoader::new().with_file(
        "app/main.stav",
        "struct Root { a: Int = 0, extra: Int = 0 }\na = 1 / 0\n",
    ));
    let mut root = app();
    root.opaque.push(FieldName::new("Root", "extra"));
    assert!(checked(&host, &root).validate(&Limits::default()).is_ok());
}

#[test]
fn a_library_root_evaluates_its_top_level_lets() {
    let root = |source: &str| {
        let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
        let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
        codes(checked(&host, &root).validate(&Limits::default()))
    };
    assert!(root("let a = 1\nfn f() -> Int = 1 / 0\n").is_empty());
    assert_eq!(root("let a = 1 / 0\n"), ["E0603"]);
}

#[test]
fn a_limit_stops_validation_with_the_errors_found_before() {
    let limits = Limits {
        steps: 100,
        ..Limits::default()
    };
    let slow = "level = fold(range(0, 1000), 0, fn(a: Int, n: Int) = a + n)";
    let found = codes(against(&format!("name = \"n\"\n{slow}")).validate(&limits));
    assert_eq!(found, ["E0611"]);

    let slow = "struct Slow { n: Int = 0\n \
                check fold(range(0, 1000), 0, fn(a: Int, n: Int) = a + n) > 0 : \"no\" }\n\
                struct Root { a: Int where ..5 = 9, b: Slow = {} }\n";
    let found = codes(plain(slow).validate(&limits));
    assert_eq!(found, ["E0611", "E0803"]);
}

/// Stands for code of the application that must not run.
fn never<T>() -> T {
    panic!("validation called the application")
}

#[test]
fn no_code_of_the_application_runs() {
    let source = "import \"ns/app\" as app\nstruct User { id: Int = 0 }\n\
                  struct Root { a: Int = 0, users: Map<Str, User> = {} block user, owner: Option<Ref<User>> }\n\
                  a = app.port(1)\nowner = \"nobody\"\n";
    let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", source));
    builder.implicit_refs.push(ImplicitRefs {
        target: "User".to_owned(),
        labels: |_| panic!("validation asked for implicit targets"),
    });
    builder.module("ns/app").function(
        "port",
        HostFn::new(|_: i64| never::<Result<i64, HostError>>()).cost(|_: &(i64,)| never::<u64>()),
    );
    let host = builder.build().unwrap();
    assert!(checked(&host, &app()).validate(&Limits::default()).is_ok());
}

#[test]
fn a_reference_is_checked_only_without_implicit_targets() {
    let source = "struct User { id: Int = 0 }\n\
                  struct Root { users: Map<Str, User> = {} block user, owner: Option<Ref<User>> }\n\
                  user ada { }\nowner = \"nobody\"\n";
    assert_eq!(codes(plain(source).validate(&Limits::default())), ["E0802"]);
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    host.implicit_refs.push(ImplicitRefs {
        target: "User".to_owned(),
        labels: |_| Vec::new(),
    });
    assert!(checked(&host, &app()).validate(&Limits::default()).is_ok());
}

#[test]
fn the_annotated_lets_of_a_host_module_are_unknown() {
    let run = |declared: &str| {
        let source = "import \"ns/app\" as app\nstruct Root { a: Int where ..5 = 0 }\na = app.n\n";
        let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
        host.host_modules.push(HostModule {
            path: "ns/app".to_owned(),
            source: declared.to_owned(),
        });
        codes(checked(&host, &app()).validate(&Limits::default()))
    };
    assert!(run("let n: Int = 9\n").is_empty());
    assert!(run("let n: Int = 1 / 0\n").is_empty());
    assert_eq!(run("let n = 9\n"), ["E0803"]);
}

fn symbols(parse: fn(&str) -> Result<String, String>) -> Host {
    let source = "struct Root { a: Option<Pkg>, n: Int = 0 }\na = \"bad\"\n";
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    host.symbols.push(SymbolType {
        name: "Pkg".to_owned(),
        words: false,
        strings: true,
        constructor: "pkg".to_owned(),
        parse,
        values: Vec::new(),
        complete: false,
        values_from: None,
    });
    host
}

#[test]
fn a_symbol_is_parsed_except_against_an_interface() {
    let host = symbols(|_| Err("no such package".to_owned()));
    let root = app();
    assert_eq!(
        codes(checked(&host, &root).validate(&Limits::default())),
        ["E0613"]
    );
}

#[test]
fn a_document_with_a_symbol_is_unknown_against_an_interface() {
    let interface = "#! interface 1 stav 0.1.0\n#! root Config\n#! symbol Pkg pkg strings\n\n\
                     struct Config { a: Option<Pkg>, n: Int = 0 }\n";
    let run = |source: &str| {
        let loader = MemoryLoader::new().with_file("app/main.stav", source);
        let (host, mut root) = Host::from_interface("i.stav", interface, loader)
            .unwrap_or_else(|errors| panic!("{errors}"));
        root.entries.push("app/main.stav".into());
        root.import_roots.push(ImportRoot::new("app"));
        codes(checked(&host, &root).validate(&Limits::default()))
    };
    let read = |ty: &str| {
        format!(
            "let r: Result<{ty}, Str> = parseJson(\"[\\\"x\\\"]\")\n\
             n = match r {{ ok(..) => 1 / 0, err(..) => 2 }}\n"
        )
    };
    assert!(run(&read("List<Pkg>")).is_empty());
    assert_eq!(run(&read("List<Str>")), ["E0603"]);
    assert!(run("a = \"x\"\nn = if self.a == \"x\" { 1 / 0 } else { 1 }\n").is_empty());
}

#[test]
fn two_parts_of_one_expression_may_be_one_part() {
    let parts = "fn tagged(s: Str) -> Part<Config> = part { tags = [\"a\", \"b\"] }\n";
    assert!(
        errors(&format!(
            "{parts}include tagged(ui.host())\ninclude tagged(ui.host())"
        ))
        .is_empty()
    );
    assert!(
        errors(&format!(
            "{parts}include tagged(\"x\")\ninclude tagged(ui.host())"
        ))
        .is_empty()
    );
    assert_eq!(
        errors(&format!(
            "{parts}include tagged(\"x\")\ninclude tagged(\"y\")"
        )),
        ["E0803"]
    );
}

#[test]
fn a_part_nested_twice_with_an_unknown_argument_may_be_one_part() {
    let parts = "fn tagged(s: Str) -> Part<Config> = part { tags = [\"a\", \"b\"] }\n\
                 fn both() -> Part<Config> = part {\n include tagged(ui.host())\n include tagged(\"x\")\n}\n";
    assert!(errors(&format!("{parts}include both()")).is_empty());
}

#[test]
fn a_skipped_include_may_decide_which_default_wins() {
    let source = "let low: Part<Server> = part { port = default(1) }\n\
                  let high: Part<Config> = part {\n server { port = default(2)\n name = \"a\" }\n \
                  sub { if ui.enabled() { port = 1 } }\n}\n\
                  include high\nserver { include low }\n";
    assert!(errors(source).is_empty());
    let certain = source.replace("sub { if ui.enabled() { port = 1 } }", "");
    assert_eq!(errors(&certain), ["E0501"]);
}

/// Two entries for the map `servers`, which holds no more.
const TWO: &str = "b = Server { name = \"b\" }, c = Server { name = \"c\" }";

#[test]
fn a_skipped_statement_may_outrank_an_absent() {
    let source = format!("servers = {{ {TWO} }}\nservers.a = absent\nhost a {{ name = \"a\" }}");
    assert!(errors(&source).is_empty());
    let skipped = format!("{source}\nhost a {{ if ui.enabled() {{ port = force(1) }} }}");
    assert!(errors(&skipped).is_empty());
}

#[test]
fn a_skipped_statement_may_outrank_a_none() {
    let source = "server = none\nserver { if ui.enabled() { port = force(1) } }\n\
                  level = if self.server == none { 1 / 0 } else { 0 }";
    assert!(errors(source).is_empty());
}

#[test]
fn an_exact_value_may_discard_the_body_of_a_skipped_statement() {
    let exact = format!("servers = exact({{ {TWO} }})");
    assert!(
        errors(&format!(
            "{exact}\nhost a {{ if ui.enabled() {{ port = 1 }} }}"
        ))
        .is_empty()
    );
    let plain = format!("servers = {{ {TWO} }}");
    assert_eq!(
        errors(&format!("{plain}\nhost a {{ name = \"a\" }}")),
        ["E0803"]
    );
}

/// A whole value for `site` that fails when it is evaluated, which happens
/// only when no other contribution covers it.
const FAILING_SITE: &str =
    "site = default(if 1 / self.level > 0 { Site { } } else { Site { n = 1 } })\nsite.n = 1\n";

#[test]
fn a_skipped_statement_may_cover_a_whole_value() {
    let all = "{ name = \"a\"\n port = 1 }";
    assert!(errors(&format!("{FAILING_SITE}site {{ server {all} }}")).is_empty());
    assert_eq!(errors(FAILING_SITE), ["E0603"]);
    let skipped = format!("{FAILING_SITE}site {{ server {{ if ui.enabled() {all} }} }}");
    assert!(errors(&skipped).is_empty());
}

#[test]
fn an_unknown_whole_value_covers_what_lies_under_it() {
    let made = "fn made(n: Int) -> Server = if n > 1 { Server { name = \"a\" } } else { Server { name = \"b\" } }\n";
    let source = format!("{made}{FAILING_SITE}site.server = made(ui.width(\"x\"))");
    assert!(errors(&source).is_empty());
}

#[test]
fn an_instance_of_a_map_beside_a_skipped_statement_stays_known() {
    assert_eq!(
        errors("host a { if ui.enabled() { port = 1 } }\nhost b { name = \"b\"\n port = 70000 }"),
        ["E0803"]
    );
}

#[test]
fn a_validation_and_an_evaluation_leave_a_plain_program_alike() {
    let source = "struct Root { a: Int where ..5 = 0, b: Int = self.a * 2 }\na = 9\n";
    let checked = plain(source);
    let limits = Limits::default();
    assert_eq!(
        checked.validate(&limits).unwrap_err().to_string(),
        checked.eval(&limits).unwrap_err().to_string()
    );
}

/// Checks a file that declares its own struct `Root`, against a module
/// `app/ui` whose functions give empty results.
fn own(source: &str) -> Checked {
    let edition = "#! edition 2\n";
    let (header, source) = match source.strip_prefix(edition) {
        Some(rest) => (edition, rest),
        None => ("", source),
    };
    let source = format!("{header}import \"app/ui\" as ui\n{source}\n");
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let mut builder = HostBuilder::new(loader);
    builder
        .module("app/ui")
        .function("enabled", HostFn::new(|| Ok(false)))
        .function("width", HostFn::new(|| Ok(1i64)))
        .function("find", HostFn::new(|| Ok(None::<i64>)))
        .function(
            "entries",
            HostFn::new(|| Ok(BTreeMap::<String, i64>::new())),
        );
    checked(&builder.build().expect("the host is valid"), &app())
}

fn own_codes(source: &str) -> Vec<&'static str> {
    codes(own(source).validate(&Limits::default()))
}

/// Asserts that a file evaluates and that validation reports nothing.
#[track_caller]
fn assert_accepted(source: &str) {
    let checked = own(source);
    if let Err(errors) = checked.eval(&Limits::default()) {
        panic!("the file does not evaluate:\n{errors}");
    }
    assert_eq!(codes(checked.validate(&Limits::default())), [""; 0]);
}

#[test]
fn a_skipped_try_ends_its_function() {
    for skipped in [
        "if b { try o } else { 0 }",
        "match b { true => try o, false => 0 }",
        "match 1 { n if b => try o, _ => 0 }",
        "match 1 { n if b => 0, _ => try o }",
        "if b && (try o) > 0 { 1 } else { 0 }",
        "if b || (try o) > 0 { 1 } else { 0 }",
        "u ?? (try o)",
        "len([for x in l -> try o])",
        "len([for x in l if (try o) > x -> x])",
        "len([for x in [1] if b -> try o])",
        "len({for x in l -> \"#{x}\" = try o})",
        "len({for x in l -> \"#{try o}\" = x})",
        "len({for x in [1] if b -> \"k\" = try o})",
        "len({for x in [1] -> \"#{b}\" = try o})",
        "if b { let y = 1 in [y, try o][1] } else { 0 }",
    ] {
        let source = format!(
            "fn f(b: Bool, u: Option<Int>, l: List<Int>, o: Option<Int>) -> Option<Int> =\n  \
             let x = {skipped} in 1 / 0\n\
             maybe = f(ui.enabled(), ui.find(), [for h in ui.hosts() -> 1], none)"
        );
        assert!(errors(&source).is_empty(), "{skipped}");
    }
}

#[test]
fn a_skipped_try_of_a_lambda_ends_only_the_lambda() {
    let source = "fn f(b: Bool, o: Option<Int>) -> Option<Int> =\n  \
                  let g = if b { fn(n: Int) -> Option<Int> = try o } else { fn(n: Int) -> Option<Int> = n } in 1 / 0\n\
                  maybe = f(ui.enabled(), none)";
    assert_eq!(errors(source), ["E0603"]);
    let source = "fn f(b: Bool) -> Option<Int> = let x = if b { 1 } else { 0 } in 1 / 0\n\
                  maybe = f(ui.enabled())";
    assert_eq!(errors(source), ["E0603"]);
}

#[test]
fn an_unknown_that_may_be_none_is_no_rival_of_a_late_whole_value() {
    let root = "struct Root { seed: Int = 1, d: Option<Data> }\nd = self.seed\n";
    assert_accepted(&format!("{root}d = default(ui.find())"));
    assert_accepted(&format!(
        "{root}fn f() -> Option<Data> = if ui.enabled() {{ 1 }} else {{ none }}\nd = default(f())"
    ));
    assert_eq!(own_codes(&format!("{root}d = default(1)")), ["E0504"]);
    let nested = "struct S { d: Option<Data> }\nstruct Root { seed: Int = 1, s: S = {} }\n\
                  s = default(S { d = ui.find() })\ns.d = self.seed";
    assert_accepted(nested);
}

const LATE_S: &str = "struct S { m: Map<Str, Int> }\nstruct Root { n: Int = 0, s: S }\n\
                      fn make(n: Int) -> S = S { m = {} }\ns = default(make(self.n))\n";

#[test]
fn a_contribution_that_may_be_deleted_is_no_rival_of_a_late_whole_value() {
    let unknown = "s.m = force(ui.entries())\n";
    assert_accepted(&format!(
        "{LATE_S}{unknown}s.m.k = default(1)\ns.m.k = absent"
    ));
    assert_eq!(
        own_codes(&format!("{LATE_S}s.m = default(ui.entries())")),
        ["E0504"]
    );
    assert_eq!(own_codes(&format!("{LATE_S}s.m.k = default(1)")), ["E0504"]);
}

#[test]
fn an_unknown_winner_leaves_the_largest_integer_unknown() {
    let root = "#! edition 2\nstruct Root { a: Int = 0 }\na = 1\na = 9\n";
    assert_accepted(root);
    let bounded = root.replace("Int =", "Int where ..5 =");
    assert_eq!(own_codes(&bounded), ["E0803"]);
    assert_accepted(&format!("{root}a = ui.width()"));
}

#[test]
fn a_conflict_beside_an_unknown_winner_cites_every_winner_in_order() {
    let source = "struct Root { a: Int = 0 }\na = ui.width()\na = 81\na = 82";
    let text = format!("import \"app/ui\" as ui\n{source}\n");
    let errors = own(source).validate(&Limits::default()).unwrap_err();
    let found: Vec<_> = errors.iter().collect();
    assert_eq!(found.len(), 1);
    let diagnostic = &found[0].diagnostic;
    assert_eq!(diagnostic.code, "E0501");
    assert_eq!(&text[diagnostic.span.range()], "ui.width()");
    let labels: Vec<&str> = diagnostic
        .labels
        .iter()
        .map(|label| &text[label.span.range()])
        .collect();
    assert_eq!(labels, ["ui.width()", "81", "82"]);
}

#[test]
fn a_limit_keeps_the_errors_of_the_walk_it_stops() {
    let limits = Limits {
        steps: 200,
        ..Limits::default()
    };
    let slow = "fold(range(0, 1000), 0, fn(a: Int, n: Int) = a + n)";
    let checks = format!(
        "struct Slow {{ n: Int = 0\n check self.n > 0 : \"first\"\n check {slow} > 0 : \"second\" }}\n"
    );
    let message = format!("struct Slow {{ n: Int = 0\n check self.n > 0 : \"#{{{slow}}}\" }}\n");
    let predicate =
        format!("fn slow(n: Int) -> Bool = {slow} > 0\ntype Low = Int where ..5 && slow\n");
    for (source, expected) in [
        (
            format!("{checks}struct Root {{ s: Slow = {{}} }}\n"),
            "E0806",
        ),
        (
            format!("{message}struct Root {{ s: Slow = {{}} }}\n"),
            "E0806",
        ),
        (
            format!("{checks}struct Root {{ n: Int = 0 }}\nlet s = Slow {{ }}\n"),
            "E0806",
        ),
        (
            format!("{message}struct Root {{ n: Int = 0 }}\nlet s = Slow {{ }}\n"),
            "E0806",
        ),
        (
            format!("{predicate}struct Root {{ l: List<Low> = [9, 1] }}\n"),
            "E0803",
        ),
        (
            format!("{predicate}struct Root {{ n: Int = 0 }}\nlet l: List<Low> = [9, 1]\n"),
            "E0803",
        ),
    ] {
        let mut found = codes(plain(&source).validate(&limits));
        found.sort_unstable();
        let mut expected = vec!["E0611", expected];
        expected.sort_unstable();
        assert_eq!(found, expected, "{source}");
    }
}

#[test]
fn a_limit_while_a_conflict_is_described_stops_validation() {
    let source = "struct Root { a: Bytes = b\"\", b: Bytes = b\"\" }\n\
                  a = b\"0123456789\"\na = b\"9876543210\"\nb = b\"0123456789\"\nb = b\"9876543210\"\n";
    let checked = plain(source);
    let mut described = 0;
    for value_bytes in 0..4000 {
        let limits = Limits {
            value_bytes,
            ..Limits::default()
        };
        let found = codes(checked.validate(&limits));
        let stops = found.iter().filter(|code| **code == "E0612").count();
        assert!(stops <= 1, "{value_bytes}: {found:?}");
        described += usize::from(stops == 1 && found.contains(&"E0501"));
    }
    assert!(described > 0, "no limit stopped a description");
}

#[test]
fn a_name_that_tests_nothing_binds_an_unknown_value() {
    assert_eq!(
        errors("level = match ui.width(\"x\") { n => 1 / 0 }"),
        ["E0603"]
    );
    assert!(errors("level = match ui.find() { none => 0, n => 1 / 0 }").is_empty());
    let run = "let a: Action = run(command = ui.host(), times = ui.width(\"x\"))\n";
    assert_eq!(
        errors(&format!(
            "{run}level = match a {{ run(times = n, ..) => 1 / 0, quit => 0 }}"
        )),
        ["E0603"]
    );
    let held =
        "type Held = empty | held(value: Option<Int>)\nlet h: Held = held(value = ui.find())\n";
    assert!(
        errors(&format!(
            "{held}level = match h {{ held(value = none) => 0, held(value = n) => 1 / 0, empty => 0 }}"
        ))
        .is_empty()
    );
    let first = "fn first<T>(value: T) -> Int = match value { v => 1 / 0, _ => 2 }\n";
    assert!(errors(&format!("{first}level = first(ui.find())")).is_empty());
}

#[test]
fn a_predicate_that_accepts_no_value_rejects_an_unknown_one() {
    let lets = "fn reject(n: Int) -> Bool = false\nfn low(n: Int) -> Bool = n < 5\n";
    let of = |ty: &str, value: &str| errors(&format!("{lets}let x: {ty} = {value}"));
    assert_eq!(of("Int where reject", "ui.width(\"x\")"), ["E0803"]);
    assert_eq!(of("List<Int where reject>", "[ui.width(\"x\")]"), ["E0803"]);
    assert!(of("Int where low", "ui.width(\"x\")").is_empty());
    assert!(of("Int where 1..=2", "ui.width(\"x\")").is_empty());
    assert!(of("Str where nonEmpty", "ui.host()").is_empty());
    assert!(of("List<Str> where 1..=2", "ui.hosts()").is_empty());
    assert!(of("Option<Int where reject>", "ui.find()").is_empty());
    let data = "fn no(d: Data) -> Bool = false\nlet x: Data where no = ui.find()";
    assert!(errors(data).is_empty());
}

mod random {
    use std::hash::{DefaultHasher, Hash, Hasher};

    use proptest::prelude::*;
    use proptest::sample::select;

    use super::*;
    use crate::{HostValues, Value};

    /// The types of the host, with the root struct.
    const PRELUDE: &str = r##"struct Item {
  v: Int where -200..=200 = 0
  w: Str = "#{self.v}"
  l: List<Int> where ..=3 = []
  check self.v != 7 : "seven"
}
type Pick = nothing | one(n: Int where ..=60, m: Int = 1)
struct Deep {
  n: Int where ..=60 = 0
  item: Item = {}
  opt: Option<Item>
  items: Map<Str, Item> where ..=1 = {} block entry
  check self.n != 5 : "five"
}
struct User {
  id: Int = 0
}
struct Holder {
  m: Map<Str, Int> where ..=3 = {}
}
struct Root {
  n: Int where -500..=500 = 0
  s: Str = ""
  tags: Set<Str> where ..=3 = []
  list: List<Int> where ..=4 = []
  items: Map<Str, Item> where ..=2 = {} block item
  opt: Option<Int where ..=60>
  sub: Option<Item>
  one: Item = {}
  made: Item = Item { v = 3, l = [1] }
  built: Item = Item { v = self.n }
  pick: Pick = nothing
  data: Data = {}
  deep: Deep = {}
  deeper: Option<Deep>
  maybe: Option<Data>
  holder: Holder = {}
  users: Map<Str, User> = {} block user
  owner: Option<Ref<User>>
  late: Int where ..=300 = self.n + len(self.list)
  need: Int
  check self.late != 13 : "thirteen"
}
"##;
    /// The declarations of the host module beside its functions.
    const MODULE: &str = "let base: Item = Item { v = 1 / 0 }\nlet count: Int = 3\nlet seven = 7\n";
    /// The functions of the generated programs.
    const HEAD: &str = "import \"ns/app\" as app\n\
                        fn make(n: Int) -> Item = Item { v = n }\n\
                        fn half(n: Int) -> Part<Root> = part { list = [n], opt = default(n) }\n\
                        fn inner(n: Int) -> Part<Item> = part { l = [n], v = default(n) }\n\
                        fn hold(n: Int) -> Holder = Holder { m = {} }\n";

    /// The value of `x` in the function `tries`, which may return early.
    fn tried() -> impl Strategy<Value = &'static str> {
        select(vec![
            "if b { try o } else { 0 }",
            "match b { true => 1, false => try o }",
            "match 1 { n if b => try o, _ => 0 }",
            "if b && (try o) > 2 { 1 } else { 0 }",
            "if b || (try o) > 2 { 1 } else { 0 }",
            "u ?? (try o)",
            "len([for i in [1, 2] if b -> try o])",
            "len({for i in [1, 2] if b -> \"k#{try o}#{i}\" = i})",
            "try o",
        ])
    }

    /// Integer expressions, which call the host and read `self` when `late`.
    fn int(depth: u32, late: bool) -> BoxedStrategy<String> {
        let mut names = vec![
            "top",
            "app.count",
            "app.base.v",
            "app.seven",
            "len(app.names(1))",
        ];
        if late {
            names.extend([
                "self.n",
                "self.one.v",
                "len(self.items)",
                "(self.opt ?? 4)",
                "(self.sub?.v ?? 2)",
                "len(self.list)",
                "len(self.holder.m)",
                "(if self.maybe == none { 0 } else { 1 })",
            ]);
        }
        let leaf = prop_oneof![
            4 => (0i64..80).prop_map(|i| i.to_string()),
            2 => select(names).prop_map(str::to_owned),
        ];
        if depth == 0 {
            return leaf.boxed();
        }
        let e = move || int(depth - 1, late);
        prop_oneof![
            4 => leaf,
            2 => e().prop_map(|a| format!("app.num({a})")),
            2 => (e(), select(vec!["+", "-", "*", "/", "%"]), e())
                .prop_map(|(a, op, b)| format!("({a} {op} {b})")),
            1 => (boolean(depth - 1, late), e(), e())
                .prop_map(|(c, a, b)| format!("(if {c} {{ {a} }} else {{ {b} }})")),
            1 => (ints(depth - 1, late), e())
                .prop_map(|(l, a)| format!("(0 + fold({l}, {a}, fn(a: Int, i: Int) = a + i))")),
            1 => (ints(depth - 1, late), 0..2usize).prop_map(|(l, i)| format!("{l}[{i}]")),
            1 => ints(depth - 1, late).prop_map(|l| format!("len({l})")),
            1 => e().prop_map(|a| format!("(app.pick({a}) ?? 5)")),
            1 => (e(), e()).prop_map(|(a, b)| {
                format!("(match app.pick({a}) {{ none => {b}, 3 => 1, n => n }})")
            }),
            1 => (e(), e()).prop_map(|(a, b)| {
                format!("(Item {{ v = {a}, l = [{b}] }} with {{ w = \"z\" }}).v")
            }),
            1 => (e(), e()).prop_map(|(a, b)| format!("(let y = {a} in y - {b})")),
            1 => e().prop_map(|a| format!("make({a}).v")),
            2 => (
                e(),
                prop_oneof![
                    2 => Just("none".to_owned()),
                    1 => e().prop_map(|b| format!("app.pick({b})")),
                    1 => e(),
                ],
                select(vec!["0", "1", "2"]),
            )
                .prop_map(|(a, o, n)| {
                    format!("(tries(app.flag({a}), app.pick(1), {o}, {n}) ?? 5)")
                }),
        ]
        .boxed()
    }

    /// Conditions.
    fn boolean(depth: u32, late: bool) -> BoxedStrategy<String> {
        prop_oneof![
            3 => (int(depth, late), select(vec!["<", ">", "==", "!="]), int(depth, late))
                .prop_map(|(a, op, b)| format!("({a} {op} {b})")),
            2 => int(depth, late).prop_map(|a| format!("app.flag({a})")),
            1 => (int(depth, late), select(vec!["&&", "||"]), int(depth, late))
                .prop_map(|(a, op, b)| format!("(app.flag({a}) {op} {b} > 9)")),
            1 => int(depth, late).prop_map(|a| format!("contains([{a}, 2], 2)")),
        ]
        .boxed()
    }

    /// Lists of integers.
    fn ints(depth: u32, late: bool) -> BoxedStrategy<String> {
        let e = move || int(depth, late);
        prop_oneof![
            3 => e().prop_map(|a| format!("[{a}]")),
            2 => (e(), e()).prop_map(|(a, b)| format!("[{a}, {b}]")),
            1 => e().prop_map(|a| format!("app.nums({a})")),
            1 => (e(), e()).prop_map(|(a, b)| format!("([{a}] ++ [{b}])")),
            1 => (e(), e()).prop_map(|(a, b)| {
                format!("[for i in [{a}, 1] if i != {b} -> i + 1]")
            }),
            1 => e().prop_map(|a| format!("map([{a}, 2], fn(i: Int) = app.num(i))")),
            1 => e().prop_map(|a| format!("sort([{a}, 2])")),
        ]
        .boxed()
    }

    /// Strings.
    fn text(late: bool) -> BoxedStrategy<String> {
        prop_oneof![
            3 => select(vec!["\"a\"", "\"b\"", "\"c\""]).prop_map(str::to_owned),
            2 => int(0, late).prop_map(|a| format!("app.word({a})")),
            1 => int(1, late).prop_map(|a| format!("\"n#{{{a}}}\"")),
        ]
        .boxed()
    }

    /// Priority markers.
    fn marker() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            6 => Just(""),
            2 => Just("default"),
            1 => Just("force"),
            1 => Just("exact"),
        ]
    }

    /// Whole values of the struct `Item`.
    fn item(late: bool) -> BoxedStrategy<String> {
        prop_oneof![
            (int(1, late), text(late)).prop_map(|(v, w)| format!("Item {{ v = {v}, w = {w} }}")),
            int(1, late).prop_map(|v| format!("Item {{ v = {v} }}")),
            int(1, late).prop_map(|v| format!("make({v})")),
            Just("app.base".to_owned()),
        ]
        .boxed()
    }

    /// A statement in the body of an `Item`.
    fn field(depth: u32) -> BoxedStrategy<String> {
        let leaf = prop_oneof![
            4 => (marker(), int(1, false)).prop_map(|(p, v)| format!("v = {p}({v})")),
            2 => (marker(), text(false)).prop_map(|(p, v)| format!("w = {p}({v})")),
            2 => ints(1, false).prop_map(|l| format!("l = {l}")),
            1 => int(0, false).prop_map(|v| format!("l = remove({v})")),
            2 => int(0, false).prop_map(|v| format!("include inner({v})")),
        ];
        if depth == 0 {
            return leaf.boxed();
        }
        prop_oneof![4 => leaf, 1 => around(field(depth - 1))].boxed()
    }

    /// Wraps statements into one that may depend on an unknown value.
    fn around(statement: BoxedStrategy<String>) -> BoxedStrategy<String> {
        let some = prop::collection::vec(statement, 1..3).prop_map(|s| s.join("\n"));
        prop_oneof![
            (boolean(0, false), some.clone()).prop_map(|(c, s)| format!("if {c} {{\n{s}\n}}")),
            (boolean(0, false), some.clone(), some.clone())
                .prop_map(|(c, s, t)| format!("if {c} {{\n{s}\n}} else {{\n{t}\n}}")),
            (ints(0, false), some).prop_map(|(l, s)| format!("for top in {l} {{\n{s}\n}}")),
        ]
        .boxed()
    }

    /// Labels, which the host may decide.
    fn key() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            5 => select(vec!["a", "b"]),
            1 => Just("\"#{app.word(1)}\""),
            1 => Just("\"#{app.word(2)}\""),
        ]
    }

    /// Statements that set the parts and the whole of one attribute, some
    /// late, some unknown and some deleted.
    fn rivals() -> BoxedStrategy<String> {
        let whole = prop_oneof![
            Just("self.n".to_owned()),
            int(0, false).prop_map(|v| format!("app.pick({v})")),
            int(0, false).prop_map(|v| format!("{{ a = {v} }}")),
            Just("none".to_owned()),
        ];
        let maybe = (marker(), whole).prop_map(|(p, v)| format!("maybe = {p}({v})"));
        let holder = prop_oneof![
            1 => marker().prop_map(|p| format!("holder = {p}(hold(self.n))")),
            2 => (marker(), int(0, false))
                .prop_map(|(p, v)| format!("holder.m = {p}(app.table({v}))")),
            2 => (select(vec!["a", "b"]), marker(), int(0, false))
                .prop_map(|(k, p, v)| format!("holder.m.{k} = {p}({v})")),
            2 => select(vec!["a", "b"]).prop_map(|k| format!("holder.m.{k} = absent")),
        ];
        prop_oneof![
            1 => prop::collection::vec(maybe, 2..4),
            2 => prop::collection::vec(holder, 2..5),
        ]
        .prop_map(|statements| statements.join("\n"))
        .boxed()
    }

    /// A statement in the body of the root struct.
    fn statement(depth: u32) -> BoxedStrategy<String> {
        let body = prop::collection::vec(field(1), 0..3).prop_map(|s| s.join("\n"));
        let numbers = prop_oneof![
            3 => (marker(), int(2, true)).prop_map(|(p, v)| format!("n = {p}({v})")),
            2 => (marker(), int(1, false)).prop_map(|(p, v)| format!("need = {p}({v})")),
            1 => (marker(), int(1, true)).prop_map(|(p, v)| format!("late = {p}({v})")),
            2 => (marker(), int(1, false)).prop_map(|(p, v)| format!("opt = {p}({v})")),
            1 => marker().prop_map(|p| format!("opt = {p}(none)")),
            1 => (marker(), int(0, false)).prop_map(|(p, v)| format!("opt = {p}(app.pick({v}))")),
            1 => (marker(), int(0, false))
                .prop_map(|(p, v)| format!("pick = {p}(one(n = {v}))")),
            1 => (int(0, false), int(0, false))
                .prop_map(|(a, b)| format!("data = {{ a = {a}, b = [{b}] }}")),
            1 => (key(), int(0, false)).prop_map(|(k, a)| format!("data = {{ {k} = {a} }}")),
        ];
        let collections = prop_oneof![
            (marker(), text(true)).prop_map(|(p, v)| format!("s = {p}({v})")),
            (text(false), text(true)).prop_map(|(a, b)| format!("tags = [{a}, {b}]")),
            text(false).prop_map(|a| format!("tags = remove({a})")),
            (marker(), ints(1, true)).prop_map(|(p, l)| format!("list = {p}({l})")),
            int(0, true).prop_map(|a| format!("list = remove({a})")),
        ];
        let structures = prop_oneof![
            3 => (key(), body.clone()).prop_map(|(k, b)| format!("item {k} {{\n{b}\n}}")),
            2 => (select(vec!["one", "made", "built", "sub"]), body)
                .prop_map(|(f, b)| format!("{f} {{\n{b}\n}}")),
            2 => (select(vec!["one", "made", "built", "sub"]), marker(), item(true))
                .prop_map(|(f, p, i)| format!("{f} = {p}({i})")),
            1 => (marker(), int(0, true), item(true)).prop_map(|(p, n, i)| {
                format!("sub = {p}(if app.flag({n}) {{ {i} }} else {{ none }})")
            }),
            1 => (key(), marker(), item(false))
                .prop_map(|(k, p, i)| format!("items = {p}({{ {k} = {i} }})")),
            1 => (select(vec!["a", "b"]), marker(), item(true))
                .prop_map(|(k, p, i)| format!("items.{k} = {p}({i})")),
            1 => (select(vec!["a", "b"]), select(vec!["", "default", "force"]))
                .prop_map(|(k, p)| format!("items.{k} = {p}(absent)")),
            1 => marker().prop_map(|p| format!("sub = {p}(none)")),
            2 => int(0, false).prop_map(|v| format!("include half({v})")),
        ];
        let inside = prop_oneof![
            (marker(), int(1, false)).prop_map(|(p, v)| format!("n = {p}({v})")),
            (select(vec!["item", "opt", "entry a", "entry b"]), field(1))
                .prop_map(|(f, s)| format!("{f} {{\n{s}\n}}")),
            (
                select(vec!["item", "opt", "items.a"]),
                marker(),
                item(false)
            )
                .prop_map(|(f, p, i)| format!("{f} = {p}({i})")),
            select(vec!["opt = none", "items.a = absent", "opt = force(none)"])
                .prop_map(str::to_owned),
        ];
        let inside = prop_oneof![3 => inside.clone(), 1 => around(inside.boxed())];
        let nested = prop_oneof![
            4 => (select(vec!["deep", "deeper"]), prop::collection::vec(inside, 1..3))
                .prop_map(|(f, s)| format!("{f} {{\n{}\n}}", s.join("\n"))),
            1 => (select(vec!["deep", "deeper"]), marker(), int(1, false), item(false))
                .prop_map(|(f, p, n, i)| format!("{f} = {p}(Deep {{ n = {n}, opt = {i} }})")),
            1 => marker().prop_map(|p| format!("deeper = {p}(none)")),
            1 => key().prop_map(|k| format!("user {k} {{ }}")),
            1 => select(vec!["a", "b", "c"]).prop_map(|t| format!("owner = \"{t}\"")),
        ];
        let leaf = prop_oneof![
            6 => numbers,
            4 => collections,
            8 => structures,
            8 => nested,
            3 => rivals(),
        ];
        if depth == 0 {
            return leaf.boxed();
        }
        prop_oneof![
            12 => leaf,
            1 => around(statement(depth - 1)),
            1 => statement(depth - 1).prop_map(|s| format!("include (let p: Part<Root> = part {{\n{s}\n}} in p)")),
            1 => (boolean(0, false), statement(depth - 1))
                .prop_map(|(c, s)| format!("include (let p: Part<Root> = if {c} {{ part {{\n{s}\n}} }} else {{ part {{ }} }} in p)")),
        ]
        .boxed()
    }

    fn program() -> impl Strategy<Value = String> {
        (
            prop::collection::vec(statement(1), 1..7),
            int(1, false).prop_map(|e| e.replace("top", "2")),
            tried(),
        )
            .prop_map(|(statements, top, tried)| {
                let statements = statements.join("\n");
                let tries = format!(
                    "fn tries(b: Bool, u: Option<Int>, o: Option<Int>, n: Int) -> Option<Int> =\n  \
                     let x = {tried} in x + 6 / n\n"
                );
                format!("{HEAD}{tries}let top = {top}\nneed = default(1)\n{statements}\n")
            })
    }

    /// Returns an integer that the seed, the function and its argument
    /// decide.
    fn drawn(seed: u64, name: &str, argument: i64) -> i64 {
        let mut hasher = DefaultHasher::new();
        (seed, name, argument).hash(&mut hasher);
        i64::try_from(hasher.finish() % 12).unwrap_or(0) - 2
    }

    /// Returns a host whose functions return values drawn from `seed`.
    fn host(source: &str, seed: u64) -> Host {
        let loader = MemoryLoader::new().with_file("app/main.stav", source);
        let mut builder = HostBuilder::new(loader);
        builder.prelude.push(Source::new("root.stav", PRELUDE));
        let word = move |n: i64| {
            ["a", "b", "c", "n2"][drawn(seed, "word", n).unsigned_abs() as usize % 4].to_owned()
        };
        builder
            .module("ns/app")
            .source(MODULE)
            .function("num", HostFn::new(move |n: i64| Ok(drawn(seed, "num", n))))
            .function(
                "flag",
                HostFn::new(move |n: i64| Ok(drawn(seed, "flag", n) > 3)),
            )
            .function("word", HostFn::new(move |n: i64| Ok(word(n))))
            .function(
                "nums",
                HostFn::new(move |n: i64| {
                    Ok(vec![n; drawn(seed, "nums", n).unsigned_abs() as usize % 3])
                }),
            )
            .function(
                "table",
                HostFn::new(move |n: i64| {
                    let keys = ["a", "c"]
                        .into_iter()
                        .take(drawn(seed, "table", n).unsigned_abs() as usize % 3);
                    Ok(keys
                        .map(|k| (k.to_owned(), n))
                        .collect::<BTreeMap<String, i64>>())
                }),
            )
            .function(
                "names",
                HostFn::new(move |n: i64| {
                    Ok(vec![
                        "a".to_owned();
                        drawn(seed, "names", n).unsigned_abs() as usize % 3
                    ])
                }),
            )
            .function(
                "pick",
                HostFn::new(move |n: i64| Ok(Some(drawn(seed, "pick", n)).filter(|n| *n > 1))),
            );
        builder.build().expect("the host is valid")
    }

    /// Returns the values of the annotated top-level `let`s of the module.
    fn values(seed: u64) -> HostValues {
        let item = vec![("v".to_owned(), Value::Int(drawn(seed, "base", 0)))];
        HostValues::new()
            .with("ns/app", "base", Value::Map(item))
            .with("ns/app", "count", Value::Int(drawn(seed, "count", 0)))
    }

    /// The codes of the limits, which are not errors of the program.
    const LIMITS: [&str; 3] = ["E0611", "E0612", "E0617"];

    /// Returns the errors that validation reports, or `None` when a limit
    /// stopped it.
    fn reported(checked: &Checked) -> Option<Vec<String>> {
        let limits = Limits {
            steps: 200_000,
            ..Limits::default()
        };
        let Err(errors) = checked.validate(&limits) else {
            return Some(Vec::new());
        };
        let limited = errors.iter().any(|e| LIMITS.contains(&e.diagnostic.code));
        let shown =
            |e: &crate::FileDiagnostic| format!("{} {}", e.diagnostic.code, e.diagnostic.message);
        (!limited).then(|| errors.iter().map(shown).collect())
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 256,
            max_global_rejects: 4096,
            ..ProptestConfig::default()
        })]

        #[test]
        fn validation_accepts_what_an_evaluation_accepts(source in program(), seeds in any::<[u64; 8]>()) {
            let root = app();
            let accepted = seeds.iter().any(|&seed| {
                checked(&host(&source, seed), &root)
                    .eval_with(&Limits::default(), &values(seed))
                    .is_ok()
            });
            prop_assume!(accepted);
            let host = host(&source, 0);
            let found = reported(&checked(&host, &root));
            prop_assume!(found.is_some());
            prop_assert_eq!(found, Some(Vec::new()));
            let text = host.interface(&root).expect("the host has an interface");
            let loader = MemoryLoader::new().with_file("app/main.stav", source.as_str());
            let (host, mut root) = Host::from_interface("app.stav", &text, loader)
                .unwrap_or_else(|errors| panic!("the interface is invalid:\n{errors}"));
            root.entries.push("app/main.stav".into());
            root.import_roots.push(ImportRoot::new("app"));
            let found = reported(&checked(&host, &root));
            prop_assume!(found.is_some());
            prop_assert_eq!(found, Some(Vec::new()));
        }
    }
}
