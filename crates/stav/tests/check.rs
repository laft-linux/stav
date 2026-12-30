//! Checks the fixture programs and compares the diagnostics, or the
//! summary of what the checker inferred, with their snapshots.
//!
//! A fixture whose name starts with `err_` must fail to check, and every
//! other fixture must pass.
//!
//! A fixture is one `.stav` file. Without sections it is the entry file
//! `main.stav` of the root struct `Root`. Lines starting with `#-` split it
//! into several sources:
//!
//! - `#- file <path>`: a file of the import root, the first one being the
//!   entry file unless `#! entries` says otherwise,
//! - `#- std <name>`: the module `std/<name>`,
//! - `#- prelude <name>`: a prelude file,
//! - `#- part <name>`: an implicit part,
//! - `#- host <namespace>/<module>`: a host module.
//!
//! Lines starting with `#!` before the first section set options:
//! `#! root <Name>`, `#! entries <path> <path>` and
//! `#! symbol <Name> <constructor> [words] [strings]`.
//! A line `#! edition <N>` sets no option. It starts the file
//! `main.stav` as the edition directive of that file.

use std::fs;
use std::path::{Path, PathBuf};

use stav::{
    HighlightKind, Host, HostModule, ImportRoot, MemoryLoader, RootSpec, Source, SymbolType,
    analyze, check,
};

const ROOT_DIR: &str = "app";

struct Fixture {
    host: Host,
    root: RootSpec,
}

fn accept(text: &str) -> Result<String, String> {
    Ok(text.to_owned())
}

/// Builds the host and root of a fixture.
fn fixture(text: &str) -> Fixture {
    let mut loader = MemoryLoader::new();
    let mut prelude = Vec::new();
    let mut parts = Vec::new();
    let mut modules = Vec::new();
    let mut symbols = Vec::new();
    let mut root_struct = "Root".to_owned();
    let mut entries: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    let mut sections: Vec<(String, String, String)> = Vec::new();
    let mut current: Option<(String, String, String)> = None;
    for line in text.split_inclusive('\n') {
        if let Some(header) = line.strip_prefix("#- ") {
            if let Some(section) = current.take() {
                sections.push(section);
            }
            let (kind, name) = header
                .trim()
                .split_once(' ')
                .expect("a section has a kind and a name");
            current = Some((kind.to_owned(), name.to_owned(), String::new()));
            continue;
        }
        match &mut current {
            Some((_, _, body)) => body.push_str(line),
            None => {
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
                    ["symbol", name, constructor, flags @ ..] => symbols.push(SymbolType {
                        name: (*name).to_owned(),
                        words: flags.contains(&"words"),
                        strings: flags.contains(&"strings"),
                        constructor: (*constructor).to_owned(),
                        parse: accept,
                        values: Vec::new(),
                        complete: false,
                        values_from: None,
                    }),
                    _ => panic!("unknown option {option:?}"),
                }
            }
        }
    }
    if let Some(section) = current.take() {
        sections.push(section);
    }
    for (kind, name, body) in sections {
        match kind.as_str() {
            "file" => {
                let path = Path::new(ROOT_DIR).join(&name);
                files.push(path.clone());
                loader = loader.with_file(path, body);
            }
            "std" => loader = loader.with_std(name, body),
            "prelude" => prelude.push(Source::new(name, body)),
            "part" => parts.push(Source::new(name, body)),
            "host" => modules.push(HostModule {
                path: name,
                source: body,
            }),
            _ => panic!("unknown section kind {kind:?}"),
        }
    }
    if entries.is_empty() {
        entries.extend(files.first().cloned());
    }
    let mut host = Host::new(loader);
    host.prelude = prelude;
    host.implicit_parts = parts;
    host.host_modules = modules;
    host.symbols = symbols;
    Fixture {
        host,
        root: RootSpec::new(root_struct, entries, vec![ImportRoot::new(ROOT_DIR)]),
    }
}

/// Checks a fixture and renders the diagnostics, or the summary and the
/// warnings.
fn run(text: &str) -> String {
    let fixture = fixture(text);
    rendered(check(&fixture.host, &fixture.root))
}

fn rendered(result: Result<stav::Checked, stav::Diagnostics>) -> String {
    match result {
        Ok(checked) => {
            let mut out = checked.summary();
            if !checked.warnings().is_empty() {
                out.push_str("--- warnings\n");
                out.push_str(&checked.warnings().to_string());
            }
            out
        }
        Err(diagnostics) => {
            assert!(diagnostics.has_errors(), "a failed check reports an error");
            format!("--- errors\n{diagnostics}")
        }
    }
}

fn fixtures() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/check");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("the fixture directory exists")
        .map(|entry| entry.expect("the fixture directory is readable").path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "stav"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "{} has no fixtures", dir.display());
    paths
}

#[test]
fn missing_relative_extensions_explain_which_file_to_choose() {
    for (path, candidate) in [
        ("./lib", Some("./lib.stav")),
        ("./nested/demo.config", Some("./nested/demo.config.stav")),
        ("./stav.pkg", None),
        ("./nested/stav.pkg", None),
    ] {
        let literal = format!("\"{path}\"");
        for (text, kind, manifest_help) in [
            (
                format!("import {literal} as p\nstruct Root {{}}\n"),
                "program module",
                "choose a `.stav` program module (package manifests cannot be imported)",
            ),
            (
                format!("struct Root {{}}\ninclude {literal}\n"),
                "part file",
                "choose a `.stav` part file (package manifests cannot be included)",
            ),
        ] {
            let fixture = fixture(&text);
            let diagnostics = check(&fixture.host, &fixture.root)
                .expect_err("relative paths need the .stav extension");
            let errors: Vec<_> = diagnostics.iter().collect();
            assert_eq!(errors.len(), 1, "{diagnostics}");
            let error = &errors[0].diagnostic;
            assert_eq!(error.code, "E0704", "{text}");
            assert_eq!(&text[error.span.range()], literal, "{text}");
            let help = match candidate {
                Some(name) => format!("write `{name}` if it names a {kind}"),
                None => manifest_help.to_owned(),
            };
            assert_eq!(error.help.as_deref(), Some(help.as_str()), "{text}");
        }
    }
}

