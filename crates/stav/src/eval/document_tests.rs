use super::*;
use crate::{AttrPath, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source, check};

const SCHEMA: &str = r#"
type Level = debug | info | warn
type Shape = circle(r: Int where 1..=9) | rect(w: Int, h: Int) | point

struct Mount {
  path: Str where nonEmpty
  at: Option<Str> = none
}

struct Limits {
  low: Int = 0
  high: Int where 0..=100 = 10
  hidden seal: Str = "s"
  mode: Str as "file-mode" = "r"
  check self.low <= self.high : "low is #{self.low}, high is #{self.high}"
}

struct Settings {
  name: Str
  level: Level = info
  ratio: Float = 0.5
  shape: Shape = point
  shapes: List<Shape> = []
  tags: Set<Str where nonEmpty> = []
  ports: Map<Str, Int where 1..=65535> = {}
  mounts: List<Mount> = []
  limits: Limits = Limits {}
  extra: Data = {}
}
"#;

fn schema(source: &str) -> Checked {
    let mut host = Host::new(MemoryLoader::new());
    host.prelude.push(Source::new("schema.stav", source));
    let root = RootSpec::new("Settings", Vec::new(), vec![ImportRoot::new("app")]);
    check(&host, &root).unwrap_or_else(|errors| panic!("{errors}"))
}

fn toml(text: &str) -> Document {
    Document::new(DocumentFormat::Toml, "settings.toml", text)
}

/// Returns every error with its code, its file, the text it points at and its
/// message.
fn errors(schema: &Checked, document: &Document) -> Vec<String> {
    let Err(errors) = schema.eval_document(document, &Limits::default()) else {
        panic!("{} is accepted", document.text);
    };
    let shown = errors.iter().map(|error| {
        let diagnostic = &error.diagnostic;
        let file = error
            .file
            .map_or("", |file| errors.file_name(file).unwrap_or("?"));
        let at = match file {
            "settings.toml" => &document.text[diagnostic.span.range()],
            _ => "",
        };
        let help = diagnostic.help.as_deref().unwrap_or_default();
        let detail = diagnostic.labels.first().map_or("", |label| &label.message);
        format!(
            "{} {file} [{at}] {} | {detail} | {help}",
            diagnostic.code, diagnostic.message
        )
    });
    shown.collect()
}

fn canonical(schema: &Checked, document: &Document) -> String {
    match schema.eval_document(document, &Limits::default()) {
        Ok(evaluated) => evaluated.to_canonical_json().unwrap(),
        Err(errors) => panic!("{errors}"),
    }
}

#[test]
fn a_document_fills_the_root_struct() {
    let text = "name = 'a'\nlevel = 'warn'\nratio = 2\nshape.circle.r = 3\n\
                shapes = ['point', { rect = { w = 1, h = 2 } }]\ntags = ['b', 'a', 'b']\n\
                [ports]\nweb = 80\n[[mounts]]\npath = '/a'\n[limits]\nlow = 3\nfile-mode = 'w'\n\
                [extra]\nany = [1, { x = 1.5 }]";
    let expected = concat!(
        r#"{"extra":{"any":[1,{"x":1.5}]},"level":"warn","#,
        r#""limits":{"file-mode":"w","high":10,"low":3},"#,
        r#""mounts":[{"at":null,"path":"/a"}],"name":"a","ports":{"web":80},"ratio":2,"#,
        r#""shape":{"circle":{"r":3}},"shapes":["point",{"rect":{"h":2,"w":1}}],"tags":["a","b"]}"#
    );
    assert_eq!(canonical(&schema(SCHEMA), &toml(text)), expected);
}

