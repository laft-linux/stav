//! Canonical data documents written against checked declarations.

use std::path::Path;

use proptest::prelude::*;
use stav::{Edition, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source, Value};

const DEST: &str = "app/generated/out.stav";

fn document(schema: &str, path: &str, body: &str) -> (Host, RootSpec) {
    let mut host = Host::new(MemoryLoader::new().with_file(path, body));
    host.prelude.push(Source::new("schema.stav", schema));
    let spec = RootSpec::new("Root", vec![path.into()], vec![ImportRoot::new("app")]);
    (host, spec)
}

fn root(key: &str, value: Value) -> Value {
    Value::Struct {
        name: "Root".into(),
        fields: vec![(key.into(), value)],
    }
}

fn render(schema: &str, body: &str, value: Option<&Value>) -> Result<String, stav::Diagnostics> {
    let (host, spec) = document(schema, "app/input.stav", body);
    let checked = stav::check(&host, &spec)?;
    let limits = Limits::default();
    let evaluated;
    let value = match value {
        Some(value) => value,
        None => {
            evaluated = checked.eval(&limits)?;
            evaluated.value()
        }
    };
    checked.render_stav(Path::new(DEST), value, &limits, Edition::FIRST)
}

fn round_trip(schema: &str, value: &Value) -> String {
    let source = render(schema, "", Some(value)).expect("the data has a source representation");
    assert_eq!(
        stav::format(&source).expect("the written document formats"),
        source
    );
    let (host, spec) = document(schema, DEST, &source);
    let checked = stav::check(&host, &spec).expect("the written document checks");
    let warnings = checked.warnings();
    assert!(
        warnings.iter().all(|warning| warning
            .file
            .and_then(|file| warnings.file_name(file))
            .is_none_or(|name| Path::new(name) != Path::new(DEST))),
        "{warnings}"
    );
    let limits = Limits::default();
    let reread = checked
        .eval(&limits)
        .expect("the written document evaluates");
    assert_eq!(reread.value(), value);
    assert_eq!(
        checked
            .render_stav(Path::new(DEST), reread.value(), &limits, Edition::FIRST)
            .expect("the reread value renders"),
        source
    );
    source
}

fn text_values() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<String>(),
        Just("line one\n\"quoted\"\\#{literal}\r\n\0".into())
    ]
}

#[test]
fn rendering_refuses_reserved_package_document_names() {
    let (host, spec) = document("struct Root { port: Int }", "app/in.stav", "port = 8080");
    let checked = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).unwrap();
    let render_at = |path: &str| {
        checked.render_stav(Path::new(path), evaluated.value(), &limits, Edition::FIRST)
    };

    for path in [
        "app/stav.pkg.stav",
        "app/stav.pkg",
        "app/stav.lock.stav",
        "app/stav.lock",
    ] {
        let errors = render_at(path).unwrap_err();
        let items: Vec<_> = errors.iter().collect();
        assert_eq!(items.len(), 1, "{errors}");
        assert_eq!(items[0].file, None);
        assert_eq!(items[0].diagnostic.code, "E0704");
        assert!(items[0].diagnostic.message.contains(path), "{errors}");
    }

    for path in ["app/pkg.stav", "app/lock.stav", "app/demo.config.stav"] {
        assert_eq!(render_at(path).unwrap(), "port = 8080\n", "{path}");
    }
}

#[test]
fn nested_data_round_trips_on_a_small_stack() {
    let schema = "struct Root { item: Data }";
    let (host, spec) = document(schema, "app/in.stav", "");
    let checked = stav::check(&host, &spec).unwrap();
    let nested = (0..100).fold(Value::None, |item, _| Value::List(vec![item]));
    let value = root("item", nested);
    let source = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(64 * 1024)
            .spawn_scoped(scope, || {
                checked.render_stav(Path::new(DEST), &value, &Limits::default(), Edition::FIRST)
            })
            .expect("the thread starts")
            .join()
            .expect("rendering does not overflow the stack")
            .expect("nested data renders")
    });
    let (host, spec) = document(schema, DEST, &source);
    let reread = stav::check(&host, &spec)
        .unwrap()
        .eval(&Limits::default())
        .unwrap();
    assert_eq!(reread.value(), &value);
    value.drop_deep();
}

fn shapes() -> impl Strategy<Value = (String, Value)> {
    let leaf = prop_oneof![
        Just(("Option<Int>".into(), Value::None)),
        any::<bool>().prop_map(|b| ("Bool".into(), Value::Bool(b))),
        prop_oneof![any::<i64>(), Just(i64::MIN), Just(i64::MAX)]
            .prop_map(|i| ("Int".into(), Value::Int(i))),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(|f| ("Float".into(), Value::Float(f))),
        text_values().prop_map(|s| ("Str".into(), Value::Str(s))),
        prop_oneof![Just(String::new()), "[a-z]{1,8}/sp ace"].prop_map(|rel| (
            "Path".into(),
            Value::Path {
                root: "app".into(),
                rel
            }
        )),
        proptest::collection::btree_set(any::<i64>(), 0..6).prop_map(|s| (
            "Set<Int>".into(),
            Value::Set(s.into_iter().map(Value::Int).collect())
        )),
        Just((
            "Set<Key>".into(),
            Value::Set(
                ["z", "a"]
                    .map(|name| Value::Variant {
                        ty: "Key".into(),
                        name: name.into(),
                        fields: None,
                    })
                    .into()
            ),
        )),
        (any::<i64>(), any::<i64>()).prop_map(|(z, a)| (
            "Map<Key, Int>".into(),
            Value::Map(vec![
                ("z".into(), Value::Int(z)),
                ("a".into(), Value::Int(a))
            ]),
        )),
        any::<bool>().prop_map(|some| (
            "Choice".into(),
            Value::Variant {
                ty: "Choice".into(),
                name: if some { "number" } else { "empty" }.into(),
                fields: some.then(|| vec![("n".into(), Value::Int(3))]),
            }
        )),
        text_values().prop_map(|s| (
            "Headers".into(),
            Value::Struct {
                name: "Headers".into(),
                fields: vec![("Content-Type".into(), Value::Str(s))]
            }
        )),
    ];
    leaf.prop_recursive(4, 24, 3, |inner| {
        (inner, 0..4usize, text_values(), any::<bool>()).prop_map(
            |((ty, value), count, key, list)| {
                if list {
                    (format!("List<{ty}>"), Value::List(vec![value; count]))
                } else {
                    (
                        format!("Map<Str, {ty}>"),
                        Value::Map(if count == 0 {
                            vec![]
                        } else {
                            vec![(key, value)]
                        }),
                    )
                }
            },
        )
    })
}

fn plain_values() -> impl Strategy<Value = Value> {
    use proptest::collection::{btree_map, btree_set, vec};
    let path = |rel| Value::Path {
        root: "app".into(),
        rel,
    };
    let leaf = prop_oneof![
        Just(Value::None),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::Int),
        any::<f64>()
            .prop_filter("finite", |n| n.is_finite())
            .prop_map(Value::Float),
        text_values().prop_map(Value::Str),
        "[a-z]{1,6}".prop_map(path),
        btree_set(text_values(), 0..5)
            .prop_map(|s| Value::Set(s.into_iter().map(Value::Str).collect())),
        btree_set(any::<bool>(), 0..3)
            .prop_map(|s| Value::Set(s.into_iter().map(Value::Bool).collect())),
        btree_set("[a-z]{1,6}", 0..5)
            .prop_map(move |s| Value::Set(s.into_iter().map(path).collect())),
        btree_set(any::<i64>(), 0..5)
            .prop_map(|s| Value::Set(s.into_iter().map(Value::Int).collect())),
    ];
    leaf.prop_recursive(4, 24, 3, |inner| {
        prop_oneof![
            vec(inner.clone(), 0..4).prop_map(Value::List),
            btree_map(text_values(), inner, 0..4)
                .prop_map(|entries| Value::Map(entries.into_iter().collect())),
        ]
    })
}