#[test]
fn standard_imports_keep_the_literal_names_of_embedded_modules() {
    for name in ["stav.pkg", "stav.pkg.stav", "stav.lock", "stav.lock.stav"] {
        let source = format!("import \"std/{name}\" as m\nstruct Root {{ n: Int = m.n }}\n");
        let supplied = fixture(&format!(
            "#- file main.stav\n{source}#- std {name}\nlet n = 1\n"
        ));
        check(&supplied.host, &supplied.root).unwrap();

        let missing = fixture(&source);
        let errors = check(&missing.host, &missing.root).unwrap_err();
        let diagnostic = &errors.iter().next().unwrap().diagnostic;
        assert_eq!(diagnostic.code, "E0701");
        assert_eq!(
            diagnostic.message,
            format!("there is no module `std/{name}`")
        );
        assert_eq!(&source[diagnostic.span.range()], format!("\"std/{name}\""));
    }
}

#[test]
fn package_manifest_imports_without_packages_point_to_available_modules() {
    for path in [
        "pkg/util/stav.pkg.stav",
        "pkg/util/stav.pkg",
        "pkg/util/nested/stav.pkg.stav",
        "pkg/util/nested/stav.pkg",
    ] {
        let literal = format!("\"{path}\"");
        let source = format!("import {literal} as u\nstruct Root {{}}\n");
        let fixture = fixture(&source);
        let diagnostics = check(&fixture.host, &fixture.root).expect_err("a manifest is data");
        let errors: Vec<_> = diagnostics.iter().collect();
        assert_eq!(errors.len(), 1, "{diagnostics}");
        let error = &errors[0].diagnostic;
        assert_eq!(error.code, "E0704");
        assert_eq!(&source[error.span.range()], literal);
        assert_eq!(
            error.message,
            format!("the import path `{path}` names the package manifest `stav.pkg.stav`")
        );
        assert_eq!(
            error.help.as_deref(),
            Some("choose an available program module such as `./lib.stav` or a `std/...` module")
        );
    }
}

#[test]
fn fixtures_check_to_their_snapshots() {
    let mut unexpected = Vec::new();
    for path in fixtures() {
        let text = fs::read_to_string(&path).expect("the fixture is readable");
        let name = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("the name is UTF-8");
        let output = run(&text);
        let failed = output.starts_with("--- errors");
        if failed != name.starts_with("err_") {
            unexpected.push(format!("{name}:\n{output}"));
        }
        insta::assert_snapshot!(name, output);
    }
    assert!(
        unexpected.is_empty(),
        "unexpected results:\n{}",
        unexpected.join("\n")
    );
}

#[test]
fn every_resolved_name_occurs_with_its_declaration() {
    let mut missing = Vec::new();
    for path in fixtures() {
        let text = fs::read_to_string(&path).expect("the fixture is readable");
        let label = path.file_stem().and_then(|stem| stem.to_str());
        let label = label.expect("the name is UTF-8");
        let fixture = fixture(&text);
        let checked = analyze(&fixture.host, &fixture.root);
        let source = |file| checked.source(file).expect("the file is loaded");
        for (file, name) in checked.files() {
            let occurrences = checked.occurrences(file);
            for found in &occurrences {
                let written = &source(file)[found.span.range()];
                let at = found.declaration;
                let (declared, rest) =
                    source(at.file)[at.span.start..].split_at(at.span.range().len());
                let clause = format!("block {written}");
                if written != declared && !rest.contains(&clause) {
                    missing.push(format!("{label}/{name}: `{written}` names `{declared}`"));
                }
            }
            if label.starts_with("err_") {
                continue;
            }
            for token in checked.highlight(file) {
                let names = matches!(
                    token.kind,
                    HighlightKind::Module
                        | HighlightKind::Struct
                        | HighlightKind::Sum
                        | HighlightKind::Type
                        | HighlightKind::Variant
                        | HighlightKind::Function
                        | HighlightKind::Parameter
                        | HighlightKind::Variable
                        | HighlightKind::Field
                );
                let symbol = token.kind == HighlightKind::Variant && text.contains("#! symbol");
                if names
                    && !token.builtin
                    && !symbol
                    && !occurrences.iter().any(|o| o.span == token.span)
                {
                    let source = source(file);
                    let line = source[..token.span.start].matches('\n').count() + 1;
                    let written = &source[token.span.range()];
                    missing.push(format!(
                        "{label}/{name}:{line}: {:?} `{written}`",
                        token.kind
                    ));
                }
            }
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

#[test]
fn checking_twice_gives_the_same_result() {
    for path in fixtures() {
        let text = fs::read_to_string(&path).expect("the fixture is readable");
        assert_eq!(
            run(&text),
            run(&text),
            "{} is not deterministic",
            path.display()
        );
    }
}

#[test]
fn a_check_with_a_deadline_that_is_far_away_gives_what_a_check_gives() {
    let token = stav::CancelToken::new();
    for path in fixtures() {
        let text = fs::read_to_string(&path).expect("the fixture is readable");
        let fixture = fixture(&text);
        let mut opts = stav::CheckOptions::default();
        opts.deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(3600));
        opts.cancel = Some(&token);
        let watched = stav::check_with(&fixture.host, &fixture.root, &opts);
        assert_eq!(rendered(watched), run(&text), "{}", path.display());
    }
}

/// A loader whose files fail with a given error.
struct Failing(stav::LoadError);

impl stav::Loader for Failing {
    fn std_module(&self, _: &str) -> Option<std::borrow::Cow<'static, str>> {
        None
    }

    fn read(&self, _: &ImportRoot, rel: &stav::RelPath) -> Result<String, stav::LoadError> {
        if rel.as_str() == "main.stav" {
            Ok("import \"./lib.stav\" as lib\nstruct Root { a: Int = 1 }\n".to_owned())
        } else {
            Err(self.0.clone())
        }
    }
}

fn codes(host: &Host, root: &RootSpec) -> Vec<&'static str> {
    match check(host, root) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics.iter().map(|d| d.diagnostic.code).collect(),
    }
}

