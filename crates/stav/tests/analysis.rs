//! The queries a tool such as an editor makes of a checked program:
//! finding the node at an offset, and what it stands for.

use stav::{
    Checked, Description, Diagnostics, FileId, Host, HostValues, ImportRoot, Limits, MemoryLoader,
    RootSpec, analyze, check,
};

const LIB: &str = r#"## A source to download.
struct Source {
  ## Where it comes from.
  url: Str where matches(r"https://.*")
  sha256: Str where 64..=64
}

type Kind = native | custom(cmd: Str)

type Name = Str

## Adds two numbers.
fn add(a: Int, b: Int) -> Int = a + b

let base = 10
"#;

const PART: &str = r#"sha256 = "1111111111111111111111111111111111111111111111111111111111111111"
"#;

const MAIN: &str = r#"import "./lib.stav" as lib

struct Root {
  source: lib.Source = {
    url = "https://example.org/a.tgz"
    sha256 = "0000000000000000000000000000000000000000000000000000000000000000"
  }
  kind:   lib.Kind = lib.Kind.custom(cmd = "make")
  plain:  lib.Kind = lib.Kind.native
  other:  lib.Name  = "x"
  total:  Int      = lib.add(lib.base, 1)
  parts:  List<Str> = ["a", "b"]
}

source {
  url = "https://example.org/b.tgz"
  include "./part.stav"
}

let first = lib.add(1, 2)
let squared = [for n in [1, 2] -> n * n]
let label = match lib.Kind.custom(cmd = "make") {
  native         => "plain"
  custom(cmd = c) => "custom #{c}"
}
"#;

/// Analyzes the three files as one root, which must check without errors.
fn program() -> Checked {
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", MAIN)
        .with_file("app/lib.stav", LIB)
        .with_file("app/part.stav", PART);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let analyzed = analyze(&Host::new(loader), &root);
    assert!(analyzed.errors().is_none(), "{:?}", analyzed.errors());
    analyzed
}

/// Returns the root of the one file of a test, under `app`.
fn root_of() -> RootSpec {
    RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    )
}

/// Analyzes `main` as a root of one file under `app`.
fn one(main: &str) -> Checked {
    let loader = MemoryLoader::new().with_file("app/main.stav", main);
    analyze(&Host::new(loader), &root_of())
}

/// Returns the codes of the diagnostics, in order.
fn codes(found: &Diagnostics) -> Vec<&str> {
    found.iter().map(|d| d.diagnostic.code).collect()
}

/// Returns the file whose text is `text`.
fn file_of(analyzed: &Checked, text: &str) -> FileId {
    analyzed
        .files()
        .find(|(file, _)| analyzed.source(*file) == Some(text))
        .map(|(file, _)| file)
        .expect("the text is a file of the program")
}

/// Returns the offset of the first byte of the `n`th occurrence of
/// `needle` in `text`.
fn at(text: &str, needle: &str, n: usize) -> usize {
    text.match_indices(needle)
        .nth(n)
        .unwrap_or_else(|| panic!("`{needle}` occurs at least {} times", n + 1))
        .0
}

/// Returns what the node at the `n`th `needle` of the file `text` stands
/// for.
fn described(analyzed: &Checked, text: &str, needle: &str, n: usize) -> Option<Description> {
    let root = analyzed
        .syntax(file_of(analyzed, text))
        .expect("the file has a tree");
    analyzed.describe(
        root.cover(at(text, needle, n))
            .expect("the offset is covered"),
    )
}

/// Returns the detail, the doc comment and the text at the definition of
/// what the `n`th `needle` of `text` stands for.
fn shown(
    analyzed: &Checked,
    text: &str,
    needle: &str,
    n: usize,
) -> (String, Option<String>, Option<String>) {
    let found = described(analyzed, text, needle, n)
        .unwrap_or_else(|| panic!("`{needle}` stands for something"));
    let definition = found.definition.map(|at| {
        let source = analyzed
            .source(at.file)
            .expect("the definition is in a file");
        source.get(at.span.range()).unwrap_or_default().to_owned()
    });
    (found.detail, found.doc, definition)
}

#[test]
fn analyze_and_check_agree_on_a_program_without_errors() {
    let main = "type Level = debug | info\nstruct Root { n: Int = 0 }\n\
                let info: Level = Level.debug\nfn level() -> Level = info\nn = 1 / 0\n";
    let checked = check(
        &Host::new(MemoryLoader::new().with_file("app/main.stav", main)),
        &root_of(),
    )
    .expect("the program checks");
    let analyzed = one(main);
    assert!(analyzed.errors().is_none());
    assert_eq!(analyzed.warnings(), checked.warnings());
    assert_eq!(codes(analyzed.warnings()), ["W0302"]);
    assert_eq!(analyzed.files().count(), checked.files().count());
    let clean = one("struct Root { n: Int = 0 }\n");
    assert!(clean.eval(&Limits::default()).is_ok());
}

