//! Host interfaces: writing one from a host, reading it back, and checking
//! files against it.

use std::path::Path;

use stav::{
    Capability, Diagnostics, Host, HostBuilder, HostError, HostFn, HostValue, ImplicitRefs,
    ImportRoot, MemoryLoader, RelPath, RootSpec, Source, StavTy, StavType, SymbolType, Value,
    ValueSource, analyze, check,
};

#[test]
fn host_directives_preserve_the_reference_and_line_span() {
    use stav::{HostRef, Span, host_directive};

    for (text, reference) in [
        ("#! host app", HostRef::Name("app")),
        ("# café\n\n#! host app\n", HostRef::Name("app")),
        ("  \t#! host app\n", HostRef::Name("app")),
        ("#! host app/plugin", HostRef::Name("app/plugin")),
        ("#! host ./i.stav", HostRef::Path("./i.stav")),
        ("#! host ../old/./i.stav", HostRef::Path("../old/./i.stav")),
        (
            "#! host https://example.org/i.stav",
            HostRef::Url("https://example.org/i.stav"),
        ),
    ] {
        let directive = host_directive(text)
            .expect("valid directive")
            .expect("a directive is present");
        assert_eq!(directive.reference, reference);
        assert_eq!(
            directive.span,
            Span {
                start: text.find("#!").expect("a directive is present"),
                end: text.trim_end().len()
            }
        );
    }
}

#[test]
fn host_directives_preserve_url_and_path_spellings() {
    use stav::{HostRef, host_directive};

    for written in [
        "https://[2001:db8::1]:65535/i%20v2?x=@y#part",
        "https://:443/i.stav",
        "https://Example.org.:00443/?schema=v2",
        "../old/./schemas with spaces/../café",
    ] {
        let source = format!("#! host {written}\n");
        let directive = host_directive(&source).unwrap().unwrap();
        let expected = if written.starts_with("https://") {
            HostRef::Url(written)
        } else {
            HostRef::Path(written)
        };
        assert_eq!(directive.reference, expected);
        assert_eq!(&source[directive.reference_span.range()], written);
    }
}

#[test]
fn malformed_host_references_report_the_reference_span() {
    for reference in [
        "http://example.org/",
        "https://",
        "https://example.org/a b",
        "https://example.org/#a\tb",
        "https://example.org/a\u{00a0}b",
        "https://example.org/a\0b",
        "./schema\0v2.stav",
        "./",
        "../",
        "./schemas/",
        "./schemas/.",
        "./schemas/..",
    ] {
        let source = format!("# café\n#! host  {reference}  \n");
        let error = stav::host_directive(&source).expect_err("malformed reference");
        assert_eq!(error.code, "E0729");
        assert_eq!(&source[error.span.range()], reference);
    }
}

#[test]
fn ordinary_comments_and_string_contents_do_not_select_a_host() {
    for text in [
        "let x = 1",
        "#! hostile x",
        "x = \"\"\"\n#! host app\n\"\"\"",
    ] {
        assert_eq!(stav::host_directive(text), Ok(None));
    }
}

#[test]
fn host_directive_errors_point_to_the_offending_text() {
    for (text, offending) in [
        ("let x = 1\n#! host app", "#! host app"),
        ("let x = 1\n  #! host app", "#! host app"),
        ("#! host app\n#! host other", "#! host other"),
        ("\t#! host app\n\t#! host other", "#! host other"),
        ("#! host /abs.stav", "/abs.stav"),
        ("#! host", ""),
    ] {
        let error = stav::host_directive(text).expect_err("invalid directive");
        assert_eq!(error.code, "E0729");
        assert_eq!(&text[error.span.range()], offending);
    }
}

#[derive(Debug)]
struct Buffer;

#[derive(Debug, Clone, PartialEq)]
struct Event {
    name: String,
}

impl StavType for Event {
    fn ty() -> StavTy {
        StavTy::nominal::<Event>("Event")
    }

    fn declaration() -> Option<String> {
        Some("struct Event {\n  name: Str\n}\n".to_owned())
    }

    fn from_stav(_: HostValue) -> Result<Self, String> {
        Err("not used".to_owned())
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(HostValue::Data(Value::Struct {
            name: "Event".to_owned(),
            fields: vec![("name".to_owned(), Value::Str(self.name))],
        }))
    }
}

fn accept(text: &str) -> Result<String, String> {
    Ok(text.to_owned())
}

/// A host like an editor's: a prelude, a module that declares a type, and a
/// module whose functions and opaque type use it.
fn editor() -> Host {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("editor/events").ty::<Event>();
    builder
        .module("editor/ui")
        .source("let tab: Int = 4\n")
        .function(
            "width",
            HostFn::new(|s: String| Ok(s.len() as i64)).doc("The width of a text in columns."),
        )
        .function(
            "last",
            HostFn::new(|| {
                Ok(Event {
                    name: "open".to_owned(),
                })
            }),
        )
        .opaque::<Buffer>("Buffer")
        .opaque_doc("A buffer that the editor has open.")
        .method(
            "line",
            HostFn::new(|_: Capability<Buffer>, _: i64| Ok(Some(String::new())))
                .doc("The line at an index."),
        )
        .function("current", HostFn::new(|| Ok(Capability::new(Buffer))));
    let mut host = builder.build().expect("the host is valid");
    host.prelude.push(Source::new(
        "prelude.stav",
        "## The settings of the editor.\nstruct Config {\n  ## Columns per tab.\n  tab_width: Int = 4\n  key: Key = default\n}\n",
    ));
    host.symbols.push(SymbolType {
        name: "Key".to_owned(),
        words: true,
        strings: false,
        constructor: "key".to_owned(),
        parse: accept,
        values: Vec::new(),
        complete: false,
        values_from: None,
    });
    host
}

fn config_root() -> RootSpec {
    RootSpec::new("Config", Vec::new(), Vec::new())
}

fn interface() -> String {
    editor()
        .interface(&config_root())
        .expect("the interface is written")
}

/// Checks `source` as the entry `etc/editor.stav` against the interface
/// `text`.
fn check_against(text: &str, source: &str) -> Result<stav::Checked, Diagnostics> {
    let loader = MemoryLoader::new().with_file("etc/editor.stav", source);
    let (host, mut root) =
        Host::from_interface("editor.stav", text, loader).expect("the interface is valid");
    root.entries.push("etc/editor.stav".into());
    root.import_roots.push(ImportRoot::new("etc"));
    check(&host, &root)
}

fn codes(errors: &Diagnostics) -> Vec<&'static str> {
    errors.iter().map(|item| item.diagnostic.code).collect()
}

fn interface_errors(text: &str) -> Diagnostics {
    Host::from_interface("editor.stav", text, MemoryLoader::new())
        .expect_err("the interface is refused")
}

#[test]
fn an_interface_holds_the_header_prelude_and_signatures() {
    let text = interface();
    let version = env!("CARGO_PKG_VERSION");
    assert!(
        text.starts_with(&format!(
            "#! interface 1 stav {version}\n#! root Config\n#! profile config\n#! symbol Key key words\n"
        )),
        "{text}"
    );
    assert!(
        text.contains("## The settings of the editor.\nstruct Config {"),
        "{text}"
    );
    assert!(
        text.contains("#! module editor/events\nstruct Event {"),
        "{text}"
    );
    assert!(
        text.contains(
            "#! module editor/ui\nimport \"editor/events\" as events\n\nlet tab: Int = 4\n\n\
             ## The width of a text in columns.\nfn width(Str) -> Int\n\
             fn last() -> events.Event\nfn current() -> Buffer\n\
             ## A buffer that the editor has open.\nopaque Buffer\n\
             ## The line at an index.\nfn Buffer.line(Int) -> Option<Str>\n"
        ),
        "{text}"
    );
}

