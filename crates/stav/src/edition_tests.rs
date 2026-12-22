use super::*;
use crate::{format, lex, parse};

fn codes(text: &str) -> Vec<&'static str> {
    parse(text).diagnostics.iter().map(|d| d.code).collect()
}

#[test]
fn the_probe_edition_follows_the_latest_one() {
    assert_eq!(Edition::LATEST.next(), Some(Edition::PROBE));
    assert_eq!(Edition::PROBE.next(), None);
    assert_eq!(Edition::new(Edition::PROBE.number()), Some(Edition::PROBE));
    assert!(Edition::FIRST <= Edition::LATEST && Edition::LATEST < Edition::PROBE);
}

#[test]
fn a_probe_file_reads_as_the_first_edition_reads_it() {
    let text = "#! edition 2\nlet half = 7 / 2\nx = half\n";
    assert_eq!(edition(text), Ok(Edition::PROBE));
    let parsed = parse(text);
    assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
    assert_eq!(parsed.tree.edition(), Some(Edition::PROBE));
    assert_eq!(parse("x = 1\n").tree.edition(), Some(Edition::FIRST));
    assert_eq!(format(text).as_deref(), Ok(text));
}

#[test]
fn an_unread_edition_names_the_editions_that_are_read() {
    let error = edition("#! edition 3\n").expect_err("the edition is refused");
    assert_eq!(error.code, "E0731");
    assert_eq!(
        error.message,
        "this release of Stav reads editions 1 to 2, not edition 3"
    );
    assert_eq!(error.span, Span { start: 11, end: 12 });
    let zero = edition("#! edition 0\n").expect_err("edition 0 is refused");
    assert_eq!(zero.help.as_deref(), Some("editions are numbered from 1"));
}

#[test]
fn numbers_beyond_any_edition_are_unread_editions() {
    for number in ["4294967296", "99999999999999999999999999"] {
        let text = format!("#! edition {number}\n");
        let error = edition(&text).expect_err("the edition is refused");
        assert_eq!(error.code, "E0731", "{number}");
        assert!(error.message.ends_with(number), "{}", error.message);
    }
}

#[test]
fn malformed_directives_point_at_their_mistake() {
    let cases = [
        ("#! edition\n", 0, 10),
        ("#! edition \n", 0, 11),
        ("#! edition 02\n", 11, 13),
        ("#! edition 1_0\n", 11, 14),
        ("#! edition \u{661}\n", 11, 13),
        ("#! edition -1\n", 11, 13),
        ("#! edition 1 2  3\n", 13, 17),
    ];
    for (text, start, end) in cases {
        let error = edition(text).expect_err("the directive is refused");
        assert_eq!(error.code, "E0730", "{text:?}");
        assert_eq!(error.span, Span { start, end }, "{text:?}");
    }
}

#[test]
fn a_second_directive_points_at_the_first() {
    let error = edition("#! edition 1\n# note\n#! edition 2\n").expect_err("one directive");
    assert_eq!(error.code, "E0730");
    assert_eq!(error.span, Span { start: 20, end: 32 });
    assert_eq!(error.labels[0].span, Span { start: 0, end: 12 });
    assert_eq!(
        edition("#! edition two\n#! edition 1\n").unwrap_err().code,
        "E0730"
    );
    assert_eq!(codes("#! edition two\n#! edition 1\n"), ["E0730", "E0730"]);
}

#[test]
fn a_repeated_directive_hides_the_errors_of_the_text_after_it() {
    let text = "#! edition 1\n#! edition 99\nstruct Root { x: Int = 0 }\nx = @\n";
    assert_eq!(codes(text), ["E0730"]);
    assert_eq!(parse(text).tree.edition(), None);
}

#[test]
fn the_directive_stands_among_comments_and_blank_lines() {
    for text in [
        "#!/usr/bin/env stav\n#! edition 2\nx = 1\n",
        "## A doc block.\n\n  \t\n# note\n#! edition 2\n",
        "#! host app\n#!  edition\t2  \n",
        "#! edition 2\r\nx = 1\r\n",
        "# c\r\n\r\n#! edition 2\r\nx = 1\r\n",
        "  \r\n#! edition 2\n",
    ] {
        assert_eq!(edition(text), Ok(Edition::PROBE), "{text:?}");
    }
}

#[test]
fn comments_that_are_no_directive_are_ignored() {
    for text in [
        "#!edition 99\n",
        "#! Edition 99\n",
        "x = 1 #! edition 99\n",
        "##! edition 99\n",
        "x = r#\"\"\"\n#! edition 99\n\"\"\"#\n",
    ] {
        assert_eq!(edition(text), Ok(Edition::FIRST), "{text:?}");
    }
}

#[test]
fn indented_directives_are_directives() {
    assert_eq!(edition("  #! edition 2\nx = 1\n"), Ok(Edition::PROBE));
    assert_eq!(edition("\t \t#! edition 2\n"), Ok(Edition::PROBE));
    let error = edition("# note\n  #! edition 02\n").expect_err("the number is malformed");
    assert_eq!(error.span, Span { start: 20, end: 22 });
    let error = edition("\t#! edition 1\n\t#! edition 1\n").expect_err("one directive");
    assert_eq!(error.span, Span { start: 15, end: 27 });
    assert_eq!(error.labels[0].span, Span { start: 1, end: 13 });
    assert_eq!(codes("  #! edition 99\nx = @\n"), ["E0731"]);
    assert_eq!(codes("x = 1\n  #! edition 1\n"), ["E0730"]);
}

#[test]
fn a_directive_after_a_code_line_is_misplaced() {
    for text in [
        "x = 1\n#! edition 1\n",
        "  x = 1\n#! edition 1\n",
        "x = [\n#! edition 1\n]\n",
    ] {
        assert_eq!(edition(text).unwrap_err().code, "E0730", "{text:?}");
    }
}

