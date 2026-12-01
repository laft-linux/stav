//! Capabilities: opaque types, their methods, and the rules that keep them
//! out of data.

use stav::{
    Arg, CallOptions, Capability, Host, HostBuilder, HostFn, ImportRoot, Limits, MemoryLoader,
    Param, RootSpec, Signature, Value, check,
};

/// A directory capability the host decides the reach of.
struct Dir {
    path: String,
}

const LIBRARY: &str = "import \"app/fs\" as fs\n\n\
                       fn load(dir: fs.Dir, name: Str) -> Str = dir.read(name)\n";

fn host() -> Host {
    let loader = MemoryLoader::new().with_file("app/lib.stav", LIBRARY);
    let mut builder = HostBuilder::new(loader);
    builder.module("app/fs").opaque::<Dir>("Dir").method(
        "read",
        HostFn::new(|dir: Capability<Dir>, name: String| Ok(format!("{}/{}", dir.path, name))),
    );
    builder.build().expect("the host is valid")
}

fn root() -> RootSpec {
    RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")])
}

fn program() -> stav::Program {
    check(&host(), &root())
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate")
}

#[test]
fn a_typed_handle_passes_a_capability_to_a_method() {
    let program = program();
    let load = program
        .function::<(Capability<Dir>, String), String>("load")
        .expect("`load` takes a `Dir`");
    assert_eq!(load.params(), ["Dir", "Str"]);
    let dir = Capability::new(Dir {
        path: "/srv".to_owned(),
    });
    assert_eq!(
        load.call(&CallOptions::default(), (dir, "index".to_string()))
            .expect("the method runs"),
        "/srv/index"
    );
}

#[test]
fn a_dynamic_handle_passes_a_capability_as_its_own_argument() {
    let program = program();
    let load = program
        .function_dyn(
            "load",
            &Signature::new()
                .param(Param::capability::<Dir>())
                .param(Param::of::<String>())
                .returns(Param::of::<String>()),
        )
        .expect("`load` takes a `Dir` and a `Str`");
    let value = load
        .call(
            &CallOptions::default(),
            vec![
                Arg::from(Capability::new(Dir {
                    path: "/srv".to_owned(),
                })),
                Arg::Value(Value::Str("index".to_owned())),
            ],
        )
        .expect("the method runs");
    assert_eq!(value, Value::Str("/srv/index".to_owned()));
}

#[test]
fn a_value_never_stands_for_a_capability() {
    let program = program();
    let load = program
        .function_dyn(
            "load",
            &Signature::new()
                .param(Param::capability::<Dir>())
                .param(Param::of::<String>())
                .returns(Param::of::<String>()),
        )
        .expect("`load` takes a `Dir` and a `Str`");
    let diagnostics = load
        .call(
            &CallOptions::default(),
            vec![
                Arg::Value(Value::Str("/srv".to_owned())),
                Arg::Value(Value::Str("index".to_owned())),
            ],
        )
        .expect_err("a value is no capability");
    assert_eq!(
        diagnostics.iter().next().unwrap().diagnostic.code,
        "E0824",
        "{diagnostics}"
    );

    let twice = program
        .function_dyn(
            "load",
            &Signature::new()
                .param(Param::of::<String>())
                .param(Param::of::<String>())
                .returns(Param::of::<String>()),
        )
        .expect_err("the parameter is not opaque");
    assert!(matches!(twice, stav::LookupError::Mismatch { .. }));
}

#[test]
fn a_capability_is_not_data() {
    let cases = [
        (
            "import \"app/fs\" as fs\n\nstruct Box { dir: fs.Dir }\n",
            "E0412",
        ),
        (
            "import \"app/fs\" as fs\n\nfn same(dir: fs.Dir) -> Bool = dir == dir\n",
            "E0401",
        ),
        (
            "import \"app/fs\" as fs\n\nfn to_data(dir: fs.Dir) -> Data = dir\n",
            "E0412",
        ),
        (
            "import \"app/fs\" as fs\n\ntype Holder = | held(dir: fs.Dir)\n",
            "E0412",
        ),
    ];
    for (source, code) in cases {
        let loader = MemoryLoader::new().with_file("app/lib.stav", source);
        let mut builder = HostBuilder::new(loader);
        builder
            .module("app/fs")
            .opaque::<Dir>("Dir")
            .method("read", HostFn::new(|_dir: Capability<Dir>| Ok(1i64)));
        let host = builder.build().expect("the host is valid");
        let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
        let errors = check(&host, &root).expect_err("a capability is not data");
        assert_eq!(
            errors.iter().next().unwrap().diagnostic.code,
            code,
            "{source}: {errors}"
        );
    }
}

