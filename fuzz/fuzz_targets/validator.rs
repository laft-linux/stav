//! Validates arbitrary UTF-8 as an entry file, against a host with
//! functions and against its interface, with and without opaque fields.
//! Validation must never panic and always terminate, every diagnostic must
//! point into its file, no invariant of the evaluator may break, and an error
//! may be reported only when no evaluation succeeds, whatever the host functions
//! return. Validating twice must report the same errors and charge the same steps
//! and bytes, also under limits that strike on the way.
//!
//! The input is split at the first line `#-` into the entry file and an
//! implicit part of the host. The part comes from data when its text starts
//! with `#data`.

#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use stav::{
    Checked, FieldName, Host, HostBuilder, HostFn, HostValues, ImplicitRefs, ImportRoot, Limits,
    MemoryLoader, RootSpec, Source, Value,
};

const PRELUDE: &str = "\
    type Mode = dark | light\n\
    type Pick = nothing | one(n: Int where ..=60) | many(items: List<Int>)\n\
    struct Item {\n  v: Int where ..=60 = 0\n  w: Str = \"#{self.v}\"\n  l: List<Int> = []\n  \
    check self.v != 13 : \"thirteen\"\n}\n\
    struct Deep {\n  n: Int = 1\n  item: Item = {}\n  opt: Option<Item>\n  \
    items: Map<Str, Item> = {} block entry\n}\n\
    struct User {\n  id: Int = 0\n}\n\
    struct Root {\n  n: Int where ..=60 = 1\n  s: Str = \"s\"\n  tags: Set<Str> where ..=3 = []\n  \
    list: List<Int> where ..=4 = []\n  items: Map<Str, Item> where ..=2 = {} block item\n  \
    opt: Option<Int where ..=60>\n  sub: Option<Item>\n  one: Item = {}\n  \
    made: Item = Item { v = 3, l = [1] }\n  built: Item = Item { v = self.n }\n  \
    pick: Pick = nothing\n  data: Data = {}\n  deep: Deep = {}\n  deeper: Option<Deep>\n  \
    users: Map<Str, User> = {} block user\n  owner: Option<Ref<User>>\n  mode: Option<Mode>\n  \
    lists: Map<Str where ..=1, List<Int>> where ..=1 = {}\n  hidden: Item = {}\n  \
    late: Int where ..=300 = self.n + len(self.list)\n  need: Int\n  \
    check self.late != 13 : \"thirteen\"\n}\n";

const MODULE: &str = "let base: Item = Item { v = 1 / 0 }\nlet count: Int = 3\nlet seven = 7\n";

/// A version whose interfaces hold every implicit part of their host.
const WRITER: &str = "0.6.0";

const LIMIT_CODES: [&str; 3] = ["E0611", "E0612", "E0617"];

/// The answers that the host functions give, one host for each.
const SEEDS: [i64; 5] = [0, 1, 2, 5, 11];

/// Returns an integer from -2 to 9 that the seed and the argument decide.
fn drawn(seed: i64, argument: i64) -> i64 {
    argument
        .wrapping_mul(7)
        .wrapping_add(seed.wrapping_mul(5))
        .rem_euclid(12)
        - 2
}

fn labels(_: &Value) -> Vec<String> {
    vec!["c".to_owned()]
}

fn host(source: &str, part: Option<&str>, seed: i64) -> Host {
    let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", source));
    builder.prelude.push(Source::new("root.stav", PRELUDE));
    builder.implicit_refs.push(ImplicitRefs {
        target: "User".to_owned(),
        labels,
    });
    match part.map(|text| (text, Source::new("machine", text))) {
        Some((text, part)) if text.starts_with("#data") => builder.push_data_part(part),
        Some((_, part)) => builder.implicit_parts.push(part),
        None => {}
    }
    let length = move |n: i64| drawn(seed, n).rem_euclid(3) as usize;
    builder
        .module("ns/app")
        .source(MODULE)
        .function("num", HostFn::new(move |n: i64| Ok(drawn(seed, n))))
        .function("flag", HostFn::new(move |n: i64| Ok(drawn(seed, n) > 3)))
        .function(
            "word",
            HostFn::new(move |n: i64| Ok(["a", "b", "c"][length(n)].to_owned())),
        )
        .function("nums", HostFn::new(move |n: i64| Ok(vec![n; length(n)])))
        .function(
            "names",
            HostFn::new(move |n: i64| Ok(vec!["a".to_owned(); length(n)])),
        )
        .function(
            "pick",
            HostFn::new(move |n: i64| Ok(Some(drawn(seed, n)).filter(|n| *n > 1))),
        );
    builder.build().expect("the host is valid")
}

