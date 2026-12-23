//! Runs `stav repl` with a script on standard input and compares its
//! transcript with snapshots.

mod support;

use insta::assert_snapshot;

use support::{fixture, stav, stav_bytes};

/// Runs `stav repl` with `args` and `script` in a directory named after
/// the test.
fn run(name: &str, files: &[(&str, &str)], args: &[&str], script: &str) -> String {
    let dir = fixture(name, files);
    let mut argv = vec!["repl"];
    argv.extend_from_slice(args);
    stav(&dir, &argv, script)
}

#[test]
fn repl_prints_the_value_of_an_expression() {
    assert_snapshot!(
        run("repl_prints_the_value_of_an_expression", &[], &[], "1 + 2\n"),
        @r#"
    status: 0
    --- stdout
    3
    --- stderr
    "#
    );
}

#[test]
fn repl_keeps_a_declaration_for_later_lines() {
    assert_snapshot!(
        run(
            "repl_keeps_a_declaration_for_later_lines",
            &[],
            &[],
            "fn double(n: Int) -> Int = n * 2\ndouble(21)\n",
        ),
        @r#"
    status: 0
    --- stdout
    42
    --- stderr
    "#
    );
}

#[test]
fn repl_echoes_a_let_and_keeps_its_binding() {
    assert_snapshot!(
        run(
            "repl_echoes_a_let_and_keeps_its_binding",
            &[],
            &[],
            "let n = 1\nn + 1\n",
        ),
        @r#"
    status: 0
    --- stdout
    1
    2
    --- stderr
    "#
    );
}

#[test]
fn repl_prints_a_struct_as_data() {
    assert_snapshot!(
        run(
            "repl_prints_a_struct_as_data",
            &[],
            &[],
            "struct Point { x: Int, y: Int }\nPoint { x = 1, y = 2 }\n",
        ),
        @r#"
    status: 0
    --- stdout
    {
      "x": 1,
      "y": 2
    }
    --- stderr
    "#
    );
}

#[test]
fn repl_reports_a_declaration_that_does_not_check_and_keeps_the_session() {
    assert_snapshot!(
        run(
            "repl_reports_a_declaration_that_does_not_check_and_keeps_the_session",
            &[],
            &[],
            "struct P { x: Int }\nstruct P { y: Int }\nP { x = 1 }\n",
        ),
        @r#"
    status: 1
    --- stdout
    {
      "x": 1
    }
    --- stderr
    error[E0306]: `P` is declared more than once
      ┌─ <repl>:1:8
      │
    1 │ struct P { y: Int }
      │        ^
      │
      ┌─ <repl>:1:8
      │
    1 │ struct P { x: Int }
      │        - first declared here
      │
      = help: rename or remove one of the declarations
    "#
    );
}

#[test]
fn repl_reports_an_expression_that_does_not_check() {
    assert_snapshot!(
        run(
            "repl_reports_an_expression_that_does_not_check",
            &[],
            &[],
            "1 + \"x\"\n",
        ),
        @r#"
    status: 1
    --- stdout
    --- stderr
    error[E0401]: `+` needs two `Int` or two `Float` values, found `Int` and `Str`
      ┌─ <repl>:1:3
      │
    1 │ 1 + "x"
      │   ^
    "#
    );
}

#[test]
fn repl_reports_a_value_with_no_data_form() {
    assert_snapshot!(
        run(
            "repl_reports_a_value_with_no_data_form",
            &[],
            &[],
            "let f = fn(n: Int) -> Int = n\nf\n",
        ),
        @"
    status: 1
    --- stdout
    --- stderr
    error[E0412]: a `Data` value cannot hold `Fn(Int) -> Int`
      ┌─ <repl>:1:1
      │
    1 │ f
      │ ^
      │
      = help: functions, parts and capabilities are not data
    "
    );
}

#[test]
fn repl_reads_imports_from_the_root_directory() {
    assert_snapshot!(
        run(
            "repl_reads_imports_from_the_root_directory",
            &[("lib.stav", "fn twice(n: Int) -> Int = n * 2\n")],
            &[],
            "import \"./lib.stav\" as lib\nlib.twice(4)\n",
        ),
        @r#"
    status: 0
    --- stdout
    8
    --- stderr
    "#
    );
}

