//! Byte values across source, evaluation and host boundaries.

use std::path::Path;

use serde::Deserialize;
use stav::{
    Arg, AttrPath, CallOptions, Checked, Diagnostics, Edition, Format, Host, HostModule,
    HostValues, ImportRoot, Limits, MAX_SOURCE_LEN, MemoryLoader, Param, RootSpec, Signature,
    Source, Value,
};

const SCHEMA: &str = "struct Root { payload: Bytes }";
const MIB: usize = 1024 * 1024;

fn check(schema: &str, body: &str) -> Result<Checked, Diagnostics> {
    let mut host = Host::new(MemoryLoader::new().with_file("app/in.stav", body));
    host.prelude.push(Source::new("schema.stav", schema));
    let root = RootSpec::new(
        "Root",
        vec!["app/in.stav".into()],
        vec![ImportRoot::new("app")],
    );
    stav::check(&host, &root)
}

fn success<T>(result: Result<T, Diagnostics>) -> T {
    result.unwrap_or_else(|errors| panic!("{errors}"))
}

fn evaluate(schema: &str, body: &str) -> stav::Evaluated {
    success(success(check(schema, body)).eval(&Limits::default()))
}

fn render(checked: &Checked, value: &Value) -> Result<String, Diagnostics> {
    checked.render_stav(
        Path::new("app/out.stav"),
        value,
        &Limits::default(),
        Edition::FIRST,
    )
}

fn round_trip(schema: &str, body: &str, bytes: &[u8]) -> String {
    let checked = success(check(schema, body));
    let initial = success(checked.eval(&Limits::default()));
    assert!(
        matches!(initial.value().get("payload"), Some(Value::Bytes(actual)) if actual == bytes),
        "literal changed a payload of {} bytes",
        bytes.len()
    );
    let source = success(render(&checked, initial.value()));
    assert!(
        stav::format(&source).expect("rendered source formats") == source,
        "formatter changed the document"
    );
    let reread = success(check(schema, &source));
    let value = success(reread.eval(&Limits::default()));
    assert!(
        value.value() == initial.value(),
        "rereading changed the value"
    );
    assert!(
        success(render(&reread, value.value())) == source,
        "rerendering changed the source"
    );
    source
}

fn render_payload(
    schema: &str,
    mut fields: Vec<(String, Value)>,
    bytes: &[u8],
) -> Result<String, Diagnostics> {
    fields.push(("payload".into(), Value::Bytes(bytes.to_vec())));
    render(
        &success(check(schema, "")),
        &Value::Struct {
            name: "Root".into(),
            fields,
        },
    )
}

fn round_trip_payload(bytes: &[u8]) {
    let body = success(render_payload(SCHEMA, vec![], bytes));
    assert!(round_trip(SCHEMA, &body, bytes) == body);
}

#[test]
fn empty_single_and_mixed_bytes_round_trip() {
    round_trip_payload(&[]);
    for byte in 0..=255 {
        round_trip_payload(&[byte]);
    }
    round_trip_payload(&(0..=255).collect::<Vec<_>>());
}

