use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use proptest::prelude::*;

use crate::{
    Checked, Edition, Host, HostModule, ImplicitRefs, ImportRoot, Limits, MemoryLoader, RootSpec,
    Source, SymbolType, Value, check, edition, format,
};

const ROOT_DIR: &str = "app";

/// The directories under `tests/fixtures` whose programs are written in
/// the first edition.
const FIXTURES: [&str; 4] = ["check", "eval", "format/formatted", "format/unformatted"];

fn lowercase(text: &str) -> Result<String, String> {
    if text.contains(' ') {
        return Err("a symbol has no spaces".to_owned());
    }
    Ok(text.to_lowercase())
}

fn user_groups(root: &Value) -> Vec<String> {
    match root.get("users") {
        Some(Value::Map(users)) => users.iter().map(|(name, _)| name.clone()).collect(),
        _ => Vec::new(),
    }
}

/// Builds the host, root and limits of a program in the format of the
/// fixture tests, serving the text of `moved` in place of the file of the
/// import root at each of its paths.
fn program(text: &str, moved: &BTreeMap<PathBuf, String>) -> (Host, RootSpec, Limits) {
    let mut loader = MemoryLoader::new();
    let mut host = Host::new(MemoryLoader::new());
    let mut limits = Limits::default();
    let mut root_struct = "Root".to_owned();
    let mut entries: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    let mut sections: Vec<(String, String, String)> = Vec::new();
    let mut current: Option<(String, String, String)> = None;
    for line in text.split_inclusive('\n') {
        if let Some(header) = line.strip_prefix("#- ") {
            sections.extend(current.take());
            let (kind, name) = header
                .trim()
                .split_once(' ')
                .expect("a section has a kind and a name");
            current = Some((kind.to_owned(), name.to_owned(), String::new()));
            continue;
        }
        if let Some((_, _, body)) = &mut current {
            body.push_str(line);
            continue;
        }
        let Some(option) = line
            .strip_prefix("#! ")
            .filter(|option| option.split_whitespace().next() != Some("edition"))
        else {
            current = Some(("file".to_owned(), "main.stav".to_owned(), line.to_owned()));
            continue;
        };
        let words: Vec<&str> = option.split_whitespace().collect();
        match words.as_slice() {
            ["root", name] => root_struct = (*name).to_owned(),
            ["entries", paths @ ..] => {
                entries = paths.iter().map(|p| Path::new(ROOT_DIR).join(p)).collect();
            }
            ["symbol", name, constructor, flags @ ..] => host.symbols.push(SymbolType {
                name: (*name).to_owned(),
                words: flags.contains(&"words"),
                strings: flags.contains(&"strings"),
                constructor: (*constructor).to_owned(),
                parse: lowercase,
                values: Vec::new(),
                complete: false,
                values_from: None,
            }),
            ["implicit", target] => host.implicit_refs.push(ImplicitRefs {
                target: (*target).to_owned(),
                labels: user_groups,
            }),
            ["render", ..] => {}
            ["steps", n] => limits.steps = n.parse().expect("a step limit"),
            _ => panic!("unknown option {option:?}"),
        }
    }
    sections.extend(current);
    for (kind, name, body) in sections {
        match kind.as_str() {
            "file" => {
                let path = Path::new(ROOT_DIR).join(&name);
                let body = moved.get(&path).cloned().unwrap_or(body);
                files.push(path.clone());
                loader = loader.with_file(path, body);
            }
            "std" => loader = loader.with_std(name, body),
            "prelude" => host.prelude.push(Source::new(name, body)),
            "part" => host.implicit_parts.push(Source::new(name, body)),
            "host" => host.host_modules.push(HostModule {
                path: name,
                source: body,
            }),
            _ => panic!("unknown section kind {kind:?}"),
        }
    }
    if entries.is_empty() {
        entries.extend(files.first().cloned());
    }
    host.loader = Box::new(loader);
    let root = RootSpec::new(root_struct, entries, vec![ImportRoot::new(ROOT_DIR)]);
    (host, root, limits)
}

