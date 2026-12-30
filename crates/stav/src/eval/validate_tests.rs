//! Tests for validating a program without its application.

use std::collections::BTreeMap;

use super::Eval;
use crate::call::CallOptions;
use crate::value::AttrPath;
use crate::{
    Checked, FieldName, Host, HostBuilder, HostError, HostFn, HostModule, ImplicitRefs, ImportRoot,
    Limits, MemoryLoader, RootSpec, Source, SymbolType, check,
};

/// The interface of an application, with a field for most kinds of type.
const INTERFACE: &str = r#"#! interface 1 stav 0.6.0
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
  labels: Map<Str where nonEmpty, Int> = {}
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
fn a_fallback_runs_only_for_a_known_err() {
    let lets = "let r: Result<Str, Str> = parseJson(ui.host())\nlet good: Result<Str, Str> = ok(ui.host())\nlet bad: Result<Str, Str> = err(ui.host())";
    assert!(!known(lets, "r ?? fail(\"x\")"));
    assert!(!known(lets, "good ?? fail(\"x\")"));
    assert_known(lets, "bad ?? \"x\"", "\"x\"");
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

/// Returns the interface that `host` gives for `root`, as the Stav of
/// `version` marks it.
fn interface_of(host: &Host, root: &RootSpec, version: &str) -> String {
    let text = host.interface(root).expect("the host has an interface");
    let (_, rest) = text.split_once('\n').expect("the interface has a header");
    format!("#! interface 1 stav {version}\n{rest}")
}

/// Checks a file against the interface that `host` gives for `root`.
fn against_interface(host: &Host, root: &RootSpec, source: &str) -> Checked {
    let text = interface_of(host, root, "0.6.0");
    for field in &root.opaque {
        assert!(text.contains(&format!("#! opaque {field}\n")), "{text}");
    }
    against_text(&text, source)
}

/// Checks a file against the interface `text`.
fn against_text(text: &str, source: &str) -> Checked {
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let (host, mut root) = Host::from_interface("app.stav", text, loader)
        .unwrap_or_else(|errors| panic!("the interface is invalid:\n{errors}"));
    root.entries.push("app/main.stav".into());
    root.import_roots.push(ImportRoot::new("app"));
    checked(&host, &root)
}

/// Checks a file against the interface of a host that declares `types`, with
/// the struct `Root`, and has the opaque fields `fields`.
fn beside_opaque(types: &str, fields: &[(&str, &str)], source: &str) -> Checked {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.prelude.push(Source::new("root.stav", types));
    let host = builder.build().expect("the host is valid");
    let mut root = app();
    let opaque = fields.iter().map(|(s, f)| FieldName::new(*s, *f));
    root.opaque.extend(opaque);
    against_interface(&host, &root, source)
}

/// Asserts that a file evaluates while the fields `fields` are not opaque,
/// and that validation reports nothing when they are.
#[track_caller]
fn assert_accepted_beside_opaque(types: &str, fields: &[(&str, &str)], source: &str) {
    if let Err(errors) = plain(&format!("{types}{source}")).eval(&Limits::default()) {
        panic!("the file does not evaluate:\n{errors}");
    }
    let checked = beside_opaque(types, fields, source);
    assert_eq!(codes(checked.validate(&Limits::default())), [""; 0]);
}

/// Validates a file against an interface whose root has the opaque field
/// `extra`.
fn opaque_codes(source: &str) -> Vec<&'static str> {
    let types = "struct Extra { width: Int = 0, names: List<Str> = [] }\n\
                 struct Holder { extra: Option<Extra>, n: Int = 0 }\n\
                 struct Root { port: Int where ..=99 = 0, level: Int = 0, extra: Extra, holder: Option<Holder>, l: List<Int> where ..1 = [] }\n";
    let checked = beside_opaque(types, &[("Root", "extra"), ("Holder", "extra")], source);
    assert_eq!(
        codes(checked.eval(&Limits::default()).map(|_| ())).first(),
        Some(&"E0619")
    );
    codes(checked.validate(&Limits::default()))
}

#[test]
fn an_opaque_field_is_unknown_and_never_missing() {
    let source = "extra { width = 1 }\nlevel = len(self.extra.names)\nport = 700";
    assert_eq!(opaque_codes(source), ["E0803"]);
    assert_eq!(opaque_codes("port = 700"), ["E0803"]);
    assert!(opaque_codes("extra { width = 1 / 0 }\nlevel = len(self.extra.names)").is_empty());
}

#[test]
fn code_that_reads_an_opaque_field_has_an_unknown_result() {
    for source in [
        "port = 700 + len(self.extra.names)",
        "let e = Holder { n = 1 }\nport = 700 + e.n",
        "fn w(n: Int) -> Int = (Holder { n = n }).n\nport = 700 + w(1)",
        "fn w(n: Int) -> Int = (Holder { n = n }).n\nl = map([1, 2], w)\nl = remove(w(1))",
        "l = [1]\nl = remove(self.extra.width)",
        "if (Holder { n = 1 }).n > 0 { port = force(1) }\nport = 700",
        "holder = none\nholder { extra { width = force(1) } }",
        "holder = force(none)\nholder { extra { width = exact(1) } }\n\
         level = if self.holder == none { 1 / 0 } else { 0 }",
    ] {
        assert!(opaque_codes(source).is_empty(), "{source}");
    }
    let source = "if (Holder { n = 1 }).n > 0 { port = force(1) }\nlevel = 1 / 0";
    assert_eq!(opaque_codes(source), ["E0603"]);
    let source = "fn w(n: Int) -> Int = (Holder { n = n }).n\nlevel = w(1 / 0)";
    assert_eq!(opaque_codes(source), ["E0603"]);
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

/// A host with a required field and a map that references name.
fn team(source: &str) -> Host {
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    host.prelude.push(Source::new(
        "root.stav",
        "struct User { id: Int = 0 }\nstruct Root {\n  name: Str\n  port: Int where 1..=65535 = 80\n  \
         level: Int = 0\n  users: Map<Str, User> = {} block user\n  owner: Option<Ref<User>>\n}\n",
    ));
    host
}

/// Validates a file against the host that `configure` gives, and against
/// its interface, which must report the same, and returns the codes.
#[track_caller]
fn team_codes(configure: fn(&mut Host), source: &str) -> Vec<&'static str> {
    let mut host = team(source);
    configure(&mut host);
    let live = codes(checked(&host, &app()).validate(&Limits::default()));
    let read = against_interface(&host, &app(), source);
    assert_eq!(codes(read.validate(&Limits::default())), live);
    live
}

#[test]
fn an_implicit_part_is_evaluated_before_the_entry() {
    let mut host = team("if 2 / 0 > 0 { level = 2 }\n");
    host.implicit_parts
        .push(Source::new("defaults", "if 1 / 0 > 0 { level = 1 }\n"));
    let live = checked(&host, &app());
    let read = against_interface(&host, &app(), "if 2 / 0 > 0 { level = 2 }\n");
    for checked in [live, read] {
        let errors = checked.validate(&Limits::default()).unwrap_err();
        assert_eq!(codes(Err(errors.clone())), ["E0603"]);
        let item = errors.iter().next().unwrap();
        let file = &errors.files[item.file.unwrap().index()];
        assert_eq!(file.name, "defaults");
    }
}

#[test]
fn an_implicit_part_is_merged_with_the_entry() {
    let named = |host: &mut Host| {
        host.implicit_parts
            .push(Source::new("defaults", "name = default(\"n\")\n"));
    };
    assert_eq!(team_codes(|_| {}, ""), ["E0801"]);
    assert!(team_codes(named, "").is_empty());
    assert!(team_codes(named, "name = \"mine\"").is_empty());
    assert_eq!(team_codes(named, "port = 70000"), ["E0803"]);
    let forced = |host: &mut Host| {
        host.implicit_parts.push(Source::new(
            "defaults",
            "name = \"n\"\nport = force(80)\nuser ada {}\n",
        ));
    };
    assert!(team_codes(forced, "port = 70000\nowner = \"ada\"").is_empty());
    assert_eq!(team_codes(forced, "owner = \"bob\""), ["E0802"]);
}

#[test]
fn a_part_whose_text_is_data_may_set_anything() {
    let machine = |host: &mut Host| {
        host.push_data_part(Source::new("machine", "level = 1 / 0\n"));
        host.implicit_parts
            .push(Source::new("defaults", "port = default(70000)\n"));
    };
    assert!(team_codes(machine, "").is_empty());
    assert!(team_codes(machine, "port = 70000\nowner = \"bob\"").is_empty());
    assert_eq!(team_codes(machine, "level = 1 / 0"), ["E0603"]);
}

#[test]
fn a_reference_with_implicit_targets_is_not_checked_against_an_interface() {
    let source = "name = \"n\"\nuser ada {}\nowner = \"bob\"";
    assert_eq!(team_codes(|_| {}, source), ["E0802"]);
    let groups = |host: &mut Host| {
        host.implicit_refs.push(ImplicitRefs {
            target: "User".to_owned(),
            labels: |_| vec!["bob".to_owned()],
        });
    };
    assert!(team_codes(groups, source).is_empty());
}

/// Asserts that `source` evaluates on `host` and validates against its
/// interface, and that validation reports `code` once the interface lacks
/// `directive`.
#[track_caller]
fn assert_needs(host: &Host, source: &str, directive: &str, code: &str) {
    assert!(checked(host, &app()).eval(&Limits::default()).is_ok());
    let text = interface_of(host, &app(), "0.6.0");
    let run = |text: &str| codes(against_text(text, source).validate(&Limits::default()));
    assert!(run(&text).is_empty());
    let without = text.replace(directive, "");
    assert_ne!(without, text);
    assert_eq!(run(&without), [code]);
}

