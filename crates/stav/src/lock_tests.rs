use super::{Lock, LockEntry, LockError};

const CANONICAL: &str = "{\n  \"format\": 1,\n  \"packages\": {\n    \"a\": {\n      \"hash\": \"b3:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\n      \"url\": \"https://e.com/a.tar.gz\",\n      \"version\": \"1.0.0\"\n    },\n    \"b\": {\n      \"hash\": \"b3:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\n      \"url\": \"u\",\n      \"version\": \"2\"\n    }\n  }\n}\n";

#[test]
fn the_json_is_canonical() {
    let reworded = "{ \"packages\": { \"b\": { \"version\": \"2\", \"url\": \"u\", \"hash\": \"b3:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\" }, \"a\": { \"version\": \"1.0.0\", \"url\": \"https://e.com/a.tar.gz\", \"hash\": \"b3:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\" } }, \"format\": 1 }";
    let lock = Lock::parse_legacy_json(reworded).expect("the lock parses");
    assert_eq!(lock.to_json(), CANONICAL);
    assert_eq!(
        Lock::parse_legacy_json(CANONICAL).expect("the canonical lock parses"),
        lock
    );
    assert_eq!(
        Lock::new().to_json(),
        "{\n  \"format\": 1,\n  \"packages\": {}\n}\n"
    );
}

const HASH: &str = "b3:ee886be78cd104ae367710ec02a0457059f618c793396fb255b6097d76f9d3f3";

fn entry(hash: &str) -> String {
    format!("{{\"version\": \"1.0.0\", \"url\": \"https://e.com/a.tar.gz\", \"hash\": \"{hash}\"}}")
}

fn lock_of(packages: &str) -> String {
    format!("{{\"format\": 1, \"packages\": {{{packages}}}}}")
}

#[test]
fn a_hash_that_is_not_a_tree_hash_is_refused() {
    let lock = Lock::parse_legacy_json(&lock_of(&format!("\"a\": {}", entry(HASH))))
        .expect("the hash is a tree hash");
    assert_eq!(lock.packages["a"].tree_hex(), Some(&HASH[3..]));
    for hash in [
        "ee886be78cd104ae367710ec02a0457059f618c793396fb255b6097d76f9d3f3",
        "b3:EE886BE78CD104AE367710EC02A0457059F618C793396FB255B6097D76F9D3F3",
        "b3:aaaa",
        "b3:../../outside",
        "b3:ee886be78cd104ae367710ec02a0457059f618c793396fb255b6097d76f9d3f3f3",
    ] {
        let text = lock_of(&format!("\"a\": {}", entry(hash)));
        let error =
            Lock::parse_legacy_json(&text).expect_err("a hash that is not a tree hash is refused");
        assert!(
            matches!(&error, LockError::BadHash(name) if name == "a"),
            "{hash}: {error}"
        );
        assert_eq!(
            error.to_string(),
            "is not a lock file: the entry `a` has a hash that is not `b3:` and 64 lowercase hex digits"
        );
    }
}

#[test]
fn a_package_written_twice_is_refused() {
    let text = lock_of(&format!("\"a\": {}, \"a\": {}", entry(HASH), entry(HASH)));
    let error = Lock::parse_legacy_json(&text).expect_err("the name repeats");
    assert!(matches!(&error, LockError::RepeatedName(name) if name == "a"));
    assert!(error.to_string().contains("two entries for `a`"));
}

#[test]
fn a_path_entry_round_trips() {
    let lock = Lock::parse_legacy_json(&lock_of(
        "\"a\": {\"path\": \"../a\", \"version\": \"1.0.0\"}",
    ))
    .expect("the path entry parses");
    let LockEntry::Path { version, path } = &lock.packages["a"] else {
        panic!("the entry is a path entry: {:?}", lock.packages["a"])
    };
    assert_eq!(version, "1.0.0");
    assert_eq!(path, "../a");
    assert_eq!(lock.packages["a"].version(), "1.0.0");
    assert_eq!(lock.packages["a"].path(), Some("../a"));
    assert_eq!(lock.packages["a"].url(), None);
    assert_eq!(lock.packages["a"].tree_hex(), None);
    let text = lock.to_json();
    assert_eq!(
        text,
        "{\n  \"format\": 1,\n  \"packages\": {\n    \"a\": {\n      \"path\": \"../a\",\n      \"version\": \"1.0.0\"\n    }\n  }\n}\n"
    );
    assert_eq!(
        Lock::parse_legacy_json(&text).expect("the lock parses"),
        lock
    );
}

