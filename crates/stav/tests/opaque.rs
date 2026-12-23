//! Checks roots with opaque fields, evaluates selected attributes of them,
//! and compares the selected attributes with a second evaluation of the
//! same sources in which the opaque fields have real types.

use std::path::PathBuf;

use serde_json::{Value as Json, json};
use stav::{
    AttrPath, Checked, Diagnostics, Evaluated, FieldName, FileDiagnostic, Host, HostModule,
    HostValues, ImportRoot, Limits, MemoryLoader, RootSpec, Source, SymbolType, Value, check,
};

/// The schema of the root, in the prelude of both phases.
const SCHEMA: &str = r#"
struct Repo { url: Str }
struct View { package: Pkgs = Pkgs {} }
struct System {
  mirror: Str = "https://example.org"
  zero: Int = 0
  repos: Map<Str, Repo> = {} block repo
  package: Pkgs = Pkgs {}
  views: Map<Str, View> = {} block view
}
struct Root { system: System = System {} }
"#;

/// The declarations that only the second phase has.
const PACKAGES: &str = r#"
type Vulkan = all | amd | intel
struct Mesa { x11: Bool = true, vulkan: Vulkan = all, llvm: Bool = true }
struct Pkgs { mesa: Mesa = Mesa {} }
"#;

const CORE: &str = r#"repo core { url = "https://example.org/core" }"#;

/// Returns an entry file that sets packages in every form, with `core` as
/// the last statement of the `system` body and `extra` before it.
fn entry(extra: &str, core: &str) -> String {
    format!(
        "fn no_x11() -> Part<System> = part {{ package {{ mesa {{ x11 = false }} }} }}\n\n\
         system {{\n  package.mesa.x11 = false\n  package {{ mesa {{ vulkan = amd }} }}\n  \
         package.mesa.vulkan = default(amd)\n  view dev {{ package.mesa.llvm = false }}\n  \
         include no_x11()\n{extra}\n  {core}\n}}\n"
    )
}

