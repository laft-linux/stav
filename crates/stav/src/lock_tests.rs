use super::{Lock, LockError};

const CANONICAL: &str = "{\n  \"format\": 1,\n  \"packages\": {\n    \"a\": {\n      \"hash\": \"b3:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\n      \"url\": \"https://e.com/a.tar.gz\",\n      \"version\": \"1.0.0\"\n    },\n    \"b\": {\n      \"hash\": \"b3:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\n      \"url\": \"u\",\n      \"version\": \"2\"\n    }\n  }\n}\n";

#[test]
fn the_json_is_canonical() {
    let reworded = "{ \"packages\": { \"b\": { \"version\": \"2\", \"url\": \"u\", \"hash\": \"b3:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\" }, \"a\": { \"version\": \"1.0.0\", \"url\": \"https://e.com/a.tar.gz\", \"hash\": \"b3:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\" } }, \"format\": 1 }";
    let lock = Lock::parse(reworded).expect("the lock parses");
    assert_eq!(lock.to_json(), CANONICAL);
    assert_eq!(
        Lock::parse(CANONICAL).expect("the canonical lock parses"),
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
    let lock =
        Lock::parse(&lock_of(&format!("\"a\": {}", entry(HASH)))).expect("the hash is a tree hash");
    assert_eq!(lock.packages["a"].tree_hex(), &HASH[3..]);
    for hash in [
        "ee886be78cd104ae367710ec02a0457059f618c793396fb255b6097d76f9d3f3",
        "b3:EE886BE78CD104AE367710EC02A0457059F618C793396FB255B6097D76F9D3F3",
        "b3:aaaa",
        "b3:../../outside",
        "b3:ee886be78cd104ae367710ec02a0457059f618c793396fb255b6097d76f9d3f3f3",
    ] {
        let text = lock_of(&format!("\"a\": {}", entry(hash)));
        let error = Lock::parse(&text).expect_err(hash);
        assert!(
            matches!(&error, LockError::BadHash(name) if name == "a"),
            "{hash}: {error}"
        );
        assert!(
            error.to_string().contains("64 lowercase hex digits"),
            "{error}"
        );
    }
}

#[test]
fn a_package_written_twice_is_refused() {
    let text = lock_of(&format!("\"a\": {}, \"a\": {}", entry(HASH), entry(HASH)));
    let error = Lock::parse(&text).expect_err("the name repeats");
    assert!(matches!(&error, LockError::RepeatedName(name) if name == "a"));
    assert!(error.to_string().contains("two entries for `a`"));
}

#[test]
fn another_format_and_another_shape_are_refused() {
    let error = Lock::parse("{\"format\": 2, \"packages\": {}}").expect_err("the format");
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
        let error = Lock::parse(text).expect_err(text);
        assert!(
            error.to_string().starts_with("is not a lock file: "),
            "{text}"
        );
    }
}
