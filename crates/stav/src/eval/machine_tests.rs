//! Tests that hold the machine to the walk: the same results, spans, labels,
//! steps and bytes, also where a limit, a token or a deadline strikes.

use proptest::prelude::*;

use super::super::recorder::{Detail, Phase, record};
use super::code::{Code, Op};
use crate::work::forcing;

const DETAIL: Detail = Detail {
    strikes: 400,
    fields: 4,
};

fn lines(phases: &[Phase]) -> Vec<String> {
    phases
        .iter()
        .flat_map(|phase| {
            let parts = phase
                .parts
                .iter()
                .map(|(part, text)| format!("{} {part}\n{text}", phase.name));
            [format!("{}: {}", phase.name, phase.outcome)]
                .into_iter()
                .chain(parts)
        })
        .collect()
}

/// Records `text` with the walk alone and with the machine, and fails when
/// anything differs. Returns how many units the machine ran.
fn same(text: &str) -> u64 {
    let (walked, none) = forcing(false, || record(text, DETAIL).expect("the program checks"));
    assert_eq!(none, 0, "the walk uses no machine");
    let (ran, runs) = forcing(true, || record(text, DETAIL).expect("the program checks"));
    for (walked, ran) in lines(&walked).iter().zip(lines(&ran)) {
        assert_eq!(*walked, ran, "in\n{text}");
    }
    assert_eq!(walked.len(), ran.len());
    runs
}

/// Holds the function `f` of `source` to the walk for each list of arguments,
/// and fails when the machine does not run it.
fn runs(source: &str, calls: &[&str]) {
    let calls: String = calls.iter().map(|c| format!("#! call f {c}\n")).collect();
    let text = format!("#! library\n#! script\n{calls}{source}\n");
    assert!(same(&text) > 0, "the machine does not run\n{text}");
}

#[test]
fn an_instruction_is_eight_bytes() {
    assert_eq!(size_of::<Op>(), 8);
}

#[test]
fn code_is_shared_between_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Code>();
}

#[test]
fn a_failed_operand_gives_back_the_steps_after_it() {
    runs("fn f(a: Int) -> Int = (1 / a) + 7", &["[0]", "[2]"]);
    runs("fn f(a: Int) -> Int = (1 / 0) + 7", &["[0]"]);
    runs(
        "fn f(a: Int) -> Int = 1 + (a * a - (3 + a % 0) * 2)",
        &["[3037000500]", "[2]"],
    );
}

#[test]
fn a_failure_after_a_join_gives_back_nothing() {
    runs(
        "fn f(a: Int) -> Int = 9223372036854775807 + (if a > 0 { a } else { 0 }) + a",
        &["[1]", "[0]", "[-1]"],
    );
}

#[test]
fn integers_overflow_where_the_walk_says() {
    for op in ["+", "-", "*", "/", "%"] {
        runs(
            &format!("fn f(a: Int, b: Int) -> Int = a {op} b"),
            &[
                "[9223372036854775807, 1]",
                "[-9223372036854775808, -1]",
                "[-9223372036854775808, 1]",
                "[-7, 2]",
                "[7, 0]",
            ],
        );
        runs(
            &format!("fn f(a: Int) -> Int = a {op} 3"),
            &["[9223372036854775806]", "[-9223372036854775807]", "[-7]"],
        );
    }
    runs(
        "fn f(a: Int) -> Int = -a",
        &["[-9223372036854775808]", "[3]"],
    );
}

#[test]
fn floats_are_finite_or_fail() {
    for op in ["+", "-", "*", "/"] {
        runs(
            &format!("fn f(a: Float, b: Float) -> Float = -(a {op} b) * 1.0"),
            &[
                "[1e308, 1e308]",
                "[1e308, 0.001]",
                "[1.5, 0.0]",
                "[0.0, 0.0]",
                "[-0.0, 2.5]",
            ],
        );
    }
    runs(
        "fn f(a: Float) -> Float = let b: Float = 1 in a + b",
        &["[0.5]"],
    );
}

#[test]
fn comparisons_hold_for_every_order_of_operands() {
    let numbers = &["[1, 2]", "[2, 1]", "[2, 2]", "[32767, 32767]", "[32768, 1]"];
    for op in ["==", "!=", "<", "<=", ">", ">="] {
        runs(&format!("fn f(a: Int, b: Int) -> Bool = a {op} b"), numbers);
        runs(
            &format!("fn f(a: Int, b: Int) -> Bool = !(a {op} b)"),
            numbers,
        );
        for k in ["2", "32767", "40000"] {
            let calls = &[
                "[1]", "[2]", "[3]", "[32766]", "[32767]", "[32768]", "[40000]",
            ];
            runs(&format!("fn f(a: Int) -> Bool = a {op} {k}"), calls);
            runs(&format!("fn f(a: Int) -> Bool = !({k} {op} a)"), calls);
        }
        let floats = &["[1.5, 2.5]", "[2.5, 1.5]", "[0.0, -0.0]"];
        runs(
            &format!("fn f(a: Float, b: Float) -> Bool = a {op} b"),
            floats,
        );
    }
    runs(
        "fn f(a: Bool, b: Bool) -> Bool = (a == b) != true",
        &["[true, false]", "[true, true]"],
    );
}

