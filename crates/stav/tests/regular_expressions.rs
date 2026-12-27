//! What regular expressions cost, and the limits that hold for them.

use stav::{Diagnostics, Host, ImportRoot, Limits, MemoryLoader, RootSpec, check};

fn evaluate(source: &str, limits: &Limits) -> Result<String, Diagnostics> {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let evaluated = check(&host, &root)?.eval(limits)?;
    Ok(evaluated
        .to_canonical_json()
        .expect("the value has no bytes"))
}

fn code(source: &str, limits: &Limits) -> &'static str {
    let errors = evaluate(source, limits).expect_err("the program fails");
    errors.iter().next().expect("one error").diagnostic.code
}

fn limits(steps: u64, value_bytes: u64) -> Limits {
    let mut limits = Limits::default();
    limits.steps = steps;
    limits.value_bytes = value_bytes;
    limits
}

/// Returns the fewest steps with which `source` evaluates.
fn steps(source: &str) -> u64 {
    let (mut low, mut high) = (0, 1 << 24);
    while low < high {
        let middle = u64::midpoint(low, high);
        match evaluate(source, &limits(middle, 1 << 30)) {
            Ok(_) => high = middle,
            Err(_) => low = middle + 1,
        }
    }
    low
}

/// Returns the extra steps of a program that reads a string with `call`.
fn cost(call: &str) -> u64 {
    let program = |value: &str| {
        format!("let name = \"twenty-bytes-of-text\"\nstruct Root {{ r: Bool }}\nr = {value}\n")
    };
    steps(&program(call)) - steps(&program("startsWith(name, \"a\")"))
}

#[test]
fn a_pattern_is_compiled_once_and_each_match_is_paid_for() {
    let pattern = "[a-z][a-z0-9-]{0,62}";
    let once = format!("matches(name, \"{pattern}\")");
    let twice = format!("{once} && {once}");
    assert_eq!(cost(&once), 250 + 79);
    assert_eq!(cost(&twice) - cost(&once), 79 + 4);
}

#[test]
fn many_different_patterns_stop_at_the_limits() {
    let source = "struct Root { r: Int }\n\
        r = fold(range(0, 100000), 0, fn(a: Int, i: Int) = \
        if matches(\"a\", \"(?:a#{i}b?){1,900}\") { a + 1 } else { a })\n";
    #[cfg(target_os = "linux")]
    let before = resident("VmRSS:");
    assert_eq!(code(source, &limits(1_000_000, 512 << 20)), "E0611");
    assert_eq!(code(source, &limits(50_000_000, 32 << 20)), "E0612");
    #[cfg(target_os = "linux")]
    assert!(resident("VmHWM:") - before < 64 * 1024);
}

/// Returns a size that the kernel reports for this process, in KiB.
#[cfg(target_os = "linux")]
fn resident(key: &str) -> i64 {
    let status = std::fs::read_to_string("/proc/self/status").expect("procfs is mounted");
    let line = status.lines().find_map(|line| line.strip_prefix(key));
    let number = line.and_then(|line| line.split_whitespace().next());
    number
        .and_then(|number| number.parse().ok())
        .expect("the kernel reports the size")
}

#[test]
fn the_groups_of_a_match_count_toward_the_size_limit() {
    let source = |groups: usize| {
        format!(
            "struct Root {{ r: Int }}\nr = len(captures(\"a\", \"{}\") ?? [])\n",
            "(a?)".repeat(groups)
        )
    };
    assert_eq!(code(&source(2_000), &limits(50_000_000, 1 << 20)), "E0612");
    assert_eq!(
        evaluate(&source(20), &limits(50_000_000, 1 << 20)).expect("the groups fit"),
        r#"{"r":20}"#
    );
}

#[test]
fn a_pattern_over_a_limit_names_it() {
    let source = |pattern: &str| {
        format!("let p = {pattern}\nstruct Root {{ r: Bool }}\nr = matches(\"a\", p)\n")
    };
    let refused = |source: &str| {
        let errors = evaluate(source, &Limits::default()).expect_err("the pattern is refused");
        let error = &errors.iter().next().expect("one error").diagnostic;
        (error.code, error.message.clone())
    };
    let classes = r"\\pL".repeat(8_000);
    let limit = "its written size is larger than 500000";
    assert_eq!(
        refused(&source(&format!("\"(?i)\" ++ \"{classes}\""))),
        (
            "E0609",
            format!("the regular expression is too large: {limit}")
        )
    );
    assert_eq!(
        refused(&format!(
            "struct Root {{ r: Bool = matches(\"a\", \"(?i){classes}\") }}\n"
        )),
        ("E0415", format!("invalid regular expression: {limit}"))
    );
    assert_eq!(
        refused(&source(&format!("\"{}\" ++ \"a\"", "a".repeat(128 * 1024)))),
        (
            "E0609",
            "the regular expression is too large: its text is longer than 128 KiB".to_owned()
        )
    );
}
