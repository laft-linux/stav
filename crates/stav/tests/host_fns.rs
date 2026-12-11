//! A host registers functions with a builder, which validates the host once.

use std::collections::BTreeMap;

use stav::{
    CallCx, Capability, HostBuilder, HostError, HostFn, HostModule, HostValue, Limits,
    MemoryLoader, RootSpec, Source, StavTy, StavType, Value, check,
};

const EVENT: &str = "struct Event {\n  name: Str\n  weight: Int\n}\n";

#[test]
fn a_built_host_carries_the_module_source_and_its_declarations() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/text")
        .version("1.3.0")
        .source("let limit = 10\n")
        .ty::<Event>()
        .function("words", HostFn::new(|s: String| Ok(s.len() as i64)))
        .source("let separator = \",\"\n");
    builder
        .module("ns/empty")
        .function("one", HostFn::new(|| Ok(1)));
    let host = builder.build().unwrap();

    assert_eq!(host.host_modules.len(), 2);
    assert_eq!(host.host_modules[0].path, "ns/text");
    assert_eq!(
        host.host_modules[0].source,
        "let limit = 10\n\nstruct Event {\n  name: Str\n  weight: Int\n}\n\nlet separator = \",\"\n"
    );
    assert_eq!(
        host.host_modules[1],
        HostModule {
            path: "ns/empty".to_owned(),
            source: String::new()
        }
    );
}

#[test]
fn a_module_registered_twice_keeps_one_set() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/text").source("let limit = 10\n");
    builder.module("other/x").source("let y = 1\n");
    builder
        .module("ns/text")
        .ty::<Event>()
        .function("words", HostFn::new(|s: String| Ok(s.len() as i64)));
    let host = builder.build().unwrap();
    assert_eq!(host.host_modules.len(), 2);
    assert_eq!(host.host_modules[0].path, "ns/text");
    assert_eq!(host.host_modules[1].path, "other/x");
    assert_eq!(
        host.host_modules[0].source,
        "let limit = 10\n\nstruct Event {\n  name: Str\n  weight: Int\n}\n"
    );
}

#[test]
fn a_built_host_checks_a_program_that_imports_its_module() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/text\" as text\nstruct Root { a: Int = text.limit, e: text.Event = text.first }\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/text")
        .source("let limit = 10\nlet first = Event { name = \"a\", weight = 2 }")
        .ty::<Event>()
        .function("words", HostFn::new(|s: String| Ok(s.len() as i64)));
    builder.prelude.push(Source::new(
        "prelude/event.stav",
        "struct Event { name: Str, weight: Int }\n",
    ));
    let host = builder.build().unwrap();
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    let err = check(&host, &root).unwrap_err().to_string();
    assert!(
        err.contains("`Event` is already declared by the prelude"),
        "{err}"
    );

    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/text\" as text\nstruct Root { a: Int = text.limit, e: Str = text.first.name }\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/text")
        .source("let limit = 10\nlet first = Event { name = \"a\", weight = 2 }")
        .ty::<Event>()
        .function("words", HostFn::new(|s: String| Ok(s.len() as i64)));
    let host = builder.build().unwrap();
    let checked = check(&host, &root).unwrap();
    assert_eq!(
        checked.eval(&Limits::default()).unwrap().value().get("e"),
        Some(&Value::Str("a".to_owned()))
    );
}

#[test]
fn a_host_that_registers_nothing_builds_like_host_new() {
    let loader = MemoryLoader::new().with_file("app/main.stav", "let x = 1\n");
    let host = HostBuilder::new(loader.clone()).build().unwrap();
    let plain = stav::Host::new(loader);
    assert_eq!(format!("{host:?}"), format!("{plain:?}"));

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.prelude.push(Source::new("p.stav", ""));
    builder.symbols.push(stav::SymbolType {
        name: "Pkg".to_owned(),
        words: true,
        strings: false,
        constructor: "pkg".to_owned(),
        parse: |s: &str| Ok(s.to_owned()),
        values: Vec::new(),
        complete: false,
        values_from: None,
    });
    builder.host_modules.push(HostModule {
        path: "ns/plain".to_owned(),
        source: "let x = 1\n".to_owned(),
    });
    builder.module("ns/built").source("let y = 2\n");
    let host = builder.build().unwrap();
    assert_eq!(host.prelude.len(), 1);
    assert_eq!(host.symbols.len(), 1);
    let paths: Vec<&str> = host.host_modules.iter().map(|m| m.path.as_str()).collect();
    assert_eq!(paths, ["ns/plain", "ns/built"]);
}

