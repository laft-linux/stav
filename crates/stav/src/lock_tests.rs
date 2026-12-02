use super::{Lock, LockError};

const CANONICAL: &str = "{\n  \"format\": 1,\n  \"packages\": {\n    \"a\": {\n      \"hash\": \"b3:aa\",\n      \"url\": \"https://e.com/a.tar.gz\",\n      \"version\": \"1.0.0\"\n    },\n    \"b\": {\n      \"hash\": \"b3:b\",\n      \"url\": \"u\",\n      \"version\": \"2\"\n    }\n  }\n}\n";

#[test]
fn the_json_is_canonical() {
    let reworded = "{ \"packages\": { \"b\": { \"version\": \"2\", \"url\": \"u\", \"hash\": \"b3:b\" }, \"a\": { \"version\": \"1.0.0\", \"url\": \"https://e.com/a.tar.gz\", \"hash\": \"b3:aa\" } }, \"format\": 1 }";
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
