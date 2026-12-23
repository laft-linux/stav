use std::path::Path;

use crate::check::{Host, ImportRoot, MemoryLoader, RootSpec, Source};
use crate::{Checked, Edition, Limits, Value, check};

const SCHEMA: &str = "
type Mode = fast | tuned(level: Int, note: Option<Str>)
struct Item { id: Int, tags: List<Str where ..=40> = [\"one\", \"two\"], hidden extra: Int = 1 }
struct Root {
  name: Str where matches(\"[a-z -]*\")
  ratio: Float
  blob: Bytes
  seen: Set<Int>
  modes: List<Mode>
  items: Map<Str, Item> = { \"a\" = { id = 7 } }
}";

const DOCUMENT: &str =
    "name = \"a name that is longer than sixty-four bytes so that it costs a step of its own\"
ratio = 0.5
blob = b\"xyz\"
seen = exact([1, 2])
modes = exact([fast, tuned(level = 1, note = \"n\"), tuned(level = 2, note = none)])
items = exact({ \"b\\n\" = { id = 1, tags = [] }, \"c\" = { id = 2, tags = [\"t\"] } })
";

fn program(text: &str) -> Checked {
    program_of(SCHEMA, text)
}

fn program_of(schema: &str, text: &str) -> Checked {
    let mut host = Host::new(MemoryLoader::new().with_file("app/doc.stav", text));
    host.prelude.push(Source::new("schema.stav", schema));
    let spec = RootSpec::new(
        "Root",
        vec!["app/doc.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &spec).unwrap_or_else(|errors| panic!("{errors}"))
}

fn value(program: &Checked) -> Value {
    let evaluated = program.eval(&Limits::default());
    let evaluated = evaluated.unwrap_or_else(|errors| panic!("{errors}"));
    evaluated.value().clone()
}

/// Returns the smallest number that `passes`, which holds for `high`.
fn smallest(mut high: u64, passes: impl Fn(u64) -> bool) -> u64 {
    let mut low = 0;
    while low < high {
        let middle = low + (high - low) / 2;
        match passes(middle) {
            true => high = middle,
            false => low = middle + 1,
        }
    }
    low
}

#[test]
fn a_document_is_written_under_exactly_the_limits_it_evaluates_under() {
    type Set = fn(&mut Limits, u64);
    let set: [(&str, Set); 5] = [
        ("E0611", |limits, n| limits.steps = n),
        ("E0612", |limits, n| limits.value_bytes = n),
        ("E0612", |limits, n| limits.string_bytes = n),
        ("E0612", |limits, n| limits.collection_len = n),
        ("E0617", |limits, n| limits.depth = n as u32),
    ];
    let program = program(DOCUMENT);
    let value = value(&program);
    let write = |limits: &Limits| {
        let out = Path::new("app/out.stav");
        program.render_stav(out, &value, limits, Edition::FIRST)
    };
    let text = write(&Limits::default()).unwrap_or_else(|errors| panic!("{errors}"));
    let written = self::program(&text);
    for (code, set) in set {
        let with = |n| {
            let mut limits = Limits::default();
            set(&mut limits, n);
            limits
        };
        let first = smallest(100_000, |n| written.eval(&with(n)).is_ok());
        assert!(first > 0);
        assert_eq!(write(&with(first)).as_deref(), Ok(&*text), "{code}");
        let errors = write(&with(first - 1)).expect_err(code);
        let codes: Vec<_> = errors.iter().map(|e| e.diagnostic.code).collect();
        assert_eq!(codes, [code]);
    }
}

/// Returns the entries inside `value`, with a name for each element of a list.
fn inside(value: &Value) -> Option<Vec<(String, Value)>> {
    Some(match value {
        Value::List(items) | Value::Set(items) => {
            items.iter().map(|v| (String::new(), v.clone())).collect()
        }
        Value::Map(entries) => entries.clone(),
        Value::Struct { fields, .. } => fields.clone(),
        Value::Variant { fields, .. } => fields.clone()?,
        _ => return None,
    })
}

/// Returns `value` with `new` in place of what is inside it.
fn with_inside(value: &Value, new: Vec<(String, Value)>) -> Value {
    let items = new.iter().map(|(_, v)| v.clone()).collect();
    match value {
        Value::List(_) => Value::List(items),
        Value::Set(_) => Value::Set(items),
        Value::Struct { name, .. } => Value::Struct {
            name: name.clone(),
            fields: new,
        },
        Value::Variant { ty, name, .. } => Value::Variant {
            ty: ty.clone(),
            name: name.clone(),
            fields: Some(new),
        },
        _ => Value::Map(new),
    }
}

/// Returns every value that differs from `value` in one place.
fn changed(value: &Value) -> Vec<Value> {
    let mut all = vec![match value {
        Value::None => Value::Int(0),
        Value::Bool(b) => Value::Bool(!*b),
        Value::Int(n) => Value::Int(*n + 1),
        Value::Float(n) => Value::Float(*n + 1.0),
        Value::Str(s) => Value::Str(format!("{s}x")),
        Value::Bytes(bytes) => Value::Bytes([&bytes[..], b"x"].concat()),
        Value::Variant { ty, name, fields } => Value::Variant {
            ty: ty.clone(),
            name: format!("{name}x"),
            fields: fields.clone(),
        },
        _ => Value::None,
    }];
    let Some(entries) = inside(value) else {
        return all;
    };
    for (i, (key, item)) in entries.iter().enumerate() {
        for item in changed(item) {
            let mut other = entries.clone();
            other[i].1 = item;
            all.push(with_inside(value, other));
        }
        let mut fewer = entries.clone();
        fewer.remove(i);
        all.push(with_inside(value, fewer));
        if !matches!(value, Value::List(_) | Value::Set(_)) {
            let mut renamed = entries.clone();
            renamed[i].0 = format!("{key}x");
            all.push(with_inside(value, renamed));
        }
    }
    let mut more = entries;
    more.push(("z".into(), Value::Int(3)));
    all.push(with_inside(value, more));
    all
}

#[test]
fn a_document_proves_no_value_that_differs_anywhere() {
    let program = program(DOCUMENT);
    let value = value(&program);
    let reader = program.data_reader(Edition::FIRST).expect("a data schema");
    assert!(reader.limits_for(DOCUMENT, &value).is_some());
    for changed in changed(&value) {
        let proof = reader.limits_for(DOCUMENT, &changed);
        assert!(proof.is_none(), "{changed:?}");
    }
}

#[test]
fn a_large_document_evaluates_under_the_limits_of_its_proof() {
    let long = "x".repeat(200);
    let types = format!(
        "type K{long}<T> = a | b\n
        struct S {{ x: Int where 0..9, z: Option<Int> }}
        struct D {{ m: Map<Str, S> = {{ \"a\" = {{ x = 1 }}, \"b\" = {{ x = 2 }} }}, hidden h: List<S> = [{{ x = 1 }}] }}
        type V = none-given | given(d: D, m: Map<Str, Int>)
        struct Root {{ all: Map<Str, "
    );
    let d = "{ m = {} }";
    for (ty, value) in [
        ("Int", "1".to_owned()),
        ("List<Str where nonEmpty>", format!("[\"{long}\"]")),
        ("Map<Str, Map<Str, Int>>", "{ \"\" = { \"\" = 1 } }".into()),
        (
            &format!("Map<K{long}<K{long}<K{long}<Int>>>, Int>"),
            "{ \"a\" = 1, \"b\" = 2 }".into(),
        ),
        ("S", "{ x = 1, z = none }".into()),
        ("D", d.into()),
        ("V", format!("given(d = {d}, m = {{ \"{long}\" = 1 }})")),
    ] {
        let schema = format!("{types}{ty}> }}");
        let entries: Vec<_> = (100..400).map(|i| format!("\"{i}\" = {value}")).collect();
        let text = format!("all = exact({{ {} }})\n", entries.join(", "));
        let program = program_of(&schema, &text);
        let reader = program.data_reader(Edition::FIRST).expect("a data schema");
        let limits = reader.limits_for(&text, &self::value(&program));
        let limits = limits.expect("the value of the document");
        if let Err(errors) = program.eval(&limits) {
            panic!("{ty}: {errors}");
        }
    }
}