#[test]
fn schema_and_formatter_choose_the_same_shortest_literal() {
    for (bytes, input, canonical) in [
        (&b"abc"[..], r#"b64"YWJj""#, r#"b"abc""#),
        (&[0, 255][..], r#"b"\x00\xFF""#, r#"b64"AP8=""#),
        (&[b'a', b'b', 255][..], r#"b64"YWL/""#, r#"b"ab\xff""#),
    ] {
        let body = format!("payload = {input}\n");
        let expected = format!("payload = {canonical}\n");
        assert_eq!(stav::format(&body).unwrap(), expected);
        assert_eq!(round_trip(SCHEMA, &body, bytes), expected);
    }
}

#[test]
fn mebibyte_payloads_round_trip() {
    let mut random = vec![0; MIB];
    blake3::Hasher::new().finalize_xof().fill(&mut random);
    round_trip_payload(&random);
    for byte in [0, b'"', b'\\'] {
        round_trip_payload(&vec![byte; MIB]);
    }
}

#[test]
fn the_last_fitting_payload_includes_the_whole_document() {
    let schema = "struct Root { version: Int, payload: Bytes }";
    let overhead = "version = 1\npayload = b64\"\"\n".len();
    let last = (MAX_SOURCE_LEN - overhead) / 4 * 3;
    let render_versioned =
        |bytes: &[u8]| render_payload(schema, vec![("version".into(), Value::Int(1))], bytes);
    let mut bytes = vec![0; last];
    let body = success(render_versioned(&bytes));
    assert_eq!(body.len(), MAX_SOURCE_LEN);
    assert!(round_trip(schema, &body, &bytes) == body);

    bytes.push(0);
    let Err(errors) = render_versioned(&bytes) else {
        panic!("one more byte exceeds the source limit");
    };
    let limit = MAX_SOURCE_LEN.to_string();
    assert!(
        errors.iter().any(|item| {
            let message = &item.diagnostic.message;
            item.diagnostic.code == "E0807"
                && message.contains("payload")
                && (message.contains(&limit) || message.contains("4 MiB"))
        }),
        "{errors}"
    );
}

#[test]
fn bytes_are_distinct_from_text() {
    for (ty, value) in [("Str", r#"b"text""#), ("Bytes", r#""text""#)] {
        let errors = check(
            &format!("struct Root {{ payload: {ty} }}"),
            &format!("payload = {value}"),
        )
        .unwrap_err();
        assert!(
            errors.iter().any(|e| e.diagnostic.code == "E0401"
                && e.diagnostic.message.contains("Bytes")
                && e.diagnostic.message.contains("Str")),
            "{errors}"
        );
    }
}

#[test]
fn utf8_conversions_preserve_text_and_return_a_typed_error() {
    let root = evaluate(
        "struct Root { encoded: Bytes, valid: Result<Str, Str>, invalid: Result<Str, Str> }",
        "encoded = encodeUtf8(\"é\")\nvalid = decodeUtf8(b64\"w6k=\")\ninvalid = decodeUtf8(b\"\\xff\")",
    );
    let root = root.value();
    assert_eq!(root.get("encoded"), Some(&Value::Bytes(vec![0xc3, 0xa9])));
    assert_eq!(
        root.at(&AttrPath::new(["valid", "ok", "value"])),
        Some(&Value::Str("é".into()))
    );
    assert!(
        matches!(root.at(&AttrPath::new(["invalid", "err", "error"])), Some(Value::Str(message)) if !message.is_empty())
    );
}

#[test]
fn byte_operations_use_byte_offsets_and_compare_contents() {
    let root = evaluate(
        "struct Root { checks: List<Bool> }",
        r#"let bytes = b"\x00" ++ encodeUtf8("é")
checks = [len(bytes) == 3, bytes[..2] == b"\x00\xc3", bytes[1..] == b64"w6k=",
          bytes[1..2] == b"\xc3", bytes[..] == bytes, bytes[3..3] == b"", bytes != b"abc"]"#,
    );
    assert_eq!(
        root.value().get("checks"),
        Some(&Value::List(vec![Value::Bool(true); 7]))
    );
    let checked = success(check(SCHEMA, r#"payload = b"a"[..2]"#));
    let errors = checked.eval(&Limits::default()).unwrap_err();
    assert!(
        errors.iter().any(|e| e.diagnostic.code == "E0604"),
        "{errors}"
    );
}

#[test]
fn a_host_field_receives_bytes_through_data() {
    #[derive(Deserialize)]
    struct Packet {
        payload: Vec<u8>,
    }
    let root = evaluate("struct Root { payload: Data }", r#"payload = b"\xff\x00""#);
    let packet: Packet = success(root.get(&AttrPath::root()));
    assert_eq!(packet.payload, [255, 0]);
    assert_eq!(
        round_trip("struct Root { payload: Data }", r#"payload = b"A""#, b"A"),
        "payload = exact(b\"A\")\n"
    );
}

#[test]
fn an_in_memory_bytes_argument_can_exceed_the_source_limit() {
    let checked = success(check(
        "struct Root {}",
        "fn count(payload: Bytes) -> Int = len(payload)",
    ));
    let program = success(checked.prepare(&Limits::default()));
    let count = program.function::<(Box<[u8]>,), i64>("count").unwrap();
    let size = MAX_SOURCE_LEN + 1;
    let found = success(count.call(&CallOptions::default(), (vec![0; size].into_boxed_slice(),)));
    assert_eq!(found, size as i64);
}

#[test]
fn selected_fields_charge_one_copy_of_each_outermost_value() {
    fn program(payload: &str) -> Checked {
        success(check(
            "struct Packet { field: Bytes, hidden private: Bytes }\n\
             struct Root { packet: Packet, other: Bytes }",
            &format!(
                "let shared = b\"{payload}\"\n\
                 packet = force(Packet {{ field = shared, private = shared }})\n\
                 other = force(shared)"
            ),
        ))
    }

    let select = |checked: &Checked, paths: &[AttrPath], budget| {
        let mut limits = Limits::default();
        limits.value_bytes = budget;
        checked.eval_selected(&limits, &HostValues::new(), paths)
    };
    let empty = program("");
    let payload = "x".repeat(4096);
    let checked = program(&payload);
    let packet = AttrPath::new(["packet"]);
    let field = packet.join("field");
    let other = AttrPath::new(["other"]);
    for (paths, copies) in [
        (vec![field.clone(), field.clone()], 1),
        (vec![packet.clone(), field.clone()], 2),
        (vec![field.clone(), packet.clone()], 2),
        (vec![field.clone(), other.clone()], 2),
    ] {
        // The empty payload measures the fixed cost. Its nonempty counterpart
        // adds the shared literal once and one payload for each field of the
        // selected values, with the hidden ones.
        let (mut low, mut high) = (0, 4096);
        while low < high {
            let mid = low + (high - low) / 2;
            if select(&empty, &paths, mid).is_ok() {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        success(select(&empty, &paths, low));
        let budget = low + (1 + copies) * payload.len() as u64;
        let selected = success(select(&checked, &paths, budget));
        let bytes = Value::Bytes(payload.as_bytes().to_vec());
        assert_eq!(selected.value().at(&field), Some(&bytes));
        assert_eq!(selected.value().at(&packet.join("private")), None);
        assert_eq!(
            selected.value().at(&other),
            paths.contains(&other).then_some(&bytes)
        );
        let errors = select(&checked, &paths, budget - 1).unwrap_err();
        assert_eq!(
            errors.iter().next().unwrap().diagnostic.code,
            "E0612",
            "{errors}"
        );
    }
}

#[test]
fn host_data_arguments_reject_bytes_only_beneath_sets() {
    let checked = success(check(
        "struct Root {}",
        "fn echo(input: Data) -> Data = input",
    ));
    let program = success(checked.prepare(&Limits::default()));
    let echo = program
        .function_dyn(
            "echo",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .unwrap();
    let call = |value| echo.call(&CallOptions::default(), vec![Arg::Value(value)]);
    let bytes = Value::Bytes(vec![0xff, 0]);
    let nested = Value::Map(vec![("payload".into(), Value::List(vec![bytes.clone()]))]);
    for (value, path) in [
        (Value::Set(vec![bytes.clone()]), "0"),
        (Value::List(vec![Value::Set(vec![nested])]), "0.0.payload.0"),
    ] {
        let errors = call(value).unwrap_err();
        let diagnostic = &errors.iter().next().unwrap().diagnostic;
        assert_eq!(diagnostic.code, "E0824", "{errors}");
        assert!(
            diagnostic.message.contains(&format!("at `{path}`")),
            "{errors}"
        );
        assert!(
            diagnostic
                .message
                .contains("a set element cannot contain `Bytes`"),
            "{errors}"
        );
    }
    let item = |n| Value::List(vec![Value::Int(n)]);
    let value = |set| Value::List(vec![Value::Set(set), Value::List(vec![bytes.clone()])]);
    assert_eq!(
        call(value(vec![item(2), item(1), item(2)])).unwrap(),
        value(vec![item(1), item(2)])
    );
}

#[test]
fn host_data_inputs_reject_set_bytes_before_copying_the_buffers() {
    let source = "import \"host/input\" as input\nstruct Root { payload: Data = input.payload }";
    let mut host = Host::new(MemoryLoader::new().with_file("app/in.stav", source));
    host.host_modules.push(HostModule {
        path: "host/input".into(),
        source: "let payload: Data = 0".into(),
    });
    let root = RootSpec::new(
        "Root",
        vec!["app/in.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = success(stav::check(&host, &root));
    let mut limits = Limits::default();
    limits.value_bytes = 64 * 1024;
    let element = |last| {
        let mut buf = vec![0; MIB];
        buf[MIB - 1] = last;
        Value::Map(vec![("chunk".into(), Value::List(vec![Value::Bytes(buf)]))])
    };
    let values = HostValues::new().with(
        "host/input",
        "payload",
        Value::Set(vec![element(0), element(1)]),
    );
    let errors = checked.eval_with(&limits, &values).unwrap_err();
    let diagnostic = &errors.iter().next().unwrap().diagnostic;
    assert_eq!(diagnostic.code, "E0614", "{errors}");
    assert!(
        diagnostic
            .message
            .contains("a set element cannot contain `Bytes`"),
        "{errors}"
    );
}

#[test]
fn every_non_stav_output_identifies_the_same_nested_byte_field() {
    let schema = "struct Chunk { payload: Bytes }\nstruct Root { groups: Map<Str, List<Chunk>> }";
    let body = r#"let entries = { "key.\"x" = [Chunk { payload = b"\xff" }] }
groups = entries"#;
    let root = evaluate(schema, body);
    let refusal = root.value().to_canonical_json().unwrap_err();
    let path = AttrPath::new(["groups", "key.\"x", "0", "payload"]);
    assert_eq!(refusal.path, path);
    assert!(refusal.message.contains("Bytes"), "{refusal}");
    assert_eq!(root.to_canonical_json().unwrap_err(), refusal);
    for format in [Format::Json, Format::Yaml, Format::Toml] {
        assert_eq!(root.value().render(format).unwrap_err(), refusal);
        let errors = root.render(format).unwrap_err();
        assert!(
            errors.iter().any(|e| e.diagnostic.code == "E0804"
                && e.diagnostic.message.contains(&path.to_string())
                && e.diagnostic.message.contains(&refusal.message)),
            "{errors}"
        );
    }
    let body = format!("{body}\nlet encoded = toJson(Root {{ groups = entries }})");
    let checked = success(check(schema, &body));
    let errors = checked.eval(&Limits::default()).unwrap_err();
    assert!(
        errors.iter().any(|e| e.diagnostic.code == "E0620"
            && e.diagnostic.message.contains(&path.to_string())
            && e.diagnostic.message.contains(&refusal.message)),
        "{errors}"
    );
}