fn app_root() -> RootSpec {
    RootSpec::new(
        "Root",
        vec![Path::new(ROOT_DIR).join("main.stav")],
        vec![ImportRoot::new(ROOT_DIR)],
    )
}

#[test]
fn loader_errors_have_their_own_codes() {
    let cases = [
        (stav::LoadError::NotFound, "E0701"),
        (stav::LoadError::NotAFile, "E0705"),
        (stav::LoadError::OutsideRoot, "E0702"),
        (stav::LoadError::TooLarge, "E0706"),
        (stav::LoadError::Other("denied".to_owned()), "E0701"),
    ];
    for (error, code) in cases {
        let host = Host::new(Failing(error));
        assert_eq!(codes(&host, &app_root()), vec![code]);
    }
}

#[test]
fn loader_errors_render_their_file_and_reason() {
    let cases = [
        stav::LoadError::NotAFile,
        stav::LoadError::TooLarge,
        stav::LoadError::Other("permission denied".to_owned()),
    ];
    let rendered: Vec<String> = cases
        .into_iter()
        .map(
            |error| match check(&Host::new(Failing(error)), &app_root()) {
                Ok(_) => "the program checks\n".to_owned(),
                Err(diagnostics) => diagnostics.to_string(),
            },
        )
        .collect();
    insta::assert_snapshot!("loader_errors", rendered.join(""));
}

#[test]
fn entries_outside_their_import_root_are_refused() {
    let loader = MemoryLoader::new().with_file("./../main.stav", "struct Root { a: Int = 1 }\n");
    let root = RootSpec::new(
        "Root",
        vec!["../main.stav".into()],
        vec![ImportRoot::new(".")],
    );
    assert_eq!(codes(&Host::new(loader), &root), vec!["E0702"]);
}

#[test]
fn a_library_root_checks_and_has_no_value() {
    let loader = MemoryLoader::new().with_file(
        "app/rules.stav",
        "struct Event { weight: Int }\n\nfn weigh(event: Event) -> Int = event.weight\n\nlet one = 1\n",
    );
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    assert!(root.root_struct.is_none());
    let checked = check(&Host::new(loader), &root).expect("a library root checks");
    let errors = checked
        .eval(&stav::Limits::default())
        .expect_err("a library root has no value");
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.code,
        "E0710",
        "{errors}"
    );
}

#[test]
fn entries_listed_twice_are_refused() {
    let loader = MemoryLoader::new().with_file("app/main.stav", "struct Root { a: Int = 1 }\n");
    let mut root = app_root();
    root.entries = vec!["app/main.stav".into(), "app/./main.stav".into()];
    assert_eq!(codes(&Host::new(loader), &root), vec!["E0708"]);
}

#[test]
fn sources_larger_than_four_mebibytes_are_refused() {
    let big = format!(
        "struct Root {{ a: Int = 1 }}\n{}",
        "#".repeat(4 * 1024 * 1024)
    );
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", big));
    assert_eq!(codes(&host, &app_root()), vec!["E0706"]);
}

#[test]
fn entries_belong_to_the_innermost_import_root() {
    let loader = MemoryLoader::new()
        .with_file(
            "app/sub/main.stav",
            "import \"./lib.stav\" as lib\nstruct Root { a: Int = lib.x }\n",
        )
        .with_file("app/sub/lib.stav", "let x = 1\n")
        .with_file("app/lib.stav", "let y = 1\n");
    let root = RootSpec::new(
        "Root",
        vec!["app/sub/./main.stav".into()],
        vec![ImportRoot::new("app"), ImportRoot::new("app/sub")],
    );
    let checked = check(&Host::new(loader), &root).expect("the program checks");
    let names: Vec<&str> = checked.files().map(|(_, name)| name).collect();
    assert_eq!(names, ["app/sub/main.stav", "app/sub/lib.stav"]);

    let escaping = MemoryLoader::new()
        .with_file(
            "app/sub/main.stav",
            "import \"../lib.stav\" as lib\nstruct Root { a: Int = 1 }\n",
        )
        .with_file("app/lib.stav", "let y = 1\n");
    let mut only_sub = root;
    only_sub.import_roots = vec![ImportRoot::new("app/sub")];
    assert_eq!(codes(&Host::new(escaping), &only_sub), vec!["E0702"]);
}

#[test]
fn the_schema_lists_declarations_with_their_docs() {
    let source = "## Logging levels.\ntype Level =\n  ## Everything.\n  | debug\n  | info\n\
                  ## The root.\nstruct Root {\n  ## How much to log.\n  level: Level = info\n  \
                  name: Str where nonEmpty\n  note: Option<Str>\n  ready: Ready = now\n}\n\
                  type Ready = now | later(after: Int, retries: Int = 3)\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let schema = check(&host, &app_root())
        .expect("the program checks")
        .schema();
    let root = &schema.structs[0];
    assert_eq!(
        (root.name.as_str(), root.doc.as_deref()),
        ("Root", Some("The root."))
    );
    let fields: Vec<(&str, &str, bool, Option<&str>)> = root
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.ty.as_str(), f.required, f.doc.as_deref()))
        .collect();
    assert_eq!(
        fields,
        [
            ("level", "Level", false, Some("How much to log.")),
            ("name", "Str where nonEmpty", true, None),
            ("note", "Option<Str>", false, None),
            ("ready", "Ready", false, None),
        ]
    );
    let level = &schema.sums[0];
    assert_eq!(level.doc.as_deref(), Some("Logging levels."));
    assert_eq!(level.variants[0].doc.as_deref(), Some("Everything."));
    let later = &schema.sums[1].variants[1];
    let payload: Vec<(&str, bool)> = later
        .fields
        .iter()
        .flatten()
        .map(|f| (f.name.as_str(), f.required))
        .collect();
    assert_eq!(payload, [("after", true), ("retries", false)]);
}

