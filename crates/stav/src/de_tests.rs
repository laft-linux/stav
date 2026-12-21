use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::Deserialize;

use crate::value::Value;

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Build {
    Native { features: Vec<String> },
    Script { target: String },
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    Info,
    Warn,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Job {
    build: Build,
    level: Level,
    timeout: u32,
    note: Option<String>,
    tags: BTreeSet<String>,
    patch: PathBuf,
}

fn job(build: Value) -> Value {
    Value::Struct {
        name: "Job".to_owned(),
        fields: vec![
            ("build".to_owned(), build),
            (
                "level".to_owned(),
                Value::Variant {
                    ty: "Level".to_owned(),
                    name: "warn".to_owned(),
                    fields: None,
                },
            ),
            ("timeout".to_owned(), Value::Int(600)),
            ("note".to_owned(), Value::None),
            (
                "tags".to_owned(),
                Value::Set(vec![Value::Str("a".to_owned())]),
            ),
            (
                "patch".to_owned(),
                Value::Path {
                    root: PathBuf::from("/etc"),
                    rel: "fix.patch".to_owned(),
                },
            ),
        ],
    }
}

fn variant(name: &str, fields: Vec<(&str, Value)>) -> Value {
    Value::Variant {
        ty: "Build".to_owned(),
        name: name.to_owned(),
        fields: Some(fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()),
    }
}

#[test]
fn structs_maps_and_tagged_variants_deserialize() {
    let jobs = Value::Map(vec![
        (
            "hello".to_owned(),
            job(variant(
                "script",
                vec![("target", Value::Str("all".to_owned()))],
            )),
        ),
        (
            "finder".to_owned(),
            job(variant(
                "native",
                vec![("features", Value::List(vec![Value::Str("simd".to_owned())]))],
            )),
        ),
    ]);
    let found = BTreeMap::<String, Job>::deserialize(&jobs).unwrap();
    assert_eq!(
        found["finder"].build,
        Build::Native {
            features: vec!["simd".to_owned()]
        }
    );
    assert_eq!(
        found["hello"].build,
        Build::Script {
            target: "all".to_owned()
        }
    );
    assert_eq!(found["hello"].level, Level::Warn);
    assert_eq!(found["hello"].note, None);
    assert_eq!(found["hello"].patch, PathBuf::from("/etc/fix.patch"));
}

#[test]
fn integers_are_range_checked() {
    assert_eq!(u8::deserialize(&Value::Int(255)).unwrap(), 255);
    let error = u8::deserialize(&Value::Int(256)).unwrap_err();
    assert!(error.message().contains("256"), "{error}");
    assert!(u64::deserialize(&Value::Int(-1)).is_err());
}

#[test]
fn values_deserialize_like_their_json_rendering() {
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(untagged)]
    enum Any {
        Unit(()),
        Int(i64),
        Text(String),
        List(Vec<Any>),
        Map(BTreeMap<String, Any>),
    }
    let value = Value::List(vec![
        Value::None,
        Value::Int(1),
        Value::Ref("db".to_owned()),
        Value::Variant {
            ty: "Level".to_owned(),
            name: "info".to_owned(),
            fields: None,
        },
        variant("script", vec![("target", Value::Str("x".to_owned()))]),
    ]);
    let found = Any::deserialize(&value).unwrap();
    let script = BTreeMap::from([(
        "script".to_owned(),
        Any::Map(BTreeMap::from([(
            "target".to_owned(),
            Any::Text("x".to_owned()),
        )])),
    )]);
    assert_eq!(
        found,
        Any::List(vec![
            Any::Unit(()),
            Any::Int(1),
            Any::Text("db".to_owned()),
            Any::Text("info".to_owned()),
            Any::Map(script),
        ])
    );
}

#[test]
fn host_fields_receive_exact_bytes_as_borrowed_slices_and_sequences() {
    #[derive(Deserialize)]
    struct Buffer<'a> {
        borrowed: &'a [u8],
        owned: Vec<u8>,
        fixed: [u8; 3],
    }

    let bytes = [0, 0xff, 0x80];
    let value = Value::Map(
        ["borrowed", "owned", "fixed"]
            .into_iter()
            .map(|key| (key.to_owned(), Value::Bytes(bytes.to_vec())))
            .collect(),
    );
    let buffer = Buffer::deserialize(&value).unwrap();
    assert_eq!(buffer.borrowed, bytes);
    assert_eq!(buffer.owned, bytes);
    assert_eq!(buffer.fixed, bytes);
    let value = Value::Bytes(b"abc".to_vec());
    assert!(String::deserialize(&value).is_err());
    assert!(<&str>::deserialize(&value).is_err());
    assert!(<[u8; 2]>::deserialize(&value).is_err());
}

#[test]
fn byte_buffer_visitors_receive_owned_bytes() {
    struct Owned;
    impl serde::de::Visitor<'_> for Owned {
        type Value = Vec<u8>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an owned byte buffer")
        }
        fn visit_byte_buf<E: serde::de::Error>(self, bytes: Vec<u8>) -> Result<Self::Value, E> {
            Ok(bytes)
        }
    }

    let value = Value::Bytes(vec![0, 255]);
    let bytes = serde::Deserializer::deserialize_byte_buf(&value, Owned).unwrap();
    assert_eq!(bytes, [0, 255]);
}