#[test]
fn analyze_keeps_the_errors_of_a_program_that_does_not_check() {
    let text = "struct Root { port: Int = \"443\" }\n";
    let refused = check(
        &Host::new(MemoryLoader::new().with_file("app/main.stav", text)),
        &root_of(),
    )
    .expect_err("the program has errors");
    let analyzed = one(text);
    assert_eq!(analyzed.errors(), Some(&refused));
    let errors = analyzed.errors().expect("the program has errors").clone();
    assert_eq!(codes(&errors), ["E0401"]);
    assert!(analyzed.warnings().is_empty());
    let limits = Limits::default();
    assert_eq!(analyzed.eval(&limits).err().as_ref(), Some(&errors));
    assert_eq!(
        analyzed
            .eval_selected(&limits, &HostValues::default(), &[])
            .err()
            .as_ref(),
        Some(&errors)
    );
    assert_eq!(analyzed.prepare(&limits).err().as_ref(), Some(&errors));
}

#[test]
fn describe_answers_inside_a_program_that_does_not_check() {
    let text =
        "struct Root { port: Int = \"443\" }\nlet n = 1 + 2\nlet same = Root { port = 443 }\n";
    let analyzed = one(text);
    assert_eq!(codes(analyzed.errors().expect("errors")), ["E0401"]);
    assert_eq!(shown(&analyzed, text, "1 + 2", 0).0, "Int");
    assert_eq!(
        shown(&analyzed, text, "Root { port = 443", 0).0,
        "struct Root"
    );
    assert_eq!(shown(&analyzed, text, "port = 443", 0).0, "port: Int");
    assert_eq!(shown(&analyzed, text, "n = 1", 0).0, "let n: Int");
}

#[test]
fn analyze_gives_the_tree_of_a_program_that_does_not_parse() {
    let text = "struct Root {{ port = 1\n";
    let analyzed = one(text);
    assert!(analyzed.errors().is_some_and(|errors| errors.has_errors()));
    assert!(analyzed.warnings().is_empty());
    let root = analyzed
        .syntax(file_of(&analyzed, text))
        .expect("the file has a tree");
    let port = root
        .cover(at(text, "port", 0))
        .expect("the offset is covered");
    assert_eq!(
        analyzed.describe(port),
        None,
        "skipped text describes nothing"
    );
    assert!(root.cover(text.len() - 1).is_some());
    assert!(analyzed.eval(&Limits::default()).is_err());
}

#[test]
fn check_refuses_the_same_program() {
    let loader =
        MemoryLoader::new().with_file("app/main.stav", "struct Root { port: Int = \"443\" }\n");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    assert!(check(&Host::new(loader), &root).is_err());
}

#[test]
fn cover_finds_the_deepest_node_and_ancestors_climb() {
    let analyzed = program();
    let root = analyzed
        .syntax(file_of(&analyzed, MAIN))
        .expect("the entry has a tree");
    let node = root
        .cover(at(MAIN, "base", 0) + 1)
        .expect("the offset is covered");
    assert_eq!(node.kind(), stav::NodeKind::FieldExpr);
    assert_eq!(node.text(), "lib.base");
    let lengths: Vec<usize> = node.ancestors().map(|n| n.text().len()).collect();
    assert!(lengths.windows(2).all(|w| w[0] <= w[1]));
    assert_eq!(lengths.last(), Some(&MAIN.len()));
    assert!(root.cover(MAIN.len() + 1).is_none());
    assert_eq!(root.ancestors().count(), 1);
}

#[test]
fn a_function_use_shows_its_signature_doc_and_name() {
    let analyzed = program();
    let (detail, doc, definition) = shown(&analyzed, MAIN, "add", 0);
    assert_eq!(detail, "fn add(a: Int, b: Int) -> Int");
    assert_eq!(doc.as_deref(), Some("Adds two numbers."));
    assert_eq!(definition.as_deref(), Some("add"));
    let at = described(&analyzed, MAIN, "add", 0)
        .expect("described")
        .definition
        .expect("defined");
    assert_eq!(at.file, file_of(&analyzed, LIB));
}