#[test]
fn repl_allows_recursion() {
    assert_snapshot!(
        run(
            "repl_allows_recursion",
            &[],
            &[],
            "fn count(n: Int) -> Int = if n == 0 { 0 } else { count(n - 1) }\ncount(3)\n",
        ),
        @r#"
    status: 0
    --- stdout
    0
    --- stderr
    "#
    );
}

#[test]
fn repl_applies_the_step_limit_of_each_line() {
    assert_snapshot!(
        run(
            "repl_applies_the_step_limit_of_each_line",
            &[],
            &["--fuel", "100"],
            "fold(range(0, 1000), 0, fn(acc: Int, n: Int) -> Int = acc + n)\n",
        ),
        @"
    status: 1
    --- stdout
    --- stderr
    error[E0611]: evaluation needs more than 100 steps
      ┌─ <repl>:1:6
      │
    1 │ fold(range(0, 1000), 0, fn(acc: Int, n: Int) -> Int = acc + n)
      │      ^^^^^^^^^^^^^^
      │
      = help: make the computation smaller, or raise the step limit
    "
    );
}

#[test]
fn repl_lists_its_commands() {
    assert_snapshot!(
        run(
            "repl_lists_its_commands",
            &[],
            &[],
            ":help\n:quit\n1 + 1\n",
        ),
        @"
    status: 0
    --- stdout
      <declaration>  struct, type, fn, import or let, kept for later lines
      <expression>   checked and evaluated, and its value printed
      # comment      a line whose first character is `#` is skipped
      <blank line>   ends a construct that is not finished
      :help          this list
      :load <path>   adds the text of a file to the session, under the root directory
      :quit          ends the session, as the end of the input does
      :reset         forgets every declaration
      :show          prints the session
      :type <expr>   prints the type of an expression, which is not evaluated
    --- stderr
    "
    );
}

#[test]
fn repl_shows_and_resets_the_session() {
    assert_snapshot!(
        run(
            "repl_shows_and_resets_the_session",
            &[],
            &[],
            "let n = 7\n:show\n:reset\nn\n",
        ),
        @"
    status: 1
    --- stdout
    7
    let n = 7
    --- stderr
    error[E0302]: unknown name `n`
      ┌─ <repl>:1:1
      │
    1 │ n
      │ ^
    "
    );
}

#[test]
fn repl_loads_a_file_into_the_session() {
    assert_snapshot!(
        run(
            "repl_loads_a_file_into_the_session",
            &[("lib.stav", "fn triple(n: Int) -> Int = n * 3\n")],
            &[],
            ":load lib.stav\ntriple(2)\n",
        ),
        @r#"
    status: 0
    --- stdout
    6
    --- stderr
    "#
    );
}

#[test]
fn repl_reports_an_unknown_command() {
    assert_snapshot!(
        run("repl_reports_an_unknown_command", &[], &[], ":nope\n:quit\n"),
        @r#"
    status: 1
    --- stdout
    --- stderr
    error: `:nope` is not a command, and `:help` lists the commands
    "#
    );
}

#[test]
fn repl_with_no_input_prints_nothing() {
    assert_snapshot!(
        run("repl_with_no_input_prints_nothing", &[], &[], ""),
        @r#"
    status: 0
    --- stdout
    --- stderr
    "#
    );
}

#[test]
fn repl_accepts_every_name_that_is_free() {
    assert_snapshot!(
        run(
            "repl_accepts_every_name_that_is_free",
            &[],
            &[],
            "struct Repl { result: Int }\nlet __repl = 2\nRepl { result = __repl }\n",
        ),
        @r#"
    status: 0
    --- stdout
    2
    {
      "result": 2
    }
    --- stderr
    "#
    );
}

#[test]
fn repl_reports_a_file_it_cannot_load() {
    assert_snapshot!(
        run(
            "repl_reports_a_file_it_cannot_load",
            &[],
            &[],
            ":load missing.stav\n:quit\n",
        ),
        @r#"
    status: 1
    --- stdout
    --- stderr
    error: cannot read `missing.stav`: no such file or directory
    "#
    );
}

