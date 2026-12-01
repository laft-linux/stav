//! Checks that a checked program lists the inputs it was read from.

use std::collections::BTreeMap;

use stav::{
    Capability, Host, HostBuilder, HostFn, HostModule, HostValue, ImportRoot, MemoryLoader,
    RootSpec, StavTy, StavType, Value, check,
};

fn inputs(variant: &str) -> Vec<(String, String)> {
    let loader = MemoryLoader::new()
        .with_file(
            "app/main.stav",
            "import \"./lib.stav\" as lib\nimport \"ns/target\" as target\n\
             struct Root { a: Int = lib.x }\ninclude \"./part.stav\"\n",
        )
        .with_file("app/lib.stav", "let x = 1\n")
        .with_file("app/part.stav", "a = 2\n");
    let mut host = Host::new(loader);
    host.host_modules = vec![HostModule {
        path: "ns/target".to_owned(),
        source: format!("let variant = \"{variant}\"\n"),
    }];
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &root)
        .expect("the program checks")
        .inputs()
        .map(|(path, text)| (path.display().to_string(), text.to_owned()))
        .collect()
}

fn text_of(found: Vec<(String, String)>, path: &str) -> Option<String> {
    found
        .into_iter()
        .find(|(found, _)| found == path)
        .map(|(_, text)| text)
}

#[test]
fn inputs_list_every_source_once_by_path_with_its_text() {
    let found = inputs("static");
    let names: Vec<&str> = found.iter().map(|(path, _)| path.as_str()).collect();
    assert_eq!(
        names,
        [
            "app/lib.stav",
            "app/main.stav",
            "app/part.stav",
            "ns/target"
        ]
    );
    assert_eq!(found[0].1, "let x = 1\n");
    assert_eq!(found, inputs("static"));
}

#[test]
fn inputs_carry_a_host_modules_version_signatures_and_source() {
    assert_eq!(
        text_of(inputs("dynamic"), "ns/target").as_deref(),
        Some("version 0\nsignatures 0\nlet variant = \"dynamic\"\n")
    );

    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/text\" as text\n\nstruct Root { n: Int = text.words(\"a\") }\n",
    );
    let text_of_version = |version: &str| {
        let mut builder = HostBuilder::new(loader.clone());
        builder
            .module("ns/text")
            .source("let limit = 1\n")
            .function("words", HostFn::new(|s: String| Ok(s.len() as i64)))
            .function(
                "count",
                HostFn::new(
                    |_text: String, _items: Vec<String>, _counts: BTreeMap<String, i64>| Ok(0),
                ),
            )
            .version(version);
        let host = builder.build().expect("the host is valid");
        let root = RootSpec::new(
            "Root",
            vec!["app/main.stav".into()],
            vec![ImportRoot::new("app")],
        );
        let inputs = check(&host, &root)
            .expect("the program checks")
            .inputs()
            .map(|(path, text)| (path.display().to_string(), text.to_owned()))
            .collect();
        text_of(inputs, "ns/text")
    };

    let one = text_of_version("1.0.0").expect("the host module is an input");
    assert_eq!(
        one,
        "version 5\n1.0.0\nsignatures 2\n\
         function words(Str) -> Int\n\
         function count(Str, List<Str>, Map<Str, Int>) -> Int\n\
         let limit = 1\n"
    );
    assert_ne!(text_of_version("1.0.1").as_deref(), Some(one.as_str()));
}

#[derive(Debug)]
struct Dir;

#[derive(Debug)]
struct Event;

impl StavType for Event {
    fn ty() -> StavTy {
        StavTy::nominal::<Event>("Event")
    }

    fn declaration() -> Option<String> {
        Some("struct Event { weight: Int }\n".to_owned())
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        match value {
            HostValue::Data(Value::Struct { .. }) => Ok(Self),
            _ => Err("expected an `Event`".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(HostValue::Data(Value::Struct {
            name: "Event".to_owned(),
            fields: vec![("weight".to_owned(), Value::Int(1))],
        }))
    }
}

#[test]
fn inputs_name_the_module_of_each_type_a_signature_uses() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/rules\" as rules\n\nstruct Root { n: Int = 1 }\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .ty::<Event>()
        .function("weigh", HostFn::new(|_event: Event| Ok(1)))
        .opaque::<Dir>("Handle")
        .method(
            "read",
            HostFn::new(|_dir: Capability<Dir>, name: String| Ok(name.len() as i64)),
        );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let inputs: Vec<(String, String)> = check(&host, &root)
        .expect("the program checks")
        .inputs()
        .map(|(path, text)| (path.display().to_string(), text.to_owned()))
        .collect();
    assert_eq!(
        text_of(inputs, "ns/rules").as_deref(),
        Some(
            "version 0\nsignatures 2\n\
             function weigh(ns/rules.Event) -> Int\n\
             method read(ns/rules.Handle, Str) -> Int\n\
             struct Event { weight: Int }\n"
        )
    );
}
