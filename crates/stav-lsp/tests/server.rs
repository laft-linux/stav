//! The language server driven through its messages, as an editor drives
//! it.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};
use stav_lsp::{Options, Server};

const LIB: &str = "## Adds two numbers.\nfn add(a: Int, b: Int) -> Int = a + b\n\nlet base = 10\n";

/// A directory of its own for one test, removed when the test ends.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "stav-lsp-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("the directory is created");
        Self(path.canonicalize().expect("the directory exists"))
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).expect("the file is written");
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn uri(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    match path.starts_with('/') {
        true => format!("file://{path}"),
        false => format!("file:///{path}"),
    }
}

fn initialized(capabilities: Value) -> Server {
    let mut server = Server::new(Options::default());
    let replies = request(
        &mut server,
        "initialize",
        json!({"capabilities": capabilities}),
    );
    assert!(replies["capabilities"].is_object());
    server
}

fn request(server: &mut Server, method: &str, params: Value) -> Value {
    let replies =
        server.handle(&json!({"jsonrpc": "2.0", "id": 7, "method": method, "params": params}));
    assert_eq!(replies.len(), 1, "one response to {method}");
    assert_eq!(replies[0]["id"], 7);
    replies[0]["result"].clone()
}

fn notify(server: &mut Server, method: &str, params: Value) {
    let replies = server.handle(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    assert!(replies.is_empty(), "a notification gets no response");
}

fn open(server: &mut Server, path: &Path, text: &str) {
    notify(
        server,
        "textDocument/didOpen",
        json!({"textDocument": {"uri": uri(path), "languageId": "stav", "version": 1, "text": text}}),
    );
}

/// Returns the line and character of the first `needle` in `text`, in
/// UTF-16 code units.
fn position(text: &str, needle: &str) -> Value {
    let offset = text.find(needle).expect("the needle occurs");
    let line = text[..offset].matches('\n').count();
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let character: usize = text[start..offset].chars().map(char::len_utf16).sum();
    json!({"line": line, "character": character})
}

fn at(path: &Path, text: &str, needle: &str) -> Value {
    json!({"textDocument": {"uri": uri(path)}, "position": position(text, needle)})
}

#[test]
fn initialize_announces_the_features_and_negotiates_utf8() {
    let mut server = Server::new(Options::default());
    let result = request(&mut server, "initialize", json!({"capabilities": {}}));
    let capabilities = &result["capabilities"];
    assert_eq!(capabilities["positionEncoding"], "utf-16");
    for feature in [
        "hoverProvider",
        "definitionProvider",
        "documentFormattingProvider",
        "documentSymbolProvider",
    ] {
        assert_eq!(capabilities[feature], true, "{feature}");
    }
    assert_eq!(
        capabilities["completionProvider"]["triggerCharacters"],
        json!(["."])
    );
    let mut server = Server::new(Options::default());
    let result = request(
        &mut server,
        "initialize",
        json!({"capabilities": {"general": {"positionEncodings": ["utf-8", "utf-16"]}}}),
    );
    assert_eq!(result["capabilities"]["positionEncoding"], "utf-8");
}

#[test]
fn diagnostics_are_published_for_a_changed_document() {
    let dir = Dir::new();
    let text = "struct Root { port: Int = \"443\" }\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    assert!(server.has_stale_diagnostics());
    let published = server.diagnostics();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["method"], "textDocument/publishDiagnostics");
    let items = &published[0]["params"]["diagnostics"];
    assert_eq!(items[0]["code"], "E0401");
    assert_eq!(items[0]["severity"], 1);
    assert_eq!(items[0]["range"]["start"], position(text, "\"443\""));
    assert!(!server.has_stale_diagnostics());
    let fixed = "struct Root { port: Int = 443 }\n";
    notify(
        &mut server,
        "textDocument/didChange",
        json!({"textDocument": {"uri": uri(&path), "version": 2}, "contentChanges": [{"text": fixed}]}),
    );
    let published = server.diagnostics();
    assert_eq!(published[0]["params"]["diagnostics"], json!([]));
}