#[test]
fn repl_load_reports_ordinary_read_errors_at_the_selected_name() {
    use std::fs;

    let dir = fixture(
        "repl_load_reports_ordinary_read_errors_at_the_selected_name",
        &[],
    );
    fs::create_dir(dir.join("folder")).unwrap();
    fs::File::create(dir.join("large.stav"))
        .unwrap()
        .set_len(stav::MAX_SOURCE_LEN as u64 + 1)
        .unwrap();
    fs::write(dir.join("invalid.stav"), [0xff]).unwrap();

    let check = |prefix: &str| {
        let script = format!(
            ":load {prefix}folder\n:load {prefix}large.stav\n:load {prefix}invalid.stav\n:load {prefix}missing.stav\n"
        );
        assert_eq!(
            stav(&dir, &["repl"], &script),
            format!(
                "status: 1\n--- stdout\n--- stderr\n\
                 error: `{prefix}folder` is not a file\n\
                 error: `{prefix}large.stav` is larger than {} bytes\n\
                 error: cannot read `{prefix}invalid.stav`: invalid data\n\
                 error: cannot read `{prefix}missing.stav`: no such file or directory\n",
                stav::MAX_SOURCE_LEN
            )
        );
    };
    check("");
    #[cfg(unix)]
    {
        for name in ["folder", "large.stav", "invalid.stav", "missing.stav"] {
            std::os::unix::fs::symlink(name, dir.join(format!("link-{name}"))).unwrap();
        }
        check("link-");
    }
}

#[test]
fn repl_skips_a_comment_line() {
    assert_snapshot!(
        run(
            "repl_skips_a_comment_line",
            &[],
            &[],
            "# a comment\n1 + 1\n",
        ),
        @r#"
    status: 0
    --- stdout
    2
    --- stderr
    "#
    );
}

#[test]
fn repl_refuses_an_include() {
    assert_snapshot!(
        run(
            "repl_refuses_an_include",
            &[("part.stav", "width = 80\n")],
            &[],
            "include \"./part.stav\"\n1\n",
        ),
        @r#"
    status: 1
    --- stdout
    1
    --- stderr
    error: an `include` adds attributes to a root, and a session has no root; declare the value instead
    "#
    );
}

#[test]
fn repl_reports_a_warning_once() {
    assert_snapshot!(
        run(
            "repl_reports_a_warning_once",
            &[],
            &[],
            "struct FnName { x: Int }\nlet a = 1\na\n",
        ),
        @"
    status: 0
    --- stdout
    1
    1
    --- stderr
    warning[W0301]: `FnName` is also the name of a built-in type
      ┌─ <repl>:1:8
      │
    1 │ struct FnName { x: Int }
      │        ^^^^^^
      │
      = help: the declaration shadows the built-in type in this file
    "
    );
}

#[test]
fn repl_does_not_call_a_declaration_unread() {
    assert_snapshot!(
        run(
            "repl_does_not_call_a_declaration_unread",
            &[],
            &[],
            "let x = 1\nlet y = let a = 1 in a\nlet z = let dead = 1 in 2\nx\n",
        ),
        @"
    status: 0
    --- stdout
    1
    1
    2
    1
    --- stderr
    warning[W0303]: nothing reads `dead`
      ┌─ <repl>:1:13
      │
    1 │ let z = let dead = 1 in 2
      │             ^^^^
      │
      = help: remove it, or rename it to `_dead` to keep it
    "
    );
}

#[test]
fn repl_counts_the_errors_of_each_construct() {
    assert_snapshot!(run(
        "repl_counts_the_errors_of_each_construct",
        &[],
        &["--max-errors", "1"],
        "x + y\nx + y + z\n",
    ));
}

#[test]
fn repl_drops_a_binding_without_a_value() {
    assert_snapshot!(run(
        "repl_drops_a_binding_without_a_value",
        &[("lib.stav", "let ok = 1\nlet bad = 1 / 0\n")],
        &[],
        "let b = 1 / 0\n1\n:load lib.stav\nlet ok = 2\nlet b = 3\n:show\n",
    ));
}

#[test]
fn repl_shows_each_error_in_the_text_it_is_in() {
    assert_snapshot!(run(
        "repl_shows_each_error_in_the_text_it_is_in",
        &[
            (
                "lib.stav",
                "# The first line.\nfn double(n: Int) -> Int = n * 2\nlet zero = 0\n",
            ),
            ("wrong.stav", "\nlet a = 1 + \"x\"\n"),
            ("app.stav", "let b = 1\nport = 80\n")
        ],
        &[],
        ":load lib.stav\n:load wrong.stav\n:load app.stav\nlet a = 1\nfn double() -> Int = 1\n  let a = 2\n10 / zero\n",
    ));
}

#[test]
fn repl_refuses_what_follows_an_expression() {
    assert_snapshot!(run(
        "repl_refuses_what_follows_an_expression",
        &[],
        &[],
        "1, result = 7\n1, let b = 2\nlet c = 1, wide = 3\nb\n",
    ));
}

