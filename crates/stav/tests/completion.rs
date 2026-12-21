//! Completion: what a tool such as an editor offers at a position of a
//! program, also while the line being typed does not parse.

use stav::{
    Checked, Completion, CompletionKind, Host, HostBuilder, HostFn, ImportRoot, MemoryLoader,
    RootSpec, Source, SymbolType, analyze,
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
fn a_shadowable_type_name_offers_only_its_visible_definition() {
    for name in ["Bytes", "FnName", "Result"] {
        let local = format!("## Local count.\ntype {name} = Int\n");
        let prelude = format!("## Shared flag.\ntype {name} = Bool\n");
        let field = format!("struct Root {{ item: ${name} }}\n");
        let generic = format!("struct Box<{name}> {{ item: ${name} }}\nstruct Root {{}}\n");
        let check = |main: &str, outer: &str, detail: String, doc: Option<&str>| {
            let found = offered_in(&[("main.stav", main)], outer);
            let mut matches = found.iter().filter(|item| item.label == name);
            let item = matches.next().expect("the visible type is offered");
            assert_eq!(item.detail, detail);
            assert_eq!(item.doc.as_deref(), doc);
            assert_eq!(item.kind, CompletionKind::Type);
            assert_eq!(matches.next(), None, "{name} occurs more than once");
        };
        check(&field, "", format!("built-in type {name}"), None);
        check(
            &field,
            &prelude,
            format!("type {name} = Bool"),
            Some("Shared flag."),
        );
        for outer in ["", prelude.as_str()] {
            check(
                &format!("{local}{field}"),
                outer,
                format!("type {name} = Int"),
                Some("Local count."),
            );
        }
        check(
            &format!("{local}{generic}"),
            "",
            format!("type parameter {name}"),
            None,
        );
    }
}

#[test]
fn a_reserved_type_name_still_offers_the_builtin_inside_an_invalid_generic() {
    let found = offered("struct Box<Int> { item: $Int }\nstruct Root {}\n");
    assert_eq!(find(&found, "Int").detail, "built-in type Int");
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

/// Returns what completion offers at the `$` in one of `files`, analyzed
/// under `app` with the first file as the entry file. A path `std/<name>`
/// is a std module, and `prelude` is the prelude.
fn offered_in(files: &[(&str, &str)], prelude: &str) -> Vec<Completion> {
    let mut loader = MemoryLoader::new();
    let mut marked = None;
    for (path, text) in files {
        let text = match text.find('$') {
            Some(offset) => {
                let text = text.replacen('$', "", 1);
                marked = Some((text.clone(), offset));
                text
            }
            None => (*text).to_owned(),
        };
        loader = match path.strip_prefix("std/") {
            Some(name) => loader.with_std(name, text),
            None => loader.with_file(format!("app/{path}"), text),
        };
    }
    let (text, offset) = marked.expect("one file marks the position with `$`");
    let mut host = Host::new(loader);
    host.prelude.push(Source::new("prelude.stav", prelude));
    let root = RootSpec::new(
        "Root",
        vec![format!("app/{}", files[0].0).into()],
        vec![ImportRoot::new("app")],
    );
    let analyzed = analyze(&host, &root);
    let file = analyzed
        .files()
        .find(|(file, _)| analyzed.source(*file) == Some(text.as_str()))
        .map(|(file, _)| file)
        .expect("the marked file is a file of the program");
    analyzed.complete(file, offset)
}

#[test]
fn self_in_a_nested_block_offers_the_fields_of_every_enclosing_struct() {
    let main = "struct Srv { host2: Str = \"\" }\n\
                struct Root {\n  t: Int = 1\n  srvs: Map<Str, Srv> = {} block srv\n}\n\
                srv a { host2 = self.$ }\n";
    assert_eq!(labels(&offered(main)), ["host2", "t", "srvs"]);
}

#[test]
fn self_offers_nothing_where_the_checker_forbids_it() {
    let base = "struct Root {\n  t: Int = 1\n}\n";
    for line in [
        "fn h() -> Int = self.$\n",
        "let g = fn(x: Int) = self.$\n",
        "fn h(a: Int = self.$) -> Int = a\n",
        "type K = k(a: Int = self.$)\n",
    ] {
        let found = offered(&format!("{base}{line}"));
        assert!(found.is_empty(), "in `{line}`: {:?}", labels(&found));
    }
    let part = offered(&format!(
        "{base}fn p() -> Part<Root> = part {{\n  t = self.$\n}}\n"
    ));
    assert_eq!(labels(&part), ["t"]);
}

#[test]
fn an_expression_offers_the_types_of_the_prelude() {
    let found = offered_in(
        &[("main.stav", "struct Root { n: Int = 1 }\nn = $\n")],
        "type Mode = fast | slow\nstruct Pre { a: Int = 1 }\n",
    );
    let labels = labels(&found);
    for name in ["Mode", "Pre", "Root"] {
        assert!(labels.contains(&name), "`{name}` among {labels:?}");
    }
}

#[test]
fn a_binding_is_not_offered_inside_its_own_binder() {
    let base = "struct Root { n: Int = 1 }\n";
    for (line, name) in [
        ("let v = let zz = z$ in zz\n", "zz"),
        ("let v = [for item in i$ -> item]\n", "item"),
        ("fn h(a: Int = $) -> Int = a\n", "a"),
        (
            "type K = k(x: Int) | e\nfn f(kk: K) -> List<Int> = match kk {\n  k(x) => [$]\n  e => []\n}\n",
            "none",
        ),
    ] {
        let found = offered(&format!("{base}{line}"));
        let labels = labels(&found);
        if name == "none" {
            assert!(labels.contains(&"x"), "the arm sees `x`: {labels:?}");
        } else {
            assert!(!labels.contains(&name), "`{name}` in `{line}`: {labels:?}");
        }
    }
    for (line, name) in [
        ("let v = let zz = 1 in z$\n", "zz"),
        ("let v = [for item in [1] -> i$]\n", "item"),
        ("fn h(a: Int = 1) -> Int = $\n", "a"),
    ] {
        let found = offered(&format!("{base}{line}"));
        assert!(labels(&found).contains(&name), "`{name}` in `{line}`");
    }
}

#[test]
fn function_types_and_type_parameters_complete_as_types() {
    for main in [
        "struct Root { n: Int = 1 }\nlet f: Fn($) -> Int = fn(x) = 1\n",
        "struct Root { n: Int = 1 }\nlet f: Fn(Int, $) -> Int = fn(x, y) = 1\n",
    ] {
        let found = offered(main);
        let labels = labels(&found);
        assert!(
            labels.contains(&"Int") && labels.contains(&"Root"),
            "{labels:?}"
        );
        assert!(!labels.contains(&"max"), "{labels:?}");
    }
    let generic = "struct Root { n: Int = 1 }\nstruct B<T> {\n  v: $\n}\n";
    assert!(labels(&offered(generic)).contains(&"T"));
    let function = "struct Root { n: Int = 1 }\nfn f<U>(x: $) -> Int = 1\n";
    assert!(labels(&offered(function)).contains(&"U"));
    let outside = "struct B<T> { v: Int = 1 }\nstruct Root {\n  w: $\n}\n";
    assert!(!labels(&offered(outside)).contains(&"T"));
}

#[test]
fn the_expected_variants_come_first_wherever_a_sum_is_expected() {
    let base = "type Level = debug | info\nstruct Root { n: Int = 1 }\n";
    for line in [
        "let q: Level = $\n",
        "fn lv(l: Level) -> Int = 1\nlet c = lv($)\n",
        "type K = k(a: Level = $)\n",
        "fn f(l: Level = $) -> Int = 1\n",
    ] {
        let found = offered(&format!("{base}{line}"));
        assert_eq!(labels(&found)[..2], ["debug", "info"], "in `{line}`");
    }
}

#[test]
fn a_match_arm_offers_the_variants_of_the_scrutinee() {
    let base = "type Level = debug | info\nstruct Root { n: Int = 1 }\n";
    for line in [
        "fn f(l: Level) -> Int = match l {\n  $\n}\n",
        "fn f(l: Level) -> Int = match l {\n  debug => 1\n  $\n}\n",
    ] {
        let found = offered(&format!("{base}{line}"));
        assert_eq!(labels(&found), ["debug", "info"], "in `{line}`");
    }
}

#[test]
fn a_keyword_being_typed_is_a_prefix_and_names_are_not_completed() {
    let member = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.in$ }\n";
    let labels = labels(&offered(member)).join(" ");
    assert!(
        labels.contains("add") && !labels.contains("max"),
        "{labels}"
    );
    let base = "struct Server { host: Str = \"\" }\n\
                struct Root {\n  servers: Map<Str, Server> = {} block server\n}\n";
    for line in ["struct $", "type $", "fn $", "let $", "server $"] {
        let found = offered(&format!("{base}{line}\n"));
        assert!(
            found.is_empty(),
            "after `{line}`: {:?}",
            self::labels(&found)
        );
    }
}

#[test]
fn a_part_file_offers_the_fields_of_the_struct_it_sets() {
    let found = offered_in(
        &[
            (
                "main.stav",
                "struct Root {\n  port: Int = 1\n}\ninclude \"./part.stav\"\n",
            ),
            ("part.stav", "$\n"),
        ],
        "",
    );
    assert_eq!(labels(&found), ["port"]);
}

#[test]
fn a_library_file_offers_its_own_names_and_no_fields() {
    let files = |util: &'static str| {
        offered_in(
            &[
                (
                    "main.stav",
                    "import \"./util.stav\" as util\nstruct Root { port: Int = util.x }\n",
                ),
                ("util.stav", util),
            ],
            "",
        )
    };
    assert!(labels(&files("let x = 1\nlet y = $\n")).contains(&"x"));
    assert!(files("let x = 1\n$\n").is_empty());
}

