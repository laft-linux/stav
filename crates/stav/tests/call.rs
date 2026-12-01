//! Calls functions of a prepared program through typed handles.

use stav::{
    CallOptions, Digest, Host, HostBuilder, HostError, HostFn, HostValue, ImportRoot, Limits,
    LookupError, MemoryLoader, RootSpec, StavTy, StavType, Value, check,
};

#[derive(Debug, Clone, PartialEq)]
struct Event {
    weight: i64,
}

impl StavType for Event {
    fn ty() -> StavTy {
        StavTy::nominal::<Event>("Event")
    }

    fn declaration() -> Option<String> {
        Some("struct Event { weight: Int }\n".to_owned())
    }

    fn from_stav(value: HostValue) -> Result<Self, String> {
        let HostValue::Data(Value::Struct { fields, .. }) = value else {
            return Err("expected an `Event`".to_owned());
        };
        let weight = fields
            .iter()
            .find(|(k, _)| k == "weight")
            .map(|(_, v)| v.clone())
            .ok_or_else(|| "expected the field `weight`".to_owned())?;
        match weight {
            Value::Int(weight) => Ok(Self { weight }),
            _ => Err("expected an `Int` weight".to_owned()),
        }
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(HostValue::Data(Value::Struct {
            name: "Event".to_owned(),
            fields: vec![("weight".to_owned(), Value::Int(self.weight))],
        }))
    }
}

const RULES: &str = "import \"ns/rules\" as rules\n\nlet base = 10\n\nfn weigh(event: rules.Event) -> Int = event.weight\n\nfn total(event: rules.Event) -> Int = base + weigh(event)\n";

fn library() -> (Host, RootSpec) {
    let loader = MemoryLoader::new().with_file("app/rules.stav", RULES);
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/rules").ty::<Event>();
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    (host, root)
}

#[test]
fn a_library_root_prepares_and_calls_its_functions() {
    let (host, root) = library();
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let weigh = program
        .function::<(Event,), i64>("weigh")
        .expect("`weigh` takes an `Event`");
    assert_eq!(weigh.params(), ["Event"]);
    assert_eq!(
        weigh
            .call(&CallOptions::default(), (Event { weight: 3 },))
            .expect("the call succeeds"),
        3
    );
    let total = program
        .function::<(Event,), i64>("total")
        .expect("`total` takes an `Event`");
    assert_eq!(
        total
            .call(&CallOptions::default(), (Event { weight: 5 },))
            .expect("the call succeeds, reading `base`"),
        15
    );
}

#[test]
fn a_handle_whose_signature_differs_fails_at_the_lookup() {
    let (host, root) = library();
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let error = program.function::<(i64,), i64>("weigh").unwrap_err();
    assert!(matches!(error, LookupError::Mismatch { .. }), "{error}");
    assert!(error.to_string().contains("Fn(Int) -> Int"), "{error}");
    assert!(error.to_string().contains("Fn(Event) -> Int"), "{error}");
    let error = program.function::<(Event,), i64>("nope").unwrap_err();
    assert!(matches!(error, LookupError::NotFound { .. }), "{error}");
}

#[test]
fn a_config_root_can_be_called_too() {
    // The same library shape as above, but with an entry that is a body.
    let loader = MemoryLoader::new()
        .with_file(
            "app/main.stav",
            "import \"./lib.stav\" as lib\nstruct Root { a: Int = lib.twice(2) }\n",
        )
        .with_file("app/lib.stav", "fn twice(n: Int) -> Int = n * 2\n");
    let host = Host::new(loader);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let twice = program
        .function::<(i64,), i64>("lib.twice")
        .expect("`lib.twice` takes an `Int`");
    assert_eq!(
        twice
            .call(&CallOptions::default(), (20,))
            .expect("the call succeeds"),
        40
    );
}

#[test]
fn a_config_root_evaluates_too() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/rules\" as rules\nstruct Root { a: Int = 1 }\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .ty::<Event>()
        .function("weigh", HostFn::new(|event: Event| Ok(event.weight)));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = check(&host, &root).expect("the program checks");
    assert_eq!(
        checked
            .eval(&Limits::default())
            .expect("the root evaluates")
            .value()
            .get("a"),
        Some(&Value::Int(1))
    );
}

