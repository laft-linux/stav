//! Highlighting: what each token of a checked file is, for an editor to
//! color.

use stav::{
    Checked, Highlight, HighlightKind, Host, HostBuilder, HostFn, ImportRoot, MemoryLoader,
    RootSpec, analyze,
};

use HighlightKind::{
    Comment, DocComment, Field, Function, Keyword, Module, Number, Operator, Parameter, String,
    Struct, Sum, Type, Variable, Variant,
};

const LIB: &str = "## Adds.\nfn add(a: Int, b: Int) -> Int = a + b\nlet base = 10\n\
                   struct Source { url: Str }\n";

fn analyzed(host: &Host, main: &str) -> (Checked, Vec<Highlight>) {
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = analyze(host, &root);
    let file = checked
        .files()
        .find(|(file, _)| checked.source(*file) == Some(main))
        .map(|(file, _)| file)
        .expect("the entry is a file of the program");
    let found = checked.highlight(file);
    (checked, found)
}

fn highlighted(main: &str) -> Vec<Highlight> {
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file("app/lib.stav", LIB);
    analyzed(&Host::new(loader), main).1
}

/// Returns the highlight of the `nth` occurrence of `word` in `source`,
/// counted from zero.
fn at<'a>(source: &str, found: &'a [Highlight], word: &str, nth: usize) -> &'a Highlight {
    let start = source
        .match_indices(word)
        .filter(|(i, _)| {
            let before = source[..*i].chars().next_back();
            let after = source[i + word.len()..].chars().next();
            !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
                && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
        .nth(nth)
        .unwrap_or_else(|| panic!("`{word}` occurs {} times", nth + 1))
        .0;
    found
        .iter()
        .find(|h| h.span.start == start)
        .unwrap_or_else(|| panic!("occurrence {nth} of `{word}` is highlighted"))
}

fn kind(source: &str, found: &[Highlight], word: &str, nth: usize) -> (HighlightKind, bool, bool) {
    let h = at(source, found, word, nth);
    (h.kind, h.declaration, h.builtin)
}

const MAIN: &str = r##"import "./lib.stav" as lib
## The level.
type Level = debug | info
type Kind = native | custom(cmd: Str)
type Port = Int
struct Server { host: Str = "" }
struct Root {
  level: Level = info
  port: Port = 1
  kind: Kind = native
  servers: Map<Str, Server> = {} block server
  src: lib.Source = lib.Source { url = "u" }
  total: Int = lib.add(lib.base, max(1, 2))
  names: List<Str> = [for s in ["a"] -> s]
  m: Int = match self.kind { native => 1, custom(cmd) => twice(2) }
}
fn twice(x: Int) -> Int = let y = x * 2 in y
level = debug
server a {
  host = "h"
}
"##;

#[test]
fn declarations_are_marked_with_what_they_declare() {
    let found = highlighted(MAIN);
    let k = |word, nth| kind(MAIN, &found, word, nth);
    assert_eq!(k("lib", 1), (Module, true, false));
    assert_eq!(k("Level", 0), (Sum, true, false));
    assert_eq!(k("debug", 0), (Variant, true, false));
    assert_eq!(k("cmd", 0), (Field, true, false));
    assert_eq!(k("Port", 0), (Type, true, false));
    assert_eq!(k("Server", 0), (Struct, true, false));
    assert_eq!(k("host", 0), (Field, true, false));
    assert_eq!(k("twice", 1), (Function, true, false));
    assert_eq!(k("x", 0), (Parameter, true, false));
    assert_eq!(k("y", 0), (Variable, true, false));
    assert_eq!(k("s", 0), (Variable, true, false));
}

#[test]
fn names_are_classified_by_what_they_resolve_to() {
    let found = highlighted(MAIN);
    let k = |word, nth| kind(MAIN, &found, word, nth);
    assert_eq!(k("Level", 1), (Sum, false, false));
    assert_eq!(k("info", 1), (Variant, false, false));
    assert_eq!(k("Int", 0), (Type, false, true));
    assert_eq!(k("Map", 0), (Type, false, true));
    assert_eq!(k("lib", 2), (Module, false, false));
    assert_eq!(k("Source", 0), (Struct, false, false));
    assert_eq!(k("Source", 1), (Struct, false, false));
    assert_eq!(k("url", 0), (Field, false, false));
    assert_eq!(k("add", 0), (Function, false, false));
    assert_eq!(k("base", 0), (Variable, false, false));
    assert_eq!(k("max", 0), (Function, false, true));
    assert_eq!(k("s", 1), (Variable, false, false));
    assert_eq!(k("kind", 1), (Field, false, false));
    assert_eq!(k("native", 2), (Variant, false, false));
    assert_eq!(k("custom", 1), (Variant, false, false));
    assert_eq!(k("twice", 0), (Function, false, false));
    assert_eq!(k("x", 1), (Parameter, false, false));
    assert_eq!(k("y", 1), (Variable, false, false));
    assert_eq!(k("level", 2), (Field, false, false));
    assert_eq!(k("debug", 1), (Variant, false, false));
    assert_eq!(k("server", 1), (Field, false, false));
    assert_eq!(k("a", 1), (String, false, false));
}

#[test]
fn tokens_are_classified_by_their_kind() {
    let main = "## Doc.\nstruct Root {\n  n: Int = 1 + 2 # note\n  f: Float = 1.5\n  t: Str = \"x\\n\"\n  b: Bool = true\n}\n";
    let found = highlighted(main);
    let k = |word, nth| kind(main, &found, word, nth).0;
    assert_eq!(at(main, &found, "## Doc.", 0).kind, DocComment);
    assert_eq!(at(main, &found, "# note", 0).kind, Comment);
    assert_eq!(k("struct", 0), Keyword);
    assert_eq!(k("true", 0), Keyword);
    assert_eq!(k("1", 0), Number);
    assert_eq!(k("1.5", 0), Number);
    assert_eq!(at(main, &found, "+", 0).kind, Operator);
    assert_eq!(at(main, &found, "x", 0).kind, String);
    let mut previous = 0;
    for h in &found {
        assert!(h.span.start >= previous, "in source order without overlap");
        previous = h.span.end;
    }
}

#[test]
fn a_host_function_is_a_builtin() {
    let main = "import \"ns/text\" as t\nstruct Root { n: Int = t.words(\"a b\") }\n";
    let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", main));
    builder.module("ns/text").function(
        "words",
        HostFn::new(|text: std::string::String| Ok(text.split(' ').count() as i64)),
    );
    let host = builder.build().expect("the host is valid");
    let (_, found) = analyzed(&host, main);
    assert_eq!(kind(main, &found, "words", 0), (Function, false, true));
}

#[test]
fn a_file_that_does_not_parse_is_highlighted_as_far_as_it_recovered() {
    let main = "type Level = debug | info\nstruct Root { level: Level = info }\nlevel = \nlet x = Level.debug\n";
    let found = highlighted(main);
    assert_eq!(kind(main, &found, "Level", 0), (Sum, true, false));
    assert_eq!(kind(main, &found, "info", 1), (Variant, false, false));
    assert_eq!(kind(main, &found, "debug", 1).0, Variant);
}

const MORE: &str = r#"type Mode = fast | slow
type Build = native | custom(cmd: Str)
struct Item { n: Int = 1 }
struct Root {
  hidden secret: Str = ""
  n: Int = 1
  name: Str where nonEmpty = "x"
  mode: Mode = fast
  build: Build = native
  env: Map<Str, Str> = {}
  speeds: Map<Mode, Int> = {for x in [1] -> fast = x}
  same: Map<Str, Int> = {for x in ["a"] -> x = 1}
  m: Int = match self.mode { Mode.fast => 1, _ => 2 }
  total: Int = named(1, b = 2) + apply(fn(v: Int) = v)
  base: Item = {}
  copy: Item = self.base with { n = 2 }
  check self.n > 0 : "n is positive"
}
fn named(a: Int, b: Int = 0) -> Int = a + b
fn apply(f: Fn(Int) -> Int) -> Int = f(1)
build custom {
  cmd = "make"
}
env {
  RUST_LOG = "info"
}
env.HOME = "/h"
"#;

#[test]
fn contextual_keywords_keys_labels_and_arguments_are_told_apart() {
    let loader = MemoryLoader::new().with_file("app/main.stav", MORE);
    let host = Host::new(loader);
    let (checked, found) = analyzed(&host, MORE);
    assert!(checked.errors().is_none(), "{:?}", checked.errors());
    let k = |word, nth| kind(MORE, &found, word, nth);
    assert_eq!(k("hidden", 0), (Keyword, false, false));
    assert_eq!(k("secret", 0), (Field, true, false));
    assert_eq!(k("check", 0), (Keyword, false, false));
    assert_eq!(k("with", 0), (Keyword, false, false));
    assert_eq!(k("nonEmpty", 0), (Function, false, true));
    assert_eq!(k("Fn", 0), (Type, false, true));
    assert_eq!(k("fast", 2), (Variant, false, false));
    assert_eq!(k("x", 4), (Variable, false, false));
    assert_eq!(k("Mode", 3), (Sum, false, false));
    assert_eq!(k("fast", 3), (Variant, false, false));
    assert_eq!(k("b", 0), (Parameter, false, false));
    assert_eq!(k("f", 1), (Parameter, false, false));
    assert_eq!(k("custom", 1), (Variant, false, false));
    assert_eq!(k("RUST_LOG", 0), (String, false, false));
    assert_eq!(k("env", 2), (Field, false, false));
    assert_eq!(k("HOME", 0), (String, false, false));
}

#[test]
fn highlighting_takes_linear_time() {
    let mut main =
        std::string::String::from("type Mode = fast | slow\nstruct Root { n: Int = 1 }\n");
    for i in 0..5000 {
        main.push_str(&format!(
            "type S{i} = a{i} | b{i}\nfn f{i}(x: Int) -> Int = x + 1\n"
        ));
    }
    let loader = MemoryLoader::new().with_file("app/main.stav", &main);
    let host = Host::new(loader);
    let (checked, _) = analyzed(&host, &main);
    let file = checked.files().next().expect("one file").0;
    let started = std::time::Instant::now();
    let found = checked.highlight(file);
    assert!(found.len() > 50_000);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn the_label_of_a_block_on_a_map_keyed_by_a_sum_type_is_a_variant() {
    let main = "type Step = fetch | build\nstruct Job { run: Str = \"\" }\n\
                struct Root { steps: Map<Step, Job> = {} block step }\n\
                step build {\n  run = \"make\"\n}\n";
    let found = highlighted(main);
    assert_eq!(kind(main, &found, "step", 1), (Field, false, false));
    assert_eq!(kind(main, &found, "build", 1), (Variant, false, false));
}

#[test]
fn a_symbol_type_of_the_host_is_a_builtin() {
    let main = "struct Root { p: Pkg = editor }\n";
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", main));
    host.symbols.push(stav::SymbolType {
        name: "Pkg".to_owned(),
        words: true,
        strings: true,
        constructor: "pkg".to_owned(),
        parse: |text| Ok(text.to_owned()),
        values: Vec::new(),
        complete: false,
        values_from: None,
    });
    let (checked, found) = analyzed(&host, main);
    assert!(checked.errors().is_none(), "{:?}", checked.errors());
    assert_eq!(kind(main, &found, "Pkg", 0), (Type, false, true));
    assert_eq!(kind(main, &found, "editor", 0), (Variant, false, false));
}