fn build_err(builder: HostBuilder) -> HostError {
    builder
        .build()
        .expect_err("a host with a mistake does not build")
}

#[derive(Debug)]
struct Dir;

#[derive(Debug)]
struct File;

#[derive(Debug)]
struct Sock;

#[derive(Debug, Clone, PartialEq)]
struct Event {
    name: String,
    weight: i64,
}

impl StavType for Event {
    fn ty() -> StavTy {
        StavTy::nominal::<Event>("Event")
    }

    fn declaration() -> Option<String> {
        Some(EVENT.to_owned())
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        let HostValue::Data(Value::Struct { fields, .. }) = value else {
            return Err("expected `Event`".to_owned());
        };
        let field = |key: &str| {
            fields
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        let name = field("name").and_then(|v| <String as StavType>::from_stav(v.into()).ok());
        let weight = field("weight").and_then(|v| <i64 as StavType>::from_stav(v.into()).ok());
        match (name, weight) {
            (Some(name), Some(weight)) => Ok(Self { name, weight }),
            _ => Err("expected the fields of `Event`".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(HostValue::Data(Value::Struct {
            name: "Event".to_owned(),
            fields: vec![
                ("name".to_owned(), Value::Str(self.name)),
                ("weight".to_owned(), Value::Int(self.weight)),
            ],
        }))
    }
}

fn words_fn(_: &CallCx, s: String) -> Result<i64, HostError> {
    Ok(s.split_whitespace().count() as i64)
}

type Words = HostFn<
    fn(&CallCx<'_>, String) -> Result<i64, HostError>,
    fn(&CallCx<'_>, String) -> Result<i64, HostError>,
>;

type Len = HostFn<fn(String) -> Result<i64, HostError>, fn(String) -> Result<i64, HostError>>;

fn words() -> Words {
    HostFn::new(words_fn)
}

#[test]
fn a_version_is_1_to_64_ascii_graphic_characters() {
    for version in ["1", "1.3.0", &"a".repeat(64), "~!@#$%^&*()"] {
        let mut builder = HostBuilder::new(MemoryLoader::new());
        builder.module("ns/text").version(version);
        assert!(builder.build().is_ok(), "{version:?}");
    }
    for version in [
        String::new(),
        "a".repeat(65),
        "v 1".to_owned(),
        "a\n".to_owned(),
        "a\u{7f}".to_owned(),
        "v\u{e9}".to_owned(),
    ] {
        let mut builder = HostBuilder::new(MemoryLoader::new());
        builder.module("ns/text").version(version.clone());
        assert_eq!(
            build_err(builder),
            HostError::InvalidVersion {
                module: "ns/text".to_owned(),
                version: version.clone()
            },
            "{version:?}"
        );
    }
}

#[test]
fn two_functions_or_types_of_one_name_in_a_module_are_refused() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/text")
        .function("words", words())
        .function("words", words());
    assert_eq!(
        build_err(builder),
        HostError::Duplicate {
            module: "ns/text".to_owned(),
            name: "words".to_owned()
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/text")
        .opaque::<Dir>("Dir")
        .opaque::<File>("Dir");
    assert_eq!(
        build_err(builder),
        HostError::Duplicate {
            module: "ns/text".to_owned(),
            name: "Dir".to_owned()
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/text")
        .ty::<Event>()
        .opaque::<Dir>("Event");
    assert_eq!(
        build_err(builder),
        HostError::Duplicate {
            module: "ns/text".to_owned(),
            name: "Event".to_owned()
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/text")
        .ty::<Event>()
        .function("Event", words());
    assert_eq!(
        build_err(builder),
        HostError::InvalidName {
            module: "ns/text".to_owned(),
            name: "Event".to_owned()
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/fs")
        .opaque::<Dir>("Dir")
        .method(
            "read",
            HostFn::new(|_dir: Capability<Dir>, n: String| Ok(n)),
        )
        .method("read", HostFn::new(|_dir: Capability<Dir>| Ok(0)))
        .opaque::<File>("File")
        .method("read", HostFn::new(|_file: Capability<File>| Ok(0)))
        .function("open", HostFn::new(|| Ok(0)));
    assert_eq!(
        build_err(builder),
        HostError::Duplicate {
            module: "ns/fs".to_owned(),
            name: "read".to_owned()
        }
    );
}

#[test]
fn the_same_names_in_two_modules_are_separate() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/a")
        .ty::<Event>()
        .opaque::<Dir>("Handle")
        .function("make", words())
        .method("size", HostFn::new(|_dir: Capability<Dir>| Ok(0)))
        .opaque::<File>("File")
        .method("size", HostFn::new(|_file: Capability<File>| Ok(0)))
        .function("size", HostFn::new(|| Ok(0)));
    builder
        .module("ns/b")
        .opaque::<Sock>("Handle")
        .function("make", words());
    let mut builder = builder;
    builder.module("ns/b").function("size", words());
    assert!(builder.build().is_ok());
}

#[test]
fn a_method_belongs_to_the_last_opaque_type_declared_before_it() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/fs")
        .method("read", HostFn::new(|_dir: Capability<Dir>| Ok(0)));
    assert_eq!(
        build_err(builder),
        HostError::NoReceiver {
            module: "ns/fs".to_owned(),
            method: "read".to_owned()
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/fs").opaque::<Dir>("Dir").method(
        "read",
        HostFn::new(|_file: Capability<File>, n: String| Ok(n)),
    );
    assert_eq!(
        build_err(builder),
        HostError::NoReceiver {
            module: "ns/fs".to_owned(),
            method: "read".to_owned()
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/fs")
        .opaque::<Dir>("Dir")
        .method("read", HostFn::new(|n: String| Ok(n)))
        .opaque::<File>("File")
        .method("read", HostFn::new(|| Ok(0)));
    assert_eq!(
        build_err(builder),
        HostError::NoReceiver {
            module: "ns/fs".to_owned(),
            method: "read".to_owned()
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/fs")
        .opaque::<Dir>("Dir")
        .function("open", words())
        .opaque::<File>("File")
        .method(
            "read",
            HostFn::new(|_dir: Capability<Dir>, n: String| Ok(n)),
        );
    assert_eq!(
        build_err(builder),
        HostError::NoReceiver {
            module: "ns/fs".to_owned(),
            method: "read".to_owned()
        }
    );
}

#[test]
fn a_function_whose_rust_type_no_module_declares_is_refused() {
    let undeclared = |module: &'static str, function: &'static str| HostError::UndeclaredType {
        module: module.to_owned(),
        function: function.to_owned(),
        rust_type: "Event".to_owned(),
    };

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/text")
        .function("weigh", HostFn::new(|e: Event| Ok(e.weight)));
    assert_eq!(build_err(builder), undeclared("ns/text", "weigh"));

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/text").function(
        "parse",
        HostFn::new(|s: String| Ok(Event { name: s, weight: 0 })),
    );
    assert_eq!(build_err(builder), undeclared("ns/text", "parse"));

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/text").function(
        "parse",
        HostFn::new(|s: String| {
            Ok(BTreeMap::from([(
                s,
                vec![Event {
                    name: String::new(),
                    weight: 0,
                }],
            )]))
        }),
    );
    assert_eq!(build_err(builder), undeclared("ns/text", "parse"));

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/rules")
        .opaque::<Dir>("Dir")
        .method("read", HostFn::new(|_dir: Capability<Dir>| Ok(0)));
    builder
        .module("ns/text")
        .function("open", HostFn::new(|_dir: Capability<Dir>| Ok(0)));
    builder
        .module("ns/other")
        .function("hold", HostFn::new(|_dir: Capability<File>| Ok(0)));
    assert_eq!(
        build_err(builder),
        HostError::UndeclaredType {
            module: "ns/other".to_owned(),
            function: "hold".to_owned(),
            rust_type: "File".to_owned(),
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/rules")
        .opaque::<Event>("Event")
        .function("weigh", HostFn::new(|e: Event| Ok(e.weight)));
    assert_eq!(build_err(builder), undeclared("ns/rules", "weigh"));

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/rules")
        .ty::<Event>()
        .function("hold", HostFn::new(|_e: Capability<Event>| Ok(0)));
    assert_eq!(
        build_err(builder),
        HostError::UndeclaredType {
            module: "ns/rules".to_owned(),
            function: "hold".to_owned(),
            rust_type: "Event".to_owned(),
        }
    );
}

#[test]
fn a_rust_type_stands_for_one_stav_type() {
    let twice = |module: &'static str| HostError::DuplicateRustType {
        module: module.to_owned(),
        rust_type: "Event".to_owned(),
    };

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/a").ty::<Event>();
    builder.module("ns/b").ty::<Event>();
    assert_eq!(build_err(builder), twice("ns/b"));

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/a").ty::<Event>();
    builder.module("ns/b").opaque::<Event>("Event");
    assert_eq!(build_err(builder), twice("ns/b"));

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/a").ty::<Event>();
    builder.module("ns/b").opaque::<Event>("Rule");
    assert_eq!(build_err(builder), twice("ns/b"));
}

#[test]
fn a_name_a_program_cannot_write_is_refused() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/text")
        .function("words", words())
        .function("Slug", words());
    assert_eq!(
        build_err(builder),
        HostError::InvalidName {
            module: "ns/text".to_owned(),
            name: "Slug".to_owned()
        }
    );

    for name in [
        "slug-",
        "let",
        "none",
        "",
        "9lives",
        "a.b",
        "a.-1",
        "slugify:x",
        "slugify@1",
        "é",
        "with space",
    ] {
        let mut builder = HostBuilder::new(MemoryLoader::new());
        builder.module("ns/text").function(name, words());
        assert_eq!(
            build_err(builder),
            HostError::InvalidName {
                module: "ns/text".to_owned(),
                name: name.to_owned()
            },
            "{name:?}"
        );
    }
    for name in ["dir", "_Dir", "Dir-", "struct", "", "Dir@1"] {
        let mut builder = HostBuilder::new(MemoryLoader::new());
        builder.module("ns/fs").opaque::<Dir>(name);
        assert_eq!(
            build_err(builder),
            HostError::InvalidName {
                module: "ns/fs".to_owned(),
                name: name.to_owned()
            },
            "{name:?}"
        );
    }
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/fs")
        .opaque::<Dir>("Dir")
        .method("Read", HostFn::new(|_dir: Capability<Dir>| Ok(0)));
    assert_eq!(
        build_err(builder),
        HostError::InvalidName {
            module: "ns/fs".to_owned(),
            name: "Read".to_owned()
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/text").function("w".repeat(255), words());
    assert!(builder.build().is_ok());

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/text").function("w".repeat(256), words());
    assert_eq!(
        build_err(builder),
        HostError::InvalidName {
            module: "ns/text".to_owned(),
            name: "w".repeat(256)
        }
    );

    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/text")
        .function("_words", words())
        .function("slug-ify", words())
        .function("openssl1.1", words())
        .function("words2", words())
        .opaque::<Dir>("Dir_2")
        .method("read_file", HostFn::new(|_dir: Capability<Dir>| Ok(0)));
    assert!(builder.build().is_ok());
}

#[test]
fn built_in_types_need_no_declaration() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/text").function(
        "all",
        HostFn::new(
            |_cx: &CallCx,
             _xs: Vec<i64>,
             _m: BTreeMap<String, Vec<bool>>,
             _o: Option<f64>,
             v: Value| Ok(v),
        ),
    );
    builder.module("ns/text").ty::<String>().ty::<i64>();
    let host = builder.build().unwrap();
    assert_eq!(host.host_modules[0].source, "");
}

#[test]
fn a_path_that_is_both_a_plain_and_a_built_module_is_refused() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.host_modules.push(HostModule {
        path: "ns/text".to_owned(),
        source: String::new(),
    });
    builder.module("ns/text").function("words", words());
    assert_eq!(
        build_err(builder),
        HostError::ModuleTwice {
            path: "ns/text".to_owned()
        }
    );
}

#[test]
fn the_first_mistake_in_documented_order_is_reported() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/b").version("").function("Slug", words());
    builder
        .module("ns/a")
        .function("words", words())
        .function("words", words());
    assert_eq!(
        build_err(builder),
        HostError::InvalidVersion {
            module: "ns/b".to_owned(),
            version: String::new()
        }
    );
}

#[test]
fn a_closure_takes_a_call_context_first_or_not() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/text")
        .function("with_cx", words())
        .function(
            "without_cx",
            HostFn::new(|s: String| Ok(s.split_whitespace().count() as i64)),
        )
        .function("zero_with_cx", HostFn::new(|_: &CallCx| Ok(1)))
        .function("zero_without_cx", HostFn::new(|| Ok(1)))
        .opaque::<Dir>("Dir")
        .method(
            "read",
            HostFn::new(|_dir: Capability<Dir>, n: String| Ok(n)),
        )
        .method(
            "size",
            HostFn::new(|_: &CallCx, _dir: Capability<Dir>| Ok(0)),
        );
    assert!(builder.build().is_ok());
}

#[test]
fn a_host_fn_is_stored_with_the_signature_of_its_closure() {
    let stored: Words = words();
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/text").function("words", stored);
    assert!(builder.build().is_ok());

    let stored: Len = HostFn::new(|s: String| Ok(s.len() as i64));
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/text").function("len", stored);
    assert!(builder.build().is_ok());
}

/// Checks a program against a host whose `ns/text` module registers
/// `words`, `explode` and `panic`, and whose `ns/fs` module registers a
/// function that needs a capability.
fn check_program(program: &str) -> Result<stav::Checked, stav::Diagnostics> {
    let loader = MemoryLoader::new().with_file("app/main.stav", program);
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/text").function(
        "words",
        HostFn::new(|s: String| Ok(s.split_whitespace().count() as i64)),
    );
    builder.module("ns/text").function(
        "explode",
        HostFn::new(|_: String| Err::<i64, HostError>("the host refuses".into())),
    );
    builder
        .module("ns/text")
        .function("boom", HostFn::new(panic_fn));
    builder
        .module("ns/text")
        .function("now", HostFn::new(|| Ok(0)).deterministic(false))
        .function(
            "stamp",
            HostFn::new(|x: i64| Ok(x + 1)).deterministic(false),
        );
    builder
        .module("ns/fs")
        .opaque::<Dir>("Dir")
        .function("open", HostFn::new(|_dir: Capability<Dir>| Ok(0)));
    builder
        .module("ns/rules")
        .ty::<Tagged>()
        .function(
            "make",
            HostFn::new(|name: String| {
                Ok(Tagged {
                    name,
                    token: "t".to_owned(),
                })
            }),
        )
        .function("tag", HostFn::new(|tagged: Tagged| Ok(tagged.token)));
    let host = builder
        .build()
        .expect("the host of the test registers a valid module");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    check(&host, &root)
}

fn panic_fn(_: String) -> Result<i64, HostError> {
    panic!("the host panicked")
}

#[test]
fn a_call_of_a_host_function_checks_and_evaluates() {
    let checked = check_program(
        "import \"ns/text\" as text\n\nstruct Root {\n  words: Int = text.words(\"a b c\")\n}\n",
    )
    .unwrap();
    assert_eq!(
        checked
            .eval(&Limits::default())
            .unwrap()
            .value()
            .get("words"),
        Some(&Value::Int(3))
    );
}

#[test]
fn a_wrong_argument_type_shows_the_signature() {
    let diagnostics = check_program(
        "import \"ns/text\" as text\n\nstruct Root {\n  words: Int = text.words(1)\n}\n",
    )
    .unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors.len(), 1, "{diagnostics}");
    assert_eq!(errors[0].diagnostic.code, "E0401");
    assert_eq!(errors[0].diagnostic.message, "expected `Str`, found `Int`");
    assert_eq!(
        errors[0].diagnostic.notes,
        ["`text.words` has the signature `Fn(Str) -> Int`"]
    );
}

#[test]
fn a_wrong_argument_count_shows_the_signature() {
    for (call, message) in [
        ("text.words()", "`text.words` takes 1 argument, found 0"),
        (
            "text.words(\"a\", \"b\")",
            "`text.words` takes 1 argument, found 2",
        ),
        (
            "text.words(s = \"a\")",
            "`text.words` takes positional arguments only",
        ),
    ] {
        let program =
            format!("import \"ns/text\" as text\n\nstruct Root {{\n  words: Int = {call}\n}}\n");
        let diagnostics = check_program(&program).unwrap_err();
        let errors: Vec<_> = diagnostics.iter().collect();
        assert_eq!(errors.len(), 1, "{call}: {diagnostics}");
        assert_eq!(errors[0].diagnostic.code, "E0444", "{call}");
        assert_eq!(errors[0].diagnostic.message, message, "{call}");
        assert_eq!(
            errors[0].diagnostic.notes,
            ["`text.words` has the signature `Fn(Str) -> Int`"],
            "{call}"
        );
    }
}

#[test]
fn a_host_function_is_a_value_of_its_signature() {
    let checked = check_program(
        "import \"ns/text\" as text\n\nstruct Root {\n  counts: List<Int> = map([\"a\", \"b c\"], text.words)\n}\n",
    )
    .unwrap();
    assert_eq!(
        checked
            .eval(&Limits::default())
            .unwrap()
            .value()
            .get("counts"),
        Some(&Value::List(vec![Value::Int(1), Value::Int(2)]))
    );
}

#[test]
fn a_host_function_that_needs_a_capability_is_visible() {
    let diagnostics =
        check_program("import \"ns/fs\" as fs\n\nstruct Root {\n  size: Int = fs.open()\n}\n")
            .unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors.len(), 1, "{diagnostics}");
    assert_eq!(errors[0].diagnostic.code, "E0444", "{diagnostics}");
    assert!(
        errors[0].diagnostic.message.contains("`fs.open` takes 1"),
        "{}",
        errors[0].diagnostic.message
    );
}

#[test]
fn a_host_error_stops_the_evaluation_with_the_hosts_message() {
    let checked = check_program(
        "import \"ns/text\" as text\n\nstruct Root {\n  n: Int = text.explode(\"a\")\n}\n",
    )
    .unwrap();
    let diagnostics = checked.eval(&Limits::default()).unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors.len(), 1, "{diagnostics}");
    assert_eq!(errors[0].diagnostic.code, "E0618");
    assert!(
        errors[0].diagnostic.message.contains("the host refuses"),
        "{}",
        errors[0].diagnostic.message
    );
}

#[test]
fn a_panicking_host_function_stops_the_evaluation_and_not_the_process() {
    let checked = check_program(
        "import \"ns/text\" as text\n\nstruct Root {\n  n: Int = text.boom(\"a\")\n}\n",
    )
    .unwrap();
    let diagnostics = checked.eval(&Limits::default()).unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors.len(), 1, "{diagnostics}");
    assert_eq!(errors[0].diagnostic.code, "E0615");
}

#[test]
fn a_host_function_returns_a_value_of_its_declared_type() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/rules\" as rules\n\nstruct Root {\n  name: Str = rules.make(\"x\").name\n  weight: Int = rules.make(\"x\").weight\n}\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/rules").ty::<Event>().function(
        "make",
        HostFn::new(|name: String| Ok(Event { name, weight: 2 })),
    );
    let host = builder.build().unwrap();
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap();
    let value = checked.eval(&Limits::default()).unwrap();
    assert_eq!(value.value().get("name"), Some(&Value::Str("x".to_owned())));
    assert_eq!(value.value().get("weight"), Some(&Value::Int(2)));
}

#[derive(Debug)]
struct Lying;

impl StavType for Lying {
    fn ty() -> StavTy {
        StavTy::nominal::<Lying>("Lying")
    }

    fn declaration() -> Option<String> {
        Some("struct Lying { n: Int }\n".to_owned())
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::Int(_)) => Ok(Self),
            _ => Err("expected `Int`".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(HostValue::Data(Value::Int(1)))
    }
}

#[test]
fn a_host_result_that_does_not_fit_its_type_stops_the_evaluation() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/rules\" as rules\n\nstruct Root {\n  x: rules.Lying = rules.lie(\"a\")\n}\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .ty::<Lying>()
        .function("lie", HostFn::new(|_: String| Ok(Lying)));
    let host = builder.build().unwrap();
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap();
    let diagnostics = checked.eval(&Limits::default()).unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors.len(), 1, "{diagnostics}");
    assert_eq!(errors[0].diagnostic.code, "E0618");
    assert!(
        errors[0]
            .diagnostic
            .message
            .contains("does not fit `Lying`"),
        "{}",
        errors[0].diagnostic.message
    );
}

#[derive(Debug)]
struct Tagged {
    name: String,
    token: String,
}

impl StavType for Tagged {
    fn ty() -> StavTy {
        StavTy::nominal::<Tagged>("Tagged")
    }