#[test]
fn a_top_level_let_use_shows_its_type_and_name() {
    let analyzed = program();
    let (detail, _, definition) = shown(&analyzed, MAIN, "base", 0);
    assert_eq!(detail, "let base: Int");
    assert_eq!(definition.as_deref(), Some("base"));
}

#[test]
fn a_type_name_shows_its_declaration() {
    let analyzed = program();
    let (detail, doc, definition) = shown(&analyzed, MAIN, "Source", 0);
    assert_eq!(detail, "struct Source");
    assert_eq!(doc.as_deref(), Some("A source to download."));
    assert_eq!(definition.as_deref(), Some("Source"));
    let (detail, _, definition) = shown(&analyzed, MAIN, "Name", 0);
    assert_eq!(detail, "type Name = Str");
    assert_eq!(definition.as_deref(), Some("Name"));
    let (detail, _, definition) = shown(&analyzed, MAIN, "Kind", 0);
    assert_eq!(detail, "type Kind");
    assert_eq!(definition.as_deref(), Some("Kind"));
}

#[test]
fn a_variant_shows_its_payload_and_name() {
    let analyzed = program();
    let (detail, _, definition) = shown(&analyzed, MAIN, "custom", 0);
    assert_eq!(detail, "custom(cmd: Str)");
    assert_eq!(definition.as_deref(), Some("custom"));
    let (detail, _, definition) = shown(&analyzed, MAIN, "native", 0);
    assert_eq!(detail, "native");
    assert_eq!(definition.as_deref(), Some("native"));
}

#[test]
fn an_attribute_path_shows_the_field_it_sets() {
    let analyzed = program();
    let (detail, doc, definition) = shown(&analyzed, MAIN, "url = \"https://example.org/b", 0);
    assert_eq!(detail, "url: Str where matches(r\"https://.*\")");
    assert_eq!(doc.as_deref(), Some("Where it comes from."));
    assert_eq!(definition.as_deref(), Some("url"));
}

#[test]
fn a_block_label_shows_its_struct() {
    let analyzed = program();
    let (detail, doc, definition) = shown(&analyzed, MAIN, "source {", 0);
    assert_eq!(detail, "struct Source");
    assert_eq!(doc.as_deref(), Some("A source to download."));
    assert_eq!(definition.as_deref(), Some("Source"));
}

#[test]
fn an_import_shows_its_module_and_jumps_to_the_file() {
    let analyzed = program();
    let (detail, _, _) = shown(&analyzed, MAIN, "lib", 0);
    assert_eq!(detail, "module lib");
    let found = described(&analyzed, MAIN, "lib", 0).expect("described");
    let at = found.definition.expect("the import resolves");
    assert_eq!(at.file, file_of(&analyzed, LIB));
    assert_eq!(at.span, stav::Span { start: 0, end: 0 });
}

#[test]
fn an_include_jumps_to_the_part_file() {
    let analyzed = program();
    let found = described(&analyzed, MAIN, "part.stav", 0).expect("described");
    assert_eq!(found.detail, "part file");
    assert_eq!(
        found.definition.map(|at| at.file),
        Some(file_of(&analyzed, PART))
    );
}

#[test]
fn a_pattern_binder_shows_its_type_and_binding() {
    let analyzed = program();
    let (detail, _, definition) = shown(&analyzed, MAIN, "c}", 0);
    assert_eq!(detail, "c: Str");
    assert_eq!(definition.as_deref(), Some("c"));
    let (detail, _, definition) = shown(&analyzed, MAIN, "n * n", 0);
    assert_eq!(detail, "n: Int");
    assert_eq!(definition.as_deref(), Some("n"));
}

#[test]
fn a_plain_expression_shows_its_type() {
    let analyzed = program();
    let (detail, doc, definition) = shown(&analyzed, MAIN, "1, 2)", 0);
    assert_eq!(detail, "Int");
    assert_eq!((doc, definition), (None, None));
}

#[test]
fn an_entry_of_a_struct_literal_shows_the_field_it_sets() {
    let analyzed = program();
    let (detail, doc, definition) = shown(&analyzed, MAIN, "url = \"https://example.org/a", 0);
    assert_eq!(detail, "url: Str where matches(r\"https://.*\")");
    assert_eq!(doc.as_deref(), Some("Where it comes from."));
    assert_eq!(definition.as_deref(), Some("url"));
}

