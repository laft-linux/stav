//! The depth limit, the stack safety of deep values, and the drop helper.

use stav::{
    Host, HostModule, HostValues, ImportRoot, Limits, MemoryLoader, RootSpec, Value, check,
};

/// Returns a program whose root reads the host module's `Data` value.
fn reader() -> (Host, RootSpec) {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"ns/data\" as data\n\nstruct Root { x: Data = none }\nx = data.value\n",
    );
    let mut host = Host::new(loader);
    host.host_modules = vec![HostModule {
        path: "ns/data".to_owned(),
        source: "let value: Data = none\n".to_owned(),
    }];
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    (host, root)
}

/// Returns a value nested `levels` collections deep.
fn nested(levels: usize) -> Value {
    let mut value = Value::None;
    for _ in 0..levels {
        value = Value::List(vec![value]);
    }
    value
}

/// Returns a program whose root value nests `depth` structs.
fn struct_chain(depth: usize) -> String {
    if depth == 1 {
        return "struct Root { x: Int = 1 }\n".to_owned();
    }
    let mut source = String::from("struct S0 { x: Int = 1 }\n");
    for i in 1..depth - 1 {
        source.push_str(&format!("struct S{i} {{ s: S{} = {{}} }}\n", i - 1));
    }
    source.push_str(&format!("struct Root {{ s: S{} = {{}} }}\n", depth - 2));
    source
}

fn eval_source(source: &str, limits: &Limits) -> Result<(), String> {
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let host = Host::new(loader);
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&host, &root)
        .expect("the program checks")
        .eval(limits)
        .map(|_| ())
        .map_err(|diagnostics| diagnostics.to_string())
}

/// Returns a program whose root calls a chain of `count` functions.
fn call_chain(count: usize) -> String {
    let mut source = String::from("struct Root { n: Int = 0 }\nfn f0() -> Int = 0\n");
    for i in 1..count {
        source.push_str(&format!("fn f{i}() -> Int = f{}()\n", i - 1));
    }
    source.push_str(&format!("n = f{}()\n", count - 1));
    source
}

#[test]
fn a_chain_of_calls_deeper_than_the_limit_is_e0617() {
    let mut limits = Limits::default();
    limits.depth = 100;
    let error = eval_source(&call_chain(300), &limits).expect_err("the chain is too deep");
    assert!(error.contains("E0617"), "{error}");
    assert!(error.contains("100 levels deep"), "{error}");
    eval_source(&call_chain(20), &limits).expect("a shallow chain evaluates");
}

#[test]
fn a_value_deeper_than_the_limit_is_e0617() {
    let (host, root) = reader();
    let program = check(&host, &root).expect("the program checks");
    let mut limits = Limits::default();
    limits.depth = 100;
    let values = HostValues::new().with("ns/data", "value", nested(101));
    let error = program
        .eval_with(&limits, &values)
        .expect_err("the value is too deep")
        .to_string();
    assert!(error.contains("E0617"), "{error}");
    assert!(error.contains("100 levels deep"), "{error}");
    let values = HostValues::new().with("ns/data", "value", nested(99));
    program
        .eval_with(&limits, &values)
        .expect("a value at the limit evaluates");
}

#[test]
fn a_struct_value_at_the_limit_is_accepted() {
    let mut limits = Limits::default();
    limits.depth = 3;
    eval_source(&struct_chain(3), &limits)
        .expect("a value three levels deep fits a limit of three");
    let error = eval_source(&struct_chain(4), &limits).expect_err("one level more does not fit");
    assert!(error.contains("E0617"), "{error}");
}

#[test]
fn a_chain_of_structs_evaluates_and_drops_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            eval_source(&struct_chain(300), &Limits::default())
                .expect("a chain below the limit evaluates");
        })
        .expect("the thread starts")
        .join()
        .expect("neither evaluation nor dropping overflows the stack");
}

#[test]
fn a_value_at_the_default_limit_evaluates_and_drops_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let (host, root) = reader();
            let program = check(&host, &root).expect("the program checks");
            let values = HostValues::new().with("ns/data", "value", nested(999));
            let evaluated = program
                .eval_with(&Limits::default(), &values)
                .expect("a value at the limit evaluates");
            drop(evaluated);
        })
        .expect("the thread starts")
        .join()
        .expect("neither evaluation nor dropping overflows the stack");
}

#[test]
fn drop_deep_releases_a_value_at_the_limit_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| nested(1000).drop_deep())
        .expect("the thread starts")
        .join()
        .expect("dropping does not overflow the stack");
}

#[test]
fn a_chain_of_captured_lambdas_drops_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut source = String::from(
                "struct Root { n: Int = 0 }\nfn build() -> Part<Root> = part {\n  let f0 = fn() -> Int = 0\n",
            );
            for i in 1..300 {
                source.push_str(&format!("  let f{i} = fn() -> Int = f{}() + 1\n", i - 1));
            }
            source.push_str("  n = f299()\n}\ninclude build()\n");
            eval_source(&source, &Limits::default()).expect("the chain evaluates");
        })
        .expect("the thread starts")
        .join()
        .expect("neither evaluation nor dropping overflows the stack");
}

#[test]
fn replacing_a_host_value_drops_it_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut values = HostValues::new();
            values.insert("ns/data", "value", nested(1000));
            values.insert("ns/data", "value", nested(1000));
            drop(values);
        })
        .expect("the thread starts")
        .join()
        .expect("dropping does not overflow the stack");
}