    fn declaration() -> Option<String> {
        Some("struct Tagged {\n  name: Str as \"Name\"\n  hidden token: Str\n}\n".to_owned())
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        let HostValue::Data(Value::Struct { fields, .. }) = value else {
            return Err("expected `Tagged`".to_owned());
        };
        let field = |key: &str| {
            fields
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        let name = field("name").and_then(|v| <String as StavType>::from_stav(v.into()).ok());
        let token = field("token").and_then(|v| <String as StavType>::from_stav(v.into()).ok());
        match (name, token) {
            (Some(name), Some(token)) => Ok(Self { name, token }),
            _ => Err("expected the fields of `Tagged`, under their names".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(HostValue::Data(Value::Struct {
            name: "Tagged".to_owned(),
            fields: vec![
                ("name".to_owned(), Value::Str(self.name)),
                ("token".to_owned(), Value::Str(self.token)),
            ],
        }))
    }
}

#[test]
fn the_fields_of_a_struct_argument_carry_their_names_and_hidden_ones_too() {
    let checked = check_program(
        "import \"ns/rules\" as rules\n\nstruct Root {\n  seen: Str = rules.tag(rules.make(\"a\"))\n}\n",
    )
    .unwrap();
    assert_eq!(
        checked
            .eval(&Limits::default())
            .unwrap()
            .value()
            .get("seen"),
        Some(&Value::Str("t".to_owned()))
    );
}

#[test]
fn a_signature_may_name_a_type_of_another_module() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/rules\" as rules\nimport \"ns/text\" as text\n\nstruct Root {\n  w: Int = text.weigh(rules.make(\"x\"))\n}\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/rules").ty::<Event>().function(
        "make",
        HostFn::new(|name: String| Ok(Event { name, weight: 7 })),
    );
    builder
        .module("ns/text")
        .function("weigh", HostFn::new(|event: Event| Ok(event.weight)));
    let host = builder.build().unwrap();
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap();
    assert_eq!(
        checked.eval(&Limits::default()).unwrap().value().get("w"),
        Some(&Value::Int(7))
    );
}

#[test]
fn a_host_call_charges_the_cost_the_host_declared() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/text\" as text\n\nstruct Root {\n  n: Int = text.words(\"a b c\")\n}\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/text").function(
        "words",
        HostFn::new(|s: String| Ok(s.split_whitespace().count() as i64)).cost(|_| 1_000_000),
    );
    let host = builder.build().unwrap();
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap();
    let mut limits = Limits::default();
    limits.steps = 1_000;
    let diagnostics = checked.eval(&limits).unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors[0].diagnostic.code, "E0611", "{diagnostics}");
}