#[test]
fn a_deep_attribute_path_shows_the_field_it_ends_at() {
    let text = "struct Pkgs { x11: Bool = false }\n\
                struct System { package: Pkgs = Pkgs {} }\n\
                struct Root { system: System = System {} }\n\
                system { package.x11 = true }\n";
    let analyzed = one(text);
    assert!(analyzed.errors().is_none(), "{:?}", analyzed.errors());
    assert_eq!(shown(&analyzed, text, "package.x11", 0).0, "x11: Bool");
    assert_eq!(shown(&analyzed, text, "system {", 0).0, "struct System");
}

#[test]
fn a_payload_field_of_a_variant_block_shows_its_declaration() {
    let text = "type K = a(x: Int)\nstruct Root { k: K = K.a(x = 0) block k }\nk a { x = 2 }\n";
    let analyzed = one(text);
    assert!(analyzed.errors().is_none(), "{:?}", analyzed.errors());
    assert_eq!(shown(&analyzed, text, "x = 2", 0).0, "x: Int");
    assert_eq!(shown(&analyzed, text, "k a {", 0).0, "a(x: Int)");
}

#[test]
fn a_part_body_shows_the_fields_of_its_struct() {
    let text = "struct Root { y: Int = 0 }\nfn part_of() -> Part<Root> = part { y = 1 }\n";
    let analyzed = one(text);
    assert!(analyzed.errors().is_none(), "{:?}", analyzed.errors());
    assert_eq!(shown(&analyzed, text, "y = 1", 0).0, "y: Int");
}

#[test]
fn a_field_of_an_instantiation_shows_its_substituted_type() {
    let text = "struct Box<T> { v: T }\nstruct Root { b: Box<Int> = Box { v = 0 } }\n\
                type K<T> = a(x: T)\nlet k: K<Int> = K.a(x = 1)\n";
    let analyzed = one(text);
    assert!(analyzed.errors().is_none(), "{:?}", analyzed.errors());
    assert_eq!(shown(&analyzed, text, "v = 0", 0).0, "v: Int");
    assert_eq!(shown(&analyzed, text, "a(x = 1)", 0).0, "a(x: Int)");
}

#[test]
fn a_module_qualifier_shows_the_module() {
    let analyzed = program();
    assert_eq!(shown(&analyzed, MAIN, "lib.add", 0).0, "module lib");
    assert_eq!(shown(&analyzed, MAIN, "lib.base", 0).0, "module lib");
    let at = described(&analyzed, MAIN, "lib.add", 0)
        .expect("described")
        .definition
        .expect("the import resolves");
    assert_eq!(at.file, file_of(&analyzed, LIB));
}

#[test]
fn a_declaration_shows_what_it_declares() {
    let analyzed = program();
    let (detail, _, definition) = shown(&analyzed, MAIN, "first = lib", 0);
    assert_eq!(detail, "let first: Int");
    assert_eq!(definition.as_deref(), Some("first"));
}

#[test]
fn a_syntax_error_leaves_the_rest_of_the_file_typed() {
    let text = "struct Root { port: Int = 1 }\nlet n = 1 + 2\nlet broken = (1 +\nlet m = n * 2\n";
    let analyzed = one(text);
    let errors = analyzed.errors().expect("the file does not parse");
    assert!(
        codes(errors).iter().all(|code| code.starts_with("E02")),
        "{errors}"
    );
    assert_eq!(shown(&analyzed, text, "1 + 2", 0).0, "Int");
    assert_eq!(shown(&analyzed, text, "n = 1", 0).0, "let n: Int");
    assert_eq!(shown(&analyzed, text, "n * 2", 0).0, "let n: Int");
    assert!(analyzed.eval(&Limits::default()).is_err());
}

#[test]
fn an_unfinished_member_access_still_resolves_its_module() {
    let main = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.base }\nlet x = lib.\n";
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file("app/lib.stav", LIB);
    let analyzed = analyze(&Host::new(loader), &root_of());
    assert!(analyzed.errors().is_some());
    assert_eq!(shown(&analyzed, main, "lib.base", 0).0, "module lib");
    assert_eq!(shown(&analyzed, main, "base }", 0).0, "let base: Int");
    assert_eq!(shown(&analyzed, main, "lib.\n", 0).0, "module lib");
}

#[test]
fn an_unresolved_import_leaves_the_other_names_typed() {
    let text = "import \"./missing.stav\" as gone\nstruct Root { n: Int = gone.x }\n\
                let n = 1 + 2\nfn twice(x: Int) -> Int = x * 2\nlet m = twice(n)\n";
    let analyzed = one(text);
    let errors = analyzed.errors().expect("the import does not resolve");
    assert_eq!(codes(errors).len(), 1, "{errors}");
    assert_eq!(shown(&analyzed, text, "n = 1", 0).0, "let n: Int");
    assert_eq!(
        shown(&analyzed, text, "twice(n)", 0).0,
        "fn twice(x: Int) -> Int"
    );
    assert_eq!(shown(&analyzed, text, "m = twice", 0).0, "let m: Int");
    assert!(described(&analyzed, text, "gone.x", 0).is_none_or(|found| found.definition.is_none()));
}

