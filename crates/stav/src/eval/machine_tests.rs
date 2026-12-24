//! Tests that hold the machine to the walk: the same results, spans, labels,
//! steps and bytes, also where a limit, a token or a deadline strikes.

use proptest::prelude::*;

use super::super::recorder::{Detail, Phase, record};
use super::code::{Code, Op};
use crate::work::{forcing, take_refusals};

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

/// Fewer limits, for programs that count hundreds of steps before what they
/// are about.
const WIDE: Detail = Detail {
    strikes: 4,
    fields: 0,
};

/// Records `text` with the walk alone and with the machine, and fails when
/// anything differs. Returns how many units the machine ran.
fn same(text: &str) -> u64 {
    same_with(text, DETAIL)
}

fn same_with(text: &str, detail: Detail) -> u64 {
    let (walked, none) = forcing(false, || record(text, detail).expect("the program checks"));
    assert_eq!(none, 0, "the walk uses no machine");
    let (ran, runs) = forcing(true, || record(text, detail).expect("the program checks"));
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

/// Does what [`runs`] does, and fails when any unit is walked.
fn compiles(source: &str, calls: &[&str]) {
    take_refusals();
    runs(source, calls);
    assert_eq!(take_refusals(), 0, "a unit is walked in\n{source}");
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

/// Returns `body` inside more bindings of each kind than the window holds, so
/// that all of its registers are past it.
fn crowded(body: &str) -> String {
    let bindings: Vec<String> = (0..300)
        .map(|i| format!("n{i} = a + {i}, s{i} = \"s#{{a}}\""))
        .collect();
    format!("let {} in {body}", bindings.join(", "))
}

#[test]
fn registers_past_the_window_hold_every_kind_of_value() {
    for body in [
        "n299 * n7 - (n280 / (a - 2)) + -n270 % 7 + (n260 - 5) * 3",
        "if (toFloat(n290) / 2.0 - 1.5) * -2.5 + 0.25 < toFloat(a) && s299 != s0 { 1 } else { 9223372036854775807 - a }",
        "match s299 { \"s1\" => 7, \"s2\" => 9, _ => len(s280) }",
        "let o: Option<Int> = if a > 1 { n299 } else { none } in match o { none => -1, 301 => 5, x => x + 100000 }",
        "let o: Option<Int> = if a > 1 { n299 } else { none } in o ?? n280",
        "fold(range(a, 9), n299, fn(sum, i) = sum + i * n298) + len([for i, x in range(3, 9) if x > 3 -> i + x + n290])",
        "len(toJson([for i, x in [n299, n298] -> \"#{i}#{s299}#{x}\"]))",
        "len({ for k, v in { \"#{s299}\" = n299, b = n298 } if v > 3 -> \"#{k}!\" = v * 2 })",
        "len(values(mapValues({ \"#{s299}\" = n299 }, fn(k, v) = \"#{k}#{v}#{s298}\")))",
        "fold(sortBy(filter(map([n299, n1, n298], fn(x) = x - n290), fn(x) = x != 8), fn(x) = -x), 1, fn(a, x) = a * 3 + x)",
        "add(n299, add(n298, n297)) + fold([n1, n2], 0, add) + (fn(x: Int) = x + n299 + len(s298))(n296)",
        "(Point { x = n299, y = toFloat(n298) } with { x = n1 }).x + pick(square(side = n299)) + pick(dot)",
        "pick(try half(n299)) + 1",
        "len(toJson(let g = fn(y: Int) = map([n299, y], fn(z) = z + n298 + y) in g(n290)))",
        "[n299, n298][n0 - a] + { \"#{s299}\" = n5 }[s280] + len(s299[0..1]) + len([s299] ++ [s298])",
    ] {
        let result = match body.contains("try") {
            true => "Option<Int>",
            false => "Int",
        };
        let text = format!(
            "#! library\n#! call f [1]\n#! call f [2]\n\
             struct Point {{ x: Int, y: Float, z: Str = \"z\" }}\n\
             type Shape = dot | square(side: Int, tag: Str = \"t\") | none_of(p: Option<Point>)\n\
             fn pick(s: Shape) -> Int = match s {{ dot => 3, square(side = 5, ..) => 4, square(side, ..) => side, none_of(..) => 5 }}\n\
             fn half(n: Int) -> Option<Shape> = if n % 2 == 0 {{ square(side = n) }} else {{ none }}\n\
             fn add(x: Int, y: Int) -> Int = x + y\n\
             fn f(a: Int) -> {result} = {}\n",
            crowded(body)
        );
        compiled(&text);
    }
}

/// Holds a program to the walk, and fails when a unit is walked.
fn compiled(text: &str) {
    take_refusals();
    assert!(same(text) > 0, "the machine does not run\n{text}");
    assert_eq!(take_refusals(), 0, "a unit is walked in\n{text}");
}

#[test]
fn a_function_can_have_more_parameters_than_the_window() {
    let params = |of: &dyn Fn(usize) -> String| (0..600).map(of).collect::<Vec<_>>().join(", ");
    let declared = params(&|i| match i % 2 {
        0 => format!("p{i}: Int = {i}"),
        _ => format!("p{i}: Str = \"#{{{i}}}\""),
    });
    compiled(&format!(
        "#! library\n#! call f [1]\n#! call g [2]\n\
         type Many = many({declared}) | few\n\
         fn all({declared}) -> Str = \"#{{p0}} #{{p1}} #{{p502}} #{{p503}} #{{p598}} #{{p599}}\"\n\
         fn f(a: Int) -> Str = all(a) ++ all(p598 = a + 1, p599 = \"x\")\n\
         fn g(a: Int) -> Str = let m: Many = many(p598 = a) in match m == many() {{ true => \"same\", false => \"#{{toJson([m])}}\" }}\n",
    ));
}

#[test]
fn arguments_can_cross_the_end_of_the_window() {
    for locals in 246..=257 {
        let bindings: Vec<String> = (0..locals)
            .map(|i| format!("n{i} = a + {i}, s{i} = \"#{{a}}\""))
            .collect();
        compiled(&format!(
            "#! library\n#! call f [1]\n\
             fn join(x: Int, s: Str, y: Int, t: Str, z: Int) -> Str = \"#{{x}}#{{s}}#{{y}}#{{t}}#{{z}}\"\n\
             fn f(a: Int) -> Str = let {} in join(a, \"s\", a + 1, \"t\", a + 2) ++ s1\n",
            bindings.join(", ")
        ));
    }
}

#[test]
fn a_unit_can_nest_and_capture_more_than_the_window() {
    let nested = (0..200).fold("a".to_owned(), |inner, _| format!("{{ k = {inner} }}"));
    compiled(&format!(
        "#! library\n#! call f [1]\nfn f(a: Int) -> Data = {nested}\n"
    ));
    compiled(&format!(
        "#! library\n#! call f [1]\nfn g(a: Int) -> Fn(Int) -> Int = {}\n\
         fn f(a: Int) -> Int = g(a)(2)\n",
        crowded("if n299 > 2 { fn(x: Int) = x + n299 + len(s298) } else { fn(x: Int) = n2 }")
    ));
}

#[test]
fn a_unit_can_name_more_parts_than_sixteen_bits_count() {
    let many = |of: &dyn Fn(usize) -> String| (0..65_540).map(of).collect::<Vec<_>>().join(", ");
    let text = format!(
        "#! library\n#! call f [1]\n#! call g [1]\n#! call h [\"k65539\"]\n\
         type V = {}\nstruct S {{ {} }}\n\
         fn f(a: Int) -> Int = let v: V = if a > 1 {{ v3 }} else {{ v65539 }} in \
         match v {{ v65539 => a, _ => fail(\"another variant\") }}\n\
         fn g(a: Int) -> Int = let s = S {{ f65539 = a }} in \
         if (s.f65538 ?? 3) + (s.f65539 ?? 5) == 4 {{ 0 }} else {{ fail(\"another field\") }}\n\
         fn h(a: Str) -> Int = match a ++ \"\" {{ {}, _ => fail(\"no arm\") }}\n",
        many(&|i| format!("v{i}")).replace(", ", " | "),
        many(&|i| format!("f{i}: Option<Int>")),
        many(&|i| format!(
            "\"k{i}\" => {}",
            if i == 65_539 {
                "1"
            } else {
                "fail(\"another arm\")"
            }
        )),
    );
    let detail = Detail {
        strikes: 0,
        fields: 0,
    };
    take_refusals();
    let (phases, units) = forcing(true, || record(&text, detail).expect("the program checks"));
    assert_eq!((units > 0, take_refusals()), (true, 0));
    assert!(phases.iter().all(|phase| phase.outcome.starts_with("ok")));
}

#[test]
fn a_literal_in_a_statement_runs_code_only_for_its_parts() {
    let units = |value: &str| {
        let text = format!(
            "struct Point {{ x: Int, name: Str = \"p\" }}\nstruct Root {{ out: Int = 0, any: Data = none }}\n\
             let base = 2\nlet data = {value}\nout = len(data)\nany = {{ list = [1, base * 7], n = -base }}\n"
        );
        compiled(&text);
        let whole = Detail {
            strikes: 0,
            fields: 0,
        };
        forcing(true, || record(&text, whole).expect("the program checks")).1
    };
    let one = units("[Point { x = 1 }]");
    assert_eq!(units("[Point { x = 1 }, { x = 2, name = \"q\" }]"), one);
    assert!(units("[Point { x = base + 1 }, { x = 2, name = \"#{base * 3}\" }]") > one);
    assert!(units("[1]") < units("[base * 1]"));
}

#[test]
fn a_pattern_can_bind_its_names_in_any_order() {
    compiled(
        "#! library\n#! call f [2]\n#! call f [-2]\n\
         type E = both(left: Option<E2>, x: Int, y: Int) | one(y: Int, e: E2)\n\
         type E2 = pair(a: Int, b: Int)\n\
         fn f(a: Int) -> Int = let e: E = if a > 0 { both(pair(a, 3), 5, 7) } else { one(9, pair(a, 4)) } in \
         match e { both(y = q, x, left = pair(b, a = p)) => (let z = q - x in [p, b, x, q, z][a] + p * b), \
         one(e = pair(b = p, a = q), y) => fold([p, q], y, fn(q, y) = q * p + y), _ => 0 }\n",
    );
}

#[test]
fn alternatives_can_bind_their_names_in_any_order() {
    compiled(
        "#! library\n#! call f [2]\n#! call f [-2]\ntype E = left(x: Int, y: Int) | right(y: Int, x: Int)\n\
         fn f(a: Int) -> Int = let e: E = if a > 0 { left(a, 7) } else { right(9, a) } in \
         match e { left(x = p, y = q) | right(y = q, x = p) if p < q => p * 10 + q, _ => 0 }\n",
    );
}

#[test]
fn a_field_can_be_named_by_a_string() {
    compiled(
        "#! library\n#! call f [1]\nstruct P { x: Int, long: Str }\n\
         fn f(a: Int) -> Str = let p: P = { \"x\" = a + 1, \"long\" = \"l\" } in \
         \"#{(p with { \"x\" = p.x * 2 }).x}#{P { \"l\\u{6f}ng\" = \"m\", x = 1 }.long}\"\n",
    );
}

#[test]
fn a_register_is_free_again_after_the_local_that_had_it() {
    compiled(
        "#! library\n#! call f [2]\nfn f(a: Int) -> Int =\n  \
         (let s = \"#{a}\", t = s ++ s, u = t ++ s, v = u ++ s, w = v ++ s in len(w)) \
         + len(let t: Set<Int> = [for i in [a, 1, a] -> i] in t) \
         + len(sortBy([a, 1], fn(x) = -x)) + len(mapValues({ \"#{a}\" = a }, fn(k, v) = k))\n",
    );
}

#[test]
fn a_loop_over_a_range_can_read_positions() {
    compiled(
        "#! library\n#! call f [2]\n#! call f [9]\nfn f(a: Int) -> List<Int> =\n  \
         [for i, x in range(a, 6) if x != 4 -> i * 10 + x] ++ values({ for i, x in range(a, 5) -> \"#{i}\" = x })\n",
    );
}

#[test]
fn computed_keys_and_collections_run_in_loops() {
    compiled(
        "struct Item { size: Int = 1, check self.size < 100 : \"size #{self.size * 2} is too large\" }\n\
         struct Root { items: Map<Str, Item> = {} block item, sums: Map<Str, Int> = {} }\n\
         let base = 2\nitem \"first#{base * 3}\" { size = 4 }\n\
         for i in map([1, 2, base * 6], fn(x) = x * 10) {\n  \
         for name in [for j in range(0, i / 10) -> \"n#{j + i}\"] {\n    \
         item \"#{len(name) + i}-#{name}\" { size = i }\n    sums = { \"#{i * 2}#{name}\" = i }\n  }\n}\n\
         for i in range(0, base) { item \"last#{i + base}\" { size = i } }\n",
    );
}

#[test]
fn a_late_binding_is_evaluated_for_each_read() {
    same(
        "struct Root { a: Int = 1, b: Int = 0, c: Int = 0 }\n\
         let n = 3\nb = let k = self.a + 1 in k * 2\n\
         for i in [1, 2] {\n  let double = i * 2\n  if double > 2 && i < 3 {\n    c = double + 1\n  }\n}\n",
    );
}

#[test]
fn calls_keep_their_labels_and_their_depth() {
    runs(
        "fn half(x: Int) -> Int = 100 / x\nfn g(x: Int) -> Int = 1 + half(x - 1)\n\
         fn f(a: Int) -> Int = (g(a) * 2) + g(a - 1)",
        &["[1]", "[2]", "[5]"],
    );
    runs(
        "fn f(n: Int) -> Int = if n < 2 { 10 / n } else { f(n - 1) + f(n - 2) }",
        &["[1]", "[3]", "[6]", "[0]"],
    );
    runs(
        "fn odd(n: Int) -> Bool = if n == 0 { false } else { even(n - 1) }\n\
         fn even(n: Int) -> Bool = n == 0 || odd(n - 1)\n\
         fn f(a: Int) -> Bool = !even(a)",
        &["[0]", "[13]", "[1200]"],
    );
}

#[test]
fn arguments_are_evaluated_in_the_order_of_the_parameters() {
    runs(
        "fn g(a: Int, b: Int, c: Int) -> Int = a - b * c\n\
         fn f(a: Int) -> Int = g(c = 1 / a, a = 1 / (a - 1), b = 1 / (a - 2)) + \
         g(g(a, a, a), g(1, a, 2), -a)",
        &["[0]", "[1]", "[2]", "[3]"],
    );
}

#[test]
fn refinements_hold_for_arguments_results_and_bindings() {
    let types = "type Low = Int where ..10\ntype Even = Int where even\n\
                 fn even(n: Int) -> Bool = n % 2 == 0\n";
    let calls = &["[1]", "[2]", "[3]", "[8]", "[9]", "[10]"];
    for ty in ["Low", "Even", "Int where 0..=8 && even"] {
        for body in [
            format!(
                "fn g(x: {ty}, y: Int) -> Int = x + y\nfn f(a: Int) -> Int = 1 + g(a, 1 / (a - 9))"
            ),
            format!("fn g(x: Int) -> {ty} = x + 1\nfn f(a: Int) -> Int = g(a) + g(g(a))"),
            format!("fn f(a: Int) -> {ty} = let x: {ty} = a + 2 in x - 1"),
            format!("fn g(x: {ty}) -> {ty} = x\nfn f(a: {ty}) -> {ty} = g(g(a))"),
        ] {
            runs(&format!("{types}{body}"), calls);
        }
    }
}

#[test]
fn defaults_run_for_each_call() {
    runs(
        "fn low(a: Int, by: Int where 1.. = 10 / 5) -> Int = a % by\n\
         fn g(a: Int, b: Int = low(7) + 1, c: Int where 5.. = 4) -> Int = a * b + c\n\
         fn f(a: Int) -> Int = low(a) + (if a > 2 { g(a) } else { g(a, c = 5) })",
        &["[1]", "[3]"],
    );
}

#[test]
fn top_level_bindings_are_read_where_the_walk_reads_them() {
    runs(
        "let base = 40 + 2\nlet rate = 0.5\nlet on: Bool = base > 7\n\
         fn f(a: Int) -> Int = if on && rate < 1.0 { base / a + base } else { 0 }",
        &["[0]", "[5]"],
    );
    same(
        "struct Root { a: Int = 1, b: Int = 0 }\nlet n = self.a + 1\nfn f(x: Int) -> Int = x * 3\n\
         a = 4\nb = f(n) + n\n",
    );
}

#[test]
fn a_function_that_the_machine_cannot_run_is_walked_from_it() {
    runs(
        "fn size(n: Int) -> Int = len(\"n#{10 / n}\") + g(n)\nfn g(n: Int) -> Int = 6 / (n - 2)\n\
         fn f(a: Int) -> Int = 1 + size(a) * 2",
        &["[0]", "[2]", "[4]"],
    );
}

#[test]
fn a_call_of_an_unchecked_function_stops_before_its_arguments() {
    let text = "#! opaque System.package\n\
                struct System { package: Int = 1, n: Int = 0 }\n\
                struct Root { system: System, n: Int = 0 }\n\
                fn secret(x: Int, s: System) -> Int = x + s.package\n\
                fn low(x: Int) -> Int = secret(1 / x, System { n = 1 })\n\
                fn f(a: Int) -> Int = 1 + low(a - 1)\n\
                system.n = 2\nn = f(1)\n";
    assert!(same(text) > 0);
}

#[test]
fn loops_run_their_callback_for_each_number() {
    let calls = &["[0]", "[1]", "[5]", "[-3]", "[40]"];
    for body in [
        "fold(range(0, a), 0, fn(s: Int, i: Int) = (s + i * 3) % 7)",
        "fold(range(a, 9), a, fn(s: Int, i: Int) = 10 / (i - 3) + s)",
        "fold(range(0, a), 0, step)",
        "range(0, a).fold(a, fn(s, i) = step(s, i))",
        "fold(range(0, a), 1, fn(s: Int, i: Int) = i)",
        "if any(range(0, a), fn(i: Int) = 12 / (4 - i) > 6) { 1 } else { 0 }",
        "if all(range(a, 6), fn(i: Int) = i < 5) { 1 } else { 0 }",
        "if !any(range(0, a), odd) && all(range(0, a), odd) { 1 } else { 0 }",
    ] {
        runs(
            &format!(
                "fn step(s: Int, i: Int) -> Int = s + 60 / (i - 7)\n\
                 fn odd(i: Int) -> Bool = i % 2 == 1\nfn f(a: Int) -> Int = 1 + ({body})"
            ),
            calls,
        );
    }
    runs(
        "fn f(a: Float) -> Float = fold(range(0, 4), a, fn(s: Float, i: Int) = s * 1e200)",
        &["[1.0]", "[0.0]"],
    );
}

#[test]
fn a_loop_inside_a_walked_expression_runs_on_the_machine() {
    let source = |body: &str| format!("fn f(a: Int, t: Str) -> Int = len(t) * {body}");
    let calls = &["[3, \"xy\"]", "[-1, \"\"]"];
    runs(
        &source("fold(range(0, 4), a, fn(s: Int, i: Int) = s + 6 / (i - a))"),
        calls,
    );
    runs(
        &source("fold(range(0, a), 1, fn(s: Int, i: Int) = i * s)"),
        calls,
    );
}

#[test]
fn a_loop_in_a_callback_reads_the_accumulator_around_it() {
    runs(
        "fn f(a: Int) -> Int = fold(range(0, a), 1, fn(s: Int, i: Int) = \
         fold(range(0, i), 2, fn(t: Int, j: Int) = t + i + s * j - 6 / (j - 2)))",
        &["[2]", "[3]", "[4]"],
    );
    runs(
        "fn g(x: Int) -> Int = fold(range(0, x), 0, fn(s: Int, i: Int) = s + 8 / (2 - i))\n\
         fn f(a: Int) -> Int = fold(range(0, a), 0, fn(s: Int, i: Int) = g(i) + s)",
        &["[2]", "[5]"],
    );
}

#[test]
fn a_range_is_checked_and_charged_without_being_built() {
    runs(
        "fn f(a: Int, b: Int) -> Int = fold(range(a, b), 1 / a, fn(s: Int, i: Int) = s)",
        &[
            "[0, 0]",
            "[1, 0]",
            "[1, 90]",
            "[1, 9223372036854775807]",
            "[-9223372036854775808, 9223372036854775807]",
        ],
    );
}

#[test]
fn a_callback_keeps_its_refinements() {
    let types = "type Low = Int where ..5\nfn small(n: Int) -> Bool = n < 9\n";
    for body in [
        "fold(range(0, a), 0, fn(s: Low, i: Int) = s + i)",
        "fold(range(0, a), 0, fn(s: Int, i: Low) = s + i)",
        "fold(range(0, a), 0, fn(s: Int, i: Int where small) = s + i)",
        "fold(range(0, a), 0, low)",
        "fold(range(0, a), 0, give)",
        "if any(range(0, a), fn(i: Low) = i > 5) { 1 } else { 0 }",
        "fold(range(0, a), 0, fn(s: Int where small, i: Int) = s)",
        "fold(range(0, a), 0, fn(s: Int, i: Int) = give(s, i))",
        "fold(range(0, a), 0, fn(s: Int, i: Int) = few(s, i))",
    ] {
        runs(
            &format!(
                "{types}fn low(s: Int, i: Low) -> Int = s + i\nfn give(s: Int, i: Int) -> Low = i + s\n\
                 fn few(s: Int, i: Int) -> Int where small = i + s\n\
                 fn f(a: Int) -> Int = {body}"
            ),
            &["[0]", "[3]", "[7]", "[12]"],
        );
    }
}

/// Structs with defaults, refinements, checks and a type parameter.
const STRUCTS: &str = "struct Pair { a: Int, b: Int = 7 }\n\
    struct Low { n: Int where ..5 = 1 + 1, twice: Int = self.n * 2, note: Option<Int> }\n\
    struct Span { from: Int, to: Int\n  check self.from < self.to : \"empty\"\n}\n\
    struct Box<T> { item: T, more: Option<T> }\n";

#[test]
fn structs_are_built_as_the_walk_builds_them() {
    for body in [
        "Pair { a = a, b = 6 / a }.b",
        "Pair { b = 6 / a, a = a }.a",
        "Pair { a = a }.b + 1",
        "Low { n = a * 2 }.twice",
        "Low { note = a }.note ?? 9",
        "Span { from = a, to = 2 }.to",
        "let p = Pair { a = a }, q = p in (p with { b = q.a / (a - 1) }).b + q.b",
        "(Low {} with { n = a + 2, note = 1 }).n",
        "(Span { from = -1, to = 2 } with { from = a }).from",
        "let x: Box<Int> = Box { item = a, more = 6 / a } in (x with { item = 1 }).item + (x.more ?? a)",
        "if (Pair { a = a }) == (Pair { a = 1, b = 7 }) { 1 } else { 0 }",
    ] {
        // A default or a check that reads `self` is walked.
        let holds = match body.contains("Low") || body.contains("Span") {
            true => runs,
            false => compiles,
        };
        holds(
            &format!("{STRUCTS}fn f(a: Int) -> Int = 1 + ({body})"),
            &["[0]", "[1]", "[2]", "[7]"],
        );
    }
}

#[test]
fn a_number_is_a_value_of_an_option() {
    for body in [
        "((let o: Option<Int> = a in o) ?? 1)",
        "(((a)))",
        "if a > 1 { (a) } else { (let x = a in x) }",
        "let x: Option<Int> = (a), y: Option<Int> = -a in if x == y { none } else { (x ?? 0) }",
    ] {
        compiles(
            &format!("fn f(q: List<Int>, a: Int, t: Str) -> Option<Int> = ({body})"),
            &["[[1, 2], 0, \"a\"]", "[[], 3, \"\"]"],
        );
    }
}

#[test]
fn a_struct_counts_the_depth_of_what_it_holds() {
    compiles(
        "struct Hold { data: Data, more: Int }
fn f(a: Int) -> Hold = let d: Data = {} in Hold { data = fold(range(0, a), d, fn(d: Data, i: Int) -> Data = { k = d }), more = a }",
        &["[3]", "[20]", "[70]"],
    );
}

#[test]
fn structs_go_through_calls_and_loops() {
    let calls = &["[0]", "[1]", "[4]"];
    for body in [
        "swap(swap(Pair { a = a }) with { b = 1 }).a",
        "fold(range(0, a), Pair { a = 0 }, fn(s: Pair, i: Int) = Pair { a = s.b, b = s.a + 12 / (3 - i) }).a",
        "fold(range(0, a), Pair { a = 1 }, turn).b",
        "wrap(a).item + wrap(Pair { a = a }).item.b",
        "low(Low { n = a }).n",
        "same(a) + (first(a, 2) ?? 3)",
        "count(Low { note = a }) ?? -1",
        "sum(3, Pair { a = a })",
    ] {
        // A default or a check that reads `self` is walked.
        let holds = match body.contains("Low") || body.contains("Span") {
            true => runs,
            false => compiles,
        };
        holds(
            &format!(
                "{STRUCTS}fn swap(p: Pair) -> Pair = Pair {{ a = p.b, b = p.a }}\n\
                 fn turn(p: Pair, i: Int) -> Pair = let q = swap(p) in q with {{ b = q.b + i }}\n\
                 fn wrap<T>(x: T) -> Box<T> = Box {{ item = x, more = x }}\n\
                 fn low(x: Low where good) -> Low where good = x with {{ n = x.n * 2 }}\n\
                 fn good(x: Low) -> Bool = x.n != 3\n\
                 fn same<T>(x: T) -> T = x\n\
                 fn first(x: Int, y: Int) -> Option<Int> = if x > 1 {{ x }} else {{ if x == y {{ y }} else {{ none }} }}\n\
                 fn count(x: Low) -> Option<Int> = x.note\n\
                 fn sum(n: Int, p: Pair) -> Int = if n == 0 {{ p.a / p.b }} else {{ sum(n - 1, p with {{ a = p.a + n }}) }}\n\
                 fn f(a: Int) -> Int = {body}"
            ),
            calls,
        );
    }
}

#[test]
fn options_are_compared_and_replaced() {
    let calls = &["[1, null]", "[1, 1]", "[0, 2]"];
    for body in [
        "b == p(b)?.a",
        "(if a > 0 { b } else { 1 }) != p(1)?.a",
        "(b ?? 6 / a) > 1",
        "b == none",
        "a > 0 && ((let o: Option<Bool> = b == 1 in o) ?? true)",
        "Pair { a = a } != Pair { a = b ?? 1 }",
        "p(b)?.b == 7",
        "!(p(a) == p(b)) && (p(b)?.a ?? 0) != a",
    ] {
        compiles(
            &format!(
                "{STRUCTS}fn p(x: Option<Int>) -> Option<Pair> = \
                 if x == none {{ none }} else {{ Pair {{ a = x ?? 0 }} }}\n\
                 fn f(a: Int, b: Option<Int>) -> Bool = {body}"
            ),
            calls,
        );
    }
}

/// Holds `body`, an expression of an integer `a`, a list of integers `l`, a
/// list of strings `t` and a map `m`, to the walk, and fails when a part of it
/// is walked.
fn collects(ret: &str, body: &str) {
    compiles(
        &format!(
            "{STRUCTS}{LISTS}fn f(a: Int, l: List<Int>, t: List<Str>, m: Map<Str, Int>) -> {ret} = {body}"
        ),
        &[
            "[0, [], [], {}]",
            "[1, [3, 1, 2], [\"b\", \"a\"], { \"x\": 1 }]",
            "[2, [2, 2, 0, 5], [\"\", \"long enough\", \"b\"], { \"y\": 3, \"x\": 0, \"z\": 2 }]",
        ],
    );
}

const LISTS: &str = "\
fn double(n: Int) -> Int = n * 2
fn small(n: Int) -> Int where ..9 = n * 4
fn sizes(rows: List<List<Int>>) -> List<Int> = map(rows, fn(row: List<Int>) = len(row))
";

#[test]
fn lists_are_built_as_the_walk_builds_them() {
    for body in [
        "[a, 6 / a, a + 1]",
        "[]",
        "l ++ [a] ++ l[1..]",
        "l[a..] ++ l[..a] ++ l[a..a + 1]",
        "[l[a], l[a - 1], l[0]]",
        "let x = [a, a], y = x in x ++ y",
        "map(l, fn(n: Int) = 6 / (n - a))",
        "map(l, double)",
        "map(l, small)",
        "map(range(0, a), fn(n: Int) = n * a)",
        "map(range(a, 3), double)",
        "filter(l, fn(n: Int) = n > a)",
        "filter(range(0, 9), fn(n: Int) = n % 2 == a)",
        "sizes([l, [a], [], l ++ l])",
        "map(filter(map(l, double), fn(n: Int) = n > 2), fn(n: Int) = n - a)",
        "fold(l, [a], fn(all: List<Int>, n: Int) = all ++ [n])",
        "fold(l, [], fn(all: List<Int>, n: Int) = if n > 1 { all ++ all ++ [n] } else { [] })",
        "map(l, fn(n: Int) = fold(l, n, fn(x: Int, y: Int) = x + y * n))",
        "map(t, fn(s: Str) = len(s))",
        "map([Pair { a = a }, Pair { a = 3, b = 1 / a }], fn(p: Pair) = p.a + p.b)",
        "sortBy(l, fn(n: Int) = 0 - n)",
        "sortBy(l, fn(n: Int) = 6 / n)",
        "[for n in l -> n + a]",
        "[for i, n in l if i != 1 -> n / i]",
        "[for n in range(0, a) -> n * a]",
        "[for k, v in m if v > 0 -> v]",
        "map([l, [a]], fn(row: List<Int>) = first(row) ?? row[0])",
        "sort(unique(reverse(l))) ++ flatten([l, l])",
        "if any(l, fn(n: Int) = n == a) || all(l, fn(n: Int) = n < 3) { l } else { [] }",
        "if contains(l, a) { l } else { [a] }",
        "toList(toSet(l)) ++ values(m)",
    ] {
        collects("List<Int>", body);
    }
}

#[test]
fn other_collections_are_built_as_the_walk_builds_them() {
    for (ret, body) in [
        ("Set<Int>", "[a, 1, 1, 6 / a]"),
        ("Set<Int>", "[for n in l -> n % 2]"),
        ("List<Option<Int>>", "[a, none, get(l, a), last(l)]"),
        ("List<Option<Int>>", "map(l, fn(n: Int) -> Option<Int> = n)"),
        (
            "Map<Str, Int>",
            "mapValues(m, fn(k: Str, v: Int) = v + len(k) / a)",
        ),
        (
            "Map<Str, Int>",
            "filterMap(m, fn(k: Str, v: Int) = v > a || len(k) == a)",
        ),
        (
            "Map<Str, List<Int>>",
            "mapValues(m, fn(k: Str, v: Int) = l ++ [v])",
        ),
        (
            "List<Str>",
            "filter(t, fn(s: Str) = len(s) != a) ++ keys(m)",
        ),
        ("List<Str>", "[t[0], t[a][1..], t[1] ++ t[a]]"),
        (
            "Bool",
            "l == [3, 1, 2] || t[a] < t[0] || (get(m, t[0]) ?? 1) == m[t[0]]",
        ),
        ("List<Pair>", "map(l, fn(n: Int) = Pair { a = n, b = a })"),
        (
            "List<List<Int>>",
            "map(l, fn(n: Int) = map(range(0, n), fn(k: Int) = k * n))",
        ),
    ] {
        collects(ret, body);
    }
}

#[test]
fn strings_are_written_piece_by_piece() {
    for body in [
        r##""""##,
        r##""a\n\u{e9}b""##,
        r##""n#{a}""##,
        r##""#{6 / a}, #{6 / (a - 1)}""##,
        r##""#{t[0]}#{a}#{a > 1}#{1.5}é#{t[a]}""##,
        r##""a long constant #{"inside #{a} and #{t[a]}"} after""##,
        r##"join(map(l, fn(n: Int) = "item-#{n / a}"), ", ")"##,
        r##"fold(l, "", fn(s: Str, n: Int) = "#{s}#{n}") ++ "x""##,
        r##"let s = "a#{a}" in if s == "a1" { s } else { upper(s) }"##,
        r##"join([for k, v in m -> "#{k}=#{v}"], "") ++ toStr(b"ab" == encodeUtf8("ab"))"##,
        r##"toJson({ a = "x", b = "#{a}" }) ++ replace("a.b", ".", t[0])"##,
    ] {
        collects("Str", body);
    }
}

#[test]
fn maps_are_built_as_the_walk_builds_them() {
    for body in [
        "{}",
        "{ b = a, a = 6 / a, \"long key\" = 1 }",
        r##"{ x = 1, "#{t[a]}" = 6 / a, "#{t[0]}" = 2 }"##,
        r##"{ x = 1, "#{"x"}" = a }"##,
        "[for n in l -> \"k\" = n]",
        "[for k, v in m if v > 0 -> k = v / a]",
        r##"[for i, n in l -> "k#{i / a}" = n]"##,
        "union(m, { x = a })",
        "{ y = m[\"x\"], x = len(\"#{a}\") }",
    ] {
        let body = match body.starts_with("[for") {
            true => format!("{{ {} }}", &body[1..body.len() - 1]),
            false => body.to_owned(),
        };
        collects("Map<Str, Int>", &body);
    }
    let modes = "type Mode = on | off | auto\n";
    compiles(
        &format!("{modes}fn f(a: Int) -> Map<Mode, Int> = {{ off = a, on = 6 / a }}"),
        &["[0]", "[1]"],
    );
}

const SUMS: &str = "\
type Level = low | mid | high
type Shape = dot | line(size: Int where 0..=50, tag: Str = \"t#{1 + 1}\") | poly(points: List<Int>, inner: Option<Level>)
fn shape(n: Int) -> Shape = if n == 0 { dot } else if n < 3 { Shape.line(n) } else { poly([n, n], if n > 4 { high } else { none }) }
fn half(n: Int) -> Option<Int> = if n % 2 == 0 { n / 2 } else { none }
fn need(n: Int) -> Result<Int, Str> = if n > 1 { ok(n) } else { err(\"no #{n}\") }
";

/// Holds `body`, an expression of an integer `a` and a list `l`, to the walk,
/// and fails when a part of it is walked.
fn chooses(ret: &str, body: &str) {
    let calls = [0, 1, 2, 3, 5, 6].map(|a| format!("[{a}, [4, {a}, 6]]"));
    compiles(
        &format!("{SUMS}fn f(a: Int, l: List<Int>) -> {ret} = {body}\n"),
        &calls.each_ref().map(String::as_str),
    );
}

#[test]
fn a_match_takes_the_arm_that_the_walk_takes() {
    for body in [
        "match a { 0 => 10, 1 | 2 => 20 / (a - 1), -7 => 1, 40000 => 2, n => n * 2 }",
        "match a > 1 { true => 1, false => 2 }",
        "match shape(a) { dot => 0, line(size, tag) => size + len(tag), poly(points, ..) => 6 / (points[0] - 3) }",
        "match shape(a) { poly(points, inner = high) => len(points), line(size = 1, ..) => 7, poly(points, ..) if points[0] == 3 => 8, _ => 9 }",
        "match shape(a) { poly(inner = mid | high, ..) => 1, dot | line(..) => 2, _ => 3 }",
        "match half(a) { n if n > 2 => n, none => 7, n => 6 / n }",
        "match half(a) { none => -1, 0 => 5, n if n > 2 => 12 / (n - 3), n => n }",
        "match \"#{a}\" { \"0\" | \"5\" => 1, \"3\" => 2, text => len(text ++ text) }",
        "match need(a) { ok(value) => value, err(error) => len(error) }",
        "match need(a) { ok(value = 1 | 2) => 1, ok(value) if value / (value - 3) > 0 => value, _ => 0 }",
        "fold(l, 0, fn(s: Int, n: Int) = match shape(n) { dot => s, line(size, ..) => s + size, poly(points, inner) => s + len(points) * (match inner { none => 1, _ => 2 }) })",
        "(match a { 0 => 1, _ => 2 }) + (match half(a) { none => 1, x => x })",
        "match l { items if items[0] == a => 1, items if len(items) == a => 2, items => items[1] }",
    ] {
        chooses("Int", body);
    }
}

#[test]
fn variants_are_built_as_the_walk_builds_them() {
    for (ret, body) in [
        ("Shape", "Shape.line(size = a * 12)"),
        ("Shape", "line(6 / a, tag = \"x\")"),
        (
            "Shape",
            "poly(points = map(l, fn(n: Int) = n + a), inner = low)",
        ),
        ("List<Shape>", "map(l, shape)"),
        ("Map<Level, Int>", "{ low = a, high = 6 / a }"),
        ("Bool", "shape(a) == line(2) || shape(a) == dot"),
        ("Option<Shape>", "if a > 2 { none } else { shape(a) }"),
        ("Str", "\"#{if a > 1 { Level.low } else { mid }}\""),
    ] {
        chooses(ret, body);
    }
}

#[test]
fn a_try_returns_from_the_function_or_callback_around_it() {
    for (ret, body) in [
        ("Option<Int>", "1 + try half(a)"),
        (
            "List<Int>",
            "let z: Option<Int> = 0 in map(l, fn(n: Int) = 10 + (fold([a, n, 2], z, fn(t: Option<Int>, m: Int) -> Option<Int> = (try t) + try half(m)) ?? 9))",
        ),
        (
            "Map<Str, List<Result<Map<Str, Int>, Str>>>",
            "{ x = map(l, fn(n: Int) -> Result<Map<Str, Int>, Str> = ok({ y = n, z = try need(n - 3) })), w = [] }",
        ),
        ("Option<Int>", "(try half(a)) / (a - 2) + (try half(a / 2))"),
        ("Result<Int, Str>", "ok(1 + try need(a))"),
        ("Result<Str, Str>", "ok(\"a#{a}b#{try need(a)}c\")"),
        (
            "Result<Map<Str, Int>, Str>",
            "ok({ x = a, y = try need(a), z = 6 / (a - 3) })",
        ),
        (
            "Result<List<Int>, Str>",
            "ok([a, try need(a), 6 / (a - 3)])",
        ),
        (
            "List<Option<Int>>",
            "map(l, fn(n: Int) -> Option<Int> = 1 + try half(n))",
        ),
        (
            "List<Result<Str, Str>>",
            "map(l, fn(n: Int) -> Result<Str, Str> = ok(\"#{n}#{\"in#{try need(n)}\"}\"))",
        ),
        (
            "Option<Int>",
            "let all = map(l, fn(n: Int) -> Option<Int> = (try half(n)) + 6 / (n - 3)) in (try all[1]) + 1",
        ),
        (
            "Str",
            "let s: Result<Str, Str> = ok(\"s\") in \"<#{fold(l, s, fn(s: Result<Str, Str>, n: Int) -> Result<Str, Str> = ok(\"#{try s}#{try need(n)}\")) == s}>#{6 / a}\"",
        ),
        (
            "Option<Int>",
            "fold(l, 0, fn(s: Option<Int>, n: Int) -> Option<Int> = fold([n, a], try s, fn(t: Option<Int>, m: Int) -> Option<Int> = (try t) + try half(m)))",
        ),
        (
            "Option<Int>",
            "match try half(a) { 1 => none, n => n + try half(n) }",
        ),
    ] {
        chooses(ret, body);
    }
}

#[test]
fn an_error_after_a_caught_one_keeps_the_steps_and_the_calls() {
    compiles(
        &format!(
            "{SUMS}fn add(n: Int) -> Result<Int, Str> = ok(100 / ((try need(n)) - 3))
fn each(l: List<Int>) -> Int = fold(l, 0, fn(s: Int, n: Int) = s + (match add(n) {{ ok(value) => value, err(error) => len(error) }}))
fn f(l: List<Int>) -> Int = 1 + each(l) + each(reverse(l))"
        ),
        &["[[1, 0, 1, 5]]", "[[1, 3, 0]]", "[[0, 0, 0, 0, 3]]"],
    );
}

#[test]
fn an_early_result_is_checked_like_any_other() {
    runs(
        &format!(
            "{SUMS}type Small = Int where ..9\n\
             fn brief(s: Str) -> Bool = len(s) < 5\n\
             fn g(n: Int) -> Result<Small, Str where brief()> = ok(try need(n))\n\
             fn f(l: List<Int>) -> List<Result<Small, Str>> = map(l, g)"
        ),
        &[
            "[[2, 3]]",
            "[[2, 9]]",
            "[[2, 1]]",
            "[[2, 100, 9]]",
            "[[-1000]]",
        ],
    );
}

#[test]
fn function_values_are_made_and_called_as_the_walk_does() {
    let types = "\
fn make(n: Int) -> Fn(Int) -> Int = fn(x: Int) = 12 / (x - n)
fn still(n: Int) -> Fn(Int) -> Int = fn(x: Int) = 5
fn twice(f: Fn(Int) -> Int, n: Int) -> Int = f(f(n)) + 1
fn double(n: Int) -> Int = n * 2
fn small(n: Int where ..4) -> Int where ..7 = n * 2
fn half(n: Int) -> Option<Int> = if n % 2 == 0 { n / 2 } else { none }
";
    for body in [
        "make(a)(3)",
        "twice(make(a), 7) + twice(double, a) + twice(still(a), a)",
        "twice(small, a)",
        "let f = fn(x: Int) = x + a / (a - 1) in map(l, f)[0] + f(2)",
        "let k = 2, f = fn(x: Int) = fn(y: Int) = x * k + y / a in f(3)(4)",
        "(if a > 1 { double } else { make(5) })(a)",
        "fold(map(l, make), 0, fn(s: Int, f: Fn(Int) -> Int) = s + f(9))",
        "let f: Fn(Int, Int) -> Int = fn(s: Int, n: Int) = s + n / a in fold(l, 1, f)",
        "let big = fn(n: Int) = n > a in len(filter(l, big)) + (if any(l, big) || all(l, big) { 1 } else { 0 })",
        "let f = fn(n: Int) = 6 / n in fold(sortBy(l, f), 0, fn(s: Int, n: Int) = s * 10 + n)",
        "let f: Fn(Int) -> Option<Int> = fn(n: Int) -> Option<Int> = 1 + try half(n) in (f(a) ?? 7) + (map(l, f)[0] ?? 8)",
        "match a { 1 => 0, n if (fn(x: Int) = x > n)(2) => 3, n => (fn(x: Int) = x / n)(4) }",
        "fold(l, 0, fn(s: Int, n: Int) = let f = fn(x: Int) = x + s + n in f(1))",
        "len([for n in l if (fn(x: Int) = x > a)(n) -> fn(x: Int) = x + n])",
    ] {
        compiles(
            &format!("{types}fn f(a: Int, l: List<Int>) -> Int = {body}"),
            &[
                "[0, [3, 1]]",
                "[1, [2, 4, 1]]",
                "[2, [4, 0]]",
                "[5, [1, 1]]",
            ],
        );
    }
}

#[test]
fn host_functions_are_called_as_the_walk_calls_them() {
    for body in [
        "app.add(a, 6 / (a - 1)) + app.priced(a)",
        "app.add(app.priced(a), app.add(a, app.now()))",
        "app.refuse(a) + app.panics(a - 2)",
        "app.trips(a) + 1",
        "app.weighed(l ++ [a]) + app.weighed(l)",
        "app.trips_and_costs(a)",
        "app.read(\"n#{a}\") + app.total([a, app.priced(a * 100), 2])",
        "len(app.word(a)) + len(app.words(a)) + (app.pick(a) ?? 0)",
        "fold(l, 0, app.add) + len(map(l, app.priced)) + len(filter(l, app.flag))",
        "fold(l, 0, fn(s: Int, n: Int) = app.add(s, app.priced(n)))",
        "let f: Fn(Int) -> Int = app.priced in f(a) + (if a > 1 { app.panics } else { app.refuse })(a)",
        "let start: Option<Int> = 0 in (fold(l, start, fn(s: Option<Int>, n: Int) -> Option<Int> = app.add(app.priced(n), app.add(n, (try s) + try app.pick(n)))) ?? 9)",
    ] {
        let text = format!(
            "#! host\n#! library\n#! script\n#! call f [0, [1]]\n#! call f [1, [3, 2]]\n#! call f [2, [2, 5, 0, 4]]\nimport \"host/app\" as app\nfn f(a: Int, l: List<Int>) -> Int = {body}\n"
        );
        take_refusals();
        assert!(same(&text) > 0, "the machine does not run\n{text}");
        assert_eq!(take_refusals(), 0, "a unit is walked in\n{text}");
    }
}

/// Holds a program with a root to the walk, and fails when a unit is walked.
fn evaluates(text: &str) {
    evaluates_with(text, DETAIL);
}

fn evaluates_with(text: &str, detail: Detail) {
    take_refusals();
    assert!(
        same_with(text, detail) > 0,
        "the machine does not run\n{text}"
    );
    assert_eq!(take_refusals(), 0, "a unit is walked in\n{text}");
}

/// Validates `body` with unknown values, and fails when a part of it is
/// walked. It runs once with all of its registers in the window, and once with
/// all of them past it.
fn validates(result: &str, body: &str) {
    let filling: Vec<String> = (0..260)
        .map(|i| format!("n{i} = 1, t{i} = \"t\""))
        .collect();
    for (filling, detail) in [("", DETAIL), (&format!("{}, ", filling.join(", ")), WIDE)] {
        given_unknowns(
            (result, detail),
            &format!(
                "let {filling}k = k1, u = u1, x = x1, b = b1, s = s1, o = o1, w = w1, p = p1, r = r1 in {body}"
            ),
        );
    }
}

/// Validates the function `f` with unknown arguments, and fails when a part of
/// it is walked. Whether the result is known decides if the last binding fails.
fn given_unknowns((result, detail): (&str, Detail), body: &str) {
    let text = format!(
        "#! host\n#! library\nimport \"host/app\" as app\n{UNKNOWNS}\
        fn f(k1: Int, u1: Int, x1: Float, b1: Bool, s1: Str, o1: Option<Int>, w1: List<Str>, p1: Pair, r1: Result<Int, Str>) -> {result} = {body}\n\
        let got = f(4, app.add(1, 2), 1.5 * (if app.flag(1) {{ 1.0 }} else {{ 2.0 }}), app.flag(2), app.word(3), app.pick(2), app.words(2), Pair {{ a = app.add(1, 1), b = 2 }}, parsed(app.add(1, 2)))\n\
        let seen = if got == got {{ 1 / 0 }} else {{ 0 }}\n"
    );
    evaluates_with(&text, detail);
}

/// The window of a call holds known and unknown arguments, which lie before
/// its end, across it and past it.
#[test]
fn arguments_across_the_end_of_the_window_can_be_unknown() {
    for locals in 246..=257 {
        let bindings: Vec<String> = (0..locals)
            .map(|i| format!("n{i} = {i}, t{i} = \"t\""))
            .collect();
        for args in ["u1, s1, k1, \"t\", u1 + 1", "k1, \"s\", u1, s1, k1 + 1"] {
            given_unknowns(
                ("Int", WIDE),
                &format!(
                    "let g = fn(x: Int, s: Str, y: Int, t: Str, z: Int) -> List<Int> = [x, len(s), y, len(t), z], {} in sum5({args}) + 1 / (sum5({args}) - 9) + len(g({args}))",
                    bindings.join(", ")
                ),
            );
        }
    }
}

#[test]
fn a_wide_call_or_payload_can_hold_an_unknown() {
    let params = |of: &dyn Fn(usize) -> String| (0..600).map(of).collect::<Vec<_>>().join(", ");
    let declared = params(&|i| match i % 2 {
        0 => format!("p{i}: Int = {i}"),
        _ => format!("p{i}: Str = \"#{{{i}}}\""),
    });
    for body in [
        "all(p598 = app.add(1, 1))",
        "all(p2 = app.add(1, 1), p3 = app.word(1), p597 = app.word(1))",
        "len(all(p598 = 2)) / 0",
        "match Many.many(p598 = app.add(1, 1)) { many(p598 = 598, ..) => 1 / 0, _ => 1 }",
        "match Many.many(p598 = app.add(1, 1)) { many(p598 = n, p596 = m, ..) => m / 0, _ => 0 }",
        "match Many.many(p599 = app.word(1)) { many(p597 = t, p599 = v, ..) => len(t) / 0, _ => 0 }",
    ] {
        let text = format!(
            "#! host\n#! library\nimport \"host/app\" as app\ntype Many = many({declared}) | few\n\
             fn all({declared}) -> Str = \"#{{p0}} #{{p1}} #{{p502}} #{{p503}} #{{p598}} #{{p599}}\"\n\
             let got = {body}\nlet seen = if got == got {{ 1 / 0 }} else {{ 0 }}\n"
        );
        evaluates_with(&text, WIDE);
    }
}

/// Declarations for the functions of [`validates`].
const UNKNOWNS: &str = "\
type Small = Int where ..=60
type Shape = dot | line(n: Int, name: Option<Str>) | both(a: Shape2, b: Int)
type Shape2 = one | two(n: Int)
struct Pair { a: Int, b: Small }
fn parsed(n: Int) -> Result<Int, Str> = if n > 2 { ok(n) } else { err(\"small\") }
fn opt(n: Int) -> Option<Int> = n
fn small(n: Small) -> Small = n + 1
fn both(a: Int, b: Int) -> Int = a * 2 + b
fn sum5(x: Int, s: Str, y: Int, t: Str, z: Int) -> Int = x + len(s) + y + len(t) + z
";

#[test]
fn numbers_and_conditions_can_be_unknown() {
    for (result, body) in [
        ("Int", "k * 2 + u"),
        ("Int", "let v = u + 1 in k + 1"),
        ("Int", "let v = u / 0 in v * 0 - (-v) % 3 + (0 - u) * 7 / u"),
        ("Int", "let v = u / 0 in k / 0"),
        ("Float", "-x * 2.0 + 1.0 - x / 0.0"),
        ("Float", "let y = x + 1.0 in 1.0 / 0.0"),
        ("Bool", "u == 3"),
        ("Bool", "u != u"),
        ("Bool", "u + 0 == k * 2 && k > 1"),
        ("Bool", "k == 4 && u < 3"),
        ("Bool", "k == 5 && u < 3"),
        ("Bool", "k == 4 || u < 3 || 1 / 0 == 1"),
        ("Bool", "(b && 1 / 0 == 1) || !(k > 1)"),
        ("Bool", "!b == (x > 1.0)"),
        ("Bool", "b == b"),
        ("Bool", "s == \"a\" || s < \"b\""),
        ("Bool", "p == p"),
        ("Bool", "p.b == 2 && p.a == 2"),
        ("Int", "if u > 2 { 1 / 0 } else { 2 / 0 }"),
        ("Int", "if k > 2 { u } else { k }"),
        ("Int", "if k > 2 { k } else { u }"),
        (
            "Int",
            "(if (if b { k > 1 } else { true }) { 1 } else { 2 }) + (1 + 2) * k",
        ),
        (
            "Int",
            "if k > 1 && (b || k > 9) && 1 / 0 > 1 { 1 } else { 2 / 0 }",
        ),
        ("Int", "k + (if b { 1 } else { 2 }) + 1 / (k - 4)"),
        ("Int", "o ?? 1 / 0"),
        ("Int", "(if k > 1 { opt(k) } else { o }) ?? k / 0"),
        ("Int", "let v: Small = u in v + small(u) + small(k)"),
        ("Int", "small(u) + small(small(k * 20))"),
        ("Int", "both(u, k / 0)"),
        ("Int", "both(small(k), both(k, k)) + 1"),
    ] {
        validates(result, body);
    }
}

#[test]
fn a_try_that_is_left_out_ends_the_function() {
    for (result, body) in [
        (
            "Option<Int>",
            "let v = (if b { 1 } else { try o }) in k / 0",
        ),
        (
            "Option<Int>",
            "let v = match k { 1 => try o, 4 if b => 2, _ => 3 } in k / 0",
        ),
        ("Option<Int>", "let v = (try o) > 1 && k > 1 in k / 0"),
        ("Option<Int>", "let v = opt(try o) ?? 3 in k / 0"),
        ("Option<Int>", "let v = try o in k / 0"),
        ("Result<Int, Str>", "let v = try r in ok(k / 0)"),
        (
            "Option<Int>",
            "let v = (if b { try o } else { 2 }) in k / 0",
        ),
        ("Option<Int>", "let v = (if b { 1 } else { 2 }) in k / 0"),
        (
            "Option<Int>",
            "let v = (if b && (try o) > 1 { 1 } else { 2 }) in k / 0",
        ),
        (
            "Option<Int>",
            "let v = b && ((try o) > 1 || k > 1) in k / 0",
        ),
        ("Option<Int>", "let v = o ?? (try o) in k / 0"),
        (
            "Option<Int>",
            "let v = [for i in w if i == \"a\" -> try o] in k / 0",
        ),
        (
            "Option<Int>",
            "let v = [for i in range(0, (try opt(k)) + u) -> i] in k / 0",
        ),
        (
            "Option<Int>",
            "let v = [for i in [1, 2] if i > u -> i + (try opt(k))] in k / 0",
        ),
        (
            "Option<Int>",
            "let v = { for i in [1, 2] -> \"a#{u}\" = try opt(i) } in k / 0",
        ),
        (
            "Option<Int>",
            "let v = match u { 1 => 2, n if n > (try opt(k)) => 3, _ => 4 } in k / 0",
        ),
        (
            "Option<Int>",
            "let v = match u { 1 => 2, _ => try opt(k) } in k / 0",
        ),
        (
            "Option<Int>",
            "let v = match k { 4 if b => 1, 4 => try o, _ => 3 } in k / 0",
        ),
        (
            "Option<Int>",
            "let v = match k { 4 => 1, 5 if b => try o, _ => 3 } in k / 0",
        ),
        (
            "Option<Int>",
            "let v = if b { fn(n: Int) -> Option<Int> = try opt(n) } else { opt } in k / 0",
        ),
        (
            "Int",
            "fold([1, 2], opt(0), fn(a: Option<Int>, n: Int) -> Option<Int> = (try a) + (if b { try o } else { 1 })) ?? k / 0",
        ),
        (
            "Int",
            "(fold([1, 2], opt(0), fn(a: Option<Int>, n: Int) -> Option<Int> = let v = (if b { try a } else { 1 }) in 1 / 0) ?? 2) + k",
        ),
        (
            "List<Int>",
            "[k, len(map([1, 2], fn(n: Int) -> Option<Int> = let t = \"#{n}#{if b { try o } else { 1 }}\" in n)), 1 / (k - 4)]",
        ),
    ] {
        validates(result, body);
    }
}

#[test]
fn loops_end_at_the_first_unknown() {
    for (result, body) in [
        (
            "Int",
            "fold(range(0, k), 0, fn(a: Int, i: Int) = a + i) + 1 / (k - 4)",
        ),
        ("Int", "fold(range(0, u), k, fn(a: Int, i: Int) = 1 / 0)"),
        ("Int", "fold(range(0, k), u, fn(a: Int, i: Int) = 1 / 0)"),
        (
            "Int",
            "fold(range(0, k), 0, fn(a: Int, i: Int) = if i < 2 { a } else { a + u + (1 / (i - 3)) })",
        ),
        ("Int", "fold([1, u, 3], 0, fn(a: Int, i: Int) = 1 / 0)"),
        ("Int", "fold(w, 0, fn(a: Int, i: Str) = 1 / 0)"),
        ("Int", "fold([1, 2], 0, app.add)"),
        ("Int", "fold([1, 2], 0, both) + fold([1, 2], u, both)"),
        ("Int", "fold([1, 2], 0, if b { both } else { app.add })"),
        ("Int", "fold([1, 2], 0, if k > 1 { both } else { app.add })"),
        (
            "Int",
            "len(fold([1, 2], [0], fn(a: List<Int>, i: Int) = a ++ [i * u]))",
        ),
        (
            "Pair",
            "fold([1, 2], p, fn(a: Pair, i: Int) = Pair { a = i, b = a.b })",
        ),
        ("List<Int>", "map([1, 2], fn(i: Int) = i * u)"),
        ("List<Int>", "map([1, 2], fn(i: Int) = i * k)"),
        ("List<Int>", "map([u, 2], fn(i: Int) = 1 / 0)"),
        (
            "Int",
            "len(filter([1, 2, 3], fn(i: Int) = i < 2 || i == u))",
        ),
        (
            "Bool",
            "any([1, 2, 3], fn(i: Int) = i == 2 || (i > 2 && b))",
        ),
        ("Bool", "any([1, 2, 3], fn(i: Int) = i == u)"),
        ("Bool", "all([1, 2, 3], fn(i: Int) = i < 2 && k > i)"),
        ("Bool", "all([1, 2, 3], fn(i: Int) = b)"),
        (
            "List<Int>",
            "sortBy([3, 1, 2], fn(i: Int) = if i == 1 { u } else { i })",
        ),
        ("List<Int>", "sortBy([3, 1, 2], fn(i: Int) = -i)"),
        (
            "Map<Str, Int>",
            "mapValues({ a = 1, b = 2 }, fn(n: Str, v: Int) = v + u)",
        ),
        (
            "Map<Str, Int>",
            "mapValues({ a = 1, b = u }, fn(n: Str, v: Int) = 1 / 0)",
        ),
        (
            "Map<Str, Int>",
            "filterMap({ a = 1, b = 2 }, fn(n: Str, v: Int) = v == 1 && b)",
        ),
        (
            "Map<Str, Int>",
            "filterMap({ a = 1, b = 2 }, fn(n: Str, v: Int) = v == 1)",
        ),
        ("List<Int>", "[for i in [1, u, 3] -> i * 2]"),
        ("Int", "len([for i in [1, u, 3] -> i * 2]) + 1 / (k - 4)"),
        ("Int", "len([for i in w -> 1 / 0])"),
        ("Int", "len([for i in range(0, u) -> 1 / 0])"),
        ("Int", "len([for i in [1, 2] if i > 1 && b -> i]) + 1 / 0"),
        (
            "Int",
            "len([for n, v in { a = 1, b = u } if n == \"b\" -> v]) / 0",
        ),
        ("Int", "len([for n, v in { a = 1, b = u } if v == 1 -> v])"),
        ("Int", "len([for n, v in [k, u] if n == 1 -> v]) / 0"),
        ("Map<Str, Int>", "{ for i in [1, 2] -> \"a#{i}\" = u + i }"),
        ("Int", "len({ for i in [1, 2] -> \"a#{i}\" = u + i }) / 0"),
        ("Int", "len({ for i in [1, 2] -> \"a#{i * u}\" = 1 / 0 })"),
        ("Int", "len({ for i in w -> i = 1 / 0 })"),
        ("Int", "len({ for i in [s, \"a\"] -> i = 1 / 0 })"),
    ] {
        validates(result, body);
    }
}

#[test]
fn values_can_hold_an_unknown() {
    for (result, body) in [
        ("Str", "\"a#{u}b#{k}\""),
        ("Str", "\"a#{k}#{s}#{x}#{b}\" ++ \"b#{1 / (k - 4)}\""),
        ("Str", "\"#{\"#{s}\"}\" ++ \"b\""),
        ("Int", "len(\"#{k}\" ++ s) + k"),
        ("Int", "len([u, k]) / 0"),
        ("Int", "[u, k][1]"),
        ("Int", "[u, k][0]"),
        ("Int", "[u, k][u]"),
        ("Int", "[u, k][5]"),
        ("Int", "{ a = u, b = 1 }[\"b\"] / 0"),
        ("Int", "{ a = u, b = 1 }[s]"),
        ("List<Int>", "[u, k, 3][1..]"),
        ("List<Int>", "[u, k, 3][u..2]"),
        ("Str", "s[0..1]"),
        ("Int", "len([u] ++ [k]) / 0"),
        ("Int", "len(w ++ [\"a\"])"),
        ("Bool", "nonEmpty([u])"),
        ("Bool", "nonEmpty(s)"),
        ("Bool", "contains([u, 1], 1)"),
        ("Int", "fail(\"no #{u}\")"),
        ("Int", "p.a"),
        ("Int", "p.b + 1 / 0"),
        ("Pair", "p with { b = 90 }"),
        ("Pair", "p with { b = u }"),
        ("Pair", "p with { a = 1 }"),
        (
            "Pair",
            "(if b { p } else { Pair { a = 1, b = 2 } }) with { b = 90 }",
        ),
        (
            "Pair",
            "(if b { p } else { Pair { a = 1, b = 2 } }) with { b = 90, a = 1 / 0 }",
        ),
        ("Pair", "Pair { a = k, b = 90 }"),
        ("Map<Str, Int>", "{ \"a#{k}\" = 1, \"a4\" = u }"),
        ("Map<Str, Int>", "{ \"a#{u}\" = 1, b = 1, b2 = 2 }"),
        ("Map<Str, Int>", "{ \"a#{u}\" = 1, \"b#{k}\" = 1, b4 = 2 }"),
        ("Map<Str, Int>", "{ \"a#{u}\" = 1 / 0, b = 1 }"),
        ("Int", "(if b { both } else { both })(1 / (k - 3), 2)"),
        ("Int", "(if b { both } else { both })(1 / 0, 2)"),
        ("Int", "(if k > 1 { both } else { app.add })(u, 2)"),
        ("Int", "app.add(1 / 0, 2)"),
        ("Int", "app.total([1, 2]) + app.add(u, k)"),
        ("Int", "(fn(n: Int) = n + u)(1) + (fn(n: Int) = n + k)(1)"),
        ("Int", "let g = fn(n: Int) = n * 2 in g(u) + g(k)"),
        (
            "Int",
            "match Shape.line(u) { line(n = n, ..) => 1 / 0, _ => 2 }",
        ),
        ("Int", "len(toSet([1, u])) + 1"),
    ] {
        validates(result, body);
    }
}

#[test]
fn a_part_past_sixteen_bits_can_be_unknown() {
    let fields: Vec<String> = (0..65_540).map(|i| format!("f{i}: Option<Int>")).collect();
    let text = format!(
        "#! host\nimport \"host/app\" as app\nstruct S {{ {} }}\nstruct Root {{ n: Int = 0 }}\n\
         fn read(s: Option<S>) -> Int = s?.f65539 ?? 1 / 0\nn = read(if app.flag(1) {{ none }} else {{ none }})\n",
        fields.join(", ")
    );
    let once = Detail {
        strikes: 0,
        fields: 0,
    };
    evaluates_with(&text, once);
}

/// The parts of a literal in a statement are units of their own, also in a
/// validation.
#[test]
fn a_literal_in_a_statement_can_hold_an_unknown() {
    for body in [
        "let data = [Point { x = u + 1 }, { x = 2, name = \"#{u}\" }]\nout = len(data)\nlet seen = if out_of(data) == 9 { 1 / 0 } else { 0 }",
        "let data = { a = [1, u * 7], b = [2 * 3] }\nlet seen = data[\"b\"][0] / 0",
        "for i in [1, 2] {\n  list = [i * u, i / (i - 1)]\n}",
        "for w in app.words(2) {\n  list = [len(w), 1 / 0]\n}",
        "list = [for i in [1, u] if i == 1 -> i * 2]\nout = if u > 1 { 1 / 0 } else { 2 }",
        "any = { list = [1, u * 7], n = -u }\npoint = { x = u, name = \"a\" ++ app.word(1) }\npoint.x = 3 + 4",
        "out = (Point { x = 1 } with { x = u / 0 }).x\nlist = [1 / 0]",
    ] {
        evaluates(&format!(
            "#! host\nimport \"host/app\" as app\nstruct Point {{ x: Int, name: Str = \"p\" }}\n\
             struct Root {{ out: Int = 0, list: List<Int> = [], any: Data = none, point: Option<Point> }}\n\
             fn out_of(points: List<Point>) -> Int = fold(points, 0, fn(n: Int, p: Point) = n + p.x)\n\
             let u = app.add(1, 2)\n{body}\n"
        ));
    }
}

/// An unknown inside a text, a map or a function leaves what is around it as
/// it was.
#[test]
fn an_unknown_part_leaves_the_known_value_around_it() {
    for (result, body) in [
        (
            "Int",
            r##"if "a#{len(["x#{u}"])}b" == "a1b" { u } else { 1 / 0 }"##,
        ),
        (
            "Int",
            r##"if "a#{len([map([1, 2], fn(n: Int) -> Option<Int> = let t = "#{n}#{if b { try o } else { 1 }}" in n)])}b" == "a1b" { u } else { 1 / 0 }"##,
        ),
        (
            "Map<Str, Map<Str, Int>>",
            r##"{ for j in [1, 2] -> "k#{j}" = { for i in [1, 2] if b -> "x#{i}" = i } }"##,
        ),
        (
            "Int",
            r##"len({ for j in [1, 2] -> "k#{j}" = { for i in [1, 2] if b -> "x#{i}" = i } }) / 0"##,
        ),
        (
            "Int",
            r##"len({ for j in [1, 2] -> "k#{j}" = { "x#{u}" = j } }) / 0"##,
        ),
        (
            "Int",
            "let g = [fold([1], opt(0), fn(a: Option<Int>, n: Int) -> Option<Int> = let h = fn(m: Int) = m + n, t = (if b { try o } else { 1 }) in h(t))], z = fn(m: Int) = m + k in z(len(g)) / 0",
        ),
    ] {
        validates(result, body);
    }
}

#[test]
fn a_pattern_decides_only_what_is_known() {
    for (result, body) in [
        ("Int", "match u { 1 => 1 / 0, _ => 2 / 0 }"),
        ("Int", "match u { n => 1 / 0 }"),
        ("Int", "match u { n if n > 2 => 1 / 0, _ => 2 }"),
        ("Int", "match k { 1 => 1 / 0, 4 if b => 2, _ => 3 / 0 }"),
        ("Int", "match k { 1 if b => 1, _ => 3 / 0 }"),
        ("Int", "match o { none => 1, v => 2 / 0 }"),
        ("Int", "match o { v if v > 1 => 1, _ => 2 / 0 }"),
        ("Int", "match r { ok(value = v) => v, err(..) => 1 / 0 }"),
        ("Int", "match s { \"a\" | \"b\" => 1, _ => 2 }"),
        (
            "Int",
            "match (if k > 1 { Shape.line(u, \"x\") } else { dot }) { line(n = 1, ..) => 1, line(name = none, ..) => 2, _ => 3 }",
        ),
        (
            "Int",
            "match (if k > 1 { Shape.line(u, \"x\") } else { dot }) { line(n = 1, name = none) => 1, line(n = n, name = v) => k / 0, _ => 3 }",
        ),
        (
            "Int",
            "match (if k > 1 { Shape.line(u, \"x\") } else { dot }) { dot => 1, line(n = n, name = v) => n, _ => 3 }",
        ),
        (
            "Int",
            "match (if k > 1 { Shape.both(two(u), k) } else { dot }) { both(a = one, ..) => 1, both(a = two(n = 3), b = 5) => 2, both(a = two(n = n), b = c) => c / 0, _ => 4 }",
        ),
        (
            "Int",
            "match (if k > 1 { Shape.both(two(u), k) } else { dot }) { both(a = two(n = n), b = 4) if n > 1 => 1, _ => 4 / 0 }",
        ),
        (
            "Int",
            "let g = (match k { 4 if b => fn(n: Int) = n, m => fn(n: Int) = n + m }) in g(1)",
        ),
        (
            "Int",
            "let v = 1, g = (match k { m if m > u => fn(n: Int) = n + m, _ => fn(n: Int) = n + v }), h = fn(n: Int) = n + v in h(1) / 0",
        ),
    ] {
        validates(result, body);
    }
}

/// A root whose fields are read through `self`.
const ROOT: &str = "\
struct Needs { need: Int, other: Int }
struct Inner {
  n: Int = 2
  up: Int = self.n * 3 + 1
  text: Str = \"n#{self.n}\"
  opt: Option<Int> = none
}
struct Root {
  a: Int = 1
  half: Float = 1.5
  on: Bool = false
  name: Option<Str> = none
  inner: Inner = {}
  many: Map<Str, Inner> = {}
  missing: Needs = { need = 1, other = 2 }
  out: Int = 0
  list: List<Int> = []
  words: List<Str> = []
}
";

#[test]
fn self_is_read_in_the_blocks_around_the_unit() {
    for body in [
        "out = self.a + self.inner.up / (self.a - 1)",
        "a = 4\nout = if self.on || self.half > 1.0 { self.inner.n } else { 0 }",
        "a = 3\nlist = [for i in range(0, self.a) if i != self.inner.n -> i * self.a]\nout = self.list[1]",
        "name = \"x\"\nwords = [self.name ?? \"none\", \"#{self.inner.text} #{self.half}\"]",
        "words = [self.name ?? \"none\"]\nout = self.inner.opt ?? self.a",
        "a = 2 + 1\ninner.n = self.a + 5\ninner.opt = self.inner.up\nout = self.inner.opt ?? 0",
        "many = { x = { n = self.a }, y = { up = self.a + 8 } }\nout = self.many[\"x\"].up",
        "out = let x = self.a, y = x + self.a in x * y + x",
        "out = self.a / self.a\nout = force(self.a + 1)",
        "out = default(1 / (self.a - 1))\nout = self.a",
        "out = default(1 / 0)\nout = self.a",
        "missing = { need = self.a }\nout = self.missing.need + self.missing.other",
    ] {
        evaluates(&format!("{ROOT}{body}\n"));
    }
}

#[test]
fn a_binding_that_reads_self_is_evaluated_as_its_place_asks() {
    for body in [
        // For each read, and with its check.
        "let k = self.a + 1\nout = k * k + k",
        "let k: Int where ..3 = self.a + 1\na = 2\nout = k + k\nlist = [k]",
        "let k: Int where ..3 = self.a + 1\na = 3\nout = 1 + k",
        "let k = 6 / (self.a - 1)\nout = if self.on { k } else { 7 }",
        "let k = 6 / (self.a - 1)\nout = 1 + k",
        "let on = self.on\nlet h: Float = self.half\nout = if on || h > 1.0 { 1 } else { 2 }",
        "let l = [self.a, 2]\nout = len(l) + l[0]\nlist = l ++ [for i in l -> i + l[1]]",
        "let k = self.a\nlet m = k + k\nout = m + (let n = m in n * n)",
        "let word = \"w#{self.a}\"\nwords = [word, \"#{word}#{word}\"]\nmany = { for i in [1, 2] -> \"#{word}#{i}\" = { n = i } }",
        "let k = self.a\nmany = { x = { n = k, up = k + k } }\ninner.n = k",
        "for i in [1, 2] {\n  let k = self.a + i\n  list = [k, k * i]\n}",
    ] {
        evaluates(&format!("{ROOT}{body}\n"));
    }
}

#[test]
fn an_optional_argument_can_be_left_out() {
    let types = "\
type Word = Str where nonEmpty
type Shape = dot | line(n: Int, name: Option<Str>)
fn g(n: Int, by: Option<Int>, to: Option<Word>) -> Int = n / (by ?? (n - 1)) + len(to ?? \"\")
";
    for body in [
        "g(a) + g(a, by = 2) + g(a, to = \"abc\") + g(a, a)",
        "g(g(a, 1), to = if a > 1 { \"\" } else { \"x\" })",
        "match Shape.line(a) { line(name = none, n = n) => n, _ => 7 }",
        "fold(l, a, fn(s: Int, n: Int) = s + g(n))",
    ] {
        compiles(
            &format!("{types}fn f(a: Int, l: List<Int>) -> Int = {body}"),
            &["[0, [3, 4]]", "[1, []]", "[2, [3, 1]]", "[5, [2, 7]]"],
        );
    }
}

/// Returns the help of the limit that stops `f` for a list of 60 numbers,
/// from the walk and from the machine.
fn help_of(body: &str, steps: u64) -> [Option<String>; 2] {
    let text = format!("fn f(l: List<Int>) -> List<Int> = {body}\n");
    let loader = crate::MemoryLoader::new().with_file("app/lib.stav", text);
    let roots = vec![crate::ImportRoot::new("app")];
    let root = crate::RootSpec::library(vec!["app/lib.stav".into()], roots);
    let checked = crate::check(&crate::Host::new(loader), &root).expect("the program checks");
    let limits = crate::Limits::default();
    let program = checked.prepare(&limits).expect("nothing runs");
    let function = program.function::<(Vec<i64>,), Vec<i64>>("f");
    let function = function.expect("the function exists");
    [false, true].map(|machine| {
        let mut opts = crate::CallOptions::default();
        opts.limits.steps = steps;
        let list: Vec<i64> = (0..60).collect();
        let (result, _) = forcing(machine, || function.call(&opts, (list,)));
        let errors = result.expect_err("a limit strikes");
        let first = errors.iter().next().expect("an error");
        assert_eq!(first.diagnostic.code, "E0611");
        first.diagnostic.help.clone()
    })
}

#[test]
fn a_limit_at_a_growing_accumulator_names_the_linear_ways() {
    let linear = "build the list in linear time with a comprehension, `map` or a `for` statement, or raise the step limit";
    let usual = "make the computation smaller, or raise the step limit";
    for (body, help) in [
        (
            "fold(l, [], fn(acc: List<Int>, n: Int) = acc ++ [n])",
            linear,
        ),
        (
            "fold(l, [], fn(acc: List<Int>, n: Int) = (if n > 9 { acc ++ l } else { let m = n in acc }))",
            linear,
        ),
        (
            "fold(l, [], fn(acc: List<Int>, n: Int) = match n { 0 => acc, m => let k = m in (acc ++ l) })",
            linear,
        ),
        // The list is no accumulator, or the result is used by more code.
        ("fold(l, [], fn(acc: List<Int>, n: Int) = l ++ acc)", usual),
        (
            "fold(l, l, fn(acc: List<Int>, n: Int) = filter(acc ++ l, fn(m: Int) = m < 50))",
            usual,
        ),
        (
            "fold(l, [], fn(acc: List<Int>, n: Int) = let acc = l in acc ++ l)",
            usual,
        ),
        (
            "fold(l, [], fn(acc: List<Int>, n: Int) = fold(l, l, fn(b: List<Int>, m: Int) = acc ++ l))",
            usual,
        ),
    ] {
        // The limit strikes at the operator, at an operand or in the loop.
        let mut seen = false;
        for steps in 1_400..1_520 {
            let [walked, ran] = help_of(body, steps);
            assert_eq!(walked, ran, "{body} under {steps}");
            seen |= walked.as_deref() == Some(linear);
        }
        assert_eq!(seen, help == linear, "{body}");
    }
}

/// What the programs with parts share.
const PARTS: &str = "\
struct Item { name: Str = \"\", at: Int = 0 }
struct Root { a: Int = 1, xs: List<Int> = [], ys: List<Int> = [], items: Map<Str, Item> = {} block item }
fn still(n: Int) -> Fn(Int) -> Int = fn(x: Int) = 5
fn moved(n: Int) -> Fn(Int) -> Int = fn(x: Int) = x + n
fn p(f: Fn(Int) -> Int) -> Part<Root> = part { xs = [f(1)] }
fn listed(l: List<Int>) -> Part<Root> = part { xs = l }
fn both(n: Int) -> Option<Int> = if n > 0 { n } else { none }
";

#[test]
fn a_part_is_the_same_when_everything_around_it_is_equal() {
    let cases: [(&str, &[i64]); 5] = [
        // The first form captures a parameter that it does not read.
        ("include p(still(1))\ninclude p(still(2))", &[5, 5]),
        ("include p(still(1))\ninclude p(still(1))", &[5]),
        ("include p(moved(1))\ninclude p(moved(2))", &[2, 3]),
        ("include p(moved(1))\ninclude p(moved(1))", &[2]),
        ("include p(still(1))\ninclude p(moved(1))", &[5, 2]),
    ];
    for (body, xs) in cases {
        let text = format!("{PARTS}{body}\n");
        evaluates(&text);
        let (phases, _) = forcing(true, || record(&text, DETAIL).expect("the program checks"));
        let shown = lines(&phases);
        let found = |index: usize| {
            let line = format!("xs.{index} = ");
            shown.iter().find_map(|l| l.split_once(&line).map(|l| l.1))
        };
        for (index, x) in xs.iter().enumerate() {
            let x = format!("Int({x}) ");
            assert!(found(index).is_some_and(|l| l.starts_with(&x)), "{text}");
        }
        assert_eq!(found(xs.len()), None, "{text}");
    }
}

#[test]
fn parts_are_compared_at_the_same_cost() {
    for (functions, body) in [
        (
            "fn q(n: Int) -> Part<Root> = let k = n / 2, l = [k, n] in part { xs = l }",
            "include q(1)\ninclude q(1)\ninclude q(3)\ninclude q(2)",
        ),
        (
            "fn q(n: Int) -> Part<Root> = match n { 1 => part { xs = [1] }, m if m > 2 => part { xs = [m] }, k => part { ys = [k] } }",
            "include q(1)\ninclude q(3)\ninclude q(2)\ninclude q(3)\ninclude q(2)",
        ),
        (
            "fn q(n: Int) -> Part<Root> = part { xs = [n]\n  include p(still(n))\n  include p(moved(n)) }",
            "include q(1)\ninclude q(2)\ninclude q(1)",
        ),
        (
            "fn q(n: Int, m: Int = 1 + 1) -> Part<Root> = let f = fn(x: Int) = x * m in part { ys = [f(n)] }",
            "include q(1)\ninclude q(1, 2)\ninclude q(1, 3)",
        ),
        (
            "fn q(n: Int) -> List<Part<Root>> = [for i in range(0, n) if i != 1 -> part { xs = [i] }]",
            "for x in q(3) ++ q(4) {\n  include x\n}",
        ),
        (
            "fn q(n: Int) -> List<Part<Root>> = map(range(0, n), fn(i: Int) -> Part<Root> = part { xs = [i, n] })",
            "for x in q(2) ++ q(2) ++ q(3) {\n  include x\n}",
        ),
        (
            "fn q(n: Int) -> List<Int> = fold([1, 0, 2], [n], fn(l: List<Int>, i: Int) = l ++ [(fold([i], both(i), fn(o: Option<Int>, j: Int) -> Option<Int> = let k = try both(j), f = moved(k) in f(j))) ?? 9])\nfn r(n: Int) -> Part<Root> = let l = q(n) in part { xs = l }",
            "include r(1)\ninclude r(1)\ninclude r(0)",
        ),
        (
            "fn q(n: Int) -> Part<Root> = part {\n  let k = self.a + n\n  let m = n * 2\n  xs = [k, m, k]\n  for i in [1, 2] {\n    item \"i#{i}#{m}\" {\n      name = \"#{k}\"\n      at = i\n    }\n  }\n}",
            "a = 4\ninclude q(1)\ninclude q(2)\ninclude q(1)",
        ),
        (
            "fn q(n: Int) -> Part<Root> = part { xs = [n] }\nfn r(n: Int) -> Part<Root> = let f = fn(x: Int) = 1 in q(f(n))",
            "include r(1)\ninclude r(2)",
        ),
        (
            "fn q(n: Int) -> Part<Root> = let l = [let k = n in k * 2] in part { xs = l }",
            "include q(1)\ninclude q(1)\ninclude q(2)",
        ),
        (
            "let q: Part<Root> = part {\n  for i in [1, 2] {\n    xs = [i, i * 2]\n  }\n}",
            "include q\ninclude q",
        ),
        (
            "fn q(n: Int) -> Part<Root> = part { xs = [6 / n] }",
            "include q(1)\ninclude q(0)",
        ),
        (
            "let shared = [1, 2, 3]",
            "include listed(shared)\ninclude listed(shared)\ninclude listed([1, 2, 3])\ninclude listed([1, 2, 4])",
        ),
        (
            "fn q(n: Int) -> Part<Root> = if n > 1 { let m = n in part { xs = [m] } } else { part { xs = [n] } }",
            "let k = self.a\ninclude q(2)\ninclude q(1)\ninclude q(2)\nys = [k]",
        ),
    ] {
        evaluates(&format!("{PARTS}{functions}\n{body}\n"));
    }
}

#[test]
fn names_of_alternatives_and_of_map_keys_are_bound() {
    let types = "\
type Shape = dot | line(n: Int, w: Float) | box(n: Int, w: Float, up: Option<Int>)
fn shape(a: Int) -> Shape = if a == 0 { dot } else if a < 3 { line(a, 0.5) } else { box(a, 1.5, a) }
let fixed = \"k\"
";
    for body in [
        "match shape(a) { line(n = n, w = w) | box(n = n, w = w, ..) if w > 1.0 || n > 1 => n * 10 / (n - 2), _ => 7 }",
        "match shape(a) { box(up = k, ..) | line(n = k, ..) => k, _ => 7 }",
        "match shape(a) { line(n = 1 | 2, ..) | dot => 1, line(n = n, ..) | box(n = n, ..) => (fn(x: Int) = x + n)(1) }",
        "len({for k, v in m -> \"#{k}!\" = a / (v - 1)})",
        "len({for i in [a] -> fixed = i}) + len({for i in [a, 2] -> fixed = i})",
    ] {
        compiles(
            &format!("{types}fn f(a: Int, m: Map<Str, Int>) -> Int = {body}"),
            &[
                "[0, {}]",
                "[1, {\"b\": 1}]",
                "[2, {\"a\": 4, \"b\": 1, \"ccc\": 2}]",
                "[5, {\"dd\": 0}]",
            ],
        );
    }
    for body in [
        "struct Root { home: Path = ./home, two: List<Path> = [] }\ntwo = [./a/b, self.home, ./a/b]\n",
        "type Side = left | right\nstruct Root { a: Str = \"x\", m: Map<Side, Int> = {}, n: Map<Str, Int> = {} }\nlet k = \"#{self.a}y\"\nm = {for i in [3] -> left = i}\nn = {for i in [4] -> k = i}\n",
    ] {
        evaluates(body);
    }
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
        2 => (inner(), inner()).prop_map(|(a, b)| format!("g({a}, {b})")),
        1 => (inner(), inner()).prop_map(|(x, y)| {
            format!("fold(range(0, ({x}) % 5), {y}, fn(a: Int, b: Int) = {y})")
        }),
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
        let g = "fn g(a: Int, b: Int where ..40) -> Int where -90.. = if a > b { a - b } else { b / a }\n";
        runs(&format!("{g}fn f(a: Int, b: Int, c: Bool) -> Int = {number}"), &args);
        runs(&format!("{g}fn f(a: Int, b: Int, c: Bool) -> Bool = {truth}"), &args);
    }
}