#[test]
fn a_validation_without_a_directive_of_the_interface_reports_an_error() {
    let part = "name = \"n\"\n";
    let mut host = team("");
    host.implicit_parts.push(Source::new("defaults", part));
    assert_needs(&host, "", &format!("#! part defaults\n{part}"), "E0801");

    let mut host = team("");
    host.push_data_part(Source::new("machine", part));
    assert_needs(&host, "", "#! part machine\n", "E0801");

    let source = "name = \"n\"\nowner = \"bob\"\n";
    let mut host = team(source);
    host.implicit_refs.push(ImplicitRefs {
        target: "User".to_owned(),
        labels: |_| vec!["bob".to_owned()],
    });
    assert_needs(&host, source, "#! implicit-refs User\n", "E0802");
}

#[test]
fn a_reference_is_not_checked_against_an_interface_of_an_older_stav() {
    let source = "name = \"n\"\nuser ada {}\nowner = \"bob\"\n";
    let host = team(source);
    let of = |version: &str| against_text(&interface_of(&host, &app(), version), source);
    let (current, older) = (of("0.6.0"), of("0.5.0"));
    fn start(checked: &Checked) -> Eval<'_> {
        let root = checked.root.zip(checked.root_ty);
        let mut eval = Eval::new(checked, CallOptions::default(), root);
        eval.validation = Some(Box::default());
        eval.tables.selection.paths = vec![AttrPath::root()];
        eval
    }
    let mut eval = start(&current);
    let Ok(pending) = eval.bodies() else {
        panic!("the bodies are evaluated");
    };
    let Ok(found) = eval.merge_all(pending, &[Vec::new()]) else {
        panic!("the bodies are merged");
    };
    let root = &found.first().expect("the root has a value").1;
    for (checked, expected) in [(&current, 1), (&older, 0)] {
        let mut eval = start(checked);
        assert!(eval.check_refs(root, None).is_ok());
        assert_eq!(eval.tables.errors.len(), expected);
    }
}

#[test]
fn an_interface_of_an_older_stav_may_lack_a_part_and_reference_targets() {
    let host = team("");
    let run = |version: &str, source: &str| {
        let text = interface_of(&host, &app(), version);
        codes(against_text(&text, source).validate(&Limits::default()))
    };
    let unknown = "name = \"n\"\nuser ada {}\nowner = \"bob\"";
    for older in [
        "0.1.0",
        "0.5.0",
        "0.5.99+build.1",
        "0.6.0-rc.1",
        "0.6.0-rc.1+build.1",
        "0.6",
        "0.6.0.0",
        "0.06.0",
        "+0.6.0",
        "next",
    ] {
        assert!(run(older, "").is_empty(), "{older}");
        assert!(run(older, "port = 70000").is_empty(), "{older}");
        assert!(run(older, unknown).is_empty(), "{older}");
        assert_eq!(run(older, "level = 1 / 0"), ["E0603"], "{older}");
    }
    for current in [
        "0.6.0",
        "0.6.0+build-1.x",
        "0.6.1",
        "0.10.0",
        "1.0.0+local",
        "1.0.0-rc.1",
    ] {
        assert_eq!(run(current, ""), ["E0801"], "{current}");
        assert_eq!(run(current, unknown), ["E0802"], "{current}");
    }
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
    let interface = "#! interface 1 stav 0.6.0\n#! root Config\n#! symbol Pkg pkg strings\n\n\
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
                  sub { if ui.enabled() { include low } }\n}\n\
                  include high\nserver { include low }\n";
    assert!(errors(source).is_empty());
    let certain = source.replace(
        "if ui.enabled() { include low }",
        "if ui.enabled() { port = 1 }",
    );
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
        errors(
            "host a { name = \"a\"\n if ui.enabled() { port = 1 } }\nhost b { name = \"b\"\n port = 70000 }"
        ),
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
    own_beside(&[], source)
}

