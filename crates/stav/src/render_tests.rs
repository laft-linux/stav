use std::path::PathBuf;

use super::Format;
use super::json::ecmascript_number;
use crate::value::{AttrPath, Value};

fn s(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn entries(pairs: &[(&str, Value)]) -> Vec<(String, Value)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn structure(name: &str, pairs: &[(&str, Value)]) -> Value {
    Value::Struct {
        name: name.to_owned(),
        fields: entries(pairs),
    }
}

fn upstream(url: &str, weight: i64) -> Value {
    structure(
        "Upstream",
        &[("url", s(url)), ("weight", Value::Int(weight))],
    )
}

/// The value of a small application configuration, with a map of
/// structs, a variant with payload, a nullary variant and an option that
/// is not set.
fn app() -> Value {
    structure(
        "Root",
        &[
            ("listen", s("127.0.0.1:8080")),
            (
                "log_level",
                Value::Variant {
                    ty: "Level".to_owned(),
                    name: "warn".to_owned(),
                    fields: None,
                },
            ),
            ("note", Value::None),
            (
                "upstreams",
                Value::Map(entries(&[
                    ("backup", upstream("https://b.example.org", 10)),
                    ("primary", upstream("https://a.example.org", 90)),
                ])),
            ),
            (
                "build",
                Value::Variant {
                    ty: "Build".to_owned(),
                    name: "native".to_owned(),
                    fields: Some(entries(&[("features", Value::List(vec![s("simd")]))])),
                },
            ),
        ],
    )
}

#[test]
fn json_keeps_field_order_and_tags_payload_variants() {
    let expected = r#"{
  "listen": "127.0.0.1:8080",
  "log_level": "warn",
  "note": null,
  "upstreams": {
    "backup": {
      "url": "https://b.example.org",
      "weight": 10
    },
    "primary": {
      "url": "https://a.example.org",
      "weight": 90
    }
  },
  "build": {
    "native": {
      "features": [
        "simd"
      ]
    }
  }
}
"#;
    assert_eq!(app().render(Format::Json).unwrap(), expected);
}

#[test]
fn canonical_json_sorts_keys_and_drops_whitespace() {
    let expected = r#"{"build":{"native":{"features":["simd"]}},"listen":"127.0.0.1:8080","log_level":"warn","note":null,"upstreams":{"backup":{"url":"https://b.example.org","weight":10},"primary":{"url":"https://a.example.org","weight":90}}}"#;
    assert_eq!(app().to_canonical_json().unwrap(), expected);
}

#[test]
fn canonical_json_sorts_keys_by_utf16_code_units() {
    let value = Value::Map(entries(&[
        ("\u{e9}", Value::Int(1)),
        ("\u{1f600}", Value::Int(2)),
        ("\u{ff61}", Value::Int(3)),
    ]));
    let text = value.to_canonical_json().unwrap();
    let keys: Vec<usize> = ["\u{e9}", "\u{1f600}", "\u{ff61}"]
        .iter()
        .map(|k| text.find(k).unwrap())
        .collect();
    assert!(keys[0] < keys[1] && keys[1] < keys[2], "{text}");
}

#[test]
fn json_escapes_control_characters() {
    let bell = char::from(7).to_string();
    let value = s(&format!("a\"b\\c\nd{bell}"));
    let escaped = format!("\"a\\\"b\\\\c\\nd{}u0007\"", '\\');
    assert_eq!(value.to_canonical_json().unwrap(), escaped);
}

#[test]
fn canonical_numbers_follow_ecmascript() {
    let cases = [
        (0.0, "0"),
        (-0.0, "0"),
        (1.0, "1"),
        (0.1, "0.1"),
        (-2.5, "-2.5"),
        (123_456.789, "123456.789"),
        (1e21, "1e+21"),
        (1e20, "100000000000000000000"),
        (1e-6, "0.000001"),
        (1e-7, "1e-7"),
        (1.5e-9, "1.5e-9"),
        (f64::MAX, "1.7976931348623157e+308"),
        (5e-324, "5e-324"),
    ];
    for (number, expected) in cases {
        assert_eq!(ecmascript_number(number), expected, "{number:?}");
    }
}

#[test]
fn toml_writes_scalars_before_tables_and_omits_none() {
    let expected = r#"listen = "127.0.0.1:8080"
log_level = "warn"

[upstreams.backup]
url = "https://b.example.org"
weight = 10

[upstreams.primary]
url = "https://a.example.org"
weight = 90

[build.native]
features = ["simd"]
"#;
    assert_eq!(app().render(Format::Toml).unwrap(), expected);
}

