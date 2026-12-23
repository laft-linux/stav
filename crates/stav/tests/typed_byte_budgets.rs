//! Budget checks at the typed argument and host result boundaries.

use std::collections::BTreeMap;

use stav::{
    Arg, CallCx, CallOptions, Diagnostics, HostBuilder, HostFn, HostValue, ImportRoot, Limits,
    MemoryLoader, Param, Profile, Program, RootSpec, Signature, StavTy, StavType, Value,
};

/// The bytes that a part of a copied value counts, beside its text.
const PART: u64 = 256;

/// The bytes that a collection counts beside its elements.
const COLLECTION: u64 = 128;

struct InvalidBytes;

impl StavType for InvalidBytes {
    fn ty() -> StavTy {
        StavTy::Bytes
    }
    fn declaration() -> Option<String> {
        None
    }
    fn from_stav(_: HostValue) -> Result<Self, String> {
        Err("invalid bytes".into())
    }
    fn to_stav(self) -> Result<HostValue, String> {
        Err("converted invalid child".into())
    }
}

fn program(source: &str, register: impl FnOnce(&mut HostBuilder)) -> Program {
    let mut host = HostBuilder::new(MemoryLoader::new().with_file("app/test.stav", source));
    register(&mut host);
    let root = RootSpec::library(vec!["app/test.stav".into()], vec![ImportRoot::new("app")]);
    stav::check(
        &host.build().expect("the registered signatures are valid"),
        &root,
    )
    .unwrap_or_else(|e| panic!("{e}"))
    .prepare(&Limits::default())
    .expect("the library prepares")
}

fn options(steps: u64, bytes: u64) -> CallOptions<'static> {
    let mut opts = CallOptions::default();
    opts.limits.steps = steps;
    opts.limits.value_bytes = bytes;
    opts
}

fn assert_error(errors: Diagnostics, code: &str) {
    let diagnostic = &errors
        .iter()
        .next()
        .expect("the call reported an error")
        .diagnostic;
    assert_eq!(diagnostic.code, code, "{errors}");
    if code == "E0618" {
        assert!(
            diagnostic.message.contains("converted invalid child"),
            "{errors}"
        );
    }
}

#[test]
fn typed_lists_refuse_before_converting_children() {
    let program = program("fn take(xs: List<Bytes>) -> Int = 1", |_| {});
    let take = program
        .function::<(Vec<InvalidBytes>,), i64>("take")
        .unwrap();
    for (steps, bytes, code) in [
        (5, 0, "E0612"),
        (4, 63, "E0612"),
        (4, 64, "E0611"),
        (5, 64, "E0618"),
    ] {
        let items = (0..4).map(|_| InvalidBytes).collect();
        assert_error(
            take.call(&options(steps, bytes), (items,)).unwrap_err(),
            code,
        );
    }
    let mut opts = options(5, 64);
    opts.limits.collection_len = 3;
    assert_error(
        take.call(&opts, ((0..4).map(|_| InvalidBytes).collect(),))
            .unwrap_err(),
        "E0612",
    );
}

#[test]
fn nested_typed_arguments_share_the_remaining_budget() {
    let program = program(
        "fn take(first: Bytes, rest: Option<Map<Str, List<Bytes>>>) -> Int = 1",
        |_| {},
    );
    let take = program
        .function::<(Box<[u8]>, Option<BTreeMap<String, Vec<InvalidBytes>>>), i64>("take")
        .unwrap();
    // The first argument consumes 64 bytes and one step. The map and list
    // need 80 bytes and six more steps before the child can be converted.
    for (steps, bytes, code) in [(7, 143, "E0612"), (6, 144, "E0611"), (7, 144, "E0618")] {
        let map = BTreeMap::from([("k".into(), (0..4).map(|_| InvalidBytes).collect())]);
        assert_error(
            take.call(
                &options(steps, bytes),
                (vec![0; 64].into_boxed_slice(), Some(map)),
            )
            .unwrap_err(),
            code,
        );
    }
}