#[test]
fn writing_an_interface_twice_gives_the_same_bytes() {
    assert_eq!(interface(), interface());
}

#[test]
fn a_file_checks_against_an_interface_as_against_the_host() {
    let text = interface();
    let source = "import \"editor/ui\" as ui\n\
                  import \"editor/events\" as events\n\
                  tab_width = ui.width(\"ab\") + ui.tab\n\
                  key = ctrl-s\n\
                  let first: Option<Str> = ui.current().line(0)\n\
                  let event: Str = ui.last().name\n";
    let checked = check_against(&text, source);
    assert!(checked.is_ok(), "{}", checked.err().unwrap());
}

fn bytes_root(source: &str) -> (MemoryLoader, RootSpec) {
    let loader = MemoryLoader::new().with_file("etc/lib.stav", source);
    let root = RootSpec::library(vec!["etc/lib.stav".into()], vec![ImportRoot::new("etc")]);
    (loader, root)
}

#[test]
fn shadowed_byte_signatures_use_an_existing_alias() {
    let source = r#"import "app/io" as io
let data = io.current().copy([b"abc"])
let length = len(data ?? b"")
let number: io.Bytes = io.number
"#;
    for (prelude, module, spelling) in [
        (
            "type Packet = Bytes",
            "type Bytes = Int\nlet number = 7",
            "Packet",
        ),
        (
            "type Packet<T> = Bytes",
            "type Bytes = Int\nlet number = 7",
            "Packet<Data>",
        ),
        (
            "",
            "import \"app/types\" as t\ntype Bytes = Int\nlet number = t.n",
            "t.Raw",
        ),
        (
            "",
            "import \"app/types\" as t\ntype Bytes = t.Raw\nlet number = b\"ok\"",
            "Bytes",
        ),
    ] {
        let (loader, root) = bytes_root(source);
        let mut builder = HostBuilder::new(loader);
        builder.prelude.push(Source::new("types.stav", prelude));
        builder
            .module("app/types")
            .source("type Raw = Bytes\nlet n = 1");
        builder
            .module("app/io")
            .source(module)
            .function("current", HostFn::new(|| Ok(Capability::new(Buffer))))
            .opaque::<Buffer>("Buffer")
            .method(
                "copy",
                HostFn::new(|_: Capability<Buffer>, v: Vec<Box<[u8]>>| Ok(v.into_iter().next())),
            );
        let host = builder.build().unwrap();
        check(&host, &root).unwrap();
        let text = host.interface(&root).unwrap();
        assert!(
            text.contains(&format!(
                "fn Buffer.copy(List<{spelling}>) -> Option<{spelling}>"
            )),
            "{text}"
        );
        check_library(&text, source).unwrap();

        let wrong = source.replace("[b\"abc\"]", "[7]");
        let (loader, _) = bytes_root(&wrong);
        let mut host = host;
        host.loader = Box::new(loader);
        let live = check(&host, &root).unwrap_err();
        let exported = check_library(&text, &wrong).unwrap_err();
        assert!(codes(&live).contains(&"E0401"), "{live}");
        assert_eq!(codes(&live), codes(&exported));
    }
}

#[test]
fn a_small_size_limit_keeps_the_spelling_of_shadowed_bytes() {
    let (loader, root) = bytes_root("import \"app/io\" as io\n");
    let mut builder = HostBuilder::new(loader);
    builder.max_source_len = 120;
    builder
        .prelude
        .push(Source::new("types.stav", "type Packet = Bytes"));
    builder
        .module("app/io")
        .source("type Bytes = Int")
        .function("bytes", HostFn::new(|| Ok(Box::<[u8]>::default())));
    for index in 0..8 {
        builder
            .module(format!("app/extra{index}"))
            .source("let n = 1");
    }
    let host = builder.build().unwrap();
    check(&host, &root).unwrap();
    let text = host.interface(&root).unwrap();
    assert!(text.contains("fn bytes() -> Packet"), "{text}");
}

#[test]
fn unspellable_byte_arguments_and_results_stop_export() {
    for prelude in [true, false] {
        for result in [true, false] {
            let source = if result {
                "import \"app/io\" as io\nlet n = len(io.bytes() ?? b\"\")"
            } else {
                "import \"app/io\" as io\nlet n = io.bytes([b\"\"])"
            };
            let (loader, root) = bytes_root(source);
            let mut builder = HostBuilder::new(loader);
            if prelude {
                builder
                    .prelude
                    .push(Source::new("types.stav", "type Bytes = Int"));
            } else {
                builder.module("app/io").source("type Bytes = Int");
            }
            if result {
                builder
                    .module("app/io")
                    .function("bytes", HostFn::new(|| Ok(Some(Box::<[u8]>::default()))));
            } else {
                builder
                    .module("app/io")
                    .function("bytes", HostFn::new(|_: Vec<Box<[u8]>>| Ok(1_i64)));
            }
            let host = builder.build().unwrap();
            check(&host, &root).unwrap();
            assert_eq!(
                host.interface(&root).unwrap_err().to_string(),
                "cannot export `app/io::bytes`: `Bytes` is shadowed and no visible alias preserves the built-in type for callers"
            );
        }
    }
}

#[test]
fn an_unused_import_cannot_supply_the_only_spelling_of_bytes() {
    let source = "import \"app/io\" as io\nlet n = len(io.read())";
    let (loader, root) = bytes_root(source);
    let mut builder = HostBuilder::new(loader);
    builder.module("app/types").source("type Raw = Bytes");
    builder
        .module("app/io")
        .source("import \"app/types\" as types\ntype Bytes = Int")
        .function("read", HostFn::new(|| Ok(Box::<[u8]>::default())));
    let host = builder.build().unwrap();
    check(&host, &root).unwrap();
    let error = host.interface(&root).unwrap_err();
    assert!(error.to_string().contains("app/io::read"), "{error}");
}

#[test]
fn an_opaque_bytes_name_and_builtin_bytes_keep_their_separate_scopes() {
    let source = r#"import "app/handles" as handles
import "app/io" as io
let handle: handles.Bytes = handles.open()
let n = len(io.echo(handles.read(handle)))
"#;
    let (loader, root) = bytes_root(source);
    let mut builder = HostBuilder::new(loader);
    builder
        .prelude
        .push(Source::new("types.stav", "type Payload = Bytes"));
    builder
        .module("app/handles")
        .opaque::<Buffer>("Bytes")
        .function("open", HostFn::new(|| Ok(Capability::new(Buffer))))
        .function(
            "read",
            HostFn::new(|_: Capability<Buffer>| Ok(Box::<[u8]>::default())),
        );
    builder
        .module("app/io")
        .function("echo", HostFn::new(|data: Box<[u8]>| Ok(data)));
    let host = builder.build().unwrap();
    check(&host, &root).unwrap();
    let text = host.interface(&root).unwrap();
    check_library(&text, source).unwrap();
    assert!(text.contains("fn open() -> Bytes"), "{text}");
    assert!(text.contains("fn read(Bytes) -> Payload"), "{text}");
    assert!(text.contains("fn echo(Bytes) -> Bytes"), "{text}");
}

#[test]
fn a_type_error_against_an_interface_is_reported() {
    let text = interface();
    let errors = check_against(
        &text,
        "import \"editor/ui\" as ui\ntab_width = ui.width(1)\n",
    )
    .expect_err("an `Int` is no `Str`");
    assert_eq!(codes(&errors), ["E0401"]);
}

#[test]
fn a_host_function_of_an_interface_fails_when_it_is_called() {
    let text = interface();
    let checked = check_against(
        &text,
        "import \"editor/ui\" as ui\ntab_width = ui.width(\"ab\")\n",
    )
    .expect("the file checks");
    let errors = checked
        .eval(&stav::Limits::default())
        .expect_err("the function has no body");
    assert_eq!(codes(&errors), ["E0618"]);
}