proptest! {
    #[test]
    fn generated_plain_data_round_trips_in_formatter_layout(value in plain_values()) {
        round_trip("struct Root { item: Data }", &root("item", value));
    }


    #[test]
    fn generated_documents_round_trip_in_formatter_layout((ty, value) in shapes(), field in "field[a-z]{0,8}") {
        let schema = format!("type Key = z | a\ntype Choice = empty | number(n: Int)\nstruct Headers {{ content_type: Str as \"Content-Type\" }}\nstruct Root {{ {field}: {ty} }}\n");
        round_trip(&schema, &root(&field, value));
    }
}

#[test]
fn renamed_and_hidden_fields_round_trip_through_their_declarations() {
    let schema = "struct Root { hidden base: Str = \"text/plain\", content_type: Str as \"Content-Type\" = self.base }";
    let source = render(schema, "", None).expect("the defaults produce writable data");
    assert_eq!(source, "content_type = \"text/plain\"\n");
    assert_eq!(
        round_trip(
            schema,
            &root("Content-Type", Value::Str("text/plain".into()))
        ),
        source
    );
}

fn refusal(
    snapshot: &str,
    schema: &str,
    body: &str,
    value: Option<&Value>,
    code: &str,
    message: &str,
) {
    let diagnostics =
        render(schema, body, value).expect_err("the renderer must refuse the document");
    assert!(
        diagnostics
            .iter()
            .any(|d| d.diagnostic.code == code && d.diagnostic.message.contains(message)),
        "{diagnostics}"
    );
    insta::assert_snapshot!(snapshot, diagnostics);
}

#[test]
fn required_hidden_fields_are_refused_even_in_an_empty_collection() {
    refusal(
        "required_hidden",
        "struct Item { hidden token: Int }\nstruct Root { items: List<Item> = [] }",
        "",
        None,
        "E0807",
        "hidden field `Item.token` has no default",
    );
}

#[test]
fn symbols_references_and_foreign_paths_are_refused() {
    for (name, value, reason) in [
        (
            "host_symbol",
            Value::Symbol {
                ty: "Token".into(),
                text: "x".into(),
            },
            "host symbol",
        ),
        ("reference", Value::Ref("label".into()), "reference"),
        (
            "foreign_path",
            Value::Path {
                root: "elsewhere".into(),
                rel: "x".into(),
            },
            "outside the destination import root",
        ),
        (
            "non_finite",
            Value::Float(f64::INFINITY),
            "non-finite float",
        ),
    ] {
        refusal(
            name,
            "struct Root { item: Data }",
            "",
            Some(&root("item", value)),
            "E0807",
            reason,
        );
    }
}

#[test]
fn a_check_runs_with_the_hidden_default_of_the_written_document() {
    refusal(
        "hidden_check",
        "struct Root { hidden token: Bool = false, check self.token : \"token required\" }",
        "token = true",
        None,
        "E0806",
        "a check of `Root` fails",
    );
}

#[test]
fn plain_data_shapes_round_trip() {
    let value = Value::List(vec![
        Value::None,
        Value::Bool(true),
        Value::Float(0.75),
        Value::Int(7),
        Value::Str("hello".into()),
        Value::Path {
            root: "app".into(),
            rel: "x".into(),
        },
        Value::List(vec![]),
        Value::Set(vec![Value::Int(3)]),
        Value::Map(vec![
            ("a".into(), Value::Set(vec![])),
            ("b".into(), Value::Bool(false)),
        ]),
    ]);
    round_trip("struct Root { item: Data }", &root("item", value));
}

#[test]
fn data_sets_round_trip_when_to_set_is_shadowed() {
    let schema = "let toSet = 0\nstruct Root { item: Data }";
    for (items, expected) in [
        (
            vec![],
            "item = exact((let items: Set<Int> = [] in items))\n",
        ),
        (
            vec![Value::Int(1), Value::Int(2)],
            "item = exact((let items: Set<Int> = [1, 2] in items))\n",
        ),
    ] {
        assert_eq!(
            round_trip(schema, &root("item", Value::Set(items))),
            expected
        );
    }
}

#[test]
fn data_refuses_structs_variants_and_variant_ordered_maps() {
    let schema = "type Key = z | a\nstruct Pair { n: Int }\nstruct Root { item: Data }";
    for (snapshot, body, reason) in [
        (
            "data_struct",
            "item = [Pair { n = 1 }]",
            "field `Root.item`: the struct",
        ),
        (
            "data_variant",
            "item = Key.z",
            "field `Root.item`: the variant",
        ),
        (
            "data_variant_map",
            "let m: Map<Key, Int> = { a = 1, z = 2 }\nitem = m",
            "field `Root.item`: the map",
        ),
    ] {
        refusal(snapshot, schema, body, None, "E0807", reason);
    }
}

#[test]
fn replaced_collection_defaults_do_not_reappear() {
    let schema = "type Key = alpha | beta
struct Root { item: Map<Key, List<Int>> = { alpha = [1] } }";
    round_trip(
        schema,
        &root(
            "item",
            Value::Map(vec![("beta".into(), Value::List(vec![Value::Int(2)]))]),
        ),
    );
    round_trip(schema, &root("item", Value::Map(vec![])));
}

#[test]
fn equal_float_zeros_have_the_same_source() {
    let schema = "struct Root { value: Float }";
    assert_eq!(
        round_trip(schema, &root("value", Value::Float(0.0))),
        round_trip(schema, &root("value", Value::Float(-0.0)))
    );
}

fn token_symbol() -> stav::SymbolType {
    stav::SymbolType {
        name: "Token".into(),
        constructor: "token".into(),
        words: true,
        strings: true,
        parse: |s| Ok(s.to_owned()),
        values: vec![],
        complete: false,
        values_from: None,
    }
}

proptest! {
    #[test]
    fn symbol_collections_round_trip_with_the_registered_spellings(
        words in any::<bool>(), strings in any::<bool>(),
        text in prop_oneof![text_values(), "[a-z]{1,8}@[0-9]+", Just("none".into())],
        set in any::<bool>(),
    ) {
        let collection = if set { "Set" } else { "List" };
        let schema = format!("struct Root {{ tokens: {collection}<Token> = [] }}");
        let (mut host, spec) = document(&schema, "app/in.stav", "");
        host.symbols.push(stav::SymbolType { words, strings, ..token_symbol() });
        let checked = stav::check(&host, &spec).unwrap();
        let item = Value::Symbol { ty: "Token".into(), text };
        let value = root("tokens", if set { Value::Set(vec![item]) } else { Value::List(vec![item]) });
        let source = checked.render_stav(Path::new(DEST), &value, &Limits::default(), Edition::FIRST).unwrap();
        prop_assert!(source.contains("exact("));
        let editable = checked.render_stav_source(Path::new(DEST), &value, &Limits::default(), Edition::FIRST).unwrap();
        let (mut reader, spec) = document(&schema, DEST, &editable);
        reader.symbols = host.symbols;
        let checked = stav::check(&reader, &spec).unwrap();
        let reread = checked.eval(&Limits::default()).unwrap();
        prop_assert_eq!(reread.value(), &value);
    }
}