#[test]
fn an_entry_with_both_or_neither_is_refused() {
    for (entry, reason) in [
        (
            "{\"version\": \"1\", \"url\": \"u\", \"hash\": \"b3:a\", \"path\": \"p\"}",
            "both a `url` and a `path`",
        ),
        ("{\"version\": \"1\"}", "neither"),
        ("{\"version\": \"1\", \"url\": \"u\"}", "has no `hash`"),
        (
            "{\"version\": \"1\", \"path\": \"p\", \"hash\": \"b3:a\"}",
            "with a `path` has a `hash`",
        ),
    ] {
        let error = Lock::parse_legacy_json(&lock_of(&format!("\"a\": {entry}")))
            .expect_err("an entry with both or neither is refused");
        assert!(
            error.to_string().starts_with("is not a lock file: ")
                && error.to_string().contains(reason),
            "{entry}: {error}"
        );
    }
}

#[test]
fn another_format_and_another_shape_are_refused() {
    let error =
        Lock::parse_legacy_json("{\"format\": 2, \"packages\": {}}").expect_err("the format");
    assert!(matches!(error, LockError::OtherFormat(2)));
    assert!(
        error
            .to_string()
            .contains("format 2, but this Stav reads format 1")
    );
    for text in [
        "[]",
        "{\"format\": 1}",
        "{\"format\": 1, \"packages\": {}, \"extra\": 1}",
        "{\"format\": 1, \"packages\": {\"a\": {\"version\": \"1\", \"url\": \"u\", \"hash\": \"b3:a\", \"extra\": 1}}}",
    ] {
        let error = Lock::parse_legacy_json(text).expect_err(text);
        assert!(
            error.to_string().starts_with("is not a lock file: "),
            "{text}"
        );
    }
}

#[test]
fn invalid_legacy_pins_are_reported_together_in_source_order() {
    let source = lock_of(
        r#"
        "z": {"version":"1","url":"u","hash":"bad"},
        "m": {"version":2,"path":"p"},
        "large": {"version":"1","path":1e1000},
        "a": {"version":"1","url":"u","hash":""},
        "ok": {"version":"1","path":"p"},
        "\u006d": {"version":"1","url":"u","path":"p"},
        "fields": {"version":"1","path":"p","path":"q"},
        "absent": {"version":"1","path":null}
    "#,
    );
    let error = Lock::parse_legacy_json(&source)
        .expect_err("invalid legacy pins")
        .to_string();
    let lines: Vec<_> = error.lines().collect();
    let expected = [
        ("`z`", "64 lowercase hex digits"),
        ("`m`", "expected a string"),
        ("`large`", "number out of range"),
        ("`a`", "64 lowercase hex digits"),
        ("`m`", "two entries"),
        ("`m`", "both a `url` and a `path`"),
        ("`fields`", "duplicate field `path`"),
        ("`absent`", "invalid type: null"),
    ];
    assert_eq!(lines.len(), expected.len(), "{error}");
    for (line, (name, reason)) in lines.into_iter().zip(expected) {
        assert!(line.contains(name) && line.contains(reason), "{line}");
    }
}

#[test]
fn malformed_json_is_refused_even_inside_an_unreadable_pin() {
    for format in [1, 2] {
        let source = format!(r#"{{"packages":{{"bad":{{"extra":[true,]}}}},"format":{format}}}"#);
        assert!(matches!(
            Lock::parse_legacy_json(&source),
            Err(LockError::NotALock(_))
        ));
    }
}

#[test]
fn an_unknown_legacy_format_is_refused_before_interpreting_packages() {
    for packages in [r#"{"a":{"version":2,"path":"p"}}"#, "[]"] {
        let source = format!(r#"{{"packages":{packages},"format":2}}"#);
        assert!(matches!(
            Lock::parse_legacy_json(&source),
            Err(LockError::OtherFormat(2))
        ));
    }
}