#[test]
fn a_std_module_offers_its_members() {
    let found = offered_in(
        &[
            (
                "main.stav",
                "import \"std/text\" as text\nstruct Root { s: Str = text.$ }\n",
            ),
            (
                "std/text",
                "let sep = \",\"\nfn pair(a: Str, b: Str) -> Str = a + sep + b\n",
            ),
        ],
        "",
    );
    let labels = labels(&found);
    assert!(
        labels.contains(&"sep") && labels.contains(&"pair"),
        "{labels:?}"
    );
}

#[test]
fn the_innermost_binding_of_a_name_is_offered_first() {
    let main = "struct Root { n: Int = 1 }\nlet x = \"s\"\n\
                fn f(x: Int) -> Int = let y = [for x in [true] -> x] in $\n";
    let found = offered(main);
    assert_eq!(labels(&found)[..2], ["y", "x"]);
    assert_eq!(find(&found, "x").detail, "x: Int");
    assert_eq!(labels(&found).iter().filter(|l| **l == "x").count(), 1);
}

#[test]
fn an_offset_past_the_end_offers_what_the_end_offers() {
    let main = "struct Root { n: Int = 1 }\n";
    let analyzed = analyzed(main);
    let file = analyzed.files().next().expect("one file").0;
    let end = analyzed.complete(file, main.len());
    assert_eq!(analyzed.complete(file, main.len() + 1), end);
    assert_eq!(analyzed.complete(file, usize::MAX), end);
}

