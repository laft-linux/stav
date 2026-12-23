use super::*;

/// Returns the text that the refusal of `text` points at, and its message.
fn refused(text: &str) -> (&str, String) {
    let refusal = read(text).expect_err(text);
    (&text[refusal.span.range()], refusal.message)
}

fn key(key: &str, value: Value) -> (Rc<str>, Value) {
    (key.into(), value)
}

#[test]
fn keys_keep_the_order_of_the_document() {
    let text = "\u{feff} { \"b\" : [ 1 , [ ] ] , \"a\" : { \"\" : null } , \"B\" : true }\r\n";
    assert_eq!(
        read(text).unwrap(),
        [
            key("b", Value::List(vec![Value::Int(1), Value::List(vec![])])),
            key("a", Value::Object(vec![key("", Value::Null)])),
            key("B", Value::Bool(true)),
        ]
    );
}

#[test]
fn the_text_of_a_number_decides_its_type() {
    for (text, value) in [
        ("9007199254740993", Value::Int(9_007_199_254_740_993)),
        ("-9223372036854775808", Value::Int(i64::MIN)),
        ("-0", Value::Int(0)),
        ("1.0", Value::Float(1.0)),
        ("1E+2", Value::Float(100.0)),
        ("2e-1", Value::Float(0.2)),
        ("1e-999", Value::Float(0.0)),
    ] {
        let read = read(&format!("{{\"n\":{text}}}")).unwrap();
        assert_eq!(read, [key("n", value)], "{text}");
    }
}

#[test]
fn escapes_give_the_characters_they_stand_for() {
    let text = r#"{"\u0061\/": "\"\\\b\f\n\r\t é\ud83d\ude00\uFFFF"}"#;
    let value = Value::Str("\"\\\u{8}\u{c}\n\r\t é\u{1f600}\u{ffff}".into());
    assert_eq!(read(text).unwrap(), [key("a/", value)]);
}

#[test]
fn a_refusal_points_at_its_reason() {
    for (text, at, message) in [
        ("", "", "the document is empty"),
        (" \n", "", "the document is empty"),
        ("[1]", "[", "the root of the document is not an object"),
        ("\"x\"", "\"", "the root of the document is not an object"),
        ("nope", "n", "expected a value"),
        ("{} x", "x", "expected the end of the document"),
        ("{", "", "expected a key in double quotes"),
        ("{a: 1}", "a", "expected a key in double quotes"),
        ("{\"a\" 1}", "1", "expected `:`"),
        ("{\"a\":é}", "é", "expected a value"),
        ("{\"a\":1,}", "}", "expected a key in double quotes"),
        ("{\"a\":[1,]}", "]", "expected a value"),
        ("{\"a\":[1 2]}", "2", "expected `,` or `]`"),
        ("{\"a\":1 \"b\":2}", "\"", "expected `,` or `}`"),
        ("{\"a\":01}", "1", "expected `,` or `}`"),
        ("{\"a\":+1}", "+", "expected a value"),
        ("{\"a\":-}", "}", "expected a digit"),
        ("{\"a\":1.}", "}", "expected a digit"),
        ("{\"a\":1e+}", "}", "expected a digit"),
        ("{\"a\":NaN}", "N", "expected a value"),
        ("{\"a", "\"", "the string is not closed"),
        ("{\"a\\", "\\", "the escape is not valid"),
        ("{\"\\é\":1}", "\\", "the escape is not valid"),
        (
            "{\"a\nb\":1}",
            "\n",
            "a control character in a string needs an escape",
        ),
        (
            r#"{"\u12é":1}"#,
            r"\u",
            r"`\u` needs four hexadecimal digits",
        ),
        (
            r#"{"\u+123":1}"#,
            r"\u",
            r"`\u` needs four hexadecimal digits",
        ),
    ] {
        assert_eq!(refused(text), (at, message.to_owned()), "{text}");
    }
}

#[test]
fn a_lone_surrogate_is_refused() {
    for (text, at) in [
        (r#"{"a":"\ud800"}"#, r"\ud800"),
        (r#"{"a":"\udc00"}"#, r"\udc00"),
        (r#"{"a":"\ud800\u0041"}"#, r"\ud800"),
        (r#"{"a":"\ud800\ud83d\ude00"}"#, r"\ud800"),
        (r#"{"a":"\ud800\n"}"#, r"\ud800"),
    ] {
        let message = "the escape is half of a surrogate pair without the other half";
        assert_eq!(refused(text), (at, message.to_owned()), "{text}");
    }
}

#[test]
fn a_number_that_no_type_holds_is_refused() {
    let long = "9".repeat(100_000);
    for (text, message) in [
        (
            "9223372036854775808",
            "the integer is outside the range of `Int`",
        ),
        (&long, "the integer is outside the range of `Int`"),
        ("-1e999", "the number is too large for a `Float`"),
    ] {
        let document = format!("{{\"n\":[{text}]}}");
        assert_eq!(refused(&document), (text, message.to_owned()));
    }
}

#[test]
fn a_duplicate_key_is_refused_at_every_depth() {
    for text in [
        r#"{"a":1,"b":2,"a":3}"#,
        r#"{"x":[{"a":1,"\u0061":1}]}"#,
        r#"{"x":{"y":{"a":{"a":1},"a":1}}}"#,
    ] {
        let refusal = read(text).expect_err(text);
        assert_eq!(refusal.message, "the object has this key twice");
        let first = refusal.labels[0].span;
        assert_eq!(&text[first.range()], "\"a\"");
        assert!(first.end < refusal.span.start);
    }
    assert!(read(r#"{"a":{"a":1},"b":{"a":1}}"#).is_ok());
}

#[test]
fn nesting_is_limited_before_the_stack_is() {
    let nested = |open: &str, close: &str, levels: usize| {
        format!(
            "{{\"a\":{}1{}}}",
            open.repeat(levels - 1),
            close.repeat(levels - 1)
        )
    };
    let read_on_a_small_stack = |text: String| {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(move || read(&text).map(|_| ()).map_err(|refusal| refusal.message))
            .unwrap()
            .join()
            .unwrap()
    };
    for (open, close) in [("[", "]"), ("{\"a\":", "}")] {
        assert_eq!(
            read_on_a_small_stack(nested(open, close, MAX_DEPTH)),
            Ok(())
        );
        for levels in [MAX_DEPTH + 1, 1_000_000] {
            assert_eq!(
                read_on_a_small_stack(nested(open, close, levels)),
                Err("the document is nested deeper than 200 levels".to_owned())
            );
        }
    }
}