#[test]
fn hover_shows_the_doc_and_signature_of_a_host_function() {
    let text = interface();
    let source = "import \"editor/ui\" as ui\ntab_width = ui.width(\"ab\")\n";
    let loader = MemoryLoader::new().with_file("etc/editor.stav", source);
    let (host, mut root) = Host::from_interface("editor.stav", &text, loader).expect("valid");
    root.entries.push("etc/editor.stav".into());
    root.import_roots.push(ImportRoot::new("etc"));
    let analyzed = analyze(&host, &root);
    let (file, _) = analyzed
        .files()
        .find(|(_, name)| name.ends_with("editor.stav") && name.starts_with("etc"))
        .expect("the entry");
    let at = source.find("ui.width").expect("a call") + 3;
    let node = analyzed.syntax(file).unwrap().cover(at).unwrap();
    let found = analyzed.describe(node).expect("described");
    assert_eq!(found.detail, "fn width(Str) -> Int");
    assert_eq!(
        found.doc.as_deref(),
        Some("The width of a text in columns.")
    );
    let definition = found.definition.expect("declared in the interface");
    let start = text.find("fn width").expect("declared") + 3;
    assert_eq!(
        definition.span.start, start,
        "spans are offsets of the interface"
    );
}

#[test]
fn modules_whose_signatures_name_each_other_form_no_cycle() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n\n\
                #! module app/a\nimport \"app/b\" as b\nstruct A { n: Int = 1 }\nfn toB(A) -> b.B\n\n\
                #! module app/b\nimport \"app/a\" as a\nstruct B { n: Int = 1 }\nfn toA(B) -> a.A\n";
    let both = "import \"app/a\" as a\nimport \"app/b\" as b\nlet n: Int = a.toB(a.A {}).n\n";
    let checked = check_library(text, both);
    assert!(checked.is_ok(), "{}", checked.err().unwrap());
}

#[test]
fn a_function_that_names_a_type_of_a_module_not_imported_is_left_out() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n\n\
                #! module app/a\nimport \"app/b\" as b\nstruct A { n: Int = 1 }\nfn toB(A) -> b.B\nfn n() -> Int\n\n\
                #! module app/b\nstruct B { n: Int = 1 }\n";
    let only = "import \"app/a\" as a\nlet n: Int = a.n()\nlet m: Int = a.toB(a.A {}).n\n";
    let errors = check_library(text, only).expect_err("`toB` is left out");
    assert_eq!(codes(&errors), ["E0302"], "{errors}");
    assert!(errors.to_string().contains("toB"), "{errors}");
}

/// Checks `source` as the library entry `etc/lib.stav` against `text`.
fn check_library(text: &str, source: &str) -> Result<stav::Checked, Diagnostics> {
    let loader = MemoryLoader::new().with_file("etc/lib.stav", source);
    let (host, mut root) = Host::from_interface("app.stav", text, loader).expect("valid");
    root.entries.push("etc/lib.stav".into());
    root.import_roots.push(ImportRoot::new("etc"));
    check(&host, &root)
}

#[test]
fn an_import_used_outside_signatures_still_counts_for_cycles() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n\n\
                #! module app/a\nimport \"app/b\" as b\nlet n: Int = b.m\n\n\
                #! module app/b\nimport \"app/a\" as a\nlet m: Int = a.n\n";
    let errors = interface_errors(text);
    assert!(
        errors
            .iter()
            .any(|item| item.diagnostic.notes[0] == "the error is `E0703`"),
        "{errors}"
    );
}

#[test]
fn a_file_that_is_no_interface_is_refused() {
    let errors = interface_errors("struct Root {}\n");
    assert_eq!(codes(&errors), ["E0727"]);
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.message,
        "the file is not a host interface"
    );
}

#[test]
fn an_unknown_format_is_refused_and_a_newer_writer_is_named() {
    let errors = interface_errors("#! interface 2 stav 99.0.0\n");
    let item = errors.iter().next().unwrap();
    assert_eq!(item.diagnostic.code, "E0727");
    assert!(item.diagnostic.message.contains("format 2"));
    assert!(item.diagnostic.notes[0].starts_with("stav 99.0.0 wrote the interface"));
}

#[test]
fn a_misplaced_or_repeated_directive_is_refused() {
    for (text, message) in [
        (
            "#! interface 1 stav 0.1.0\nstruct A {}\n#! root A\n",
            "the `#! root` directive is only allowed in the header",
        ),
        (
            "#! interface 1 stav 0.1.0\n#! root A\n#! library\n",
            "the header sets the root twice",
        ),
        (
            "#! interface 1 stav 0.1.0\n#! colour blue\n",
            "the directive `#! colour blue` is invalid",
        ),
        (
            "#! interface 1 stav 0.1.0\n#! module a/b\n#! module a/b\n",
            "two sections are named `a/b`",
        ),
        (
            "#! interface 1 stav 0.1.0\n#! module pkg/x\n",
            "a `#! module` directive names an invalid path",
        ),
        (
            "#! interface 1 stav 0.1.0\n#! unique-attributes\n#! unique-attributes\n",
            "the header sets the unique-attributes twice",
        ),
        (
            "#! interface 1 stav 0.1.0\n#! values Key a b\n",
            "`#! values` names `Key`, which no earlier `#! symbol` declares",
        ),
    ] {
        let errors = interface_errors(text);
        assert_eq!(
            errors.iter().next().unwrap().diagnostic.message,
            message,
            "{text}"
        );
    }
}

#[test]
fn a_directive_inside_a_string_is_text() {
    let text = "#! interface 1 stav 0.1.0\n#! library\nlet s: Str = \"\"\"\n#! root X\n\"\"\"\n";
    assert!(Host::from_interface("i.stav", text, MemoryLoader::new()).is_ok());
}

/// A host with an implicit part, one whose text comes from data, and
/// implicit reference targets.
fn team() -> Host {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.prelude.push(Source::new(
        "prelude.stav",
        "struct User { id: Int = 0 }\nstruct Config { name: Str, owner: Option<Ref<User>>, users: Map<Str, User> = {} block user }\n",
    ));
    builder
        .implicit_parts
        .push(Source::new("team defaults", "name = default(\"n\")\n"));
    builder.push_data_part(Source::new("machine", "#! host x\nuser ada {}\n"));
    for target in ["User", "User", "no type"] {
        builder.implicit_refs.push(ImplicitRefs {
            target: target.to_owned(),
            labels: |_| vec!["bob".to_owned()],
        });
    }
    builder.build().expect("the host is valid")
}

/// Returns what stands after the first line of an interface, which names
/// the version of this crate.
fn below_version(text: &str) -> &str {
    text.split_once('\n').expect("the interface has a header").1
}

#[test]
fn implicit_parts_and_reference_targets_are_written_and_read() {
    let text = team().interface(&config_root()).unwrap();
    assert_eq!(
        below_version(&text),
        "#! root Config\n#! profile config\n#! implicit-refs User\n\n\
         struct User { id: Int = 0 }\n\
         struct Config { name: Str, owner: Option<Ref<User>>, users: Map<Str, User> = {} block user }\n\n\
         #! part team defaults\nname = default(\"n\")\n\n\
         #! part machine\n"
    );
    let (host, _) = Host::from_interface("i.stav", &text, MemoryLoader::new()).unwrap();
    let names: Vec<&str> = host
        .implicit_parts
        .iter()
        .map(|p| p.name.as_str())
        .collect();
    assert_eq!(names, ["team defaults", "machine"]);
    let targets: Vec<&str> = host
        .implicit_refs
        .iter()
        .map(|r| r.target.as_str())
        .collect();
    assert_eq!(targets, ["User"]);
}

