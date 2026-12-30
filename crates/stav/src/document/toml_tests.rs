use super::*;

/// Reads the root of a document without a limit on its memory.
fn root(text: &str) -> Result<Node, Box<Diagnostic>> {
    match read(text, u64::MAX) {
        Ok((root, _)) => Ok(root),
        Err(Unread::Refused(refusal)) => Err(refusal),
        Err(Unread::TooLarge) => panic!("{text} takes too much memory"),
    }
}

/// Returns the text that the refusal of `text` points at, and its message.
fn refused(text: &str) -> (&str, String) {
    let refusal = root(text).expect_err(text);
    (&text[refusal.span.range()], refusal.message)
}

/// Returns the document of `text` as JSON, with its keys in order.
fn json(text: &str) -> String {
    json_of(&root(text).unwrap_or_else(|refusal| panic!("{text}\n{refusal:?}")))
}

fn json_of(node: &Node) -> String {
    match &node.data {
        Data::Bool(value) => value.to_string(),
        Data::Int(value) => value.to_string(),
        Data::Float(value) => format!("{value:?}"),
        Data::Str(text) | Data::Time(text) => format!("{text:?}"),
        Data::List(items) => {
            let items: Vec<_> = items.iter().map(json_of).collect();
            format!("[{}]", items.join(","))
        }
        Data::Table(entries) => {
            let entries = entries.iter();
            let entries: Vec<_> = entries
                .map(|entry| format!("{}:{}", entry.key, json_of(&entry.node)))
                .collect();
            format!("{{{}}}", entries.join(","))
        }
    }
}