#[test]
fn host_symbols_use_the_first_accepted_spelling() {
    for (words, strings, text, spelling) in [
        (true, true, "name@1.2", "name@1.2"),
        (true, true, "none", r#""none""#),
        (false, true, "word", r#""word""#),
        (true, false, "two words", r#"token("two words")"#),
        (false, false, "word", r#"token("word")"#),
    ] {
        let (mut host, spec) = document("struct Root { item: Token }", "app/in.stav", "");
        host.symbols.push(stav::SymbolType {
            words,
            strings,
            ..token_symbol()
        });
        let checked = stav::check(&host, &spec).unwrap();
        let value = root(
            "item",
            Value::Symbol {
                ty: "Token".into(),
                text: text.into(),
            },
        );
        assert_eq!(
            checked
                .render_stav(Path::new(DEST), &value, &Limits::default(), Edition::FIRST)
                .unwrap(),
            format!("item = {spelling}\n")
        );
    }
}

#[test]
fn excessive_value_depth_produces_a_diagnostic() {
    let mut data = Value::None;
    for _ in 0..1000 {
        data = Value::List(vec![data]);
    }
    let value = root("item", data);
    refusal(
        "excessive_depth",
        "struct Root { item: Data }",
        "",
        Some(&value),
        "E0807",
        "source file limits",
    );
    value.drop_deep();
}

#[test]
fn nested_map_defaults_do_not_contribute_to_an_explicit_struct_value() {
    let schema = "struct Inner { labels: Map<Str, Int> = { visible = 1 } }
struct Root { item: Inner }";
    round_trip(
        schema,
        &root(
            "item",
            Value::Struct {
                name: "Inner".into(),
                fields: vec![("labels".into(), Value::Map(vec![]))],
            },
        ),
    );
}

#[test]
fn an_absent_reference_still_has_an_unsupported_schema() {
    refusal(
        "reference_schema",
        "struct Unit {}
struct Root { units: Map<Str, Unit> = {} block unit, first: Option<Ref<Unit>> }",
        "",
        None,
        "E0807",
        "a reference to `Unit` requires a target",
    );
}

#[test]
fn verification_preserves_host_implicit_parts() {
    let (mut host, spec) = document("struct Root { n: Int }", "app/in.stav", "n = exact(3)");
    host.implicit_parts
        .push(Source::new("implicit.stav", "n = force(2)"));
    let checked = stav::check(&host, &spec).expect("the input checks");
    let limits = Limits::default();
    let value = checked.eval(&limits).expect("the input evaluates");
    assert_eq!(value.value(), &root("n", Value::Int(3)));
    let errors = checked
        .render_stav(Path::new(DEST), value.value(), &limits, Edition::FIRST)
        .expect_err("the implicit part changes the written value");
    assert_refused(&errors, "Root.n");
    assert!(
        errors
            .to_string()
            .contains("label: implicit.stav:1:11: winning contribution"),
        "{errors}"
    );
    insta::assert_snapshot!("implicit_override", errors);
}

#[test]
fn verification_ignores_unrelated_entry_declarations() {
    assert_eq!(
        render(
            "struct Root { n: Int }",
            "let bad = 1 / 0",
            Some(&root("n", Value::Int(4)))
        )
        .expect("only the generated entry evaluates"),
        "n = 4\n"
    );
}

#[test]
fn an_entry_declared_root_is_refused() {
    refusal(
        "entry_schema",
        "",
        "struct Root { n: Int = 1 }",
        None,
        "E0807",
        "the root `Root` must be declared in the prelude",
    );
}

#[test]
fn a_variant_named_path_uses_its_type_qualifier() {
    let source = round_trip(
        "type Choice = path(n: Int) | other\nstruct Root { item: Choice }",
        &root(
            "item",
            Value::Variant {
                ty: "Choice".into(),
                name: "path".into(),
                fields: Some(vec![("n".into(), Value::Int(7))]),
            },
        ),
    );
    assert!(source.contains("Choice.path("), "{source}");
}

#[test]
fn a_removal_named_variant_is_qualified_in_an_attribute() {
    let value = root(
        "item",
        Value::Variant {
            ty: "Choice".into(),
            name: "remove".into(),
            fields: Some(vec![("n".into(), Value::Int(1))]),
        },
    );
    assert_eq!(
        round_trip(
            "type Choice = remove(n: Int) | keep\nstruct Root { item: Choice }",
            &value
        ),
        "item = exact(Choice.remove(n = 1))\n"
    );
}

#[test]
fn a_backslash_in_a_path_component_is_refused() {
    let value = root(
        "item",
        Value::Path {
            root: "app".into(),
            rel: r"a\b".into(),
        },
    );
    let errors = render("struct Root { item: Path }", "", Some(&value)).unwrap_err();
    assert_refused(&errors, "backslash");
}

#[test]
fn data_refuses_an_unordered_set() {
    refusal(
        "unordered_set",
        "struct Root { item: Data }",
        "",
        Some(&root(
            "item",
            Value::Set(vec![Value::Int(2), Value::Int(1)]),
        )),
        "E0807",
        "the set in Data",
    );
}

#[test]
fn a_path_outside_the_destination_directory_uses_its_parent() {
    let file = Value::Path {
        root: "app".into(),
        rel: "files/x.conf".into(),
    };
    assert_eq!(
        round_trip("struct Root { item: Path }", &root("item", file)),
        "item = path(\"../files/x.conf\")\n"
    );
}

#[test]
fn a_relative_path_omits_the_shared_directory() {
    let dir = Path::new("app");
    let shared = dir.join("line\nbreak");
    let entry = shared.join("in.stav");
    let mut host = Host::new(MemoryLoader::new().with_file(&entry, "item = path(\"./x\")"));
    host.prelude
        .push(Source::new("schema.stav", "struct Root { item: Path }"));
    let spec = RootSpec::new("Root", vec![entry], vec![ImportRoot::new(dir)]);
    let checked = stav::check(&host, &spec).expect("the input checks");
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).expect("the input evaluates");
    let source = checked.render_stav(
        &shared.join("out.stav"),
        evaluated.value(),
        &limits,
        Edition::FIRST,
    );
    assert_eq!(
        source.expect("the target is in the same directory"),
        "item = path(\"./x\")\n"
    );
}

#[test]
fn generated_document_uses_schema_field_names_and_formatted_literals() {
    let schema = "type Choice = path(n: Int) | other\nstruct Headers { content_type: Str as \"Content-Type\" }\nstruct Request { headers: Headers, choice: Choice, lines: Map<Str, List<Str>>, file: Path }\nstruct Root { request: Request }";
    let source = render(schema, r#"request = { headers = { content_type = "text/plain" }, choice = Choice.path(2), lines = { a = ["one\ntwo", "a\"b\\c"] }, file = path("./generated/x") }"#, None).expect("the nested document renders");
    insta::assert_snapshot!("generated_document", source);
}

#[test]
fn an_oversized_string_is_refused_before_formatting() {
    let value = root("item", Value::Str("x".repeat(stav::MAX_SOURCE_LEN)));
    refusal(
        "oversized_string",
        "struct Root { item: Str }",
        "",
        Some(&value),
        "E0807",
        "source file size limit",
    );
}

fn assert_refused(errors: &stav::Diagnostics, reason: &str) {
    assert!(
        errors
            .iter()
            .any(|d| d.diagnostic.code == "E0807" && d.diagnostic.message.contains(reason)),
        "{errors}"
    );
}

#[test]
fn verification_uses_the_captured_module_default() {
    struct ChangingLoader(std::cell::Cell<bool>);

    impl stav::Loader for ChangingLoader {
        fn read(&self, _: &ImportRoot, rel: &stav::RelPath) -> Result<String, stav::LoadError> {
            match rel.as_str() {
                "in.stav" => Ok("token = true".into()),
                _ => Err(stav::LoadError::NotFound),
            }
        }

        fn std_module(&self, name: &str) -> Option<std::borrow::Cow<'static, str>> {
            (name == "config").then(|| format!("let token = {}", self.0.replace(true)).into())
        }
    }

    let mut host = Host::new(ChangingLoader(false.into()));
    host.prelude.push(Source::new(
        "root.stav",
        "struct Root { hidden token: Bool = false, check self.token : \"token required\" }",
    ));
    host.implicit_parts.push(Source::new(
        "part.stav",
        "import \"std/config\" as config\ntoken = default(config.token)",
    ));
    let spec = RootSpec::new(
        "Root",
        vec!["app/in.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = stav::check(&host, &spec).expect("the original schema checks");
    let limits = Limits::default();
    let value = checked
        .eval(&limits)
        .expect("the original assignment satisfies the check");
    let errors = checked
        .render_stav(Path::new(DEST), value.value(), &limits, Edition::FIRST)
        .expect_err("the captured default fails the check");
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0806"),
        "{errors}"
    );
}

#[test]
fn a_shadowed_exact_marker_refuses_a_composite_field() {
    let errors = render(
        "let exact = 0\nstruct Root { items: List<Int> = [] }",
        "",
        None,
    )
    .expect_err("the marker needed for items is shadowed");
    assert_refused(&errors, "priority marker `exact` is shadowed");
}

#[test]
fn a_shadowed_type_qualifier_is_refused() {
    let errors = render(
        "type Choice = path(n: Int) | other\nlet Choice = 0\nstruct Root { item: Choice }",
        "",
        Some(&root(
            "item",
            Value::Variant {
                ty: "Choice".into(),
                name: "path".into(),
                fields: Some(vec![("n".into(), Value::Int(1))]),
            },
        )),
    )
    .unwrap_err();
    assert_refused(&errors, "variant qualifier `Choice` is shadowed");
}

#[test]
fn conflicting_bindings_get_warning_free_variant_qualifiers() {
    for (binding, chosen) in [
        ("let empty = 0", "empty"),
        ("let empty: Choice = Choice.other", "other"),
    ] {
        let schema =
            format!("type Choice = empty | other\n{binding}\nstruct Root {{ item: Choice }}");
        let (host, spec) = document(&schema, "app/in.stav", "item = empty");
        let checked = stav::check(&host, &spec).expect("the bare constructor checks");
        assert!(
            checked
                .warnings()
                .iter()
                .any(|w| w.diagnostic.code == "W0302")
        );
        let variant = |name: &str| {
            root(
                "item",
                Value::Variant {
                    ty: "Choice".into(),
                    name: name.into(),
                    fields: None,
                },
            )
        };
        assert_eq!(
            checked.eval(&Limits::default()).unwrap().value(),
            &variant(chosen)
        );
        assert_eq!(
            round_trip(&schema, &variant("empty")),
            "item = Choice.empty\n"
        );
        assert_eq!(round_trip(&schema, &variant("other")), "item = other\n");
    }
}

#[test]
fn a_path_with_a_control_character_in_its_relative_spelling_is_refused() {
    let value = root(
        "item",
        Value::Path {
            root: "app".into(),
            rel: "line\nbreak/x".into(),
        },
    );
    let errors = render("struct Root { item: Path }", "", Some(&value))
        .expect_err("the path constructor rejects a newline");
    assert_refused(&errors, "control character");
}

#[test]
fn a_check_that_distinguishes_negative_zero_refuses_canonical_zero() {
    let errors = render(
        r##"struct Root { n: Float, check "#{self.n}" == "-0.0" : "expected negative zero" }"##,
        "n = -0.0",
        None,
    )
    .expect_err("canonical zero fails the check");
    assert_eq!(errors.iter().count(), 1, "{errors}");
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0806");
    assert!(
        errors.to_string().contains("expected negative zero"),
        "{errors}"
    );
}

#[test]
fn verification_uses_the_captured_prelude_and_implicit_parts() {
    let (mut host, spec) = document("struct Root { n: Int }", "app/in.stav", "");
    host.implicit_parts
        .push(Source::new("implicit.stav", "n = default(3)"));
    let checked = stav::check(&host, &spec).expect("the input checks");
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).expect("the implicit part supplies n");
    host.prelude.clear();
    host.implicit_parts
        .push(Source::new("later.stav", "n = force(2)"));
    assert_eq!(
        checked
            .render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST)
            .expect("verification uses the original prelude and parts"),
        "n = 3\n"
    );
}

#[test]
fn verification_preserves_opaque_field_settings() {
    let (host, mut spec) = document(
        "struct Root { n: Int = 1 }",
        "app/in.stav",
        "struct Extra { x: Int }",
    );
    spec.opaque.push(stav::FieldName::new("Extra", "x"));
    let checked = stav::check(&host, &spec).expect("the input declares the opaque field");
    let limits = Limits::default();
    let evaluated = checked
        .eval(&limits)
        .expect("the root has no opaque fields");
    let errors = checked
        .render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST)
        .expect_err("the configured opaque field is absent from the written program");
    assert!(
        errors
            .iter()
            .any(|d| d.diagnostic.code == "E0302" && d.diagnostic.message.contains("Extra")),
        "{errors}"
    );
}

#[test]
fn verification_refuses_a_nondeterministic_host_call_before_it_runs() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let loader = MemoryLoader::new().with_file("app/in.stav", "");
    let mut builder = stav::HostBuilder::new(loader);
    builder.module("ns/state").function(
        "flip",
        stav::HostFn::new(move || Ok(count.fetch_add(1, Ordering::SeqCst).is_multiple_of(2)))
            .deterministic(false),
    );
    let mut host = builder.build().unwrap();
    host.prelude.push(Source::new(
        "root.stav",
        "struct Root { hidden token: Bool = false }",
    ));
    host.implicit_parts.push(Source::new(
        "part.stav",
        "import \"ns/state\" as state\ntoken = state.flip()",
    ));
    let spec = RootSpec::new(
        "Root",
        vec!["app/in.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let rendered = checked.render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_refused(&rendered.unwrap_err(), "ns/state::flip");
}

#[test]
fn a_warning_in_the_captured_prelude_allows_rendering() {
    let (host, spec) = document(
        "type Result = yes | no\nstruct Root { n: Int = 1 }",
        "app/in.stav",
        "",
    );
    let checked = stav::check(&host, &spec).unwrap();
    assert!(
        checked
            .warnings()
            .iter()
            .any(|w| w.diagnostic.code == "W0301")
    );
    let limits = Limits::default();
    assert_eq!(
        checked.render_stav(
            Path::new(DEST),
            &root("n", Value::Int(1)),
            &limits,
            Edition::FIRST
        ),
        Ok("n = 1\n".into())
    );
}

#[test]
fn verification_resolves_removed_host_module_registrations() {
    let (mut host, spec) = document("struct Root { n: Int }", "app/in.stav", "");
    host.implicit_parts.push(Source::new(
        "part.stav",
        "import \"ns/config\" as lib\nn = default(lib.n)",
    ));
    host.host_modules.push(stav::HostModule {
        path: "ns/config".into(),
        source: "let n = 1".into(),
    });
    let checked = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).unwrap();
    let original = checked
        .render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST)
        .unwrap();
    host.host_modules.clear();
    assert_eq!(
        checked.render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST),
        Ok(original)
    );
}