#[test]
fn a_syntax_error_in_an_imported_file_leaves_the_importer_typed() {
    let main = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.add(1, 2) }\nlet m = lib.add(3, 4)\n";
    let lib = "## Adds two numbers.\nfn add(a: Int, b: Int) -> Int = a + b\nlet broken = [1,\n";
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file("app/lib.stav", lib);
    let analyzed = analyze(&Host::new(loader), &root_of());
    assert!(analyzed.errors().is_some());
    assert_eq!(shown(&analyzed, main, "m = lib", 0).0, "let m: Int");
    let (detail, doc, definition) = shown(&analyzed, main, "add(3", 0);
    assert_eq!(detail, "fn add(a: Int, b: Int) -> Int");
    assert_eq!(doc.as_deref(), Some("Adds two numbers."));
    assert_eq!(definition.as_deref(), Some("add"));
}

#[test]
fn a_declared_name_shows_what_it_declares() {
    let analyzed = program();
    let cases = [
        (
            "Source {",
            "struct Source",
            Some("A source to download."),
            "Source",
        ),
        (
            "url: Str",
            "url: Str where matches(r\"https://.*\")",
            Some("Where it comes from."),
            "url",
        ),
        ("Kind =", "type Kind", None, "Kind"),
        ("custom(cmd", "custom(cmd: Str)", None, "custom"),
        ("Name =", "type Name = Str", None, "Name"),
        (
            "add(a",
            "fn add(a: Int, b: Int) -> Int",
            Some("Adds two numbers."),
            "add",
        ),
        ("base =", "let base: Int", None, "base"),
    ];
    for (needle, detail, doc, name) in cases {
        let found = shown(&analyzed, LIB, needle, 0);
        assert_eq!(
            (found.0.as_str(), found.1.as_deref(), found.2.as_deref()),
            (detail, doc, Some(name)),
            "at `{needle}`"
        );
    }
    assert_eq!(shown(&analyzed, MAIN, "Root {", 0).0, "struct Root");
}

#[test]
fn the_first_sum_of_the_entry_file_shows_its_own_declaration() {
    let text = "type K = x | y\nstruct Root { k: K = K.x }\n";
    let analyzed = one(text);
    assert!(analyzed.errors().is_none(), "{:?}", analyzed.errors());
    assert_eq!(shown(&analyzed, text, "K =", 0).0, "type K");
    assert_eq!(shown(&analyzed, text, "x |", 0).0, "x");
    assert_eq!(shown(&analyzed, text, "y\n", 0).0, "y");
    let half = "type K =\nstruct Root { a: Int = 1 }\n";
    let analyzed = one(half);
    assert!(described(&analyzed, half, "K =", 0).is_none_or(|found| found.detail != "type Result"));
}

#[test]
fn a_type_error_is_held_back_while_a_file_does_not_parse() {
    let broken = "struct Root { port: Int = \"443\" }\nlet n = (1 +\n";
    let analyzed = one(broken);
    let errors = analyzed.errors().expect("the file does not parse");
    assert!(
        codes(errors).iter().all(|code| code.starts_with("E02")),
        "{errors}"
    );
    let fixed = "struct Root { port: Int = \"443\" }\nlet n = (1 + 2)\n";
    assert_eq!(
        codes(one(fixed).errors().expect("the port is a Str")),
        ["E0401"]
    );
}

#[test]
fn hover_stops_at_the_error_node_around_a_broken_part() {
    let source = "struct Root {\n  a: Int = 1\n  b: Int = )\n}\n";
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let analyzed = analyze(&Host::new(loader), &root);
    let file = analyzed.files().next().expect("one file").0;
    let tree = analyzed.syntax(file).expect("a tree");
    let stray = tree
        .cover(source.find(')').expect("a stray paren"))
        .expect("a node");
    assert!(
        stray
            .ancestors()
            .any(|node| node.kind() == stav::NodeKind::Error),
        "the paren is inside an error node"
    );
    assert_eq!(analyzed.describe(stray), None);
    let named = tree
        .cover(source.find("a:").expect("a field"))
        .expect("a node");
    assert_eq!(
        analyzed.describe(named).map(|d| d.detail).as_deref(),
        Some("a: Int")
    );
}
