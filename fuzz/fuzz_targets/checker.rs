//! Checks arbitrary UTF-8 as a program of several files, also with the
//! fields `Root.a` and `S.x` left opaque and then with unique attributes
//! required, and checks that checking never
//! panics, that every diagnostic points into its file, that checking
//! twice gives the same result, that highlighting gives tokens of the
//! file in order without overlap, that a check may stop anywhere, that every
//! name belongs to a
//! declaration in a file, that the edits of a rename point into their files,
//! and that the edits of a fix can be applied to them.
//!
//! The input is split at lines `#-` into the entry file, a file that the
//! entry may import or include as `./lib.stav`, the module `std/lib` and
//! host module `ns/lib`, and a prelude file.

#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use stav::{FieldName, Host, HostModule, ImportRoot, MemoryLoader, RootSpec, Source, SymbolType};

fn accept(text: &str) -> Result<String, String> {
    Ok(text.to_owned())
}

fn host(input: &str) -> Host {
    let mut parts = input.splitn(4, "\n#-\n");
    let main = parts.next().unwrap_or_default();
    let lib = parts.next().unwrap_or_default();
    let module = parts.next().unwrap_or_default();
    let prelude = parts.next();
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file("app/lib.stav", lib)
        .with_std("lib", module);
    let mut host = Host::new(loader);
    host.prelude = prelude
        .map(|text| vec![Source::new("prelude.stav", text)])
        .unwrap_or_default();
    host.host_modules = vec![HostModule {
        path: "ns/lib".to_owned(),
        source: module.to_owned(),
    }];
    host.symbols = vec![SymbolType {
        name: "Pkg".to_owned(),
        words: true,
        strings: false,
        constructor: "pkg".to_owned(),
        parse: accept,
        values: Vec::new(),
        complete: false,
        values_from: None,
    }];
    host
}

fn run(host: &Host, root: &RootSpec) -> String {
    match stav::check(host, root) {
        Ok(checked) => {
            let _ = checked.schema();
            let warnings = checked.warnings();
            for item in warnings.iter() {
                if let Some(file) = item.file {
                    let source = warnings.source(file).expect("the file of a warning exists");
                    assert!(source.get(item.diagnostic.span.range()).is_some());
                }
            }
            format!("{}{warnings}", checked.summary())
        }
        Err(errors) => {
            assert!(errors.has_errors());
            for item in errors.iter() {
                if let Some(file) = item.file {
                    let source = errors.source(file).expect("the file of an error exists");
                    assert!(source.get(item.diagnostic.span.range()).is_some());
                }
            }
            errors.to_string()
        }
    }
}

/// Describes `node` and every node below it, which must never panic.
fn describe_all(analyzed: &stav::Checked, node: stav::SyntaxNode<'_>) {
    let _ = analyzed.describe(node);
    for child in node.children() {
        describe_all(analyzed, child);
    }
}

fuzz_target!(|input: &str| {
    let host = host(input);
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let first = run(&host, &root);
    assert_eq!(first, run(&host, &root));
    root.opaque = vec![FieldName::new("Root", "a"), FieldName::new("S", "x")];
    let first = run(&host, &root);
    assert_eq!(first, run(&host, &root));
    // Such a check has to end, and nothing else is known about it.
    let places = input.len().max(1);
    for place in [
        input.bytes().map(usize::from).sum::<usize>() % places,
        places,
    ] {
        let _ = stav::check_stopping_at(&host, &root, place);
    }
    root.unique_attributes = true;
    let first = run(&host, &root);
    assert_eq!(first, run(&host, &root));
    let analyzed = stav::analyze(&host, &root);
    for (file, _) in analyzed.files() {
        let tree = analyzed.syntax(file).expect("every file has a tree");
        describe_all(&analyzed, tree);
        let len = tree.span().end;
        let past = [len + 1, usize::MAX];
        for offset in (0..=len).step_by((len / 64).max(1)).chain(past) {
            let _ = analyzed.complete(file, offset);
            if let Some(found) = analyzed.signature(file, offset) {
                assert!(
                    found
                        .active
                        .is_none_or(|index| index < found.parameters.len())
                );
                let label = |span: &stav::Span| found.label.get(span.range()).is_some();
                assert!(found.parameters.iter().all(label));
            }
        }
        let mut end = 0;
        for highlight in analyzed.highlight(file) {
            assert!(highlight.span.start >= end && highlight.span.end <= len);
            end = highlight.span.end;
        }
        for found in analyzed.occurrences(file) {
            let declaration = found.declaration;
            let declared = analyzed.source(declaration.file);
            assert!(declared.is_some_and(|text| text.get(declaration.span.range()).is_some()));
            assert!(tree.text().get(found.span.range()).is_some());
        }
        // A rename checks the program again, so only a few are tried.
        let declarations = analyzed
            .occurrences(file)
            .into_iter()
            .map(|f| f.declaration);
        for declaration in declarations.step_by(16).take(4) {
            for edit in analyzed.rename(declaration, "Fresh").unwrap_or_default() {
                let edited = analyzed.source(edit.file).expect("the file has a source");
                assert!(edited.get(edit.span.range()).is_some());
            }
        }
    }
    // A fix checks the program again too.
    for fix in analyzed.fixes_of(0..4) {
        let mut last = None;
        for edit in &fix.edits {
            let edited = analyzed.source(edit.file).expect("the file has a source");
            assert!(edited.get(edit.span.range()).is_some());
            assert!(last.is_none_or(|last| last <= (edit.file, edit.span.start)));
            last = Some((edit.file, edit.span.end));
        }
    }
});
