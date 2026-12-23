//! Storage budgets when the declared output can hold bytes but its value holds none.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use stav::{
    AttrPath, CallOptions, Checked, Diagnostics, HostBuilder, HostFn, HostValues, ImportRoot,
    Limits, MemoryLoader, Param, RootSpec, Signature, Value,
};

/// The bytes that a part of a copied value counts, beside its text.
const PART: u64 = 256;

/// The bytes that a collection counts beside its elements.
const COLLECTION: u64 = 128;

fn checked(source: &str, register: impl FnOnce(&mut HostBuilder)) -> Checked {
    let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", source));
    register(&mut builder);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    stav::check(
        &builder.build().expect("the host signatures are valid"),
        &root,
    )
    .unwrap_or_else(|error| panic!("{error}"))
}

fn options(bytes: u64) -> CallOptions<'static> {
    let mut options = CallOptions::default();
    options.limits.value_bytes = bytes;
    options
}

fn budget_error(errors: Diagnostics) {
    assert_eq!(
        errors
            .iter()
            .next()
            .expect("a budget error has a diagnostic")
            .diagnostic
            .code,
        "E0612",
        "{errors}"
    );
}

#[test]
fn absent_byte_arguments_charge_each_callback_copy() {
    let source = "import \"ns/host\" as h\nstruct Root {}\nfn run(xs: List<Option<Bytes>>) -> Int = h.count(xs)";
    let slots = COLLECTION + 1024 * 16;
    let copy = 1025 * PART;
    for custom in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        let costs = Arc::new(AtomicUsize::new(0));
        let program = checked(source, |builder| {
            let calls = Arc::clone(&calls);
            let costs = Arc::clone(&costs);
            let count = HostFn::new(move |items: Vec<Option<Box<[u8]>>>| {
                calls.fetch_add(1, Ordering::Relaxed);
                Ok(items.len() as i64)
            });
            let count = if custom {
                count.cost(move |_| {
                    costs.fetch_add(1, Ordering::Relaxed);
                    1
                })
            } else {
                count
            };
            builder.module("ns/host").function("count", count);
        })
        .prepare(&Limits::default())
        .unwrap();
        let run = program
            .function::<(Vec<Option<Box<[u8]>>>,), i64>("run")
            .unwrap();
        let call = |budget| run.call(&options(budget), (vec![None; 1024],));
        let exact = slots + copy * if custom { 2 } else { 1 };
        for budget in [slots + 3 * PART, exact - 1] {
            let errors = call(budget).unwrap_err();
            let span = errors.iter().next().unwrap().diagnostic.span;
            assert_eq!(&source[span.range()], "xs");
            budget_error(errors);
            assert_eq!(calls.load(Ordering::Relaxed), 0);
            assert_eq!(costs.load(Ordering::Relaxed), 0);
        }
        assert_eq!(call(exact + PART).unwrap(), 1024);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(costs.load(Ordering::Relaxed), usize::from(custom));
    }
}

#[test]
fn prepared_lists_of_absent_bytes_charge_for_freezing_and_returning() {
    let source = "struct Root {}\nlet saved: List<Option<Bytes>> = [none, none]\nfn read() -> List<Option<Bytes>> = saved";
    // A list of two slots for construction or thawing, then three nodes for the owned tree.
    let exact = COLLECTION + 2 * 16 + 3 * PART;
    budget_error(
        checked(source, |_| {})
            .prepare(&options(exact - 1).limits)
            .unwrap_err(),
    );
    let program = checked(source, |_| {})
        .prepare(&options(exact).limits)
        .unwrap();
    let typed = program
        .function::<(), Vec<Option<Box<[u8]>>>>("read")
        .unwrap();
    let dynamic = program
        .function_dyn("read", &Signature::new().returns(Param::Dynamic))
        .unwrap();
    budget_error(typed.call(&options(exact - 1), ()).unwrap_err());
    budget_error(dynamic.call(&options(exact - 1), vec![]).unwrap_err());
    assert_eq!(typed.call(&options(exact), ()).unwrap(), vec![None; 2]);
    assert_eq!(
        dynamic.call(&options(exact), vec![]).unwrap(),
        Value::List(vec![Value::None; 2])
    );
}

#[test]
fn selected_fields_charge_only_the_visible_copies() {
    let source = "struct Packet { blob: Bytes }\nstruct Root { packet: Option<Packet> = none, count: Int = 0 }";
    let schema = checked(source, |_| {});
    let plain = checked(&source.replace("Bytes", "Int"), |_| {});
    let packet = AttrPath::new(["packet"]);
    let inner = packet.join("blob");
    // Building the root stores two fields. Its owned copy has three parts and
    // the 15 bytes of its names. A selection returns the root as a part of its own,
    // with the names of the root and of the selected fields.
    // The default of `count` is a value that makes one contribution.
    for (paths, base, nodes, contributions) in [
        (vec![AttrPath::root()], COLLECTION + 32 + 15, 3, 1),
        (vec![packet.clone(), inner.clone()], 4 + 6, 2, 0),
        (vec![inner.clone(), inner], 4 + 6, 2, 0),
        (vec![AttrPath::new(["count"]), packet], 4 + 11, 3, 1),
        (vec![AttrPath::new(["count"])], 4 + 5, 2, 1),
    ] {
        let select = |program: &Checked, budget| {
            program.eval_selected(&options(budget).limits, &HostValues::new(), &paths)
        };
        let exact = base + PART * nodes + 768 * contributions;
        assert_eq!(
            select(&schema, exact).unwrap().value(),
            select(&plain, exact).unwrap().value()
        );
        budget_error(select(&schema, exact - 1).unwrap_err());
        budget_error(select(&plain, exact - 1).unwrap_err());
    }
}

#[test]
fn data_returns_charge_for_thawed_bytes_and_for_none() {
    let source = r#"struct Root {}
let missingBlob: Option<Bytes> = none
let payload: Data = b"abc"
fn empty() -> Data = missingBlob
fn full() -> Data = payload"#;
    let program = checked(source, |_| {}).prepare(&Limits::default()).unwrap();
    let empty = program.function::<(), Value>("empty").unwrap();
    let full = program.function::<(), Value>("full").unwrap();
    budget_error(empty.call(&options(PART - 1), ()).unwrap_err());
    assert_eq!(empty.call(&options(PART), ()).unwrap(), Value::None);
    // Thawing uses three bytes. The owned result needs one node and three bytes.
    budget_error(full.call(&options(PART + 5), ()).unwrap_err());
    assert_eq!(
        full.call(&options(PART + 6), ()).unwrap(),
        Value::Bytes(b"abc".to_vec())
    );
}