#[test]
fn a_host_without_implicit_parts_and_targets_writes_neither_directive() {
    let text = interface();
    assert!(!text.contains("#! part"), "{text}");
    assert!(!text.contains("#! implicit-refs"), "{text}");
}

#[test]
fn a_part_with_a_name_that_no_line_can_hold_is_refused() {
    for (names, bad) in [
        (vec![""], ""),
        (vec![" a"], " a"),
        (vec!["a\nb"], "a\nb"),
        (vec!["a\rb"], "a\rb"),
        (vec!["a", "b", "a"], "a"),
    ] {
        let mut host = editor();
        for name in names {
            host.implicit_parts.push(Source::new(name, ""));
        }
        let name = bad.to_owned();
        assert_eq!(
            host.interface(&config_root()),
            Err(HostError::InvalidPartName { name })
        );
    }
}

#[test]
fn a_part_with_a_directive_is_refused_unless_its_text_is_data() {
    let part = Source::new("defaults", "tab_width = 2\n#! part x\n");
    let mut host = editor();
    host.implicit_parts.push(part.clone());
    assert_eq!(
        host.interface(&config_root()),
        Err(HostError::DirectiveInSource {
            source: "defaults".to_owned()
        })
    );
    let mut host = editor();
    host.push_data_part(part);
    assert!(host.interface(&config_root()).is_ok());
}

#[test]
fn a_misplaced_or_repeated_part_directive_is_refused() {
    let head = "#! interface 1 stav 0.6.0\n#! root Config\n";
    for (rest, message) in [
        ("#! part\n", "a `#! part` directive names no part"),
        (
            "#! part a b\n#! part c\n#! part a b\n",
            "two parts are named `a b`",
        ),
        (
            "#! part a\n#! module app/a\n",
            "a `#! module` section stands before every `#! part` section",
        ),
        (
            "#! part a\n#! implicit-refs Config\n",
            "the `#! implicit-refs` directive is only allowed in the header",
        ),
        (
            "#! implicit-refs Config\n#! implicit-refs Config\n",
            "the header names the implicit references of `Config` twice",
        ),
        (
            "#! implicit-refs config\n",
            "the directive `#! implicit-refs config` is invalid",
        ),
        (
            "#! implicit-refs A B\n",
            "the directive `#! implicit-refs A B` is invalid",
        ),
        (
            "#! implicit-refs A<Int\n",
            "the directive `#! implicit-refs A<Int` is invalid",
        ),
        ("#! part a\r\n", "carriage return is not allowed"),
        ("#! module app/a\r\n", "carriage return is not allowed"),
        (
            "#! implicit-refs Config\r\n",
            "carriage return is not allowed",
        ),
    ] {
        let text = format!("{head}{rest}");
        let errors = interface_errors(&text);
        assert_eq!(codes(&errors), ["E0727"], "{text}");
        let item = errors.iter().next().unwrap();
        assert_eq!(item.diagnostic.message, message, "{text}");
    }
}

#[test]
fn a_part_section_of_a_library_is_refused() {
    let text = "#! interface 1 stav 0.6.0\n#! library\n\n#! part a\nmissing = unresolved\n";
    let errors = interface_errors(text);
    let item = errors.iter().next().unwrap();
    assert_eq!(codes(&errors), ["E0727"]);
    assert_eq!(&text[item.diagnostic.span.range()], "#! part a");
    let library = RootSpec::library(Vec::new(), Vec::new());
    let text = team().interface(&library).unwrap();
    assert!(!text.contains("#! part"), "{text}");
}

#[test]
fn only_a_part_whose_text_is_data_has_a_bare_section() {
    for blank in ["", " \n\n", "#! edition 1\n"] {
        let mut host = editor();
        host.implicit_parts.push(Source::new("defaults", blank));
        host.push_data_part(Source::new("machine", blank));
        let text = host.interface(&config_root()).unwrap();
        assert!(
            text.ends_with("\n#! part defaults\n# This part is empty.\n\n#! part machine\n"),
            "{text}"
        );
    }
}

#[test]
fn the_name_of_a_part_may_hold_a_tab() {
    let mut host = editor();
    host.implicit_parts.push(Source::new("team\tdefaults", ""));
    let text = host.interface(&config_root()).unwrap();
    let (read, _) = Host::from_interface("i.stav", &text, MemoryLoader::new()).unwrap();
    assert_eq!(read.implicit_parts[0].name, "team\tdefaults");
}

#[test]
fn a_part_that_an_interface_cannot_hold_is_refused_with_the_cause() {
    let import = "import \"pkg/helpers\" as h\ntab_width = h.n\n";
    let mut host = editor();
    host.implicit_parts.push(Source::new("defaults", import));
    let error = host.interface(&config_root()).unwrap_err();
    assert!(
        matches!(&error, HostError::UnreadableInterface { section: Some(name), .. } if name == "defaults"),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains("`defaults`"), "{message}");
    assert!(message.contains("pkg/helpers"), "{message}");
    assert!(message.contains("`Host::push_data_part`"), "{message}");

    let mut host = editor();
    host.push_data_part(Source::new("defaults", import));
    assert!(host.interface(&config_root()).is_ok());

    let mut host = editor();
    host.implicit_parts
        .push(Source::new("defaults", "tab_width = \"x\"\n"));
    let message = host.interface(&config_root()).unwrap_err().to_string();
    assert!(!message.contains("push_data_part"), "{message}");
}