#[test]
fn a_byte_order_mark_ends_the_leading_lines() {
    let text = "\u{feff}#! edition 99\nx = 1\n";
    assert_eq!(edition(text), Ok(Edition::FIRST));
    assert_eq!(codes(text), ["E0101"]);
    let after = "\u{feff}\n#! edition 1\n";
    assert_eq!(edition(after).unwrap_err().code, "E0730");
}

#[test]
fn carriage_returns_are_reported_once_beside_the_directive() {
    assert_eq!(codes("#! edition 1\r\nx = 1\r\n"), ["E0114"]);
    assert_eq!(codes("#! edition 99\r\nx = 1\r\n"), ["E0731"]);
    let blank = "# c\r\n\r\n#! edition 1\r\nstruct Root { x: Int = 0 }\r\n";
    assert_eq!(codes(blank), ["E0114"]);
}

#[test]
fn an_unreadable_directive_hides_the_errors_of_the_text_after_it() {
    let text = "#! edition 99\nx = @ ]] \u{3000} 0x\n";
    assert_eq!(codes(text), ["E0731"]);
    assert_eq!(lex(text).diagnostics.len(), 1);
    assert_eq!(
        codes("#! edition 1 1\nx = @\n#! edition 1\n"),
        ["E0730", "E0730"]
    );
}

#[test]
fn a_misplaced_directive_keeps_the_other_errors() {
    assert_eq!(codes("x = @\n#! edition 1\n"), ["E0105", "E0730"]);
}

#[test]
fn texts_without_code_are_of_the_first_edition() {
    for text in ["", "\n", "# only a comment", "\n\n#! host app\n"] {
        assert_eq!(edition(text), Ok(Edition::FIRST), "{text:?}");
        assert_eq!(header(text).end, text.len(), "{text:?}");
    }
}

fn probe(text: &str) -> String {
    format!("#! edition {}\n{text}", Edition::PROBE.number())
}

fn checked(files: &[(&str, &str)]) -> Result<crate::Checked, crate::Diagnostics> {
    let loader = files
        .iter()
        .fold(crate::MemoryLoader::new(), |loader, (name, text)| {
            loader.with_file(format!("app/{name}"), *text)
        });
    let root = crate::RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![crate::ImportRoot::new("app")],
    );
    crate::check(&crate::Host::new(loader), &root)
}

fn json(files: &[(&str, &str)]) -> String {
    let evaluated = checked(files)
        .and_then(|c| c.eval(&crate::Limits::default()))
        .unwrap_or_else(|e| panic!("the program evaluates: {e}"));
    evaluated
        .to_canonical_json()
        .expect("the value renders as canonical JSON")
}

fn failures(files: &[(&str, &str)]) -> Vec<&'static str> {
    match checked(files).and_then(|c| c.eval(&crate::Limits::default())) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(|d| d.diagnostic.code).collect(),
    }
}

const HALF: &str = "let probe = 2\nlet two = probe\nfn half(x: Int) -> Int = x / 2\n";

#[test]
fn an_expression_follows_the_edition_of_the_file_that_holds_it() {
    let main = "import \"./m.stav\" as m\nstruct Root { a: Int, b: Int, c: Int }\na = m.half(-7)\nb = m.two\nc = -7 / 2\n";
    assert_eq!(
        json(&[("main.stav", &probe(main)), ("m.stav", HALF)]),
        r#"{"a":-3,"b":2,"c":-4}"#
    );
    let module = "fn half(x: Int) -> Int = x / 2\n";
    let main =
        "import \"./m.stav\" as m\nstruct Root { a: Int, c: Int }\na = m.half(-7)\nc = -7 / 2\n";
    assert_eq!(
        json(&[("main.stav", main), ("m.stav", &probe(module))]),
        r#"{"a":-4,"c":-3}"#
    );
}

