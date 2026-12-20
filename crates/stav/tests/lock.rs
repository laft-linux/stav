//! Public package lock reading and rendering.

use stav::{Lock, LockEntry, lock};

#[test]
fn rendering_preserves_every_pin_and_is_a_formatting_fixed_point() {
    let mut lock = Lock::new();
    let text = "雪\u{7f}\n\t\r\0\\\"#{call()}# comment";
    lock.packages.insert(
        text.into(),
        LockEntry::Url {
            version: text.into(),
            url: String::new(),
            hash: format!("b3:{}", "a0".repeat(32)),
        },
    );
    lock.packages.insert(
        "".into(),
        LockEntry::Path {
            version: "".into(),
            path: text.into(),
        },
    );
    for original in [Lock::new(), lock] {
        let migrated = Lock::parse_legacy_json(&original.to_json()).expect("legacy lock");
        let source = migrated.to_stav().expect("renderable lock");
        assert!(source.starts_with('#'));
        if original.packages.is_empty() {
            assert_eq!(
                source.split_once('\n').expect("header").1,
                "format   = 1\npackages = exact({})\n"
            );
        }
        assert_eq!(stav::format(&source).expect("formatted lock"), source);
        let parsed = Lock::parse(&source).expect("current lock");
        assert_eq!(parsed, original);
        assert_eq!(parsed.to_stav().expect("renderable lock"), source);
    }
}

fn document(fields: &str) -> String {
    format!("format = 1\npackages = exact({{ dep = {{ {fields} }} }})\n")
}

#[test]
fn malformed_and_executable_entries_are_refused() {
    for fields in [
        "path = \"a\"",
        "version = \"1\"",
        "version = none, path = \"p\"",
        "version = 1, path = \"p\"",
        "version = \"1\", url = \"u\"",
        "version = \"1\", url = \"u\", path = \"\"",
        "version = \"1\", path = \"p\", hash = \"\"",
        "version = \"1\", url = \"u\", hash = \"b3:bad\"",
        "version = \"1\", path = \"p\", extra = none",
        "version = \"1\", path = \"p\", path = \"p\"",
        "version = \"1\", path = \"#{1}\"",
        "version = \"1\", path = exact(\"p\")",
        "version = \"1\", path = self.version",
        "version = \"1\", path = absent",
    ] {
        assert!(Lock::parse(&document(fields)).is_err(), "{fields}");
    }
}

#[test]
fn only_literal_assignments_can_supply_the_two_required_fields() {
    for source in [
        "",
        "format = 1",
        "packages = {}",
        "format = 2\npackages = {}",
        "format = 1\nformat = 1\npackages = {}",
        "format = 1\npackages = {}\npackages = {}",
        "format = 1\npackages = exact({}, {})",
        "format = 1\npackages = exact(x = {})",
        "format = exact(1)\npackages = {}",
        "format = 1\npackages = mkDefault({})",
        "let f = 1\nformat = f\npackages = {}",
        "format = 1\npackages.dep = {}",
        "format = 1\npackages = exact({\"#{1}\" = {version = \"1\", path = \"\"}})",
        r#"{"format":1,"packages":{}}"#,
    ] {
        assert!(Lock::parse(source).is_err(), "{source}");
    }
    let source =
        "format = 1 # comment\npackages = exact({ dep = { version = \"1\", path = \"\" } })";
    let lock = Lock::parse(source).expect("empty string path");
    assert_eq!(lock.packages["dep"].path(), Some(""));
}