#[test]
fn conditions_evaluate_only_what_decides_them() {
    let calls = &["[0, 0]", "[0, 1]", "[1, 0]", "[1, 1]"];
    for op in ["&&", "||"] {
        for not in ["", "!"] {
            runs(
                &format!("fn f(a: Int, b: Int) -> Bool = {not}(a == 0 {op} 1 / b == 1)"),
                calls,
            );
            runs(
                &format!(
                    "fn f(a: Int, b: Int) -> Int = \
                     if {not}((a == 0 {op} b > 0) {op} !(1 / b == 1)) {{ a }} else {{ b * 2 }}"
                ),
                calls,
            );
        }
    }
    runs(
        "fn f(a: Bool, b: Bool) -> Bool = a && (if b { true } else { a || false })",
        &["[true, true]", "[true, false]", "[false, true]"],
    );
}

#[test]
fn bindings_are_evaluated_in_order_and_end_with_their_body() {
    runs(
        "fn f(a: Int) -> Int = (let x = a + 1, y: Int = x * x in let x = y - a in x / a) + \
         (let z = a in z)",
        &["[0]", "[3]", "[3037000500]"],
    );
}

#[test]
fn a_block_ends_after_256_entries() {
    let mut sum = "a".to_owned();
    for _ in 0..9 {
        sum = format!("({sum} + {sum})");
    }
    let deep = format!("{}a{}", "(".repeat(90), ")".repeat(90));
    runs(
        &format!("fn f(a: Int) -> Int = {sum}"),
        &["[1]", "[20000000000000000]"],
    );
    runs(&format!("fn f(a: Int) -> Int = {deep} * 2"), &["[1]"]);
}

#[test]
fn a_unit_with_too_many_registers_is_walked() {
    let bindings: Vec<String> = (0..300).map(|i| format!("x{i} = a + {i}")).collect();
    let text = format!(
        "#! library\n#! call f [1]\nfn f(a: Int) -> Int = let {} in x7\n",
        bindings.join(", ")
    );
    assert_eq!(same(&text), 0);
}

#[test]
fn a_late_binding_is_evaluated_for_each_read() {
    same(
        "struct Root { a: Int = 1, b: Int = 0, c: Int = 0 }\n\
         let n = 3\nb = let k = self.a + 1 in k * 2\n\
         for i in [1, 2] {\n  let double = i * 2\n  if double > 2 && i < 3 {\n    c = double + 1\n  }\n}\n",
    );
}

/// Expressions of the locals `a`, `b` and `c`: an integer, a float and a
/// condition.
fn number(depth: u32) -> BoxedStrategy<String> {
    let leaf = prop_oneof![
        Just("a".to_owned()),
        Just("b".to_owned()),
        (-3i64..40).prop_map(|k| if k < 0 {
            format!("(-{})", -k)
        } else {
            k.to_string()
        }),
        Just("9223372036854775807".to_owned()),
    ];
    if depth == 0 {
        return leaf.boxed();
    }
    let inner = || number(depth - 1);
    prop_oneof![
        1 => leaf,
        4 => (inner(), prop::sample::select(vec!["+", "-", "*", "/", "%"]), inner())
            .prop_map(|(a, op, b)| format!("({a} {op} {b})")),
        1 => inner().prop_map(|a| format!("(-{a})")),
        2 => (truth(depth - 1), inner(), inner())
            .prop_map(|(c, a, b)| format!("(if {c} {{ {a} }} else {{ {b} }})")),
        2 => (inner(), inner()).prop_map(|(x, y)| format!("(let a = {x}, b = a + 1 in {y})")),
    ]
    .boxed()
}

fn truth(depth: u32) -> BoxedStrategy<String> {
    let leaf = prop_oneof![
        Just("c".to_owned()),
        Just("true".to_owned()),
        Just("false".to_owned())
    ];
    if depth == 0 {
        return leaf.boxed();
    }
    let inner = || truth(depth - 1);
    prop_oneof![
        1 => leaf,
        4 => (
            number(depth - 1),
            prop::sample::select(vec!["==", "!=", "<", "<=", ">", ">="]),
            number(depth - 1),
        )
            .prop_map(|(a, op, b)| format!("({a} {op} {b})")),
        3 => (inner(), prop::sample::select(vec!["&&", "||", "==", "!="]), inner())
            .prop_map(|(a, op, b)| format!("({a} {op} {b})")),
        1 => inner().prop_map(|a| format!("!{a}")),
        1 => (inner(), inner(), inner())
            .prop_map(|(c, a, b)| format!("(if {c} {{ {a} }} else {{ {b} }})")),
    ]
    .boxed()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 200, ..ProptestConfig::default() })]

    #[test]
    fn generated_expressions_run_as_they_are_walked(
        number in number(4),
        truth in truth(3),
        a in prop_oneof![-5i64..5, any::<i64>()],
        b in -5i64..5,
        c: bool,
    ) {
        let args = [format!("[{a}, {b}, {c}]")];
        let args = args.each_ref().map(String::as_str);
        runs(&format!("fn f(a: Int, b: Int, c: Bool) -> Int = {number}"), &args);
        runs(&format!("fn f(a: Int, b: Int, c: Bool) -> Bool = {truth}"), &args);
    }
}
