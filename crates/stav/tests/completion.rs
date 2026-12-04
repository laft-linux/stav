//! Completion: what a tool such as an editor offers at a position of a
//! program, also while the line being typed does not parse.

use stav::{
    Checked, Completion, CompletionKind, Host, HostBuilder, HostFn, ImportRoot, MemoryLoader,
    RootSpec, analyze,
};

const LIB: &str = r#"## A source to download.
struct Source {
  ## Where it comes from.
  url: Str
  sha256: Str
}

type Kind = native | custom(cmd: Str)

type Name = Str

## Adds two numbers.
fn add(a: Int, b: Int) -> Int = a + b

let base = 10
"#;

/// Analyzes `main` as the entry file of a root `Root` under `app`, next to
/// `app/lib.stav`.
fn analyzed(main: &str) -> Checked {
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file("app/lib.stav", LIB);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    analyze(&Host::new(loader), &root)
}

/// Returns what completion offers in `main` at the first `$`, which is
/// removed from the text first.
fn offered(main: &str) -> Vec<Completion> {
    let offset = main
        .find('$')
        .expect("the text marks the position with `$`");
    let text = main.replacen('$', "", 1);
    let analyzed = analyzed(&text);
    let file = analyzed
        .files()
        .find(|(file, _)| analyzed.source(*file) == Some(text.as_str()))
        .map(|(file, _)| file)
        .expect("the entry file is a file of the program");
    analyzed.complete(file, offset)
}

fn labels(found: &[Completion]) -> Vec<&str> {
    found.iter().map(|c| c.label.as_str()).collect()
}

fn find<'a>(found: &'a [Completion], label: &str) -> &'a Completion {
    found
        .iter()
        .find(|c| c.label == label)
        .unwrap_or_else(|| panic!("`{label}` is offered among {:?}", labels(found)))
}

#[test]
fn a_module_member_offers_the_declarations_of_the_module() {
    let found =
        offered("import \"./lib.stav\" as lib\nstruct Root { n: Int = 1 }\nlet x = lib.$\n");
    let add = find(&found, "add");
    assert_eq!(add.kind, CompletionKind::Function);
    assert_eq!(add.detail, "fn add(a: Int, b: Int) -> Int");
    assert_eq!(add.doc.as_deref(), Some("Adds two numbers."));
    assert_eq!(find(&found, "base").kind, CompletionKind::Binding);
    assert_eq!(find(&found, "Source").kind, CompletionKind::Type);
    assert_eq!(find(&found, "Kind").kind, CompletionKind::Type);
    assert_eq!(find(&found, "Name").kind, CompletionKind::Type);
    assert!(!labels(&found).contains(&"n"));
}

#[test]
fn a_member_of_a_struct_value_offers_its_fields() {
    let main = "import \"./lib.stav\" as lib\nstruct Root { n: Int = 1 }\n\
                let s = lib.Source { url = \"u\", sha256 = \"h\" }\nlet u = s.$\n";
    let found = offered(main);
    assert_eq!(labels(&found), ["url", "sha256"]);
    let url = find(&found, "url");
    assert_eq!(url.kind, CompletionKind::Field);
    assert_eq!(url.detail, "url: Str");
    assert_eq!(url.doc.as_deref(), Some("Where it comes from."));
}

#[test]
fn a_member_of_a_sum_type_offers_its_variants() {
    let found =
        offered("import \"./lib.stav\" as lib\nstruct Root { n: Int = 1 }\nlet k = lib.Kind.$\n");
    assert_eq!(labels(&found), ["native", "custom"]);
    assert_eq!(find(&found, "custom").detail, "custom(cmd: Str)");
    assert_eq!(find(&found, "custom").kind, CompletionKind::Variant);
    let local = offered("type Level = debug | info\nstruct Root { n: Int = 1 }\nlet l = Level.$\n");
    assert_eq!(labels(&local), ["debug", "info"]);
}

#[test]
fn a_member_of_self_offers_the_fields_of_the_struct() {
    let found = offered("struct Root {\n  a: Int = 1\n  b: Int = self.$\n}\n");
    assert_eq!(labels(&found), ["a", "b"]);
}

#[test]
fn a_statement_offers_the_fields_and_block_kinds_of_its_body() {
    let main = "struct Server { host: Str = \"\" }\n\
                struct Root {\n  port: Int = 1\n  servers: Map<Str, Server> = {} block server\n}\n\
                $\n";
    let found = offered(main);
    assert_eq!(labels(&found), ["port", "servers", "server"]);
    assert_eq!(find(&found, "server").kind, CompletionKind::BlockKind);
    let inside = "struct Server { host: Str = \"\" }\n\
                  struct Root {\n  port: Int = 1\n  servers: Map<Str, Server> = {} block server\n}\n\
                  server a {\n  $\n}\n";
    assert_eq!(labels(&offered(inside)), ["host"]);
}