#[test]
fn an_argument_that_does_not_fit_its_parameter_is_e0618() {
    let loader = MemoryLoader::new().with_file("app/rules.stav", "fn narrow(n: Int) -> Int = n\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let narrow = program
        .function::<(u64,), i64>("narrow")
        .expect("`narrow` takes an `Int`");
    let diagnostics = narrow
        .call(&CallOptions::default(), (u64::MAX,))
        .expect_err("the value does not fit");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0618",
        "{diagnostics}"
    );
}

#[test]
fn a_failing_top_level_binding_fails_the_prepare() {
    let loader = MemoryLoader::new().with_file("app/rules.stav", "let bad = 1 / 0\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    let checked = check(&host, &root).expect("the program checks");
    let diagnostics = checked
        .prepare(&Limits::default())
        .expect_err("`1 / 0` stops the evaluation");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0603",
        "{diagnostics}"
    );
}

#[test]
fn an_address_that_two_entries_define_is_ambiguous() {
    let loader = MemoryLoader::new()
        .with_file("app/a.stav", "fn decide() -> Int = 1\n")
        .with_file("app/b.stav", "fn decide() -> Int = 2\n");
    let host = Host::new(loader);
    let root = RootSpec::library(
        vec!["app/a.stav".into(), "app/b.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let error = program.function::<(), i64>("decide").unwrap_err();
    assert!(matches!(error, LookupError::Ambiguous { .. }), "{error}");
}

#[test]
fn a_module_function_is_reached_through_an_entrys_alias() {
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", "import \"./lib.stav\" as lib\n")
        .with_file("app/lib.stav", "fn twice(n: Int) -> Int = n * 2\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let twice = program
        .function::<(i64,), i64>("lib.twice")
        .expect("`lib.twice` takes an `Int`");
    assert_eq!(
        twice
            .call(&CallOptions::default(), (21,))
            .expect("the call succeeds"),
        42
    );
}

#[test]
fn a_refined_parameter_is_enforced_on_a_host_call() {
    let loader = MemoryLoader::new().with_file(
        "app/rules.stav",
        "fn small(n: Int where 1..=9) -> Int = n\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let small = program
        .function::<(i64,), i64>("small")
        .expect("`small` takes an `Int`");
    assert_eq!(
        small
            .call(&CallOptions::default(), (5,))
            .expect("five is in the range"),
        5
    );
    let diagnostics = small
        .call(&CallOptions::default(), (10,))
        .expect_err("ten is outside the refinement");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0803",
        "{diagnostics}"
    );
}

#[test]
fn a_program_type_of_the_same_name_never_matches_a_host_type() {
    let loader = MemoryLoader::new().with_file(
        "app/rules.stav",
        "struct Event { weight: Int }\n\nfn weigh(event: Event) -> Int = event.weight\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/rules").ty::<Event>();
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let error = program.function::<(Event,), i64>("weigh").unwrap_err();
    assert!(matches!(error, LookupError::Mismatch { .. }), "{error}");
}

#[test]
fn a_cancelled_token_stops_the_call_with_e0616() {
    let (host, root) = library();
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let weigh = program
        .function::<(Event,), i64>("weigh")
        .expect("`weigh` takes an `Event`");
    let token = stav::CancelToken::new();
    token.cancel();
    let mut opts = CallOptions::default();
    opts.cancel = Some(&token);
    let diagnostics = weigh
        .call(&opts, (Event { weight: 3 },))
        .expect_err("the call is cancelled");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0616",
        "{diagnostics}"
    );
}

#[test]
fn a_deadline_in_the_past_stops_the_call_with_e0616() {
    let (host, root) = library();
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let weigh = program
        .function::<(Event,), i64>("weigh")
        .expect("`weigh` takes an `Event`");
    let mut opts = CallOptions::default();
    opts.deadline = Some(
        std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(1))
            .unwrap_or_else(std::time::Instant::now),
    );
    let diagnostics = weigh
        .call(&opts, (Event { weight: 3 },))
        .expect_err("the deadline has passed");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0616",
        "{diagnostics}"
    );
}

