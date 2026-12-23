use super::*;
use crate::import::{infer, json};

fn field(key: &str, value: Found) -> (String, Found) {
    (key.to_owned(), value)
}

fn object(fields: Vec<(String, Found)>) -> Found {
    Found::Struct {
        name: "S".to_owned(),
        fields,
    }
}

fn agrees(text: &str, found: &Found) -> bool {
    let document = json::read(text).unwrap();
    super::agrees(&document, found, &infer::infer(&document, "Root"))
}

#[test]
fn a_dropped_null_is_noticed() {
    let text = r#"{"m": {"x y": null}}"#;
    let root = |m| object(vec![field("m", object(m))]);
    assert!(agrees(text, &root(vec![field("x y", Found::None)])));
    assert!(!agrees(text, &root(vec![])));
}

#[test]
fn an_added_null_is_noticed() {
    let invented = || field("invented", Found::None);
    assert!(agrees("{}", &object(vec![])));
    assert!(!agrees("{}", &object(vec![invented()])));
    for text in [r#"{"m": {}}"#, r#"{"m": [{}]}"#] {
        let list = text.contains('[');
        let root = |entries| {
            let map = Found::Map(entries);
            let value = if list { Found::List(vec![map]) } else { map };
            object(vec![field("m", value)])
        };
        assert!(agrees(text, &root(vec![])), "{text}");
        assert!(!agrees(text, &root(vec![invented()])), "{text}");
    }
}

#[test]
fn a_field_that_another_object_has_may_only_be_null() {
    let text = r#"{"l": [{"a": 1}, {"b": 2}]}"#;
    let root = |b| {
        let first = vec![field("a", Found::Int(1)), field("b", b)];
        let second = vec![field("a", Found::None), field("b", Found::Int(2))];
        let items = vec![object(first), object(second)];
        object(vec![field("l", Found::List(items))])
    };
    assert!(agrees(text, &root(Found::None)));
    assert!(!agrees(text, &root(Found::Int(2))));
}

#[test]
fn a_changed_value_is_noticed() {
    let int = Found::Int;
    let float = Found::Float;
    let string = |text: &str| Found::Str(text.to_owned());
    for (text, same, other) in [
        ("1", float(1.0), int(2)),
        ("1.0", float(1.0), string("1")),
        ("-0.0", float(0.0), float(0.1)),
        (
            "9007199254740993",
            int(9_007_199_254_740_993),
            float(9_007_199_254_740_992.0),
        ),
        ("\"a\"", string("a"), string("b")),
        ("true", Found::Bool(true), Found::Bool(false)),
        ("null", Found::None, int(0)),
        (
            "[1]",
            Found::List(vec![int(1)]),
            Found::List(vec![int(1), int(1)]),
        ),
        ("[]", Found::List(vec![]), Found::Map(vec![])),
    ] {
        let text = format!("{{\"v\": {text}}}");
        assert!(agrees(&text, &object(vec![field("v", same)])), "{text}");
        assert!(!agrees(&text, &object(vec![field("v", other)])), "{text}");
    }
}