#[test]
fn hidden_fields_in_unused_type_arguments_need_defaults() {
    for schema in [
        "struct Tag<T> { n: Int = 1 }\nstruct Root { item: Tag<Secret> = {} }",
        "type Tag<T> = first | second\nstruct Root { item: Tag<Secret> = first }",
    ] {
        let schema = format!("struct Secret {{ hidden token: Int }}\n{schema}");
        let errors = render(&schema, "", None).expect_err("Secret.token needs a default");
        assert_refused(&errors, "hidden field `Secret.token` has no default");
    }
}

#[test]
fn verification_uses_the_symbol_parser_captured_at_check_time() {
    let (mut host, spec) = document(
        r#"struct Root {
            hidden valid: Bool = token("A") == token("a"),
            check self.valid : "case differs"
        }"#,
        "app/in.stav",
        "valid = true",
    );
    host.symbols.push(stav::SymbolType {
        name: "Token".into(),
        constructor: "token".into(),
        words: true,
        strings: true,
        parse: |s| Ok(s.to_owned()),
        values: vec![],
        complete: false,
        values_from: None,
    });
    let original = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let value = original.eval(&limits).unwrap();
    host.symbols[0].parse = |s| Ok(s.to_ascii_lowercase());
    let updated = stav::check(&host, &spec).unwrap();
    let render = |checked: &stav::Checked| {
        checked.render_stav(Path::new(DEST), value.value(), &limits, Edition::FIRST)
    };
    let errors = render(&original).expect_err("the original parser distinguishes case");
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0806"),
        "{errors}"
    );
    render(&updated).expect("the new parser folds case");
}

#[test]
fn a_generic_variant_uses_its_declared_type_name_as_qualifier() {
    let source = render(
        "type Choice<T> = path(n: T) | other\nstruct Root { item: Choice<Int> }",
        "item = Choice.path(n = 1)",
        None,
    )
    .unwrap();
    assert_eq!(source, "item = exact(Choice.path(n = 1))\n");
}