#[test]
fn repl_suggests_only_names_of_the_user() {
    let long = |letter: &str, len: usize| letter.repeat(len);
    let script = format!(
        "__repl\n__rep\n{}\n{}\n{}\nlet count = 1\ncuont\n",
        long("a", 63),
        long("b", 64),
        long("a", 60) + &long("c", 20),
    );
    let output = run("repl_suggests_only_names_of_the_user", &[], &[], &script);
    assert_eq!(output.matches("unknown name").count(), 6, "{output}");
    assert_eq!(output.matches("did you mean").count(), 1, "{output}");
    assert!(output.contains("did you mean `count`?"), "{output}");
}

#[test]
fn repl_leaves_every_name_to_the_user() {
    let names = ["a", "b", "ab"].map(|letters| letters.repeat(64 / letters.len()));
    let mut script: String = names
        .iter()
        .map(|name| format!("let {name} = 1\n"))
        .collect();
    script.push_str(&format!("{}\n", names.join(" + ")));
    assert_eq!(
        run("repl_leaves_every_name_to_the_user", &[], &[], &script),
        "status: 0\n--- stdout\n1\n1\n1\n3\n--- stderr\n"
    );
}

#[test]
fn repl_reads_a_file_with_any_name() {
    assert_eq!(
        run(
            "repl_reads_a_file_with_any_name",
            &[("repl.stav", "let n = 4\n")],
            &[],
            "import \"./repl.stav\" as r\nr.n\n",
        ),
        "status: 0\n--- stdout\n4\n--- stderr\n"
    );
}

#[test]
fn repl_reads_a_construct_over_several_lines() {
    assert_eq!(
        run(
            "repl_reads_a_construct_over_several_lines",
            &[],
            &[],
            "fn sum(a: Int,\n  # The second one.\n  b: Int) -> Int =\n  a + b\nsum(1,\n2)\n\
             1 +\n2\nif false { 1 }\nelse { 4 }\nlet list = [\n5,\n]\n",
        ),
        "status: 0\n--- stdout\n3\n3\n4\n[\n  5\n]\n--- stderr\n"
    );
}

#[test]
fn repl_keeps_every_line_of_a_multi_line_string() {
    assert_eq!(
        run(
            "repl_keeps_every_line_of_a_multi_line_string",
            &[],
            &[],
            "let s = \"\"\"\n  (\n\n  # two  \n  :quit #{[\n1][0]}\n  \"\"\"\n:show\n",
        ),
        "status: 0\n--- stdout\n\"(\\n\\n# two  \\n:quit 1\\n\"\n\
         let s = \"\"\"\n  (\n\n  # two  \n  :quit #{[\n1][0]}\n  \"\"\"\n--- stderr\n"
    );
}

#[test]
fn repl_answers_before_it_reads_the_next_line() {
    assert_snapshot!(run(
        "repl_answers_before_it_reads_the_next_line",
        &[],
        &[],
        "true\n&& false\n2\n",
    ));
}

#[test]
fn repl_ends_an_unfinished_construct_once() {
    assert_snapshot!(run(
        "repl_ends_an_unfinished_construct_once",
        &[],
        &[],
        "1 +\n\n2\n(3 4\n5\n\"(\n6\nstruct P {\n  x: Int\n",
    ));
}

#[test]
fn repl_shows_the_line_of_an_error_in_a_construct() {
    assert_snapshot!(run(
        "repl_shows_the_line_of_an_error_in_a_construct",
        &[],
        &[],
        "[1,\n  \"x\"]\nfn f(n: Int) -> Int =\n  n + m\n",
    ));
}

#[test]
fn repl_reads_lines_that_end_in_crlf() {
    assert_eq!(
        run(
            "repl_reads_lines_that_end_in_crlf",
            &[],
            &[],
            "let s = \"\"\"\r\n  a\r\n\r\n  b\r\n  \"\"\"\r\n\r\n1 +\r\n1\r\n:quit\r\n",
        ),
        "status: 0\n--- stdout\n\"a\\n\\nb\\n\"\n2\n--- stderr\n"
    );
}

