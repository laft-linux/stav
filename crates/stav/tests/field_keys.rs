//! Fields that have a different key in the evaluated struct or are hidden.

use serde::Deserialize;
use stav::{
    AttrPath, Format, Host, HostModule, HostValues, ImportRoot, Limits, MemoryLoader, Priority,
    RootSpec, Value, check,
};

const SOURCE: &str = "struct Headers {\n  \
                      hidden base: Str = \"https://example.org\"\n  \
                      content_type: Str as \"Content-Type\" = \"text/plain\"\n  \
                      url: Str = \"#{self.base}/index.html\"\n  \
                      check self.base != \"\" : \"a base is needed\"\n\
                      }\n\
                      struct Empty { hidden only: Int = 1 }\n\
                      struct Root { headers: Headers, more: List<Headers> = [Headers {}], empty: Empty = Empty {} }\n\
                      headers.content_type = \"application/json\"\n";

fn root() -> RootSpec {
    RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    )
}

fn host() -> Host {
    Host::new(MemoryLoader::new().with_file("app/main.stav", SOURCE))
}

fn errors(diagnostics: &stav::Diagnostics) -> Vec<String> {
    diagnostics
        .iter()
        .map(|d| format!("{} {}", d.diagnostic.code, d.diagnostic.message))
        .collect()
}

#[test]
fn a_key_replaces_the_name_in_every_format() {
    let evaluated = check(&host(), &root())
        .expect("the program checks")
        .eval(&Limits::default())
        .expect("it evaluates");
    let json = evaluated.render(Format::Json).expect("JSON renders");
    assert_eq!(
        json.trim_end(),
        r#"{
  "headers": {
    "Content-Type": "application/json",
    "url": "https://example.org/index.html"
  },
  "more": [
    {
      "Content-Type": "text/plain",
      "url": "https://example.org/index.html"
    }
  ],
  "empty": {}
}"#
    );
    let toml = evaluated.render(Format::Toml).expect("TOML renders");
    assert_eq!(
        toml,
        "[headers]\n\
         Content-Type = \"application/json\"\n\
         url = \"https://example.org/index.html\"\n\
         \n\
         [[more]]\n\
         Content-Type = \"text/plain\"\n\
         url = \"https://example.org/index.html\"\n\
         \n\
         [empty]\n"
    );
    let yaml = evaluated.render(Format::Yaml).expect("YAML renders");
    assert!(yaml.contains("Content-Type: application/json"), "{yaml}");
    assert!(yaml.contains("empty: {}"), "{yaml}");
    for text in [
        json.as_str(),
        toml.as_str(),
        yaml.as_str(),
        &evaluated.to_canonical_json().unwrap(),
    ] {
        assert!(!text.contains("content_type"), "{text}");
        assert!(!text.contains("base"), "{text}");
        assert!(!text.contains("only"), "{text}");
    }
    assert_eq!(
        evaluated.to_canonical_json().unwrap(),
        r#"{"empty":{},"headers":{"Content-Type":"application/json","url":"https://example.org/index.html"},"more":[{"Content-Type":"text/plain","url":"https://example.org/index.html"}]}"#
    );
}

#[test]
fn paths_name_a_field_by_its_name() {
    let evaluated = check(&host(), &root())
        .expect("the program checks")
        .eval(&Limits::default())
        .expect("it evaluates");
    let headers = AttrPath::new(["headers"]);
    let content_type = headers.join("content_type");
    assert_eq!(
        evaluated
            .value_at(&content_type)
            .expect("the path resolves"),
        &Value::Str("application/json".to_owned())
    );
    assert_eq!(
        evaluated
            .render_at(&content_type, Format::Json)
            .expect("a string renders"),
        "\"application/json\"\n"
    );
    assert_eq!(evaluated.priority(&content_type), Some(Priority::Plain));
    assert!(!evaluated.spans(&content_type).is_empty());
    assert!(
        !evaluated
            .spans(&AttrPath::new(["more", "0", "content_type"]))
            .is_empty()
    );
    let headers_value = evaluated.value_at(&headers).expect("the headers");
    assert_eq!(
        headers_value.get("Content-Type"),
        Some(&Value::Str("application/json".to_owned()))
    );
    assert_eq!(
        errors(
            &evaluated
                .value_at(&headers.join("Content-Type"))
                .expect_err("a path uses the name")
        ),
        ["E0805 there is no attribute `headers.Content-Type`"]
    );
}