#[test]
fn a_list_element_with_a_different_nominal_instance_is_refused() {
    let errors = render(
        "type Small = Int where 1..=100\nstruct Box<T> { n: T }\nstruct Root { items: List<Box<Small>> }",
        "let item: Box<Int> = { n = 3 }\nitems = [item]",
        None,
    ).unwrap_err();
    assert_refused(
        &errors,
        "field `Root.items`: struct `Box<Int>` does not match `Box<Int where ...>`",
    );
}

#[test]
#[should_panic(expected = "symbol parser panicked")]
fn a_hidden_default_propagates_its_symbol_parser_panic() {
    let (mut host, spec) = document(
        r#"struct Root { hidden valid: Bool = token("A") == token("a") }"#,
        "app/in.stav",
        "valid = true",
    );
    host.symbols.push(stav::SymbolType {
        name: "Token".into(),
        constructor: "token".into(),
        words: true,
        strings: true,
        parse: |_| panic!("symbol parser panicked"),
        values: vec![],
        complete: false,
        values_from: None,
    });
    let checked = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).unwrap();
    let _ = checked.render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST);
}

#[test]
fn a_colon_in_any_path_component_is_refused() {
    for rel in ["C:/outside", "D:/other/file", "dir/name:stream"] {
        let value = root(
            "item",
            Value::Path {
                root: "app".into(),
                rel: rel.into(),
            },
        );
        let errors = render("struct Root { item: Path }", "", Some(&value))
            .expect_err("a colon has no portable path spelling");
        assert_refused(&errors, "field `Root.item`: the path contains a colon");
        assert_eq!(
            errors.iter().next().unwrap().diagnostic.help.as_deref(),
            Some("remove the backslash or colon from the path")
        );
    }
}

#[test]
fn typed_sets_require_distinct_elements_in_canonical_order() {
    let schema = "struct Root { items: Set<Int>, hidden check_value: Int = 1 / 0 }";
    for ints in [[2, 1], [1, 1]] {
        let value = root("items", Value::Set(ints.map(Value::Int).into()));
        let errors = render(schema, "", Some(&value)).unwrap_err();
        assert_refused(
            &errors,
            "field `Root.items`: the set is not in canonical order",
        );
    }
}

#[test]
fn typed_variant_sets_follow_declaration_order() {
    let schema = "type Key = z | a\nstruct Root { items: Set<Key> }";
    let set = |names: [&str; 2]| {
        root(
            "items",
            Value::Set(
                names
                    .map(|name| Value::Variant {
                        ty: "Key".into(),
                        name: name.into(),
                        fields: None,
                    })
                    .into(),
            ),
        )
    };
    round_trip(schema, &set(["z", "a"]));
    let errors = render(schema, "", Some(&set(["a", "z"]))).unwrap_err();
    assert_refused(
        &errors,
        "field `Root.items`: the set is not in canonical order",
    );
}

#[test]
fn verification_returns_the_registered_function_panic_as_an_error() {
    let loader = MemoryLoader::new().with_file("app/in.stav", "");
    let mut builder = stav::HostBuilder::new(loader);
    builder.module("ns/test").function(
        "fail",
        stav::HostFn::new(|| -> Result<bool, stav::HostError> {
            panic!("verification callback panicked")
        }),
    );
    let mut host = builder.build().unwrap();
    host.prelude.push(Source::new(
        "schema.stav",
        "struct Root { hidden token: Bool = false }",
    ));
    host.implicit_parts.push(Source::new(
        "part.stav",
        "import \"ns/test\" as test\ntoken = test.fail()",
    ));
    let spec = RootSpec::new(
        "Root",
        vec!["app/in.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = stav::check(&host, &spec).unwrap();
    let value = Value::Struct {
        name: "Root".into(),
        fields: vec![],
    };
    let errors = checked
        .render_stav(Path::new(DEST), &value, &Limits::default(), Edition::FIRST)
        .unwrap_err();
    assert!(
        errors.iter().any(|d| d.diagnostic.code == "E0615"
            && d.diagnostic
                .message
                .contains("verification callback panicked")),
        "{errors}"
    );
}

#[test]
fn an_absent_optional_list_round_trips_over_an_implicit_force() {
    let schema = "struct Root { items: Option<List<Int>> }";
    let limits = Limits::default();
    let check = |path, body: &str| {
        let (mut host, spec) = document(schema, path, body);
        host.implicit_parts
            .push(Source::new("implicit.stav", "items = force([1])"));
        stav::check(&host, &spec).unwrap()
    };
    let checked = check("app/in.stav", "items = exact(none)");
    let value = checked.eval(&limits).unwrap();
    assert_eq!(value.value(), &root("items", Value::None));
    let source = checked
        .render_stav(Path::new(DEST), value.value(), &limits, Edition::FIRST)
        .unwrap();
    assert_eq!(source, "items = exact(none)\n");
    assert_eq!(
        check(DEST, &source).eval(&limits).unwrap().value(),
        value.value()
    );
}

#[test]
fn nullary_sums_use_scalar_priority_through_options() {
    for ty in ["Mode", "Option<Mode>"] {
        let schema = format!("type Mode = on | off\nstruct Root {{ mode: {ty} }}");
        assert_eq!(render(&schema, "mode = on", None).unwrap(), "mode = on\n");
        let (mut host, spec) = document(&schema, "app/in.stav", "mode = exact(on)");
        host.implicit_parts
            .push(Source::new("implicit.stav", "mode = force(off)"));
        let checked = stav::check(&host, &spec).unwrap();
        let limits = Limits::default();
        let evaluated = checked.eval(&limits).unwrap();
        let errors = checked
            .render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST)
            .expect_err("the implicit force wins over the plain assignment");
        assert_refused(&errors, "different value");
    }
}

#[test]
fn a_long_shared_path_prefix_does_not_count_toward_the_source_limit() {
    let dir = Path::new("app").join("x".repeat(stav::MAX_SOURCE_LEN + 1));
    let entry = dir.join("in.stav");
    let mut host = Host::new(MemoryLoader::new().with_file(&entry, "item = path(\"./x\")"));
    host.prelude
        .push(Source::new("schema.stav", "struct Root { item: Path }"));
    let spec = RootSpec::new("Root", vec![entry], vec![ImportRoot::new("app")]);
    let checked = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).unwrap();
    assert_eq!(
        checked
            .render_stav(
                &dir.join("out.stav"),
                evaluated.value(),
                &limits,
                Edition::FIRST
            )
            .unwrap(),
        "item = path(\"./x\")\n"
    );
}

#[test]
fn verification_names_the_declared_field_and_first_differing_collection_entry() {
    let schema = "struct Root { items: List<Map<Str, Int>> as \"@items\" }";
    let map = Value::Map(vec![
        ("z".into(), Value::Int(1)),
        ("a".into(), Value::Int(2)),
    ]);
    let value = root("@items", Value::List(vec![Value::Map(vec![]), map]));
    let errors = render(schema, "", Some(&value)).unwrap_err();
    assert_refused(&errors, "`Root.items.1.a`");
    assert!(
        errors.to_string().contains("winning contribution"),
        "{errors}"
    );
}

#[test]
fn data_sets_report_invalid_paths_before_ordering() {
    let (host, mut spec) = document("struct Root { item: Data }", "app/in.stav", "");
    spec.import_roots.push(ImportRoot::new("other"));
    let checked = stav::check(&host, &spec).unwrap();
    for roots in [["app", "other"], ["other", "app"]] {
        let items = roots.map(|root| Value::Path {
            root: root.into(),
            rel: "x".into(),
        });
        let errors = checked
            .render_stav(
                Path::new(DEST),
                &root("item", Value::Set(items.into())),
                &Limits::default(),
                Edition::FIRST,
            )
            .unwrap_err();
        assert_refused(
            &errors,
            "field `Root.item`: the path is outside the destination import root",
        );
        assert_eq!(
            errors.iter().next().unwrap().diagnostic.help.as_deref(),
            Some("use a normalized path inside the destination import root")
        );
    }
}