#[test]
fn toml_writes_lists_of_tables_as_arrays_of_tables() {
    let value = structure(
        "Root",
        &[
            (
                "models",
                Value::List(vec![
                    structure("Model", &[("id", s("a")), ("env", Value::Map(Vec::new()))]),
                    structure("Model", &[("id", s("b")), ("tags", Value::List(vec![]))]),
                ]),
            ),
            ("empty", Value::Map(Vec::new())),
            (
                "matrix",
                Value::List(vec![Value::List(vec![Value::Int(1)])]),
            ),
            ("odd key", Value::Float(0.5)),
        ],
    );
    let expected = r#"matrix = [[1]]
"odd key" = 0.5

[[models]]
id = "a"

[models.env]

[[models]]
id = "b"
tags = []

[empty]
"#;
    assert_eq!(value.render(Format::Toml).unwrap(), expected);
}

#[test]
fn toml_rejects_what_it_cannot_express() {
    let mixed = structure(
        "Root",
        &[(
            "items",
            Value::List(vec![Value::Int(1), structure("A", &[])]),
        )],
    );
    let error = mixed.render(Format::Toml).unwrap_err();
    assert_eq!(error.path, AttrPath::new(["items"]));
    assert!(error.message.contains("mixes tables"), "{error}");

    let holes = structure(
        "Root",
        &[(
            "deep",
            Value::Map(entries(&[("xs", Value::List(vec![Value::None]))])),
        )],
    );
    let error = holes.render(Format::Toml).unwrap_err();
    assert_eq!(error.path, AttrPath::new(["deep", "xs"]));

    assert!(Value::Int(1).render(Format::Toml).is_err());
}

#[test]
fn yaml_uses_block_style() {
    let expected = r#"listen: 127.0.0.1:8080
log_level: warn
note: null
upstreams:
  backup:
    url: https://b.example.org
    weight: 10
  primary:
    url: https://a.example.org
    weight: 90
build:
  native:
    features:
      - simd
"#;
    let rendered = app().render(Format::Yaml).unwrap();
    assert_eq!(rendered.replace('"', ""), expected);
    assert!(
        rendered.contains("listen: \"127.0.0.1:8080\""),
        "{rendered}"
    );
}

#[test]
fn yaml_quotes_strings_that_read_as_other_types() {
    for text in [
        "yes",
        "no",
        "on",
        "Off",
        "null",
        "~",
        "1.0",
        "12",
        "0x1f",
        "true",
        "",
        " lead",
        "a: b",
        "#c",
        "-",
        ".inf",
        "2001-12-14",
    ] {
        let rendered = s(text).render(Format::Yaml).unwrap();
        assert!(rendered.starts_with('"'), "{text:?} rendered as {rendered}");
    }
    for text in ["forge", "kernel-lts", "usr/bin", "hello world"] {
        assert_eq!(s(text).render(Format::Yaml).unwrap(), format!("{text}\n"));
    }
}

#[test]
fn yaml_nests_sequences_and_mappings() {
    let value = Value::List(vec![
        Value::List(vec![Value::Int(1), Value::Int(2)]),
        Value::Map(entries(&[("a", Value::Int(1)), ("b", Value::List(vec![]))])),
        Value::Float(1e-7),
        Value::Path {
            root: PathBuf::from("/etc"),
            rel: "fix.patch".to_owned(),
        },
    ]);
    let expected = "- - 1\n  - 2\n- a: 1\n  b: []\n- 1.0e-7\n- \"./fix.patch\"\n";
    assert_eq!(value.render(Format::Yaml).unwrap(), expected);
}

#[test]
fn canonical_json_keeps_large_integers_exact() {
    assert_eq!(
        Value::Int(9_007_199_254_740_993)
            .to_canonical_json()
            .unwrap(),
        "9007199254740993"
    );
    assert_eq!(
        Value::Int(i64::MAX).to_canonical_json().unwrap(),
        "9223372036854775807"
    );
    assert_eq!(
        Value::Int(i64::MIN).to_canonical_json().unwrap(),
        "-9223372036854775808"
    );
}

