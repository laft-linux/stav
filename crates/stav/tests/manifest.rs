//! The package manifest.

use stav::manifest;

fn codes(errors: &stav::Diagnostics) -> Vec<&str> {
    errors.iter().map(|error| error.diagnostic.code).collect()
}

#[test]
fn a_manifest_is_checked_and_read() {
    let source = "name = \"issue-links\"\nversion = \"0.3.0\"\n\ndeps.markdown.url = \"https://example.com/stav-markdown.tar.gz\"\n";
    let manifest = manifest::check(source).expect("the manifest checks");
    assert_eq!(manifest.name, "issue-links");
    assert_eq!(manifest.version, "0.3.0");
    assert_eq!(
        manifest.deps.get("markdown").and_then(manifest::Dep::url),
        Some("https://example.com/stav-markdown.tar.gz")
    );
}

#[test]
fn a_manifest_without_dependencies_is_empty() {
    let source = "name = \"issue-links\"\nversion = \"0.3.0\"\n";
    let manifest = manifest::check(source).expect("the manifest checks");
    assert!(manifest.deps.is_empty());
}

#[test]
fn a_map_literal_manifest_is_read() {
    let source = "name = \"issue-links\"\nversion = \"0.3.0\"\n\ndeps = { markdown = { url = \"https://example.com/stav-markdown.tar.xz\" } }\n";
    let manifest = manifest::check(source).expect("the manifest checks");
    assert_eq!(
        manifest.deps.get("markdown").and_then(manifest::Dep::url),
        Some("https://example.com/stav-markdown.tar.xz")
    );
}