#[test]
fn a_hidden_field_is_in_no_value() {
    let checked = check(&host(), &root()).expect("the program checks");
    let evaluated = checked.eval(&Limits::default()).expect("it evaluates");
    let base = AttrPath::new(["headers", "base"]);
    let read = evaluated.value_at(&base).expect_err("the field is hidden");
    assert_eq!(errors(&read), ["E0805 `headers.base` names a hidden field"]);
    insta::assert_snapshot!(read.to_string());
    let selected = checked
        .eval_selected(
            &Limits::default(),
            &HostValues::new(),
            std::slice::from_ref(&base),
        )
        .expect_err("a hidden field cannot be selected");
    assert_eq!(
        errors(&selected),
        ["E0805 `headers.base` names a hidden field"]
    );
    insta::assert_snapshot!(selected.to_string());
    assert!(
        evaluated
            .value()
            .at(&AttrPath::new(["headers"]))
            .expect("the headers")
            .get("base")
            .is_none()
    );
    assert!(!evaluated.spans(&base).is_empty());
    assert_eq!(evaluated.priority(&base), Some(Priority::Declared));
}

#[test]
fn a_selected_evaluation_writes_keys_and_leaves_hidden_fields_out() {
    let checked = check(&host(), &root()).expect("the program checks");
    let evaluated = checked
        .eval_selected(
            &Limits::default(),
            &HostValues::new(),
            &[AttrPath::new(["headers", "url"])],
        )
        .expect("it evaluates");
    assert_eq!(
        evaluated.to_canonical_json().unwrap(),
        r#"{"headers":{"url":"https://example.org/index.html"}}"#
    );
}

#[test]
fn host_conversion_reads_keys_and_no_hidden_field() {
    #[derive(Debug, Deserialize, PartialEq)]
    struct Headers {
        #[serde(rename = "Content-Type")]
        content_type: String,
        url: String,
    }
    let evaluated = check(&host(), &root())
        .expect("the program checks")
        .eval(&Limits::default())
        .expect("it evaluates");
    let headers: Headers = evaluated
        .get(&AttrPath::new(["headers"]))
        .expect("the path resolves");
    assert_eq!(
        headers,
        Headers {
            content_type: "application/json".to_owned(),
            url: "https://example.org/index.html".to_owned(),
        }
    );
    assert!(
        evaluated
            .get::<Headers>(&AttrPath::new(["headers", "base"]))
            .is_err()
    );
}

#[test]
fn a_host_value_names_fields_as_they_are_written() {
    let main = "import \"build/headers\" as supplied\n\
                struct Root { headers: supplied.Headers = supplied.value }\n";
    let module = "struct Headers {\n  \
                  hidden base: Str\n  \
                  content_type: Str as \"Content-Type\"\n\
                  }\n\
                  let value: Headers = Headers { base = \"a\", content_type = \"b\" }\n";
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", main));
    host.host_modules.push(HostModule {
        path: "build/headers".to_owned(),
        source: module.to_owned(),
    });
    let values = HostValues::new().with(
        "build/headers",
        "value",
        Value::Struct {
            name: "Headers".to_owned(),
            fields: vec![
                ("base".to_owned(), Value::Str("b".to_owned())),
                ("content_type".to_owned(), Value::Str("c".to_owned())),
            ],
        },
    );
    let evaluated = check(&host, &root())
        .expect("the program checks")
        .eval_with(&Limits::default(), &values)
        .expect("it evaluates");
    assert_eq!(
        evaluated.to_canonical_json().unwrap(),
        r#"{"headers":{"Content-Type":"c"}}"#
    );
}

