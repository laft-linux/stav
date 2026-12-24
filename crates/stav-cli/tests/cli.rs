//! Runs the `stav` binary on fixture files in temporary directories and
//! compares its exit status and output with snapshots.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

mod support;

use stav_caps::test_support::supports_exclusive_rename;
use support::{fixture, stav};

use insta::assert_snapshot;

/// A program with a sum type, blocks, a function and refinements that
/// every upstream satisfies.
const APP: &str = include_str!("../src/init.stav");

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
fn fmt_keeps_the_edition_directive_and_refuses_unread_editions() {
    let declared = "# Settings.\n#! edition 1\n\na = 1\n";
    let dir = fixture(
        "fmt_keeps_the_edition_directive_and_refuses_unread_editions",
        &[
            ("one.stav", "# Settings.\n#! edition 1\n\na=1\n"),
            ("future.stav", "#! edition 99\na=1\n"),
        ],
    );
    assert_snapshot!(stav(&dir, &["fmt", "one.stav"], ""), @r"
    status: 0
    --- stdout
    --- stderr
    ");
    assert_eq!(fs::read_to_string(dir.join("one.stav")).unwrap(), declared);
    assert_snapshot!(stav(&dir, &["fmt", "future.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0731]: this release of Stav reads only edition 1, not edition 99
      ┌─ future.stav:1:12
      │
    1 │ #! edition 99
      │            ^^
      │
      = help: a newer release of Stav reads newer editions
    ");
    assert_eq!(
        fs::read_to_string(dir.join("future.stav")).unwrap(),
        "#! edition 99\na=1\n"
    );
}

#[test]
fn fmt_repairs_line_ends_and_the_byte_order_mark() {
    let plain = "struct Root {\n  a: Str\n}\n\n# Raw.\na=r\"\"\"\n  x\\\n\n  y\n  \"\"\"\n";
    for directive in ["", "#! edition 1\n"] {
        let twin = format!("{directive}{plain}");
        let crlf = twin.replace('\n', "\r\n");
        let files = [
            ("lf.stav", twin.clone()),
            ("crlf.stav", crlf.clone()),
            ("mark.stav", format!("\u{feff}{twin}")),
            ("both.stav", format!("\u{feff}{crlf}")),
        ];
        let files: Vec<_> = files.iter().map(|(name, text)| (*name, &**text)).collect();
        let dir = fixture("fmt_repairs", &files);
        let formatted = stav(&dir, &["fmt", "-"], &twin);
        assert!(formatted.starts_with("status: 0\n"), "{formatted}");
        for (_, text) in &files {
            assert_eq!(stav(&dir, &["fmt", "-"], text), formatted);
        }
        let listed = stav(&dir, &["fmt", "--check", "."], "");
        assert_eq!(
            listed,
            "status: 1\n--- stdout\n./both.stav\n./crlf.stav\n./lf.stav\n./mark.stav\n--- stderr\n"
        );
        assert!(stav(&dir, &["fmt", "."], "").starts_with("status: 0\n"));
        let expected = fs::read(dir.join("lf.stav")).unwrap();
        assert!(!expected.contains(&b'\r'));
        for (name, _) in &files {
            assert_eq!(fs::read(dir.join(name)).unwrap(), expected, "{name}");
        }
    }
    // Only the line ends are wrong, so nothing but the repair changes the file.
    let dir = fixture("fmt_repairs_only", &[("a.stav", "a = 1\r\n")]);
    assert!(stav(&dir, &["fmt", "--check", "a.stav"], "").contains("a.stav\n"));
    assert!(stav(&dir, &["fmt", "--check", "-"], "a = 1\r\n").contains("<stdin>\n"));
}

#[test]
fn fmt_keeps_a_file_that_a_repair_leaves_with_errors() {
    let files = [
        ("edition.stav", "\u{feff}#! edition 99\r\na=1\r\n"),
        ("return.stav", "a=1\r\nb=2\rc=3\r\n"),
        ("syntax.stav", "\u{feff}a=1\r\nb=)\r\nc = \"d\r\n"),
        ("twice.stav", "a=1\r\r\n"),
        ("good.stav", "a=1\r\n"),
    ];
    let dir = fixture("fmt_keeps_a_file_that_a_repair_leaves", &files);
    let names = files.map(|(name, _)| name);
    let args = [&["fmt", "--message-format", "json"], &names[..]].concat();
    assert_snapshot!(stav(&dir, &args, ""));
    for (name, text) in &files[..4] {
        assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), *text);
    }
    assert_eq!(
        fs::read_to_string(dir.join("good.stav")).unwrap(),
        "a = 1\n"
    );
}

#[test]
fn a_refused_line_end_or_byte_order_mark_names_fmt_when_it_repairs_the_file() {
    let good = "\u{feff}struct Root { a: Int }\r\na = 1\r\n";
    let bad = "\u{feff}struct Root { a: Int }\r\na = )\r\n";
    let dir = fixture("fmt_help", &[("good.stav", good), ("bad.stav", bad)]);
    assert_snapshot!(stav(&dir, &["check", "good.stav"], ""));
    assert_eq!(
        stav(&dir, &["eval", "-"], good)
            .matches("run `stav fmt`")
            .count(),
        2
    );
    let output = stav(&dir, &["check", "bad.stav"], "");
    assert!(
        output.contains("E0101") && output.contains("E0114"),
        "{output}"
    );
    assert!(!output.contains("stav fmt"), "{output}");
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
fn check_writes_the_fixes_of_a_diagnostic_as_json() {
    let main = "import \"./lib.stav\" as lib\nstruct Root { s: Str = \"\", port: Int = lib.base }\n\
                let a = 1\n";
    let lib =
        "struct Web { port: Int = 1 }\nlet base = Web { prot = \"𝕊\".len(), port = 2 }.port\n";
    let fixes = |name: &str, command: &str, main: &str, lib: &str| {
        let files = [("app.stav", main), ("lib.stav", lib)];
        let output = run(
            name,
            &files,
            &[command, "--message-format", "json", "app.stav"],
        );
        let lines = output.lines().filter(|line| line.starts_with("{\"code"));
        let fixes = lines.map(|line| {
            let mut found: serde_json::Value = serde_json::from_str(line).expect("JSON");
            found["fixes"].take()
        });
        fixes.collect::<Vec<_>>()
    };
    let absent = serde_json::Value::Null;
    // The struct literal has the field already.
    assert_eq!(
        fixes("json_no_fix", "check", main, lib),
        std::slice::from_ref(&absent)
    );
    let lib = lib
        .replace(", port = 2", "")
        .replace("prot = \"𝕊\".len()", "port = \"𝕊\".lne()");
    let fix = |title: &str, file: &str, line: u32, start: u32, end: u32, text: &str| {
        serde_json::json!([{"title": title, "edits": [{
            "file": file,
            "start": {"line": line, "col": start},
            "end": {"line": line, "col": end},
            "text": text,
        }]}])
    };
    assert_eq!(
        fixes("json_fix", "check", main, &lib),
        [fix("write `len`", "lib.stav", 2, 29, 32, "len")]
    );
    let good = lib.replace("lne", "len");
    let unread = fix("rename `a` to `_a`", "app.stav", 3, 5, 6, "_a");
    assert_eq!(fixes("json_fix_warning", "check", main, &good), [unread]);
    assert_eq!(fixes("json_eval", "eval", main, &good), [absent]);
}

/// Returns `n` elements of a list on one line, each followed by a space.
fn ones(n: usize) -> String {
    "1, ".repeat(n)
}

#[test]
fn a_long_line_is_cut_around_each_error() {
    let ones = ones(100);
    let program =
        format!("struct Root {{ r: List<Int> }}\nr = [first, {ones}middle, {ones}last]\n");
    let output = run(
        "long_line",
        &[("app.stav", &program)],
        &["check", "app.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn a_line_is_cut_only_when_it_is_longer_than_one_span_keeps() {
    let shown = |padding: usize| {
        let line = format!("a = [x, {}1]", " ".repeat(padding));
        let program = format!("struct Root {{ a: List<Int> }}\n{line}\n");
        let output = run(
            "line_length",
            &[("app.stav", &program)],
            &["check", "app.stav"],
        );
        (line.len(), output.contains(&line), output.contains("..."))
    };
    assert_eq!(shown(150), (160, true, false));
    assert_eq!(shown(151), (161, false, true));
}

#[test]
fn carets_stay_under_a_cut_line_with_tabs_and_wide_characters() {
    let texts = "\"\u{4e16}\u{754c}\",\t".repeat(50);
    let program = format!(
        "struct Root {{ r: List<Str> }}\nr = [{texts}tab,\t\"\u{4e16}\", \"\u{e9}\", {texts}\"\"]\n"
    );
    let output = run(
        "long_line_wide",
        &[("app.stav", &program)],
        &["check", "app.stav"],
    );
    assert_snapshot!(output);
}

#[test]
fn a_long_span_shows_as_much_as_fits_after_its_start() {
    let long = "abcdefghi ".repeat(30);
    let one = format!("struct Root {{ n: Int }}\nn = \"{long}\"\n");
    let output = run("long_span", &[("app.stav", &one)], &["check", "app.stav"]);
    assert_snapshot!("a_long_span_on_one_line", output);

    let ones = ones(100);
    let several = format!(
        "struct Root {{ r: List<Int> }}\nr = [{ones}[\n  {ones}\n  2,\n  3,\n  4,\n  5,\n{ones}1], {ones}1]\n"
    );
    let output = run(
        "long_span_lines",
        &[("app.stav", &several)],
        &["check", "app.stav"],
    );
    assert_snapshot!("a_long_span_over_several_lines", output);
}

#[test]
fn a_label_outside_of_a_cut_line_becomes_a_note() {
    let fields = |name: &str| -> String { (0..40).map(|i| format!("{name}{i}: Int, ")).collect() };
    let same = format!(
        "struct Root {{ twice: Int, {}twice: Int, {}z: Int }}\n",
        fields("a"),
        fields("b"),
    );
    let output = run("two_labels", &[("app.stav", &same)], &["check", "app.stav"]);
    assert_snapshot!("two_labels_on_a_cut_line", output);

    let other = format!(
        "struct Root {{ {}twice: Int, {}\n  y: Int,\n  z: Int, {}twice: Int }}\n",
        fields("a"),
        fields("b"),
        fields("c"),
    );
    let output = run(
        "two_label_lines",
        &[("app.stav", &other)],
        &["check", "app.stav"],
    );
    assert_snapshot!("labels_on_two_cut_lines", output);

    let near = format!(
        "struct Root {{ {}twice: Int, y: Int, twice: Int, {}z: Int }}\n",
        fields("a"),
        fields("b")
    );
    let output = run(
        "near_labels",
        &[("app.stav", &near)],
        &["check", "app.stav"],
    );
    assert_snapshot!("two_near_labels_on_a_cut_line", output);
}

/// Returns the columns of `text` on a terminal, where the Han characters of
/// these tests take two.
fn columns(text: &str) -> usize {
    let wide = |c: char| ('\u{4e00}'..='\u{9fff}').contains(&c);
    text.chars().map(|c| if wide(c) { 2 } else { 1 }).sum()
}

#[test]
fn a_cut_line_takes_at_most_160_columns_with_the_marker_under_the_span() {
    let texts = [
        ("Int", "1, "),
        ("Int", "\t1,\t"),
        ("Str", "\"\u{4e16}\u{754c}\", "),
        ("Str", " "),
    ];
    let spans = [
        "x".to_owned(),
        "nope".repeat(18),
        "nope".repeat(38),
        "nope".repeat(60),
    ];
    let mut widest = 0;
    for (element, text) in texts {
        for span in &spans {
            for shift in ["", " ", "  ", "   "] {
                let padding = text.repeat(5000 / text.chars().count());
                let line = format!("r = [{shift}{padding}{span}, {padding}{span}]");
                let program = format!("struct Root {{ r: List<{element}> }}\n{line}\n");
                let output = run(
                    "cut_columns",
                    &[("app.stav", &program)],
                    &["check", "app.stav"],
                );
                let error = output.split("\n\n").next().unwrap_or_default();
                assert!(error.contains("unknown name"), "{error}");
                let mut lines = error.lines().skip_while(|line| !line.starts_with("2 │ "));
                let excerpt = lines.next().and_then(|line| line.strip_prefix("2 │ "));
                let excerpt = excerpt.expect("the line is shown");
                let marker = lines.next().and_then(|line| line.strip_prefix("  │ "));
                let marker = marker.expect("the marker is shown");
                assert!(columns(excerpt) <= 160, "{error}");
                assert!(columns(marker) <= 160, "{error}");
                widest = widest.max(columns(excerpt));
                let at = excerpt
                    .find(&span[..span.len().min(150)])
                    .expect("the span is shown");
                assert_eq!(
                    columns(&excerpt[..at]),
                    marker.find('^').expect("a marker"),
                    "{error}"
                );
                let fits = span.len().min(154);
                assert_eq!(marker.matches('^').count(), fits, "{error}");
            }
        }
    }
    assert_eq!(widest, 160);
}

#[test]
fn many_errors_on_one_line_write_no_more_than_their_surroundings() {
    let count = 2000;
    let program = format!(
        "struct Root {{ r: List<Int> }}\nr = [{}1]\n",
        "\"\u{e9}\", ".repeat(count)
    );
    let files = [("app.stav", program.as_str())];
    let human = run(
        "many_errors",
        &files,
        &["check", "--max-errors", "0", "app.stav"],
    );
    assert_eq!(human.matches("error[").count(), count);
    assert!(human.len() < 500 * count, "{} bytes", human.len());
    let json = run(
        "many_errors_json",
        &files,
        &["check", "--message-format", "json", "app.stav"],
    );
    for i in 0..count {
        let at = format!(
            r#""start":{{"line":2,"col":{}}},"end":{{"line":2,"col":{}}}"#,
            6 + 5 * i,
            9 + 5 * i
        );
        assert!(json.contains(&at), "{at}");
    }
}

#[test]
fn a_run_shows_the_first_errors_and_counts_the_rest() {
    let fields: String = (0..2000).map(|i| format!("f{i} = 1\n")).collect();
    let program = format!("struct Root {{}}\n{fields}");
    let dir = fixture("max_errors", &[("app.stav", &program)]);
    let shown = |args: &[&str]| {
        let output = stav(&dir, args, "");
        assert!(output.starts_with("status: 1\n"), "{args:?}");
        let last = output.lines().last().unwrap_or_default().to_owned();
        (output.matches("error[").count(), last)
    };
    let left_out =
        |errors: &str| format!("{errors} not shown, and `--max-errors 0` shows all of them");
    assert_eq!(
        shown(&["check", "app.stav"]),
        (20, left_out("1980 more errors are"))
    );
    assert_eq!(
        shown(&["--max-errors", "1999", "check", "app.stav"]),
        (1999, left_out("1 more error is"))
    );
    for all in ["0", "2000"] {
        let (errors, last) = shown(&["check", "--max-errors", all, "app.stav"]);
        assert_eq!(errors, 2000);
        assert!(!last.contains("not shown"), "{last}");
    }
    let json = stav(&dir, &["check", "--message-format", "json", "app.stav"], "");
    assert_eq!(
        json.lines().filter(|line| line.starts_with('{')).count(),
        2000
    );
    assert!(!json.contains("not shown"));
}

#[test]
fn the_errors_of_every_file_count_into_one_run() {
    let errors = |name: &str| -> String { (0..15).map(|i| format!("{name}{i} = )\n")).collect() };
    let (a, b) = (errors("a"), errors("b"));
    let dir = fixture("max_errors_files", &[("a.stav", &a), ("b.stav", &b)]);
    let output = stav(&dir, &["fmt", "a.stav", "b.stav"], "");
    assert!(output.starts_with("status: 1\n"));
    assert_eq!(output.matches("error[").count(), 20);
    assert_eq!(output.matches("─ b.stav:").count(), 5);
    assert!(
        output
            .ends_with("\n10 more errors are not shown, and `--max-errors 0` shows all of them\n")
    );

    let output = stav(
        &dir,
        &["fmt", "a.stav", "missing.stav", "--max-errors", "14"],
        "",
    );
    assert!(
        output.ends_with(
            "error: cannot read `missing.stav`: no such file or directory\n1 more error is not shown, and `--max-errors 0` shows all of them\n"
        ),
        "{output}"
    );
}

#[test]
fn warnings_do_not_count_as_errors() {
    let source = "type Mode = strict | lenient
struct Root { mode: Mode, a: Int, b: Int }
a = x
b = y
let strict = Mode.lenient
mode = strict
";
    let output = run(
        "max_errors_warnings",
        &[("app.stav", source)],
        &["check", "--max-errors", "1", "app.stav"],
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
fn call_treats_json_objects_as_maps() {
    let output = run(
        "call_treats_json_objects_as_maps",
        &[
            (
                "main.stav",
                "struct Root {}\nfn double(n: Int) -> Int = n * 2\n",
            ),
            ("args.json", r#"[{"$serde_json::private::RawValue":"3"}]"#),
        ],
        &["call", "main.stav", "double", "--args", "args.json"],
    );
    assert!(output.starts_with("status: 1\n"), "{output}");
    assert!(output.contains("error[E0824]"), "{output}");
    assert!(output.contains("expected `Int`, found a map"), "{output}");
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

const CACHE_TREE: &str =
    "cache/stav/pkgs/b3-0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn fetch_refuses_cached_directories_before_migration_or_lock_writes() {
    let dir = fixture("fetch_cache_root", &[]);
    let nested = format!("{CACHE_TREE}/nested");
    fs::create_dir_all(dir.join(&nested)).unwrap();
    fs::write(dir.join(CACHE_TREE).join("stav.pkg"), MANIFEST).unwrap();
    fs::write(dir.join(&nested).join("stav.pkg.stav"), MANIFEST).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(CACHE_TREE, dir.join("alias")).unwrap();
    for target in [
        CACHE_TREE,
        &nested,
        #[cfg(unix)]
        "alias",
        #[cfg(unix)]
        "alias/nested",
    ] {
        let output = stav(&dir, &["fetch", target], "");
        assert!(
            !output.starts_with("status: 0")
                && output.contains("cannot fetch into the package cache"),
            "{output}"
        );
        assert!(!dir.join(target).join("stav.lock.stav").exists());
    }
    assert_eq!(
        fs::read_to_string(dir.join(CACHE_TREE).join("stav.pkg")).unwrap(),
        MANIFEST
    );
    assert!(!dir.join(CACHE_TREE).join("stav.pkg.stav").exists());
    let output = stav(&dir, &["check", CACHE_TREE], "");
    assert!(
        output.contains("cannot migrate a cached package"),
        "{output}"
    );
    assert!(!dir.join("cache/stav/tmp").exists());

    let local = "cache/stav/pkgs/../pkgs-local";
    fs::create_dir_all(dir.join(local)).unwrap();
    fs::write(dir.join(local).join("stav.pkg.stav"), MANIFEST).unwrap();
    let output = stav(&dir, &["fetch", local], "");
    assert!(
        output.starts_with("status: 0") && dir.join(local).join("stav.lock.stav").is_file(),
        "{output}"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.join(local), dir.join(CACHE_TREE).join("link")).unwrap();
        let output = stav(&dir, &["fetch", "alias/link"], "");
        assert!(
            output.contains("cannot fetch into the package cache"),
            "{output}"
        );
    }
}

#[cfg(unix)]
fn linked_cache_tree(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = fixture(name, files);
    let tree = dir.join(CACHE_TREE);
    let parent = tree.parent().expect("cache tree path has a parent");
    fs::create_dir_all(parent).expect("cache tree parent can be created");
    std::os::unix::fs::symlink(dir.join("external"), tree)
        .expect("cache tree can be linked to the external directory");
    std::os::unix::fs::symlink(CACHE_TREE, dir.join("local"))
        .expect("local path can be linked to the cache tree");
    dir
}

#[cfg(unix)]
#[test]
fn fetch_preserves_manifests_and_locks_through_a_linked_cache_tree() {
    for filename in ["stav.pkg", "stav.pkg.stav"] {
        let dir = linked_cache_tree(
            "fetch_linked_cache_tree",
            &[(&format!("external/{filename}"), MANIFEST)],
        );
        let output = stav(&dir, &["fetch", "local"], "");
        assert!(
            !output.starts_with("status: 0")
                && output.contains("cannot fetch into the package cache"),
            "{output}"
        );
        let external = dir.join("external");
        assert_eq!(
            fs::read_to_string(external.join(filename)).unwrap(),
            MANIFEST
        );
        assert_eq!(fs::read_dir(external).unwrap().count(), 1);
    }
}

#[cfg(unix)]
#[test]
fn check_rejects_path_dependencies_through_a_linked_cache_tree() {
    let dir = linked_cache_tree(
        "check_linked_cache_tree",
        &[(
            "external/stav.pkg.stav",
            &format!("{MANIFEST}deps.dep.path = \"../dep\"\n"),
        )],
    );
    let output = stav(&dir, &["check", "local"], "");
    assert!(
        !output.starts_with("status: 0")
            && output.contains("E0726")
            && output.contains("local/stav.pkg.stav:3:"),
        "{output}"
    );
}

#[test]
fn downloaded_manifests_apply_the_package_schema_at_cli_entry_points() {
    let dir = fixture("check_cache_manifest", &[]);
    let manifest = format!("{CACHE_TREE}/stav.pkg.stav");
    let main = format!("{CACHE_TREE}/main.stav");
    let text = format!("{MANIFEST}deps.b.path = \"../b\"\n");
    fs::create_dir_all(dir.join(CACHE_TREE)).unwrap();
    fs::write(dir.join(&manifest), &text).unwrap();
    fs::write(dir.join(&main), "struct Root {}\n").unwrap();
    #[cfg(unix)]
    {
        fs::rename(dir.join(&manifest), dir.join(CACHE_TREE).join("data")).unwrap();
        std::os::unix::fs::symlink("data", dir.join(&manifest)).unwrap();
        std::os::unix::fs::symlink(CACHE_TREE, dir.join("alias")).unwrap();
        std::os::unix::fs::symlink(&manifest, dir.join("alias.stav")).unwrap();
        fs::create_dir(dir.join("local")).unwrap();
        std::os::unix::fs::symlink(dir.join(&manifest), dir.join("local/stav.pkg.stav")).unwrap();
        fs::write(dir.join("local/main.stav"), "struct Root {}\n").unwrap();
    }
    for args in [
        vec!["check", CACHE_TREE],
        vec!["check", &manifest],
        vec!["check", &main],
        vec!["eval", &main],
        vec!["call", &main, "f"],
        vec!["why", &main, "value"],
        vec!["repl", "--root-dir", CACHE_TREE],
        vec!["check", "--root-dir", ".", &manifest],
        #[cfg(unix)]
        vec!["check", "alias"],
        #[cfg(unix)]
        vec!["check", "alias/stav.pkg.stav"],
        #[cfg(unix)]
        vec!["check", "alias.stav"],
        #[cfg(unix)]
        vec!["check", "--root-dir", ".", "alias.stav"],
        #[cfg(unix)]
        vec!["check", "local/main.stav"],
        #[cfg(unix)]
        vec!["fetch", "local"],
    ] {
        let output = stav(&dir, &args, if args[0] == "repl" { "1\n" } else { "" });
        assert!(
            !output.starts_with("status: 0") && output.contains("E0726") && output.contains(":3:"),
            "{args:?} {output}"
        );
    }

    let local = CACHE_TREE.strip_prefix("cache/").unwrap();
    for root in [
        local,
        "cache/stav/pkgs/b3-short",
        &format!("{CACHE_TREE}/nested"),
    ] {
        fs::create_dir_all(dir.join(root)).unwrap();
        fs::write(dir.join(root).join("stav.pkg.stav"), &text).unwrap();
        fs::write(dir.join(root).join("main.stav"), "struct Root {}\n").unwrap();
        for entry in [root.to_owned(), format!("{root}/stav.pkg.stav")] {
            let output = stav(&dir, &["check", &entry], "");
            assert!(output.starts_with("status: 0"), "{entry}: {output}");
        }
        let output = stav(&dir, &["check", &format!("{root}/main.stav")], "");
        assert!(
            output.contains("E0723") && output.contains("stav.lock.stav"),
            "{root}: {output}"
        );
    }
    let output = Command::new(env!("CARGO_BIN_EXE_stav"))
        .args(["check", local])
        .current_dir(&dir)
        .env_remove("XDG_CACHE_HOME")
        .env_remove("HOME")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn cache_lock_errors_direct_the_reader_to_the_consuming_project() {
    let dir = fixture("cache_lock_guidance", &[]);
    for root in [CACHE_TREE, "local"] {
        let package = dir.join(root);
        fs::create_dir_all(&package).unwrap();
        fs::write(package.join("stav.pkg.stav"), MANIFEST).unwrap();
        fs::write(package.join("main.stav"), "struct Root {}\n").unwrap();
        for (lock, local_help) in [
            (None, "run `stav fetch`"),
            (Some("invalid"), "correct the lock document"),
            (
                Some(
                    "format = 1\npackages = exact({ a = { version = \"1\", path = \"../a\" } })\n",
                ),
                "run `stav fetch --update`",
            ),
        ] {
            if let Some(lock) = lock {
                fs::write(package.join("stav.lock.stav"), lock).unwrap();
            }
            let output = stav(&dir, &["check", &format!("{root}/main.stav")], "");
            assert!(output.contains("E0723"), "{output}");
            if root == CACHE_TREE {
                assert!(
                    output.contains("consuming project") && !output.contains(local_help),
                    "{output}"
                );
            } else {
                assert!(output.contains(local_help), "{output}");
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn checks_report_a_broken_legacy_manifest_until_the_current_name_exists() {
    let dir = fixture(
        "broken_legacy_manifest",
        &[("main.stav", "struct Root {}\n")],
    );
    std::os::unix::fs::symlink("missing", dir.join("stav.pkg")).unwrap();
    for entry in [".", "main.stav"] {
        let output = stav(&dir, &["check", entry], "");
        assert!(
            output.contains("stav.pkg`")
                && output.contains("stav.pkg.stav")
                && output.contains("repair the broken symbolic link"),
            "{output}"
        );
    }
    fs::write(dir.join("stav.pkg.stav"), MANIFEST).unwrap();
    let output = stav(&dir, &["check", "."], "");
    assert!(output.starts_with("status: 0"), "{output}");
    let output = stav(&dir, &["check", "main.stav"], "");
    assert!(
        output.contains("E0723") && output.contains("stav.lock.stav"),
        "{output}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn fmt_checks_piped_text_through_dev_stdin() {
    let output = stav(
        &fixture("fmt_dev_stdin", &[]),
        &["fmt", "--check", "/dev/stdin"],
        "x = 1\n",
    );
    assert_eq!(output, "status: 0\n--- stdout\n--- stderr\n");
}

#[cfg(target_os = "linux")]
#[test]
fn fmt_checks_an_unlinked_stdin_file_through_descriptor_paths() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, symlink};

    let dir = fixture(
        "fmt_unlinked_stdin",
        &[("input", "struct Root {}\n"), ("cache/stav.pkg", "")],
    );
    let path = dir.join("input");
    let input = fs::File::open(&path).unwrap();
    fs::remove_file(path).unwrap();
    assert_eq!(input.metadata().unwrap().nlink(), 0);
    symlink("/dev/stdin", dir.join("alias.stav")).unwrap();
    symlink("/dev/stdin", dir.join("stav.pkg")).unwrap();
    symlink("stav.pkg", dir.join("legacy.stav")).unwrap();

    let check = |entry| {
        Command::new(env!("CARGO_BIN_EXE_stav"))
            .current_dir(&dir)
            .args(["fmt", "--check", entry])
            .stdin(input.try_clone().unwrap())
            .output()
            .unwrap()
    };
    for entry in ["/dev/stdin", "/proc/self/fd/0"] {
        let output = check(entry);
        assert!(output.status.success(), "{entry}: {output:?}");
    }
    // The descriptor description can also name an unrelated entry.
    symlink("cache/stav.pkg", dir.join("input (deleted)")).unwrap();
    let descriptor = PathBuf::from(format!("/proc/self/fd/{}", input.as_raw_fd()));
    assert!(!stav::packages::in_package_cache(
        &descriptor,
        &dir.join("cache")
    ));
    let output = check("./alias.stav");
    assert!(output.status.success(), "{output:?}");
    let output = check("legacy.stav");
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("renamed"),
        "{output:?}"
    );
}

fn assert_manual_migration(output: &str, dir: &Path, source: &str) {
    assert!(
        !output.starts_with("status: 0")
            && output.contains("Before renaming manually")
            && output.contains("stored source name is exactly `stav.pkg`")
            && output.contains("destination is unused, including by a dangling symbolic link")
            && output.contains("run `stav fetch`"),
        "{output}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("stav.pkg")).expect("the legacy manifest remains readable"),
        source
    );
    assert_eq!(
        dir.join("stav.pkg.stav")
            .symlink_metadata()
            .expect_err("the destination remains unused")
            .kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test]
fn fetch_migrates_only_the_local_manifest_and_is_repeatable() {
    let source = "name=\"app\"\nversion=\"1\"\n";
    let dir = fixture(
        "migrate_local_manifest",
        &[
            ("stav.pkg", source),
            ("demo.config.stav", "struct Root {}\n"),
        ],
    );
    let platform_supports_rename = cfg!(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "redox"
    ));
    let guidance = if platform_supports_rename {
        "run `stav fetch` in its directory to migrate it"
    } else {
        "verify the destination is unused, rename the manifest manually, then run `stav fetch`"
    };
    for entry in [".", "stav.pkg", "demo.config.stav"] {
        let output = stav(&dir, &["check", entry], "");
        assert!(
            !output.starts_with("status: 0")
                && output.contains("renamed")
                && output.contains("stav.pkg.stav")
                && output.contains(guidance),
            "{output}"
        );
    }
    assert!(stav(&dir, &["fmt", "."], "").starts_with("status: 0"));
    assert_eq!(fs::read_to_string(dir.join("stav.pkg")).unwrap(), source);
    assert!(!dir.join("stav.pkg.stav").exists());
    if !supports_exclusive_rename(&dir) {
        for _ in 0..2 {
            let output = stav(&dir, &["fetch", "."], "");
            assert_manual_migration(&output, &dir, source);
            if !platform_supports_rename {
                assert!(
                    output.contains("atomic migration is unavailable"),
                    "{output}"
                );
            }
        }
        return;
    }
    for _ in 0..2 {
        let output = stav(&dir, &["fetch", "."], "");
        assert!(output.starts_with("status: 0"), "{output}");
        assert_eq!(
            fs::read_to_string(dir.join("stav.pkg.stav")).unwrap(),
            source
        );
        assert!(!dir.join("stav.pkg").exists());
    }
    assert!(stav(&dir, &["fmt", "."], "").starts_with("status: 0"));
    assert_eq!(
        fs::read_to_string(dir.join("stav.pkg.stav")).unwrap(),
        "name    = \"app\"\nversion = \"1\"\n"
    );
}

#[cfg(unix)]
#[test]
fn fetch_migrates_a_relative_manifest_link_in_place() {
    let dir = fixture("relative_manifest_link", &[("data/manifest", MANIFEST)]);
    let target = Path::new("data/manifest");
    let legacy = dir.join("stav.pkg");
    let destination = dir.join("stav.pkg.stav");
    std::os::unix::fs::symlink(target, &legacy).unwrap();
    let supported = supports_exclusive_rename(&dir);
    for _ in 0..2 {
        let output = stav(&dir, &["fetch", "."], "");
        if !supported {
            assert_manual_migration(&output, &dir, MANIFEST);
            assert_eq!(fs::read_link(&legacy).unwrap(), target);
            continue;
        }
        assert!(output.starts_with("status: 0"), "{output}");
        assert_eq!(
            fs::symlink_metadata(&legacy).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        assert_eq!(fs::read_link(&destination).unwrap(), target);
        assert_eq!(fs::read_to_string(&destination).unwrap(), MANIFEST);
    }
}

#[cfg(unix)]
#[test]
fn fetch_preserves_a_manifest_link_with_an_invalid_target() {
    let dir = fixture("invalid_manifest_link", &[("data/invalid", "name = 3\n")]);
    let legacy = dir.join("stav.pkg");
    for target in ["missing", "data", "data/invalid"] {
        std::os::unix::fs::symlink(target, &legacy).unwrap();
        let output = stav(&dir, &["fetch", "."], "");
        assert!(
            !output.starts_with("status: 0") && output.contains("stav.pkg"),
            "{output}"
        );
        if target == "data/invalid" {
            assert!(
                output.starts_with("status: 1")
                    && output.contains("error[E")
                    && !output.contains("renamed to"),
                "{output}"
            );
        }
        assert_eq!(fs::read_link(&legacy).unwrap(), Path::new(target));
        assert_eq!(
            dir.join("stav.pkg.stav")
                .symlink_metadata()
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        fs::remove_file(&legacy).unwrap();
    }
    assert_eq!(
        fs::read_to_string(dir.join("data/invalid")).unwrap(),
        "name = 3\n"
    );
}

#[test]
fn check_reads_the_child_manifest_of_a_directory_named_like_a_manifest() {
    let dir = fixture(
        "reserved_directory",
        &[("stav.pkg.stav/stav.pkg.stav", MANIFEST)],
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink("stav.pkg.stav", dir.join("alias")).unwrap();
    for entry in [
        "stav.pkg.stav",
        #[cfg(unix)]
        "alias",
    ] {
        let child = dir.join(entry).join("stav.pkg.stav");
        fs::write(&child, MANIFEST).unwrap();
        let output = stav(&dir, &["check", entry], "");
        assert!(output.starts_with("status: 0"), "{output}");
        fs::write(&child, "name = \"app\"\n").unwrap();
        let output = stav(&dir, &["check", entry], "");
        assert!(
            output.contains("E0801") && output.contains(&format!("{entry}/stav.pkg.stav:1:1")),
            "{output}"
        );
    }
}

#[test]
fn manifest_checks_respect_the_explicit_root() {
    let dir = fixture(
        "manifest_checks_respect_the_explicit_root",
        &[
            ("allowed/stav.pkg.stav", MANIFEST),
            ("outside/stav.pkg.stav", "name = \"app\"\n"),
            ("allowed/.git/stav.pkg.stav", "name = \"app\"\n"),
        ],
    );
    let check = |root, entry| stav(&dir, &["check", "--root-dir", root, entry], "");
    for entry in ["allowed", "allowed/stav.pkg.stav"] {
        let output = check("allowed", entry);
        assert!(output.starts_with("status: 0"), "{entry}: {output}");
    }
    for entry in ["outside", "outside/stav.pkg.stav"] {
        let output = check("allowed", entry);
        assert!(
            output.starts_with("status: 1")
                && output.contains("E0702")
                && !output.contains("E0801"),
            "{entry}: {output}"
        );
    }
    let output = check("allowed", "allowed/.git");
    assert!(
        output.contains("E0701") && output.contains("never read"),
        "{output}"
    );
    for (root, reason) in [
        (
            "missing",
            "cannot read `missing`: no such file or directory",
        ),
        (
            "allowed/stav.pkg.stav",
            "`allowed/stav.pkg.stav` is not a directory",
        ),
    ] {
        let output = check(root, "outside");
        assert!(
            output.starts_with("status: 3") && output.contains(reason),
            "{output}"
        );
    }
}

#[test]
fn explicit_roots_precede_manifest_checks_and_program_refusals() {
    let dir = fixture(
        "outside_manifest_commands",
        &[
            ("allowed/data", MANIFEST),
            ("new/stav.pkg.stav", MANIFEST),
            ("old/stav.pkg", MANIFEST),
        ],
    );
    for (folder, name) in [("new", "stav.pkg.stav"), ("old", "stav.pkg")] {
        let entry = format!("{folder}/{name}");
        assert_manifest_boundary(&dir, &entry, "E0702");
        let output = stav(&dir, &["check", "--root-dir", "allowed", folder], "");
        assert!(
            output.contains("E0702") && output.contains(folder) && output.contains(name),
            "{output}"
        );
    }
}

fn assert_manifest_boundary(dir: &Path, entry: &str, code: &str) {
    let load = format!(":load ../{entry}\n");
    for (args, input) in [
        (&["check", "--root-dir", "allowed", entry][..], ""),
        (&["eval", "--root-dir", "allowed", entry], ""),
        (&["call", "--root-dir", "allowed", entry, "f"], ""),
        (&["why", "--root-dir", "allowed", entry, "n"], ""),
        (&["repl", "--root-dir", "allowed"], load.as_str()),
    ] {
        let human = stav(dir, args, input);
        assert!(
            human.starts_with("status: 1")
                && human.contains(code)
                && human.contains(entry)
                && !human.contains("was renamed"),
            "{args:?} {input} {human}"
        );
        let mut json_args = vec!["--message-format", "json"];
        json_args.extend_from_slice(args);
        let json = stav(dir, &json_args, input);
        let stderr = json
            .strip_prefix("status: 1\n--- stdout\n--- stderr\n")
            .expect(&json);
        let diagnostic: serde_json::Value = serde_json::from_str(stderr).expect(stderr);
        assert_eq!(diagnostic["code"], code);
        assert!(
            diagnostic["message"]
                .as_str()
                .is_some_and(|message| message.contains(entry)),
            "{json}"
        );
    }
}

#[cfg(unix)]
#[test]
fn explicit_roots_confine_the_path_supplying_the_package_document_role() {
    use std::os::unix::fs::symlink;

    let dir = fixture("manifest_role_locations", &[("allowed/data", MANIFEST)]);
    fs::create_dir(dir.join("outside")).unwrap();
    fs::create_dir(dir.join("allowed/.jj")).unwrap();
    symlink("../outside", dir.join("allowed/external")).unwrap();
    for name in ["stav.pkg.stav", "stav.pkg", "stav.lock.stav", "stav.lock"] {
        symlink("../allowed/data", dir.join("outside").join(name)).unwrap();
        symlink("../data", dir.join("allowed/.jj").join(name)).unwrap();
        for (location, target, code) in [
            ("outside", "../outside", "E0702"),
            ("directory-link", "external", "E0702"),
            ("vcs", ".jj", "E0701"),
        ] {
            let entry = format!("allowed/{location}-{name}");
            symlink(format!("{target}/{name}"), dir.join(&entry)).unwrap();
            assert_manifest_boundary(&dir, &entry, code);
        }
    }
    fs::remove_file(dir.join("allowed/data")).unwrap();
    for name in ["stav.pkg.stav", "stav.pkg", "stav.lock.stav", "stav.lock"] {
        assert_manifest_boundary(&dir, &format!("allowed/outside-{name}"), "E0702");
    }
    let old = dir.join("outside/stav.pkg");
    fs::remove_file(&old).unwrap();
    symlink("../allowed/stav.pkg.stav", &old).unwrap();
    let entry = "allowed/outside-stav.pkg";
    assert_manifest_boundary(&dir, entry, "E0702");
    let output = stav(&dir, &["check", "--root-dir", ".", entry], "");
    assert!(
        output.contains(&format!("cannot read `{entry}`: no such file or directory")),
        "{output}"
    );
    assert_manifest_conflict(&output);
    fs::write(dir.join("allowed/data"), MANIFEST).unwrap();
    fs::remove_file(&old).unwrap();
    symlink("../allowed/data/child", &old).unwrap();
    assert_manifest_boundary(&dir, "allowed/outside-stav.pkg", "E0702");
    let output = stav(
        &dir,
        &["check", "--root-dir", ".", "allowed/outside-stav.pkg"],
        "",
    );
    assert!(
        output.contains("not a directory")
            && output.contains("is occupied")
            && output.contains("allowed/outside-stav.pkg"),
        "{output}"
    );
}

#[test]
fn manifest_checks_compare_stored_directory_names_for_the_explicit_root() {
    let program = "struct Root {}\n";
    let dir = fixture(
        "manifest_explicit_root_spelling",
        &[("lower/stav.pkg.stav", program)],
    );
    let same_root = dir.join("LOWER").is_dir();
    if !same_root {
        fs::create_dir(dir.join("LOWER")).unwrap();
        fs::write(dir.join("LOWER/stav.pkg.stav"), program).unwrap();
    }
    for (root, entry) in [
        ("LOWER", "lower/stav.pkg.stav"),
        ("lower", "LOWER/stav.pkg.stav"),
    ] {
        let output = stav(&dir, &["check", "--root-dir", root, entry], "");
        let code = if same_root { "E0724" } else { "E0702" };
        assert!(
            output.starts_with("status: 1") && output.contains(code) && output.contains(entry),
            "{root}, {entry}: {output}"
        );
    }
    #[cfg(windows)]
    {
        let verbatim = dir.canonicalize().unwrap();
        let mut components = verbatim.components();
        let Some(std::path::Component::Prefix(prefix)) = components.next() else {
            return;
        };
        let std::path::Prefix::VerbatimDisk(drive) = prefix.kind() else {
            return;
        };
        let ordinary = PathBuf::from(format!("{}:", char::from(drive.to_ascii_lowercase())))
            .join(components.as_path());
        fs::create_dir(dir.join("outside")).unwrap();
        fs::create_dir(dir.join("lower").join(".git")).unwrap();
        fs::write(
            dir.join("lower").join(".git").join("stav.pkg.stav"),
            program,
        )
        .unwrap();
        for (root, selected) in [(&verbatim, &ordinary), (&ordinary, &verbatim)] {
            for (directory, parent, code) in [
                ("lower", "lower", "E0724"),
                ("outside", "lower", "E0702"),
                ("lower", r"lower\.git", "E0701"),
            ] {
                let root = root.join(directory);
                let entry = selected.join(parent).join("stav.pkg.stav");
                let entry = entry.to_str().unwrap();
                let output = stav(
                    &dir,
                    &["check", "--root-dir", root.to_str().unwrap(), entry],
                    "",
                );
                assert!(
                    output.starts_with("status: 1")
                        && output.contains(code)
                        && output.contains(entry),
                    "{root:?}, {entry}: {output}"
                );
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn explicit_manifest_root_checks_preserve_search_only_directory_boundaries() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = fixture(
        "search_only_manifest_root",
        &[("parent/App/inside/stav.pkg.stav", "struct Root {}\n")],
    );
    let parent = dir.join("parent");
    let same = parent.join("app").is_dir();
    if !same {
        fs::create_dir_all(parent.join("app/inside")).unwrap();
        fs::write(parent.join("app/inside/stav.pkg.stav"), "struct Root {}\n").unwrap();
    }
    for link in ["selected", "outside"] {
        symlink("App", parent.join(link)).unwrap();
    }
    let mode = parent.metadata().unwrap().permissions();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o111)).unwrap();
    let cases = [
        (
            "parent/App",
            "parent/app/inside/stav.pkg.stav",
            if same { "E0724" } else { "E0702" },
        ),
        (
            "parent/selected/inside",
            "parent/selected/inside/stav.pkg.stav",
            "E0724",
        ),
        (
            "parent/selected/inside",
            "parent/outside/inside/stav.pkg.stav",
            "E0702",
        ),
        (
            "parent/selected",
            "parent/outside/inside/stav.pkg.stav",
            "E0702",
        ),
    ];
    let results =
        cases.map(|(root, entry, _)| stav(&dir, &["check", "--root-dir", root, entry], ""));
    fs::set_permissions(parent, mode).unwrap();
    for ((root, entry, code), output) in cases.into_iter().zip(results) {
        assert!(
            output.starts_with("status: 1") && output.contains(code) && output.contains(entry),
            "{root}, {entry}: {output}"
        );
    }
}

#[cfg(unix)]
#[test]
fn confined_manifest_parent_steps_select_the_physical_directory() {
    use std::os::unix::fs::symlink;

    let dir = fixture(
        "confined_manifest_parent_steps",
        &[
            ("root/stav.pkg.stav", MANIFEST),
            ("root/a/stav.pkg.stav", "struct Root {}\n"),
            ("root/a/.git/stav.pkg.stav", MANIFEST),
            ("other/stav.pkg.stav", MANIFEST),
        ],
    );
    fs::create_dir(dir.join("root/a/b")).unwrap();
    symlink("a/b", dir.join("root/down")).unwrap();
    symlink("../root/a/b", dir.join("other/link")).unwrap();
    symlink("root", dir.join("selected")).unwrap();
    symlink("root", dir.join("separate")).unwrap();
    for (root, entry, expected) in [
        ("root", "root/down/../../stav.pkg.stav", "status: 0"),
        ("root", "root/down/../stav.pkg.stav", "E0724"),
        ("root", "root/down/../.git/stav.pkg.stav", "E0701"),
        ("root", "root/down/../..", "status: 0"),
        ("root", "./root/a/b/../../stav.pkg.stav", "status: 0"),
        ("other/../root", "other/../root/stav.pkg.stav", "status: 0"),
        ("root/down/..", "root/a/stav.pkg.stav", "E0724"),
        ("root/down/..", "root/down/../stav.pkg.stav", "E0724"),
        ("root/down/..", "root/stav.pkg.stav", "E0702"),
        (
            "root/down/../..",
            "root/down/../../stav.pkg.stav",
            "status: 0",
        ),
        ("selected", "selected/down/../../stav.pkg.stav", "status: 0"),
        ("selected/a/..", "selected/stav.pkg.stav", "status: 0"),
        ("selected/a/..", "separate/stav.pkg.stav", "E0702"),
        ("root", "other/link/../../stav.pkg.stav", "E0702"),
    ] {
        let output = stav(&dir, &["check", "--root-dir", root, entry], "");
        assert!(output.contains(expected), "{root}, {entry}: {output}");
    }
    let output = stav(
        &dir.join("other"),
        &["check", "--root-dir", "../root", "../root/stav.pkg.stav"],
        "",
    );
    assert!(output.starts_with("status: 0"), "{output}");
}

#[cfg(unix)]
#[test]
fn confined_manifest_read_errors_name_the_selected_file() {
    let dir = fixture("confined_manifest_read_errors", &[]);
    fs::create_dir_all(dir.join("root/bad")).unwrap();
    let entry = "root/bad/stav.pkg.stav";
    let data = dir.join("root/bytes");
    std::os::unix::fs::symlink("../bytes", dir.join(entry)).unwrap();
    let check = |reason| {
        let output = stav(&dir, &["check", "--root-dir", "root", entry], "");
        assert!(
            output.starts_with("status: 3")
                && output.contains(&format!("cannot read `{entry}`: {reason}")),
            "{output}"
        );
    };
    fs::write(&data, [0xff]).unwrap();
    check("not valid UTF-8");
    fs::File::create(&data)
        .unwrap()
        .set_len(stav::MAX_SOURCE_LEN as u64 + 1)
        .unwrap();
    check("it is larger than");
    fs::remove_file(&data).unwrap();
    check("no such file or directory");
    fs::rename(dir.join("root/bad"), dir.join("root/moved")).unwrap();
    check("no such file or directory");
}

#[cfg(unix)]
#[test]
fn manifest_links_respect_the_explicit_root() {
    use std::os::unix::fs::symlink;

    let dir = fixture(
        "manifest_links_respect_the_explicit_root",
        &[
            ("allowed/inside/stav.pkg.stav", "name = \"app\"\n"),
            ("outside/stav.pkg.stav", "name = \"app\"\n"),
        ],
    );
    symlink("../outside/stav.pkg.stav", dir.join("allowed/link.stav")).unwrap();
    symlink(
        "../allowed/inside/stav.pkg.stav",
        dir.join("outside/link.stav"),
    )
    .unwrap();
    symlink("../allowed/inside", dir.join("outside/package")).unwrap();
    symlink("../outside", dir.join("allowed/external")).unwrap();
    symlink("link.stav", dir.join("allowed/stav.pkg.stav")).unwrap();
    symlink("inside/stav.pkg.stav", dir.join("allowed/inside.stav")).unwrap();
    for entry in [
        "allowed/link.stav",
        "outside/link.stav",
        "outside/package",
        "outside/package/stav.pkg.stav",
        "allowed/external/link.stav",
        "allowed",
    ] {
        let output = stav(&dir, &["check", "--root-dir", "allowed", entry], "");
        assert!(
            output.starts_with("status: 1")
                && output.contains("E0702")
                && !output.contains("E0801"),
            "{entry}: {output}"
        );
    }
    let output = stav(
        &dir,
        &["check", "--root-dir", "allowed", "allowed/inside.stav"],
        "",
    );
    assert!(
        output.contains("E0801") && output.contains("allowed/inside.stav:1:1"),
        "{output}"
    );
}

#[test]
fn check_validates_the_manifest_before_host_or_lock_discovery() {
    let dir = fixture(
        "check_manifest",
        &[
            ("sub/stav.pkg.stav", MANIFEST),
            ("sub/stav.host.stav", "invalid"),
        ],
    );
    for entry in ["sub", "sub/stav.pkg.stav"] {
        let output = stav(&dir, &["check", entry], "");
        assert!(output.starts_with("status: 0"), "{output}");
    }
    for (source, code, location) in [
        ("name = \"app\"\n", "E0801", "1:1"),
        (
            "#! interface 1 stav 0.1.0\nfn f() -> Int = 1\n",
            "E0724",
            "2:1",
        ),
    ] {
        fs::write(dir.join("sub/stav.pkg.stav"), source).unwrap();
        for entry in ["sub", "sub/stav.pkg.stav"] {
            let output = stav(&dir, &["check", entry], "");
            assert!(
                output.contains(code) && output.contains(&format!("sub/stav.pkg.stav:{location}")),
                "{output}"
            );
        }
    }
}

#[test]
fn program_commands_reject_the_manifest_as_source() {
    let dir = fixture(
        "manifest_program_commands",
        &[("sub/stav.pkg.stav", "fn secret() -> Int = 42\n")],
    );
    assert_document_refusal(&dir, "./sub/stav.pkg.stav", "manifest");
}

fn assert_document_refusal(dir: &Path, entry: &str, kind: &str) {
    let load = format!(":load {entry}\n");
    let eval = format!("a package {kind} cannot be evaluated as a program");
    let load_message = format!("a package {kind} cannot be loaded as program source");
    for (command, stdin, status, message) in [
        (&["call", entry, "secret"][..], "", 2, eval.as_str()),
        (&["eval", entry], "", 2, eval.as_str()),
        (&["why", entry, "value"], "", 2, eval.as_str()),
        (&["repl"], load.as_str(), 1, load_message.as_str()),
    ] {
        let prefix = format!("status: {status}\n--- stdout\n--- stderr\n");
        let human = stav(dir, command, stdin);
        assert!(
            human.starts_with(&prefix)
                && human.contains("error[E0704]")
                && human.contains(message)
                && human.contains(entry),
            "{command:?} {human}"
        );
        let mut args = vec!["--message-format", "json"];
        args.extend_from_slice(command);
        let output = stav(dir, &args, stdin);
        let stderr = output.strip_prefix(&prefix).expect(&output);
        let diagnostic: serde_json::Value =
            serde_json::from_str(stderr).expect("document refusal must emit valid JSON on stderr");
        assert_eq!(diagnostic["code"], "E0704");
        let reason = diagnostic["message"]
            .as_str()
            .expect("document refusal diagnostic must contain a string message");
        assert!(
            reason.contains(message) && reason.contains(entry),
            "{args:?} {reason}"
        );
    }
}

#[cfg(unix)]
#[test]
fn manifest_aliases_are_data_at_cli_entry_points() {
    use std::os::unix::fs::symlink;

    let dir = fixture(
        "manifest_alias_entries",
        &[
            ("sub/stav.pkg.stav", MANIFEST),
            ("demo.config.stav", "struct Root { n: Int = 4 }\n"),
        ],
    );
    symlink("sub/stav.pkg.stav", dir.join("alias.stav")).unwrap();
    symlink("demo.config.stav", dir.join("second.stav")).unwrap();
    symlink("second.stav", dir.join("ordinary.stav")).unwrap();
    let output = stav(&dir, &["eval", "ordinary.stav"], "");
    assert!(
        output.starts_with("status: 0") && output.contains("\"n\": 4"),
        "{output}"
    );

    let output = stav(&dir, &["check", "alias.stav"], "");
    assert!(output.starts_with("status: 0"), "{output}");
    fs::write(dir.join("sub/stav.pkg.stav"), EDITOR).unwrap();
    let output = stav(&dir, &["check", "alias.stav"], "");
    assert!(
        output.contains("E0724") && output.contains("alias.stav:"),
        "{output}"
    );
    fs::remove_file(dir.join("sub/stav.pkg.stav")).unwrap();
    symlink("../demo.config.stav", dir.join("sub/stav.pkg.stav")).unwrap();
    let output = stav(&dir, &["check", "alias.stav"], "");
    assert!(
        output.contains("E0724") && output.contains("alias.stav:"),
        "{output}"
    );
    let output = stav(&dir, &["check", "sub/stav.pkg.stav"], "");
    assert!(output.contains("E0724"), "{output}");
    let output = stav(&dir, &["eval", "sub/stav.pkg.stav"], "");
    assert!(output.contains("package manifest"), "{output}");
    fs::write(dir.join("demo.config.stav"), [0xff]).unwrap();
    assert_document_refusal(&dir, "./alias.stav", "manifest");
}

#[cfg(unix)]
fn check_alias_reference(dir: &Path, statement: &str) -> String {
    fs::write(
        dir.join("main.stav"),
        format!("{statement}\nstruct Root {{}}\n"),
    )
    .expect("the fixture program must be writable");
    let output = stav(dir, &["check", "main.stav"], "");
    assert!(output.starts_with("status: 1\n"), "{statement} {output}");
    assert_eq!(output.matches("error[").count(), 1, "{statement} {output}");
    assert!(output.contains("error[E0701]"), "{statement} {output}");
    output
}

#[cfg(unix)]
#[test]
fn imports_and_includes_reject_a_manifest_alias() {
    let dir = fixture(
        "manifest_alias_import",
        &[("sub/demo.config.stav", "let n = 1\n")],
    );
    std::os::unix::fs::symlink("demo.config.stav", dir.join("sub/stav.pkg.stav")).unwrap();
    std::os::unix::fs::symlink("sub/stav.pkg.stav", dir.join("alias.stav")).unwrap();
    for statement in ["import \"./alias.stav\" as lib", "include \"./alias.stav\""] {
        let output = check_alias_reference(&dir, statement);
        assert!(
            output.contains("cannot read `alias.stav`") && output.contains("package manifest"),
            "{output}"
        );
    }
}

#[cfg(unix)]
#[test]
fn legacy_aliases_get_migration_guidance_before_program_reads() {
    use std::os::unix::fs::symlink;

    let dir = fixture(
        "legacy_alias_program",
        &[("old/program.stav", "struct Root {}\n")],
    );
    symlink("program.stav", dir.join("old/stav.pkg")).unwrap();
    symlink("old/stav.pkg", dir.join("alias.stav")).unwrap();
    for (args, input) in [
        (&["check", "alias.stav"][..], ""),
        (&["eval", "alias.stav"], ""),
        (&["why", "alias.stav", "n"], ""),
        (&["call", "alias.stav", "f"], ""),
        (&["fmt", "--check", "alias.stav"], ""),
        (&["repl"], ":load alias.stav\n"),
    ] {
        let output = stav(&dir, args, input);
        assert!(
            !output.starts_with("status: 0")
                && output.contains("old/stav.pkg")
                && output.contains("stav fetch"),
            "{args:?} {output}"
        );
    }
    for statement in ["import \"./alias.stav\" as p", "include \"./alias.stav\""] {
        let output = check_alias_reference(&dir, statement);
        assert!(
            output.contains("cannot read `alias.stav`")
                && output.contains("old/stav.pkg` was renamed to `stav.pkg.stav`"),
            "{output}"
        );
    }
}

#[test]
fn fmt_descends_into_explicit_directories_with_manifest_names() {
    let dir = fixture("fmt_reserved_directory", &[]);
    for name in ["stav.pkg", "stav.pkg.stav"] {
        let child = dir.join(name).join("demo.config.stav");
        fs::create_dir(dir.join(name)).unwrap();
        fs::write(&child, "n=1\n").unwrap();
        let output = stav(&dir, &["fmt", name], "");
        assert!(output.starts_with("status: 0"), "{output}");
        assert_eq!(fs::read_to_string(child).unwrap(), "n = 1\n");
    }
}

#[test]
fn package_discovery_ignores_uppercase_manifest_names() {
    let dir = fixture("uppercase_manifest_names", &[]);
    for (folder, name) in [("legacy", "STAV.PKG"), ("current", "STAV.PKG.stav")] {
        let package = dir.join(folder);
        fs::create_dir(&package).unwrap();
        fs::write(package.join(name), MANIFEST).unwrap();
        fs::write(package.join("main.stav"), "struct Root {}\n").unwrap();

        let check = stav(&package, &["check", "."], "");
        assert!(
            !check.starts_with("status: 0") && !check.contains("was renamed"),
            "{check}"
        );
        let check = stav(&package, &["check", "main.stav"], "");
        assert!(check.starts_with("status: 0"), "{check}");
        let fetch = stav(&dir, &["fetch", folder], "");
        assert!(!fetch.starts_with("status: 0"), "{fetch}");
        let mut names: Vec<_> = fs::read_dir(&package)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, [name, "main.stav"]);
        assert_eq!(fs::read(package.join(name)).unwrap(), MANIFEST.as_bytes());
    }
    let source = "current/STAV.PKG.stav";
    fs::write(dir.join(source), "struct Root { n: Int = 42 }\n").unwrap();
    for path in [source, "current/stav.pkg.stav"] {
        if dir.join(path).is_file() {
            let result = stav(&dir, &["eval", path], "");
            assert!(
                result.starts_with("status: 0") && result.contains("\"n\": 42"),
                "{result}"
            );
        }
    }
}

#[test]
fn program_diagnostics_keep_the_selected_entry_spelling() {
    let dir = fixture(
        "selected_entry_spelling",
        &[("current/STAV.PKG.stav", "struct Root { n: Int = false }\n")],
    );
    for name in ["STAV.PKG.stav", "stav.pkg.stav"] {
        let requested = format!("current/{name}");
        if !dir.join(&requested).is_file() {
            continue;
        }
        let path = requested.as_str();
        let shown = Path::new("current").join(name);
        for args in [
            vec!["check", path],
            vec!["eval", path],
            vec!["why", path, "n"],
            vec!["call", path, "f"],
        ] {
            let output = stav(&dir, &args, "");
            assert!(output.starts_with("status: 1\n"), "{args:?} {output}");
            assert!(output.contains("error[E0401]"), "{args:?} {output}");
            assert!(
                output.contains(&format!("{}:1:24", shown.display())),
                "{args:?} {output}"
            );
        }
    }
}

#[test]
fn oversized_program_reports_the_selected_entry_spelling() {
    let dir = fixture(
        "oversized_entry_spelling",
        &[(
            "current/STAV.PKG.stav",
            &" ".repeat(stav::MAX_SOURCE_LEN + 1),
        )],
    );
    for name in ["STAV.PKG.stav", "stav.pkg.stav"] {
        let requested = format!("current/{name}");
        if !dir.join(&requested).is_file() {
            continue;
        }
        let shown = Path::new("current").join(name);
        let message = format!("`{}` is larger than 4 MiB", shown.display());
        let human = stav(&dir, &["check", &requested], "");
        assert!(human.starts_with("status: 1\n"), "{human}");
        assert!(
            human.contains(&format!("error[E0706]: {message}")),
            "{human}"
        );
        let json = stav(&dir, &["check", "--message-format", "json", &requested], "");
        assert!(json.starts_with("status: 1\n"), "{json}");
        let diagnostic: serde_json::Value =
            serde_json::from_str(json.split_once("--- stderr\n").unwrap().1).unwrap();
        assert_eq!(diagnostic["code"], "E0706");
        assert_eq!(diagnostic["message"], message);
        assert_eq!(diagnostic["labels"].as_array().unwrap().len(), 0);
    }
}

#[test]
fn the_size_limit_of_source_files_is_an_option_of_check_and_eval() {
    let large = format!("struct Root {{ n: Int = 1 }}\n#{}\n", "x".repeat(5 << 20));
    let hosted = format!("#! host editor\nname = \"a\"\n#{}\n", "x".repeat(5 << 20));
    let dir = fixture(
        "the_size_limit_of_source_files_is_an_option_of_check_and_eval",
        &[
            ("app.stav", &large),
            ("data/stav/hosts/editor.stav", EDITOR),
            ("repo/.jj/repo", ""),
            ("repo/editor.stav", &hosted),
        ],
    );
    let size = large.len().to_string();
    for args in [
        &["check", "--max-source-size", &size, "app.stav"][..],
        &["check", "--max-source-size", "5121KiB", "app.stav"],
        &["check", "--max-source-size=16MiB", "repo/editor.stav"],
        &["eval", "--max-source-size", "1GiB", "app.stav"],
    ] {
        let output = stav(&dir, args, "");
        assert!(output.starts_with("status: 0\n"), "{args:?} {output}");
    }
    assert_snapshot!(stav(&dir, &["check", "app.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0706]: `app.stav` is larger than 4 MiB
     = help: split the file, or raise the limit with `--max-source-size`
    ");
    assert_snapshot!(stav(&dir, &["check", "repo/editor.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0706]: `repo/editor.stav` is larger than 4 MiB
     = help: split the file, or raise the limit with `--max-source-size`
    ");
    assert_snapshot!(stav(&dir, &["eval", "--max-source-size", "5000KiB", "app.stav"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0706]: `app.stav` is larger than 5000 KiB
     = help: split the file, or raise the limit with `--max-source-size`
    ");
    assert_snapshot!(stav(&dir, &["why", "app.stav", "n"], ""), @r"
    status: 1
    --- stdout
    --- stderr
    error[E0706]: `app.stav` is larger than 4 MiB
     = help: split the file
    ");
    let fix = stav(&dir, &["fix", "app.stav", "--edition", "1"], "");
    assert!(fix.contains(" = help: split the file\n"), "{fix}");
}

#[test]
fn the_size_limit_of_source_files_covers_a_file_that_supplies_labels() {
    let interface = "#! interface 1 stav 0.1.0\n#! root Team\n#! symbol Person person words\n#! values-from Person labels ../people.stav person\n\nstruct Team { lead: Person, people: Map<Str, P> = {} block person }\nstruct P {}\n";
    let people = format!("person ada {{}}\n#{}\n", "x".repeat(5 << 20));
    let dir = fixture(
        "the_size_limit_of_source_files_covers_a_file_that_supplies_labels",
        &[
            (".jj/repo", ""),
            ("people.stav", &people),
            ("interface/team.stav", interface),
            (
                "app/main.stav",
                "#! host ../interface/team.stav\ninclude \"../people.stav\"\nlead = ada\n",
            ),
        ],
    );
    let check = |size: &str, file: &str| {
        let args = ["check", "--max-source-size", size, file];
        stav(&dir, &args, "")
    };
    for file in ["app/main.stav", "interface/team.stav"] {
        let accepted = check("16MiB", file);
        assert!(accepted.starts_with("status: 0\n"), "{accepted}");
        let refused = check("1KiB", file);
        assert!(refused.contains("error[E0727]"), "{refused}");
    }
    let refused = check("1KiB", "interface/team.stav");
    let reason = "`../people.stav` cannot be read: it is larger than 1 KiB";
    assert!(refused.contains(reason), "{refused}");
}

#[test]
fn the_size_limit_of_source_files_refuses_anything_but_a_size() {
    let files = [("app.stav", "struct Root {}\n")];
    let dir = fixture("the_size_limit_refuses_anything_but_a_size", &files);
    for size in [
        "",
        "MiB",
        "-1",
        "+1",
        "1.5MiB",
        "1 MiB",
        "1MB",
        "1mib",
        "1M",
        "1_000",
        "0x10",
        "all",
        "99999999999999999999",
        "99999999999GiB",
    ] {
        for command in ["check", "eval"] {
            let option = format!("--max-source-size={size}");
            let output = stav(&dir, &[command, &option, "app.stav"], "");
            assert!(output.starts_with("status: 2\n"), "{size} {output}");
            assert!(!output.contains("unexpected argument"), "{size} {output}");
        }
    }
}

#[test]
fn why_shows_the_selected_entry_spelling_for_a_contribution() {
    let dir = fixture(
        "why_entry_spelling",
        &[("current/STAV.PKG.stav", "struct Root { n: Int = 1 }\n")],
    );
    for name in ["STAV.PKG.stav", "stav.pkg.stav"] {
        let requested = format!("current/{name}");
        if !dir.join(&requested).is_file() {
            continue;
        }
        let output = stav(&dir, &["why", &requested, "n"], "");
        assert!(output.starts_with("status: 0\n"), "{output}");
        let shown = Path::new("current").join(name);
        assert!(
            output.contains(&format!("{}:1:", shown.display())),
            "{output}"
        );
    }
}

#[test]
fn json_labels_keep_the_selected_entry_and_imported_file_spellings() {
    let duplicates = "let n = 1\nlet n = 2\n";
    let dir = fixture(
        "selected_label_spelling",
        &[
            (
                "STAV.PKG.stav",
                &format!("import \"./lib/STAV.PKG.stav\" as lib\nstruct Root {{}}\n{duplicates}"),
            ),
            ("lib/STAV.PKG.stav", duplicates),
        ],
    );
    for entry in ["STAV.PKG.stav", "stav.pkg.stav"] {
        if !dir.join(entry).is_file() {
            continue;
        }
        let output = stav(&dir, &["check", "--message-format", "json", entry], "");
        assert!(output.starts_with("status: 1\n"), "{output}");
        let mut files = Vec::new();
        for line in output.lines().filter(|line| line.starts_with('{')) {
            let diagnostic: serde_json::Value = serde_json::from_str(line).unwrap();
            assert_eq!(diagnostic["code"], "E0306", "{output}");
            let labels = diagnostic["labels"].as_array().unwrap();
            assert_eq!(labels.len(), 2, "{output}");
            assert_eq!(labels[0]["primary"], true);
            assert_eq!(labels[1]["primary"], false);
            assert_eq!(labels[0]["file"], labels[1]["file"]);
            files.push(PathBuf::from(labels[0]["file"].as_str().unwrap()));
        }
        files.sort();
        let mut expected = [PathBuf::from(entry), Path::new("lib").join("STAV.PKG.stav")];
        expected.sort();
        assert_eq!(files, expected, "{output}");
    }
}

#[test]
fn fetch_preserves_an_occupied_case_alias_of_the_destination() {
    let dir = fixture(
        "occupied_case_alias",
        &[("stav.pkg", MANIFEST), ("STAV.PKG.stav", "ordinary source")],
    );
    if !dir.join("stav.pkg.stav").is_file() {
        return;
    }
    let output = stav(&dir, &["fetch", "."], "");
    assert_manifest_conflict(&output);
    let names: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    for name in ["stav.pkg", "STAV.PKG.stav"] {
        assert!(names.iter().any(|stored| stored == name), "{names:?}");
    }
    assert!(!dir.join("stav.lock.stav").exists());
    assert_eq!(fs::read_to_string(dir.join("stav.pkg")).unwrap(), MANIFEST);
    assert_eq!(
        fs::read_to_string(dir.join("STAV.PKG.stav")).unwrap(),
        "ordinary source"
    );
}

#[cfg(unix)]
fn link_case_variants(path: &Path) {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("the fixture has an ASCII entry name");
    let mut variants = vec![name.to_ascii_uppercase()];
    for (i, byte) in name.bytes().enumerate() {
        if byte.is_ascii_lowercase() {
            let mut variant = name.to_owned();
            variant[i..=i].make_ascii_uppercase();
            variants.push(variant);
        }
    }
    for variant in variants {
        let alias = path.with_file_name(variant);
        if alias.symlink_metadata().is_err() {
            fs::hard_link(path, alias).expect("the fixture supports hard links");
        }
    }
}

#[cfg(unix)]
#[test]
fn ambiguous_manifest_spellings_refuse_check_eval_and_formatting() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let source = "struct Root { n: Int =  42 }\n";
    let dir = fixture(
        "ambiguous_manifest_selections",
        &[
            ("sub/stav.pkg.stav", source),
            (
                "main.stav",
                "import \"./linked.stav\" as lib\nstruct Root {}\n",
            ),
        ],
    );
    let sub = dir.join("sub");
    let exact = sub.join("stav.pkg.stav");
    let upper = "sub/STAV.PKG.STAV";
    if dir.join(upper).exists() {
        return;
    }
    link_case_variants(&exact);
    let unicode = "sub/ſtav.pkg.stav";
    fs::hard_link(&exact, dir.join(unicode)).unwrap();
    fs::hard_link(&exact, sub.join("demo.config.stav")).unwrap();
    symlink(upper, dir.join("linked.stav")).unwrap();

    let check = |path| stav(&dir, &["check", "--root-dir", ".", path], "");
    for path in [upper, unicode] {
        assert!(check(path).starts_with("status: 0"));
    }
    let permissions = sub.metadata().unwrap().permissions();
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o111)).unwrap();
    let denied = fs::read_dir(&sub).is_err();
    let outputs = denied.then(|| {
        [upper, unicode, "linked.stav"].map(|path| {
            [
                check(path),
                stav(&dir, &["eval", path], ""),
                stav(&dir, &["fmt", path], ""),
            ]
        })
    });
    let imported = check("main.stav");
    let ordinary = check("sub/demo.config.stav");
    let manifest = check("sub/stav.pkg.stav");
    fs::set_permissions(&sub, permissions).unwrap();
    if let Some(outputs) = outputs {
        for (commands, selected) in outputs.into_iter().zip([upper, unicode, upper]) {
            for output in commands {
                assert!(
                    !output.starts_with("status: 0")
                        && output.contains(selected)
                        && output.contains("ambiguous")
                        && output.contains("exact name `stav.pkg.stav`")
                        && output.contains("allow directory listing"),
                    "{output}"
                );
            }
        }
        assert!(
            imported.contains("E0701") && imported.contains("ambiguous"),
            "{imported}"
        );
    }
    assert!(ordinary.starts_with("status: 0"), "{ordinary}");
    assert!(manifest.contains("E0724"), "{manifest}");
    assert_eq!(fs::read_to_string(exact).unwrap(), source);
}

#[cfg(unix)]
#[test]
fn a_link_to_an_ambiguous_cached_manifest_cannot_select_the_local_schema() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = fixture("ambiguous_cached_manifest", &[]);
    let tree = dir.join("cache/stav/pkgs").join(format!("b3-{A_HASH}"));
    fs::create_dir_all(&tree).unwrap();
    let cached = tree.join("stav.pkg.stav");
    let upper = tree.join("STAV.PKG.STAV");
    fs::write(
        &cached,
        "name = \"app\"\nversion = \"1\"\ndeps.b.path = \"../b\"\n",
    )
    .unwrap();
    if upper.exists() {
        return;
    }
    link_case_variants(&cached);
    symlink(&upper, dir.join("stav.pkg.stav")).unwrap();
    let permissions = tree.metadata().unwrap().permissions();
    fs::set_permissions(&tree, fs::Permissions::from_mode(0o111)).unwrap();
    let denied = fs::read_dir(&tree).is_err();
    let output = stav(&dir, &["check", "."], "");
    fs::set_permissions(&tree, permissions).unwrap();
    if denied {
        assert!(
            output.contains("E0701")
                && output.contains("ambiguous")
                && output.contains("STAV.PKG.STAV"),
            "{output}"
        );
    }
    let output = stav(&dir, &["check", "."], "");
    assert!(output.starts_with("status: 0"), "{output}");
}

#[cfg(unix)]
#[test]
fn an_unverified_legacy_name_requires_manual_verification() {
    use std::os::unix::fs::PermissionsExt;

    let dir = fixture(
        "unverified_legacy",
        &[
            ("app/stav.pkg", MANIFEST),
            ("app/main.stav", "struct Root {}\n"),
        ],
    );
    let app = dir.join("app");
    let legacy = app.join("stav.pkg");
    link_case_variants(&legacy);
    let permissions = app.metadata().unwrap().permissions();
    fs::set_permissions(&app, fs::Permissions::from_mode(0o311)).unwrap();
    let denied = fs::read_dir(&app).is_err();
    let results = denied.then(|| {
        [
            ["check", "app"],
            ["check", "app/main.stav"],
            ["check", "app/stav.pkg"],
            ["fetch", "app"],
        ]
        .map(|args| stav(&dir, &args, ""))
    });
    fs::set_permissions(&app, permissions).unwrap();
    if let Some(results) = results {
        for output in results {
            assert!(
                !output.starts_with("status: 0")
                    && output.contains("Verify the stored name")
                    && output.contains("stav.pkg.stav"),
                "{output}"
            );
            assert!(
                !output.contains("move the conflicting") && !output.contains("move this entry"),
                "{output}"
            );
        }
        assert_eq!(fs::read_to_string(legacy).unwrap(), MANIFEST);
        assert!(!app.join("stav.pkg.stav").exists());
        assert!(!app.join("stav.lock.stav").exists());
    }
}

#[cfg(unix)]
#[test]
fn locked_cache_reads_work_without_directory_listings() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    for legacy in [false, true] {
        let dir = package_project(
            &format!("unlisted_cache_{legacy}"),
            true,
            &a_lock("https://example.com/a.tar.gz"),
        );
        let cache = dir.join("cache/stav/pkgs");
        let tree = cache.join(format!("b3-{A_HASH}"));
        let storage = dir.join("storage");
        fs::rename(&tree, &storage).unwrap();
        symlink(&storage, &tree).unwrap();
        // Directory entries cannot be hard linked. All spellings point to the same symlink.
        link_case_variants(&tree);
        let current = storage.join("stav.pkg.stav");
        if legacy {
            let old = storage.join("stav.pkg");
            fs::rename(&current, &old).unwrap();
            link_case_variants(&old);
        } else {
            link_case_variants(&current);
        }
        let permissions = [&cache, &storage].map(|dir| dir.metadata().unwrap().permissions());
        for dir in [&cache, &storage] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o111)).unwrap();
        }
        let results = [["check", "main.stav"], ["fetch", "."]].map(|args| stav(&dir, &args, ""));
        for (dir, mode) in [&cache, &storage].into_iter().zip(permissions) {
            fs::set_permissions(dir, mode).unwrap();
        }
        for output in results {
            if legacy {
                assert!(
                    output.contains("E0721") && output.contains("stav fetch --update a"),
                    "{output}"
                );
                assert!(!output.contains("remove `"), "{output}");
            } else {
                assert!(output.starts_with("status: 0"), "{output}");
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_locked_tree_lookup_error_is_reported_by_check_and_fetch() {
    let dir = package_project(
        "cache_tree_lookup_error",
        false,
        &a_lock("https://example.com/a.tar.gz"),
    );
    let cache = dir.join("cache/stav/pkgs");
    fs::create_dir_all(&cache).unwrap();
    let name = format!("b3-{A_HASH}");
    std::os::unix::fs::symlink(&name, cache.join(&name)).unwrap();
    for args in [["check", "main.stav"], ["fetch", "."]] {
        let output = stav(&dir, &args, "");
        assert!(
            !output.starts_with("status: 0") && output.contains(&name) && !output.contains("E0721"),
            "{output}"
        );
    }
}

#[cfg(unix)]
#[test]
fn check_reads_a_package_in_a_search_only_directory() {
    use std::os::unix::fs::PermissionsExt;

    let dir = fixture(
        "search_only_package",
        &[
            ("app/stav.pkg.stav", MANIFEST),
            ("app/main.stav", "struct Root {}\n"),
            ("app/stav.lock.stav", "format = 1\npackages = exact({})\n"),
        ],
    );
    let app = dir.join("app");
    let uppercase = app.join("STAV.PKG.STAV");
    if uppercase.exists() {
        return;
    }
    let permissions = app.metadata().unwrap().permissions();
    for with_uppercase in [false, true] {
        if with_uppercase {
            fs::write(&uppercase, "ordinary source").unwrap();
        }
        fs::set_permissions(&app, fs::Permissions::from_mode(0o111)).unwrap();
        let results = ["app", "app/stav.pkg.stav", "app/main.stav"]
            .map(|entry| stav(&dir, &["check", entry], ""));
        fs::set_permissions(&app, permissions.clone()).unwrap();
        for output in results {
            assert!(output.starts_with("status: 0"), "{output}");
        }
    }
}

#[cfg(unix)]
#[test]
fn fetch_reads_and_migrates_exact_names_without_listing_the_package() {
    use std::os::unix::fs::PermissionsExt;

    let dir = fixture(
        "write_search_package",
        &[("app/stav.pkg", MANIFEST), ("app/stav.lock", "invalid")],
    );
    let app = dir.join("app");
    if app.join("STAV.PKG").exists() {
        return;
    }
    for name in ["STAV.PKG", "STAV.PKG.STAV"] {
        fs::write(app.join(name), "ordinary source").unwrap();
    }
    let supported = supports_exclusive_rename(&app);
    let permissions = app.metadata().unwrap().permissions();
    fs::set_permissions(&app, fs::Permissions::from_mode(0o311)).unwrap();
    // The invalid lock reports when each fetch has finished reading the manifest.
    let results = [(); 2].map(|()| stav(&dir, &["fetch", "app"], ""));
    fs::set_permissions(&app, permissions).unwrap();
    for output in results {
        if !supported {
            assert_manual_migration(&output, &app, MANIFEST);
            continue;
        }
        assert!(
            output.contains("E0723") && output.contains("stav.lock"),
            "{output}"
        );
    }
    if supported {
        assert!(!app.join("stav.pkg").exists());
        assert_eq!(
            fs::read_to_string(app.join("stav.pkg.stav")).unwrap(),
            MANIFEST
        );
    }
    for name in ["STAV.PKG", "STAV.PKG.STAV"] {
        assert_eq!(
            fs::read_to_string(app.join(name)).unwrap(),
            "ordinary source"
        );
    }
}

#[cfg(unix)]
#[test]
fn distinct_uppercase_source_in_a_search_only_directory_evaluates_and_imports() {
    use std::os::unix::fs::PermissionsExt;

    let dir = fixture(
        "search_only_manifest_directory",
        &[
            ("sub/stav.pkg.stav", MANIFEST),
            (
                "main.stav",
                "import \"./sub/STAV.PKG.stav\" as lib\nstruct Root { n: Int = lib.answer }\n",
            ),
        ],
    );
    let sub = dir.join("sub");
    let entry = "sub/STAV.PKG.stav";
    if dir.join(entry).is_file() {
        return;
    }
    fs::write(
        dir.join(entry),
        "let answer = 42\nstruct Root { n: Int = answer }\n",
    )
    .unwrap();
    let permissions = sub.metadata().unwrap().permissions();
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o111)).unwrap();
    let results =
        [entry, "main.stav"].map(|path| stav(&dir, &["eval", "--root-dir", ".", path], ""));
    fs::set_permissions(sub, permissions).unwrap();
    assert!(
        results
            .iter()
            .all(|output| output.starts_with("status: 0") && output.contains("\"n\": 42")),
        "direct evaluation:\n{}\nimport:\n{}",
        results[0],
        results[1]
    );
}

#[test]
fn check_uses_the_manifest_schema_for_filesystem_case_aliases() {
    let program = "struct Root {}\n";
    let dir = fixture(
        "manifest_case_alias",
        &[
            ("sub/stav.pkg.stav", program),
            ("sub/demo.config.stav", program),
        ],
    );
    let check = |name| stav(&dir, &["check", "--root-dir", ".", name], "");
    assert!(check("sub/demo.config.stav").starts_with("status: 0"));
    let variant = "sub/STAV.PKG.stav";
    if dir.join(variant).exists() {
        let output = check(variant);
        assert!(
            output.contains("E0724") && output.contains(variant),
            "{output}"
        );
    } else {
        fs::write(dir.join(variant), program).unwrap();
        let output = check(variant);
        assert!(output.starts_with("status: 0"), "{output}");
    }
    let output = check("sub/stav.pkg.stav");
    assert!(output.contains("E0724"), "{output}");
}

#[cfg(unix)]
#[test]
fn legacy_lookup_errors_preserve_the_cause_and_rename() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = fixture(
        "legacy_lookup_errors",
        &[
            ("pkg/main.stav", "struct Root {}\n"),
            ("pkg/private/data", MANIFEST),
        ],
    );
    let package = dir.join("pkg");
    let old = package.join("stav.pkg");
    symlink("loop", package.join("loop")).unwrap();
    symlink("pkg/stav.pkg", dir.join("alias.stav")).unwrap();
    for target in ["loop", "main.stav/child", "private/data"] {
        symlink(target, &old).unwrap();
        let private = package.join("private");
        let permissions = private.metadata().unwrap().permissions();
        if target == "private/data" {
            fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
        }
        if let Err(error) = old.metadata() {
            let cause = error.kind().to_string();
            let os_cause = error.to_string();
            for (args, input) in [
                (&["check", "pkg/stav.pkg"][..], ""),
                (&["check", "alias.stav"], ""),
                (&["fmt", "--check", "pkg/stav.pkg"], ""),
                (&["fmt", "alias.stav"], ""),
                (&["eval", "pkg/stav.pkg"], ""),
                (&["why", "pkg/stav.pkg", "n"], ""),
                (&["call", "pkg/stav.pkg", "f"], ""),
                (&["repl"], ":load pkg/stav.pkg\n"),
                (&["check", "pkg"], ""),
                (&["check", "pkg/main.stav"], ""),
                (&["fetch", "pkg"], ""),
            ] {
                let output = stav(&dir, args, input);
                assert!(
                    !output.starts_with("status: 0")
                        && (output.contains(&cause) || output.contains(&os_cause))
                        && output.contains("pkg/stav.pkg` was renamed to `stav.pkg.stav`")
                        && !output.contains("broken symbolic link")
                        && !output.contains("move this entry aside"),
                    "{target} {args:?} {output}"
                );
            }
        } else {
            assert_eq!(target, "private/data");
        }
        fs::set_permissions(private, permissions).unwrap();
        assert_eq!(fs::read_link(&old).unwrap(), Path::new(target));
        assert!(!package.join("stav.pkg.stav").try_exists().unwrap());
        fs::remove_file(&old).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn legacy_lookup_errors_preserve_cache_and_conflict_diagnostics() {
    let dir = fixture(
        "legacy_lookup_conflicts",
        &[("local/stav.pkg.stav", MANIFEST)],
    );
    fs::create_dir_all(dir.join(CACHE_TREE)).unwrap();
    for (parent, guidance) in [
        ("local", "is occupied"),
        (CACHE_TREE, "cannot migrate a cached package"),
    ] {
        let selected = format!("{parent}/stav.pkg");
        let old = dir.join(&selected);
        std::os::unix::fs::symlink("stav.pkg", &old).unwrap();
        let cause = old.metadata().unwrap_err().kind().to_string();
        let output = stav(&dir, &["check", &selected], "");
        assert!(
            output.contains(&cause) && output.contains("was renamed") && output.contains(guidance),
            "{output}"
        );
        if parent == "local" {
            assert_manifest_conflict(&output);
            let output = stav(&dir, &["fetch", parent], "");
            assert!(
                output.contains(&cause) && output.contains(&selected),
                "{output}"
            );
            assert_manifest_conflict(&output);
        }
    }
}

#[cfg(unix)]
#[test]
fn legacy_lookup_errors_keep_unverified_spelling_and_conflict_guidance() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = fixture("legacy_unverified_loop", &[]);
    let package = dir.join("pkg");
    fs::create_dir(&package).unwrap();
    let old = package.join("stav.pkg");
    symlink("stav.pkg", &old).unwrap();
    link_case_variants(&old);
    symlink("pkg/stav.pkg", dir.join("alias.stav")).unwrap();
    let cause = old.metadata().unwrap_err().kind().to_string();
    let destination = package.join("stav.pkg.stav");
    let permissions = package.metadata().unwrap().permissions();
    for occupied in [false, true] {
        if occupied {
            symlink("missing", &destination).unwrap();
        }
        fs::set_permissions(&package, fs::Permissions::from_mode(0o311)).unwrap();
        let results = fs::read_dir(&package).is_err().then(|| {
            [
                (["check", "pkg/stav.pkg"], "pkg/stav.pkg"),
                (["check", "alias.stav"], "alias.stav"),
                (["fetch", "pkg"], "pkg/stav.pkg"),
                (["check", "pkg"], "pkg/stav.pkg"),
            ]
            .into_iter()
            .filter(|(args, _)| !occupied || *args != ["check", "pkg"])
            .map(|(args, path)| (stav(&dir, &args, ""), path))
            .collect::<Vec<_>>()
        });
        fs::set_permissions(&package, permissions.clone()).unwrap();
        if let Some(results) = results {
            for (output, path) in results {
                assert!(
                    !output.starts_with("status: 0")
                        && output.contains(&format!("cannot read `{path}`: {cause}"))
                        && output.contains("permission denied")
                        && output.contains("Verify the stored name is exactly `stav.pkg`")
                        && !output.contains("was renamed"),
                    "{output}"
                );
                if occupied {
                    assert_manifest_conflict(&output);
                }
            }
        }
        assert_eq!(fs::read_link(&old).unwrap(), Path::new("stav.pkg"));
        if occupied {
            assert_eq!(fs::read_link(&destination).unwrap(), Path::new("missing"));
        } else {
            assert!(destination.symlink_metadata().is_err());
        }
        assert!(!package.join("stav.lock.stav").exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn legacy_lookup_errors_keep_an_inaccessible_destination() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = fixture("legacy_destination_lookup", &[]);
    let package = dir.join("pkg");
    fs::create_dir(&package).unwrap();
    let old = package.join("stav.pkg");
    symlink("stav.pkg", &old).unwrap();
    link_case_variants(&old);
    // Both names use the same parent. Only the longer name exceeds the lookup limit.
    let padding = nix::libc::PATH_MAX as usize - dir.as_os_str().len() - "/pkg/stav.pkg".len() - 1;
    let parent = format!("{}/{}pkg", dir.display(), "/".repeat(padding));
    let selected = format!("{parent}/stav.pkg");
    let destination = format!("{parent}/stav.pkg.stav");
    let cause = Path::new(&selected).metadata().unwrap_err().kind();
    let dest_error = Path::new(&destination).symlink_metadata().unwrap_err();
    assert_eq!(dest_error.raw_os_error(), Some(nix::libc::ENAMETOOLONG));
    let permissions = package.metadata().unwrap().permissions();
    for search_only in [false, true] {
        if search_only {
            fs::set_permissions(&package, fs::Permissions::from_mode(0o311)).unwrap();
        }
        let unverified = fs::read_dir(&package).is_err();
        let [check, fetch] = [["check", selected.as_str()], ["fetch", parent.as_str()]]
            .map(|args| stav(&dir, &args, ""));
        fs::set_permissions(&package, permissions.clone()).unwrap();
        assert!(
            fetch.starts_with(if unverified { "status: 1" } else { "status: 3" }),
            "{fetch}"
        );
        for output in [check, fetch] {
            assert!(
                output.contains(&format!("cannot read `{selected}`: {cause}"))
                    && output.contains(&format!(
                        "cannot read `{destination}`: {}",
                        dest_error.kind()
                    )),
                "{output}"
            );
            if unverified {
                assert!(
                    output.contains("permission denied")
                        && output.contains("Verify the stored name is exactly `stav.pkg`")
                        && !output.contains("was renamed"),
                    "{output}"
                );
            } else {
                assert!(
                    output.contains("was renamed to `stav.pkg.stav`"),
                    "{output}"
                );
            }
        }
    }
    assert_eq!(
        fs::read_link(dir.join("pkg/stav.pkg")).unwrap(),
        Path::new("stav.pkg")
    );
    assert!(!dir.join("pkg/stav.pkg.stav").exists());
}

#[cfg(unix)]
#[test]
fn denied_lookups_without_a_visible_legacy_entry_only_report_the_cause() {
    use std::os::unix::fs::PermissionsExt;

    let dir = fixture("denied_package_lookup", &[("pkg/STAV.PKG", MANIFEST)]);
    let package = dir.join("pkg");
    let permissions = package.metadata().unwrap().permissions();
    fs::set_permissions(&package, fs::Permissions::from_mode(0o000)).unwrap();
    let results = package
        .join("stav.pkg")
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
        .then(|| {
            [
                ["check", "pkg/stav.pkg"],
                ["fmt", "pkg/stav.pkg"],
                ["fetch", "pkg"],
            ]
            .map(|args| stav(&dir, &args, ""))
        });
    fs::set_permissions(package, permissions).unwrap();
    if let Some(results) = results {
        for output in results {
            assert!(
                output.to_ascii_lowercase().contains("permission denied")
                    && !output.contains("stav.pkg.stav"),
                "{output}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn a_legacy_lookup_through_an_extra_link_preserves_the_selected_path_error() {
    use std::os::unix::fs::symlink;

    let dir = fixture("legacy_alias_limit", &[("pkg/src", MANIFEST)]);
    symlink("src", dir.join("pkg/stav.pkg")).unwrap();
    symlink(dir.join("pkg/stav.pkg"), dir.join("alias")).unwrap();
    symlink(".", dir.join("hop")).unwrap();
    let Some((entry, cause)) = (0..64).find_map(|hops| {
        let path = dir.join(format!("{}alias", "hop/".repeat(hops)));
        path.symlink_metadata().ok()?;
        let cause = path.metadata().err()?.kind().to_string();
        Some((path.display().to_string(), cause))
    }) else {
        return;
    };
    for args in [&["check", &entry][..], &["fmt", "--check", &entry]] {
        let output = stav(&dir, args, "");
        assert!(
            output.contains(&format!("cannot read `{entry}`: {cause}"))
                && output.contains("pkg/stav.pkg` was renamed to `stav.pkg.stav`"),
            "{output}"
        );
    }
}

#[cfg(unix)]
#[test]
fn failed_ordinary_case_variant_lookups_keep_the_read_error() {
    let dir = fixture("ordinary_lookup_error", &[]);
    let entry = "STAV.PKG";
    std::os::unix::fs::symlink(entry, dir.join(entry)).unwrap();
    let cause = dir.join(entry).metadata().unwrap_err().kind().to_string();
    for args in [&["check", entry][..], &["fmt", "--check", entry]] {
        let output = stav(&dir, args, "");
        assert!(
            !output.starts_with("status: 0")
                && output.contains(&cause)
                && !output.contains("was renamed"),
            "{args:?} {output}"
        );
    }
}

#[cfg(unix)]
#[test]
fn disk_commands_report_the_selected_missing_path_and_only_verified_renames() {
    use std::os::unix::fs::symlink;

    let dir = fixture("missing_manifest_targets", &[]);
    fs::create_dir(dir.join("old")).unwrap();
    symlink("old/stav.pkg", dir.join("alias.stav")).unwrap();
    symlink("old/stav.pkg.stav", dir.join("current.stav")).unwrap();
    for (legacy, current) in [(false, false), (true, false), (true, true)] {
        if current {
            symlink("missing", dir.join("old/stav.pkg.stav")).unwrap();
        } else if legacy {
            symlink("stav.pkg.stav", dir.join("old/stav.pkg")).unwrap();
        }
        for entry in [
            "old/stav.pkg",
            "alias.stav",
            "old/stav.pkg.stav",
            "current.stav",
        ] {
            let load = format!(":load {entry}\n");
            for (args, stdin) in [
                (&["check", entry][..], ""),
                (&["eval", entry], ""),
                (&["call", entry, "f"], ""),
                (&["why", entry, "n"], ""),
                (&["check", "--root-dir", ".", entry], ""),
                (&["eval", "--root-dir", ".", entry], ""),
                (&["call", "--root-dir", ".", entry, "f"], ""),
                (&["why", "--root-dir", ".", entry, "n"], ""),
                (&["repl", "--root-dir", "."], load.as_str()),
                (&["fmt", "--check", entry], ""),
                (&["repl"], load.as_str()),
            ] {
                let output = stav(&dir, args, stdin);
                let verified =
                    legacy && (entry == "old/stav.pkg" || (entry == "alias.stav" && !current));
                assert!(
                    !output.starts_with("status: 0")
                        && output
                            .contains(&format!("cannot read `{entry}`: no such file or directory"))
                        && output.contains("was renamed") == verified
                        && output.contains("repair the broken symbolic link")
                            == (verified && !current),
                    "{args:?} {stdin} {output}"
                );
                if verified && current {
                    assert_manifest_conflict(&output);
                }
            }
        }
        for statement in ["import \"./alias.stav\" as p", "include \"./alias.stav\""] {
            let output = check_alias_reference(&dir, statement);
            if current {
                let cause = dir.join("alias.stav").metadata().unwrap_err();
                assert!(
                    output.contains(&format!("cannot read `alias.stav`: {cause}"))
                        && output.contains("a package manifest cannot be used as program source")
                        && !output.contains("was renamed"),
                    "{statement} {output}"
                );
            } else if legacy {
                let cause = dir.join("alias.stav").metadata().unwrap_err();
                assert!(
                    output.contains(&format!("cannot read `alias.stav`: {cause}"))
                        && output.contains("old/stav.pkg` was renamed to `stav.pkg.stav`"),
                    "{statement} {output}"
                );
            } else {
                assert!(
                    output.contains("`alias.stav` does not exist")
                        && !output.contains("was renamed"),
                    "{statement} {output}"
                );
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn current_manifest_wins_in_a_chain_unless_the_legacy_name_is_selected() {
    use std::os::unix::fs::symlink;

    let dir = fixture("mixed_manifest_links", &[("data", MANIFEST)]);
    symlink("data", dir.join("stav.pkg")).unwrap();
    symlink("stav.pkg", dir.join("stav.pkg.stav")).unwrap();
    symlink("stav.pkg.stav", dir.join("alias.stav")).unwrap();
    fs::create_dir(dir.join("old")).unwrap();
    symlink("../stav.pkg.stav", dir.join("old/stav.pkg")).unwrap();
    symlink("old/stav.pkg", dir.join("through-old.stav")).unwrap();
    for entry in ["stav.pkg.stav", "alias.stav", "through-old.stav"] {
        let output = stav(&dir, &["check", entry], "");
        assert!(output.starts_with("status: 0"), "{output}");
    }
    let output = stav(&dir, &["check", "stav.pkg"], "");
    assert_manifest_conflict(&output);
}

#[cfg(unix)]
#[test]
fn hosted_checks_reject_manifest_aliases() {
    let dir = fixture(
        "manifest_alias_interface",
        &[
            ("data/stav/hosts/nested/demo.config.stav", EDITOR),
            ("main.stav", "#! host editor\nname = \"demo\"\n"),
        ],
    );
    std::os::unix::fs::symlink(
        "demo.config.stav",
        dir.join("data/stav/hosts/nested/stav.pkg.stav"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        "nested/stav.pkg.stav",
        dir.join("data/stav/hosts/editor.stav"),
    )
    .unwrap();
    let output = stav(&dir, &["check", "main.stav"], "");
    assert!(
        output.contains("package manifest") && !output.starts_with("status: 0"),
        "{output}"
    );
    let hosts = dir.join("data/stav/hosts");
    fs::rename(
        hosts.join("nested/stav.pkg.stav"),
        hosts.join("nested/stav.pkg"),
    )
    .unwrap();
    fs::remove_file(hosts.join("editor.stav")).unwrap();
    std::os::unix::fs::symlink("nested/stav.pkg", hosts.join("editor.stav")).unwrap();
    for (reference, code) in [
        ("editor", "E0727"),
        ("./data/stav/hosts/editor.stav", "E0729"),
    ] {
        fs::write(
            dir.join("main.stav"),
            format!("#! host {reference}\nname = \"demo\"\n"),
        )
        .unwrap();
        let output = stav(&dir, &["check", "main.stav"], "");
        assert!(
            !output.starts_with("status: 0")
                && output.contains(code)
                && output.contains("`stav.pkg` was renamed to `stav.pkg.stav`"),
            "{output}"
        );
    }
}

#[cfg(unix)]
#[test]
fn check_fmt_and_fetch_refuse_manifest_fifos() {
    let dir = fixture("manifest_fifo", &[]);
    let run = |args: &[&str]| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_stav"))
            .args(args)
            .current_dir(&dir)
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .stdin(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        if args[0] == "repl" {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b":load stav.pkg\n")
                .unwrap();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            if std::time::Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("{args:?} blocked on a FIFO");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        String::from_utf8(output.stderr).unwrap()
    };
    let path = dir.join("stav.pkg.stav");
    nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
    std::os::unix::fs::symlink("stav.pkg.stav", dir.join("alias.stav")).unwrap();
    for args in [
        ["check", "stav.pkg.stav"],
        ["check", "."],
        ["fmt", "stav.pkg.stav"],
        ["fetch", "."],
    ] {
        let output = run(&args);
        assert!(
            output.contains("regular file") && output.contains("stav.pkg.stav"),
            "{output}"
        );
    }
    fs::rename(&path, dir.join("pipe")).unwrap();
    std::os::unix::fs::symlink("pipe", &path).unwrap();
    let output = run(&["check", "--root-dir", ".", "stav.pkg.stav"]);
    assert!(
        output.contains("cannot read `stav.pkg.stav`: expected a regular file"),
        "{output}"
    );
    let output = run(&["fmt", "alias.stav"]);
    assert!(
        output.contains("regular file") && output.contains("alias.stav"),
        "{output}"
    );
    fs::remove_file(&path).unwrap();
    fs::rename(dir.join("pipe"), dir.join("stav.pkg")).unwrap();
    fs::write(dir.join("stav.host.stav"), "host = \"missing\"\n").unwrap();
    for args in [
        &["check", "stav.pkg"][..],
        &["eval", "stav.pkg"],
        &["why", "stav.pkg", "n"],
        &["call", "stav.pkg", "f"],
        &["repl"],
        &["fmt", "--check", "stav.pkg"],
    ] {
        let output = run(args);
        assert!(
            output.contains("renamed") && output.contains("move this entry aside"),
            "{args:?} {output}"
        );
    }
    fs::write(&path, MANIFEST).unwrap();
    let output = run(&["check", "stav.pkg"]);
    assert_manifest_conflict(&output);
    fs::remove_file(&path).unwrap();
    let output = run(&["fetch", "."]);
    assert!(
        output.contains("regular file")
            && output.contains("renamed to `stav.pkg.stav`")
            && !path.exists(),
        "{output}"
    );
    fs::create_dir(dir.join("dep")).unwrap();
    fs::create_dir(dir.join("old")).unwrap();
    fs::rename(dir.join("stav.pkg"), dir.join("old/stav.pkg")).unwrap();
    std::os::unix::fs::symlink("old/stav.pkg", dir.join("legacy.stav")).unwrap();
    for args in [["check", "legacy.stav"], ["fmt", "legacy.stav"]] {
        let output = run(&args);
        assert!(
            output.contains("old/stav.pkg") && output.contains("move this entry aside"),
            "{output}"
        );
    }
    fs::rename(dir.join("old/stav.pkg"), dir.join("dep/stav.pkg.stav")).unwrap();
    fs::write(path, format!("{MANIFEST}deps.dep.path = \"dep\"\n")).unwrap();
    let output = run(&["fetch", "."]);
    assert!(
        output.contains("regular file") && output.contains("dep/stav.pkg.stav"),
        "{output}"
    );
}

#[test]
fn manifest_reads_reject_oversize_and_invalid_utf8_before_migration() {
    let dir = fixture("manifest_read_limits", &[]);
    let legacy = dir.join("stav.pkg");
    let path = dir.join("stav.pkg.stav");
    for (size, reason) in [(1, "UTF-8"), (stav::MAX_SOURCE_LEN + 1, "larger than")] {
        fs::write(&legacy, [0xff]).unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(&legacy)
            .unwrap()
            .set_len(size as u64)
            .unwrap();
        let output = stav(&dir, &["fetch", "."], "");
        assert!(
            output.contains(reason)
                && output.contains("renamed to `stav.pkg.stav`")
                && legacy.is_file()
                && !path.exists(),
            "{output}"
        );
        fs::rename(&legacy, &path).unwrap();
        for args in [["check", "stav.pkg.stav"], ["fetch", "."]] {
            let output = stav(&dir, &args, "");
            assert!(
                output.contains(reason) && output.contains("stav.pkg.stav"),
                "{output}"
            );
        }
        fs::create_dir_all(dir.join("dep")).unwrap();
        fs::rename(&path, dir.join("dep/stav.pkg.stav")).unwrap();
        fs::write(&path, format!("{MANIFEST}deps.dep.path = \"dep\"\n")).unwrap();
        let output = stav(&dir, &["fetch", "."], "");
        assert!(
            output.contains(reason) && output.contains("dep/stav.pkg.stav"),
            "{output}"
        );
        fs::remove_file(dir.join("dep/stav.pkg.stav")).unwrap();
        fs::remove_file(&path).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn fetch_names_the_rename_when_a_verified_legacy_manifest_cannot_be_opened() {
    use std::os::unix::fs::PermissionsExt;

    let dir = fixture("unreadable_legacy_manifest", &[("pkg/stav.pkg", MANIFEST)]);
    let legacy = dir.join("pkg/stav.pkg");
    let permissions = legacy.metadata().unwrap().permissions();
    fs::set_permissions(&legacy, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = fs::File::open(&legacy)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied);
    let output = denied.then(|| stav(&dir, &["fetch", "pkg"], ""));
    fs::set_permissions(&legacy, permissions).unwrap();
    if let Some(output) = output {
        assert_eq!(
            output,
            "status: 3\n--- stdout\n--- stderr\nerror: cannot read `pkg/stav.pkg`: permission denied (manifest renamed to `stav.pkg.stav`)\n"
        );
        assert_eq!(fs::read_to_string(legacy).unwrap(), MANIFEST);
        assert!(!dir.join("pkg/stav.pkg.stav").exists());
        assert!(!dir.join("pkg/stav.lock.stav").exists());
    }
}

#[test]
fn fetch_leaves_a_legacy_dependency_in_place() {
    let dir = fixture(
        "legacy_dependency",
        &[
            (
                "stav.pkg.stav",
                "name = \"app\"\nversion = \"1\"\ndeps.util.path = \"util\"\n",
            ),
            ("util/stav.pkg", MANIFEST),
        ],
    );
    let output = stav(&dir, &["fetch", "."], "");
    assert!(
        !output.starts_with("status: 0") && output.contains("util/stav.pkg.stav"),
        "{output}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("util/stav.pkg")).unwrap(),
        MANIFEST
    );
    assert!(!dir.join("util/stav.pkg.stav").exists());
}

fn assert_manifest_conflict(output: &str) {
    assert!(
        !output.starts_with("status: 0")
            && output
                .contains("Preserve the contents of both entries and any symbolic link targets")
            && output.contains("Before removing the legacy name")
            && output.contains("works as `stav.pkg.stav` independently of `stav.pkg`"),
        "{output}"
    );
}

#[cfg(unix)]
#[test]
fn manifest_conflict_guidance_preserves_working_links() {
    use std::os::unix::fs::symlink;

    for (link, file) in [("stav.pkg.stav", "stav.pkg"), ("stav.pkg", "stav.pkg.stav")] {
        for indirect in [false, true] {
            let dir = fixture("working_manifest_conflict", &[(file, MANIFEST)]);
            let target = if indirect { "backing" } else { file };
            if indirect {
                symlink(file, dir.join(target)).unwrap();
            }
            symlink(target, dir.join(link)).unwrap();
            for args in [["check", "stav.pkg"], ["fetch", "."]] {
                assert_manifest_conflict(&stav(&dir, &args, ""));
                assert_eq!(fs::read_link(dir.join(link)).unwrap(), Path::new(target));
                if indirect {
                    assert_eq!(fs::read_link(dir.join(target)).unwrap(), Path::new(file));
                }
                assert_eq!(
                    fs::read_to_string(dir.join("stav.pkg.stav")).unwrap(),
                    MANIFEST
                );
                let output = stav(&dir, &["check", "stav.pkg.stav"], "");
                assert!(output.starts_with("status: 0"), "{output}");
                assert!(!dir.join("stav.lock.stav").exists());
            }
        }
    }
}

#[test]
fn fetch_preserves_conflicting_manifest_files() {
    let dir = fixture(
        "manifest_conflict",
        &[("stav.pkg", MANIFEST), ("stav.pkg.stav", "other contents")],
    );
    for source in [MANIFEST, "name = 3\n"] {
        fs::write(dir.join("stav.pkg"), source).unwrap();
        let output = stav(&dir, &["fetch", "."], "");
        assert_manifest_conflict(&output);
        assert_eq!(
            fs::read_to_string(dir.join("stav.pkg.stav")).unwrap(),
            "other contents"
        );
        assert_eq!(fs::read_to_string(dir.join("stav.pkg")).unwrap(), source);
    }
}

#[cfg(unix)]
#[test]
fn fetch_preserves_a_dangling_manifest_symlink() {
    let source = "name = 3\n";
    let dir = fixture("manifest_link_conflict", &[("stav.pkg", source)]);
    let destination = dir.join("stav.pkg.stav");
    std::os::unix::fs::symlink("missing", &destination).unwrap();
    let output = stav(&dir, &["fetch", "."], "");
    assert_manifest_conflict(&output);
    assert_eq!(fs::read_link(destination).unwrap(), Path::new("missing"));
    assert_eq!(fs::read_to_string(dir.join("stav.pkg")).unwrap(), source);
    assert!(!dir.join("missing").exists());
}

#[test]
fn directory_checks_validate_the_lock_without_resolving_dependencies() {
    let dir = fixture(
        "check_directory_lock",
        &[(
            "pkg/stav.pkg.stav",
            "name = \"app\"\nversion = \"1.0.0\"\ndeps.a.path = \"missing\"\n",
        )],
    );
    let lock = dir.join("pkg/stav.lock.stav");
    assert!(stav(&dir, &["check", "pkg"], "").starts_with("status: 0"));
    fs::write(&lock, "format = 1\npackages = exact({})\n").unwrap();
    for entry in ["pkg", "pkg/stav.lock.stav"] {
        let output = stav(&dir, &["check", entry], "");
        assert!(output.starts_with("status: 0"), "{output}");
    }
    for source in [
        "format = 2\npackages = exact({})\n",
        "format = 1\npackages = exact({ a = { version = \"1\", path = \"x\" }, a = { version = \"2\", path = \"y\" } })\n",
        "format = 1\npackages = exact({ a = { version = \"1\", url = \"url\", hash = \"bad\" } })\n",
        "let version = 1\nformat = version\npackages = exact({})\n",
    ] {
        fs::write(&lock, source).unwrap();
        for entry in ["pkg", "pkg/stav.lock.stav"] {
            let output = stav(&dir, &["check", "--message-format", "json", entry], "");
            assert!(
                output.starts_with("status: 1") && output.contains("pkg/stav.lock.stav"),
                "{output}"
            );
        }
        assert!(stav(&dir, &["check", "pkg/stav.pkg.stav"], "").starts_with("status: 0"));
        assert_eq!(fs::read_to_string(&lock).unwrap(), source);
    }
    assert!(!dir.join("cache").exists());
}

#[test]
fn directory_checks_report_manifest_and_lock_errors_in_order() {
    let manifest = "pkg/stav.pkg.stav";
    let lock = "pkg/stav.lock.stav";
    let dir = fixture(
        "independent_package_documents",
        &[(manifest, "name = false\nversion = \"1\"\n")],
    );
    for format in ["human", "json"] {
        let check = |entry| stav(&dir, &["check", "--message-format", format, entry], "");
        let header = "status: 1\n--- stdout\n--- stderr\n";
        let manifest_error = check(manifest);
        assert!(manifest_error.starts_with(header) && manifest_error.contains(manifest));
        assert_eq!(check("pkg"), manifest_error);

        fs::write(dir.join(lock), "format = 1\npackages = exact({})\n").unwrap();
        assert_eq!(check("pkg"), manifest_error);
        for source in ["format = 2\npackages = {}\n", "format = (\n"] {
            fs::write(dir.join(lock), source).unwrap();
            let lock_error = check(lock);
            assert!(lock_error.contains(lock), "{lock_error}");
            let lock_diagnostics = lock_error.strip_prefix(header).expect(&lock_error);
            assert_eq!(check("pkg"), format!("{manifest_error}{lock_diagnostics}"));
        }
        fs::remove_file(dir.join(lock)).unwrap();
    }
}

#[test]
fn only_fetch_converts_the_legacy_lock() {
    let json = r#"{"format":1,"packages":{}}"#;
    let dir = fixture(
        "legacy_lock_commands",
        &[
            ("stav.pkg.stav", MANIFEST),
            ("stav.lock", json),
            ("main.stav", "struct Root {}\n"),
        ],
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink("stav.lock", dir.join("alias.stav")).unwrap();
    for entry in [
        "stav.lock",
        #[cfg(unix)]
        "alias.stav",
    ] {
        let load = format!(":load {entry}\n");
        for (args, input) in [
            (vec!["check", entry], ""),
            (vec!["eval", entry], ""),
            (vec!["call", entry, "f"], ""),
            (vec!["why", entry, "x"], ""),
            (vec!["repl"], load.as_str()),
            (vec!["fmt", entry], ""),
        ] {
            let output = stav(&dir, &args, input);
            assert!(
                !output.starts_with("status: 0")
                    && output.contains(entry)
                    && output.contains("stav fetch"),
                "{output}"
            );
        }
    }
    for entry in [".", "main.stav"] {
        let output = stav(&dir, &["check", entry], "");
        assert!(
            output.contains("E0723") && output.contains("stav fetch") && output.contains("convert"),
            "{output}"
        );
    }
    assert_eq!(fs::read_to_string(dir.join("stav.lock")).unwrap(), json);
    assert!(!dir.join("stav.lock.stav").exists());
}

#[cfg(unix)]
#[test]
fn legacy_lock_guidance_checks_entries_without_following_links() {
    use std::os::unix::fs::symlink;

    let dir = fixture(
        "legacy_lock_entries",
        &[
            ("stav.pkg.stav", MANIFEST),
            ("main.stav", "struct Root {}\n"),
            ("pins", r#"{"format":1,"packages":{}}"#),
        ],
    );
    let legacy = dir.join("stav.lock");
    let current = dir.join("stav.lock.stav");
    let check = |entry: &str, required: &str| {
        let human = stav(&dir, &["check", entry], "");
        assert!(
            human.contains("E0723") && human.contains(required),
            "{human}"
        );
        let json = stav(&dir, &["check", "--message-format", "json", entry], "");
        let stderr = json
            .strip_prefix("status: 1\n--- stdout\n--- stderr\n")
            .expect(&json);
        let diagnostic: serde_json::Value = serde_json::from_str(stderr).unwrap();
        assert_eq!(diagnostic["code"], "E0723");
        let help = diagnostic["help"].as_str().unwrap();
        assert!(
            help.contains("stav fetch") && help.contains(required),
            "{help}"
        );
    };
    for target in ["pins", "missing"] {
        symlink(target, &legacy).unwrap();
        for entry in ["main.stav", ".", "stav.lock"] {
            check(entry, "preserve the link and its target");
        }
        assert_eq!(fs::read_link(&legacy).unwrap(), Path::new(target));
        fs::remove_file(&legacy).unwrap();
    }
    fs::create_dir(&legacy).unwrap();
    for entry in ["main.stav", "."] {
        check(entry, "move the old entry aside");
    }
    fs::remove_dir(&legacy).unwrap();
    fs::copy(dir.join("pins"), &legacy).unwrap();
    symlink("missing", &current).unwrap();
    check("stav.lock", "entry occupying `stav.lock.stav`");
    let output = stav(&dir, &["check", "main.stav"], "");
    assert!(
        output.contains("cannot be read") && !output.contains("stav fetch"),
        "{output}"
    );
    assert_eq!(fs::read_link(&current).unwrap(), Path::new("missing"));
    assert_eq!(
        fs::read(&legacy).unwrap(),
        fs::read(dir.join("pins")).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn importing_a_linked_legacy_lock_preserves_its_lookup_error_and_guidance() {
    use std::os::unix::fs::symlink;

    let dir = fixture(
        "legacy_import_guidance",
        &[(
            "main.stav",
            "struct Root {}\nimport \"./module.stav\" as lib\n",
        )],
    );
    symlink("stav.lock", dir.join("module.stav")).unwrap();
    let legacy = dir.join("stav.lock");
    symlink("missing", &legacy).unwrap();
    let cause = legacy.metadata().unwrap_err().to_string();
    let output = stav(&dir, &["check", "main.stav"], "");
    for expected in [
        &cause,
        "legacy package lock",
        "preserve the link and its target",
        "stav fetch",
    ] {
        assert!(output.contains(expected), "{output}");
    }
}

#[test]
fn a_lock_without_a_manifest_leaves_ordinary_files_as_programs() {
    let dir = fixture(
        "ordinary_dotted_lock_names",
        &[
            ("pkg.stav", "struct Root { n: Int = 1 }\n"),
            ("lock.stav", "struct Root { n: Int = 2 }\n"),
        ],
    );
    let ordinary_directory = stav(&dir, &["check", "."], "");
    fs::write(dir.join("stav.lock.stav"), "invalid").unwrap();
    assert_eq!(stav(&dir, &["check", "."], ""), ordinary_directory);
    for entry in ["pkg.stav", "lock.stav"] {
        let output = stav(&dir, &["eval", entry], "");
        assert!(output.starts_with("status: 0"), "{output}");
    }
}

#[test]
fn the_stored_lock_spelling_selects_its_role() {
    let program = "struct Root { n: Int = 42 }\n";
    let dir = fixture(
        "stored_lock_name",
        &[
            ("upper/STAV.LOCK.STAV", program),
            ("lower/stav.lock.stav", program),
        ],
    );
    for entry in ["upper/STAV.LOCK.STAV", "upper/stav.lock.stav"] {
        if dir.join(entry).exists() {
            let output = stav(&dir, &["eval", entry], "");
            assert!(
                output.starts_with("status: 0") && output.contains("42"),
                "{output}"
            );
        }
    }
    for entry in ["lower/stav.lock.stav", "lower/STAV.LOCK.STAV"] {
        if dir.join(entry).exists() {
            assert_document_refusal(&dir, entry, "lock");
        }
    }
}

#[test]
fn a_current_lock_can_only_be_checked_or_formatted() {
    let dir = fixture(
        "lock_as_program",
        &[("pkg/stav.lock.stav", "format=1\npackages=exact({})\n")],
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink("pkg/stav.lock.stav", dir.join("alias.stav")).unwrap();
    for entry in [
        "pkg/stav.lock.stav",
        #[cfg(unix)]
        "alias.stav",
    ] {
        assert_document_refusal(&dir, entry, "lock");
        assert!(stav(&dir, &["check", entry], "").starts_with("status: 0"));
        assert!(stav(&dir, &["fmt", entry], "").starts_with("status: 0"));
    }
    assert_eq!(
        fs::read_to_string(dir.join("pkg/stav.lock.stav")).unwrap(),
        "format   = 1\npackages = exact({})\n"
    );
    #[cfg(unix)]
    {
        fs::write(
            dir.join("pkg/stav.lock.stav"),
            "format = 3\npackages = {}\n",
        )
        .unwrap();
        let output = stav(&dir, &["check", "./alias.stav"], "");
        assert!(
            output.contains("./alias.stav:1:") && output.contains("E0723"),
            "{output}"
        );
        let output = stav(&dir, &["check", "--root-dir", "pkg", "./alias.stav"], "");
        assert!(output.contains("E0702"), "{output}");
    }
}

#[test]
fn migration_preserves_the_cached_url_pin_and_generated_bytes() {
    let url = "https://example.com/a.tar.gz";
    let dir = package_project("migrate_pinned_url", true, &a_lock(url));
    let current = dir.join("stav.lock.stav");
    fs::remove_file(&current).unwrap();
    let json = format!(
        r#"{{"format":1,"packages":{{"a":{{"version":"0.9.1","url":"{url}","hash":"b3:{A_HASH}"}}}}}}"#
    );
    fs::write(dir.join("stav.lock"), &json).unwrap();
    let expected = stav::Lock::parse_legacy_json(&json).unwrap();
    for _ in 0..2 {
        let output = stav(&dir, &["fetch"], "");
        assert!(output.starts_with("status: 0"), "{output}");
        assert!(!dir.join("stav.lock").exists());
        let text = fs::read_to_string(&current).unwrap();
        assert_eq!(stav::Lock::parse(&text).unwrap(), expected);
        assert_eq!(text, expected.to_stav().unwrap());
        let output = stav(&dir, &["fmt", "."], "");
        assert!(output.starts_with("status: 0"), "{output}");
        assert_eq!(fs::read_to_string(&current).unwrap(), text);
    }
}

#[cfg(unix)]
#[test]
fn a_link_through_a_lock_cannot_supply_modules_parts_or_host_interfaces() {
    use std::os::unix::fs::symlink;

    let dir = fixture("lock_alias_source", &[("nested/data", EDITOR)]);
    for name in ["stav.lock.stav", "stav.lock"] {
        let role = dir.join("nested").join(name);
        symlink("data", &role).unwrap();
        symlink(format!("nested/{name}"), dir.join("alias.stav")).unwrap();
        for statement in ["import \"./alias.stav\" as dep", "include \"./alias.stav\""] {
            let output = check_alias_reference(&dir, statement);
            assert!(output.contains("lock"), "{output}");
        }
        fs::write(
            dir.join("main.stav"),
            "#! host ./alias.stav\nname = \"demo\"\n",
        )
        .unwrap();
        let output = stav(&dir, &["check", "main.stav"], "");
        assert!(
            output.contains("E0729") && output.contains("lock"),
            "{output}"
        );
        fs::remove_file(dir.join("alias.stav")).unwrap();
        fs::remove_file(role).unwrap();
    }
}

#[test]
fn malformed_legacy_pins_survive_failed_fetches() {
    let dir = fixture("invalid_legacy_pins", &[("stav.pkg.stav", MANIFEST)]);
    let restore = "restore a valid JSON lock with the intended pins before retrying";
    for (json, help) in [
        ("{", restore),
        (
            r#"{"format":1,"packages":{"a":{"version":"1","path":"p"},"a":{"version":"2","path":"q"}}}"#,
            restore,
        ),
        (
            r#"{"format":1,"packages":{"a":{"version":"1","url":"u","hash":"bad"}}}"#,
            restore,
        ),
        (
            r#"{"format":2,"packages":{}}"#,
            "use a Stav version that reads this format or restore a compatible lock with the intended pins",
        ),
    ] {
        fs::write(dir.join("stav.lock"), json).unwrap();
        let human = stav(&dir, &["fetch"], "");
        assert!(human.contains("E0723") && human.contains(help), "{human}");
        let output = stav(&dir, &["fetch", "--message-format", "json"], "");
        let stderr = output
            .strip_prefix("status: 1\n--- stdout\n--- stderr\n")
            .expect(&output);
        let diagnostic: serde_json::Value = serde_json::from_str(stderr).expect(stderr);
        assert_eq!(diagnostic["code"], "E0723");
        assert!(
            diagnostic["message"]
                .as_str()
                .unwrap()
                .contains("stav.lock")
        );
        assert_eq!(diagnostic["help"], help);
        assert_eq!(fs::read_to_string(dir.join("stav.lock")).unwrap(), json);
        assert!(!dir.join("stav.lock.stav").exists());
    }
}

#[test]
fn fetch_writes_the_lock() {
    let dir = fixture("fetch_writes_the_lock", &[("stav.pkg.stav", MANIFEST)]);
    let output = stav(&dir, &["fetch"], "");
    let lock = fs::read_to_string(dir.join("stav.lock.stav")).expect("the lock is written");
    assert_snapshot!(
        "fetch_writes_the_lock",
        format!("{output}--- stav.lock.stav\n{lock}")
    );
}

#[test]
fn fetch_refuses_another_lock_format() {
    let dir = fixture(
        "fetch_refuses_another_lock_format",
        &[
            ("stav.pkg.stav", MANIFEST),
            ("stav.lock.stav", "format = 2\npackages = exact({})\n"),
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
        "format = 1\npackages = exact({{ a = {{ hash = \"b3:{A_HASH}\", url = \"{url}\", version = \"1.0.0\" }} }})\n"
    )
}

/// A project that depends on the package `a`, with `a` in the cache unless
/// `cached` is false.
fn package_project(name: &str, cached: bool, lock: &str) -> PathBuf {
    let tree = format!("cache/stav/pkgs/b3-{A_HASH}");
    let mut files = vec![
        (
            "stav.pkg.stav".to_owned(),
            "name = \"app\"\nversion = \"1.0.0\"\n\ndeps.a.url = \"https://example.com/a.tar.gz\"\n".to_owned(),
        ),
        ("stav.lock.stav".to_owned(), lock.to_owned()),
        (
            "main.stav".to_owned(),
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.twice(2) }\n".to_owned(),
        ),
    ];
    if cached {
        files.push((format!("{tree}/stav.pkg.stav"), A_MANIFEST.to_owned()));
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
    fs::create_dir(dir.join("sub")).unwrap();
    fs::rename(dir.join("main.stav"), dir.join("sub/main.stav")).unwrap();
    let output = stav(&dir, &["check", "--root-dir", ".", "sub/main.stav"], "");
    assert!(output.starts_with("status: 0"), "{output}");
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

/// An interface with a refined field, written by a Stav that writes the
/// implicit parts and the implicit reference targets of a host.
const SERVICE: &str = "#! interface 1 stav 0.6.0
#! root Config

struct Config {
  port: Int where 1..=65535 = 8080
  cols: Int where 1..=500 = 80
}

#! module app/ui

fn width(Str) -> Int
";

/// Returns `output` with the paths inside `dir` relative to it.
fn relative(dir: &Path, output: &str) -> String {
    output.replace(&format!("{}/", dir.display()), "")
}

#[test]
fn check_reports_the_evaluation_errors_of_a_file_that_names_an_interface() {
    let dir = fixture(
        "check_reports_the_evaluation_errors_of_a_file_that_names_an_interface",
        &[
            ("repo/.jj/repo", ""),
            ("repo/app.stav", SERVICE),
            ("repo/main.stav", "#! host ./app.stav\nport = 70000\n"),
        ],
    );
    let output = stav(&dir, &["--color", "never", "check", "repo/main.stav"], "");
    assert_snapshot!(relative(&dir, &output), @"
    status: 1
    --- stdout
    --- stderr
    error[E0803]: value violates a refinement
      ┌─ repo/main.stav:2:8
      │
    2 │ port = 70000
      │        ^^^^^
      │        │
      │        70000 is not in 1..=65535
      │
      ┌─ repo/app.stav:5:9
      │
    5 │   port: Int where 1..=65535 = 8080
      │         ------------------- constraint declared here
    ");
    for args in [
        &["eval", "repo/main.stav"][..],
        &["why", "repo/main.stav", "port"],
        &["call", "repo/main.stav", "f"],
    ] {
        let refused = stav(&dir, args, "");
        assert!(refused.starts_with("status: 2\n"), "{refused}");
    }
}

#[test]
fn check_accepts_what_the_application_may_still_supply() {
    let source = "#! host ./app.stav\nimport \"app/ui\" as ui\ncols = ui.width(\"x\")\nport = ui.width(\"y\") + 70000\n";
    let dir = fixture(
        "check_accepts_what_the_application_may_still_supply",
        &[
            ("repo/.jj/repo", ""),
            ("repo/app.stav", SERVICE),
            ("repo/main.stav", source),
        ],
    );
    assert_snapshot!(stav(&dir, &["check", "repo/main.stav"], ""), @"
    status: 0
    --- stdout
    --- stderr
    ");
}

#[test]
fn check_evaluates_the_implicit_parts_of_an_interface() {
    let interface = "#! interface 1 stav 0.6.0\n#! root Config\n\nstruct Config {\n  name: Str\n  port: Int = 80\n}\n";
    let part = "\n#! part defaults\nname = \"service\"\n";
    let dir = fixture(
        "check_evaluates_the_implicit_parts_of_an_interface",
        &[
            ("repo/.jj/repo", ""),
            ("repo/bare.stav", interface),
            ("repo/full.stav", &format!("{interface}{part}")),
            ("repo/without.stav", "#! host ./bare.stav\nport = 81\n"),
            ("repo/with.stav", "#! host ./full.stav\nport = 81\n"),
            ("repo/rival.stav", "#! host ./full.stav\nname = \"mine\"\n"),
        ],
    );
    let check = |file: &str| {
        let output = stav(&dir, &["--color", "never", "check", file], "");
        relative(&dir, &output)
    };
    assert_snapshot!(check("repo/without.stav"), @"
    status: 1
    --- stdout
    --- stderr
    error[E0801]: the required field `name` has no value
      ┌─ repo/without.stav:1:1
      │
    1 │ #! host ./bare.stav
      │ ^
      │
      = help: set it, or give the field a default
    ");
    assert_snapshot!(check("repo/with.stav"), @"
    status: 0
    --- stdout
    --- stderr
    ");
    assert_snapshot!(check("repo/rival.stav"), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0501]: conflicting values for `name`
       ┌─ repo/full.stav:10:8
       │
    10 │ name = "service"
       │        ^^^^^^^^^
       │        │
       │        in `defaults`
       │        "service" (plain)
       │
       ┌─ repo/rival.stav:2:8
       │
     2 │ name = "mine"
       │        ------ "mine" (plain)
       │
       = help: keep one of them, or mark the one that should win with `force(...)`
    "#);
    assert_snapshot!(check("repo/full.stav"), @"
    status: 0
    --- stdout
    --- stderr
    ");
}

#[test]
fn check_reports_a_limit_of_validation_as_a_note() {
    let interface = "#! interface 1 stav 0.6.0\n#! root Config\n#! profile script\n\nstruct Config {\n  n: Int = 0\n  slow: Option<Slow>\n  check self.n != 5 : \"five\"\n}\n";
    let deep = "fn deep(n: Int) -> Int = deep(n + 1)\n";
    let slow = "\nstruct Slow {\n  n: Int = 0\n  check deep(self.n) > 0 : \"no\"\n}\n";
    let dir = fixture(
        "check_reports_a_limit_of_validation_as_a_note",
        &[
            ("repo/.jj/repo", ""),
            ("repo/app.stav", &format!("{interface}{slow}{deep}")),
            ("repo/deep.stav", "#! host ./app.stav\nn = deep(0)\n"),
            (
                "repo/both.stav",
                "#! host ./app.stav\nn = 5\nslow = Slow {}\n",
            ),
        ],
    );
    let check = |format: &str, file: &str| {
        let args = ["--message-format", format, "check", file];
        relative(&dir, &stav(&dir, &args, ""))
    };
    let stopped = "validation stopped here: evaluation nests more than";
    let human = check("human", "repo/deep.stav");
    assert!(human.starts_with("status: 0\n"), "{human}");
    assert!(
        human.contains(&format!("note[E0617]: {stopped}")),
        "{human}"
    );
    assert!(
        human.contains("the application evaluates the file in full, under its own limits"),
        "{human}"
    );
    let json = check("json", "repo/deep.stav");
    let expected = format!("{{\"code\":\"E0617\",\"severity\":\"note\",\"message\":\"{stopped}");
    assert!(json.contains(&expected), "{json}");
    let both = check("human", "repo/both.stav");
    assert!(both.starts_with("status: 1\n"), "{both}");
    assert!(both.contains(stopped), "{both}");
    assert!(both.contains("error[E0806]"), "{both}");
}

/// An interface whose module and part take part in the errors of a file.
const SECTIONS: &str = "#! interface 1 stav 0.6.0
#! root Config

struct Config { name: Str, tags: List<Str> where ..=1 = [] }

#! module app/ui

type Small = Int where ..=5
fn broken(n: Int) -> Int = 1 / n

#! part defaults
name = \"service\"
";

#[test]
fn a_location_in_a_section_names_the_interface_file() {
    let url = "https://example.com/app.stav";
    let copy = format!("{{\"etag\":null,\"last_modified\":null,\"checked\":0}}\n{SECTIONS}");
    let cached = format!(
        "cache/stav/hosts/{}.stav",
        blake3::hash(url.as_bytes()).to_hex()
    );
    let rival = format!("#! host {url}\nname = \"mine\"\n");
    let dir = fixture(
        "a_location_in_a_section_names_the_interface_file",
        &[
            ("repo/.jj/repo", ""),
            ("repo/app.stav", SECTIONS),
            (&cached, &copy),
            ("repo/cached.stav", &rival),
            (
                "repo/module.stav",
                "#! host ./app.stav\nimport \"app/ui\" as ui\nlet _n = ui.broken(0)\n",
            ),
            (
                "repo/label.stav",
                "#! host ./app.stav\nimport \"app/ui\" as ui\nlet _n: ui.Small = 9\n",
            ),
            ("repo/rival.stav", "#! host ./app.stav\nname = \"mine\"\n"),
        ],
    );
    let check = |format: &str, file: &str| {
        let args = [
            "--color",
            "never",
            "--message-format",
            format,
            "check",
            "--offline",
            file,
        ];
        relative(&dir, &stav(&dir, &args, "")).replace(&cached, "<cached copy>")
    };
    assert_snapshot!(check("human", "repo/module.stav"), @"
    status: 1
    --- stdout
    --- stderr
    error[E0603]: division by zero
      ┌─ repo/app.stav:9:30
      │
    9 │ fn broken(n: Int) -> Int = 1 / n
      │                              ^ in `app/ui`
      │
      ┌─ repo/module.stav:3:10
      │
    3 │ let _n = ui.broken(0)
      │          ------------ in this call of `broken`
    ");
    assert_snapshot!(check("human", "repo/label.stav"), @"
    status: 1
    --- stdout
    --- stderr
    error[E0803]: value violates a refinement
      ┌─ repo/label.stav:3:20
      │
    3 │ let _n: ui.Small = 9
      │                    ^
      │                    │
      │                    9 is not in ..=5
      │
      ┌─ repo/app.stav:8:14
      │
    8 │ type Small = Int where ..=5
      │              -------------- constraint declared here (in `app/ui`)
    ");
    assert_snapshot!(check("json", "repo/rival.stav"), @r#"
    status: 1
    --- stdout
    --- stderr
    {"code":"E0501","severity":"error","message":"conflicting values for `name`","labels":[{"file":"repo/app.stav","start":{"line":12,"col":8},"end":{"line":12,"col":17},"message":"in `defaults`","primary":true},{"file":"repo/app.stav","start":{"line":12,"col":8},"end":{"line":12,"col":17},"message":"\"service\" (plain)","primary":false},{"file":"repo/rival.stav","start":{"line":2,"col":8},"end":{"line":2,"col":14},"message":"\"mine\" (plain)","primary":false}],"notes":[],"help":"keep one of them, or mark the one that should win with `force(...)`"}
    "#);
    assert_snapshot!(check("human", "repo/cached.stav"), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0501]: conflicting values for `name`
       ┌─ <cached copy>:13:8
       │
    13 │ name = "service"
       │        ^^^^^^^^^
       │        │
       │        in `defaults`
       │        "service" (plain)
       │
       ┌─ repo/cached.stav:2:8
       │
     2 │ name = "mine"
       │        ------ "mine" (plain)
       │
       = help: keep one of them, or mark the one that should win with `force(...)`
    "#);
    assert_snapshot!(check("json", "repo/cached.stav"), @r#"
    status: 1
    --- stdout
    --- stderr
    {"code":"E0501","severity":"error","message":"conflicting values for `name`","labels":[{"file":"<cached copy>","start":{"line":13,"col":8},"end":{"line":13,"col":17},"message":"in `defaults`","primary":true},{"file":"<cached copy>","start":{"line":13,"col":8},"end":{"line":13,"col":17},"message":"\"service\" (plain)","primary":false},{"file":"repo/cached.stav","start":{"line":2,"col":8},"end":{"line":2,"col":14},"message":"\"mine\" (plain)","primary":false}],"notes":[],"help":"keep one of them, or mark the one that should win with `force(...)`"}
    "#);
}

/// An interface with code that does nothing in each kind of section.
const IDLE: &str = "#! interface 1 stav 0.6.0
#! root Config

struct Config { name: Str = \"\", url: Str = \"\" }
let host = \"a\"
let prelude_url = \"${host}/b\"

#! module app/ui

let base = \"m\"
let path = \"${base}/c\"
let size = let spare = 1 in 2

#! part defaults
let owner = \"p\"
name = owner
url = \"${owner}/d\"
let idle = 1
";

#[test]
fn a_warning_about_idle_code_of_an_interface_goes_to_its_author() {
    let user = "#! host ./app.stav\nimport \"app/ui\" as ui\nlet mine = ui.path\nlet unused = 1\nname = force(\"${mine}\")\nurl = force(mine)\n";
    let dir = fixture(
        "a_warning_about_idle_code_of_an_interface_goes_to_its_author",
        &[
            ("repo/.jj/repo", ""),
            ("repo/app.stav", IDLE),
            ("repo/main.stav", user),
        ],
    );
    let check = |file: &str| {
        let args = ["--message-format", "json", "check", file];
        relative(&dir, &stav(&dir, &args, ""))
    };
    assert_snapshot!(check("repo/main.stav"), @r##"
    status: 0
    --- stdout
    --- stderr
    {"code":"W0303","severity":"warning","message":"nothing reads `unused`","labels":[{"file":"repo/main.stav","start":{"line":4,"col":5},"end":{"line":4,"col":11},"message":"","primary":true}],"notes":[],"help":"remove it, or rename it to `_unused` to keep it","fixes":[{"title":"rename `unused` to `_unused`","edits":[{"file":"repo/main.stav","start":{"line":4,"col":5},"end":{"line":4,"col":11},"text":"_unused"}]}]}
    {"code":"W0116","severity":"warning","message":"`${mine}` is plain text and does not insert `mine`","labels":[{"file":"repo/main.stav","start":{"line":5,"col":15},"end":{"line":5,"col":22},"message":"","primary":true}],"notes":[],"help":"write `#{mine}` to insert the value"}
    "##);
    assert_snapshot!(check("repo/app.stav"), @r##"
    status: 0
    --- stdout
    --- stderr
    {"code":"W0116","severity":"warning","message":"`${host}` is plain text and does not insert `host`","labels":[{"file":"repo/app.stav","start":{"line":6,"col":20},"end":{"line":6,"col":27},"message":"","primary":true}],"notes":[],"help":"write `#{host}` to insert the value"}
    {"code":"W0116","severity":"warning","message":"`${owner}` is plain text and does not insert `owner`","labels":[{"file":"repo/app.stav","start":{"line":17,"col":8},"end":{"line":17,"col":16},"message":"","primary":true}],"notes":[],"help":"write `#{owner}` to insert the value"}
    {"code":"W0303","severity":"warning","message":"nothing reads `idle`","labels":[{"file":"repo/app.stav","start":{"line":18,"col":5},"end":{"line":18,"col":9},"message":"","primary":true}],"notes":[],"help":"remove it, or rename it to `_idle` to keep it"}
    {"code":"W0116","severity":"warning","message":"`${base}` is plain text and does not insert `base`","labels":[{"file":"repo/app.stav","start":{"line":11,"col":13},"end":{"line":11,"col":20},"message":"","primary":true}],"notes":[],"help":"write `#{base}` to insert the value"}
    {"code":"W0303","severity":"warning","message":"nothing reads `spare`","labels":[{"file":"repo/app.stav","start":{"line":12,"col":16},"end":{"line":12,"col":21},"message":"","primary":true}],"notes":[],"help":"remove it, or rename it to `_spare` to keep it"}
    "##);
}

#[test]
fn check_validates_a_library_that_names_an_interface() {
    let dir = fixture(
        "check_validates_a_library_that_names_an_interface",
        &[
            ("repo/.jj/repo", ""),
            ("repo/app.stav", "#! interface 1 stav 0.6.0\n#! library\n"),
            ("repo/main.stav", "#! host ./app.stav\nlet n = 1 / 0\n"),
        ],
    );
    assert_snapshot!(stav(&dir, &["--color", "never", "check", "repo/main.stav"], ""), @"
    status: 1
    --- stdout
    --- stderr
    error[E0603]: division by zero
      ┌─ repo/main.stav:2:11
      │
    2 │ let n = 1 / 0
      │           ^
    ");
}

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
            ("repo/stav.host.stav", "host = \"editor\"\n"),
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
fn a_package_for_a_newer_stav_is_refused_by_every_command() {
    const MANIFEST: &str = "name = \"app\"\nversion = \"1.0.0\"\ndeps.greet.path = \"greet\"\n";
    const LOCK: &str =
        "format = 1\npackages = exact({ greet = { version = \"1.0.0\", path = \"greet\" } })\n";
    let dir = fixture(
        "a_package_for_a_newer_stav_is_refused_by_every_command",
        &[
            ("stav.pkg.stav", MANIFEST),
            (
                "greet/stav.pkg.stav",
                "name = \"greet\"\nversion = \"1.0.0\"\nstav = \"999.0\"\n",
            ),
            ("greet/lib.stav", "fn hello() -> Str = \"hello\"\n"),
            (
                "app.stav",
                "import \"pkg/greet\" as greet\nstruct Root { a: Str = greet.hello() }\n",
            ),
        ],
    );
    let refused = |args: &[&str]| {
        let output = stav(&dir, args, "");
        assert!(output.starts_with("status: 1\n"), "{args:?}: {output}");
        assert!(
            output.contains("`greet` needs Stav 999.0 or newer, and this is Stav "),
            "{args:?}: {output}"
        );
    };
    refused(&["fetch"]);
    assert!(!dir.join("stav.lock.stav").exists());
    fs::write(dir.join("stav.lock.stav"), LOCK).unwrap();
    refused(&["check", "app.stav"]);
    refused(&["eval", "app.stav"]);
    refused(&["check", "greet/stav.pkg.stav"]);
}

#[test]
fn check_checks_a_host_file_as_one() {
    let dir = fixture(
        "check_checks_a_host_file_as_one",
        &[
            ("repo/.jj/repo", ""),
            ("repo/stav.host.stav", "host = \"editor\"\n"),
            ("repo/old/stav.host", "host = \"editor\"\n"),
            (
                "repo/bad/stav.host.stav",
                "host = \"editor\"\ntab_width = 2\n",
            ),
        ],
    );
    for path in ["repo/stav.host.stav", "repo/old/stav.host"] {
        let output = stav(&dir, &["check", path], "");
        assert_eq!(output, "status: 0\n--- stdout\n--- stderr\n", "{path}");
    }
    let bad = "repo/bad/stav.host.stav";
    assert_snapshot!(stav(&dir, &["--color", "never", "check", bad], ""), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0729]: a host file holds nothing but the `host` field
      ┌─ repo/bad/stav.host.stav:2:1
      │
    2 │ tab_width = 2
      │ ^^^^^^^^^^^^^
      │
      = help: a host file holds one line such as `host = "app"`

    "#);
    assert_snapshot!(stav(&dir, &["--color", "never", "eval", bad], ""), @r"
    status: 2
    --- stdout
    --- stderr
    error[E0704]: a host file cannot be evaluated as a program: `repo/bad/stav.host.stav`
     = help: use `stav check` to check it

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
fn check_offline_reports_malformed_host_references_before_lookup() {
    let dir = fixture(
        "offline_malformed_host_references",
        &[("repo/.jj/repo", "")],
    );
    for reference in [
        "https://:443/i.stav",
        "https://example.org:no/i.stav",
        "https://example.org:65536/i.stav",
        "https://invalid..example/i.stav",
        "https://[::1/i.stav",
        "./schema\0v2.stav",
        "./schemas/.",
    ] {
        fs::write(dir.join("repo/main.stav"), format!("#! host {reference}\n")).unwrap();
        let output = stav(
            &dir,
            &["--color", "never", "check", "--offline", "repo/main.stav"],
            "",
        );
        assert!(output.starts_with("status: 1\n"), "{output}");
        assert!(output.contains("error[E0729]"), "{output}");
        assert!(output.contains("repo/main.stav:1:9"), "{output}");
    }
}

#[test]
fn check_offline_reads_cached_interfaces_by_the_original_url_spelling() {
    let dir = fixture("offline_cached_url_spellings", &[("repo/.jj/repo", "")]);
    let cache = dir.join("cache/stav/hosts");
    fs::create_dir_all(&cache).unwrap();
    let copy = format!("{{\"checked\":0}}\n{EDITOR}");
    for url in [
        "https://example.org",
        "https://example.org?schema=v2",
        "https://example.org#schema",
        "https://schemas_internal.example/v2",
        "https://example.org:/v2",
        "https://example.org/%",
        "https://example.org/%zz",
        "https://example.org/%20",
        "https://[2001:db8::1]:00443/v2?x=%zz#%zz",
    ] {
        let path = cache.join(format!("{}.stav", blake3::hash(url.as_bytes()).to_hex()));
        fs::write(&path, &copy).unwrap();
        fs::write(
            dir.join("repo/main.stav"),
            format!("#! host {url}\nimport \"editor/ui\" as ui\ntab_width = ui.width(\"ab\")\n"),
        )
        .unwrap();
        let output = stav(&dir, &["check", "--offline", "repo/main.stav"], "");
        assert_eq!(output, "status: 0\n--- stdout\n--- stderr\n", "{url}");
        fs::remove_file(path).unwrap();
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

const FIX: &[(&str, &str)] = &[
    (
        "main.stav",
        "import \"./lib/m.stav\" as m\nstruct Root { a: Int, b: Int }\na = m.half(7)\ninclude \"./part.stav\"\n",
    ),
    ("lib/m.stav", "fn half(x: Int) -> Int = x / 2\n"),
    ("part.stav", "#! edition 1\nb = -7 / 2\n"),
];

fn unchanged(dir: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let found = fs::read_to_string(dir.join(name)).expect("the file is readable");
        assert_eq!(found, *text, "{name}");
    }
}

#[test]
fn fix_to_the_edition_of_the_files_changes_nothing() {
    let dir = fixture("fix_to_the_edition_of_the_files", FIX);
    assert_snapshot!(stav(&dir, &["fix", "main.stav", "--edition", "1"], ""), @"
    status: 0
    --- stdout
    --- stderr
    ");
    unchanged(&dir, FIX);
}

#[test]
fn fix_to_an_edition_that_is_not_read_is_a_usage_error() {
    let dir = fixture("fix_to_an_edition_that_is_not_read", FIX);
    assert_snapshot!(stav(&dir, &["fix", "main.stav", "--edition", "99"], ""), @"
    status: 2
    --- stdout
    --- stderr
    error: this release of Stav reads only edition 1, not edition 99
    ");
    assert_snapshot!(stav(&dir, &["fix", "main.stav", "--edition", "0"], ""), @"
    status: 2
    --- stdout
    --- stderr
    error: this release of Stav reads only edition 1, not edition 0
    ");
    unchanged(&dir, FIX);
}

#[test]
fn fix_reports_a_program_that_does_not_check_and_changes_nothing() {
    let files = [("main.stav", "struct Root { a: Int }\na = = 1\n")];
    let dir = fixture("fix_reports_a_program_that_does_not_check", &files);
    assert_snapshot!(stav(&dir, &["fix", "main.stav", "--edition", "1"], ""), @"
    status: 1
    --- stdout
    --- stderr
    error[E0210]: expected an expression, found `=`
      ┌─ main.stav:2:5
      │
    2 │ a = = 1
      │     ^
    ");
    unchanged(&dir, &files);
    let files = [("main.stav", "#! edition 7\nstruct Root { a: Int }\n")];
    let dir = fixture("fix_reports_an_unread_edition", &files);
    assert_snapshot!(stav(&dir, &["fix", "main.stav", "--edition", "1"], ""), @"
    status: 1
    --- stdout
    --- stderr
    error[E0731]: this release of Stav reads only edition 1, not edition 7
      ┌─ main.stav:1:12
      │
    1 │ #! edition 7
      │            ^
      │
      = help: a newer release of Stav reads newer editions
    ");
    unchanged(&dir, &files);
}

#[test]
fn fix_refuses_a_package_document() {
    let files = [("stav.pkg.stav", "name = \"app\"\n")];
    let dir = fixture("fix_refuses_a_package_document", &files);
    assert_snapshot!(stav(&dir, &["fix", "stav.pkg.stav", "--edition", "1"], ""), @"
    status: 2
    --- stdout
    --- stderr
    error[E0704]: a package manifest cannot be moved to another edition: `stav.pkg.stav`
     = help: use `stav check` to check it
    ");
    unchanged(&dir, &files);
}

#[test]
fn a_dash_reads_the_program_from_standard_input() {
    let dir = fixture(
        "a_dash_reads_the_program_from_standard_input",
        &[
            ("-", "struct Root { n: Int = 9 }\n"),
            ("lib.stav", "let one = 1\n"),
            ("part.stav", "m = 2\n"),
            ("sub/lib.stav", ""),
        ],
    );
    let program = "import \"./lib.stav\" as lib\nstruct Root { n: Int, m: Int, p: Path }\n\
                   n = lib.one\np = ./x\ninclude \"./part.stav\"\n";
    assert_snapshot!(stav(&dir, &["eval", "--canonical", "-"], program), @r#"
    status: 0
    --- stdout
    {"m":2,"n":1,"p":"./x"}
    --- stderr
    "#);
    assert_snapshot!(stav(&dir, &["eval", "--canonical", "./-"], program), @r#"
    status: 0
    --- stdout
    {"n":9}
    --- stderr
    "#);
    assert_snapshot!(stav(&dir, &["check", "-"], program), @r#"
    status: 0
    --- stdout
    --- stderr
    "#);
    assert_snapshot!(stav(&dir, &["check", "-"], "struct Root { n: Int = \"a\" }\n"), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0401]: expected `Int`, found `Str`
      ┌─ <stdin>:1:24
      │
    1 │ struct Root { n: Int = "a" }
      │                        ^^^

    "#);
    let below = stav(
        &dir.join("sub"),
        &["check", "--root-dir", "..", "-"],
        "struct Root {}\n",
    );
    assert!(below.contains("status: 0"), "{below}");
    let below = stav(&dir.join("sub"), &["check", "--root-dir", "..", "-"], "x");
    assert!(below.contains(" <stdin>:1:"), "{below}");
    assert_snapshot!(stav(&dir, &["check", "--root-dir", "sub", "-"], program), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0702]: entry file `<stdin>` is not inside an import root
     = help: add the directory that contains it to the import roots

    "#);
    let large = format!("struct Root {{}}\n#{}\n", "x".repeat(5 << 20));
    assert_snapshot!(stav(&dir, &["eval", "-"], &large), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0706]: `<stdin>` is larger than 4 MiB
     = help: split the file, or raise the limit with `--max-source-size`

    "#);
    let raised = stav(&dir, &["eval", "--max-source-size=6MiB", "-"], &large);
    assert!(raised.starts_with("status: 0\n"), "{raised}");
}

#[test]
fn standard_input_is_refused_in_the_directory_of_a_repository() {
    let dir = fixture(
        "standard_input_is_refused_in_the_directory_of_a_repository",
        &[(".git/<stdin>", "struct Root {}\n"), (".jj/repo", "")],
    );
    for name in [".git", ".jj"] {
        let args = ["check", "--root-dir", "..", "-"];
        let output = stav(&dir.join(name), &args, "struct Root {}\n");
        assert!(output.contains("error[E0701]"), "{output}");
        let reason = "a file inside `.git` or `.jj` is never read";
        assert!(output.contains(reason), "{output}");
    }
}

#[test]
fn standard_input_uses_the_packages_of_its_directory_as_a_file_does() {
    let program = "import \"pkg/words\" as w\nstruct Root { n: Int = w.n }\n";
    let dir = fixture(
        "standard_input_uses_the_packages_of_its_directory_as_a_file_does",
        &[("app.stav", program), ("stav.pkg.stav", MANIFEST)],
    );
    let file = stav(&dir, &["check", "app.stav"], "");
    assert!(file.contains("error[E07"), "{file}");
    let piped = stav(&dir, &["check", "-"], program);
    assert_eq!(piped, file.replace("app.stav", "<stdin>"));
    fs::remove_file(dir.join("stav.pkg.stav")).unwrap();
    assert_ne!(stav(&dir, &["check", "-"], program), piped);
}

#[cfg(unix)]
#[test]
fn standard_input_is_found_through_a_linked_root_directory() {
    let dir = fixture(
        "standard_input_is_found_through_a_linked_root_directory",
        &[("root/lib.stav", "let n = 1\n"), ("root/sub/x", "")],
    );
    std::os::unix::fs::symlink("root", dir.join("link")).unwrap();
    let program = "import \"../lib.stav\" as lib\nstruct Root { n: Int = lib.n }\n";
    let args = ["eval", "--canonical", "--root-dir", "../../link", "-"];
    let output = stav(&dir.join("root/sub"), &args, program);
    assert!(output.contains("{\"n\":1}"), "{output}");
}

#[test]
fn standard_input_names_a_host_interface_as_a_file_does() {
    let dir = fixture(
        "standard_input_names_a_host_interface_as_a_file_does",
        &[
            ("repo/sub/data/stav/hosts/editor.stav", EDITOR),
            ("repo/.jj/repo", ""),
            ("repo/lib.stav", "let name = \"a\"\n"),
            ("repo/sub/stav.host.stav", "host = \"editor\"\n"),
        ],
    );
    let sub = dir.join("repo/sub");
    let run = |args: &[&str], text: &str| stav(&sub, args, text);
    let program = "import \"../lib.stav\" as lib\nname = lib.name\n";
    assert_snapshot!(run(&["check", "-"], program), @r#"
    status: 0
    --- stdout
    --- stderr
    "#);
    assert_snapshot!(run(&["check", "-"], "#! host editor\nname = 1\n"), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0401]: expected `Str`, found `Int`
      ┌─ <stdin>:2:8
      │
    2 │ name = 1
      │        ^

    "#);
    assert_snapshot!(run(&["eval", "-"], "#! host editor\nname = \"a\"\n"), @r#"
    status: 2
    --- stdout
    --- stderr
    error: `<stdin>` names the host interface `editor`, which `stav` checks but cannot evaluate; evaluate it with the application
    "#);
    assert_snapshot!(run(&["check", "-"], EDITOR), @r#"
    status: 0
    --- stdout
    --- stderr
    "#);
    assert_snapshot!(run(&["check", "-"], "#! interface 1 stav 0.1.0\n#! root None\n"), @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0727]: there is no root struct `None`
      ┌─ <stdin>:1:1
      │
    1 │ #! interface 1 stav 0.1.0
      │ ^
      │
      = note: the error is `E0710`

    "#);
}

/// A sparse file is far larger than memory, so a command that reads it as a
/// whole fails in another way.
#[cfg(unix)]
#[test]
fn an_entry_larger_than_the_limit_is_not_read() {
    let dir = fixture("an_entry_larger_than_the_limit_is_not_read", &[]);
    fs::File::create(dir.join("app.stav"))
        .unwrap()
        .set_len(1 << 40)
        .unwrap();
    for args in [
        &["check", "app.stav"][..],
        &["eval", "app.stav"],
        &["why", "app.stav", "n"],
        &["call", "app.stav", "f"],
        &["fix", "--edition", "1", "app.stav"],
    ] {
        let output = stav(&dir, args, "");
        assert!(output.starts_with("status: 1\n"), "{args:?} {output}");
        let message = "error[E0706]: `app.stav` is larger than 4 MiB";
        assert!(output.contains(message), "{args:?} {output}");
    }
}

#[test]
fn init_writes_a_program_that_evaluates() {
    let dir = fixture("init_writes_a_program_that_evaluates", &[]);
    assert_snapshot!(stav(&dir, &["init"], ""), @r"
    status: 0
    --- stdout
    wrote `app.stav`, which this command evaluates:

      stav eval app.stav
    --- stderr
    ");
    assert_eq!(fs::read_to_string(dir.join("app.stav")).unwrap(), APP);
    assert!(stav(&dir, &["eval", "app.stav"], "").starts_with("status: 0\n"));
    assert!(stav(&dir, &["fmt", "--check", "app.stav"], "").starts_with("status: 0\n"));

    assert_snapshot!(stav(&dir, &["init", "my new/it's"], ""), @r"
    status: 0
    --- stdout
    wrote `my new/it's/app.stav`, which this command evaluates:

      stav eval 'my new/it'\''s/app.stav'
    --- stderr
    ");
    assert_eq!(
        fs::read_to_string(dir.join("my new/it's/app.stav")).unwrap(),
        APP
    );
    let dashed = stav(&dir, &["init", "--", "-x"], "");
    assert!(dashed.contains("  stav eval ./-x/app.stav\n"), "{dashed}");
}

#[test]
fn init_changes_nothing_where_the_name_is_taken() {
    let dir = fixture(
        "init_changes_nothing_where_the_name_is_taken",
        &[("app.stav", "mine"), ("taken/app.stav/x", "")],
    );
    assert_snapshot!(stav(&dir, &["init"], ""), @r"
    status: 2
    --- stdout
    --- stderr
    error: `app.stav` exists already, so nothing was changed
    ");
    assert_eq!(fs::read_to_string(dir.join("app.stav")).unwrap(), "mine");
    assert!(stav(&dir, &["init", "taken"], "").starts_with("status: 2\n"));
    let file = stav(&dir, &["init", "app.stav"], "");
    assert!(file.starts_with("status: 3\n"), "{file}");
}

#[cfg(unix)]
#[test]
fn init_does_not_write_through_a_dangling_link() {
    let dir = fixture("init_does_not_write_through_a_dangling_link", &[]);
    std::os::unix::fs::symlink("target.stav", dir.join("app.stav")).unwrap();
    let refused = stav(&dir, &["init"], "");
    assert!(refused.starts_with("status: 2\n"), "{refused}");
    assert!(refused.contains("`app.stav` exists already"), "{refused}");
    assert!(!dir.join("target.stav").exists());
}

#[test]
fn init_writes_the_program_of_the_readme() {
    let readme = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md");
    let readme = fs::read_to_string(readme).unwrap();
    let (_, rest) = readme.split_once("```stav\n").unwrap();
    let (program, _) = rest.split_once("```").unwrap();
    assert_eq!(program.replace("\r\n", "\n"), APP);
}

#[test]
fn fmt_takes_the_size_limit_of_source_files_as_an_option() {
    let large = format!("let  n = 1\n#{}\n", "x".repeat(5 << 20));
    let formatted = large.replacen("  ", " ", 1);
    let manifest = format!("#{}\n", "x".repeat(5 << 20));
    let files = [("app.stav", large.as_str()), ("stav.pkg.stav", &manifest)];
    let dir = fixture(
        "fmt_takes_the_size_limit_of_source_files_as_an_option",
        &files,
    );
    assert_snapshot!(stav(&dir, &["fmt", "app.stav"], ""), @r"
    status: 3
    --- stdout
    --- stderr
    error: cannot read `app.stav`: it is larger than 4 MiB
    ");
    assert_snapshot!(stav(&dir, &["fmt", "--max-source-size", "1536KiB", "-"], &large), @r"
    status: 3
    --- stdout
    --- stderr
    error: cannot read `<stdin>`: it is larger than 1536 KiB
    ");
    let piped = stav(&dir, &["fmt", "--max-source-size", "16MiB", "-"], &large);
    assert!(piped.starts_with(&format!("status: 0\n--- stdout\n{formatted}")));
    let written = stav(&dir, &["fmt", "--max-source-size", "16MiB", "app.stav"], "");
    assert!(written.starts_with("status: 0\n"), "{written}");
    assert_eq!(fs::read_to_string(dir.join("app.stav")).unwrap(), formatted);
    let manifest = stav(
        &dir,
        &["fmt", "--max-source-size", "16MiB", "stav.pkg.stav"],
        "",
    );
    assert!(manifest.contains("it is larger than 4 MiB"), "{manifest}");
}

/// Standard error has no buffer, so each piece written alone is a system
/// call. A datagram socket keeps the writes apart, so they can be counted.
#[cfg(unix)]
#[test]
fn a_diagnostic_is_written_in_one_piece() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixDatagram;

    let files = [("main.stav", "struct Root { n: Int }\nn = \"a\"\n")];
    let dir = fixture("a_diagnostic_is_written_in_one_piece", &files);
    for format in ["human", "json"] {
        let (read, write) = UnixDatagram::pair().unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_stav"))
            .args(["check", "main.stav", "--message-format", format])
            .current_dir(&dir)
            .stderr(OwnedFd::from(write))
            .spawn()
            .unwrap();
        let mut buffer = vec![0; 64 * 1024];
        read.set_read_timeout(Some(std::time::Duration::from_secs(60)))
            .unwrap();
        let len = read.recv(&mut buffer).unwrap();
        let text = String::from_utf8_lossy(&buffer[..len]).into_owned();
        assert!(text.contains("E0401") && text.ends_with('\n'), "{text}");
        child.wait().unwrap();
    }
}

#[test]
fn import_prints_a_program_that_holds_the_data() {
    let document = r#"{"port": 80, "servers": {"a": {"up": true}, "b": {"up": null}}}"#;
    let files = [("app.json", document)];
    let dir = fixture("import_prints_a_program_that_holds_the_data", &files);
    let output = stav(&dir, &["import", "app.json"], "");
    assert_snapshot!(output, @"
    status: 0
    --- stdout
    struct Root {
      port:    Int
      servers: Map<Str, Server> block server
    }

    struct Server {
      up: Option<Bool>
    }

    port = 80

    server a { up = true }
    server b { up = none }
    --- stderr
    ");
    let piped = ["import", "-", "--from", "json", "--root", "App"];
    let renamed = output.replace("struct Root", "struct App");
    assert_eq!(stav(&dir, &piped, document), renamed);

    let program = output.split("--- stdout\n").nth(1).unwrap();
    let program = program.split("--- stderr\n").next().unwrap();
    assert_snapshot!(stav(&dir, &["fmt", "--check", "-"], program), @"
    status: 0
    --- stdout
    --- stderr
    ");
    assert_snapshot!(stav(&dir, &["eval", "--canonical", "-"], program), @r#"
    status: 0
    --- stdout
    {"port":80,"servers":{"a":{"up":true},"b":{"up":null}}}
    --- stderr
    "#);
}

#[test]
fn import_reads_toml_with_its_dates_as_strings() {
    let document = "\u{feff}title = 'app'\r\nstart = 07:32:00.1200\r\n\r\n\
        [servers.web]\r\nport = 0x50\r\nsince = 1979-05-27 07:32:00Z\r\n\
        [limits]\r\nburst = 1.5\r\n[servers.db]\r\nport = 5_432\r\n";
    let files = [
        ("app.toml", document),
        ("empty.toml", ""),
        ("inf.toml", "a = 1\nb = [1.0, -inf]\n"),
        ("twice.toml", "[a]\nb = 1\n\n[a]\nc = 2\n"),
    ];
    let dir = fixture("import_reads_toml_with_its_dates_as_strings", &files);
    let outputs: Vec<String> = files
        .iter()
        .map(|(name, _)| stav(&dir, &["import", name], ""))
        .collect();
    let piped = stav(&dir, &["import", "-", "--from", "toml"], document);
    assert_eq!(piped, outputs[0]);
    assert_snapshot!(outputs.join("\n"), @r#"
    status: 0
    --- stdout
    struct Root {
      title:   Str
      start:   Str
      servers: Map<Str, Server> block server
      limits:  Limits
    }

    struct Server {
      port:  Int
      since: Option<Str>
    }

    struct Limits {
      burst: Float
    }

    title = "app"
    start = "07:32:00.1200"

    server web { port = 80, since = "1979-05-27T07:32:00Z" }
    server db { port = 5432 }

    limits { burst = 1.5 }
    --- stderr

    status: 0
    --- stdout
    struct Root {}
    --- stderr

    status: 1
    --- stdout
    --- stderr
    error: the number is not finite
      ┌─ inf.toml:2:11
      │
    2 │ b = [1.0, -inf]
      │           ^^^^


    status: 1
    --- stdout
    --- stderr
    error: the document defines this key twice
      ┌─ twice.toml:4:2
      │
    1 │ [a]
      │  - first given here
      ·
    4 │ [a]
      │  ^
    "#);
}

#[test]
fn import_reads_yaml_with_its_aliases_expanded() {
    let document = "\u{feff}# Not kept.\r\nbase: &base\r\n  country: no\r\n  mode: 0o17\r\n\
        servers:\r\n  web: {conf: *base, since: 2001-12-14}\r\n  db:\r\n    conf: *base\r\n\
        \x20   note: |\r\n      a\r\n      b\r\n";
    let files = [
        ("app.yaml", document),
        ("tag.yml", "a: !!str 1\nb: 2\n"),
        ("cycle.yml", "a: &a\n  b: [*a]\n"),
        ("twice.yml", "é: 1\nb:\n  - {c: 1, 'c': 2}\n"),
        ("several.yml", "a: 1\n---\na: 2\n"),
        ("empty.yml", ""),
    ];
    let dir = fixture("import_reads_yaml_with_its_aliases_expanded", &files);
    let outputs: Vec<String> = files
        .iter()
        .map(|(name, _)| stav(&dir, &["import", name], ""))
        .collect();
    let piped = stav(&dir, &["import", "-", "--from", "yaml"], document);
    assert_eq!(piped, outputs[0]);
    assert_snapshot!(outputs.join("\n"), @r#"
    status: 0
    --- stdout
    struct Root {
      base:    Base
      servers: Map<Str, Server> block server
    }

    struct Base {
      country: Str
      mode:    Int
    }

    struct Server {
      conf:  Conf
      since: Option<Str>
      note:  Option<Str>
    }

    struct Conf {
      country: Str
      mode:    Int
    }

    base { country = "no", mode = 15 }

    server web {
      conf { country = "no", mode = 15 }
      since = "2001-12-14"
    }
    server db {
      conf { country = "no", mode = 15 }
      note = "a\nb\n"
    }
    --- stderr

    status: 1
    --- stdout
    --- stderr
    error: a tag is not imported, so write the value without it
      ┌─ tag.yml:1:4
      │
    1 │ a: !!str 1
      │    ^^^^^


    status: 1
    --- stdout
    --- stderr
    error: the alias is inside the node of its own anchor
      ┌─ cycle.yml:2:7
      │
    2 │   b: [*a]
      │       ^^


    status: 1
    --- stdout
    --- stderr
    error: the object has this key twice
      ┌─ twice.yml:3:12
      │
    3 │   - {c: 1, 'c': 2}
      │      -     ^^^
      │      │      
      │      first given here


    status: 1
    --- stdout
    --- stderr
    error: the file has more than one document
      ┌─ several.yml:2:1
      │
    2 │ ---
      │ ^^^


    status: 1
    --- stdout
    --- stderr
    error: the document is empty
      ┌─ empty.yml:1:1
      │
    1 │ 
      │ ^
    "#);
}

#[test]
fn import_refuses_many_aliases_of_a_long_text() {
    let dir = fixture("import_refuses_many_aliases_of_a_long_text", &[]);
    let long = "x".repeat(64 << 10);
    for node in [
        long.clone(),
        format!("{{{long}: 1}}"),
        format!("{{\"{long} \": 1}}"),
        format!("{{\"{long} \": []}}"),
    ] {
        let text = format!("a: &a {node}\nb: [{}]\n", "*a,".repeat(32_000));
        let output = stav(&dir, &["import", "-", "--from", "yaml"], &text);
        assert!(
            output.starts_with("status: 1\n--- stdout\n--- stderr\n")
                && output.contains("the program of this document exceeds a limit of Stav"),
            "{output}"
        );
    }
}

#[test]
fn import_refuses_a_document_without_printing_a_program() {
    let long = format!("{{\"a\": \"{}\"}}", "x".repeat(4 << 20));
    let files = [
        ("twice.json", "{\n  \"a\": {\"b\": 1, \"b\": 2}\n}\n"),
        ("list.json", "[1]"),
        ("empty.json", ""),
        ("large.json", &*long),
    ];
    let dir = fixture(
        "import_refuses_a_document_without_printing_a_program",
        &files,
    );
    let outputs: Vec<String> = files
        .iter()
        .map(|(name, _)| stav(&dir, &["import", name], ""))
        .collect();
    assert_snapshot!(outputs.join("\n"), @r#"
    status: 1
    --- stdout
    --- stderr
    error: the object has this key twice
      ┌─ twice.json:2:17
      │
    2 │   "a": {"b": 1, "b": 2}
      │         ---     ^^^
      │         │        
      │         first given here


    status: 1
    --- stdout
    --- stderr
    error: the root of the document is not an object
      ┌─ list.json:1:1
      │
    1 │ [1]
      │ ^


    status: 1
    --- stdout
    --- stderr
    error: the document is empty
      ┌─ empty.json:1:1
      │
    1 │ 
      │ ^


    status: 1
    --- stdout
    --- stderr
    error: cannot read `large.json`: it is larger than 4 MiB
    "#);
    let json = ["import", "list.json", "--message-format", "json"];
    assert_snapshot!(stav(&dir, &json, ""), @r#"
    status: 1
    --- stdout
    --- stderr
    {"code":"","severity":"error","message":"the root of the document is not an object","labels":[{"file":"list.json","start":{"line":1,"col":1},"end":{"line":1,"col":2},"message":"","primary":true}],"notes":[],"help":null}
    "#);
}

#[test]
fn import_says_what_it_cannot_read() {
    let files = [("app.conf", "{}"), ("app.json", "{}")];
    let dir = fixture("import_says_what_it_cannot_read", &files);
    fs::write(dir.join("latin.json"), b"{\"a\": \"\xe9\"}").unwrap();
    let commands: [&[&str]; 6] = [
        &["import", "missing.json"],
        &["import", "latin.json"],
        &["import", "app.conf"],
        &["import", "-"],
        &["import", "app.json", "--root", "app"],
        &["import", "app.json", "--root", "Str"],
    ];
    let outputs = commands.map(|args| stav(&dir, args, ""));
    assert_snapshot!(outputs.join("\n"), @"
    status: 3
    --- stdout
    --- stderr
    error: cannot read `missing.json`: no such file or directory

    status: 3
    --- stdout
    --- stderr
    error: cannot read `latin.json`: not valid UTF-8

    status: 2
    --- stdout
    --- stderr
    error: the name `app.conf` does not tell the format, so give it with `--from`

    status: 2
    --- stdout
    --- stderr
    error: the name `<stdin>` does not tell the format, so give it with `--from`

    status: 2
    --- stdout
    --- stderr
    error: invalid value 'app' for '--root <STRUCT>': a struct needs a name that starts with an uppercase letter and that no built-in type has

    For more information, try '--help'.

    status: 2
    --- stdout
    --- stderr
    error: invalid value 'Str' for '--root <STRUCT>': a struct needs a name that starts with an uppercase letter and that no built-in type has

    For more information, try '--help'.
    ");
}
