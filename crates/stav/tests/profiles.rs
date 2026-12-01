//! The profile a root is checked under.

use stav::{CallOptions, Host, ImportRoot, Limits, MemoryLoader, Profile, RootSpec, check};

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
