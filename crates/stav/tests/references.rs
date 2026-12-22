//! The declaration that each name of a checked file belongs to, for finding
//! every use of a name.

use stav::{
    Checked, FileId, Host, HostBuilder, HostFn, ImportRoot, MemoryLoader, RootSpec, SourceSpan,
    analyze,
};

/// Checks the files `app/<name>`, of which `main.stav` is the entry.
fn program(files: &[(&str, &str)]) -> Checked {
    let mut loader = MemoryLoader::new();
    for (name, text) in files {
        loader = loader.with_file(format!("app/{name}"), *text);
    }
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    analyze(&Host::new(loader), &root)
}

/// Checks the files and expects no errors.
fn valid(files: &[(&str, &str)]) -> Checked {
    let checked = program(files);
    if let Some(errors) = checked.errors() {
        panic!("{errors:?}");
    }
    checked
}

fn file(checked: &Checked, name: &str) -> FileId {
    checked
        .files()
        .find(|(_, path)| path.ends_with(name))
        .map(|(file, _)| file)
        .expect("the program has the file")
}

/// Returns the declarations that the name at the `nth` place of `text` in
/// the file `name` belongs to, counted from zero.
fn declarations(checked: &Checked, name: &str, text: &str, nth: usize) -> Vec<SourceSpan> {
    let file = file(checked, name);
    let source = checked.source(file).expect("the file has a source");
    let start = source
        .match_indices(text)
        .nth(nth)
        .expect("the text occurs")
        .0;
    checked
        .occurrences(file)
        .iter()
        .filter(|found| found.span.start == start)
        .map(|found| found.declaration)
        .collect()
}

