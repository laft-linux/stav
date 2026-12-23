//! The profile a root is checked under.

use stav::{
    Arg, CallOptions, Host, ImportRoot, Limits, MemoryLoader, Param, Profile, RootSpec, Signature,
    Value, check,
};

const MAIN: &str = "import \"./rules.stav\" as rules\n\nfn twice(n: Int) -> Int = n * 2\n";

const RECURSIVE: &str = "fn fact(n: Int) -> Int = if n <= 1 { 1 } else { n * fact(n - 1) }\n";

fn recursive_host() -> Host {
    Host::new(
        MemoryLoader::new()
            .with_file("app/main.stav", MAIN)
            .with_file("app/rules.stav", RECURSIVE),
    )
}

fn recursive_root(profile: Profile) -> RootSpec {
    let mut root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    root.profile = profile;
    root
}

#[test]
fn a_config_root_refuses_recursion_with_the_import_chain() {
    let errors =
        check(&recursive_host(), &recursive_root(Profile::Config)).expect_err("`fact` recurses");
    let first = errors.iter().next().expect("there is one error");
    assert_eq!(first.diagnostic.code, "E0610", "{errors}");
    assert!(
        first
            .diagnostic
            .notes
            .iter()
            .any(|note| note.contains("`script` profile")),
        "{errors}"
    );
    let label = first
        .diagnostic
        .labels
        .iter()
        .find(|label| label.message == "imported here")
        .expect("the import is labelled");
    assert_ne!(first.file, label.file, "{errors}");
    assert_eq!(
        &RECURSIVE[first.diagnostic.span.range()],
        "fact",
        "{errors}"
    );
    assert_eq!(&MAIN[label.span.range()], "rules", "{errors}");
}

#[test]
fn a_script_root_allows_recursion_and_runs_it() {
    let checked = check(&recursive_host(), &recursive_root(Profile::Script))
        .expect("`script` allows recursion between functions");
    assert_eq!(checked.profile(), Profile::Script);
    let program = checked
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let fact = program
        .function::<(i64,), i64>("rules.fact")
        .expect("`fact` takes an `Int`");
    assert_eq!(
        fact.call(&CallOptions::default(), (5,))
            .expect("the recursion terminates"),
        120
    );
}

#[test]
fn a_config_root_reports_its_profile() {
    let host = Host::new(
        MemoryLoader::new().with_file("app/plain.stav", "fn twice(n: Int) -> Int = n * 2\n"),
    );
    let root = RootSpec::library(vec!["app/plain.stav".into()], vec![ImportRoot::new("app")]);
    let checked = check(&host, &root).expect("the program checks");
    assert_eq!(checked.profile(), Profile::Config);
}

#[test]
fn a_script_root_refuses_a_cycle_that_holds_a_binding_or_a_default() {
    let cases = [
        (
            "app/mixed.stav",
            "fn f() -> Int = g() + a\n\nfn g() -> Int = f()\n\nlet a = h()\n\nfn h() -> Int = a + f()\n",
        ),
        (
            "app/default.stav",
            "struct S { y: Int = f() }\n\nfn f() -> Int = S {}.y\n",
        ),
        ("app/let.stav", "let a = f()\n\nfn f() -> Int = a\n"),
    ];
    for (name, source) in cases {
        let mut root = RootSpec::library(vec![name.into()], vec![ImportRoot::new("app")]);
        root.profile = Profile::Script;
        let host = Host::new(MemoryLoader::new().with_file(name, source));
        let errors = check(&host, &root).expect_err("the cycle is refused under `script` too");
        let code = errors.iter().next().unwrap().diagnostic.code;
        assert!(matches!(code, "E0305" | "E0610"), "{name}: {errors}");
    }
}

#[test]
fn a_script_root_allows_a_guarded_recursive_type() {
    let source = "struct Node { kids: List<Node> = [] }\n\nstruct Root { tree: Node = {} }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    root.profile = Profile::Script;
    let checked = check(&host, &root).expect("a recursive type with an empty value checks");
    let evaluated = checked
        .eval(&Limits::default())
        .expect("the defaults stop at `[]`");
    assert_eq!(
        evaluated.to_canonical_json().unwrap(),
        r#"{"tree":{"kids":[]}}"#
    );
}

#[test]
fn a_config_root_refuses_a_guarded_recursive_type() {
    let source = "struct Node { kids: List<Node> = [] }\n\nstruct Root { tree: Node = {} }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let errors = check(&host, &root).expect_err("`config` refuses every recursive type");
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.code,
        "E0410",
        "{errors}"
    );
}

#[test]
fn a_script_root_refuses_a_field_cycle_and_a_building_default() {
    let cases = [
        "struct N { child: N }\n",
        "struct Node { kids: List<Node> = [Node {}] }\n",
    ];
    for source in cases {
        let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
        let mut root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
        root.profile = Profile::Script;
        let errors = check(&host, &root).expect_err("the recursion has no empty value");
        assert_eq!(
            errors.iter().next().unwrap().diagnostic.code,
            "E0410",
            "{source}: {errors}"
        );
    }
}

const SUM_WITH_BASE: &str = "type T = | a(s: S) | b\n\nstruct S { t: T }\n\n\
                             struct Root { s: S }\n\ns.t = b\n";

#[test]
fn a_script_root_allows_a_sum_with_a_base_variant() {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", SUM_WITH_BASE));
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    root.profile = Profile::Script;
    let checked = check(&host, &root).expect("`b` holds no value of `S`");
    let evaluated = checked
        .eval(&Limits::default())
        .expect("the value is finite");
    assert_eq!(evaluated.to_canonical_json().unwrap(), r#"{"s":{"t":"b"}}"#);
}

#[test]
fn a_script_root_refuses_a_sum_without_a_base_variant() {
    let source = "type T = | a(s: S)\n\nstruct S { t: T }\n\nstruct Root { s: S }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    root.profile = Profile::Script;
    let errors = check(&host, &root).expect_err("no variant of `T` stops the recursion");
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.code,
        "E0410",
        "{errors}"
    );
}

