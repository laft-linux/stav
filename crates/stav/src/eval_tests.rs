//! Tests for the limits of an evaluation.

use super::{Limits, NO_GROW_DEPTH, effective_depth};
use crate::call::{CallOptions, CancelToken};

fn limits(depth: u32) -> Limits {
    Limits {
        depth,
        ..Limits::default()
    }
}

#[test]
fn a_stack_that_cannot_grow_clamps_the_depth_limit() {
    assert_eq!(effective_depth(limits(1000), Some(8 * 1024 * 1024)), 1000);
    assert_eq!(effective_depth(limits(1000), None), NO_GROW_DEPTH);
    assert_eq!(effective_depth(limits(100), None), 100);
}

fn bytes_program(source: &str) -> Result<crate::Checked, crate::Diagnostics> {
    let host = crate::Host::new(crate::MemoryLoader::new().with_file("app/main.stav", source));
    let root = crate::RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![crate::ImportRoot::new("app")],
    );
    crate::check(&host, &root)
}

#[test]
fn shared_bytes_are_charged_for_each_owned_copy() {
    let source = format!(
        "let blob = b\"{}\"\nlet group = [blob, blob, blob, blob]\nstruct Root {{ groups: List<List<Bytes>> = [group, group] }}",
        "x".repeat(256)
    );
    let checked = bytes_program(&source).unwrap();
    let small = Limits {
        value_bytes: 1500,
        ..Limits::default()
    };
    for error in [
        checked.eval(&small).unwrap_err(),
        checked.prepare(&small).unwrap_err(),
    ] {
        assert!(
            error.iter().any(|e| e.diagnostic.code == "E0612"),
            "{error}"
        );
    }
}

#[test]
fn frozen_bytes_pass_through_typed_host_functions() {
    use crate::{CallOptions, HostBuilder, HostFn, ImportRoot, MemoryLoader, RootSpec};
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        r#"
import "ns/data" as data
let prefix = b"\xff"
fn joined(suffix: Bytes) -> Bytes = data.echo(prefix ++ suffix)
"#,
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/data")
        .function("echo", HostFn::new(|payload: Box<[u8]>| Ok(payload)));
    let host = builder.build().unwrap();
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let program = crate::check(&host, &root)
        .unwrap()
        .prepare(&Limits::default())
        .unwrap();
    let joined = program
        .function::<(Box<[u8]>,), Box<[u8]>>("joined")
        .unwrap();
    assert_eq!(
        &*joined
            .call(&CallOptions::default(), (Box::from([0, 128]),))
            .unwrap(),
        &[255, 0, 128]
    );
    assert!(program.function::<(Vec<u8>,), Box<[u8]>>("joined").is_err());
}

#[test]
fn bytes_names_can_be_shadowed_by_existing_declarations() {
    let root = bytes_program(
        r#"
type Bytes = Int
fn encodeUtf8(x: Int) -> Int = x + 1
fn decodeUtf8(x: Int) -> Int = x + 2
struct Root { n: Bytes = decodeUtf8(encodeUtf8(0)) }
"#,
    )
    .unwrap()
    .eval(&Limits::default())
    .unwrap();
    assert_eq!(root.value().get("n"), Some(&crate::Value::Int(3)));
}

#[test]
fn parsed_documents_do_not_coerce_arrays_or_text_to_bytes() {
    let root = bytes_program(
        r#"
struct Packet { blob: Bytes }
struct Root {
    json: Result<Packet, Str> = parseJson("{\"blob\": [0, 255]}")
    toml: Result<Packet, Str> = parseToml("blob = 'abc'")
}
"#,
    )
    .unwrap()
    .eval(&Limits::default())
    .unwrap();
    for field in ["json", "toml"] {
        let error = root
            .value()
            .at(&crate::AttrPath::new([field, "err", "error"]));
        assert!(
            matches!(error, Some(crate::Value::Str(text)) if text.contains("Bytes") && text.contains("blob")),
            "{error:?}"
        );
    }
}

#[test]
fn bytes_cannot_be_indexed_ordered_or_interpolated() {
    for expr in [
        r#"b"a"[0]"#,
        r#"b"a" < b"b""#,
        r##""#{b"a"}""##,
        r#"b"a" ++ "b""#,
    ] {
        let error = bytes_program(&format!("struct Root {{ v: Data = {expr} }}")).unwrap_err();
        assert!(
            error.iter().any(|d| d.diagnostic.message.contains("Bytes")),
            "{expr}: {error}"
        );
    }
}