#[test]
fn the_probe_edition_reads_probe_as_a_keyword() {
    let kinds = |text: &str| -> Vec<TokenKind> {
        lex(text)
            .tokens
            .iter()
            .map(|t| t.kind)
            .filter(|k| !k.is_trivia() && *k != TokenKind::Newline)
            .collect()
    };
    assert_eq!(kinds("probe"), [TokenKind::Ident, TokenKind::Eof]);
    assert_eq!(kinds(&probe("probe")), [TokenKind::ProbeKw, TokenKind::Eof]);
    assert_eq!(kinds(&probe("prober")), [TokenKind::Ident, TokenKind::Eof]);
    let main = "struct Root { m: Map<Str, Int> }\nm = { \"probe\" = 1 }\nm.\"probe\" = 1\n";
    assert_eq!(json(&[("main.stav", &probe(main))]), r#"{"m":{"probe":1}}"#);
    for main in [
        "struct Root { m: Map<Str, Int> }\nm = { probe = 1 }\n",
        "struct Root { m: Map<Str, Int> }\nm.probe = 1\n",
        "struct Root { x: Int }\nlet probe = 1\nx = probe\n",
    ] {
        let codes = failures(&[("main.stav", &probe(main))]);
        assert!(
            !codes.is_empty() && codes.iter().all(|c| *c == "E0210"),
            "{main}: {codes:?}"
        );
        assert_eq!(
            failures(&[("main.stav", main)]),
            Vec::<&str>::new(),
            "{main}"
        );
    }
}

#[test]
fn declared_defaults_follow_the_file_that_declares_the_type() {
    let module = "struct S { n: Int = -7 / 2 }\n";
    let main = "import \"./m.stav\" as m\nstruct Root { s: m.S }\ns = m.S {}\n";
    assert_eq!(
        json(&[("main.stav", &probe(main)), ("m.stav", module)]),
        r#"{"s":{"n":-3}}"#
    );
    assert_eq!(
        json(&[("main.stav", main), ("m.stav", &probe(module))]),
        r#"{"s":{"n":-4}}"#
    );
    let field = "import \"./m.stav\" as m\nstruct Root { s: m.S = {} }\n";
    assert_eq!(
        json(&[("main.stav", &probe(field)), ("m.stav", module)]),
        r#"{"s":{"n":-3}}"#
    );
}

#[test]
fn payload_and_parameter_defaults_follow_their_declaring_file() {
    let module = "type B = | v(n: Int = -7 / 2) | w\nfn f(d: Int = -7 / 2) -> Int = d\n";
    let main = "import \"./m.stav\" as m\nstruct Root { b: m.B, d: Int }\nb = m.B.v()\nd = m.f()\n";
    assert_eq!(
        json(&[("main.stav", &probe(main)), ("m.stav", module)]),
        r#"{"b":{"v":{"n":-3}},"d":-3}"#
    );
    assert_eq!(
        json(&[("main.stav", main), ("m.stav", &probe(module))]),
        r#"{"b":{"v":{"n":-4}},"d":-4}"#
    );
}

#[test]
fn refinements_and_checks_follow_the_file_that_declares_them() {
    let module = "fn floored(x: Int) -> Bool = x / 2 == -4\ntype F = Int where floored\nstruct K { n: Int, check self.n / 2 == -4 : \"floored\" }\n";
    let main =
        "import \"./m.stav\" as m\nstruct Root { f: m.F, k: m.K }\nf = -7\nk = m.K { n = -7 }\n";
    assert_eq!(
        json(&[("main.stav", main), ("m.stav", &probe(module))]),
        r#"{"f":-7,"k":{"n":-7}}"#
    );
    let codes = failures(&[("main.stav", &probe(main)), ("m.stav", module)]);
    assert_eq!(codes, ["E0803", "E0806"]);
    let inline = "import \"./m.stav\" as m\nstruct Root { f: Int where m.floored }\nf = -7\n";
    assert_eq!(
        json(&[("main.stav", inline), ("m.stav", &probe(module))]),
        r#"{"f":-7}"#
    );
}

#[test]
fn lambdas_follow_the_file_that_holds_them() {
    let module = "let halve = fn(x: Int) = x / 2\n";
    let main = "import \"./m.stav\" as m\nstruct Root { xs: List<Int> }\nxs = map([-7], m.halve)\n";
    assert_eq!(
        json(&[("main.stav", &probe(main)), ("m.stav", module)]),
        r#"{"xs":[-3]}"#
    );
    let module = "fn both(f: Fn(Int) -> Int) -> List<Int> = map([-7], f) ++ [-7 / 2]\nfn divider(d: Int) -> Fn(Int) -> Int = fn(x: Int) = x / d\n";
    let main = "import \"./m.stav\" as m\nstruct Root { xs: List<Int>, y: Int }\nxs = m.both(fn(x: Int) = x / 2)\ny = (let f = m.divider(2) in f(-7))\n";
    assert_eq!(
        json(&[("main.stav", main), ("m.stav", &probe(module))]),
        r#"{"xs":[-3,-4],"y":-4}"#
    );
}

#[test]
fn parts_follow_the_file_that_holds_them() {
    let main = "struct P { n: Int }\nstruct Root { p: P }\np { include \"./part.stav\" }\n";
    assert_eq!(
        json(&[("main.stav", &probe(main)), ("part.stav", "n = -7 / 2\n")]),
        r#"{"p":{"n":-3}}"#
    );
    assert_eq!(
        json(&[("main.stav", main), ("part.stav", &probe("n = -7 / 2\n"))]),
        r#"{"p":{"n":-4}}"#
    );
    let types = "struct P { n: Int }\n";
    let parts = "import \"./types.stav\" as t\nlet preset: Part<t.P> = part { n = -7 / 2 }\n";
    let main = "import \"./types.stav\" as t\nimport \"./parts.stav\" as parts\nstruct Root { p: t.P }\np { include parts.preset }\n";
    assert_eq!(
        json(&[
            ("main.stav", main),
            ("types.stav", types),
            ("parts.stav", &probe(parts)),
        ]),
        r#"{"p":{"n":-4}}"#
    );
    assert_eq!(
        json(&[
            ("main.stav", &probe(main)),
            ("types.stav", &probe(types)),
            ("parts.stav", parts),
        ]),
        r#"{"p":{"n":-3}}"#
    );
}

const C: &str = "struct C { n: Int }\nfn mk(n: Int) -> C = C { n }\n";

fn outcome(files: &[(&str, &str)]) -> Result<String, Vec<&'static str>> {
    match failures(files).as_slice() {
        [] => Ok(json(files)),
        codes => Err(codes.to_vec()),
    }
}

fn merged(c: &str, main: &str, part: &str) -> Result<String, Vec<&'static str>> {
    outcome(&[("main.stav", main), ("c.stav", c), ("part.stav", part)])
}

