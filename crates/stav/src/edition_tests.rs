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