/// A root to check: the files of the import root `app`, its entry files, the
/// first one `main.stav`, and the prelude.
struct Root<'a> {
    files: Vec<(&'a str, String)>,
    prelude: Vec<(&'a str, String)>,
    host_modules: Vec<HostModule>,
    symbols: Vec<SymbolType>,
    root: &'a str,
    entries: Vec<PathBuf>,
}

impl<'a> Root<'a> {
    fn new(main: impl Into<String>) -> Self {
        Self {
            files: vec![("main.stav", main.into())],
            prelude: vec![("schema.stav", SCHEMA.to_owned())],
            host_modules: Vec::new(),
            symbols: Vec::new(),
            root: "Root",
            entries: vec![PathBuf::from("app/main.stav")],
        }
    }

    fn file(mut self, name: &'a str, text: impl Into<String>) -> Self {
        self.files.push((name, text.into()));
        self
    }

    /// Adds `name`, a file of the root, as an entry file after the others.
    fn entry(mut self, name: &str) -> Self {
        self.entries.push(PathBuf::from(format!("app/{name}")));
        self
    }

    /// Adds a symbol type named `name`, written as strings.
    fn symbol(mut self, name: &str) -> Self {
        self.symbols.push(SymbolType {
            name: name.to_owned(),
            words: false,
            strings: true,
            constructor: name.to_owned(),
            parse: |text| Ok(text.to_owned()),
            values: Vec::new(),
            complete: false,
            values_from: None,
        });
        self
    }

    fn schema(mut self, text: impl Into<String>) -> Self {
        self.prelude = vec![("schema.stav", text.into())];
        self
    }

    fn check(
        &self,
        opaque: &[(&str, &str)],
        prelude: &[(&'a str, &str)],
    ) -> Result<Checked, Diagnostics> {
        let mut loader = MemoryLoader::new();
        for (name, text) in &self.files {
            loader = loader.with_file(format!("app/{name}"), text.as_str());
        }
        let mut host = Host::new(loader);
        host.prelude = self
            .prelude
            .iter()
            .map(|(name, text)| Source::new(*name, text.as_str()))
            .chain(prelude.iter().map(|(name, text)| Source::new(*name, *text)))
            .collect();
        host.host_modules = self.host_modules.clone();
        host.symbols = self.symbols.clone();
        let mut root = RootSpec::new(
            self.root,
            self.entries.clone(),
            vec![ImportRoot::new("app")],
        );
        root.opaque = opaque
            .iter()
            .map(|(name, field)| FieldName::new(*name, *field))
            .collect();
        check(&host, &root)
    }

    /// Checks the first phase, with `System.package` and `View.package`
    /// opaque.
    fn first(&self) -> Checked {
        self.check(&[("System", "package"), ("View", "package")], &[])
            .unwrap_or_else(|d| panic!("the first phase must check:\n{d}"))
    }

    /// Checks the second phase, which declares the package types.
    fn second(&self) -> Checked {
        self.check(&[], &[("packages.stav", PACKAGES)])
            .unwrap_or_else(|d| panic!("the second phase must check:\n{d}"))
    }
}

fn path(text: &str) -> AttrPath {
    text.parse().expect("a valid attribute path")
}

fn select(checked: &Checked, paths: &[&str]) -> Result<Evaluated, Diagnostics> {
    let paths: Vec<AttrPath> = paths.iter().map(|p| path(p)).collect();
    checked.eval_selected(&Limits::default(), &HostValues::new(), &paths)
}

fn json(evaluated: &Evaluated, at: &str) -> Json {
    let value = evaluated
        .value_at(&path(at))
        .unwrap_or_else(|d| panic!("`{at}` must be in the value:\n{d}"));
    let json = value
        .to_canonical_json()
        .expect("the selected test value is JSON-compatible");
    serde_json::from_str(&json).expect("canonical JSON is valid")
}

/// Returns the one error of a failed evaluation.
fn error(result: Result<Evaluated, Diagnostics>) -> (Diagnostics, FileDiagnostic) {
    let diagnostics = result.expect_err("the evaluation must fail");
    let items: Vec<&FileDiagnostic> = diagnostics.iter().collect();
    assert_eq!(items.len(), 1, "one error is reported:\n{diagnostics}");
    let first = items[0].clone();
    (diagnostics, first)
}

/// Returns the source text that a span of a diagnostic covers.
fn text(checked: &Checked, file: Option<stav::FileId>, span: stav::Span) -> &str {
    let file = file.expect("the span names a file");
    &checked.source(file).expect("the file exists")[span.range()]
}

/// Asserts that an evaluation stops with `E0619` at `read`, naming the
/// selected attribute and the opaque field.
fn assert_opaque(
    name: &str,
    checked: &Checked,
    result: Result<Evaluated, Diagnostics>,
    (selected, field): (&str, &str),
    read: &str,
) {
    let (diagnostics, first) = error(result);
    let d = &first.diagnostic;
    let rendered = diagnostics.to_string();
    insta::assert_snapshot!(name, rendered);
    assert_eq!(d.code, "E0619", "{diagnostics}");
    assert!(rendered.contains(&format!("`{selected}`")), "{diagnostics}");
    assert!(d.message.contains(&format!("`{field}`")), "{diagnostics}");
    assert_eq!(text(checked, first.file, d.span), read, "{diagnostics}");
}

#[test]
fn unchecked_contributions_check_and_leave_the_selection_alone() {
    let root = Root::new(entry("", CORE));
    let checked = root.first();
    let found = select(&checked, &["system.repos"]).expect("the repositories evaluate");
    assert_eq!(
        json(&found, "system.repos"),
        json!({"core": {"url": "https://example.org/core"}})
    );
}

#[test]
fn a_missing_part_file_under_an_opaque_field_is_still_loaded() {
    let root = Root::new(entry("  package { include \"./missing.stav\" }", CORE));
    let errors = root
        .check(&[("System", "package"), ("View", "package")], &[])
        .expect_err("the missing part file is reported");
    let codes: Vec<&str> = errors.iter().map(|d| d.diagnostic.code).collect();
    assert_eq!(codes, ["E0701"], "{errors}");
}

#[test]
fn an_opaque_field_that_names_nothing_fails_the_check() {
    let root = Root::new(entry("", CORE));
    for (name, field) in [("System", "pakage"), ("Sytem", "package")] {
        let errors = root
            .check(
                &[("System", "package"), ("View", "package"), (name, field)],
                &[],
            )
            .expect_err("the opaque field names nothing");
        let codes: Vec<&str> = errors.iter().map(|d| d.diagnostic.code).collect();
        assert_eq!(codes, ["E0302"], "{errors}");
        assert!(errors.to_string().contains(name), "{errors}");
    }
}

#[test]
fn an_opaque_struct_is_found_through_an_alias() {
    let schema = "struct P { x: Bool = true }\n\
                  struct Real { pkg: P = P {}, n: Int = 0 }\n\
                  fn built(r: Real) -> Bool = r.n > 0\n\
                  type Plain = Real\n\
                  type Chain = Plain\n\
                  type Refined = Real where built\n\
                  struct Root { r: Real = Real {} }\n";
    let main = "r { pkg { x = nothing } }\n";
    let mut roots = vec![
        (Root::new(main).schema(schema), "Plain"),
        (Root::new(main).schema(schema), "Chain"),
        (Root::new(main).schema(schema), "Refined"),
        (
            Root::new(format!("type Local = Real\n{main}")).schema(schema),
            "Local",
        ),
    ];
    for (root, name) in &mut roots {
        let checked = root
            .check(&[(name, "pkg")], &[])
            .unwrap_or_else(|d| panic!("`{name}` names the struct:\n{d}"));
        let found = select(&checked, &["r.n"])
            .unwrap_or_else(|d| panic!("the block under `pkg` is unchecked:\n{d}"));
        assert_eq!(json(&found, "r.n"), json!(0));
    }
    let errors = Root::new("r { n = 1 }\n")
        .schema(format!("{schema}type NotAStruct = Int\n"))
        .check(&[("NotAStruct", "pkg")], &[])
        .expect_err("an alias of `Int` names no struct");
    let codes: Vec<&str> = errors.iter().map(|d| d.diagnostic.code).collect();
    assert_eq!(codes, ["E0302"], "{errors}");
}

#[test]
fn a_type_that_is_no_struct_does_not_hide_the_struct_of_a_later_file() {
    let body = "struct Real { pkg: P = P {}, n: Int = 0 }\n\
                struct Root { r: Real = Real {} }\n\
                r { n = 1 }\n";
    let root = Root::new("type Real = Int\ntype Root = Int\n")
        .file("body.stav", body)
        .entry("body.stav")
        .schema("struct P { x: Bool = true }\n");
    let whole = root
        .check(&[], &[])
        .unwrap_or_else(|d| panic!("the root struct is the one of the second file:\n{d}"));
    let value = whole.eval(&Limits::default()).expect("the root evaluates");
    assert_eq!(json(&value, "r.n"), json!(1));
    let checked = root
        .check(&[("Real", "pkg")], &[])
        .unwrap_or_else(|d| panic!("the alias of `Int` hides nothing:\n{d}"));
    let found = select(&checked, &["r.n"]).expect("`r.n` evaluates");
    assert_eq!(json(&found, "r.n"), json!(1));
}

#[test]
fn a_shadowed_name_reports_no_missing_root_struct() {
    let errors = Root::new("n = 1\n")
        .file("body.stav", "struct Root { n: Int = 0 }\n")
        .entry("body.stav")
        .schema("type Root = Int\n")
        .check(&[], &[])
        .expect_err("an entry file does not shadow the prelude");
    let codes: Vec<&str> = errors.iter().map(|d| d.diagnostic.code).collect();
    assert_eq!(codes, ["E0304"], "{errors}");
}

#[test]
fn reads_that_the_selection_does_not_need_pass() {
    let module = "let base = System {}\n";
    for (extra, files) in [
        (r##"  mirror = force("#{self.package.mesa.x11}")"##, None),
        (
            "  let x11 = self.package.mesa.x11\n  mirror = force(\"#{x11}\")",
            None,
        ),
        ("", Some(module)),
    ] {
        let main = match files {
            Some(_) => format!("import \"./base.stav\" as base\n{}", entry(extra, CORE)),
            None => entry(extra, CORE),
        };
        let mut root = Root::new(main);
        if let Some(module) = files {
            root = root.file("base.stav", module);
        }
        let checked = root.first();
        let found = select(&checked, &["system.repos"])
            .unwrap_or_else(|d| panic!("the repositories evaluate:\n{d}"));
        assert_eq!(
            json(&found, "system.repos.core.url"),
            json!("https://example.org/core")
        );
    }
}

#[test]
fn a_read_that_the_selection_needs_stops_at_the_read() {
    let root = Root::new(entry(
        "",
        r##"repo core { url = "#{self.package.mesa.x11}" }"##,
    ));
    let checked = root.first();
    let result = select(&checked, &["system.repos"]);
    let (diagnostics, first) = error(result);
    insta::assert_snapshot!("opaque_read_needed", diagnostics.to_string());
    assert_eq!(
        text(&checked, first.file, first.diagnostic.span),
        "self.package"
    );
    assert!(
        first
            .diagnostic
            .notes
            .iter()
            .any(|n| n.contains("`system.repos.core.url`")),
        "{diagnostics}"
    );
}

#[test]
fn a_read_through_a_let_points_at_the_use_and_the_let() {
    let root = Root::new(entry(
        "  let p = self.package",
        r##"repo core { url = "#{p.mesa.x11}" }"##,
    ));
    let checked = root.first();
    let (diagnostics, first) = error(select(&checked, &["system.repos"]));
    insta::assert_snapshot!("opaque_read_through_let", diagnostics.to_string());
    assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}");
    assert_eq!(text(&checked, first.file, first.diagnostic.span), "p");
    assert!(
        first
            .diagnostic
            .labels
            .iter()
            .any(|l| text(&checked, l.file.or(first.file), l.span) == "self.package"),
        "{diagnostics}"
    );
}

#[test]
fn a_default_that_reads_an_opaque_field_stops_the_attribute_that_reads_it() {
    let schema = SCHEMA.replace(
        r#"mirror: Str = "https://example.org""#,
        r##"mirror: Str = "#{self.package.mesa.x11}""##,
    );
    let root = Root::new(entry("", "repo core { url = self.mirror }")).schema(schema);
    let checked = root.first();
    assert_opaque(
        "opaque_default_read_through_self",
        &checked,
        select(&checked, &["system.repos"]),
        ("system.repos", "System.package"),
        "self.mirror",
    );
}

#[test]
fn a_whole_value_of_a_struct_with_an_opaque_field_is_a_need() {
    let main = format!(
        "fn pick(v: Map<Str, View>) -> Str = \"#{{len(v)}}\"\n{}",
        entry("", "repo core { url = pick(self.views) }")
    );
    let checked = Root::new(main).first();
    assert_opaque(
        "opaque_whole_view",
        &checked,
        select(&checked, &["system.repos"]),
        ("system.repos", "View.package"),
        "pick(self.views)",
    );
}

#[test]
fn an_attribute_and_the_one_that_holds_it_can_be_needed_by_different_reads() {
    let schema = "struct Inner {\n  hidden: Int = 0\n  middle: Int = self.hidden\n  \
                  open: Int = self.middle\n}\n\
                  fn sum(p: Inner) -> Int = p.open\n\
                  struct Root { inner: Inner = {}, total: Int = sum(self.inner) }\n";
    let checked = Root::new("")
        .schema(schema)
        .check(&[("Inner", "hidden")], &[])
        .unwrap_or_else(|d| panic!("the program must check:\n{d}"));
    let (diagnostics, first) = error(select(&checked, &["total", "inner.open"]));
    let d = &first.diagnostic;
    assert_eq!(d.code, "E0619", "{diagnostics}");
    assert_eq!(
        text(&checked, first.file, d.span),
        "self.middle",
        "{diagnostics}"
    );
    assert!(d.message.starts_with("`inner.open` needs"), "{diagnostics}");
}

#[test]
fn an_eager_call_of_an_unchecked_function_stops_every_evaluation() {
    let main = format!(
        "fn pick() -> Str = \"#{{(System {{}}).package.mesa.x11}}\"\n{}",
        entry("", "repo core { url = pick() }")
    );
    let checked = Root::new(main).first();
    assert_opaque(
        "opaque_eager_call",
        &checked,
        select(&checked, &["system.repos"]),
        ("system.repos", "System.package"),
        "System {}",
    );
}

#[test]
fn the_note_of_every_evaluation_keeps_the_order_of_the_host() {
    let main = format!(
        "fn pick() -> Str = \"#{{(System {{}}).package.mesa.x11}}\"\n{}",
        entry("", "repo core { url = pick() }")
    );
    let checked = Root::new(main).first();
    for list in [
        &["system.repos", "system"][..],
        &["system", "system.repos"][..],
    ] {
        let (diagnostics, _) = error(select(&checked, list));
        let listed: Vec<String> = list.iter().map(|p| format!("`{p}`")).collect();
        let note = format!("also one that selects only {}", listed.join(", "));
        assert!(
            diagnostics.to_string().contains(&note),
            "{list:?}\n{diagnostics}"
        );
    }
}

#[test]
fn self_cycles_outside_the_selection_are_not_reported() {
    let schema = SCHEMA.replace(
        "zero: Int = 0",
        "zero: Int = 0\n  left: Str = \"#{self.right}\"\n  right: Str = \"#{self.left}\"",
    );
    let root = Root::new(entry("", CORE)).schema(schema);
    let found = select(&root.first(), &["system.repos"]).expect("the cycle is not needed");
    assert_eq!(
        json(&found, "system.repos.core.url"),
        json!("https://example.org/core")
    );
    let errors = root
        .second()
        .eval(&Limits::default())
        .expect_err("the cycle is reported");
    let codes: Vec<&str> = errors.iter().map(|d| d.diagnostic.code).collect();
    assert!(codes.contains(&"E0607"), "{errors}");
}

#[test]
fn parsing_a_document_into_a_type_with_an_opaque_field_is_a_read() {
    let main = format!(
        "fn mk() -> Str = let r: Result<System, Str> = parseJson(\"{{}}\") in \"https://example.org/core\"\n{}",
        entry("", "repo core { url = mk() }")
    );
    let checked = Root::new(main).first();
    let result = select(&checked, &["system.repos"]);
    let (diagnostics, first) = error(result);
    insta::assert_snapshot!("opaque_parse", diagnostics.to_string());
    assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("`System.package`"),
        "{diagnostics}"
    );
    assert_eq!(
        text(&checked, first.file, first.diagnostic.span),
        "parseJson(\"{}\")",
        "{diagnostics}"
    );
}

#[test]
fn building_a_value_that_holds_an_opaque_field_is_a_read() {
    let mk = "fn mk() -> System = System { repos = { core = { url = \"https://example.org/core\" } } }\n";
    for (i, main) in [
        format!("{mk}system = mk()\n{}", entry("", CORE)),
        format!("{mk}{}system = mk()\n", entry("", CORE)),
    ]
    .into_iter()
    .enumerate()
    {
        let checked = Root::new(main).first();
        let (diagnostics, first) = error(select(&checked, &["system.repos"]));
        insta::assert_snapshot!(format!("opaque_construction_{i}"), diagnostics.to_string());
        assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}");
        assert!(
            text(&checked, first.file, first.diagnostic.span).starts_with("System {"),
            "{diagnostics}"
        );
        assert!(
            first
                .diagnostic
                .labels
                .iter()
                .any(|l| text(&checked, l.file.or(first.file), l.span) == "mk()"),
            "{diagnostics}"
        );
    }
}

#[test]
fn a_split_literal_contributes_its_entries_one_by_one() {
    let root = Root::new(
        "system = { package = { mesa = { x11 = false } }, repos = { core = { url = \"https://example.org/core\" } } }\n",
    );
    let found = select(&root.first(), &["system.repos"]).expect("the repositories evaluate");
    assert_eq!(
        json(&found, "system.repos"),
        json!({"core": {"url": "https://example.org/core"}})
    );
    let root = Root::new(
        "system = default({ mirror = \"#{self.system.package.mesa.x11}\", repos = { core = { url = \"https://example.org/core\" } } })\n",
    );
    let found = select(&root.first(), &["system.repos"]).expect("only `mirror` is unchecked");
    assert_eq!(
        json(&found, "system.repos"),
        json!({"core": {"url": "https://example.org/core"}})
    );
}

#[test]
fn a_struct_that_holds_an_opaque_field_cannot_be_built() {
    let schema = format!(
        "{SCHEMA}struct Box {{ s: System = System {{}} }}\nstruct Boxed {{ b: Box = Box {{}}, n: Int = 0 }}\n"
    );
    let mut root =
        Root::new("fn count() -> Int = len((Box {}).s.repos)\nn = count()\n").schema(schema);
    root.root = "Boxed";
    let checked = root.first();
    let (diagnostics, first) = error(select(&checked, &["b.s.repos"]));
    assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}");
    assert_eq!(text(&checked, first.file, first.diagnostic.span), "Box {}");

    let mut root = Root::new("").schema(format!(
        "{SCHEMA}struct Box {{ s: System = System {{}} }}\nstruct Boxed {{ b: Box = Box {{}} }}\n"
    ));
    root.root = "Boxed";
    let checked = root.first();
    let found = select(&checked, &["b.s.repos"]).expect("the split default checks");
    assert_eq!(json(&found, "b.s.repos"), json!({}));
}

