//! Checks that arbitrary text never makes the check or the evaluation of an
//! expression panic, and that every place it reports lies in the text.
//!
//! A text with a line of its own that holds only `--` gives the type of the
//! parameter `p` before that line.

#![no_main]
#![forbid(unsafe_code)]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use stav::{
    Arg, CallOptions, CheckOptions, Checked, Diagnostics, Expression, Host, ImportRoot, Limits,
    MemoryLoader, RootSpec, Source, Value,
};

const PRELUDE: &str = "
type Action = close | go(to: Int where 0..=9)
struct Window { id: Int, title: Str = \"\", hidden seen: Bool = false }
struct Root { gap: Int = 0, windows: Map<Str, Window> = {} block window }
";

const MAIN: &str = "import \"./tools.stav\" as tools
let names = [\"web\", \"mail\"]
let table = { \"a\" = 1 }
fn twice(n: Int) -> Int = n * 2
fn even(n: Int) -> Bool = n % 2 == 0
struct Pair<A, B> { a: A, b: B }
fn both<T>(x: T) -> Pair<T, T> = Pair { a = x, b = x }
fn first(windows: List<Window>) -> Option<Window> = windows[0]
gap = tools.unit
window a { id = 1 }
";

const TOOLS: &str = "
type Shape = dot | circle(r: Int)
fn half(n: Int) -> Int = 10 / n
let unit = 1
";

static CHECKED: LazyLock<Checked> = LazyLock::new(|| {
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", MAIN)
        .with_file("app/tools.stav", TOOLS);
    let mut host = Host::new(loader);
    host.prelude.push(Source::new("prelude.stav", PRELUDE));
    let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    stav::check(&host, &root).unwrap_or_else(|errors| panic!("{errors}"))
});

fn inspect(errors: &Diagnostics, text: &str) {
    assert!(!errors.is_empty());
    for found in errors.iter() {
        assert_ne!(found.diagnostic.code, "E0600", "{errors}");
        let labels = found.diagnostic.labels.iter();
        let labels = labels.map(|label| (label.file.or(found.file), label.span));
        for (file, span) in labels.chain([(found.file, found.diagnostic.span)]) {
            if file.and_then(|file| errors.file_name(file)) == Some("<expression>") {
                assert!(text.get(span.range()).is_some(), "{errors}");
            }
        }
    }
}

fuzz_target!(|input: &str| {
    let (ty, text) = input.split_once("\n--\n").unwrap_or(("Int", input));
    let expression = Expression::new(text).param("p", ty);
    let checked = match CHECKED.with_expression(&expression, &CheckOptions::default()) {
        Ok(checked) => checked,
        Err(errors) => return inspect(&errors, text),
    };
    assert!(!checked.ty().is_empty());
    let mut limits = Limits::default();
    limits.steps = 100_000;
    limits.value_bytes = 4 << 20;
    let prepared = match checked.prepare(&limits) {
        Ok(prepared) => prepared,
        Err(errors) => return inspect(&errors, text),
    };
    for argument in [Value::Int(1), Value::Str("a".to_owned()), Value::None] {
        let result = prepared.call(&CallOptions::from(&limits), vec![Arg::Value(argument)]);
        if let Err(errors) = result {
            inspect(&errors, text);
        }
    }
});
