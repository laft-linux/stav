use super::*;
use crate::MemoryLoader;

#[test]
fn verification_refuses_an_import_absent_from_the_checked_program() {
    let host = Host::new(
        MemoryLoader::new()
            .with_file("app/extra.stav", "let n = 1")
            .with_file("app/in.stav", "struct Root {}"),
    );
    let spec = RootSpec::new(
        "Root",
        vec!["app/in.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let (captured, errors) = load(&host, &spec);
    assert!(errors.is_empty());
    let entry = File {
        name: "app/out.stav".into(),
        origin: Origin::Path {
            root: 0,
            rel: RelPath::new("out.stav").unwrap(),
        },
        role: Role::Entry,
        parsed: parse("import \"./extra.stav\" as extra"),
        imports: Vec::new(),
        includes: BTreeMap::new(),
    };
    let (_, errors) = load_captured_entry(&host, &spec, entry, &captured);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].diagnostic.code, "E0807");
    assert_eq!(
        errors[0].diagnostic.message,
        "the checked schema did not capture `extra.stav`"
    );
}
