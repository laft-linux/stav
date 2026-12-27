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
    let (captured, errors) =
        load(&host, &spec, &Watch::never()).expect("nothing stops this loader");
    assert!(errors.is_empty());
    let entry = File {
        name: "app/out.stav".into(),
        origin: Origin::Path {
            root: 0,
            rel: RelPath::new("out.stav").unwrap(),
        },
        role: Role::Entry,
        parsed: crate::parse("import \"./extra.stav\" as extra"),
        proposals: Vec::new(),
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

#[test]
fn entry_load_errors_use_the_display_path_without_a_source_label() {
    let stored = Path::new("app").join("STAV.PKG.stav");
    let selected = Path::new("app").join("stav.pkg.stav");
    let mut spec = RootSpec::library(vec![stored.clone()], vec![ImportRoot::new("app")]);
    spec.entry_display_paths
        .insert(stored.clone(), selected.clone());
    for (loader, code, reason) in [
        (MemoryLoader::new(), "E0701", "does not exist"),
        (
            MemoryLoader::new().with_file(stored, " ".repeat(MAX_SOURCE_LEN + 1)),
            "E0706",
            "is larger than 4 MiB",
        ),
    ] {
        let errors = crate::check(&Host::new(loader), &spec).unwrap_err();
        let items: Vec<_> = errors.iter().collect();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].file, None);
        assert_eq!(items[0].diagnostic.code, code);
        assert_eq!(
            items[0].diagnostic.message,
            format!("`{}` {reason}", selected.display())
        );
    }
}

#[test]
fn entry_display_paths_preserve_imports_and_input_paths() {
    let dir = Path::new("app");
    let stored = dir.join("STAV.PKG.stav");
    let selected = dir.join("stav.pkg.stav");
    let module = dir.join("demo.config.stav");
    let loader = MemoryLoader::new()
        .with_file(
            &stored,
            "import \"./demo.config.stav\" as demo\nlet n = demo.n",
        )
        .with_file(&module, "let n = 1");
    let mut spec = RootSpec::library(vec![stored.clone()], vec![ImportRoot::new(dir)]);
    spec.entry_display_paths
        .insert(stored.clone(), selected.clone());
    let checked = crate::check(&Host::new(loader), &spec).unwrap();
    let names: Vec<_> = checked.files().map(|(_, name)| Path::new(name)).collect();
    assert_eq!(names, [selected.as_path(), module.as_path()]);
    let inputs: Vec<_> = checked.inputs().map(|(path, _)| path).collect();
    assert_eq!(inputs, [stored.as_path(), module.as_path()]);
}

#[test]
fn lock_entries_use_their_normalized_origin_and_keep_the_display_path() {
    for name in ["stav.lock", "stav.lock.stav", "lock.stav", "pkg.stav"] {
        let path = Path::new("app").join(name);
        let mut spec = RootSpec::library(vec![path.join("sub/..")], vec![ImportRoot::new("app")]);
        spec.entry_display_paths
            .insert(spec.entries[0].clone(), "editor/input.stav".into());
        let host = Host::new(MemoryLoader::new().with_file(&path, "let x = 1"));
        let result = crate::check(&host, &spec);
        if name.starts_with("stav.") {
            let errors = result.unwrap_err();
            let diagnostic = &errors.iter().next().unwrap().diagnostic;
            assert_eq!(diagnostic.code, "E0704");
            assert!(diagnostic.message.contains("editor/input.stav"));
            assert!(diagnostic.message.contains("package lock"));
        } else {
            result.unwrap();
        }
    }
}