#[test]
fn every_wrong_name_and_type_is_reported_at_its_place() {
    let text = "nmae = 'a'\nlevel = 'wran'\nratio = 'x'\ntags = [1, 'b', true]\n\
                shapes = [{ cirle = { r = 1 } }, { rect = { w = 1, q = 2 } }, 'circle', { point = 1 }]\n\
                [limits]\nseal = 'x'\nmode = 'w'\n[ports]\na = 's'\n[[mounts]]\nat = '/a'\n[x.y]\nz = 1";
    assert_eq!(
        errors(&schema(SCHEMA), &toml(text)),
        [
            "E0801 settings.toml [] the field `name` is missing |  | ",
            "E0302 settings.toml [nmae] `Settings` has no field `nmae` |  | did you mean `name`?",
            "E0302 settings.toml ['wran'] `wran` is no variant without fields of `Level` |  | did you mean `warn`?",
            "E0401 settings.toml ['x'] expected `Float`, found a `Str` |  | ",
            "E0401 settings.toml [1] expected `Str`, found an `Int` |  | ",
            "E0401 settings.toml [true] expected `Str`, found a `Bool` |  | ",
            "E0302 settings.toml [cirle] `cirle` is no variant of `Shape` |  | did you mean `circle`?",
            "E0801 settings.toml [{ w = 1, q = 2 }] the field `h` of `rect` is missing |  | ",
            "E0302 settings.toml [q] `rect` has no field `q` |  | did you mean `h` or `w`?",
            "E0401 settings.toml ['circle'] `circle` is no variant without fields of `Shape` |  | ",
            "E0401 settings.toml [{ point = 1 }] `point` has no fields |  | ",
            "E0302 settings.toml [seal] `seal` of `Limits` is hidden and cannot be supplied |  | ",
            "E0302 settings.toml [mode] `Limits` has no field `mode` |  | ",
            "E0401 settings.toml ['s'] expected `Int`, found a `Str` |  | ",
            "E0801 settings.toml [[[mounts]]] the field `path` is missing |  | ",
            "E0302 settings.toml [x] `Settings` has no field `x` |  | ",
        ]
    );
}

#[test]
fn every_violation_is_reported_at_the_innermost_value() {
    let text = "name = 'a'\nshape = { circle = { r = 10 } }\ntags = ['b', '']\n\
                ports = { a = 1, b = 0 }\nmounts = [{ path = '' }]\n[limits]\nlow = 50";
    assert_eq!(
        errors(&schema(SCHEMA), &toml(text)),
        [
            "E0803 settings.toml [10] value violates a refinement | 10 is not in 1..=9 | ",
            "E0803 settings.toml [''] value violates a refinement | \"\" is empty | ",
            "E0803 settings.toml [0] value violates a refinement | 0 is not in 1..=65535 | ",
            "E0803 settings.toml [''] value violates a refinement | \"\" is empty | ",
            "E0806 settings.toml [[limits]] a check of `Limits` fails | low is 50, high is 10 | ",
        ]
    );
    let both = "name = 'a'\n[limits]\nlow = 200\nhigh = 101";
    assert_eq!(
        errors(&schema(SCHEMA), &toml(both)),
        ["E0803 settings.toml [101] value violates a refinement | 101 is not in 0..=100 | "],
        "the check of a struct with a violation is left out"
    );
}

#[test]
fn a_text_that_is_no_toml_or_holds_a_date_is_refused_at_its_place() {
    let schema = schema(SCHEMA);
    for (text, expected) in [
        ("name = ", vec!["E0809 settings.toml [] "]),
        (
            "name = 'a'\nname = 'b'",
            vec!["E0809 settings.toml [name] the document defines this key twice"],
        ),
        (
            "ratio = nan\nx = 1",
            vec!["E0809 settings.toml [nan] the number is not finite"],
        ),
        (
            "x = 1\nname = 1979-05-27",
            vec![
                "E0302 settings.toml [x] `Settings` has no field `x`",
                "E0809 settings.toml [1979-05-27] a date or a time has no Stav type",
            ],
        ),
    ] {
        let found = errors(&schema, &toml(text));
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for (found, expected) in found.iter().zip(expected) {
            assert!(found.starts_with(expected), "{found}");
        }
    }
}

#[test]
fn an_error_in_a_default_keeps_its_place_in_the_schema() {
    let schema = schema("struct Settings { a: Int, b: Int = 10 / self.a }");
    let found = errors(&schema, &toml("a = 0"));
    assert_eq!(found.len(), 1);
    assert!(found[0].starts_with("E0603 schema.stav"), "{found:?}");
}

#[test]
fn a_shorthand_reads_as_the_struct_it_stands_for() {
    let schema = schema(SCHEMA);
    let short = |text: &str| toml(text).shorthand("Mount", "path");
    let table = "name = 'a'\nmounts = [{ path = '.' }, { path = '/srv', at = '/w' }]";
    let mixed = "name = 'a'\nmounts = ['.', { path = '/srv', at = '/w' }]";
    assert_eq!(
        canonical(&schema, &short(mixed)),
        canonical(&schema, &toml(table))
    );
    let wrong = "name = 'a'\nmounts = [1, { pth = 'x' }, '']";
    assert_eq!(
        errors(&schema, &short(wrong)),
        [
            "E0401 settings.toml [1] expected `Str`, found an `Int` |  | ",
            "E0801 settings.toml [{ pth = 'x' }] the field `path` is missing |  | ",
            "E0302 settings.toml [pth] `Mount` has no field `pth` |  | did you mean `path`?",
        ]
    );
    assert_eq!(
        errors(&schema, &short("name = 'a'\nmounts = ['']")),
        ["E0803 settings.toml [''] value violates a refinement | \"\" is empty | "]
    );
}