#[test]
fn comparing_bytes_inside_lists_spends_fuel() {
    use crate::CallOptions;
    let program = bytes_program(
        "struct Root {}\nfn same(a: Bytes, b: Bytes) -> Bool = [a, a, a, a] == [b, b, b, b]",
    )
    .unwrap()
    .prepare(&Limits::default())
    .unwrap();
    let same = program
        .function::<(Box<[u8]>, Box<[u8]>), bool>("same")
        .unwrap();
    let payload = vec![255; 64 * 1024].into_boxed_slice();
    let options = CallOptions {
        limits: Limits {
            steps: 4500,
            ..Limits::default()
        },
        ..CallOptions::default()
    };
    let error = same
        .call(&options, (payload.clone(), payload.clone()))
        .unwrap_err();
    assert!(
        error.iter().any(|e| e.diagnostic.code == "E0611"),
        "{error}"
    );
    assert!(
        same.call(&CallOptions::default(), (payload.clone(), payload))
            .unwrap()
    );
}

#[test]
fn to_json_reports_bytes() {
    let source = format!(
        "let blob = b\"{}\"\nstruct Root {{ json: Str = toJson([blob, blob]) }}",
        "x".repeat(65536)
    );
    let checked = bytes_program(&source).unwrap();
    let limits = Limits {
        value_bytes: 200_000,
        ..Limits::default()
    };
    let error = checked.eval(&limits).unwrap_err();
    assert!(
        error
            .iter()
            .any(|e| e.diagnostic.code == "E0620" && e.diagnostic.message.contains("Bytes")),
        "{error}"
    );
}

