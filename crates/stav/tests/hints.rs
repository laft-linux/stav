//! Checks the help lines that say what to write instead: in place of syntax
//! that Stav does not have, of conflicting values and of the smallest `Int`.
//!
//! A fixture holds many small programs. The text before the first line
//! `#- case` is the prelude, which declares the root struct `Root`, and each
//! `#- case` starts an entry file of its own. The snapshot shows every entry
//! with what the checker reports for it.

use std::fs;
use std::path::Path;

use stav::{Diagnostics, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source, check};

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
            "let debug = 1\nn = debug\nl = \"debug\"",
            "write `Level.debug`, without quotes",
            "let debug = 1\nn = debug\nl = Level.debug",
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

/// Evaluates the program `text` to canonical JSON, or returns the code and
/// the help of its only error.
fn outcome(text: &str) -> Result<String, (&'static str, Option<String>)> {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", text));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let result = check(&host, &root).and_then(|checked| checked.eval(&Limits::default()));
    result
        .map(|value| value.to_canonical_json().expect("the value renders"))
        .map_err(|diagnostics| {
            assert_eq!(diagnostics.len(), 1, "{text}\n{diagnostics}");
            let error = &diagnostics.iter().next().expect("an error").diagnostic;
            (error.code, error.help.clone())
        })
}

const KEEP: &str = "keep one of them";
const RAISE_DEFAULT: &str =
    "keep one of them, or write the one that should win without `default(...)`";
const RAISE_PLAIN: &str = "keep one of them, or mark the one that should win with `force(...)`";
const RAISE_FORCE: &str =
    "keep one of them, or replace `force(...)` with `exact(...)` around the one that should win";

#[test]
fn the_help_of_a_conflict_settles_it() {
    let schema = "type Level = debug | info\n\
        struct Tls { cert: Str = \"a\", key: Str = \"k\" }\n\
        type Shape = dot | circle(r: Int)\n\
        struct Site { port: Int = 1 }\n\
        struct Root { a: Int = 0, n: Int = 0, l: Level = info, shape: Shape = dot, t: Option<Tls>, sh: Option<Shape>, \
        m: Map<Str, Int> = {}, sites: Map<Str, Site> = {} block site }\n";
    for (first, second, help, edited, path, value) in [
        (
            "a = force(1)",
            "a = force(2)",
            RAISE_FORCE,
            "a = exact(2)",
            "a",
            "2",
        ),
        ("a = 1", "a = 2", RAISE_PLAIN, "a = force(2)", "a", "2"),
        (
            "a = default(1)",
            "a = default(2)",
            RAISE_DEFAULT,
            "a = 2",
            "a",
            "2",
        ),
        ("a = 1", "a = (2)", RAISE_PLAIN, "a = force((2))", "a", "2"),
        (
            "a = 1",
            "a = self.n\nn = 3",
            RAISE_PLAIN,
            "a = force(self.n)\nn = 3",
            "a",
            "3",
        ),
        (
            "a = force(1)",
            "a = force(self.n)\nn = 3",
            RAISE_FORCE,
            "a = exact(self.n)\nn = 3",
            "a",
            "3",
        ),
        (
            "l = debug",
            "l = info",
            RAISE_PLAIN,
            "l = force(info)",
            "l",
            "\"info\"",
        ),
        (
            "m.k = 1",
            "m.k = 2",
            RAISE_PLAIN,
            "m.k = force(2)",
            "m",
            "{\"k\":2}",
        ),
        (
            "t = none",
            "t = { cert = \"b\" }",
            RAISE_PLAIN,
            "t = force({ cert = \"b\" })",
            "t",
            "{\"cert\":\"b\",\"key\":\"k\"}",
        ),
        (
            "t = { cert = \"b\" }",
            "t = none",
            RAISE_PLAIN,
            "t = force(none)",
            "t",
            "null",
        ),
        (
            "a = 1",
            "include part { a = 2 }",
            RAISE_PLAIN,
            "include part { a = force(2) }",
            "a",
            "2",
        ),
        (
            "let f = fn(force: Int) = force\na = f(1)",
            "a = 2",
            RAISE_PLAIN,
            "a = force(2)",
            "a",
            "2",
        ),
        (
            "site x { port = 1 }",
            "site x { port = 2 }",
            RAISE_PLAIN,
            "site x { port = force(2) }",
            "sites",
            "{\"x\":{\"port\":2}}",
        ),
        (
            "sh = force(dot)",
            "sh = force(none)",
            RAISE_FORCE,
            "sh = exact(none)",
            "sh",
            "null",
        ),
        (
            "shape = circle(r = 1)",
            "shape = circle(r = 2)",
            RAISE_PLAIN,
            "shape = force(circle(r = 2))",
            "shape",
            "{\"circle\":{\"r\":2}}",
        ),
    ] {
        let text = format!("{schema}{first}\n{second}\n");
        assert_eq!(
            outcome(&text),
            Err(("E0501", Some(help.to_owned()))),
            "{text}"
        );
        let text = format!("{schema}{first}\n{edited}\n");
        let json = outcome(&text).unwrap_or_else(|error| panic!("{text}\n{error:?}"));
        let json: serde_json::Value = serde_json::from_str(&json).expect("canonical JSON");
        let expected: serde_json::Value = serde_json::from_str(value).expect("a JSON value");
        assert_eq!(json.get(path), Some(&expected), "{text}");
    }
}