#[test]
fn an_evaluation_error_of_a_configuration_is_a_diagnostic() {
    let dir = Dir::new();
    let text = "struct Root { n: Int = 1 / 0 }\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    let items = server.diagnostics()[0]["params"]["diagnostics"].clone();
    assert!(
        items
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["severity"] == 1)),
        "{items}"
    );
}

#[test]
fn hover_shows_the_declaration_and_its_doc() {
    let dir = Dir::new();
    dir.file("lib.stav", LIB);
    let text = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.add(1, 2) }\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    let hover = request(&mut server, "textDocument/hover", at(&path, text, "add(1"));
    assert_eq!(hover["contents"]["kind"], "markdown");
    assert_eq!(
        hover["contents"]["value"],
        "```stav\nfn add(a: Int, b: Int) -> Int\n```\n\nAdds two numbers."
    );
}

#[test]
fn definition_jumps_into_the_imported_file() {
    let dir = Dir::new();
    let lib = dir.file("lib.stav", LIB);
    let text = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.base }\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    let found = request(
        &mut server,
        "textDocument/definition",
        at(&path, text, "base }"),
    );
    assert_eq!(found["uri"], uri(&lib));
    assert_eq!(found["range"]["start"], position(LIB, "base ="));
}

#[test]
fn completion_reads_the_unsaved_text_of_the_editor() {
    let dir = Dir::new();
    dir.file("lib.stav", LIB);
    let path = dir.file("main.stav", "struct Root { n: Int = 1 }\n");
    let mut server = initialized(json!({}));
    open(&mut server, &path, "struct Root { n: Int = 1 }\n");
    let typed = "import \"./lib.stav\" as lib\nstruct Root { n: Int = 1 }\nlet x = lib.\n";
    notify(
        &mut server,
        "textDocument/didChange",
        json!({"textDocument": {"uri": uri(&path), "version": 2}, "contentChanges": [{"text": typed}]}),
    );
    let mut params = at(&path, typed, "\n");
    params["position"] = json!({"line": 2, "character": 12});
    let found = request(&mut server, "textDocument/completion", params);
    let items = found["items"].as_array().expect("a list of items");
    let add = items
        .iter()
        .find(|item| item["label"] == "add")
        .expect("`add` is offered");
    assert_eq!(add["kind"], 3);
    assert_eq!(add["detail"], "fn add(a: Int, b: Int) -> Int");
    assert_eq!(add["documentation"]["value"], "Adds two numbers.");
}

#[test]
fn an_open_document_is_read_by_the_files_that_import_it() {
    let dir = Dir::new();
    let lib = dir.file("lib.stav", LIB);
    let text = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.twice(2) }\n";
    let main = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &main, text);
    open(
        &mut server,
        &lib,
        &format!("{LIB}fn twice(x: Int) -> Int = x * 2\n"),
    );
    let published = server.diagnostics();
    let of_main = published
        .iter()
        .find(|message| message["params"]["uri"] == uri(&main))
        .expect("the entry has diagnostics");
    assert_eq!(of_main["params"]["diagnostics"], json!([]));
}

#[test]
fn hover_counts_utf16_positions() {
    let dir = Dir::new();
    let text =
        "struct Root {\n  s: Str = \"😀\"\n  n: Int = 1\n}\nlet m = \"😀\" ++ \"x\"\nlet k = m\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    let hover = request(&mut server, "textDocument/hover", at(&path, text, "m\n"));
    assert_eq!(hover["contents"]["value"], "```stav\nlet m: Str\n```");
}