#[test]
fn a_selection_holds_only_the_selected_attributes() {
    let checked = Root::new(entry("", CORE)).first();
    let found = select(&checked, &["system.repos"]).expect("the repositories evaluate");
    let value: Json =
        serde_json::from_str(&found.to_canonical_json().unwrap()).expect("valid JSON");
    assert_eq!(
        value,
        json!({"system": {"repos": {"core": {"url": "https://example.org/core"}}}})
    );
    let missing = found
        .value_at(&path("system.mirror"))
        .expect_err("not selected");
    assert_eq!(
        missing.iter().next().map(|d| d.diagnostic.code),
        Some("E0805")
    );
    assert!(found.spans(&path("system.mirror")).is_empty());
    assert_eq!(found.priority(&path("system.mirror")), None);
    assert!(!found.spans(&path("system.repos.core.url")).is_empty());
    let mut rendered = String::new();
    for bad in ["system.repos.core", "system.nothing", "system.package.mesa"] {
        let (diagnostics, first) = error(select(&checked, &[bad]));
        assert_eq!(first.diagnostic.code, "E0805", "{diagnostics}");
        rendered.push_str(&diagnostics.to_string());
    }
    insta::assert_snapshot!("opaque_selections_name_fields", rendered);
}

#[test]
fn an_option_on_the_way_that_is_none_is_none_in_the_value() {
    let schema = "struct Sub { x: Int = 7, req: Str }\n\
                  struct Extra { repos: Map<Str, Str> = {}, n: Int = 0, sub: Option<Sub> = none, whole: Sub }\n\
                  struct Inner { deep: Option<Extra>, n: Int = 0 }\n\
                  struct System { zero: Int = 0, extra: Option<Extra>, inner: Inner = Inner {} }\n\
                  struct Root { system: System = System {} }\n";
    let mkx = "fn mkx(z: Int) -> Option<Extra> = if z == 0 { none } else { Extra { repos = { a = \"b\" }, whole = Sub { req = \"r\" } } }\n";
    for (body, at) in [
        ("  extra = none", "system.extra"),
        ("  extra = force(none)", "system.extra"),
        ("  extra = force(mkx(self.zero))", "system.extra"),
        ("  extra = default(mkx(self.zero))", "system.extra"),
        ("  extra = mkx(self.zero)", "system.extra"),
        (
            "  extra = if self.zero == 0 { none } else { mkx(self.zero) }",
            "system.extra",
        ),
        (
            "  inner { deep = force(mkx(self.zero)) }",
            "system.inner.deep",
        ),
        ("  inner { deep = mkx(self.zero) }", "system.inner.deep"),
    ] {
        let main = format!("{mkx}system {{\n{body}\n}}\n");
        let root = Root::new(main).schema(schema);
        let checked = root
            .check(&[], &[])
            .unwrap_or_else(|d| panic!("`{body}` checks:\n{d}"));
        let whole = checked
            .eval(&Limits::default())
            .unwrap_or_else(|d| panic!("`{body}` evaluates:\n{d}"));
        assert_eq!(json(&whole, at), json!(null), "`{body}`");
        let under = format!("{at}.repos");
        let stopped = format!("{at}.sub.x");
        let deep = at == "system.extra";
        let lists = [
            (vec![under.as_str(), "system.zero"], under.as_str()),
            (vec![stopped.as_str(), "system.zero"], stopped.as_str()),
            (
                vec![if deep {
                    "system.extra.whole.req"
                } else {
                    "system.inner.deep.whole.req"
                }],
                if deep {
                    "system.extra.whole.req"
                } else {
                    "system.inner.deep.whole.req"
                },
            ),
        ];
        for (list, absent) in lists {
            let found = select(&checked, &list)
                .unwrap_or_else(|d| panic!("`{body}` selects `{}`:\n{d}", list.join(", ")));
            let value: Json = serde_json::from_str(&found.to_canonical_json().unwrap())
                .expect("the value is valid JSON");
            let mut expected = match at {
                "system.extra" => json!({"system": {"extra": null}}),
                _ => json!({"system": {"inner": {"deep": null}}}),
            };
            if list.contains(&"system.zero") {
                expected["system"]["zero"] = json!(0);
            }
            assert_eq!(value, expected, "`{body}` selects `{}`", list.join(", "));
            let missing = found
                .value_at(&path(absent))
                .expect_err("nothing lies under an `Option` that is `none`");
            assert_eq!(
                missing.iter().next().map(|d| d.diagnostic.code),
                Some("E0805"),
                "`{body}` selects `{}`\n{missing}",
                list.join(", ")
            );
            assert!(found.spans(&path(absent)).is_empty(), "`{body}`");
            assert_eq!(found.priority(&path(absent)), None, "`{body}`");
        }
    }
}

