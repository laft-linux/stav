use insta::assert_snapshot;
use proptest::prelude::*;
use proptest::sample::select;

use super::*;

fn document(text: &str) -> Object {
    json::read(text).unwrap_or_else(|refusal| panic!("{text}\n{refusal:?}"))
}

fn imported(text: &str) -> String {
    program(&document(text), "Root").unwrap_or_else(|refusal| panic!("{text}\n{refusal:?}"))
}

/// Returns the declarations of the program of `text`, each on one line.
fn declarations(text: &str) -> Vec<String> {
    let mut declarations = Vec::new();
    for item in imported(text).split("struct ").skip(1) {
        let item = item.split('}').next().unwrap();
        let words: Vec<&str> = item.split_whitespace().collect();
        declarations.push(words.join(" "));
    }
    declarations
}

#[test]
fn a_document_gives_its_types_and_blocks() {
    let text = r#"{"port": 8080, "Content Type": "x",
        "servers": {"a": {"p": 1}, "b": {"p": 2, "q": null}}}"#;
    assert_snapshot!(imported(text), @r#"
    struct Root {
      port:         Int
      content_type: Str as "Content Type"
      servers:      Map<Str, Server> block server
    }

    struct Server {
      p: Int
      q: Option<Data>
    }

    port         = 8080
    content_type = "x"

    server a { p = 1 }
    server b { p = 2, q = none }
    "#);
}

#[test]
fn entries_are_blocks_in_bodies_and_literals_in_values() {
    let text = r#"{
        "app": {"servers": {"a": {"p": 1}, "x y": {"p": 2}}, "tls": {"cert": null}, "spare": {}},
        "hosts": [
            {"disks": {"a": {"p": 1}, "b": {"p": 2}}},
            {"disks": {}}
        ]
    }"#;
    assert_snapshot!(imported(text), @r#"
    struct Root {
      app:   App
      hosts: List<Host>
    }

    struct App {
      servers: Map<Str, Server> block server
      tls:     Tls
      spare:   Map<Str, Data>
    }

    struct Server {
      p: Int
    }

    struct Tls {
      cert: Data
    }

    struct Host {
      disks: Map<Str, Disk> block disk
    }

    struct Disk {
      p: Int
    }

    app {
      server a { p = 1 }
      server "x y" { p = 2 }
      tls { cert = none }
      spare = {}
    }

    hosts = [{ disks = { a = { p = 1 }, b = { p = 2 } } }, { disks = {} }]
    "#);
}

#[test]
fn an_empty_map_beside_a_full_one_stays() {
    let text = r#"{"hosts": {
        "a": {"disks": {"x": {"p": 1}, "y": {"p": 2}}},
        "b": {"disks": {}}
    }}"#;
    let program = imported(text);
    assert!(program.contains("host b { disks = {} }"), "{program}");
}

#[test]
fn the_values_of_a_place_give_its_type() {
    for (values, ty) in [
        ("[]", "List<Data>"),
        ("[null]", "List<Data>"),
        ("[\"a\", \"b\"]", "List<Str>"),
        ("[true, null]", "List<Option<Bool>>"),
        ("[1, 2]", "List<Int>"),
        ("[1, 0.5]", "List<Float>"),
        ("[9007199254740993, 0.5]", "List<Data>"),
        ("[1152921504606846976, 0.5]", "List<Data>"),
        ("[1, \"a\"]", "List<Data>"),
        ("[1, \"a\", null]", "List<Data>"),
        ("[[1], [], null]", "List<Option<List<Int>>>"),
        ("[[1], {}]", "List<Data>"),
        ("{}", "Map<Str, Data>"),
        ("[{}, {}]", "List<Map<Str, Data>>"),
        ("{\"x y\": 1, \"z\": 0.5}", "Map<Str, Float>"),
        ("{\"x y\": null, \"z\": 1}", "Map<Str, Option<Int>>"),
        ("[{\"x y\": 1}, {}]", "List<Map<Str, Int>>"),
    ] {
        let text = format!("{{\"v\": {values}}}");
        assert_eq!(declarations(&text), [format!("Root {{ v: {ty}")], "{text}");
    }
}