#[test]
fn the_declaring_file_decides_how_contributions_merge() {
    let first =
        "import \"./c.stav\" as c\nstruct Root { c: c.C }\nc.n = 1\ninclude \"./part.stav\"\n";
    let last =
        "import \"./c.stav\" as c\nstruct Root { c: c.C }\ninclude \"./part.stav\"\nc.n = 1\n";
    let part = "c.n = 2\n";
    for main in [first, last] {
        assert_eq!(
            merged(&probe(C), main, part),
            Ok(r#"{"c":{"n":2}}"#.to_owned())
        );
        assert_eq!(merged(C, main, part), Err(vec!["E0501"]));
        assert_eq!(merged(C, &probe(main), &probe(part)), Err(vec!["E0501"]));
    }
}

#[test]
fn the_root_struct_decides_how_its_own_fields_merge() {
    let main = "struct Root { x: Int, o: Option<Int> }\nx = 1\ninclude \"./part.stav\"\nx = 3\n";
    let part = "x = 2\n";
    assert_eq!(
        merged("", &probe(main), part),
        Ok(r#"{"o":null,"x":3}"#.to_owned())
    );
    assert_eq!(merged("", main, &probe(part)), Err(vec!["E0501"]));
    let option = "struct Root { o: Option<Int> }\no = 1\no = 2\n";
    assert_eq!(merged("", &probe(option), ""), Err(vec!["E0501"]));
    let prioritized = "struct Root { x: Int = 9 }\nx = default(5)\nx = 1\n";
    assert_eq!(
        merged("", &probe(prioritized), ""),
        Ok(r#"{"x":1}"#.to_owned())
    );
}

#[test]
fn a_path_inside_a_field_merges_by_the_file_that_declares_the_field() {
    let c = "struct C { m: Map<Str, Int>, b: B, g: G<Int> }\ntype B = | v(n: Int) | w\nstruct G<T> { v: T }\n";
    let main = "import \"./c.stav\" as c\nstruct Root { c: c.C }\nc.m.a = 1\nc { b v { n = 1 } }\nc.g.v = 1\ninclude \"./part.stav\"\n";
    let part = "c.m.a = 2\nc { b v { n = 2 } }\nc.g.v = 2\n";
    assert_eq!(
        merged(&probe(c), main, part),
        Ok(r#"{"c":{"b":{"v":{"n":2}},"g":{"v":2},"m":{"a":2}}}"#.to_owned())
    );
    assert_eq!(
        merged(c, &probe(main), &probe(part)),
        Err(vec!["E0501", "E0501", "E0501"])
    );
}

#[test]
fn a_payload_or_generic_field_merges_by_the_file_of_its_own_type() {
    let c = "import \"./s.stav\" as s\nstruct C { m: Map<Str, Int>, b: s.B, g: s.G<Int> }\n";
    let s = "type B = | v(n: Int) | w\nstruct G<T> { v: T }\n";
    let main = "import \"./c.stav\" as c\nstruct Root { c: c.C }\nc.m.a = 1\nc { b v { n = 1 } }\nc.g.v = 1\nc { b v { n = 2 } }\nc.g.v = 2\n";
    let run = |main: &str, c: &str, s: &str| {
        outcome(&[("main.stav", main), ("c.stav", c), ("s.stav", s)])
    };
    let conflicting = format!("{main}c.m.a = 2\n");
    assert_eq!(run(&conflicting, &probe(c), s), Err(vec!["E0501", "E0501"]));
    assert_eq!(run(&conflicting, c, &probe(s)), Err(vec!["E0501"]));
    assert_eq!(
        run(main, c, &probe(s)),
        Ok(r#"{"c":{"b":{"v":{"n":2}},"g":{"v":2},"m":{"a":1}}}"#.to_owned())
    );
}

#[test]
fn values_are_the_same_whichever_edition_builds_them() {
    let lib = "import \"./c.stav\" as c\nfn build(n: Int) -> c.C = c.C { n }\n";
    let main = "import \"./c.stav\" as c\nimport \"./lib.stav\" as lib\nstruct Root { a: c.C, b: c.C, same: Bool }\na = c.C { n = 1 }\nb = lib.build(1)\nsame = c.C { n = 1 } == lib.build(1)\n";
    let (main, c) = (probe(main), probe(C));
    let files = [
        ("main.stav", main.as_str()),
        ("c.stav", &c),
        ("lib.stav", lib),
    ];
    assert_eq!(json(&files), r#"{"a":{"n":1},"b":{"n":1},"same":true}"#);
}

#[test]
fn probe_int_division_rounds_toward_negative_infinity() {
    let main = "struct Root { a: Int, b: Int, c: Int, d: Int, e: Int, f: Float }\na = 7 / -2\nb = -7 / -2\nc = -8 / 2\nd = 7 / 2\ne = -7 % 2\nf = -7.0 / 2.0\n";
    assert_eq!(
        json(&[("main.stav", &probe(main))]),
        r#"{"a":-4,"b":3,"c":-4,"d":3,"e":-1,"f":-3.5}"#
    );
    assert_eq!(
        json(&[("main.stav", main)]),
        r#"{"a":-3,"b":3,"c":-4,"d":3,"e":-1,"f":-3.5}"#
    );
    for (expr, code) in [
        ("(-9223372036854775807 - 1) / -1", "E0601"),
        ("-7 / 0", "E0603"),
    ] {
        let main = format!("struct Root {{ x: Int }}\nx = {expr}\n");
        assert_eq!(failures(&[("main.stav", &probe(&main))]), [code], "{main}");
    }
}

fn bounded(
    files: &[(&str, &str)],
    host_sources: impl FnOnce(&mut crate::Host),
    editions: std::ops::RangeInclusive<Edition>,
) -> Result<crate::Checked, crate::Diagnostics> {
    let loader = files
        .iter()
        .fold(crate::MemoryLoader::new(), |loader, (name, text)| {
            loader.with_file(format!("app/{name}"), *text)
        })
        .with_std("s", "fn one() -> Int = 1\n");
    let mut host = crate::Host::new(loader);
    host_sources(&mut host);
    let mut root = crate::RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![crate::ImportRoot::new("app")],
    );
    root.editions = editions;
    crate::check(&host, &root)
}

fn located(
    result: Result<crate::Checked, crate::Diagnostics>,
) -> Vec<(&'static str, String, Span)> {
    let Err(errors) = result else {
        panic!("the check fails");
    };
    errors
        .iter()
        .map(|d| {
            let file = d.file.and_then(|f| errors.file_name(f)).unwrap_or("");
            (d.diagnostic.code, file.to_owned(), d.diagnostic.span)
        })
        .collect()
}

const START: Span = Span { start: 0, end: 0 };

#[test]
fn a_root_refuses_its_files_of_editions_outside_its_bounds() {
    let main = probe(
        "import \"./m.stav\" as m\nimport \"std/s\" as s\nimport \"host/h\" as h\nstruct Root { a: Int, b: Int, c: Int, d: Int }\na = m.two\nb = s.one()\nc = h.three\ninclude \"./p.stav\"\n",
    );
    let files = [
        ("main.stav", main.as_str()),
        ("m.stav", "# A module.\nlet two = 2\n"),
        ("p.stav", "d = 4\n"),
    ];
    let host_sources = |host: &mut crate::Host| {
        host.prelude.push(crate::Source::new(
            "prelude.stav",
            "struct Unused { n: Int }\n",
        ));
        host.implicit_parts
            .push(crate::Source::new("implicit.stav", "# A part.\n"));
        host.host_modules.push(crate::HostModule {
            path: "host/h".into(),
            source: "let three = 3\n".into(),
        });
    };
    let only_probe = Edition::PROBE..=Edition::PROBE;
    let Err(errors) = bounded(&files, host_sources, only_probe.clone()) else {
        panic!("the files of edition 1 are refused");
    };
    let refused: Vec<_> = errors
        .iter()
        .map(|d| {
            let label = &d.diagnostic.labels[0];
            let at = errors.file_name(label.file.expect("the label names the referencing file"));
            (
                d.diagnostic.code,
                errors.file_name(d.file.unwrap()).unwrap().to_owned(),
                d.diagnostic.span,
                at.unwrap().to_owned(),
                &main[label.span.range()],
            )
        })
        .collect();
    assert_eq!(
        refused,
        [
            (
                "E0732",
                "app/m.stav".into(),
                START,
                "app/main.stav".into(),
                "\"./m.stav\""
            ),
            (
                "E0732",
                "app/p.stav".into(),
                START,
                "app/main.stav".into(),
                "\"./p.stav\""
            ),
        ]
    );
    assert_eq!(
        errors.iter().next().unwrap().diagnostic.message,
        "this program accepts only edition 2, not edition 1"
    );
    let probed = [
        ("main.stav", main.as_str()),
        ("m.stav", &probe("let two = 2\n")),
        ("p.stav", &probe("d = 4\n")),
    ];
    let checked = bounded(&probed, host_sources, only_probe.clone()).expect("every file checks");
    let editions: Vec<_> = (0..checked.program.files.len())
        .map(|i| {
            let file = crate::FileId::new(i);
            (
                checked.program.file(file).name.as_str(),
                checked.edition(file),
            )
        })
        .collect();
    assert_eq!(
        editions,
        [
            ("prelude.stav", Some(Edition::FIRST)),
            ("implicit.stav", Some(Edition::FIRST)),
            ("app/main.stav", Some(Edition::PROBE)),
            ("app/m.stav", Some(Edition::PROBE)),
            ("std/s", Some(Edition::FIRST)),
            ("host/h", Some(Edition::FIRST)),
            ("app/p.stav", Some(Edition::PROBE)),
        ]
    );
    let entry = [("main.stav", "struct Root { n: Int }\nn = 1\n")];
    assert_eq!(
        located(bounded(&entry, |_| {}, only_probe)),
        [("E0732", "app/main.stav".into(), START)]
    );
}

#[test]
fn a_root_of_the_first_edition_refuses_later_and_unread_editions() {
    let first = Edition::FIRST..=Edition::FIRST;
    let main = probe("struct Root { n: Int }\nn = 1\n");
    assert_eq!(
        located(bounded(&[("main.stav", &main)], |_| {}, first.clone())),
        [("E0732", "app/main.stav".into(), Span { start: 0, end: 12 })]
    );
    let unread = "# note\n#! edition 99\nstruct Root { n: Int }\nn = 1\n";
    assert_eq!(
        located(bounded(&[("main.stav", unread)], |_| {}, first.clone())),
        [("E0731", "app/main.stav".into(), Span { start: 18, end: 20 })]
    );
    let none = Edition::PROBE..=Edition::FIRST;
    let plain = "struct Root { n: Int }\nn = 1\n";
    assert_eq!(
        located(bounded(&[("main.stav", plain)], |_| {}, none)),
        [("E0732", "app/main.stav".into(), START)]
    );
    assert!(bounded(&[("main.stav", plain)], |_| {}, first).is_ok());
}

fn interface_host(prelude: &[&str], module: &str, loader: crate::MemoryLoader) -> crate::Host {
    let mut host = crate::Host::new(loader);
    for (i, text) in prelude.iter().enumerate() {
        host.prelude
            .push(crate::Source::new(format!("prelude{i}.stav"), *text));
    }
    host.host_modules.push(crate::HostModule {
        path: "host/h".into(),
        source: module.into(),
    });
    host
}

fn interface_root(editions: std::ops::RangeInclusive<Edition>) -> crate::RootSpec {
    let mut root = crate::RootSpec::new("Root", Vec::new(), Vec::new());
    root.editions = editions;
    root
}

#[test]
fn an_interface_carries_the_edition_of_its_sources_and_the_bounds_of_its_root() {
    let prelude = format!("# The schema.\n{}", probe("struct Root { n: Int }\n"));
    let module = probe("let three = 3\n");
    let host = interface_host(&[&prelude], &module, crate::MemoryLoader::new());
    let text = host
        .interface(&interface_root(Edition::FIRST..=Edition::PROBE))
        .expect("the interface is written");
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        text,
        format!(
            "#! interface 1 stav {version}\n#! root Root\n#! profile config\n#! edition 2\n#! editions 1 2\n\n# The schema.\n\nstruct Root {{ n: Int }}\n\n#! module host/h\nlet three = 3\n\n"
        )
    );
    let (_, root) = crate::Host::from_interface("app.stav", &text, crate::MemoryLoader::new())
        .expect("the interface reads back");
    assert_eq!(root.editions, Edition::FIRST..=Edition::PROBE);

    let only_probe = Edition::PROBE..=Edition::PROBE;
    let text = host
        .interface(&interface_root(only_probe.clone()))
        .expect("the interface is written");
    assert!(text.contains("#! edition 2\n#! editions 2 2\n"), "{text}");
    for main in [
        "import \"host/h\" as h\nn = h.three\n".to_owned(),
        probe("import \"host/h\" as h\nn = h.three\n"),
        "#! edition 99\nn = 1\n".to_owned(),
    ] {
        let loader = || crate::MemoryLoader::new().with_file("app/main.stav", main.as_str());
        let mut root = interface_root(only_probe.clone());
        root.entries.push("app/main.stav".into());
        root.import_roots.push(crate::ImportRoot::new("app"));
        let own = interface_host(&[&prelude], &module, loader());
        let (read, mut read_root) = crate::Host::from_interface("app.stav", &text, loader())
            .expect("the interface reads back");
        assert_eq!(read_root.editions, only_probe);
        read_root.entries = root.entries.clone();
        read_root.import_roots = root.import_roots.clone();
        let codes = |result: Result<crate::Checked, crate::Diagnostics>| match result {
            Ok(_) => Vec::new(),
            Err(errors) => errors
                .iter()
                .map(|d| (d.diagnostic.code, d.diagnostic.span))
                .collect(),
        };
        assert_eq!(
            codes(crate::check(&read, &read_root)),
            codes(crate::check(&own, &root)),
            "{main}"
        );
        let checked = crate::check(&read, &read_root);
        if let Ok(checked) = checked {
            let module = (0..checked.program.files.len())
                .map(crate::FileId::new)
                .find(|&f| checked.program.file(f).name == "host/h")
                .expect("the program loads the module");
            assert_eq!(checked.edition(module), Some(Edition::PROBE));
        }
    }
}

#[test]
fn an_interface_of_the_first_edition_is_the_text_before_editions() {
    let first = Edition::FIRST..=Edition::FIRST;
    let version = env!("CARGO_PKG_VERSION");
    let before = format!(
        "#! interface 1 stav {version}\n#! root Root\n#! profile config\n\nstruct Root {{ n: Int }}\n\n#! module host/h\nlet three = 3\n\n"
    );
    for (prelude, module) in [
        ("struct Root { n: Int }\n", "let three = 3\n"),
        (
            "#! edition 1\nstruct Root { n: Int }\n",
            "  #! edition 1\nlet three = 3\n",
        ),
    ] {
        let host = interface_host(&[prelude], module, crate::MemoryLoader::new());
        let text = host
            .interface(&interface_root(first.clone()))
            .expect("the interface is written");
        assert_eq!(text, before);
        let (_, root) = crate::Host::from_interface("app.stav", &text, crate::MemoryLoader::new())
            .expect("the interface reads back");
        assert_eq!(root.editions, first);
    }
}

#[test]
fn an_implicit_part_shares_the_edition_of_the_interface() {
    let prelude = probe("struct Root { n: Int }\n");
    let module = probe("let three = 3\n");
    let mut host = interface_host(&[&prelude], &module, crate::MemoryLoader::new());
    let bounds = interface_root(Edition::FIRST..=Edition::PROBE);
    host.implicit_parts
        .push(crate::Source::new("defaults", probe("n = default(1)\n")));
    let text = host.interface(&bounds).expect("the interface is written");
    assert!(
        text.ends_with("\n#! part defaults\nn = default(1)\n"),
        "{text}"
    );
    let (read, _) = crate::Host::from_interface("app.stav", &text, crate::MemoryLoader::new())
        .expect("the interface reads back");
    assert_eq!(
        crate::edition(&read.implicit_parts[0].text),
        Ok(Edition::PROBE)
    );

    host.implicit_parts[0].text = "n = default(1)\n".to_owned();
    let error = host
        .interface(&bounds)
        .expect_err("the part disagrees with the prelude on the edition");
    assert!(
        matches!(&error, crate::HostError::MixedEditions { second, .. } if second == "defaults"),
        "{error:?}"
    );
}

#[test]
fn an_interface_has_one_edition() {
    let host = interface_host(
        &[
            "struct Root { n: Int }\n",
            &probe("struct Other { n: Int }\n"),
        ],
        "let three = 3\n",
        crate::MemoryLoader::new(),
    );
    let error = host
        .interface(&interface_root(Edition::FIRST..=Edition::PROBE))
        .expect_err("the sources disagree on their edition");
    assert!(
        matches!(&error, crate::HostError::MixedEditions { first, second, .. } if first == "prelude0.stav" && second == "prelude1.stav"),
        "{error:?}"
    );
}

#[test]
fn sources_without_code_take_the_edition_of_the_interface() {
    let mut builder = crate::HostBuilder::new(crate::MemoryLoader::new());
    builder
        .module("app/ui")
        .function("width", crate::HostFn::new(|s: String| Ok(s.len() as i64)));
    let mut host = builder.build().expect("the host builds");
    host.prelude
        .push(crate::Source::new("notes.stav", "# The schema follows.\n"));
    host.prelude.push(crate::Source::new(
        "schema.stav",
        probe("struct Root { n: Int }\n"),
    ));
    let text = host
        .interface(&interface_root(Edition::FIRST..=Edition::PROBE))
        .expect("the interface is written");
    assert!(text.contains("#! edition 2\n"), "{text}");
    assert!(
        text.contains("#! module app/ui\nfn width(Str) -> Int\n"),
        "{text}"
    );
    let (_, root) = crate::Host::from_interface("app.stav", &text, crate::MemoryLoader::new())
        .expect("the interface reads back");
    assert_eq!(root.editions, Edition::FIRST..=Edition::PROBE);
}

#[test]
fn interfaces_of_newer_releases_read_as_far_as_this_one_can() {
    let header = "#! interface 1 stav 0.1.0\n#! root Root\n";
    let read = |directives: &str| {
        let text = format!("{header}{directives}\nstruct Root {{ n: Int }}\n");
        crate::Host::from_interface("app.stav", &text, crate::MemoryLoader::new())
            .map(|(_, root)| root.editions)
            .map_err(|errors| {
                errors
                    .iter()
                    .map(|d| (d.diagnostic.code, d.diagnostic.notes.clone()))
                    .collect::<Vec<_>>()
            })
    };
    assert_eq!(read(""), Ok(Edition::FIRST..=Edition::FIRST));
    assert_eq!(read("#! edition 1\n"), Ok(Edition::FIRST..=Edition::FIRST));
    assert_eq!(
        read("#! editions 1 3\n"),
        Ok(Edition::FIRST..=Edition::PROBE)
    );
    assert_eq!(
        read("#! editions 2 1\n"),
        Ok(Edition::PROBE..=Edition::FIRST)
    );
    let unread = || Err(vec![("E0727", vec!["the error is `E0731`".to_owned()])]);
    assert_eq!(read("#! edition 3\n"), unread());
    assert_eq!(read("#! editions 3 3\n"), unread());
    for invalid in [
        "#! editions 1\n",
        "#! editions 01 2\n",
        "#! editions 1 2\n#! editions 1 2\n",
    ] {
        let codes = read(invalid).expect_err("the directive is refused");
        assert!(codes.iter().all(|(code, _)| *code == "E0727"), "{invalid}");
    }
}

fn rendering(schema: &str) -> crate::Checked {
    let loader = crate::MemoryLoader::new().with_file("app/in.stav", "");
    let mut host = crate::Host::new(loader);
    host.prelude.push(crate::Source::new("schema.stav", schema));
    let root = crate::RootSpec::new(
        "Root",
        vec!["app/in.stav".into()],
        vec![crate::ImportRoot::new("app")],
    );
    crate::check(&host, &root).expect("the schema checks")
}

fn reread(schema: &str, text: &str) -> crate::Value {
    let loader = crate::MemoryLoader::new().with_file("app/out.stav", text);
    let mut host = crate::Host::new(loader);
    host.prelude.push(crate::Source::new("schema.stav", schema));
    let root = crate::RootSpec::new(
        "Root",
        vec!["app/out.stav".into()],
        vec![crate::ImportRoot::new("app")],
    );
    crate::check(&host, &root)
        .and_then(|checked| checked.eval(&crate::Limits::default()))
        .unwrap_or_else(|errors| panic!("the written text evaluates: {errors}"))
        .value()
        .clone()
}

#[test]
fn the_renderer_writes_the_text_of_the_requested_edition() {
    let schema = "struct S { probe: Int }\nstruct Root { probe: Int, s: S }\n";
    let checked = rendering(schema);
    let s = crate::Value::Struct {
        name: "S".into(),
        fields: vec![("probe".into(), crate::Value::Int(2))],
    };
    let value = crate::Value::Struct {
        name: "Root".into(),
        fields: vec![
            ("probe".into(), crate::Value::Int(1)),
            ("s".into(), s.clone()),
        ],
    };
    let dest = std::path::Path::new("app/out.stav");
    let limits = crate::Limits::default();
    for (edition, data, source) in [
        (
            Edition::FIRST,
            "probe = 1\ns     = exact({ probe = 2 })\n",
            "probe = 1\ns { probe = 2 }\n",
        ),
        (
            Edition::PROBE,
            "#! edition 2\n\"probe\" = 1\ns       = exact({ \"probe\" = 2 })\n",
            "#! edition 2\n\"probe\" = 1\ns { \"probe\" = 2 }\n",
        ),
    ] {
        let written = checked
            .render_stav(dest, &value, &limits, edition)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(written, data);
        assert_eq!(reread(schema, &written), value);
        let written = checked
            .render_stav_source(dest, &value, &limits, edition)
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(written, source);
        assert_eq!(reread(schema, &written), value);
        assert_eq!(edition_of(&written), edition);
    }
    let path = crate::AttrPath::new(["s"]);
    assert_eq!(
        checked
            .render_stav_at(dest, &path, &s, Edition::FIRST)
            .as_deref(),
        Ok("{probe = 2}")
    );
    assert_eq!(
        checked
            .render_stav_at(dest, &path, &s, Edition::PROBE)
            .as_deref(),
        Ok("{\"probe\" = 2}")
    );
    let path = crate::AttrPath::new(["probe"]);
    assert_eq!(
        checked
            .render_stav_at(dest, &path, &crate::Value::Int(1), Edition::PROBE)
            .as_deref(),
        Ok("1")
    );
}

fn edition_of(text: &str) -> Edition {
    edition(text).expect("the written text declares a readable edition")
}

#[test]
fn the_renderer_refuses_names_that_the_edition_reserves_and_cannot_quote() {
    let dest = std::path::Path::new("app/out.stav");
    let limits = crate::Limits::default();
    let refused = |schema: &str, value: crate::Value| {
        let checked = rendering(schema);
        let first = checked.render_stav(dest, &value, &limits, Edition::FIRST);
        assert!(first.is_ok(), "{schema}: {first:?}");
        for result in [
            checked.render_stav(dest, &value, &limits, Edition::PROBE),
            checked.render_stav_source(dest, &value, &limits, Edition::PROBE),
        ] {
            let errors = result.expect_err("the name cannot be written");
            let codes: Vec<_> = errors.iter().map(|d| d.diagnostic.code).collect();
            assert_eq!(codes, ["E0807"], "{schema}: {errors}");
        }
    };
    let root = |field: &str, value| crate::Value::Struct {
        name: "Root".into(),
        fields: vec![(field.into(), value)],
    };
    refused(
        "type Mode = probe | other\nstruct Root { mode: Mode }\n",
        root(
            "mode",
            crate::Value::Variant {
                ty: "Mode".into(),
                name: "probe".into(),
                fields: None,
            },
        ),
    );
    refused(
        "type Mode = on(probe: Int) | off\nstruct Root { mode: Mode }\n",
        root(
            "mode",
            crate::Value::Variant {
                ty: "Mode".into(),
                name: "on".into(),
                fields: Some(vec![("probe".into(), crate::Value::Int(1))]),
            },
        ),
    );
    let checked = rendering("type Mode = probe | other\nstruct Root { mode: Mode }\n");
    let variant = crate::Value::Variant {
        ty: "Mode".into(),
        name: "probe".into(),
        fields: None,
    };
    let errors = checked
        .render_stav_at(
            dest,
            &crate::AttrPath::new(["mode"]),
            &variant,
            Edition::PROBE,
        )
        .expect_err("the variant cannot be written");
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0807");
}

#[test]
fn a_statement_payload_quotes_a_reserved_field_name() {
    let dest = std::path::Path::new("app/out.stav");
    let limits = crate::Limits::default();
    let root = |arg| crate::Value::Struct {
        name: "Root".into(),
        fields: vec![(
            "mode".into(),
            crate::Value::Variant {
                ty: "Mode".into(),
                name: "on".into(),
                fields: Some(vec![("probe".into(), arg)]),
            },
        )],
    };
    let schema = "type Mode = on(probe: Int) | off\nstruct Root { mode: Mode block md }\n";
    let value = root(crate::Value::Int(1));
    let checked = rendering(schema);
    let written = checked
        .render_stav_source(dest, &value, &limits, Edition::PROBE)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(written, "#! edition 2\nmd on { \"probe\" = 1 }\n");
    assert_eq!(reread(schema, &written), value);
    assert_eq!(
        checked
            .render_stav_source(dest, &value, &limits, Edition::FIRST)
            .as_deref(),
        Ok("md on { probe = 1 }\n")
    );

    let schema = "struct P { n: Int }\ntype Mode = on(probe: P) | off\nstruct Root { mode: Mode block md }\n";
    let value = root(crate::Value::Struct {
        name: "P".into(),
        fields: vec![("n".into(), crate::Value::Int(1))],
    });
    let checked = rendering(schema);
    assert_eq!(
        checked
            .render_stav_source(dest, &value, &limits, Edition::FIRST)
            .as_deref(),
        Ok("md on { probe { n = 1 } }\n")
    );
    let errors = checked
        .render_stav_source(dest, &value, &limits, Edition::PROBE)
        .expect_err("a nested block cannot start with a reserved name");
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0807");
}

#[test]
fn the_source_intent_quotes_labels_and_refuses_reserved_block_heads() {
    let dest = std::path::Path::new("app/out.stav");
    let limits = crate::Limits::default();
    let unit = |n| crate::Value::Struct {
        name: "Unit".into(),
        fields: vec![("n".into(), crate::Value::Int(n))],
    };
    let schema = "struct Unit { n: Int }\nstruct Root { units: Map<Str, Unit> = {} block unit }\n";
    let value = crate::Value::Struct {
        name: "Root".into(),
        fields: vec![(
            "units".into(),
            crate::Value::Map(vec![("probe".into(), unit(1))]),
        )],
    };
    let checked = rendering(schema);
    let written = checked
        .render_stav_source(dest, &value, &limits, Edition::PROBE)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(written, "#! edition 2\nunit \"probe\" { n = 1 }\n");
    assert_eq!(reread(schema, &written), value);
    assert_eq!(
        checked
            .render_stav_source(dest, &value, &limits, Edition::FIRST)
            .as_deref(),
        Ok("unit probe { n = 1 }\n")
    );

    let schema = "struct Unit { n: Int }\nstruct Root { probe: Unit }\n";
    let value = crate::Value::Struct {
        name: "Root".into(),
        fields: vec![("probe".into(), unit(1))],
    };
    let checked = rendering(schema);
    assert_eq!(
        checked
            .render_stav_source(dest, &value, &limits, Edition::FIRST)
            .as_deref(),
        Ok("probe { n = 1 }\n")
    );
    let errors = checked
        .render_stav_source(dest, &value, &limits, Edition::PROBE)
        .expect_err("a block cannot start with a reserved name");
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0807");
}

#[test]
fn the_renderer_refuses_an_edition_that_the_root_does_not_accept() {
    let loader = crate::MemoryLoader::new().with_file("app/in.stav", "");
    let mut host = crate::Host::new(loader);
    host.prelude.push(crate::Source::new(
        "schema.stav",
        "struct Root { n: Int }\n",
    ));
    let mut root = crate::RootSpec::new(
        "Root",
        vec!["app/in.stav".into()],
        vec![crate::ImportRoot::new("app")],
    );
    root.editions = Edition::FIRST..=Edition::FIRST;
    let checked = crate::check(&host, &root).expect("the schema checks");
    let value = crate::Value::Struct {
        name: "Root".into(),
        fields: vec![("n".into(), crate::Value::Int(1))],
    };
    let dest = std::path::Path::new("app/out.stav");
    let limits = crate::Limits::default();
    let errors = checked
        .render_stav(dest, &value, &limits, Edition::PROBE)
        .expect_err("the root refuses the edition");
    assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0732");
    assert!(
        checked
            .render_stav(dest, &value, &limits, Edition::FIRST)
            .is_ok()
    );
}

#[test]
fn the_renderer_writes_reserved_symbol_words_another_way() {
    let dest = std::path::Path::new("app/out.stav");
    let limits = crate::Limits::default();
    let value = crate::Value::Struct {
        name: "Root".into(),
        fields: vec![(
            "t".into(),
            crate::Value::Symbol {
                ty: "Token".into(),
                text: "probe".into(),
            },
        )],
    };
    let program = |strings: bool, constructor: &str, entry: &str, text: &str| {
        let loader = crate::MemoryLoader::new().with_file(entry, text);
        let mut host = crate::Host::new(loader);
        host.prelude.push(crate::Source::new(
            "schema.stav",
            "struct Root { t: Token }\n",
        ));
        host.symbols.push(crate::SymbolType {
            name: "Token".into(),
            constructor: constructor.into(),
            words: true,
            strings,
            parse: |s| Ok(s.to_owned()),
            values: Vec::new(),
            complete: false,
            values_from: None,
        });
        let root = crate::RootSpec::new(
            "Root",
            vec![entry.into()],
            vec![crate::ImportRoot::new("app")],
        );
        crate::check(&host, &root)
    };
    for (strings, constructor, expected) in [
        (true, "token", Some("#! edition 2\nt = \"probe\"\n")),
        (false, "token", Some("#! edition 2\nt = token(\"probe\")\n")),
        (false, "probe", None),
    ] {
        let checked = program(strings, constructor, "app/in.stav", "").expect("the schema checks");
        assert_eq!(
            checked
                .render_stav(dest, &value, &limits, Edition::FIRST)
                .as_deref(),
            Ok("t = probe\n")
        );
        let written = checked.render_stav(dest, &value, &limits, Edition::PROBE);
        match expected {
            Some(expected) => {
                let written = written.unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(written, expected);
                let reread = program(strings, constructor, "app/out.stav", &written)
                    .and_then(|c| c.eval(&limits))
                    .unwrap_or_else(|e| panic!("{e}"));
                assert_eq!(reread.value(), &value);
            }
            None => {
                let errors = written.expect_err("the constructor cannot be called");
                assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0807");
            }
        }
    }
}