fn values(seed: i64) -> HostValues {
    let item = vec![("v".to_owned(), Value::Int(drawn(seed, 3)))];
    HostValues::new()
        .with("ns/app", "base", Value::Map(item))
        .with("ns/app", "count", Value::Int(drawn(seed, 4)))
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.steps = 100_000;
    limits.value_bytes = 16 * 1024 * 1024;
    limits.string_bytes = 1024 * 1024;
    limits.collection_len = 100_000;
    limits
}

/// Validates `checked` twice. Returns the steps and bytes charged.
fn repeated(checked: &Checked, limits: &Limits) -> (u64, u64) {
    let run = || stav::charged(|| checked.validate(limits));
    let (first, spent) = run();
    for item in first.as_ref().err().into_iter().flat_map(|errors| errors.iter()) {
        assert_ne!(item.diagnostic.code, "E0600", "under {limits:?}");
    }
    let (second, again) = run();
    assert_eq!(
        (format!("{first:?}"), spent),
        (format!("{second:?}"), again),
        "under {limits:?}"
    );
    spent
}

/// Returns the errors that validation reports, apart from a limit.
fn reported(checked: &Checked, source: &str) -> Vec<String> {
    let (steps, bytes) = repeated(checked, &limits());
    let share = source
        .bytes()
        .fold(7u64, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte.into()));
    let mut fewer = limits();
    fewer.steps = share % (steps + 1);
    repeated(checked, &fewer);
    let mut smaller = limits();
    smaller.value_bytes = share % (bytes + 1);
    smaller.depth = (share % 48) as u32;
    repeated(checked, &smaller);
    let Err(errors) = checked.validate(&limits()) else {
        return Vec::new();
    };
    assert!(errors.has_errors());
    for item in errors.iter() {
        if let Some(file) = item.file {
            let source = errors.source(file).expect("the file of an error exists");
            assert!(source.get(item.diagnostic.span.range()).is_some());
            for label in &item.diagnostic.labels {
                let file = label.file.unwrap_or(file);
                let source = errors.source(file).expect("the file of a label exists");
                assert!(source.get(label.span.range()).is_some());
            }
        }
    }
    errors
        .iter()
        .filter(|e| !LIMIT_CODES.contains(&e.diagnostic.code))
        .map(|e| format!("{} {}", e.diagnostic.code, e.diagnostic.message))
        .collect()
}

/// Returns the errors that validation reports for `root`, against the host
/// and against its interface. Returns `None` when the program does not check
/// or its part cannot be written into an interface.
fn found(source: &str, part: Option<&str>, root: &RootSpec) -> Option<Vec<String>> {
    let host = host(source, part, 0);
    let checked = stav::check(&host, root).ok()?;
    let mut errors = reported(&checked, source);
    let text = host.interface(root).ok()?;
    let (header, rest) = text.split_once('\n').expect("an interface has a header");
    assert!(header.starts_with("#! interface 1 stav "));
    let text = format!("#! interface 1 stav {WRITER}\n{rest}");
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let (declared, mut declared_root) =
        Host::from_interface("app.stav", &text, loader).expect("the interface is valid");
    declared_root.entries.push("app/main.stav".into());
    declared_root.import_roots.push(ImportRoot::new("app"));
    let against = stav::check(&declared, &declared_root).expect("the interface checks alike");
    errors.extend(reported(&against, source));
    Some(errors)
}

fuzz_target!(|input: &str| {
    let (entry, part) = match input.split_once("\n#-\n") {
        Some((entry, part)) => (entry, Some(part)),
        None => (input, None),
    };
    let source = format!("import \"ns/app\" as app\n{entry}");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let Some(mut errors) = found(&source, part, &root) else {
        return;
    };
    let mut selected = root.clone();
    selected.opaque = vec![
        FieldName::new("Item", "l"),
        FieldName::new("Root", "hidden"),
    ];
    errors.extend(found(&source, part, &selected).unwrap_or_default());
    if errors.is_empty() {
        return;
    }
    for seed in SEEDS {
        let host = host(&source, part, seed);
        let checked = stav::check(&host, &root).expect("every host checks alike");
        assert!(
            checked.eval_with(&limits(), &values(seed)).is_err(),
            "validation reports {errors:?}, and an evaluation succeeds"
        );
    }
});