#[test]
fn a_host_call_that_trips_the_token_stops_with_e0616() {
    let loader = MemoryLoader::new().with_file(
        "app/rules.stav",
        "import \"ns/rules\" as rules\n\nfn probe() -> Int = rules.probe()\n",
    );
    let mut builder = HostBuilder::new(loader);
    let token = stav::CancelToken::new();
    let tripped = token.clone();
    builder.module("ns/rules").function(
        "probe",
        HostFn::new(move |cx: &stav::CallCx| {
            tripped.cancel();
            Ok(i64::from(cx.cancelled()))
        }),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let probe = program
        .function::<(), i64>("probe")
        .expect("`probe` takes nothing");
    let mut opts = CallOptions::default();
    opts.cancel = Some(&token);
    let diagnostics = probe
        .call(&opts, ())
        .expect_err("the token trips during the host call");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0616",
        "{diagnostics}"
    );
}

#[test]
fn a_call_cancelled_while_it_computes_stops_within_ten_milliseconds() {
    let loader = MemoryLoader::new().with_file(
        "app/spin.stav",
        "fn spin(n: Int) -> Int = fold(range(0, n), 0, fn(acc: Int, i: Int) = acc + i)\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/spin.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let spin = program
        .function::<(i64,), i64>("spin")
        .expect("`spin` takes an `Int`");
    let token = stav::CancelToken::new();
    let tripper = token.clone();
    let (sent, received) = std::sync::mpsc::channel();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let tripped = std::time::Instant::now();
        tripper.cancel();
        sent.send(tripped).expect("the call is still running");
    });
    let mut opts = CallOptions::default();
    opts.cancel = Some(&token);
    let error = spin
        .call_recorded(&opts, (10_000_000,))
        .expect_err("the token trips while the call computes");
    let stopped = std::time::Instant::now();
    let cancelled = received.recv().expect("the token was tripped");
    canceller.join().expect("the cancelling thread finishes");
    assert_eq!(
        error.diagnostics.iter().next().unwrap().diagnostic.code,
        "E0616",
        "{}",
        error.diagnostics
    );
    assert!(error.record.calls().is_empty(), "{:?}", error.record);
    assert!(error.record.inputs().is_empty(), "{:?}", error.record);
    let elapsed = stopped.saturating_duration_since(cancelled);
    assert!(
        stopped >= cancelled,
        "the call returned before the token was tripped"
    );
    assert!(
        elapsed < std::time::Duration::from_millis(10),
        "the call took {elapsed:?} after the token was tripped"
    );
}

#[test]
fn a_program_and_its_handles_are_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<stav::Program>();
    assert_send_sync::<stav::Function<'static, (Event,), i64>>();
}

