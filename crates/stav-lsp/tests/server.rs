//! The language server driven through its messages, as an editor drives
//! it.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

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
    format!("file://{}", path.display())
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

fn send(stream: &mut UnixStream, message: &Value) {
    let body = message.to_string();
    write!(stream, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("the message is sent");
}

fn receive(reader: &mut BufReader<UnixStream>) -> Value {
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("a header line");
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.parse().expect("a length");
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).expect("the body");
    serde_json::from_slice(&body).expect("the body is JSON")
}

#[test]
fn the_server_runs_over_framed_streams_and_publishes_after_a_pause() {
    let dir = Dir::new();
    let text = "struct Root { port: Int = \"443\" }\n";
    let path = dir.file("main.stav", text);
    let (mut editor, server_side) = UnixStream::pair().expect("a socket pair");
    let output = server_side.try_clone().expect("a second handle");
    let server = std::thread::spawn(move || {
        stav_lsp::run(BufReader::new(server_side), output, Options::default())
    });
    let mut reader = BufReader::new(editor.try_clone().expect("a reader"));
    send(
        &mut editor,
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
    );
    assert_eq!(receive(&mut reader)["id"], 1);
    send(
        &mut editor,
        &json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri(&path), "languageId": "stav", "version": 1, "text": text}}}),
    );
    let published = receive(&mut reader);
    assert_eq!(published["method"], "textDocument/publishDiagnostics");
    assert_eq!(published["params"]["diagnostics"][0]["code"], "E0401");
    editor
        .write_all(b"Content-Length: 3\r\n\r\n{x}")
        .expect("sent");
    assert_eq!(receive(&mut reader)["error"]["code"], -32700);
    send(
        &mut editor,
        &json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}),
    );
    assert_eq!(receive(&mut reader)["id"], 2);
    send(&mut editor, &json!({"jsonrpc": "2.0", "method": "exit"}));
    let clean = server
        .join()
        .expect("the server thread ends")
        .expect("the output is written");
    assert!(clean);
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