#[test]
fn a_list_element_offers_the_variants_of_its_type() {
    let found =
        offered("type Arch = x86 | arm\nstruct Root { a: List<Arch> = [] }\na = [x86, $]\n");
    assert_eq!(find(&found, "arm").kind, CompletionKind::Variant);
    let found =
        offered("type Arch = x86 | arm\nstruct Root { n: Int = 1 }\nlet l: List<Arch> = [$]\n");
    assert_eq!(find(&found, "x86").kind, CompletionKind::Variant);
}

#[test]
fn a_set_element_and_a_nested_list_offer_variants() {
    let found = offered("type Arch = x86 | arm\nstruct Root { s: Option<Set<Arch>> }\ns = [$]\n");
    assert_eq!(find(&found, "arm").kind, CompletionKind::Variant);
    let found = offered(
        "type Arch = x86 | arm\nstruct Root { n: List<List<Arch>> = [] }\nn = [[x86], [$]]\n",
    );
    assert_eq!(find(&found, "x86").kind, CompletionKind::Variant);
}

/// Returns what completion offers at the first `$` of `main`, with a host
/// whose symbol type `Cat` offers `values`.
fn offered_symbols(main: &str, words: bool, values: &[&str]) -> Vec<Completion> {
    let offset = main
        .find('$')
        .expect("the text marks the position with `$`");
    let text = main.replacen('$', "", 1);
    let loader = MemoryLoader::new().with_file("app/main.stav", &text);
    let mut host = Host::new(loader);
    host.symbols.push(SymbolType {
        name: "Cat".to_owned(),
        words,
        strings: true,
        constructor: "cat".to_owned(),
        parse: |text| Ok(text.to_owned()),
        values: values.iter().map(|v| (*v).to_owned()).collect(),
        complete: false,
        values_from: None,
    });
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let analyzed = analyze(&host, &root);
    let file = analyzed.files().next().expect("the entry file").0;
    analyzed.complete(file, offset)
}

#[test]
fn a_symbol_offers_its_values_as_words_where_it_can() {
    let found = offered_symbols(
        "struct Root { c: Set<Cat> = [] }\nc = [$]\n",
        true,
        &["Utility", "2DGraphics", "pkg@1.2", "a\"b"],
    );
    let utility = find(&found, "Utility");
    assert_eq!(utility.kind, CompletionKind::Value);
    assert_eq!(utility.detail, "Cat");
    assert_eq!(find(&found, "\"2DGraphics\"").kind, CompletionKind::Value);
    assert_eq!(find(&found, "pkg@1.2").kind, CompletionKind::Value);
    assert_eq!(find(&found, "\"a\\\"b\"").kind, CompletionKind::Value);
}

#[test]
fn a_symbol_without_words_offers_string_literals() {
    let found = offered_symbols(
        "struct Root { c: Option<Cat> }\nc = $\n",
        false,
        &["Utility"],
    );
    assert_eq!(find(&found, "\"Utility\"").kind, CompletionKind::Value);
    assert!(!labels(&found).contains(&"Utility"));
}
