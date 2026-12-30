//! Calls functions of a prepared program through typed handles.

use std::collections::BTreeMap;

use stav::{
    Arg, CallOptions, Capability, Digest, Host, HostBuilder, HostError, HostFn, HostValue,
    ImportRoot, Limits, LookupError, MemoryLoader, Param, RootSpec, Signature, StavTy, StavType,
    SymbolType, Value, check,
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
fn calls_inside_and_after_each_other_do_not_share_state() {
    let numbers = MemoryLoader::new().with_file(
        "app/numbers.stav",
        "fn count(n: Int) -> Int = fold(range(0, n), 0, fn(sum: Int, i: Int) = sum + 1)
         fn missing(n: Int) -> Int = [n][1]\n",
    );
    let host = Host::new(numbers);
    let root = RootSpec::library(
        vec!["app/numbers.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let inner = check(&host, &root).expect("the program checks");
    let inner = inner.prepare(&Limits::default()).expect("it prepares");

    let outer = MemoryLoader::new().with_file(
        "app/rules.stav",
        "import \"ns/rules\" as rules

         fn around(n: Int) -> List<Int> = [n, rules.inner(n), n + 1, rules.inner(n + 1), n + 2]\n",
    );
    let mut builder = HostBuilder::new(outer);
    builder.module("ns/rules").function(
        "inner",
        HostFn::new(move |_: &stav::CallCx, n: i64| {
            let count = inner.function::<(i64,), i64>("count").expect("it exists");
            let missing = inner.function::<(i64,), i64>("missing").expect("it exists");
            missing
                .call(&CallOptions::default(), (n,))
                .expect_err("the list has one item");
            count
                .call(&CallOptions::default(), (n * 100,))
                .map_err(|error| HostError::Message(error.to_string()))
        }),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/rules.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root).expect("the program checks");
    let program = program.prepare(&Limits::default()).expect("it prepares");
    let around = program
        .function::<(i64,), Vec<i64>>("around")
        .expect("it exists");
    for n in [3, 0, 7] {
        let list = around.call(&CallOptions::default(), (n,));
        let list = list.expect("the call succeeds");
        assert_eq!(list, [n, n * 100, n + 1, (n + 1) * 100, n + 2]);
    }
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
    // Another process can delay one attempt for any time, but not every one.
    let mut fastest = std::time::Duration::MAX;
    for _ in 0..5 {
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
        assert!(
            stopped >= cancelled,
            "the call returned before the token was tripped"
        );
        fastest = fastest.min(stopped.duration_since(cancelled));
        if fastest < std::time::Duration::from_millis(10) {
            return;
        }
    }
    panic!("the fastest of five calls took {fastest:?} after the token was tripped");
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
fn a_map_with_refined_keys_is_a_typed_map() {
    let loader = MemoryLoader::new().with_file(
        "app/names.stav",
        "type Key = Str where nonEmpty\n\
         type Level = low | high\n\
         fn count(m: Map<Key, Int>) -> Int = len(m)\n\
         fn same(m: List<Map<Key, Int>>) -> List<Map<Key, Int>> = m\n\
         fn own(m: Map<Key, Int>) -> Map<Key, Int> = m\n\
         fn levels(m: Map<Level, Int>) -> Int = len(m)\n",
    );
    let root = RootSpec::library(vec!["app/names.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&Host::new(loader), &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let named = |key: &str| BTreeMap::from([(key.to_owned(), 1)]);
    let options = CallOptions::default();
    let count = program
        .function::<(BTreeMap<String, i64>,), i64>("count")
        .expect("`count` takes a map");
    assert_eq!(count.call(&options, (named("a"),)).unwrap(), 1);
    let errors = count
        .call(&options, (named(""),))
        .expect_err("the key is empty");
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0803");
    let same = program
        .function::<(Vec<BTreeMap<String, i64>>,), Vec<BTreeMap<String, i64>>>("same")
        .expect("`same` takes and returns maps");
    assert_eq!(
        same.call(&options, (vec![named("a")],)).unwrap(),
        [named("a")]
    );
    let own = program
        .function::<(BTreeMap<String, i64>,), BTreeMap<String, i64>>("own")
        .expect("`own` takes and returns a map");
    assert_eq!(own.call(&options, (named("a"),)).unwrap(), named("a"));
    assert!(
        program
            .function::<(BTreeMap<String, i64>,), i64>("levels")
            .is_err()
    );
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
fn a_frozen_copy_over_the_step_budget_is_refused_before_its_elements_are_read() {
    let loader = MemoryLoader::new().with_file(
        "app/blobs.stav",
        "struct Pair { blobs: List<Bytes>, label: Str }\n\
         let pair = Pair { blobs = map(range(0, 100000), fn(i) = b\"\"), label = \"too long\" }\n\
         fn count() -> Int = len(pair.blobs)\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/blobs.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let mut opts = CallOptions::default();
    opts.limits.steps = 1000;
    opts.limits.string_bytes = 4;
    let diagnostics = program
        .function::<(), i64>("count")
        .expect("`count` takes nothing")
        .call(&opts, ())
        .expect_err("the slots of the list alone exceed the step budget");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0611",
        "the label after the list must not be read: {diagnostics}"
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

#[test]
fn a_deadline_that_passes_during_a_loop_stops_it() {
    let text =
        "fn total(n: Int) -> Int = fold(range(0, n), 0, fn(s: Int, i: Int) = (s + i) % 1009)\n";
    let loader = MemoryLoader::new().with_file("app/loop.stav", text);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/loop.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("it prepares");
    let mut opts = CallOptions::default();
    opts.limits.steps = u64::MAX;
    opts.limits.collection_len = u64::MAX;
    opts.limits.value_bytes = u64::MAX;
    opts.deadline = Some(std::time::Instant::now() + std::time::Duration::from_millis(20));
    let diagnostics = program
        .function::<(i64,), i64>("total")
        .expect("`total` takes an `Int`")
        .call(&opts, (20_000_000,))
        .expect_err("the deadline passes before the loop ends");
    let first = &diagnostics.iter().next().unwrap().diagnostic;
    assert_eq!(first.code, "E0616", "{diagnostics}");
    let callback = text.find("(s + i)").expect("the callback has a body");
    assert!(first.span.start as usize >= callback, "{diagnostics}");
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
fn first_calls_that_start_together_give_what_a_later_call_gives() {
    let loader = MemoryLoader::new().with_file(
        "app/first.stav",
        "let step = fn(x: Int) = x * 3\n\
         fn small(n: Int) -> Int where ..=90 = if n > 2 { step(n) } else { n + 1 }\n\
         fn all(n: Int) -> Int =\n  \
         fold([for i in range(0, n) -> small(i)], 0, fn(a, x) = a + x) + len(\"#{n}-#{small(n)}\")\n",
    );
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/first.stav".into()], vec![ImportRoot::new("app")]);
    let prepared = || {
        check(&host, &root)
            .expect("the program checks")
            .prepare(&Limits::default())
            .expect("it prepares")
    };
    let call = |program: &stav::Program, steps, token: Option<&stav::CancelToken>| {
        let mut opts = CallOptions::default();
        opts.limits.steps = steps;
        opts.cancel = token;
        program
            .function::<(i64,), i64>("all")
            .expect("`all` takes an `Int`")
            .call(&opts, (9,))
            .map_err(|errors| errors.to_string())
    };
    let program = prepared();
    let limits: Vec<u64> = (0..250).collect();
    let later: Vec<_> = limits
        .iter()
        .map(|&steps| call(&program, steps, None))
        .collect();
    assert!(
        later[0].is_err() && later[249].is_ok(),
        "the limits must reach from a stop to a result: {:?}",
        later[249]
    );

    for round in 0..8 {
        let program = prepared();
        let start = std::sync::Barrier::new(4);
        let token = stav::CancelToken::new();
        std::thread::scope(|scope| {
            for thread in 0..4 {
                let (program, start, token) = (&program, &start, &token);
                let (call, limits, later) = (&call, &limits, &later);
                scope.spawn(move || {
                    start.wait();
                    if thread == 0 {
                        let cancelled = call(program, 249, Some(token));
                        assert!(
                            cancelled == later[249]
                                || cancelled.as_ref().is_err_and(|e| e.contains("E0616")),
                            "{cancelled:?}"
                        );
                    } else if thread == 1 {
                        token.cancel();
                    }
                    for i in 0..limits.len() {
                        let i = (i + 249 + thread * round) % limits.len();
                        assert_eq!(call(program, limits[i], None), later[i]);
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

#[test]
fn a_dynamic_handle_matches_a_typed_one() {
    let loader = MemoryLoader::new().with_file("app/lib.stav", "fn twice(n: Int) -> Int = n * 2\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let typed = program
        .function::<(i64,), i64>("twice")
        .expect("`twice` takes an `Int`");
    let dynamic = program
        .function_dyn(
            "twice",
            &Signature::new()
                .param(Param::of::<i64>())
                .returns(Param::of::<i64>()),
        )
        .expect("`twice` takes an `Int`");
    assert_eq!(dynamic.params(), ["Int"]);
    let expected = typed
        .call(&CallOptions::default(), (21,))
        .expect("the typed call succeeds");
    let got = dynamic
        .call(&CallOptions::default(), vec![Arg::Value(Value::Int(21))])
        .expect("the dynamic call succeeds");
    assert_eq!(got, Value::Int(expected));
}

#[test]
fn a_dynamic_parameter_takes_any_declared_type() {
    let loader =
        MemoryLoader::new().with_file("app/lib.stav", "fn width(settings: Data) -> Int = 1\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let width = program
        .function_dyn(
            "width",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::of::<i64>()),
        )
        .expect("the contract accepts the declared `Data`");
    let settings = Value::Struct {
        name: "Settings".to_owned(),
        fields: vec![
            ("name".to_owned(), Value::Str("toc".to_owned())),
            (
                "labels".to_owned(),
                Value::Map(vec![("a".to_owned(), Value::Int(1))]),
            ),
        ],
    };
    assert_eq!(
        width
            .call(&CallOptions::default(), vec![Arg::Value(settings)])
            .expect("a `Data` parameter takes any value"),
        Value::Int(1)
    );
}

#[test]
fn a_dynamic_argument_that_does_not_fit_is_e0824_at_its_path() {
    let source = "struct Settings { name: Str, labels: Map<Str, List<Int>> }\n\n\
                  fn label(settings: Settings) -> Str = settings.name\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let label = program
        .function_dyn(
            "label",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::of::<String>()),
        )
        .expect("`label` takes a `Settings`");
    assert_eq!(label.params(), ["Settings"]);
    let settings = |labels: Value| Value::Struct {
        name: "Settings".to_owned(),
        fields: vec![
            ("name".to_owned(), Value::Str("toc".to_owned())),
            ("labels".to_owned(), labels),
        ],
    };
    let broken = Value::Map(vec![(
        "a".to_owned(),
        Value::List(vec![Value::Int(1), Value::Str("x".to_owned())]),
    )]);
    let diagnostics = label
        .call(&CallOptions::default(), vec![Arg::Value(settings(broken))])
        .expect_err("the second element of `labels.a` is a `Str`");
    let first = diagnostics.iter().next().unwrap();
    assert_eq!(first.diagnostic.code, "E0824", "{diagnostics}");
    let message = &first.diagnostic.message;
    assert!(message.contains("`settings`"), "{message}");
    assert!(message.contains("labels.a.1"), "{message}");
    assert!(message.contains("expected `Int`"), "{message}");

    let fitting = Value::Map(vec![(
        "a".to_owned(),
        Value::List(vec![Value::Int(1), Value::Int(2)]),
    )]);
    assert_eq!(
        label
            .call(&CallOptions::default(), vec![Arg::Value(settings(fitting))])
            .expect("the value fits"),
        Value::Str("toc".to_owned())
    );
}

#[test]
fn a_dynamic_argument_is_checked_before_any_step_is_charged() {
    let source = "struct Settings { name: Str }\n\n\
                  let bump: Fn(Int) -> Int = fn(x: Int) = x + 1\n\n\
                  fn label(settings: Settings) -> Str = settings.name\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let label = program
        .function_dyn(
            "label",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::of::<String>()),
        )
        .expect("`label` takes a `Settings`");
    let mut limits = Limits::default();
    limits.steps = 0;
    let mut opts = CallOptions::default();
    opts.limits = limits;
    let settings = Value::Struct {
        name: "Settings".to_owned(),
        fields: vec![("name".to_owned(), Value::Int(1))],
    };
    let diagnostics = label
        .call(&opts, vec![Arg::Value(settings)])
        .expect_err("the value does not fit");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0824",
        "{diagnostics}"
    );
    // The top-level binding holds a function, so no call freezes it: a call
    // evaluates it and charges a step, which proves that the `E0824` above
    // came before the bindings ran.
    let settings = Value::Struct {
        name: "Settings".to_owned(),
        fields: vec![("name".to_owned(), Value::Str("toc".to_owned()))],
    };
    let diagnostics = label
        .call(&opts, vec![Arg::Value(settings)])
        .expect_err("the binding needs a step that the call cannot spend");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0611",
        "{diagnostics}"
    );
}

#[test]
fn a_dynamic_argument_for_a_field_with_a_default_may_leave_it_out() {
    let source = "struct Settings { name: Str, retries: Int = 3 }\n\n\
                  fn retries(settings: Settings) -> Int = settings.retries\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let retries = program
        .function_dyn(
            "retries",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::of::<i64>()),
        )
        .expect("`retries` takes a `Settings`");
    let settings = Value::Struct {
        name: "Settings".to_owned(),
        fields: vec![("name".to_owned(), Value::Str("toc".to_owned()))],
    };
    assert_eq!(
        retries
            .call(&CallOptions::default(), vec![Arg::Value(settings)])
            .expect("the missing field takes its default"),
        Value::Int(3)
    );
}

#[test]
fn a_data_argument_may_not_hold_a_non_finite_float() {
    let loader = MemoryLoader::new().with_file("app/lib.stav", "fn width(x: Data) -> Int = 1\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let width = program
        .function_dyn(
            "width",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::of::<i64>()),
        )
        .expect("`width` takes a `Data`");
    let value = Value::List(vec![Value::Float(f64::NAN)]);
    let diagnostics = width
        .call(&CallOptions::default(), vec![Arg::Value(value)])
        .expect_err("a `Data` value may not hold a non-finite float");
    let first = diagnostics.iter().next().unwrap();
    assert_eq!(first.diagnostic.code, "E0824", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("0"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_dynamic_handle_whose_contract_differs_fails_at_the_lookup() {
    let source = "fn twice(n: Int) -> Int = n * 2\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    for expect in [
        Signature::new().returns(Param::of::<i64>()),
        Signature::new()
            .param(Param::of::<String>())
            .returns(Param::of::<i64>()),
        Signature::new()
            .param(Param::Dynamic)
            .param(Param::Dynamic)
            .returns(Param::of::<i64>()),
        Signature::new()
            .param(Param::Dynamic)
            .returns(Param::of::<String>()),
    ] {
        let error = program.function_dyn("twice", &expect).unwrap_err();
        assert!(matches!(error, LookupError::Mismatch { .. }), "{error}");
        assert!(error.to_string().contains("Fn(Int) -> Int"), "{error}");
    }
    let error = program
        .function_dyn(
            "twice",
            &Signature::new()
                .param(Param::of::<String>())
                .returns(Param::of::<i64>()),
        )
        .unwrap_err();
    assert!(error.to_string().contains("Fn(Str) -> Int"), "{error}");
    let twice = program
        .function_dyn(
            "twice",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("the contract accepts any signature");
    let diagnostics = twice
        .call(&CallOptions::default(), Vec::new())
        .expect_err("`twice` takes one argument");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0824",
        "{diagnostics}"
    );
}

#[test]
fn a_dynamic_call_is_recorded() {
    let loader = MemoryLoader::new().with_file(
        "app/lib.stav",
        "import \"ns/rules\" as rules\n\nfn probe() -> Int = rules.probe()\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/rules")
        .function("probe", HostFn::new(|| Ok(1i64)).deterministic(false));
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let probe = program
        .function_dyn("probe", &Signature::new().returns(Param::of::<i64>()))
        .expect("`probe` takes nothing");
    let (value, record) = probe
        .call_recorded(&CallOptions::default(), Vec::new())
        .expect("the call succeeds");
    assert_eq!(value, Value::Int(1));
    assert_eq!(record.calls().len(), 1, "{record:?}");
    assert_eq!(record.calls()[0].function, "ns/rules.probe");
}

#[test]
fn a_capability_argument_to_a_typed_parameter_is_e0824() {
    struct Dir;

    let loader = MemoryLoader::new().with_file("app/lib.stav", "fn twice(n: Int) -> Int = n * 2\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let twice = program
        .function_dyn(
            "twice",
            &Signature::new()
                .param(Param::of::<i64>())
                .returns(Param::of::<i64>()),
        )
        .expect("`twice` takes an `Int`");
    let args = vec![Arg::from(Capability::new(Dir))];
    let diagnostics = twice
        .call(&CallOptions::default(), args)
        .expect_err("`Int` is not an opaque type");
    let first = diagnostics.iter().next().unwrap();
    assert_eq!(first.diagnostic.code, "E0824", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("not an opaque type"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_handle_over_a_capability_result_is_refused() {
    struct Dir;

    let loader = MemoryLoader::new().with_file("app/lib.stav", "fn twice(n: Int) -> Int = n * 2\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    for expect in [
        Signature::new().returns(Param::of::<Capability<Dir>>()),
        Signature::new().returns(Param::of::<Option<Capability<Dir>>>()),
        Signature::new().returns(Param::capability::<Dir>()),
    ] {
        let error = program.function_dyn("twice", &expect).unwrap_err();
        assert!(
            matches!(error, LookupError::ReturnsCapability { .. }),
            "{error}"
        );
    }
    let error = program
        .function::<(), Capability<Dir>>("twice")
        .unwrap_err();
    assert!(
        matches!(error, LookupError::ReturnsCapability { .. }),
        "{error}"
    );
    let error = program
        .function::<(), Option<Capability<Dir>>>("twice")
        .unwrap_err();
    assert!(
        matches!(error, LookupError::ReturnsCapability { .. }),
        "{error}"
    );
}

#[test]
fn a_host_function_sees_the_string_limit_of_the_call() {
    let loader = MemoryLoader::new().with_file(
        "app/lib.stav",
        "import \"ns/rules\" as rules\n\nfn limit() -> Int = rules.limit()\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("ns/rules").function(
        "limit",
        HostFn::new(|cx: &stav::CallCx| Ok(cx.string_limit() as i64)),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let limit = program
        .function::<(), i64>("limit")
        .expect("`limit` takes nothing");
    let mut limits = Limits::default();
    limits.string_bytes = 8;
    let mut options = CallOptions::default();
    options.limits = limits;
    assert_eq!(limit.call(&options, ()).expect("the limit is read"), 8);
}

#[test]
fn a_dynamic_handle_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<stav::FunctionDyn<'static>>();
}

#[test]
fn a_dynamic_argument_fits_the_shapes_of_its_parameter() {
    let source = "type Mode = fast | slow(level: Int)\n\
                  struct Job { mode: Mode, tags: Set<Str>, note: Option<Str>, retries: Int = 1 }\n\n\
                  fn run(job: Job) -> Int = job.retries\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let run = program
        .function_dyn(
            "run",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::of::<i64>()),
        )
        .expect("`run` takes a `Job`");
    let field = |name: &str, value: Value| (name.to_owned(), value);
    let job = |fields: Vec<(String, Value)>| Value::Struct {
        name: "Job".to_owned(),
        fields,
    };
    let slow = |fields: Vec<(String, Value)>| Value::Variant {
        ty: "Mode".to_owned(),
        name: "slow".to_owned(),
        fields: Some(fields),
    };
    let cases: Vec<(Value, Option<&str>)> = vec![
        (
            job(vec![
                field("mode", Value::Str("fast".to_owned())),
                field("tags", Value::Set(vec![Value::Str("a".to_owned())])),
            ]),
            None,
        ),
        (
            job(vec![
                field("mode", slow(vec![field("level", Value::Int(2))])),
                field("tags", Value::Set(vec![Value::Str("a".to_owned())])),
                field("note", Value::None),
                field("retries", Value::Int(5)),
            ]),
            None,
        ),
        (
            job(vec![
                field("mode", Value::Str("fast".to_owned())),
                field("tags", Value::Set(Vec::new())),
                field("extra", Value::Int(1)),
            ]),
            Some("`Job` has no field `extra`"),
        ),
        (
            job(vec![field("tags", Value::Set(Vec::new()))]),
            Some("the field `mode` is missing"),
        ),
        (
            job(vec![
                field("mode", Value::Str("medium".to_owned())),
                field("tags", Value::Set(Vec::new())),
            ]),
            Some("`medium` is no variant without fields of `Mode`"),
        ),
        (
            job(vec![
                field("mode", Value::Str("slow".to_owned())),
                field("tags", Value::Set(Vec::new())),
            ]),
            Some("`slow` is no variant without fields of `Mode`"),
        ),
        (
            job(vec![
                field("mode", Value::Str("fast".to_owned())),
                field("tags", Value::Set(Vec::new())),
                field("note", Value::Int(3)),
            ]),
            Some("note"),
        ),
        (
            job(vec![
                field("mode", Value::Str("fast".to_owned())),
                field("tags", Value::Str("a".to_owned())),
            ]),
            Some("tags"),
        ),
        (
            job(vec![
                field("mode", Value::Str("fast".to_owned())),
                field("tags", Value::Set(vec![Value::Int(1)])),
            ]),
            Some("tags.0"),
        ),
        (
            job(vec![
                field(
                    "mode",
                    slow(vec![field("level", Value::Str("x".to_owned()))]),
                ),
                field("tags", Value::Set(Vec::new())),
            ]),
            Some("mode.slow.level"),
        ),
    ];
    for (value, expected) in cases {
        let result = run.call(&CallOptions::default(), vec![Arg::Value(value)]);
        let Some(reason) = expected else {
            assert!(result.is_ok(), "the value fits: {result:?}");
            continue;
        };
        let diagnostics = result.expect_err("the value does not fit");
        let first = diagnostics.iter().next().unwrap();
        assert_eq!(first.diagnostic.code, "E0824", "{diagnostics}");
        assert!(
            first.diagnostic.message.contains(reason),
            "{reason}: {}",
            first.diagnostic.message
        );
    }
}

#[test]
fn a_dynamic_symbol_argument_the_host_rejects_is_e0824() {
    fn package(text: &str) -> Result<String, String> {
        if text.contains(' ') {
            return Err("a package has no spaces".to_owned());
        }
        Ok(text.to_lowercase())
    }

    let source = "struct Job { deps: List<Pkg> }\n\nfn count(job: Job) -> Int = len(job.deps)\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let mut builder = HostBuilder::new(loader);
    builder.symbols.push(SymbolType {
        name: "Pkg".to_owned(),
        words: true,
        strings: true,
        constructor: "pkg".to_owned(),
        parse: package,
        values: Vec::new(),
        complete: false,
        values_from: None,
    });
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let count = program
        .function_dyn(
            "count",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::of::<i64>()),
        )
        .expect("`count` takes a `Job`");
    let with = |deps: Vec<Value>| Value::Struct {
        name: "Job".to_owned(),
        fields: vec![("deps".to_owned(), Value::List(deps))],
    };
    let diagnostics = count
        .call(
            &CallOptions::default(),
            vec![Arg::Value(with(vec![Value::Str("a b".to_owned())]))],
        )
        .expect_err("the host rejects the symbol text");
    let first = diagnostics.iter().next().unwrap();
    assert_eq!(first.diagnostic.code, "E0824", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("deps.0"),
        "{}",
        first.diagnostic.message
    );
    assert!(
        first.diagnostic.message.contains("no spaces"),
        "{}",
        first.diagnostic.message
    );
    assert_eq!(
        count
            .call(
                &CallOptions::default(),
                vec![Arg::Value(with(vec![Value::Str("Core".to_owned())]))],
            )
            .expect("the host accepts the symbol text"),
        Value::Int(1)
    );
}

#[test]
fn a_dynamic_result_is_the_evaluated_value() {
    let source = "struct Item { name: Str as \"Name\", hidden secret: Str = \"s\" }\n\n\
                  fn item() -> Item = Item { name = \"x\" }\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let item = program
        .function_dyn("item", &Signature::new().returns(Param::Dynamic))
        .expect("`item` takes nothing");
    let value = item
        .call(&CallOptions::default(), Vec::new())
        .expect("the call succeeds");
    assert_eq!(
        value,
        Value::Struct {
            name: "Item".to_owned(),
            fields: vec![("Name".to_owned(), Value::Str("x".to_owned()))],
        }
    );
}

#[test]
fn a_dynamic_handle_over_a_function_result_is_refused() {
    let source = "struct S { a: Int = 1 }\n\n\
                  fn make() -> Fn(Int) -> Int = fn(x: Int) = x\n\n\
                  fn body() -> Part<S> = part { a = 2 }\n\n\
                  fn handlers() -> List<Fn(Int) -> Int> = [fn(x: Int) = x]\n\n\
                  fn parts() -> Map<Str, Part<S>> = { a = part { a = 3 } }\n\n\
                  fn maybe() -> Option<Fn(Int) -> Int> = none\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    for address in ["make", "body", "handlers", "parts", "maybe"] {
        let error = program
            .function_dyn(address, &Signature::new().returns(Param::Dynamic))
            .unwrap_err();
        assert!(
            matches!(error, LookupError::ReturnsNoValue { .. }),
            "{address}: {error}"
        );
    }
}

#[test]
fn a_dynamic_call_returns_the_record_of_a_failure() {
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
        .function_dyn("read", &Signature::new().returns(Param::Dynamic))
        .expect("`read` takes nothing")
        .call_recorded(&CallOptions::default(), Vec::new())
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
fn a_dynamic_refined_parameter_is_enforced() {
    let loader =
        MemoryLoader::new().with_file("app/lib.stav", "fn small(n: Int where 1..=9) -> Int = n\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let small = program
        .function_dyn(
            "small",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`small` takes an `Int`");
    assert_eq!(
        small
            .call(&CallOptions::default(), vec![Arg::Value(Value::Int(5))])
            .expect("five is in the range"),
        Value::Int(5)
    );
    let diagnostics = small
        .call(&CallOptions::default(), vec![Arg::Value(Value::Int(10))])
        .expect_err("ten is outside the refinement");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0803",
        "{diagnostics}"
    );
}

#[test]
fn a_dynamic_option_does_not_count_a_depth_level() {
    let loader =
        MemoryLoader::new().with_file("app/lib.stav", "fn take(x: Option<List<Int>>) -> Int = 1\n");
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let take = program
        .function_dyn(
            "take",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`take` takes an `Option<List<Int>>`");
    let mut limits = Limits::default();
    limits.depth = 1;
    let mut opts = CallOptions::default();
    opts.limits = limits;
    assert_eq!(
        take.call(&opts, vec![Arg::Value(Value::List(vec![Value::Int(1)]))])
            .expect("the list is one level deep, as the typed path measures it"),
        Value::Int(1)
    );
}

#[test]
fn a_hidden_field_is_accepted_as_an_argument() {
    let source = "struct Item { name: Str as \"Name\", hidden secret: Str = \"s\" }\n\n\
                  fn name(item: Item) -> Str = \"#{item.name}/#{item.secret}\"\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let name = program
        .function_dyn(
            "name",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::of::<String>()),
        )
        .expect("`name` takes an `Item`");
    let item = Value::Struct {
        name: "Item".to_owned(),
        fields: vec![
            ("name".to_owned(), Value::Str("x".to_owned())),
            ("secret".to_owned(), Value::Str("hidden".to_owned())),
        ],
    };
    assert_eq!(
        name.call(&CallOptions::default(), vec![Arg::Value(item)])
            .expect("a struct argument carries every field"),
        Value::Str("x/hidden".to_owned())
    );
}

#[test]
fn a_struct_of_many_fields_is_filled_by_name() {
    let count = 40;
    let declared: Vec<String> = (0..count).map(|i| format!("f{i}: Int")).collect();
    let source = format!(
        "struct Wide {{ {} }}\n\nfn ends(wide: Wide) -> Int = wide.f0 * 100 + wide.f39\n",
        declared.join(", ")
    );
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&Host::new(loader), &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let expect = Signature::new()
        .param(Param::Dynamic)
        .returns(Param::of::<i64>());
    let ends = program
        .function_dyn("ends", &expect)
        .expect("`ends` takes a `Wide`");
    let call = |fields: Vec<(String, Value)>| {
        let wide = Value::Struct {
            name: "Wide".to_owned(),
            fields,
        };
        ends.call(&CallOptions::default(), vec![Arg::Value(wide)])
            .map_err(|error| error.to_string())
    };
    let given = || (0..count).rev().map(|i| (format!("f{i}"), Value::Int(i)));
    assert_eq!(call(given().collect()), Ok(Value::Int(39)));
    let unknown = given().chain([("f40".to_owned(), Value::Int(40))]);
    let error = call(unknown.collect()).expect_err("no field is named `f40`");
    assert!(error.contains("has no field `f40`"), "{error}");
    let error = call(given().skip(1).collect()).expect_err("`f39` is not given");
    assert!(error.contains("the field `f39` is missing"), "{error}");
}

#[test]
fn a_call_is_not_affected_by_one_that_failed_on_the_same_thread() {
    let source = "fn shares(n: Int) -> Str = \"<#{join([for i in [6, 9] -> \"#{i}: #{i / n}\"], \", \")}>\"\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&Host::new(loader), &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let shares = program
        .function::<(i64,), String>("shares")
        .expect("`shares` takes an `Int`");
    let within = |steps: u64| {
        let mut options = CallOptions::default();
        options.limits.steps = steps;
        shares.call(&options, (3,)).ok()
    };
    let fewest = || (0..1_000).find(|&steps| within(steps).is_some());
    let alone = std::thread::scope(|scope| {
        let first = scope.spawn(|| (fewest(), within(1_000)));
        first.join().expect("the calls end")
    });
    assert!(alone.1.is_some());
    let failed = shares.call(&CallOptions::default(), (0,));
    assert!(failed.is_err(), "a division by zero stops the call");
    assert_eq!((fewest(), within(1_000)), alone);
}

#[test]
fn the_functions_of_a_program_are_listed_as_a_host_calls_them() {
    let main = "import \"./moves.stav\" as moves\nimport \"./moves.stav\" as again\nimport \"./other.stav\" as other\n\n\
                ## Opens a program.\n## It waits.\nfn open(name: Name where nonEmpty, wait: Option<Int> = none) -> List<Name> = [name]\n\
                fn first<T>(xs: List<T>) -> Option<T> = none\n\
                fn later() -> Fn() -> Int = fn() = 1\n\
                fn handler(f: Fn(Int) -> Int) -> Int = f(1)\n\
                fn both() -> Int = 1\n";
    let more = "import \"./other.stav\" as other\nfn both() -> Int = 2\nfn close() -> Int = 0\n";
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file("app/more.stav", more)
        .with_file(
            "app/moves.stav",
            "import \"./deep.stav\" as deep\nfn left(n: Int) -> Int = deep.down(n)\n",
        )
        .with_file("app/deep.stav", "fn down(n: Int) -> Int = n\n")
        .with_file("app/other.stav", "fn up() -> Int = 1\n");
    let mut host = Host::new(loader);
    host.prelude.push(stav::Source::new(
        "prelude.stav",
        "type Name = Str\nfn helper() -> Int = 1\n",
    ));
    let root = RootSpec::library(
        vec!["app/main.stav".into(), "app/more.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = check(&host, &root).expect("the program checks");
    let found = checked.functions();
    let shown: Vec<String> = found
        .iter()
        .map(|function| {
            let params: Vec<String> = function
                .params
                .iter()
                .map(|param| format!("{}: {}", param.name, param.ty))
                .collect();
            format!(
                "{}({}) -> {}",
                function.address,
                params.join(", "),
                function.result
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            "open(name: Str, wait: Option<Int>) -> List<Str>",
            "close() -> Int",
            "moves.left(n: Int) -> Int",
            "other.up() -> Int",
        ]
    );
    assert_eq!(found[0].doc.as_deref(), Some("Opens a program.\nIt waits."));
    let place = found[0].definition;
    let source = checked.source(place.file).expect("the entry file");
    assert_eq!(&source[place.span.range()], "open");
}

#[test]
fn a_function_that_reads_an_opaque_field_cannot_be_called() {
    let main = "struct Sys { package: Int = 1, n: Int = 2 }\nfn read(n: Int) -> Int = Sys {}.package + n\n\
                fn other() -> Int = read(1)\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", main));
    let mut root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    root.opaque.push(stav::FieldName::new("Sys", "package"));
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("no binding reads the field");
    for (address, args) in [("read", vec![Arg::Value(Value::Int(1))]), ("other", vec![])] {
        let signature = args
            .iter()
            .fold(Signature::new(), |found, _| found.param(Param::Dynamic));
        let function = program
            .function_dyn(address, &signature)
            .expect("a function");
        let errors = function
            .call(&CallOptions::default(), args)
            .expect_err("no value");
        let shown: Vec<_> = errors
            .iter()
            .map(|found| (found.diagnostic.code, found.diagnostic.message.as_str()))
            .collect();
        let message = "the call reads the opaque field `Sys.package`";
        assert_eq!(shown, [("E0619", message)], "{address}");
    }
}
