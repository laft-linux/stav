//! Checks arbitrary UTF-8 as a program and evaluates it when it checks,
//! with small limits, whole and with fields of the schema left opaque for
//! selected attributes. Evaluation must never panic and always terminate,
//! every diagnostic must point into its file, only supported values may render,
//! and evaluating twice must give the same result.
//! The module `program` says how the input is read.

#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use stav::{
    AttrPath, Checked, Evaluated, FieldName, Format, HostValues, ImportRoot, Limits, RootSpec,
    SourceSpan,
};

mod program;

fn points_into_its_file(evaluated: &Evaluated, span: SourceSpan) -> bool {
    let sources = evaluated.diagnostics([]);
    sources
        .source(span.file)
        .is_some_and(|text| text.get(span.span.range()).is_some())
}

fn run(checked: &Checked, limits: &Limits, paths: &[AttrPath]) -> String {
    match checked.eval_selected(limits, &HostValues::new(), paths) {
        Ok(evaluated) => {
            let canonical = evaluated.to_canonical_json();
            let has_bytes = canonical.is_err();
            let mut out = canonical.unwrap_or_else(|error| {
                assert!(matches!(
                    evaluated.value().at(&error.path),
                    Some(stav::Value::Bytes(_))
                ));
                error.to_string()
            });
            for format in [Format::Json, Format::Toml, Format::Yaml] {
                match evaluated.render(format) {
                    Ok(text) => {
                        assert!(!has_bytes);
                        out.push_str(&text);
                    }
                    Err(errors) => {
                        assert!(has_bytes || format == Format::Toml);
                        out.push_str(&errors.to_string());
                    }
                }
            }
            for key in [
                "n",
                "items",
                "list",
                "opt",
                "list.0",
                "pkgs.1",
                "d.a.0",
                "items.a.tags.0",
                "items.a.build.make.target",
                "items.a.build.cargo.features.0",
                "opt.build.cargo.features.1",
            ] {
                let path: AttrPath = key.parse().expect("the path parses");
                for span in evaluated.spans(&path) {
                    assert!(points_into_its_file(&evaluated, span));
                }
                let _ = evaluated.priority(&path);
                let _ = evaluated.value().at(&path);
            }
            for (text, path, _) in evaluated.symbol_paths("Pkg") {
                assert!(evaluated.value().at(path).is_some());
                for span in evaluated.spans(path) {
                    assert!(points_into_its_file(&evaluated, span));
                }
                out.push_str(&format!("{path} {text}"));
            }
            out
        }
        Err(errors) => {
            assert!(errors.has_errors());
            for item in errors.iter() {
                if let Some(file) = item.file {
                    let source = errors.source(file).expect("the file of an error exists");
                    assert!(source.get(item.diagnostic.span.range()).is_some());
                    for label in &item.diagnostic.labels {
                        let file = label.file.unwrap_or(file);
                        let source = errors.source(file).expect("the file of a label exists");
                        assert!(source.get(label.span.range()).is_some());
                    }
                }
            }
            errors.to_string()
        }
    }
}

fuzz_target!(|input: &str| {
    let host = program::host(input);
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let mut limits = Limits::default();
    limits.steps = 200_000;
    limits.value_bytes = 16 * 1024 * 1024;
    limits.string_bytes = 1024 * 1024;
    limits.collection_len = 100_000;
    let whole = [AttrPath::root()];
    if let Ok(checked) = stav::check(&host, &root) {
        let first = run(&checked, &limits, &whole);
        assert_eq!(first, run(&checked, &limits, &whole));
    }
    root.opaque = vec![
        FieldName::new("Item", "tags"),
        FieldName::new("Root", "opt"),
    ];
    let Ok(checked) = stav::check(&host, &root) else {
        return;
    };
    for paths in [
        &whole[..],
        &["n".parse().expect("the path parses")],
        &[
            "items".parse().expect("the path parses"),
            "opt".parse().expect("the path parses"),
        ],
    ] {
        let first = run(&checked, &limits, paths);
        assert_eq!(first, run(&checked, &limits, paths));
    }
});
