//! Runs the `stav` binary on fixture files in temporary directories and
//! compares its exit status and output with snapshots.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

/// Creates an empty directory named after the test and writes `files`
/// into it.
fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cli")
        .join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("the fixture directory can be removed");
    }
    fs::create_dir_all(&dir).expect("the fixture directory can be created");
    for (path, text) in files {
        let path = dir.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("the fixture directory can be created");
        }
        fs::write(path, text).expect("the fixture file can be written");
    }
    dir
}

/// Runs `stav` with `args` in `dir`, feeding `stdin`, and returns its exit
/// status, standard output and standard error.
fn stav(dir: &Path, args: &[&str], stdin: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_stav"))
        .args(args)
        .current_dir(dir)
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env_remove("NO_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the stav binary starts");
    if let Some(mut input) = child.stdin.take() {
        input
            .write_all(stdin.as_bytes())
            .expect("the standard input of stav can be written");
    }
    let output = child.wait_with_output().expect("stav finishes");
    format!(
        "status: {}\n--- stdout\n{}--- stderr\n{}",
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    )
}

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