#[test]
fn a_recursive_value_deeper_than_the_depth_limit_is_e0617() {
    let source = "struct Node { kids: List<Node> = [] }\n\n\
                  fn wrap(n: Int) -> Node = fold(range(0, n), Node {}, fn(acc: Node, i: Int) = Node { kids = [acc] })\n";
    let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
    let mut root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    root.profile = Profile::Script;
    let program = check(&host, &root)
        .expect("the recursion has an empty value")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let wrap = program
        .function_dyn(
            "wrap",
            &Signature::new()
                .param(Param::of::<i64>())
                .returns(Param::Dynamic),
        )
        .expect("`wrap` takes an `Int`");
    let mut limits = Limits::default();
    limits.depth = 10;
    let mut opts = CallOptions::default();
    opts.limits = limits;
    let errors = wrap
        .call(&opts, vec![Arg::Value(Value::Int(50))])
        .expect_err("the value nests deeper than the limit");
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.code,
        "E0617",
        "{errors}"
    );
}

#[test]
fn a_recursive_payload_default_must_be_trivial() {
    let source = "type T = | a(s: List<S> = [S {}]) | b\n\nstruct S { t: T }\n\n\
                  struct Root { s: S }\n\ns.t = b\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    root.profile = Profile::Script;
    let errors = check(&host, &root).expect_err("the payload default builds an `S`");
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.code,
        "E0410",
        "{errors}"
    );
}

#[test]
fn an_unbounded_recursion_stops_cleanly() {
    let cases = [
        "fn down(n: Int) -> Int = down(n + 1)\n",
        "fn left(n: Int) -> Int = right(n + 1)\n\nfn right(n: Int) -> Int = left(n)\n",
    ];
    for source in cases {
        let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
        let mut root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
        root.profile = Profile::Script;
        let program = check(&host, &root)
            .expect("`script` allows the recursion")
            .prepare(&Limits::default())
            .expect("the bindings evaluate");
        let address = if source.contains("down") {
            "down"
        } else {
            "left"
        };
        let call = program
            .function_dyn(
                address,
                &Signature::new()
                    .param(Param::of::<i64>())
                    .returns(Param::of::<i64>()),
            )
            .expect("the function takes an `Int`");
        let args = || vec![Arg::Value(Value::Int(1))];
        for _ in 0..2 {
            let errors = call
                .call(&CallOptions::default(), args())
                .expect_err("the recursion does not terminate");
            let code = errors.iter().next().unwrap().diagnostic.code;
            assert!(matches!(code, "E0611" | "E0617"), "{source}: {errors}");
        }
    }
}

#[test]
fn a_mixed_component_names_the_type_without_a_value() {
    let source = "struct A { c: Option<C> }\n\nstruct C { d: D, next: Option<C>, a: Option<A> }\n\n\
                  struct D { c: C }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
    let mut root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    root.profile = Profile::Script;
    let errors = check(&host, &root).expect_err("`C` has no value without a `D` and a `C`");
    let first = errors.iter().next().unwrap();
    assert_eq!(first.diagnostic.code, "E0410", "{errors}");
    assert!(
        first.diagnostic.message.contains("`C`"),
        "the diagnostic names a type that has no value: {errors}"
    );
    assert_eq!(
        &source[first.diagnostic.span.range()],
        "d",
        "the diagnostic points at the field without an empty value: {errors}"
    );
}

#[test]
fn a_function_field_does_not_make_a_recursive_type() {
    let source = "struct C { f: Fn(Int) -> Int, next: Option<C> }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/lib.stav", source));
    let mut root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    root.profile = Profile::Script;
    let errors = check(&host, &root).expect_err("a field cannot hold a function");
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0412"),
        "{errors}"
    );
    assert!(
        !errors.iter().any(|d| d.diagnostic.code == "E0410"),
        "the function field is not a recursive type: {errors}"
    );
}

#[test]
fn a_script_root_checks_the_refinements_inside_recursive_types() {
    for (source, expected) in [
        ("let t: Tree = Tree { v = 1, next = Tree { v = 1 } }", None),
        (
            "let p: Plain = Plain { v = 0, next = Plain { v = 0 } }",
            None,
        ),
        (
            "let t: Tree = Tree { v = 1, next = Tree { v = 0 } }",
            Some("E0803"),
        ),
        (
            "fn a(n: Int where a) -> Bool = true\nlet x: Int where a = 1",
            Some("E0617"),
        ),
        (
            "fn a(n: Int where b) -> Bool = true\nfn b(n: Int where a) -> Bool = true\n\
             fn f(n: List<Int where b>) -> List<Int where a> = n\nlet x = f([1])",
            Some("E0617"),
        ),
    ] {
        let program = format!(
            "struct Tree {{ v: Int where 1.., next: Option<Tree> }}\n\
             struct Plain {{ v: Int, next: Option<Plain> }}\nstruct Root {{ n: Int = 0 }}\n{source}\n"
        );
        let host = Host::new(MemoryLoader::new().with_file("app/main.stav", program));
        let mut root = RootSpec::new(
            "Root",
            vec!["app/main.stav".into()],
            vec![ImportRoot::new("app")],
        );
        root.profile = Profile::Script;
        let checked = check(&host, &root).unwrap_or_else(|errors| panic!("{source}\n{errors}"));
        let found = checked
            .eval(&Limits::default())
            .err()
            .map(|errors| errors.iter().next().expect("an error").diagnostic.code);
        assert_eq!(found, expected, "{source}");
    }
}