#[test]
fn a_frozen_binding_keeps_a_hidden_field() {
    let loader = MemoryLoader::new().with_file(
        "app/items.stav",
        "struct Item { value: Int = 1, hidden secret: Int = 7 }\n\
         let item = Item { value = 2 }\n\
         fn secret() -> Int = item.secret\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/items.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let secret = program
        .function::<(), i64>("secret")
        .expect("`secret` takes nothing");
    let value = secret
        .call(&CallOptions::default(), ())
        .expect("the hidden field survives the freeze");
    assert_eq!(value, 7);
}

#[test]
fn a_call_copies_a_frozen_binding_only_when_it_reads_it() {
    let loader = MemoryLoader::new().with_file(
        "app/big.stav",
        "let big = range(0, 1000)\nfn one() -> Int = 1\nfn size() -> Int = len(big)\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/big.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let mut opts = CallOptions::default();
    opts.limits.steps = 5;
    program
        .function::<(), i64>("one")
        .expect("`one` takes nothing")
        .call(&opts, ())
        .expect("a call that does not read the frozen binding pays nothing for it");
    let diagnostics = program
        .function::<(), i64>("size")
        .expect("`size` takes nothing")
        .call(&opts, ())
        .expect_err("copying the frozen binding costs steps");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0611",
        "{diagnostics}"
    );
}

#[test]
fn a_program_with_a_deep_frozen_value_drops_on_a_small_stack() {
    let loader = MemoryLoader::new().with_file(
        "app/deep.stav",
        "let deep: Data = fold(range(0, 900), [], fn(acc: Data, i: Int) -> Data = [acc])\n\
         fn one() -> Int = 1\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/deep.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || drop(program))
        .expect("the thread starts")
        .join()
        .expect("dropping does not overflow the stack");
}

#[test]
fn a_parameter_refinement_reads_a_top_level_let() {
    let loader = MemoryLoader::new().with_file(
        "app/refined.stav",
        "let limit = 10\n\
         fn under(n: Int) -> Bool = n < limit\n\
         fn small(n: Int where under) -> Int = n\n\
         let bump = fn(n: Int) -> Int = n + 1\n\
         fn above(n: Int) -> Bool = n > bump(0)\n\
         fn big(n: Int where above) -> Int = n\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(
        vec!["app/refined.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let small = program
        .function::<(i64,), i64>("small")
        .expect("`small` takes an `Int`");
    assert_eq!(
        small
            .call(&CallOptions::default(), (5,))
            .expect("the refinement reads a frozen let"),
        5
    );
    let big = program
        .function::<(i64,), i64>("big")
        .expect("`big` takes an `Int`");
    assert_eq!(
        big.call(&CallOptions::default(), (3,))
            .expect("the refinement reads a function-typed let"),
        3
    );
}

#[test]
fn a_frozen_value_deeper_than_the_call_depth_is_e0617() {
    let loader = MemoryLoader::new().with_file(
        "app/deep.stav",
        "let deep: Data = fold(range(0, 6), [], fn(acc: Data, i: Int) -> Data = [acc])\n\
         fn width(d: Data) -> Int = 1\n\
         fn probe() -> Int = width(deep)\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/deep.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let probe = program
        .function::<(), i64>("probe")
        .expect("`probe` takes nothing");
    let mut opts = CallOptions::default();
    opts.limits.depth = 3;
    let diagnostics = probe
        .call(&opts, ())
        .expect_err("the frozen value is deeper than the call allows");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0617",
        "{diagnostics}"
    );
}

#[test]
fn a_program_serves_calls_from_several_threads() {
    let (host, root) = library();
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let weigh = program
                    .function::<(Event,), i64>("weigh")
                    .expect("`weigh` takes an `Event`");
                for _ in 0..10 {
                    let value = weigh
                        .call(&CallOptions::default(), (Event { weight: 3 },))
                        .expect("the call succeeds");
                    assert_eq!(value, 3);
                }
            });
        }
    });
}

#[test]
fn a_nondeterministic_call_is_recorded_with_its_function_and_span() {
    let source = "import \"ns/rules\" as rules\n\nfn probe() -> Int = rules.probe()\n";
    let loader = MemoryLoader::new().with_file("app/rules.stav", source);
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .function("probe", HostFn::new(|| Ok(7i64)).deterministic(false));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let probe = program
        .function::<(), i64>("probe")
        .expect("`probe` takes nothing");
    let (value, record) = probe
        .call_recorded(&CallOptions::default(), ())
        .expect("the call succeeds");
    assert_eq!(value, 7);
    let calls = record.calls();
    assert_eq!(calls.len(), 1, "{record:?}");
    assert_eq!(calls[0].function, "ns/rules.probe");
    let start = source
        .find("rules.probe()")
        .expect("the call is in the source");
    assert_eq!(calls[0].at.span.start, start);
    assert_eq!(calls[0].at.span.end, start + "rules.probe()".len());
    assert!(record.inputs().is_empty());
}

