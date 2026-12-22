//! Checks that a document which the data reader accepts evaluates to the same
//! value, and that arbitrary text never makes the reader fail otherwise.
//!
//! The first character of the input chooses the schema. The types that the
//! documents are read into come from the standard library, and their variants
//! give the schemas their names.

#![no_main]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::ops::Bound;
use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use stav::{
    AttrPath, DataReader, Edition, Host, ImportRoot, Lenient, Limits, MemoryLoader, RootSpec,
    Source,
};

const DOCUMENT: &str = "app/doc.stav";

/// Every supported type in the payload of a variant, which reads as a tuple.
const PAYLOAD: &str = r#"
type Level = low | none.1 | remove | high
type Outcome = Ok(value: Int where 0..=9) | Err(error: Str)
type Pair<T> = both(left: T, right: List<T> = [])
struct Limits { hidden base: Int = 1, soft: Float where 0..1.5 = 0.5, hard: Float as "Hard Limit" = -2.0 }
fn high(n: Int) -> Int = n
type Range =
  | Unbounded
  | Included(
      flag: Bool = false,
      int: Int = 0,
      float: Float = 0.0,
      text: Str where matches("[a-z{}#\\\"]*") = "",
      bytes: Bytes = b"",
      list: List<Int where -1..=9> where ..=3 = [1],
      set: Set<Level> = [low, Level.high],
      map: Map<Str, Limits> = { "a" = { soft = 1.0 } },
      by_level: Map<Level, Option<Str where 1..=3>> = {},
      optional: Option<Outcome>,
      generic: Pair<Bool> = both(left = true),
    )
struct Root { first: Range = Unbounded, second: Range, third: Range = Included(int = 3) }
"#;

type Limited = BTreeMap<String, f64>;
type Payload = (
    bool,
    i64,
    f64,
    String,
    Vec<u8>,
    Vec<i64>,
    Vec<String>,
    BTreeMap<String, Limited>,
    BTreeMap<String, Option<String>>,
    Option<Result<(i64,), BTreeMap<String, String>>>,
    BTreeMap<String, (bool, Vec<bool>)>,
);

/// Root fields of scalars, which stand without `exact`.
const SCALARS: &str = r#"
type Level = low | none.1 | remove | high
fn low(n: Int) -> Int = n
struct Root {
  text: Str where nonEmpty = "a"
  level: Level = Level.low
  other: Option<Str where ..=4>
  hidden secret: Str = "s"
  last: Str as "the last" = "z"
}
"#;

/// Nested maps, whose inner values may be refused.
const MAPS: &str = r#"
type Outcome = Ok(value: Int where 0..=9, more: Map<Str, Set<Int>> = {}) | Err(error: Str)
struct Root { maps: Map<Str, Map<Str, Outcome>> = {} }
"#;

type Outcome = Result<(i64, BTreeMap<String, Vec<i64>>), (String,)>;
type Maps<V> = BTreeMap<String, BTreeMap<String, BTreeMap<String, V>>>;

fn host(schema: &str, text: &str) -> (Host, RootSpec) {
    let mut host = Host::new(MemoryLoader::new().with_file(DOCUMENT, text));
    host.prelude.push(Source::new("schema.stav", schema));
    host.max_source_len = usize::MAX;
    let root = RootSpec::new("Root", vec![DOCUMENT.into()], vec![ImportRoot::new("app")]);
    (host, root)
}

fn reader(schema: &str) -> DataReader {
    let (host, root) = host(schema, "");
    let checked = stav::check(&host, &root).unwrap_or_else(|errors| panic!("{errors}"));
    let reader = checked.data_reader(Edition::FIRST);
    reader.unwrap_or_else(|errors| panic!("{errors}"))
}

/// Reads `text` with the reader, and asserts that an evaluation gives the same
/// when the reader accepts it. The debug forms tell the two zeros apart.
macro_rules! agree {
    ($ty:ty, $schema:ident, $text:expr) => {{
        static READER: LazyLock<DataReader> = LazyLock::new(|| reader($schema));
        let read = READER.read::<$ty>($text);
        if let Err(error) = &read {
            assert!($text.get(error.span().range()).is_some(), "{error:?}");
        }
        read.ok().inspect(|read| {
            let (host, root) = host($schema, $text);
            let checked = stav::check(&host, &root);
            let checked = checked.unwrap_or_else(|errors| panic!("{read:?}\n{errors}"));
            let evaluated = checked.eval(&Limits::default());
            let evaluated = evaluated.unwrap_or_else(|errors| panic!("{read:?}\n{errors}"));
            let value = evaluated.get::<$ty>(&AttrPath::root());
            let value = value.unwrap_or_else(|errors| panic!("{read:?}\n{errors}"));
            assert_eq!(format!("{read:?}"), format!("{value:?}"));
        })
    }};
}

fuzz_target!(|input: &str| {
    let mut chars = input.chars();
    match chars.next() {
        Some('p') => {
            agree!(BTreeMap<String, Bound<Payload>>, PAYLOAD, chars.as_str());
        }
        Some('m') => {
            let strict = agree!(Maps<Outcome>, MAPS, chars.as_str());
            static READER: LazyLock<DataReader> = LazyLock::new(|| reader(MAPS));
            let lenient = READER.read::<Maps<Lenient<Outcome>>>(chars.as_str());
            if let Some(strict) = strict {
                let lenient = lenient.expect("a valid document has no refused entries");
                let entry = |(key, value)| (key, Lenient::Valid(value));
                let maps = |maps: BTreeMap<_, BTreeMap<_, _>>| {
                    let map = |(key, map): (_, BTreeMap<_, _>)| {
                        (key, map.into_iter().map(entry).collect())
                    };
                    maps.into_iter().map(map).collect()
                };
                let strict: Maps<_> = strict.into_iter().map(|(k, m)| (k, maps(m))).collect();
                assert_eq!(strict, lenient);
            }
        }
        _ => {
            agree!(BTreeMap<String, Option<String>>, SCALARS, input);
        }
    }
});
