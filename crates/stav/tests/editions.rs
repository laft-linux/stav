//! Reads the edition directive of source files through the public API: the
//! edition of a text, the check of a program and the formatter.

use stav::{
    Diagnostics, Edition, Host, HostRef, ImportRoot, Limits, MemoryLoader, RootSpec, analyze,
    check, edition, format, host_directive,
};

const SCHEMA: &str = "struct Root { x: Int = 0 }\n";

fn program(main: &str) -> (Host, RootSpec) {
    let loader = MemoryLoader::new()
        .with_file("app/schema.stav", SCHEMA)
        .with_file("app/main.stav", main);
    let root = RootSpec::new(
        "Root",
        vec!["app/schema.stav".into(), "app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    (Host::new(loader), root)
}

fn canonical(main: &str) -> Result<String, Diagnostics> {
    let (host, root) = program(main);
    let evaluated = check(&host, &root)?.eval(&Limits::default())?;
    Ok(evaluated
        .to_canonical_json()
        .expect("the value renders as canonical JSON"))
}

fn check_codes(main: &str) -> Vec<&'static str> {
    let (host, root) = program(main);
    match check(&host, &root) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(|d| d.diagnostic.code).collect(),
    }
}

/// Checks a program of `files` whose entry is `app/main.stav`, and returns
/// the code and message of every diagnostic, or the canonical JSON of its
/// value.
fn outcome(files: &[(&str, &str)], unique_attributes: bool) -> Result<String, Vec<String>> {
    let loader = files
        .iter()
        .fold(MemoryLoader::new(), |loader, (path, text)| {
            loader.with_file(path, *text)
        });
    let mut root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    root.unique_attributes = unique_attributes;
    let checked = check(&Host::new(loader), &root);
    let evaluated = checked.and_then(|checked| checked.eval(&Limits::default()));
    match evaluated {
        Ok(evaluated) => Ok(evaluated
            .to_canonical_json()
            .expect("the value renders as canonical JSON")),
        Err(errors) => Err(errors
            .iter()
            .map(|d| format!("{}: {}", d.diagnostic.code, d.diagnostic.message))
            .collect()),
    }
}

fn edition_code(text: &str) -> &'static str {
    edition(text).expect_err("the directive is refused").code
}

#[test]
fn a_file_without_the_directive_is_of_the_first_edition() {
    assert_eq!(edition(""), Ok(Edition::FIRST));
    assert_eq!(edition("# a comment\nx = 1\n"), Ok(Edition::FIRST));
    assert_eq!(Edition::FIRST.number(), 1);
    assert_eq!(Edition::new(1), Some(Edition::FIRST));
}

#[test]
fn the_first_edition_directive_keeps_the_meaning_of_the_file() {
    let plain = "x = 1\n";
    let declared = "# a comment\n\n#! edition 1\nx = 1\n";
    assert_eq!(edition(declared), Ok(Edition::FIRST));
    assert_eq!(
        canonical(declared).expect("the file checks"),
        canonical(plain).expect("the file checks"),
    );
}

#[test]
fn malformed_repeated_and_misplaced_directives_are_refused() {
    for text in [
        "#! edition\n",
        "#! edition two\n",
        "#! edition 02\n",
        "#! edition +1\n",
        "#! edition 1 2\n",
        "#! edition 1\n#! edition 1\n",
        "x = 1\n#! edition 1\n",
    ] {
        assert_eq!(edition_code(text), "E0730", "{text:?}");
        assert_eq!(check_codes(text), ["E0730"], "{text:?}");
    }
}

#[test]
fn editions_that_the_release_does_not_read_are_refused() {
    for text in ["#! edition 0\nx = 1\n", "#! edition 99\nx = 1\n"] {
        let error = edition(text).expect_err("the edition is refused");
        assert_eq!(error.code, "E0731", "{text:?}");
        assert!(error.message.contains("edition 1"), "{}", error.message);
        assert_eq!(check_codes(text), ["E0731"], "{text:?}");
    }
}

#[test]
fn lines_that_only_resemble_the_directive_are_comments() {
    for text in [
        "#! editionx 1\nx = 1\n",
        "#! editions 1 2\nx = 1\n",
        "let s = \"\"\"\n#! edition 99\n\"\"\"\nx = 1\n",
    ] {
        assert_eq!(edition(text), Ok(Edition::FIRST), "{text:?}");
        assert!(canonical(text).is_ok(), "{text:?}");
    }
}

#[test]
fn a_blank_crlf_line_keeps_the_host_directive_among_the_leading_lines() {
    let directive = host_directive("# c\r\n\r\n#! host app\r\nx = 1\r\n")
        .expect("the host directive is read")
        .expect("the file names a host");
    assert_eq!(directive.reference, HostRef::Name("app"));
}

#[test]
fn the_host_and_edition_directives_read_in_either_order() {
    let without = host_directive("#! host app\nx = 1\n").expect("the host directive is read");
    for text in [
        "#! host app\n#! edition 1\nx = 1\n",
        "#! edition 1\n#! host app\nx = 1\n",
    ] {
        assert_eq!(edition(text), Ok(Edition::FIRST), "{text:?}");
        let with = host_directive(text).expect("the host directive is read");
        assert_eq!(
            with.map(|d| d.reference),
            without.map(|d| d.reference),
            "{text:?}",
        );
    }
}

