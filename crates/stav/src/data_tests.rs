use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::{EnumAccess, IgnoredAny, MapAccess, VariantAccess};

use super::*;
use crate::check::{Host, ImportRoot, MemoryLoader, RootSpec, Source};
use crate::{AttrPath, Limits, check};

#[path = "data/agreement_tests.rs"]
mod agreement;

const DOCUMENT: &str = "app/doc.stav";

/// Checks the document `text` as the only entry of a program.
fn program(schema: &str, text: &str) -> Checked {
    let mut host = Host::new(MemoryLoader::new().with_file(DOCUMENT, text));
    host.prelude.push(Source::new("schema.stav", schema));
    let mut spec = RootSpec::new("Root", vec![DOCUMENT.into()], vec![ImportRoot::new("app")]);
    spec.editions = Edition::FIRST..=Edition::PROBE;
    check(&host, &spec).unwrap_or_else(|errors| panic!("{schema}\n{errors}"))
}

fn reader(schema: &str) -> DataReader {
    reader_of(schema, Edition::FIRST)
}

fn reader_of(schema: &str, edition: Edition) -> DataReader {
    program(schema, "")
        .data_reader(edition)
        .unwrap_or_else(|errors| panic!("{schema}\n{errors}"))
}

/// Reads `text` as the reader must agree with: by checking and evaluating it.
fn evaluated<T: DeserializeOwned>(schema: &str, text: &str) -> Result<T, String> {
    let mut host = Host::new(MemoryLoader::new().with_file(DOCUMENT, text));
    host.prelude.push(Source::new("schema.stav", schema));
    let mut spec = RootSpec::new("Root", vec![DOCUMENT.into()], vec![ImportRoot::new("app")]);
    spec.editions = Edition::FIRST..=Edition::PROBE;
    let checked = check(&host, &spec).map_err(|e| e.to_string())?;
    let evaluated = checked
        .eval(&Limits::default())
        .map_err(|e| e.to_string())?;
    evaluated.get(&AttrPath::root()).map_err(|e| e.to_string())
}

/// Everything a type can see of a value: each call that serde makes.
#[derive(Debug, Clone, PartialEq)]
enum Seen {
    Unit,
    Bool(bool),
    Int(i64),
    /// The bits, so that the two zeros differ.
    Float(u64),
    Str(String),
    Bytes(Vec<u8>),
    Seq(Vec<Seen>),
    Map(Vec<(String, Seen)>),
}

impl<'de> Deserialize<'de> for Seen {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(SeenVisitor)
    }
}

struct SeenVisitor;

