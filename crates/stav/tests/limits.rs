//! The depth limit, the size limit of a source file, the stack safety of deep values, and the drop helper.

use std::borrow::Cow;
use std::path::Path;

use stav::{
    AttrPath, Edition, Host, HostBuilder, HostModule, HostValues, ImportRoot, Limits, LoadError,
    Loader, MAX_DEPTH, MemoryLoader, Priority, RelPath, RootSpec, Value, check,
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
fn the_places_of_a_deep_attribute_are_found_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let source = struct_chain(300);
            let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
            let entries = vec!["app/main.stav".into()];
            let root = RootSpec::new("Root", entries, vec![ImportRoot::new("app")]);
            let program = check(&host, &root).expect("the program checks");
            let evaluated = program.eval(&Limits::default());
            let evaluated = evaluated.expect("a chain below the limit evaluates");
            let innermost = AttrPath::new(vec!["s"; 299]).join("x");
            for (path, places) in [(AttrPath::root(), 300), (innermost, 1)] {
                assert_eq!(evaluated.contributions(&path).len(), places);
                assert_eq!(evaluated.priority(&path), Some(Priority::Declared));
            }
        })
        .expect("the thread starts")
        .join()
        .expect("neither the places nor their drop overflow the stack");
}

#[test]
fn a_literal_nested_to_the_limit_evaluates_on_a_small_stack() {
    let levels = MAX_DEPTH - 10;
    for (ty, open, close) in [("List<", "[", "]"), ("Map<Str, ", "{ a = ", " }")] {
        let ty = format!("{}Int{}", ty.repeat(levels), ">".repeat(levels));
        let literal = format!("{}1{}", open.repeat(levels), close.repeat(levels));
        let source = format!("struct Root {{ r: {ty} }}\nr = {literal}\n");
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
                let entries = vec!["app/main.stav".into()];
                let root = RootSpec::new("Root", entries, vec![ImportRoot::new("app")]);
                let program = check(&host, &root).expect("the program checks");
                drop(
                    program
                        .eval(&Limits::default())
                        .expect("the program evaluates"),
                );
            })
            .expect("the thread starts")
            .join()
            .expect("the literal does not overflow the stack");
    }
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

/// Returns a host whose files may have `max_source_len` bytes, over one
/// document that sets `text` to `len` characters, and its root.
fn document_of(len: usize, max_source_len: usize) -> (Host, RootSpec) {
    let text = format!("text = \"{}\"\n", "x".repeat(len));
    let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", text));
    builder.prelude.push(stav::Source::new(
        "schema.stav",
        "struct Root { text: Str }\n",
    ));
    if max_source_len != stav::MAX_SOURCE_LEN {
        builder.max_source_len = max_source_len;
    }
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    (builder.build().expect("the host is valid"), root)
}

#[test]
fn a_host_decides_how_large_a_document_may_be() {
    const LEN: usize = 5 << 20;
    let (host, root) = document_of(LEN, 16 << 20);
    let checked = check(&host, &root).unwrap();
    let limits = Limits::default();
    checked.validate(&limits).unwrap();
    let evaluated = checked.eval(&limits).unwrap();
    let out = Path::new("app/out.stav");
    let written = checked
        .render_stav(out, evaluated.value(), &limits, Edition::FIRST)
        .unwrap();
    assert!(written.len() > LEN);

    let (host, root) = document_of(LEN, stav::MAX_SOURCE_LEN);
    let errors = check(&host, &root).unwrap_err();
    let error = &errors.iter().next().unwrap().diagnostic;
    assert_eq!(error.code, "E0706");
    assert_eq!(error.message, "`app/main.stav` is larger than 4 MiB");

    let limit = LEN + 5;
    let (host, root) = document_of(1, limit);
    let errors = check(&host, &root)
        .unwrap()
        .render_stav(out, evaluated.value(), &limits, Edition::FIRST)
        .unwrap_err();
    assert!(
        errors
            .to_string()
            .contains(&format!("limit of {limit} bytes"))
    );
}