#[test]
fn an_attribute_under_a_struct_that_a_deferred_value_supplies_is_selected() {
    let schema = "struct Sub { x: Int = 7, req: Str }\n\
                  struct Extra { n: Int = 0, sub: Option<Sub> = none, whole: Sub }\n\
                  struct System { zero: Int = 0, extra: Option<Extra> }\n\
                  struct Root { system: System = System {} }\n";
    let mkx = "fn mkx(z: Int) -> Option<Extra> = if z == 0 { none } else { Extra { whole = Sub { req = \"r\" } } }\n";
    let at = path("system.extra.whole.req");
    for (body, expected) in [
        (
            "  extra = force(mkx(1))",
            json!({"system": {"extra": {"whole": {"req": "r"}}}}),
        ),
        (
            "  extra = force(mkx(self.zero + 1))",
            json!({"system": {"extra": {"whole": {"req": "r"}}}}),
        ),
        (
            "  extra = default(mkx(self.zero + 1))",
            json!({"system": {"extra": {"whole": {"req": "r"}}}}),
        ),
        (
            "  extra = force(mkx(0))",
            json!({"system": {"extra": null}}),
        ),
        (
            "  extra = force(mkx(self.zero))",
            json!({"system": {"extra": null}}),
        ),
    ] {
        let main = format!("{mkx}system {{\n{body}\n}}\n");
        let checked = Root::new(main)
            .schema(schema)
            .check(&[], &[])
            .unwrap_or_else(|d| panic!("`{body}` checks:\n{d}"));
        let whole = checked
            .eval(&Limits::default())
            .unwrap_or_else(|d| panic!("`{body}` evaluates:\n{d}"));
        let found = select(&checked, &["system.extra.whole.req"])
            .unwrap_or_else(|d| panic!("`{body}` selects:\n{d}"));
        let value: Json = serde_json::from_str(&found.to_canonical_json().unwrap())
            .expect("the value is valid JSON");
        assert_eq!(value, expected, "`{body}`");
        if expected["system"]["extra"].is_null() {
            let missing = found.value_at(&at).expect_err("the `Option` is `none`");
            assert_eq!(
                missing.iter().next().map(|d| d.diagnostic.code),
                Some("E0805"),
                "`{body}`\n{missing}"
            );
            assert!(found.spans(&at).is_empty(), "`{body}`");
            assert_eq!(found.priority(&at), None, "`{body}`");
        } else {
            assert_eq!(
                json(&found, "system.extra.whole.req"),
                json!("r"),
                "`{body}`"
            );
            assert_eq!(found.spans(&at), whole.spans(&at), "`{body}`");
            assert_eq!(found.priority(&at), whole.priority(&at), "`{body}`");
        }
    }
}

#[test]
fn the_outermost_selected_attribute_is_the_one_that_needs_the_field() {
    let checked = Root::new(entry("", CORE)).first();
    let (root, system, repos) = (AttrPath::root(), path("system"), path("system.repos"));
    for (first, second, selected) in [
        (
            vec![repos.clone(), root.clone()],
            vec![root, repos.clone()],
            "the root",
        ),
        (
            vec![repos.clone(), system.clone()],
            vec![system, repos],
            "`system`",
        ),
    ] {
        let rendered = |paths: Vec<AttrPath>| {
            error(checked.eval_selected(&Limits::default(), &HostValues::new(), &paths))
                .0
                .to_string()
        };
        let (a, b) = (rendered(first), rendered(second));
        assert_eq!(a, b, "the order of the paths changes nothing");
        assert!(
            a.contains(&format!(
                "error[E0619]: {selected} needs the opaque field `System.package`"
            )),
            "{a}"
        );
    }
}

#[test]
fn a_sibling_of_the_attribute_that_needs_the_field_is_not_named() {
    let checked = Root::new(entry("", CORE)).first();
    for list in [
        &["system.repos", "system.views"][..],
        &["system.views", "system.repos"],
        &["system.repos", "system.views", "system.zero"],
    ] {
        let (diagnostics, first) = error(select(&checked, list));
        assert_eq!(
            first.diagnostic.message, "`system.views` needs the opaque field `View.package`",
            "{list:?}\n{diagnostics}"
        );
    }
}

