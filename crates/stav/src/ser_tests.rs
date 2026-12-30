use std::collections::{BTreeMap, HashMap};

use proptest::prelude::*;
use serde::ser::SerializeSeq;
use serde::{Deserialize, Serialize, Serializer};

use super::to_value;
use crate::value::Value;
use crate::{
    Arg, CallOptions, Host, ImportRoot, Limits, MemoryLoader, Param, RootSpec, Signature, check,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Layout {
    Tile,
    Own { name: String, gaps: Option<i64> },
    Named(Area),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Area {
    x: i32,
    width: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Window {
    id: u64,
    title: String,
    area: Option<Area>,
    scale: f64,
    focused: bool,
    layout: Layout,
    tags: Vec<String>,
    shares: BTreeMap<String, Vec<Option<i64>>>,
}

prop_compose! {
    fn areas()(x in any::<i32>(), width in any::<u32>()) -> Area {
        Area { x, width }
    }
}

fn layouts() -> impl Strategy<Value = Layout> {
    prop_oneof![
        Just(Layout::Tile),
        (".{0,4}", any::<Option<i64>>()).prop_map(|(name, gaps)| Layout::Own { name, gaps }),
        areas().prop_map(Layout::Named),
    ]
}

prop_compose! {
    fn windows()(
        id in 0..=u64::try_from(i64::MAX).expect("it is positive"),
        title in ".{0,8}",
        area in proptest::option::of(areas()),
        scale in -1e9..1e9_f64,
        focused in any::<bool>(),
        layout in layouts(),
        tags in proptest::collection::vec(".{0,4}", 0..4),
        shares in proptest::collection::btree_map(
            ".{0,4}",
            proptest::collection::vec(any::<Option<i64>>(), 0..3),
            0..4,
        ),
    ) -> Window {
        Window { id, title, area, scale, focused, layout, tags, shares }
    }
}

const SOURCE: &str = "type Layout = tile | own(name: Str, gaps: Option<Int>) | named(x: Int, width: Int)\n\
    struct Area { x: Int, width: Int }\n\
    struct Window {\n  id: Int\n  title: Str\n  area: Option<Area>\n  scale: Float\n  focused: Bool\n  \
    layout: Layout\n  tags: List<Str>\n  shares: Map<Str, List<Option<Int>>>\n}\n\
    fn same(w: Window) -> Window = w\n\
    fn half(f: Float) -> Float = f / 2.0\n";

fn call(name: &str, argument: Value) -> Result<Value, String> {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", SOURCE));
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    check(&host, &root)
        .and_then(|checked| checked.prepare(&Limits::default()))
        .expect("the program checks")
        .function_dyn(name, &Signature::new().param(Param::Dynamic))
        .expect("the function is found")
        .call(&CallOptions::default(), vec![Arg::Value(argument)])
        .map_err(|errors| errors.to_string())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn a_converted_value_reads_back(window in windows()) {
        let value = to_value(&window).expect("it converts");
        prop_assert_eq!(&Window::deserialize(&value).expect("it reads back"), &window);
        let returned = call("same", value).expect("the argument fits");
        prop_assert_eq!(&Window::deserialize(&returned).expect("it reads back"), &window);
    }
}

fn entry(key: &str, value: Value) -> (String, Value) {
    (key.to_owned(), value)
}

#[test]
fn a_value_has_the_names_and_shapes_that_serde_sees() {
    let window = Window {
        id: 7,
        title: "shell".to_owned(),
        area: Some(Area { x: -4, width: 9 }),
        scale: 1.5,
        focused: true,
        layout: Layout::Own {
            name: "x".to_owned(),
            gaps: None,
        },
        tags: vec!["a".to_owned()],
        shares: BTreeMap::new(),
    };
    let by_hand = Value::Struct {
        name: "Window".to_owned(),
        fields: vec![
            entry("id", Value::Int(7)),
            entry("title", Value::Str("shell".to_owned())),
            entry(
                "area",
                Value::Struct {
                    name: "Area".to_owned(),
                    fields: vec![entry("x", Value::Int(-4)), entry("width", Value::Int(9))],
                },
            ),
            entry("scale", Value::Float(1.5)),
            entry("focused", Value::Bool(true)),
            entry(
                "layout",
                Value::Variant {
                    ty: "Layout".to_owned(),
                    name: "own".to_owned(),
                    fields: Some(vec![
                        entry("name", Value::Str("x".to_owned())),
                        entry("gaps", Value::None),
                    ]),
                },
            ),
            entry("tags", Value::List(vec![Value::Str("a".to_owned())])),
            entry("shares", Value::Map(Vec::new())),
        ],
    };
    let converted = to_value(&window).expect("it converts");
    assert_eq!(converted, by_hand);
    assert_eq!(call("same", converted), call("same", by_hand));
}

#[derive(Serialize)]
struct Meters(f32);

#[derive(Serialize)]
struct Marker;

struct Raw;

impl Serialize for Raw {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(b"\0a")
    }
}

#[test]
fn scalars_and_wrappers_convert_to_what_they_hold() {
    let cases = [
        (to_value(&i64::MIN), Value::Int(i64::MIN)),
        (to_value(&u128::from(9_u8)), Value::Int(9)),
        (to_value(&-9_i128), Value::Int(-9)),
        (to_value(&'ß'), Value::Str("ß".to_owned())),
        (to_value("text"), Value::Str("text".to_owned())),
        (to_value(&Raw), Value::Bytes(b"\0a".to_vec())),
        (to_value(&()), Value::None),
        (to_value(&Marker), Value::None),
        (to_value(&Meters(0.1)), Value::Float(f64::from(0.1_f32))),
        (
            to_value(&(1_u8, true)),
            Value::List(vec![Value::Int(1), Value::Bool(true)]),
        ),
    ];
    for (converted, value) in cases {
        assert_eq!(converted, Ok(value));
    }
}

#[test]
fn the_order_of_a_hash_map_does_not_reach_the_value() {
    let map: HashMap<String, usize> = (0..40).map(|n| (format!("{n:02}"), n)).collect();
    let sorted: BTreeMap<String, usize> = map.clone().into_iter().collect();
    assert_eq!(to_value(&map), to_value(&sorted));
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Unnamed {
    Spaces(Vec<u64>),
    Pair(u8, u8),
    Inner { ids: Vec<u64> },
}

#[derive(Serialize)]
struct Holder<T> {
    #[serde(rename = "the items")]
    items: Vec<T>,
}

#[test]
fn a_part_that_no_value_holds_is_named_by_its_path() {
    let items = |item| Holder {
        items: vec![Unnamed::Inner { ids: vec![1] }, item],
    };
    let cases = [
        (
            to_value(&u64::MAX),
            "18446744073709551615 does not fit `Int`",
        ),
        (
            to_value(&items(Unnamed::Inner {
                ids: vec![1, u64::MAX],
            })),
            "at `\"the items\".1.inner.ids.1`, 18446744073709551615 does not fit `Int`",
        ),
        (
            to_value(&items(Unnamed::Spaces(vec![1]))),
            "at `\"the items\".1`, the payload of `spaces` has no field names",
        ),
        (
            to_value(&items(Unnamed::Pair(1, 2))),
            "at `\"the items\".1`, the payload of `pair` has no field names",
        ),
        (
            to_value(&BTreeMap::from([("a", BTreeMap::from([(1_u8, 2_u8)]))])),
            "at `a`, a map key is neither text nor a variant without fields",
        ),
    ];
    for (converted, message) in cases {
        let error = converted.expect_err(message);
        assert_eq!(error.message(), message);
    }
}

#[test]
fn a_call_refuses_what_only_the_declared_type_can_tell() {
    let error = call("half", to_value(&3_u8).expect("it converts")).expect_err("it is no float");
    assert!(error.contains("error[E0824]"), "{error}");
    let nan = to_value(&f64::NAN).expect("it converts");
    let error = call("half", nan).expect_err("it is not finite");
    assert!(error.contains("a float is not finite"), "{error}");
}

/// Lists in one another, whose innermost one holds `last` after a shallower
/// list.
struct Nested {
    levels: u32,
    last: u64,
}

impl Serialize for Nested {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut list = serializer.serialize_seq(None)?;
        if self.levels == 100_000 {
            list.serialize_element(&Nested {
                levels: 50_000,
                last: 1,
            })?;
        }
        match self.levels {
            0 => list.serialize_element(&self.last)?,
            levels => list.serialize_element(&Nested {
                levels: levels - 1,
                last: self.last,
            })?,
        }
        list.end()
    }
}

#[test]
fn a_value_nested_very_deep_converts_and_drops() {
    let small = std::thread::Builder::new().stack_size(256 * 1024);
    let run = small.spawn(|| {
        let nested = |last| Nested {
            levels: 100_000,
            last,
        };
        to_value(&nested(1)).expect("it converts").drop_deep();
        to_value(&nested(u64::MAX)).expect_err("its last integer does not fit");
    });
    run.expect("a thread starts")
        .join()
        .expect("it does not crash");
}

#[test]
fn a_key_that_a_flattened_field_repeats_is_refused() {
    #[derive(Serialize)]
    struct Inner {
        a: u8,
    }
    #[derive(Serialize)]
    struct Outer {
        a: u8,
        #[serde(flatten)]
        inner: Inner,
    }
    let error = to_value(&[Outer {
        a: 5,
        inner: Inner { a: 1 },
    }]);
    assert_eq!(
        error.unwrap_err().to_string(),
        "at `0`, the key `a` appears twice"
    );
}

#[test]
fn a_wrong_length_reserves_no_room() {
    struct Wrong(bool);
    impl Serialize for Wrong {
        fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
            use serde::ser::{SerializeMap, SerializeSeq};
            if self.0 {
                let mut items = to.serialize_seq(Some(usize::MAX))?;
                items.serialize_element(&1)?;
                return items.end();
            }
            let mut entries = to.serialize_map(Some(usize::MAX))?;
            entries.serialize_entry("a", &1)?;
            entries.end()
        }
    }
    assert_eq!(
        to_value(&Wrong(true)).unwrap(),
        Value::List(vec![Value::Int(1)])
    );
    let map = Value::Map(vec![("a".to_owned(), Value::Int(1))]);
    assert_eq!(to_value(&Wrong(false)).unwrap(), map);
}