#[test]
fn repl_goes_on_after_text_that_is_not_utf_8() {
    let dir = fixture("repl_goes_on_after_text_that_is_not_utf_8", &[]);
    let script = b"\"caf\xe9\"\n1\n\"\"\"\n  \xc3\xa9\xff\n  \"\"\"\n2\n# \xff\n3";
    assert_eq!(
        stav_bytes(&dir, &["repl"], script),
        "status: 1\n--- stdout\n1\n2\n3\n--- stderr\n\
         error: the input is not UTF-8 at 1:5\n\
         error: the input is not UTF-8 at 2:4\n\
         error: the input is not UTF-8 at 1:3\n"
    );
}

#[test]
fn repl_prints_a_type_without_evaluating() {
    assert_snapshot!(run(
        "repl_prints_a_type_without_evaluating",
        &[("lib.stav", "struct Point { x: Int where 0.. }\n")],
        &["--fuel", "1"],
        "import \"./lib.stav\" as lib\nfn half(n: Int) -> Option<Int> = none\ntype Level = low | high(n: Int)\n\
         :type 1 / 0\n:type half\n:type { a = [1.5] }\n:type lib.Point { x = 1 }\n:type Level.low\n\
         :type [\n  half(1),\n]\n:type fold(range(0, 1000000), 0, fn(a: Int, n: Int) -> Int = a + n)\n:show\n",
    ));
}

#[test]
fn repl_reports_an_expression_without_a_type() {
    assert_snapshot!(run(
        "repl_reports_an_expression_without_a_type",
        &[],
        &[],
        ":type\n:type none\n:type 1 +\n  \"x\"\n:type (1 2\n:type 1, 2\n:types 1\n:type 1 # one\n",
    ));
}

#[test]
fn repl_takes_an_import_after_another_declaration() {
    assert_snapshot!(run(
        "repl_takes_an_import_after_another_declaration",
        &[
            ("lib.stav", "fn twice(n: Int) -> Int = n * 2\n"),
            (
                "more.stav",
                "#! edition 1\n# Before the import.\nimport \"./lib.stav\" as more, let four = more.twice(2)\n",
            ),
        ],
        &[],
        ":load more.stav\nlet n = 3\nimport \"./lib.stav\" as lib # late\nlib.twice(n) + four\n\
         :type lib.twice\nimport \"./none.stav\" as gone\n  import \"./lib.stav\" as n\nm\nlib.twice(\"x\")\n\
         let bad = n +\n  \"x\"\n:show\n",
    ));
}

#[test]
fn repl_leaves_out_a_byte_order_mark() {
    assert_eq!(
        run(
            "repl_leaves_out_a_byte_order_mark",
            &[],
            &[],
            "\u{feff}let n = 1\nn\n",
        ),
        "status: 0\n--- stdout\n1\n1\n--- stderr\n"
    );
    let dir = fixture("repl_leaves_out_a_byte_order_mark", &[]);
    assert_eq!(
        stav_bytes(&dir, &["repl"], b"\xef\xbb\xbf1 \xff\n2\n"),
        "status: 1\n--- stdout\n2\n--- stderr\nerror: the input is not UTF-8 at 1:3\n"
    );
    let later = run(
        "repl_leaves_out_a_byte_order_mark",
        &[],
        &[],
        "1\n\u{feff}2\n",
    );
    assert!(later.starts_with("status: 1"), "{later}");
}

#[test]
fn repl_reads_a_long_unfinished_construct_in_time() {
    let text = "  a \"b\" of a script\n\n".repeat(40_000);
    let list = "  12345,\n".repeat(40_000);
    let script = format!(
        "fn s() -> Str = \"\"\"\n{text}  \"\"\"\nfn xs() -> List<Int> = [\n{list}]\nlen(xs())\n[\n{list}"
    );
    let dir = fixture("repl_reads_a_long_unfinished_construct_in_time", &[]);
    let (send, output) = std::sync::mpsc::channel();
    std::thread::spawn(move || send.send(stav(&dir, &["repl"], &script)));
    let output = output
        .recv_timeout(std::time::Duration::from_secs(120))
        .expect("the session ends in time");
    assert!(
        output
            .starts_with("status: 1\n--- stdout\n40000\n--- stderr\nerror[E0210]: unclosed `[`\n"),
        "{output}"
    );
}

#[test]
fn repl_speaks_of_the_input_that_ends() {
    assert_snapshot!(run(
        "repl_speaks_of_the_input_that_ends",
        &[("cut.stav", "let n =\n")],
        &[],
        "let x = 1, import \"./a.stav\"\n:load cut.stav\n1 +\n",
    ));
}
