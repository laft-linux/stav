//! Checks diagnostics from commands that display byte values.

mod support;

use support::{fixture, stav};

const CONFIG: &str = r#"struct Packet { payload: Bytes }
struct Root { groups: Map<Str, List<Packet>>, count: Int = 1 }
groups = { "a.b" = [Packet { payload = b"\xff" }] }
"#;

fn assert_refusal(output: &str, path: &str) {
    let stderr = output
        .strip_prefix("status: 1\n--- stdout\n--- stderr\n")
        .unwrap_or_else(|| panic!("expected failure with empty stdout:\n{output}"));
    assert!(
        stderr
            .lines()
            .any(|line| line.contains(path) && line.contains("Bytes")),
        "{stderr}"
    );
}

#[test]
fn eval_and_why_report_the_full_path_of_nested_bytes() {
    let dir = fixture("nested_bytes_in_config", &[("main.stav", CONFIG)]);
    for args in [
        vec!["eval", "--canonical", "main.stav"],
        vec!["eval", "--canonical", "--path", "groups", "main.stav"],
        vec!["eval", "-o", "json", "main.stav"],
        vec!["eval", "-o", "toml", "main.stav"],
        vec!["eval", "-o", "yaml", "main.stav"],
        vec!["why", "main.stav", "groups"],
    ] {
        let output = stav(&dir, &args, "");
        assert_refusal(&output, r#"`groups."a.b".0.payload`"#);
        assert!(output.contains("E0804"), "{output}");
        assert!(output.contains("main.stav:3:"), "{output}");
    }
    assert_eq!(
        stav(
            &dir,
            &["eval", "--canonical", "--path", "count", "main.stav"],
            ""
        ),
        "status: 0\n--- stdout\n1\n--- stderr\n"
    );
}

#[test]
fn renamed_byte_fields_report_the_contributing_line() {
    let source = r#"struct Root { packet: Packet as "Packet.Key" }
struct Packet { payload: Bytes as "Content.Raw" }
packet.payload = b"hello"
"#;
    let dir = fixture("renamed_byte_field", &[("main.stav", source)]);
    for args in [
        vec!["eval", "main.stav"],
        vec!["eval", "--canonical", "main.stav"],
        vec!["eval", "-o", "yaml", "main.stav"],
        vec!["eval", "-o", "toml", "main.stav"],
        vec!["eval", "--path", "packet", "main.stav"],
        vec!["eval", "--canonical", "--path", "packet", "main.stav"],
        vec!["why", "main.stav", "packet"],
    ] {
        let output = stav(&dir, &args, "");
        let path = if args.contains(&"packet") {
            r#"`packet."Content.Raw"`"#
        } else {
            r#"`"Packet.Key"."Content.Raw"`"#
        };
        assert_refusal(&output, path);
        assert!(output.contains("E0804"), "{output}");
        assert!(output.contains("main.stav:3:"), "{output}");
    }
}

#[test]
fn a_rendered_key_matching_another_field_points_to_the_bytes() {
    let source = r#"struct Packet { payload: Bytes as "label", label: Str as "text" }
type Reply = done(group: Map<Str, List<Packet>>)
struct Root { reply: Reply }
reply = Reply.done(group = { "a.b" = [Packet {
    label = "decoy"
    payload = b"hello"
}] })
"#;
    let dir = fixture("colliding_rendered_byte_key", &[("main.stav", source)]);
    for selection in ["reply", "reply.done", r#"reply.done.group."a.b".0"#] {
        for args in [
            &["eval", "--path", selection, "main.stav"][..],
            &["eval", "--canonical", "--path", selection, "main.stav"],
        ] {
            let output = stav(&dir, args, "");
            assert_refusal(&output, r#"`reply.done.group."a.b".0.label`"#);
            assert!(output.contains("main.stav:6:"), "{output}");
        }
    }
}

#[test]
fn call_reports_nested_bytes_in_results_and_unexpected_fixture_replies() {
    let lib = r#"struct Packet { payload: Bytes }
type Reply = done(result: List<Packet>) | pending
fn read() -> List<Packet> = [Packet { payload = b"x" }]
fn finish() -> Reply = Reply.done(read())
"#;
    let dir = fixture(
        "nested_bytes_in_call",
        &[("lib.stav", lib), ("empty.json", "[]")],
    );
    for args in [
        vec!["call", "lib.stav", "read"],
        vec!["call", "--fixture", "empty.json", "lib.stav", "read"],
        vec!["call", "--fixture", "empty.json", "lib.stav", "finish"],
    ] {
        let output = stav(&dir, &args, "");
        assert_refusal(&output, "`0.payload`");
    }
}

#[test]
fn repl_reports_nested_bytes_and_keeps_the_binding() {
    let dir = fixture("nested_bytes_in_repl", &[]);
    for format in ["json", "toml", "yaml"] {
        let output = stav(
            &dir,
            &["repl", "-o", format],
            "let packet = { payload = b\"x\" }\npacket\n",
        );
        assert_refusal(&output, "`payload`");
        assert_eq!(
            output
                .lines()
                .filter(|line| line.contains("`payload`") && line.contains("Bytes"))
                .count(),
            2,
            "{output}"
        );
    }
}
