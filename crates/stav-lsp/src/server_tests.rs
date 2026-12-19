use std::fs;

use super::*;

#[test]
fn verified_program_names_preserve_the_open_document_in_every_root() {
    let dir = std::env::temp_dir().join(format!("stav-lsp-open-program-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    fs::create_dir(dir.join(".jj")).unwrap();
    let stored = dir.join("STAV.PKG.stav");
    let selected = dir.join("stav.pkg.stav");
    let uri = uri::from_path(&selected);
    fs::write(&stored, "").unwrap();
    fs::write(
        dir.join("host.stav"),
        "#! interface 1 stav 0.1.0\n#! root Config\nstruct Config { n: Int }\n",
    )
    .unwrap();
    let server = Server::new(Options {
        store: Some(Store::new(Vec::new(), dir.join("cache"))),
        ..Options::default()
    });
    for (text, includer, code) in [
        ("struct Root { n: Int }\nn = 1\nn = 2\n", "", "E0501"),
        ("let n: Int = false\n", "", "E0401"),
        ("#! host ./host.stav\nn = false\n", "", "E0401"),
        (
            "#! interface 1 stav 0.1.0\n#! library\n#! module app/a\nlet n: Int = false\n",
            "",
            "E0727",
        ),
        (
            "n = 1\nn = 2\n",
            "struct Root { n: Int }\ninclude \"./STAV.PKG.stav\"\n",
            "E0501",
        ),
        (
            "n = false\n",
            "#! host ./host.stav\ninclude \"./STAV.PKG.stav\"\n",
            "E0401",
        ),
        (
            "#! host ./host.stav\nn = false\n",
            "#! host ./host.stav\ninclude \"./STAV.PKG.stav\"\n",
            "E0401",
        ),
    ] {
        fs::write(dir.join("main.stav"), includer).unwrap();
        // Supply the result of filename selection so both spellings are
        // exercised even on a case-sensitive filesystem.
        let analysis = server.analysis_of(OpenProgram {
            stored: &stored,
            selected: &selected,
            uri: &uri,
            text,
        });
        let file = analysis.file.expect("the open buffer is part of the check");
        assert_eq!(analysis.checked.source(file), Some(text));
        assert!(analysis.checked.inputs().any(|(path, _)| path == stored));
        if includer.is_empty() {
            assert!(
                analysis
                    .checked
                    .files()
                    .any(|(id, name)| id == file && Path::new(name) == selected)
            );
        } else {
            assert!(
                analysis
                    .checked
                    .inputs()
                    .any(|(path, _)| path == dir.join("main.stav"))
            );
        }
        assert!(!analysis.checked.highlight(file).is_empty());
        let index = LineIndex::new(text, server.encoding);
        if code == "E0727" {
            assert_eq!(analysis.extra[0]["code"], code);
            assert_eq!(analysis.extra[0]["range"]["start"]["line"], 3);
        } else {
            let evaluated = analysis.checked.eval(&Limits::default()).err();
            let errors = analysis.checked.errors().or(evaluated.as_ref()).unwrap();
            let item = errors
                .iter()
                .find(|item| item.diagnostic.code == code)
                .unwrap();
            assert_eq!(item.file, Some(file));
            if code == "E0501" {
                let diagnostic = server.diagnostic(&analysis, file, &index, &item.diagnostic);
                let labels = diagnostic["relatedInformation"].as_array().unwrap();
                assert_eq!(labels.len(), 2);
                for (label, value) in labels.iter().zip(["1", "2"]) {
                    let start = text.find(value).unwrap();
                    assert_eq!(label["location"]["uri"], uri);
                    assert_eq!(
                        label["location"]["range"],
                        range(
                            &index,
                            Span {
                                start,
                                end: start + 1
                            }
                        )
                    );
                }
            }
        }
    }
    fs::remove_dir_all(dir).unwrap();
}