#[test]
fn a_shorthand_that_cannot_work_is_refused_before_the_document_is_read() {
    let schema = schema(
        "struct In { a: Int = 0 }\n\
         struct Two { a: Int, b: Int, inner: In = In {}, m: Map<Str, Int> = {}, hidden h: Int = 0 }\n\
         struct Settings { t: Two }",
    );
    for (structure, field, expected) in [
        (
            "Tow",
            "a",
            "E0302  [] the shorthand `Tow.a` names no struct |  | did you mean `Two`?",
        ),
        (
            "Two",
            "c",
            "E0302  [] the shorthand `Two.c` names no field |  | did you mean `a`, `b` or `m`?",
        ),
        (
            "Two",
            "inner",
            "E0809  [] the shorthand `Two.inner` names a `In`, which a table writes too |  | ",
        ),
        (
            "Two",
            "m",
            "E0809  [] the shorthand `Two.m` names a `Map<Str, Int>`, which a table writes too |  | ",
        ),
        (
            "Two",
            "h",
            "E0809  [] the shorthand `Two.h` names a hidden field |  | ",
        ),
        (
            "Two",
            "a",
            "E0809  [] the shorthand `Two.a` leaves out `b`, which has no default |  | ",
        ),
    ] {
        let document = toml("not toml").shorthand(structure, field);
        assert_eq!(errors(&schema, &document), [expected]);
    }
    let twice = toml("").shorthand("In", "a").shorthand("In", "a");
    assert_eq!(
        errors(&schema, &twice),
        ["E0809  [] `In` has more than one shorthand |  | "]
    );
}

#[test]
fn places_point_into_the_document_and_defaults_into_the_schema() {
    let schema = schema(SCHEMA);
    let text = "name = 'a'\nshape = { circle = { r = 3 } }\nmounts = [{ path = '/a' }]\n\
                [limits]\nfile-mode = 'w'\n[extra.x]\ny = 1";
    let evaluated = schema
        .eval_document(&toml(text), &Limits::default())
        .unwrap();
    let document = FileId::new(schema.named_sources().len());
    let at = |path: &str| {
        let spans = evaluated.spans(&AttrPath::new(path.split('.')));
        let [span] = spans[..] else {
            panic!("{path}: {spans:?}");
        };
        match span.file == document {
            true => text[span.span.range()].to_owned(),
            false => format!(
                "schema: {}",
                &schema.source(span.file).unwrap()[span.span.range()]
            ),
        }
    };
    for (path, expected) in [
        ("name", "'a'"),
        ("shape", "{ circle = { r = 3 } }"),
        ("shape.circle.r", "3"),
        ("mounts.0.path", "'/a'"),
        ("mounts.0.at", "schema: none"),
        ("limits", "[limits]"),
        ("limits.mode", "'w'"),
        ("limits.high", "schema: 10"),
        ("extra.x.y", "1"),
        ("level", "schema: info"),
    ] {
        assert_eq!(at(path), expected, "{path}");
    }
}

#[test]
fn references_and_checks_of_the_root_see_the_document() {
    let schema = schema(
        "struct Host { port: Int = 80 }\n\
         struct Settings { hosts: Map<Str, Host> = {} block host, main: Ref<Host>\n\
           check len(self.hosts) < 3 : \"too many\" }",
    );
    assert_eq!(
        canonical(&schema, &toml("main = 'a'\n[hosts.a]")),
        r#"{"hosts":{"a":{"port":80}},"main":"a"}"#
    );
    let found = errors(&schema, &toml("main = 'web'\n[hosts.wbe]"));
    assert_eq!(found.len(), 1);
    assert!(
        found[0].starts_with("E0802 settings.toml ['web']"),
        "{found:?}"
    );
    let found = errors(
        &schema,
        &toml("main = 'a'\n[hosts.a]\n[hosts.b]\n[hosts.c]"),
    );
    assert_eq!(
        found,
        ["E0806 settings.toml [] a check of `Settings` fails | too many | "]
    );
}

