//! Host callables that share a name with a UTF-8 conversion.

use stav::{
    Capability, Host, HostBuilder, HostFn, ImportRoot, Limits, MemoryLoader, RootSpec, SymbolType,
    Value, check,
};

fn root() -> RootSpec {
    RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    )
}

#[test]
fn bare_conversions_preserve_symbol_constructors() {
    for name in ["encodeUtf8", "decodeUtf8"] {
        let source = format!("struct Root {{ item: Key = {name}(\"token\") }}\n");
        let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", source.as_str()));
        host.symbols.push(SymbolType {
            name: "Key".to_owned(),
            words: false,
            strings: false,
            constructor: name.to_owned(),
            parse: |text| Ok(text.to_uppercase()),
            values: Vec::new(),
            complete: false,
            values_from: None,
        });
        let checked = check(&host, &root()).unwrap();
        let evaluated = checked.eval(&Limits::default()).unwrap();
        assert_eq!(
            evaluated.value().get("item"),
            Some(&Value::Symbol {
                ty: "Key".to_owned(),
                text: "TOKEN".to_owned()
            })
        );
        let file = checked
            .files()
            .find(|(id, _)| checked.source(*id) == Some(&source))
            .unwrap()
            .0;
        let offered = checked.complete(file, source.find(name).unwrap());
        let details: Vec<_> = offered
            .iter()
            .filter(|c| c.label == name)
            .map(|c| &c.detail)
            .collect();
        assert_eq!(details, [&format!("fn {name}(Str) -> Key")]);
    }
}

struct Buffer;

fn buffer_host(source: &str) -> Host {
    let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", source));
    builder
        .module("ns/buffers")
        .opaque::<Buffer>("Buffer")
        .function("open", HostFn::new(|| Ok(Capability::new(Buffer))))
        .method("encodeUtf8", HostFn::new(|_: Capability<Buffer>| Ok(11i64)))
        .method(
            "decodeUtf8",
            HostFn::new(|_: Capability<Buffer>, n: i64| Ok(n + 2)),
        );
    builder.build().expect("the buffer module is valid")
}

#[test]
fn conversions_dispatch_on_the_receiver_and_infer_builtin_inputs() {
    let host = buffer_host(
        r#"
import "ns/buffers" as buffers
fn read(b: buffers.Buffer) -> Int = b.decodeUtf8(5)
struct Root {
  first: Int = (if true { buffers.open() } else { fail("unused") }).encodeUtf8()
  second: Int = read(buffers.open())
  folded: Int = fold([1], buffers.open(), fn(b, n) = b).encodeUtf8()
  bytes: Bytes = (if false { fail("unused") } else { "ok" }).encodeUtf8()
  text: Str = match b"ok".decodeUtf8() { ok(value) => value, err(error) => fail(error) }
}
"#,
    );
    let checked = check(&host, &root()).unwrap();
    let evaluated = checked.eval(&Limits::default()).unwrap();
    assert_eq!(evaluated.value().get("first"), Some(&Value::Int(11)));
    assert_eq!(evaluated.value().get("second"), Some(&Value::Int(7)));
    assert_eq!(evaluated.value().get("folded"), Some(&Value::Int(11)));
    assert_eq!(
        evaluated.value().get("text"),
        Some(&Value::Str("ok".to_owned()))
    );
    assert_eq!(
        evaluated.value().get("bytes"),
        Some(&Value::Bytes(b"ok".to_vec()))
    );
}

#[test]
fn wrong_method_arity_checks_the_receiver_once() {
    let source = r#"
import "ns/buffers" as buffers
struct Root { bad: Int = (if unknown { buffers.open() } else { buffers.open() }).decodeUtf8() }
"#;
    let diagnostics = check(&buffer_host(source), &root()).unwrap_err();
    let errors: Vec<_> = diagnostics
        .iter()
        .map(|d| (d.diagnostic.code, &source[d.diagnostic.span.range()]))
        .collect();
    assert_eq!(
        errors,
        [
            (
                "E0444",
                "(if unknown { buffers.open() } else { buffers.open() }).decodeUtf8()"
            ),
            ("E0302", "unknown"),
        ]
    );
}