#[test]
fn an_interface_that_no_tool_could_read_is_not_written() {
    let mut host = editor();
    for index in 0..2_000 {
        let part = Source::new(format!("part {index}"), "# Nothing yet.\n");
        host.implicit_parts.push(part);
    }
    let message = host.interface(&config_root()).unwrap_err().to_string();
    assert!(
        message.contains("the interface is too large: 2003 sections"),
        "{message}"
    );
    let missing = RootSpec::new("Missing", Vec::new(), Vec::new());
    let error = editor().interface(&missing).unwrap_err();
    assert!(
        matches!(&error, HostError::UnreadableInterface { section: None, .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains("`Missing`"), "{error}");
}

#[test]
fn a_marked_name_that_no_part_has_is_refused() {
    let mut host = team();
    host.implicit_parts[1].name = "renamed".to_owned();
    assert_eq!(
        host.interface(&config_root()),
        Err(HostError::StaleDataPart {
            name: "machine".to_owned()
        })
    );
}

/// Declares generic structs whose instances references name.
const GENERIC: &str = "\
struct User<T> { id: Option<T> }
struct Pair<A, B> { a: Option<A>, b: Option<B> }
struct Config {
  users: Map<Str, User<Int>> = {} block user
  owner: Option<Ref<User<Int>>>
  pairs: Map<Str, Pair<Int, List<Str>>> = {} block pair
  chosen: Option<Ref<Pair<Int, List<Str>>>>
}
";

#[test]
fn an_instance_of_a_generic_struct_may_have_implicit_targets() {
    let mut host = Host::new(MemoryLoader::new());
    host.prelude.push(Source::new("prelude.stav", GENERIC));
    let targets = ["User<Int>", "Pair<Int, List<Str>>"];
    for target in targets {
        host.implicit_refs.push(ImplicitRefs {
            target: target.to_owned(),
            labels: |_| vec!["bob".to_owned()],
        });
    }
    let run = |text: &str| {
        let result = check_against(text, "owner = \"bob\"\nchosen = \"bob\"\n")
            .unwrap()
            .validate(&stav::Limits::default());
        result
            .err()
            .map(|errors| codes(&errors))
            .unwrap_or_default()
    };
    let text = host.interface(&config_root()).unwrap();
    let text = format!("#! interface 1 stav 0.6.0\n{}", below_version(&text));
    let (read, _) = Host::from_interface("i.stav", &text, MemoryLoader::new()).unwrap();
    let read: Vec<&str> = read.implicit_refs.iter().map(|r| &*r.target).collect();
    assert_eq!(read, targets);
    assert!(run(&text).is_empty());
    let bare = text.replace("#! implicit-refs", "# implicit-refs");
    assert_eq!(run(&bare), ["E0802", "E0802"]);
}

#[test]
fn an_implicit_target_with_a_lexer_error_is_refused() {
    let long = "A".repeat(256);
    let text = format!(
        "#! interface 1 stav 0.6.0\n#! root Config\n#! implicit-refs {long}\n\nstruct Config {{ n: Int = 0 }}\n"
    );
    let errors = interface_errors(&text);
    assert_eq!(codes(&errors), ["E0727"]);
    let span = errors.iter().next().unwrap().diagnostic.span;
    assert!(text[span.range()].starts_with("#! implicit-refs A"));
}

#[test]
fn an_error_in_a_part_section_is_reported_at_its_line_in_the_interface() {
    let head = "#! interface 1 stav 0.6.0\n#! root Config\nstruct Config { n: Int = 0 }\n\n";
    for (part, code, at) in [
        ("n = \"x\"", "E0401", "\"x\""),
        ("n = 1\nm = 2", "E0302", "m"),
        ("fn f() -> Int = 1", "E0214", "fn"),
        ("include \"./x.stav\"", "E0704", "\"./x.stav\""),
    ] {
        let text = format!("{head}#! part a\nn = default(1)\n\n#! part b\n{part}\n");
        let errors = interface_errors(&text);
        let item = errors.iter().next().unwrap();
        assert_eq!(item.diagnostic.code, "E0727");
        assert_eq!(item.diagnostic.notes[0], format!("the error is `{code}`"));
        assert_eq!(&text[item.diagnostic.span.range()], at);
    }
}

#[test]
fn an_error_in_a_section_is_reported_at_its_line_in_the_interface() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n\n#! module app/a\nlet n: Int = \"x\"\n";
    let errors = interface_errors(text);
    let item = errors.iter().next().unwrap();
    assert_eq!(item.diagnostic.code, "E0727");
    assert_eq!(item.diagnostic.notes[0], "the error is `E0401`");
    assert_eq!(
        &text[item.diagnostic.span.start..item.diagnostic.span.end],
        "\"x\""
    );
}

#[test]
fn a_host_function_with_parameter_names_is_refused_in_an_interface() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n\n#! module app/a\nfn f(s: Str) -> Int\n";
    let errors = interface_errors(text);
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.notes[0],
        "the error is `E0728`"
    );
}

#[test]
fn a_method_of_no_opaque_type_is_refused() {
    let text =
        "#! interface 1 stav 0.1.0\n#! library\n\n#! module app/a\nfn Buffer.line(Int) -> Str\n";
    let errors = interface_errors(text);
    assert!(
        errors
            .iter()
            .next()
            .unwrap()
            .diagnostic
            .message
            .contains("`Buffer` is not an opaque type"),
        "{errors}"
    );
}

#[test]
fn interface_forms_outside_an_interface_are_e0728() {
    for source in [
        "fn f(Int) -> Int\n",
        "fn f(Int) -> Int = 1\n",
        "fn Buffer.f(x: Int) -> Int = x\n",
        "opaque Buffer\n",
    ] {
        let loader = MemoryLoader::new().with_file("app/lib.stav", source);
        let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
        let errors = check(&Host::new(loader), &root).expect_err(source);
        assert!(codes(&errors).contains(&"E0728"), "{source}: {errors}");
    }
}

#[test]
fn opaque_followed_by_a_body_stays_a_block() {
    let parsed = stav::parse("opaque Buffer { size = 1 }\n");
    assert!(parsed.diagnostics.is_empty());
    let kinds: Vec<_> = parsed.tree.root().children().map(|n| n.kind()).collect();
    assert_eq!(kinds, [stav::NodeKind::Block]);
}

#[test]
fn a_symbol_of_an_interface_accepts_any_literal_of_its_kind() {
    let text = interface();
    assert!(check_against(&text, "key = anything-at-all\n").is_ok());
}

#[test]
fn packages_may_import_the_modules_an_interface_names() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n#! package-module app/a\n\n#! module app/a\nlet n: Int = 1\n";
    assert!(Host::from_interface("i.stav", text, MemoryLoader::new()).is_ok());
}

#[test]
fn a_source_with_a_directive_cannot_be_written_into_an_interface() {
    for text in ["#! module x/y\n", "struct A {\n  #! module x/y\n}\n"] {
        let mut host = editor();
        host.prelude.push(Source::new("extra.stav", text));
        let error = host
            .interface(&config_root())
            .expect_err("the comment reads as a directive");
        assert!(
            matches!(error, HostError::DirectiveInSource { source } if source == "extra.stav"),
            "{text:?}"
        );
    }
}

#[test]
fn a_library_root_and_script_profile_are_written_and_read() {
    let mut root = RootSpec::library(Vec::new(), Vec::new());
    root.profile = stav::Profile::Script;
    let text = editor().interface(&root).expect("written");
    assert!(text.contains("#! library\n#! profile script\n"), "{text}");
    let (_, read) = Host::from_interface("editor.stav", &text, MemoryLoader::new()).expect("valid");
    assert_eq!(read.root_struct, None);
    assert_eq!(read.profile, stav::Profile::Script);
}

/// A loader whose standard modules are part of what the host provides.
struct WithStd;

impl stav::Loader for WithStd {
    fn std_module(&self, name: &str) -> Option<std::borrow::Cow<'static, str>> {
        (name == "text").then_some(std::borrow::Cow::Borrowed(
            "## Repeats a text.\nfn twice(s: Str) -> Str = \"#{s}#{s}\"\n",
        ))
    }

    fn read(&self, _: &ImportRoot, _: &stav::RelPath) -> Result<String, stav::LoadError> {
        Err(stav::LoadError::NotFound)
    }

    fn std_names(&self) -> Vec<String> {
        vec!["text".to_owned()]
    }
}

#[test]
fn an_interface_keeps_two_preludes_an_opaque_field_and_a_std_module() {
    let mut host = Host::new(WithStd);
    host.prelude.push(Source::new(
        "a.stav",
        "struct Config {\n  name: Str = \"\"\n  plan: Plan = Plan {}\n}\n##",
    ));
    host.prelude.push(Source::new(
        "b.stav",
        "## A plan.\nstruct Plan { steps: Int = 1 }\n",
    ));
    let mut root = config_root();
    root.opaque.push(stav::FieldName::new("Config", "plan"));
    let text = host.interface(&root).expect("written");
    assert!(text.contains("#! opaque Config.plan\n"), "{text}");
    assert!(text.contains("\n\n## A plan.\nstruct Plan"), "{text}");
    assert!(
        text.contains("#! module std/text\n## Repeats a text."),
        "{text}"
    );
    let source = "import \"std/text\" as text\nname = text.twice(\"a\")\nplan = 5\n";
    let checked = check_against(&text, source);
    assert!(checked.is_ok(), "{}", checked.err().unwrap());
}

#[test]
fn a_std_module_the_loader_lists_but_lacks_is_refused() {
    struct Lying;
    impl stav::Loader for Lying {
        fn std_module(&self, _: &str) -> Option<std::borrow::Cow<'static, str>> {
            None
        }
        fn read(&self, _: &ImportRoot, _: &stav::RelPath) -> Result<String, stav::LoadError> {
            Err(stav::LoadError::NotFound)
        }
        fn std_names(&self) -> Vec<String> {
            vec!["gone".to_owned()]
        }
    }
    let error = Host::new(Lying)
        .interface(&config_root())
        .expect_err("no source");
    assert!(matches!(error, HostError::MissingStd { name } if name == "gone"));
}

