//! How soon work ends after its deadline passed or its token was tripped.

use std::time::{Duration, Instant};

use stav::{
    AttrPath, CallOptions, CancelToken, Checked, Diagnostics, Host, HostValues, ImportRoot, Limits,
    MemoryLoader, Program, RootSpec, check,
};

/// How long the work runs before it is stopped.
const RUNS: Duration = Duration::from_millis(5);

/// How soon it ends after that.
const SOON: Duration = Duration::from_millis(10);

/// Asserts that `work` ends soon with `E0616` alone, once with a deadline and
/// once with a token that another thread trips.
fn ends_soon(name: &str, work: impl Fn(&CallOptions<'_>) -> Result<(), Diagnostics>) {
    let attempt = |tripped: bool| {
        let token = CancelToken::new();
        let mut opts = CallOptions::default();
        let end = Instant::now() + RUNS;
        if tripped {
            opts.cancel = Some(&token);
        } else {
            opts.deadline = Some(end);
        }
        std::thread::scope(|scope| {
            if tripped {
                let token = token.clone();
                scope.spawn(move || {
                    std::thread::sleep(RUNS);
                    token.cancel();
                });
            }
            let errors = work(&opts).expect_err("the work takes longer than it may");
            let codes: Vec<_> = errors.iter().map(|error| error.diagnostic.code).collect();
            assert_eq!(codes, ["E0616"], "{name}: {errors}");
            end.elapsed()
        })
    };
    for tripped in [false, true] {
        // Another process can delay one attempt for any time, but not every one.
        let fastest = (0..5).map(|_| attempt(tripped)).find(|late| *late < SOON);
        assert!(fastest.is_some(), "{name}: every attempt ended too late");
    }
}

fn host(source: &str) -> Host {
    Host::new(MemoryLoader::new().with_file("app/main.stav", source))
}

fn prepared(source: &str) -> Program {
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    check(&host(source), &root)
        .unwrap_or_else(|errors| panic!("the program does not check:\n{errors}"))
        .prepare(&Limits::default())
        .expect("the program prepares")
}

#[test]
fn one_match_ends_soon() {
    let program = prepared(
        "type Text = Str where matches(\"(?:a{0,1000})*b\")\n\
         fn plain(s: Str) -> Bool = matches(s, \"(?:a{0,1000})*b\")\n\
         fn refined(s: Text) -> Bool = true\n\
         fn grouped(s: Str) -> Int = len(captures(s, \"((?:a{0,1000})*b)\") ?? [])\n",
    );
    let text = "a".repeat(256 * 1024);
    for name in ["plain", "refined"] {
        let function = program
            .function::<(String,), bool>(name)
            .expect("it exists");
        ends_soon(name, |opts| function.call(opts, (text.clone(),)).map(drop));
    }
    let function = program
        .function::<(String,), i64>("grouped")
        .expect("it exists");
    ends_soon("grouped", |opts| {
        function.call(opts, (text.clone(),)).map(drop)
    });
}

#[test]
fn a_loop_that_compiles_patterns_ends_soon() {
    let program = prepared(
        "fn compile(n: Int) -> Int = fold(range(0, n), 0, fn(a: Int, i: Int) = \
         if matches(\"a\", \"(?:a#{i}b?){1,90}\") { a + 1 } else { a })\n",
    );
    let function = program
        .function::<(i64,), i64>("compile")
        .expect("it exists");
    ends_soon("compile", |opts| function.call(opts, (100_000,)).map(drop));
}

#[test]
fn every_evaluation_ends_soon() {
    let program = |rounds: usize| -> Checked {
        let source = format!(
            "let sum = fold(range(0, {rounds}), 0, fn(acc: Int, i: Int) = acc + i)\n\
             struct Root {{ sum: Int, other: Int = 1 }}\nsum = sum\n"
        );
        let root = RootSpec::new(
            "Root",
            vec!["app/main.stav".into()],
            vec![ImportRoot::new("app")],
        );
        check(&host(&source), &root).expect("the program checks")
    };
    let none = HostValues::new();
    let paths = [AttrPath::new(["sum"])];
    let long = program(9_000_000);
    ends_soon("eval", |opts| long.eval(opts).map(drop));
    ends_soon("eval_with", |opts| long.eval_with(opts, &none).map(drop));
    ends_soon("eval_selected", |opts| {
        long.eval_selected(opts, &none, &paths).map(drop)
    });
    ends_soon("validate", |opts| long.validate(opts));
    ends_soon("prepare", |opts| program(9_000_000).prepare(opts).map(drop));

    let limits = Limits::default();
    let short = program(10);
    let json = |evaluated: stav::Evaluated| evaluated.to_canonical_json().expect("no bytes");
    let expected = r#"{"other":1,"sum":45}"#;
    assert_eq!(json(short.eval(&limits).expect("it evaluates")), expected);
    assert!(short.validate(&limits).is_ok());
    assert!(short.prepare(&limits).is_ok());
}