#[test]
fn deeply_nested_programs_check_without_overflowing_the_stack() {
    let depth = stav::MAX_DEPTH - 8;
    let nested = [
        format!("{}1{}", "(".repeat(depth), ")".repeat(depth)),
        format!("{}1", "1 + ".repeat(depth)),
        format!("{}1{}", "[".repeat(depth / 2), "]".repeat(depth / 2)),
        format!(
            "{}1{}",
            "if true { ".repeat(depth / 3),
            " } else { 0 }".repeat(depth / 3)
        ),
        format!("{}1", "let x = 1 in ".repeat(depth / 2)),
        format!("{}1", "-".repeat(depth)),
    ];
    for expression in nested {
        let source = format!("struct Root {{ a: Data = none }}\nlet v = {expression}\n");
        let text = source.clone();
        let result = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let host = Host::new(MemoryLoader::new().with_file("app/main.stav", text));
                check(&host, &app_root())
                    .map(|_| ())
                    .map_err(|d| d.to_string())
            })
            .expect("the thread starts")
            .join();
        assert!(result.is_ok(), "checking panicked for {source}");
    }
}

/// Checks the program of `loader` on a thread with a small stack and
/// returns the codes of its errors.
fn codes_on_small_stack(loader: MemoryLoader) -> Vec<&'static str> {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(move || codes(&Host::new(loader), &app_root()))
        .expect("the thread starts")
        .join()
        .expect("checking does not overflow the stack")
}

const CHAIN: usize = 3000;

#[test]
fn long_include_chains_check_without_overflowing_the_stack() {
    let mut loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "struct Root { a: Int = 0 }\ninclude \"./p0.stav\"\n",
    );
    for i in 0..CHAIN {
        let text = if i + 1 < CHAIN {
            format!("include \"./p{}.stav\"\n", i + 1)
        } else {
            "a = \"x\"\n".to_owned()
        };
        loader = loader.with_file(format!("app/p{i}.stav"), text);
    }
    assert_eq!(codes_on_small_stack(loader), ["E0401"]);
}

#[test]
fn long_import_chains_check_without_overflowing_the_stack() {
    let mut loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"./m0.stav\" as m\nstruct Root { a: Int = m.x }\n",
    );
    for i in 0..CHAIN {
        let text = if i + 1 < CHAIN {
            format!("import \"./m{}.stav\" as n\nlet x = n.x\n", i + 1)
        } else {
            "let x = \"x\"\n".to_owned()
        };
        loader = loader.with_file(format!("app/m{i}.stav"), text);
    }
    assert_eq!(codes_on_small_stack(loader), ["E0401"]);
}

#[test]
fn long_chains_through_predicate_arguments_check_without_overflowing_the_stack() {
    let mut loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"./m0.stav\" as m\nstruct Root { a: Int = m.x }\n",
    );
    for i in 0..CHAIN {
        let text = if i + 1 < CHAIN {
            format!(
                "import \"./m{}.stav\" as n\nfn above(a: Int, b: Int) -> Bool = a > b\n\
                 let x: Int where above(n.x) = n.x\n",
                i + 1
            )
        } else {
            "let x = \"x\"\n".to_owned()
        };
        loader = loader.with_file(format!("app/m{i}.stav"), text);
    }
    assert!(codes_on_small_stack(loader).contains(&"E0401"));
}

#[test]
fn long_let_chains_check_without_overflowing_the_stack() {
    let mut source = format!("struct Root {{ a: Int = v00001 }}\nlet v{CHAIN:05} = \"x\"\n");
    for i in (1..CHAIN).rev() {
        source.push_str(&format!("let v{i:05} = v{:05}\n", i + 1));
    }
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    assert_eq!(codes_on_small_stack(loader), ["E0401"]);
}

#[test]
fn matches_with_thousands_of_arms_check_quickly() {
    let arms = 30_000;
    let ints: String = (0..arms).map(|i| format!("  {i} => {i},\n")).collect();
    let strs: String = (0..arms).map(|i| format!("  \"s{i}\" => {i},\n")).collect();
    let ors: String = (0..arms)
        .map(|i| format!("  {i} | {} => {i},\n", i + arms))
        .collect();
    let functions = [
        format!("fn f(x: Int) -> Int = match x {{\n{ints}  _ => 0,\n}}\n"),
        format!("fn f(x: Str) -> Int = match x {{\n{strs}  _ => 0,\n}}\n"),
        format!("fn f(x: Int) -> Int = match x {{\n{ors}  _ => 0,\n}}\n"),
        format!("fn f(x: Option<Int>) -> Int = match x {{\n  none => 0,\n{ints}  _ => 0,\n}}\n"),
    ];
    for function in functions {
        let source = format!("struct Root {{ a: Int = 0 }}\n{function}");
        let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
        let start = std::time::Instant::now();
        assert_eq!(codes(&host, &app_root()), Vec::<&str>::new());
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
    }
}

#[test]
fn a_struct_that_contains_itself_through_a_sum_checks_promptly() {
    let source = "struct Root { a: Int = 0 }\n\
        struct S { hidden base: Str = \"b\", f: Float = parseJson(toJson(S {})), \
        t: Result<S, Str> = parseToml(\"F = 3\") }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let start = std::time::Instant::now();
    let codes = codes(&host, &app_root());
    assert!(codes.contains(&"E0410"), "{codes:?}");
    assert!(start.elapsed() < std::time::Duration::from_secs(10));
}

mod random {
    use proptest::prelude::*;
    use proptest::sample::select;

    use super::*;

    fn name() -> impl Strategy<Value = String> {
        select(vec![
            "a",
            "b",
            "x",
            "f",
            "g",
            "lib.h",
            "lib.c",
            "info",
            "debug",
            "warn",
            "Level.info",
            "self.a",
            "self.b",
            "self.level",
            "editor",
            "Root",
            "Point",
            "points",
            "p",
        ])
        .prop_map(str::to_owned)
    }

    fn ty() -> impl Strategy<Value = String> {
        select(vec![
            "Int",
            "Str",
            "Bool",
            "Float",
            "Data",
            "Path",
            "Option<Int>",
            "List<Str>",
            "Map<Str, Int>",
            "Set<Level>",
            "Level",
            "Point",
            "Option<Point>",
            "Fn(Int) -> Int",
            "Int where 1..=5",
            "Str where nonEmpty && matches(r\"^a\")",
            "Part<Root>",
            "Ref<Point>",
            "Pkg",
            "lib.Mode",
            "List<Point>",
        ])
        .prop_map(str::to_owned)
    }