#[test]
fn an_attribute_path_offers_the_fields_its_prefix_reaches() {
    let main = "struct Db {\n  host: Str = \"\"\n  port: Int = 1\n}\n\
                struct Root { db: Db = {} }\ndb.$\n";
    assert_eq!(labels(&offered(main)), ["host", "port"]);
}

#[test]
fn a_value_of_a_sum_type_offers_its_variants_first() {
    let main = "type Level = debug | info\nstruct Root { level: Level = info }\nlevel = $\n";
    let found = offered(main);
    assert_eq!(labels(&found)[..2], ["debug", "info"]);
    assert_eq!(find(&found, "Level").kind, CompletionKind::Type);
}

#[test]
fn an_expression_offers_the_names_in_scope() {
    let main = "import \"./lib.stav\" as lib\nstruct Root { n: Int = 1 }\n\
                fn twice(x: Int) -> Int = x * 2\nlet total = 3\n\
                fn f(a: Int) -> Int = [for item in [1] -> $";
    let found = offered(main);
    let labels = labels(&found);
    for name in ["item", "a", "twice", "total", "lib", "max"] {
        assert!(
            labels.contains(&name),
            "`{name}` is offered among {labels:?}"
        );
    }
    assert!(!labels.contains(&"x"), "{labels:?}");
    assert_eq!(find(&found, "lib").kind, CompletionKind::Module);
    assert_eq!(find(&found, "item").detail, "item: Int");
}

#[test]
fn a_let_statement_is_offered_after_it_only() {
    let main = "struct Root { a: Int = 1\n  b: Int = 2 }\n\
                if true {\n  let early = 1\n  a = $\n}\nlet late = 2\n";
    let labels = labels(&offered(main)).join(" ");
    assert!(labels.contains("early"), "{labels}");
    let before = "struct Root { a: Int = 1 }\nif true {\n  a = $\n  let after = 1\n}\n";
    assert!(!self::labels(&offered(before)).contains(&"after"));
}

#[test]
fn a_type_position_offers_the_types_in_scope() {
    let main =
        "import \"./lib.stav\" as lib\ntype Level = debug | info\nstruct Root {\n  a: $\n}\n";
    let found = offered(main);
    let labels = labels(&found);
    for name in ["Int", "Str", "List", "Level", "Root", "lib"] {
        assert!(
            labels.contains(&name),
            "`{name}` is offered among {labels:?}"
        );
    }
    assert!(!labels.contains(&"add"));
}

#[test]
fn a_struct_literal_offers_its_fields() {
    let main = "import \"./lib.stav\" as lib\nstruct Root { n: Int = 1 }\n\
                let s = lib.Source {\n  url = \"u\"\n  $\n}\n";
    assert_eq!(labels(&offered(main)), ["url", "sha256"]);
}

#[test]
fn nothing_is_offered_inside_a_string_or_a_comment() {
    let base = "struct Root { t: Str = \"\"\n  n: Int = 1 }\n";
    for line in [
        "t = \"a.$b\"\n",
        "t = \"$\"\n",
        "t = \"\"\"\n  te$xt\n  \"\"\"\n",
        "n = 1 # see db.$\n",
        "# some te$xt\n",
    ] {
        let found = offered(&format!("{base}{line}"));
        assert!(found.is_empty(), "inside `{line}`: {:?}", labels(&found));
    }
    let interpolated = offered(&format!("{base}t = \"#{{$}}\"\n"));
    assert!(labels(&interpolated).contains(&"max"));
}

#[test]
fn a_host_module_offers_its_functions() {
    let main = "import \"ns/text\" as t\nstruct Root { n: Int = t.$ }\n";
    let offset = main.find('$').expect("marked");
    let text = main.replacen('$', "", 1);
    let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", &text));
    builder
        .module("ns/text")
        .source("let limit = 10\n")
        .function(
            "words",
            HostFn::new(|text: String| Ok(text.split(' ').count() as i64)),
        );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let analyzed = analyze(&host, &root);
    let file = analyzed.files().next().expect("one file").0;
    let found = analyzed.complete(file, offset);
    assert_eq!(labels(&found), ["limit", "words"]);
    assert_eq!(find(&found, "words").detail, "fn words(Str) -> Int");
    assert_eq!(find(&found, "words").kind, CompletionKind::Function);
}

#[test]
fn a_qualified_type_offers_the_types_of_the_module() {
    for main in [
        "import \"./lib.stav\" as lib\nstruct Root {\n  s: lib.$\n}\n",
        "import \"./lib.stav\" as lib\nstruct Root { n: Int = 1 }\nlet q: lib.$\n",
    ] {
        assert_eq!(
            labels(&offered(main)),
            ["Kind", "Name", "Source"],
            "in {main:?}"
        );
    }
}