/// Checks a file as [`own`] does, beside the other files of its directory.
fn own_beside(files: &[(&str, &str)], source: &str) -> Checked {
    let edition = "#! edition 2\n";
    let (header, source) = match source.strip_prefix(edition) {
        Some(rest) => (edition, rest),
        None => ("", source),
    };
    let source = format!("{header}import \"app/ui\" as ui\n{source}\n");
    let mut loader = MemoryLoader::new().with_file("app/main.stav", source);
    for (name, text) in files {
        loader = loader.with_file(format!("app/{name}"), *text);
    }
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

#[test]
fn a_refinement_applies_to_the_known_keys_of_a_map() {
    let typed = "type Labels = Map<Str where nonEmpty, Int>\n";
    let bound = |value: &str| errors(&format!("{typed}let x: Labels = {value}"));
    assert_eq!(bound("{ \"\" = 1 }"), ["E0803"]);
    assert_eq!(bound("{ \"\" = ui.width(\"x\") }"), ["E0803"]);
    assert!(bound("{ \"#{ui.host()}\" = 1 }").is_empty());

    assert_eq!(errors("labels.\"\" = 1"), ["E0803"]);
    assert_eq!(errors("labels.\"\" = ui.width(\"x\")"), ["E0803"]);
    assert_eq!(
        errors("labels = { a = ui.width(\"x\"), \"\" = 1 }"),
        ["E0803"]
    );
    assert_eq!(
        errors("labels.\"\" = 1\nif ui.enabled() { labels.\"\" = 2 }"),
        ["E0803"]
    );
}

#[test]
fn a_type_with_more_refinements_checks_only_the_known_parts_of_a_value() {
    let retyped = |ok: &str| {
        errors(&format!(
            "let a: Result<List<Int>, Str> = ok({ok})\nlet b: Result<List<Port>, Str> = a"
        ))
    };
    assert!(retyped("[ui.width(\"x\"), 1]").is_empty());
    assert_eq!(retyped("[ui.width(\"x\"), 70000]"), ["E0803"]);
    assert!(retyped("[1, 2].filter(fn(n) = n > ui.width(\"x\"))").is_empty());
}

#[test]
fn a_key_that_an_evaluation_may_not_have_breaks_no_refinement() {
    for source in [
        "if ui.enabled() { labels.\"\" = 1 }",
        "for h in ui.hosts() { labels.\"\" = 1 }",
        "labels.\"\" = 1\nif ui.enabled() { labels.\"\" = absent }",
        "labels.\"\" = 1\nif ui.enabled() { labels = exact({}) }",
        "labels = { \"#{ui.host()}\" = 1 }",
    ] {
        assert!(errors(source).is_empty(), "{source}");
    }
}

#[test]
fn a_possible_contribution_of_a_lower_priority_changes_nothing() {
    let source = |right: &str| format!("if ui.enabled() {{ port = {right} }}\nport = 70000");
    assert_eq!(errors(&source("default(80)")), ["E0803"]);
    assert!(errors(&source("80")).is_empty());
    assert!(errors(&source("force(80)")).is_empty());
}

#[test]
fn only_the_attributes_that_a_statement_may_set_are_unknown() {
    let wrong = "port = 70000";
    for statement in [
        "if ui.enabled() { cols = 1 } else { level = 1 }",
        "for h in ui.hosts() { tags = [h] }",
        "host \"#{ui.host()}\" { name = \"a\" }",
        "servers = { \"#{ui.host()}\" = Server { name = \"a\" } }",
        "server { name = \"a\"\n if ui.enabled() { port = 1 } }",
    ] {
        assert_eq!(
            errors(&format!("{statement}\n{wrong}")),
            ["E0803"],
            "{statement}"
        );
    }
    for statement in [
        "if ui.enabled() { port = 1 }",
        "if ui.enabled() { cols = 1 } else { port = 1 }",
        "if ui.enabled() { cols = 1 } else if ui.enabled() { port = 1 }",
        "for h in ui.hosts() { port = 1 }",
        "for h in ui.hosts() { if h == \"a\" { port = 1 } }",
        "for i, h in ui.hosts() { let n = i + 1\n port = n }",
        "if ui.enabled() { include part { port = 1 } }",
        "let p: Part<Config> = if ui.enabled() { part { } } else { part { cols = 1 } }\ninclude p",
    ] {
        assert!(
            errors(&format!("{statement}\n{wrong}")).is_empty(),
            "{statement}"
        );
    }
}

#[test]
fn a_missing_field_is_reported_unless_a_statement_may_set_it() {
    let found = |source: &str| codes(against(source).validate(&Limits::default()));
    assert_eq!(found("if ui.enabled() { port = 81 }"), ["E0801"]);
    assert!(found("if ui.enabled() { name = \"x\" }").is_empty());
    assert_eq!(
        errors("server { if ui.enabled() { port = 81 } }"),
        ["E0801"]
    );
    assert_eq!(
        errors("server { port = 1 }\nif ui.enabled() { server { port = 81 } }"),
        ["E0801"]
    );
    assert!(errors("server { port = 1 }\nif ui.enabled() { server { name = \"a\" } }").is_empty());
    assert!(errors("if ui.enabled() { server { port = 81 } }").is_empty());
}

#[test]
fn a_part_in_an_unknown_choice_may_set_any_field_of_its_block() {
    let source = "let p: Part<Server> = if ui.enabled() { part { name = \"a\" } } else { part { } }\n\
                  server { include p }\n";
    assert_eq!(errors(&format!("{source}port = 70000")), ["E0803"]);
    assert!(errors(&format!("{source}server {{ port = 70000 }}")).is_empty());
    assert!(errors(&format!("{source}server {{ port = exact(70000) }}")).is_empty());
}

#[test]
fn an_error_in_a_possible_body_ends_it_and_is_not_reported() {
    assert!(errors("if ui.enabled() { port = 1 / 0 }").is_empty());
    assert!(errors("for h in ui.hosts() { level = 1 / 0 }").is_empty());
    assert!(errors("host \"#{ui.host()}\" { port = 1 / 0 }").is_empty());
    assert!(errors("if ui.enabled() { include part { level = 1 / 0 } }\nlevel = 1").is_empty());
    let after = "if ui.enabled() { level = 1 / 0\n port = force(1) }\nport = 70000";
    assert_eq!(errors(after), ["E0803"]);
    let inner =
        "if ui.enabled() { if ui.enabled() { level = 1 / 0 }\n port = force(1) }\nport = 70000";
    assert!(errors(inner).is_empty());
    assert_eq!(
        errors("if ui.enabled() { level = 1 / 0 }\nlevel = 1 / 0"),
        ["E0603"]
    );
}

#[test]
fn an_error_in_a_possible_body_leaves_the_statements_after_it_alone() {
    let source = "fn bad(n: Int) -> Int = n / 0\n\
                  if ui.enabled() { include part { level = bad(1) } }\n\
                  let p: Part<Server> = part { name = \"a\" }\n\
                  server { include p\n include p }\nport = bad(1)";
    let found = against(&format!("name = \"n\"\n{source}"))
        .validate(&Limits::default())
        .unwrap_err()
        .to_string();
    assert_eq!(found.matches("in this call of `bad`").count(), 1, "{found}");
}

#[test]
fn a_limit_in_a_possible_body_stops_validation_without_its_errors() {
    let source = "name = \"n\"\nif ui.enabled() { range = Range { min = 20, max = len(range(0, 100000)) - 100000 } }";
    let limits = Limits {
        steps: 5000,
        ..Limits::default()
    };
    assert_eq!(codes(against(source).validate(&limits)), ["E0611"]);
}

#[test]
fn the_keys_of_a_map_are_known_unless_a_statement_may_change_them() {
    assert_eq!(errors("hosts = { a = 1, b = 2 }"), ["E0803"]);
    let two = "host a { name = \"a\" }\nhost b { name = \"b\" }\nhost c { name = \"c\" }\n";
    for (statement, known) in [
        ("host a { if ui.enabled() { port = 1 } }", true),
        ("if ui.enabled() { host a { port = 1 } }", true),
        ("if ui.enabled() { servers.a = absent }", false),
        ("if ui.enabled() { servers.a = force(absent) }", false),
        ("if ui.enabled() { host d { name = \"d\" } }", false),
        ("if ui.enabled() { servers = force({ }) }", true),
        ("if ui.enabled() { servers = exact({ }) }", false),
        ("host \"#{ui.host()}\" { port = 1 }", false),
        (
            "servers = { \"#{ui.host()}\" = Server { name = \"d\" } }",
            false,
        ),
        (
            "servers.c = absent\nif ui.enabled() { host c { port = force(1) } }",
            false,
        ),
    ] {
        let expected: &[&str] = if known { &["E0803"] } else { &[] };
        assert_eq!(
            errors(&format!("{two}{statement}")),
            expected,
            "{statement}"
        );
    }
}

/// The ways in which a file can add an entry to `servers` under a key that
/// the application decides, or not at all.
const MAY_ADD: [&str; 4] = [
    "host \"#{ui.host()}\" { }",
    "for h in ui.hosts() { host \"#{h}\" { } }",
    "servers = { \"#{ui.host()}\" = Server { name = ui.host() } }",
    "if ui.enabled() { host other { name = \"o\" } }",
];

#[test]
fn a_certain_entry_beside_an_unknown_key_is_checked() {
    for other in &MAY_ADD {
        let found = |entry: &str| errors(&format!("{other}\n{entry}"));
        let wrong = "host a { name = \"a\"\n port = 70000 }";
        assert_eq!(found(wrong), ["E0803"], "{other}");
        let late = "host a { name = \"a\" }\nservers.a.port = 1 / self.level";
        assert_eq!(found(late), ["E0603"], "{other}");
        let rivals = "host a { name = \"a\"\n port = 1 }\nhost a { port = 2 }";
        assert_eq!(found(rivals), ["E0501"], "{other}");
        let whole = "servers = { a = Server { name = \"a\", port = 70000 } }";
        assert_eq!(found(whole), ["E0803"], "{other}");
        let cycle = "host a { name = \"a\" }\nservers.a.port = 1 + len(self.servers)";
        assert_eq!(found(cycle), ["E0607"], "{other}");
        assert!(found("host a { name = \"a\"\n port = 7 }").is_empty());
    }
}

#[test]
fn a_field_that_a_certain_entry_lacks_is_missing_unless_the_unknown_key_may_be_its() {
    let lacking = "host a { port = 1 }";
    for (other, codes) in [
        ("host \"#{ui.host()}\" { port = 2 }", ["E0801"].as_slice()),
        ("if ui.enabled() { host b { name = \"b\" } }", &["E0801"]),
        ("host \"#{ui.host()}\" { name = \"b\" }", &[]),
        ("host \"#{ui.host()}\" { name = default(\"b\") }", &[]),
        ("for h in ui.hosts() { host \"#{h}\" { name = h } }", &[]),
        (
            "servers = { \"#{ui.host()}\" = Server { name = \"b\" } }",
            &[],
        ),
    ] {
        assert_eq!(errors(&format!("{lacking}\n{other}")), codes, "{other}");
        assert_eq!(errors(&format!("{other}\n{lacking}")), codes, "{other}");
    }
}

#[test]
fn an_unknown_key_may_be_that_of_a_certain_entry() {
    let wrong = "host a { name = \"a\"\n port = 70000 }";
    for (body, codes) in [
        ("{ port = default(80) }", ["E0803"].as_slice()),
        ("{ port = 80 }", &[]),
        ("{ port = force(80) }", &[]),
        ("{ port = exact(80) }", &[]),
        ("{ include p }", &[]),
    ] {
        let part =
            "let p: Part<Server> = if ui.enabled() { part { port = force(1) } } else { part { } }";
        let source = format!("{part}\n{wrong}\nhost \"#{{ui.host()}}\" {body}");
        assert_eq!(errors(&source), codes, "{body}");
    }
    for marker in ["", "default", "force"] {
        let absent = format!("servers = {marker}({{ \"#{{ui.host()}}\" = absent }})");
        assert!(errors(&format!("{wrong}\n{absent}")).is_empty(), "{marker}");
    }
}

#[test]
fn an_entry_that_an_evaluation_may_lack_or_replace_is_not_checked() {
    let wrong = "host a { name = \"a\"\n port = 70000 }";
    for other in [
        "if ui.enabled() { servers.a = absent }",
        "if ui.enabled() { servers = exact({ }) }",
        "servers.a = force(absent)\nhost \"#{ui.host()}\" { port = exact(1) }",
        "let p: Part<Config> = if ui.enabled() { part { } } else { part { } }\ninclude p",
    ] {
        let source = format!("{wrong}\nhost \"#{{ui.host()}}\" {{ }}\n{other}");
        assert!(errors(&source).is_empty(), "{other}");
    }
}

#[test]
fn the_map_around_a_certain_entry_stays_unknown() {
    let entries = "hosts.a = 1\nhosts.b = 2\nif ui.enabled() { hosts.c = 3 }\n";
    assert!(errors(entries).is_empty());
    assert!(errors(&format!("{entries}port = 70000 + len(self.hosts)")).is_empty());
    assert!(errors(&format!("{entries}port = self.hosts[\"d\"]")).is_empty());
}

#[test]
fn the_key_of_a_certain_entry_is_checked_beside_an_unknown_key() {
    for other in [
        "labels = { \"#{ui.host()}\" = 1 }",
        "if ui.enabled() { labels.b = 1 }",
    ] {
        assert_eq!(errors(&format!("labels.\"\" = 1\n{other}")), ["E0803"]);
        assert!(errors(&format!("labels.a = 1\n{other}")).is_empty());
    }
    let absent = "labels.\"\" = 1\nlabels = { \"#{ui.host()}\" = absent }";
    assert!(errors(absent).is_empty());
}

#[test]
fn an_option_that_may_only_gain_contributions_stays_present() {
    let wrong = "server { name = \"a\"\n port = 70000 }\n";
    assert_eq!(
        errors(&format!(
            "{wrong}if ui.enabled() {{ server {{ name = force(\"b\") }} }}"
        )),
        ["E0803"]
    );
    assert_eq!(
        errors(&format!(
            "{wrong}if ui.enabled() {{ server = default(none) }}"
        )),
        ["E0803"]
    );
    assert!(errors(&format!("{wrong}if ui.enabled() {{ server = none }}")).is_empty());
    assert!(
        errors(&format!(
            "{wrong}if ui.enabled() {{ server = force(none) }}"
        ))
        .is_empty()
    );
}

#[test]
fn an_option_that_is_none_stays_so_unless_something_may_set_it() {
    let source = "level = if self.server == none { 1 / 0 } else { 0 }\n";
    assert_eq!(errors(source), ["E0603"]);
    assert_eq!(
        errors(&format!(
            "{source}server = none\nif ui.enabled() {{ server = default(Server {{ name = \"a\" }}) }}"
        )),
        ["E0603"]
    );
    for statement in [
        "if ui.enabled() { server { name = \"a\" } }",
        "server = none\nif ui.enabled() { server { name = force(\"a\") } }",
        "server = default(none)\nif ui.enabled() { server { name = \"a\" } }",
    ] {
        assert!(
            errors(&format!("{source}{statement}")).is_empty(),
            "{statement}"
        );
    }
}

/// A root with a sum that blocks and attributes select.
const LAYOUT: &str = "type Layout = tall(gap: Int where ..=9 = 0, ratio: Int = 1) | wide(gap: Int = 0)\n\
                      struct Root { layout: Layout = wide() block tagged, n: Int = 0 }\n";

#[test]
fn a_variant_is_known_unless_a_statement_may_select_another() {
    let wrong = "layout tall { gap = 70 }\n";
    let found = |statement: &str| own_codes(&format!("{LAYOUT}{wrong}{statement}"));
    assert_eq!(found(""), ["E0803"]);
    assert_eq!(
        found("if ui.enabled() { layout = default(wide()) }"),
        ["E0803"]
    );
    assert_eq!(
        found("layout tall { if ui.enabled() { ratio = 2 } }"),
        ["E0803"]
    );
    assert!(found("layout tall { if ui.enabled() { gap = force(2) } }").is_empty());
    assert!(found("if !ui.enabled() { layout = force(tall(gap = 1)) }").is_empty());
    assert!(found("if !ui.enabled() { layout = force(wide()) }").is_empty());
    assert_eq!(
        own_codes(&format!("{LAYOUT}{wrong}layout wide {{ }}")),
        ["E0502"]
    );
    assert!(
        own_codes(&format!(
            "{LAYOUT}{wrong}layout wide {{ }}\nif ui.enabled() {{ layout = force(wide()) }}"
        ))
        .is_empty()
    );
}

#[test]
fn a_block_may_fill_the_payload_of_a_variant_that_an_attribute_selects() {
    let read = "n = match self.layout { tall(ratio, ..) => if ratio == 1 { 1 / 0 } else { 1 }, wide(..) => 2 }\n";
    let source = format!("{LAYOUT}{read}layout = force(tall(gap = 1))\n");
    assert_eq!(own_codes(&source), ["E0603"]);
    assert_accepted(&format!(
        "{source}if !ui.enabled() {{ layout tall {{ ratio = 2 }} }}"
    ));
    assert_accepted(&format!(
        "{source}layout = default(tall(ratio = 3))\nif !ui.enabled() {{ layout tall {{ }} }}"
    ));
}

#[test]
fn a_whole_value_is_not_evaluated_when_something_may_replace_it() {
    for statement in [
        "if ui.enabled() { site = Site { server = Server { name = \"a\" } } }",
        "site { if ui.enabled() { server = Server { name = \"a\", port = 2 } } }",
        "site { server { if ui.enabled() { name = \"a\"\n port = 1 } } }",
        "if ui.enabled() { site = exact(Site { }) }",
    ] {
        assert!(
            errors(&format!("{FAILING_SITE}{statement}")).is_empty(),
            "{statement}"
        );
    }
    let late = "site = if 1 / self.level > 0 { Site { } } else { Site { n = 1 } }\n";
    assert_eq!(errors(late), ["E0603"]);
    assert_eq!(
        errors(&format!("{late}if ui.enabled() {{ site.n = default(1) }}")),
        ["E0603"]
    );
    assert!(errors(&format!("{late}if ui.enabled() {{ site.n = force(1) }}")).is_empty());
}

#[test]
fn a_declared_default_is_not_evaluated_when_something_may_fill_its_field() {
    let root = "struct S { a: Int = 1 / 0 }\nstruct Root { s: S = {}, b: Int = 1 / 0 }\n";
    assert_eq!(own_codes(root), ["E0603"]);
    assert_accepted(&format!(
        "{root}if !ui.enabled() {{ b = default(1)\n s.a = default(1) }}"
    ));
    assert_eq!(
        own_codes(&format!("{root}if !ui.enabled() {{ b = default(1) }}")),
        ["E0603"]
    );
}

#[test]
fn a_read_of_self_sees_what_a_statement_may_change() {
    let read = "cols = if self.level == 0 { 1 / 0 } else { 1 }\n";
    assert_eq!(errors(read), ["E0603"]);
    assert_eq!(
        errors(&format!("{read}if ui.enabled() {{ port = 1 }}")),
        ["E0603"]
    );
    assert!(errors(&format!("{read}if ui.enabled() {{ level = 1 }}")).is_empty());
    let whole = "level = if self.site.server.port == 80 { 1 / 0 } else { 1 }\n";
    assert_eq!(errors(whole), ["E0603"]);
    assert_eq!(
        errors(&format!("{whole}site.n = ui.width(\"x\")")),
        ["E0603"]
    );
    assert!(
        errors(&format!(
            "{whole}if ui.enabled() {{ site.server.port = 1 }}"
        ))
        .is_empty()
    );
}

#[test]
fn a_cycle_is_reported_unless_a_statement_may_break_it() {
    let cycle = "port = self.cols\ncols = self.port\n";
    assert_eq!(errors(cycle), ["E0607"]);
    assert_eq!(
        errors(&format!("{cycle}if ui.enabled() {{ level = 1 }}")),
        ["E0607"]
    );
    assert_eq!(
        errors(&format!("{cycle}if ui.enabled() {{ port = default(1) }}")),
        ["E0607"]
    );
    assert!(errors(&format!("{cycle}if ui.enabled() {{ port = force(1) }}")).is_empty());
    assert!(errors("cols = self.level\nif ui.enabled() { level = self.cols }").is_empty());
}

#[test]
fn a_cycle_of_declared_defaults_is_reported_unless_a_statement_may_break_it() {
    let root = "struct Root { a: Int = self.b, b: Int = self.a }\n";
    assert_eq!(own_codes(root), ["E0607"]);
    assert_accepted(&format!("{root}if !ui.enabled() {{ a = 1 }}"));
}

#[test]
fn a_cycle_through_a_whole_value_is_reported_unless_a_statement_may_break_it() {
    let cycle = "struct S { a: Int = 0 }\nstruct Root { n: Int = 0, s: S = {} }\n\
                 fn make(n: Int) -> S = S { a = n }\ns = make(self.n)\nn = self.s.a\n";
    assert_eq!(own_codes(cycle), ["E0607"]);
    assert_eq!(
        own_codes(&format!(
            "{cycle}if !ui.enabled() {{ s = default(S {{ a = 1 }}) }}"
        )),
        ["E0607"]
    );
    assert_accepted(&format!(
        "{cycle}if !ui.enabled() {{ s = force(S {{ a = 1 }}) }}"
    ));
}

#[test]
fn a_cycle_of_fallback_defaults_is_reported_unless_a_statement_may_break_it() {
    let cycle = "struct I { a: Int = self.b, b: Int = self.a }\nstruct S { o: Option<I> }\n\
                 struct Root { n: Int = 0, s: S }\nfn make(n: Int) -> S = S { }\n\
                 s = default(make(self.n))\ns.o = I { }\n";
    assert_eq!(own_codes(cycle), ["E0607"]);
    assert_accepted(&format!("{cycle}if !ui.enabled() {{ s.o.a = 1 }}"));
}

#[test]
fn a_required_struct_that_a_statement_may_set_is_not_missing() {
    let root = "struct S { a: Int, b: Int = 0 }\nstruct Root { s: S }\n";
    assert_eq!(own_codes(root), ["E0801"]);
    assert_accepted(&format!("{root}if !ui.enabled() {{ s {{ a = 1 }} }}"));
    assert_eq!(
        own_codes(&format!("{root}if !ui.enabled() {{ s {{ b = 1 }} }}")),
        ["E0801"]
    );
}

#[test]
fn a_conflict_is_reported_unless_a_statement_may_settle_it() {
    let conflict = "port = 81\nport = 82\n";
    assert_eq!(
        errors(&format!(
            "{conflict}if ui.enabled() {{ port = default(1) }}"
        )),
        ["E0501"]
    );
    assert!(errors(&format!("{conflict}if ui.enabled() {{ port = force(1) }}")).is_empty());
    let shapes = "data = { a = 1 }\ndata = [1]\n";
    assert_eq!(
        errors(&format!("{shapes}if ui.enabled() {{ data = default(1) }}")),
        ["E0503"]
    );
    assert!(errors(&format!("{shapes}if ui.enabled() {{ data = force(1) }}")).is_empty());
    let presence = "maybe = 1\nmaybe = none\n";
    assert_eq!(
        errors(&format!(
            "{presence}if ui.enabled() {{ maybe = default(1) }}"
        )),
        ["E0501"]
    );
    assert!(errors(&format!("{presence}if ui.enabled() {{ maybe = force(1) }}")).is_empty());
}

#[test]
fn a_rival_of_a_whole_value_is_reported_unless_a_statement_may_delete_it() {
    let rivals = format!("{LATE_S}s.m = {{ }}\n").replace("s = default", "s = ");
    assert_eq!(own_codes(&rivals), ["E0504"]);
    assert_eq!(
        own_codes(&format!("{rivals}if ui.enabled() {{ n = 1 }}")),
        ["E0504"]
    );
    assert!(
        own_codes(&format!(
            "{rivals}if ui.enabled() {{ s = exact(S {{ m = {{ }} }}) }}"
        ))
        .is_empty()
    );
    let entry = "struct S { a: Int = 0 }\nstruct Root { n: Int = 0, m: Map<Str, S> }\n\
                 fn make(n: Int) -> S = S { a = n }\nm.k = make(self.n)\nm.k.a = 1\nm.j.a = 1\n";
    assert_eq!(own_codes(entry), ["E0504"]);
    assert_accepted(&format!(
        "{entry}if !ui.enabled() {{ m.k = force(absent) }}"
    ));
}

#[test]
fn a_reference_is_checked_when_the_keys_of_its_target_are_known() {
    let root = "struct User { id: Int = 0 }\n\
                struct Root { users: Map<Str, User> = {} block user, owner: Option<Ref<User>> }\n\
                user a { }\nowner = \"b\"\n";
    assert_eq!(own_codes(root), ["E0802"]);
    assert_eq!(
        own_codes(&format!("{root}if !ui.enabled() {{ user a {{ id = 1 }} }}")),
        ["E0802"]
    );
    assert_accepted(&format!("{root}if !ui.enabled() {{ user b {{ }} }}"));
    assert_accepted(&format!(
        "{root}if !ui.enabled() {{ owner = force(\"a\") }}"
    ));
}

#[test]
fn an_unknown_whole_value_leaves_what_outranks_it_known() {
    let made = "fn made(n: Int) -> Server = if n > 1 { Server { name = \"a\" } } else { Server { name = \"b\" } }\n";
    let whole = format!("{made}sub = made(ui.width(\"x\"))\n");
    assert_eq!(
        errors(&format!("{whole}sub.port = force(70000)")),
        ["E0803"]
    );
    assert!(errors(&format!("{whole}sub.port = 70000")).is_empty());
    assert!(errors(&format!("{whole}sub.port = default(70000)")).is_empty());
    let late = format!("{made}sub = made(ui.width(\"x\") + self.level)\n");
    assert_eq!(errors(&format!("{late}sub.port = force(70000)")), ["E0803"]);
    assert!(errors(&late).is_empty());
    let option = format!("{made}server = made(ui.width(\"x\"))\n");
    assert_eq!(
        errors(&format!("{option}server.port = force(70000)")),
        ["E0803"]
    );
    assert!(errors(&format!("{option}server.port = 70000")).is_empty());
}

#[test]
fn a_block_with_an_unknown_field_keeps_the_presence_it_decides() {
    let made = "fn made(n: Int) -> Range = if n > 1 { Range { } } else { Range { min = 1 } }\n\
                struct Box { range: Range = {}, port: Int where ..9 = 0 }\n\
                struct Root { b: Option<Box> }\n";
    let range = "struct Range { min: Int = 0 }\n";
    let source = format!("{range}{made}b {{ range = made(ui.width())\n port = 70 }}");
    assert_eq!(own_codes(&source), ["E0803"]);
}

#[test]
fn a_part_that_a_possible_body_includes_again_adds_nothing() {
    let part = "let p: Part<Config> = part { port = 70000 }\ninclude p\n";
    assert_eq!(
        errors(&format!("{part}if ui.enabled() {{ include p }}")),
        ["E0803"]
    );
    let first = "let p: Part<Config> = part { tags = [\"a\", \"b\", \"c\"] }\n";
    assert!(
        errors(&format!(
            "{first}if ui.enabled() {{ include p }}\ninclude p"
        ))
        .is_empty()
    );
    let nested = "let q: Part<Config> = part { hosts = { a = 1, b = 2 } }\n\
                  let p: Part<Config> = part { if ui.enabled() { include q } }\ninclude p\n";
    assert!(errors(nested).is_empty());
    assert_eq!(errors(&format!("{nested}port = 70000")), ["E0803"]);
}

#[test]
fn a_part_that_a_possible_body_evaluates_first_is_no_different() {
    let lib = "struct Item { v: Int where ..=60 = 0 }\n\
               let q: Part<Item> = part { v = 70 }\nlet p: Part<Item> = part { include q }\n";
    let main = "import \"./lib.stav\" as lib\nstruct Root { a: lib.Item = {}, b: lib.Item = {} }\n\
                if ui.enabled() { a { include lib.p } }\nb { include lib.p }\n";
    let checked = own_beside(&[("lib.stav", lib)], main);
    assert_eq!(codes(checked.validate(&Limits::default())), ["E0803"]);
}

#[test]
fn a_file_that_a_statement_may_include_leaves_what_it_sets_unknown() {
    let root = "struct Root { a: Int where ..=9 = 0, b: Int where ..=9 = 0 }\n";
    let found = |source: &str| {
        let part = [("part.stav", "a = force(1)\n")];
        codes(own_beside(&part, &format!("{root}{source}")).validate(&Limits::default()))
    };
    assert_eq!(found("a = 70\nb = 70\n"), ["E0803", "E0803"]);
    let possible = "if ui.enabled() { include \"./part.stav\" }\n";
    assert_eq!(found(&format!("a = 70\nb = 70\n{possible}")), ["E0803"]);
    assert_eq!(
        found(&format!("{possible}include \"./part.stav\"\na = 70\n")),
        [""; 0]
    );
}

#[test]
fn an_unknown_option_of_any_type_may_be_none() {
    let types = "type Mode = dark | light\ntype Pick = no | one(n: Int)\nstruct S { a: Int = 0 }\n";
    for (ty, value) in [
        ("Mode", "Mode.dark"),
        ("Pick", "Pick.one(n = 1)"),
        ("Int", "1"),
        ("Data", "1"),
        ("List<Int>", "[1]"),
        ("Map<Str, Int>", "{ a = 1 }"),
        ("S", "S { }"),
    ] {
        let source = format!(
            "{types}struct Root {{ o: Option<{ty}> }}\n\
             o = if ui.enabled() {{ {value} }} else {{ none }}\n"
        );
        assert_accepted(&format!("{source}o = none"));
        assert_eq!(
            own_codes(&format!("{source}o = force({value})\no = force(none)")),
            ["E0501"],
            "{ty}"
        );
    }
}

#[test]
fn a_removal_creates_no_entry() {
    let root = "struct Root { m: Map<Str, List<Int>> where ..=0 = {} }\n";
    let possible = "if ui.enabled() { m.k = [2] }";
    assert_accepted(&format!("{root}m.k = remove(1)\n{possible}"));
    assert_eq!(
        own_codes(&format!("{root}m.k = [1]\nm.k = remove(1)\n{possible}")),
        ["E0803"]
    );
    let root = "struct Root { m: Map<Str, Map<Str, List<Int>>> where ..=0 = {} }\n";
    let possible = "if ui.enabled() { m.k.j = [2] }";
    assert_eq!(
        own_codes(&format!("{root}m.k.j = remove(1)\n{possible}")),
        ["E0803"]
    );
}

#[test]
fn an_opaque_block_may_include_what_decides_a_default_elsewhere() {
    let types = "struct S { v: Int = 0 }\nstruct Root { a: S = {}, hidden: S = {} }\n";
    let source = |hidden: &str| {
        format!(
            "let low: Part<S> = part {{ v = default(1) }}\n\
             let high: Part<Root> = part {{\na.v = default(2)\n{hidden}\n}}\n\
             include high\na {{ include low }}\n"
        )
    };
    let opaque = [("Root", "hidden")];
    assert_accepted_beside_opaque(types, &opaque, &source("hidden { include low }"));
    let checked = beside_opaque(types, &opaque, &source("hidden.v = 1"));
    assert_eq!(codes(checked.validate(&Limits::default())), ["E0501"]);
}

#[test]
fn a_write_of_an_opaque_field_is_no_rival_of_a_late_whole_value() {
    let types = "struct S { m: Map<Str, Int> = {}, l: List<Int> = [] }\n\
                 struct Root { n: Int = 0, s: S }\n";
    let source = "fn make(n: Int) -> S = S { m = {} }\ns = make(self.n)\n";
    for write in ["s.m.k = absent", "s.l = remove(1)"] {
        let opaque = [("S", "m"), ("S", "l")];
        assert_accepted_beside_opaque(types, &opaque, &format!("{source}{write}\n"));
    }
}

#[test]
fn a_write_of_an_opaque_field_makes_what_holds_it_present() {
    let types = "struct In { m: Map<Str, Int> = {} }\nstruct S { secret: In = {}, need: Int }\nstruct W { secret: In = {} }\n\
                 struct Root { o: Option<S>, all: Map<Str, W> where ..=0 = {} }\n";
    let found = |source: &str| {
        let checked = beside_opaque(types, &[("S", "secret"), ("W", "secret")], source);
        codes(checked.validate(&Limits::default()))
    };
    for write in ["secret.m.k = absent", "secret.m.k = 1"] {
        assert_eq!(found(&format!("o.{write}")), ["E0801"], "{write}");
        assert_eq!(
            found(&format!("o = default(none)\no.{write}")),
            ["E0801"],
            "{write}"
        );
        assert_eq!(found(&format!("all.k.{write}")), ["E0803"], "{write}");
    }
}

#[test]
fn a_part_may_bind_names_in_a_definition_that_reads_an_opaque_field() {
    let types = "struct Root {\n  hidden: Int = 0\n  list: List<Int> = []\n}\n";
    let list = "list = [for i in [0, 1] if i != self.hidden -> i + 1]";
    let source = format!(
        "include (let p: Part<Root> = if 0 < 1 {{ part {{ {list} }} }} else {{ part {{ }} }} in p)\n"
    );
    assert_accepted_beside_opaque(types, &[("Root", "hidden")], &source);
}

#[test]
fn a_try_in_a_definition_that_reads_an_opaque_field_has_no_function_to_end() {
    let head = "struct H { x: Option<Int>, y: Int = (try (H { }).x) }\n\
                fn accepts(n: Int, x: Int) -> Bool = true\n\
                type Pick = no | one(n: Int = try (H { }).x)\n";
    for root in [
        "struct Root { n: Int where accepts(try (H { }).x) = 1 }",
        "struct Root { n: Int = try (H { }).x }",
        "struct Root { h: H = {}, n: Int = 1 }",
        "struct Root { n: Int = 1, p: Pick = one() }",
        "struct Root { n: Int = 1, check (try (H { }).x) > 0 : \"no\" }",
        "struct Root { n: Int = 1 }\nn = try (H { }).x",
        "struct Root { n: Int = 1 }\nif (try (H { }).x) > 0 { n = 2 }",
        "struct Root { n: Int = 1 }\nlet h = try (H { }).x\nn = h",
    ] {
        let source = format!("{head}{root}\n");
        let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
        let mut spec = app();
        spec.opaque.push(FieldName::new("H", "x"));
        let checked = checked(&host, &spec);
        assert_eq!(
            codes(checked.validate(&Limits::default())),
            [""; 0],
            "{root}"
        );
    }
}

#[test]
fn an_unknown_value_of_a_wide_type_costs_nothing() {
    let levels = |required: bool| {
        let mut types = "struct S0 { v: Int }\n".to_owned();
        for level in 1..=30 {
            let inner = level - 1;
            let default = if required { "" } else { " = {}" };
            types += &format!("struct S{level} {{ a: S{inner}{default}, b: S{inner}{default} }}\n");
        }
        format!(
            "{types}struct Root {{ wide: S30{0}, n: Int where ..=9 = 0 }}\n",
            if required { "" } else { " = {}" }
        )
    };
    let limits = Limits {
        steps: 1000,
        ..Limits::default()
    };
    for source in [
        "let p: Part<Root> = if ui.enabled() { part { } } else { part { } }\ninclude p\n",
        "let p: Part<S30> = if ui.enabled() { part { } } else { part { } }\nwide { include p }\n",
        "fn whole() -> S30 = fail(\"\")\nwide = if ui.enabled() { whole() } else { whole() }\nwide.a.b = force(S28 { })\n",
        "let p: Part<S30> = if ui.enabled() { part { } } else { part { } }\nwide.a = S29 { }\nwide { include p }\n",
    ] {
        for required in [true, false] {
            let program = own(&format!("{}{source}", levels(required)));
            assert_eq!(codes(program.validate(&limits)), [""; 0], "{source}");
            assert_eq!(codes(program.validate(&Limits::default())), [""; 0]);
        }
    }
}

#[test]
fn a_certain_contribution_inside_an_unknown_whole_value_stays_checked() {
    let root = "struct T { x: Int = 0 }\nstruct S { a: Int where ..=9 = 0, t: T = {} }\n\
                struct Root { n: Int = 0, s: S = {} }\nfn make(n: Int) -> T = T { x = n }\n\
                fn whole() -> S = S { a = ui.width() }\ns = if ui.enabled() { whole() } else { whole() }\n";
    assert_eq!(own_codes(&format!("{root}s.a = force(70)")), ["E0803"]);
    assert_eq!(
        own_codes(&format!("{root}s.t = make(self.n)\ns.t.x = 1")),
        ["E0504"]
    );
    assert_accepted(&format!("{root}s.t = force(make(self.n))"));
}

#[test]
fn a_fallback_default_that_a_statement_may_fill_is_in_no_cycle() {
    let source = "struct T { a: Int }\nstruct I { x: Int, f: T = mk(self.f.a) }\n\
                  struct S { o: Option<I> }\nstruct Root { n: Int = 0, s: S }\n\
                  fn mk(a: Int) -> T = T { a = a }\n\
                  fn outer(x: Int) -> S = S { o = I { x = x, f = mk(x) } }\n\
                  s = outer(self.n)\ns.o.x = force(1)\n";
    assert_eq!(own_codes(source), ["E0607"]);
    assert_eq!(
        own_codes(&format!(
            "{source}if ui.enabled() {{ s.o.f.a = default(2) }}"
        )),
        [""; 0]
    );
}

#[test]
fn a_part_keeps_what_its_own_statements_may_contribute() {
    let part =
        "let p: Part<Config> = part { if ui.enabled() { port = 1 }\n cols = 70000 }\ninclude p\n";
    assert_eq!(errors(part), ["E0803"]);
    let port =
        "let p: Part<Config> = part { if ui.enabled() { port = 1 } }\ninclude p\nport = 70000";
    assert!(errors(port).is_empty());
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
  m: Map<Str where matches(r"[ac]"), Int> where ..=3 = {}
}
type Layout = slim | tall(gap: Int where ..=60 = 0, ratio: Int = 1) | wide(gap: Int = 2)
struct Secret {
  x: Int = 0
  names: List<Int> = []
}
struct Safe {
  secret: Option<Secret>
  y: Int where ..=60 = 0
}
struct Tray {
  a: Int = 1
}
type Mode = dark | light
struct Vault {
  hidden: Map<Str, Int> = {}
  queue: List<Int> = []
  y: Int = 0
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
  layout: Layout = slim block tagged
  secret: Secret = {}
  safe: Option<Safe>
  keyed: Map<Str, Item> where ..=2 = { "k#{1 + 1}" = Item { v = self.n } } block keyed
  users: Map<Str, User> = {} block user
  owner: Option<Ref<User>>
  late: Int where ..=300 = self.n + len(self.list)
  need: Int
  tray: Tray
  mode: Option<Mode>
  lists: Map<Str, List<Int>> where ..=1 = {}
  shown: Secret = {}
  vault: Vault = {}
  check self.late != 13 : "thirteen"
}
"##;
    /// The declarations of the host module beside its functions.
    const MODULE: &str = "let base: Item = Item { v = 1 / 0 }\nlet count: Int = 3\nlet seven = 7\n";
    /// The declarations that the generated files share. A part file has no
    /// functions of its own.
    const HELPERS: &str = "fn make(n: Int) -> Item = Item { v = n }\n\
                           fn half(n: Int) -> Part<Root> = part { list = [n], opt = default(n) }\n\
                           fn inner(n: Int) -> Part<Item> = part { l = [n], v = default(n) }\n\
                           fn hold(n: Int) -> Holder = Holder { m = {} }\n\
                           fn no(d: Data) -> Bool = false\n\
                           fn refused(d: Data where no) -> Int = 4\n\
                           fn first<T>(value: T) -> Int = match value { v => 6 / 0, _ => 2 }\n\
                           fn same<T>(value: T) -> T = value\n\
                           let low: Part<Item> = part { v = default(1) }\n\
                           fn three(n: Int) -> Part<Root> = part { list = [1, 2, 3] }\n\
                           fn safe(n: Int) -> Safe = Safe { y = n }\n\
                           let hush: Part<Secret> = part { x = default(1) }\n\
                           fn vaulted(n: Int) -> Vault = Vault { hidden = {} }\n\
                           fn attempt(b: Bool, u: Option<Int>, o: Option<Int>, n: Int) -> Option<Int> = \
                           if b { u } else { o ?? 6 / n }\n";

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
                "self.secret.x",
                "len(self.secret.names)",
                "(self.safe?.y ?? 3)",
                "self.shown.x",
                "len(self.lists)",
                "(if self.mode == none { 0 } else { 1 })",
                "len(self.keyed)",
                "(match self.layout { tall(gap, ..) => gap, slim => 1, wide(..) => 2 })",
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
            1 => e().prop_map(|a| format!("same({a})")),
            1 => e().prop_map(|a| format!("safe({a}).y")),
            1 => (select(vec!["refused", "first"]), 0..9)
                .prop_map(|(f, a)| format!("{f}(app.pick({a}))")),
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

    /// A statement that selects a variant or sets its payload.
    fn layout() -> BoxedStrategy<String> {
        let whole = prop_oneof![
            Just("slim".to_owned()),
            int(0, true).prop_map(|v| format!("tall(gap = {v})")),
            int(0, false).prop_map(|v| format!("tall(ratio = {v})")),
            int(0, false).prop_map(|v| format!("wide(gap = {v})")),
        ];
        let payload = (select(vec!["gap", "ratio"]), marker(), int(0, false))
            .prop_map(|(f, p, v)| format!("{f} = {p}({v})"))
            .boxed();
        let payload = prop_oneof![2 => payload.clone(), 1 => around(payload)];
        prop_oneof![
            3 => payload.prop_map(|s| format!("layout tall {{\n{s}\n}}")),
            1 => Just("layout wide { }".to_owned()),
            3 => (marker(), whole).prop_map(|(p, v)| format!("layout = {p}({v})")),
        ]
        .boxed()
    }

    /// A statement about a field that a validation may leave opaque.
    fn secret() -> BoxedStrategy<String> {
        let inside = prop_oneof![
            (marker(), int(1, false)).prop_map(|(p, v)| format!("x = {p}({v})")),
            ints(0, false).prop_map(|l| format!("names = {l}")),
        ]
        .boxed();
        let safe = prop_oneof![
            (marker(), int(0, false)).prop_map(|(p, v)| format!("y = {p}({v})")),
            inside.clone().prop_map(|s| format!("secret {{\n{s}\n}}")),
            Just("secret = none".to_owned()),
        ];
        prop_oneof![
            1 => inside.clone().prop_map(|s| format!("secret {{\n{s}\n}}")),
            1 => (marker(), int(0, true)).prop_map(|(p, v)| format!("secret.x = {p}({v})")),
            1 => (marker(), int(0, true))
                .prop_map(|(p, v)| format!("secret = {p}(Secret {{ x = {v} }})")),
            2 => safe.prop_map(|s| format!("safe {{\n{s}\n}}")),
            1 => (marker(), int(0, true)).prop_map(|(p, v)| format!("safe = {p}(safe({v}))")),
            1 => marker().prop_map(|p| format!("safe = {p}(none)")),
        ]
        .boxed()
    }

    /// Wraps statements into one that may depend on an unknown value.
    fn around(statement: BoxedStrategy<String>) -> BoxedStrategy<String> {
        let some = prop::collection::vec(statement, 1..3).prop_map(|s| s.join("\n"));
        prop_oneof![
            (boolean(0, false), some.clone()).prop_map(|(c, s)| format!("if {c} {{\n{s}\n}}")),
            (boolean(0, false), some.clone(), some.clone())
                .prop_map(|(c, s, t)| format!("if {c} {{\n{s}\n}} else {{\n{t}\n}}")),
            (boolean(0, false), some.clone(), 0..12, some.clone()).prop_map(|(c, s, n, t)| {
                format!("if {c} {{\n{s}\n}} else if app.flag({n}) {{\n{t}\n}}")
            }),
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
        let mode = prop_oneof![
            2 => Just("none".to_owned()),
            1 => Just("light".to_owned()),
            2 => (0..12).prop_map(|n| format!("if app.flag({n}) {{ Mode.dark }} else {{ none }}")),
        ];
        let mode = (marker(), mode).prop_map(|(p, v)| format!("mode = {p}({v})"));
        let list = prop_oneof![
            2 => (0i64..9).prop_map(|v| format!("remove({v})")),
            1 => (marker(), ints(0, false)).prop_map(|(p, l)| format!("{p}({l})")),
        ];
        let list = (select(vec!["a", "b"]), list)
            .prop_map(|(k, l)| format!("lists.{k} = {l}"))
            .boxed();
        let list = prop_oneof![2 => list.clone(), 1 => around(list)];
        let hushed = select(vec!["include hush", "x = default(3)", "names = [1]"]).prop_map(|s| {
            let high = format!("include part {{\nshown {{ x = default(2) }}\nsecret {{ {s} }}\n}}");
            vec![high, "shown { include hush }".to_owned()]
        });
        let vault = prop_oneof![
            1 => marker().prop_map(|p| format!("vault = {p}(vaulted(self.n))")),
            2 => select(vec![
                "vault.hidden.a = absent",
                "vault.hidden.a = 1",
                "vault.hidden = force({ a = 1 })",
                "vault { hidden.a = force(2) }",
                "vault.queue = remove(1)",
                "vault.queue = force([1])",
                "vault.y = force(1)",
            ])
            .prop_map(str::to_owned),
        ];
        let failing = prop_oneof![
            Just("one = default(make(6 / self.n))".to_owned()),
            Just("one = make(6 / self.n)".to_owned()),
        ];
        let covering = prop_oneof![
            1 => item(false).prop_map(|i| format!("one = {i}")),
            1 => item(false).prop_map(|i| format!("one = force({i})")),
            1 => Just("one = Item { v = 1, w = \"x\", l = [] }".to_owned()),
            1 => Just("one {\nv = force(1)\nw = force(\"x\")\nl = force([])\n}".to_owned()),
        ];
        let covered = (failing, around(covering.boxed())).prop_map(|(a, b)| vec![a, b]);
        let breaking = (
            select(vec!["n", "late"]),
            select(vec!["", "force"]),
            0i64..9,
        )
            .prop_map(|(f, p, v)| format!("{f} = {p}({v})"));
        let filled = around(Just("layout tall { ratio = 3 }".to_owned()).boxed()).prop_map(|b| {
            let read = "n = match self.layout { tall(ratio, ..) => 6 / (ratio - 1), slim => 1, wide(..) => 2 }";
            vec!["layout = force(tall(gap = 1))".to_owned(), read.to_owned(), b]
        });
        let overridden = around(Just("sub { include low }".to_owned()).boxed()).prop_map(|b| {
            let high = format!("include part {{\none {{ v = default(2) }}\n{b}\n}}");
            vec![high, "one { include low }".to_owned()]
        });
        let repeated = (0i64..12, 0i64..12).prop_map(|(a, b)| {
            vec![
                format!("include three(app.num({a}))"),
                format!("include three(app.num({b}))"),
            ]
        });
        let whole_cycle = around(
            item(false)
                .prop_map(|i| format!("one = force({i})"))
                .boxed(),
        )
        .prop_map(|b| {
            vec![
                "one = make(self.n)".to_owned(),
                "n = self.one.v".to_owned(),
                b,
            ]
        });
        let cycle = around(breaking.boxed()).prop_map(|b| vec!["n = self.late".to_owned(), b]);
        prop_oneof![
            1 => covered,
            1 => cycle,
            1 => whole_cycle,
            1 => filled,
            1 => overridden,
            1 => repeated,
            1 => hushed,
            1 => prop::collection::vec(mode, 2..4),
            1 => prop::collection::vec(list, 2..5),
            1 => prop::collection::vec(vault, 2..4),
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
            1 => (select(vec!["k2", "\"#{app.word(3)}\""]), body.clone())
                .prop_map(|(k, b)| format!("keyed {k} {{\n{b}\n}}")),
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
            6 => numbers.boxed(),
            4 => collections.boxed(),
            8 => structures.boxed(),
            8 => nested.boxed(),
            4 => rivals(),
            3 => layout(),
            3 => secret(),
        ];
        if depth == 0 {
            return leaf.boxed();
        }
        prop_oneof![
            9 => leaf,
            2 => around(statement(depth - 1)),
            1 => statement(depth - 1).prop_map(|s| format!("include (let p: Part<Root> = part {{\n{s}\n}} in p)")),
            1 => (boolean(0, false), statement(depth - 1))
                .prop_map(|(c, s)| format!("include (let p: Part<Root> = if {c} {{ part {{\n{s}\n}} }} else {{ part {{ }} }} in p)")),
        ]
        .boxed()
    }

    fn program() -> impl Strategy<Value = String> {
        (
            prop::collection::vec(statement(2), 1..7),
            int(1, false).prop_map(|e| e.replace("top", "2")),
            tried(),
            select(vec![
                "tray { }",
                "tray { }",
                "if app.flag(1) { tray { } } else { tray { a = 2 } }",
                "if app.flag(1) { tray { } }",
            ]),
        )
            .prop_map(|(statements, top, tried, tray)| {
                let statements = statements.join("\n");
                let tries = format!(
                    "fn tries(b: Bool, u: Option<Int>, o: Option<Int>, n: Int) -> Option<Int> =\n  \
                     let x = {tried} in x + 6 / n\n"
                );
                format!("import \"ns/app\" as app\n{tries}let top = {top}\nneed = default(1)\n{tray}\n{statements}\n")
            })
    }

    /// The text of an implicit part.
    fn implicit_part() -> impl Strategy<Value = String> {
        prop::collection::vec(statement(1), 1..4).prop_map(|statements| {
            let statements = statements.join("\n").replace("tries(", "attempt(");
            format!("import \"ns/app\" as app\nlet top = 2\n{statements}\n")
        })
    }

    /// Returns an integer that the seed, the function and its argument
    /// decide.
    fn drawn(seed: u64, name: &str, argument: i64) -> i64 {
        let mut hasher = DefaultHasher::new();
        (seed, name, argument).hash(&mut hasher);
        i64::try_from(hasher.finish() % 12).unwrap_or(0) - 2
    }

    /// What a generated host has beside its functions.
    #[derive(Debug, Clone)]
    struct Extra {
        /// The implicit part, and whether its text is data.
        part: Option<(String, bool)>,
        /// Whether a reference may name the user `c`, whom nothing declares.
        refs: bool,
    }

    fn extra() -> impl Strategy<Value = Extra> {
        let part = prop::option::of((implicit_part(), any::<bool>()));
        (part, any::<bool>()).prop_map(|(part, refs)| Extra { part, refs })
    }

    /// Returns a host with `extra` whose functions return values drawn from
    /// `seed`.
    fn host(source: &str, extra: &Extra, seed: u64) -> Host {
        let loader = MemoryLoader::new().with_file("app/main.stav", source);
        let mut builder = HostBuilder::new(loader);
        builder.prelude.push(Source::new("root.stav", PRELUDE));
        builder.prelude.push(Source::new("helpers.stav", HELPERS));
        match &extra.part {
            Some((text, true)) => builder.push_data_part(Source::new("part", text)),
            Some((text, false)) => builder.implicit_parts.push(Source::new("part", text)),
            None => {}
        }
        if extra.refs {
            builder.implicit_refs.push(ImplicitRefs {
                target: "User".to_owned(),
                labels: |_| vec!["c".to_owned()],
            });
        }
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

    /// Returns the errors of the program that validation reports, and
    /// whether a limit stopped it.
    fn reported(checked: &Checked) -> (Vec<String>, bool) {
        let limits = Limits {
            steps: 200_000,
            ..Limits::default()
        };
        let Err(errors) = checked.validate(&limits) else {
            return (Vec::new(), false);
        };
        let (limits, found): (Vec<_>, Vec<_>) = errors
            .iter()
            .partition(|e| LIMITS.contains(&e.diagnostic.code));
        let shown =
            |e: &crate::FileDiagnostic| format!("{} {}", e.diagnostic.code, e.diagnostic.message);
        (found.into_iter().map(shown).collect(), !limits.is_empty())
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 256,
            max_global_rejects: 4096,
            ..ProptestConfig::default()
        })]

        #[test]
        fn validation_accepts_what_an_evaluation_accepts(source in program(), extra in extra(), seeds in any::<[u64; 8]>()) {
            let root = app();
            let accepted = seeds.iter().any(|&seed| {
                checked(&host(&source, &extra, seed), &root)
                    .eval_with(&Limits::default(), &values(seed))
                    .is_ok()
            });
            prop_assume!(accepted);
            let host = host(&source, &extra, 0);
            let mut opaque = root.clone();
            opaque.opaque.extend(
                [("Root", "secret"), ("Safe", "secret"), ("Vault", "hidden"), ("Vault", "queue")]
                    .map(|(owner, field)| FieldName::new(owner, field)),
            );
            for program in [
                checked(&host, &root),
                against_interface(&host, &root, &source),
                against_interface(&host, &opaque, &source),
            ] {
                let (found, limited) = reported(&program);
                prop_assert_eq!(found, Vec::<String>::new());
                prop_assume!(!limited);
            }
        }
    }
}

