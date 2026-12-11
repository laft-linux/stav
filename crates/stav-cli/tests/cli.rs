//! Runs the `stav` binary on fixture files in temporary directories and
//! compares its exit status and output with snapshots.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

mod support;

use support::{fixture, stav};

use insta::assert_snapshot;

/// A program with a sum type, blocks, a function and refinements that
/// every upstream satisfies.
const APP: &str = r#"type Level = debug | info | warn | error

struct Upstream {
  url:    Str where matches(r"https?://.*")
  weight: Int where 1..=100 = 10
}

struct Root {
  listen:    Str = "127.0.0.1:8080"
  log_level: Level = info
  upstreams: Map<Str, Upstream> = {} block upstream
}

fn local(port: Int where 1..=65535) -> Upstream =
  Upstream { url = "http://127.0.0.1:#{port}" }

log_level = warn

upstream primary { url = "https://a.example.org", weight = 90 }
upstream backup { url = "https://b.example.org" }

upstreams.dev = local(9000)
"#;

/// A program with two unknown names, each with a suggestion.
const UNKNOWN_NAMES: &str = "type Mode = strict | lenient
struct Root {
  mode:  Mode = strict
  count: Int = cont
}
let cuont = 1
mode = strcit
";

fn run(name: &str, files: &[(&str, &str)], args: &[&str]) -> String {
    stav(&fixture(name, files), args, "")
}