#[test]
fn an_interface_whose_sections_would_take_too_much_memory_is_refused() {
    let mut text = String::from("#! interface 1 stav 0.1.0\n#! library\n");
    text.push_str(&"# padding\n".repeat(100_000));
    for index in 0..40 {
        text.push_str(&format!("#! module app/m{index}\n"));
    }
    let errors = interface_errors(&text);
    assert!(
        errors
            .iter()
            .next()
            .unwrap()
            .diagnostic
            .message
            .starts_with("the interface is too large"),
        "{errors}"
    );
}

#[test]
fn a_parameter_name_may_start_with_an_uppercase_letter() {
    let source = "struct Root { a: Int = 0 }\nfn f(X: Int) -> Int = X + 1\na = f(1)\n";
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = check(&Host::new(loader), &root).expect("the program checks");
    let value = checked
        .eval(&stav::Limits::default())
        .expect("it evaluates");
    assert_eq!(value.value().to_canonical_json().unwrap(), "{\"a\":2}");
}

#[test]
fn an_uppercase_alias_used_outside_signatures_counts_for_cycles() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n\n\
                #! module app/a\nimport \"app/b\" as Bm\nlet n: Int = Bm.m\n\n\
                #! module app/b\nimport \"app/a\" as Am\nlet m: Int = Am.n\n";
    let errors = interface_errors(text);
    assert!(
        errors
            .iter()
            .any(|item| item.diagnostic.notes[0] == "the error is `E0703`"),
        "{errors}"
    );
}

#[test]
fn a_missing_root_struct_or_opaque_field_is_refused() {
    let missing = "#! interface 1 stav 0.1.0\n#! root Missing\n\nstruct Config { a: Int = 1 }\n";
    let errors = interface_errors(missing);
    assert_eq!(codes(&errors), ["E0727"], "{errors}");
    assert!(errors.to_string().contains("Missing"), "{errors}");
    let field = "#! interface 1 stav 0.1.0\n#! root Config\n#! opaque Config.nope\n\n\
                 struct Config { a: Int = 1 }\n";
    let errors = interface_errors(field);
    assert_eq!(codes(&errors), ["E0727"], "{errors}");
    assert!(errors.to_string().contains("nope"), "{errors}");
}

#[test]
fn the_loader_serves_no_std_module_that_the_interface_lacks() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n";
    let loader = MemoryLoader::new()
        .with_std("extra", "let n: Int = 1\n")
        .with_file(
            "etc/lib.stav",
            "import \"std/extra\" as extra\nlet n: Int = extra.n\n",
        );
    let (host, mut root) = Host::from_interface("app.stav", text, loader).expect("valid");
    root.entries.push("etc/lib.stav".into());
    root.import_roots.push(ImportRoot::new("etc"));
    let errors = check(&host, &root).expect_err("no such std module");
    assert_eq!(codes(&errors), ["E0701"], "{errors}");
}

#[test]
fn a_host_function_may_not_share_a_name_with_a_declaration_of_its_section() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n\n\
                #! module app/a\nimport \"std/x\" as x\nfn f(n: Int) -> Int = n\nlet g: Int = 1\n\
                fn f(Int) -> Int\nfn g() -> Int\nfn x() -> Int\n\n#! module std/x\n";
    let errors = interface_errors(text);
    assert_eq!(codes(&errors), ["E0727", "E0727", "E0727"], "{errors}");
    assert!(
        errors
            .iter()
            .all(|item| item.diagnostic.notes[0] == "the error is `E0306`"),
        "{errors}"
    );
}

#[test]
fn an_opaque_type_inside_another_type_is_refused() {
    let text = "#! interface 1 stav 0.1.0\n#! library\n\n\
                #! module app/a\nopaque Buf\nfn all() -> List<Buf>\nfn Buf.peers(Buf) -> Option<Buf>\n";
    let errors = interface_errors(text);
    assert_eq!(codes(&errors), ["E0727", "E0727"], "{errors}");
    assert!(
        errors
            .iter()
            .all(|item| item.diagnostic.notes[0] == "the error is `E0728`"),
        "{errors}"
    );
}

#[test]
fn a_function_left_out_by_the_host_is_left_out_by_its_interface() {
    let source = "import \"editor/ui\" as ui\nlet event: Str = ui.last().name\n";
    let loader = MemoryLoader::new().with_file("etc/editor.stav", source);
    let mut host = editor();
    host.loader = Box::new(loader);
    let mut root = config_root();
    root.entries.push("etc/editor.stav".into());
    root.import_roots.push(ImportRoot::new("etc"));
    let by_host = check(&host, &root).expect_err("`last` names an unimported type");
    let by_interface = check_against(&interface(), source).expect_err("the same");
    assert_eq!(codes(&by_host), ["E0302"]);
    assert_eq!(by_interface.to_string(), by_host.to_string());
}

#[test]
fn the_values_of_a_symbol_are_written_and_read() {
    let mut host = editor();
    let values: Vec<String> = (0..10).map(|i| format!("v{i}")).collect();
    host.symbols[0].values = values.clone();
    let text = host
        .interface(&config_root())
        .expect("the interface is written");
    assert!(text.contains("#! values Key v0 v1 v2 v3 v4 v5 v6 v7\n#! values Key v8 v9\n"));
    let (read, _) = Host::from_interface("editor.stav", &text, MemoryLoader::new())
        .expect("the interface is valid");
    assert_eq!(read.symbols[0].values, values);
}

#[test]
fn a_symbol_value_with_whitespace_cannot_be_written() {
    let mut host = editor();
    host.symbols[0].values = vec!["two words".to_owned()];
    let error = host
        .interface(&config_root())
        .expect_err("the value has a space");
    assert!(matches!(
        error,
        HostError::InvalidSymbolValue { symbol, value } if symbol == "Key" && value == "two words"
    ));
}

#[test]
fn unique_attributes_are_written_read_and_enforced() {
    let plain = interface();
    assert!(!plain.contains("#! unique-attributes"));
    assert!(check_against(&plain, "tab_width = 2\ntab_width = 2\n").is_ok());
    let mut root = config_root();
    root.unique_attributes = true;
    let text = editor().interface(&root).expect("the interface is written");
    assert!(text.contains("#! profile config\n#! unique-attributes\n"));
    let (_, read) = Host::from_interface("editor.stav", &text, MemoryLoader::new())
        .expect("the interface is valid");
    assert!(read.unique_attributes);
    let errors = check_against(&text, "tab_width = 2\ntab_width = 2\n")
        .expect_err("the attribute is set twice");
    assert_eq!(codes(&errors), ["E0310"]);
}

#[test]
fn a_complete_symbol_type_is_written_read_and_enforced() {
    let mut host = editor();
    host.symbols[0].values = vec!["default".to_owned(), "tab".to_owned()];
    host.symbols[0].complete = true;
    let text = host
        .interface(&config_root())
        .expect("the interface is written");
    assert!(text.contains("#! symbol Key key words complete\n#! values Key default tab\n"));
    let (read, _) = Host::from_interface("editor.stav", &text, MemoryLoader::new())
        .expect("the interface is valid");
    assert!(read.symbols[0].complete);
    assert!(check_against(&text, "key = tab\n").is_ok());
    let errors = check_against(&text, "key = space\n").expect_err("`space` is not listed");
    assert_eq!(codes(&errors), ["E0450"]);
    assert!(check_against(&interface(), "key = space\n").is_ok());
}

/// An interface whose symbol type `Person` takes its values from `source`
/// and lists every value.
fn people_interface(source: &str) -> String {
    format!(
        "#! interface 1 stav 0.1.0\n#! root Config\n#! symbol Person person words strings complete\n#! values-from Person {source}\n\nstruct Config {{ owners: Set<Person> = [] }}\n"
    )
}