#[test]
fn formatting_replaces_the_document_with_its_canonical_layout() {
    let dir = Dir::new();
    let text = "struct Root {  n: Int=1 }\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    let params = json!({"textDocument": {"uri": uri(&path)}, "options": {"tabSize": 2, "insertSpaces": true}});
    let edits = request(&mut server, "textDocument/formatting", params.clone());
    assert_eq!(edits[0]["newText"], "struct Root { n: Int = 1 }\n");
    assert_eq!(
        edits[0]["range"]["start"],
        json!({"line": 0, "character": 0})
    );
    open(&mut server, &path, "struct Root {{\n");
    assert_eq!(
        request(&mut server, "textDocument/formatting", params),
        json!([])
    );
}

#[test]
fn the_outline_lists_declarations_and_their_members() {
    let dir = Dir::new();
    let text = "import \"./lib.stav\" as lib\ntype Level = debug | info\n\
                struct Root {\n  level: Level = info\n  n: Int = 1\n}\nfn f() -> Int = 1\nlet g = 2\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    let symbols = request(
        &mut server,
        "textDocument/documentSymbol",
        json!({"textDocument": {"uri": uri(&path)}}),
    );
    let names: Vec<&str> = symbols
        .as_array()
        .expect("a list")
        .iter()
        .map(|s| s["name"].as_str().expect("a name"))
        .collect();
    assert_eq!(names, ["lib", "Level", "Root", "f", "g"]);
    let fields: Vec<&Value> = symbols[2]["children"]
        .as_array()
        .expect("fields")
        .iter()
        .map(|f| &f["name"])
        .collect();
    assert_eq!(fields, [&json!("level"), &json!("n")]);
    let variants = symbols[1]["children"].as_array().expect("variants").len();
    assert_eq!(variants, 2);
}

#[test]
fn an_unknown_request_is_an_error_and_shutdown_comes_before_exit() {
    let mut server = initialized(json!({}));
    let replies = server.handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "workspace/unknown"}));
    assert_eq!(replies[0]["error"]["code"], -32601);
    assert!(!server.is_shut_down());
    assert_eq!(request(&mut server, "shutdown", Value::Null), Value::Null);
    assert!(server.is_shut_down());
}

/// An editor connected to a server that runs on its own thread, over a
/// pipe in each direction.
struct Editor {
    input: io::PipeWriter,
    replies: mpsc::Receiver<Value>,
    server: thread::JoinHandle<io::Result<bool>>,
}

impl Editor {
    fn start() -> Self {
        let (server_input, input) = io::pipe().expect("a pipe to the server");
        let (output, server_output) = io::pipe().expect("a pipe from the server");
        let server = thread::spawn(move || {
            stav_lsp::run(
                BufReader::new(server_input),
                server_output,
                Options::default(),
            )
        });
        let (sender, replies) = mpsc::channel();
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            while let Some(message) = read_frame(&mut output) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            input,
            replies,
            server,
        }
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        self.raw(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes());
    }

    fn raw(&mut self, bytes: &[u8]) {
        self.input.write_all(bytes).expect("the message is sent");
    }

    /// Returns the next message from the server, failing the test when none
    /// arrives within ten seconds.
    fn receive(&self) -> Value {
        self.replies
            .recv_timeout(Duration::from_secs(10))
            .expect("the server answers within ten seconds")
    }

    /// Shuts the server down and returns whether it exited cleanly.
    fn finish(mut self, id: i64) -> bool {
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": "shutdown"}));
        assert_eq!(self.receive()["id"], id);
        self.send(&json!({"jsonrpc": "2.0", "method": "exit"}));
        self.server
            .join()
            .expect("the server thread ends")
            .expect("the output is written")
    }
}

fn read_frame(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn did_open(path: &Path, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri(path), "languageId": "stav", "version": 1, "text": text}}})
}

fn did_change(path: &Path, version: i64, text: &str) -> Value {
    json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {"textDocument": {"uri": uri(path), "version": version}, "contentChanges": [{"text": text}]}})
}

