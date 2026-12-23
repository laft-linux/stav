//! The fixes of diagnostics, each applied to the program that has it.

use stav::{
    Checked, Fix, Host, HostModule, ImportRoot, Limits, MemoryLoader, RootSpec, Source, SymbolType,
    analyze,
};

const PRELUDE: &str = "type Level = debug | info
type Shape = dot | circle(r: Int)
struct Web { port: Int = 0, level: Level = info }
struct Root {
  n: Int = 0
  b: Bool = false
  s: Str = \"\"
  o: Option<Int> = none
  l: Level = info
  f: Float = 0.0
  xs: List<Str> = []
  m: Map<Level, Int> = {}
  site: Web = Web {}
  webs: Map<Str, Web> = {} block web
}
fn width(columns: Int = 1) -> Int = columns
fn small(n: Int) -> Bool = n < 9
";

fn host(files: &[(&str, &str)]) -> Host {
    let mut loader = MemoryLoader::new();
    for (name, text) in files {
        loader = match name.strip_prefix("std/") {
            Some(name) => loader.with_std(name, *text),
            None => loader.with_file(format!("app/{name}"), *text),
        };
    }
    Host::new(loader)
}

fn checked(host: &Host) -> Checked {
    let entries = vec!["app/main.stav".into()];
    analyze(
        host,
        &RootSpec::new("Root", entries, vec![ImportRoot::new("app")]),
    )
}

fn with_prelude(main: &str) -> Checked {
    let mut host = host(&[("main.stav", main)]);
    host.prelude = vec![Source::new("prelude", PRELUDE)];
    checked(&host)
}

fn codes(checked: &Checked) -> Vec<&'static str> {
    let found = checked.errors().unwrap_or(checked.warnings());
    found.iter().map(|item| item.diagnostic.code).collect()
}

/// Returns the text of the file of the edits, which must be one, after `fix`.
fn applied(checked: &Checked, fix: &Fix) -> String {
    let file = fix.edits[0].file;
    let mut text = checked.source(file).expect("a source").to_owned();
    let mut end = text.len();
    for edit in fix.edits.iter().rev() {
        assert_eq!(edit.file, file);
        assert!(edit.span.end <= end, "the edits overlap: {fix:?}");
        end = edit.span.start;
        text.replace_range(edit.span.range(), &edit.text);
    }
    text
}

/// Returns the one fix of the one diagnostic of `main` with the text after it.
fn fixed(main: &str) -> (String, String) {
    let before = with_prelude(main);
    assert_eq!(
        codes(&before).len(),
        1,
        "{main}: {:?}",
        before.errors().map(ToString::to_string)
    );
    let fixes = before.fixes();
    assert_eq!(
        fixes.len(),
        1,
        "{main}: {:?}",
        before.errors().map(ToString::to_string)
    );
    assert_eq!(fixes, before.fixes_of([0]));
    let after = applied(&before, &fixes[0]);
    let checked = with_prelude(&after);
    assert!(codes(&checked).is_empty(), "{after}: {:?}", codes(&checked));
    (fixes[0].title.clone(), after)
}

fn titles(checked: &Checked) -> Vec<(usize, String)> {
    let fixes = checked.fixes().into_iter();
    fixes.map(|fix| (fix.diagnostic, fix.title)).collect()
}

#[test]
fn the_one_candidate_of_a_misspelled_name_leaves_no_diagnostic() {
    for (main, name, after) in [
        ("site = Web { prot = 1 }", "port", "site = Web { port = 1 }"),
        ("site.prot = 1", "port", "site.port = 1"),
        ("site.\"prot\" = 1", "port", "site.\"port\" = 1"),
        ("wbe \"a\" {}", "web", "web \"a\" {}"),
        ("l = debgu", "debug", "l = debug"),
        ("l = Level.debgu", "debug", "l = Level.debug"),
        ("m = { debgu = 1 }", "debug", "m = { debug = 1 }"),
        ("m.debgu = 1", "debug", "m.debug = 1"),
        ("n = widht(1)", "width", "n = width(1)"),
        ("n = width(colums = 1)", "columns", "n = width(columns = 1)"),
        ("n = \"abc\".lne()", "len", "n = \"abc\".len()"),
        ("n = self.site.prot", "port", "n = self.site.port"),
        ("n = self.siet.port", "site", "n = self.site.port"),
        (
            "fn f(l: Levle) -> Int = 1",
            "Level",
            "fn f(l: Level) -> Int = 1",
        ),
        (
            "type S = Int where smal",
            "small",
            "type S = Int where small",
        ),
        (
            "n = match self.l { info => 2, Level.debgu => 1 }",
            "debug",
            "n = match self.l { info => 2, Level.debug => 1 }",
        ),
        (
            "n = match self.l { debgu => 1, info => 2 }",
            "debug",
            "n = match self.l { debug => 1, info => 2 }",
        ),
        (
            "fn f(s: Shape) -> Int = match s { circle(q, ..) => 1, dot => 2 }",
            "r",
            "fn f(s: Shape) -> Int = match s { circle(r, ..) => 1, dot => 2 }",
        ),
    ] {
        let found = fixed(main);
        assert_eq!(found, (format!("write `{name}`"), after.to_owned()));
    }
}