#[test]
fn the_help_of_a_conflict_names_no_priority_that_may_not_settle_it() {
    let schema = "type Shape = dot | circle(r: Int, d: Int = 0)\n\
        type Level = debug | info\n\
        struct S { a: Int = 0, b: Int = 0 }\n\
        let one = S { a = 1 }\nlet two = S { a = 2 }\n\
        struct Root { x: Int = 0, s: S = {}, o: Option<S>, m: Map<Str, Int> = {}, \
        shape: Shape = dot, l: Level = info, d: Data = none, \
        p: Option<Mode>, od: Option<Data> }\n\
        type Mode = off | on(b: Int = 80)\n";
    for text in [
        "x = exact(1)\nx = exact(2)",
        "let force = 1\nx = force\nx = 2",
        "let exact = 1\nx = force(exact)\nx = force(2)",
        "x = 1\ninclude part {\n  let force = 1\n  x = 2\n}",
        "fn p(n: Int) -> Part<Root> = part { x = force(n) }\ninclude p(1)\ninclude p(2)",
        "fn p(n: Int) -> Part<Root> = part { x = n }\ninclude p(1)\ninclude p(2)",
        "for i in [1, 2] { x = i }",
        "s = { a = 1 }\ns = { a = 2 }",
        "s = force({ a = 1 })\ns = force({ a = 2 })",
        "s = one\ns = two",
        "s = { a = 1 }\ns.a = 2",
        "m = { a = 1 }\nm = { a = 2 }",
        "d = { a = 1 }\nd = { a = 2 }",
        "shape circle { r = 1 }\nshape = circle(r = 2)",
        "o.a = 1\no = none",
        "l debug {}\nl info {}",
        "l debug {}\nl = info",
        "o { a = 1 }\no = none",
        "o = force({ a = 1 })\no = force(none)",
        "p on { b = 443 }\np = force(on())\np = force(none)",
        "od = force({ a = 1 })\nod = force(none)",
        "od = force(one)\nod = force(none)",
    ] {
        let text = format!("{schema}{text}\n");
        assert_eq!(
            outcome(&text),
            Err(("E0501", Some(KEEP.to_owned()))),
            "{text}"
        );
    }
}

#[test]
fn the_help_of_values_that_cannot_merge_names_only_a_priority_that_settles_it() {
    let schema = "type Mode = off(a: Int = 0) | on(b: Int = 80)\n\
        struct Root { d: Data = none, m: Mode = off() }\n";
    let one_block = "keep the blocks of one variant, or select the variant with `force(...)`";
    for (text, code, help) in [
        ("d = [1]\nd = 2", "E0503", RAISE_PLAIN),
        ("d = { a = 1 }\nd = [1]", "E0503", RAISE_PLAIN),
        ("d = default([1])\nd = default(2)", "E0503", RAISE_DEFAULT),
        ("d = force([1])\nd = force(2)", "E0503", RAISE_FORCE),
        ("d = force({ a = 1 })\nd = force(2)", "E0503", KEEP),
        ("d = exact([1])\nd = exact(2)", "E0503", KEEP),
        ("d = { a = [1] }\nd = { a = 2 }", "E0503", KEEP),
        ("let force = 1\nd = [force]\nd = 2", "E0503", KEEP),
        ("m off {}\nm on {}", "E0502", one_block),
        ("m = force(off())\nm = force(on())", "E0501", KEEP),
    ] {
        let text = format!("{schema}{text}\n");
        assert_eq!(outcome(&text), Err((code, Some(help.to_owned()))), "{text}");
    }
    for (text, value) in [
        (
            "d = [1]\nd = force(2)",
            "{\"d\":2,\"m\":{\"off\":{\"a\":0}}}",
        ),
        (
            "d = { a = 1 }\nd = force([1])",
            "{\"d\":[1],\"m\":{\"off\":{\"a\":0}}}",
        ),
        (
            "d = default([1])\nd = 2",
            "{\"d\":2,\"m\":{\"off\":{\"a\":0}}}",
        ),
        (
            "d = force([1])\nd = exact(2)",
            "{\"d\":2,\"m\":{\"off\":{\"a\":0}}}",
        ),
        (
            "m off {}\nm on {}\nm = force(on())",
            "{\"d\":null,\"m\":{\"on\":{\"b\":80}}}",
        ),
    ] {
        let text = format!("{schema}{text}\n");
        assert_eq!(outcome(&text).as_deref(), Ok(value), "{text}");
    }
}

#[test]
fn the_smallest_int_names_its_expression() {
    let schema = "struct Root { n: Int = 0, b: Bool = false }\n";
    let largest = "the largest integer is 9223372036854775807";
    let smallest = "replace the minus sign and the number by `(-9223372036854775807 - 1)`";
    for (text, help) in [
        ("n = -9223372036854775808", smallest),
        ("n = - 9223372036854775808", smallest),
        ("n = 2 - -9223372036854775808", smallest),
        ("b = -9223372036854775808 < 0", smallest),
        ("n = 1 - 9223372036854775808", largest),
        ("n = (1\n  - 9223372036854775808)", largest),
        ("n = 9223372036854775808", largest),
        ("n = -9223372036854775809", largest),
        ("n = -9223372036854775808.abs()", largest),
        ("n = -9223372036854775808 with { x = 1 }", largest),
        ("type T = Int where -9223372036854775808..", largest),
        (
            "b = match self.n { -9223372036854775808 => true, _ => false }",
            largest,
        ),
    ] {
        let text = format!("{schema}{text}");
        assert_eq!(
            outcome(&text),
            Err(("E0107", Some(help.to_owned()))),
            "{text}"
        );
    }
    assert_eq!(
        outcome(&format!(
            "{schema}n = (-9223372036854775807 - 1)\nb = (-9223372036854775807 - 1) < 0"
        ))
        .as_deref(),
        Ok("{\"b\":true,\"n\":-9223372036854775808}")
    );
}
