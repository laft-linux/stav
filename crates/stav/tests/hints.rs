//! Checks the help lines that say what to write in place of syntax that
//! Stav does not have.
//!
//! A fixture holds many small programs. The text before the first line
//! `#- case` is the prelude, which declares the root struct `Root`, and each
//! `#- case` starts an entry file of its own. The snapshot shows every entry
//! with what the checker reports for it.

use std::fs;
use std::path::Path;

use stav::{Diagnostics, Host, ImportRoot, MemoryLoader, RootSpec, Source, check};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/hints")
        .join(name);
    fs::read_to_string(path).expect("the fixture is readable")
}

/// Checks `entry` under `prelude` and returns the diagnostics, which are
/// empty for a program that checks without warnings.
fn report(prelude: &str, entry: &str) -> Diagnostics {
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", entry));
    host.prelude = vec![Source::new("prelude", prelude)];
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    match check(&host, &root) {
        Ok(checked) => checked.warnings().clone(),
        Err(diagnostics) => diagnostics,
    }
}

fn snapshot(name: &str) -> String {
    let text = fixture(name);
    let mut parts = text.split("#- case\n");
    let prelude = parts.next().expect("a fixture has a prelude");
    let mut out = String::new();
    for entry in parts {
        let diagnostics = report(prelude, entry);
        out.push_str(entry);
        out.push_str("---\n");
        if diagnostics.is_empty() {
            out.push_str("checks\n");
        }
        out.push_str(&diagnostics.to_string());
        out.push('\n');
    }
    out
}

#[test]
fn foreign_syntax_names_what_to_write() {
    insta::assert_snapshot!(snapshot("foreign_syntax.stav"));
}

#[test]
fn text_with_another_meaning_gets_no_hint() {
    insta::assert_snapshot!(snapshot("no_hint.stav"));
}

/// The help of the first diagnostic of `entry`.
fn first_help(prelude: &str, entry: &str) -> Option<String> {
    let diagnostics = report(prelude, entry);
    let first = diagnostics.iter().next()?;
    first.diagnostic.help.clone()
}

#[test]
fn the_named_replacement_checks() {
    let text = fixture("foreign_syntax.stav");
    let prelude = text.split("#- case\n").next().expect("a prelude");
    for (written, help, edited) in [
        ("n: 8080", "write `n = 8080`", "n = 8080"),
        ("n: 8080 # port", "write `n = 8080`", "n = 8080 # port"),
        ("s: \"x\"", "write `s = \"x\"`", "s = \"x\""),
        ("\"n\": 1", "write `\"n\" = 1`", "\"n\" = 1"),
        (
            "s = 'x y'",
            "strings use double quotes: `\"x y\"`",
            "s = \"x y\"",
        ),
        ("// text", "comments start with `#`", "# text"),
        (
            "s = \"a\" + \"b\"",
            "join strings with `++`",
            "s = \"a\" ++ \"b\"",
        ),
        ("o = null", "the absent value is `none`", "o = none"),
        ("b = true and false", "write `&&`", "b = true && false"),
        ("b = true or false", "write `||`", "b = true || false"),
        ("b = not true", "write `!`", "b = !true"),
        (
            "n = true ? 1 : 2",
            "write `if true { 1 } else { 2 }`",
            "n = if true { 1 } else { 2 }",
        ),
        (
            "let x = true\nn = x ? 1 : 2",
            "write `if x { 1 } else { 2 }`",
            "let x = true\nn = if x { 1 } else { 2 }",
        ),
        (
            "l = \"debug\"",
            "write `debug`, without quotes",
            "l = debug",
        ),
        (
            "let debug = 1\nl = \"debug\"",
            "write `Level.debug`, without quotes",
            "let debug = 1\nl = Level.debug",
        ),
        ("n = \"80\"", "write `80`, without quotes", "n = 80"),
        ("f = \"1.5\"", "write `1.5`, without quotes", "f = 1.5"),
        ("b = \"true\"", "write `true`, without quotes", "b = true"),
        (
            "n = \"abc\".size()",
            "the built-in is `len`",
            "n = \"abc\".len()",
        ),
    ] {
        assert_eq!(
            first_help(prelude, written).as_deref(),
            Some(help),
            "{written}"
        );
        let diagnostics = report(prelude, edited);
        assert!(diagnostics.is_empty(), "{edited}\n{diagnostics}");
    }
}

#[test]
fn a_control_character_in_single_quotes_is_not_repeated() {
    let prelude = "struct Root { s: Str = \"\" }";
    for text in ["s = 'a\rb'", "s = 'a\tb'"] {
        let diagnostics = report(prelude, text);
        let found = diagnostics
            .iter()
            .find(|item| item.diagnostic.code == "E0113")
            .expect("single quotes are an error");
        assert_eq!(
            found.diagnostic.help.as_deref(),
            Some("strings use double quotes"),
            "{text:?}"
        );
    }
}

#[test]
fn quoted_variants_get_hints_while_the_check_has_suggestions() {
    let prelude = "type Level = debug | info\nstruct Root { ls: List<Level> = [] }";
    let entry = format!("ls = [{}]", ["\"debug\""; 150].join(", "));
    let diagnostics = report(prelude, &entry);
    let helped = diagnostics
        .iter()
        .filter(|item| item.diagnostic.help.is_some())
        .count();
    assert_eq!((diagnostics.len(), helped), (150, 100));
}

#[test]
fn hints_do_not_depend_on_the_last_line_break() {
    for name in ["foreign_syntax.stav", "no_hint.stav"] {
        let text = fixture(name);
        let mut parts = text.split("#- case\n");
        let prelude = parts.next().expect("a prelude");
        for entry in parts {
            let helps = |entry: &str| -> Vec<Option<String>> {
                report(prelude, entry)
                    .iter()
                    .map(|item| item.diagnostic.help.clone())
                    .collect()
            };
            let end = entry.trim_end_matches('\n');
            assert_eq!(helps(entry), helps(end), "{end}");
        }
    }
}

#[test]
fn a_quoted_variant_names_a_type_only_when_the_file_can() {
    let module = "type Level = debug | info\nstruct Inner { l: Level = info }\n";
    let entry = "import \"./levels.stav\" as levels\n\
        struct Root { inner: levels.Inner = {} }\n";
    let help = |rest: &str| {
        let loader = MemoryLoader::new()
            .with_file("app/levels.stav", module)
            .with_file("app/main.stav", format!("{entry}{rest}"));
        let root = RootSpec::new(
            "Root",
            vec!["app/main.stav".into()],
            vec![ImportRoot::new("app")],
        );
        let diagnostics = check(&Host::new(loader), &root).expect_err("a string is no variant");
        let first = diagnostics.iter().next().expect("an error");
        assert_eq!(first.diagnostic.code, "E0401");
        first.diagnostic.help.clone()
    };
    assert_eq!(
        help("inner.l = \"debug\"\n").as_deref(),
        Some("write `debug`, without quotes")
    );
    assert_eq!(help("let debug = 1\ninner.l = \"debug\"\n"), None);
}