#[test]
fn the_server_runs_over_framed_streams_and_publishes_after_a_pause() {
    let dir = Dir::new();
    let text = "struct Root { port: Int = \"443\" }\n";
    let path = dir.file("main.stav", text);
    let mut editor = Editor::start();
    editor.send(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
    );
    assert_eq!(editor.receive()["id"], 1);
    editor.send(&did_open(&path, text));
    let published = editor.receive();
    assert_eq!(published["method"], "textDocument/publishDiagnostics");
    assert_eq!(published["params"]["diagnostics"][0]["code"], "E0401");
    editor.raw(b"Content-Length: 3\r\n\r\n{x}");
    assert_eq!(editor.receive()["error"]["code"], -32700);
    assert!(editor.finish(2));
}

#[test]
fn a_bad_frame_is_reported_and_the_next_one_is_answered() {
    let mut editor = Editor::start();
    editor.raw(b"Content-Length: abc\r\n\r\n{}\r\n");
    editor.send(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
    );
    let error = editor.receive();
    assert_eq!(error["error"]["code"], -32700);
    assert_eq!(
        error["error"]["message"],
        "the Content-Length header is not a number"
    );
    assert_eq!(editor.receive()["id"], 1);
    assert!(editor.finish(2));
}

#[test]
fn changes_in_quick_succession_are_published_once() {
    let dir = Dir::new();
    let path = dir.file("main.stav", "struct Root { n: Int = 1 }\n");
    let mut editor = Editor::start();
    editor.send(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
    );
    assert_eq!(editor.receive()["id"], 1);
    editor.send(&did_open(&path, "struct Root { n: Int = 1 }\n"));
    for version in 2..6 {
        editor.send(&did_change(
            &path,
            version,
            &format!("struct Root {{ n: Int = \"{version}\" }}\n"),
        ));
    }
    let published = editor.receive();
    assert_eq!(published["method"], "textDocument/publishDiagnostics");
    assert_eq!(published["params"]["diagnostics"][0]["code"], "E0401");
    assert!(
        editor.finish(2),
        "no second publication came before the shutdown"
    );
}

fn published(server: &mut Server, path: &Path) -> Value {
    server
        .diagnostics()
        .into_iter()
        .find(|message| message["params"]["uri"] == uri(path))
        .map(|message| message["params"]["diagnostics"].clone())
        .expect("the document has diagnostics")
}