#[test]
fn byte_refusals_name_the_same_nested_path_in_every_format() {
    let bytes = Value::Variant {
        ty: "Part".into(),
        name: "file".into(),
        fields: Some(entries(&[("body", Value::Bytes(vec![0, 255]))])),
    };
    let value = structure(
        "Root",
        &[(
            "items",
            Value::Map(entries(&[(
                "key.\"\\",
                Value::List(vec![Value::None, bytes]),
            )])),
        )],
    );
    let error = value.to_canonical_json().unwrap_err();
    assert_eq!(
        error.path,
        AttrPath::new(["items", "key.\"\\", "1", "file", "body"])
    );
    assert!(
        error
            .to_string()
            .contains(r#"items."key.\"\\".1.file.body"#)
    );
    assert!(error.message.contains("Bytes"));
    for format in [Format::Json, Format::Yaml, Format::Toml] {
        assert_eq!(value.render(format).unwrap_err(), error);
    }
}

#[test]
fn deeply_nested_bytes_are_refused_without_recursing() {
    let value = (0..10_000).fold(Value::Bytes(vec![]), |child, _| Value::List(vec![child]));
    let error = value.to_canonical_json().unwrap_err();
    value.drop_deep();
    assert_eq!(error.path.keys().len(), 10_000);
}

fn byte_schema(schema: &str, body: &str) -> crate::Checked {
    let mut host = crate::Host::new(crate::MemoryLoader::new().with_file("app/input.stav", body));
    host.prelude.push(crate::Source::new("schema.stav", schema));
    let spec = crate::RootSpec::new(
        "Root",
        vec!["app/input.stav".into()],
        vec![crate::ImportRoot::new("app")],
    );
    crate::check(&host, &spec).unwrap()
}

#[test]
fn checked_byte_fields_and_overrides_round_trip_in_canonical_form() {
    let schema = r#"
        struct Root {
            bytes: Bytes = b"default"
            maybe: Option<Bytes>
            dynamic: Data
            items: Map<Str, List<Bytes>>
        }
    "#;
    let body = r#"
        bytes = b64"eA=="
        maybe = b""
        dynamic = exact({ "a" = [b"\xff"] })
        items = exact({ "k" = [b"\x00\xff\x80", b"abc"] })
    "#;
    let checked = byte_schema(schema, body);
    let limits = crate::Limits::default();
    let dest = std::path::Path::new("app/out.stav");
    let value = checked.eval(&limits).unwrap();
    let source = checked
        .render_stav(dest, value.value(), &limits, crate::Edition::FIRST)
        .unwrap();
    assert!(source.contains(r#"= b"x""#), "{source}");
    assert!(source.contains(r#"b64"AP+A""#), "{source}");
    assert_eq!(crate::format(&source).unwrap(), source);
    let checked = byte_schema(schema, &source);
    let reread = checked.eval(&limits).unwrap();
    assert_eq!(reread.value(), value.value());
    assert_eq!(
        checked
            .render_stav(dest, reread.value(), &limits, crate::Edition::FIRST)
            .unwrap(),
        source
    );
}

#[test]
fn source_limits_name_the_field_including_alignment_and_closing_delimiters() {
    let checked = byte_schema(
        "struct Root { a: Bytes, second: List<Bytes>, after: Option<Int> }",
        "",
    );
    let dest = std::path::Path::new("app/out.stav");
    // The compact form fits. Alignment and the broken list push the second field over.
    let value = structure(
        "Root",
        &[
            ("a", Value::Bytes(vec![b'x'; crate::MAX_SOURCE_LEN - 160])),
            ("second", Value::List(vec![Value::Bytes(vec![b'x'; 124])])),
            ("after", Value::None),
        ],
    );
    let errors = checked
        .render_stav(
            dest,
            &value,
            &crate::Limits::default(),
            crate::Edition::FIRST,
        )
        .unwrap_err();
    let diagnostic = &errors.iter().next().unwrap().diagnostic;
    assert_eq!(diagnostic.code, "E0807");
    assert!(diagnostic.message.contains("Root.second"), "{errors}");
    assert!(
        diagnostic
            .message
            .contains(&crate::MAX_SOURCE_LEN.to_string()),
        "{errors}"
    );
}

#[test]
fn oversized_text_reports_the_field_and_limit_with_bytes_in_either_order() {
    for bytes_first in [false, true] {
        let bytes = ("chunks".into(), Value::List(vec![Value::Bytes(vec![])]));
        let text = (
            "lines".into(),
            Value::List(vec![Value::Str("x".repeat(crate::MAX_SOURCE_LEN))]),
        );
        let (schema, fields) = if bytes_first {
            (
                "struct Root { chunks: List<Bytes>, lines: List<Str> }",
                vec![bytes, text],
            )
        } else {
            (
                "struct Root { lines: List<Str>, chunks: List<Bytes> }",
                vec![text, bytes],
            )
        };
        let value = Value::Struct {
            name: "Root".into(),
            fields,
        };
        let errors = byte_schema(schema, "")
            .render_stav(
                std::path::Path::new("app/out.stav"),
                &value,
                &crate::Limits::default(),
                crate::Edition::FIRST,
            )
            .unwrap_err();
        let diagnostic = &errors.iter().next().unwrap().diagnostic;
        assert_eq!(diagnostic.code, "E0807");
        assert!(diagnostic.message.contains("Root.lines"), "{errors}");
        assert!(diagnostic.message.contains("4194304"), "{errors}");
    }
}

#[test]
fn final_newline_counts_toward_the_byte_field_limit() {
    let checked = byte_schema("struct Root { body: Bytes }", "");
    let dest = std::path::Path::new("app/out.stav");
    let value = structure(
        "Root",
        &[(
            "body",
            Value::Bytes(vec![b'x'; crate::MAX_SOURCE_LEN - r#"body = b"""#.len()]),
        )],
    );
    let errors = checked
        .render_stav(
            dest,
            &value,
            &crate::Limits::default(),
            crate::Edition::FIRST,
        )
        .unwrap_err();
    assert!(errors.to_string().contains("Root.body"), "{errors}");
    assert!(
        errors
            .to_string()
            .contains(&crate::MAX_SOURCE_LEN.to_string()),
        "{errors}"
    );
}