#[test]
fn a_document_obeys_the_limits_of_its_evaluation() {
    let schema = schema(SCHEMA);
    let comment = format!("# {}\nname = 'a'", "x".repeat(1_200_000));
    assert!(
        schema
            .eval_document(&toml(&comment), &Limits::default())
            .is_ok()
    );

    let code = |text: &str, limits: &Limits| {
        let errors = schema.eval_document(&toml(text), limits).unwrap_err();
        let codes: Vec<&str> = errors.iter().map(|error| error.diagnostic.code).collect();
        codes.join(" ")
    };
    let large = format!("name = 'a'\nextra.a = [{}]", "0,".repeat(10_000));
    let limits = Limits {
        value_bytes: 1_000_000,
        ..Limits::default()
    };
    assert_eq!(code(&large, &limits), "E0612");
    let mut wrong = String::new();
    for i in 0..3000 {
        wrong.push_str(&format!("k{i} = 1\n"));
    }
    assert_eq!(code(&wrong, &limits), "E0612");
    let limits = Limits {
        steps: 1000,
        ..Limits::default()
    };
    assert_eq!(code(&large, &limits), "E0611");
    let limits = Limits {
        depth: 5,
        ..Limits::default()
    };
    assert_eq!(code("extra.a = [[[[[1]]]]]", &limits), "E0617");
    let huge = "#".repeat(schema.max_source_len + 1);
    assert_eq!(code(&huge, &Limits::default()), "E0706");
}

#[test]
fn every_failing_check_of_a_struct_is_reported_in_order() {
    let schema = schema(
        "struct Settings { x: Int = 1, y: Int = 2\n\
           check self.x < self.y : \"order\"\n check self.y != 3 : \"three\"\n\
           check self.x > 0 : \"sign\" }",
    );
    assert_eq!(
        errors(&schema, &toml("x = -1\ny = -2")),
        [
            "E0806 settings.toml [] a check of `Settings` fails | order | ",
            "E0806 settings.toml [] a check of `Settings` fails | sign | ",
        ]
    );
}

#[test]
fn a_shorthand_field_with_a_number_as_its_key_has_the_places_of_its_items() {
    let schema = schema(
        "struct Names { all: List<Str> as \"0\", other: Int = 1 }\nstruct Settings { names: Names }",
    );
    let document = toml("names = ['a', 3, 4]").shorthand("Names", "all");
    assert_eq!(
        errors(&schema, &document),
        [
            "E0401 settings.toml [3] expected `Str`, found an `Int` |  | ",
            "E0401 settings.toml [4] expected `Str`, found an `Int` |  | ",
        ]
    );
}

#[test]
fn a_date_is_one_error_wherever_it_stands() {
    let schema = schema(SCHEMA);
    let text = "name = 'a'\nlevel = 2020-01-01\nshape = { circle = 2020-01-02 }\n\
                shapes = [{ circle = { r = 2020-01-03 } }]\nmounts = [2020-01-04]\nports = 2020-01-05";
    let found = errors(&schema, &toml(text).shorthand("Mount", "path"));
    assert_eq!(found.len(), 5, "{found:?}");
    for (day, found) in found.iter().enumerate() {
        let start = format!("E0809 settings.toml [2020-01-0{}] a date", day + 1);
        assert!(found.starts_with(&start), "{found}");
    }
}

#[test]
fn an_opaque_field_is_named_when_a_document_sets_or_lacks_it() {
    let mut host = Host::new(MemoryLoader::new());
    let source = "struct Sys { package: Int, n: Int = 1 }\nstruct Settings { sys: Sys }";
    host.prelude.push(Source::new("schema.stav", source));
    let mut root = RootSpec::new("Settings", Vec::new(), vec![ImportRoot::new("app")]);
    root.opaque.push(crate::FieldName::new("Sys", "package"));
    let schema = check(&host, &root).unwrap();
    for (text, place) in [("sys = { package = 1 }", "1"), ("sys = { }", "{ }")] {
        assert_eq!(
            errors(&schema, &toml(text)),
            [format!(
                "E0619 settings.toml [{place}] the field `package` of `Sys` is left opaque |  | "
            )]
        );
    }
}

#[test]
fn only_the_first_of_many_mistakes_suggest_names() {
    let text = format!("name = 'a'\nshapes = [{}]", "'pont', ".repeat(150));
    let found = errors(&schema(SCHEMA), &toml(&text));
    assert_eq!(found.len(), 150);
    let suggested = found.iter().filter(|error| error.contains("did you mean"));
    assert_eq!(suggested.count(), 100);
}

/// Choices that a list of bytes makes, all the first once it ends.
struct Choices<'a>(std::slice::Iter<'a, u8>);

