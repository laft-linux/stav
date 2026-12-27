use super::{TypeId, Types};
use crate::check::contents::Contents;
use crate::eval::Eval;
use crate::{Host, ImportRoot, Limits, MemoryLoader, Profile, RootSpec, check};

#[test]
fn repeated_fields_share_the_byte_classification_of_their_payload() {
    let fields = (0..1024)
        .map(|i| format!("f{i}: T"))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "struct Record<T> {{ {fields} }}
         type Payload<T> = Result<Record<T>, Str>
         struct Root {{ text: Payload<Str>, data: Payload<Data>, raw: Payload<Bytes> }}"
    );
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let checked = check(&host, &root).unwrap();
    let record = checked
        .types
        .structs
        .iter()
        .find(|d| &*d.name == "Root")
        .unwrap();
    let limits = Limits {
        steps: 0,
        value_bytes: 0,
        ..Limits::default()
    };
    let eval = Eval::new(&checked, (&limits).into(), None);
    for _ in 0..1024 {
        for (field, (explicit, including_data)) in
            record
                .fields
                .iter()
                .zip([(false, false), (false, true), (true, true)])
        {
            assert_eq!(eval.may_hold_bytes(field.ty, false), explicit);
            assert_eq!(eval.may_hold_bytes(field.ty, true), including_data);
        }
    }
}

#[test]
fn recursive_payloads_reach_bytes_from_both_sides_of_a_cycle() {
    let source = "struct Branch { next: List<Link> where nonEmpty, metadata: Data }
                  type Link = | more(branch: Branch) | end(raw: Bytes)
                  struct Root { branch: Branch, link: Link }";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let mut root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    root.profile = Profile::Script;
    let checked = check(&host, &root).unwrap();
    let record = checked
        .types
        .structs
        .iter()
        .find(|d| &*d.name == "Root")
        .unwrap();
    for field in &record.fields {
        assert!(checked.contents.may_hold_bytes(field.ty, false));
    }
}

#[test]
fn deeply_chained_inference_variables_use_their_final_binding() {
    let mut types = Types::new();
    let mut binding = types.list(TypeId::BYTES);
    let mut inferred = Vec::new();
    for _ in 0..32_768 {
        let ty = types.fresh_var();
        *types.vars.last_mut().unwrap() = Some(binding);
        inferred.push(ty);
        binding = ty;
    }
    let unbound = types.fresh_var();
    let bytes = Contents::new(&types);
    assert!(!bytes.may_hold_bytes(unbound, true));
    for ty in inferred {
        assert!(bytes.may_hold_bytes(ty, false));
    }
}

/// Checks a library of the given declarations and returns the codes of its
/// errors with the units of work counted.
fn checked(source: String) -> (Vec<(&'static str, usize)>, u64) {
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    checked_as(&root, source)
}

/// Checks a program like [`checked`] does, under the given root.
fn checked_as(root: &RootSpec, source: String) -> (Vec<(&'static str, usize)>, u64) {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    crate::work::measured(|| match check(&host, root) {
        Ok(_) => Vec::new(),
        Err(errors) => errors
            .iter()
            .map(|e| (e.diagnostic.code, e.diagnostic.span.start))
            .collect(),
    })
}

/// Returns `count` structs that each hold the one declared before.
fn chain(count: usize, first: &str) -> Vec<String> {
    let mut lines = vec![first.to_owned()];
    lines.extend((1..count).map(|i| format!("struct S{i} {{ a: Option<S{}> }}\n", i - 1)));
    lines
}

#[test]
fn the_check_of_a_chain_of_structs_grows_with_its_length() {
    for first in [
        "struct S0 { x: Int }\n",
        "struct S0 { x: Fn(Int) -> Int }\n",
    ] {
        let (_, short) = checked(chain(100, first).concat());
        let (_, long) = checked(chain(400, first).concat());
        assert!(long <= 5 * short, "{short} then {long} for {first}");
    }
}