#[test]
fn a_file_too_large_names_the_limit_in_force() {
    for (limit, shown) in [
        (0, "0 bytes"),
        (1, "1 byte"),
        (1000, "1000 bytes"),
        (1536, "1536 bytes"),
        (3 << 19, "1536 KiB"),
        (5 << 20, "5 MiB"),
        (1 << 30, "1 GiB"),
    ] {
        let mut host = Host::new(Refusing);
        host.max_source_len = limit;
        let (_, root) = document_of(1, 0);
        let errors = check(&host, &root).unwrap_err();
        let error = &errors.iter().next().unwrap().diagnostic;
        assert_eq!(
            error.message,
            format!("`app/main.stav` is larger than {shown}")
        );
        assert!(error.help.as_ref().unwrap().contains("host"));
    }
}

/// A loader that refuses every file as larger than the given limit.
struct Refusing;

impl Loader for Refusing {
    fn std_module(&self, _: &str) -> Option<Cow<'static, str>> {
        None
    }

    fn read(&self, _: &ImportRoot, _: &RelPath) -> Result<String, LoadError> {
        Err(LoadError::TooLarge)
    }

    fn read_within(&self, _: &ImportRoot, _: &RelPath, _: usize) -> Result<String, LoadError> {
        Err(LoadError::TooLarge)
    }
}

#[cfg(target_pointer_width = "64")]
#[test]
fn no_host_raises_the_limit_beyond_what_the_checker_can_number() {
    let mut host = Host::new(Refusing);
    host.max_source_len = usize::MAX;
    let (_, root) = document_of(1, 0);
    let errors = check(&host, &root).unwrap_err().to_string();
    let limit = "`app/main.stav` is larger than 4294967295 bytes";
    assert!(errors.contains(limit), "{errors}");
}

/// A loader with a limit of its own, which knows no other limit.
struct OwnLimit;

impl Loader for OwnLimit {
    fn std_module(&self, _: &str) -> Option<Cow<'static, str>> {
        None
    }

    fn read_std_module(&self, _: &str) -> Result<Cow<'static, str>, LoadError> {
        Err(LoadError::TooLarge)
    }

    fn read(&self, _: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        match rel.as_str() {
            "main.stav" => Ok("import \"std/words\" as w\nimport \"./lib.stav\" as l\n".to_owned()),
            _ => Err(LoadError::TooLarge),
        }
    }
}

#[test]
fn a_file_that_a_loader_refuses_by_its_own_limit_names_no_other_limit() {
    let mut host = Host::new(OwnLimit);
    host.max_source_len = 16 << 20;
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let errors = check(&host, &root).unwrap_err();
    let found: Vec<_> = errors
        .iter()
        .map(|e| (e.diagnostic.code, e.diagnostic.message.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("E0706", "`std/words` is larger than the loader accepts"),
            ("E0706", "`app/lib.stav` is larger than the loader accepts"),
        ]
    );
}

#[test]
fn a_bounded_read_returns_no_longer_text() {
    let loader = MemoryLoader::new()
        .with_file("app/lib.stav", "xx")
        .with_std("words", "xx");
    let (root, rel) = (ImportRoot::new("app"), RelPath::new("lib.stav").unwrap());
    assert_eq!(loader.read_within(&root, &rel, 2).as_deref(), Ok("xx"));
    assert_eq!(loader.read_within(&root, &rel, 1), Err(LoadError::TooLarge));
    assert_eq!(
        loader.read_std_module_within("words", 2).as_deref(),
        Ok("xx")
    );
    assert_eq!(
        loader.read_std_module_within("words", 1),
        Err(LoadError::TooLarge)
    );
}

