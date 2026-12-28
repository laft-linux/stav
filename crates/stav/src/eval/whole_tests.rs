//! Tests that a literal merges the same whether it stays whole or is split.

use proptest::collection::vec;
use proptest::prelude::*;

use super::super::recorder::{Detail, record};
use crate::work::split;

/// Types whose literals can stay whole, and some whose literals cannot.
const TYPES: &str = "\
type Mode = off | on | auto
type Job = idle | run(cmd: Str, opts: Map<Str, Int> = {})
struct Leaf {
  port: Int where 1..=9 = 1
  name: Str where nonEmpty = \"n\"
  mode: Mode = auto
  tags: List<Str> = []
  extra: List<Int where 0..=5> = [1, 2]
  note: Option<Str>
  hint: Option<Int where 1..=9> = none
}
struct Deep {
  leaf: Option<Leaf>
  leaves: Map<Str, Leaf> = {}
  counts: Map<Str where nonEmpty, Int where 0..=9> = {}
  names: Option<Map<Str, Str>> = none
  size: Int = 3
}
struct Selfish { a: Int = 1, b: Int = self.a }
struct Checked {
  low: Int = 1
  high: Int = 2
  check self.low <= self.high : \"wrong order\"
}
struct Strict { a: Int, b: Str = \"b\", c: Map<Str, Int> = { x = 1 } }
struct Root {
  leaves: Map<Str, Leaf> = {}
  deep: Map<Str, Deep> = {} block deep
  strict: Map<Str, Strict> = {}
  one: Option<Deep>
  job: Job = idle block job
  given: Map<Str, Int> = { x = 1, y = 2 }
  counts: Map<Str where nonEmpty, Int> = {}
  selfish: Map<Str, Selfish> = {}
  checked: Map<Str, Checked> = {}
  jobs: Map<Str, Job> = {}
  sum: Int = get(self.counts, \"x\") ?? 0
}
";

fn key() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        8 => Just("x"),
        8 => Just("y"),
        4 => Just("z"),
        2 => Just("\"a b\""),
        1 => Just("\"\""),
    ]
}

/// Returns a number that is seldom out of the range of its type.
fn number() -> impl Strategy<Value = String> {
    prop_oneof![
        12 => (1..6i64).prop_map(|n| n.to_string()),
        1 => Just("77".to_owned()),
        1 => Just("1 + 1".to_owned()),
        1 => Just("(4)".to_owned()),
    ]
}

fn text() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        8 => Just("\"t\""),
        2 => Just("\"line\\n\""),
        1 => Just("\"\""),
        1 => Just("\"#{1 + 1}\""),
        1 => Just("r\"raw\""),
    ]
}

fn joined(items: Vec<String>) -> String {
    format!("{{ {} }}", items.join(", "))
}

fn map(value: impl Strategy<Value = String>) -> impl Strategy<Value = String> {
    vec((key(), value), 0..4).prop_map(|entries| {
        let mut seen = std::collections::BTreeSet::new();
        let entries = entries.into_iter().enumerate();
        let entries = entries.filter(|(i, (key, _))| seen.insert(*key) || *i == 3);
        joined(
            entries
                .map(|(_, (key, value))| format!("{key} = {value}"))
                .collect(),
        )
    })
}

/// Returns some of the fields in the order of `order`, each once.
fn fields(fields: Vec<(bool, String)>, turn: usize) -> String {
    let mut fields: Vec<String> = fields
        .into_iter()
        .filter_map(|(set, field)| set.then_some(field))
        .collect();
    let turn = turn % fields.len().max(1);
    fields.rotate_left(turn);
    joined(fields)
}

fn leaf() -> impl Strategy<Value = String> {
    let values = (number(), text(), vec(text(), 0..3), vec(number(), 0..3));
    let set = proptest::array::uniform7(any::<bool>());
    let mode = prop_oneof![Just("on"), Just("off")];
    let hint = prop_oneof![Just("none"), Just("3")];
    (
        values,
        set,
        prop::bool::weighted(0.95),
        mode,
        hint,
        0..7usize,
    )
        .prop_map(
            |((port, name, tags, extra), set, has_port, mode, hint, turn)| {
                fields(
                    vec![
                        (has_port, format!("port = {port}")),
                        (set[1], format!("name = {name}")),
                        (set[2], format!("mode = {mode}")),
                        (set[3], format!("tags = [{}]", tags.join(", "))),
                        (set[4], format!("extra = [{}]", extra.join(", "))),
                        (set[5], "note = none".to_owned()),
                        (set[6], format!("hint = {hint}")),
                    ],
                    turn,
                )
            },
        )
}

fn deep() -> impl Strategy<Value = String> {
    let set = proptest::array::uniform4(any::<bool>());
    let names = map(text().prop_map(str::to_owned));
    (leaf(), map(leaf()), map(number()), names, set, 0..5usize).prop_map(
        |(leaf, leaves, counts, names, set, turn)| {
            fields(
                vec![
                    (set[0], format!("leaf = {leaf}")),
                    (set[1], format!("leaves = {leaves}")),
                    (set[2], format!("counts = {counts}")),
                    (set[3], format!("names = {names}")),
                ],
                turn,
            )
        },
    )
}