#[test]
fn data_sets_refuse_mixed_and_unsupported_elements() {
    let schema = "struct Root { item: Data }";
    let mut nested = Value::None;
    for _ in 0..1000 {
        nested = Value::Set(vec![nested]);
    }
    for items in [
        vec![Value::Bool(true), Value::Int(1)],
        vec![Value::Int(1), nested],
    ] {
        let errors = render(schema, "", Some(&root("item", Value::Set(items)))).unwrap_err();
        assert_refused(&errors, "field `Root.item`");
    }
}

#[test]
fn optional_data_round_trips_over_an_implicit_force() {
    let check = |path, body: &str| {
        let (mut host, spec) = document("struct Root { item: Option<Data> }", path, body);
        host.implicit_parts
            .push(Source::new("implicit.stav", "item = force([1])"));
        stav::check(&host, &spec).unwrap()
    };
    let limits = Limits::default();
    for (source, item) in [
        ("item = exact(none)\n", Value::None),
        ("item = exact([])\n", Value::List(vec![])),
    ] {
        let checked = check("app/in.stav", source);
        let value = checked.eval(&limits).unwrap();
        assert_eq!(value.value(), &root("item", item));
        let rendered = checked
            .render_stav(Path::new(DEST), value.value(), &limits, Edition::FIRST)
            .unwrap();
        assert_eq!(rendered, source);
        assert_eq!(
            check(DEST, &rendered).eval(&limits).unwrap().value(),
            value.value()
        );
    }
}

#[test]
fn data_fields_use_exact_for_scalar_values() {
    assert_eq!(
        round_trip("struct Root { item: Data }", &root("item", Value::Int(3))),
        "item = exact(3)\n"
    );
}

#[test]
fn unsupported_sum_arguments_point_to_their_declarations() {
    for (declaration, ty, body, location) in [
        (
            "",
            "Result<Int, Ref<Unit>>",
            "item = ok(3)",
            "root.stav:2:5",
        ),
        (
            "",
            "Result<Ref<Unit>, Int>",
            "item = err(3)",
            "root.stav:2:5",
        ),
        (
            "type Result<T, E> = success(n: T) | failure(reason: E)",
            "Result<Int, Ref<Unit>>",
            "item = success(3)",
            "schema.stav:2:45",
        ),
    ] {
        let (mut host, spec) = document(
            &format!("struct Unit {{}}\n{declaration}"),
            "app/in.stav",
            body,
        );
        host.prelude.push(Source::new(
            "root.stav",
            format!(
                "struct Root {{\n    item: {ty}\n    units: Map<Str, Unit> = {{}} block unit\n}}"
            ),
        ));
        let checked = stav::check(&host, &spec).unwrap();
        let limits = Limits::default();
        let value = checked.eval(&limits).unwrap();
        let errors = checked
            .render_stav(Path::new(DEST), value.value(), &limits, Edition::FIRST)
            .unwrap_err();
        assert_refused(&errors, "a reference to `Unit`");
        assert!(
            errors.to_string().contains(&format!("--> {location}\n")),
            "{errors}"
        );
    }
}

#[test]
fn compact_data_that_formats_past_the_source_limit_is_refused() {
    let key = "x".repeat(4200);
    let numbers = (0..1000)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let compact =
        format!("item = exact({{\"{key}\" = (let items: Set<Int> = [{numbers}] in items)}})\n");
    assert!(compact.len() < 10_000);
    assert!(stav::format(&compact).unwrap().len() > stav::MAX_SOURCE_LEN);

    let set = Value::Set((0..1000).map(Value::Int).collect());
    let value = root("item", Value::Map(vec![(key, set)]));
    let errors = render("struct Root { item: Data }", "", Some(&value)).unwrap_err();
    assert_refused(&errors, "the root value exceeds the source file size limit");
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.help.as_deref(),
        Some("reduce the size of the root value")
    );
}

#[test]
fn typed_sets_identify_the_first_element_of_the_wrong_type() {
    for items in [
        vec![Value::Bool(false), Value::Int(1)],
        vec![Value::Bool(false)],
        vec![Value::Bool(false), Value::Bool(true)],
    ] {
        let errors = render(
            "struct Root { item: Set<Int> }",
            "",
            Some(&root("item", Value::Set(items))),
        )
        .unwrap_err();
        assert_refused(&errors, "set element at index 0 must have type `Int`");
    }
}

#[test]
fn data_sets_identify_the_element_that_differs_from_the_inferred_type() {
    let items = vec![Value::Bool(true), Value::Bool(false), Value::Int(1)];
    let errors = render(
        "struct Root { item: Data }",
        "",
        Some(&root("item", Value::Set(items))),
    )
    .unwrap_err();
    assert_refused(&errors, "set element at index 2 must have type `Bool`");
}

#[test]
fn string_literal_reads_back_controls_and_interpolation() {
    let mut text: String = ('\0'..='\u{9f}').filter(|ch| ch.is_control()).collect();
    text.push_str("\"\\#{#{é");
    let literal = stav::string_literal(&text);
    assert!(!literal.chars().any(char::is_control));
    let (host, spec) = document(
        "struct Root { text: Str }",
        DEST,
        &format!("text = {literal}"),
    );
    let checked = stav::check(&host, &spec).unwrap();
    assert_eq!(
        checked.eval(&Limits::default()).unwrap().value(),
        &root("text", Value::Str(text))
    );
}

#[test]
fn editable_source_writes_carried_fields_and_inherits_later_defaults() {
    let schema = r#"struct Item { port: Int = 80, secure: Bool = false }
struct Root { version: Int = 1, site: Option<Item>, items: Map<Str, Item> = {} block item }"#;
    let item = Value::Struct {
        name: "Item".into(),
        fields: vec![("secure".into(), Value::Bool(true))],
    };
    let value = Value::Struct {
        name: "Root".into(),
        fields: vec![
            ("version".into(), Value::Int(2)),
            ("site".into(), item.clone()),
            (
                "items".into(),
                Value::Map(vec![
                    ("first".into(), item.clone()),
                    ("two words".into(), item),
                ]),
            ),
        ],
    };
    let (host, spec) = document(schema, "app/in.stav", "");
    let checked = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let source = checked
        .render_stav_source(Path::new(DEST), &value, &limits, Edition::FIRST)
        .unwrap();
    for spelling in [
        "version = 2",
        "site {",
        "item first {",
        r#"item "two words" {"#,
    ] {
        assert!(source.contains(spelling), "{source}");
    }
    assert!(
        !source.contains("exact(") && !source.contains("port"),
        "{source}"
    );
    let schema = schema.replace("port: Int = 80", "port: Int = 443, enabled: Bool = true");
    let (host, spec) = document(&schema, DEST, &source);
    let checked = stav::check(&host, &spec).unwrap();
    let result = checked.eval(&limits).unwrap();
    for path in [
        vec!["site"],
        vec!["items", "first"],
        vec!["items", "two words"],
    ] {
        let path = stav::AttrPath::new(path);
        assert_eq!(
            result.value_at(&path.join("port")).unwrap(),
            &Value::Int(443)
        );
        assert_eq!(
            result.value_at(&path.join("enabled")).unwrap(),
            &Value::Bool(true)
        );
        assert_eq!(
            result.value_at(&path.join("secure")).unwrap(),
            &Value::Bool(true)
        );
    }
}

#[test]
fn editable_source_names_a_list_changed_by_an_implicit_part() {
    let (mut host, spec) = document("struct Root { ports: List<Int> = [] }", "app/in.stav", "");
    host.implicit_parts
        .push(Source::new("base.stav", "ports = [1]"));
    let checked = stav::check(&host, &spec).unwrap();
    let value = root("ports", Value::List(vec![Value::Int(2)]));
    let errors = checked
        .render_stav_source(Path::new(DEST), &value, &Limits::default(), Edition::FIRST)
        .unwrap_err();
    assert_refused(&errors, "Root.ports");
}