/// Reads `interface` as the file `repo/interface/host.stav` with the files
/// `files`, and checks `source` as the entry `repo/conf.stav`.
fn check_people(
    interface: &str,
    files: &[(&str, &str)],
    source: &str,
) -> Result<stav::Checked, Diagnostics> {
    let mut loader = MemoryLoader::new().with_file("repo/conf.stav", source);
    for (path, text) in files {
        loader = loader.with_file(*path, *text);
    }
    let place = RelPath::new("interface/host.stav").expect("the path is relative");
    let (host, mut root) = Host::from_interface_at(
        "host.stav",
        interface,
        loader,
        &ImportRoot::new("repo"),
        &place,
    )?;
    root.entries.push("repo/conf.stav".into());
    root.import_roots.push(ImportRoot::new("repo"));
    check(&host, &root)
}

/// Returns the values that reading `interface` gives `Person`, with the
/// files `files`.
fn people(interface: &str, files: &[(&str, &str)]) -> Result<Vec<String>, Diagnostics> {
    let mut loader = MemoryLoader::new();
    for (path, text) in files {
        loader = loader.with_file(*path, *text);
    }
    let place = RelPath::new("interface/host.stav").expect("the path is relative");
    let (host, _) = Host::from_interface_at(
        "host.stav",
        interface,
        loader,
        &ImportRoot::new("repo"),
        &place,
    )?;
    Ok(host.symbols[0].values.clone())
}

const PEOPLE: &str = "person ada { }\nperson \"grace\" { }\nlet n = \"x\"\nperson \"#{n}\" { }\nteam core { person linus { } }\nperson ada { }\n";

#[test]
fn a_values_source_is_written_instead_of_the_values() {
    let mut host = editor();
    host.symbols[0].values = vec!["tab".to_owned()];
    host.symbols[0].values_from = Some(ValueSource::Labels {
        file: "../people.stav".to_owned(),
        kind: "person".to_owned(),
    });
    let text = host
        .interface(&config_root())
        .expect("the interface is written");
    assert!(text.contains("#! values-from Key labels ../people.stav person\n"));
    assert!(!text.contains("#! values Key"));
    host.symbols[0].values_from = Some(ValueSource::Paths {
        pattern: "../packages/*/package.stav".to_owned(),
    });
    let text = host
        .interface(&config_root())
        .expect("the interface is written");
    assert!(text.contains("#! values-from Key paths ../packages/*/package.stav\n"));
    host.symbols[0].values_from = Some(ValueSource::Paths {
        pattern: "../packages/a*".to_owned(),
    });
    assert!(matches!(
        host.interface(&config_root()),
        Err(HostError::InvalidSymbolValue { .. })
    ));
}

#[test]
fn labels_are_the_values_of_a_symbol_type() {
    let interface = people_interface("labels ../people.stav person");
    let values =
        people(&interface, &[("repo/people.stav", PEOPLE)]).expect("the interface is read");
    assert_eq!(values, ["ada", "grace"]);
    let files = [("repo/people.stav", PEOPLE)];
    assert!(check_people(&interface, &files, "owners = [ada, \"grace\"]\n").is_ok());
    let errors = check_people(&interface, &files, "owners = [linus]\n").expect_err("not listed");
    assert_eq!(codes(&errors), ["E0450"]);
}

#[test]
fn reserved_documents_can_mark_paths_but_cannot_supply_labels() {
    for (name, reason) in [
        ("stav.pkg.stav", "cannot be loaded as program source"),
        ("stav.pkg", "was renamed to `stav.pkg.stav`"),
        ("stav.lock.stav", "package lock"),
        ("stav.lock", "stav fetch"),
    ] {
        let path = format!("repo/packages/one/{name}");
        let files = [(path.as_str(), "person ada {}\n")];
        for suffix in ["", "/unused/.."] {
            let source = format!("labels ../packages/one/{name}{suffix} person");
            let interface = people_interface(&source);
            let errors = people(&interface, &files).unwrap_err();
            assert_eq!(codes(&errors), ["E0727"]);
            let diagnostic = &errors.iter().next().unwrap().diagnostic;
            assert_eq!(
                &interface[diagnostic.span.range()],
                format!("#! values-from Person {source}")
            );
            assert!(diagnostic.message.contains(reason), "{diagnostic:?}");
        }
        let marker = people_interface(&format!("paths ../packages/*/{name}"));
        assert_eq!(people(&marker, &files).unwrap(), ["one"]);
    }
    let interface = people_interface("labels ../demo.config.stav person");
    assert_eq!(
        people(&interface, &[("repo/demo.config.stav", "person ada {}\n")]).unwrap(),
        ["ada"]
    );
}

#[test]
fn labels_follow_the_name_selected_by_the_loader() {
    struct CaseInsensitiveFile {
        stored: RelPath,
        files: MemoryLoader,
    }

    impl stav::Loader for CaseInsensitiveFile {
        fn std_module(&self, _: &str) -> Option<std::borrow::Cow<'static, str>> {
            None
        }

        fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, stav::LoadError> {
            if !rel.as_str().eq_ignore_ascii_case(self.stored.as_str()) {
                return Err(stav::LoadError::NotFound);
            }
            self.files.read_label_source(root, &self.stored)
        }

        fn read_label_source(
            &self,
            root: &ImportRoot,
            rel: &RelPath,
        ) -> Result<String, stav::LoadError> {
            self.read(root, rel)
        }
    }

    for (requested, stored, error) in [
        ("stav.pkg", "STAV.PKG", None),
        ("stav.pkg.stav", "STAV.PKG.stav", None),
        (
            "STAV.PKG",
            "stav.pkg",
            Some("was renamed to `stav.pkg.stav`"),
        ),
        ("STAV.PKG.stav", "stav.pkg.stav", Some("package manifest")),
        ("stav.lock", "STAV.LOCK", None),
        ("stav.lock.stav", "STAV.LOCK.stav", None),
        ("STAV.LOCK", "stav.lock", Some("stav fetch")),
        ("STAV.LOCK.stav", "stav.lock.stav", Some("package lock")),
    ] {
        let loader = CaseInsensitiveFile {
            stored: RelPath::new(stored).unwrap(),
            files: MemoryLoader::new().with_file(stored, "person ada {}\n"),
        };
        let result = Host::from_interface_at(
            "host.stav",
            &people_interface(&format!("labels ./{requested} person")),
            loader,
            &ImportRoot::new(""),
            &RelPath::new("host.stav").unwrap(),
        );
        if let Some(reason) = error {
            let diagnostics = result.unwrap_err();
            assert_eq!(codes(&diagnostics), ["E0727"]);
            let message = &diagnostics.iter().next().unwrap().diagnostic.message;
            assert!(message.contains(reason), "{message}");
        } else {
            assert_eq!(result.unwrap().0.symbols[0].values, ["ada"]);
        }
    }
}

#[test]
fn values_from_labels_are_offered_by_completion() {
    let interface = people_interface("labels ../people.stav person");
    let source = "owners = []\n";
    let loader = MemoryLoader::new()
        .with_file("repo/conf.stav", source)
        .with_file("repo/people.stav", PEOPLE);
    let place = RelPath::new("interface/host.stav").expect("the path is relative");
    let (host, mut root) = Host::from_interface_at(
        "host.stav",
        &interface,
        loader,
        &ImportRoot::new("repo"),
        &place,
    )
    .expect("the interface is read");
    root.entries.push("repo/conf.stav".into());
    root.import_roots.push(ImportRoot::new("repo"));
    let analyzed = analyze(&host, &root);
    let file = analyzed
        .files()
        .find(|(_, name)| *name == "repo/conf.stav")
        .expect("the entry")
        .0;
    let labels: Vec<String> = analyzed
        .complete(file, "owners = [".len())
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(labels.contains(&"ada".to_owned()) && labels.contains(&"grace".to_owned()));
}