/// Returns the canonical JSON of the value of a checked program, or the
/// sorted codes of its errors.
fn outcome(checked: &Checked, limits: &Limits) -> Result<String, Vec<&'static str>> {
    match checked.eval(limits) {
        Ok(evaluated) => Ok(evaluated
            .to_canonical_json()
            .expect("the value renders as canonical JSON")),
        Err(errors) => {
            let mut codes: Vec<&str> = errors.iter().map(|d| d.diagnostic.code).collect();
            codes.sort_unstable();
            Err(codes)
        }
    }
}

/// How moving a program to the next edition ended.
#[derive(Debug, PartialEq)]
enum Move {
    /// The program does not check, so nothing was moved.
    Unchecked,
    /// Every file of the import root moved, and the program gave the same
    /// result.
    Moved,
    /// A file has a construct that needs a manual change.
    Refused,
}

/// Moves every file of the import root of the program `text`, written in
/// the format of the fixture tests, to the next edition with
/// [`Checked::fix`], and asserts that the moved program checks and gives
/// the result of the program before, or that `fix` reports only `E0733`.
/// A moved file is of the next edition, and a file that was formatted
/// before is still formatted.
fn assert_moves(name: &str, text: &str) -> Move {
    let (host, root, limits) = program(text, &BTreeMap::new());
    let Ok(checked) = check(&host, &root) else {
        return Move::Unchecked;
    };
    let before = outcome(&checked, &limits);
    let mut moved = BTreeMap::new();
    let mut refusals = Vec::new();
    for (file, _) in checked.files() {
        let Some(path) = checked.path(file) else {
            continue;
        };
        let source = checked
            .source(file)
            .expect("a file of the program has a text");
        let next = checked
            .edition(file)
            .and_then(Edition::next)
            .expect("a file of the program is of an edition before the latest");
        match checked.fix(file) {
            Ok(text) => {
                assert_eq!(edition(&text), Ok(next), "{name}: {}", path.display());
                if format(source).ok().as_deref() == Some(source) {
                    assert_eq!(
                        format(&text).ok().as_deref(),
                        Some(text.as_str()),
                        "{name}: {} is no longer formatted",
                        path.display()
                    );
                }
                moved.insert(path, text);
            }
            Err(errors) => refusals.extend(errors.iter().map(|d| d.diagnostic.code)),
        }
    }
    if !refusals.is_empty() {
        assert!(
            refusals.iter().all(|code| *code == "E0733"),
            "{name}: {refusals:?}"
        );
        return Move::Refused;
    }
    let (host, root, limits) = program(text, &moved);
    let checked =
        check(&host, &root).unwrap_or_else(|e| panic!("{name} does not check once moved:\n{e}"));
    let after = outcome(&checked, &limits);
    match (&before, &after) {
        (Err(before), Err(after)) if before != after => {
            assert_eq!(resolved(after), resolved(before), "{name}");
        }
        (Err(before), Ok(_)) => assert!(resolved(before).is_empty(), "{name}: {before:?}"),
        _ => assert_eq!(after, before, "{name}"),
    }
    Move::Moved
}

/// The codes of errors that the next edition may turn into values: two
/// `Int`s of one priority at a field that a moved file declares give the
/// larger one instead of a conflict.
const RESOLVED: [&str; 1] = ["E0501"];

/// Returns `codes` without the codes that the next edition may turn into
/// values.
fn resolved<'c>(codes: &[&'c str]) -> Vec<&'c str> {
    codes
        .iter()
        .copied()
        .filter(|code| !RESOLVED.contains(code))
        .collect()
}

/// Returns the name and text of every program of the directories of
/// `FIXTURES` under `base`.
fn fixture_programs(base: &Path) -> Vec<(String, String)> {
    let mut programs = Vec::new();
    for dir in FIXTURES {
        let mut paths: Vec<PathBuf> = fs::read_dir(base.join(dir))
            .expect("the fixture directory is readable")
            .map(|entry| entry.expect("the fixture directory is readable").path())
            .filter(|path| path.extension().is_some_and(|e| e == "stav"))
            .collect();
        paths.sort();
        for path in paths {
            let text = fs::read_to_string(&path).expect("the fixture is readable");
            let name = path.strip_prefix(base).unwrap_or(&path).display();
            programs.push((name.to_string(), text));
        }
    }
    programs
}

