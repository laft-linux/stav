//! Checks the warnings about code that checks but most likely does not say
//! what its author meant: `${name}` in a string, and a `let` that nothing
//! reads.

use std::path::Path;

use stav::{
    AttrPath, Edition, Evaluated, FieldName, Host, ImportRoot, Limits, MemoryLoader, RootSpec,
    Source, Value, check,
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

const PLAIN: &str = "struct Root { n: Int = 0, xs: List<Int> = [], inner: Inner = {} }\n\
     struct Inner { a: Int = 0, b: Int = 0 }";

/// The marked texts of the warnings about bindings that nothing reads.
fn unread(entry: &str) -> Vec<String> {
    marked("W0303", PLAIN, entry)
}

#[test]
fn a_binding_that_nothing_reads_warns_and_changes_no_value() {
    let (warnings, evaluated) = outcome(&[PLAIN], &[("app/main.stav", "let unused = 2\nn = 1")]);
    assert_eq!(warnings, [("W0303", "unused".to_owned())]);
    assert_eq!(evaluated.value().get("n"), Some(&Value::Int(1)));
}

#[test]
fn a_read_by_an_unread_binding_does_not_count() {
    assert_eq!(unread("let a = 1\nlet c = a"), ["a", "c"]);
    assert_eq!(unread("let a = 1\nlet b = a\nlet c = b\nn = b"), ["c"]);
    assert_eq!(unread("let a = 1\nlet _c = a"), NONE);
    assert_eq!(unread("let _unused = 1"), NONE);
    assert_eq!(unread("let a = 1\nlet c = let _d = a in 2"), ["c"]);
}

#[test]
fn a_binding_anywhere_in_a_body_or_an_expression_warns() {
    for (entry, expected) in [
        ("inner {\n  let k = 1\n  a = 2\n}", "k"),
        ("if true {\n  let k = 1\n  n = 2\n}", "k"),
        ("for x in [1] {\n  let k = x\n  xs = [2]\n}", "k"),
        ("n = let k = 1, m = 2 in m", "k"),
        ("fn f(x: Int) -> Int = let k = x in x\nn = f(1)", "k"),
        (
            "let p: Part<Inner> = part {\n  let k = 1\n  a = 1\n}\ninner { include p }",
            "k",
        ),
        ("let k = 1\nn = let k = 2 in k", "k"),
    ] {
        assert_eq!(unread(entry), [expected], "{entry}");
    }
}

#[test]
fn every_kind_of_read_counts() {
    for entry in [
        "let k = 1\nn = k",
        "let k = 1\nn = default(k)",
        "let k = 1\nn = if self.inner.a == 0 { k } else { 2 }",
        "let k = 1\nxs = [for x in [1] if x == k -> x]",
        "let k = 1\nif k == 1 { n = 2 }",
        "let k = 1\nn = len(\"#{k}\")",
        "let k = 1\nfn f() -> Int = k\nn = f()",
        "let k = 1\nstruct S { a: Int = k }",
        "let k = 1\nfn low(v: Int, least: Int) -> Bool = v >= least\ntype T = Int where low(k)",
        "let k = 1\nfn low(v: Int, least: Int) -> Bool = v >= least\nlet _t: Int where low(k) = 2",
        "let p: Part<Inner> = part { a = 1 }\ninner { include p }",
        "let k = 1\nlet p: Part<Inner> = part { a = k }\ninner { include p }",
        "let late = self.inner.a\nn = late",
        "let f = fn(x: Int) -> Int = x\nn = f(1)",
        "fn f(unused: Int) -> Int = 1\nn = f(1)",
        "for unused in [1] { n = 2 }",
        "n = let a = 1, b = a in b",
    ] {
        assert_eq!(unread(entry), NONE, "{entry}");
    }
}

#[test]
fn a_text_with_a_dollar_reads_nothing() {
    let entry = "let b = \"x\"\ns = \"${b}\"";
    let (warnings, _) = outcome(&[TEXTS], &[("app/main.stav", entry)]);
    assert_eq!(
        warnings,
        [("W0303", "b".to_owned()), ("W0116", "${b}".to_owned())]
    );
}

#[test]
fn a_binding_that_other_files_can_read_does_not_warn() {
    let prelude = format!("{PLAIN}\nlet shared = 1");
    let files = [
        ("app/main.stav", "import \"./m.stav\" as m\nn = m.a"),
        (
            "app/m.stav",
            "let a = let k = 1 in 2\nlet other = 3\nlet inner = let j = 1 in j",
        ),
    ];
    let (warnings, _) = outcome(&[&prelude], &files);
    assert_eq!(warnings, [("W0303", "k".to_owned())]);
}

#[test]
fn a_binding_of_a_file_that_is_also_a_module_does_not_warn() {
    let part = [
        (
            "app/main.stav",
            "import \"./m.stav\" as m\ninclude \"./m.stav\"\nxs = [m.shared]",
        ),
        ("app/m.stav", "let shared = 1"),
    ];
    assert_eq!(outcome(&[PLAIN], &part).0, []);

    let loader = MemoryLoader::new()
        .with_file("app/a.stav", "let shared = 1")
        .with_file(
            "app/b.stav",
            "import \"./a.stav\" as a\nlet unused = 1\nxs = [a.shared]",
        );
    let mut host = Host::new(loader);
    host.prelude = vec![Source::new("prelude", PLAIN)];
    let root = RootSpec::new(
        "Root",
        vec!["app/a.stav".into(), "app/b.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap_or_else(|errors| panic!("{errors}"));
    let warnings: Vec<&str> = checked
        .warnings()
        .iter()
        .map(|found| found.diagnostic.message.as_str())
        .collect();
    assert_eq!(warnings, ["nothing reads `unused`"]);
}

#[test]
fn a_file_loaded_in_two_roles_is_reported_once() {
    let part = [
        (
            "app/main.stav",
            "import \"./m.stav\" as m\ninclude \"./m.stav\"\nxs = [m.shared]",
        ),
        ("app/m.stav", "let shared = let dead = 2 in 1"),
    ];
    assert_eq!(outcome(&[PLAIN], &part).0, [("W0303", "dead".to_owned())]);
}

#[test]
fn a_library_root_keeps_its_bindings() {
    let loader = MemoryLoader::new().with_file("app/lib.stav", "let a = let k = 1 in 2");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let checked = check(&Host::new(loader), &root).unwrap();
    let warnings: Vec<&str> = checked
        .warnings()
        .iter()
        .map(|found| found.diagnostic.message.as_str())
        .collect();
    assert_eq!(warnings, ["nothing reads `k`"]);
}

#[test]
fn a_read_in_one_role_of_a_part_file_is_enough() {
    let prelude = "type Kind = small | large\n\
         struct One { v: Kind = small }\n\
         struct Two { v: Int = 0 }\n\
         struct Root { one: One = {}, two: Two = {} }";
    let files = [
        (
            "app/main.stav",
            "one { include \"./p.stav\" }\ntwo { include \"./p.stav\" }",
        ),
        ("app/p.stav", "let small = 1\nlet k = 2\nv = small"),
    ];
    let (warnings, evaluated) = outcome(&[prelude], &files);
    assert_eq!(
        warnings,
        [("W0303", "k".to_owned()), ("W0302", "small".to_owned())]
    );
    let two = evaluated.value().get("two").and_then(|two| two.get("v"));
    assert_eq!(two, Some(&Value::Int(1)));
}

#[test]
fn a_program_with_an_error_gets_no_warning_about_an_unread_binding() {
    let mut host =
        Host::new(MemoryLoader::new().with_file("app/main.stav", "let k = 1\nn = missing"));
    host.prelude = vec![Source::new("prelude", PLAIN)];
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let errors = check(&host, &root).expect_err("the name is unknown");
    let codes: Vec<&str> = errors.iter().map(|found| found.diagnostic.code).collect();
    assert_eq!(codes, ["E0302"]);
}

#[test]
fn a_file_with_an_opaque_value_gets_no_warning_about_an_unread_binding() {
    let entry = "let k = 1\nlet unused = 2\nhidden = k";
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", entry));
    host.prelude = vec![Source::new(
        "prelude",
        "struct Root { hidden: Int = 0, n: Int = 0 }",
    )];
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    root.opaque = vec![FieldName::new("Root", "hidden")];
    let checked = check(&host, &root).unwrap();
    assert!(checked.warnings().is_empty(), "{}", checked.warnings());
}