#[test]
fn a_host_call_defaults_to_one_plus_the_size_of_its_arguments() {
    let eval_with = |argument: &str| {
        let program = format!(
            "import \"ns/text\" as text\n\nstruct Root {{\n  n: Int = text.len({argument})\n}}\n"
        );
        let loader = MemoryLoader::new().with_file("app/main.stav", program);
        let mut builder = HostBuilder::new(loader);
        builder
            .module("ns/text")
            .function("len", HostFn::new(|s: String| Ok(s.len() as i64)));
        let host = builder.build().unwrap();
        let root = RootSpec::new(
            "Root",
            vec!["app/main.stav".into()],
            vec![stav::ImportRoot::new("app")],
        );
        let checked = check(&host, &root).unwrap();
        let mut limits = Limits::default();
        limits.steps = 50;
        checked
            .eval(&limits)
            .map(|_| ())
            .map_err(|found| found.iter().map(|d| d.diagnostic.code).collect::<Vec<_>>())
    };
    assert!(eval_with("\"a\"").is_ok(), "a one byte argument fits");
    assert_eq!(
        eval_with(&format!("\"{}\"", "a".repeat(500))),
        Err(vec!["E0611"])
    );
}

#[test]
fn a_nested_call_inside_a_host_argument_gets_no_signature_note() {
    let diagnostics = check_program(
        "import \"ns/text\" as text\n\nfn helper(x: Int) -> Str = \"a\"\n\nstruct Root {\n  words: Int = text.words(helper(true))\n}\n",
    )
    .unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors.len(), 1, "{diagnostics}");
    assert_eq!(errors[0].diagnostic.code, "E0401");
    assert!(errors[0].diagnostic.notes.is_empty(), "{diagnostics}");
}