#[test]
fn every_fixture_program_moves_to_the_next_edition_with_its_value() {
    let mut counts = BTreeMap::new();
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for (name, text) in fixture_programs(&base) {
        *counts
            .entry(format!("{:?}", assert_moves(&name, &text)))
            .or_insert(0) += 1;
    }
    assert!(counts.get("Moved").is_some_and(|n| *n > 100), "{counts:?}");
}

/// Returns the result that the frozen corpus records beside the program at
/// `path`, as [`outcome`] gives it.
fn recorded(path: &Path) -> Result<String, Vec<String>> {
    if let Ok(json) = fs::read_to_string(path.with_extension("json")) {
        return Ok(json.strip_suffix('\n').unwrap_or(&json).to_owned());
    }
    let errors = fs::read_to_string(path.with_extension("errors"))
        .unwrap_or_else(|_| panic!("{} has no recorded result", path.display()));
    let mut codes: Vec<String> = errors
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_owned)
        .collect();
    codes.sort_unstable();
    Err(codes)
}

#[test]
fn every_frozen_program_moves_to_the_next_edition_from_its_recorded_result() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/editions/1");
    let programs = fixture_programs(&base);
    assert!(programs.len() > 100, "{} programs", programs.len());
    for (name, text) in programs {
        let (host, root, limits) = program(&text, &BTreeMap::new());
        let checked =
            check(&host, &root).unwrap_or_else(|e| panic!("{name} no longer checks:\n{e}"));
        let now = outcome(&checked, &limits)
            .map_err(|codes| codes.into_iter().map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(now, recorded(&base.join(&name)), "{name}");
        assert_ne!(assert_moves(&name, &text), Move::Unchecked, "{name}");
    }
}

/// Checks the program of `text`, in the format of the fixture tests, and
/// moves its file `main.stav`. An error is given as its code and the text
/// at its span.
fn fix_main(text: &str) -> Result<String, Vec<(&'static str, String)>> {
    let spans = |errors: crate::Diagnostics| {
        errors
            .iter()
            .map(|d| {
                let source = d.file.and_then(|f| errors.source(f)).unwrap_or_default();
                let at = source.get(d.diagnostic.span.range()).unwrap_or_default();
                (d.diagnostic.code, at.to_owned())
            })
            .collect::<Vec<_>>()
    };
    let (host, root, _) = program(text, &BTreeMap::new());
    let checked = check(&host, &root).map_err(spans)?;
    let (main, _) = checked
        .files()
        .find(|(file, _)| checked.path(*file).as_deref() == Some(Path::new("app/main.stav")))
        .expect("the program has a file main.stav");
    checked.fix(main).map_err(spans)
}

fn probe(text: &str) -> String {
    format!("#! edition {}\n{text}", Edition::PROBE.number())
}

const KEYS: &str = "#- prelude schema.stav
struct P { probe: Int = 0, q: Int = 0 }
struct Root {
  m: Map<Str, Int> = {}
  n: Map<Str, Int> = {}
  p: P = P {}
  r: P = P {}
  w: P = P {}
  services: Map<Str, P> = {} block service
}
#- file main.stav
# a comment that stays
m  = {probe = 1, other = 2}   # and a trailing one
n.probe = 3
p {
    probe = 4
}
r = P { probe = 5 }
w = P { q = 1 } with {probe = 6}
service probe {q = 7}
";

