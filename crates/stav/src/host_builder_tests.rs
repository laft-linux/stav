use std::any::TypeId;

use super::*;
use crate::check::MemoryLoader;
use crate::host_fn::{Capability, HostError, HostFn, HostValue, StavTy, StavType, rust_name};

#[derive(Debug)]
struct Dir;

#[derive(Debug)]
struct Event;

#[derive(Debug)]
struct Word;

impl StavType for Event {
    fn ty() -> StavTy {
        StavTy::nominal::<Event>("Event")
    }

    fn declaration() -> Option<String> {
        Some("struct Event { weight: Int }\n".to_owned())
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        i64::from_stav(value).map(|_| Self)
    }

    fn to_stav(self) -> Result<HostValue, String> {
        i64::to_stav(0)
    }
}

impl StavType for Word {
    fn ty() -> StavTy {
        StavTy::nominal::<Word>("Str")
    }

    fn declaration() -> Option<String> {
        Some("struct Str { s: Str }\n".to_owned())
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        i64::from_stav(value).map(|_| Self)
    }

    fn to_stav(self) -> Result<HostValue, String> {
        i64::to_stav(0)
    }
}

fn words_fn(s: String) -> Result<i64, HostError> {
    Ok(s.len() as i64)
}

type Words = HostFn<fn(String) -> Result<i64, HostError>, fn(String) -> Result<i64, HostError>>;

fn words() -> Words {
    HostFn::new(words_fn)
}

#[test]
fn the_registry_lists_what_the_host_registered() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/b").opaque::<Dir>("Dir").method(
        "read",
        HostFn::new(|_dir: Capability<Dir>, n: String| Ok(n.len() as i64)).deterministic(false),
    );
    builder
        .module("ns/a")
        .ty::<Event>()
        .function("words", words());
    let registry = builder.build().unwrap().registry;

    for function in &registry.functions {
        assert_eq!(
            function.callable.signature(),
            (function.params.clone(), function.result.clone())
        );
    }
    let functions = registry
        .functions
        .iter()
        .map(|f| {
            (
                f.module.as_str(),
                f.name.as_str(),
                f.receiver,
                f.params.clone(),
                f.result.clone(),
                f.deterministic,
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        functions,
        [
            (
                "ns/b",
                "read",
                Some(TypeId::of::<Dir>()),
                vec![<Capability<Dir>>::ty(), String::ty()],
                i64::ty(),
                false
            ),
            ("ns/a", "words", None, vec![String::ty()], i64::ty(), true),
        ]
    );
    let types = registry
        .types
        .iter()
        .map(|t| (t.module.as_str(), t.name.as_str(), t.id, t.opaque))
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        [
            ("ns/b", "Dir", TypeId::of::<Dir>(), true),
            ("ns/a", "Event", TypeId::of::<Event>(), false)
        ]
    );
}

#[test]
fn a_rust_type_stands_for_one_stav_type_in_one_module_too() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/fs")
        .opaque::<Dir>("Dir")
        .opaque::<Dir>("Other");
    assert_eq!(
        builder
            .build()
            .expect_err("a host with a mistake does not build"),
        HostError::DuplicateRustType {
            module: "ns/fs".to_owned(),
            rust_type: "Dir".to_owned()
        }
    );
}

#[test]
fn a_type_named_like_a_built_in_type_is_refused() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder.module("ns/text").ty::<Word>();
    assert_eq!(
        builder
            .build()
            .expect_err("a host with a mistake does not build"),
        HostError::InvalidName {
            module: "ns/text".to_owned(),
            name: "Str".to_owned()
        }
    );
}

#[test]
fn a_rust_name_drops_every_path() {
    type Pair = std::collections::BTreeMap<String, Vec<Option<String>>>;
    assert_eq!(rust_name::<String>(), "String");
    assert_eq!(rust_name::<Pair>(), "BTreeMap<String, Vec<Option<String>>>");
}

#[test]
fn a_capability_inside_another_type_is_refused() {
    let mut builder = HostBuilder::new(MemoryLoader::new());
    builder
        .module("ns/fs")
        .opaque::<Dir>("Dir")
        .function("count", HostFn::new(|_dirs: Vec<Capability<Dir>>| Ok(0i64)));
    assert_eq!(
        builder
            .build()
            .expect_err("a capability crosses as a whole argument or result"),
        HostError::NestedCapability {
            module: "ns/fs".to_owned(),
            function: "count".to_owned(),
            rust_type: "Dir".to_owned()
        }
    );
}
