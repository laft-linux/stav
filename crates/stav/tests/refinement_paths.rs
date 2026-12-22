//! Checks that the refinements inside a value hold on every path that gives
//! it a type, and that no path checks a value again for the same type.

use stav::{
    Arg, CallOptions, Checked, Diagnostics, Host, HostBuilder, HostFn, HostValue, HostValues,
    ImportRoot, Limits, MemoryLoader, Param, RootSpec, Signature, StavTy, StavType, Value, check,
};

const NAMES: &str = "\
type Key = Str where nonEmpty
type Pick = nothing | one(site: Site) | many(ports: List<Int where 1..>)
let site: Site = Site { port = 1 }
let sites: List<Site> = []
let pick: Pick = nothing
";

/// A struct of the host whose fields have refinements.
struct Site(Value);

impl StavType for Site {
    fn ty() -> StavTy {
        StavTy::nominal::<Site>("Site")
    }

    fn declaration() -> Option<String> {
        Some(
            "struct Site {\n  port: Int where 1..\n  tags: List<Key> = []\n  \
             ports: Map<Key, Int> = {}\n}\n"
                .to_owned(),
        )
    }

    fn from_stav(_: HostValue) -> Result<Self, String> {
        Err("no function takes a `Site`".to_owned())
    }

    fn to_stav(self) -> Result<HostValue, String> {
        Ok(HostValue::Data(self.0))
    }
}

fn root() -> RootSpec {
    RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    )
}

fn program(source: &str) -> Result<Checked, Diagnostics> {
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    check(&Host::new(loader), &root())
}

fn checked(source: &str) -> Checked {
    program(source).unwrap_or_else(|errors| panic!("{source}\ndoes not check:\n{errors}"))
}

fn codes<T>(result: Result<T, Diagnostics>) -> Vec<&'static str> {
    result.err().map_or_else(Vec::new, |errors| {
        errors.iter().map(|e| e.diagnostic.code).collect()
    })
}

fn site(port: i64, tag: &str, key: &str) -> Value {
    Value::Map(vec![
        ("port".to_owned(), Value::Int(port)),
        (
            "tags".to_owned(),
            Value::List(vec![Value::Str(tag.to_owned())]),
        ),
        (
            "ports".to_owned(),
            Value::Map(vec![(key.to_owned(), Value::Int(1))]),
        ),
    ])
}

fn variant(name: &str, field: &str, value: Value) -> Value {
    Value::Variant {
        ty: "Pick".to_owned(),
        name: name.to_owned(),
        fields: Some(vec![(field.to_owned(), value)]),
    }
}

/// Builds a host whose module `ns/names` has the declarations of `NAMES` and
/// a function `find`, which returns `found`.
fn names(source: &str, found: Value) -> Host {
    let loader = MemoryLoader::new().with_file("app/main.stav", source);
    let mut builder = HostBuilder::new(loader);
    builder
        .module("ns/names")
        .source(NAMES)
        .ty::<Site>()
        .function("find", HostFn::new(move || Ok(Site(found.clone()))));
    builder.build().expect("the host is valid")
}

const READS: &str = "import \"ns/names\" as names\n\
                     struct Root { n: Int = names.site.port + len(names.sites), \
                     pick: names.Pick = names.pick }\n";

#[test]
fn a_host_value_holds_the_refinements_of_the_fields_inside_it() {
    let host = names(READS, Value::None);
    let checked = check(&host, &root()).expect("the program checks");
    let given = |name: &str, value: Value| {
        let values = HostValues::new().with("ns/names", name, value);
        codes(checked.eval_with(&Limits::default(), &values))
    };
    let bad = [site(0, "a", "a"), site(1, "", "a"), site(1, "a", "")];
    assert!(given("site", site(1, "a", "a")).is_empty());
    assert!(given("sites", Value::List(vec![site(1, "a", "a")])).is_empty());
    assert!(given("pick", variant("one", "site", site(1, "a", "a"))).is_empty());
    for bad in bad {
        assert_eq!(given("site", bad.clone()), ["E0803"], "{bad:?}");
        let sites = Value::List(vec![site(1, "a", "a"), bad.clone()]);
        assert_eq!(given("sites", sites), ["E0803"], "{bad:?}");
        let pick = variant("one", "site", bad.clone());
        assert_eq!(given("pick", pick), ["E0803"], "{bad:?}");
    }
    let ports = |port| variant("many", "ports", Value::List(vec![Value::Int(port)]));
    assert!(given("pick", ports(1)).is_empty());
    assert_eq!(given("pick", ports(0)), ["E0803"]);
}

#[test]
fn the_result_of_a_host_function_holds_the_refinements_of_its_fields() {
    let source = "import \"ns/names\" as names\nstruct Root { n: Int = names.find().port }\n";
    let result = |found: Value| {
        let checked = check(&names(source, found), &root()).expect("the program checks");
        codes(checked.eval(&Limits::default()))
    };
    assert!(result(site(1, "a", "a")).is_empty());
    assert_eq!(result(site(0, "a", "a")), ["E0803"]);
    assert_eq!(result(site(1, "a", "")), ["E0803"]);
}

#[test]
fn an_argument_from_the_host_holds_the_refinements_of_its_fields() {
    let checked = checked(
        "struct Site { port: Int where 1.. }\nstruct Root { n: Int = 0 }\n\
         fn port(sites: List<Site>) -> Int = len(sites)\n",
    );
    let program = checked
        .prepare(&Limits::default())
        .expect("the bindings evaluate");
    let port = program
        .function_dyn(
            "port",
            &Signature::new()
                .param(Param::Dynamic)
                .returns(Param::Dynamic),
        )
        .expect("`port` takes a list");
    let call = |port_given: i64| {
        let site = Value::Map(vec![("port".to_owned(), Value::Int(port_given))]);
        port.call(
            &CallOptions::default(),
            vec![Arg::Value(Value::List(vec![site]))],
        )
    };
    assert_eq!(call(1).expect("the port is in the range"), Value::Int(1));
    let errors = call(0).expect_err("the port is outside the range");
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0803");
}