#[test]
fn keys_and_labels_that_become_keywords_are_quoted() {
    assert_eq!(assert_moves("keys", KEYS), Move::Moved);
    let (_, main) = KEYS.split_once("#- file main.stav\n").expect("a main file");
    let expected = probe(
        "# a comment that stays
m  = {\"probe\" = 1, other = 2}   # and a trailing one
n.\"probe\" = 3
p {
    \"probe\" = 4
}
r = P { \"probe\" = 5 }
w = P { q = 1 } with {\"probe\" = 6}
service \"probe\" {q = 7}
",
    );
    assert_eq!(fix_main(KEYS), Ok(expected));
    let moved = fix_main(KEYS).unwrap_or_default();
    let unchanged: Vec<&str> = moved
        .lines()
        .skip(1)
        .filter(|l| !l.contains("probe"))
        .collect();
    let original: Vec<&str> = main.lines().filter(|l| !l.contains("probe")).collect();
    assert_eq!(unchanged, original);
}

#[test]
fn other_names_that_become_keywords_need_a_manual_change() {
    let schema =
        "#- prelude schema.stav\nstruct P { probe: Int = 0 }\nstruct Q { probe: P = P {} }\n";
    for (main, spans) in [
        ("struct Root { probe: Int = 0 }\n", &["probe"][..]),
        (
            "struct Root { x: Int }\nlet probe = 1\nx = probe\n",
            &["probe", "probe"],
        ),
        (
            "struct Root { x: Int }\nfn probe() -> Int = 1\nx = probe()\n",
            &["probe", "probe"],
        ),
        (
            "struct Root { x: Int }\nfn f(probe: Int) -> Int = probe\nx = f(probe = 1)\n",
            &["probe", "probe", "probe"],
        ),
        (
            "type T = | probe | other\nstruct Root { t: T = T.other }\n",
            &["probe"],
        ),
        (
            "struct Root { x: Str }\nx = (let probe = \"a\" in \"#{probe}\")\n",
            &["probe", "probe"],
        ),
        (
            "struct Root { x: List<Int> }\nx = [for probe in [1] -> probe]\n",
            &["probe", "probe"],
        ),
        (
            "struct Root { x: Int }\nx = match 1 { probe => probe }\n",
            &["probe", "probe"],
        ),
        (
            "struct Root { p: P }\np = P {}\nlet q: Int = self.p.probe\n",
            &["probe"],
        ),
        (
            "struct Root { p: P = P {} }\nlet q = P { probe = 1 }.probe\n",
            &["probe"],
        ),
        (
            "struct Root { q: Q = Q {} }\nq { probe { probe = 1 } }\n",
            &["probe"],
        ),
        (
            "import \"./m.stav\" as probe\nstruct Root { x: Int = probe.one }\n#- file m.stav\nlet one = 1\n",
            &["probe", "probe"],
        ),
    ] {
        let text = format!("{schema}#- file main.stav\n{main}");
        let errors = fix_main(&text).expect_err(main);
        let found: Vec<&str> = errors.iter().map(|(_, at)| at.as_str()).collect();
        assert_eq!(found, spans, "{main}");
        assert!(errors.iter().all(|(code, _)| *code == "E0733"), "{main}");
        assert_eq!(assert_moves(main, &text), Move::Refused, "{main}");
    }
    let symbols = "#! symbol Pkg pkg words strings\nstruct Root { p: List<Pkg> }\np = [probe@1, prober@1, \"probe@2\"]\n";
    assert_eq!(
        fix_main(symbols),
        Err(vec![("E0733", "probe@1".to_owned())])
    );
}

#[test]
fn the_refusal_of_a_name_says_how_to_rename_it() {
    let main = "struct Root { x: Int }\nlet probe = 1\nx = probe\n";
    let (host, root, _) = program(main, &BTreeMap::new());
    let checked = check(&host, &root).expect("the program checks");
    let (file, _) = checked.files().next().expect("a file");
    let errors = checked.fix(file).expect_err("probe is refused");
    let first = &errors.iter().next().expect("an error").diagnostic;
    assert_eq!(first.message, "`probe` is a keyword in edition 2");
    assert_eq!(
        first.help.as_deref(),
        Some("rename `probe` in edition 1 first, to a name that edition 2 does not reserve")
    );
}

#[test]
fn int_division_is_kept_only_for_literals_without_a_minus() {
    let kept = "struct Root { a: Int, b: Int, c: Float, d: Float }\nfn h(x: Float) -> Float = x / 2.0\na = 7 / 2\nb = 1_000 / 0x10\nc = -7.0 / 2.0\nd = h(-7.0)\n";
    assert_eq!(fix_main(kept), Ok(probe(kept)));
    assert_eq!(assert_moves("kept", kept), Move::Moved);
    for (main, span) in [
        ("struct Root { a: Int }\na = -7 / 2\n", "-7 / 2"),
        ("struct Root { a: Int }\na = 7 / -2\n", "7 / -2"),
        ("struct Root { a: Int }\nlet x = 7\na = x / 2\n", "x / 2"),
        ("struct Root { a: Int }\na = (7) / 2\n", "(7) / 2"),
        (
            "struct Root { a: Int }\nfn half(x: Int) -> Int = x / 2\na = half(8)\n",
            "x / 2",
        ),
        (
            "struct Root { a: List<Int> }\na = map([8], fn(x: Int) = x / 2)\n",
            "x / 2",
        ),
        (
            "struct Root { a: Int = 8 / len(\"ab\") }\n",
            "8 / len(\"ab\")",
        ),
    ] {
        assert_eq!(
            fix_main(main),
            Err(vec![("E0733", span.to_owned())]),
            "{main}"
        );
    }
}

#[test]
fn the_directive_is_rewritten_in_place_or_written_first() {
    let schema = "#- prelude schema.stav\nstruct Root { x: Int = 0 }\n#- file main.stav\n";
    for (main, moved) in [
        (
            "# head\n  #!  edition   1  \nx = 1\n",
            "# head\n  #!  edition   2  \nx = 1\n",
        ),
        ("#! edition 1\n", "#! edition 2\n"),
        ("## x is one\nx = 1\n", "#! edition 2\n## x is one\nx = 1\n"),
        ("", "#! edition 2\n"),
        ("x = 1", "#! edition 2\nx = 1"),
    ] {
        assert_eq!(
            fix_main(&format!("{schema}{main}")),
            Ok(moved.to_owned()),
            "{main:?}"
        );
    }
}

#[test]
fn a_file_of_the_newest_edition_is_returned_unchanged() {
    let main = probe("struct Root { x: Int, m: Map<Str, Int> }\nx = -7 / 2\nm.\"probe\" = 1\n");
    assert_eq!(fix_main(&format!("#- file main.stav\n{main}")), Ok(main));
}

#[test]
fn a_formatted_file_stays_formatted() {
    let main = "struct Root { m: Map<Str, Int> = {} }\n\n# keys\nm.ab    = 1\nm.probe = 2\n";
    assert_eq!(format(main).as_deref(), Ok(main));
    assert_eq!(
        fix_main(main),
        Ok(probe(
            "struct Root { m: Map<Str, Int> = {} }\n\n# keys\nm.ab      = 1\nm.\"probe\" = 2\n"
        ))
    );
}

#[test]
fn a_program_that_does_not_check_is_not_moved() {
    for (main, code) in [
        ("struct Root { x: Int }\r\nx = 1\r\n", "E0114"),
        ("#! edition 99\nstruct Root { x: Int }\n", "E0731"),
        (
            "#! edition 1\n#! edition 1\nstruct Root { x: Int }\n",
            "E0730",
        ),
        ("struct Root { x: Int }\nx = = 1\n", "E0210"),
    ] {
        let codes: Vec<&str> = match fix_main(&format!("#- file main.stav\n{main}")) {
            Err(errors) => errors.iter().map(|(code, _)| *code).collect(),
            Ok(text) => panic!("{main:?} moved to {text:?}"),
        };
        assert!(
            codes.contains(&code) && !codes.contains(&"E0733"),
            "{main:?}: {codes:?}"
        );
    }
}

const NAMES: [&str; 3] = ["probe", "a", "prober"];

/// Values that both editions give the same result. They are all `3`, so
/// that two statements that write one field never conflict.
const VALUES: [&str; 4] = [
    "3",
    "7 / 2",
    "-(9 / 4) + 5",
    "if 7.0 / 2.0 > 3.0 { 3 } else { 2 }",
];

/// Values with a `/` of two `Int`s that the next edition rounds another
/// way, which `fix` refuses.
const DIVISIONS: [&str; 2] = ["-7 / 2", "len(\"probe\") / 2"];

/// Returns a value of `VALUES`, or rarely one of `DIVISIONS`.
fn value() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        39 => prop::sample::select(&VALUES[..]),
        1 => prop::sample::select(&DIVISIONS[..]),
    ]
}

/// Returns a statement that writes one of `NAMES` as a key, a label or a
/// field, or a list item, or rarely a binding named by a word that the next
/// edition reserves, laid out with comments, blank lines or extra spaces.
fn statement() -> impl Strategy<Value = String> {
    let written = (0..5usize, prop::sample::select(&NAMES[..]), value()).prop_map(
        |(form, k, v)| match form {
            0 => format!("m.{k} = {v}\n"),
            1 => format!("m = {{ {k} = {v} }}\n"),
            2 => format!("service {k} {{ n = {v} }}\n"),
            3 => format!("p {{ {k} = {v} }}\n"),
            _ => format!("l = [{v}]\n"),
        },
    );
    let statement = prop_oneof![
        79 => written,
        1 => value().prop_map(|v| format!("let probe = {v}\n")),
    ];
    (statement, 0..5usize).prop_map(|(statement, layout)| match layout {
        0 => format!("# a note\n{statement}"),
        1 => format!("{}   # trailing\n", statement.trim_end()),
        2 => statement.replacen(" = ", "  =   ", 1),
        3 => format!("\n{statement}"),
        _ => statement,
    })
}

/// Returns the text of a file made of `body`, with or without a directive
/// of the first edition and a comment before it, as written or as
/// [`format`] lays it out.
fn file(head: usize, body: &str, formatted: bool) -> String {
    let text = match head {
        0 => format!("#! edition 1\n{body}"),
        1 => format!("# a head\n#!  edition 1\n\n{body}"),
        _ => body.to_owned(),
    };
    match formatted {
        true => format(&text).unwrap_or(text),
        false => text,
    }
}

/// Returns a program in the format of the fixture tests whose file
/// `main.stav` is made of statements, and that may include a part file of
/// statements or import a module with a binding that it reads.
fn moved_program() -> impl Strategy<Value = String> {
    let body = || prop::collection::vec(statement(), 0..6).prop_map(|s| s.concat());
    let layout = || (0..3usize, any::<bool>());
    let second = prop_oneof![
        Just(None),
        (body(), layout()).prop_map(|(body, (head, formatted))| {
            let part = file(head, &body, formatted);
            Some((
                "include \"./part.stav\"\n",
                format!("#- file part.stav\n{part}"),
            ))
        }),
        (value(), layout()).prop_map(|(v, (head, formatted))| {
            let module = file(head, &format!("# a module\nlet one = {v}\n"), formatted);
            Some((
                "import \"./lib.stav\" as lib\nx = lib.one\n",
                format!("#- file lib.stav\n{module}"),
            ))
        }),
    ];
    (body(), layout(), second).prop_map(|(body, (head, formatted), second)| {
        let (link, other) = second.unwrap_or_default();
        let main = file(head, &format!("{link}{body}"), formatted);
        format!(
            "#- prelude schema.stav\nstruct P {{ probe: Int = 0, a: Int = 0, prober: Int = 0 }}\nstruct S {{ n: Int = 0 }}\nstruct Root {{ m: Map<Str, Int> = {{}}, services: Map<Str, S> = {{}} block service, p: P = P {{}}, l: List<Int> = [], x: Int = 0 }}\n#- file main.stav\n{main}{other}"
        )
    })
}

proptest! {
    #[test]
    fn moved_programs_keep_their_value_or_refuse(text in moved_program()) {
        assert_moves(&text, &text);
    }
}