#[test]
fn objects_that_are_no_map_give_a_struct() {
    for (values, declaration) in [
        ("{\"x\": 1, \"y\": 2}", "V { x: Int y: Int"),
        ("{\"in\": 1}", "V { field: Int as \"in\""),
        ("{\"x y\": null}", "V { x_y: Data as \"x y\""),
        (
            "{\"x y\": 1, \"z\": \"a\"}",
            "V { x_y: Int as \"x y\" z: Str",
        ),
        (
            "[{\"a\": 1}, {\"b\": 2}]",
            "V { a: Option<Int> b: Option<Int>",
        ),
        ("[{\"a\": null}, {}]", "V { a: Option<Data>"),
    ] {
        let text = format!("{{\"v\": {values}}}");
        assert_eq!(declarations(&text)[1], declaration, "{text}");
    }
    let one_key = r#"{"v": {"x": {"a": 1}}}"#;
    assert_eq!(
        declarations(one_key),
        ["Root { v: V", "V { x: X", "X { a: Int"]
    );
    let nothing_shared = r#"{"v": {"x": {"a": 1}, "y": {"b": 1}}}"#;
    assert_eq!(declarations(nothing_shared)[1], "V { x: X y: Y");
}

#[test]
fn a_key_that_is_no_name_gives_one() {
    for (key, field) in [
        ("a-b", "a-b"),
        ("_", "_"),
        ("Content Type", "content_type"),
        (" $a§/b_c!", "a_b_c"),
        ("__ x", "x"),
        ("12", "field_12"),
        ("type", "field"),
        ("☃", "field"),
        ("", "field"),
        (&"ab ".repeat(100), &"ab_".repeat(22)[..64]),
        (&"a".repeat(255), &"a".repeat(255)),
        (&"a".repeat(256), &"a".repeat(64)),
    ] {
        let text = format!("{{\"{key}\": 1}}");
        let declaration = &declarations(&text)[0];
        assert!(
            declaration.starts_with(&format!("Root {{ {field}: Int")),
            "{declaration}"
        );
        assert_eq!(declaration.contains(" as "), key != field, "{declaration}");
    }
}