#[test]
fn a_source_added_to_an_interface_may_use_a_raised_limit() {
    let interface = "#! interface 1 stav 0.6.0\n#! root Root\n\nstruct Root {}\n";
    let loader = MemoryLoader::new().with_file("app/main.stav", "");
    let (mut host, mut root) = Host::from_interface("app.stav", interface, loader).unwrap();
    root.entries.push("app/main.stav".into());
    root.import_roots.push(ImportRoot::new("app"));
    let large = format!("#{}\n", "x".repeat(stav::MAX_SOURCE_LEN));
    host.prelude.push(stav::Source::new("more.stav", large));
    host.max_source_len = 16 << 20;
    check(&host, &root).unwrap();
    host.max_source_len = 16;
    let errors = check(&host, &root).unwrap_err().to_string();
    let limit = "`more.stav` is larger than 4 MiB";
    assert!(errors.contains(limit), "{errors}");
}

#[test]
fn an_interface_keeps_its_own_limit_beside_the_limit_of_the_files() {
    let schema = "struct Root { text: Str = \"\" }\n";
    let interface = format!("#! interface 1 stav 0.6.0\n#! root Root\n\n{schema}");
    let source = "text = \"twelve\"\n";
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let (mut host, mut root) = Host::from_interface("app.stav", &interface, loader).unwrap();
    root.entries.push("app/main.stav".into());
    root.import_roots.push(ImportRoot::new("app"));
    host.max_source_len = source.len();
    check(&host, &root).unwrap();
    host.max_source_len = source.len() - 1;
    let errors = check(&host, &root).unwrap_err();
    let messages: Vec<_> = errors
        .iter()
        .map(|e| e.diagnostic.message.as_str())
        .collect();
    assert_eq!(messages, ["`app/main.stav` is larger than 15 bytes"]);
}

#[test]
fn source_nested_to_the_limit_is_checked_and_formatted_on_a_small_stack() {
    let nested = |open: &str, inner: &str, close: &str| {
        let levels = MAX_DEPTH - 10;
        format!("{}{inner}{}", open.repeat(levels), close.repeat(levels))
    };
    let programs = [
        ("calls", format!("r = {}", nested("f(", "1", ")"))),
        ("parentheses", format!("r = {}", nested("(", "1", ")"))),
        ("lists", format!("let g = {}", nested("[", "1", "]"))),
        (
            "functions",
            format!("let g = {}", nested("fn() = ", "1", "")),
        ),
        (
            "branches",
            format!("r = {}", nested("if true { ", "1", " } else { 0 }")),
        ),
        (
            "types",
            format!("fn h(x: {}) -> Int = 1", nested("List<", "Int", ">")),
        ),
        ("minus", format!("r = {}", nested("- ", "1", ""))),
        ("try", format!("r = {}", nested("try ", "1", ""))),
        (
            "coalesce",
            format!("r = {}1", "none ?? ".repeat(MAX_DEPTH - 10)),
        ),
        ("sums", format!("r = 1{}", " + 1".repeat(MAX_DEPTH - 10))),
        (
            "else",
            format!(
                "r = {}1 }}",
                "if false { 1 } else ".repeat(MAX_DEPTH - 10) + "if true { 1 } else { "
            ),
        ),
        ("maps", format!("let g = {}", nested("{ a = ", "1", " }"))),
        (
            "matches",
            format!("r = {}", nested("match 1 { _ => ", "1", " }")),
        ),
        ("texts", format!("let g = {}", nested("\"#{", "1", "}\""))),
        (
            "fields",
            format!("let g = f{}", ".a".repeat(MAX_DEPTH - 10)),
        ),
        (
            "patterns",
            format!(
                "let g = match none {{ {} => 1, _ => 2 }}",
                nested("some(", "x", ")")
            ),
        ),
        ("statements", nested("if true {\n", "r = 1\n", "}\n")),
    ];
    for (name, program) in programs {
        let source = format!("struct Root {{ r: Int = 0 }}\nfn f(x: Int) -> Int = x\n{program}\n");
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn(move || {
                let loader = MemoryLoader::new().with_file("app/main.stav", source.as_str());
                let host = Host::new(loader);
                let entries = vec!["app/main.stav".into()];
                let root = RootSpec::new("Root", entries, vec![ImportRoot::new("app")]);
                drop(check(&host, &root));
                drop(stav::format(&source));
            })
            .expect("the thread starts")
            .join()
            .unwrap_or_else(|_| panic!("{name} overflow the stack"));
    }
}