#[test]
fn the_schema_lists_keys_and_hidden_fields() {
    let schema = check(&host(), &root())
        .expect("the program checks")
        .schema();
    let fields: Vec<(&str, Option<&str>, bool)> = schema.structs[0]
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.key.as_deref(), f.hidden))
        .collect();
    assert_eq!(
        fields,
        [
            ("base", None, true),
            ("content_type", Some("Content-Type"), false),
            ("url", None, false),
        ]
    );
    assert!(schema.structs[1].fields[0].hidden);
}

#[test]
fn structs_of_the_same_name_keep_their_paths() {
    let main = "import \"./a.stav\" as a\n\
                import \"./b.stav\" as b\n\
                struct Root { x: a.Pair = a.Pair {}, y: b.Pair = b.Pair {} }\n";
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file(
            "app/a.stav",
            "struct Pair { first: Int as \"A\" = 1, second: Int = 2 }\n",
        )
        .with_file(
            "app/b.stav",
            "struct Pair { first: Int = 3, third: Int = 4 }\n",
        );
    let host = Host::new(loader);
    let evaluated = check(&host, &root())
        .expect("the program checks")
        .eval(&Limits::default())
        .expect("it evaluates");
    let value = |path: &[&str]| match evaluated.value_at(&AttrPath::new(path.iter().copied())) {
        Ok(value) => Ok(value.clone()),
        Err(diagnostics) => Err(errors(&diagnostics).join("; ")),
    };
    assert_eq!(value(&["x", "second"]), Ok(Value::Int(2)));
    assert_eq!(value(&["y", "first"]), Ok(Value::Int(3)));
    assert_eq!(value(&["y", "third"]), Ok(Value::Int(4)));
    let missing = |path: &str| Err(format!("E0805 there is no attribute `{path}`"));
    // The two structs are told apart by nothing in the value, so a field
    // they output differently is looked up as written.
    assert_eq!(value(&["x", "first"]), missing("x.first"));
    assert_eq!(value(&["x", "A"]), missing("x.A"));
    assert_eq!(value(&["x", "third"]), missing("x.third"));
}

#[test]
fn a_path_through_a_hidden_field_names_it() {
    let source = "struct Inner { x: Int = 1 }\n\
                  struct Root { hidden inner: Inner = Inner {} }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let evaluated = check(&host, &root())
        .expect("the program checks")
        .eval(&Limits::default())
        .expect("it evaluates");
    let inner = AttrPath::new(["inner", "x"]);
    assert_eq!(
        errors(
            &evaluated
                .value_at(&inner)
                .expect_err("the path enters a hidden field")
        ),
        ["E0805 `inner.x` names a hidden field"]
    );
    assert!(!evaluated.spans(&inner).is_empty());
    assert_eq!(evaluated.priority(&inner), Some(Priority::Declared));
}

#[test]
fn paths_go_through_a_renamed_field() {
    let source = "struct Inner { x: Int = 1 }\n\
                  struct Outer { inner: Inner as \"Inner Key\" = Inner {} }\n\
                  struct Root { outer: Outer as \"Outer Key\" = Outer {} }\n\
                  outer.inner.x = 5\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let evaluated = check(&host, &root())
        .expect("the program checks")
        .eval(&Limits::default())
        .expect("it evaluates");
    let outer = AttrPath::new(["outer"]);
    let x = outer.join("inner").join("x");
    assert_eq!(evaluated.get::<u8>(&x).expect("the path resolves"), 5);
    assert_eq!(evaluated.priority(&x), Some(Priority::Plain));
    assert_eq!(
        evaluated.spans(&x).len(),
        2,
        "the spans of the declared default and of the statement that sets the field"
    );
    assert_eq!(
        evaluated
            .render_at(&outer, Format::Toml)
            .expect("TOML renders"),
        "[\"Inner Key\"]\nx = 5\n"
    );
    assert_eq!(
        errors(
            &evaluated
                .value_at(&AttrPath::new(["outer", "Inner Key"]))
                .expect_err("a key is no name")
        ),
        ["E0805 there is no attribute `outer.\"Inner Key\"`"]
    );
}