#[test]
fn a_recorded_read_is_returned_with_the_call() {
    let loader = MemoryLoader::new().with_file(
        "app/read.stav",
        "import \"ns/rules\" as rules\n\nfn read() -> Int = rules.read()\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/rules").function(
        "read",
        HostFn::new(|cx: &stav::CallCx| {
            cx.record_input("config", Digest::new([7; 32]));
            cx.record_input("config", Digest::new([7; 32]));
            Ok::<i64, HostError>(1)
        })
        .deterministic(false),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/read.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let (_, record) = program
        .function::<(), i64>("read")
        .expect("`read` takes nothing")
        .call_recorded(&CallOptions::default(), ())
        .expect("the call succeeds");
    assert_eq!(record.inputs().len(), 2, "{record:?}");
    assert_eq!(record.inputs()[0].name, "config");
    assert_eq!(record.inputs()[0].digest, Digest::new([7; 32]));
    assert_eq!(record.calls().len(), 1, "{record:?}");
}

#[test]
fn a_failed_call_returns_its_record() {
    let loader = MemoryLoader::new().with_file(
        "app/read.stav",
        "import \"ns/rules\" as rules\n\nfn read() -> Int = rules.read()\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/rules").function(
        "read",
        HostFn::new(|cx: &stav::CallCx| {
            cx.record_input("config", Digest::new([9; 32]));
            Err::<i64, HostError>(HostError::from("denied"))
        })
        .deterministic(false),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/read.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let error = program
        .function::<(), i64>("read")
        .expect("`read` takes nothing")
        .call_recorded(&CallOptions::default(), ())
        .expect_err("the host reports an error");
    assert_eq!(
        error.diagnostics.iter().next().unwrap().diagnostic.code,
        "E0618",
        "{}",
        error.diagnostics
    );
    assert_eq!(error.record.inputs().len(), 1, "{:?}", error.record);
    assert_eq!(error.record.calls().len(), 1, "{:?}", error.record);
    assert_eq!(error.record.calls()[0].function, "ns/rules.read");
}

#[test]
fn program_and_call_records_include_the_frozen_values() {
    let loader = MemoryLoader::new().with_file(
        "app/frozen.stav",
        "import \"ns/rules\" as rules\n\nlet seed = rules.seed()\nlet other = 1\n\nfn seed_value() -> Int = seed\nfn other_value() -> Int = other\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .function("seed", HostFn::new(|| Ok(7i64)).deterministic(false));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/frozen.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    assert_eq!(program.record().calls().len(), 1, "{:?}", program.record());
    assert_eq!(program.record().calls()[0].function, "ns/rules.seed");
    let (_, record) = program
        .function::<(), i64>("seed_value")
        .expect("`seed_value` takes nothing")
        .call_recorded(&CallOptions::default(), ())
        .expect("the call succeeds");
    assert_eq!(record.calls().len(), 1, "{record:?}");
    let (_, record) = program
        .function::<(), i64>("other_value")
        .expect("`other_value` takes nothing")
        .call_recorded(&CallOptions::default(), ())
        .expect("the call succeeds");
    assert!(record.calls().is_empty(), "{record:?}");
}

#[test]
fn an_evaluated_root_returns_its_record() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/rules\" as rules\n\nstruct Root { n: Int = 0 }\nn = rules.seed()\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .function("seed", HostFn::new(|| Ok(7i64)).deterministic(false));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let evaluated = check(&host, &root)
        .expect("the program checks")
        .eval(&Limits::default())
        .expect("the root evaluates");
    assert_eq!(evaluated.record().calls().len(), 1);
}

#[test]
fn a_reused_default_fragment_keeps_its_record() {
    let loader = MemoryLoader::new().with_file(
        "app/default.stav",
        "import \"ns/rules\" as rules\n\nstruct S { x: Int = rules.seed() }\n\nlet a = S {}\nlet b = S {}\n\nfn ax() -> Int = a.x\nfn bx() -> Int = b.x\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .function("seed", HostFn::new(|| Ok(7i64)).deterministic(false));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(
        vec!["app/default.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    assert_eq!(
        program.record().calls().len(),
        1,
        "the default ran once: {:?}",
        program.record()
    );
    for name in ["ax", "bx"] {
        let (_, record) = program
            .function::<(), i64>(name)
            .expect("the function takes nothing")
            .call_recorded(&CallOptions::default(), ())
            .expect("the call succeeds");
        assert_eq!(record.calls().len(), 1, "{name}: {record:?}");
        assert_eq!(record.calls()[0].function, "ns/rules.seed", "{name}");
    }
}

#[test]
fn a_frozen_value_reusing_a_cached_default_records_it() {
    let loader = MemoryLoader::new().with_file(
        "app/default.stav",
        "import \"ns/rules\" as rules\n\nstruct S { x: Int = rules.seed() }\nstruct Root { a: Int = 0 }\n\nlet p: Part<Root> = part { a = S {}.x }\nlet b = S {}\ninclude p\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .function("seed", HostFn::new(|| Ok(7i64)).deterministic(false));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::new(
        "Root",
        vec!["app/default.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    assert_eq!(
        program.record().calls().len(),
        1,
        "the frozen value depends on the cached default: {:?}",
        program.record()
    );
}

#[test]
fn records_keep_the_order_the_evaluation_made_them() {
    let loader = MemoryLoader::new().with_file(
        "app/order.stav",
        "import \"ns/rules\" as rules\n\nlet one = rules.first()\nlet two = one + rules.second()\n\nfn value() -> Int = two\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .function("first", HostFn::new(|| Ok(1i64)).deterministic(false));
    builder
        .module("ns/rules")
        .function("second", HostFn::new(|| Ok(2i64)).deterministic(false));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/order.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let names: Vec<&str> = program
        .record()
        .calls()
        .iter()
        .map(|call| call.function.as_str())
        .collect();
    assert_eq!(
        names,
        ["ns/rules.first", "ns/rules.second"],
        "{:?}",
        program.record()
    );
    let (_, record) = program
        .function::<(), i64>("value")
        .expect("`value` takes nothing")
        .call_recorded(&CallOptions::default(), ())
        .expect("the call succeeds");
    let names: Vec<&str> = record
        .calls()
        .iter()
        .map(|call| call.function.as_str())
        .collect();
    assert_eq!(names, ["ns/rules.first", "ns/rules.second"], "{record:?}");
}

#[test]
fn a_deterministic_host_call_is_not_recorded() {
    let loader = MemoryLoader::new().with_file(
        "app/plain.stav",
        "import \"ns/rules\" as rules\n\nfn probe() -> Int = rules.probe()\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .function("probe", HostFn::new(|| Ok(7i64)));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/plain.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let (_, record) = program
        .function::<(), i64>("probe")
        .expect("`probe` takes nothing")
        .call_recorded(&CallOptions::default(), ())
        .expect("the call succeeds");
    assert!(record.calls().is_empty(), "{record:?}");
}

#[test]
fn a_frozen_value_keeps_the_reads_of_its_host_calls() {
    let loader = MemoryLoader::new().with_file(
        "app/read.stav",
        "import \"ns/rules\" as rules\n\nlet seed = rules.read()\nfn value() -> Int = seed\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/rules").function(
        "read",
        HostFn::new(|cx: &stav::CallCx| {
            cx.record_input("config", Digest::new([3; 32]));
            Ok::<i64, HostError>(7)
        })
        .deterministic(false),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/read.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    assert_eq!(program.record().inputs().len(), 1);
    let (_, record) = program
        .function::<(), i64>("value")
        .expect("`value` takes nothing")
        .call_recorded(&CallOptions::default(), ())
        .expect("the call succeeds");
    assert_eq!(record.inputs().len(), 1, "{record:?}");
    assert_eq!(record.inputs()[0].name, "config");
}

#[test]
fn every_higher_order_host_call_is_recorded() {
    let loader = MemoryLoader::new().with_file(
        "app/many.stav",
        "import \"ns/rules\" as rules\n\nfn many() -> Int = len(map(range(0, 3), fn(i: Int) -> Int = rules.probe()))\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .function("probe", HostFn::new(|| Ok(1i64)).deterministic(false));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/many.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let (_, record) = program
        .function::<(), i64>("many")
        .expect("`many` takes nothing")
        .call_recorded(&CallOptions::default(), ())
        .expect("the call succeeds");
    assert_eq!(record.calls().len(), 3, "{record:?}");
}

#[test]
fn a_cancelled_call_returns_its_record() {
    let loader = MemoryLoader::new().with_file(
        "app/rules.stav",
        "import \"ns/rules\" as rules\n\nfn probe() -> Int = rules.probe()\n",
    );
    let mut builder = HostBuilder::new(loader);
    let token = stav::CancelToken::new();
    let tripped = token.clone();
    builder.module("ns/rules").function(
        "probe",
        HostFn::new(move |_cx: &stav::CallCx| {
            tripped.cancel();
            Ok::<i64, HostError>(1)
        })
        .deterministic(false),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let mut opts = CallOptions::default();
    opts.cancel = Some(&token);
    let error = program
        .function::<(), i64>("probe")
        .expect("`probe` takes nothing")
        .call_recorded(&opts, ())
        .expect_err("the token trips during the host call");
    assert_eq!(
        error.diagnostics.iter().next().unwrap().diagnostic.code,
        "E0616",
        "{}",
        error.diagnostics
    );
    assert_eq!(error.record.calls().len(), 1, "{:?}", error.record);
    assert_eq!(error.record.calls()[0].function, "ns/rules.probe");
}

fn steps_for(program: &stav::Program, address: &str, steps: u64) -> Result<i64, String> {
    let mut opts = CallOptions::default();
    opts.limits.steps = steps;
    match address {
        "add" => program
            .function::<(i64, i64), i64>("add")
            .expect("`add` takes two `Int`s")
            .call(&opts, (2, 3))
            .map_err(|errors| errors.to_string()),
        "total" => program
            .function::<(i64,), i64>("total")
            .expect("`total` takes an `Int`")
            .call(&opts, (2,))
            .map_err(|errors| errors.to_string()),
        _ => unreachable!("the test names a known function"),
    }
}

fn fewest_steps(program: &stav::Program, address: &str, upper: u64) -> u64 {
    let (mut low, mut high) = (1, upper);
    while low < high {
        let mid = (low + high) / 2;
        if steps_for(program, address, mid).is_ok() {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    low
}

#[test]
fn a_thousand_calls_from_four_threads_are_identical_and_charged_the_same() {
    let loader = MemoryLoader::new().with_file(
        "app/bench.stav",
        "let base = 10\nfn add(a: Int, b: Int) -> Int = a + b\nfn total(a: Int) -> Int = base + add(a, 1)\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/bench.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    for (address, expected) in [("add", 5), ("total", 13)] {
        let minimal = fewest_steps(&program, address, 10_000);
        assert!(
            steps_for(&program, address, minimal).is_ok(),
            "{address} does not fit {minimal} steps"
        );
        if minimal > 1 {
            let error = steps_for(&program, address, minimal - 1)
                .expect_err("one step less must stop the call");
            assert!(error.contains("E0611"), "{address}: {error}");
        }
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let mut opts = CallOptions::default();
                    opts.limits.steps = minimal;
                    for _ in 0..250 {
                        let value = match address {
                            "add" => program
                                .function::<(i64, i64), i64>("add")
                                .expect("`add` takes two `Int`s")
                                .call(&opts, (2, 3))
                                .expect("every call fits the same steps"),
                            "total" => program
                                .function::<(i64,), i64>("total")
                                .expect("`total` takes an `Int`")
                                .call(&opts, (2,))
                                .expect("every call fits the same steps"),
                            _ => unreachable!("the test names a known function"),
                        };
                        assert_eq!(value, expected);
                    }
                });
            }
        });
        let reduced = minimal - 1;
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let mut opts = CallOptions::default();
                    opts.limits.steps = reduced;
                    for _ in 0..250 {
                        let diagnostics = match address {
                            "add" => program
                                .function::<(i64, i64), i64>("add")
                                .expect("`add` takes two `Int`s")
                                .call(&opts, (2, 3))
                                .expect_err("one step less must stop every call"),
                            "total" => program
                                .function::<(i64,), i64>("total")
                                .expect("`total` takes an `Int`")
                                .call(&opts, (2,))
                                .expect_err("one step less must stop every call"),
                            _ => unreachable!("the test names a known function"),
                        };
                        assert_eq!(
                            diagnostics.iter().next().unwrap().diagnostic.code,
                            "E0611",
                            "{address}: {diagnostics}"
                        );
                    }
                });
            }
        });
    }
}

#[test]
fn a_failing_function_typed_binding_fails_prepare() {
    let loader = MemoryLoader::new().with_file(
        "app/fail.stav",
        "let bad: Fn(Int) -> Int = fail(\"boom\")\nfn ok() -> Int = 1\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/fail.stav".into()], vec![ImportRoot::new("app")]);
    let errors = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect_err("the failing function-typed binding stops prepare");
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.code,
        "E0608",
        "{errors}"
    );
}