#[test]
fn a_part_file_is_checked_through_the_entry_that_includes_it() {
    let dir = Dir::new();
    dir.file(
        "main.stav",
        "struct Root {\n  port: Int = 1\n  name: Str = \"\"\n}\ninclude \"./parts/net.stav\"\n",
    );
    fs::create_dir(dir.0.join("parts")).expect("created");
    let text = "port = \"x\"\nname = \"y\"\n";
    let part = dir.file("parts/net.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &part, text);
    let items = published(&mut server, &part);
    let codes: Vec<&Value> = items
        .as_array()
        .expect("a list")
        .iter()
        .map(|i| &i["code"])
        .collect();
    assert_eq!(codes, [&json!("E0401")], "{items}");
    let typing = "port = 2\nna\n";
    notify(
        &mut server,
        "textDocument/didChange",
        json!({"textDocument": {"uri": uri(&part), "version": 2}, "contentChanges": [{"text": typing}]}),
    );
    let mut params = at(&part, typing, "na");
    params["position"]["character"] = json!(2);
    let found = request(&mut server, "textDocument/completion", params);
    let labels: Vec<&Value> = found["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|i| &i["label"])
        .collect();
    assert!(labels.contains(&&json!("name")), "{labels:?}");
}

#[test]
fn a_part_file_that_no_entry_includes_gets_a_note_instead_of_errors() {
    let dir = Dir::new();
    let text = "port = 2\nname = \"y\"\n";
    let part = dir.file("net.stav", text);
    fs::create_dir(dir.0.join(".jj")).expect("created");
    let mut server = initialized(json!({}));
    open(&mut server, &part, text);
    let items = published(&mut server, &part);
    assert_eq!(items.as_array().map(Vec::len), Some(1), "{items}");
    assert_eq!(items[0]["severity"], 3);
}

#[test]
fn an_error_in_an_imported_file_is_shown_at_the_import() {
    let dir = Dir::new();
    let lib = dir.file("lib.stav", "let x: Int = \"s\"\n");
    let text = "import \"./other.stav\" as other\nimport \"./lib.stav\" as lib\nstruct Root { n: Int = 1 }\n";
    dir.file("other.stav", "let y = 1\n");
    let main = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &main, text);
    let items = published(&mut server, &main);
    assert_eq!(items.as_array().map(Vec::len), Some(1), "{items}");
    assert_eq!(items[0]["range"]["start"], position(text, "import \"./lib"));
    assert!(
        items[0]["message"]
            .as_str()
            .is_some_and(|m| m.contains("`lib.stav` has an error"))
    );
    let related = &items[0]["relatedInformation"][0]["location"];
    assert_eq!(related["uri"], uri(&lib));
}

#[test]
fn semantic_tokens_classify_names_one_line_at_a_time() {
    let dir = Dir::new();
    let text = "type Level = debug | info\nstruct Root {\n  level: Level = info\n  \
                t: Str = \"\"\"\n    é one\n    two\n    \"\"\"\n}\nlevel = debug\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    let legend = request(&mut server, "initialize", json!({"capabilities": {}}))["capabilities"]
        ["semanticTokensProvider"]["legend"]
        .clone();
    let types: Vec<&str> = legend["tokenTypes"]
        .as_array()
        .expect("types")
        .iter()
        .map(|t| t.as_str().expect("a name"))
        .collect();
    open(&mut server, &path, text);
    let result = request(
        &mut server,
        "textDocument/semanticTokens/full",
        json!({"textDocument": {"uri": uri(&path)}}),
    );
    let data: Vec<u64> = result["data"]
        .as_array()
        .expect("data")
        .iter()
        .map(|n| n.as_u64().expect("a number"))
        .collect();
    let lines: Vec<&str> = text.lines().collect();
    let (mut line, mut start) = (0, 0);
    let mut decoded = Vec::new();
    for token in data.chunks(5) {
        if token[0] > 0 {
            (line, start) = (line + token[0] as usize, 0);
        }
        start += token[1] as usize;
        let units: Vec<u16> = lines[line].encode_utf16().collect();
        let word = String::from_utf16(&units[start..start + token[2] as usize]).expect("text");
        decoded.push((line, word, types[token[3] as usize], token[4]));
    }
    let find = |line: usize, word: &str| {
        decoded
            .iter()
            .find(|(l, w, _, _)| *l == line && w == word)
            .map(|(_, _, kind, modifiers)| (*kind, *modifiers))
            .unwrap_or_else(|| panic!("`{word}` on line {line} in {decoded:?}"))
    };
    assert_eq!(find(0, "Level"), ("enum", 1));
    assert_eq!(find(0, "debug"), ("enumMember", 1));
    assert_eq!(find(2, "level"), ("property", 1));
    assert_eq!(find(2, "info"), ("enumMember", 0));
    assert_eq!(find(3, "Str"), ("type", 4));
    assert_eq!(find(4, "é one"), ("string", 0));
    assert_eq!(find(5, "two"), ("string", 0));
    assert_eq!(find(8, "level"), ("property", 0));
    assert!(decoded.iter().all(|(_, word, _, _)| !word.contains('\n')));
}

#[test]
fn semantic_tokens_of_a_long_line_take_linear_time() {
    let dir = Dir::new();
    let items = vec!["1"; 20_000].join(", ");
    let text = format!("struct Root {{ x: List<Int> = [{items}] }}\n");
    let path = dir.file("main.stav", &text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, &text);
    let params = json!({"textDocument": {"uri": uri(&path)}});
    request(
        &mut server,
        "textDocument/semanticTokens/full",
        params.clone(),
    );
    let started = std::time::Instant::now();
    let result = request(&mut server, "textDocument/semanticTokens/full", params);
    assert!(
        result["data"]
            .as_array()
            .is_some_and(|data| data.len() > 100_000)
    );
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "took {:?}",
        started.elapsed()
    );
}