#[test]
fn the_search_for_the_maps_of_references_grows_with_the_structs() {
    let source = |count: usize| {
        let mut source = "struct S0 { x: Int = 1 }\n".to_owned();
        for i in 1..=count {
            source.push_str(&format!(
                "struct T{i} {{ x: Int }}
                 struct S{i} {{
                   a: Option<S{}>, m: Map<Str, T{i}> = {{}} block t{i}, r: Option<Ref<T{i}>>
                 }}\n",
                i - 1
            ));
        }
        source + &format!("struct Root {{ top: S{count} = {{}} }}\n")
    };
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let (errors, short) = checked_as(&root, source(100));
    assert_eq!(errors, []);
    let (_, long) = checked_as(&root, source(400));
    assert!(long <= 5 * short, "{short} then {long}");
}

#[test]
fn the_search_for_types_without_a_value_grows_with_their_fields() {
    let structs = |count: usize| {
        let chain: String = (0..count)
            .map(|i| format!("struct S{i} {{ a: S{} }}\n", i + 1))
            .collect();
        chain + &format!("struct S{count} {{ a: Int }}\n")
    };
    let sums = |count: usize| {
        let chain: String = (0..count)
            .map(|i| format!("type S{i} = | a(x: S{0}, y: S{0}) | b(x: S{0})\n", i + 1))
            .collect();
        chain + &format!("type S{count} = | a\n")
    };
    for source in [&structs as &dyn Fn(usize) -> String, &sums] {
        let (errors, short) = checked(source(100));
        assert_eq!(errors, []);
        let (_, long) = checked(source(400));
        assert!(long <= 5 * short, "{short} then {long}");
    }
}

#[test]
fn a_function_deep_inside_a_declared_type_is_reported_where_it_is_held() {
    let code = "struct S0 { x: Fn(Int) -> Int }\n";
    let (errors, _) = checked(chain(4, code).concat());
    assert_eq!(errors.len(), 4);
    assert!(errors.iter().all(|(code, _)| *code == "E0412"));

    let mut lines = chain(4, code);
    lines.reverse();
    lines.push("struct Last { a: List<S3>, b: S1 }\n".to_owned());
    let source = lines.concat();
    let (errors, _) = checked(source.clone());
    let at: Vec<&str> = errors.iter().map(|(_, at)| &source[*at..][..4]).collect();
    assert_eq!(at, ["Fn(I", "List", "S1 }"]);
}

#[test]
fn the_lookup_of_every_field_and_variant_grows_with_their_number() {
    let fields = |count: usize| {
        let declared: String = (0..count).map(|i| format!("f{i}: Int\n")).collect();
        let given: String = (0..count).map(|i| format!("f{i} = {i}\n")).collect();
        format!("struct S {{\n{declared}}}\nlet s = S {{\n{given}}}\n")
    };
    let variants = |count: usize| {
        let declared: String = (0..count).map(|i| format!(" | v{i}")).collect();
        let used: Vec<String> = (0..count).map(|i| format!("E.v{i}")).collect();
        format!("type E ={declared}\nlet all = [{}]\n", used.join(", "))
    };
    for source in [&fields as &dyn Fn(usize) -> String, &variants] {
        let (errors, short) = checked(source(400));
        assert_eq!(errors, []);
        let (errors, long) = checked(source(1600));
        assert_eq!(errors, []);
        assert!(long <= 5 * short, "{short} then {long}");
    }
}

#[test]
fn the_check_of_a_body_grows_with_its_statements() {
    let part = |count: usize, field: &str, statement: &str| {
        let lines = |line: &str| -> String {
            (0..count)
                .map(|i| line.replace("{i}", &i.to_string()))
                .collect()
        };
        let (fields, statements) = (lines(field), lines(statement));
        format!(
            "struct A {{ x: Int }}\nstruct S {{\n{fields}}}\nlet p: Part<S> = part {{\n{statements}}}\n"
        )
    };
    for (field, statement) in [
        ("f{i}: Int\n", "f{i} = 1\n"),
        ("f{i}: A\n", "f{i} { x = 1 }\n"),
        ("f{i}: Map<Str, A> block b{i}\n", "b{i} \"k\" { x = 1 }\n"),
    ] {
        let (errors, short) = checked(part(400, field, statement));
        assert_eq!(errors, []);
        let (errors, long) = checked(part(1600, field, statement));
        assert_eq!(errors, []);
        assert!(long <= 5 * short, "{short} then {long} for {statement}");
    }
}

