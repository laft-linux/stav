//! Renaming a declaration in every file of a program.

use std::collections::BTreeMap;

use stav::{
    Checked, Edit, FieldName, FileId, Host, HostModule, ImplicitRefs, ImportRoot, Limits,
    MemoryLoader, RenameError, RootSpec, Source, analyze,
};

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

fn spec() -> RootSpec {
    RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    )
}

fn file(checked: &Checked, name: &str) -> FileId {
    checked
        .files()
        .find(|(_, path)| path.ends_with(name))
        .map(|(file, _)| file)
        .expect("the program has the file")
}

/// Renames the name at the first `old` of `needle` in the file `at`.
fn edits(checked: &Checked, at: &str, needle: &str, name: &str) -> Result<Vec<Edit>, RenameError> {
    let file = file(checked, at);
    let source = checked.source(file).expect("the file has a source");
    let offset = source.find(needle).expect("the needle occurs");
    let declaration = checked.rename_target(file, offset)?;
    checked.rename(declaration, name)
}

/// Returns the files after a rename, which must be accepted, once it is
/// known that they give the value that they gave before.
fn renamed(files: &[(&str, &str)], at: &str, needle: &str, name: &str) -> Vec<(String, String)> {
    let checked = analyze(&host(files), &spec());
    if let Some(errors) = checked.errors() {
        panic!("{errors}");
    }
    let found =
        edits(&checked, at, needle, name).unwrap_or_else(|error| panic!("{needle}: {error}"));
    let mut texts: BTreeMap<String, String> = files
        .iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
        .collect();
    for edit in found.iter().rev() {
        let path = checked.path(edit.file).expect("the file has a path");
        let path = path.strip_prefix("app").expect("in the root");
        let text = texts.get_mut(&*path.to_string_lossy()).expect("a file");
        text.replace_range(edit.span.range(), &edit.text);
    }
    let after: Vec<(&str, &str)> = texts
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect();
    let json = |checked: &Checked| {
        let value = checked.eval(&Limits::default());
        value.map_or_else(
            |error| panic!("{error}"),
            |value| value.to_canonical_json().expect("JSON"),
        )
    };
    assert_eq!(
        json(&analyze(&host(&after), &spec())),
        json(&checked),
        "{after:?}"
    );
    files
        .iter()
        .map(|(name, _)| ((*name).to_owned(), texts[*name].clone()))
        .collect()
}

/// Returns the text of the entry after a rename of a program of one file.
fn renamed_main(main: &str, needle: &str, name: &str) -> String {
    renamed(&[("main.stav", main)], "main.stav", needle, name)
        .remove(0)
        .1
}

/// Returns why a rename is refused, with the text at the place that stands
/// in the way.
fn refused(checked: &Checked, at: &str, needle: &str, name: &str) -> String {
    let error = match edits(checked, at, needle, name) {
        Ok(edits) => panic!("`{needle}` is renamed to `{name}`: {edits:?}"),
        Err(error) => error,
    };
    let place = error.place.map_or(String::new(), |place| {
        let source = checked.source(place.file).expect("a source");
        let line = source[..place.span.start].matches('\n').count() + 1;
        format!(" ({line})")
    });
    format!("{}{place}", error.message)
}

fn refused_main(main: &str, needle: &str, name: &str) -> String {
    let checked = analyze(&host(&[("main.stav", main)]), &spec());
    refused(&checked, "main.stav", needle, name)
}

const CAPTURED: &str = "a name would belong to another declaration";

#[test]
fn a_rename_that_a_parameter_would_capture_is_refused() {
    let main = "let base = 1\nfn sum(n: Int) -> Int = base + n\nstruct Root { a: Int = sum(2) }\n";
    let reason = refused_main(main, "base", "n");
    assert!(reason.ends_with(&format!("{CAPTURED} (2)")), "{reason}");
    let reason = refused_main(main, "n: Int", "base");
    assert!(reason.ends_with(&format!("{CAPTURED} (2)")), "{reason}");
}