#[test]
fn requests_before_initialize_and_after_shutdown_are_refused() {
    let mut server = Server::new(Options::default());
    let early = server.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "shutdown"}));
    assert_eq!(early[0]["error"]["code"], -32002);
    let dir = Dir::new();
    let path = dir.file("main.stav", "struct Root { n: Int = \"x\" }\n");
    assert!(
        server
            .handle(&did_open(&path, "struct Root { n: Int = \"x\" }\n"))
            .is_empty()
    );
    assert!(
        !server.has_stale_diagnostics(),
        "a notification before initialize is dropped"
    );
    let mut server = initialized(json!({}));
    let no_method = server.handle(&json!({"jsonrpc": "2.0", "id": 2}));
    assert_eq!(no_method[0]["error"]["code"], -32600);
    let response = server.handle(&json!({"jsonrpc": "2.0", "id": "stav/watch", "result": null}));
    assert!(
        response.is_empty(),
        "a response to the server's request is dropped"
    );
    request(&mut server, "shutdown", Value::Null);
    let late = server
        .handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/hover", "params": {}}));
    assert_eq!(late[0]["error"]["code"], -32600);
}

#[test]
fn a_closed_document_gets_empty_diagnostics_and_others_answer_nothing() {
    let dir = Dir::new();
    let text = "struct Root { n: Int = \"x\" }\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    assert_eq!(
        published(&mut server, &path).as_array().map(Vec::len),
        Some(1)
    );
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument": {"uri": uri(&path)}}),
    );
    assert_eq!(published(&mut server, &path), json!([]));
    let hover = request(&mut server, "textDocument/hover", at(&path, text, "n:"));
    assert_eq!(
        hover,
        Value::Null,
        "a document that is not open is not answered"
    );
}

#[test]
fn hover_counts_utf8_positions_when_the_editor_offers_them() {
    let dir = Dir::new();
    let text =
        "import \"./lib.stav\" as lib\nstruct Root { s: Str = \"é\" + toStr(lib.add(1, 2)) }\n";
    dir.file("lib.stav", LIB);
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({"general": {"positionEncodings": ["utf-8"]}}));
    open(&mut server, &path, text);
    let offset = text.find("add(").expect("a call");
    let line_start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let params = json!({"textDocument": {"uri": uri(&path)}, "position": {"line": 1, "character": offset - line_start}});
    let hover = request(&mut server, "textDocument/hover", params);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|v| v.contains("fn add")),
        "{hover}"
    );
}

#[test]
fn a_document_in_a_subdirectory_imports_beside_itself() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("app")).expect("created");
    dir.file("app/lib.stav", LIB);
    let text = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.add(1, 2) }\n";
    let path = dir.file("app/main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    assert_eq!(published(&mut server, &path), json!([]));
}

#[test]
fn warnings_stay_beside_the_errors_of_evaluation() {
    let dir = Dir::new();
    let text = "struct Root { n: Int = 1 / 0 }\n## Attached to nothing.\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    let items = published(&mut server, &path);
    let codes: Vec<&str> = items
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(|item| item["code"].as_str())
        .collect();
    assert!(codes.contains(&"W0101"), "{items}");
    assert!(codes.iter().any(|code| code.starts_with("E06")), "{items}");
}