#[test]
fn a_selected_attribute_inside_another_changes_no_diagnostic() {
    let schema = "struct Pkgs { mesa: Mesa = Mesa {} }\n\
                  struct Mesa { x11: Bool = true }\n\
                  struct System { package: Pkgs = Pkgs {}, inner: Inner = Inner {} }\n\
                  struct Extra { n: Int = 0 }\n\
                  struct Inner { extra: Option<Extra>, plain: Int = 0 }\n\
                  struct Root { system: System = System {} }\n";
    let presence = "system {\n  inner { extra = force(if self.package.mesa.x11 { none } else { Extra {} }) }\n}\n";
    let contribution_schema = "struct Pkgs { mesa: Mesa = Mesa {} }\n\
                                  struct Mesa { x11: Bool = true }\n\
                                  struct System { package: Pkgs = Pkgs {}, inner: Inner = Inner {} }\n\
                                  struct Sub { n: Int = 0 }\n\
                                  struct Inner { sub: Sub = Sub {}, plain: Int = 0 }\n\
                                  struct Root { system: System = System {} }\n";
    let contribution = "fn mk(b: Bool) -> Sub = Sub { n = if b { 1 } else { 2 } }\n\
                        system { inner { sub = force(mk(self.package.mesa.x11)) } }\n";
    for (schema, main, inner, note) in [
        (
            schema,
            presence,
            "system.inner.extra.n",
            "whether `system.inner.extra` is present is needed for the selected attribute `system.inner`",
        ),
        (
            contribution_schema,
            contribution,
            "system.inner.sub.n",
            "`system.inner.sub` is needed for the selected attribute `system.inner`",
        ),
    ] {
        let checked = Root::new(main)
            .schema(schema)
            .check(&[("System", "package")], &[])
            .unwrap_or_else(|d| panic!("the first phase must check:\n{d}"));
        let rendered = |list: &[&str]| error(select(&checked, list)).0.to_string();
        let alone = rendered(&["system.inner"]);
        assert!(
            alone.contains("error[E0619]: `system.inner` needs the opaque field `System.package`")
                && alone.contains(note),
            "{alone}"
        );
        for list in [vec!["system.inner", inner], vec![inner, "system.inner"]] {
            assert_eq!(rendered(&list), alone, "{list:?}");
        }
    }
}

#[test]
fn a_selected_attribute_that_has_no_value_is_absent() {
    let schema = "struct Extra { req: Int, opt: Option<Int>, m: Int = 0 }\n\
                  struct System { extra: Extra, list: List<Int> }\n\
                  struct Root { system: System = System {} }\n";
    let set = "system { extra { m = 1 } }\n";
    for (main, absent, codes, value) in [
        (
            "",
            "system.extra",
            ["E0801", "E0801"],
            json!({ "system": {} }),
        ),
        (
            "",
            "system.extra.req",
            ["E0801", "E0801"],
            json!({ "system": {} }),
        ),
        (
            "",
            "system.list",
            ["E0801", "E0801"],
            json!({ "system": {} }),
        ),
        (
            set,
            "system.extra.req",
            ["E0801", "E0801"],
            json!({ "system": { "extra": {} } }),
        ),
    ] {
        let checked = Root::new(main)
            .schema(schema)
            .check(&[], &[])
            .unwrap_or_else(|d| panic!("the program checks:\n{d}"));
        let whole = checked
            .eval(&Limits::default())
            .expect_err("a required field has no value");
        assert_eq!(
            whole.iter().map(|d| d.diagnostic.code).collect::<Vec<_>>(),
            codes,
            "{whole}"
        );
        let found = select(&checked, &[absent])
            .unwrap_or_else(|d| panic!("nothing is needed for `{absent}`:\n{d}"));
        let found_value: Json = serde_json::from_str(&found.to_canonical_json().unwrap())
            .expect("the value is valid JSON");
        assert_eq!(found_value, value, "`{absent}`");
        let missing = found
            .value_at(&path(absent))
            .expect_err("`{absent}` has no value");
        assert_eq!(
            missing.iter().next().map(|d| d.diagnostic.code),
            Some("E0805"),
            "`{absent}`\n{missing}"
        );
    }
    let set = Root::new(set)
        .schema(schema)
        .check(&[], &[])
        .unwrap_or_else(|d| panic!("the program checks:\n{d}"));
    let (diagnostics, first) = error(select(&set, &["system.extra"]));
    assert_eq!(
        first.diagnostic.code, "E0801",
        "a selected struct reports its required fields\n{diagnostics}"
    );
    let found = select(&set, &["system.extra.opt"]).expect("nothing is needed");
    assert_eq!(
        json(&found, "system.extra.opt"),
        json!(null),
        "an `Option` that nothing sets is `none`"
    );
}

#[test]
fn an_attribute_that_names_nothing_needs_nothing_around_it() {
    let schema = "struct Extra { req: Int, m: Str = \"\" }\n\
                  struct System { zero: Int = 0, extra: Extra }\n\
                  struct Root { system: System = System {} }\n";
    let main = "system { extra { m = force(\"#{1 / self.zero}\") } }\n";
    let checked = Root::new(main)
        .schema(schema)
        .check(&[], &[])
        .unwrap_or_else(|d| panic!("the program checks:\n{d}"));
    let found = select(&checked, &["system.extra.req"])
        .unwrap_or_else(|d| panic!("nothing around `system.extra.req` is needed:\n{d}"));
    let value: Json =
        serde_json::from_str(&found.to_canonical_json().unwrap()).expect("the value is valid JSON");
    assert_eq!(value, json!({"system": {"extra": {}}}), "{found:?}");
    let missing = found
        .value_at(&path("system.extra.req"))
        .expect_err("nothing lies at `system.extra.req`");
    assert_eq!(
        missing.iter().next().map(|d| d.diagnostic.code),
        Some("E0805"),
        "{missing}"
    );
    let (_, first) = error(select(&checked, &["system.extra.m"]));
    assert_eq!(
        first.diagnostic.code, "E0603",
        "the sibling is needed once selected"
    );
}

#[test]
fn a_deferred_value_above_an_absent_option_is_evaluated() {
    let schema = "struct Sub { x: Int = 7 }\n\
                  struct Extra { sub: Option<Sub> = none, m: Int = 0, req: Int = 0 }\n\
                  struct System { extra: Extra, n: Int = 0, zero: Int = 0 }\n\
                  struct Root { system: System = System {} }\n";
    let mk = "fn mk(a: Int) -> Extra = Extra { m = a }\n";
    for (body, code, selected) in [
        (
            "extra = force(mk(self.system.n)), n = self.system.extra.m",
            "E0607",
            Some("E0607"),
        ),
        (
            "extra = force(Extra { req = self.system.extra.req })",
            "E0607",
            None,
        ),
        ("extra = force(mk(1 / self.zero))", "E0603", Some("E0603")),
    ] {
        let main = format!("{mk}system {{ {body} }}\n");
        let checked = Root::new(main)
            .schema(schema)
            .check(&[], &[])
            .unwrap_or_else(|d| panic!("the program checks:\n{d}"));
        let whole = checked
            .eval(&Limits::default())
            .expect_err("the whole evaluation fails");
        assert_eq!(
            whole.iter().next().map(|d| d.diagnostic.code),
            Some(code),
            "{body}\n{whole}"
        );
        let list = ["system.extra.sub.x", "system.zero"];
        let found = select(&checked, &list);
        match selected {
            Some(code) => {
                let (diagnostics, first) = error(found);
                assert_eq!(first.diagnostic.code, code, "{body}\n{diagnostics}");
            }
            None => {
                let found =
                    found.unwrap_or_else(|d| panic!("the cycle is outside the selection:\n{d}"));
                assert_eq!(json(&found, "system.extra.sub"), json!(null), "{body}");
            }
        }
    }
}