#[test]
fn attribute_expressions_read_back_in_a_generated_override() {
    use stav::AttrPath;
    let schema = r#"struct Item { n: Int = 0 }
struct Root {
    ct: Str as "Content-Type"
    item: Option<Item>
    tokens: List<Token>
    items: Map<Str, Item>
    file: Path
    low: Int
}"#;
    let body = r#"ct = "text/plain"
item { n = 3 }
tokens = [one, "two words"]
items = { first = { n = 5 } }
file = path("./assets/x")
low = (-9223372036854775807 - 1)"#;
    let (mut host, spec) = document(schema, "app/in.stav", body);
    host.symbols.push(token_symbol());
    let checked = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let input = checked.eval(&limits).unwrap();
    let mut source = String::new();
    for name in ["ct", "item", "tokens", "items", "file", "low"] {
        let path = AttrPath::new([name]);
        let expression = checked
            .render_stav_at(
                Path::new(DEST),
                &path,
                input.value_at(&path).unwrap(),
                Edition::FIRST,
            )
            .unwrap();
        source.push_str(&format!("{name} = exact({expression})\n"));
    }
    let (mut host, spec) = document(schema, DEST, &source);
    host.symbols.push(token_symbol());
    let result = stav::check(&host, &spec).unwrap().eval(&limits).unwrap();
    assert_eq!(result.value(), input.value());
    for (path, spelling) in [
        ("item.n", "3"),
        ("tokens.1", r#""two words""#),
        ("items.first.n", "5"),
    ] {
        let path = path.parse().unwrap();
        assert_eq!(
            checked
                .render_stav_at(
                    Path::new(DEST),
                    &path,
                    input.value_at(&path).unwrap(),
                    Edition::FIRST
                )
                .unwrap(),
            spelling
        );
    }
    for (path, value) in [
        ("missing", Value::Int(0)),
        ("Content-Type", Value::Str(String::new())),
        ("ct", Value::Int(1)),
        ("tokens.01", Value::None),
    ] {
        let errors = checked
            .render_stav_at(
                Path::new(DEST),
                &path.parse().unwrap(),
                &value,
                Edition::FIRST,
            )
            .unwrap_err();
        assert_refused(&errors, path);
    }
}

proptest! {
    #[test]
    fn string_literal_preserves_adjacent_escapes(chars in proptest::collection::vec(
        prop::sample::select(vec!['"', '\\', '#', '{', '\n', '\r', '\t', '\0', '\u{7f}', '\u{85}', 'é']), 0..60)) {
        let text: String = chars.into_iter().collect();
        let (host, spec) = document("struct Root { text: Str }", DEST, &format!("text = {}", stav::string_literal(&text)));
        let checked = stav::check(&host, &spec).unwrap();
        let result = checked.eval(&Limits::default()).unwrap();
        prop_assert_eq!(result.value(), &root("text", Value::Str(text)));
    }
}

#[test]
fn editable_source_uses_the_tagged_block_kind() {
    let schema = "struct Count { n: Int }\ntype Build = native(count: Count) | remote\nstruct Root { build: Option<Build> block method }";
    let (host, spec) = document(schema, "app/in.stav", "build = native({ n = 2 })");
    let checked = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let value = checked.eval(&limits).unwrap();
    let source = checked
        .render_stav_source(Path::new(DEST), value.value(), &limits, Edition::FIRST)
        .unwrap();
    assert!(
        source.contains("method native {") && source.contains("count {"),
        "{source}"
    );
}

#[test]
fn editable_source_accepts_partial_structs_inside_literals() {
    let schema = "struct Item { n: Int = 5, label: Str = \"\" }\nstruct Root { items: List<Item> }";
    let (host, spec) = document(schema, "app/in.stav", "");
    let checked = stav::check(&host, &spec).unwrap();
    let partial = Value::Struct {
        name: "Item".into(),
        fields: vec![("label".into(), Value::Str("a".into()))],
    };
    let value = root("items", Value::List(vec![partial]));
    let source = checked
        .render_stav_source(Path::new(DEST), &value, &Limits::default(), Edition::FIRST)
        .unwrap();
    assert!(
        source.contains("label") && !source.contains("n ="),
        "{source}"
    );
}

#[test]
fn a_symbol_expression_requires_its_spelling_to_resolve_to_the_symbol() {
    let value = Value::Symbol {
        ty: "Token".into(),
        text: "blue".into(),
    };
    for (words, constructor, prelude) in [
        (true, "token", r#"let blue: Token = token("green")"#),
        (false, "path", ""),
        (false, "two names", ""),
        (false, "token", r#"fn token(text: Str) -> Str = text"#),
    ] {
        let schema = format!("struct Root {{ item: Token }}\n{prelude}");
        let (mut host, spec) = document(&schema, "app/in.stav", "");
        host.symbols.push(stav::SymbolType {
            words,
            strings: false,
            constructor: constructor.into(),
            ..token_symbol()
        });
        let checked = stav::check(&host, &spec).unwrap();
        let errors = checked
            .render_stav_at(
                Path::new(DEST),
                &stav::AttrPath::new(["item"]),
                &value,
                Edition::FIRST,
            )
            .unwrap_err();
        assert_refused(&errors, "item");
    }
}

#[test]
fn attribute_expressions_enforce_struct_checks_inside_collections() {
    let schema = r#"struct Item { n: Int, check self.n > 0 : "must be positive" }
struct Root { item: Item, items: List<Item> }"#;
    let (host, spec) = document(schema, "app/in.stav", "");
    let checked = stav::check(&host, &spec).unwrap();
    for n in [0, 1] {
        let item = Value::Struct {
            name: "Item".into(),
            fields: vec![("n".into(), Value::Int(n))],
        };
        for (field, value) in [("item", item.clone()), ("items", Value::List(vec![item]))] {
            let path = stav::AttrPath::new([field]);
            let rendered = checked.render_stav_at(Path::new(DEST), &path, &value, Edition::FIRST);
            if n == 0 {
                let errors = rendered.unwrap_err();
                assert_refused(&errors, &format!("`{field}`"));
                assert!(errors.to_string().contains("must be positive"), "{errors}");
            } else {
                assert!(rendered.is_ok(), "{rendered:?}");
            }
        }
    }
}

#[test]
fn attribute_expressions_enforce_declared_refinements() {
    let schema = "type Small = Int where 1..=10
struct Item { n: Small as \"count\" }
fn even(item: Item) -> Bool = item.n % 2 == 0
fn matches_text(value: Data) -> Bool = value == \"./x\"
struct Root { v: Small, items: Set<Small>, maybe: Option<Small>, item: Item where even, data: Data where matches_text }";
    let (host, spec) = document(schema, "app/in.stav", "");
    let checked = stav::check(&host, &spec).unwrap();
    let item = |n| Value::Struct {
        name: "Item".into(),
        fields: vec![("count".into(), Value::Int(n))],
    };
    for (field, value) in [
        ("item", item(3)),
        (
            "data",
            Value::Path {
                root: "app".into(),
                rel: "x".into(),
            },
        ),
        ("v", Value::Int(11)),
        ("items", Value::Set(vec![Value::Int(0)])),
        ("maybe", Value::Int(11)),
    ] {
        let errors = checked
            .render_stav_at(
                Path::new(DEST),
                &stav::AttrPath::new([field]),
                &value,
                Edition::FIRST,
            )
            .unwrap_err();
        assert_refused(&errors, &format!("`{field}`"));
    }
    assert_eq!(
        checked
            .render_stav_at(
                Path::new(DEST),
                &stav::AttrPath::new(["item"]),
                &item(2),
                Edition::FIRST
            )
            .unwrap(),
        "{n = 2}"
    );
    for n in [1, 10] {
        assert_eq!(
            checked
                .render_stav_at(
                    Path::new(DEST),
                    &stav::AttrPath::new(["v"]),
                    &Value::Int(n),
                    Edition::FIRST
                )
                .unwrap(),
            n.to_string()
        );
    }
}

#[test]
fn document_writers_accept_a_binding_with_the_requested_symbol_value() {
    let schema = r#"let blue: Token = token("blue")
struct Root { v: Token }"#;
    let (mut host, spec) = document(schema, "app/in.stav", "v = blue");
    host.symbols.push(token_symbol());
    let checked = stav::check(&host, &spec).unwrap();
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).unwrap();
    for document in [
        checked.render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST),
        checked.render_stav_source(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST),
    ] {
        assert_eq!(document.unwrap(), "v = blue\n");
    }
}

#[test]
fn all_writers_accept_a_symbol_word_that_only_resolves_through_a_binding() {
    let schema = r#"let blue: Token = token("BLUE")
struct Root { v: Token }"#;
    let (mut host, spec) = document(schema, "app/in.stav", "v = blue");
    host.symbols.push(stav::SymbolType {
        complete: true,
        values: vec!["BLUE".into()],
        parse: |s| match s {
            "BLUE" => Ok("blue".into()),
            _ => Err("unknown token".into()),
        },
        ..token_symbol()
    });
    let checked = stav::check(&host, &spec).unwrap();
    assert!(checked.warnings().is_empty());
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).unwrap();
    let path = stav::AttrPath::new(["v"]);
    let value = evaluated.value_at(&path).unwrap();
    assert_eq!(
        value,
        &Value::Symbol {
            ty: "Token".into(),
            text: "blue".into()
        }
    );
    assert_eq!(
        checked
            .render_stav_at(Path::new(DEST), &path, value, Edition::FIRST)
            .unwrap(),
        "blue"
    );
    for result in [
        checked.render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST),
        checked.render_stav_source(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST),
    ] {
        assert_eq!(result.unwrap(), "v = blue\n");
    }
}