#[test]
fn an_unknown_member_suggests_a_host_function() {
    let diagnostics = check_program(
        "import \"ns/text\" as text\n\nstruct Root {\n  words: Int = text.word(\"a\")\n}\n",
    )
    .unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors[0].diagnostic.code, "E0302");
    let help = errors[0].diagnostic.help.as_deref().unwrap_or_default();
    assert!(help.contains("words"), "{help}");
}

#[derive(Debug)]
struct Answer {
    name: String,
}

impl StavType for Answer {
    fn ty() -> StavTy {
        StavTy::nominal::<Answer>("Answer")
    }

    fn declaration() -> Option<String> {
        Some("type Answer = yes | no(n: Int)\n".to_owned())
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        let HostValue::Data(Value::Variant { name, fields, .. }) = value else {
            return Err("expected `Answer`".to_owned());
        };
        match (name.as_str(), fields) {
            ("yes", None) => Ok(Self { name }),
            ("no", Some(fields)) if fields.iter().any(|(k, _)| k == "n") => Ok(Self { name }),
            _ => Err("expected a variant of `Answer` with its fields".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        let fields = (self.name == "no").then(|| vec![("n".to_owned(), Value::Int(1))]);
        Ok(HostValue::Data(Value::Variant {
            ty: "Answer".to_owned(),
            name: self.name,
            fields,
        }))
    }
}

#[test]
fn a_sum_argument_carries_its_variant_and_its_payload() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/rules\" as rules\n\nstruct Root {\n  first: Str = rules.name_of(rules.make_answer(true))\n  second: Str = rules.name_of(rules.make_answer(false))\n  made: rules.Answer = rules.make_answer(true)\n}\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .ty::<Answer>()
        .function("name_of", HostFn::new(|answer: Answer| Ok(answer.name)))
        .function(
            "make_answer",
            HostFn::new(|no: bool| {
                Ok(Answer {
                    name: if no { "no" } else { "yes" }.to_owned(),
                })
            }),
        );
    let host = builder.build().unwrap();
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap();
    let value = checked.eval(&Limits::default()).unwrap();
    assert_eq!(
        value.value().get("first"),
        Some(&Value::Str("no".to_owned()))
    );
    assert_eq!(
        value.value().get("second"),
        Some(&Value::Str("yes".to_owned()))
    );
    assert_eq!(
        value.value().get("made"),
        Some(&Value::Variant {
            ty: "Answer".to_owned(),
            name: "no".to_owned(),
            fields: Some(vec![("n".to_owned(), Value::Int(1))])
        })
    );
}

#[test]
fn a_panicking_cost_closure_is_caught_like_the_call_itself() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/text\" as text\n\nstruct Root {\n  n: Int = text.words(\"a\")\n}\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/text").function(
        "words",
        HostFn::new(|s: String| Ok(s.len() as i64))
            .cost(|_: &(String,)| -> u64 { panic!("the cost panicked") }),
    );
    let host = builder.build().unwrap();
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    let checked = check(&host, &root).unwrap();
    let diagnostics = checked.eval(&Limits::default()).unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors[0].diagnostic.code, "E0615", "{diagnostics}");
}