#[test]
fn fmt_rewrites_files_in_place() {
    let dir = fixture(
        "fmt_rewrites_files_in_place",
        &[
            ("a.stav", "struct Root { a: Int }\na=1\n"),
            ("lib/b.stav", "let x=[1,2]\n"),
            ("lib/notes.txt", "x=1\n"),
        ],
    );
    assert_snapshot!(stav(&dir, &["fmt", "."], ""), @r"
    status: 0
    --- stdout
    --- stderr
    ");
    assert_eq!(
        fs::read_to_string(dir.join("a.stav")).unwrap(),
        "struct Root { a: Int }\na = 1\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("lib/b.stav")).unwrap(),
        "let x = [1, 2]\n"
    );
    assert_eq!(
        fs::read_to_string(dir.join("lib/notes.txt")).unwrap(),
        "x=1\n"
    );
}

#[test]
fn fmt_check_lists_files_that_would_change() {
    let dir = fixture(
        "fmt_check_lists_files_that_would_change",
        &[("clean.stav", "a = 1\n"), ("messy.stav", "a=1\n")],
    );
    assert_snapshot!(stav(&dir, &["fmt", "--check", "clean.stav", "messy.stav"], ""), @r"
    status: 1
    --- stdout
    messy.stav
    --- stderr
    ");
    assert_eq!(fs::read_to_string(dir.join("messy.stav")).unwrap(), "a=1\n");
}

#[test]
fn fmt_check_passes_formatted_files() {
    let output = run(
        "fmt_check_passes_formatted_files",
        &[("clean.stav", "a = 1\n")],
        &["fmt", "--check", "clean.stav"],
    );
    assert_snapshot!(output, @r"
    status: 0
    --- stdout
    --- stderr
    ");
}

#[test]
fn fmt_formats_standard_input_to_standard_output() {
    let dir = fixture("fmt_formats_standard_input_to_standard_output", &[]);
    assert_snapshot!(stav(&dir, &["fmt", "-"], "a=1,b=2\n"), @r"
    status: 0
    --- stdout
    a = 1
    b = 2
    --- stderr
    ");
    assert_snapshot!(stav(&dir, &["fmt", "--check", "-"], "a=1\n"), @r"
    status: 1
    --- stdout
    <stdin>
    --- stderr
    ");
}

#[test]
fn fmt_reports_syntax_errors_and_keeps_the_file() {
    let dir = fixture(
        "fmt_reports_syntax_errors_and_keeps_the_file",
        &[("bad.stav", "a = (1\n")],
    );
    assert_snapshot!(stav(&dir, &["fmt", "bad.stav"], ""));
    assert_eq!(
        fs::read_to_string(dir.join("bad.stav")).unwrap(),
        "a = (1\n"
    );
}

#[test]
fn fmt_missing_file_is_an_io_error() {
    let output = run(
        "fmt_missing_file_is_an_io_error",
        &[],
        &["fmt", "nope.stav"],
    );
    assert_snapshot!(output, @r"
    status: 3
    --- stdout
    --- stderr
    error: cannot read `nope.stav`: no such file or directory
    ");
}

#[test]
fn check_accepts_a_valid_program_silently() {
    let output = run(
        "check_accepts_a_valid_program_silently",
        &[("app.stav", APP)],
        &["check", "app.stav"],
    );
    assert_snapshot!(output, @r"
    status: 0
    --- stdout
    --- stderr
    ");
}

#[test]
fn check_shows_snippets_and_help() {
    let output = run(
        "check_shows_snippets_and_help",
        &[("app.stav", UNKNOWN_NAMES)],
        &["check", "app.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn check_shows_notes() {
    let source = "struct Root { a: Int = fact(3) }
fn fact(n: Int) -> Int = if n == 0 { 1 } else { n * fact(n - 1) }
";
    let output = run(
        "check_shows_notes",
        &[("app.stav", source)],
        &["check", "app.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn check_writes_json_diagnostics_one_per_line() {
    let output = run(
        "check_writes_json_diagnostics_one_per_line",
        &[("app.stav", UNKNOWN_NAMES)],
        &["check", "--message-format", "json", "app.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn color_is_used_only_when_asked() {
    let files = [("app.stav", UNKNOWN_NAMES)];
    let always = run(
        "color_always",
        &files,
        &["check", "--color", "always", "app.stav"],
    );
    let never = run(
        "color_never",
        &files,
        &["check", "--color", "never", "app.stav"],
    );
    let auto = run("color_auto", &files, &["check", "app.stav"]);
    assert!(always.contains('\x1b'));
    assert!(!never.contains('\x1b'));
    assert!(!auto.contains('\x1b'), "standard error is not a terminal");
}

#[test]
fn check_without_root_struct_fails() {
    let output = run(
        "check_without_root_struct_fails",
        &[("app.stav", "struct Config { a: Int = 1 }\n")],
        &["check", "app.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn check_uses_the_named_root_struct() {
    let output = run(
        "check_uses_the_named_root_struct",
        &[("app.stav", "struct Config { a: Int = 1 }\n")],
        &["check", "--root", "Config", "app.stav"],
    );
    assert_snapshot!(output, @r"
    status: 0
    --- stdout
    --- stderr
    ");
}

#[test]
fn check_missing_entry_is_an_io_error() {
    let output = run(
        "check_missing_entry_is_an_io_error",
        &[],
        &["check", "app.stav"],
    );
    assert_snapshot!(output, @r"
    status: 3
    --- stdout
    --- stderr
    error: cannot read `app.stav`: no such file or directory
    ");
}

#[test]
fn usage_errors_exit_with_two() {
    let output = run("usage_errors_exit_with_two", &[], &["eval"]);
    assert!(output.starts_with("status: 2\n"), "{output}");
    let output = run(
        "usage_errors_exit_with_two",
        &[],
        &["eval", "-o", "xml", "a.stav"],
    );
    assert!(output.starts_with("status: 2\n"), "{output}");
}

#[test]
fn eval_prints_json_by_default() {
    let output = run(
        "eval_prints_json_by_default",
        &[("app.stav", APP)],
        &["eval", "app.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn eval_prints_toml_and_yaml() {
    let files = [("app.stav", APP)];
    let toml = run(
        "eval_prints_toml",
        &files,
        &["eval", "-o", "toml", "app.stav"],
    );
    let yaml = run(
        "eval_prints_yaml",
        &files,
        &["eval", "--output", "yaml", "app.stav"],
    );
    assert_snapshot!("eval_prints_toml", toml);
    assert_snapshot!("eval_prints_yaml", yaml);
}

#[test]
fn eval_prints_canonical_json() {
    let output = run(
        "eval_prints_canonical_json",
        &[("app.stav", "struct Root { b: Int = 2, a: Str = \"x\" }\n")],
        &["eval", "--canonical", "app.stav"],
    );
    assert_snapshot!(output, @r#"
    status: 0
    --- stdout
    {"a":"x","b":2}
    --- stderr
    "#);
}

#[test]
fn eval_prints_one_attribute() {
    let files = [("app.stav", APP)];
    let table = run(
        "eval_prints_one_attribute",
        &files,
        &["eval", "-o", "toml", "--path", "upstreams.dev", "app.stav"],
    );
    assert_snapshot!(table, @r#"
    status: 0
    --- stdout
    url = "http://127.0.0.1:9000"
    weight = 10
    --- stderr
    "#);
    let scalar = run(
        "eval_prints_one_attribute",
        &files,
        &["eval", "--path", "upstreams.\"primary\".weight", "app.stav"],
    );
    assert_snapshot!(scalar, @r"
    status: 0
    --- stdout
    90
    --- stderr
    ");
}

#[test]
fn eval_reports_attributes_that_cannot_be_printed() {
    let files = [("app.stav", APP)];
    let missing = run(
        "eval_reports_missing_attribute",
        &files,
        &["eval", "--path", "upstreams.nope", "app.stav"],
    );
    assert_snapshot!("eval_reports_missing_attribute", missing);
    let scalar = run(
        "eval_reports_scalar_as_toml",
        &files,
        &[
            "eval",
            "-o",
            "toml",
            "--path",
            "upstreams.dev.weight",
            "app.stav",
        ],
    );
    assert_snapshot!("eval_reports_scalar_as_toml", scalar);
}

#[test]
fn eval_reports_errors_and_prints_nothing() {
    let output = run(
        "eval_reports_errors_and_prints_nothing",
        &[(
            "app.stav",
            "struct Root { a: Int = 1 / zero }\nlet zero = 0\n",
        )],
        &["eval", "app.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn eval_stops_when_fuel_runs_out() {
    let output = run(
        "eval_stops_when_fuel_runs_out",
        &[("app.stav", APP)],
        &["eval", "--fuel", "10", "app.stav"],
    );
    assert!(
        output.starts_with("status: 1\n--- stdout\n--- stderr\nerror[E0611]"),
        "{output}"
    );
}

#[test]
fn eval_follows_imports_and_std_modules() {
    let files = [
        (
            "app/main.stav",
            "import \"./lib/net.stav\" as net\nimport \"std/level\" as level\n\
             struct Root { server: net.Server, level: level.Level = level.Level.info }\n\
             server = net.server(8080)\n",
        ),
        (
            "app/lib/net.stav",
            "struct Server { port: Int, host: Str = \"localhost\" }\n\
             fn server(port: Int) -> Server = Server { port = port }\n",
        ),
        ("std/level.stav", "type Level = debug | info\n"),
    ];
    let output = run(
        "eval_follows_imports_and_std_modules",
        &files,
        &["eval", "-o", "yaml", "--std", "std", "app/main.stav"],
    );
    assert_snapshot!(output, @r"
    status: 0
    --- stdout
    server:
      port: 8080
      host: localhost
    level: info
    --- stderr
    ");
}

#[test]
fn imports_cannot_leave_the_import_root() {
    let files = [
        (
            "app/main.stav",
            "import \"../secret.stav\" as s\nstruct Root { a: Int = 1 }\n",
        ),
        ("secret.stav", "let a = 1\n"),
    ];
    let output = run(
        "imports_cannot_leave_the_import_root",
        &files,
        &["check", "app/main.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn root_dir_widens_the_import_root() {
    let files = [
        (
            "app/main.stav",
            "import \"../lib.stav\" as lib\nstruct Root { a: Int = lib.a }\n",
        ),
        ("lib.stav", "let a = 1\n"),
    ];
    let output = run(
        "root_dir_widens_the_import_root",
        &files,
        &["eval", "--root-dir", ".", "app/main.stav"],
    );
    assert_snapshot!(output, @r#"
    status: 0
    --- stdout
    {
      "a": 1
    }
    --- stderr
    "#);
}

#[cfg(unix)]
#[test]
fn symbolic_links_cannot_leave_the_import_root() {
    let files = [
        (
            "app/main.stav",
            "import \"./lib.stav\" as lib\nstruct Root { a: Int = lib.a }\n",
        ),
        ("secret.stav", "let a = 1\n"),
    ];
    let dir = fixture("symbolic_links_cannot_leave_the_import_root", &files);
    std::os::unix::fs::symlink(dir.join("secret.stav"), dir.join("app/lib.stav")).unwrap();
    assert_snapshot!(stav(&dir, &["check", "app/main.stav"], ""));
}

#[test]
fn directories_are_not_source_files() {
    let files = [
        (
            "app/main.stav",
            "import \"./lib.stav\" as lib\nstruct Root { a: Int = 1 }\n",
        ),
        ("app/lib.stav/x", ""),
    ];
    let output = run(
        "directories_are_not_source_files",
        &files,
        &["check", "app/main.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn relative_root_dir_may_name_a_parent_directory() {
    let files = [
        (
            "app/main.stav",
            "import \"../lib.stav\" as lib\nstruct Root { a: Int = lib.a }\n",
        ),
        ("lib.stav", "let a = 1\n"),
    ];
    let dir = fixture("relative_root_dir_may_name_a_parent_directory", &files);
    let output = stav(
        &dir.join("app"),
        &["eval", "--root-dir", "..", "main.stav"],
        "",
    );
    assert_snapshot!(output, @r#"
    status: 0
    --- stdout
    {
      "a": 1
    }
    --- stderr
    "#);
}

#[test]
fn missing_root_dir_is_reported_as_the_root_dir() {
    let files = [("app.stav", "struct Root { a: Int = 1 }\n")];
    let missing = run(
        "missing_root_dir_is_reported_as_the_root_dir",
        &files,
        &["check", "--root-dir", "nope", "app.stav"],
    );
    assert_snapshot!(missing, @r"
    status: 3
    --- stdout
    --- stderr
    error: cannot read `nope`: no such file or directory
    ");
    let file = run(
        "root_dir_must_be_a_directory",
        &files,
        &["check", "--root-dir", "app.stav", "app.stav"],
    );
    assert_snapshot!(file, @r"
    status: 3
    --- stdout
    --- stderr
    error: `app.stav` is not a directory
    ");
}

#[test]
fn fmt_skips_hidden_entries_unless_named() {
    let dir = fixture(
        "fmt_skips_hidden_entries_unless_named",
        &[
            ("a.stav", "a=1\n"),
            (".hidden.stav", "a=1\n"),
            (".store/x.stav", "a=1\n"),
            ("lib/.cache/y.stav", "a=1\n"),
        ],
    );
    assert_snapshot!(stav(&dir, &["fmt", "--check", "."], ""), @r"
    status: 1
    --- stdout
    ./a.stav
    --- stderr
    ");
    assert_snapshot!(stav(&dir, &["fmt", "--check", ".hidden.stav", ".store"], ""), @r"
    status: 1
    --- stdout
    .hidden.stav
    .store/x.stav
    --- stderr
    ");
}

#[test]
fn eval_path_takes_keys_as_diagnostics_print_them() {
    let files = [(
        "app.stav",
        "struct Root { labels: Map<Str, Int> = {} }\n\
         labels.\"say \\\"hi\\\"\" = 1\n\
         labels.\"two\\nlines\" = 2\n",
    )];
    let quoted = run(
        "eval_path_takes_quoted_keys",
        &files,
        &["eval", "--path", r#"labels."say \"hi\"""#, "app.stav"],
    );
    assert_snapshot!(quoted, @r"
    status: 0
    --- stdout
    1
    --- stderr
    ");
    let newline = run(
        "eval_path_takes_escaped_newlines",
        &files,
        &["eval", "--path", r#"labels."two\nlines""#, "app.stav"],
    );
    assert_snapshot!(newline, @r"
    status: 0
    --- stdout
    2
    --- stderr
    ");
    let malformed = run(
        "eval_path_rejects_malformed_paths",
        &files,
        &["eval", "--path", r#"labels."two\qlines""#, "app.stav"],
    );
    assert!(malformed.starts_with("status: 2\n"), "{malformed}");
    assert!(malformed.contains(r"unknown escape `\q`"), "{malformed}");
}

#[test]
fn fmt_refuses_files_larger_than_the_checker_accepts() {
    let big = "\n".repeat(stav::MAX_SOURCE_LEN + 1);
    let dir = fixture(
        "fmt_refuses_files_larger_than_the_checker_accepts",
        &[("big.stav", &big)],
    );
    assert_snapshot!(stav(&dir, &["fmt", "big.stav"], ""), @r"
    status: 3
    --- stdout
    --- stderr
    error: cannot read `big.stav`: it is larger than 4 MiB
    ");
    assert_eq!(fs::read_to_string(dir.join("big.stav")).unwrap(), big);
}

/// A program that evaluates but has a warning: the binding `warn` hides
/// the variant of the same name.
const SHADOWED_VARIANT: &str = "type Level = debug | info | warn | error
struct Root { log_level: Level = info }
let warn: Level = error
log_level = warn
";

#[test]
fn warnings_are_reported_and_do_not_fail() {
    let files = [("app.stav", SHADOWED_VARIANT)];
    let human = run(
        "warnings_are_reported_in_human_form",
        &files,
        &["eval", "app.stav"],
    );
    assert_snapshot!(human);
    let json = run(
        "warnings_are_reported_in_json_form",
        &files,
        &["check", "--message-format", "json", "app.stav"],
    );
    assert!(json.starts_with("status: 0\n"), "{json}");
    assert!(json.contains(r#""severity":"warning""#), "{json}");
}

/// A program whose value holds paths.
const PATHS: &str = "struct Root { p: Path = ./files/x.conf, r: Path = ./ }\n";

#[test]
fn paths_render_the_same_from_every_working_directory() {
    let dir = fixture(
        "paths_render_the_same_from_every_working_directory",
        &[("dir/app.stav", PATHS)],
    );
    let absolute = dir.join("dir/app.stav");
    let absolute = absolute.to_str().expect("the fixture path is UTF-8");
    let from_parent = stav(&dir, &["eval", "dir/app.stav", "-o", "json"], "");
    let from_dir = stav(&dir.join("dir"), &["eval", "app.stav", "-o", "json"], "");
    let from_root = stav(Path::new("/"), &["eval", absolute, "-o", "json"], "");
    assert_eq!(from_parent, from_dir);
    assert_eq!(from_parent, from_root);
    assert_snapshot!(from_parent, @r#"
    status: 0
    --- stdout
    {
      "p": "./files/x.conf",
      "r": "."
    }
    --- stderr
    "#);
}

/// Evaluation reads no clock, so the time is varied only through `TZ`,
/// the one part of the environment a clock reading would depend on.
#[test]
fn evaluation_ignores_the_environment_and_the_working_directory() {
    let dir = fixture(
        "evaluation_ignores_the_environment_and_the_working_directory",
        &[("dir/app.stav", PATHS)],
    );
    let absolute = dir.join("dir/app.stav");
    let absolute = absolute.to_str().expect("the fixture path is UTF-8");
    let run = |cwd: &Path, entry: &str, env: &[(&str, &str)]| {
        let output = Command::new(env!("CARGO_BIN_EXE_stav"))
            .args(["eval", "--canonical", entry])
            .current_dir(cwd)
            .envs(env.iter().copied())
            .output()
            .expect("the stav binary runs");
        assert!(output.status.success());
        output.stdout
    };
    let first = run(&dir, "dir/app.stav", &[]);
    assert_eq!(
        first,
        run(&dir.join("dir"), "app.stav", &[("HOME", "/nonexistent")])
    );
    assert_eq!(
        first,
        run(
            Path::new("/"),
            absolute,
            &[("TZ", "Pacific/Kiritimati"), ("LANG", "C")]
        )
    );
    assert_eq!(
        first,
        run(
            &dir,
            "./dir/app.stav",
            &[("STAV_UNRELATED", "1"), ("PWD", "/")]
        )
    );
}

#[test]
fn explain_prints_the_entry_of_a_code() {
    let dir = fixture("explain_prints_the_entry_of_a_code", &[]);
    let output = stav(&dir, &["explain", "E0501"], "");
    assert!(output.starts_with("status: 0\n--- stdout\nTwo or more contributions"));
    assert!(output.contains("```stav\n"));
    assert!(output.contains("error[E0501]: conflicting values for `port`"));
    assert!(output.ends_with("--- stderr\n"));
}

#[test]
fn explain_refuses_an_unknown_code() {
    let dir = fixture("explain_refuses_an_unknown_code", &[]);
    assert_snapshot!(stav(&dir, &["explain", "E9999"], ""), @"
    status: 2
    --- stdout
    --- stderr
    error: `E9999` is not a Stav diagnostic code
    ");
}

/// A program whose attributes receive contributions of several
/// priorities, some through a part file.
const WHY: &[(&str, &str)] = &[
    (
        "app.stav",
        r#"struct Root {
  port: Int = 80
  tags: List<Str> = []
  hidden token: Str = "none"
}

include "./extra.stav"

port = force(443)
tags = ["a"]
"#,
    ),
    ("extra.stav", "port = default(8080)\ntags = [\"b\"]\n"),
];

#[test]
fn why_lists_every_contribution_with_its_priority() {
    assert_snapshot!(run(
        "why_lists_every_contribution",
        WHY,
        &["why", "app.stav", "port"],
    ), @r#"
    status: 0
    --- stdout
    port = 443
    note: force, takes part in the value
      ┌─ app.stav:9:14
      │
    9 │ port = force(443)
      │              ^^^

    note: default, lost
      ┌─ extra.stav:1:16
      │
    1 │ port = default(8080)
      │                ^^^^
      │
      ┌─ app.stav:7:1
      │
    7 │ include "./extra.stav"
      │ ---------------------- included here

    note: declared default, lost
      ┌─ app.stav:2:15
      │
    2 │   port: Int = 80
      │               ^^

    --- stderr
"#);
    assert_snapshot!(run(
        "why_lists_every_contribution",
        WHY,
        &["why", "app.stav", "tags"],
    ), @r#"
    status: 0
    --- stdout
    tags = ["b","a"]
    note: plain, takes part in the value
      ┌─ extra.stav:2:8
      │
    2 │ tags = ["b"]
      │        ^^^^^
      │
      ┌─ app.stav:7:1
      │
    7 │ include "./extra.stav"
      │ ---------------------- included here

    note: plain, takes part in the value
       ┌─ app.stav:10:8
       │
    10 │ tags = ["a"]
       │        ^^^^^

    note: declared default, lost
      ┌─ app.stav:3:21
      │
    3 │   tags: List<Str> = []
      │                     ^^

    --- stderr
"#);
}

#[test]
fn why_lists_the_includes_of_a_part_inside_a_list() {
    assert_snapshot!(run(
        "why_lists_a_part_inside_a_list",
        WHY,
        &["why", "app.stav", "tags.0"],
    ), @r#"
    status: 0
    --- stdout
    tags.0 = "b"
    note: plain, takes part in the value
      ┌─ extra.stav:2:9
      │
    2 │ tags = ["b"]
      │         ^^^
      │
      ┌─ app.stav:7:1
      │
    7 │ include "./extra.stav"
      │ ---------------------- included here

    --- stderr
    "#);
}

#[test]
fn why_reports_a_path_that_names_nothing() {
    assert_snapshot!(run(
        "why_reports_a_path_that_names_nothing",
        WHY,
        &["why", "app.stav", "port.nope"],
    ), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0805]: there is no attribute `port.nope`

"#);
}

#[test]
fn why_lists_a_hidden_field_without_its_value() {
    assert_snapshot!(run(
        "why_lists_a_hidden_field",
        WHY,
        &["why", "app.stav", "token"],
    ), @r#"
    status: 0
    --- stdout
    note: declared default, takes part in the value
      ┌─ app.stav:4:23
      │
    4 │   hidden token: Str = "none"
      │                       ^^^^^^

    --- stderr
"#);
}

#[test]
fn why_reports_errors_and_prints_nothing() {
    let output = run(
        "why_reports_errors",
        &[("app.stav", "struct Root { a: Int = 1 }\na = \"x\"\n")],
        &["why", "app.stav", "a"],
    );
    assert!(output.starts_with("status: 1\n--- stdout\n"));
    assert!(output.contains("error["));
}

/// A library root with a function that takes a struct and a string, and one
/// that returns a sum without payload.
const LIBRARY: &str = r##"type Level = debug | info

struct Event {
  name:   Str
  weight: Int
}

fn describe(event: Event, suffix: Str) -> Str = "#{event.name}#{suffix}"
fn level() -> Level = info
fn weigh(event: Event) -> Int = event.weight
"##;

#[test]
fn call_prints_a_function_result() {
    let files = [
        ("lib.stav", LIBRARY),
        ("args.json", r#"[{"name": "toc", "weight": 3}, "!"]"#),
    ];
    let output = run(
        "call_prints_a_function_result",
        &files,
        &["call", "lib.stav", "describe", "--args", "args.json"],
    );
    assert_snapshot!("call_prints_a_function_result", output);
}

#[test]
fn call_prints_a_sum_result() {
    let dir = fixture("call_prints_a_sum_result", &[("lib.stav", LIBRARY)]);
    assert_snapshot!(stav(&dir, &["call", "lib.stav", "level"], ""), @r#"
    status: 0
    --- stdout
    "info"
    --- stderr
    "#);
}

#[test]
fn call_reads_arguments_from_standard_input() {
    let dir = fixture(
        "call_reads_arguments_from_standard_input",
        &[("lib.stav", LIBRARY)],
    );
    assert_snapshot!(
        stav(
            &dir,
            &["call", "lib.stav", "weigh", "--args", "-"],
            r#"[{"name": "toc", "weight": 3}]"#,
        ),
        @r"
    status: 0
    --- stdout
    3
    --- stderr
    "
    );
}

#[test]
fn call_reports_an_argument_that_does_not_fit() {
    let files = [
        ("lib.stav", LIBRARY),
        ("bad.json", r#"[{"name": "toc", "weight": "x"}]"#),
    ];
    let output = run(
        "call_reports_an_argument_that_does_not_fit",
        &files,
        &["call", "lib.stav", "weigh", "--args", "bad.json"],
    );
    assert_snapshot!("call_reports_an_argument_that_does_not_fit", output);
}

#[test]
fn call_reports_a_function_that_does_not_exist() {
    let dir = fixture(
        "call_reports_a_function_that_does_not_exist",
        &[("lib.stav", LIBRARY)],
    );
    assert_snapshot!(stav(&dir, &["call", "lib.stav", "nope"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error: there is no function `nope`
    ");
}

#[test]
fn call_reports_arguments_that_are_not_an_array() {
    let files = [("lib.stav", LIBRARY), ("args.json", r#"{"name": "toc"}"#)];
    let output = run(
        "call_reports_arguments_that_are_not_an_array",
        &files,
        &["call", "lib.stav", "describe", "--args", "args.json"],
    );
    assert_snapshot!("call_reports_arguments_that_are_not_an_array", output);
}

#[test]
fn call_reports_a_wrong_number_of_arguments() {
    let files = [
        ("lib.stav", LIBRARY),
        ("args.json", r#"[{"name": "toc", "weight": 3}]"#),
    ];
    let output = run(
        "call_reports_a_wrong_number_of_arguments",
        &files,
        &["call", "lib.stav", "describe", "--args", "args.json"],
    );
    assert_snapshot!("call_reports_a_wrong_number_of_arguments", output);
}

#[test]
fn call_reports_an_integer_beyond_int() {
    let files = [
        ("lib.stav", "fn echo(x: Data) -> Data = x\n"),
        ("args.json", "[{\"n\": 9223372036854775808}]"),
    ];
    let output = run(
        "call_reports_an_integer_beyond_int",
        &files,
        &["call", "lib.stav", "echo", "--args", "args.json"],
    );
    assert_snapshot!("call_reports_an_integer_beyond_int", output);
}

#[test]
fn call_refuses_a_function_result_that_holds_a_function() {
    let files = [(
        "lib.stav",
        "fn handlers() -> List<Fn(Int) -> Int> = [fn(x: Int) = x]\n",
    )];
    let output = run(
        "call_refuses_a_function_result_that_holds_a_function",
        &files,
        &["call", "lib.stav", "handlers"],
    );
    assert_snapshot!(
        "call_refuses_a_function_result_that_holds_a_function",
        output
    );
}

#[test]
fn call_reports_a_missing_arguments_file() {
    let files = [("lib.stav", LIBRARY)];
    let output = run(
        "call_reports_a_missing_arguments_file",
        &files,
        &["call", "lib.stav", "describe", "--args", "nope.json"],
    );
    assert_snapshot!("call_reports_a_missing_arguments_file", output);
}

#[test]
fn call_reports_arguments_that_are_not_json() {
    let files = [("lib.stav", LIBRARY), ("args.json", "[{\"name\": \"toc\"")];
    let output = run(
        "call_reports_arguments_that_are_not_json",
        &files,
        &["call", "lib.stav", "describe", "--args", "args.json"],
    );
    assert_snapshot!("call_reports_arguments_that_are_not_json", output);
}

#[test]
fn call_reports_a_failing_top_level_binding() {
    let files = [("lib.stav", "let bad = 1 / 0\n\nfn one() -> Int = 1\n")];
    let output = run(
        "call_reports_a_failing_top_level_binding",
        &files,
        &["call", "lib.stav", "one"],
    );
    assert_snapshot!("call_reports_a_failing_top_level_binding", output);
}

#[test]
fn call_reports_a_result_that_toml_cannot_express() {
    let files = [("lib.stav", "fn one() -> Int = 1\n")];
    let output = run(
        "call_reports_a_result_that_toml_cannot_express",
        &files,
        &["call", "-o", "toml", "lib.stav", "one"],
    );
    assert_snapshot!("call_reports_a_result_that_toml_cannot_express", output);
}

const RECURSIVE: &str = "fn fact(n: Int) -> Int = if n <= 1 { 1 } else { n * fact(n - 1) }\n";

#[test]
fn profile_script_allows_recursion() {
    let files = [("rules.stav", RECURSIVE), ("args.json", "[5]")];
    let output = run(
        "profile_script_allows_recursion",
        &files,
        &[
            "call",
            "--profile",
            "script",
            "rules.stav",
            "fact",
            "--args",
            "args.json",
        ],
    );
    assert_snapshot!("profile_script_allows_recursion", output);
    let files = [("rules.stav", RECURSIVE), ("args.json", "[5]")];
    let output = run(
        "profile_config_refuses_recursion",
        &files,
        &["call", "rules.stav", "fact", "--args", "args.json"],
    );
    assert_snapshot!("profile_config_refuses_recursion", output);
}

const RECURSIVE_ROOT: &str = "struct Root { n: Int = fact(4) }

fn fact(n: Int) -> Int = if n <= 1 { 1 } else { n * fact(n - 1) }
";

#[test]
fn profile_script_applies_to_check_and_eval() {
    let files = [("app.stav", RECURSIVE_ROOT)];
    let checked = run(
        "profile_script_check",
        &files,
        &["check", "--profile", "script", "app.stav"],
    );
    assert_snapshot!("profile_script_check", checked);
    let evaluated = run(
        "profile_script_eval",
        &files,
        &["eval", "--profile", "script", "app.stav"],
    );
    assert_snapshot!("profile_script_eval", evaluated);
}

const MANIFEST: &str = "name = \"app\"\nversion = \"1.0.0\"\n";

#[test]
fn fetch_writes_the_lock() {
    let dir = fixture("fetch_writes_the_lock", &[("stav.pkg", MANIFEST)]);
    let output = stav(&dir, &["fetch"], "");
    let lock = fs::read_to_string(dir.join("stav.lock")).expect("the lock is written");
    assert_snapshot!(
        "fetch_writes_the_lock",
        format!("{output}--- stav.lock\n{lock}")
    );
}

#[test]
fn fetch_refuses_another_lock_format() {
    let dir = fixture(
        "fetch_refuses_another_lock_format",
        &[
            ("stav.pkg", MANIFEST),
            ("stav.lock", "{\"format\": 2, \"packages\": {}}"),
        ],
    );
    assert_snapshot!(
        "fetch_refuses_another_lock_format",
        stav(&dir, &["fetch"], "")
    );
    assert_snapshot!(
        "fetch_refuses_another_lock_format_json",
        stav(&dir, &["fetch", "--message-format", "json"], "")
    );
}

const A_MANIFEST: &str = "name = \"a\"\nversion = \"1.0.0\"\n";
const A_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// The lock of the package `a` at `url`.
fn a_lock(url: &str) -> String {
    format!(
        "{{\"format\": 1, \"packages\": {{\"a\": {{\"hash\": \"b3:{A_HASH}\", \"url\": \"{url}\", \"version\": \"1.0.0\"}}}}}}\n"
    )
}

/// A project that depends on the package `a`, with `a` in the cache unless
/// `cached` is false.
fn package_project(name: &str, cached: bool, lock: &str) -> PathBuf {
    let tree = format!("cache/stav/pkgs/b3-{A_HASH}");
    let mut files = vec![
        (
            "stav.pkg".to_owned(),
            "name = \"app\"\nversion = \"1.0.0\"\n\ndeps.a.url = \"https://example.com/a.tar.gz\"\n".to_owned(),
        ),
        ("stav.lock".to_owned(), lock.to_owned()),
        (
            "main.stav".to_owned(),
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.twice(2) }\n".to_owned(),
        ),
    ];
    if cached {
        files.push((format!("{tree}/stav.pkg"), A_MANIFEST.to_owned()));
        files.push((
            format!("{tree}/lib.stav"),
            "fn twice(n: Int) -> Int = n * 2\n".to_owned(),
        ));
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    fixture(name, &files)
}

#[test]
fn check_imports_a_locked_package() {
    let dir = package_project(
        "check_imports_a_locked_package",
        true,
        &a_lock("https://example.com/a.tar.gz"),
    );
    assert_snapshot!(stav(&dir, &["check", "main.stav"], ""));
    assert_snapshot!(
        "check_imports_a_locked_package_eval",
        stav(&dir, &["eval", "main.stav"], "")
    );
}

#[test]
fn check_reports_a_package_missing_from_the_cache() {
    let dir = package_project(
        "check_reports_a_package_missing_from_the_cache",
        false,
        &a_lock("https://example.com/a.tar.gz"),
    );
    let output =
        stav(&dir, &["check", "main.stav"], "").replace(&dir.display().to_string(), "<dir>");
    assert_snapshot!(output);
}

#[test]
fn check_reports_a_lock_that_does_not_match_the_manifest() {
    let dir = package_project(
        "check_reports_a_lock_that_does_not_match_the_manifest",
        true,
        &a_lock("https://example.com/old.tar.gz"),
    );
    assert_snapshot!(stav(&dir, &["check", "main.stav"], ""));
}

/// The types of a request and its answer, and an exchange: a
/// program that creates a gist, then posts its link as an issue comment.
const SHARE: &str = r##"struct Request {
  id:              Str
  method:          Str = "GET"
  url:             Str
  headers:         Map<Str, Str> = {}
  body:            Str = ""
  idempotency_key: Option<Str>
}

type Response =
  | ok(id: Str, status: Int, headers: Map<Str, Str>, body: Str)
  | failed(id: Str, error: Str)
  | unknown(id: Str, error: Str)

type Reply<S, T> =
  | done(result: T)
  | fetch(requests: List<Request>, state: S, next: FnName<Fn(S, List<Response>) -> Reply<S, T>>)

type Share = creating(path: Str) | commenting(url: Str)

struct Gist { html_url: Str }

fn gist_url(body: Str) -> Str =
  let gist: Result<Gist, Str> = parseJson(body)
  in match gist {
    ok(value = g) => g.html_url
    err(..)       => ""
  }

fn share(path: Str, text: Str) -> Reply<Share, List<Str>> =
  Reply.fetch(
    requests = [
      Request {
        id     = "gist",
        method = "POST",
        url    = "https://api.github.com/gists",
        body   = toJson({ files = { "#{path}" = { content = text } } }),
      },
    ],
    state = creating(path),
    next = created,
  )

fn created(s: Share, rs: List<Response>) -> Reply<Share, List<Str>> = match rs[0] {
  ok(status = 201, body, ..) => comment(gist_url(body))
  unknown(error, ..) => Reply.done(["the gist may exist (#{error}); check before retrying"])
  r => Reply.done(["not shared: #{describe(r)}"])
}

fn comment(url: Str) -> Reply<Share, List<Str>> =
  Reply.fetch(
    requests = [
      Request {
        id              = "comment",
        method          = "POST",
        idempotency_key = "share-#{url}",
        url             = "https://api.github.com/repos/laft-linux/laft/issues/42/comments",
        body            = toJson({ body = "Shared: #{url}" }),
      },
    ],
    state = commenting(url),
    next = commented,
  )

fn commented(s: Share, rs: List<Response>) -> Reply<Share, List<Str>> = match s {
  commenting(url) => match rs[0] {
    ok(status = 201, ..) => Reply.done(["shared #{url}"])
    r                    => Reply.done(["the comment failed: #{describe(r)}"])
  }
  creating(..)    => Reply.done(["the exchange lost its place"])
}

fn describe(r: Response) -> Str = match r {
  ok(status, ..)     => "the server answered #{status}"
  failed(error, ..)  => error
  unknown(error, ..) => error
}
"##;

/// The two rounds a successful `share` exchange takes.
const SHARE_ROUNDS: &str = r#"[
  [
    {
      "ok": {
        "id": "gist",
        "status": 201,
        "headers": {},
        "body": "{\"html_url\": \"https://gist.example/abc\"}"
      }
    }
  ],
  [
    {
      "ok": {
        "id": "comment",
        "status": 201,
        "headers": {},
        "body": "{}"
      }
    }
  ]
]
"#;

/// The arguments of `share`.
const SHARE_ARGS: &str = r#"["notes.md", "the text"]"#;

/// A directory holding the `share` program, its arguments and `rounds`,
/// the fixture it is driven with.
fn share(name: &str, rounds: &str) -> PathBuf {
    fixture(
        name,
        &[
            ("lib.stav", SHARE),
            ("args.json", SHARE_ARGS),
            ("rounds.json", rounds),
        ],
    )
}

#[test]
fn call_drives_a_fixture_through_a_fetch_reply() {
    let dir = share("call_drives_a_fixture_through_a_fetch_reply", SHARE_ROUNDS);
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 0
    --- stdout
    [
      "shared https://gist.example/abc"
    ]
    --- stderr
    "#
    );
}

#[test]
fn call_without_a_fixture_prints_the_reply() {
    let dir = share("call_without_a_fixture_prints_the_reply", SHARE_ROUNDS);
    assert_snapshot!(
        stav(&dir, &["call", "lib.stav", "share", "--args", "args.json"], ""),
        @r#"
    status: 0
    --- stdout
    {
      "fetch": {
        "requests": [
          {
            "id": "gist",
            "method": "POST",
            "url": "https://api.github.com/gists",
            "headers": {},
            "body": "{\"files\":{\"notes.md\":{\"content\":\"the text\"}}}",
            "idempotency_key": null
          }
        ],
        "state": {
          "creating": {
            "path": "notes.md"
          }
        },
        "next": "created"
      }
    }
    --- stderr
    "#
    );
}

#[test]
fn call_reports_a_fixture_round_with_another_id() {
    let rounds = SHARE_ROUNDS.replace("\"comment\"", "\"reply\"");
    let dir = share("call_reports_a_fixture_round_with_another_id", &rounds);
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: response `reply` of round 2, and request `comment` of the program
    "#
    );
}

#[test]
fn call_reports_a_fixture_with_no_round_left() {
    let dir = share(
        "call_reports_a_fixture_with_no_round_left",
        "[[{\"ok\": {\"id\": \"gist\", \"status\": 201, \"headers\": {}, \"body\": \"{}\"}}]]",
    );
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: the fixture has 1 round, and the program asked for round 2
    "#
    );
}

#[test]
fn call_reports_a_fixture_with_a_round_left_over() {
    let rounds = SHARE_ROUNDS.replace("]\n]", "],\n  []\n]");
    let dir = share("call_reports_a_fixture_with_a_round_left_over", &rounds);
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: the fixture has 1 round left, and the program is done
    "#
    );
}

#[test]
fn call_reports_a_fixture_round_of_the_wrong_length() {
    let dir = share("call_reports_a_fixture_round_of_the_wrong_length", "[[]]");
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: round 1 of the fixture has 0 responses, and the program asked for 1 request
    "#
    );
}

#[test]
fn call_reports_a_fixture_for_a_function_that_does_not_fetch() {
    let dir = fixture(
        "call_reports_a_fixture_for_a_function_that_does_not_fetch",
        &[("lib.stav", LIBRARY), ("rounds.json", "[]")],
    );
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "level",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 1
    --- stdout
    --- stderr
    error: the function returned `info`, which is not a `Reply` to drive with a fixture
    "#
    );
}

#[test]
fn call_reports_a_continuation_that_names_no_function() {
    let program = SHARE.replace("next = created", "next = missing");
    let dir = fixture(
        "call_reports_a_continuation_that_names_no_function",
        &[
            ("lib.stav", &program),
            ("args.json", SHARE_ARGS),
            ("rounds.json", SHARE_ROUNDS),
        ],
    );
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0445]: `missing` names no top-level function of type `Fn(Share, List<Response>) -> Reply<Share, List<Str>>`
       ┌─ lib.stav:41:12
       │
    41 │     next = missing,
       │            ^^^^^^^
    "#
    );
}

#[test]
fn call_reports_a_fixture_that_is_not_an_array() {
    let dir = share("call_reports_a_fixture_that_is_not_an_array", "{}");
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: cannot read the fixture from `rounds.json`: it is not a JSON array
    "#
    );
}

#[test]
fn call_reports_a_fixture_round_that_is_not_an_array() {
    let dir = share("call_reports_a_fixture_round_that_is_not_an_array", "[1]");
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: cannot read the fixture from `rounds.json`: round 1 is not a JSON array
    "#
    );
}

#[test]
fn call_reports_a_fixture_response_that_is_not_a_variant() {
    let dir = share(
        "call_reports_a_fixture_response_that_is_not_a_variant",
        "[[\"x\"]]",
    );
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: cannot read the fixture from `rounds.json`: response 1 of round 1 cannot be read: it is not an object with one entry, the variant name and its fields
    "#
    );
}

#[test]
fn call_reports_a_fixture_response_whose_fields_are_not_an_object() {
    let dir = share(
        "call_reports_a_fixture_response_whose_fields_are_not_an_object",
        "[[{\"ok\": 1}]]",
    );
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: cannot read the fixture from `rounds.json`: response 1 of round 1 cannot be read: the fields of `ok` are not an object
    "#
    );
}

#[test]
fn call_reports_a_fixture_response_with_two_variants() {
    let dir = share(
        "call_reports_a_fixture_response_with_two_variants",
        "[[{\"ok\": {}, \"failed\": {}}]]",
    );
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: cannot read the fixture from `rounds.json`: response 1 of round 1 cannot be read: it holds more than one variant
    "#
    );
}

#[test]
fn call_reports_a_fixture_with_an_integer_beyond_int() {
    let dir = share(
        "call_reports_a_fixture_with_an_integer_beyond_int",
        "[[{\"ok\": {\"id\": \"gist\", \"status\": 9223372036854775808}}]]",
    );
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: cannot read the fixture from `rounds.json`: response 1 of round 1 cannot be read: the integer `9223372036854775808` is beyond the range of `Int`
    "#
    );
}

#[test]
fn call_reports_a_round_with_one_id_twice() {
    let program = r##"struct Request { id: Str, url: Str }
type Reply<S, T> =
  | done(result: T)
  | fetch(requests: List<Request>, state: S, next: FnName<Fn(S, List<Int>) -> Reply<S, T>>)
type State = | waiting
fn start() -> Reply<State, List<Int>> =
  Reply.fetch(
    requests = [
      Request { id = "a", url = "https://example.org/1" },
      Request { id = "a", url = "https://example.org/2" },
    ],
    state = waiting,
    next = step,
  )
fn step(s: State, rs: List<Int>) -> Reply<State, List<Int>> = done([])
"##;
    let dir = fixture(
        "call_reports_a_round_with_one_id_twice",
        &[("lib.stav", program), ("rounds.json", "[]")],
    );
    assert_snapshot!(
        stav(&dir, &["call", "lib.stav", "start", "--fixture", "rounds.json"], ""),
        @r#"
    status: 1
    --- stdout
    --- stderr
    error: `a` names two requests of one round
    "#
    );
}

#[test]
fn call_reports_a_reply_without_a_result() {
    let dir = fixture(
        "call_reports_a_reply_without_a_result",
        &[
            (
                "lib.stav",
                "type Reply<S, T> = | done(x: T) | fetch(state: S, next: FnName<Fn(S, List<Int>) -> Reply<S, T>>)\nfn start() -> Reply<Int, Int> = done(1)\n",
            ),
            ("rounds.json", "[]"),
        ],
    );
    assert_snapshot!(
        stav(&dir, &["call", "lib.stav", "start", "--fixture", "rounds.json"], ""),
        @r#"
    status: 1
    --- stdout
    --- stderr
    error: `done` of the reply has no `result`
    "#
    );
}

#[test]
fn call_reports_a_fixture_that_is_not_json() {
    let dir = share("call_reports_a_fixture_that_is_not_json", "not json");
    assert_snapshot!(
        stav(
            &dir,
            &[
                "call",
                "lib.stav",
                "share",
                "--args",
                "args.json",
                "--fixture",
                "rounds.json",
            ],
            "",
        ),
        @r#"
    status: 3
    --- stdout
    --- stderr
    error: cannot read the fixture from `rounds.json`: it is not JSON: expected ident at line 1 column 2
    "#
    );
}

#[test]
fn call_prints_the_bytes_that_eval_canonical_prints() {
    let dir = fixture(
        "call_prints_the_bytes_that_eval_canonical_prints",
        &[("app.stav", CANONICAL)],
    );
    let eval = stav(&dir, &["eval", "--canonical", "app.stav"], "");
    let call = stav(&dir, &["call", "app.stav", "json"], "");
    let line = eval
        .strip_prefix("status: 0\n--- stdout\n")
        .and_then(|rest| rest.split("\n--- stderr\n").next())
        .expect("the evaluation succeeds");
    assert_eq!(
        call,
        format!(
            "status: 0\n--- stdout\n{}\n--- stderr\n",
            serde_json::to_string(line).expect("the line is a JSON string")
        )
    );
}

/// A program whose root value has every shape a value can take, and a
/// function that renders it as `toJson` does.
const CANONICAL: &str = r##"type Shape = | circle(r: Int) | point

struct Root {
  a: Int            = 1
  b: Str            = "x\n"
  c: List<Float>    = [1.0, 1e300, -0.5]
  d: Option<Int>    = none
  e: Map<Str, Float> = { k = 1.5 }
  f: Shape          = circle(r = 2)
  g: Set<Str>       = ["b", "a"]
  h: Data           = { nested = [true, none] }
}

fn json() -> Str = toJson(Root {})
"##;

/// An interface of an editor named `editor`, with a root struct, a field
/// without a default and a host function.
const EDITOR: &str = "#! interface 1 stav 0.1.0
#! root Config

struct Config {
  tab_width: Int = 4
  name: Str
}

#! module editor/ui

## The width of a text in columns.
fn width(Str) -> Int
";

#[test]
fn check_uses_the_installed_interface_that_a_file_names() {
    let dir = fixture(
        "check_uses_the_installed_interface_that_a_file_names",
        &[
            ("data/stav/hosts/editor.stav", EDITOR),
            ("repo/.jj/repo", ""),
            (
                "repo/editor.stav",
                "#! host editor\nimport \"editor/ui\" as ui\ntab_width = ui.width(\"ab\")\n",
            ),
            ("repo/bad.stav", "#! host editor\ntab_width = \"wide\"\n"),
        ],
    );
    assert_snapshot!(stav(&dir, &["check", "repo/editor.stav"], ""), @r"
    status: 0
    --- stdout
    --- stderr
    ");
    assert_snapshot!(stav(&dir, &["--color", "never", "check", "repo/bad.stav"], ""), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0401]: expected `Int`, found `Str`
      ┌─ repo/bad.stav:2:13
      │
    2 │ tab_width = "wide"
      │             ^^^^^^

    "#);
}

#[test]
fn check_follows_a_stav_host_file_in_a_parent_directory() {
    let dir = fixture(
        "check_follows_a_stav_host_file_in_a_parent_directory",
        &[
            ("data/stav/hosts/editor.stav", EDITOR),
            ("repo/.jj/repo", ""),
            ("repo/stav.host", "host = \"editor\"\n"),
            ("repo/conf/editor.stav", "tab_width = 2\n"),
        ],
    );
    assert_snapshot!(stav(&dir, &["check", "repo/conf/editor.stav"], ""), @r"
    status: 0
    --- stdout
    --- stderr
    ");
}

#[test]
fn check_reports_an_interface_that_is_not_installed() {
    let dir = fixture(
        "check_reports_an_interface_that_is_not_installed",
        &[
            ("repo/.jj/repo", ""),
            ("repo/editor.stav", "#! host editor\ntab_width = 2\n"),
        ],
    );
    assert_snapshot!(stav(&dir, &["--color", "never", "check", "repo/editor.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0727]: no interface named `editor` is installed
      ┌─ repo/editor.stav:1:1
      │
    1 │ #! host editor
      │ ^^^^^^^^^^^^^^

    ");
}

#[test]
fn check_reports_a_misplaced_host_directive() {
    let dir = fixture(
        "check_reports_a_misplaced_host_directive",
        &[
            ("repo/.jj/repo", ""),
            ("repo/editor.stav", "tab_width = 2\n#! host editor\n"),
        ],
    );
    assert_snapshot!(stav(&dir, &["--color", "never", "check", "repo/editor.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0729]: `#! host` stands after the leading lines of the file
      ┌─ repo/editor.stav:2:1
      │
    2 │ #! host editor
      │ ^^^^^^^^^^^^^^
      │
      = help: move it to the top of the file, where only comments and blank lines may stand before it

    ");
}

#[test]
fn check_enforces_unique_attributes_that_an_interface_asks_for() {
    let dir = fixture(
        "check_enforces_unique_attributes_that_an_interface_asks_for",
        &[
            ("repo/.jj/repo", ""),
            (
                "repo/editor.stav",
                "#! host ./host.stav\ntab_width = 2\ntab_width = 2\n",
            ),
            (
                "repo/host.stav",
                "#! interface 1 stav 0.1.0\n#! root Config\n#! unique-attributes\nstruct Config { tab_width: Int = 4 }\n",
            ),
        ],
    );
    assert_snapshot!(stav(&dir, &["--color", "never", "check", "repo/editor.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0310]: `tab_width` is already set in this body
      ┌─ repo/editor.stav:3:1
      │
    2 │ tab_width = 2
      │ --------- first set here
    3 │ tab_width = 2
      │ ^^^^^^^^^
      │
      = help: set it once, or merge the two statements into one

    ");
}

#[test]
fn check_refuses_a_symbol_outside_a_complete_set_of_an_interface() {
    let dir = fixture(
        "check_refuses_a_symbol_outside_a_complete_set_of_an_interface",
        &[
            ("repo/.jj/repo", ""),
            (
                "repo/editor.stav",
                "#! host ./host.stav\ncategory = [Utility, Utilty]\n",
            ),
            (
                "repo/host.stav",
                "#! interface 1 stav 0.1.0\n#! root Config\n#! symbol Category category words strings complete\n#! values Category Utility Game\nstruct Config { category: Set<Category> = [] }\n",
            ),
        ],
    );
    assert_snapshot!(stav(&dir, &["--color", "never", "check", "repo/editor.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0450]: `Utilty` is not one of the values of `Category`
      ┌─ repo/editor.stav:2:22
      │
    2 │ category = [Utility, Utilty]
      │                      ^^^^^^
      │
      = help: did you mean `Utility`?

    ");
}

#[test]
fn check_reads_symbol_values_from_the_files_an_interface_names() {
    let dir = fixture(
        "check_reads_symbol_values_from_the_files_an_interface_names",
        &[
            ("repo/.jj/repo", ""),
            (
                "repo/conf.stav",
                "#! host ./interface/host.stav\nowners = [ada]\nneeds = [gh]\n",
            ),
            ("repo/people.stav", "person ada { }\n"),
            ("repo/packages/gh/package.stav", ""),
            (
                "repo/interface/host.stav",
                "#! interface 1 stav 0.1.0\n#! root Config\n#! symbol Person person words complete\n#! values-from Person labels ../people.stav person\n#! symbol Pkg pkg words complete\n#! values-from Pkg paths ../packages/*/package.stav\nstruct Config {\n  owners: Set<Person> = []\n  needs: Set<Pkg> = []\n}\n",
            ),
        ],
    );
    assert_snapshot!(stav(&dir, &["check", "repo/conf.stav"], ""), @r"
    status: 0
    --- stdout
    --- stderr
    ");
    std::fs::write(dir.join("repo/people.stav"), "person grace { }\n").expect("written");
    std::fs::remove_file(dir.join("repo/packages/gh/package.stav")).expect("removed");
    assert_snapshot!(stav(&dir, &["--color", "never", "check", "repo/conf.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0450]: `ada` is not one of the values of `Person`
      ┌─ repo/conf.stav:2:11
      │
    2 │ owners = [ada]
      │           ^^^

    error[E0450]: `gh` is not one of the values of `Pkg`
      ┌─ repo/conf.stav:3:10
      │
    3 │ needs = [gh]
      │          ^^

    ");
}

#[test]
fn check_reports_the_errors_of_an_interface_behind_a_path_tersely() {
    let dir = fixture(
        "check_reports_the_errors_of_an_interface_behind_a_path_tersely",
        &[
            ("repo/.jj/repo", ""),
            ("repo/editor.stav", "#! host ./host.stav\ntab_width = 2\n"),
            (
                "repo/host.stav",
                "#! interface 1 stav 0.1.0\n#! root Config\nstruct Config { tab_width: Int = \"x\" }\n",
            ),
        ],
    );
    assert_snapshot!(stav(&dir, &["--color", "never", "check", "repo/editor.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0727]: the host interface `./host.stav` has errors
      ┌─ repo/editor.stav:1:1
      │
    1 │ #! host ./host.stav
      │ ^^^^^^^^^^^^^^^^^^^
      │
      = note: line 3: E0401
      = help: open the interface to see its errors in full

    ");
    assert_snapshot!(stav(&dir, &["--color", "never", "check", "repo/host.stav"], ""), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0727]: expected `Int`, found `Str`
      ┌─ repo/host.stav:3:34
      │
    3 │ struct Config { tab_width: Int = "x" }
      │                                  ^^^
      │
      = note: the error is `E0401`

    "#);
}

#[test]
fn eval_why_and_call_refuse_a_file_that_names_an_interface() {
    let dir = fixture(
        "eval_why_and_call_refuse_a_file_that_names_an_interface",
        &[
            ("data/stav/hosts/editor.stav", EDITOR),
            ("repo/.jj/repo", ""),
            ("repo/editor.stav", "#! host editor\ntab_width = 2\n"),
        ],
    );
    for args in [
        &["eval", "repo/editor.stav"][..],
        &["why", "repo/editor.stav", "tab_width"],
        &["call", "repo/editor.stav", "f"],
    ] {
        let output = stav(&dir, args, "");
        assert!(output.starts_with("status: 2\n"), "{output}");
        assert!(
            output.contains("evaluate it with the application"),
            "{output}"
        );
    }
}

#[test]
fn check_offline_reports_a_url_without_a_copy() {
    let dir = fixture(
        "check_offline_reports_a_url_without_a_copy",
        &[
            ("repo/.jj/repo", ""),
            (
                "repo/editor.stav",
                "#! host https://example.com/editor.stav\ntab_width = 2\n",
            ),
        ],
    );
    assert_snapshot!(
        stav(&dir, &["--color", "never", "check", "--offline", "repo/editor.stav"], ""),
        @r"
    status: 1
    --- stdout
    --- stderr
    error[E0727]: no copy of `https://example.com/editor.stav` is cached
      ┌─ repo/editor.stav:1:1
      │
    1 │ #! host https://example.com/editor.stav
      │ ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^

    "
    );
}

#[test]
fn check_uses_a_stale_copy_with_a_warning_when_revalidation_fails() {
    let url = "https://127.0.0.1:9/editor.stav";
    let copy = format!("{{\"etag\":null,\"last_modified\":null,\"checked\":0}}\n{EDITOR}");
    let cached = format!(
        "cache/stav/hosts/{}.stav",
        blake3::hash(url.as_bytes()).to_hex()
    );
    let entry = format!("#! host {url}\ntab_width = 2\n");
    let dir = fixture(
        "check_uses_a_stale_copy_with_a_warning_when_revalidation_fails",
        &[
            ("repo/.jj/repo", ""),
            (&cached, &copy),
            ("repo/editor.stav", &entry),
        ],
    );
    let output = stav(&dir, &["--color", "never", "check", "repo/editor.stav"], "");
    assert!(output.starts_with("status: 0\n"), "{output}");
    assert!(output.contains("warning[W0727]"), "{output}");
    assert!(
        output.contains("could not be revalidated, so its cached copy is used"),
        "{output}"
    );
    assert!(output.contains("days ago"), "{output}");
    let offline = stav(&dir, &["check", "--offline", "repo/editor.stav"], "");
    assert_eq!(offline, "status: 0\n--- stdout\n--- stderr\n");
}

#[test]
fn std_does_not_apply_to_a_file_that_names_an_interface() {
    let dir = fixture(
        "std_does_not_apply_to_a_file_that_names_an_interface",
        &[
            ("repo/.jj/repo", ""),
            ("repo/host.stav", EDITOR),
            ("std/extra.stav", "let n: Int = 1\n"),
            (
                "repo/editor.stav",
                "#! host ./host.stav\nimport \"std/extra\" as extra\ntab_width = extra.n\n",
            ),
        ],
    );
    let output = stav(
        &dir,
        &[
            "--color",
            "never",
            "check",
            "--std",
            "std",
            "repo/editor.stav",
        ],
        "",
    );
    assert!(output.starts_with("status: 1\n"), "{output}");
    assert!(output.contains("error[E0701]"), "{output}");
}

#[test]
fn a_file_that_names_an_interface_may_import_across_its_repository() {
    let dir = fixture(
        "a_file_that_names_an_interface_may_import_across_its_repository",
        &[
            ("data/stav/hosts/editor.stav", EDITOR),
            ("repo/.jj/repo", ""),
            ("repo/common/width.stav", "let tab: Int = 2\n"),
            (
                "repo/conf/editor.stav",
                "#! host editor\nimport \"../common/width.stav\" as width\n\
                 tab_width = width.tab\nname = \"x\"\n",
            ),
            (
                "repo/conf/broken.stav",
                "#! host editor\nimport \"../common/width.stav\" as width\n\
                 tab_width = \"wide\"\n",
            ),
        ],
    );
    let output = stav(&dir, &["check", "repo/conf/editor.stav"], "");
    assert_eq!(output, "status: 0\n--- stdout\n--- stderr\n");
    let broken = stav(
        &dir,
        &["--color", "never", "check", "repo/conf/broken.stav"],
        "",
    );
    assert!(broken.contains("┌─ repo/conf/broken.stav:3:13"), "{broken}");
}

#[test]
fn a_file_that_names_an_interface_checks_from_inside_its_repository() {
    let dir = fixture(
        "a_file_that_names_an_interface_checks_from_inside_its_repository",
        &[
            ("repo/.jj/repo", ""),
            ("repo/host.stav", EDITOR),
            ("repo/common/width.stav", "let tab: Int = 2\n"),
            (
                "repo/conf/editor.stav",
                "#! host ../host.stav\nimport \"../common/width.stav\" as width\n\
                 tab_width = \"wide\"\n",
            ),
        ],
    );
    let output = stav(
        &dir.join("repo/conf"),
        &["--color", "never", "check", "editor.stav"],
        "",
    );
    assert!(output.starts_with("status: 1\n"), "{output}");
    assert!(output.contains("error[E0401]"), "{output}");
    assert!(output.contains("/repo/conf/editor.stav:3:13"), "{output}");
}