#[test]
fn a_declaration_is_renamed_in_every_file() {
    let lib = "type Level = debug | info\nstruct Source { url: Str, level: Level = info }\n\
               fn show(source: Source, tail: Str = \"\") -> Str = source.url ++ tail\nlet base = 10\n";
    let part = "import \"./lib.stav\" as lib\nport = lib.base\n";
    let main = "import \"./lib.stav\" as lib\nstruct A { port: Int }\nstruct B { port: Int }\n\
                struct Root { a: A, b: B, s: lib.Source, t: Str = \"\", l: lib.Level = lib.Level.info }\n\
                a { include \"./part.stav\" }\nb { include \"./part.stav\" }\n\
                s = lib.Source { url = \"#{lib.base}\" }\n\
                t = lib.show(source = self.s, tail = \"x\") ++ lib.show(self.s)\n";
    let files = [("lib.stav", lib), ("part.stav", part), ("main.stav", main)];
    let texts = |at: &str, needle: &str, name: &str| {
        let after = renamed(&files, at, needle, name);
        after
            .iter()
            .flat_map(|(file, text)| {
                let before = files
                    .iter()
                    .find(|(name, _)| name == file)
                    .expect("a file")
                    .1;
                let lines = text.lines().zip(before.lines());
                lines
                    .filter(|(new, old)| new != old)
                    .map(|(new, _)| new.to_owned())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        texts("main.stav", "base", "first"),
        [
            "let first = 10",
            "port = lib.first",
            "s = lib.Source { url = \"#{lib.first}\" }",
        ]
    );
    assert_eq!(
        texts("lib.stav", "Source", "Origin"),
        [
            "struct Origin { url: Str, level: Level = info }",
            "fn show(source: Origin, tail: Str = \"\") -> Str = source.url ++ tail",
            "struct Root { a: A, b: B, s: lib.Origin, t: Str = \"\", l: lib.Level = lib.Level.info }",
            "s = lib.Origin { url = \"#{lib.base}\" }",
        ]
    );
    assert_eq!(
        texts("main.stav", "Level", "Loudness"),
        [
            "type Loudness = debug | info",
            "struct Source { url: Str, level: Loudness = info }",
            "struct Root { a: A, b: B, s: lib.Source, t: Str = \"\", l: lib.Loudness = lib.Loudness.info }",
        ]
    );
    assert_eq!(
        texts("lib.stav", "source: Source", "from"),
        [
            "fn show(from: Source, tail: Str = \"\") -> Str = from.url ++ tail",
            "t = lib.show(from = self.s, tail = \"x\") ++ lib.show(self.s)",
        ]
    );
    assert_eq!(
        texts("part.stav", "lib\n", "source"),
        ["import \"./lib.stav\" as source", "port = source.base"],
        "the alias of the other file keeps its name"
    );
    assert!(texts("main.stav", "base", "base").is_empty());
}

#[test]
fn a_short_entry_or_pattern_keeps_the_field_and_is_written_out() {
    let main = "struct Heading { level: Int }\nstruct Root { h: Heading = heading(1) }\n\
                fn heading(level: Int) -> Heading = Heading { level }\n";
    let expected = "struct Heading { level: Int }\nstruct Root { h: Heading = heading(1) }\n\
                    fn heading(rank: Int) -> Heading = Heading { level = rank }\n";
    assert_eq!(renamed_main(main, "level: Int) ->", "rank"), expected);
    assert_eq!(renamed_main(main, "level }", "rank"), expected);

    let main = "type Step = run(cmd: Str, dir: Str = \".\") | copy(cmd: Str)\n\
                struct Root { s: Str = text(run(cmd = \"a\")), n: Int = 0 }\n\
                fn text(step: Step) -> Str = match step { run(cmd, ..) | copy(cmd) => cmd }\n\
                fn check(n: Int) -> Result<Int, Str> = ok(n)\n\
                n = match check(3) { ok(value) => value, err(error) => 0 }\n";
    let after = renamed_main(main, "cmd }", "line");
    assert!(
        after.contains("run(cmd = line, ..) | copy(cmd = line) => line"),
        "{after}"
    );
    let after = renamed_main(main, "value)", "n");
    assert!(after.contains("ok(value = n) => n, err(error)"), "{after}");
}

#[test]
fn a_binding_is_renamed_only_in_its_own_scope() {
    let main = "struct Root { a: List<Int>, m: Map<Str, Int>, n: Int }\nlet x = 1\n\
                a = [for x in [x, 2] -> x + 1]\nm = {for x in [\"k\"] -> x = 1}\n\
                n = let x = x + 1 in x * (fn(x: Int) = x)(3)\n";
    assert_eq!(
        renamed_main(main, "x = 1\na", "y"),
        "struct Root { a: List<Int>, m: Map<Str, Int>, n: Int }\nlet y = 1\n\
         a = [for x in [y, 2] -> x + 1]\nm = {for x in [\"k\"] -> x = 1}\n\
         n = let x = y + 1 in x * (fn(x: Int) = x)(3)\n"
    );
    let after = renamed_main(main, "x in [\"k\"]", "key");
    assert!(
        after.contains("m = {for key in [\"k\"] -> key = 1}"),
        "{after}"
    );
}

#[test]
fn names_that_are_taken_or_no_names_are_refused() {
    let main = "struct Other { n: Int = 0 }\nstruct Root { a: Int = f(1), b: Int = len([1]), o: Other = {} }\n\
                fn f(x: Int) -> Int = x + base\nlet base = 1\n";
    for name in ["", "_", "1a", "a b", "a-b", "é", "a\n", "a.b"] {
        assert!(refused_main(main, "base", name).ends_with("is not a name"));
    }
    assert_eq!(
        refused_main(main, "base", "match"),
        "`match` is a keyword (3)"
    );
    assert_eq!(
        refused_main(main, "Other", "other"),
        "the name of a type starts with an uppercase letter"
    );
    let reason = refused_main(main, "base", "f");
    assert!(reason.contains("the program has an error: "), "{reason}");
    let reason = refused_main(main, "f(x", "len");
    assert!(reason.contains("the program has an error: ") || reason.contains(CAPTURED));
    assert!(refused_main(main, "Other", "Int").contains("the program has an error: "));
    assert_eq!(
        renamed_main(main, "base", "count").matches("count").count(),
        2,
        "a built-in that the file does not use may be hidden"
    );
}

#[test]
fn names_that_reach_the_value_or_come_from_elsewhere_are_refused() {
    let main = "import \"std/lib\" as lib\nimport \"ns/lib\" as host\ntype Level = low | high(by: Int)\n\
                type Port = Int where 1..=9\nstruct Root { a: Int = lib.one, b: Int = host.two, c: Int = three, l: Level = low, p: Port = 1, n: Int = len([1]) }\n";
    let mut host = host(&[("main.stav", main), ("std/lib", "let one = 1\n")]);
    host.host_modules = vec![HostModule {
        path: "ns/lib".to_owned(),
        source: "let two = 2\n".to_owned(),
    }];
    host.prelude = vec![Source::new("prelude.stav", "let three = 3\n")];
    let checked = analyze(&host, &spec());
    let reason = |needle: &str, name: &str| refused(&checked, "main.stav", needle, name);
    assert_eq!(reason("one", "x"), "the module `std/lib` declares the name");
    assert_eq!(reason("two", "x"), "the host declares the name");
    assert_eq!(reason("three", "x"), "the host declares the name");
    let kept = "cannot be renamed, because its name is part of the value";
    assert_eq!(reason("a: Int", "x"), format!("a field {kept}"));
    assert_eq!(reason("by", "x"), format!("a field {kept}"));
    assert_eq!(reason("low", "x"), format!("a variant {kept}"));
    assert_eq!(reason("Port", "X"), "a type alias cannot be renamed");
    let nothing = "no declaration of this program has a name here";
    for needle in ["len", "Int", "struct", "1..=9"] {
        assert_eq!(reason(needle, "x"), nothing);
    }
    assert_eq!(reason("Root", "X"), "the root struct is found by its name");
    assert_eq!(
        reason("Level", "Root"),
        "the application looks up the type `Root` by its name"
    );
    assert_eq!(
        checked
            .rename_target(file(&checked, "main.stav"), usize::MAX)
            .map_err(|e| e.message),
        Err(nothing.to_owned())
    );
}

#[test]
fn a_type_that_the_host_looks_up_by_name_is_refused() {
    let main = "struct Group { n: Int = 0 }\nstruct Other { n: Int = 0 }\nstruct Root { g: Group = {}, o: Other = {} }\n";
    let mut host = host(&[("main.stav", main)]);
    host.implicit_refs = vec![ImplicitRefs {
        target: "Group".to_owned(),
        labels: |_| Vec::new(),
    }];
    let checked = analyze(&host, &spec());
    let known = "the application looks up the type `Group` by its name";
    assert_eq!(refused(&checked, "main.stav", "Group", "X"), known);
    assert_eq!(refused(&checked, "main.stav", "Other", "Group"), known);
    assert!(edits(&checked, "main.stav", "Other", "X").is_ok());
}

#[test]
fn a_name_that_data_may_hold_is_refused() {
    let main = "import \"./lib.stav\" as lib\nstruct Root { a: Str = \"\" }\n\
                fn mine(s: Str) -> Str = lib.up(s)\n\
                let f: Result<FnName<Fn(Str) -> Str>, Str> = parseJson(\"\\\"lib.up\\\"\")\n\
                a = match f { ok(value) => mine(\"x\"), err(error) => error }\n";
    let checked = analyze(
        &host(&[
            ("main.stav", main),
            (
                "lib.stav",
                "fn up(s: Str) -> Str = upper(s)\nfn other(s: Str) -> Str = s\n",
            ),
        ]),
        &spec(),
    );
    if let Some(errors) = checked.errors() {
        panic!("{errors}");
    }
    let named = "the program has an `FnName` type, and its data may name functions";
    assert_eq!(refused(&checked, "lib.stav", "up", "x"), named);
    assert_eq!(refused(&checked, "lib.stav", "other", "x"), named);
    assert_eq!(refused(&checked, "main.stav", "mine", "x"), named);
    assert_eq!(refused(&checked, "main.stav", "lib\n", "x"), named);
    assert!(edits(&checked, "main.stav", "s: Str", "x").is_ok());

    let main = "struct Doc { n: Int }\nstruct Root { a: Str = \"\" }\n\
                let d: Result<Doc, Str> = parseJson(\"1\")\n\
                a = match d { ok(value) => \"\", err(error) => error }\n";
    assert_eq!(
        refused_main(main, "Doc", "X"),
        "the program reads data here, whose errors name types (3)"
    );
    renamed_main(main, "d: Result", "x");

    let main = "struct Doc { n: Int }\nstruct Root { a: Str = \"\" }\n\
                let d: Result<Doc, Str> = fromData(1)\n\
                a = match d { ok(value) => \"\", err(error) => error }\n";
    assert_eq!(
        refused_main(main, "Doc", "X"),
        "the program reads data here, whose errors name types (3)"
    );
}

#[test]
fn a_program_with_errors_or_unchecked_code_is_refused() {
    let main = "let base = 1\nstruct Root { a: Int = base }\na = \"x\"\n";
    assert_eq!(
        refused_main(main, "base", "x"),
        "the program has errors (3)"
    );
    let main = "let base = 1\nstruct Root { a: Int = base }\na = \n";
    assert_eq!(
        refused_main(main, "base", "x"),
        "the program has errors (4)"
    );
    let main = "let base = 1\nstruct Root { a: Int, b: Int = 0 }\na = base\nb = self.a + base\n";
    let mut root = spec();
    root.opaque = vec![FieldName::new("Root", "a")];
    let checked = analyze(&host(&[("main.stav", main)]), &root);
    assert!(checked.errors().is_none());
    assert_eq!(
        refused(&checked, "main.stav", "base", "x"),
        "a part of the program is not checked (3)"
    );
}

#[test]
fn a_name_that_means_two_things_in_two_roles_is_refused() {
    let main = "type Level = low | high\nstruct A { v: Level = high }\nstruct B { v: Str = \"\" }\n\
                struct Root { a: A = {}, b: B = {} }\n\
                a { include \"./part.stav\" }\nb { include \"./part.stav\" }\n";
    let part = "let low = \"x\"\nv = low\n";
    let checked = analyze(&host(&[("main.stav", main), ("part.stav", part)]), &spec());
    if let Some(errors) = checked.errors() {
        panic!("{errors}");
    }
    let reason = refused(&checked, "part.stav", "low", "x");
    assert!(reason.starts_with("with the name `x`, "), "{reason}");
}