#[test]
fn the_formatter_keeps_the_directive_and_refuses_unread_editions() {
    let source = "# a comment\n#! edition 1\n\nx = 1\n";
    assert_eq!(format(source).as_deref(), Ok(source));
    let errors = format("#! edition 99\nx = 1\n").expect_err("the edition is refused");
    let codes: Vec<&str> = errors.iter().map(|d| d.code).collect();
    assert_eq!(codes, ["E0731"]);
}

#[test]
fn the_check_gives_the_edition_of_every_file() {
    let (host, root) = program("#! edition 1\nx = 1\n");
    let checked = check(&host, &root).expect("the program checks");
    let files: Vec<_> = checked.files().map(|(file, _)| file).collect();
    assert_eq!(files.len(), 2);
    for file in files {
        assert_eq!(checked.edition(file), Some(Edition::FIRST));
    }

    let loader = MemoryLoader::new()
        .with_file("app/schema.stav", SCHEMA)
        .with_file(
            "app/main.stav",
            "import \"./lib.stav\" as lib\nx = lib.one\n",
        )
        .with_file("app/lib.stav", "let one = 1\n");
    let larger = RootSpec::new(
        "Root",
        vec!["app/schema.stav".into(), "app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let larger = check(&Host::new(loader), &larger).expect("the program checks");
    let (beyond, _) = larger.files().last().expect("the program has files");
    assert_eq!(larger.edition(beyond), Some(Edition::FIRST));
    assert_eq!(checked.edition(beyond), None);
}

#[test]
fn formatting_keeps_the_meaning_of_indented_directives() {
    for text in [
        "  #! edition 99\nstruct Root { x: Int = 0 }\nx = 1\n",
        "struct Root { x: Int = 0 }\nx = 1\n  #! edition 1\n",
        "\t#! edition 1\n\t#! edition 1\nstruct Root { x: Int = 0 }\n",
        "  #! edition 1\nstruct Root { x: Int = 0 }\nx = 1\n",
        "\t#! host app\n  #! edition 1\nstruct Root { x: Int = 0 }\n",
        "struct Root { x: Int = 0 }\nx = 1 #! edition 1\n",
        "struct Root { #! edition 1\n  x: Int = 0\n}\n",
        "struct Root {\n  x: Int = 0 #! edition 1\n}\n",
        "struct Root { x: List<Int> = [] }\nx = [ #! edition 1\n  1,\n]\n",
        "struct Root { x: List<Int> = [] }\nx = [\n  1, #! edition 1\n  2,\n]\n",
        "type A =\n  #! edition 1\n  Int\nstruct Root { x: A = 0 }\n",
        "struct Root { x: Int = 0 }\nx = 1 #! host app\n",
        "struct Root { x: Int = 0 }\nx = 1\n    #! host app\n",
    ] {
        let formatted = format(text).unwrap_or_else(|_| text.to_owned());
        assert_eq!(
            outcome(&[("app/main.stav", &formatted)], false),
            outcome(&[("app/main.stav", text)], false),
            "{text:?} formats as {formatted:?}",
        );
        assert_eq!(
            edition(&formatted).map_err(|d| d.message),
            edition(text).map_err(|d| d.message),
            "{text:?} formats as {formatted:?}",
        );
        assert_eq!(
            host_directive(&formatted)
                .map(|d| d.map(|d| d.reference))
                .map_err(|d| d.message),
            host_directive(text)
                .map(|d| d.map(|d| d.reference))
                .map_err(|d| d.message),
            "{text:?} formats as {formatted:?}",
        );
    }
    let dedented = format("  #! edition 1\nx = 1\n").expect("the file formats");
    assert_eq!(dedented, "#! edition 1\nx = 1\n");
}

#[test]
fn an_unreadable_module_is_not_checked_further() {
    let entry = "import \"./lib.stav\" as lib\nstruct Root { x: Int = 0 }\nx = lib.one\n";
    let result = outcome(
        &[
            ("app/main.stav", entry),
            ("app/lib.stav", "#! edition 99\nlet one = 1\nx = 2\n"),
        ],
        false,
    );
    assert_eq!(
        result,
        Err(vec![
            "E0731: this release of Stav reads only edition 1, not edition 99".to_owned()
        ])
    );
}

#[test]
fn an_unreadable_file_follows_no_import_or_part_file() {
    for main in [
        "#! edition 99\nimport \"./missing.stav\" as q\n",
        "#! edition 99\nstruct Root { x: Int = 0 }\ninclude \"./missing.stav\"\n",
    ] {
        let codes: Vec<String> = outcome(&[("app/main.stav", main)], false)
            .expect_err("the edition is refused")
            .into_iter()
            .map(|d| d[..5].to_owned())
            .collect();
        assert_eq!(codes, ["E0731"], "{main:?}");
    }
}

#[test]
fn an_unreadable_file_reports_no_repeated_attribute() {
    let main = "#! edition 99\nstruct Root { x: Int = 0 }\nx = 1\nx = 2\n";
    let codes: Vec<String> = outcome(&[("app/main.stav", main)], true)
        .expect_err("the edition is refused")
        .into_iter()
        .map(|d| d[..5].to_owned())
        .collect();
    assert_eq!(codes, ["E0731"]);
}

#[test]
fn analysis_gives_no_edition_for_an_unreadable_file() {
    let loader = MemoryLoader::new().with_file("app/main.stav", "#! edition 99\nx = 1\n");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let analyzed = analyze(&Host::new(loader), &root);
    let (file, _) = analyzed.files().next().expect("the entry is loaded");
    assert_eq!(analyzed.edition(file), None);
}