impl<'de> Visitor<'de> for SeenVisitor {
    type Value = Seen;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any value")
    }

    fn visit_unit<E>(self) -> Result<Seen, E> {
        Ok(Seen::Unit)
    }

    fn visit_bool<E>(self, v: bool) -> Result<Seen, E> {
        Ok(Seen::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Seen, E> {
        Ok(Seen::Int(v))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Seen, E> {
        Ok(Seen::Float(v.to_bits()))
    }

    fn visit_str<E>(self, v: &str) -> Result<Seen, E> {
        Ok(Seen::Str(v.to_owned()))
    }

    fn visit_bytes<E>(self, v: &[u8]) -> Result<Seen, E> {
        Ok(Seen::Bytes(v.to_vec()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Seen, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = seq.next_element()? {
            items.push(item);
        }
        Ok(Seen::Seq(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Seen, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = map.next_entry()? {
            entries.push(entry);
        }
        Ok(Seen::Map(entries))
    }
}

/// Asserts that the reader accepts `text` and agrees with an evaluation.
#[track_caller]
fn accepts(schema: &str, text: &str) -> Seen {
    let read = reader(schema).read::<Seen>(text);
    let read = read.unwrap_or_else(|e| panic!("{e} at {:?}\n{schema}\n{text}", e.span()));
    assert_eq!(Ok(&read), evaluated(schema, text).as_ref(), "{text}");
    read
}

/// Asserts that the reader refuses `text`, and returns the text at the place
/// of the error and its message.
#[track_caller]
fn refuses(schema: &str, text: &str) -> (String, String) {
    let error = reader(schema)
        .read::<Seen>(text)
        .expect_err(&format!("the reader refuses\n{text}"));
    let place = &text[error.span().range()];
    (place.to_owned(), error.message().to_owned())
}

const SHAPES: &str = "\
type Level = low | none.1 | none-x | high
type Task = idle | remove(id: Int, note: Str = \"\") | path(at: Int) | ok(v: Int) | empty()
struct Inner { n: Int where 0..=9 = 3, tags: List<Str where 1..=3> = [], need: Bool }
struct Root {
  first: Int = 1
  inner: Inner = { need = true }
  levels: Set<Level> = [low, Level.high]
  by_level: Map<Level, Float> = {}
  names: Map<Str, Int> where ..=3 = {}
  maybe: Option<List<Int>>
  level: Level = low
  task: Task = idle
  text: Str where matches(\"[a-z]*\") = \"\"
  ratio: Float where 0..1 = 0.5
  bytes: Bytes = b\"\"
  hidden secret: Int = 7
  probe: Bool = false
  perhaps: Option<Level>
}
fn ok(n: Int) -> Int = n
fn high(n: Int) -> Int = n
";

#[test]
fn a_document_reads_in_any_layout() {
    for text in [
        "",
        "\n\n",
        "first = 2",
        "first=2\n,\n\ninner =\n  exact(\n{ n = 4\n\n tags = [ \"a\" \n, \"b\", ], need=true , }\n , )\n",
        "first = 2, level = none.1, probe = true,",
        "inner = exact ({need = false})\nprobe = true",
        "levels = exact([low, none.1, none-x\nLevel\n.\nhigh])",
        "by_level = exact({\"low\" = -0.0\n\"none.1\" = 1e3, \"high\" = 0.1E-2})",
        "names = exact({\"\\u{61}\" = 1, \"b\" = - \n 2})",
        "maybe = exact(none)",
        "maybe = exact([(-9223372036854775807 - 1), 9223372036854775807, (\n-\n9223372036854775807\n-\n1\n)])",
        "task = exact(idle)",
        "task = exact(remove(id = 1, note = \"x\",))",
        "task = exact(Task . path\n(\nat\n=\n1))",
        "task = exact(Task.ok(v = 1))",
        "task = exact(empty())",
        "perhaps = none.1",
        "perhaps = none-x",
        "perhaps = none",
        "text = \"abc\"\nratio = 0.999\nbytes = b64\"AAEC\"",
    ] {
        accepts(SHAPES, text);
    }
}

#[test]
fn omitted_fields_take_their_defaults_and_given_values_do_not_merge() {
    let schema = "\
struct Inner { a: Map<Str, Int> = { \"x\" = 1 }, b: Option<Int> }
struct Root { a: Int = 1, b: Inner = { a = { \"y\" = 2 } }, c: Inner = {}, d: Bool, e: Map<Str, Int> = { \"z\" = 3 }, f: Int = 4 }";
    let int = |n| Seen::Int(n);
    let map = |entries: &[(&str, Seen)]| {
        Seen::Map(
            entries
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        )
    };
    let inner = |a: &[(&str, Seen)]| map(&[("a", map(a)), ("b", Seen::Unit)]);
    assert_eq!(
        accepts(schema, "d = true"),
        map(&[
            ("a", int(1)),
            ("b", inner(&[("y", int(2))])),
            ("c", inner(&[("x", int(1))])),
            ("d", Seen::Bool(true)),
            ("e", map(&[("z", int(3))])),
            ("f", int(4)),
        ])
    );
    assert_eq!(
        accepts(
            schema,
            "b = exact({})\nc = exact({ a = {} })\nd = true\ne = exact({})"
        ),
        map(&[
            ("a", int(1)),
            ("b", inner(&[("x", int(1))])),
            ("c", inner(&[])),
            ("d", Seen::Bool(true)),
            ("e", map(&[])),
            ("f", int(4)),
        ])
    );
}

#[test]
fn a_document_that_omits_fields_searches_each_field_once() {
    let work = |count: usize| {
        let fields: String = (0..count)
            .map(|i| format!("a{i}: Int = 0, b{i}: Int, "))
            .collect();
        let text: String = (0..count).map(|i| format!("b{i} = {i}\n")).collect();
        let reader = reader(&format!("struct Root {{ {fields}}}"));
        let (read, work) = crate::work::measured(|| reader.read::<Seen>(&text));
        let Seen::Map(entries) = read.unwrap() else {
            panic!("the root is a struct");
        };
        assert_eq!(entries.len(), 2 * count);
        work
    };
    let (short, long) = (work(100), work(400));
    assert!(long <= 5 * short, "{short} then {long}");
}

#[test]
fn what_is_not_plain_data_is_refused() {
    for (text, place) in [
        ("# comment\nfirst = 2", "#"),
        ("first = 2 # comment", "#"),
        ("first = 1 + 1", "+"),
        ("first = (1)", "("),
        ("first = ok(1)", "ok"),
        ("first = if true { 1 } else { 2 }", "if"),
        ("first = other", "other"),
        ("let x = 1", "let"),
        ("include \"./a.stav\"", "include"),
        ("import \"./a.stav\" as a", "import"),
        ("first = force(1)", "force"),
        ("first = default(1)", "default"),
        ("task = force(idle)", "force"),
        ("inner { need = true }", "{"),
        ("inner.n = 1", "."),
        ("text = \"#{1}\"", "#{"),
        ("text = \"\"\"a\"\"\"", "\""),
        ("text = r\"a\"", "r"),
        ("inner = exact(Inner { need = true })", "Inner"),
        ("inner = exact({ need = true } with { n = 1 })", "with"),
        ("maybe = exact([for x in [1] => x])", "for"),
    ] {
        let (found, message) = refuses(SHAPES, text);
        assert_eq!(found, place, "{text}: {message}");
        let data = ["(", "{", "\""].contains(&place);
        assert!(
            data || message.contains("not plain data"),
            "{text}: {message}"
        );
    }
}

#[test]
fn a_document_that_breaks_its_schema_is_refused_at_the_place() {
    for (text, place, message) in [
        ("first = true", "true", "expected an integer, found `true`"),
        ("first = 1.0", "1.0", "expected an integer, found a float"),
        (
            "ratio = 0",
            "0",
            "expected a float, which has a fraction or an exponent, found an integer",
        ),
        ("ratio = 1.0", "1.0", "1.0 is not in 0.0..1.0"),
        (
            "first = 9223372036854775808",
            "9223372036854775808",
            "the integer does not fit in 64 bits",
        ),
        (
            "first = -9223372036854775808",
            "-9223372036854775808",
            "the integer does not fit in 64 bits",
        ),
        (
            "ratio = (-9223372036854775807 - 1)",
            "(-9223372036854775807 - 1)",
            "expected a float, which has a fraction or an exponent, found an integer",
        ),
        (
            "ratio = 1e999",
            "1e999",
            "the float is too large to be finite",
        ),
        ("first = 01", "01", "the number has a leading zero"),
        (
            "first = 0x1",
            "x1",
            "this is not plain data: expected a line break, found `x1`",
        ),
        (
            "first = 1_0",
            "_0",
            "this is not plain data: expected a line break, found `_0`",
        ),
        (
            "first = 1 level = low",
            "level",
            "this is not plain data: expected a line break, found `level`",
        ),
        ("first = 1,, level = low", ",", "expected a name, found `,`"),
        (", first = 1", ",", "expected a name, found `,`"),
        (
            "inner = exact({ n = 10, need = true })",
            "10",
            "10 is not in 0..=9",
        ),
        (
            "inner = exact({ tags = [\"a\", \"\"], need = true })",
            "\"\"",
            "the length 0 is not in 1..=3",
        ),
        (
            "names = exact({ \"a\" = 1, \"b\" = 1, \"c\" = 1, \"d\" = 1 })",
            "{ \"a\" = 1, \"b\" = 1, \"c\" = 1, \"d\" = 1 }",
            "the length 4 is not in ..=3",
        ),
        (
            "text = \"aB\"",
            "\"aB\"",
            "the string does not match `[a-z]*`",
        ),
        ("text = \"a\\q\"", "\\", "the string has an invalid escape"),
        (
            "text = \"a\n\"",
            "\"a",
            "the string is not closed on its line",
        ),
        ("text = \"#", "\"#", "the string is not closed on its line"),
        (
            "text = \"a\r\"",
            "\r",
            "this is not plain data: expected text without a raw carriage return, found `\\r`",
        ),
        (
            "bytes = b\"\u{e9}\"",
            "b\"\u{e9}\"",
            "the byte literal is invalid",
        ),
        (
            "bytes = \"\"",
            "\"",
            "expected a byte literal, found a string",
        ),
        (
            "inner = { need = true }",
            "{",
            "expected `exact(...)` around the value, found `{`",
        ),
        (
            "first = exact(1)",
            "exact",
            "this is not plain data: expected an integer, found `exact`",
        ),
        (
            "level = exact(low)",
            "exact",
            "this is not plain data: expected a variant of the declared type, found `exact`",
        ),
        (
            "inner = exact({ need = true }, 1)",
            "1",
            "expected the `)` of `exact`, found `1`",
        ),
        (
            "level = Level.low",
            "Level.low",
            "a data document writes this variant as `low`",
        ),
        (
            "level = high",
            "high",
            "a data document writes this variant as `Level.high`",
        ),
        (
            "task = exact(path(at = 1))",
            "path",
            "a data document writes this variant as `Task.path`",
        ),
        (
            "task = exact(Other.path(at = 1))",
            "Other.path",
            "a data document writes this variant as `Task.path`",
        ),
        (
            "task = exact(remove(1, \"\"))",
            "1",
            "expected a name, found `1`",
        ),
        (
            "task = exact(empty)",
            ")",
            "expected the `(` of the payload, found `)`",
        ),
        (
            "task = exact(idle())",
            "(",
            "this is not plain data: expected `,` or `)`, found `(`",
        ),
        (
            "task = exact(remove(id = 1\nnote = \"\"))",
            "note",
            "this is not plain data: expected `,` or `)`, found `note`",
        ),
        (
            "level = low\nfirst = 1",
            "first",
            "`first` is given twice, or after a field that is declared later",
        ),
        (
            "first = 1\nfirst = 1",
            "first",
            "`first` is given twice, or after a field that is declared later",
        ),
        (
            "names = exact({ \"b\" = 1, \"a\" = 1 })",
            "\"a\"",
            "the keys of the map are not in order",
        ),
        (
            "names = exact({ \"a\" = 1, \"\\u{61}\" = 1 })",
            "\"\\u{61}\"",
            "the key is given twice",
        ),
        (
            "names = exact({ a = 1 })",
            "a",
            "this is not plain data: expected a string, found `a`",
        ),
        (
            "by_level = exact({ \"high\" = 1.0, \"low\" = 1.0 })",
            "\"low\"",
            "the keys of the map are not in order",
        ),
        (
            "by_level = exact({ \"mid\" = 1.0 })",
            "\"mid\"",
            "the key is not a variant of its type",
        ),
        (
            "levels = exact([low, low])",
            "low",
            "the elements of the set are not in order, or not distinct",
        ),
        (
            "levels = exact([none-x, none.1])",
            "none.1",
            "the elements of the set are not in order, or not distinct",
        ),
        (
            "inner = exact({ n = 1 })",
            " n = 1 }",
            "`need` has no value",
        ),
        (
            "secret = 1",
            "secret",
            "a data document cannot assign a hidden field",
        ),
        ("other = 1", "other", "there is no field `other` here"),
        (
            "\"first\" = 1",
            "\"first\"",
            "there is no field `\"first\"` here",
        ),
        (
            "task = exact(ok(v = 1))",
            "ok",
            "a data document writes this variant as `Task.ok`",
        ),
        (
            "maybe = none",
            "none",
            "expected `exact(...)` around the value, found `none`",
        ),
        (
            "#! edition 1\nfirst = 1",
            "#",
            "this is not plain data: expected a name, found a comment",
        ),
    ] {
        assert_eq!(
            refuses(SHAPES, text),
            (place.to_owned(), message.to_owned()),
            "{text}"
        );
    }
}

/// The language reads `remove` with one argument as a removal, also where the
/// variant has a second parameter with a default.
#[test]
fn a_variant_named_remove_needs_all_its_arguments_at_a_root_field() {
    let schema = "type Task = idle | remove(id: Int, note: Str = \"\")
struct Root { task: Task = idle, tasks: List<Task> = [] }";
    let text = "task = exact(remove(id = 1))";
    assert!(evaluated::<Seen>(schema, text).is_err());
    let (_, message) = refuses(schema, text);
    assert!(message.contains("removal"), "{message}");
    accepts(schema, "task = exact(remove(id = 1, note = \"\"))");
    accepts(schema, "tasks = exact([remove(id = 1)])");
}

#[test]
fn a_document_declares_the_edition_of_its_reader() {
    let schema = "type K = probe | b\nstruct Root { probe: Int = 1, k: K = b }";
    let directive = format!("#! edition {}\n", Edition::PROBE.number());
    let reader = reader_of(schema, Edition::PROBE);
    let read = |text: &str| reader.read::<Seen>(&format!("{directive}{text}"));
    let text = format!("{directive}\"probe\" = 2\n");
    assert_eq!(
        reader.read::<Seen>(&text).ok(),
        evaluated(schema, &text).ok()
    );
    assert!(read("\"probe\" = 2").is_ok());
    assert!(read("probe = 2").is_err());
    assert!(read("k = probe").is_err());
    assert!(read("#! edition 1\n\"probe\" = 2").is_err());
    let error = reader.read::<Seen>("\"probe\" = 2\n").unwrap_err();
    assert_eq!(
        error.message(),
        format!(
            "the document does not start with `{}`",
            directive.trim_end()
        )
    );
    refuses(schema, &text);
    accepts(schema, "probe = 2\nk = probe");
}

#[test]
fn a_document_may_be_larger_than_a_source_file() {
    let reader = reader("struct Root { text: Str = \"\" }");
    let text = "x".repeat(9 << 20);
    let document = format!("text = \"{text}\"");
    let read: BTreeMap<String, String> = reader.read(&document).unwrap();
    assert_eq!(read["text"], text);
    assert!(reader.read::<IgnoredAny>(&document).is_ok());
}

/// Reads documents around the depth limit, each once with `leaf` inside lists
/// and once inside the payloads of variants, which nest three levels each.
#[test]
fn a_document_reads_up_to_the_depth_limit_on_a_small_stack() {
    let agree = |schema: &str, text: &str| {
        let reader = reader(schema);
        let read = std::thread::scope(|scope| {
            let thread = std::thread::Builder::new().stack_size(64 * 1024);
            let read = || reader.read::<IgnoredAny>(text).is_ok();
            thread.spawn_scoped(scope, read).unwrap().join().unwrap()
        });
        assert_eq!(
            read,
            evaluated::<IgnoredAny>(schema, text).is_ok(),
            "{text}"
        );
        read
    };
    let nested =
        |depth: usize, leaf_type: &str, leaf: &str, open: &str, close: &str, ty: (&str, &str)| {
            let mut schema = format!("type A0 = {leaf_type}\n");
            for i in 0..depth {
                schema.push_str(&format!("type A{} = {}A{i}{}\n", i + 1, ty.0, ty.1));
            }
            schema.push_str(&format!("struct Root {{ v: A{depth} }}"));
            let text = format!(
                "v = exact({}{leaf}{})",
                open.repeat(depth),
                close.repeat(depth)
            );
            agree(&schema, &text)
        };
    for (ty, leaf, expected) in [
        ("Int", "1", 252),
        ("Int", "-1", 251),
        ("Int", "(-9223372036854775807 - 1)", 250),
        ("List<Int>", "[]", 252),
    ] {
        let fits = |depth| nested(depth, ty, leaf, "[", "]", ("List<", ">"));
        assert!(fits(expected), "{leaf}");
        assert!(!fits(expected + 1), "{leaf}");
    }
    let schema = |depth: usize| {
        let mut schema = "struct S0 { v: Int }\n".to_owned();
        for i in 0..depth {
            schema.push_str(&format!("struct S{} {{ v: K<S{i}> }}\n", i + 1));
        }
        format!(
            "type K<T> = remove(v: T) | no\nstruct Root {{ v: S{depth} }}\nfn remove(n: Int) -> Int = n\n{schema}"
        )
    };
    let fits = |depth: usize| {
        let text = format!(
            "v = exact({}{{ v = 1 }}{})",
            "{ v = K.remove(v = ".repeat(depth),
            ") }".repeat(depth)
        );
        agree(&schema(depth), &text)
    };
    assert!(fits(62));
    assert!(!fits(63));
}

/// Returns the code of the refusal to prepare a reader and the text of the
/// schema at its place, or `None` when it has no place.
#[track_caller]
fn unsupported(schema: &str) -> (&'static str, Option<String>) {
    refusal(&program(schema, ""), Edition::FIRST)
}

#[track_caller]
fn refusal(checked: &Checked, edition: Edition) -> (&'static str, Option<String>) {
    let errors = checked.data_reader(edition).expect_err("it is unsupported");
    let error = errors.iter().next().expect("it has an error");
    let place = error.file.map(|file| {
        let source = errors.source(file).expect("the file is known");
        source[error.diagnostic.span.range()].to_owned()
    });
    (error.diagnostic.code, place)
}

#[test]
fn a_schema_that_needs_an_evaluation_is_refused_at_its_declaration() {
    for (schema, place) in [
        ("struct Root { a: Data = 1 }", "a"),
        ("struct Root { a: List<Path> = [] }", "a"),
        (
            "struct S { n: Int }\nstruct Root { s: Map<Str, S> = {} block s, a: Option<Ref<S>> }",
            "a",
        ),
        (
            "fn f(n: Int) -> Int = n\nstruct Root { a: Option<FnName<Fn(Int) -> Int>> }",
            "a",
        ),
        (
            "struct G<T> { inner: Option<T> }\nstruct Root { g: G<Option<Int>> = {} }",
            "inner",
        ),
        ("struct Root { m: Map<Str where 1..=3, Int> = {} }", "m"),
        (
            "type K = Str where nonEmpty\nstruct Root { m: List<Map<K, Int>> = [] }",
            "m",
        ),
        (
            "struct S { n: Int = 1, check self.n > 0 : \"n\" }\nstruct Root { s: S = {} }",
            "check self.n > 0 : \"n\"",
        ),
        (
            "fn even(n: Int) -> Bool = n % 2 == 0\nstruct Root { n: Int where even = 2 }",
            "Int where even",
        ),
        ("struct Root { n: Int = 1 + 1 }", "n"),
        ("struct Root { n: Int = (1) }", "n"),
        ("struct Root { n: Int = 0x10 }", "n"),
        ("struct Root { f: Float = 1 }", "f"),
        ("struct Root { n: Int where 1..=3 = 4 }", "n"),
        ("struct Root { a: Int = 1, b: Int = self.a }", "b"),
        ("struct Root { s: Str = \"#{1}\" }", "s"),
        ("struct Root { s: Str = \"\"\"\n  a\n  \"\"\" }", "s"),
        ("struct Root { m: Map<Str, Int> = { a = 1 } }", "m"),
        (
            "struct Root { m: Map<Str, Int> = { \"b\" = 1, \"a\" = 1 } }",
            "m",
        ),
        ("struct Root { l: List<Int> = [1 # one\n] }", "l"),
        (
            "fn f(n: Int) -> K = a(n = n)\ntype K = a(n: Int)\nstruct Root { k: K = f(1) }",
            "k",
        ),
        ("type K = a | b\nstruct Root { k: K = K.a }", "k"),
        ("type K = a(n: Int)\nstruct Root { k: K = a(1) }", "k"),
        (
            "struct S { a: Int, b: Int = 1 }\nstruct Root { s: S = {} }",
            "s",
        ),
        (
            "struct S { hidden a: Int }\nstruct Root { l: List<S> = [] }",
            "a",
        ),
        (
            "fn T(n: Int) -> Int = n\ntype T = path(a: Int) | other\nstruct Root { x: T = other }",
            "path",
        ),
        ("struct Root { hidden n: Int }", "n"),
        ("struct Root { hidden n: Int = 1 + 1 }", "n"),
        ("struct Root { a: Int = 1 }\nlet unread = 1", "unread"),
        (
            "struct Root { a: List<Int> = [] }\nfn exact2(n: Int) -> Int = n\nlet exact2_ = 1",
            "exact2_",
        ),
    ] {
        assert_eq!(
            unsupported(schema),
            ("E0808", Some(place.to_owned())),
            "{schema}"
        );
    }
}

#[test]
fn a_type_that_contains_itself_is_refused() {
    for (schema, place) in [
        (
            "type T = leaf | node(l: List<T>)\nstruct Root { a: Int = 1, t: T }",
            "l",
        ),
        (
            "struct S { next: Option<S> }\nstruct Root { s: S = {} }",
            "next",
        ),
    ] {
        let mut host = Host::new(MemoryLoader::new().with_file(DOCUMENT, ""));
        host.prelude.push(Source::new("schema.stav", schema));
        let mut spec = RootSpec::new("Root", vec![DOCUMENT.into()], vec![ImportRoot::new("app")]);
        spec.profile = crate::Profile::Script;
        let checked = check(&host, &spec).unwrap_or_else(|errors| panic!("{errors}"));
        assert_eq!(
            refusal(&checked, Edition::FIRST),
            ("E0808", Some(place.to_owned()))
        );
    }
}

#[test]
fn an_unsupported_program_is_refused() {
    let base = || {
        let mut host = Host::new(MemoryLoader::new().with_file(DOCUMENT, ""));
        host.prelude
            .push(Source::new("schema.stav", "struct Root { a: Int = 1 }"));
        host
    };
    let entries = || vec![DOCUMENT.into()];
    let roots = || vec![ImportRoot::new("app")];
    let spec = || RootSpec::new("Root", entries(), roots());
    let prepare = |host: &Host, spec: &RootSpec| {
        let checked = check(host, spec).unwrap_or_else(|errors| panic!("{errors}"));
        refusal(&checked, Edition::FIRST)
    };

    let library = RootSpec::library(entries(), roots());
    assert_eq!(prepare(&base(), &library), ("E0808", None));

    let mut parts = base();
    parts.implicit_parts.push(Source::new("part.stav", "a = 2"));
    assert_eq!(prepare(&parts, &spec()), ("E0808", None));

    let declared = "struct Root { a: Int = 1 }";
    let own_root = Host::new(MemoryLoader::new().with_file(DOCUMENT, declared));
    let (code, place) = prepare(&own_root, &spec());
    assert_eq!((code, place.as_deref()), ("E0808", Some("Root")));

    let mut opaque = spec();
    opaque.opaque = vec![crate::FieldName::new("Root", "a")];
    assert_eq!(prepare(&base(), &opaque), ("E0808", None));

    let mut entry = base();
    entry.loader = Box::new(MemoryLoader::new().with_file(DOCUMENT, "struct Extra { x: Int }"));
    opaque.opaque = vec![crate::FieldName::new("Extra", "x")];
    assert_eq!(prepare(&entry, &opaque), ("E0808", None));

    let mut symbols = base();
    symbols.prelude = vec![Source::new("schema.stav", "struct Root { p: Pkg }")];
    symbols.symbols.push(crate::SymbolType {
        name: "Pkg".to_owned(),
        words: false,
        strings: true,
        constructor: "pkg".to_owned(),
        parse: |text| Ok(text.to_owned()),
        values: Vec::new(),
        complete: false,
        values_from: None,
    });
    assert_eq!(prepare(&symbols, &spec()), ("E0808", Some("p".to_owned())));

    let mut bounded = spec();
    bounded.editions = Edition::FIRST..=Edition::FIRST;
    let checked = check(&base(), &bounded).unwrap();
    assert_eq!(refusal(&checked, Edition::PROBE), ("E0732", None));
}

#[test]
fn a_program_without_entries_is_enough_for_a_reader() {
    let mut host = Host::new(MemoryLoader::new());
    host.prelude
        .push(Source::new("schema.stav", "struct Root { a: Int }"));
    let checked = check(&host, &RootSpec::new("Root", Vec::new(), Vec::new())).unwrap();
    let reader = checked.data_reader(Edition::FIRST).unwrap();
    let read = reader.read::<BTreeMap<String, i64>>("a = 2").unwrap();
    assert_eq!(read, BTreeMap::from([("a".to_owned(), 2)]));
}

const TYPES: &str = "\
type Level = low | none.1 | high
type Shape = dot | at(x: Int, y: Int = 5) | nested(inner: Inner) | empty() | one(v: Str)
struct Inner { n: Int = 3, tags: List<Str> = [\"t\"], note: Option<Str> }
struct Root {
  number: Int = 7
  ratio: Float = 0.5
  inner: Inner = {}
  pair: List<Int> = [1, 2]
  levels: Set<Level> = [low]
  by_level: Map<Level, Int> = { \"none.1\" = 1 }
  shapes: List<Shape> = [dot, at(x = 1), nested(inner = { n = 4 }), empty(), one(v = \"a\")]
  tagged: Map<Str, Int> = { \"Num\" = 4 }
  bytes: Bytes = b\"\\x00\\xff\"
  maybe: Option<Inner>
  level: Level = low
  text: Str = \"Low\"
  renamed: Str as \"re named\" = \"r\"
}";

const VALUES: &str = "\
number = 9
ratio = -0.0
inner = exact({ n = 5, note = \"a\\nb\" })
pair = exact([3, 4])
levels = exact([none.1, high])
by_level = exact({ \"low\" = 1, \"high\" = 2 })
shapes = exact([nested(inner = {}), one(v = \"b\"), dot, empty(), at(x = 2, y = 3)])
tagged = exact({ \"Text\" = 5 })
bytes = b64\"AQI=\"
maybe = exact({ tags = [] })
level = high
text = \"H\\u{69}gh\"
renamed = \"x\"
";

/// Reads the values of a document and the defaults as a `T` in both ways, and
/// asserts that both give the same or both refuse the type.
#[track_caller]
fn same<T: DeserializeOwned + PartialEq + fmt::Debug>() -> Result<[T; 2], DataError> {
    let read = |text| {
        let read = reader(TYPES).read::<T>(text);
        let expected = evaluated::<T>(TYPES, text);
        assert_eq!(
            read.as_ref().ok(),
            expected.as_ref().ok(),
            "{read:?}\n{expected:?}"
        );
        read
    };
    Ok([read(VALUES)?, read("")?])
}

#[track_caller]
fn fits<T: DeserializeOwned + PartialEq + fmt::Debug>() {
    same::<T>().unwrap_or_else(|e| panic!("{e} at {:?}", e.span()));
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    Low,
    #[serde(rename = "none.1")]
    None1,
    High,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Inner {
    n: i8,
    tags: Vec<String>,
    note: Option<Box<str>>,
}

#[test]
fn structs_and_enums_read_as_from_an_evaluation() {
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Shape {
        Dot,
        At { x: i64, y: u8 },
        Nested { inner: Inner },
        Empty(),
        One(One),
    }
    #[derive(Debug, PartialEq, Deserialize)]
    struct One {
        v: char,
    }
    #[derive(Debug, PartialEq, Deserialize)]
    enum Tagged {
        Num(u8),
        Text(i16),
    }
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(untagged)]
    enum Untagged {
        Inner { n: u8, note: Option<String> },
        Other(IgnoredAny),
    }
    #[derive(Debug, PartialEq, Deserialize)]
    enum Text {
        Low,
        High,
    }
    #[derive(Debug, PartialEq, Deserialize)]
    struct Wrapped(Option<f64>);
    #[derive(Debug, PartialEq, Deserialize)]
    struct Root {
        number: u64,
        ratio: Wrapped,
        inner: Untagged,
        pair: (i32, i32),
        levels: Vec<Level>,
        by_level: Vec1<Level>,
        shapes: Vec<Shape>,
        tagged: Tagged,
        maybe: Option<Inner>,
        level: Level,
        text: Text,
        #[serde(rename = "re named")]
        renamed: String,
    }
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(bound = "K: Deserialize<'de>", try_from = "Pairs<K>")]
    struct Vec1<K>(Vec<(K, i64)>);
    impl<K> TryFrom<Pairs<K>> for Vec1<K> {
        type Error = String;
        fn try_from(pairs: Pairs<K>) -> Result<Self, String> {
            Ok(Self(pairs.0))
        }
    }
    fits::<Root>();
    fits::<Option<Root>>();
    fits::<Box<Root>>();
    #[derive(Debug, PartialEq, Deserialize)]
    struct Whole(Root);
    fits::<Whole>();
}

/// The entries of a map, in order and with keys of any type.
#[derive(Debug, PartialEq)]
struct Pairs<K>(Vec<(K, i64)>);

impl<'de, K: Deserialize<'de>> Deserialize<'de> for Pairs<K> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries<K>(PhantomData<K>);
        impl<'de, K: Deserialize<'de>> Visitor<'de> for Entries<K> {
            type Value = Pairs<K>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a map")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Pairs<K>, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Pairs(entries))
            }
        }
        deserializer.deserialize_map(Entries(PhantomData))
    }
}

/// Holds one field of the root and ignores the others.
macro_rules! field {
    ($name:ident: $ty:ty) => {{
        #[derive(Debug, PartialEq, Deserialize)]
        struct Root {
            #[allow(dead_code, reason = "the derived implementations read it")]
            $name: $ty,
        }
        same::<Root>()
    }};
}

#[test]
fn every_kind_of_payload_reads_as_from_an_evaluation() {
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Tuples {
        Dot,
        At(i64, i64),
        Nested((Inner,)),
        Empty(BTreeMap<String, i64>),
        One(Vec<String>),
    }
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Units {
        Dot,
        At(IgnoredAny),
        Nested(Seen),
        Empty,
        One { v: String },
    }
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    enum Unfit {
        Dot,
        At,
        Nested(Inner),
        Empty,
        One(String),
    }
    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(untagged)]
    enum Untagged {
        Name(String),
        Payload(BTreeMap<String, Seen>),
    }
    field!(shapes: Vec<Tuples>).unwrap();
    field!(shapes: Vec<Units>).unwrap();
    field!(shapes: Vec<Untagged>).unwrap();
    field!(shapes: Vec<Unfit>).unwrap_err();
    field!(levels: Vec<Units>).unwrap_err();
    field!(pair: Units).unwrap_err();
    field!(number: Units).unwrap_err();
    field!(inner: Units).unwrap_err();
    field!(pair: [i64; 2]).unwrap();
    field!(pair: [i64; 3]).unwrap_err();
    field!(pair: (i64,)).unwrap();
    field!(number: u8).unwrap();
    field!(number: f32).unwrap();
    field!(ratio: i64).unwrap_err();
    field!(text: char).unwrap_err();
    field!(maybe: Inner).unwrap_err();
    field!(maybe: ()).unwrap_err();
    field!(by_level: BTreeMap<String, u8>).unwrap();
    field!(tagged: BTreeMap<char, u8>).unwrap_err();
    fits::<BTreeMap<String, IgnoredAny>>();
    fits::<BTreeMap<String, Seen>>();
    fits::<IgnoredAny>();
    same::<Vec<Seen>>().unwrap_err();
    same::<(Seen, Seen)>().unwrap_err();
    same::<()>().unwrap_err();
    same::<Tuples>().unwrap_err();
}

#[test]
fn bytes_read_as_from_an_evaluation() {
    #[derive(Debug, PartialEq)]
    struct Buffer(Vec<u8>);
    impl<'de> Deserialize<'de> for Buffer {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct Bytes;
            impl Visitor<'_> for Bytes {
                type Value = Buffer;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("bytes")
                }
                fn visit_byte_buf<E>(self, bytes: Vec<u8>) -> Result<Buffer, E> {
                    Ok(Buffer(bytes))
                }
            }
            deserializer.deserialize_byte_buf(Bytes)
        }
    }
    #[derive(Debug, PartialEq, Deserialize)]
    struct Newtype(Vec<u8>);
    field!(bytes: Buffer).unwrap();
    field!(bytes: Newtype).unwrap();
    field!(bytes: [u8; 2]).unwrap();
    field!(bytes: Option<(u8, u8)>).unwrap();
    field!(bytes: [u8; 3]).unwrap_err();
    field!(bytes: [u8; 1]).unwrap_err();
    field!(bytes: Vec<i8>).unwrap_err();
    field!(bytes: String).unwrap_err();
    field!(text: Buffer).unwrap_err();
    field!(pair: Buffer).unwrap_err();
}

/// Takes one element of a sequence or one entry of a map and stops.
#[derive(Debug, PartialEq)]
struct First;

impl<'de> Deserialize<'de> for First {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Stops;
        impl<'de> Visitor<'de> for Stops {
            type Value = First;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list or a map")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<First, A::Error> {
                seq.next_element::<IgnoredAny>().map(|_| First)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<First, A::Error> {
                map.next_key::<IgnoredAny>().map(|_| First)
            }
        }
        deserializer.deserialize_any(Stops)
    }
}

/// Reads a value and forgets why that failed.
#[derive(Debug, PartialEq)]
struct Swallowed<T>(Option<T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Swallowed<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self(T::deserialize(deserializer).ok()))
    }
}

/// Never asks for its value.
#[derive(Debug, PartialEq)]
struct Untouched;

impl<'de> Deserialize<'de> for Untouched {
    fn deserialize<D: Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        Ok(Self)
    }
}

#[test]
fn no_type_hides_a_value_that_breaks_the_schema() {
    #[track_caller]
    fn check<T: DeserializeOwned + fmt::Debug + PartialEq>() {
        let schema = "\
type Item = one(a: Digits, b: Int where 0..=9 = 0) | two
struct Digits { l: List<Int where 0..=9>, m: Map<Str, Int where 0..=9> }
struct Root { v: List<Item> }";
        let text = |l: &str, m: &str, b: &str| {
            format!("v = exact([two, one(a = {{ l = {l}, m = {m} }}, b = {b}), two])")
        };
        let reader = reader(schema);
        let valid = text("[1, 2]", "{ \"a\" = 1, \"b\" = 2 }", "3");
        assert_eq!(
            reader.read::<T>(&valid).ok(),
            evaluated::<T>(schema, &valid).ok()
        );
        assert!(reader.read::<T>(&valid).is_ok());
        for (text, place) in [
            (text("[1, 10]", "{}", "3"), "10"),
            (text("[1, 1 2]", "{}", "3"), "2"),
            (text("[]", "{ \"a\" = 1, \"b\" = 11 }", "3"), "11"),
            (text("[]", "{ \"a\" = 1, \"a\" = 1 }", "3"), "\"a\""),
            (text("[]", "{}", "12"), "12"),
            (format!("{valid}\nw = 1"), "w"),
        ] {
            let error = reader.read::<T>(&text).expect_err(&text);
            assert_eq!(&text[error.span().range()], place, "{text}: {error}");
        }
    }
    check::<IgnoredAny>();
    check::<First>();
    check::<Swallowed<i64>>();
    check::<Swallowed<Seen>>();
    check::<Untouched>();
    check::<BTreeMap<String, IgnoredAny>>();
    check::<BTreeMap<String, First>>();
    check::<BTreeMap<String, Untouched>>();
    check::<BTreeMap<String, Swallowed<i64>>>();
    check::<BTreeMap<String, Vec<Swallowed<BTreeMap<String, First>>>>>();
    check::<BTreeMap<String, Vec<Swallowed<Level>>>>();
    check::<BTreeMap<String, Lenient<Vec<Seen>>>>();
}

#[test]
fn a_conversion_error_is_at_the_innermost_value() {
    #[derive(Debug, Deserialize)]
    struct Root {
        #[allow(dead_code, reason = "the derived implementation reads it")]
        m: BTreeMap<String, Vec<u8>>,
    }
    let schema = "struct Root { a: Int = 1, m: Map<Str, List<Int>> = { \"a\" = [300] } }";
    let reader = reader(schema);
    let place = |text: &str| {
        let error = reader.read::<Root>(text).unwrap_err();
        assert!(error.message().contains("300"), "{error}");
        text[error.span().range()].to_owned()
    };
    assert_eq!(place("m = exact({ \"b\" = [1, 300] })"), "300");
    assert_eq!(place("a = 1\n"), "a = 1\n");
}

type Ports = BTreeMap<String, Lenient<u8>>;

#[derive(Debug, PartialEq, Deserialize)]
struct Hosts {
    hosts: BTreeMap<String, Lenient<HostEntry>>,
}

#[derive(Debug, PartialEq, Deserialize)]
struct HostEntry {
    name: String,
    ports: Ports,
}

const HOSTS: &str = "\
type Kind = plain | tagged(n: Int)
struct Host { name: Str where nonEmpty, kind: Kind = plain, tags: List<Int where 0..=9> = [], ports: Map<Str, Int where 0..=999> = {} }
struct Root { hosts: Map<Str, Host>, last: Int = 0 }";

/// Reads hosts, with `b` as the text of the entry between two valid ones.
fn hosts(b: &str) -> Result<BTreeMap<String, Lenient<HostEntry>>, DataError> {
    let text = format!(
        "hosts = exact({{\n  \"a\" = {{ name = \"a\" }}\n  \"b\" = {b}\n  \"c\" = {{ name = \"c\" }}\n}})\nlast = 1\n"
    );
    let read = reader(HOSTS).read::<Hosts>(&text)?.hosts;
    let valid = |name: &str| {
        let ports = Ports::new();
        let name = name.to_owned();
        Lenient::Valid(HostEntry { name, ports })
    };
    assert_eq!(read.len(), 3);
    assert_eq!((&read["a"], &read["c"]), (&valid("a"), &valid("c")));
    Ok(read)
}

#[test]
fn a_refused_entry_leaves_the_others() {
    let refused = |b: &str| match hosts(b).unwrap().remove("b") {
        Some(Lenient::Refused(message)) => message,
        other => panic!("{other:?}"),
    };
    for (b, message) in [
        ("{ name = \"\" }", "line 3, column 18: the value is empty"),
        (
            "{\n    name = \"\u{e9}\", tags = [1, 10]\n  }",
            "line 4, column 28: 10 is not in 0..=9",
        ),
        (
            "{ nane = \"b\" }",
            "line 3, column 11: there is no field `nane` here",
        ),
        (
            "{ kind = plain }",
            "line 3, column 10: `name` is missing before `kind`",
        ),
        (
            "{ name = \"b\", kind = other(x = [1]) }",
            "line 3, column 30: this is not plain data: expected a variant of the declared type, found `other`",
        ),
        (
            "{ kind = plain, name = \"b\" }",
            "line 3, column 10: `name` is missing before `kind`",
        ),
        (
            "[true, none, 1.5, (-9223372036854775807 - 1), b\"a\", K.v(a = {})]",
            "line 3, column 9: expected `{`, found `[`",
        ),
        (
            "{ name = \"b\", kind = K . tagged (n = 1) }",
            "line 3, column 30: a data document writes this variant as `tagged`",
        ),
        (
            "{ name = \"b\", ports = { \"y\" = 1, \"x\" = 1 } }",
            "line 3, column 42: the keys of the map are not in order",
        ),
    ] {
        assert_eq!(refused(b), message, "{b}");
    }
}

#[test]
fn the_innermost_lenient_keeps_the_failure() {
    let read = hosts("{ name = \"b\", ports = { \"x\" = 1000, \"y\" = 300, \"z\" = 3 } }").unwrap();
    let Lenient::Valid(HostEntry { ports, .. }) = &read["b"] else {
        panic!("{read:?}");
    };
    let refused = |message: &str| Lenient::Refused(message.to_owned());
    assert_eq!(
        ports["x"],
        refused("line 3, column 39: 1000 is not in 0..=999")
    );
    let conversion = "line 3, column 51: invalid value: integer `300`, expected u8";
    assert_eq!(ports["y"], refused(conversion));
    assert_eq!(ports["z"], Lenient::Valid(3));
}

#[test]
fn a_refused_entry_must_still_be_plain_data() {
    for b in [
        "{ nane = [1 }",
        "{ nane = 1",
        "{ name = \"\", tags = [1, }",
        "{ name = \"\", tags = [1 2] }",
        "{ name = \"\", tags = [1,, 2] }",
        "{ name = \"\" # comment\n }",
        "{ name = \"\", tags = [1 + 1] }",
        "{ name = \"\", tags = f(1) }",
        "{ name = \"\", tags = \"#{1}\" }",
        "{ name = \"\", tags = \"\\q\" }",
        "{ name = \"\", tags = 99999999999999999999 }",
        "{ name = \"\", tags = if }",
        &format!("{{ name = \"\", tags = {} }}", "a".repeat(256)),
        &format!("{{ name = \"\", {} = 1 }}", "a".repeat(256)),
        &format!("K.{}", "a".repeat(256)),
        "{ name = \"\" } }",
    ] {
        let error = hosts(b).expect_err(b);
        assert!(error.span().start > 40, "{b}: {error}");
    }
}

#[test]
fn a_lenient_value_forgives_nothing_around_it() {
    let schema = "struct Root { m: Map<Str, Int where 0..=9> where ..=2, l: List<Int where 0..=9> = [], f: Int where 0..=9 = 1, o: Map<Str, Option<Int where 0..=9>> = {} }";
    #[derive(Debug, Deserialize)]
    struct Root {
        m: BTreeMap<String, Lenient<i64>>,
        #[serde(default)]
        l: Vec<Lenient<i64>>,
        f: Lenient<i64>,
        #[allow(dead_code, reason = "the derived implementation reads it")]
        o: BTreeMap<String, Option<Lenient<i64>>>,
    }
    let reader = reader(schema);
    let read = |text: &str| reader.read::<Root>(text);
    let good = read("m = exact({ \"a\" = 10, \"b\" = 1 })\nl = exact([1])").unwrap();
    assert!(matches!(good.m["a"], Lenient::Refused(_)));
    assert_eq!(
        (&good.m["b"], &good.l[0], &good.f),
        (&Lenient::Valid(1), &Lenient::Valid(1), &Lenient::Valid(1))
    );
    for text in [
        "m = exact({ \"a\" = 10, \"a\" = 1 })",
        "m = exact({ \"b\" = 10, \"a\" = 1 })",
        "m = exact({ \"a\" = 10, b = 1 })",
        "m = exact({ \"a\" = 10, \"b\" = 10, \"c\" = 10 })",
        "m = exact({})\nl = exact([10])",
        "m = exact({})\nf = 10",
        "m = exact({})\no = exact({ \"a\" = 10 })",
    ] {
        assert!(read(text).is_err(), "{text}");
    }

    #[derive(Debug, PartialEq, Deserialize)]
    #[serde(untagged)]
    enum Buffered {
        Map(BTreeMap<String, Lenient<bool>>),
    }
    let read = |text: &str| reader.read::<BTreeMap<String, Swallowed<Buffered>>>(text);
    let Swallowed(Some(Buffered::Map(m))) = &read("m = exact({ \"a\" = 1 })").unwrap()["m"] else {
        panic!("the map is buffered");
    };
    assert!(matches!(m["a"], Lenient::Refused(_)));
    assert!(read("m = exact({ \"a\" = 10 })").is_err());
}

#[test]
fn a_map_read_as_an_enum_keeps_refused_entries() {
    #[derive(Debug, PartialEq, Deserialize)]
    enum Animal {
        Cat(BTreeMap<String, Lenient<i64>>),
    }
    let schema = "struct Root { m: Map<Str, Map<Str, Int where 0..=9>> }";
    let reader = reader(schema);
    let read = |text: &str| reader.read::<BTreeMap<String, Animal>>(text);
    let Animal::Cat(cat) = &read("m = exact({ \"Cat\" = { \"a\" = 10 } })").unwrap()["m"];
    assert!(matches!(cat["a"], Lenient::Refused(_)));
    for text in [
        "m = exact({})",
        "m = exact({ \"Cat\" = {}, \"Dog\" = {} })",
        "m = exact({ \"Cat\" = {}, \"Cat\" = {} })",
    ] {
        assert!(read(text).is_err(), "{text}");
    }
}

/// Asks for the value of a [`Lenient`] twice.
#[derive(Debug)]
struct Greedy(Option<String>);

impl<'de> Deserialize<'de> for Greedy {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Twice;
        impl<'de> Visitor<'de> for Twice {
            type Value = Greedy;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a value")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Greedy, A::Error> {
                seq.next_element::<String>()?;
                Ok(Greedy(seq.next_element()?))
            }
        }
        deserializer.deserialize_newtype_struct(LENIENT, Twice)
    }
}

#[test]
fn a_lenient_entry_ends_after_its_value() {
    let reader = reader("struct Root { m: Map<Str, Str> }");
    let read = |text: &str| reader.read::<BTreeMap<String, BTreeMap<String, Greedy>>>(text);
    let read_twice = read("m = exact({ \"a\" = \"x\" })").unwrap();
    assert_eq!(read_twice["m"]["a"].0, None);
    assert!(read("m = exact({ \"a\" = \"x\"\"y\" })").is_err());
}

#[test]
fn with_an_evaluation_lenient_keeps_what_does_not_convert() {
    type Values = BTreeMap<String, BTreeMap<String, Lenient<u8>>>;
    let schema = "struct Root { m: Map<Str, Int> = { \"d\" = 300 } }";
    let text = "m = exact({ \"a\" = 1, \"b\" = 300 })";
    let reason = "invalid value: integer `300`, expected u8";
    let expected = evaluated::<Values>(schema, text).unwrap();
    assert_eq!(expected["m"]["a"], Lenient::Valid(1));
    assert_eq!(expected["m"]["b"], Lenient::Refused(reason.to_owned()));
    let reader = reader(schema);
    let read = reader.read::<Values>(text).unwrap();
    assert_eq!(
        read["m"]["b"],
        Lenient::Refused(format!("line 1, column 28: {reason}"))
    );
    let default = reader.read::<Values>("").unwrap();
    assert_eq!(default, evaluated::<Values>(schema, "").unwrap());
}

#[test]
fn a_reader_outlives_its_program_and_is_shared_between_threads() {
    let reader = std::sync::Arc::new(reader(TYPES));
    let start = std::sync::Arc::new(std::sync::Barrier::new(2));
    let expected = evaluated::<Seen>(TYPES, VALUES).unwrap();
    let threads: Vec<_> = (0..2)
        .map(|_| {
            let (reader, start, expected) = (reader.clone(), start.clone(), expected.clone());
            std::thread::spawn(move || {
                start.wait();
                for _ in 0..50 {
                    assert_eq!(reader.read::<Seen>(VALUES).as_ref(), Ok(&expected));
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
}
