//! The signature of the call at a position, and the parameter that the
//! argument there binds to.

use stav::{Host, HostBuilder, HostFn, ImportRoot, MemoryLoader, RootSpec, SignatureHelp, analyze};

/// Checks `source`, in which `^` marks the position, and returns the
/// signature there.
fn signature_with(host: impl Fn(MemoryLoader) -> Host, source: &str) -> Option<SignatureHelp> {
    let offset = source.find('^').expect("the source has a position");
    let source = source.replacen('^', "", 1);
    let host = host(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = analyze(&host, &root);
    let file = checked.files().next().expect("the entry is loaded").0;
    checked.signature(file, offset)
}

fn signature(source: &str) -> Option<SignatureHelp> {
    signature_with(Host::new, source)
}

/// Returns the label of the signature with the active parameter in brackets.
fn marked(source: &str) -> String {
    let found = signature(source).expect("the position is in a call");
    mark(&found)
}

fn mark(found: &SignatureHelp) -> String {
    match found.active {
        Some(active) => {
            let span = found.parameters[active];
            let (before, rest) = found.label.split_at(span.start);
            let (parameter, after) = rest.split_at(span.end - span.start);
            format!("{before}[{parameter}]{after}")
        }
        None => found.label.clone(),
    }
}

/// Puts the call `call` in a program that declares what the tests call.
fn call(call: &str) -> String {
    format!(
        "## Adds up.\nfn add(a: Int where 1.., b: Int = 1, c: Int = 2) -> Int = a + b + c\n\
         fn apply(f: Fn(Int, Str) -> Int) -> Int = f(1, \"x\")\n\
         type Shape = circle(radius: Int, name: Str = \"c\") | dot\n\
         struct Root {{ n: Int = 0, s: Shape = dot }}\n{call}\n"
    )
}

#[test]
fn an_argument_marks_the_parameter_at_its_position() {
    for (written, expected) in [
        (
            "n = add(^)",
            "fn add([a: Int where 1..], b: Int = 1, c: Int = 2) -> Int",
        ),
        (
            "n = add(1^, 2)",
            "fn add([a: Int where 1..], b: Int = 1, c: Int = 2) -> Int",
        ),
        (
            "n = add(1,^ 2)",
            "fn add(a: Int where 1.., [b: Int = 1], c: Int = 2) -> Int",
        ),
        (
            "n = add(1, 2, ^)",
            "fn add(a: Int where 1.., b: Int = 1, [c: Int = 2]) -> Int",
        ),
        (
            "n = add(1, 2, 3, 4^)",
            "fn add(a: Int where 1.., b: Int = 1, c: Int = 2) -> Int",
        ),
    ] {
        assert_eq!(marked(&call(written)), expected, "{written}");
    }
    let found = signature(&call("n = add(^1)")).expect("a signature");
    assert_eq!(found.doc.as_deref(), Some("Adds up."));
}

#[test]
fn the_base_of_a_method_call_fills_the_first_parameter() {
    assert_eq!(
        marked(&call("n = 1.add(^2)")),
        "fn add(a: Int where 1.., [b: Int = 1], c: Int = 2) -> Int"
    );
    assert_eq!(
        marked(&call("n = 1.add(2, ^3)")),
        "fn add(a: Int where 1.., b: Int = 1, [c: Int = 2]) -> Int"
    );
}

#[test]
fn a_named_argument_marks_its_parameter_in_any_order() {
    assert_eq!(
        marked(&call("n = add(1, c = ^3, b = 2)")),
        "fn add(a: Int where 1.., b: Int = 1, [c: Int = 2]) -> Int"
    );
    assert_eq!(
        marked(&call("n = add(1, c = 3, b = ^2)")),
        "fn add(a: Int where 1.., [b: Int = 1], c: Int = 2) -> Int"
    );
    assert_eq!(
        marked(&call("n = 1.add(c = ^3)")),
        "fn add(a: Int where 1.., b: Int = 1, [c: Int = 2]) -> Int"
    );
    assert_eq!(
        marked(&call("n = add(1, c = 3, ^)")),
        "fn add(a: Int where 1.., b: Int = 1, c: Int = 2) -> Int",
        "no positional argument can follow a named one"
    );
}

#[test]
fn a_function_value_shows_its_types_by_position() {
    let source =
        "fn apply(f: Fn(Int, Str) -> Int) -> Int = f(1, ^\"x\")\nstruct Root { n: Int = 0 }\n";
    assert_eq!(marked(source), "Fn(Int, [Str]) -> Int");
}

#[test]
fn a_variant_shows_its_payload() {
    assert_eq!(
        marked(&call("s = circle(1, ^\"x\")")),
        "circle(radius: Int, [name: Str = \"c\"])"
    );
}

#[test]
fn a_host_function_shows_its_types() {
    let host = |loader: MemoryLoader| {
        let mut builder = HostBuilder::new(loader);
        builder
            .module("app/caps")
            .function("pick", HostFn::new(|n: i64, _: String| Ok(n)));
        builder.build().expect("the host is valid")
    };
    let source = "import \"app/caps\" as caps\nstruct Root { a: Int = caps.pick(1, ^\"x\") }\n";
    let found = signature_with(host, source).expect("a signature");
    assert_eq!(mark(&found), "fn pick(Int, [Str]) -> Int");
}

#[test]
fn a_call_that_is_still_written_has_a_signature() {
    for written in ["n = add(1, ^", "n = add(1,^\n"] {
        assert_eq!(
            marked(&call(written)),
            "fn add(a: Int where 1.., [b: Int = 1], c: Int = 2) -> Int",
            "{written}"
        );
    }
}

#[test]
fn the_line_after_an_open_call_is_no_argument() {
    for (written, expected) in [
        (
            "n = add(^\nl = [1]",
            "fn add([a: Int where 1..], b: Int = 1, c: Int = 2) -> Int",
        ),
        (
            "n = add(1, ^\nl = [1]",
            "fn add(a: Int where 1.., [b: Int = 1], c: Int = 2) -> Int",
        ),
        (
            "n = 1.add(^\nl = [1]",
            "fn add(a: Int where 1.., [b: Int = 1], c: Int = 2) -> Int",
        ),
        (
            "n = add(1,\n  ^c = 3\nl = [1]",
            "fn add(a: Int where 1.., b: Int = 1, [c: Int = 2]) -> Int",
        ),
    ] {
        assert_eq!(marked(&call(written)), expected, "{written}");
    }
}

#[test]
fn a_generic_function_shows_its_type_parameters() {
    let source = "fn pick<T, U>(a: T, b: U) -> T = a\nstruct Root { n: Int = pick(1, ^2) }\n";
    assert_eq!(marked(source), "fn pick<T, U>(a: T, [b: U]) -> T");
}

#[test]
fn the_innermost_call_counts() {
    assert_eq!(
        marked(&call("n = add(1, apply(^))")),
        "fn apply([f: Fn(Int, Str) -> Int]) -> Int"
    );
    assert_eq!(
        marked(&call("n = add(1, apply(fn(a, b) = a), ^3)")),
        "fn add(a: Int where 1.., b: Int = 1, [c: Int = 2]) -> Int"
    );
}

#[test]
fn a_position_outside_the_parentheses_has_no_signature() {
    for written in [
        "n = ad^d(1)",
        "n = add(1)^",
        "n = add^(1)",
        "n = max(1, ^2)",
        "n = missing(^1)",
        "n = (^1)",
    ] {
        assert_eq!(signature(&call(written)), None, "{written}");
    }
}
