//! Runs `stav lsp` with framed messages on standard input.

mod support;

use support::{fixture, stav};

fn framed(messages: &[&str]) -> String {
    messages
        .iter()
        .map(|body| format!("Content-Length: {}\r\n\r\n{body}", body.len()))
        .collect()
}

const INITIALIZE: &str =
    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#;
const SHUTDOWN: &str = r#"{"jsonrpc":"2.0","id":2,"method":"shutdown"}"#;
const EXIT: &str = r#"{"jsonrpc":"2.0","method":"exit"}"#;

#[test]
fn lsp_exits_cleanly_after_a_shutdown() {
    let dir = fixture("lsp_exits_cleanly_after_a_shutdown", &[]);
    let transcript = stav(&dir, &["lsp"], &framed(&[INITIALIZE, SHUTDOWN, EXIT]));
    assert!(transcript.starts_with("status: 0\n"), "{transcript}");
    assert!(
        transcript.contains(r#""hoverProvider":true"#),
        "{transcript}"
    );
    assert!(
        transcript.contains(r#""id":2,"jsonrpc":"2.0","result":null"#),
        "{transcript}"
    );
}

#[test]
fn lsp_fails_when_the_editor_exits_without_a_shutdown() {
    let dir = fixture("lsp_fails_when_the_editor_exits_without_a_shutdown", &[]);
    let transcript = stav(&dir, &["lsp"], &framed(&[INITIALIZE, EXIT]));
    assert!(transcript.starts_with("status: 1\n"), "{transcript}");
}