#[test]
fn toml_list_errors_point_to_the_renamed_field() {
    let source = r#"struct Root { values: List<Option<Int>> as "entries", entries: Int as "count" }
entries = 1
values = [none]
"#;
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let evaluated = check(&host, &root())
        .expect("the renamed fields check")
        .eval(&Limits::default())
        .expect("the list evaluates");
    let diagnostics = evaluated
        .render(Format::Toml)
        .expect_err("TOML rejects none in a list");
    let error = diagnostics.iter().next().expect("a render diagnostic");
    assert_eq!(error.diagnostic.code, "E0804");
    assert!(
        error
            .diagnostic
            .message
            .contains("cannot render `entries` as TOML")
    );
    assert_eq!(&source[error.diagnostic.span.range()], "[none]");
}

#[test]
fn render_errors_find_both_renames_of_a_same_named_imported_struct() {
    let main = r#"import "./a.stav" as a
import "./b.stav" as b
struct Root { left: a.Packet = a.Packet {}, right: b.Packet = b.Packet {} }
"#;
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file(
            "app/a.stav",
            r#"struct Packet { payload: Bytes as "Wire.A" = b"a" }"#,
        )
        .with_file(
            "app/b.stav",
            r#"fn make() -> Map<Str, Bytes> = { nested = b"b" }
struct Packet { payload: Map<Str, Bytes> as "Wire.B" = make() }"#,
        );
    let evaluated = check(&Host::new(loader), &root())
        .unwrap()
        .eval(&Limits::default())
        .unwrap();
    for (field, output_path, file, expression) in [
        ("left", r#"`left."Wire.A"`"#, "app/a.stav", r#"b"a""#),
        (
            "right",
            r#"`right."Wire.B".nested`"#,
            "app/b.stav",
            "make()",
        ),
    ] {
        let path = AttrPath::new([field]);
        for diagnostics in [
            evaluated.render_at(&path, Format::Json).unwrap_err(),
            evaluated.render_canonical_at(&path).unwrap_err(),
        ] {
            let error = diagnostics.iter().next().unwrap();
            assert_eq!(error.diagnostic.code, "E0804");
            assert!(error.diagnostic.message.contains(output_path));
            let id = error.file.expect("the contributing file");
            assert_eq!(diagnostics.file_name(id), Some(file));
            assert_eq!(
                &diagnostics.source(id).unwrap()[error.diagnostic.span.range()],
                expression
            );
        }
    }
}

#[test]
fn an_ambiguous_output_key_does_not_point_at_a_different_field() {
    let main = r#"import "./a.stav" as a
import "./b.stav" as b
struct Root { left: a.Packet, right: b.Packet }
left.raw = "other field"
left.payload = b"a"
right.raw = b"b"
"#;
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file(
            "app/a.stav",
            r#"struct Packet { payload: Bytes as "raw", raw: Str as "text" }"#,
        )
        .with_file("app/b.stav", "struct Packet { raw: Bytes }");
    let evaluated = check(&Host::new(loader), &root())
        .unwrap()
        .eval(&Limits::default())
        .unwrap();
    for selection in [AttrPath::root(), AttrPath::new(["left", "raw"])] {
        let diagnostics = evaluated.render_at(&selection, Format::Json).unwrap_err();
        let error = diagnostics.iter().next().unwrap();
        assert_eq!(error.diagnostic.code, "E0804");
        assert!(error.diagnostic.message.contains("`left.raw`"));
        if let Some(file) = error.file {
            assert_eq!(
                &diagnostics.source(file).unwrap()[error.diagnostic.span.range()],
                r#"b"a""#
            );
        }
    }
}
