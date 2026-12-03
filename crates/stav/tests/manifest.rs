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
    let errors =
        manifest::check_package("vendor/a/stav.pkg", source).expect_err("a package names no path");
    assert_eq!(codes(&errors), ["E0726"], "{errors}");
    let error = &errors.iter().next().expect("one error").diagnostic;
    assert!(
        error.message.contains("`a` depends on `b` by path"),
        "{errors}"
    );
    assert!(error.help.is_some(), "{errors}");
    assert_eq!(&source[error.span.range()], "b");
    let item = errors.iter().next().expect("one item");
    let file = item.file.expect("the error has a file");
    assert_eq!(
        errors.files().find(|(id, _)| *id == file),
        Some((file, "vendor/a/stav.pkg"))
    );
    manifest::check(source).expect("the root manifest may declare a path");
    manifest::check_package(
        "vendor/a/stav.pkg",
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