#[test]
fn a_function_in_a_manifest_is_e0724() {
    let errors = manifest::check("name = \"x\"\nversion = \"1.0.0\"\n\nfn f() -> Int = 0\n")
        .expect_err("a manifest holds no function");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn an_import_in_a_manifest_is_e0724() {
    let errors =
        manifest::check("import \"./other.stav\" as other\nname = \"x\"\nversion = \"1.0.0\"\n")
            .expect_err("a manifest holds no import");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn a_let_in_a_manifest_is_e0724() {
    let errors = manifest::check("let name = \"x\"\nversion = \"1.0.0\"\n")
        .expect_err("a manifest holds no let");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn a_non_literal_value_is_e0724() {
    let errors = manifest::check(
        "name = \"x\"\nversion = \"1.0.0\"\ndeps.a.url = \"https://e.com/a.tar.gz\" + \"\"\n",
    )
    .expect_err("a manifest holds only literal values");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn self_in_a_manifest_is_e0724() {
    let errors = manifest::check("name = \"x\"\nversion = self.name\n")
        .expect_err("a manifest cannot read self");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn a_dependency_name_outside_the_pattern_is_e0724() {
    let errors = manifest::check(
        "name = \"x\"\nversion = \"1.0.0\"\ndeps.\"../x\".url = \"https://e.com/x.tar.gz\"\n",
    )
    .expect_err("the dependency name is bad");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn a_dependency_url_that_is_not_https_is_e0724() {
    let errors = manifest::check(
        "name = \"x\"\nversion = \"1.0.0\"\ndeps.a.url = \"http://e.com/a.tar.gz\"\n",
    )
    .expect_err("the URL is not https");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn a_dependency_url_that_is_not_an_archive_is_e0724() {
    let errors = manifest::check(
        "name = \"x\"\nversion = \"1.0.0\"\ndeps.a.url = \"https://e.com/a.zip\"\n",
    )
    .expect_err("the URL is not an archive");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn a_package_name_outside_the_pattern_is_e0803() {
    let errors = manifest::check("name = \"X\"\nversion = \"1.0.0\"\n")
        .expect_err("the package name is bad");
    assert_eq!(codes(&errors), ["E0803"], "{errors}");
}

#[test]
fn a_missing_version_is_e0801() {
    let errors = manifest::check("name = \"x\"\n").expect_err("the version is required");
    assert_eq!(codes(&errors), ["E0801"], "{errors}");
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.help.as_deref(),
        Some("set the required fields in the manifest")
    );
}

#[test]
fn manifest_conflicts_suggest_keeping_one_value() {
    for (source, extra) in [
        ("name = \"a\"\nversion = \"1\"\n", "version = \"2\""),
        (
            "name = \"a\"\nversion = \"1\"\ndeps.b.url = \"https://e.com/b.tar.gz\"\n",
            "deps = { b = { url = \"https://e.com/b.tar.xz\" } }",
        ),
    ] {
        let path = "lib/stav.pkg.stav";
        let errors = manifest::check_package(path, &format!("{source}{extra}\n"))
            .expect_err("the values conflict");
        assert_eq!(codes(&errors), ["E0501"], "{errors}");
        let item = errors.iter().next().unwrap();
        assert_eq!(errors.file_name(item.file.unwrap()), Some(path));
        assert_eq!(
            item.diagnostic.help.as_deref(),
            Some("keep a single value for the conflicting field")
        );
        manifest::check_package(path, source).expect("keeping one value resolves the conflict");
    }
}

#[test]
fn invalid_manifest_literals_suggest_a_value_of_the_required_type() {
    for (value, code) in [("none", "E0401"), ("[[[]]]", "E0430")] {
        let errors = manifest::check(&format!("name = \"a\"\nversion = {value}\n"))
            .expect_err("the version needs a string");
        let item = errors
            .iter()
            .find(|item| item.diagnostic.code == code)
            .expect(value);
        assert_eq!(
            item.diagnostic.help.as_deref(),
            Some("use a literal value of the type required by the manifest field"),
            "{errors}"
        );
    }
}

#[test]
fn a_dependency_by_path_is_read() {
    let source = "name = \"site\"\nversion = \"1.0.0\"\n\ndeps.greet.path = \"../greet\"\n";
    let manifest = manifest::check(source).expect("the manifest checks");
    assert_eq!(
        manifest.deps.get("greet"),
        Some(&manifest::Dep::Path("../greet".to_owned()))
    );
    assert_eq!(manifest.deps["greet"].path(), Some("../greet"));
    assert_eq!(manifest.deps["greet"].url(), None);
    assert_eq!(
        manifest::check(
            "name = \"x\"\nversion = \"1.0.0\"\n\ndeps.a.url = \"https://e.com/a.tar.gz\"\n"
        )
        .expect("the manifest checks")
        .deps["a"]
            .url(),
        Some("https://e.com/a.tar.gz")
    );
}

#[test]
fn a_dependency_without_a_url_or_a_path_is_e0724() {
    for declaration in ["deps.a = {}", "deps.a.url = \"\"", "deps.a.path = \"\""] {
        let source = format!("name = \"x\"\nversion = \"1.0.0\"\n\n{declaration}\n");
        let errors = manifest::check(&source).expect_err("neither is set");
        assert_eq!(codes(&errors), ["E0724"], "{declaration}: {errors}");
        assert!(
            errors
                .iter()
                .any(|error| error.diagnostic.message.contains("`a`")),
            "{errors}"
        );
    }
}

#[test]
fn a_dependency_with_a_url_and_a_path_is_e0724() {
    let errors = manifest::check(
        "name = \"x\"\nversion = \"1.0.0\"\n\ndeps.a.url = \"https://e.com/a.tar.gz\"\ndeps.a.path = \"../a\"\n",
    )
    .expect_err("both are set");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
    assert!(
        errors
            .iter()
            .any(|error| error.diagnostic.message.contains("`a`")),
        "{errors}"
    );
}

#[test]
fn a_path_dependency_in_a_package_is_e0726() {
    let source = "name = \"a\"\nversion = \"1.0.0\"\n\ndeps.b.path = \"../b\"\n";
    let errors = manifest::check_package("vendor/a/stav.pkg.stav", source)
        .expect_err("a package names no path");
    assert_eq!(codes(&errors), ["E0726"], "{errors}");
    let error = &errors.iter().next().expect("one error").diagnostic;
    assert!(
        error.message.contains("`a` depends on `b` by path"),
        "{errors}"
    );
    assert!(error.help.is_some(), "{errors}");
    assert_eq!(&source[error.span.range()], "\"../b\"");
    let item = errors.iter().next().expect("one item");
    let file = item.file.expect("the error has a file");
    assert_eq!(
        errors.files().find(|(id, _)| *id == file),
        Some((file, "vendor/a/stav.pkg.stav"))
    );
    manifest::check(source).expect("the root manifest may declare a path");
    manifest::check_package(
        "vendor/a/stav.pkg.stav",
        "name = \"a\"\nversion = \"1.0.0\"\n\ndeps.b.url = \"https://e.com/b.tar.gz\"\n",
    )
    .expect("a package may declare a URL");
}

#[test]
fn an_import_after_an_attribute_is_e0724() {
    let errors =
        manifest::check("name = \"x\"\nversion = \"1.0.0\"\n\nimport \"./other.stav\" as other\n")
            .expect_err("a manifest holds no import");
    assert_eq!(
        errors.iter().next().map(|e| e.diagnostic.code),
        Some("E0724"),
        "{errors}"
    );
}

#[test]
fn a_nested_non_literal_is_e0724() {
    let errors = manifest::check(
        "name = \"x\"\nversion = \"1.0.0\"\n\ndeps = { a = { url = \"https://e.com/a.tar.gz\" }, b = 1 + 2 }\n",
    )
    .expect_err("a manifest holds only literal values");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn an_interpolated_value_is_e0724() {
    let errors = manifest::check("name = \"x\"\nversion = \"#{1}\"\n")
        .expect_err("a manifest holds only literal values");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn an_interpolated_key_is_e0724() {
    let errors = manifest::check(
        "name = \"x\"\nversion = \"1.0.0\"\n\ndeps = { \"#{1}\" = { url = \"https://e.com/a.tar.gz\" } }\n",
    )
    .expect_err("a manifest holds only literal values");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
}

#[test]
fn a_dependency_name_boundary_is_enforced() {
    let long = "a".repeat(65);
    let errors = manifest::check(&format!(
        "name = \"x\"\nversion = \"1.0.0\"\n\ndeps.{long}.url = \"https://e.com/a.tar.gz\"\n"
    ))
    .expect_err("the name is too long");
    assert_eq!(codes(&errors), ["E0724"], "{errors}");
    let upper = manifest::check(
        "name = \"x\"\nversion = \"1.0.0\"\n\ndeps.Up.url = \"https://e.com/a.tar.gz\"\n",
    )
    .expect_err("the name is uppercase");
    assert_eq!(codes(&upper), ["E0724"], "{upper}");
}

#[test]
fn a_fragment_and_a_query_keep_the_archive_url() {
    for url in ["https://e.com/a.tar.gz#v1", "https://e.com/a.tar.xz?raw=1"] {
        let source = format!("name = \"x\"\nversion = \"1.0.0\"\n\ndeps.a.url = \"{url}\"\n");
        let manifest = manifest::check(&source).expect("the archive URL is valid");
        assert_eq!(
            manifest.deps.get("a").and_then(manifest::Dep::url),
            Some(url)
        );
    }
}

#[test]
fn a_syntax_error_is_reported() {
    assert!(manifest::check("name = \"x\"\nversion =\n").is_err());
}

#[test]
fn an_unread_edition_hides_the_content_errors_of_a_manifest() {
    let errors = manifest::check("#! edition 99\nname = foo()\nversion = \"1.0.0\"\n")
        .expect_err("the edition is not read");
    assert_eq!(codes(&errors), ["E0731"]);
}

#[test]
fn a_dependency_error_names_the_key_and_the_url() {
    let source =
        "name = \"x\"\nversion = \"1.0.0\"\n\ndeps.\"../x\".url = \"https://e.com/a.zip\"\n";
    let errors = manifest::check(source).expect_err("both parts are bad");
    let key = errors
        .iter()
        .find(|error| &source[error.diagnostic.span.range()] == "\"../x\"")
        .expect("the key is named");
    assert_eq!(key.diagnostic.code, "E0724");
    assert!(
        errors.iter().any(|error| error.diagnostic.code == "E0724"),
        "{errors}"
    );
}

#[test]
fn dependency_errors_point_to_the_assignment_for_that_dependency() {
    for (body, code) in [
        ("deps.foo.url = «\"app\"»", "E0724"),
        (
            "deps.name.path = \"app\"\ndeps.foo.url = «\"app\"»",
            "E0724",
        ),
        ("deps.«name» = {}", "E0724"),
        ("deps = { «version» = {} }", "E0724"),
        (
            "deps.a.path = \"app\"\ndeps.«path» = { path = \"x\", url = \"y\" }",
            "E0724",
        ),
        ("deps = { name = { url = («\"app\"») } }", "E0724"),
        ("deps.name = Dep { url = «r\"app\"» }", "E0724"),
        (
            "deps.foo.path = \"bad.key\"\ndeps = { «\"bad.key\"» = {} }",
            "E0724",
        ),
        ("deps.name.path = «\"app\"»", "E0726"),
        ("deps = { name = { path = «\"app\"» } }", "E0726"),
    ] {
        let marked = format!("name = \"app\"\nversion = \"1\"\n{body}\n");
        let (before, rest) = marked.split_once('«').unwrap();
        let (expected, after) = rest.split_once('»').unwrap();
        let source = format!("{before}{expected}{after}");
        let file = "test/stav.pkg.stav";
        let errors = if code == "E0726" {
            manifest::check_package(file, &source)
        } else {
            manifest::check_root(file, &source)
        }
        .expect_err(body);
        assert_eq!(codes(&errors), [code], "{body}: {errors}");
        let error = errors.iter().next().unwrap();
        assert_eq!(errors.file_name(error.file.unwrap()), Some(file));
        assert_eq!(
            error.diagnostic.span.range(),
            before.len()..before.len() + expected.len(),
            "{body}: {errors}"
        );
    }
}

#[test]
fn equal_invalid_urls_in_different_dependencies_have_distinct_spans() {
    let source =
        "name = \"app\"\nversion = \"1\"\ndeps.a.url = \"bad\"\ndeps.b = { url = \"bad\" }";
    let errors = manifest::check(source).expect_err("both URLs are invalid");
    assert_eq!(codes(&errors), ["E0724", "E0724"]);
    for (item, (offset, text)) in errors.iter().zip(source.match_indices("\"bad\"")) {
        assert_eq!(item.diagnostic.span.range(), offset..offset + text.len());
    }
}

#[test]
fn manifest_highlighting_stops_above_the_source_limit() {
    let mut source = "#".repeat(stav::MAX_SOURCE_LEN);
    let tokens = manifest::highlight(&source);
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].span.range(), 0..stav::MAX_SOURCE_LEN);

    source.push('x');
    let errors = manifest::check(&source).expect_err("the manifest exceeds the limit");
    assert_eq!(codes(&errors), ["E0706"]);
    assert!(manifest::highlight(&source).is_empty());
}

#[test]
fn a_manifest_for_a_newer_stav_reports_nothing_else() {
    let this = env!("CARGO_PKG_VERSION");
    for oldest in ["999.0", "999.0.1", "4294967295.0"] {
        let source =
            format!("name = \"greet\"\nstav = \"{oldest}\"\nfuture.field = 1\nlet x = f()\n");
        for check in [manifest::check_root, manifest::check_package] {
            let errors = check("greet/stav.pkg.stav", &source).expect_err("it is too new");
            assert_eq!(codes(&errors), ["E0735"], "{errors}");
            let found = &errors.iter().next().unwrap().diagnostic;
            assert_eq!(
                found.message,
                format!("`greet` needs Stav {oldest} or newer, and this is Stav {this}")
            );
            assert_eq!(&source[found.span.range()], format!("\"{oldest}\""));
        }
    }
}

#[test]
fn a_manifest_for_this_stav_or_an_older_one_checks() {
    let this = env!("CARGO_PKG_VERSION");
    for oldest in [this, "0.0", "0.5", "0.4.99"] {
        let source = format!("name = \"greet\"\nversion = \"1.0.0\"\nstav = \"{oldest}\"\n");
        manifest::check(&source).unwrap_or_else(|errors| panic!("{oldest}: {errors}"));
    }
}

#[test]
fn the_oldest_stav_is_two_or_three_plain_numbers() {
    let wrong = [
        "",
        "1",
        "0.6.",
        ".6",
        "0..6",
        "00.6",
        "0.06",
        "0.6.0.0",
        ">=0.6",
        "0.6-dev",
        "+0.6",
        "0.4294967296",
        " 0.6",
    ];
    for oldest in wrong {
        let source = format!("name = \"greet\"\nversion = \"1.0.0\"\nstav = \"{oldest}\"\n");
        let errors = manifest::check(&source).expect_err(oldest);
        assert_eq!(codes(&errors), ["E0724"], "{oldest}: {errors}");
        let span = errors.iter().next().unwrap().diagnostic.span;
        assert_eq!(&source[span.range()], format!("\"{oldest}\""));
    }
    let number = "name = \"greet\"\nversion = \"1.0.0\"\nstav = 999.0\n";
    let errors = manifest::check(number).expect_err("a number is no release");
    assert_eq!(codes(&errors), ["E0401"], "{errors}");
}