#[test]
fn a_taken_field_name_gets_a_suffix() {
    assert_eq!(
        declarations(r#"{"a b": 1, "a/b": 2, "a_b": 3, "a_b_2": 4, "a.b": 5}"#),
        [
            "Root { a_b_3: Int as \"a b\" a_b_4: Int as \"a/b\" a_b: Int a_b_2: Int a_b_5: Int as \"a.b\""
        ]
    );
}

#[test]
fn a_struct_is_named_after_the_nearest_field() {
    for (key, value, name) in [
        ("httpServer", "{\"x\": 1}", "HttpServer"),
        ("http-server", "{\"x\": 1}", "HttpServer"),
        ("HTTP 2fa", "{\"x\": 1}", "HTTP2fa"),
        ("123", "{\"x\": 1}", "Item123"),
        ("☃", "{\"x\": 1}", "Item"),
        ("hosts", "{\"x\": 1}", "Hosts"),
        ("hosts", "[[{\"x\": 1}]]", "Host"),
        ("class", "[{\"x\": 1}]", "Class"),
        ("v1s", "[{\"x\": 1}]", "V1s"),
        ("s", "[{\"x\": 1}]", "S"),
        ("str", "{\"x\": 1}", "Str2"),
        ("result", "{\"x\": 1}", "Result2"),
        ("roots", "[{\"x\": 1}]", "Root2"),
        (
            &"a".repeat(255),
            "{\"x\": 1}",
            &format!("A{}", "a".repeat(63)),
        ),
    ] {
        let text = format!("{{\"{key}\": {value}}}");
        let declaration = &declarations(&text)[1];
        assert_eq!(*declaration, format!("{name} {{ x: Int"), "{text}");
    }
}

#[test]
fn a_map_of_structs_has_blocks_when_their_name_is_free() {
    let entries = r#"{"a": {"p": 1}, "b": {"p": 2}}"#;
    for (fields, block) in [
        (format!(r#""servers": {entries}"#), Some("server")),
        (format!(r#""Servers": {entries}"#), Some("Server")),
        (format!(r#""server list": {entries}"#), None),
        (format!(r#""ifs": {entries}"#), None),
        (format!(r#""types": {entries}"#), None),
        (format!(r#""class": {entries}"#), None),
        (format!(r#""servers": {entries}, "server": 1"#), None),
    ] {
        let declaration = &declarations(&format!("{{{fields}}}"))[0];
        let kind = declaration.split_once(" block ").map(|(_, kind)| kind);
        assert_eq!(kind, block, "{declaration}");
    }
}

#[test]
fn a_document_beyond_a_limit_is_refused_with_the_reason() {
    let many = |n: usize, item: fn(usize) -> String| {
        let items: Vec<String> = (0..n).map(item).collect();
        items.join(",")
    };
    let options = format!("{{\"a\":{}1{}}}", "[null,".repeat(199), "]".repeat(199));
    let wide = format!(
        "{{\"a\":{}{}{}}}",
        "[".repeat(199),
        many(20_000, |_| "1".into()),
        "]".repeat(199)
    );
    let escapes = format!("{{\"a\":\"{}\"}}", "\u{7f}".repeat(1 << 20));
    let sparse = format!("{{\"a\":[{}]}}", many(1500, |n| format!("{{\"k{n}\":1}}")));
    for (text, reason) in [
        (options, "nesting is deeper"),
        (wide, "it is larger than a source file"),
        (escapes, "it is larger than a source file"),
        (sparse, "its objects have so many different keys"),
    ] {
        let refusal = program(&document(&text), "Root").expect_err(reason);
        assert_eq!(
            refusal.message,
            "the program of this document exceeds a limit of Stav"
        );
        assert!(refusal.notes[0].starts_with(reason), "{:?}", refusal.notes);
    }
}

#[test]
fn a_document_of_the_deepest_nesting_is_imported() {
    for (open, close) in [("[", "]"), ("{\"a\":", "}"), ("{\"b c\":[", "]}")] {
        let levels = if close.len() == 2 { 99 } else { 199 };
        let text = format!("{{\"a\":{}1{}}}", open.repeat(levels), close.repeat(levels));
        imported(&text);
    }
}

/// Writes a document as JSON.
fn json_of(value: &document::Value) -> String {
    use document::Value;
    let string = |text: &str| serde_json::to_string(text).unwrap();
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(value) => value.to_string(),
        Value::Int(value) => value.to_string(),
        Value::Float(value) => format!("{value:?}"),
        Value::Str(text) => string(text),
        Value::List(items) => {
            let items: Vec<_> = items.iter().map(json_of).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(entries) => {
            let entries = entries.iter();
            let entries: Vec<_> = entries
                .map(|(key, value)| format!("{}:{}", string(key), json_of(value)))
                .collect();
            format!("{{{}}}", entries.join(","))
        }
    }
}

/// Returns `object` without anything that holds a `null`, which TOML lacks.
fn without_nulls(object: Object) -> Object {
    use document::Value;
    fn kept(value: Value) -> Option<Value> {
        match value {
            Value::Null => None,
            Value::List(items) => Some(Value::List(items.into_iter().filter_map(kept).collect())),
            Value::Object(object) => Some(Value::Object(without_nulls(object))),
            value => Some(value),
        }
    }
    let entries = object.into_iter();
    entries
        .filter_map(|(key, value)| Some((key, kept(value)?)))
        .collect()
}

/// Writes documents as TOML, in the forms that `styles` picks in turn.
struct TomlWriter<'a> {
    out: String,
    styles: std::iter::Cycle<std::slice::Iter<'a, bool>>,
}

impl TomlWriter<'_> {
    fn style(&mut self) -> bool {
        *self.styles.next().unwrap()
    }

    fn key(&mut self, key: &str) -> String {
        let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        match !key.is_empty() && key.bytes().all(plain) && self.style() {
            true => key.to_owned(),
            false => self.string(key),
        }
    }

    fn string(&mut self, text: &str) -> String {
        if !text.contains(|c: char| c == '\'' || c.is_control()) && self.style() {
            return format!("'{text}'");
        }
        let mut out = "\"".to_owned();
        for c in text.chars() {
            match c {
                '"' | '\\' => out.extend(['\\', c]),
                c if c.is_control() => out.push_str(&format!("\\u{:04x}", u32::from(c))),
                c => out.push(c),
            }
        }
        out + "\""
    }

    fn value(&mut self, value: &document::Value) -> String {
        use document::Value;
        match value {
            Value::Null => unreachable!("TOML has no `null`"),
            Value::Bool(value) => value.to_string(),
            Value::Int(value) if *value >= 0 && self.style() => format!("{value:#x}"),
            Value::Int(value) => value.to_string(),
            Value::Float(value) => format!("{value:?}"),
            Value::Str(text) => self.string(text),
            Value::List(items) => {
                let items: Vec<_> = items.iter().map(|item| self.value(item)).collect();
                format!("[{}]", items.join(",\n"))
            }
            Value::Object(entries) => {
                let mut fields = Vec::new();
                for (key, value) in entries {
                    let key = self.key(key);
                    self.field(key, value, &mut fields);
                }
                format!("{{{}}}", fields.join(", "))
            }
        }
    }

    /// Adds what gives `path` its value: one entry, or the ones of dotted keys.
    fn field(&mut self, path: String, value: &document::Value, fields: &mut Vec<String>) {
        match value {
            document::Value::Object(entries) if !entries.is_empty() && self.style() => {
                for (key, value) in entries {
                    let path = format!("{path}.{}", self.key(key));
                    self.field(path, value, fields);
                }
            }
            value => {
                let value = self.value(value);
                fields.push(format!("{path} = {value}"));
            }
        }
    }

    /// Writes the entries of the table that the last header opened. Tables at
    /// the end can have headers of their own.
    fn table(&mut self, path: &str, object: &Object) {
        use document::Value;
        let headed = |value: &Value| match value {
            Value::Object(_) => true,
            Value::List(items) => {
                !items.is_empty() && items.iter().all(|item| matches!(item, Value::Object(_)))
            }
            _ => false,
        };
        let tail = object.iter().rev();
        let tail = tail.take_while(|(_, value)| headed(value)).count();
        let (body, tail) = object.split_at(object.len() - if self.style() { tail } else { 0 });
        let mut fields = Vec::new();
        for (key, value) in body {
            let key = self.key(key);
            self.field(key, value, &mut fields);
        }
        for field in fields {
            self.out.push_str(&field);
            self.out.push('\n');
        }
        for (key, value) in tail {
            let path = match path {
                "" => self.key(key),
                path => format!("{path}.{}", self.key(key)),
            };
            let (tables, open, close) = match value {
                Value::List(tables) => (&tables[..], "[[", "]]"),
                table => (std::slice::from_ref(table), "[", "]"),
            };
            for table in tables {
                let Value::Object(object) = table else {
                    unreachable!("only tables have headers");
                };
                self.out.push_str(&format!("{open}{path}{close}\n"));
                self.table(&path, object);
            }
        }
    }
}

/// Writes a document as YAML, in the forms that `styles` picks in turn.
struct YamlWriter<'a> {
    styles: std::iter::Cycle<std::slice::Iter<'a, bool>>,
    /// The lists and objects that have an anchor, whose name is the position.
    anchored: Vec<document::Value>,
}

impl YamlWriter<'_> {
    fn style(&mut self) -> bool {
        *self.styles.next().unwrap()
    }

    fn string(&mut self, text: &str) -> String {
        let word = text.starts_with(|c: char| c.is_ascii_alphabetic())
            && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b' ')
            && !text.ends_with(' ');
        match word && self.style() {
            true => text.to_owned(),
            false if !text.contains(char::is_control) && self.style() => {
                format!("'{}'", text.replace('\'', "''"))
            }
            false => serde_json::to_string(text).unwrap(),
        }
    }

    fn scalar(&mut self, value: &document::Value) -> String {
        use document::Value;
        match value {
            Value::Null if self.style() => "~".to_owned(),
            Value::Str(text) => self.string(text),
            Value::Int(value) if *value >= 0 && self.style() => format!("{value:#o}"),
            Value::List(_) => "[]".to_owned(),
            Value::Object(_) => "{}".to_owned(),
            value => json_of(value),
        }
    }

    fn flow(&mut self, value: &document::Value) -> String {
        use document::Value;
        match value {
            Value::List(items) => {
                let items: Vec<_> = items.iter().map(|item| self.flow(item)).collect();
                format!("[{}]", items.join(", "))
            }
            Value::Object(entries) => {
                let entries = entries.iter();
                let entries: Vec<_> = entries
                    .map(|(key, value)| format!("{}: {}", self.string(key), self.flow(value)))
                    .collect();
                format!("{{{}}}", entries.join(", "))
            }
            value => self.scalar(value),
        }
    }

    /// Returns what stands after `:` or `-`, with the entries on lines of
    /// their own at `indent`.
    fn block(&mut self, value: &document::Value, indent: usize) -> String {
        use document::Value;
        let full = match value {
            Value::List(items) => !items.is_empty(),
            Value::Object(entries) => !entries.is_empty(),
            _ => false,
        };
        if !full {
            return format!(" {}\n", self.scalar(value));
        }
        if let Some(at) = self.anchored.iter().position(|other| other == value) {
            return format!(" *n{at}\n");
        }
        let anchor = match self.style() {
            true => {
                self.anchored.push(value.clone());
                format!(" &n{}", self.anchored.len() - 1)
            }
            false => String::new(),
        };
        if self.style() {
            return format!("{anchor} {}\n", self.flow(value));
        }
        let mut out = format!("{anchor}\n");
        let margin = " ".repeat(indent);
        match value {
            Value::List(items) => {
                for item in items {
                    out += &format!("{margin}-{}", self.block(item, indent + 2));
                }
            }
            Value::Object(entries) => {
                for (key, value) in entries {
                    let key = self.string(key);
                    out += &format!(
                        "{margin}? {key}\n{margin}:{}",
                        self.block(value, indent + 1)
                    );
                }
            }
            _ => unreachable!("only a list or an object is full"),
        }
        out
    }
}

/// Keys that share stems, that are keywords or that need quotes. There are
/// few, so that generated objects often look alike.
fn a_key() -> impl Strategy<Value = String> {
    let keys = vec![
        "a", "b", "a b", "a/b", "a_b", "servers", "server", "Servers", "hosts", "type", "types",
        "in", "self", "none", "_", "", "☃", "12", "x-1", "x1.2", "x.y", "Str", "Root", "check",
        "hidden", "default", "force", "#{a}", "\"", "\\", "\n\0", "field", "field_2", "a@1:b",
    ];
    prop_oneof![8 => select(keys).prop_map(str::to_owned), 1 => any::<String>()]
}

fn an_object(value: impl Strategy<Value = document::Value>) -> impl Strategy<Value = Object> {
    prop::collection::vec((a_key(), value), 0..6).prop_map(|entries| {
        let mut keys = std::collections::HashSet::new();
        let entries = entries.into_iter();
        entries
            .filter(|(key, _)| keys.insert(key.clone()))
            .map(|(key, value)| (key.into(), value))
            .collect()
    })
}

fn a_document() -> impl Strategy<Value = Object> {
    use document::Value;
    let scalar = prop_oneof![
        2 => Just(Value::Null),
        1 => any::<bool>().prop_map(Value::Bool),
        2 => (-3..3i64).prop_map(Value::Int),
        1 => any::<i64>().prop_map(Value::Int),
        1 => Just(Value::Int(i64::MIN)),
        1 => select(vec![0.5, -0.0, 1e21, 1e-7]).prop_map(Value::Float),
        1 => any::<f64>().prop_filter("a finite number", |f| f.is_finite()).prop_map(Value::Float),
        2 => any::<String>().prop_map(|text| Value::Str(text.into())),
        1 => a_key().prop_map(|text| Value::Str(text.into())),
    ];
    let value = scalar.prop_recursive(5, 60, 6, |value| {
        prop_oneof![
            1 => prop::collection::vec(value.clone(), 0..5).prop_map(Value::List),
            2 => an_object(value).prop_map(Value::Object),
        ]
    });
    an_object(value)
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::with_cases(512)
    })]

    /// `program` itself checks and evaluates the text and compares its value
    /// with the document.
    #[test]
    fn a_program_holds_the_data_of_its_document(entries in a_document()) {
        let text = json_of(&document::Value::Object(entries.clone()));
        let read = json::read(&text);
        prop_assert_eq!(read.as_ref(), Ok(&entries), "{}", text);
        let first = program(&entries, "Root");
        prop_assert!(first.is_ok(), "{}\n{:?}", text, first);
        let first = first.unwrap();
        prop_assert_eq!(stav::format(&first), Ok(first.clone()));
        prop_assert_eq!(program(&entries, "Root"), Ok(first.clone()));
        let schema = infer::infer(&entries, "Root");
        let (_, least) = write::write(&entries, &schema).unwrap();
        prop_assert!(least <= first.len() + 1, "{} {}\n{}", least, first.len(), first);
    }

    #[test]
    fn a_program_holds_the_data_of_its_toml_document(
        entries in a_document(),
        styles in prop::collection::vec(any::<bool>(), 1..40),
    ) {
        let entries = without_nulls(entries);
        let mut writer = TomlWriter { out: String::new(), styles: styles.iter().cycle() };
        writer.table("", &entries);
        let text = writer.out;
        let read = toml::read(&text);
        prop_assert_eq!(read.as_ref(), Ok(&entries), "{}", text);
        let first = program(&entries, "Root");
        prop_assert!(first.is_ok(), "{}\n{:?}", text, first);
        prop_assert_eq!(stav::format(first.as_ref().unwrap()), first.clone().map_err(|_| vec![]));
        prop_assert_eq!(program(&read.unwrap(), "Root"), first);
    }

    #[test]
    fn a_program_holds_the_data_of_its_yaml_document(
        entries in a_document(),
        styles in prop::collection::vec(any::<bool>(), 1..40),
    ) {
        let mut writer = YamlWriter { styles: styles.iter().cycle(), anchored: Vec::new() };
        let text = format!("---{}", writer.block(&document::Value::Object(entries.clone()), 0));
        let read = yaml::read(&text);
        prop_assert_eq!(read.as_ref(), Ok(&entries), "{}", text);
        let first = program(&entries, "Root");
        prop_assert!(first.is_ok(), "{}\n{:?}", text, first);
        prop_assert_eq!(program(&read.unwrap(), "Root"), first);
    }

    #[test]
    fn any_yaml_text_is_read_or_refused_inside_it(
        text in "([ab]: ?|\n *- |\n *[ab]: |[\\[\\]{},:&*!|>?%@#~<\"'\\\\ .+\\-0-9abeoxn\n\r\t\u{e9}\u{feff}\u{0}]|&a |\\*a|--- ?|\\.\\.\\.\n){0,40}",
    ) {
        if let Err(refusal) = yaml::read(&text) {
            prop_assert!(text.get(refusal.span.range()).is_some());
            prop_assert!(refusal.labels.iter().all(|label| text.get(label.span.range()).is_some()));
        }
    }

    #[test]
    fn any_toml_text_is_read_or_refused_inside_it(
        text in "([ab.]{1,3} ?= ?|[\\[\\]{},.=\"'\\\\ _:+\\-0-9abefinortuxzT#\n\r\t\u{e9}\u{1}]|\n\\[{1,2}[ab.]{1,3}\\]{1,2}\n){0,40}",
    ) {
        match toml::read(&text) {
            Ok(entries) => {
                let parsed: ::toml::Table = ::toml::from_str(&text).unwrap();
                prop_assert_eq!(parsed.len(), entries.len());
            }
            Err(refusal) => prop_assert!(text.get(refusal.span.range()).is_some()),
        }
    }

    #[test]
    fn any_text_is_read_or_refused_inside_it(text in "[{}\\[\\]\",:0-9eE+\\-.\\\\u a-dntrulfs\u{e9}\n]{0,60}") {
        for text in [text.clone(), format!("{{\"a\":{text}}}"), format!("{{\"{text}")] {
            match json::read(&text) {
                Ok(entries) => {
                    let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
                    prop_assert_eq!(parsed.as_object().map(|o| o.len()), Some(entries.len()));
                }
                Err(refusal) => prop_assert!(text.get(refusal.span.range()).is_some()),
            }
        }
    }
}
