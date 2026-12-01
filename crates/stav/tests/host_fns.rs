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