#[test]
fn byte_operations_charge_the_decoded_payload_size_at_the_expression() {
    for (expr, cost) in [
        (r#"b"\x00\xffx""#, 3),
        (r#"b64"AP8=""#, 2),
        (r#"b64"/w==""#, 1),
        (r#"b"abc" ++ b"de""#, 10),
        (r#"b"abc"[1..]"#, 5),
        (r#"encodeUtf8("é")"#, 4),
    ] {
        let source = format!("let payload = {expr}\nstruct Root {{ count: Int = len(payload) }}");
        let checked = bytes_program(&source).unwrap();
        let evaluate_lets = |budget| {
            let limits = Limits {
                value_bytes: budget,
                ..Limits::default()
            };
            super::Eval::new(&checked, (&limits).into(), None).globals_in_order(false)
        };
        assert!(evaluate_lets(cost).is_ok(), "{expr}");
        let Err(super::Stop::Stop(error)) = evaluate_lets(cost - 1) else {
            panic!("expected the byte budget to stop {expr}");
        };
        assert_eq!(error.diagnostic.code, "E0612");
        assert_eq!(&source[error.diagnostic.span.range()], expr);
    }
}

#[test]
fn a_host_view_charges_each_part_and_its_text() {
    use crate::check::decls::GlobalKind;
    use crate::span::SourceSpan;

    let checked = bytes_program(
        r#"
struct Root {}
struct Pair { a: Bytes, b: Option<Bytes> }
type Choice = | pair(a: Bytes, b: Option<Bytes>)
let blob = b"abc"
let items: List<Bytes> = [blob, blob]
let numbers: Set<Int> = [1, 2]
let entries: Map<Str, Bytes> = { a = blob, b = blob }
let record: Pair = Pair { a = blob }
let choice: Choice = pair(a = blob, b = none)
let options: List<Option<Bytes>> = [blob, none]
let data: List<Data> = [blob, blob]
"#,
    )
    .unwrap();
    let mut setup = super::Eval::new(&checked, CallOptions::default(), None);
    assert!(setup.globals_in_order(false).is_ok());
    for (name, text) in [
        ("items", 6),
        ("numbers", 0),
        ("entries", 8),
        ("record", 9),
        ("choice", 15),
        ("options", 3),
        ("data", 6),
    ] {
        let i = checked.globals.iter().position(|g| g.name == name).unwrap();
        let global = &checked.globals[i];
        let GlobalKind::Let(binding) = &global.kind else {
            panic!("{name}")
        };
        let value = setup.globals.get(super::GlobalId::new(i)).unwrap().clone();
        let at = SourceSpan {
            file: global.file,
            span: global.span,
        };
        let ty = binding.annotation.unwrap();
        let total = 3 * 256 + text;
        for budget in [total - 1, total] {
            setup.limits.value_bytes = setup.bytes + budget;
            let result = setup.host_view(ty, &value, at);
            if budget == total {
                assert!(result.is_ok(), "{name}");
                assert_eq!(setup.value_budget(), 0, "{name}");
            } else {
                let Err(super::input::Failure::Stopped(super::Stop::Stop(error))) = result else {
                    panic!("expected a size error for {name} with {budget} bytes");
                };
                assert_eq!(error.diagnostic.code, "E0612", "{name}");
                assert_eq!(error.diagnostic.span, at.span);
            }
        }
    }
}

#[test]
fn inbound_collections_check_slot_budgets_before_converting_children() {
    use crate::Value;
    use crate::span::SourceSpan;

    let checked = bytes_program(
        r#"
struct Four { a: Bytes, b: Bytes, c: Bytes, d: Bytes }
type Choice = | four(a: Bytes, b: Bytes, c: Bytes, d: Bytes)
struct Root { list: List<Bytes>, map: Map<Str, Bytes>, record: Four, choice: Choice, data: Data }
"#,
    )
    .unwrap();
    let root = checked.types.structure(checked.root.unwrap());
    for (steps, bytes, expected) in [
        (5, 191, Some("E0612")),
        (4, 191, Some("E0612")),
        (4, 192, Some("E0611")),
        (5, 192, None),
    ] {
        let mut items = vec![Value::Bytes(Vec::new()); 4];
        if expected.is_some() {
            // Reaching this child would produce a type mismatch instead of a budget error.
            items[3] = Value::Float(f64::NAN);
        }
        let fields: Vec<_> = ["a", "b", "c", "d"]
            .into_iter()
            .map(str::to_owned)
            .zip(items.clone())
            .collect();
        let list = Value::List(items);
        let map = Value::Map(fields.clone());
        let record = Value::Struct {
            name: "Four".into(),
            fields: fields.clone(),
        };
        let choice = Value::Variant {
            ty: "Choice".into(),
            name: "four".into(),
            fields: Some(fields),
        };
        for (field, value) in [
            ("list", &list),
            ("map", &map),
            ("record", &record),
            ("choice", &choice),
            ("data", &list),
            ("data", &map),
            ("data", &record),
            ("data", &choice),
        ] {
            let (_, def) = root.field(field).unwrap();
            let at = SourceSpan {
                file: root.file,
                span: def.span,
            };
            let wrapper = u64::from(field == "data" && matches!(value, Value::Variant { .. }));
            let limits = Limits {
                steps: steps + wrapper,
                value_bytes: bytes + wrapper * 144,
                ..Limits::default()
            };
            let mut eval = super::Eval::new(&checked, (&limits).into(), None);
            match (eval.host_argument(def.ty, value, at), expected) {
                (Ok(_), None) => {
                    assert_eq!(eval.steps, limits.steps);
                    assert_eq!(eval.value_budget(), 0);
                }
                (Err(super::input::Failure::Stopped(super::Stop::Stop(error))), Some(code)) => {
                    assert_eq!(error.diagnostic.code, code);
                    assert_eq!(error.diagnostic.span, at.span);
                }
                _ => {
                    panic!("unexpected conversion of {field} with {steps} steps and {bytes} bytes")
                }
            }
        }
    }
}

#[test]
fn inbound_sets_charge_slots_for_distinct_values() {
    use crate::Value;
    use crate::span::SourceSpan;

    let checked = bytes_program("struct Root { numbers: Set<Int>, data: Data }").unwrap();
    let root = checked.types.structure(checked.root.unwrap());
    let input = Value::Set(vec![Value::Int(1); 64]);
    for field in &root.fields {
        let at = SourceSpan {
            file: root.file,
            span: field.span,
        };
        let limits = Limits {
            steps: 1,
            value_bytes: 144,
            ..Limits::default()
        };
        let mut eval = super::Eval::new(&checked, (&limits).into(), None);
        let Ok(super::Val::Set(set)) = eval.host_argument(field.ty, &input, at) else {
            panic!("expected a set for {}", field.name);
        };
        assert!(matches!(set.items.as_slice(), [super::Val::Int(1)]));
        assert_eq!(eval.value_budget(), 0);
        assert_eq!(eval.steps, limits.steps);
    }
}

#[test]
fn nested_host_views_charge_the_steps_before_the_bytes() {
    use crate::{Value, span::SourceSpan};

    let checked =
        bytes_program("struct Root { typed: List<Option<List<Bytes>>>, data: List<Data> }")
            .unwrap();
    let root = checked.types.structure(checked.root.unwrap());
    let row = Value::List(vec![Value::Bytes(vec![42; 32]); 2]);
    let input = Value::List(vec![row; 2]);
    for field in &root.fields {
        let at = SourceSpan {
            file: root.file,
            span: field.span,
        };
        let mut eval = super::Eval::new(&checked, CallOptions::default(), None);
        let Ok(value) = eval.host_argument(field.ty, &input, at) else {
            panic!("invalid input")
        };
        let exact_bytes = 7 * 256 + 4 * 32;
        for (steps, value_bytes, expected) in [
            (6, 64, Some("E0611")),
            (7, exact_bytes - 1, Some("E0612")),
            (7, exact_bytes, None),
        ] {
            let start = eval.steps;
            eval.limits.steps = start + steps;
            eval.limits.value_bytes = eval.bytes + value_bytes;
            match (eval.host_view(field.ty, &value, at), expected) {
                (Ok(view), None) => {
                    assert_eq!(view, input);
                    assert_eq!(eval.steps - start, steps);
                    assert_eq!(eval.value_budget(), 0);
                }
                (Err(super::input::Failure::Stopped(super::Stop::Stop(error))), Some(code)) => {
                    assert_eq!(error.diagnostic.code, code, "{}", field.name);
                    assert_eq!(error.diagnostic.span, at.span);
                }
                _ => panic!("unexpected host view of {} with {steps} steps", field.name),
            }
        }
    }
}

#[test]
fn inbound_field_limits_precede_unknown_field_diagnostics() {
    use crate::{Value, span::SourceSpan};

    let checked = bytes_program(
        "struct Pair { a: Bytes, b: Bytes }
         type Choice = | pair(a: Bytes, b: Bytes)
         struct Root { record: Pair, choice: Choice }",
    )
    .unwrap();
    let root = checked.types.structure(checked.root.unwrap());
    let fields = vec![
        ("a".into(), Value::Bytes(vec![])),
        ("extra".into(), Value::None),
    ];
    let record = Value::Map(fields.clone());
    let variant = Value::Variant {
        ty: "Choice".into(),
        name: "pair".into(),
        fields: Some(fields),
    };
    for (field, owner, value) in [("record", "Pair", record), ("choice", "pair", variant)] {
        let (_, def) = root.field(field).unwrap();
        let at = SourceSpan {
            file: root.file,
            span: def.span,
        };
        for (steps, value_bytes, cancelled, expected) in [
            (2, 159, false, Some("E0612")),
            (1, 160, false, Some("E0611")),
            (2, 160, true, Some("E0616")),
            (2, 160, false, None),
        ] {
            let limits = Limits {
                steps,
                value_bytes,
                ..Limits::default()
            };
            let token = CancelToken::new();
            if cancelled {
                token.cancel();
            }
            let opts = CallOptions {
                limits,
                cancel: Some(&token),
                ..CallOptions::default()
            };
            let mut eval = super::Eval::new(&checked, opts, None);
            match (eval.host_argument(def.ty, &value, at), expected) {
                (Err(super::input::Failure::Stopped(super::Stop::Stop(error))), Some(code)) => {
                    assert_eq!(error.diagnostic.code, code);
                    assert_eq!(error.diagnostic.span, at.span);
                }
                (Err(super::input::Failure::Mismatch(detail)), None) => {
                    assert_eq!(detail, format!("`{owner}` has no field `extra`"))
                }
                _ => panic!(
                    "unexpected conversion of {field} with {steps} steps and {value_bytes} bytes"
                ),
            }
        }
    }
}

#[test]
fn inbound_record_slots_are_held_during_defaults_refinements_and_checks() {
    use crate::{Value, span::SourceSpan};

    let literal = format!("b\"{}\"", "x".repeat(64));
    for declaration in [
        format!("struct Record {{ field: Bytes = {literal} }}"),
        format!(
            "fn valid(x: Int) -> Bool = x == len({literal})\nstruct Record {{ field: Int where valid = 64 }}"
        ),
        format!(
            r#"struct Record {{ field: Int = 64, check self.field == len({literal}) : "wrong length" }}"#
        ),
    ] {
        let source = format!("{declaration}\nstruct Root {{ record: Record }}");
        let checked = bytes_program(&source).unwrap();
        let root = checked.types.structure(checked.root.unwrap());
        let (_, field) = root.field("record").unwrap();
        let at = SourceSpan {
            file: root.file,
            span: field.span,
        };
        for value_bytes in [143, 192, 207, 208] {
            let limits = Limits {
                value_bytes,
                ..Limits::default()
            };
            let mut eval = super::Eval::new(&checked, (&limits).into(), None);
            let result = eval.host_argument(field.ty, &Value::Map(vec![]), at);
            if value_bytes == 208 {
                assert!(result.is_ok(), "{declaration}");
                assert_eq!(eval.value_budget(), 0);
            } else {
                let Err(super::input::Failure::Stopped(super::Stop::Stop(error))) = result else {
                    panic!("expected a size limit for {declaration} with {value_bytes} bytes")
                };
                assert_eq!(error.diagnostic.code, "E0612");
                if value_bytes < 144 {
                    assert_eq!(error.diagnostic.span, at.span);
                } else {
                    assert_eq!(&source[error.diagnostic.span.range()], literal);
                }
            }
        }
    }
}

#[test]
fn inbound_surplus_fields_charge_scan_steps_and_keep_the_first_value() {
    use crate::{Value, span::SourceSpan};

    let checked = bytes_program(
        "struct Record { field: Bytes }
         type Choice = | choice(field: Bytes)
         struct Root { record: Record, selected: Choice }",
    )
    .unwrap();
    let root = checked.types.structure(checked.root.unwrap());
    let mut fields = vec![("field".to_owned(), Value::Bytes(vec![13])); 64];
    fields[0].1 = Value::Bytes(vec![42]);
    for field in &root.fields {
        let at = SourceSpan {
            file: root.file,
            span: field.span,
        };
        for (steps, collection_len, extra_name, error_code) in [
            (63, 64, false, Some("E0611")),
            (63, 64, true, Some("E0611")),
            (64, 63, false, Some("E0612")),
            (64, 64, false, None),
        ] {
            let mut given = fields.clone();
            if extra_name {
                given[0].0 = "unknown".into();
            }
            let input = if field.name == "record" {
                Value::Map(given)
            } else {
                Value::Variant {
                    ty: "Choice".into(),
                    name: "choice".into(),
                    fields: Some(given),
                }
            };
            let limits = Limits {
                steps,
                value_bytes: 145,
                collection_len,
                ..Limits::default()
            };
            let mut eval = super::Eval::new(&checked, (&limits).into(), None);
            let result = eval.host_argument(field.ty, &input, at);
            if let Some(code) = error_code {
                let Err(super::input::Failure::Stopped(super::Stop::Stop(error))) = result else {
                    panic!("expected a limit before scanning {}", field.name)
                };
                assert_eq!(error.diagnostic.code, code);
                assert_eq!(error.diagnostic.span, at.span);
            } else {
                let Ok(value) = result else {
                    panic!("expected {}", field.name)
                };
                let fields = match &value {
                    super::Val::Struct(record) => &record.fields,
                    super::Val::Variant(variant) => &variant.fields,
                    _ => panic!("expected record fields"),
                };
                assert!(
                    matches!(&fields[..], [super::Val::Bytes(bytes)] if bytes.as_slice() == [42])
                );
                assert_eq!(eval.steps, steps);
                assert_eq!(eval.value_budget(), 0);
            }
        }
    }
}

#[test]
fn inbound_byte_free_record_scans_keep_the_declared_slot_cost() {
    use crate::{Value, span::SourceSpan};

    let checked = bytes_program(
        "struct Record { n: Int }
struct Root { record: Record }",
    )
    .unwrap();
    let root = checked.types.structure(checked.root.unwrap());
    let (_, field) = root.field("record").unwrap();
    let at = SourceSpan {
        file: root.file,
        span: field.span,
    };
    let input = Value::Map(vec![
        ("n".into(), Value::Int(1)),
        ("n".into(), Value::Int(2)),
    ]);
    let limits = Limits {
        steps: 1,
        value_bytes: 144,
        collection_len: 1,
        ..Limits::default()
    };
    let mut eval = super::Eval::new(&checked, (&limits).into(), None);
    let Ok(super::Val::Struct(record)) = eval.host_argument(field.ty, &input, at) else {
        panic!("expected the record to fit its single slot")
    };
    assert!(matches!(&record.fields[..], [super::Val::Int(1)]));
    assert_eq!(eval.steps, 1);
}

#[test]
fn a_set_releases_the_storage_of_repeated_elements() {
    let checked = bytes_program("struct Root {}").unwrap();
    let mut eval = super::Eval::new(&checked, CallOptions::default(), None);
    let at = eval.root_span();
    let Ok(super::Val::Set(set)) = eval.new_set(vec![super::Val::Int(1); 1000], at) else {
        panic!("the set is built")
    };
    assert_eq!(set.items.len(), 1);
    assert!(set.items.capacity() < 10, "{}", set.items.capacity());
}

#[test]
fn a_frozen_copy_is_refused_beforehand_exactly_when_it_would_stop() {
    use super::frozen::Frozen;

    let checked = bytes_program("struct Root {}").unwrap();
    let text = Frozen::Str("k".repeat(640));
    for value in [
        Frozen::Set(vec![text.clone()]),
        Frozen::Map(vec![(text.clone(), Frozen::Int(1))]),
        Frozen::List(vec![text]),
    ] {
        let copies = |steps| {
            let limits = Limits {
                steps,
                ..Limits::default()
            };
            let mut eval = super::Eval::new(&checked, (&limits).into(), None);
            let at = eval.root_span();
            let accepted = value.check(&eval, at).is_ok();
            assert_eq!(accepted, value.to_val(&mut eval, at).is_ok(), "{steps}");
            accepted
        };
        let accepted = (0..40).filter(|steps| copies(*steps)).count();
        assert!((1..40).contains(&accepted));
    }
}

#[test]
fn a_filtered_map_releases_the_storage_of_the_entries_it_drops() {
    let checked = bytes_program(
        "struct Root {}
let m = filterMap({ for i in range(0, 1000) -> \"#{i}\" = i }, fn(k: Str, v: Int) = v == 1)",
    )
    .unwrap();
    let mut eval = super::Eval::new(&checked, CallOptions::default(), None);
    let global = *checked.let_order.last().unwrap();
    let Ok(super::Val::Map(map)) = eval.global_let(global, &[]) else {
        panic!("the map is built")
    };
    assert_eq!(map.entries.len(), 1);
    assert!(map.entries.capacity() < 10, "{}", map.entries.capacity());
}

mod arguments {
    use proptest::collection::vec;
    use proptest::prelude::*;
    use proptest::sample::select;

    use super::super::input::Input;
    use crate::Value;
    use crate::call::CallOptions;
    use crate::span::SourceSpan;

    const NAMES: [&str; 6] = ["a", "b", "extra", "hidden", "left", "pair"];

    fn value() -> impl Strategy<Value = Value> {
        let name = || select(&NAMES[..]).prop_map(str::to_owned);
        let leaf = prop_oneof![
            Just(Value::None),
            any::<bool>().prop_map(Value::Bool),
            (-3i64..3).prop_map(Value::Int),
            select(&[0.5, f64::NAN][..]).prop_map(Value::Float),
            name().prop_map(Value::Str),
        ];
        leaf.prop_recursive(3, 24, 4, move |inner| {
            let fields = || vec((name(), inner.clone()), 0..4);
            prop_oneof![
                vec(inner.clone(), 0..4).prop_map(Value::List),
                vec(inner.clone(), 0..4).prop_map(Value::Set),
                fields().prop_map(Value::Map),
                fields().prop_map(|fields| Value::Struct {
                    name: "Pair".into(),
                    fields,
                }),
                (name(), proptest::option::of(fields())).prop_map(|(name, fields)| {
                    Value::Variant {
                        ty: "Side".into(),
                        name,
                        fields,
                    }
                }),
            ]
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig { cases: 2048, ..ProptestConfig::default() })]
        #[test]
        fn an_argument_that_does_not_fit_is_not_converted(value in value()) {
            let source = "struct Pair { a: Int, b: Option<List<Int>>, hidden secret: Int = 1 }
                type Side = left | pair(a: Int, b: Pair)
                type Hand = left | b
                struct Root { int: Int, float: Float, text: Str, list: List<Pair>, set: Set<Int>,
                    map: Map<Str, Int>, hands: Map<Hand, Int>, pair: Pair, side: Side,
                    maybe: Option<Side>, data: Data, small: Int where 0..=1, names: List<Str> }";
            let checked = super::bytes_program(source).unwrap();
            let root = checked.types.structure(checked.root.unwrap());
            for field in &root.fields {
                let at = SourceSpan { file: root.file, span: field.span };
                let mut eval = super::super::Eval::new(&checked, CallOptions::default(), None);
                let fits = eval.fits(field.ty, &value, at, Input::Host).is_ok();
                let converts = eval.host_argument(field.ty, &value, at).is_ok();
                prop_assert!(fits || !converts, "{} takes {value:?}", field.name);
            }
        }
    }
}
