//! Generic functions, structs, sums and aliases.

use stav::{Host, HostBuilder, ImportRoot, Limits, MemoryLoader, Profile, RootSpec, Value, check};

fn evaluate(source: &str) -> Value {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &root)
        .and_then(|checked| checked.eval(&Limits::default()))
        .map(|evaluated| evaluated.value().clone())
        .unwrap_or_else(|diagnostics| panic!("the program fails:\n{diagnostics}"))
}

fn evaluate_with(source: &str, profile: Profile) -> Result<Value, stav::Diagnostics> {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    root.profile = profile;
    check(&host, &root)
        .and_then(|checked| checked.eval(&Limits::default()))
        .map(|evaluated| evaluated.value().clone())
}

fn errors(source: &str) -> stav::Diagnostics {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &root).expect_err("the program does not check")
}

const BOX: &str = "struct Box<T> { v: T }\n";

#[test]
fn a_generic_function_infers_its_type_parameter() {
    let source = "fn first<T>(xs: List<T>) -> Option<T> =\n  if xs == [] { none } else { xs[0] }\n\n\
                  struct Root {\n  a: Option<Int> = first([1, 2])\n  b: Option<Str> = first([\"x\"])\n}\n";
    let root = evaluate(source);
    assert_eq!(root.get("a"), Some(&Value::Int(1)));
    assert_eq!(root.get("b"), Some(&Value::Str("x".to_owned())));
}

#[test]
fn a_generic_struct_instantiates_its_fields() {
    let source = format!("{BOX}\nstruct Root {{ a: Box<Int> = Box {{ v = 1 }} }}\n");
    let root = evaluate(&source);
    let Some(Value::Struct { fields, .. }) = root.get("a") else {
        panic!("`a` is a struct");
    };
    assert_eq!(
        fields.iter().find(|(k, _)| k == "v").map(|(_, v)| v),
        Some(&Value::Int(1))
    );
}

#[test]
fn a_generic_body_reads_a_generic_field() {
    let source = format!(
        "{BOX}\nfn unbox<T>(b: Box<T>) -> T = b.v\n\nstruct Root {{ a: Int = unbox(Box {{ v = 1 }}) }}\n"
    );
    let root = evaluate(&source);
    assert_eq!(root.get("a"), Some(&Value::Int(1)));
}

#[test]
fn a_generic_struct_with_two_parameters_swaps_them() {
    let source = "struct Pair<A, B> { first: A, second: B }\n\n\
                  fn swap<A, B>(p: Pair<A, B>) -> Pair<B, A> =\n  Pair { first = p.second, second = p.first }\n\n\
                  struct Root { a: Pair<Str, Int> = swap(Pair { first = 1, second = \"x\" }) }\n";
    let root = evaluate(source);
    let Some(Value::Struct { fields, .. }) = root.get("a") else {
        panic!("`a` is a struct");
    };
    assert_eq!(
        fields.iter().find(|(k, _)| k == "first").map(|(_, v)| v),
        Some(&Value::Str("x".to_owned()))
    );
    assert_eq!(
        fields.iter().find(|(k, _)| k == "second").map(|(_, v)| v),
        Some(&Value::Int(1))
    );
}

#[test]
fn a_generic_alias_substitutes_its_argument() {
    let source = "type Pairs<T> = List<Map<Str, T>>\n\n\
                  struct Root { a: Pairs<Int> = [{ x = 1 }] }\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("a"),
        Some(&Value::List(vec![Value::Map(vec![(
            "x".to_owned(),
            Value::Int(1)
        )])]))
    );
}

#[test]
fn a_generic_sum_instantiates_its_payload() {
    let source = "type Res<T, E> = | ok2(v: T) | err2(e: E)\n\n\
                  fn value<T, E>(r: Res<T, E>) -> Option<T> =\n  match r { ok2(v) => v, err2(e) => none }\n\n\
                  struct Root { a: Option<Int> = value(ok2(1)), b: Option<Int> = value(err2(\"x\")) }\n";
    let root = evaluate(source);
    assert_eq!(root.get("a"), Some(&Value::Int(1)));
    assert_eq!(root.get("b"), Some(&Value::None));
}