    fn expr() -> impl Strategy<Value = String> {
        let leaf = prop_oneof![
            (0i64..50).prop_map(|i| i.to_string()),
            select(vec![
                "1.5",
                "true",
                "false",
                "none",
                "\"s\"",
                "\"#{a}\"",
                "./p.conf",
                "tool@1:static",
                "[]",
                "{}",
                "self",
                "r\"raw\"",
            ])
            .prop_map(str::to_owned),
            name(),
        ];
        leaf.prop_recursive(4, 24, 3, |inner| {
            let op = select(vec!["+", "-", "*", "==", "<", "&&", "++", "??", "%", "/"]);
            prop_oneof![
                (inner.clone(), op, inner.clone()).prop_map(|(a, o, b)| format!("({a} {o} {b})")),
                prop::collection::vec(inner.clone(), 0..3)
                    .prop_map(|v| format!("[{}]", v.join(", "))),
                prop::collection::vec((name(), inner.clone()), 0..3).prop_map(|v| {
                    let entries: Vec<String> = v
                        .into_iter()
                        .map(|(k, e)| format!("{} = {e}", k.replace('.', "_")))
                        .collect();
                    format!("{{ {} }}", entries.join(", "))
                }),
                (
                    select(vec![
                        "f", "g", "len", "map", "fold", "join", "toStr", "force", "fail", "check",
                        "pkg", "lib.h"
                    ]),
                    prop::collection::vec(inner.clone(), 0..3)
                )
                    .prop_map(|(f, args)| format!("{f}({})", args.join(", "))),
                (inner.clone(), inner.clone(), inner.clone())
                    .prop_map(|(c, a, b)| format!("(if {c} {{ {a} }} else {{ {b} }})")),
                (inner.clone(), inner.clone(), inner.clone()).prop_map(|(s, a, b)| format!(
                    "(match {s} {{ debug => {a}, check(n, ..) => {b}, none => {a}, _ => {b} }})"
                )),
                (inner.clone(), inner.clone())
                    .prop_map(|(v, b)| format!("(let x = {v}, y = x in {b})")),
                (ty(), inner.clone()).prop_map(|(t, b)| format!("(fn(x: {t}) = {b})")),
                (inner.clone(), name()).prop_map(|(e, n)| format!("({e}).{}", n.replace('.', "_"))),
                (inner.clone(), inner.clone())
                    .prop_map(|(s, v)| format!("[for x in {s} if x -> {v}]")),
                (inner.clone(), inner.clone())
                    .prop_map(|(s, v)| format!("{{for k, v in {s} -> k = {v}}}")),
                inner.clone().prop_map(|e| format!("(part {{ a = {e} }})")),
                inner.clone().prop_map(|e| format!("Point {{ x = {e} }}")),
                (inner.clone(), inner).prop_map(|(a, b)| format!("{a}[{b}]")),
            ]
        })
    }

    fn declaration() -> impl Strategy<Value = String> {
        prop_oneof![
            (ty(), expr(), ty())
                .prop_map(|(t, e, u)| format!("struct Extra {{ x: {t} = {e}, y: {u} }}")),
            ty().prop_map(|t| format!("type Kind = one | two(n: {t})")),
            (ty(), ty(), expr(), ty(), expr())
                .prop_map(|(a, b, d, r, e)| format!("fn f(a: {a}, b: {b} = {d}) -> {r} = {e}")),
            (ty(), expr()).prop_map(|(t, e)| format!("fn g(x: {t}) -> Int = {e}")),
            expr().prop_map(|e| format!("let a = {e}")),
            (ty(), expr()).prop_map(|(t, e)| format!("let b: {t} = {e}")),
        ]
    }

    fn item() -> impl Strategy<Value = String> {
        prop_oneof![
            declaration(),
            (
                select(vec![
                    "a",
                    "b",
                    "level",
                    "p.x",
                    "points.k.y",
                    "data.k",
                    "a.b"
                ]),
                expr()
            )
                .prop_map(|(p, e)| format!("{p} = {e}")),
            expr().prop_map(|e| format!("a = force({e})")),
            (expr(), expr())
                .prop_map(|(l, e)| format!("points \"#{{{l}}}\" {{ x = {e}\n let z = self.x }}")),
            (expr(), expr())
                .prop_map(|(c, e)| format!("if {c} {{ b = {e} }} else {{ level = info }}")),
            (expr(), expr()).prop_map(|(c, e)| format!("for x, y in {c} {{ a = {e} }}")),
            expr().prop_map(|e| format!("include {e}")),
            Just("include \"./part.stav\"".to_owned()),
            Just("p { x = 1 }".to_owned()),
            Just("check n { }".to_owned()),
        ]
    }