#[test]
fn sibling_lists_fit_together_before_any_child_is_converted() {
    let program = program("fn take(xs: List<List<Bytes>>) -> Int = 1", |_| {});
    let take = program
        .function::<(Vec<Vec<InvalidBytes>>,), i64>("take")
        .unwrap();
    let args = || (vec![vec![InvalidBytes], vec![InvalidBytes]],);
    for (steps, bytes, code) in [(4, 63, "E0612"), (3, 64, "E0611"), (4, 64, "E0618")] {
        assert_error(take.call(&options(steps, bytes), args()).unwrap_err(), code);
    }
    let mut opts = options(4, 64);
    opts.limits.depth = 1;
    assert_error(take.call(&opts, args()).unwrap_err(), "E0617");
}

#[test]
fn host_result_checks_the_budget_left_after_the_call_cost() {
    let source = "import \"ns/host\" as h\nfn run() -> Int = len(h.items(0))";
    let program = program(source, |host| {
        host.module("ns/host").function(
            "items",
            HostFn::new(|_: i64| {
                Ok((0..4)
                    .map(|i| (i.to_string(), InvalidBytes))
                    .collect::<BTreeMap<_, _>>())
            })
            .cost(|_| 11),
        );
    });
    let run = program.function::<(), i64>("run").unwrap();
    for (steps, bytes, code) in [
        (100, 2 * PART + 63, "E0612"),
        (20, 2 * PART + 64, "E0611"),
        (21, 2 * PART + 64, "E0618"),
    ] {
        let errors = run.call(&options(steps, bytes), ()).unwrap_err();
        let span = errors
            .iter()
            .next()
            .expect("the call reported an error")
            .diagnostic
            .span;
        assert_eq!(&source[span.start..span.end], "h.items(0)");
        assert_error(errors, code);
    }
}

#[test]
fn exact_storage_is_charged_once_for_arguments_and_host_results() {
    let source = "import \"ns/host\" as h\nfn take(xs: Option<List<Bytes>>) -> Int = 1\nfn fetch() -> Int = len(h.items())";
    let program = program(source, |host| {
        host.module("ns/host").function(
            "items",
            HostFn::new(|_: &CallCx| {
                Ok((0..4)
                    .map(|i| (i.to_string(), vec![0u8; 64].into_boxed_slice()))
                    .collect::<BTreeMap<_, _>>())
            }),
        );
    });
    let take = program
        .function::<(Option<Vec<Box<[u8]>>>,), i64>("take")
        .unwrap();
    let fetch = program.function::<(), i64>("fetch").unwrap();
    let args = || (Some(vec![vec![0; 64].into_boxed_slice(); 4]),);
    // A collection of four slots, four payloads and one part returned to the caller.
    let exact = COLLECTION + 320 + PART;
    assert_eq!(take.call(&options(11, exact), args()).unwrap(), 1);
    assert_eq!(fetch.call(&options(13, exact), ()).unwrap(), 4);
    assert_error(take.call(&options(10, exact), args()).unwrap_err(), "E0611");
    assert_error(fetch.call(&options(12, exact), ()).unwrap_err(), "E0611");
    assert_error(
        take.call(&options(11, exact - 1), args()).unwrap_err(),
        "E0612",
    );
    assert_error(
        fetch.call(&options(13, exact - 1), ()).unwrap_err(),
        "E0612",
    );
}

struct Packet;

impl StavType for Packet {
    fn ty() -> StavTy {
        StavTy::nominal::<Self>("Packet")
    }

    fn declaration() -> Option<String> {
        Some("struct Packet { payload: Option<Result<Bytes, Str>> }".into())
    }

    fn from_stav(_: HostValue) -> Result<Self, String> {
        Err("expected a packet".into())
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Err("converted invalid child".into())
    }
}

#[test]
fn nominal_elements_are_checked_before_typed_argument_and_host_result_conversion() {
    let source = "import \"ns/host\" as h\ntype Packets = List<h.Packet>\nfn take(xs: Packets) -> Int = 1\nfn fetch() -> Int = len(h.packets())";
    let program = program(source, |host| {
        host.module("ns/host")
            .ty::<Packet>()
            .function("packets", HostFn::new(|_: &CallCx| Ok(vec![Packet])));
    });
    let take = program.function::<(Vec<Packet>,), i64>("take").unwrap();
    let fetch = program.function::<(), i64>("fetch").unwrap();
    for (bytes, code) in [(0, "E0612"), (16, "E0618")] {
        let opts = options(100, bytes);
        assert_error(take.call(&opts, (vec![Packet],)).unwrap_err(), code);
        assert_error(fetch.call(&opts, ()).unwrap_err(), code);
    }
}