#[test]
fn a_help_that_says_all_of_what_to_write_is_a_fix() {
    for (main, title, after) in [
        ("n: 8080 # port", "write `n = 8080`", "n = 8080 # port"),
        ("n   :8080", "write `n = 8080`", "n = 8080"),
        ("s: \"x\"", "write `s = \"x\"`", "s = \"x\""),
        ("s = 'é'", "strings use double quotes: `\"é\"`", "s = \"é\""),
        ("// text", "comments start with `#`", "# text"),
        ("b = true and false", "write `&&`", "b = true && false"),
        ("b = true or false", "write `||`", "b = true || false"),
        ("b = not true", "write `!`", "b = !true"),
        (
            "n = true ? 1:2",
            "write `if true { 1 } else { 2 }`",
            "n = if true { 1 } else { 2 }",
        ),
        ("s = \"a\" + \"b\"", "write `++`", "s = \"a\" ++ \"b\""),
        ("o = null", "write `none`", "o = none"),
        ("l = \"debug\"", "write `debug`", "l = debug"),
        (
            "let debug = 1\nn = debug\nl = \"debug\"",
            "write `Level.debug`",
            "let debug = 1\nn = debug\nl = Level.debug",
        ),
        ("n = \"80\"", "write `80`", "n = 80"),
        ("n = \"abc\".length()", "write `len`", "n = \"abc\".len()"),
    ] {
        assert_eq!(fixed(main), (title.to_owned(), after.to_owned()));
    }
}

#[test]
fn every_fix_removes_a_diagnostic_and_adds_none() {
    let mut applied_fixes = 0;
    for name in ["foreign_syntax.stav", "no_hint.stav"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/hints")
            .join(name);
        let text = std::fs::read_to_string(path).expect("the fixture is readable");
        let mut parts = text.split("#- case\n");
        let prelude = parts.next().expect("a fixture has a prelude");
        let check = |main: &str| {
            let mut host = host(&[("main.stav", main)]);
            host.prelude = vec![Source::new("prelude", prelude)];
            checked(&host)
        };
        for main in parts {
            let before = check(main);
            for fix in before.fixes() {
                let mut left = codes(&before);
                let fixed = left.remove(fix.diagnostic);
                let after = applied(&before, &fix);
                let mut found = codes(&check(&after));
                if before.errors().is_some() {
                    // An error hides what nothing reads.
                    found.retain(|code| *code != "W0303");
                }
                // The last error of syntax hides what the checker found.
                if left.is_empty() && fixed < "E0300" {
                    assert!(found.iter().all(|code| *code > "E0300"), "{main}: {after}");
                } else {
                    assert_eq!(found, left, "{main}: {after}");
                }
                applied_fixes += 1;
            }
        }
    }
    assert!(applied_fixes > 30, "{applied_fixes}");
}

#[test]
fn an_unread_binding_and_its_reads_are_marked() {
    let main = "let a = 1\nlet c = a\n";
    let before = with_prelude(main);
    assert_eq!(codes(&before), ["W0303", "W0303"]);
    let fixes = before.fixes();
    assert_eq!(
        titles(&before),
        [
            (0, "rename `a` to `_a`".to_owned()),
            (1, "rename `c` to `_c`".to_owned())
        ]
    );
    let after = applied(&before, &fixes[0]);
    assert_eq!(after, "let _a = 1\nlet c = _a\n");
    assert_eq!(codes(&with_prelude(&after)), ["W0303"]);
    let taken = with_prelude("let a = 1\nlet _a = 2\nn = _a\n");
    assert_eq!((codes(&taken), titles(&taken)), (vec!["W0303"], vec![]));
}

#[test]
fn a_fix_that_would_not_work_is_not_offered() {
    let library = "fn f(port: Int) -> Int = port\n";
    for main in [
        // The parameter is given already.
        "fn f(port: Int) -> Int = port\nn = f(port = 1, prot = 2)",
        // Two candidates.
        "struct T { part: Int = 0, port: Int = 0 }\nlet t = T { pxrt = 1 }\nn = t.part",
        // The value does not fit.
        "site = Web { prot = \"x\" }",
        // The arm reads the binder.
        "fn f(l: Level) -> Level = match l { debgu => debgu }",
        // The operator is a word that the file binds.
        "let and = true\nb = true and false\n",
        // The rest of the line is no literal.
        "n: 1 + 2",
        "s = 'a\\b'",
    ] {
        let found = with_prelude(main);
        assert!(found.errors().is_some(), "{main}");
        assert_eq!(titles(&found), [], "{main}");
    }
    assert_eq!(codes(&with_prelude(library)), [""; 0]);
}

