//! Runs `stav lsp` with framed messages on standard input.

mod support;

use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use support::{fixture, stav};

/// Returns the URI of a file, with every byte escaped that a path in a URI
/// cannot hold.
fn file_uri(path: &Path) -> String {
    let mut uri = "file://".to_owned();
    for byte in path.to_str().expect("a UTF-8 path").bytes() {
        match byte {
            b'/' | b'-' | b'.' | b'_' | b'~' => uri.push(char::from(byte)),
            byte if byte.is_ascii_alphanumeric() => uri.push(char::from(byte)),
            byte => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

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

#[test]
fn lsp_ends_when_its_input_is_closed_without_an_exit() {
    let mut server = Command::new(env!("CARGO_BIN_EXE_stav"))
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("the server starts");
    let mut input = server.stdin.take().expect("a pipe");
    std::io::Write::write_all(&mut input, framed(&[INITIALIZE]).as_bytes())
        .expect("the message is sent");
    drop(input);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = server.try_wait().expect("the server can be asked") {
            break Some(status);
        }
        if Instant::now() > deadline {
            server.kill().expect("the server is stopped");
            server.wait().expect("the server ends");
            break None;
        }
        thread::sleep(Duration::from_millis(10));
    };
    let status = status.expect("the server ends by itself");
    assert_eq!(status.code(), Some(1));
}

#[test]
fn a_relative_interface_needs_no_user_directory() {
    let dir = fixture(
        "a_relative_interface_needs_no_user_directory",
        &[
            (
                "app.stav",
                "#! interface 1 stav 0.6.0\n#! root Config\nstruct Config { port: Int where 1..=65535 }\n",
            ),
            ("good.stav", "#! host ./app.stav\nport = 80\n"),
            ("bad.stav", "#! host ./app.stav\nport = 0\n"),
            ("name.stav", "#! host app\nport = 80\n"),
            (
                "url.stav",
                "#! host https://example.com/app.stav\nport = 80\n",
            ),
        ],
    );
    let command = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stav"));
        command.args(args).current_dir(&dir);
        for name in ["HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "XDG_DATA_DIRS"] {
            command.env_remove(name);
        }
        command
    };
    for (entry, status, shown) in [
        ("good.stav", 0, ""),
        ("bad.stav", 1, "E0803"),
        ("name.stav", 1, "no data or cache directory is known"),
        ("url.stav", 1, "no data or cache directory is known"),
    ] {
        let output = command(&["check", entry]).output().expect("stav runs");
        let errors = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(status), "{entry}: {errors}");
        assert!(errors.contains(shown), "{entry}: {errors}");
    }

    let uri = file_uri(&dir.join("good.stav"));
    let open = json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {"textDocument": {
            "uri": uri,
            "version": 1,
            "text": "#! host ./app.stav\nport = 80\n",
        }},
    });
    let hover = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "textDocument/hover",
        "params": {"textDocument": {"uri": uri}, "position": {"line": 1, "character": 1}},
    });
    let (open, hover) = (open.to_string(), hover.to_string());
    let mut server = command(&["lsp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("the server starts");
    let input = framed(&[INITIALIZE, &open, &hover, SHUTDOWN, EXIT]);
    std::io::Write::write_all(&mut server.stdin.take().expect("a pipe"), input.as_bytes())
        .expect("the messages are sent");
    let output = server.wait_with_output().expect("the server exits");
    let transcript = String::from_utf8_lossy(&output.stdout);
    assert!(transcript.contains("port: Int"), "{transcript}");
}