#[test]
fn a_check_that_uses_an_unchecked_binding_is_never_evaluated() {
    let main = "import \"app/defaults\" as defaults\n\
                struct Checked { url: Str, check defaults.base != none : \"never read\" }\n\
                struct Root { system: System = System {}, extra: Checked = Checked {} }\n\
                extra = Checked { url = \"u\" }\n"
        .to_owned()
        + &entry("", CORE);
    let schema = SCHEMA
        .trim_end()
        .rsplit_once('\n')
        .map_or(SCHEMA, |(rest, _)| rest);
    let mut root = Root::new(main).schema(schema);
    root.host_modules.push(HostModule {
        path: "app/defaults".to_owned(),
        source: "let base: Option<View> = none\n".to_owned(),
    });
    let checked = root.first();
    let view = Value::Struct {
        name: "View".to_owned(),
        fields: vec![("package".to_owned(), Value::Int(3))],
    };
    let values = HostValues::new().with("app/defaults", "base", view);
    let found = checked
        .eval_selected(&Limits::default(), &values, &[path("extra")])
        .expect("the check is unchecked");
    assert_eq!(json(&found, "extra.url"), json!("u"));
}

#[test]
fn a_check_of_a_selected_struct_fails_in_both_phases() {
    let schema = SCHEMA.replacen(
        "struct Repo { url: Str }",
        "struct Repo { url: Str, check len(self.url) > 30 : \"a url is long\" }",
        1,
    );
    let root = Root::new(entry("", "repo core { url = \"ab\" }")).schema(schema);
    for checked in [root.first(), root.second()] {
        let (diagnostics, first) = error(select(&checked, &["system.repos"]));
        assert_eq!(first.diagnostic.code, "E0806", "{diagnostics}");
        assert!(
            diagnostics.to_string().contains("a url is long"),
            "{diagnostics}"
        );
        select(&checked, &["system.zero"]).expect("a check outside the selection does not run");
    }
}

#[test]
fn symbols_come_in_the_order_of_the_value_whatever_the_order_of_the_paths() {
    let checked = Root::new("a { p = editor }\nb = [shell]\n")
        .schema(
            "struct A { p: Pkg = editor }\n\
             struct Root { a: A = A {}, b: List<Pkg> = [] }\n",
        )
        .symbol("Pkg")
        .check(&[], &[])
        .unwrap_or_else(|d| panic!("the program checks:\n{d}"));
    for list in [["a.p", "b"], ["b", "a.p"]] {
        let found = select(&checked, &list).expect("the attributes evaluate");
        let found: Vec<String> = found
            .symbol_paths("Pkg")
            .map(|(text, path, _)| format!("{path}: {text}"))
            .collect();
        assert_eq!(found, ["a.p: editor", "b.0: shell"], "{list:?}");
    }
}

#[test]
fn an_attribute_that_nothing_selected_needs_is_never_evaluated() {
    let root = Root::new(entry(r##"  mirror = force("#{1 / self.zero}")"##, CORE));
    let checked = root.first();
    select(&checked, &["system.repos"]).expect("`mirror` is not needed");
    let (diagnostics, first) = error(select(&checked, &["system.mirror"]));
    assert_eq!(first.diagnostic.code, "E0603", "{diagnostics}");
}

#[test]
fn references_are_checked_only_when_the_root_is_selected() {
    let source = "struct Unit { after: List<Ref<Unit>> = [] }\n\
                  struct Root { units: Map<Str, Unit> = {} block unit }\n\
                  unit db {}\nunit api { after = [dbb] }\n";
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let checked = check(&host, &root).expect("the program checks");
    let found = select(&checked, &["units"]).expect("references are not checked");
    assert_eq!(json(&found, "units.api.after"), json!(["dbb"]));
    let whole = checked.eval_selected(&Limits::default(), &HostValues::new(), &[AttrPath::root()]);
    let (diagnostics, first) = error(whole);
    assert_eq!(first.diagnostic.code, "E0802", "{diagnostics}");
}

#[test]
fn a_whole_evaluation_stops_at_the_first_opaque_field() {
    let checked = Root::new(entry("", CORE)).first();
    let (diagnostics, first) = error(checked.eval(&Limits::default()));
    insta::assert_snapshot!("opaque_whole_evaluation", diagnostics.to_string());
    assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}");
    assert_eq!(
        text(&checked, first.file, first.diagnostic.span),
        "package.mesa.x11 = false"
    );
}

/// The entry files of the tests above that both phases accept.
fn agreeing() -> Vec<Root<'static>> {
    let mut roots = vec![
        Root::new(entry("", CORE)),
        Root::new(entry(
            r##"  mirror = force("#{self.package.mesa.x11}")"##,
            CORE,
        )),
        Root::new(entry(
            "  let x11 = self.package.mesa.x11\n  mirror = force(\"#{x11}\")",
            CORE,
        )),
        Root::new(
            "system = { package = { mesa = { x11 = false } }, repos = { core = { url = \"https://example.org/core\" } } }\n",
        ),
    ];
    roots.push(
        Root::new(format!(
            "import \"./base.stav\" as base\n{}",
            entry("", CORE)
        ))
        .file("base.stav", "let base = System {}\n"),
    );
    roots
}

#[test]
fn both_phases_agree_on_the_selected_attributes() {
    for root in agreeing() {
        let first = root.first();
        let second = root.second();
        let selected = select(&first, &["system.repos"])
            .unwrap_or_else(|d| panic!("the first phase evaluates:\n{d}"));
        let whole = second
            .eval(&Limits::default())
            .unwrap_or_else(|d| panic!("the second phase evaluates:\n{d}"));
        assert_eq!(
            json(&selected, "system.repos"),
            json(&whole, "system.repos")
        );
        let inputs = |c: &Checked| -> Vec<String> {
            c.inputs().map(|(p, _)| p.display().to_string()).collect()
        };
        let mut second_inputs = inputs(&second);
        second_inputs.retain(|p| p != "packages.stav");
        assert_eq!(inputs(&first), second_inputs);
    }
}