#[test]
fn a_signature_that_names_a_module_the_program_does_not_import_is_not_visible() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/text\" as text\n\nstruct Root {\n  w: Int = text.weigh(text.make(\"x\"))\n}\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/rules").ty::<Event>().function(
        "make",
        HostFn::new(|name: String| Ok(Event { name, weight: 1 })),
    );
    builder
        .module("ns/text")
        .function("weigh", HostFn::new(|event: Event| Ok(event.weight)));
    let host = builder.build().unwrap();
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    let diagnostics = check(&host, &root).unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert!(
        errors
            .iter()
            .any(|e| e.diagnostic.code == "E0302" && e.diagnostic.message.contains("weigh")),
        "{diagnostics}"
    );
}

#[test]
fn a_nested_call_with_the_wrong_count_gets_no_signature_note() {
    let diagnostics = check_program(
        "import \"ns/text\" as text\n\nfn helper(x: Int, y: Int) -> Str = \"a\"\n\nstruct Root {\n  words: Int = text.words(helper(1))\n}\n",
    )
    .unwrap_err();
    let errors: Vec<_> = diagnostics.iter().collect();
    assert_eq!(errors.len(), 1, "{diagnostics}");
    assert_eq!(errors[0].diagnostic.code, "E0444");
    assert!(errors[0].diagnostic.notes.is_empty(), "{diagnostics}");
}