/// Returns a value with a marker of its priority, which most lack.
fn marked(value: impl Strategy<Value = String>) -> impl Strategy<Value = String> {
    let marker = prop_oneof![
        6 => Just(""),
        2 => Just("force"),
        2 => Just("default"),
        1 => Just("exact"),
    ];
    (marker, value).prop_map(|(marker, value)| match marker {
        "" => value,
        marker => format!("{marker}({value})"),
    })
}

fn statement() -> impl Strategy<Value = String> {
    let selfish = prop_oneof![Just("{}"), Just("{ a = 4 }"), Just("{ b = 5 }")];
    let checked = prop_oneof![Just("{}"), Just("{ high = 9 }"), Just("{ low = 5 }")];
    let strict = prop_oneof![
        8 => Just("{ a = 1 }"),
        4 => Just("Strict { b = \"c\", a = 2 }"),
        2 => Just("{ a = 1, c = { y = 2 } }"),
        1 => Just("{ b = \"c\" }"),
    ];
    let job = prop_oneof![
        Just("idle"),
        Just("run(cmd = \"c\")"),
        Just("run(cmd = \"c\", opts = { x = 1 })"),
    ];
    let whole = prop_oneof![
        marked(map(leaf())).prop_map(|v| format!("leaves = {v}")),
        marked(map(deep())).prop_map(|v| format!("deep = {v}")),
        marked(deep()).prop_map(|v| format!("one = {v}")),
        marked(map(number())).prop_map(|v| format!("given = {v}")),
        marked(map(number())).prop_map(|v| format!("counts = {v}")),
        map(selfish.prop_map(str::to_owned)).prop_map(|v| format!("selfish = {v}")),
        map(strict.prop_map(str::to_owned)).prop_map(|v| format!("strict = {v}")),
        map(checked.prop_map(str::to_owned)).prop_map(|v| format!("checked = {v}")),
        map(job.prop_map(str::to_owned)).prop_map(|v| format!("jobs = {v}")),
    ];
    let inner = prop_oneof![
        (key(), marked(leaf())).prop_map(|(k, v)| format!("leaves.{k} = {v}")),
        (key(), marked(number())).prop_map(|(k, v)| format!("leaves.{k}.port = {v}")),
        (key(), marked(deep())).prop_map(|(k, v)| format!("deep.{k} = {v}")),
        (key(), marked(leaf())).prop_map(|(k, v)| format!("deep.{k}.leaf = {v}")),
        (key(), key(), leaf()).prop_map(|(a, b, v)| format!("deep.{a}.leaves.{b} = {v}")),
        (key(), key(), number()).prop_map(|(a, b, v)| format!("deep.{a}.counts.{b} = {v}")),
        (key(), Just("absent")).prop_map(|(k, v)| format!("leaves.{k} = force({v})")),
        key().prop_map(|k| format!("deep.{k}.leaf = force(none)")),
        key().prop_map(|k| format!("strict.{k}.b = force(\"d\")")),
        key().prop_map(|k| format!("leaves.{k}.tags = remove(\"t\")")),
        key().prop_map(|k| format!("deep {k} {{ size = 4 }}")),
        marked(map(leaf())).prop_map(|v| format!("one.leaves = {v}")),
        Just("one = none".to_owned()),
        Just("one.size = self.one?.size ?? 2".to_owned()),
        Just("given = self.counts".to_owned()),
        Just("one { size = 5 }".to_owned()),
        Just("job run { cmd = \"c\" }".to_owned()),
        map(number()).prop_map(|v| format!("job run {{ opts = {v} }}")),
        marked(map(number())).prop_map(|v| format!("job = run(cmd = \"d\", opts = {v})")),
        Just("job run { opts.x = 3 }".to_owned()),
        Just("given = {for i in range(0, 2) -> \"k#{i}\" = i}".to_owned()),
    ];
    let nested = prop_oneof![
        map(leaf()).prop_map(|v| format!("include part {{ leaves = {v} }}")),
        map(leaf()).prop_map(|v| format!("if 1 < 2 {{ leaves = {v} }}")),
        leaf().prop_map(|v| format!("for i in range(0, 2) {{ leaves.y = {v} }}")),
    ];
    prop_oneof![8 => whole, 5 => inner, 1 => nested]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn a_whole_literal_gives_what_the_split_one_gives(
        statements in vec(statement(), 1..4),
    ) {
        let text = format!("{TYPES}{}\n", statements.join("\n"));
        let detail = Detail { strikes: 12, fields: 2 };
        let whole = record(&text, detail).map_err(|e| e.to_string());
        prop_assume!(whole.is_ok());
        let split = split(|| record(&text, detail).map_err(|e| e.to_string()));
        prop_assert_eq!(whole, split);
    }
}