#[test]
fn an_evaluation_too_long_for_the_editor_is_a_hint_not_an_error() {
    let dir = Dir::new();
    let text = "struct Root { n: Int = 1 }\n\
                n = fold(range(0, 3000), 0, fn(a: Int, i: Int) = \
                a + fold(range(0, 1000), 0, fn(b: Int, j: Int) = b + j))\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    let items = published(&mut server, &path);
    assert_eq!(items.as_array().map(Vec::len), Some(1), "{items}");
    assert_eq!(items[0]["severity"], 3);
    assert!(
        items[0]["message"]
            .as_str()
            .is_some_and(|m| m.contains("stav check"))
    );
}

#[test]
fn a_change_on_disk_is_seen_after_the_editor_reports_it() {
    let dir = Dir::new();
    let lib = dir.file("lib.stav", LIB);
    let text = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.base }\n";
    let path = dir.file("main.stav", text);
    let mut server =
        initialized(json!({"workspace": {"didChangeWatchedFiles": {"dynamicRegistration": true}}}));
    let registration =
        server.handle(&json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
    assert_eq!(registration[0]["method"], "client/registerCapability");
    open(&mut server, &path, text);
    assert_eq!(published(&mut server, &path), json!([]));
    fs::write(&lib, "let base = \"ten\"\n").expect("the library changes");
    notify(
        &mut server,
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": uri(&lib), "type": 2}]}),
    );
    let items = published(&mut server, &path);
    assert_eq!(items[0]["code"], "E0401", "{items}");
    fs::write(&lib, LIB).expect("the library is restored");
    notify(
        &mut server,
        "textDocument/didSave",
        json!({"textDocument": {"uri": uri(&path)}}),
    );
    assert_eq!(published(&mut server, &path), json!([]));
}

#[test]
fn definition_reaches_into_a_package_and_package_errors_have_codes() {
    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("util")).expect("created");
    fs::create_dir_all(dir.0.join("app")).expect("created");
    dir.file("util/stav.pkg", "name = \"util\"\nversion = \"1.0.0\"\n");
    let lib = dir.file("util/lib.stav", LIB);
    dir.file(
        "app/stav.pkg",
        "name = \"app\"\nversion = \"1.0.0\"\n\ndeps.util.path = \"../util\"\n",
    );
    dir.file(
        "app/stav.lock",
        "{\n  \"format\": 1,\n  \"packages\": {\n    \"util\": {\n      \"path\": \"../util\",\n      \"version\": \"1.0.0\"\n    }\n  }\n}\n",
    );
    let text = "import \"pkg/util\" as util\nstruct Root { n: Int = util.add(1, 2) }\n";
    let path = dir.file("app/main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    assert_eq!(published(&mut server, &path), json!([]));
    let found = request(
        &mut server,
        "textDocument/definition",
        at(&path, text, "add("),
    );
    assert_eq!(found["uri"], uri(&lib), "{found}");
    fs::remove_file(dir.0.join("app/stav.lock")).expect("the lock is removed");
    notify(
        &mut server,
        "textDocument/didSave",
        json!({"textDocument": {"uri": uri(&path)}}),
    );
    let items = published(&mut server, &path);
    assert!(
        items[0]["code"]
            .as_str()
            .is_some_and(|c| c.starts_with("E07")),
        "{items}"
    );
}

#[cfg(unix)]
#[test]
fn a_document_open_through_a_link_is_read_by_its_importers() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("real")).expect("created");
    std::os::unix::fs::symlink(dir.0.join("real"), dir.0.join("link")).expect("linked");
    dir.file("real/lib.stav", LIB);
    let edited = format!("{LIB}fn twice(x: Int) -> Int = x * 2\n");
    let mut server = initialized(json!({}));
    open(&mut server, &dir.0.join("link/lib.stav"), &edited);
    let text = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.twice(2) }\n";
    let path = dir.file("real/main.stav", text);
    open(&mut server, &path, text);
    assert_eq!(published(&mut server, &path), json!([]));
}