#[test]
fn a_program_that_names_a_nondeterministic_host_function_may_be_nondeterministic() {
    let deterministic = check_program(
        "import \"ns/text\" as text\n\nstruct Root {\n  n: Int = text.words(\"a b\")\n}\n",
    )
    .unwrap();
    assert!(!deterministic.may_be_nondeterministic());

    let calls =
        check_program("import \"ns/text\" as text\n\nstruct Root {\n  n: Int = text.now()\n}\n")
            .unwrap();
    assert!(calls.may_be_nondeterministic());

    let names = check_program(
        "import \"ns/text\" as text\n\nstruct Root {\n  ns: List<Int> = map([1, 2], text.stamp)\n}\n",
    )
    .unwrap();
    assert!(names.may_be_nondeterministic());

    let imports =
        check_program("import \"ns/text\" as text\n\nstruct Root {\n  n: Int = 1\n}\n").unwrap();
    assert!(!imports.may_be_nondeterministic());
}

#[test]
fn a_function_body_that_names_a_nondeterministic_host_function_counts() {
    let checked = check_program(
        "import \"ns/text\" as text\n\nfn stamp() -> Int = text.now()\n\nstruct Root {\n  n: Int = stamp()\n}\n",
    )
    .unwrap();
    assert!(checked.may_be_nondeterministic());
}

#[test]
fn a_name_in_an_unchecked_definition_does_not_count() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/text\" as text\n\nstruct Root {\n  hidden: Int = text.now()\n  n: Int = 1\n}\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/text")
        .function("now", HostFn::new(|| Ok(0)).deterministic(false));
    let host = builder.build().unwrap();
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![stav::ImportRoot::new("app")],
    );
    root.opaque = vec![stav::FieldName::new("Root", "hidden")];
    let checked = check(&host, &root).unwrap();
    assert!(!checked.may_be_nondeterministic());
}