    fn program() -> impl Strategy<Value = (String, String)> {
        (
            prop::collection::vec(item(), 0..8),
            prop::collection::vec(declaration(), 0..4),
        )
            .prop_map(|(main, lib)| {
                let main = format!(
                    "#! symbol Pkg pkg words\n#- file main.stav\nimport \"./lib.stav\" as lib\n\
                     struct Root {{ a: Int = 0, b: Str = \"\", level: Level = info, data: Data = none, \
                     points: Map<Str, Point> = {{}} block points, p: Option<Point>, check: Level = info }}\n\
                     struct Point {{ x: Int = 0, y: Str = \"\" }}\n\
                     type Level = debug | info | warn | check(n: Int = 0)\n{}\n\
                     #- file lib.stav\ntype Mode = on | off\nlet c = 1\nfn h(x: Int) -> Int = x\n{}\n\
                     #- file part.stav\na = 1\n",
                    main.join("\n"),
                    lib.join("\n")
                );
                (main, String::new())
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn checking_never_panics_and_is_deterministic((text, _) in program()) {
            let first = run(&text);
            let second = run(&text);
            prop_assert_eq!(first, second);
        }

        #[test]
        fn checking_arbitrary_text_never_panics(text in "[ -~\n]{0,200}") {
            let _ = run(&text.replace("#-", "# -"));
        }
    }
}

#[test]
fn map_literal_keys_cannot_read_self_through_expressions_or_bindings() {
    let keys = [
        "self.key",
        "\"prefix-#{self.key}\"",
        "identity(self.key)",
        "late",
        "alias",
        "(let k = self.key in k)",
    ];
    for key in keys {
        let text = format!(
            "struct Root {{ key: Str = \"a\", m: Map<Str, Int> = {{}} }}\n\
             fn identity(k: Str) -> Str = k\n\
             let late = self.key\n\
             let alias = let k = self.key in k\n\
             m = {{ \"#{{{key}}}\" = 1 }}\n"
        );
        let fixture = fixture(&text);
        let diagnostics =
            check(&fixture.host, &fixture.root).expect_err("map literal keys cannot read self");
        let errors: Vec<_> = diagnostics.iter().collect();
        assert_eq!(errors.len(), 1, "{text}:\n{diagnostics}");
        assert_eq!(errors[0].diagnostic.code, "E0606", "{text}");
        assert_eq!(
            errors[0].diagnostic.help.as_deref(),
            Some("compute the key without `self`"),
            "{text}"
        );
    }
}

#[test]
fn body_late_bindings_in_map_keys_have_actionable_help() {
    let fixture = fixture(
        "struct Item { key: Str = \"a\", m: Map<Str, Int> = {} }\n\
         struct Root { items: Map<Str, Item> = {} block item }\n\
         item one {\n\
           let late = self.key\n\
           m = { \"#{late}\" = 1 }\n\
         }\n",
    );
    let diagnostics =
        check(&fixture.host, &fixture.root).expect_err("a late binding cannot supply a map key");
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors.len(), 1, "{diagnostics}");
    assert_eq!(errors[0].diagnostic.code, "E0606");
    assert_eq!(
        errors[0].diagnostic.help.as_deref(),
        Some("compute the key without `self`")
    );
}

#[test]
fn map_keys_cannot_read_self_inside_lists_arguments_or_data() {
    for (ty, expression) in [
        ("List<Map<Str, Int>>", "[{ \"#{self.key}\" = 1 }]"),
        ("Map<Str, Int>", "identity({ \"#{self.key}\" = 1 })"),
        ("Data", "{ \"#{self.key}\" = 1 }"),
    ] {
        let text = format!(
            "struct Root {{ key: Str = \"a\", value: {ty} }}\n\
             fn identity(m: Map<Str, Int>) -> Map<Str, Int> = m\n\
             value = {expression}\n"
        );
        let fixture = fixture(&text);
        let diagnostics = check(&fixture.host, &fixture.root)
            .expect_err("every map literal key must be independent of self");
        let errors: Vec<_> = diagnostics.iter().collect();
        assert_eq!(errors.len(), 1, "{text}:\n{diagnostics}");
        assert_eq!(errors[0].diagnostic.code, "E0606");
        assert_eq!(
            errors[0].diagnostic.help.as_deref(),
            Some("compute the key without `self`")
        );
    }
}

#[test]
fn map_literal_key_restriction_preserves_self_reads_in_values() {
    let text = "struct Root { key: Str = \"a\", m: Map<Str, Str> = {} }\n\
                m = { fixed = self.key, \"constant\" = self.key }\n";
    assert!(!run(text).starts_with("--- errors"));
}

#[test]
fn block_names_are_unique_per_struct() {
    let cases = [
        (
            "left: Map<Str, Item> = {} block item",
            "right: Map<Str, Item> = {} block item",
        ),
        (
            "left: Choice = one() block item",
            "right: Choice = one() block item",
        ),
        (
            "left: Choice = one() block item",
            "right: Map<Str, Item> = {} block item",
        ),
        (
            "left: Map<Str, Item> = {} block item",
            "right: Choice = one() block item",
        ),
        ("left: Map<Str, Item> = {} block right", "right: Int = 0"),
        ("left: Int = 0", "right: Map<Str, Item> = {} block left"),
        ("left: Choice = one() block right", "right: Item = {}"),
        ("left: Item = {}", "right: Choice = one() block left"),
    ];
    let mut failures = Vec::new();
    for (first, second) in cases {
        let text = format!(
            "struct Item {{ value: Int = 0 }}\ntype Choice = one(value: Int = 0) | two\nstruct Root {{\n  {first}\n  {second}\n}}\n"
        );
        let fixture = fixture(&text);
        let Err(diagnostics) = check(&fixture.host, &fixture.root) else {
            failures.push(format!("accepted conflicting fields: {first}, {second}"));
            continue;
        };
        let errors: Vec<_> = diagnostics.iter().collect();
        if errors.len() != 1 || errors[0].diagnostic.code != "E0443" {
            failures.push(format!("{first}, {second}:\n{diagnostics}"));
            continue;
        }
        let error = &errors[0].diagnostic;
        assert_eq!(&text[error.span.range()], "right");
        assert_eq!(error.labels.len(), 1);
        assert_eq!(&text[error.labels[0].span.range()], "left");
        assert!(error.labels[0].file.is_none());
        assert!(error.help.is_some());
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn invalid_block_field_types_report_their_own_code() {
    for (ty, value) in [("Int", "0"), ("List<Int>", "[]"), ("Map<Str, Str>", "{}")] {
        let text = format!("struct Root {{ value: {ty} = {value} block item }}\n");
        let fixture = fixture(&text);
        let diagnostics = check(&fixture.host, &fixture.root)
            .expect_err("a block clause needs a supported field type");
        let errors: Vec<_> = diagnostics.iter().collect();
        assert_eq!(errors.len(), 1, "{diagnostics}");
        assert_eq!(errors[0].diagnostic.code, "E0447", "{ty}");
        assert_eq!(
            errors[0].diagnostic.message,
            format!(
                "a `block` clause needs a map of structs, a sum or an optional sum, not `{ty}`"
            )
        );
        assert_eq!(
            errors[0].diagnostic.help.as_deref(),
            Some("declare the field as a map of structs, a sum or an optional sum")
        );
    }
}

#[test]
fn block_clauses_accept_maps_of_structs_sums_and_optional_sums() {
    let text = "struct Item { value: Int = 0 }\n\
                type Choice = one | two\n\
                struct Root {\n\
                  items: Map<Str, Item> = {} block item\n\
                  choice: Choice = one block choose\n\
                  optional: Option<Choice> = none block maybe\n\
                }\n";
    assert!(!run(text).starts_with("--- errors"), "{}", run(text));
}

#[test]
fn provisional_self_cycle_warning_explains_overrides() {
    let fixture = fixture(
        "struct Root { a: Int, b: Int }\n\
         a = self.b\n\
         b = self.a\n",
    );
    let checked =
        check(&fixture.host, &fixture.root).expect("a body cycle is provisional until merging");
    let warnings: Vec<_> = checked.warnings().iter().collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].diagnostic.code, "W0607");
    assert_eq!(
        warnings[0].diagnostic.message,
        "`self` dependencies form a cycle unless something overrides them"
    );
}

#[test]
fn recursive_parameter_defaults_are_rejected() {
    let fixture =
        fixture("struct Root { n: Int = recur() }\nfn recur(n: Int = recur()) -> Int = n\n");
    let errors = check(&fixture.host, &fixture.root).expect_err("defaults cannot recurse");
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0610"),
        "{errors}"
    );
    assert!(
        errors.to_string().contains("cycle: `recur` -> `recur`"),
        "{errors}"
    );
}