impl Choices<'_> {
    fn pick(&mut self, count: u8) -> u8 {
        self.0.next().map_or(0, |byte| byte % count)
    }

    /// Returns a type and declares the structs and the sums that it names.
    fn ty(&mut self, depth: u8, declared: &mut String, count: &mut usize) -> String {
        match self.pick(if depth == 0 { 6 } else { 12 }) {
            0 => "Int".to_owned(),
            1 => "Int where 0..=2".to_owned(),
            2 => "Str where nonEmpty".to_owned(),
            3 => "Float".to_owned(),
            4 => "Bool".to_owned(),
            5 => "Data".to_owned(),
            6 => format!("List<{}>", self.ty(depth - 1, declared, count)),
            7 => format!("Map<Str, {}>", self.ty(depth - 1, declared, count)),
            8 => format!("Option<{}>", self.ty(0, declared, count)),
            9 => "Set<Int where 0..=2>".to_owned(),
            10 => {
                let payload = self.ty(depth - 1, declared, count);
                *count += 1;
                declared.push_str(&format!("type S{count} = a | b(a: {payload})\n"));
                format!("S{count}")
            }
            _ => {
                let fields = ["a", "b"].map(|name| {
                    let ty = self.ty(depth - 1, declared, count);
                    format!("{name}: {ty}")
                });
                *count += 1;
                let [a, b] = fields;
                let check = ["", " check self.c != 1 : \"one\""][usize::from(self.pick(2))];
                declared.push_str(&format!(
                    "struct T{count} {{ {a}, {b}, c: Int = 0\n{check} }}\n"
                ));
                format!("T{count}")
            }
        }
    }

    /// Returns a TOML value on one line, which nests `depth` levels.
    fn value(&mut self, depth: u8) -> String {
        match self.pick(if depth == 0 { 7 } else { 11 }) {
            0 => "1".to_owned(),
            1 => "3".to_owned(),
            2 => "'a'".to_owned(),
            3 => "''".to_owned(),
            4 => "1.5".to_owned(),
            5 => "true".to_owned(),
            6 => "1979-05-27".to_owned(),
            7 | 8 => {
                let items: Vec<String> = (0..self.pick(3)).map(|_| self.value(depth - 1)).collect();
                format!("[{}]", items.join(", "))
            }
            _ => {
                let keys = [&["a"][..], &["a", "b"], &["b"], &["a", "b", "c"], &["d"]];
                let keys = keys[usize::from(self.pick(5))].iter();
                let entries: Vec<String> = keys
                    .map(|key| format!("{key} = {}", self.value(depth - 1)))
                    .collect();
                format!("{{ {} }}", entries.join(", "))
            }
        }
    }
}

proptest::proptest! {
    #[test]
    fn a_document_gives_what_parse_toml_gives(
        types in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..24),
        values in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..24),
    ) {
        let mut declared = String::new();
        let ty = Choices(types.iter()).ty(3, &mut declared, &mut 0);
        let source = format!("{declared}struct Settings {{ x: {ty}, y: Int = 0 }}\n");
        let text = format!("x = {}", Choices(values.iter()).value(4));
        let schema = schema(&source);
        let direct = schema.eval_document(&toml(&text), &Limits::default());

        let program = format!(
            "{source}struct Parsed {{ r: Result<Settings, Str> }}\nr = parseToml({})\n",
            crate::string_literal(&text)
        );
        let host = Host::new(MemoryLoader::new().with_file("app/main.stav", program));
        let root = RootSpec::new("Parsed", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
        let parsed = check(&host, &root).unwrap().eval(&Limits::default());
        let codes = |errors: &Diagnostics| -> Vec<&str> {
            errors.iter().map(|error| error.diagnostic.code).collect()
        };
        match (&direct, &parsed) {
            (Ok(direct), Ok(parsed)) => {
                let value = parsed.value_at(&AttrPath::new(["r", "ok", "value"]));
                let value = value.unwrap_or_else(|_| panic!("{text}\n{}", parsed.to_canonical_json().unwrap()));
                proptest::prop_assert_eq!(direct.value(), value);
            }
            (Err(direct), Ok(parsed)) => {
                let json = parsed.to_canonical_json().unwrap();
                proptest::prop_assert!(json.starts_with(r#"{"r":{"err""#), "{direct}\n{json}");
                let known = ["E0302", "E0401", "E0801", "E0809"];
                proptest::prop_assert!(codes(direct).iter().all(|code| known.contains(code)));
            }
            (Err(direct), Err(parsed)) => {
                let (direct, parsed) = (codes(direct), codes(parsed));
                proptest::prop_assert!(direct.contains(&parsed[0]), "{direct:?} {parsed:?}");
                proptest::prop_assert!(direct.iter().all(|code| ["E0803", "E0806"].contains(code)));
            }
            (Ok(_), Err(errors)) => panic!("{source}{text}\n{errors}"),
        }
    }
}