/// Returns the path of every key with the text at the place of its value.
fn places(text: &str) -> Vec<(String, &str)> {
    fn inside<'t>(text: &'t str, node: &Node, path: &str, out: &mut Vec<(String, &'t str)>) {
        out.push((path.to_owned(), &text[node.span.range()]));
        match &node.data {
            Data::List(items) => {
                for (i, item) in items.iter().enumerate() {
                    inside(text, item, &format!("{path}.{i}"), out);
                }
            }
            Data::Table(entries) => {
                for entry in entries {
                    inside(text, &entry.node, &format!("{path}.{}", entry.key), out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    inside(text, &root(text).unwrap(), "", &mut out);
    out
}

#[test]
fn every_value_knows_where_it_is_written() {
    let text =
        "a = 'x'\nb.c = [1, { d = 2 }]\n[p.q]\n[p]\n[[l.m]]\n[[l.m]]\nk = 1979-05-27\n[r.s]\n[r.t]";
    let found = places(text);
    let found: Vec<(&str, &str)> = found
        .iter()
        .map(|(path, at)| (path.as_str(), *at))
        .collect();
    assert_eq!(
        found,
        [
            ("", ""),
            (".a", "'x'"),
            (".b", "b"),
            (".b.c", "[1, { d = 2 }]"),
            (".b.c.0", "1"),
            (".b.c.1", "{ d = 2 }"),
            (".b.c.1.d", "2"),
            (".p", "[p]"),
            (".p.q", "[p.q]"),
            (".l", "[[l.m]]"),
            (".l.m", "[[l.m]]"),
            (".l.m.0", "[[l.m]]"),
            (".l.m.1", "[[l.m]]"),
            (".l.m.1.k", "1979-05-27"),
            (".r", "[r.s]"),
            (".r.s", "[r.s]"),
            (".r.t", "[r.t]"),
        ]
    );
}

#[test]
fn reading_stops_when_it_takes_more_memory_than_allowed() {
    let long = format!("# {}\na = 1", "x".repeat(1_000_000));
    assert!(read(&long, 10_000).is_ok());
    for text in [
        format!("a = [{}]", "0,".repeat(1000)),
        format!("a{}", " ".repeat(3) + &"=".repeat(1000)),
        (0..200).map(|i| format!("[t{i}]\n")).collect(),
        format!("a = '{}'", "x".repeat(10_000)),
    ] {
        assert!(matches!(read(&text, 10_000), Err(Unread::TooLarge)));
    }
}

#[test]
fn tables_keep_the_order_in_which_the_document_names_them() {
    for (text, document) in [
        ("", "{}"),
        ("\u{feff}# a\r\n\r\n", "{}"),
        ("\u{feff}b = 1\r\na = 2 # a\r\n", "{b:1,a:2}"),
        ("[z.y]\n[c]\nk = 1\n[z]\nq = 1", "{z:{y:{},q:1},c:{k:1}}"),
        (
            "b.c.d = 1\na = 1\nb.a = 2\nb.c.\"x y\" . 'z' = 3",
            "{b:{c:{d:1,x y:{z:3}},a:2},a:1}",
        ),
        (
            "[[l]]\nx = 1\n[l.m]\ny = 1\n[[l.n]]\n[o]\n[[l]]\n[[l.n]]\n[[l.n]]\nz = 1",
            "{l:[{x:1,m:{y:1},n:[{}]},{n:[{},{z:1}]}],o:{}}",
        ),
        (
            "a = {c = 1, b.x = [\n 1, # one\n {}, ], b.y = 2,\n d = {}}\ne = []",
            "{a:{c:1,b:{x:[1,{}],y:2},d:{}},e:[]}",
        ),
        (
            "[a.b.c]\nz = 1\n[a]\nb.x = 1\n[a.b.d]",
            "{a:{b:{c:{z:1},x:1,d:{}}}}",
        ),
    ] {
        assert_eq!(json(text), document, "{text}");
    }
}

#[test]
fn a_scalar_is_read_by_its_text() {
    for (text, value) in [
        ("+1_000", "1000"),
        ("-0", "0"),
        ("0xDEAD_beef", "3735928559"),
        ("0o17", "15"),
        ("0b1_01", "5"),
        ("9007199254740993", "9007199254740993"),
        ("-9223372036854775808", "-9223372036854775808"),
        ("1_0.5e+0_3", "10500.0"),
        ("1e1", "10.0"),
        ("-0.0", "-0.0"),
        ("true", "true"),
        ("'a\\n\"'", r#""a\\n\"""#),
        (
            r#""\t\"\\\b\f\n\r\e\x41\u00e9\U0001F600""#,
            r#""\t\"\\\u{8}\u{c}\n\r\u{1b}Aé😀""#,
        ),
        ("'''\r\na\\b\n''c'''''", r#""a\\b\n''c''""#),
        ("\"\"\"a\r\nb\"\"\"", r#""a\r\nb""#),
        (
            "\"\"\"\na \\  \n\n   b\\\"\"\"\\\"c\"\"\"\"",
            r#""a b\"\"\"\"c\"""#,
        ),
    ] {
        assert_eq!(
            json(&format!("v = {text}")),
            format!("{{v:{value}}}"),
            "{text}"
        );
    }
}

#[test]
fn a_date_or_time_is_a_string_with_its_own_text() {
    for (text, value) in [
        ("1979-05-27T07:32:00Z", "1979-05-27T07:32:00Z"),
        (
            "1979-05-27 00:32:00.120-07:00",
            "1979-05-27T00:32:00.120-07:00",
        ),
        ("1979-05-27t07:32z", "1979-05-27T07:32z"),
        (
            "1979-05-27 07:32:00.0123456789000",
            "1979-05-27T07:32:00.0123456789000",
        ),
        ("2024-02-29", "2024-02-29"),
        ("07:32:00.1200", "07:32:00.1200"),
        ("07:32", "07:32"),
        ("23:59:60", "23:59:60"),
    ] {
        assert_eq!(
            json(&format!("v = [{text}]")),
            format!("{{v:[{value:?}]}}"),
            "{text}"
        );
    }
}

#[test]
fn a_date_or_time_that_does_not_exist_is_refused() {
    for (text, message) in [
        ("2023-02-29", "invalid date, expected day between 01 and 28"),
        ("1900-02-29", "invalid date, expected day between 01 and 28"),
        (
            "2023-13-01",
            "invalid date, expected month between 01 and 12",
        ),
        ("24:00:00", "invalid time, expected hour between 00 and 23"),
        (
            "23:59:61",
            "invalid time, expected second between 00 and 60",
        ),
        (
            "2023-01-01T00:00:00+24:00",
            "invalid offset, expected hours between 00 and 23",
        ),
        ("7:32:00", "invalid time, expected a two-digit hour (HH)"),
    ] {
        assert_eq!(
            refused(&format!("v = {text}")),
            (text, message.to_owned()),
            "{text}"
        );
    }
    for text in [
        "2023-01-01  00:00:00",
        "2023-01-01T",
        "2023-01-01x",
        "2023-01-01T00",
        "2023-01-01T00:00:00.",
        "2023-01-01T00:00.5",
        "00:00:00Z",
        "2023-01-01Z",
        "2023-01-01 a",
    ] {
        assert_eq!(refused(&format!("v = {text}")).0, text);
    }
}

#[test]
fn a_number_that_no_type_holds_is_refused() {
    let long = "9".repeat(100_000);
    let outside = "the integer is outside the range of `Int`";
    for (text, message) in [
        ("9223372036854775808", outside),
        ("0x8000000000000000", outside),
        (&long, outside),
        ("1e999", "the number is too large for a `Float`"),
        ("inf", "the number is not finite"),
        ("-inf", "the number is not finite"),
        ("+nan", "the number is not finite"),
        ("0x", "the integer has no digits"),
    ] {
        let document = format!("v = [{text}]");
        assert_eq!(refused(&document), (text, message.to_owned()));
    }
}

#[test]
fn a_refusal_points_at_its_reason() {
    for (text, at, message) in [
        ("a", "", "key with no value, expected `=`"),
        ("a =", "", "expected a value"),
        ("= 1", "", "expected a key"),
        ("a. = 1", "", "expected a key"),
        ("[]", "", "expected a key"),
        ("a = {b}", "", "expected a value"),
        (
            "a = 1 = 2",
            "",
            "unexpected key or value, expected newline, `#`",
        ),
        (
            "[a] b = 1",
            "",
            "unexpected key or value, expected newline, `#`",
        ),
        (
            "a = é",
            "é",
            "string values must be quoted, expected literal string",
        ),
        ("a = 01", "0", "unexpected leading zero"),
        ("a = [1,, 2]", ",", "extra comma in array, expected value"),
        (
            "a = 1\rb = 2",
            "",
            "carriage return must be followed by newline, expected newline",
        ),
        (
            "a = 1 # \u{1}",
            "",
            "invalid comment character, expected printable characters",
        ),
    ] {
        assert_eq!(refused(text), (at, message.to_owned()), "{text}");
    }
    let refusal = root("a = 1\nb = [\nc = 2").unwrap_err();
    assert_eq!(refusal.span.start, 12, "the first of the errors");
}

#[test]
fn a_key_or_table_that_is_defined_twice_is_refused() {
    for (text, at, first) in [
        ("a = 1\n'a' = 2", "'a'", 0),
        ("a = {b = 1, b = 2}", "b", 5),
        ("a = [{b = 1, \"b\" = 2}]", "\"b\"", 6),
        ("a.b = 1\na.b = 2", "b", 2),
        ("[a]\n[a]", "a", 1),
        ("[a]\nb = 1\n[a.b]", "b", 4),
        ("[a.b]\n[a]\nb = 1", "b", 3),
        ("a.b = 1\n[a]", "a", 0),
        ("[a]\nb.c = 1\n[a.b]", "b", 4),
        ("[a.b.c]\n[a]\nb.x = 1\n[a.b]", "b", 3),
        ("[[a]]\n[a]", "a", 2),
        ("[a]\n[[a]]", "a", 1),
        ("[a.b]\n[[a]]", "a", 1),
        ("a = []\n[[a]]", "a", 0),
        ("a = {}\n[a]", "a", 0),
    ] {
        let refusal = root(text).expect_err(text);
        assert_eq!(refusal.message, "the document defines this key twice");
        assert_eq!(&text[refusal.span.range()], at, "{text}");
        assert_eq!(refusal.labels[0].span.start, first, "{text}");
        assert!(first < refusal.span.start, "{text}");
    }
    assert!(root("a.a = 1\nb.a = 1\nc = [{a = 1}, {a = 1}]\n[[d]]\na = 1\n[[d]]\na = 1").is_ok());
}

#[test]
fn a_key_adds_only_to_a_table_that_is_open_to_it() {
    let value = "this key has a value that is not open to further keys";
    let table = "a dotted key cannot add to a table that a header defines";
    for (text, message) in [
        ("a = 1\na.b = 2", value),
        ("a = {}\na.b = 2", value),
        ("a = {}\n[a.b]", value),
        ("a = [{}]\n[[a.b]]", value),
        ("a = {b = {}, b.c = 1}", value),
        ("[a.b]\n[a]\nb.c = 1", table),
        ("[a.b.c]\n[a]\nb.c.d = 1", table),
        ("[[a.b]]\n[a]\nb.c = 1", table),
    ] {
        let refusal = root(text).expect_err(text);
        assert_eq!(refusal.message, message, "{text}");
        assert!(refusal.labels[0].span.start < refusal.span.start, "{text}");
    }
}

#[test]
fn nesting_is_limited_before_the_stack_is() {
    // The frames of an unoptimized parser are large.
    let read_on_a_small_stack = |text: String| {
        std::thread::Builder::new()
            .stack_size(4 * 1024 * 1024)
            .spawn(move || root(&text).map(|_| ()).map_err(|refusal| refusal.message))
            .unwrap()
            .join()
            .unwrap()
    };
    let path = |parts: usize| vec!["a"; parts].join(".");
    type Nested<'a> = &'a dyn Fn(usize) -> String;
    let shapes: [Nested<'_>; 7] = [
        &|n| format!("a={}{}", "[".repeat(n - 1), "]".repeat(n - 1)),
        &|n| format!("a={}{}", "{a=".repeat(n - 2) + "{", "}".repeat(n - 1)),
        &|n| format!("{}=1", path(n)),
        &|n| format!("[{}]", path(n - 1)),
        &|n| format!("[[{}]]", path(n - 2)),
        &|n| format!("[a]\n{}={{}}", path(n - 2)),
        &|n| format!("a=[{{{}=[]}}]", path(n - 3)),
    ];
    for shape in shapes {
        let text = shape(MAX_DEPTH);
        assert_eq!(read_on_a_small_stack(text), Ok(()));
        for levels in [MAX_DEPTH + 1, 1_000_000] {
            assert_eq!(
                read_on_a_small_stack(shape(levels)),
                Err("the document is nested deeper than 200 levels".to_owned())
            );
        }
    }
    let headers = format!("[[a]]\n[[a{}]]", ".a".repeat(99)) + &"\n[[a.b]]".repeat(3);
    assert!(root(&headers).is_ok());
}