#[test]
fn a_long_declaration_reports_repeated_and_unknown_fields() {
    let mut declared: String = (0..40).map(|i| format!("f{i}: Int\n")).collect();
    declared.push_str("f7: Str\n");
    let given: String = (0..40).map(|i| format!("f{i} = {i}\n")).collect();
    let source =
        format!("struct S {{\n{declared}}}\nlet s = S {{\n{given}a = 1\nf70 = 1\nz = 1\n}}\n");
    let at = |text| source.find(text).unwrap();
    let expected = [
        ("E0306", at("f7: Str")),
        ("E0302", at("a = 1")),
        ("E0302", at("f70 = 1")),
        ("E0302", at("z = 1")),
    ];
    assert_eq!(checked(source.clone()).0, expected);
}

/// Returns a library with the types `T0` to `T{levels}` and `U0` to
/// `U{levels}`, each with two parts that are the type below. In `rest`,
/// `{T}` and `{U}` stand for the last of each.
fn doubled(levels: usize, rest: &str) -> String {
    let mut source =
        "struct Two<A, B> { a: A, b: B }\ntype T0 = Int\ntype U0 = Int where 1..=9\ntype F0 = Fn(Int) -> Int\ntype G0<X> = Two<X, X>\nlet v0 = 1\nfn two<A, B>(a: A, b: B) -> Two<A, B> = Two { a = a, b = b }\n"
            .to_owned();
    for i in 1..=levels {
        let below = i - 1;
        source.push_str(&format!(
            "type T{i} = Two<T{below}, T{below}>\ntype U{i} = Two<U{below}, U{below}>\ntype F{i} = Fn(F{below}, F{below}) -> F{below}\n"
        ));
        source.push_str(
            &rest
                .replace("{i}", &i.to_string())
                .replace("{below}", &below.to_string()),
        );
    }
    source
}

#[test]
fn a_part_that_a_type_repeats_is_checked_once() {
    for rest in [
        "fn id{i}<A>(x: A, y: A) -> A = x\nfn f{i}(x: T{i}) -> T{i} = id{i}(x, x)\n",
        "fn one{i}<A>(x: Two<A, A>) -> A = x.a\nfn f{i}(x: T{i}) -> T{below} = one{i}(x)\n",
        "fn f{i}(x: T{i}, y: U{i}) -> T{i} = if true { x } else { y }\n",
        "fn eq{i}<A>(x: A, y: A) -> Bool = true\nfn f{i}(x: T{i}, y: U{i}) -> Bool = eq{i}(x, y)\n",
        "type G{i}<X> = G{below}<Two<X, X>>\n",
        "let v{i} = two(v{below}, v{below})\n",
        "fn g{i}(x: F{i}) -> Int = 1\nfn f{i}(x: F{i}) -> Int = g{i}(x)\n",
    ] {
        let (errors, short) = checked(doubled(3, rest));
        assert_eq!(errors, [], "{rest}");
        let (_, long) = checked(doubled(12, rest));
        assert!(long <= 30 * short.max(10), "{short} then {long} for {rest}");
    }
}

#[test]
fn a_type_with_a_long_name_costs_no_more_than_its_levels() {
    let (errors, _) = checked(doubled(
        200,
        "fn f{i}(x: T{i}) -> Int = 1\nlet v{i} = two(v{below}, v{below})\n",
    ));
    assert_eq!(errors, []);
}

#[test]
fn the_name_of_an_instantiation_spells_out_its_arguments() {
    let source = "struct Two<A, B> { a: A, b: B }
         type Deep = Two<Map<Str, List<Int where 1..=9>>, Two<Option<Bool>, Set<Str>>>
         struct Root { value: Deep }";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let checked = check(&host, &root).unwrap();
    let names: Vec<&str> = checked.types.structs.iter().map(|s| &*s.name).collect();
    assert!(names.contains(&"Two<Map<Str, List<Int where ...>>, Two<Option<Bool>, Set<Str>>>"));
}

