use super::*;
use crate::import::json;

/// Returns the text that the refusal of `text` points at, and its message.
fn refused(text: &str) -> (&str, String) {
    let refusal = read(text).expect_err(text);
    (&text[refusal.span.range()], refusal.message)
}

/// Checks that `text` is read as the document that `json` is.
fn reads(text: &str, json: &str) {
    let document = read(text).unwrap_or_else(|refusal| panic!("{text}\n{refusal:?}"));
    assert_eq!(document, json::read(json).unwrap(), "{text}");
}

#[test]
fn collections_keep_the_order_of_the_document() {
    for (text, json) in [
        ("{}", "{}"),
        ("\u{feff}# a\r\nb: 1\r\na: 2\r\n", r#"{"b": 1, "a": 2}"#),
        ("%YAML 1.2\n---\na: 1\n...\n# end\n", r#"{"a": 1}"#),
        (
            "b:\n- 1\n-\n  - x: 1\n    y:\n  - []\na:\n  ? c\n  : d\n  e : {f: , 'g':1, h}\n",
            r#"{"b": [1, [{"x": 1, "y": null}, []]],
                "a": {"c": "d", "e": {"f": null, "g": 1, "h": null}}}"#,
        ),
        ("a: [b: 1, c]\n", r#"{"a": [{"b": 1}, "c"]}"#),
        ("a:\t'x'\t# x\n", r#"{"a": "x"}"#),
    ] {
        reads(text, json);
    }
}

#[test]
fn a_plain_scalar_is_read_by_the_core_schema() {
    for (text, json) in [
        ("", "null"),
        ("~", "null"),
        ("NULL", "null"),
        ("nULL", r#""nULL""#),
        ("True", "true"),
        ("FALSE", "false"),
        ("tRUE", r#""tRUE""#),
        ("no", r#""no""#),
        ("on", r#""on""#),
        ("y", r#""y""#),
        ("0o17", "15"),
        ("0xDEAD", "57005"),
        ("0b11", r#""0b11""#),
        ("-0o17", r#""-0o17""#),
        ("0o8", r#""0o8""#),
        ("0x", r#""0x""#),
        ("0644", "644"),
        ("+12", "12"),
        ("-9223372036854775808", "-9223372036854775808"),
        ("9007199254740993", "9007199254740993"),
        ("1_000", r#""1_000""#),
        ("1.", "1.0"),
        ("-.5", "-0.5"),
        ("1.e3", "1000.0"),
        ("+1E-2", "0.01"),
        ("1e", r#""1e""#),
        ("1.2.3", r#""1.2.3""#),
        (".", r#"".""#),
        ("+", r#""+""#),
        (".e1", r#"".e1""#),
        ("1:30", r#""1:30""#),
        ("2001-12-14", r#""2001-12-14""#),
        (
            "2001-12-14 21:59:43.10 -5",
            r#""2001-12-14 21:59:43.10 -5""#,
        ),
        ("inf", r#""inf""#),
        ("=", r#""=""#),
    ] {
        reads(&format!("v: {text}\n"), &format!("{{\"v\": {json}}}"));
        if !text.is_empty() {
            reads(
                &format!("v: [{text} ,1]\n"),
                &format!("{{\"v\": [{json}, 1]}}"),
            );
        }
    }
}

#[test]
fn a_scalar_in_another_style_is_a_string() {
    for (text, json) in [
        ("'null'", r#""null""#),
        ("\"1\"", r#""1""#),
        ("'it''s \\n'", r#""it's \\n""#),
        (
            r#""\x41\u00e9\U0001F600\e\0\_\N""#,
            r#""Aé😀\u001b\u0000\u00a0\u0085""#,
        ),
        ("\"a\n  b\n\n  c \\\n  d\"", r#""a b\nc d""#),
        ("a\n  b\n\n  c", r#""a b\nc""#),
        ("|\r\n  a\r\n   b\r\n\r\n  c\r\n\r\n", r#""a\n b\n\nc\n""#),
        ("|-\n  1\n", r#""1""#),
        ("|+\n  a\n\n", r#""a\n\n\n""#),
        ("|2\n   a\n", r#"" a\n""#),
        (">\n  a\n  b\n\n  c\n   d\n  e\n", r#""a b\nc\n d\ne\n""#),
        (">-\n\n", r#""""#),
        ("|\n  \ta\n", r#""\ta\n""#),
    ] {
        reads(&format!("v: {text}\n"), &format!("{{\"v\": {json}}}"));
    }
}

#[test]
fn an_alias_stands_for_the_node_of_the_last_anchor() {
    reads(
        "a: &x {k: [1, &y two]}\nb: *x\nc: [*x, *y]\nd: &x 3\ne: *x\n&k key: *k\n*y : 1\n",
        r#"{"a": {"k": [1, "two"]}, "b": {"k": [1, "two"]},
            "c": [{"k": [1, "two"]}, "two"], "d": 3, "e": 3, "key": "key", "two": 1}"#,
    );
    reads("a: &x\nb: *x\n", r#"{"a": null, "b": null}"#);
}

#[test]
fn what_has_no_place_in_the_data_is_refused() {
    let tag = "a tag is not imported, so write the value without it";
    let key = "the key is not a string, so write it in quotes";
    let merge = "the merge key `<<` is not part of YAML 1.2, so write the entries out";
    let root = "the root of the document is not an object";
    let several = "the file has more than one document";
    let version = "the document is not written for YAML 1.2";
    let cycle = "the alias is inside the node of its own anchor";
    for (text, at, message) in [
        ("", "", "the document is empty"),
        ("# a\n", "", "the document is empty"),
        ("---\n", "", root),
        ("[1]", "[", root),
        ("--- é", "é", root),
        ("a: !!str 1\n", "!!str", tag),
        ("é: &x !b {}\n", "!b", tag),
        (
            "a: !<tag:yaml.org,2002:int> &x 1\n",
            "!<tag:yaml.org,2002:int>",
            tag,
        ),
        ("a: ! b\n", "!", tag),
        ("!!map\na: 1\n", "!!map", tag),
        ("!!str a: 1\n", "!!str", tag),
        ("1: a\n", "1", key),
        ("a: {true: 1}\n", "true", key),
        ("? \n: 1\n", "", key),
        ("a: {? [b] : 1}\n", "[", key),
        ("? {b: 1}\n: 1\n", "{", key),
        ("a: &x 1\n*x : 1\n", "*x", key),
        ("a: &x {b: 1}\nc:\n  <<: *x\n", "<<", merge),
        (
            "a: [> 1]\n",
            "> 1",
            "a value that starts with `|` or `>` needs quotes here",
        ),
        ("a: 1\n---\nb: 1\n", "---", several),
        ("a: 1\n---\n", "---", several),
        ("%YAML 1.1\n---\na: no\n", "---", version),
        ("a: &x [*x]\n", "*x", cycle),
        ("a: &x {b: {c: *x}}\n", "*x", cycle),
        (
            "a: 9223372036854775808\n",
            "9223372036854775808",
            "the integer is outside the range of `Int`",
        ),
        (
            "a: 0xFFFFFFFFFFFFFFFF\n",
            "0xFFFFFFFFFFFFFFFF",
            "the integer is outside the range of `Int`",
        ),
        (
            "a: 1e999\n",
            "1e999",
            "the number is too large for a `Float`",
        ),
        ("a: -.INF\n", "-.INF", "the number is not finite"),
        ("a: .nan\n", ".nan", "the number is not finite"),
        (
            "a: \"b\u{1}\"\n",
            "\u{1}",
            "a control character in a document needs an escape",
        ),
        (
            "a: b\0",
            "\0",
            "a control character in a document needs an escape",
        ),
    ] {
        assert_eq!(refused(text), (at, message.to_owned()), "{text}");
    }
    reads("'<<': 1\n", r#"{"<<": 1}"#);
}

#[test]
fn a_syntax_error_points_at_its_place() {
    for (text, start) in [
        ("é: 1\na: [1\n", 12),
        ("é:\n\tb: 1\n", 5),
        ("é: *b\n", 4),
        ("é: 'b\n", 4),
        ("é: b: c\n", 5),
        ("a: 1\n b: 2\n", 7),
        ("a: @b\n", 3),
        ("a: 1\n\u{feff}b: 1\n", 5),
    ] {
        let refusal = read(text).expect_err(text);
        assert_eq!(refusal.span.start, start, "{text} {}", refusal.message);
        assert!(!refusal.message.is_empty());
    }
}

#[test]
fn a_duplicate_key_is_refused_at_every_depth() {
    for (text, at, first) in [
        ("é: 1\nb: 2\n'é': 3\n", "'é'", 0),
        ("a: [{b: 1, \"\\x62\": 2}]\n", "\"\\x62\"", 5),
        ("a: &x b\nb: 1\n*x : 2\n", "*x", 8),
    ] {
        let refusal = read(text).expect_err(text);
        assert_eq!(refusal.message, "the object has this key twice");
        assert_eq!(&text[refusal.span.range()], at, "{text}");
        assert_eq!(refusal.labels[0].span.start, first, "{text}");
    }
    reads(
        "a: {a: 1}\nb: &x {a: 1}\nc: *x\n",
        r#"{"a": {"a": 1}, "b": {"a": 1}, "c": {"a": 1}}"#,
    );
}

#[test]
fn aliases_that_expand_too_far_are_refused_before_they_do() {
    let mut bomb = "a0: &a0 [x, x, x, x, x, x, x, x, x, x]\n".to_owned();
    for n in 1..=100 {
        let aliases = vec![format!("*a{}", n - 1); 10].join(", ");
        bomb.push_str(&format!("a{n}: &a{n} [{aliases}]\n"));
    }
    let message = "the aliases of the document expand to more than 1000000 values and keys";
    assert_eq!(refused(&bomb), ("*a4", message.to_owned()));

    let list = |aliases: usize| {
        let items = ["x"; 999].join(",");
        format!("a: &a [{items}]\nb: [{}]\n", vec!["*a"; aliases].join(","))
    };
    assert!(read(&list(1000)).is_ok());
    assert_eq!(refused(&list(1001)).1, message);
}

/// A place counts characters, so it must not be looked up for each value.
#[test]
fn a_long_document_is_read_in_linear_time() {
    let text = format!("a:\n{}", "- &b 1.5\n- *b\n- 0x1\n".repeat(100_000));
    let start = std::time::Instant::now();
    assert!(read(&text).is_ok());
    assert!(start.elapsed().as_secs() < 60);
}

#[test]
fn nesting_is_limited_with_its_aliases() {
    let deep = "the document is nested deeper than 200 levels";
    let flow = |n: usize| format!("a: {}{}", "[".repeat(n - 1), "]".repeat(n - 1));
    let block = |n: usize| format!("a:\n{}1", "- ".repeat(n - 1));
    let lines = |n: usize| -> String { (0..n).map(|i| format!("{}a:\n", " ".repeat(i))).collect() };
    let aliased = |n: usize| {
        let half = n / 2;
        format!(
            "a: &x {}{}\nb: {}*x{}",
            "[".repeat(half),
            "]".repeat(half),
            "[".repeat(n - half - 1),
            "]".repeat(n - half - 1)
        )
    };
    type Nested<'a> = &'a dyn Fn(usize) -> String;
    let shapes: [Nested<'_>; 4] = [&flow, &block, &lines, &aliased];
    for (index, shape) in shapes.into_iter().enumerate() {
        assert!(read(&shape(MAX_DEPTH)).is_ok(), "{index}");
        for levels in [MAX_DEPTH + 1, 300, 1500] {
            assert_eq!(refused(&shape(levels)).1, deep, "{index}");
        }
    }
    for open in ["[", "{a: ", "- ", "[a, "] {
        assert_eq!(
            refused(&format!("a:\n {}", open.repeat(500_000))).1,
            deep,
            "{open}"
        );
    }
}