#[test]
fn all_writers_accept_a_rebound_constructor_that_returns_the_requested_symbol() {
    let schema = "fn token(text: Str) -> Token = blue\nstruct Root { v: Token }";
    let (mut host, spec) = document(schema, "app/in.stav", r#"v = token("blue")"#);
    host.symbols.push(stav::SymbolType {
        words: false,
        strings: false,
        ..token_symbol()
    });
    let checked = stav::check(&host, &spec).unwrap();
    assert!(checked.warnings().is_empty());
    let limits = Limits::default();
    let evaluated = checked.eval(&limits).unwrap();
    let path = stav::AttrPath::new(["v"]);
    let value = evaluated.value_at(&path).unwrap();
    assert_eq!(
        value,
        &Value::Symbol {
            ty: "Token".into(),
            text: "blue".into()
        }
    );
    assert_eq!(
        checked
            .render_stav_at(Path::new(DEST), &path, value, Edition::FIRST)
            .unwrap(),
        r#"token("blue")"#
    );
    for result in [
        checked.render_stav(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST),
        checked.render_stav_source(Path::new(DEST), evaluated.value(), &limits, Edition::FIRST),
    ] {
        assert_eq!(result.unwrap(), "v = token(\"blue\")\n");
    }
}

#[test]
fn attribute_nesting_includes_the_exact_override() {
    let (host, spec) = document("struct Root { v: Data }", "app/in.stav", "");
    let checked = stav::check(&host, &spec).unwrap();
    let path = stav::AttrPath::new(["v"]);
    let mut value = (0..252).fold(Value::Int(1), |item, _| Value::List(vec![item]));
    let text = checked
        .render_stav_at(Path::new(DEST), &path, &value, Edition::FIRST)
        .unwrap();
    assert_eq!(text, format!("{}1{}", "[".repeat(252), "]".repeat(252)));
    for _ in 253..=255 {
        value = Value::List(vec![value]);
        let errors = checked
            .render_stav_at(Path::new(DEST), &path, &value, Edition::FIRST)
            .unwrap_err();
        assert_refused(&errors, "`v`");
    }
}

#[test]
fn all_writers_refuse_symbols_outside_the_registered_type() {
    let value = Value::Symbol {
        ty: "Token".into(),
        text: "red".into(),
    };
    let doc = root("v", value.clone());
    for complete in [true, false] {
        let (mut host, spec) = document("struct Root { v: Token }", "app/in.stav", "");
        host.symbols.push(stav::SymbolType {
            complete,
            values: vec!["blue".into()],
            parse: if complete {
                |s| Ok(s.to_owned())
            } else {
                |s| {
                    (s == "blue")
                        .then(|| s.to_owned())
                        .ok_or_else(|| "unknown token".into())
                }
            },
            ..token_symbol()
        });
        let checked = stav::check(&host, &spec).unwrap();
        let limits = Limits::default();
        for (result, field) in [
            (
                checked.render_stav_at(
                    Path::new(DEST),
                    &stav::AttrPath::new(["v"]),
                    &value,
                    Edition::FIRST,
                ),
                "`v`",
            ),
            (
                checked.render_stav(Path::new(DEST), &doc, &limits, Edition::FIRST),
                "`Root.v`",
            ),
            (
                checked.render_stav_source(Path::new(DEST), &doc, &limits, Edition::FIRST),
                "`Root.v`",
            ),
        ] {
            assert_refused(&result.unwrap_err(), field);
        }
    }
}

#[test]
fn a_line_feed_in_a_symbol_word_preserves_the_overflowing_field() {
    let (mut host, spec) = document("struct Root { tag: Token, text: Str }", "app/in.stav", "");
    host.symbols.push(token_symbol());
    let checked = stav::check(&host, &spec).unwrap();
    let value = Value::Struct {
        name: "Root".into(),
        fields: vec![
            (
                "tag".into(),
                Value::Symbol {
                    ty: "Token".into(),
                    text: "tag{\"a\\\nb\"}".into(),
                },
            ),
            (
                "text".into(),
                Value::Str("x".repeat(stav::MAX_SOURCE_LEN - 1)),
            ),
        ],
    };
    let limits = Limits::default();
    for result in [
        checked.render_stav(Path::new(DEST), &value, &limits, Edition::FIRST),
        checked.render_stav_source(Path::new(DEST), &value, &limits, Edition::FIRST),
    ] {
        assert_refused(&result.unwrap_err(), "at field `Root.text`");
    }
}

#[test]
fn oversized_tagged_block_strings_report_the_field_and_byte_limit() {
    let schema =
        "type Choice = local(text: Str) | other\nstruct Root { choice: Choice block mode }";
    let (host, spec) = document(schema, "app/in.stav", "");
    let checked = stav::check(&host, &spec).unwrap();
    for len in [stav::MAX_SOURCE_LEN - 1, stav::MAX_SOURCE_LEN] {
        let value = root(
            "choice",
            Value::Variant {
                ty: "Choice".into(),
                name: "local".into(),
                fields: Some(vec![("text".into(), Value::Str("x".repeat(len)))]),
            },
        );
        let errors = checked
            .render_stav_source(Path::new(DEST), &value, &Limits::default(), Edition::FIRST)
            .unwrap_err();
        assert_refused(
            &errors,
            &format!("{} bytes at field `Root.choice`", stav::MAX_SOURCE_LEN),
        );
        let error = errors.iter().next().unwrap();
        assert_eq!(&schema[error.diagnostic.span.range()], "choice");
    }
}

#[test]
fn a_block_ends_alignment_when_locating_an_oversized_field() {
    let (host, spec) = document(
        "struct Item {}
struct Root { a: Str, b: Str, abcdefghijklmnopqrst: Item }",
        "app/in.stav",
        "",
    );
    let checked = stav::check(&host, &spec).unwrap();
    let value = Value::Struct {
        name: "Root".into(),
        fields: vec![
            (
                "a".into(),
                Value::Str("x".repeat(stav::MAX_SOURCE_LEN - 15)),
            ),
            ("b".into(), Value::Str("x".repeat(55))),
            (
                "abcdefghijklmnopqrst".into(),
                Value::Struct {
                    name: "Item".into(),
                    fields: vec![],
                },
            ),
        ],
    };
    let errors = checked
        .render_stav_source(Path::new(DEST), &value, &Limits::default(), Edition::FIRST)
        .unwrap_err();
    assert_refused(&errors, "`Root.b`");
}