#[test]
fn mutual_signature_refinement_recursion_is_rejected() {
    let fixture = fixture(
        "struct Root { ok: Bool = left(1) }\n\
         fn left(n: Int where right) -> Bool = true\n\
         fn right(n: Int where left) -> Bool = true\n",
    );
    let errors =
        check(&fixture.host, &fixture.root).expect_err("signature predicates cannot recurse");
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0610"),
        "{errors}"
    );
    assert!(
        errors
            .to_string()
            .contains("cycle: `left` -> `right` -> `left`"),
        "{errors}"
    );
}

#[test]
fn parameter_defaults_cannot_read_self() {
    let text = "struct Root { zero: Int = 0 }\n\
                fn identity(n: Int = self.zero) -> Int = n\n";
    let fixture = fixture(text);
    let diagnostics =
        check(&fixture.host, &fixture.root).expect_err("parameter defaults cannot read self");
    let codes: Vec<_> = diagnostics.iter().map(|d| d.diagnostic.code).collect();
    assert_eq!(codes, ["E0606"], "{diagnostics}");
}

#[test]
fn field_defaults_never_resolve_fields_from_enclosing_instances() {
    for context in [
        "struct Root { k: Int = 1 }",
        "struct Root { k: Int = 1, q: Q }\nq { x = 0 }",
        "struct Parent { k: Int = 2, q: Q }\nstruct Root { parent: Parent }\nparent { q { x = 0 } }",
    ] {
        let text = format!("struct Q {{ x: Int, r: Int = self.k }}\n{context}\n");
        let fixture = fixture(&text);
        let diagnostics = check(&fixture.host, &fixture.root)
            .expect_err("field defaults must resolve in their declaring struct");
        let errors: Vec<_> = diagnostics.iter().collect();
        assert_eq!(errors.len(), 1, "{diagnostics}");
        let error = &errors[0].diagnostic;
        assert_eq!(error.code, "E0303", "{diagnostics}");
        let start = text.find("self.k").unwrap() + "self.".len();
        assert_eq!(error.span.range(), start..start + 1, "{diagnostics}");
    }
}

#[test]
fn doc_comments_attach_only_directly_before_their_item() {
    let source = "struct Root {\n  ## Blank.\n\n  a: Int = 0\n  ## Comment.\n  # plain\n  b: Int = 0\n  \
                  ## Attached.\n  c: Int = 0\n}\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let checked = check(&host, &app_root()).expect("the program checks");
    let schema = checked.schema();
    let docs: Vec<(&str, Option<&str>)> = schema.structs[0]
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.doc.as_deref()))
        .collect();
    assert_eq!(docs, [("a", None), ("b", None), ("c", Some("Attached."))]);
    let codes: Vec<&str> = checked
        .warnings()
        .iter()
        .map(|w| w.diagnostic.code)
        .collect();
    assert_eq!(codes, ["W0101", "W0101"]);
}

#[test]
fn the_schema_has_every_default_as_it_is_written() {
    let source = "let base = 2\ntype Move = by(steps: Int = base * 2, far: Bool) | stay\n\
                  struct Area {\n  width: Int\n  half: Int = self.width / 2\n  gap: Option<Int>\n  \
                  keys: Map<Str, Int> = {\n    \"a\" = 1\n  }\n}\nstruct Root { n: Int = 0 }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let checked = check(&host, &app_root()).expect("the program checks");
    let schema = checked.schema();
    let defaults = |fields: &[stav::SchemaField]| -> Vec<Option<String>> {
        fields.iter().map(|field| field.default.clone()).collect()
    };
    let some = |text: &str| Some(text.to_owned());
    assert_eq!(
        defaults(&schema.structs[0].fields),
        [
            None,
            some("self.width / 2"),
            None,
            some("{\n    \"a\" = 1\n  }")
        ]
    );
    let payload = schema.sums[0].variants[0].fields.as_ref();
    assert_eq!(
        defaults(payload.expect("a payload")),
        [some("base * 2"), None]
    );
}

/// Returns the program of `count` lines that each read an unknown name.
fn unknown_names(count: usize) -> String {
    let mut text = String::from("struct Root { n: Int = 1 }\n");
    for i in 0..count {
        text.push_str(&format!("let v{i} = v{i}x + 1\n"));
    }
    text
}

#[test]
fn only_the_first_hundred_diagnostics_suggest_a_name() {
    let text = unknown_names(150);
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", &text));
    let errors = check(&host, &app_root()).expect_err("every name is unknown");
    let helps: Vec<bool> = errors
        .iter()
        .filter(|item| item.diagnostic.code == "E0302")
        .map(|item| item.diagnostic.help.is_some())
        .collect();
    assert_eq!(helps.len(), 150);
    assert!(
        helps[..100].iter().all(|help| *help),
        "the first hundred suggest"
    );
    assert!(helps[100..].iter().all(|help| !help), "the rest do not");
}

