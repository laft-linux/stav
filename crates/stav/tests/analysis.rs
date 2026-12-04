//! The queries a tool such as an editor makes of a program that has errors.

use stav::{
    Checked, Diagnostics, Host, HostValues, ImportRoot, Limits, MemoryLoader, RootSpec, analyze,
    check,
};

/// Returns the root of the one file of a test, under `app`.
fn root_of() -> RootSpec {
    RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    )
}

/// Analyzes `main` as a root of one file under `app`.
fn one(main: &str) -> Checked {
    let loader = MemoryLoader::new().with_file("app/main.stav", main);
    analyze(&Host::new(loader), &root_of())
}

/// Returns the codes of the diagnostics, in order.
fn codes(found: &Diagnostics) -> Vec<&str> {
    found.iter().map(|d| d.diagnostic.code).collect()
}

#[test]
fn analyze_and_check_agree_on_a_program_without_errors() {
    let main = "type Level = debug | info\nstruct Root { n: Int = 0 }\n\
                let info: Level = Level.debug\nfn level() -> Level = info\nn = 1 / 0\n";
    let checked = check(
        &Host::new(MemoryLoader::new().with_file("app/main.stav", main)),
        &root_of(),
    )
    .expect("the program checks");
    let analyzed = one(main);
    assert!(analyzed.errors().is_none());
    assert_eq!(analyzed.warnings(), checked.warnings());
    assert_eq!(codes(analyzed.warnings()), ["W0302"]);
    assert_eq!(analyzed.files().count(), checked.files().count());
    let clean = one("struct Root { n: Int = 0 }\n");
    assert!(clean.eval(&Limits::default()).is_ok());
}

#[test]
fn analyze_keeps_the_errors_of_a_program_that_does_not_check() {
    let text = "struct Root { port: Int = \"443\" }\n";
    let refused = check(
        &Host::new(MemoryLoader::new().with_file("app/main.stav", text)),
        &root_of(),
    )
    .expect_err("the program has errors");
    let analyzed = one(text);
    assert_eq!(analyzed.errors(), Some(&refused));
    let errors = analyzed.errors().expect("the program has errors").clone();
    assert_eq!(codes(&errors), ["E0401"]);
    assert!(analyzed.warnings().is_empty());
    let limits = Limits::default();
    assert_eq!(analyzed.eval(&limits).err().as_ref(), Some(&errors));
    assert_eq!(
        analyzed
            .eval_selected(&limits, &HostValues::default(), &[])
            .err()
            .as_ref(),
        Some(&errors)
    );
    assert_eq!(analyzed.prepare(&limits).err().as_ref(), Some(&errors));
}

#[test]
fn analyze_gives_the_tree_of_a_program_that_does_not_parse() {
    let text = "struct Root {{ port = 1\n";
    let analyzed = one(text);
    assert!(analyzed.errors().is_some_and(|errors| errors.has_errors()));
    assert!(analyzed.warnings().is_empty());
    assert!(analyzed.eval(&Limits::default()).is_err());
}

#[test]
fn check_refuses_the_same_program() {
    let loader =
        MemoryLoader::new().with_file("app/main.stav", "struct Root { port: Int = \"443\" }\n");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    assert!(check(&Host::new(loader), &root).is_err());
}