#[test]
fn calls_with_a_type_that_holds_many_others_share_the_walk_over_it() {
    let source = |count: usize| {
        let last = format!("S{}", count - 1);
        let mut source = chain(count, "struct S0 { x: Int = 1 }\n").concat();
        source.push_str(&format!(
            "fn id<A>(x: A) -> A = x\nfn g(x: {last}) -> {last} = x\nfn h(x: {last}) -> List<{last}> = ["
        ));
        source.push_str(&"id(g(x)), ".repeat(count));
        source.push_str("]\n");
        source
    };
    let (errors, short) = checked(source(100));
    assert_eq!(errors, []);
    let (_, long) = checked(source(400));
    assert!(long <= 5 * short, "{short} then {long}");
}

/// Returns the message of the one error of `source`.
fn message(source: &str) -> String {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let errors = check(&host, &root).unwrap_err();
    let mut messages = errors.iter().map(|e| e.diagnostic.message.clone());
    let message = messages.next().unwrap();
    assert_eq!(messages.next(), None);
    message
}

/// Returns an alias `A` of a type whose name doubles at each level.
fn doubling(levels: usize, of: &str) -> String {
    let mut source = "struct Two<A, B> { a: Option<A>, b: Option<B> }\ntype A0 = Int\n".to_owned();
    for i in 1..=levels {
        let below = format!("A{}", i - 1);
        source.push_str(&format!("type A{i} = {}\n", of.replace('_', &below)));
    }
    source + &format!("type A = A{levels}\n")
}

#[test]
fn a_message_shows_a_long_type_up_to_the_end_of_a_part() {
    let one = "Two<Int, Int>";
    let two = format!("Two<{one}, {one}>");
    assert_eq!(
        message(&format!("{}let x: A = 1\n", doubling(2, "Two<_, _>"))),
        format!("expected `{two}`, found `Int`")
    );
    let shown = message(&format!("{}let x: A = 1\n", doubling(40, "Two<_, _>")));
    let long = "Two<".repeat(30);
    assert_eq!(shown, format!("expected `{long}...`, found `Int`"));
}

#[test]
fn a_message_shows_a_long_type_wherever_it_names_one() {
    for (of, rest) in [
        ("Two<_, _>", "fn f(x: A) -> Int = x.missing\n"),
        ("Two<_, _>", "fn f(x: A) -> A = x with { missing = 1 }\n"),
        ("Two<_, _>", "let x: A = { missing = 1 }\n"),
        ("Two<_, _>", "fn f(x: A) -> Bool = x < x\n"),
        ("Two<_, _>", "fn f(x: A, y: Fn(A, A) -> A) -> Int = y\n"),
        ("Map<Str, _>", "let x: A = 1\n"),
    ] {
        let shown = message(&format!("{}{rest}", doubling(40, of)));
        assert!(shown.contains("...`") && shown.len() < 300, "{rest}{shown}");
    }
}

#[test]
fn a_function_type_is_named_only_up_to_the_length_that_a_message_shows() {
    let source = doubling(24, "Two<Str, Fn(_) -> _>");
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let errors = check(&host, &root).unwrap_err();
    assert_eq!(errors.iter().count(), 24);
    assert!(errors.iter().all(|e| e.diagnostic.message.len() < 200));
}

#[test]
fn removing_the_refinements_of_a_type_that_occurs_often_visits_it_once() {
    let work = |depth: usize, uses: usize| {
        let types: String = (1..=depth)
            .map(|i| format!("type T{i} = Two<T{}, T{}>\n", i - 1, i - 1))
            .collect();
        let source = format!(
            "type T0 = Int where 1..\nstruct Two<A, B> {{ a: A, b: B }}\n\
             fn id<T>(x: T) -> T = x\n{types}\
             fn f(p: T{depth}) -> Int = let x = [{}] in 1\n",
            vec!["id(p)"; uses].join(", ")
        );
        let (errors, work) = checked(source.clone());
        assert_eq!(errors, [], "{source}");
        work
    };
    for (short, long) in [(work(10, 20), work(40, 20)), (work(10, 20), work(10, 80))] {
        assert!(long <= 5 * short, "{short} then {long}");
    }
}