#[test]
fn checking_many_unknown_names_takes_linear_time() {
    let text = unknown_names(20_000);
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", &text));
    let started = std::time::Instant::now();
    let errors = check(&host, &app_root()).expect_err("every name is unknown");
    let rendered = errors.to_string();
    assert!(rendered.lines().count() > 20_000);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
}

/// Returns the codes of checking `main` as the entry of `app_root`, with
/// `unique_attributes` as given.
fn unique_codes(main: &str, unique_attributes: bool) -> Vec<&'static str> {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", main));
    let mut root = app_root();
    root.unique_attributes = unique_attributes;
    codes(&host, &root)
}

#[test]
fn an_attribute_set_twice_in_one_body_merges_by_default() {
    let main = "struct Root { tags: List<Str> = [] }\ntags = [\"a\"]\ntags = [\"b\"]\n";
    assert_eq!(unique_codes(main, false), Vec::<&str>::new());
}

#[test]
fn a_root_with_unique_attributes_refuses_a_repeat_in_one_body() {
    let main = "struct Root { tags: List<Str> = [] }\ntags = [\"a\"]\ntags = [\"b\"]\n";
    assert_eq!(unique_codes(main, true), ["E0310"]);
    let apart =
        "struct Root { tags: List<Str> = [] }\ntags = [\"a\"]\nif true { tags = [\"b\"] }\n";
    assert_eq!(unique_codes(apart, true), Vec::<&str>::new());
}

#[test]
fn unique_attributes_still_reports_type_errors() {
    let main = "struct Root { n: Int = 0 }\nn = 1\nn = \"x\"\n";
    let mut found = unique_codes(main, true);
    found.sort_unstable();
    assert_eq!(found, ["E0310", "E0401"]);
}

/// Returns the diagnostics of checking `main` with a symbol type `Cat`
/// whose values are `Utility` and `2DGraphics`, complete when `complete`.
fn category_errors(main: &str, complete: bool) -> Vec<(String, Option<String>)> {
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", main));
    host.symbols.push(SymbolType {
        name: "Cat".to_owned(),
        words: true,
        strings: true,
        constructor: "cat".to_owned(),
        parse: accept,
        values: vec!["Utility".to_owned(), "2DGraphics".to_owned()],
        complete,
        values_from: None,
    });
    match check(&host, &app_root()) {
        Ok(_) => Vec::new(),
        Err(errors) => errors
            .iter()
            .map(|d| (d.diagnostic.code.to_owned(), d.diagnostic.help.clone()))
            .collect(),
    }
}

const CATEGORIES: &str = "struct Root { c: Set<Cat> = [] }\n";

#[test]
fn a_complete_symbol_type_refuses_an_unlisted_literal_at_check() {
    let word = category_errors(&format!("{CATEGORIES}c = [Utilty]\n"), true);
    assert_eq!(
        word,
        [(
            "E0450".to_owned(),
            Some("did you mean `Utility`?".to_owned())
        )]
    );
    let string = category_errors(&format!("{CATEGORIES}c = [\"Bogus\"]\n"), true);
    assert_eq!(string, [("E0450".to_owned(), None)]);
}

#[test]
fn a_complete_symbol_type_accepts_its_listed_values() {
    let main = format!("{CATEGORIES}c = [Utility, \"2DGraphics\"]\n");
    assert!(category_errors(&main, true).is_empty());
}

#[test]
fn an_incomplete_symbol_type_accepts_any_literal() {
    let main = format!("{CATEGORIES}c = [Bogus, \"other\"]\n");
    assert!(category_errors(&main, false).is_empty());
}

fn list(loader: &dyn stav::Loader, dir: Option<&str>) -> Result<Vec<String>, stav::LoadError> {
    let dir = dir.map(|d| stav::RelPath::new(d).expect("the path is relative"));
    loader.list(&ImportRoot::new("repo"), dir.as_ref())
}

#[test]
fn a_memory_loader_lists_the_entries_of_a_directory() {
    let loader = MemoryLoader::new()
        .with_file("repo/packages/b/package.stav", "")
        .with_file("repo/packages/a/package.stav", "")
        .with_file("repo/packages/a/notes.stav", "")
        .with_file("repo/top.stav", "")
        .with_file("other/packages/z/package.stav", "");
    assert_eq!(list(&loader, Some("packages")).expect("listed"), ["a", "b"]);
    assert_eq!(
        list(&loader, None).expect("listed"),
        ["packages", "top.stav"]
    );
    assert_eq!(list(&loader, Some("nope")), Err(stav::LoadError::NotFound));
    assert!(matches!(
        list(&loader, Some("top.stav")),
        Err(stav::LoadError::Other(_))
    ));
}

#[test]
fn a_loader_lists_nothing_by_default() {
    let loader = Failing(stav::LoadError::NotFound);
    assert!(matches!(
        list(&loader, None),
        Err(stav::LoadError::Other(_))
    ));
}

#[test]
fn locks_cannot_supply_relative_or_package_program_source() {
    for file in ["stav.lock", "stav.lock.stav"] {
        for statement in [
            format!("import \"./sub/{file}\" as pins"),
            format!("include \"./sub/{file}\""),
            format!("import \"pkg/util/sub/{file}\" as pins"),
        ] {
            let fixture = fixture(&format!("{statement}\nstruct Root {{}}\n"));
            let errors = check(&fixture.host, &fixture.root).unwrap_err();
            let diagnostics: Vec<_> = errors.iter().collect();
            assert_eq!(diagnostics.len(), 1, "{errors}");
            assert_eq!(diagnostics[0].diagnostic.code, "E0704");
            assert!(errors.to_string().contains("package lock"), "{errors}");
            if file == "stav.lock" && statement.contains("./") {
                assert!(errors.to_string().contains("stav fetch"), "{errors}");
            }
        }
    }
}

#[test]
fn lock_imports_outside_the_root_report_the_boundary_first() {
    for name in ["stav.lock", "stav.lock.stav"] {
        let fixture = fixture(&format!("import \"../{name}\" as pins\nstruct Root {{}}\n"));
        let errors = check(&fixture.host, &fixture.root).unwrap_err();
        assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0702");
    }
}