/// Returns the fewest steps with which the selection evaluates.
fn fewest_steps(checked: &Checked, paths: &[AttrPath]) -> u64 {
    let fits = |steps: u64| {
        let mut limits = Limits::default();
        limits.steps = steps;
        checked
            .eval_selected(&limits, &HostValues::new(), paths)
            .is_ok()
    };
    let (mut low, mut high) = (0, Limits::default().steps);
    while low < high {
        let middle = low + (high - low) / 2;
        if fits(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    assert!(fits(low) && !fits(low - 1));
    low
}

#[test]
fn a_repeated_selection_gives_the_same_value_and_steps() {
    let checked = Root::new(entry("", CORE)).first();
    let paths = [path("system.repos")];
    let a = select(&checked, &["system.repos"]).expect("the selection evaluates");
    let b = select(&checked, &["system.repos"]).expect("the selection evaluates");
    assert_eq!(
        a.to_canonical_json().unwrap(),
        b.to_canonical_json().unwrap()
    );
    assert_eq!(
        fewest_steps(&checked, &paths),
        fewest_steps(&checked, &paths)
    );
    let whole = Root::new(entry("", CORE)).second();
    assert!(fewest_steps(&checked, &paths) < fewest_steps(&whole, &[AttrPath::root()]));
}

#[test]
fn a_construction_needed_through_containment_points_at_itself() {
    let schema = "struct R { url: Str, mirror: Str = \"#{self.url}/m\" }\n\
                  struct S { name: Str = \"n\", items: Map<Str, R> = {}, package: P = P {} }\n\
                  struct Root { s: S }\n";
    let main = "fn mk(x: S) -> R = R { url = \"z\" }\n\
                s {\n  items.a = default(mk(S { package = { flag = self.name == \"\" } }))\n  \
                items.a.url = \"y\"\n}\n";
    let root = Root::new(main).schema(schema);
    let checked = root
        .check(&[("S", "package")], &[])
        .unwrap_or_else(|d| panic!("the first phase must check:\n{d}"));
    let (diagnostics, first) = error(select(&checked, &["s.items"]));
    insta::assert_snapshot!("opaque_construction_contained", diagnostics.to_string());
    assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}");
    assert!(
        text(&checked, first.file, first.diagnostic.span).starts_with("S { package"),
        "{diagnostics}"
    );
    let second = root
        .check(&[], &[("p.stav", "struct P { flag: Bool = false }\n")])
        .unwrap_or_else(|d| panic!("the second phase must check:\n{d}"));
    let whole = second
        .eval(&Limits::default())
        .expect("the second phase evaluates");
    assert_eq!(
        json(&whole, "s.items.a"),
        json!({"url": "y", "mirror": "z/m"})
    );
}

const OPTIONAL: &str = "struct T { repos: Map<Str, Str> = {}, package: P }\n\
                        struct Root { k: Int = 1, o: Option<T> }\n";

#[test]
fn a_presence_that_depends_on_an_unchecked_contribution_is_left_open() {
    let root = Root::new("o = none\no { package { x = force(false) } }\n").schema(OPTIONAL);
    let checked = root
        .check(&[("T", "package")], &[])
        .unwrap_or_else(|d| panic!("the first phase must check:\n{d}"));
    let found = select(&checked, &["k"]).expect("no conflict is reported for `o`");
    assert_eq!(json(&found, "k"), json!(1));
    let (diagnostics, first) = error(select(&checked, &["o.repos"]));
    insta::assert_snapshot!("opaque_presence", diagnostics.to_string());
    assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}");
    assert_eq!(text(&checked, first.file, first.diagnostic.span), "none");
    assert!(
        first
            .diagnostic
            .labels
            .iter()
            .any(|l| text(&checked, l.file.or(first.file), l.span).starts_with("package {")),
        "{diagnostics}"
    );
    let second = root
        .check(&[], &[("p.stav", "struct P { x: Bool = true }\n")])
        .unwrap_or_else(|d| panic!("the second phase must check:\n{d}"));
    let whole = second
        .eval(&Limits::default())
        .expect("the second phase evaluates");
    assert_eq!(json(&whole, "o.package"), json!({"x": false}));
}

#[test]
fn defaults_below_an_open_presence_are_not_evaluated() {
    let schema = format!(
        "fn mk() -> Map<Str, Int> = {{ a = 1 / 0 }}\n{}",
        OPTIONAL.replace("package: P }", "package: P, m: Map<Str, Int> = mk() }")
    );
    for (block, absent) in [("x = false", true), ("x = force(false)", false)] {
        let main = format!("o = force(none)\no {{ package {{ {block} }} }}\n");
        let root = Root::new(main).schema(schema.clone());
        let checked = root
            .check(&[("T", "package")], &[])
            .unwrap_or_else(|d| panic!("the first phase must check:\n{d}"));
        let found = select(&checked, &["k"]).expect("`mk()` is not evaluated");
        assert_eq!(json(&found, "k"), json!(1));
        let second = root
            .check(&[], &[("p.stav", "struct P { x: Bool = true }\n")])
            .unwrap_or_else(|d| panic!("the second phase must check:\n{d}"));
        let whole = second.eval(&Limits::default());
        if absent {
            let whole = whole.expect("the second phase finds `o` absent");
            assert_eq!(json(&whole, "o"), json!(null));
        } else {
            let (diagnostics, first) = error(whole);
            assert_eq!(first.diagnostic.code, "E0501", "{diagnostics}");
        }
    }
}

#[test]
fn a_host_value_for_an_unchecked_let_is_not_converted() {
    let mut root = Root::new("import \"app/defaults\" as defaults\n".to_owned() + &entry("", CORE));
    root.host_modules.push(HostModule {
        path: "app/defaults".to_owned(),
        source: "let base: Option<View> = none\n".to_owned(),
    });
    let checked = root.first();
    let view = Value::Struct {
        name: "View".to_owned(),
        fields: vec![("package".to_owned(), Value::Int(3))],
    };
    let values = HostValues::new().with("app/defaults", "base", view);
    let found = checked
        .eval_selected(&Limits::default(), &values, &[path("system.repos")])
        .unwrap_or_else(|d| panic!("the value is not converted:\n{d}"));
    assert_eq!(
        json(&found, "system.repos.core.url"),
        json!("https://example.org/core")
    );
}

#[test]
fn unchecked_definitions_report_nothing_and_add_no_calls() {
    let main = format!(
        "fn a() -> Int = if (System {{}}).zero == 0 {{ b() }} else {{ 0 }}\n\
         fn b() -> Int = a()\n{}",
        entry(
            "  mirror = force(\"#{self.package.mesa.vulkan == Vulkan.amd}#{nothing}\")",
            CORE
        )
    );
    let checked = Root::new(main).first();
    assert!(checked.warnings().is_empty(), "{}", checked.warnings());
    select(&checked, &["system.repos"]).expect("nothing unchecked is needed");
}

#[test]
fn a_declaration_of_the_second_phase_outside_unchecked_code_is_unknown() {
    let main = format!("fn amd() -> Vulkan = Vulkan.amd\n{}", entry("", CORE));
    let errors = Root::new(main)
        .check(&[("System", "package"), ("View", "package")], &[])
        .expect_err("`Vulkan` is declared only in the second phase");
    let codes: Vec<&str> = errors.iter().map(|d| d.diagnostic.code).collect();
    assert!(codes.iter().all(|&c| c == "E0302"), "{errors}");
}

#[test]
fn a_statement_whose_head_reads_an_opaque_field_stops_when_it_runs() {
    for statement in [
        "  if (System {}).zero == 0 { mirror = \"x\" }",
        "  for r in (System {}).repos { mirror = \"x\" }",
    ] {
        let checked = Root::new(entry(statement, CORE)).first();
        let (diagnostics, first) = error(select(&checked, &["system.repos"]));
        assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}");
        assert_eq!(
            text(&checked, first.file, first.diagnostic.span),
            "System {}"
        );
        assert!(
            first.diagnostic.message.contains("a statement"),
            "{diagnostics}"
        );
    }
}

#[test]
fn a_part_statement_that_reads_an_opaque_field_leaves_the_part_checked() {
    let main = format!(
        "fn tagged() -> Part<System> = part {{\n  mirror = \"#{{self.package.mesa.x11}}\"\n  \
         repo extra {{ url = \"https://example.org/extra\" }}\n}}\n{}",
        entry("  include tagged()", CORE)
    );
    let checked = Root::new(main).first();
    let found = select(&checked, &["system.repos"]).expect("the part is checked");
    assert_eq!(
        json(&found, "system.repos"),
        json!({
            "core": {"url": "https://example.org/core"},
            "extra": {"url": "https://example.org/extra"}
        })
    );
    let (diagnostics, first) = error(select(&checked, &["system.mirror"]));
    assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}");
    assert_eq!(
        text(&checked, first.file, first.diagnostic.span),
        "self.package"
    );
}

/// Declarations whose `Mirror` has a default that builds a `System`.
const MIRROR: &str = "struct System { package: Bool = true }\n\
                      struct Root { system: System = System {}, selected: Str }\n\
                      struct Mirror { url: Str = if (System {}).package { \"mirror\" } else { \"core\" } }\n";

/// Checks `main`, which declares its own root, with `System.package` opaque
/// when `opaque` holds, and selects `selected`.
fn select_own(main: &str, opaque: bool) -> (Checked, Result<Evaluated, Diagnostics>) {
    let fields: &[(&str, &str)] = if opaque {
        &[("System", "package")]
    } else {
        &[]
    };
    let checked = Root::new(main)
        .schema("")
        .check(fields, &[])
        .unwrap_or_else(|d| panic!("the program must check:\n{d}"));
    let result = select(&checked, &["selected"]);
    (checked, result)
}