#[test]
fn a_capability_may_be_a_list_element_a_binding_and_a_capture() {
    let source = "import \"app/fs\" as fs\n\n\
                  fn go(dir: fs.Dir) -> Str =\n  let d = dir\n  in (fn(x: fs.Dir) = x.read(\"a\"))(d)\n\n\
                  fn first(dirs: List<fs.Dir>) -> fs.Dir = dirs[0]\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let mut builder = HostBuilder::new(loader);
    builder.module("app/fs").opaque::<Dir>("Dir").method(
        "read",
        HostFn::new(|dir: Capability<Dir>, name: String| Ok(format!("{}/{}", dir.path, name))),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("a binding, a capture and a list element may hold a capability")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let go = program
        .function::<(Capability<Dir>,), String>("go")
        .expect("`go` takes a `Dir`");
    let dir = Capability::new(Dir {
        path: "/srv".to_owned(),
    });
    assert_eq!(
        go.call(&CallOptions::default(), (dir,))
            .expect("the capture runs the method"),
        "/srv/a"
    );
}

#[test]
fn a_host_function_may_return_a_capability() {
    let source = "import \"app/fs\" as fs\n\nlet base: fs.Dir = fs.root()\n\n\
                  fn probe() -> Str = base.read(\"x\")\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let mut builder = HostBuilder::new(loader);
    builder.module("app/fs").opaque::<Dir>("Dir").method(
        "read",
        HostFn::new(|dir: Capability<Dir>, name: String| Ok(format!("{}/{}", dir.path, name))),
    );
    builder.module("app/fs").function(
        "root",
        HostFn::new(|| {
            Ok(Capability::new(Dir {
                path: "/root".to_owned(),
            }))
        }),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the capability binding is not frozen")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let probe = program
        .function::<(), String>("probe")
        .expect("`probe` takes nothing");
    assert_eq!(
        probe
            .call(&CallOptions::default(), ())
            .expect("the call re-evaluates the capability binding"),
        "/root/x"
    );
}

struct Other;

#[test]
fn a_declared_capability_result_is_refused_at_the_lookup() {
    let source = "import \"app/fs\" as fs\n\nfn mk() -> fs.Dir = fs.root()\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let mut builder = HostBuilder::new(loader);
    builder.module("app/fs").opaque::<Dir>("Dir").function(
        "root",
        HostFn::new(|| {
            Ok(Capability::new(Dir {
                path: "/root".to_owned(),
            }))
        }),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the function checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let error = program
        .function::<(), Capability<Dir>>("mk")
        .expect_err("a capability never leaves the call");
    assert!(
        matches!(error, stav::LookupError::ReturnsCapability { .. }),
        "{error}"
    );
    let error = program
        .function_dyn("mk", &Signature::new())
        .expect_err("a capability never leaves the call");
    assert!(
        matches!(error, stav::LookupError::ReturnsCapability { .. }),
        "{error}"
    );
}

#[test]
fn a_non_deterministic_method_is_nondeterministic() {
    let source = "import \"app/fs\" as fs\n\nfn probe(dir: fs.Dir) -> Int = dir.now()\n";
    let loader = MemoryLoader::new().with_file("app/lib.stav", source);
    let mut builder = HostBuilder::new(loader);
    builder.module("app/fs").opaque::<Dir>("Dir").method(
        "now",
        HostFn::new(|_dir: Capability<Dir>| Ok(1i64)).deterministic(false),
    );
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let checked = check(&host, &root).expect("the program checks");
    assert!(checked.may_be_nondeterministic());
}

#[test]
fn a_capability_of_another_type_is_e0824() {
    let program = program();
    let load = program
        .function_dyn(
            "load",
            &Signature::new()
                .param(Param::capability::<Dir>())
                .param(Param::of::<String>())
                .returns(Param::of::<String>()),
        )
        .expect("`load` takes a `Dir` and a `Str`");
    let diagnostics = load
        .call(
            &CallOptions::default(),
            vec![
                Arg::from(Capability::new(Other)),
                Arg::Value(Value::Str("index".to_owned())),
            ],
        )
        .expect_err("the capability is of another opaque type");
    let first = diagnostics.iter().next().unwrap();
    assert_eq!(first.diagnostic.code, "E0824", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("another opaque type"),
        "{}",
        first.diagnostic.message
    );
}