#[test]
fn a_part_file_is_fixed_only_when_every_role_agrees() {
    let part = "purt = 1\n";
    let main = |b: &str| {
        format!(
            "struct A {{ port: Int = 0 }}\nstruct B {{ {b}: Int = 0 }}\n\
             struct Root {{ a: A, b: B }}\n\
             a {{ include \"./part.stav\" }}\nb {{ include \"./part.stav\" }}\n"
        )
    };
    let fixes = |b: &str| {
        let main = main(b);
        let found = checked(&host(&[("main.stav", &main), ("part.stav", part)]));
        (codes(&found), titles(&found))
    };
    let title = || "write `port`".to_owned();
    let both = (vec!["E0302"; 2], vec![(0, title()), (1, title())]);
    assert_eq!(fixes("port"), both);
    assert_eq!(fixes("purt"), (vec!["E0302"], vec![]));
    assert_eq!(fixes("pert"), (vec!["E0302"; 2], vec![]));
}

#[test]
fn each_file_with_the_same_mistake_has_a_fix() {
    let lib = "struct A { port: Int = 0 }\nlet a = A { prot = 1 }\n";
    let main = "import \"./one.stav\" as one\nimport \"./two.stav\" as two\n\
                struct Root { n: Int = one.a.port + two.a.port }\n";
    let found = checked(&host(&[
        ("main.stav", main),
        ("one.stav", lib),
        ("two.stav", lib),
    ]));
    let fixes = found.fixes();
    let files: Vec<_> = fixes
        .iter()
        .map(|fix| found.path(fix.edits[0].file).expect("a path"))
        .collect();
    assert_eq!(
        files,
        ["app/one.stav", "app/two.stav"].map(std::path::PathBuf::from)
    );
}

#[test]
fn other_mistakes_do_not_hide_a_fix() {
    let entries = [
        // An unread binding that no program with errors reports.
        "let a = 1\nsite.prot = 1\n",
        // A type error that is found but not shown until the file parses.
        "n: 8080\ns = 1\n",
        "s = 'x'\nn = )\n",
        // A file that cannot be loaded.
        "import \"./gone.stav\" as gone\nn: 8080\ns = gone.name\n",
    ];
    for main in entries {
        assert_eq!(titles(&with_prelude(main)).len(), 1, "{main}");
    }
    // The type error is not reported before the edit, and the edit makes it.
    assert_eq!(titles(&with_prelude("n = 'x'\ns = )\n")), []);
}

#[test]
fn files_of_others_are_not_edited() {
    let bad = "struct A { port: Int = 0 }\nfn a() -> A = A { prot = 1 }\n";
    let main = "import \"std/lib\" as lib\nimport \"tool/lib\" as tool\n\
                struct Root { n: Int = lib.a().port + tool.a().port }\n";
    let mut host = host(&[("main.stav", main), ("std/lib", bad)]);
    host.host_modules = vec![HostModule {
        path: "tool/lib".into(),
        source: bad.into(),
    }];
    host.prelude = vec![Source::new(
        "prelude",
        "struct P { port: Int = 0 }\nfn p() -> P = P { prot = 1 }\n",
    )];
    let found = checked(&host);
    assert_eq!(
        codes(&found),
        ["E0302"; 3],
        "{:?}",
        found.errors().map(ToString::to_string)
    );
    assert_eq!(titles(&found), []);
}

#[test]
fn a_symbol_keeps_its_quotes() {
    let mut host = host(&[("main.stav", "struct Root { p: Pkg }\np = \"nginx-lihgt\"\n")]);
    host.symbols = vec![SymbolType {
        name: "Pkg".into(),
        constructor: "pkg".into(),
        words: false,
        strings: true,
        complete: true,
        parse: |text| Ok(text.to_owned()),
        values: vec!["nginx-light".into()],
        values_from: None,
    }];
    let found = checked(&host);
    let fixes = found.fixes();
    assert_eq!(codes(&found), ["E0450"]);
    assert_eq!(
        applied(&found, &fixes[0]),
        "struct Root { p: Pkg }\np = \"nginx-light\"\n"
    );
}

#[test]
fn a_program_with_many_mistakes_gets_the_first_fixes_only() {
    let filler = format!("# {}\n", "x".repeat(1 << 20));
    let lets: String = (0..50).map(|i| format!("let a{i} = 1\n")).collect();
    let found = with_prelude(&format!("{filler}{lets}"));
    assert_eq!(codes(&found).len(), 50);
    let fixes = found.fixes();
    assert!((1..50).contains(&fixes.len()), "{}", fixes.len());
    assert_eq!(found.fixes_of([49]).len(), 1);
    assert_eq!(found.fixes_of([50]), []);
}

#[test]
fn a_fix_of_a_warning_keeps_the_value() {
    let before = with_prelude("let a = 1\nn = 2\n");
    let after = with_prelude(&applied(&before, &before.fixes()[0]));
    let json = |checked: &Checked| {
        let value = checked.eval(&Limits::default()).expect("a value");
        value.to_canonical_json().expect("JSON")
    };
    assert_eq!(json(&after), json(&before));
}
