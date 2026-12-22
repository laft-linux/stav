//! Checks the warnings about code that checks but most likely does not say
//! what its author meant: `${name}` in a string.

use std::path::Path;

use stav::{
    AttrPath, Edition, Evaluated, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source, Value,
    check,
};

/// Checks and evaluates the entry `app/main.stav` of `files` under
/// `preludes` and returns the code and the marked text of every warning, with what the
/// program evaluates to.
fn outcome(preludes: &[&str], files: &[(&str, &str)]) -> (Vec<(&'static str, String)>, Evaluated) {
    let mut loader = MemoryLoader::new();
    for (path, text) in files {
        loader = loader.with_file(*path, *text);
    }
    let mut host = Host::new(loader);
    host.prelude = preludes
        .iter()
        .enumerate()
        .map(|(i, text)| Source::new(format!("prelude {i}"), *text))
        .collect();
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap_or_else(|errors| panic!("{errors}"));
    let warnings = checked
        .warnings()
        .iter()
        .map(|found| {
            let file = found.file.expect("a warning names its file");
            let text = checked.source(file).expect("the file has a text");
            let span = found.diagnostic.span;
            (found.diagnostic.code, text[span.start..span.end].to_owned())
        })
        .collect();
    let evaluated = checked
        .eval(&Limits::default())
        .unwrap_or_else(|errors| panic!("{errors}"));
    (warnings, evaluated)
}

/// The marked texts of the warnings `code` of a program of one entry.
fn marked(code: &str, prelude: &str, entry: &str) -> Vec<String> {
    let (warnings, _) = outcome(&[prelude], &[("app/main.stav", entry)]);
    warnings
        .into_iter()
        .filter(|(found, _)| *found == code)
        .map(|(_, text)| text)
        .collect()
}

const NONE: [&str; 0] = [];

const TEXTS: &str = "struct Root { s: Str = \"\", t: Str = \"\", m: Map<Str, Str> = {} }";

#[test]
fn a_dollar_before_a_bound_name_warns_and_keeps_the_text() {
    let entry = "let b = \"x\"\nt = b\ns = \"${b}\"\n";
    let (warnings, evaluated) = outcome(&[TEXTS], &[("app/main.stav", entry)]);
    assert_eq!(warnings, [("W0116", "${b}".to_owned())]);
    assert_eq!(evaluated.value().get("s"), Some(&Value::Str("${b}".into())));
}

#[test]
fn a_dollar_warns_wherever_the_name_could_be_interpolated() {
    for (entry, expected) in [
        ("let b = 1\nt = toStr(b)\ns = \"a ${b} $${b} \\n${b}\"", 3),
        ("s = let b = 1 in \"#{b} ${b}\"", 1),
        ("t = join([for b in [\"x\"] -> \"${b}#{b}\"], \"\")", 1),
        ("fn f(b: Str) -> Str = \"${b}\"\ns = f(\"x\")", 1),
        ("let b = \"k\"\nt = b\nm = { \"${b}\" = \"v\" }", 1),
        ("s = \"${version}\"", 1),
    ] {
        let prelude = format!("{TEXTS}\nlet version = \"1\"");
        let found = marked("W0116", &prelude, entry);
        assert_eq!(found.len(), expected, "{entry}");
    }
}

#[test]
fn a_dollar_without_a_usable_binding_is_plain_text() {
    for entry in [
        "let b = \"x\"\nt = b\ns = r\"${b}\"",
        "let b = \"x\"\nt = b\ns = \"\"\"\n  ${b}\n  \"\"\"",
        "let b = [\"x\"]\nt = join(b, \"\")\ns = \"${b}\"",
        "let b = \"x\"\nt = b\ns = \"${b\"",
        "let b = \"x\"\nt = b\ns = \"${ b } $b {b} ${}\"",
        "let b = \"x\"\nt = b\ns = \"\\u{24}{b}\"",
        "s = \"${c} ${f} ${HOME}\"\nfn f(x: Int) -> Int = x",
        "let a = \"${b}\"\nlet b = \"x\"\nt = b\ns = a",
        "let b = \"${b}\"\ns = b",
        "s = let b = \"${b}\" in b",
    ] {
        assert_eq!(marked("W0116", TEXTS, entry), NONE, "{entry}");
    }
    let named = "struct Root { s: Str as \"${b}\" = \"\" }\nlet b = \"x\"";
    assert_eq!(marked("W0116", named, "s = b"), NONE);
}

#[test]
fn a_dollar_before_a_binding_that_reads_self_warns_only_where_self_is_allowed() {
    let late = "let b = self.t\ns = b\n";
    let body = format!("{late}m = {{ k = \"${{b}}\" }}");
    assert_eq!(marked("W0116", TEXTS, &body), ["${b}"]);
    let key = format!("{late}m = {{ \"${{b}}\" = \"v\" }}");
    assert_eq!(marked("W0116", TEXTS, &key), NONE);
}

#[test]
fn preludes_that_name_each_other_with_a_dollar_still_check() {
    let first = format!("{TEXTS}\nlet a = \"${{b}}\"");
    let (warnings, _) = outcome(
        &[&first, "let b = \"${a}\""],
        &[("app/main.stav", "s = a\nt = b")],
    );
    assert_eq!(
        warnings,
        [("W0116", "${b}".to_owned()), ("W0116", "${a}".to_owned())]
    );
}

#[test]
fn a_prelude_binding_does_not_stop_a_written_text() {
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", "s = r\"${b}\""));
    host.prelude = vec![Source::new(
        "prelude",
        format!("{TEXTS}\nlet b = \"x\"\nlet base = \"y\""),
    )];
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap();
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).unwrap();
    let destination = Path::new("app/out.stav");
    let written = checked
        .render_stav(destination, evaluated.value(), &limits, Edition::FIRST)
        .unwrap_or_else(|errors| panic!("{errors}"));
    assert!(written.contains("s = \"${b}\"\n"), "{written}");
    let text = Value::Str("${base}".into());
    let expression = checked
        .render_stav_at(destination, &AttrPath::new(["s"]), &text, Edition::FIRST)
        .unwrap_or_else(|errors| panic!("{errors}"));
    assert_eq!(expression, "\"${base}\"");
}