#[test]
fn a_construction_that_fills_an_unchecked_default_stops_at_its_read() {
    let main = format!("{MIRROR}selected = (Mirror {{}}).url\n");
    let (checked, result) = select_own(&main, true);
    assert_opaque(
        "opaque_default_filled_by_construction",
        &checked,
        result,
        ("selected", "System.package"),
        "System {}",
    );
    let (_, result) = select_own(&main, false);
    let found = result.expect("without opaque fields the default is filled");
    assert_eq!(json(&found, "selected"), json!("mirror"));
}

/// Asserts that selecting `selected` of `main` stops with `E0619` for
/// `System.package` at the first `System {}` after `after`, and returns
/// the diagnostic.
fn assert_read_after(main: &str, after: &str) -> stav::Diagnostic {
    let (_, result) = select_own(main, true);
    let (diagnostics, first) = error(result);
    let d = first.diagnostic;
    assert_eq!(d.code, "E0619", "{diagnostics}\n{main}");
    assert!(d.message.contains("`System.package`"), "{diagnostics}");
    let start = main.find(after).expect("the marker is in the source");
    let read = start + main[start..].find("System {}").expect("a read follows");
    assert_eq!(
        d.span.range(),
        read..read + "System {}".len(),
        "{diagnostics}\n{main}"
    );
    d
}

#[test]
fn an_unchecked_default_reached_through_a_nested_construction_stops_at_its_read() {
    let nested = format!(
        "{MIRROR}struct Outer {{ m: Mirror = Mirror {{}} }}\nselected = (Outer {{}}).m.url\n"
    );
    assert_read_after(&nested, "struct Mirror");
    let split = format!(
        "{MIRROR}struct Site {{ url: Str = \"core\" }}\n\
         struct Outer {{ site: Site = {{ url = if (System {{}}).package {{ \"a\" }} else {{ \"b\" }} }} }}\n\
         selected = (Outer {{}}).site.url\n"
    );
    assert_read_after(&split, "struct Outer");
}

#[test]
fn an_unchecked_default_reached_through_let_or_match_stops_at_its_read() {
    for statement in [
        "selected = let m = Mirror {} in m.url",
        "selected = match 1 {\n  0 => \"none\"\n  _ => (Mirror {}).url\n}",
        "selected = (Outer { m = Mirror {} }).m.url",
    ] {
        let main = format!("{MIRROR}struct Outer {{ m: Mirror }}\n{statement}\n");
        assert_read_after(&main, "struct Mirror");
    }
}

#[test]
fn an_unchecked_payload_default_stops_the_variant_call_at_its_read() {
    for value in ["Choice.pick()", "(Picked {}).c"] {
        let main = format!(
            "{MIRROR}type Choice = pick(url: Str = if (System {{}}).package {{ \"mirror\" }} else {{ \"core\" }}) | other\n\
             struct Picked {{ c: Choice = Choice.pick() }}\n\
             selected = match {value} {{\n  pick(url) => url\n  other => \"none\"\n}}\n"
        );
        assert_read_after(&main, "type Choice");
        let (_, result) = select_own(&main, false);
        let found = result.expect("without opaque fields the payload default is filled");
        assert_eq!(json(&found, "selected"), json!("mirror"));
    }
}

#[test]
fn an_unchecked_parameter_default_stops_the_call_at_its_read() {
    let main = format!(
        "{MIRROR}fn pick(url: Str = if (System {{}}).package {{ \"mirror\" }} else {{ \"core\" }}) -> Str = url\n\
         selected = pick()\n"
    );
    let (checked, _) = select_own(&main, true);
    let d = assert_read_after(&main, "fn pick");
    assert!(
        d.labels
            .iter()
            .any(|l| text(&checked, l.file, l.span) == "pick()"),
        "{d:?}"
    );
}

#[test]
fn a_record_update_reaches_an_unchecked_default_only_through_its_base() {
    let main = format!("{MIRROR}selected = ((Mirror {{}}) with {{ url = \"set\" }}).url\n");
    assert_read_after(&main, "struct Mirror");
    let main = format!(
        "{MIRROR}selected = ((Mirror {{ url = \"set\" }}) with {{ url = \"updated\" }}).url\n"
    );
    let (_, result) = select_own(&main, true);
    let found = result.expect("a set field fills no default");
    assert_eq!(json(&found, "selected"), json!("updated"));
}

#[test]
fn an_unchecked_default_filled_by_a_default_or_a_late_value_names_what_reached_it() {
    let shapes = MIRROR.replace(
        "selected: Str }",
        "selected: Str, names: Map<Str, Str> = if true { { a = (Mirror {}).url } } else { {} } }",
    );
    let d = assert_read_after(&format!("{shapes}selected = \"s\"\n"), "struct Mirror");
    assert!(d.message.starts_with("a declared default"), "{d:?}");
    let late = format!(
        "{}selected = \"#{{self.name}}#{{(Mirror {{}}).url}}\"\n",
        MIRROR.replace("selected: Str }", "name: Str = \"n\", selected: Str }")
    );
    let d = assert_read_after(&late, "struct Mirror");
    assert!(d.message.starts_with("`selected` needs"), "{d:?}");
}

#[test]
fn an_unchecked_entry_with_a_computed_key_stops_only_what_needs_its_map() {
    let nested = "struct Root { urls: Map<Str, Map<Str, Str>> = { \"#{0}\" = { \"#{1}\" = if (System {}).package { \"m\" } else { \"c\" } } }, selected: Str }";
    for root in [
        "struct Root { urls: Map<Str, Str> = { \"#{0}\" = if (System {}).package { \"m\" } else { \"c\" } }, selected: Str }",
        nested,
    ] {
        let main = format!("struct System {{ package: Bool = true }}\n{root}\nselected = \"x\"\n");
        let (_, result) = select_own(&main, true);
        let found = result.unwrap_or_else(|d| panic!("`urls` is not needed:\n{d}\n{main}"));
        assert_eq!(json(&found, "selected"), json!("x"));
        let checked = Root::new(main.as_str())
            .schema("")
            .check(&[("System", "package")], &[])
            .unwrap_or_else(|d| panic!("the program must check:\n{d}"));
        let read = main.find("System {}).package").expect("a read");
        for paths in [&["urls"][..], &[]] {
            let result = if paths.is_empty() {
                checked.eval(&Limits::default())
            } else {
                select(&checked, paths)
            };
            let (diagnostics, first) = error(result);
            assert_eq!(first.diagnostic.code, "E0619", "{diagnostics}\n{main}");
            assert!(
                first.diagnostic.message.contains("`System.package`"),
                "{diagnostics}"
            );
            assert_eq!(
                first.diagnostic.span.range(),
                read..read + "System {}".len(),
                "{diagnostics}\n{main}"
            );
        }
    }
}

#[test]
fn an_unchecked_entry_with_a_computed_key_leaves_the_shapes_of_its_siblings() {
    let main = "struct System { package: Bool = true }\n\
                fn mk() -> Map<Str, Int> = { z = 1 / 0 }\n\
                struct Root { urls: Map<Str, Map<Str, Int>> = { a = mk(), \"#{0}\" = if (System {}).package { {} } else { {} } }, selected: Str }\n\
                selected = \"x\"\n";
    for opaque in [true, false] {
        let (_, result) = select_own(main, opaque);
        let (diagnostics, first) = error(result);
        assert_eq!(first.diagnostic.code, "E0603", "{diagnostics}");
    }
}