#[test]
fn paths_are_the_values_of_a_symbol_type() {
    let interface = people_interface("paths ../packages/*/package.stav");
    let files = [
        ("repo/packages/zed/package.stav", ""),
        ("repo/packages/gh/package.stav", ""),
        ("repo/packages/half/1.0.pin.stav", ""),
        ("repo/packages/.hidden/package.stav", ""),
    ];
    assert_eq!(
        people(&interface, &files).expect("the interface is read"),
        ["gh", "zed"]
    );
    let names = people(&people_interface("paths ../packages/*"), &files).expect("read");
    assert_eq!(names, ["gh", "half", "zed"]);
    let at_root = people(&people_interface("paths ../*/gh/package.stav"), &files).expect("read");
    assert_eq!(at_root, ["packages"]);
}

#[test]
fn a_values_source_that_cannot_be_read_is_reported_at_its_directive() {
    let directive_line = |interface: &str, errors: &Diagnostics| {
        let start = interface.find("#! values-from").expect("the directive");
        let item = errors.iter().next().expect("an error");
        assert_eq!(item.diagnostic.code, "E0727");
        assert_eq!(item.diagnostic.span.start, start);
        item.diagnostic.message.clone()
    };
    let interface = people_interface("labels ../people.stav person");
    let errors = people(&interface, &[]).expect_err("the file is missing");
    assert!(directive_line(&interface, &errors).contains("cannot be read"));
    let errors = people(&interface, &[("repo/people.stav", "person {")]).expect_err("broken");
    assert!(directive_line(&interface, &errors).contains("does not parse"));
    let interface = people_interface("paths ../packages/*/package.stav");
    let errors = people(&interface, &[]).expect_err("the directory is missing");
    assert!(directive_line(&interface, &errors).contains("cannot be listed"));
    let interface = people_interface("labels ../../people.stav person");
    let errors = people(&interface, &[]).expect_err("the file leaves the root");
    assert!(directive_line(&interface, &errors).contains("leaves the import root"));
    let interface = people_interface("labels ../people.stav person");
    let errors = Host::from_interface("host.stav", &interface, MemoryLoader::new())
        .expect_err("the place of the interface is unknown");
    assert!(directive_line(&interface, &errors).contains("not read from a known place"));
}

#[test]
fn a_malformed_values_source_is_refused() {
    let head = "#! interface 1 stav 0.1.0\n#! root Config\n";
    let symbol = "#! symbol Person person words\n";
    for (directives, message) in [
        (
            "#! values-from Person labels a.stav\n",
            "`labels` takes a file and a block kind",
        ),
        (
            "#! values-from Person paths a*b/c\n",
            "`paths` takes one pattern with one `*` component",
        ),
        (
            "#! values-from Person paths **/c\n",
            "`paths` takes one pattern with one `*` component",
        ),
        (
            "#! values-from Person paths */*\n",
            "`paths` takes one pattern with one `*` component",
        ),
        (
            "#! values-from Person paths a/b\n",
            "`paths` takes one pattern with one `*` component",
        ),
        (
            "#! values-from Person files a\n",
            "`files` is no source of values",
        ),
        ("#! values-from Person\n", "`#! values-from` needs a source"),
        (
            "#! values Person a\n#! values-from Person paths */x\n",
            "the values of `Person` are given more than once",
        ),
        (
            "#! values-from Person paths */x\n#! values Person a\n",
            "the values of `Person` are given more than once",
        ),
    ] {
        let text = format!("{head}{symbol}{directives}\nstruct Config {{}}\n");
        let errors = interface_errors(&text);
        assert_eq!(
            errors.iter().next().unwrap().diagnostic.message,
            message,
            "{directives}"
        );
    }
    let early = format!("{head}#! values-from Person paths */x\n{symbol}\nstruct Config {{}}\n");
    assert_eq!(
        interface_errors(&early)
            .iter()
            .next()
            .unwrap()
            .diagnostic
            .message,
        "`#! values-from` names `Person`, which no earlier `#! symbol` declares"
    );
}

#[test]
fn reserved_origins_cannot_supply_interfaces() {
    let text = "#! interface 1 stav 0.1.0\n#! root Config\nstruct Config {}\n";
    let root = ImportRoot::new("repo");
    for name in ["stav.lock.stav", "stav.lock", "stav.pkg.stav", "stav.pkg"] {
        let reserved = RelPath::new(name).unwrap();
        for (label, errors) in [
            (
                name,
                Host::from_interface(name, text, MemoryLoader::new()).unwrap_err(),
            ),
            (
                "lock.stav",
                Host::from_interface_at("lock.stav", text, MemoryLoader::new(), &root, &reserved)
                    .unwrap_err(),
            ),
            (
                "lock.stav",
                Host::from_selected_interface(
                    "lock.stav",
                    text,
                    MemoryLoader::new(),
                    std::path::Path::new(name),
                    None,
                )
                .unwrap_err(),
            ),
        ] {
            assert_eq!(codes(&errors), ["E0727"]);
            let item = errors.iter().next().unwrap();
            assert_eq!(errors.file_name(item.file.unwrap()), Some(label));
            assert!(item.diagnostic.message.contains(name), "{errors}");
        }
    }
}

#[test]
fn ordinary_interface_origins_accept_reserved_display_names() {
    let text = "#! interface 1 stav 0.1.0\n#! root Config\nstruct Config {}\n";
    let root = ImportRoot::new("repo");
    let ordinary = RelPath::new("lock.stav").unwrap();
    for name in ["stav.lock.stav", "stav.lock", "stav.pkg.stav", "stav.pkg"] {
        let (host, _) =
            Host::from_interface_at(name, text, MemoryLoader::new(), &root, &ordinary).unwrap();
        assert_eq!(host.prelude[0].name, name);
        let (host, _) = Host::from_selected_interface(
            name,
            text,
            MemoryLoader::new(),
            std::path::Path::new("Lock.stav"),
            Some((&root, &ordinary)),
        )
        .unwrap();
        assert_eq!(host.prelude[0].name, name);
    }
}

#[test]
fn invalid_interface_text_reports_the_supplied_display_name() {
    let name = "stav.lock.stav";
    let errors = Host::from_interface_at(
        name,
        "struct Root {}\n",
        MemoryLoader::new(),
        &ImportRoot::new("repo"),
        &RelPath::new("lock.stav").unwrap(),
    )
    .unwrap_err();
    assert_eq!(codes(&errors), ["E0727"]);
    let item = errors.iter().next().unwrap();
    assert_eq!(errors.file_name(item.file.unwrap()), Some(name));
    assert_eq!(item.diagnostic.message, "the file is not a host interface");
}

#[test]
fn a_source_of_labels_follows_the_limit_of_the_host() {
    let interface = people_interface("labels ../people.stav person");
    let people = format!("person ada {{}}\n#{}\n", "x".repeat(5 << 20));
    let place = RelPath::new("interface/host.stav").unwrap();
    let read = |limit: usize| {
        let loader = MemoryLoader::new().with_file("repo/people.stav", people.as_str());
        Host::from_interface_within(
            "host.stav",
            &interface,
            loader,
            Path::new(place.as_str()),
            Some((&ImportRoot::new("repo"), &place)),
            limit,
        )
    };
    let (host, _) = read(people.len()).unwrap();
    assert_eq!(host.symbols[0].values, ["ada"]);
    assert_eq!(host.max_source_len, people.len());
    let errors = read(5 << 20).unwrap_err().to_string();
    let reason = "`../people.stav` cannot be read: it is larger than 5 MiB";
    assert!(errors.contains(reason), "{errors}");
}