#[test]
fn diagnostics_locate_the_hash_and_the_second_decoded_name() {
    let duplicate = r#"format = 1
packages = exact({dep = {path = "p"}, "d\u{65}p" = {version = "1"}})"#;
    for (source, spelling) in [
        (duplicate.to_string(), r#""d\u{65}p""#),
        (
            document(r#"version = "1", url = "url", hash = "bad""#),
            r#""bad""#,
        ),
    ] {
        let errors = lock::check("selected.stav", &source).expect_err("invalid pin");
        let item = errors.iter().next().expect("diagnostic");
        assert_eq!(
            errors.file_name(item.file.expect("file")),
            Some("selected.stav")
        );
        let span = item.diagnostic.span;
        assert_eq!(&source[span.start..span.end], spelling);
    }
}

#[test]
fn invalid_legacy_values_cannot_migrate() {
    for source in [
        r#"[1,{}]"#,
        r#"{"format":1,"packages":[]}"#,
        r#"{"format":1,"packages":{},"format":1}"#,
        r#"{"format":1,"packages":{"a":["1","u","hash","path"]}}"#,
        r#"{"format":1,"packages":{"a":{"path":"p","version":"1","url":null}}}"#,
        r#"{"format":1,"packages":{"a":{"version":"1","path":"p","path":"p"}}}"#,
        r#"{"format":1,"packages":{}} {}"#,
        "format = 1\npackages = exact({})",
    ] {
        assert!(Lock::parse_legacy_json(source).is_err(), "{source}");
    }
}

#[test]
fn oversized_input_is_rejected_before_parsing() {
    let source = " ".repeat(stav::MAX_SOURCE_LEN + 1);
    assert!(Lock::parse_legacy_json(&source).is_err());
    let errors = lock::check("selected.stav", &source).expect_err("oversized source");
    let first = errors.iter().next().expect("diagnostic");
    assert_eq!(first.diagnostic.code, "E0706");
    assert_eq!(errors.source(first.file.expect("file")), Some(""));
    assert!(lock::highlight(&source).is_empty());
}

#[test]
fn generated_comment_counts_toward_the_source_size_limit() {
    let with_path = |len| {
        let mut lock = Lock::new();
        lock.packages.insert(
            "dep".into(),
            LockEntry::Path {
                version: "1".into(),
                path: "a".repeat(len),
            },
        );
        lock
    };
    let sample_len = 128;
    let sample = with_path(sample_len).to_stav().expect("formatted lock");
    let max_path = stav::MAX_SOURCE_LEN - (sample.len() - sample_len);
    let largest = with_path(max_path).to_stav().expect("lock at size limit");
    assert_eq!(largest.len(), stav::MAX_SOURCE_LEN);
    let errors = with_path(max_path + 1)
        .to_stav()
        .expect_err("header makes the file too large");
    assert_eq!(
        errors.iter().next().expect("diagnostic").diagnostic.code,
        "E0706"
    );
}

#[test]
fn evaluated_pins_deserialize_with_absent_optional_fields() {
    let source = r#"
struct Pin { version: Str, url: Option<Str>, path: Option<Str>, hash: Option<Str> }
struct Root { local: Pin, remote: Pin }
local = { version = "1", url = none, path = "p", hash = none }
remote = { version = "2", url = "u", path = none, hash = "b3:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }
"#;
    let host = stav::Host::new(stav::MemoryLoader::new().with_file("pins.stav", source));
    let root = stav::RootSpec::new(
        "Root",
        vec!["pins.stav".into()],
        vec![stav::ImportRoot::new("")],
    );
    let evaluated = stav::check(&host, &root)
        .expect("checked pins")
        .eval(&stav::Limits::default())
        .expect("evaluated pins");
    for (field, expected) in [
        (
            "local",
            LockEntry::Path {
                version: "1".into(),
                path: "p".into(),
            },
        ),
        (
            "remote",
            LockEntry::Url {
                version: "2".into(),
                url: "u".into(),
                hash: format!("b3:{}", "a".repeat(64)),
            },
        ),
    ] {
        assert_eq!(
            evaluated
                .get::<LockEntry>(&stav::AttrPath::new([field]))
                .expect("pin"),
            expected
        );
    }
}

#[test]
fn positional_entries_remain_readable_outside_legacy_locks() {
    let fields = r#"["1",null,"p",null]"#;
    assert_eq!(
        serde_json::from_str::<LockEntry>(fields).expect("positional entry"),
        LockEntry::Path {
            version: "1".into(),
            path: "p".into()
        }
    );
    let lock = format!(r#"{{"format":1,"packages":{{"dep":{fields}}}}}"#);
    assert!(Lock::parse_legacy_json(&lock).is_err());
}

#[test]
fn schema_help_applies_to_the_selected_lock() {
    for (fields, code, spelling, help) in [
        (
            r#"version = none, path = "p""#,
            "E0401",
            "none",
            "quoted strings",
        ),
        (
            r#"path = "p""#,
            "E0801",
            r#"{ path = "p" }"#,
            "required field",
        ),
    ] {
        let source = document(fields);
        let errors = lock::check("selected.stav", &source).expect_err("invalid version");
        assert_eq!(errors.len(), 1, "{errors}");
        let item = errors.iter().next().expect("diagnostic");
        assert_eq!(
            errors.file_name(item.file.expect("file")),
            Some("selected.stav")
        );
        assert_eq!(item.diagnostic.code, code);
        let span = item.diagnostic.span;
        assert_eq!(&source[span.start..span.end], spelling);
        assert!(
            item.diagnostic
                .help
                .as_deref()
                .expect("help")
                .contains(help)
        );
    }
}

#[test]
fn each_invalid_pin_is_diagnosed_at_its_key_or_hash() {
    let source = r#"format = 1
packages = exact({
    a = { version = "1", url = "u", hash = "bad-a" },
    b = { version = "1", url = "v", hash = "bad-b" },
    c = { version = "1" },
    d = { version = "1", path = "p" }
})"#;
    let errors = lock::check("selected.stav", source).expect_err("three invalid pins");
    let spans: Vec<_> = errors
        .iter()
        .map(|item| {
            assert_eq!(
                errors.file_name(item.file.expect("file")),
                Some("selected.stav")
            );
            assert_eq!(item.diagnostic.code, "E0723");
            let span = item.diagnostic.span;
            &source[span.start..span.end]
        })
        .collect();
    assert_eq!(spans, [r#""bad-a""#, r#""bad-b""#, "c"]);
}

#[test]
fn independent_pin_errors_survive_schema_and_literal_failures() {
    for (version, version_code) in [("none", "E0401"), ("1", "E0723"), ("fail(\"x\")", "E0723")] {
        for (open, close) in [("", ""), ("exact(", ")")] {
            let source = format!(
                r#"format = 1
packages = {open}{{
    "dep\u{{61}}" = {{ version = "1", url = "u", "h\u{{61}}sh" = "b\u{{61}}d" }},
    b = {{ version = {version}, path = "p" }},
    c = {{ version = "1", path = "p", url = "u" }},
    d = {{ version = none, path = "p" }},
    e = {{ path = "p" }},
    f = {{ version = "1", url = "u" }},
    g = {{ version = "1", path = "p", hash = "unneeded" }},
    h = {{ version = "1", unknown = "x", path = "p" }},
    i = {{ version = "1" }},
    j = {{ version = "1", url = "u", has = "x" }}
}}{close}"#,
            );
            let check = || lock::check("open/selected.stav", &source).expect_err("invalid pins");
            let errors = check();
            assert_eq!(errors, check());
            let mut locations = Vec::new();
            for item in errors.iter() {
                let file = item.file.expect("file");
                assert_eq!(errors.file_name(file), Some("open/selected.stav"));
                assert_eq!(errors.source(file), Some(source.as_str()));
                let d = &item.diagnostic;
                assert!(d.help.is_some(), "{d:?}");
                let line = source[..d.span.start]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count()
                    + 1;
                locations.push((line, d.code, &source[d.span.range()]));
                if line == 3 {
                    assert!(d.message.contains("depa"), "{d:?}");
                }
            }
            locations.sort_unstable();
            assert_eq!(
                locations,
                [
                    (3, "E0723", r#""b\u{61}d""#),
                    (4, version_code, version),
                    (5, "E0723", "c"),
                    (6, "E0401", "none"),
                    (7, "E0801", r#"{ path = "p" }"#),
                    (8, "E0723", "f"),
                    (9, "E0723", "g"),
                    (10, "E0302", "unknown"),
                    (11, "E0723", "i"),
                    (12, "E0302", "has"),
                ],
                "{errors}"
            );
        }
    }
}

#[test]
fn unknown_format_is_reported_before_pin_errors() {
    let source = "packages = { a = { version = none, url = \"u\", hash = \"bad\" } }\nformat = 2";
    let errors = lock::check("selected.stav", source).expect_err("unsupported format");
    assert_eq!(errors.len(), 1, "{errors}");
    let diagnostic = &errors.iter().next().unwrap().diagnostic;
    assert!(diagnostic.message.contains("lock format 2"), "{errors}");
    assert_eq!(&source[diagnostic.span.range()], "2");
}

#[test]
fn an_escaped_tree_hash_is_checked_by_its_value() {
    let hash = "ab".repeat(32);
    let fields = format!(r#"version = "1", url = "u", hash = "b3\u{{3a}}{hash}""#);
    let lock = Lock::parse(&document(&fields)).expect("decoded tree hash");
    assert_eq!(lock.packages["dep"].tree_hex(), Some(hash.as_str()));
}

#[test]
fn an_unreadable_hash_does_not_also_report_a_missing_hash() {
    for field in [
        "hash = 1",
        "hash = self.version",
        r#"hash = "x", hash = none"#,
    ] {
        let source = document(&format!(r#"version = "1", url = "u", {field}"#));
        let errors = lock::check("selected.stav", &source).expect_err("unreadable hash");
        assert_eq!(errors.len(), 1, "{errors}");
        assert!(!errors.to_string().contains("has no `hash`"), "{errors}");
    }
}