/// Random maps with entries whose keys the application decides.
mod entries {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use proptest::prelude::*;
    use proptest::sample::select;

    use super::*;

    const PRELUDE: &str = r##"struct Leaf {
  need: Int where ..=60
  o: Int where ..=60 = 1
}
type Pick = nothing | one(n: Int where ..=60, m: Int = 1)
struct Entry {
  need: Int where ..=60
  v: Int where ..=60 = 0
  w: Int where ..=60 = self.v + 1
  l: List<Int> where ..=2 = []
  opt: Option<Leaf>
  pick: Pick = nothing block tagged
  inner: Map<Str where matches(r"[ab]"), Leaf> = {} block leaf
  check self.v != 7 : "seven"
}
struct Deep {
  n: Int = 1
  items: Map<Str where matches(r"[abc]"), Entry> = {} block item
}
struct Root {
  n: Int = 1
  items: Map<Str where matches(r"[abc]"), Entry> = {} block item
  nums: Map<Str, Int where ..=60> = {}
  some: Map<Str, Option<Int where ..=60>> = {}
  lists: Map<Str where matches(r"[abc]"), List<Int where ..=60> where ..=2> = {}
  deep: Deep = {}
  opts: Option<Map<Str, Entry>>
  total: Int = len(self.items)
  check len(self.nums) != 1 : "one"
}
fn leaf(n: Int) -> Leaf = Leaf { need = n }
fn make(n: Int) -> Entry = Entry { need = n }
fn table(n: Int) -> Map<Str, Entry> = { a = Entry { need = n } }
fn deep(n: Int) -> Deep = Deep { items = { a = Entry { need = n } } }
fn some(n: Int) -> Part<Entry> = part { need = default(n), l = [n] }
let low: Part<Entry> = part { v = default(2) }
"##;

    /// The strings that an unknown key may be: two that files name, of which
    /// `d` breaks the refinement of most maps, and one that no file names.
    const WORDS: [&str; 3] = ["a", "c", "d"];

    /// A key, which the application decides when it holds a call.
    fn key() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            4 => Just("a"),
            1 => Just("b"),
            3 => Just("\"#{app.word(0)}\""),
            1 => Just("\"#{app.word(1)}\""),
        ]
    }

    fn known_key() -> impl Strategy<Value = &'static str> {
        prop_oneof![6 => Just("a"), 2 => Just("b"), 1 => Just("d")]
    }

    /// An integer, which is seldom one that a refinement or a check refuses.
    fn int() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            12 => select(vec!["1", "2", "3"]),
            3 => select(vec!["70", "7", "1 / 0"]),
            2 => select(vec!["app.num(0)", "app.num(1)"]),
        ]
    }

    /// An integer that may read `self`.
    fn late() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            6 => int(),
            2 => Just("self.n"),
            1 => select(vec!["self.total", "len(self.items)", "len(self.deep.items)", "70 * self.n"]),
        ]
    }

    fn marker() -> impl Strategy<Value = &'static str> {
        prop_oneof![
            6 => Just(""),
            3 => Just("default"),
            2 => Just("force"),
            1 => Just("exact"),
        ]
    }

    /// A priority marker that `absent` may have.
    fn below_exact() -> impl Strategy<Value = &'static str> {
        select(vec!["", "", "default", "force"])
    }

    /// A value of an entry.
    fn entry(int: BoxedStrategy<&'static str>) -> BoxedStrategy<String> {
        prop_oneof![
            int.clone().prop_map(|v| format!("Entry {{ need = {v} }}")),
            (int.clone(), int.clone())
                .prop_map(|(a, b)| format!("Entry {{ need = {a}, v = {b} }}")),
            int.clone().prop_map(|v| format!("make({v})")),
            (key(), int).prop_map(|(k, v)| {
                format!("Entry {{ need = 1, inner = {{ {k} = leaf({v}) }} }}")
            }),
        ]
        .boxed()
    }

    /// Wraps statements into one that an evaluation may skip or repeat.
    fn around(statement: BoxedStrategy<String>) -> BoxedStrategy<String> {
        prop_oneof![
            (0..2, statement.clone()).prop_map(|(c, s)| format!("if app.flag({c}) {{\n{s}\n}}")),
            (0..2, statement.clone(), statement.clone())
                .prop_map(|(c, s, t)| format!("if app.flag({c}) {{\n{s}\n}} else {{\n{t}\n}}")),
            statement.prop_map(|s| format!("for each in app.words() {{\n{s}\n}}")),
        ]
        .boxed()
    }

    /// A statement in the body of an entry.
    fn field(depth: u32) -> BoxedStrategy<String> {
        let of = |name: &'static str| {
            (marker(), int()).prop_map(move |(p, v)| format!("{name} = {p}({v})"))
        };
        let leaf = prop_oneof![
            5 => of("need"),
            3 => of("v"),
            1 => of("w"),
            2 => (marker(), int(), int()).prop_map(|(p, a, b)| format!("l = {p}([{a}, {b}])")),
            1 => int().prop_map(|v| format!("l = remove({v})")),
            1 => Just("w = 1 / self.v".to_owned()),
            1 => int().prop_map(|v| format!("opt {{ need = {v} }}")),
            1 => int().prop_map(|v| format!("opt {{ o = {v} }}")),
            1 => marker().prop_map(|p| format!("opt = {p}(none)")),
            1 => (marker(), int()).prop_map(|(p, v)| format!("opt = {p}(leaf({v}))")),
            1 => int().prop_map(|v| {
                format!("opt = if app.flag(0) {{ leaf({v}) }} else {{ none }}")
            }),
            1 => int().prop_map(|v| format!("pick one {{ n = {v} }}")),
            1 => int().prop_map(|v| format!("pick one {{ m = {v} }}")),
            1 => (marker(), int()).prop_map(|(p, v)| format!("pick = {p}(one(n = {v}))")),
            1 => marker().prop_map(|p| format!("pick = {p}(nothing)")),
            2 => (key(), int()).prop_map(|(k, v)| format!("leaf {k} {{ need = {v} }}")),
            2 => (key(), int()).prop_map(|(k, v)| format!("leaf {k} {{ o = {v} }}")),
            1 => known_key().prop_map(|k| format!("inner.{k} = absent")),
            1 => (below_exact(), key()).prop_map(|(p, k)| format!("inner = {p}({{ {k} = absent }})")),
            1 => (marker(), key(), int())
                .prop_map(|(p, k, v)| format!("inner = {p}({{ {k} = leaf({v}) }})")),
            1 => int().prop_map(|v| format!("include some({v})")),
            1 => Just("include low".to_owned()),
            1 => Just("include if app.flag(1) { low } else { some(1) }".to_owned()),
        ];
        if depth == 0 {
            return leaf.boxed();
        }
        prop_oneof![5 => leaf, 1 => around(field(depth - 1))].boxed()
    }

    /// A statement about the map of entries at `path`, whose blocks are
    /// written with `block`.
    fn map(path: &'static str, block: Option<&'static str>) -> BoxedStrategy<String> {
        let body = || prop::collection::vec(field(1), 0..4).prop_map(|s| s.join("\n"));
        let whole = prop_oneof![
            4 => (marker(), key(), entry(int().boxed()))
                .prop_map(move |(p, k, e)| format!("{path} = {p}({{ {k} = {e} }})")),
            2 => (below_exact(), key())
                .prop_map(move |(p, k)| format!("{path} = {p}({{ {k} = absent }})")),
            2 => (known_key(), below_exact())
                .prop_map(move |(k, p)| format!("{path}.{k} = {p}(absent)")),
            3 => (known_key(), marker(), entry(late().boxed()))
                .prop_map(move |(k, p, e)| format!("{path}.{k} = {p}({e})")),
            2 => (known_key(), select(vec!["need", "v", "w"]), marker(), late())
                .prop_map(move |(k, f, p, v)| format!("{path}.{k}.{f} = {p}({v})")),
            1 => (marker(), late()).prop_map(move |(p, v)| format!("{path} = {p}(table({v}))")),
            1 => (marker(), int()).prop_map(move |(p, v)| {
                format!("{path} = {p}(if app.flag(1) {{ table({v}) }} else {{ {{}} }})")
            }),
        ];
        match block {
            Some(block) => prop_oneof![
                3 => (key(), body()).prop_map(move |(k, b)| format!("{block} {k} {{\n{b}\n}}")),
                1 => body().prop_map(move |b| {
                    format!("for each in app.words() {{\n{block} \"#{{each}}\" {{\n{b}\n}}\n}}")
                }),
                2 => whole,
            ]
            .boxed(),
            None => whole.boxed(),
        }
    }

    /// A statement about a map whose values are no structs.
    fn plain() -> BoxedStrategy<String> {
        let scalar = select(vec!["nums", "some"]);
        prop_oneof![
            (scalar.clone(), marker(), key(), int())
                .prop_map(|(m, p, k, v)| format!("{m} = {p}({{ {k} = {v} }})")),
            (scalar.clone(), known_key(), marker(), late())
                .prop_map(|(m, k, p, v)| format!("{m}.{k} = {p}({v})")),
            (scalar, known_key(), below_exact())
                .prop_map(|(m, k, p)| format!("{m}.{k} = {p}(absent)")),
            (known_key(), marker()).prop_map(|(k, p)| format!("some.{k} = {p}(none)")),
            (marker(), key(), int(), int())
                .prop_map(|(p, k, a, b)| format!("lists = {p}({{ {k} = [{a}, {b}] }})")),
            (known_key(), int()).prop_map(|(k, v)| format!("lists.{k} = remove({v})")),
        ]
        .boxed()
    }

    fn statement(depth: u32) -> BoxedStrategy<String> {
        let deep = prop_oneof![
            4 => map("items", Some("item")).prop_map(|s| format!("deep {{\n{s}\n}}")),
            1 => (marker(), late()).prop_map(|(p, v)| format!("deep = {p}(deep({v}))")),
            1 => (marker(), int()).prop_map(|(p, v)| {
                format!("deep = {p}(if app.flag(0) {{ deep({v}) }} else {{ Deep {{}} }})")
            }),
        ];
        let leaf = prop_oneof![
            8 => map("items", Some("item")),
            2 => plain(),
            2 => deep,
            1 => map("opts", None),
            1 => marker().prop_map(|p| format!("opts = {p}(none)")),
            1 => (marker(), int()).prop_map(|(p, v)| format!("n = {p}({v})")),
        ];
        if depth == 0 {
            return leaf.boxed();
        }
        let inner = || statement(depth - 1);
        prop_oneof![
            8 => leaf,
            1 => around(inner()),
            1 => inner().prop_map(|s| {
                format!("include (let p: Part<Root> = part {{\n{s}\n}} in p)")
            }),
        ]
        .boxed()
    }

    fn program() -> impl Strategy<Value = String> {
        prop::collection::vec(statement(2), 1..6)
            .prop_map(|statements| format!("import \"ns/app\" as app\n{}\n", statements.join("\n")))
    }

    /// The answers of the application, one digit for each question.
    struct Answers(Arc<AtomicU64>);

    impl Answers {
        fn digit(&self, place: i64, base: u64) -> u64 {
            let shift = u32::try_from(place).expect("a place is small") * 4;
            (self.0.load(Ordering::Relaxed) >> shift) % 16 % base
        }
    }

    /// Returns the checked program, and the answers that its application
    /// gives, which may change between two evaluations.
    fn application(source: &str) -> (Checked, Arc<AtomicU64>) {
        let answers = Arc::new(AtomicU64::new(0));
        let of = || Answers(answers.clone());
        let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", source));
        builder.prelude.push(Source::new("root.stav", PRELUDE));
        let (word, words, flag, num) = (of(), of(), of(), of());
        builder
            .module("ns/app")
            .function(
                "word",
                HostFn::new(move |n: i64| Ok(WORDS[word.digit(n, 3) as usize].to_owned())),
            )
            .function(
                "words",
                HostFn::new(move || {
                    let keys = (2..4).map(|n| WORDS[words.digit(n, 3) as usize].to_owned());
                    Ok(keys.take(words.digit(4, 3) as usize).collect::<Vec<_>>())
                }),
            )
            .function(
                "flag",
                HostFn::new(move |n: i64| Ok(flag.digit(5 + n, 2) == 1)),
            )
            .function(
                "num",
                HostFn::new(move |n: i64| Ok(num.digit(7 + n, 4) as i64)),
            );
        let host = builder.build().expect("the host is valid");
        (checked(&host, &app()), answers)
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

        #[test]
        fn an_error_beside_an_unknown_key_is_one_of_every_evaluation(
            source in program(),
            seeds in any::<[u64; 4]>(),
        ) {
            let (program, answers) = application(&source);
            let found = codes(program.validate(&Limits::default()));
            if found.is_empty() {
                return Ok(());
            }
            for seed in seeds {
                for words in 0..9 {
                    let drawn = (seed & !0xff) | ((words / 3) << 4) | (words % 3);
                    answers.store(drawn, Ordering::Relaxed);
                    let accepted = program.eval(&Limits::default()).is_ok();
                    prop_assert!(!accepted, "validation finds {:?}", found);
                }
            }
        }
    }
}