#[test]
fn a_function_type_argument_is_e0412() {
    let source = format!("{BOX}\nstruct Root {{ b: Box<Fn(Int) -> Int> }}\n");
    let errors = errors(&source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0412", "{errors}");
}

#[test]
fn a_nested_function_type_argument_is_e0412() {
    let source = format!("{BOX}\nstruct Root {{ b: Box<List<Fn(Int) -> Int>> }}\n");
    let errors = errors(&source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0412", "{errors}");
}

#[test]
fn a_function_type_inferred_for_a_type_parameter_is_e0412() {
    let source = "fn id<T>(x: T) -> T = x\n\n\
                  struct Root { a: Fn(Int) -> Int = id(fn(x: Int) = x) }\n";
    let errors = errors(source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0412", "{errors}");
}

#[test]
fn a_capability_type_argument_is_e0412() {
    struct Dir;
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"app/fs\" as fs\n\nstruct Box<T> { v: T }\n\nstruct Root { b: Box<fs.Dir> }\n",
    );
    let mut builder = HostBuilder::new(loader);
    builder.module("app/fs").opaque::<Dir>("Dir");
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let errors = check(&host, &root).expect_err("a capability is not a data type");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0412", "{errors}");
}

#[test]
fn a_struct_through_its_own_instantiation_is_e0410() {
    let source = format!("{BOX}\nstruct N {{ b: Box<N> }}\n\nstruct Root {{ a: Int = 0 }}\n");
    let errors = errors(&source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0410", "{errors}");
}

#[test]
fn a_generic_sum_with_another_argument_is_e0410() {
    let source = "type N<T> = | a(x: T) | b(n: N<List<T>>)\n\nstruct Root { a: N<Int> = a(1) }\n";
    let errors = errors(source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0410", "{errors}");
}

#[test]
fn an_abstract_value_has_no_fields() {
    let errors = errors("fn bad<T>(x: T) -> Int = x.f\n\nstruct Root { a: Int = bad(1) }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0401", "{errors}");
}

#[test]
fn an_abstract_value_is_no_set_element() {
    let errors = errors("fn bad<T>(x: T) -> Set<T> = [x]\n\nstruct Root { a: Int = 0 }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0411", "{errors}");
}

#[test]
fn a_generic_function_is_not_a_value() {
    let errors = errors("fn id<T>(x: T) -> T = x\n\nstruct Root { a: Int = 0 }\n\nlet f = id\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0444", "{errors}");
}

#[test]
fn a_generic_function_is_not_a_name() {
    let errors = errors(
        "fn id<T>(x: T) -> T = x\n\nlet f: FnName<Fn(Int) -> Int> = id\n\nstruct Root { a: Int = 0 }\n",
    );
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0445", "{errors}");
}

#[test]
fn an_uninferrable_type_parameter_is_e0430() {
    let errors =
        errors("fn make<T>() -> List<T> = []\n\nlet xs = make()\n\nstruct Root { a: Int = 0 }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0430", "{errors}");
}

#[test]
fn the_expected_type_fixes_the_type_parameter() {
    let source = "fn make<T>() -> List<T> = []\n\nlet xs: List<Int> = make()\n\nstruct Root { a: List<Int> = xs }\n";
    let root = evaluate(source);
    assert_eq!(root.get("a"), Some(&Value::List(Vec::new())));
}

#[test]
fn a_generic_function_calls_another() {
    let source = "fn first<T>(xs: List<T>) -> Option<T> =\n  if xs == [] { none } else { xs[0] }\n\n\
                  fn head<T>(xs: List<T>) -> Option<T> = first(xs)\n\n\
                  struct Root { a: Option<Int> = head([3]) }\n";
    let root = evaluate(source);
    assert_eq!(root.get("a"), Some(&Value::Int(3)));
}

#[test]
fn a_generic_recursion_is_allowed_under_script() {
    let source = "fn count<T>(x: T, n: Int) -> Int =\n  if n == 0 { 0 } else { count(x, n - 1) }\n\n\
                  struct Root { a: Int = count(1, 3) }\n";
    assert_eq!(
        evaluate_with(source, Profile::Script).expect("`script` allows the recursion"),
        Value::Struct {
            name: "Root".to_owned(),
            fields: vec![("a".to_owned(), Value::Int(0))],
        }
    );
}

#[test]
fn a_self_referential_generic_type_with_a_value_checks() {
    let source = "struct Chain<T> { next: Option<Chain<T>> }\n\n\
                  struct Root { a: Chain<Int> }\n\na = Chain {}\n";
    let root = evaluate_with(source, Profile::Script).expect("`none` gives the chain a value");
    assert_eq!(
        root.get("a"),
        Some(&Value::Struct {
            name: "Chain<Int>".to_owned(),
            fields: vec![("next".to_owned(), Value::None)],
        })
    );
}

#[test]
fn duplicate_type_parameters_are_e0306() {
    let errors = errors("struct S<T, T> { x: T }\n\nstruct Root { a: Int = 0 }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0306", "{errors}");
}

#[test]
fn a_reserved_type_parameter_is_e0301() {
    let errors = errors("fn f<Int>(x: Int) -> Int = x\n\nstruct Root { a: Int = 0 }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0301", "{errors}");
}

#[test]
fn the_call_api_refuses_a_generic_function() {
    let host =
        Host::new(MemoryLoader::new().with_file("app/lib.stav", "fn id<T>(x: T) -> T = x\n"));
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let error = program
        .function::<(i64,), i64>("id")
        .expect_err("a handle cannot fix the type parameter");
    assert!(
        matches!(error, stav::LookupError::Generic { .. }),
        "{error:?}"
    );
    let error = program
        .function_dyn("id", &stav::Signature::new())
        .expect_err("a dynamic handle cannot fix the type parameter");
    assert!(
        matches!(error, stav::LookupError::Generic { .. }),
        "{error:?}"
    );
}

#[test]
fn values_of_one_generic_declaration_are_equal() {
    let source = "struct Pair<A, B> { first: A, second: B }\n\n\
                  fn swap<A, B>(p: Pair<A, B>) -> Pair<B, A> =\n  Pair { first = p.second, second = p.first }\n\n\
                  struct Root { same: Bool = swap(Pair { first = 1, second = \"x\" }) == Pair { first = \"x\", second = 1 } }\n";
    let root = evaluate(source);
    assert_eq!(root.get("same"), Some(&Value::Bool(true)));
}

#[test]
fn variants_of_one_generic_declaration_are_equal() {
    let source = "type Res<T, E> = | ok2(v: T) | err2(e: E)\n\n\
                  fn wrap<T, E>(r: Res<T, E>) -> Res<T, E> = r\n\n\
                  let a: Res<Int, Str> = wrap(ok2(1))\n\n\
                  struct Root { same: Bool = a == ok2(1) }\n";
    let root = evaluate(source);
    assert_eq!(root.get("same"), Some(&Value::Bool(true)));
}

#[test]
fn mutually_recursive_generic_declarations_are_e0410() {
    let source =
        "struct A<T> { b: B<T> }\n\nstruct B<U> { a: A<List<U>> }\n\nstruct Root { a: Int = 0 }\n";
    let errors = errors(source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0410", "{errors}");
}

#[test]
fn two_parameters_of_one_generic_struct_check() {
    let source = format!(
        "{BOX}\nfn g<T>(x: Box<T>, y: Box<T>) -> Int = 0\n\n\
         let a: Box<Int> = Box {{ v = 1 }}\n\nstruct Root {{ n: Int = g(a, a) }}\n"
    );
    let root = evaluate(&source);
    assert_eq!(root.get("n"), Some(&Value::Int(0)));
}

#[test]
fn a_function_around_an_instantiation_is_still_e0412() {
    let source = format!("{BOX}\nstruct Root {{ f: Fn(Box<Int>) -> Int }}\n");
    let errors = errors(&source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0412", "{errors}");
}

#[test]
fn a_payload_around_an_instantiation_is_still_e0412() {
    let source =
        format!("{BOX}\ntype S2 = | s(f: Fn(Box<Int>) -> Int)\n\nstruct Root {{ a: Int = 0 }}\n");
    let errors = errors(&source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0412", "{errors}");
}

#[test]
fn a_qualified_variant_takes_the_expected_instantiation() {
    let source = "type R<T> = | ok2 | err2(v: T)\n\n\
                  struct Root { a: R<Int> = R.ok2, b: R<Int> = R.err2(1) }\n";
    let root = evaluate(source);
    assert_eq!(
        root.get("a"),
        Some(&Value::Variant {
            ty: "R<Int>".to_owned(),
            name: "ok2".to_owned(),
            fields: None,
        })
    );
    assert_eq!(
        root.get("b"),
        Some(&Value::Variant {
            ty: "R<Int>".to_owned(),
            name: "err2".to_owned(),
            fields: Some(vec![("v".to_owned(), Value::Int(1))]),
        })
    );
}

#[test]
fn an_imported_generic_function_is_called() {
    let loader = MemoryLoader::new()
        .with_file(
            "app/main.stav",
            "import \"./lib.stav\" as lib\n\nstruct Root { a: Int = lib.id(1) }\n",
        )
        .with_file("app/lib.stav", "fn id<T>(x: T) -> T = x\n");
    let host = Host::new(loader);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let value = check(&host, &root)
        .and_then(|checked| checked.eval(&Limits::default()))
        .map(|evaluated| evaluated.value().clone())
        .expect("the imported generic function checks");
    assert_eq!(value.get("a"), Some(&Value::Int(1)));
}

#[test]
fn a_generic_value_has_its_concrete_name() {
    let source = format!(
        "{BOX}\nfn mk<T>(x: T) -> Box<T> = Box {{ v = x }}\n\nstruct Root {{ d: Data = mk(1) }}\n"
    );
    let root = evaluate(&source);
    assert_eq!(
        root.get("d"),
        Some(&Value::Struct {
            name: "Box<Int>".to_owned(),
            fields: vec![("v".to_owned(), Value::Int(1))],
        })
    );
}

#[test]
fn an_alias_of_a_generic_struct_checks_in_both_orders() {
    let first_order = "struct Box<T> { a: Option<A<T>> }\n\ntype A<U> = Box<U>\n\nstruct Root { b: Bool = true }\n";
    let second_order = "type A<U> = Box<U>\n\nstruct Box<T> { a: Option<A<T>> }\n\nstruct Root { b: Bool = true }\n";
    for source in [first_order, second_order] {
        let mut root = RootSpec::new(
            "Root",
            vec!["app/main.stav".into()],
            vec![ImportRoot::new("app")],
        );
        root.profile = Profile::Script;
        check(
            &Host::new(MemoryLoader::new().with_file("app/main.stav", source)),
            &root,
        )
        .unwrap_or_else(|errors| panic!("{source}\n{errors}"));
    }
}

#[test]
fn a_type_mismatch_names_the_bound_type() {
    let errors =
        errors("fn pair<T>(a: T, b: T) -> T = a\n\nstruct Root { a: Int = pair(1, \"x\") }\n");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0401", "{errors}");
    assert!(
        first.diagnostic.message.contains("Int"),
        "{}",
        first.diagnostic.message
    );
    assert!(
        !first.diagnostic.message.contains('?'),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn the_expected_type_fixes_a_parameter_before_the_argument() {
    let source = "fn id<T>(x: T) -> T = x\n\n\
                  struct Box<T> { v: T }\n\n\
                  let b: Box<Int> = id(Box { v = 1 })\n\n\
                  let xs: List<Int> = id([])\n\n\
                  struct Root { b: Box<Int> = b, xs: List<Int> = xs }\n";
    let root = evaluate_with(source, Profile::Config).expect("the expected type fixes both");
    let Some(Value::Struct { fields, .. }) = root.get("b") else {
        panic!("`b` is a struct");
    };
    assert_eq!(
        fields.iter().find(|(k, _)| k == "v").map(|(_, v)| v),
        Some(&Value::Int(1))
    );
}

#[test]
fn a_list_argument_fixes_its_type_parameter() {
    let source = "fn asdata<T>(x: T) -> Data = x\n\nlet values = asdata([1, 2])\n\nstruct Root { d: Data = values }\n";
    let root = evaluate_with(source, Profile::Config).expect("the list fixes `T`");
    assert_eq!(
        root.get("d"),
        Some(&Value::List(vec![Value::Int(1), Value::Int(2)]))
    );
}

#[test]
fn a_generic_call_with_a_default_cycle_is_e0610() {
    let source = "struct S { x: Int = g(none) }\n\n\
                  fn g(o: Option<S>) -> Int = h(o)\n\n\
                  fn h<T>(x: T) -> Int = 0\n\nstruct Root { a: Int = 0 }\n";
    let errors = errors(source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0610", "{errors}");
}

#[test]
fn an_alias_literal_takes_the_expected_instantiation() {
    let source =
        format!("{BOX}\ntype B<T> = Box<T>\n\nstruct Root {{ a: B<Int> = B {{ v = 1 }} }}\n");
    let root = evaluate(&source);
    let Some(Value::Struct { fields, .. }) = root.get("a") else {
        panic!("`a` is a struct");
    };
    assert_eq!(
        fields.iter().find(|(k, _)| k == "v").map(|(_, v)| v),
        Some(&Value::Int(1))
    );
}

#[test]
fn an_unfilled_generic_sum_is_no_map_key() {
    let source = "struct X<T> { m: Map<R<T>, Int> = {} }\n\n\
                  type R<T> = | ok2 | err2(v: T)\n\nstruct Root { x: X<Int> = X {} }\n";
    let errors = errors(source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0411", "{errors}");
}

#[test]
fn a_generic_default_is_checked_once() {
    let source = "struct S<T> { v: T = 10 }\n\n\
                  struct Root { a: S<Str> = S {}, b: S<Bool> = S {}, c: S<Float> = S {} }\n";
    let errors = errors(source);
    let count = errors
        .iter()
        .filter(|error| error.diagnostic.code == "E0401")
        .count();
    assert_eq!(count, 1, "{errors}");
}

#[test]
fn a_type_argument_arity_error_does_not_cascade() {
    let errors =
        errors("struct Box<T> { v: T }\n\nstruct Root { a: Box<Int, Str> = Box { v = 1 } }\n");
    assert!(
        errors.iter().all(|error| error.diagnostic.code != "E0430"),
        "{errors}"
    );
}

#[test]
fn a_forward_nullary_sum_is_a_key() {
    let before =
        "struct X { m: Map<R, Int> = {} }\n\ntype R = ok2 | err2\n\nstruct Root { x: X = X {} }\n";
    let after =
        "type R = ok2 | err2\n\nstruct X { m: Map<R, Int> = {} }\n\nstruct Root { x: X = X {} }\n";
    for source in [before, after] {
        check(
            &Host::new(MemoryLoader::new().with_file("app/main.stav", source)),
            &RootSpec::new(
                "Root",
                vec!["app/main.stav".into()],
                vec![ImportRoot::new("app")],
            ),
        )
        .unwrap_or_else(|errors| panic!("{source}\n{errors}"));
    }
}

#[test]
fn a_non_generic_alias_fixes_the_literal_instantiation() {
    let source =
        format!("{BOX}\ntype B = Box<Int>\n\nstruct Root {{ a: Box<Int> = B {{ v = 1 }} }}\n");
    let root = evaluate(&source);
    let Some(Value::Struct { fields, .. }) = root.get("a") else {
        panic!("`a` is a struct");
    };
    assert_eq!(
        fields.iter().find(|(k, _)| k == "v").map(|(_, v)| v),
        Some(&Value::Int(1))
    );
}

#[test]
fn an_alias_literal_with_the_wrong_shape_is_e0430() {
    let source = format!(
        "{BOX}\ntype B<T> = Box<List<T>>\n\nstruct Root {{ a: Box<Int> = B {{ v = [] }} }}\n"
    );
    let errors = errors(&source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0430", "{errors}");
}

#[test]
fn an_alias_literal_of_another_instantiation_is_e0401() {
    let source =
        format!("{BOX}\ntype B = Box<Int>\n\nstruct Root {{ a: Box<Str> = B {{ v = 1 }} }}\n");
    let errors = errors(&source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0401", "{errors}");
}

#[test]
fn a_generic_value_that_escapes_to_data_has_its_name() {
    let source = format!(
        "{BOX}\nfn one<T>(x: T) -> Box<T> = Box {{ v = x }}\n\n\
         fn mk<T>(x: T) -> Data = let b = one(x) in b\n\n\
         struct Root {{ d: Data = mk(1) }}\n"
    );
    let root = evaluate(&source);
    assert_eq!(
        root.get("d"),
        Some(&Value::Struct {
            name: "Box<Int>".to_owned(),
            fields: vec![("v".to_owned(), Value::Int(1))],
        })
    );
}

#[test]
fn an_uninstantiated_qualified_variant_is_e0430() {
    let source = "type R<T> = | ok2 | err2(v: T)\n\nstruct Root { a: Data = R.ok2 }\n";
    let errors = errors(source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0430", "{errors}");
}

#[test]
fn a_body_annotates_a_type_parameter() {
    let source = "fn f<T>(x: T) -> T = let y: T = x in y\n\n\
                  fn g<T>(x: T) -> T = (fn(y: T) = y)(x)\n\n\
                  struct Root { a: Int = f(1), b: Int = g(2) }\n";
    let root = evaluate(source);
    assert_eq!(root.get("a"), Some(&Value::Int(1)));
    assert_eq!(root.get("b"), Some(&Value::Int(2)));
}

#[test]
fn none_with_an_unknown_parameter_is_only_e0430() {
    let errors =
        errors("fn id<T>(x: T) -> T = x\n\nlet o = id(none)\n\nstruct Root { a: Int = 0 }\n");
    assert!(
        errors.iter().any(|error| error.diagnostic.code == "E0430"),
        "{errors}"
    );
    assert!(
        errors.iter().all(|error| error.diagnostic.code != "E0401"),
        "{errors}"
    );
}

#[test]
fn the_fixpoint_attempt_is_e0412() {
    let source = "struct Box<T> { v: T }\n\ntype W = | w(b: Box<Fn(W) -> Int>)\n\nstruct Root { a: Int = 0 }\n";
    let errors = errors(source);
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0412", "{errors}");
}

#[test]
fn a_generic_sum_with_another_argument_is_e0410_under_script() {
    let source = "type N<T> = | a(x: T) | b(n: N<List<T>>)\n\nstruct Root { a: N<Int> = a(1) }\n";
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    root.profile = Profile::Script;
    let errors = check(
        &Host::new(MemoryLoader::new().with_file("app/main.stav", source)),
        &root,
    )
    .expect_err("the growing self-reference is recursive");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0410", "{errors}");
}