#[test]
fn dynamic_nested_maps_check_slots_before_keys_and_share_payload_costs() {
    let program = program(
        "fn take(prefix: Bytes, xs: Option<List<Map<Str, Bytes>>>) -> Int = 1",
        |_| {},
    );
    let take = program
        .function_dyn(
            "take",
            &Signature::new()
                .param(Param::Dynamic)
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .unwrap();
    let args = |second: &str| {
        vec![
            Arg::Value(Value::Bytes(vec![0; 64])),
            Arg::Value(Value::List(vec![Value::Map(vec![
                ("a".into(), Value::Bytes(vec![0; 64])),
                (second.into(), Value::Bytes(vec![])),
            ])])),
        ]
    };
    // The prefix, list, map and first payload must all fit before the duplicate key is visited.
    for (steps, bytes, code) in [
        (10, 111, "E0612"),
        (3, 176, "E0611"),
        (10, 175, "E0612"),
        (5, 176, "E0824"),
    ] {
        assert_error(
            take.call(&options(steps, bytes), args("a")).unwrap_err(),
            code,
        );
    }
    // Returning the scalar takes one part and evaluating the body takes a step.
    let exact = 2 * COLLECTION + 176 + PART;
    assert_eq!(
        take.call(&options(7, exact), args("b")).unwrap(),
        Value::Int(1)
    );
    assert_error(
        take.call(&options(6, exact), args("b")).unwrap_err(),
        "E0611",
    );
    assert_error(
        take.call(&options(7, exact - 1), args("b")).unwrap_err(),
        "E0612",
    );
}

#[test]
fn recursive_nominals_preserve_mismatch_precedence_for_byte_free_parameters() {
    let source = "struct Node { children: List<Node>, data: Data }\nstruct Packet { payload: Bytes, children: List<Packet> }\nfn read(xs: List<Node>) -> Int = 1\nfn take(xs: List<Packet>) -> Int = 1";
    let host = HostBuilder::new(MemoryLoader::new().with_file("app/test.stav", source))
        .build()
        .unwrap();
    let mut root = RootSpec::library(vec!["app/test.stav".into()], vec![ImportRoot::new("app")]);
    root.profile = Profile::Script;
    let program = stav::check(&host, &root)
        .unwrap()
        .prepare(&Limits::default())
        .unwrap();
    let signature = Signature::new()
        .param(Param::Dynamic)
        .returns(Param::Dynamic);
    for (name, code) in [("read", "E0824"), ("take", "E0611")] {
        let call = program.function_dyn(name, &signature).unwrap();
        let args = vec![Arg::Value(Value::List(vec![Value::None]))];
        assert_error(call.call(&options(0, 0), args).unwrap_err(), code);
    }
}

#[test]
fn dynamic_record_and_variant_check_surplus_names_before_scanning_them() {
    let program = program(
        "struct Record { data: Bytes }
         type Choice = | choice(data: Bytes)
         fn take(record: Record, selected: Choice) -> Int = 1",
        |_| {},
    );
    let take = program
        .function_dyn(
            "take",
            &Signature::new()
                .param(Param::Dynamic)
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .unwrap();
    let fields = |count, unknown: bool| {
        let mut fields = vec![("data".to_owned(), Value::None); count];
        fields[0].1 = Value::Bytes(vec![42]);
        if unknown {
            fields[count - 1].0 = "unknown".into();
        }
        fields
    };
    let args = |bad_record, bad_variant| {
        vec![
            Arg::Value(Value::Map(fields(64, bad_record))),
            Arg::Value(Value::Variant {
                ty: "Choice".into(),
                name: "choice".into(),
                fields: Some(fields(65, bad_variant)),
            }),
        ]
    };
    for (bad_record, steps, count, code) in [
        (true, 128, 63, "E0612"),
        (true, 63, 64, "E0611"),
        (true, 64, 64, "E0824"),
        (false, 129, 64, "E0612"),
        (false, 128, 65, "E0611"),
        (false, 129, 65, "E0824"),
    ] {
        let mut opts = options(steps, 34);
        opts.limits.collection_len = count;
        assert_error(
            take.call(&opts, args(bad_record, !bad_record)).unwrap_err(),
            code,
        );
    }
    // Each input stores one slot and one byte. The result is one part.
    assert_eq!(
        take.call(
            &options(131, 2 * COLLECTION + 34 + PART),
            args(false, false)
        )
        .unwrap(),
        Value::Int(1)
    );
}

#[test]
fn dynamic_data_fields_keep_the_declared_slot_budget_for_duplicate_names() {
    let program = program(
        "struct Record { data: Data }\nfn take(record: Record) -> Int = 1",
        |_| {},
    );
    let take = program
        .function_dyn(
            "take",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .unwrap();
    let mut opts = options(3, COLLECTION + 16 + PART);
    opts.limits.collection_len = 1;
    let mut fields = vec![("data".to_owned(), Value::Int(1)); 64];
    assert_eq!(
        take.call(&opts, vec![Arg::Value(Value::Map(fields.clone()))])
            .unwrap(),
        Value::Int(1)
    );
    fields[63].0 = "unknown".into();
    assert_error(
        take.call(&options(0, 0), vec![Arg::Value(Value::Map(fields))])
            .unwrap_err(),
        "E0824",
    );
}

fn dynamic_input<'a>(program: &'a Program, name: &str) -> stav::FunctionDyn<'a> {
    program
        .function_dyn(
            name,
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("the function takes one dynamic argument")
}

fn packet(metadata: Value) -> Vec<Arg> {
    vec![Arg::Value(Value::Map(vec![
        ("payload".into(), Value::Bytes(vec![42])),
        ("metadata".into(), metadata),
    ]))]
}

#[test]
fn nested_data_maps_check_slots_and_byte_payloads_before_late_duplicates() {
    let program = program(
        "struct Packet { payload: Bytes, metadata: Data }\nfn take(p: Packet) -> Int = 1\nfn plain(p: Data) -> Int = 1",
        |_| {},
    );
    let take = dynamic_input(&program, "take");
    let entries = |duplicate| {
        let mut fields: Vec<_> = (0..4096).map(|i| (i.to_string(), Value::None)).collect();
        fields[0].1 = Value::Bytes(vec![1; 64]);
        if duplicate {
            fields[4095].0 = "0".into();
        }
        Value::List(vec![Value::Variant {
            ty: "Info".into(),
            name: "info".into(),
            fields: Some(vec![(
                "inner".into(),
                Value::Struct {
                    name: "Meta".into(),
                    fields,
                },
            )]),
        }])
    };
    // Two record fields, a list item, the variant wrapper, its payload field and 4096 map entries.
    let slots = 2 + 1 + 1 + 1 + 4096;
    let steps = slots + 4096 * 16 / 64 + 1;
    let bytes = slots * 16 + 1 + 64;
    for (step_limit, budget, code) in [
        (steps, 33, "E0612"),
        (steps, slots * 16, "E0612"),
        (steps, bytes - 1, "E0612"),
        (steps - 1, bytes, "E0611"),
    ] {
        assert_error(
            take.call(&options(step_limit, budget), packet(entries(true)))
                .unwrap_err(),
            code,
        );
    }
    for (name, steps, budget) in [("take", steps, bytes), ("plain", 0, 0)] {
        let errors = dynamic_input(&program, name)
            .call(&options(steps, budget), packet(entries(true)))
            .unwrap_err();
        assert!(
            errors
                .to_string()
                .contains("at `metadata.0.info.inner`, a key appears twice"),
            "{errors}"
        );
        assert_error(errors, "E0824");
    }
    // The record, the list, the variant wrapper, its payload and the inner map.
    let exact = 5 * COLLECTION + bytes + PART;
    assert_error(
        take.call(&options(steps + 2, exact - 1), packet(entries(false)))
            .unwrap_err(),
        "E0612",
    );
    assert_eq!(
        take.call(&options(steps + 2, exact), packet(entries(false)))
            .unwrap(),
        Value::Int(1)
    );
}

#[test]
fn nested_data_sets_bound_the_supplied_length_and_store_only_distinct_elements() {
    let program = program(
        "struct Packet { payload: Bytes, metadata: Data }\nfn take(p: Packet) -> Int = 1",
        |_| {},
    );
    let take = dynamic_input(&program, "take");
    let mut items = vec![Value::None; 4096];
    items[4095] = Value::Bytes(vec![]);
    for (limit, bytes, code) in [
        (4095, 49, "E0612"),
        (4096, 48, "E0612"),
        (4096, 49, "E0824"),
    ] {
        let mut opts = options(100, bytes);
        opts.limits.collection_len = limit;
        let errors = take
            .call(&opts, packet(Value::Set(items.clone())))
            .unwrap_err();
        if code == "E0824" {
            assert!(
                errors
                    .to_string()
                    .contains("at `metadata.4095`, a set element cannot contain `Bytes`"),
                "{errors}"
            );
        }
        assert_error(errors, code);
    }
    items[4095] = Value::None;
    assert_eq!(
        take.call(
            &options(5, 2 * COLLECTION + 49 + PART),
            packet(Value::Set(items))
        )
        .unwrap(),
        Value::Int(1)
    );
}

#[test]
fn wide_records_and_variants_report_the_first_extra_then_check_in_declaration_order() {
    let fields = (0..512)
        .map(|i| format!("f{i}: Bytes"))
        .collect::<Vec<_>>()
        .join(", ");
    let program = program(
        &format!(
            "struct Wide {{ {fields} }}\ntype Choice = | wide({fields})\nfn record(x: List<Wide>) -> Int = 1\nfn variant(x: List<Choice>) -> Int = 1"
        ),
        |_| {},
    );
    for (function, path, owner) in [("record", "0", "Wide"), ("variant", "0.wide", "wide")] {
        let take = dynamic_input(&program, function);
        let call = |fields| {
            let input = if function == "record" {
                Value::Map(fields)
            } else {
                Value::Variant {
                    ty: "Choice".into(),
                    name: "wide".into(),
                    fields: Some(fields),
                }
            };
            take.call(
                &CallOptions::default(),
                vec![Arg::Value(Value::List(vec![input]))],
            )
        };
        let mut given: Vec<_> = (0..512)
            .rev()
            .map(|i| (format!("f{i}"), Value::Bytes(vec![])))
            .collect();
        given.push(("f0".into(), Value::None));
        assert_eq!(call(given.clone()).unwrap(), Value::Int(1));
        given[0].1 = Value::None;
        given[510].1 = Value::None;
        given.extend([("extra".into(), Value::None), ("other".into(), Value::None)]);
        let errors = call(given.clone()).unwrap_err();
        assert!(
            errors
                .to_string()
                .contains(&format!("at `{path}`, `{owner}` has no field `extra`")),
            "{errors}"
        );
        given.truncate(513);
        let errors = call(given.clone()).unwrap_err();
        assert!(
            errors
                .to_string()
                .contains(&format!("at `{path}.f1`, expected `Bytes`")),
            "{errors}"
        );
        given.remove(510);
        let errors = call(given).unwrap_err();
        assert!(
            errors
                .to_string()
                .contains(&format!("at `{path}.f1`, the field `f1`")),
            "{errors}"
        );
    }
}

#[test]
fn cancellation_stops_validation_before_a_late_unknown_field() {
    let program = program(
        "struct Record { item: Int }\ntype Choice = | selected(item: Int)\nfn record(p: Record) -> Int = 1\nfn variant(p: Choice) -> Int = 1",
        |_| {},
    );
    let mut fields = vec![("item".into(), Value::Int(0)); 4096];
    fields.push(("unknown".into(), Value::None));
    let cancel = stav::CancelToken::new();
    cancel.cancel();
    let mut opts = CallOptions::default();
    opts.cancel = Some(&cancel);
    for (name, value) in [
        ("record", Value::Map(fields.clone())),
        (
            "variant",
            Value::Variant {
                ty: "Choice".into(),
                name: "selected".into(),
                fields: Some(fields),
            },
        ),
    ] {
        assert_error(
            dynamic_input(&program, name)
                .call(&opts, vec![Arg::Value(value)])
                .unwrap_err(),
            "E0616",
        );
    }
}