/// Returns the references of the name at the `nth` place of `text` in the
/// file `name`, as `file:line:column name`, with the declaration.
fn references(checked: &Checked, name: &str, text: &str, nth: usize) -> Vec<String> {
    let declared = declarations(checked, name, text, nth);
    let mut found = Vec::new();
    for (file, path) in checked.files() {
        let source = checked.source(file).expect("the file has a source");
        for occurrence in checked.occurrences(file) {
            if declared.contains(&occurrence.declaration) {
                let before = &source[..occurrence.span.start];
                let line = before.matches('\n').count() + 1;
                let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
                let path = path.trim_start_matches("app/");
                let word = &source[occurrence.span.range()];
                found.push(format!("{path}:{line}:{column} {word}"));
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

const LIB: &str = "struct Source { url: Str }\ntype Level = debug | info\n\
                   fn show(s: Source, level: Level = info) -> Str = s.url\nlet base = 10\n";

#[test]
fn a_field_of_an_imported_module_is_found_in_both_files() {
    let main = "import \"./lib.stav\" as lib\n\
                struct Root { source: lib.Source, all: List<lib.Source> = [] }\n\
                source { url = \"a\" }\n\
                all = [lib.Source { url = \"b\" }, { url = self.source.url }]\n";
    let checked = valid(&[("main.stav", main), ("lib.stav", LIB)]);
    let expected = [
        "lib.stav:1:17 url",
        "lib.stav:3:52 url",
        "main.stav:3:10 url",
        "main.stav:4:21 url",
        "main.stav:4:36 url",
        "main.stav:4:54 url",
    ];
    assert_eq!(references(&checked, "lib.stav", "url", 0), expected);
    assert_eq!(references(&checked, "main.stav", "url", 3), expected);
}

#[test]
fn two_aliases_of_one_module_are_two_declarations() {
    let main = "import \"./lib.stav\" as a\nimport \"./lib.stav\" as b\n\
                struct Root { x: Int = a.base, y: Int = b.base, s: Option<a.Source>, l: b.Level = b.Level.debug }\n\
                fn first(l: a.Level) -> Bool = match l { a.Level.debug => true, info => false }\n";
    let checked = valid(&[("main.stav", main), ("lib.stav", LIB)]);
    assert_eq!(
        references(&checked, "main.stav", "a.base", 0),
        [
            "main.stav:1:24 a",
            "main.stav:3:24 a",
            "main.stav:3:59 a",
            "main.stav:4:13 a",
            "main.stav:4:42 a",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "b.base", 0),
        [
            "main.stav:2:24 b",
            "main.stav:3:41 b",
            "main.stav:3:73 b",
            "main.stav:3:83 b",
        ]
    );
    assert_eq!(
        references(&checked, "lib.stav", "base", 0),
        [
            "lib.stav:4:5 base",
            "main.stav:3:26 base",
            "main.stav:3:43 base",
        ]
    );
}

#[test]
fn a_part_file_names_the_fields_of_every_struct_it_is_included_under() {
    let main = "struct A { port: Int, only: Int = 0 }\nstruct B { port: Int }\n\
                struct Root { a: A, b: B }\n\
                a { include \"./shared.stav\" }\nb { include \"./shared.stav\" }\n";
    let shared = "let base = 1\nport = base\n";
    let checked = valid(&[("main.stav", main), ("shared.stav", shared)]);
    assert_eq!(declarations(&checked, "shared.stav", "port", 0).len(), 2);
    assert_eq!(
        references(&checked, "shared.stav", "port", 0),
        [
            "main.stav:1:12 port",
            "main.stav:2:12 port",
            "shared.stav:2:1 port",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "port", 1),
        ["main.stav:2:12 port", "shared.stav:2:1 port"]
    );
    assert_eq!(
        references(&checked, "shared.stav", "base", 0),
        ["shared.stav:1:5 base", "shared.stav:2:8 base"]
    );
}

#[test]
fn a_field_is_found_in_the_role_that_declares_it() {
    let main = "struct A { port: Int = 0 }\nstruct B { speed: Int = 0 }\n\
                struct Root { a: A, b: B }\n\
                a { include \"./shared.stav\" }\nb { include \"./shared.stav\" }\n";
    let checked = program(&[("main.stav", main), ("shared.stav", "speed = 1\n")]);
    assert!(checked.errors().is_some());
    assert_eq!(
        references(&checked, "main.stav", "speed", 0),
        ["main.stav:2:12 speed", "shared.stav:1:1 speed"]
    );
}

#[test]
fn a_short_literal_entry_names_the_field_and_the_binding() {
    let main = "struct Heading { level: Int }\nstruct Root { h: Heading = heading(1) }\n\
                fn heading(level: Int) -> Heading = Heading { level }\n";
    let checked = valid(&[("main.stav", main)]);
    assert_eq!(
        references(&checked, "main.stav", "level", 0),
        ["main.stav:1:18 level", "main.stav:3:47 level"]
    );
    assert_eq!(
        references(&checked, "main.stav", "level", 1),
        ["main.stav:3:12 level", "main.stav:3:47 level"]
    );
    assert_eq!(declarations(&checked, "main.stav", "level", 2).len(), 2);
}

#[test]
fn a_short_field_pattern_names_the_field_and_binds_a_name() {
    let main = "type Step = run(cmd: Str, dir: Str = \".\") | copy(cmd: Str) | stop\n\
                struct Root { s: Str = text(run(cmd = \"a\")) }\n\
                fn text(step: Step) -> Str = match step {\n\
                run(cmd, ..) | copy(cmd) => cmd,\n\
                Step.stop => \"stop\",\n}\n";
    let checked = valid(&[("main.stav", main)]);
    assert_eq!(
        references(&checked, "main.stav", "cmd", 0),
        [
            "main.stav:1:17 cmd",
            "main.stav:2:33 cmd",
            "main.stav:4:5 cmd",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "cmd", 5),
        [
            "main.stav:4:21 cmd",
            "main.stav:4:29 cmd",
            "main.stav:4:5 cmd",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "Step", 0),
        [
            "main.stav:1:6 Step",
            "main.stav:3:15 Step",
            "main.stav:5:1 Step",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "stop", 0),
        ["main.stav:1:62 stop", "main.stav:5:6 stop"]
    );
}

#[test]
fn a_function_is_found_in_calls_methods_values_and_predicates() {
    let main = "import \"./lib.stav\" as lib\n\
                fn even(n: Int) -> Bool = n % 2 == 0\n\
                fn twice(f: Fn(Int) -> Bool, n: Int) -> Bool = f(n) && f(n = n)\n\
                struct Root { a: Int where even = 2, b: Bool = 2.even(), c: Bool = twice(even, n = 4) }\n";
    let checked = program(&[("main.stav", main), ("lib.stav", LIB)]);
    assert_eq!(
        references(&checked, "main.stav", "even", 0),
        [
            "main.stav:2:4 even",
            "main.stav:4:28 even",
            "main.stav:4:50 even",
            "main.stav:4:74 even",
        ]
    );
    let n = references(&checked, "main.stav", "n: Int) -> Bool = f", 0);
    assert_eq!(
        n,
        [
            "main.stav:3:30 n",
            "main.stav:3:50 n",
            "main.stav:3:62 n",
            "main.stav:4:80 n",
        ]
    );
}

#[test]
fn attribute_paths_blocks_and_keys_name_fields_and_variants() {
    let main = "type Arch = x86 | arm\ntype Source = git(url: Str) | none_yet\n\
                struct Tool { opts: Opts = {}, args: Map<Arch, Str> = {} }\n\
                struct Opts { level: Int = 0 }\n\
                struct Root { tool: Tool = {}, tools: Map<Arch, Tool> = {} block entry, src: Source = none_yet }\n\
                tool.opts.level = 1\ntools.x86.opts.level = 2\n\
                entry arm { opts { level = 3 }, args = { x86 = \"a\", \"arm\" = \"b\" } }\n\
                src git { url = \"u\" }\n";
    let checked = valid(&[("main.stav", main)]);
    assert_eq!(
        references(&checked, "main.stav", "level", 0),
        [
            "main.stav:4:15 level",
            "main.stav:6:11 level",
            "main.stav:7:16 level",
            "main.stav:8:20 level",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "opts", 0),
        [
            "main.stav:3:15 opts",
            "main.stav:6:6 opts",
            "main.stav:7:11 opts",
            "main.stav:8:13 opts",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "tools", 0),
        [
            "main.stav:5:32 tools",
            "main.stav:5:66 entry",
            "main.stav:7:1 tools",
            "main.stav:8:1 entry",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "arm", 0),
        [
            "main.stav:1:19 arm",
            "main.stav:8:54 arm",
            "main.stav:8:7 arm",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "git", 0),
        ["main.stav:2:15 git", "main.stav:9:5 git"]
    );
    assert_eq!(
        references(&checked, "main.stav", "url", 0),
        ["main.stav:2:19 url", "main.stav:9:11 url"]
    );
}

#[test]
fn a_binding_that_hides_another_has_references_of_its_own() {
    let main = "let x = 1\nstruct Root { a: Int = x, b: List<Int> = [for x in [x] if x > 0 -> x], c: Int = let x = x in x }\n";
    let checked = program(&[("main.stav", main)]);
    assert_eq!(
        references(&checked, "main.stav", "x", 0),
        [
            "main.stav:1:5 x",
            "main.stav:2:24 x",
            "main.stav:2:53 x",
            "main.stav:2:89 x"
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "x", 2),
        ["main.stav:2:47 x", "main.stav:2:59 x", "main.stav:2:68 x",]
    );
}

#[test]
fn the_instances_of_a_generic_struct_share_its_fields() {
    let main = "struct Box<T> { value: T }\n\
                struct Root { a: Box<Int>, b: Box<Str> }\n\
                a.value = 1\nb { value = \"x\" }\n";
    let checked = valid(&[("main.stav", main)]);
    assert_eq!(
        references(&checked, "main.stav", "value", 0),
        [
            "main.stav:1:17 value",
            "main.stav:3:3 value",
            "main.stav:4:5 value",
        ]
    );
    assert_eq!(
        references(&checked, "main.stav", "Box", 0),
        [
            "main.stav:1:8 Box",
            "main.stav:2:18 Box",
            "main.stav:2:31 Box",
        ]
    );
}

#[test]
fn a_file_with_errors_keeps_the_names_that_resolve() {
    let main = "struct Root { port: Int = 1, name: Str = missing }\n\
                port = base +\nlet base = 2\nport.\n";
    let checked = program(&[("main.stav", main)]);
    assert!(checked.errors().is_some());
    let found = references(&checked, "main.stav", "port", 0);
    assert!(
        found.contains(&"main.stav:2:1 port".to_owned()),
        "{found:?}"
    );
    assert!(declarations(&checked, "main.stav", "missing", 0).is_empty());
}

#[test]
fn a_host_function_belongs_to_nothing_without_an_interface() {
    let mut builder = HostBuilder::new(MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"app/caps\" as caps\nstruct Root { a: Int = caps.one(1) }\n",
    ));
    builder
        .module("app/caps")
        .function("one", HostFn::new(|n: i64| Ok(n)));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = analyze(&host, &root);
    assert!(declarations(&checked, "main.stav", "one", 0).is_empty());
    assert_eq!(
        references(&checked, "main.stav", "caps.one", 0),
        ["main.stav:1:22 caps", "main.stav:2:24 caps"]
    );
}
