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

const EMPTY_LOCK: &str = "format = 1\npackages = exact({})\n";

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
        "referencesProvider",
        "renameProvider",
        "documentFormattingProvider",
        "documentSymbolProvider",
    ] {
        assert_eq!(capabilities[feature], true, "{feature}");
    }
    assert_eq!(
        capabilities["completionProvider"]["triggerCharacters"],
        json!(["."])
    );
    assert_eq!(
        capabilities["codeActionProvider"]["codeActionKinds"],
        json!(["quickfix"])
    );
    assert_eq!(
        capabilities["signatureHelpProvider"]["triggerCharacters"],
        json!(["(", ","])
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
fn diagnostics_carry_the_version_of_the_text_they_describe() {
    let dir = Dir::new();
    let wrong = "struct Root { n: Int = \"1\" }\n";
    let right = "struct Root { n: Int = 1 }\n";
    let path = dir.file("main.stav", wrong);
    let mut server = initialized(json!({}));
    let mut published_after = |message: Value| {
        server.handle(&message);
        let published = server.diagnostics();
        assert_eq!(published.len(), 1);
        let params = &published[0]["params"];
        let codes: Vec<Value> = params["diagnostics"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|item| item["code"].clone())
            .collect();
        (params.get("version").cloned(), codes)
    };
    assert_eq!(
        published_after(did_open(&path, wrong)),
        (Some(json!(1)), vec![json!("E0401")])
    );
    assert_eq!(
        published_after(did_change(&path, 5, right)),
        (Some(json!(5)), vec![])
    );
    let unversioned = json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {"textDocument": {"uri": uri(&path), "version": null}, "contentChanges": [{"text": wrong}]}});
    assert_eq!(published_after(unversioned), (None, vec![json!("E0401")]));
    let close = json!({"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {"textDocument": {"uri": uri(&path)}}});
    assert_eq!(published_after(close), (None, vec![]));
}

#[test]
fn a_change_without_content_moves_the_version_of_waiting_diagnostics() {
    let dir = Dir::new();
    let text = "struct Root {}\n";
    let path = dir.file("main.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    server.handle(&json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {"textDocument": {"uri": uri(&path), "version": 2}, "contentChanges": []}}));
    let published = server.diagnostics();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0]["params"]["version"], 2);
}

#[test]
fn an_independent_edit_publishes_only_the_changed_document() {
    let dir = Dir::new();
    let mut server = initialized(json!({}));
    let source = "struct Root {}\n";
    for n in 0..24 {
        open(&mut server, &dir.file(&format!("{n}.stav"), source), source);
    }
    assert_eq!(server.diagnostics().len(), 24);
    let changed = dir.0.join("7.stav");
    server.handle(&did_change(&changed, 2, "struct Root { x: Int = false }\n"));
    let messages = server.diagnostics();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["params"]["uri"], uri(&changed));
    assert_eq!(messages[0]["params"]["diagnostics"][0]["code"], "E0401");
}

#[test]
fn manifest_diagnostics_and_tokens_follow_the_open_buffer() {
    let dir = Dir::new();
    let path = dir.file("stav.pkg.stav", "name = \"disk\"\nversion = \"0\"\n");
    dir.file("stav.host.stav", "invalid");
    let (mut server, types) = server_with_token_types();
    let invalid = "name = \"app\"\nversion = 4\n";
    open(&mut server, &path, invalid);
    let found = server.diagnostics();
    let item = &found[0]["params"]["diagnostics"][0];
    assert_eq!(item["code"], "E0401");
    assert_eq!(item["range"]["start"], position(invalid, "4"));
    let valid = "name = \"app\"\nversion = \"1.2.3\"\ndeps.util.path = \"./lib\"\n";
    notify(
        &mut server,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri(&path),"version":2}, "contentChanges":[{"text":valid}]}),
    );
    assert_eq!(server.diagnostics()[0]["params"]["diagnostics"], json!([]));
    let tokens = decoded_tokens(&mut server, &path, valid, &types);
    for (line, start, word, kind) in [
        (0, 0, "name", "property"),
        (0, 5, "=", "operator"),
        (0, 8, "app", "string"),
        (1, 0, "version", "property"),
        (1, 11, "1.2.3", "string"),
        (2, 0, "deps", "property"),
        (2, 5, "util", "property"),
        (2, 10, "path", "property"),
        (2, 18, "./lib", "string"),
    ] {
        assert!(
            tokens.contains(&(line, start, word.to_owned(), kind, 0)),
            "{tokens:?}"
        );
    }
    assert!(
        request(
            &mut server,
            "textDocument/completion",
            at(&path, valid, "version")
        )
        .is_null()
    );
}

#[test]
fn manifest_tokens_preserve_keys_and_literals_in_incomplete_input() {
    let dir = Dir::new();
    let text = "deps = { \"🦀\" = { path = unknown } } # edited\nversion =";
    let path = dir.file("stav.pkg.stav", "");
    let (mut server, types) = server_with_token_types();
    open(&mut server, &path, text);
    let tokens = decoded_tokens(&mut server, &path, text, &types);
    let words: Vec<_> = tokens
        .iter()
        .filter(|(_, _, _, kind, _)| *kind != "operator")
        .map(|(line, start, word, kind, _)| (*line, *start, word.as_str(), *kind))
        .collect();
    assert_eq!(
        words,
        [
            (0, 0, "deps", "property"),
            (0, 9, "\"", "string"),
            (0, 10, "🦀", "string"),
            (0, 12, "\"", "string"),
            (0, 18, "path", "property"),
            (0, 37, "# edited", "comment"),
            (1, 0, "version", "property"),
        ]
    );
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

fn did_close(path: &Path) -> Value {
    json!({"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {"textDocument": {"uri": uri(path)}}})
}

/// Publishes the waiting diagnostics and returns the URIs in the order in
/// which they were published, each with the codes of its diagnostics.
fn published_codes(server: &mut Server) -> Vec<(String, Vec<String>)> {
    server
        .diagnostics()
        .iter()
        .map(|message| {
            let params = &message["params"];
            let items = params["diagnostics"].as_array().expect("a list");
            let codes = items
                .iter()
                .map(|item| item["code"].as_str().unwrap_or_default().to_owned())
                .collect();
            (params["uri"].as_str().expect("a URI").to_owned(), codes)
        })
        .collect()
}

fn found(path: &Path, codes: &[&str]) -> (String, Vec<String>) {
    let codes = codes.iter().map(|&code| code.to_owned()).collect();
    (uri(path), codes)
}

const PORT_ENTRY: &str = "import \"./ports.stav\" as ports\n\
                          struct Root { port: Int where 1..=65535 = ports.http }\n";

#[test]
fn an_edit_refreshes_the_open_files_that_read_the_changed_file() {
    let dir = Dir::new();
    let wrong = "let http = 70000\n";
    let source = "struct Root {}\n";
    let first = dir.file("first.stav", PORT_ENTRY);
    let other = dir.file("other.stav", source);
    let ports = dir.file("ports.stav", wrong);
    let second = dir.file("second.stav", PORT_ENTRY);
    let mut server = initialized(json!({}));
    for (path, text) in [
        (&second, PORT_ENTRY),
        (&ports, wrong),
        (&other, source),
        (&first, PORT_ENTRY),
    ] {
        open(&mut server, path, text);
    }
    assert_eq!(
        published_codes(&mut server),
        [
            found(&first, &["E0803"]),
            found(&other, &[]),
            found(&ports, &[]),
            found(&second, &["E0803"]),
        ]
    );
    server.handle(&did_change(&ports, 2, "let http = 80\n"));
    let refreshed = [found(&first, &[]), found(&ports, &[]), found(&second, &[])];
    assert_eq!(published_codes(&mut server), refreshed);

    server.handle(&did_change(&ports, 3, "let http = 0\n"));
    server.handle(&did_change(&other, 2, source));
    server.handle(&did_change(&ports, 4, "let http = 8080\n"));
    server.handle(&did_close(&second));
    assert_eq!(
        published_codes(&mut server),
        [
            found(&first, &[]),
            found(&other, &[]),
            found(&ports, &[]),
            found(&second, &[]),
        ]
    );
    server.handle(&did_close(&ports));
    assert_eq!(
        published_codes(&mut server),
        [found(&first, &["E0803"]), found(&ports, &[])],
        "the saved text counts once the module is closed"
    );
}

#[test]
fn a_file_that_only_a_query_read_refreshes_nothing() {
    let dir = Dir::new();
    let text = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.n }\n";
    let main = dir.file("main.stav", text);
    let other = dir.file("other.stav", "let x = 1\n");
    let leaves: Vec<PathBuf> = (0..3)
        .map(|i| dir.file(&format!("leaf{i}.stav"), "let n = 1\n"))
        .collect();
    let lib = |leaf: usize| {
        let text = format!("import \"./leaf{leaf}.stav\" as leaf\nlet n = leaf.n\n");
        dir.file("lib.stav", &text);
    };
    lib(0);
    let mut server = initialized(json!({}));
    open(&mut server, &main, text);
    open(&mut server, &other, "let x = 1\n");
    server.diagnostics();
    for leaf in [1, 2] {
        lib(leaf);
        server.handle(&did_change(&other, 2, "let x = 1\n"));
        request(&mut server, "textDocument/hover", at(&main, text, "lib.n"));
    }
    server.diagnostics();
    open(&mut server, &leaves[1], "let n = 1\n");
    assert_eq!(published_codes(&mut server), [found(&leaves[1], &[])]);
    open(&mut server, &leaves[0], "let n = 1\n");
    assert_eq!(
        published_codes(&mut server),
        [found(&leaves[0], &[]), found(&main, &[])],
        "the published diagnostics come from the first text of the module"
    );
}

#[cfg(unix)]
#[test]
fn an_entry_open_under_a_linked_name_is_read_from_its_buffer() {
    use std::os::unix::fs::symlink;

    let entry = "struct Root { port: Int }\ninclude \"./part.stav\"\n";
    let part = "port = \"x\"\n";
    let dir = Dir::new();
    fs::create_dir(dir.0.join("app")).expect("the directory is created");
    symlink("app", dir.0.join("linked")).expect("the link is created");
    dir.file("app/main.stav", "let x = 1\n");
    let path = dir.file("app/part.stav", part);
    let mut server = initialized(json!({}));
    open(&mut server, &dir.0.join("linked/main.stav"), entry);
    open(&mut server, &path, part);
    assert_eq!(published(&mut server, &path)[0]["code"], "E0401");

    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("app/entries")).expect("the directory is created");
    let target = dir.file("app/entries/main.stav", "let x = 1\n");
    symlink("entries/main.stav", dir.0.join("app/main.stav")).expect("the link is created");
    let path = dir.file("app/part.stav", part);
    let mut server = initialized(json!({}));
    open(&mut server, &target, entry);
    open(&mut server, &path, part);
    assert_eq!(published(&mut server, &path)[0]["code"], "E0401");
}

#[cfg(unix)]
#[test]
fn a_file_open_under_two_names_is_read_from_the_buffer_of_its_own_name() {
    use std::os::unix::fs::symlink;

    let entry = "struct Root { port: Int }\ninclude \"./part.stav\"\n";
    let dir = Dir::new();
    fs::create_dir(dir.0.join("app")).expect("the directory is created");
    symlink("app", dir.0.join("linked")).expect("the link is created");
    let main = dir.file("app/main.stav", entry);
    let part = dir.file("app/part.stav", "port = 1\n");
    let mut server = initialized(json!({}));
    open(&mut server, &part, "port = 2\n");
    open(
        &mut server,
        &dir.0.join("linked/part.stav"),
        "port = \"x\"\n",
    );
    open(&mut server, &main, entry);
    assert_eq!(published(&mut server, &main), json!([]));
}

/// Returns the places of the name at the first `needle`, as
/// `file:line:start-end`, counted from zero.
fn references(
    server: &mut Server,
    path: &Path,
    text: &str,
    needle: &str,
    with_declaration: bool,
) -> Vec<String> {
    let mut params = at(path, text, needle);
    params["context"] = json!({"includeDeclaration": with_declaration});
    let result = request(server, "textDocument/references", params);
    let mut places: Vec<String> = result
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|place| {
            let name = place["uri"].as_str().and_then(|uri| uri.rsplit('/').next());
            let (start, end) = (&place["range"]["start"], &place["range"]["end"]);
            assert_eq!(start["line"], end["line"]);
            format!(
                "{}:{}:{}-{}",
                name.expect("a URI"),
                start["line"],
                start["character"],
                end["character"]
            )
        })
        .collect();
    places.sort();
    places
}

#[test]
fn references_are_found_in_every_open_program() {
    let dir = Dir::new();
    let lib = "struct Source { url: Str }\n";
    let main = "import \"./lib.stav\" as lib\nimport \"./lib.stav\" as again\n\
                struct Root { a: lib.Source, b: again.Source = { url = \"é\" } }\na.url = \"a\"\n";
    let other = "import \"./lib.stav\" as lib\nlet one = lib.Source { url = \"b\" }\n";
    let [lib_path, main_path, other_path] = [("lib", lib), ("main", main), ("other", other)]
        .map(|(name, text)| dir.file(&format!("{name}.stav"), text));
    let mut server = initialized(json!({}));
    open(&mut server, &main_path, main);
    open(&mut server, &lib_path, lib);
    let expected = ["lib.stav:0:16-19", "main.stav:2:49-52", "main.stav:3:2-5"];
    for (path, text) in [(&main_path, main), (&lib_path, lib)] {
        assert_eq!(references(&mut server, path, text, "url", true), expected);
        assert_eq!(
            references(&mut server, path, text, "url", false),
            expected[1..]
        );
    }
    open(&mut server, &other_path, other);
    assert_eq!(
        references(&mut server, &lib_path, lib, "url", false),
        ["main.stav:2:49-52", "main.stav:3:2-5", "other.stav:1:23-26"]
    );
    assert_eq!(
        references(&mut server, &main_path, main, "lib.Source", true),
        ["main.stav:0:23-26", "main.stav:2:17-20"],
        "the other alias of the module is another declaration"
    );
    assert!(references(&mut server, &lib_path, lib, "Str", true).is_empty());
    assert!(references(&mut server, &main_path, main, "= {", true).is_empty());
}

#[test]
fn references_in_a_part_file_cover_every_struct_it_is_included_under() {
    let dir = Dir::new();
    let main = "struct A { port: Int }\nstruct B { port: Int }\nstruct Root { a: A, b: B }\n\
                a { include \"./part.stav\" }\nb { include \"./part.stav\" }\n";
    let part = "let base = 1\nport = base\n";
    let main_path = dir.file("main.stav", main);
    let part_path = dir.file("part.stav", part);
    let mut server = initialized(json!({}));
    open(&mut server, &main_path, main);
    open(&mut server, &part_path, part);
    assert_eq!(
        references(&mut server, &part_path, part, "port", true),
        ["main.stav:0:11-15", "main.stav:1:11-15", "part.stav:1:0-4"]
    );
    assert_eq!(
        references(&mut server, &main_path, main, "port", true),
        ["main.stav:0:11-15", "part.stav:1:0-4"]
    );
}

/// Renames the name at the first `needle`, and returns the edit or why the
/// server refuses.
fn rename(
    server: &mut Server,
    path: &Path,
    text: &str,
    needle: &str,
    name: &str,
) -> Result<Value, String> {
    let mut params = at(path, text, needle);
    params["newName"] = json!(name);
    let message =
        json!({"jsonrpc": "2.0", "id": 7, "method": "textDocument/rename", "params": params});
    let reply = server.handle(&message).remove(0);
    match reply["error"]["message"].as_str() {
        Some(message) => {
            assert_eq!(reply["error"]["code"], -32803);
            Err(message.to_owned())
        }
        None => Ok(reply["result"].clone()),
    }
}

fn versioned() -> Server {
    initialized(json!({"workspace": {"workspaceEdit": {"documentChanges": true}}}))
}

/// Returns the edit of one line of a document, with its version.
fn change(path: &Path, version: Value, places: &[(u32, u32, u32)], name: &str) -> Value {
    let edits: Vec<Value> = places
        .iter()
        .map(|(line, start, end)| {
            json!({
                "range": {
                    "start": {"line": line, "character": start},
                    "end": {"line": line, "character": end},
                },
                "newText": name,
            })
        })
        .collect();
    json!({"textDocument": {"uri": uri(path), "version": version}, "edits": edits})
}

#[test]
fn a_rename_edits_every_open_program_and_names_the_versions() {
    let dir = Dir::new();
    let lib = "let base = 10\n";
    let main = "import \"./lib.stav\" as lib\nstruct Root { s: Str = \"𝕊#{lib.base}\" }\n";
    let other = "import \"./lib.stav\" as lib\nlet one = lib.base\n";
    let [lib_path, main_path, other_path] = [("lib", lib), ("main", main), ("other", other)]
        .map(|(name, text)| dir.file(&format!("{name}.stav"), text));
    let mut server = versioned();
    // The buffer is ahead of the text on disk.
    let edited = format!("# A comment.\n{main}");
    open(&mut server, &main_path, main);
    notify(
        &mut server,
        "textDocument/didChange",
        json!({"textDocument": {"uri": uri(&main_path), "version": 4}, "contentChanges": [{"text": edited}]}),
    );
    open(&mut server, &other_path, other);
    let found = rename(&mut server, &main_path, &edited, "base", "first");
    let expected = json!({"documentChanges": [
        change(&lib_path, Value::Null, &[(0, 4, 8)], "first"),
        change(&main_path, json!(4), &[(2, 32, 36)], "first"),
        change(&other_path, json!(1), &[(1, 14, 18)], "first"),
    ]});
    assert_eq!(found, Ok(expected));

    let mut server = initialized(json!({}));
    open(&mut server, &other_path, other);
    let found = rename(&mut server, &other_path, other, "one", "two").expect("renamed");
    let edits = &change(&other_path, json!(1), &[(1, 4, 7)], "two")["edits"];
    assert_eq!(found, json!({"changes": {uri(&other_path): edits}}));
}

#[test]
fn a_rename_that_another_open_program_refuses_is_refused() {
    let dir = Dir::new();
    let lib = "let base = 10\nlet more = 1\n";
    let main = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.base }\n";
    let broken = "import \"./lib.stav\" as lib\nlet one: Str = lib.more\n";
    let [lib_path, main_path, broken_path] = [("lib", lib), ("main", main), ("broken", broken)]
        .map(|(name, text)| dir.file(&format!("{name}.stav"), text));
    let mut server = versioned();
    open(&mut server, &lib_path, lib);
    open(&mut server, &main_path, main);
    assert!(rename(&mut server, &lib_path, lib, "base", "x").is_ok());
    let taken = rename(&mut server, &main_path, main, "base", "more").expect_err("taken");
    assert!(
        taken.starts_with("with the name `more`, the program has an error: ")
            && taken.contains("lib.stav:2:"),
        "{taken}"
    );
    open(&mut server, &broken_path, broken);
    assert_eq!(
        rename(&mut server, &lib_path, lib, "base", "x"),
        Err(format!(
            "the program has errors (at {}:2:16)",
            broken_path.display()
        ))
    );
    assert_eq!(
        rename(&mut server, &main_path, main, "Root", "X"),
        Err("the root struct is found by its name".to_owned())
    );
}

#[test]
fn a_struct_does_not_become_the_root_of_a_library() {
    let dir = Dir::new();
    let lib = "struct Source { url: Str }\n";
    let path = dir.file("lib.stav", lib);
    let mut server = versioned();
    open(&mut server, &path, lib);
    let refused = rename(&mut server, &path, lib, "Source", "Root").expect_err("refused");
    assert!(
        refused.contains("only while it declares a struct `Root`"),
        "{refused}"
    );
    assert!(rename(&mut server, &path, lib, "Source", "Origin").is_ok());
}

#[test]
fn a_file_that_changed_since_it_was_checked_is_not_edited() {
    let dir = Dir::new();
    let lib_path = dir.file("lib.stav", "let base = 10\n");
    let main = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.base }\n";
    let main_path = dir.file("main.stav", main);
    let mut server = versioned();
    open(&mut server, &main_path, main);
    server.diagnostics();
    dir.file("lib.stav", "# Moved.\nlet base = 10\n");
    assert_eq!(
        rename(&mut server, &main_path, main, "base", "x"),
        Err(format!(
            "`{}` changed since it was checked. Try again",
            lib_path.display()
        ))
    );
    let found = rename(&mut server, &main_path, main, "base", "x").expect("checked again");
    assert_eq!(
        found["documentChanges"][0],
        change(&lib_path, Value::Null, &[(1, 4, 8)], "x")
    );
}

#[test]
fn a_name_of_a_package_or_a_standard_module_is_not_renamed() {
    let dir = Dir::new();
    for sub in ["util", "app", "std"] {
        fs::create_dir_all(dir.0.join(sub)).expect("created");
    }
    dir.file(
        "util/stav.pkg.stav",
        "name = \"util\"\nversion = \"1.0.0\"\n",
    );
    let lib = dir.file("util/lib.stav", LIB);
    dir.file(
        "app/stav.pkg.stav",
        "name = \"app\"\nversion = \"1.0.0\"\n\ndeps.util.path = \"../util\"\n",
    );
    dir.file(
        "app/stav.lock.stav",
        "format = 1\npackages = exact({ util = { version = \"1.0.0\", path = \"../util\" } })\n",
    );
    let std = "let two = 2\n";
    let std_path = dir.file("std/lib.stav", std);
    let text = "import \"pkg/util\" as util\nimport \"std/lib\" as other\n\
                struct Root { n: Int = util.add(1, other.two) }\n";
    let path = dir.file("app/main.stav", text);
    let mut server = Server::new(Options {
        std_dir: Some(dir.0.join("std")),
        ..Options::default()
    });
    request(&mut server, "initialize", json!({"capabilities": {}}));
    open(&mut server, &std_path, std);
    assert_eq!(
        rename(&mut server, &std_path, std, "two", "x"),
        Err(format!("`{}` is a standard module", std_path.display()))
    );
    open(&mut server, &path, text);
    let package = Err("the package `util` declares the name".to_owned());
    assert_eq!(rename(&mut server, &path, text, "add", "x"), package);
    assert_eq!(
        rename(&mut server, &path, text, "two", "x"),
        Err("the module `std/lib` declares the name".to_owned())
    );
    open(&mut server, &lib, LIB);
    assert_eq!(rename(&mut server, &lib, LIB, "add", "x"), package);
    assert!(rename(&mut server, &path, text, "util\n", "tools").is_ok());
}

#[cfg(unix)]
#[test]
fn a_file_that_is_open_under_two_names_is_not_renamed() {
    let dir = Dir::new();
    let path = dir.file("lib.stav", LIB);
    let link = dir.0.join("link.stav");
    std::os::unix::fs::symlink(&path, &link).expect("linked");
    let mut server = versioned();
    open(&mut server, &path, LIB);
    open(&mut server, &link, LIB);
    assert_eq!(
        rename(&mut server, &link, LIB, "base", "x"),
        Err(format!("`{}` is open under two names", path.display()))
    );
}

/// Returns the code actions at the first `needle` of a document.
fn code_actions(server: &mut Server, path: &Path, text: &str, needle: &str) -> Vec<Value> {
    let at = position(text, needle);
    let params = json!({
        "textDocument": {"uri": uri(path)},
        "range": {"start": at, "end": at},
        "context": {"diagnostics": []},
    });
    let actions = request(server, "textDocument/codeAction", params);
    actions.as_array().expect("a list").clone()
}

#[test]
fn a_code_action_removes_a_diagnostic_of_the_text_in_the_editor() {
    let dir = Dir::new();
    let main = "struct Root { s: Str = \"\", port: Int = 0 }\nlet port = 1\ns = \"𝕊#{prot}\"\n";
    let path = dir.file("main.stav", "struct Root {}\n");
    let mut server = versioned();
    open(&mut server, &path, main);
    let published = server.diagnostics()[0]["params"]["diagnostics"].clone();
    let actions = code_actions(&mut server, &path, main, "prot");
    assert_eq!(
        actions,
        [json!({
            "title": "write `port`",
            "kind": "quickfix",
            "diagnostics": published,
            "edit": {"documentChanges": [change(&path, json!(1), &[(2, 9, 13)], "port")]},
        })]
    );
    assert!(code_actions(&mut server, &path, main, "struct").is_empty());

    let all = json!({"start": {"line": 0, "character": 0}, "end": {"line": 9, "character": 0}});
    let mut asked = |only: Value| {
        let context = json!({"diagnostics": [], "only": only});
        let params = json!({"textDocument": {"uri": uri(&path)}, "range": all, "context": context});
        let actions = request(&mut server, "textDocument/codeAction", params);
        actions.as_array().expect("a list").len()
    };
    assert_eq!(
        [
            asked(json!(["quickfix"])),
            asked(json!([""])),
            asked(json!([])),
            asked(json!(["refactor", "source"]))
        ],
        [1, 1, 1, 0]
    );
}

#[test]
fn a_code_action_renames_an_unread_binding_everywhere() {
    let dir = Dir::new();
    let main = "struct Root { n: Int = 0 }\nlet a = 1\nlet c = a\n";
    let path = dir.file("main.stav", main);
    let mut server = initialized(json!({}));
    open(&mut server, &path, main);
    let actions = code_actions(&mut server, &path, main, "a = 1");
    assert_eq!(actions.len(), 1);
    assert_eq!(actions[0]["title"], "rename `a` to `_a`");
    let edits = &change(&path, json!(1), &[(1, 4, 5), (2, 8, 9)], "_a")["edits"];
    assert_eq!(actions[0]["edit"], json!({"changes": {uri(&path): edits}}));
}

#[test]
fn every_open_program_with_the_file_must_have_the_fix() {
    let dir = Dir::new();
    let part = "purt = 1\n";
    let main = |field: &str| {
        format!(
            "struct A {{ {field}: Int = 0 }}\nstruct Root {{ a: A }}\na {{ include \"./part.stav\" }}\n"
        )
    };
    let (wrong, right) = (main("port"), main("purt"));
    let part_path = dir.file("part.stav", part);
    let [a, b, c] = [("a", &wrong), ("b", &wrong), ("c", &right)]
        .map(|(name, text)| (dir.file(&format!("{name}.stav"), text), text));
    let mut server = versioned();
    open(&mut server, &part_path, part);
    open(&mut server, &a.0, a.1);
    open(&mut server, &b.0, b.1);
    assert_eq!(code_actions(&mut server, &part_path, part, "purt").len(), 1);
    open(&mut server, &c.0, c.1);
    assert!(code_actions(&mut server, &part_path, part, "purt").is_empty());
}

#[test]
fn a_code_action_reads_a_file_that_changed_again() {
    let dir = Dir::new();
    dir.file("lib.stav", "struct A { port: Int = 0 }\n");
    let main = "import \"./lib.stav\" as lib\nstruct Root { a: lib.A = lib.A { prot = 1 } }\n";
    let path = dir.file("main.stav", main);
    let mut server = versioned();
    open(&mut server, &path, main);
    let titles = |server: &mut Server| {
        let actions = code_actions(server, &path, main, "prot");
        actions
            .iter()
            .map(|action| action["title"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(titles(&mut server), ["write `port`"]);
    dir.file("lib.stav", "struct A { prop: Int = 0 }\n");
    assert_eq!(titles(&mut server), ["write `prop`"]);
    dir.file("lib.stav", "struct A { prot: Int = 0 }\n");
    assert!(titles(&mut server).is_empty());
}

#[test]
fn a_standard_module_gets_no_code_action() {
    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("std")).expect("created");
    let text = "struct A { port: Int = 0 }\nlet a = A { prot = 1 }\n";
    let std_path = dir.file("std/lib.stav", text);
    let path = dir.file("lib.stav", text);
    let mut server = Server::new(Options {
        std_dir: Some(dir.0.join("std")),
        ..Options::default()
    });
    request(&mut server, "initialize", json!({"capabilities": {}}));
    open(&mut server, &std_path, text);
    open(&mut server, &path, text);
    assert_eq!(code_actions(&mut server, &path, text, "prot").len(), 1);
    assert!(code_actions(&mut server, &std_path, text, "prot").is_empty());
}

#[cfg(unix)]
#[test]
fn a_file_that_is_open_under_two_names_gets_no_code_action() {
    let dir = Dir::new();
    let text = "struct A { port: Int = 0 }\nlet a = A { prot = 1 }\n";
    let path = dir.file("lib.stav", text);
    let link = dir.0.join("link.stav");
    std::os::unix::fs::symlink(&path, &link).expect("linked");
    let mut server = versioned();
    open(&mut server, &path, text);
    open(&mut server, &link, text);
    assert!(code_actions(&mut server, &link, text, "prot").is_empty());
}

#[test]
fn signature_help_marks_the_parameter_of_the_argument() {
    let dir = Dir::new();
    let text = "## Adds é.\nfn add(a: Str = \"é\", b: Int = 1) -> Int = b\n\
                struct Root { n: Int = 0 }\nn = \"x\".add(2)\n";
    let path = dir.file("main.stav", text);
    let offsets = json!({"textDocument": {"signatureHelp": {"signatureInformation":
        {"parameterInformation": {"labelOffsetSupport": true}}}}});
    for (capabilities, parameters) in [
        (offsets, json!([{"label": [7, 19]}, {"label": [21, 31]}])),
        (
            json!({}),
            json!([{"label": "a: Str = \"é\""}, {"label": "b: Int = 1"}]),
        ),
    ] {
        let mut server = initialized(capabilities);
        open(&mut server, &path, text);
        let params = at(&path, text, "2)");
        assert_eq!(
            request(&mut server, "textDocument/signatureHelp", params),
            json!({
                "signatures": [{
                    "label": "fn add(a: Str = \"é\", b: Int = 1) -> Int",
                    "parameters": parameters,
                    "documentation": {"kind": "markdown", "value": "Adds é."},
                }],
                "activeSignature": 0,
                "activeParameter": 1,
            })
        );
        let params = at(&path, text, "n = \"x\"");
        let outside = request(&mut server, "textDocument/signatureHelp", params);
        assert_eq!(outside, json!(null));
    }
}

#[test]
fn files_that_read_each_other_are_refreshed_once() {
    let dir = Dir::new();
    let a = "import \"./b.stav\" as b\nlet x = 1\n";
    let b = "import \"./a.stav\" as a\nlet y = 1\n";
    let (first, second) = (dir.file("a.stav", a), dir.file("b.stav", b));
    let mut server = initialized(json!({}));
    open(&mut server, &first, a);
    open(&mut server, &second, b);
    let before = published_codes(&mut server);
    assert!(
        before.iter().all(|(_, codes)| !codes.is_empty()),
        "{before:?}"
    );
    server.handle(&did_change(&second, 2, "let y = 1\n"));
    assert_eq!(
        published_codes(&mut server),
        [found(&first, &[]), found(&second, &[])]
    );
}

#[test]
fn a_part_is_refreshed_by_the_entry_that_starts_or_stops_including_it() {
    let dir = Dir::new();
    let alone = "struct Root { port: Int }\nport = 1\n";
    let including = "struct Root { port: Str }\ninclude \"./part.stav\"\n";
    let entry = dir.file("main.stav", alone);
    let part = dir.file("part.stav", "port = 80\n");
    let mut server = initialized(json!({}));
    open(&mut server, &entry, alone);
    open(&mut server, &part, "port = 80\n");
    server.diagnostics();
    server.handle(&did_change(&entry, 2, including));
    let refreshed = published_codes(&mut server);
    assert_eq!(refreshed[1], found(&part, &["E0401"]));
    server.handle(&did_change(&entry, 3, alone));
    let refreshed = published_codes(&mut server);
    assert_eq!(refreshed[1], found(&part, &[""]), "only the note is left");
}

#[test]
fn opening_a_file_that_was_missing_refreshes_the_files_that_tried_to_read_it() {
    for sub in ["", "sub/"] {
        let dir = Dir::new();
        let text =
            format!("import \"./{sub}lib.stav\" as lib\nstruct Root {{ n: Int = lib.base }}\n");
        let main = dir.file("main.stav", &text);
        let mut server = initialized(json!({}));
        open(&mut server, &main, &text);
        assert_eq!(published_codes(&mut server), [found(&main, &["E0701"])]);
        fs::create_dir_all(dir.0.join(sub)).unwrap();
        let lib = dir.file(&format!("{sub}lib.stav"), LIB);
        open(&mut server, &lib, LIB);
        let mut refreshed = published_codes(&mut server);
        refreshed.sort();
        let mut expected = [found(&main, &[]), found(&lib, &[])];
        expected.sort();
        assert_eq!(refreshed, expected);
    }
}

#[cfg(unix)]
#[test]
fn an_edit_refreshes_the_files_that_read_it_under_another_spelling() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    fs::create_dir(dir.0.join("real")).unwrap();
    symlink("real", dir.0.join("linked")).unwrap();
    let target = dir.file("real/target.stav", "let http = 80\n");
    symlink("target.stav", dir.0.join("real/ports.stav")).unwrap();
    let main = dir.file("real/main.stav", PORT_ENTRY);
    let mut server = initialized(json!({}));
    open(&mut server, &main, PORT_ENTRY);
    for spelling in [
        "real/target.stav",
        "linked/target.stav",
        "linked/ports.stav",
        "linked/../real/ports.stav",
    ] {
        let ports = dir.0.join(spelling);
        open(&mut server, &ports, "let http = 80\n");
        assert_eq!(published(&mut server, &main), json!([]), "{spelling}");
        server.handle(&did_change(&ports, 2, "let http = 0\n"));
        let codes = published_codes(&mut server);
        assert_eq!(codes.len(), 2, "{spelling}");
        assert!(codes.contains(&found(&main, &["E0803"])), "{spelling}");
        server.handle(&did_close(&ports));
        assert_eq!(published(&mut server, &main), json!([]), "{spelling}");
    }
    let linked = dir.0.join("linked/main.stav");
    open(&mut server, &linked, PORT_ENTRY);
    server.diagnostics();
    server.handle(&did_open(&target, "let http = 0\n"));
    assert!(published_codes(&mut server).contains(&found(&linked, &["E0803"])));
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
fn formatting_keeps_the_meaning_of_indented_directives() {
    let dir = Dir::new();
    let mut server = initialized(json!({}));
    let messages = |diagnostics: &Value| -> Vec<Value> {
        let items = diagnostics.as_array().expect("the diagnostics are a list");
        items
            .iter()
            .map(|d| json!([d["code"], d["message"]]))
            .collect()
    };
    for (n, text) in [
        "  #! edition 99\nstruct Root { x: Int = 0 }\nx = 1\n",
        "struct Root { x: Int = 0 }\nx = 1\n  #! edition 1\n",
        "\t#! edition 1\n\t#! edition 1\nstruct Root { x: Int = 0 }\n",
        "  #! edition 1\nstruct Root { x: Int = 0 }\nx = 1\n",
    ]
    .into_iter()
    .enumerate()
    {
        let path = dir.file(&format!("{n}.stav"), text);
        open(&mut server, &path, text);
        let before = messages(&published(&mut server, &path));
        let params = json!({"textDocument": {"uri": uri(&path)}, "options": {"tabSize": 2, "insertSpaces": true}});
        let edits = request(&mut server, "textDocument/formatting", params);
        let Some(formatted) = edits[0]["newText"].as_str() else {
            continue;
        };
        server.handle(&did_change(&path, 2, formatted));
        assert_eq!(
            messages(&published(&mut server, &path)),
            before,
            "{text:?} formats as {formatted:?}"
        );
    }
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
fn the_statements_of_an_entry_whose_root_is_an_alias_are_described() {
    let dir = Dir::new();
    let lib = "struct Config {\n  ## Where to listen.\n  port: Int = 1\n}\n";
    let main = "import \"./lib.stav\" as m\ntype Root = m.Config\n\
                include \"./part.stav\"\nport = force(2)\n";
    let part = "port = 3\n";
    let [lib_path, main_path, part_path] = [("lib", lib), ("main", main), ("part", part)]
        .map(|(name, text)| dir.file(&format!("{name}.stav"), text));
    let mut server = initialized(json!({}));
    let expected = ["lib.stav:2:2-6", "main.stav:3:0-4", "part.stav:0:0-4"];
    for (path, text) in [(&main_path, main), (&part_path, part)] {
        open(&mut server, path, text);
        assert_eq!(published(&mut server, path), json!([]));
        let place = at(path, text, "port =");
        let hover = request(&mut server, "textDocument/hover", place.clone());
        assert_eq!(
            hover["contents"]["value"],
            "```stav\nport: Int\n```\n\nWhere to listen."
        );
        let found = request(&mut server, "textDocument/definition", place);
        assert_eq!(found["uri"], uri(&lib_path));
        assert_eq!(found["range"]["start"], position(lib, "port"));
        assert_eq!(
            references(&mut server, path, text, "port =", true),
            expected
        );
    }
}

#[test]
fn a_module_whose_root_alias_is_no_struct_stays_a_library() {
    let dir = Dir::new();
    for (name, text) in [
        ("scalar", "type Root = Str\nlet one: Root = \"a\"\n"),
        ("sum", "type Root = a | b\nlet one: Root = a\n"),
    ] {
        let path = dir.file(&format!("{name}.stav"), text);
        let mut server = initialized(json!({}));
        open(&mut server, &path, text);
        assert_eq!(published(&mut server, &path), json!([]), "{name}");
    }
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

fn server_with_token_types() -> (Server, Value) {
    let mut server = Server::new(Options::default());
    let result = request(&mut server, "initialize", json!({"capabilities": {}}));
    let types = &result["capabilities"]["semanticTokensProvider"]["legend"]["tokenTypes"];
    (server, types.clone())
}

fn decoded_tokens<'a>(
    server: &mut Server,
    path: &Path,
    text: &str,
    types: &'a Value,
) -> Vec<(usize, usize, String, &'a str, u64)> {
    let result = request(
        server,
        "textDocument/semanticTokens/full",
        json!({"textDocument": {"uri": uri(path)}}),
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
        let kind = types[token[3] as usize].as_str().expect("a token type");
        decoded.push((line, start, word, kind, token[4]));
    }
    decoded
}

#[test]
fn semantic_tokens_classify_names_one_line_at_a_time() {
    let dir = Dir::new();
    let text = "type Level = debug | info\nstruct Root {\n  level: Level = info\n  \
                t: Str = \"\"\"\n    é one\n    two\n    \"\"\"\n}\nlevel = debug\n";
    let path = dir.file("main.stav", text);
    let (mut server, types) = server_with_token_types();
    open(&mut server, &path, text);
    let decoded = decoded_tokens(&mut server, &path, text, &types);
    let find = |line: usize, word: &str| {
        decoded
            .iter()
            .find(|(l, _, w, _, _)| *l == line && w == word)
            .map(|(_, _, _, kind, modifiers)| (*kind, *modifiers))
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
    assert!(
        decoded
            .iter()
            .all(|(_, _, word, _, _)| !word.contains('\n'))
    );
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
            .is_some_and(|m| m.contains("stav eval"))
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
    let watchers = &registration[0]["params"]["registrations"][0]["registerOptions"]["watchers"];
    for glob in ["**/*.stav", "**/stav.host", "**/stav.lock", "**/stav.pkg"] {
        assert!(
            watchers
                .as_array()
                .unwrap()
                .contains(&json!({"globPattern": glob}))
        );
    }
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
    dir.file(
        "util/stav.pkg.stav",
        "name = \"util\"\nversion = \"1.0.0\"\n",
    );
    let lib = dir.file("util/lib.stav", LIB);
    dir.file(
        "app/stav.pkg.stav",
        "name = \"app\"\nversion = \"1.0.0\"\n\ndeps.util.path = \"../util\"\n",
    );
    dir.file(
        "app/stav.lock.stav",
        "format = 1\npackages = exact({ util = { version = \"1.0.0\", path = \"../util\" } })\n",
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
    fs::remove_file(dir.0.join("app/stav.lock.stav")).expect("the lock is removed");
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

#[cfg(unix)]
#[test]
fn refused_entry_links_publish_the_checker_error_on_the_selected_uri() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    fs::create_dir(dir.0.join("app")).unwrap();
    fs::create_dir(dir.0.join("other")).unwrap();
    let target = dir.file("other/secret.stav", "");
    let entry = dir.0.join("app/lib.stav");
    symlink(target, &entry).unwrap();
    fs::create_dir(dir.0.join("app/.jj")).unwrap();
    dir.file(
        "app/host.stav",
        "#! interface 1 stav 0.1.0\n#! root Config\nstruct Config {}\n",
    );
    dir.file("app/candidate.stav", "struct Root { n: Int = false }\n");
    for text in [
        "struct Root {}\n",
        "let x = 1\n",
        "let unfinished =",
        "#! host ./host.stav\n",
    ] {
        let mut server = initialized(json!({}));
        open(&mut server, &entry, text);
        let items = published(&mut server, &entry);
        assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
        assert_eq!(items[0]["code"], "E0702");
        assert!(
            items[0]["message"]
                .as_str()
                .unwrap()
                .contains(entry.to_str().unwrap())
        );
        let start = json!({"line":0,"character":0});
        assert_eq!(items[0]["range"], json!({"start":start,"end":start}));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_open_regular_manifest_supplies_text_when_its_expanded_path_is_too_long() {
    let dir = Dir::new();
    // An active package cache also checks whether a link leads into a cached
    // tree. Use a private empty cache to exercise the local manifest schema.
    if std::env::var_os("STAV_TEST_LONG_MANIFEST").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "an_open_regular_manifest_supplies_text_when_its_expanded_path_is_too_long",
            ])
            .env("STAV_TEST_LONG_MANIFEST", "1")
            .env("XDG_CACHE_HOME", &dir.0)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }
    let mut package = dir.0.clone();
    while package.as_os_str().len() < 3977 {
        let length = (3977 - package.as_os_str().len() - 1).clamp(1, 200);
        package.push("d".repeat(length));
        fs::create_dir(&package).unwrap();
    }
    let target = "m".repeat(200);
    let manifest = package.join("stav.pkg.stav");
    std::os::unix::fs::symlink(&target, &manifest).unwrap();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    fs::write(&manifest, valid).unwrap();
    let expanded = package.join(target);
    if expanded.metadata().is_ok() {
        return;
    }
    assert_eq!(
        expanded.metadata().unwrap_err().kind(),
        io::ErrorKind::InvalidFilename
    );
    fs::write(package.join("stav.lock.stav"), EMPTY_LOCK).unwrap();
    let source = "struct Root {}\n";
    let main = package.join("main.stav");
    fs::write(&main, source).unwrap();
    let mut server = initialized(json!({}));
    open(&mut server, &main, source);
    assert_eq!(published(&mut server, &main), json!([]));
    open(&mut server, &manifest, "name = \"app\"\nversion = 4\n");
    let updates = server.diagnostics();
    for path in [&manifest, &main] {
        let params = updates
            .iter()
            .map(|update| &update["params"])
            .find(|params| params["uri"] == uri(path))
            .unwrap();
        let items = &params["diagnostics"];
        assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
        assert_eq!(items[0]["code"], "E0401");
        if path == &main {
            assert_eq!(
                items[0]["relatedInformation"][0]["location"]["uri"],
                uri(&manifest)
            );
        }
    }
    server.handle(&did_change(&manifest, 2, valid));
    assert_eq!(published(&mut server, &main), json!([]));
}

#[cfg(unix)]
#[test]
fn import_aliases_obey_confinement_with_and_without_open_buffers() {
    use std::os::unix::fs::symlink;

    for package in [false, true] {
        let dir = Dir::new();
        for sub in ["root/inside", "root/.jj", "outside"] {
            fs::create_dir_all(dir.0.join(sub)).unwrap();
        }
        let root = dir.0.join("root");
        if package {
            dir.file("root/stav.pkg.stav", "name = \"app\"\nversion = \"1\"\n");
            dir.file("root/stav.lock.stav", EMPTY_LOCK);
        }
        symlink("missing", root.join("inside/stav.pkg")).unwrap();
        let mut server = initialized(json!({}));
        let main = dir.file("root/main.stav", "");
        for (target, code, message) in [
            ("inside/lib.stav", "", ""),
            ("inside/stav.pkg.stav", "E0701", "package manifest"),
            ("../outside/lib.stav", "E0702", "leaves its import root"),
            (
                "../outside/stav.pkg.stav",
                "E0702",
                "leaves its import root",
            ),
            (".jj/private.stav", "E0701", "never read"),
            ("inside/stav.pkg", "E0701", "was renamed"),
            ("missing/stav.pkg", "E0701", "does not exist"),
        ] {
            let alias = root.join("link.stav");
            if !target.ends_with("/stav.pkg") {
                fs::write(root.join(target), "let disk = 1\n").unwrap();
            }
            symlink(target, &alias).unwrap();
            for opened in [false, true] {
                let binding = if opened {
                    open(&mut server, &alias, "let edited = 2\n");
                    "edited"
                } else {
                    "disk"
                };
                let program = format!(
                    "import \"./link.stav\" as lib\nstruct Root {{ n: Int = lib.{binding} }}\n"
                );
                open(&mut server, &main, &program);
                let items = published(&mut server, &main);
                if code.is_empty() {
                    assert_eq!(items, json!([]), "{target}, open={opened}");
                } else {
                    assert_eq!(items[0]["code"], code, "{target}, open={opened}: {items}");
                    assert!(
                        items[0]["message"].as_str().unwrap().contains(message),
                        "{items}"
                    );
                }
            }
            notify(
                &mut server,
                "textDocument/didClose",
                json!({"textDocument":{"uri":uri(&alias)}}),
            );
            fs::remove_file(alias).unwrap();
        }
    }
}

#[cfg(unix)]
#[test]
fn dangling_imports_follow_open_buffers_only_in_confined_directories() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let root = dir.0.join("app");
    for sub in ["app/.git", "app/.jj", "app/sub", "outside/nested"] {
        fs::create_dir_all(dir.0.join(sub)).unwrap();
    }
    symlink("../outside/nested", root.join("linked")).unwrap();
    symlink("../draft.stav", root.join("sub/middle")).unwrap();
    symlink("draft.stav", root.join("stav.pkg.stav.link")).unwrap();
    symlink("draft.stav", root.join("sub/stav.pkg.stav")).unwrap();
    let raw_dir = root.join(OsStr::from_bytes(b"sub\xff"));
    fs::create_dir_all(raw_dir.join(".jj")).unwrap();
    symlink(OsStr::from_bytes(b"draft\xff.stav"), root.join("raw-file")).unwrap();
    symlink(&raw_dir, root.join("raw-dir")).unwrap();
    let alias = root.join("alias.stav");
    let source = "import \"./alias.stav\" as a\nstruct Root { n: Int = a.n }\n";
    let main = dir.file("app/main.stav", source);
    for (target, buffer, expected) in [
        ("draft.stav", "alias.stav", None),
        ("sub/middle", "draft.stav", None),
        ("stav.pkg.stav.link", "alias.stav", None),
        ("raw-file", "alias.stav", None),
        ("raw-dir/draft.stav", "alias.stav", None),
        ("raw-dir/.jj/draft.stav", "alias.stav", Some("E0701")),
        ("missing/draft.stav", "alias.stav", Some("E0701")),
        ("draft.stav/", "alias.stav", Some("E0701")),
        ("sub/middle/.", "alias.stav", Some("E0701")),
        ("linked/../draft.stav", "alias.stav", Some("E0702")),
        ("sub/.git", "alias.stav", Some("E0701")),
        ("sub/.jj", "alias.stav", Some("E0701")),
        (".git/draft.stav", "alias.stav", Some("E0701")),
        (".jj/draft.stav", "alias.stav", Some("E0701")),
        ("sub/stav.pkg.stav", "alias.stav", Some("E0701")),
        ("sub/stav.pkg", "alias.stav", Some("E0701")),
        ("sub", "alias.stav", Some("E0705")),
        ("alias.stav", "alias.stav", Some("E0701")),
    ] {
        symlink(target, &alias).unwrap();
        let mut server = initialized(json!({}));
        let buffer = root.join(buffer);
        open(&mut server, &buffer, "let n = 1\n");
        open(&mut server, &main, source);
        let diagnostics = published(&mut server, &main);
        if let Some(code) = expected {
            assert_eq!(diagnostics[0]["code"], code, "{target}: {diagnostics}");
            if Path::new(target)
                .iter()
                .any(|part| part == ".git" || part == ".jj")
            {
                assert!(
                    diagnostics[0]["message"]
                        .as_str()
                        .unwrap()
                        .contains("never read"),
                    "{target}: {diagnostics}"
                );
            }
        } else {
            assert_eq!(diagnostics, json!([]), "{target}");
            notify(
                &mut server,
                "textDocument/didClose",
                json!({"textDocument":{"uri":uri(&buffer)}}),
            );
            assert_eq!(
                published(&mut server, &main)[0]["code"],
                "E0701",
                "{target}"
            );
            open(&mut server, &buffer, "let n = 2\n");
            assert_eq!(published(&mut server, &main), json!([]), "{target}");
        }
        fs::remove_file(&alias).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn dangling_imports_share_buffers_across_root_spellings() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let root = dir.0.join("App");
    fs::create_dir(&root).unwrap();
    let alternate = dir.0.join("app");
    if !alternate.is_dir() {
        symlink(&root, &alternate).unwrap();
    }
    let alias = root.join("alias.stav");
    symlink(alternate.join("draft.stav"), &alias).unwrap();
    let target = root.join("draft.stav");
    let main = root.join("main.stav");
    for (import, buffer) in [
        ("alias.stav", &alias),
        ("alias.stav", &target),
        ("draft.stav", &alias),
    ] {
        let mut server = initialized(json!({}));
        let source = format!("import \"./{import}\" as a\nstruct Root {{ n: Int = a.n }}\n");
        open(&mut server, &main, &source);
        open(&mut server, buffer, "let n = 42\n");
        assert_eq!(published(&mut server, &main), json!([]), "{import}");
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(buffer)}}),
        );
        assert_eq!(published(&mut server, &main)[0]["code"], "E0701");
    }
}

#[cfg(unix)]
#[test]
fn unsaved_imports_require_an_existing_confined_parent() {
    let dir = Dir::new();
    let root = dir.0.join("app");
    fs::create_dir(&root).unwrap();
    fs::create_dir(dir.0.join("outside")).unwrap();
    fs::create_dir(root.join("inside")).unwrap();
    std::os::unix::fs::symlink("../outside", root.join("link")).unwrap();
    let main = root.join("main.stav");
    for (parent, expected) in [
        ("inside", None),
        ("missing", Some("E0701")),
        ("link", Some("E0702")),
    ] {
        let module = format!("{parent}/unsaved.stav");
        let mut server = initialized(json!({}));
        open(&mut server, &root.join(&module), "let n = 1\n");
        open(
            &mut server,
            &main,
            &format!("import \"./{module}\" as lib\nstruct Root {{ n: Int = lib.n }}\n"),
        );
        let items = published(&mut server, &main);
        if let Some(code) = expected {
            assert_eq!(items[0]["code"], code, "{module}: {items}");
        } else {
            assert_eq!(items, json!([]), "{module}");
        }
    }
}

#[cfg(unix)]
#[test]
fn manifest_backing_buffer_edits_follow_stored_spelling() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("Shared/Nested")).unwrap();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    let target = dir.file("Shared/Nested/Data", valid);
    let alternate = dir.0.join("shared/nested/data");
    let alias = if alternate.is_file() {
        alternate
    } else {
        symlink("Shared", dir.0.join("linked")).unwrap();
        dir.0.join("linked/Nested/Data")
    };
    let manifest = dir.0.join("stav.pkg.stav");
    dir.file("stav.lock.stav", EMPTY_LOCK);
    let source = "struct Root {}\n";
    let main = dir.file("main.stav", source);
    fs::create_dir(dir.0.join("other")).unwrap();
    let other = dir.0.join("other/stav.pkg.stav");
    symlink(&target, &other).unwrap();
    for (link_target, buffer) in [(&target, &alias), (&alias, &target)] {
        symlink(link_target, &manifest).unwrap();
        let mut server = initialized(json!({}));
        open(&mut server, &main, source);
        assert_eq!(published(&mut server, &main), json!([]));
        open(&mut server, &other, "name = false\nversion = \"1\"\n");
        assert_eq!(published(&mut server, &main), json!([]));

        open(&mut server, buffer, "name = 1\nversion = \"1\"\n");
        let items = published(&mut server, &main);
        assert_eq!(items[0]["code"], "E0401", "{items}");
        assert_eq!(
            items[0]["relatedInformation"][0]["location"]["uri"],
            uri(buffer)
        );
        server.handle(&did_change(buffer, 2, valid));
        assert_eq!(published(&mut server, &main), json!([]));
        fs::remove_file(&manifest).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn manifest_consumers_track_directory_aliases_below_a_search_only_parent() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    for (dependency, backing) in [(false, false), (false, true), (true, false)] {
        let dir = Dir::new();
        let parent = dir.0.join("packages");
        let app = parent.join("App");
        let alternate = parent.join("app");
        fs::create_dir_all(&app).unwrap();
        if !alternate.is_dir() {
            symlink("App", &alternate).unwrap();
        }
        let valid = "name = \"app\"\nversion = \"1\"\n";
        let invalid = "name = false\nversion = \"1\"\n";
        let name = if backing { "data" } else { "stav.pkg.stav" };
        fs::write(app.join(name), valid).unwrap();
        if backing {
            symlink(name, app.join("stav.pkg.stav")).unwrap();
        }
        let program = "struct Root {}\n";
        let main = if dependency {
            fs::create_dir(dir.0.join("sub")).unwrap();
            let path = "sub/../packages/App";
            dir.file(
                "stav.pkg.stav",
                &format!("{valid}deps.app.path = \"{path}\"\n"),
            );
            dir.file(
                "stav.lock.stav",
                &format!("format = 1\npackages = exact({{ app = {{ version = \"1\", path = \"{path}\" }} }})\n"),
            );
            dir.file("main.stav", program)
        } else {
            dir.file("packages/App/stav.lock.stav", EMPTY_LOCK);
            dir.file("packages/App/main.stav", program)
        };
        let opened = alternate.join(name);
        let alias = dir.0.join("alias");
        symlink(app.join(name), &alias).unwrap();
        let other = alternate.join("other");
        fs::hard_link(&opened, &other).unwrap();
        let permissions = parent.metadata().unwrap().permissions();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o111)).unwrap();
        let mut server = initialized(json!({}));
        open(&mut server, &other, invalid);
        open(&mut server, &main, program);
        let disk = published(&mut server, &main);
        server.handle(&did_change(&other, 2, invalid));
        let unrelated = server.diagnostics();
        open(&mut server, &alias, &format!("\n\n{invalid}"));
        open(&mut server, &opened, invalid);
        let on_open = published(&mut server, &main);
        server.handle(&did_change(&opened, 2, &format!("\n{invalid}")));
        let on_change = published(&mut server, &main);
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(&opened)}}),
        );
        let on_close = published(&mut server, &main);
        fs::set_permissions(&parent, permissions).unwrap();
        assert_eq!(disk, json!([]));
        assert_eq!(unrelated.len(), 1, "{unrelated:?}");
        assert_eq!(unrelated[0]["params"]["uri"], uri(&other));
        for (items, buffer, line) in [
            (on_open, &opened, 0),
            (on_change, &opened, 1),
            (on_close, &alias, 2),
        ] {
            assert_eq!(items[0]["code"], "E0401", "{name}: {items}");
            let location = &items[0]["relatedInformation"][0]["location"];
            assert_eq!(location["uri"], uri(buffer), "{items}");
            assert_eq!(location["range"]["start"]["line"], line, "{items}");
        }
    }
}

#[cfg(unix)]
#[test]
fn manifest_consumers_distinguish_final_names_in_a_search_only_directory() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    for (hard_link, external_links) in [(false, 0), (false, 1), (false, 2), (true, 2)] {
        let dir = Dir::new();
        let valid = "name = \"app\"\nversion = \"1\"\n";
        let invalid = "name = false\nversion = \"1\"\n";
        let parent = dir.0.join("shared");
        fs::create_dir(&parent).unwrap();
        let target = dir.file("shared/Data", valid);
        for index in 0..external_links {
            fs::hard_link(&target, dir.0.join(format!("outside-{index}"))).unwrap();
        }
        let mut buffer = parent.join("data");
        let alias = buffer.exists() && !hard_link;
        if hard_link {
            if buffer.exists() {
                buffer = parent.join("other");
            }
            fs::hard_link(&target, &buffer).unwrap();
        } else if !alias {
            fs::write(&buffer, valid).unwrap();
        }
        symlink(&target, dir.0.join("stav.pkg.stav")).unwrap();
        dir.file("stav.lock.stav", EMPTY_LOCK);
        let program = "struct Root {}\n";
        let main = dir.file("main.stav", program);
        let consumer_update = |server: &mut Server| {
            server
                .diagnostics()
                .into_iter()
                .find(|item| item["params"]["uri"] == uri(&main))
                .map(|item| item["params"]["diagnostics"].clone())
        };
        let permissions = parent.metadata().unwrap().permissions();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o111)).unwrap();
        let mut server = initialized(json!({}));
        open(&mut server, &main, program);
        assert_eq!(published(&mut server, &main), json!([]));
        open(&mut server, &buffer, invalid);
        let on_open = consumer_update(&mut server);
        server.handle(&did_change(&buffer, 2, &format!("\n{invalid}")));
        let on_edit = consumer_update(&mut server);
        server.handle(&did_change(&main, 2, program));
        let refreshed = published(&mut server, &main);
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(&buffer)}}),
        );
        let on_close = consumer_update(&mut server);
        fs::set_permissions(&parent, permissions).unwrap();
        if alias {
            assert_eq!(on_close, Some(json!([])));
            assert_eq!(on_edit.as_ref(), Some(&refreshed));
            for (update, line) in [(on_open, 0), (on_edit, 1)] {
                let items = update.expect("the consumer is refreshed");
                assert_eq!(items[0]["code"], "E0401", "{items}");
                let at = &items[0]["relatedInformation"][0]["location"];
                assert_eq!(at["uri"], uri(&buffer));
                assert_eq!(at["range"]["start"]["line"], line);
            }
        } else {
            assert_eq!([on_open, on_edit, on_close], [None, None, None]);
            assert_eq!(refreshed, json!([]));
        }
    }
}

#[cfg(unix)]
fn link_reserved_spellings(manifest: &Path) -> PathBuf {
    let name = manifest
        .file_name()
        .expect("the fixture manifest has a file name")
        .to_str()
        .expect("the fixture manifest name is valid UTF-8");
    let parent = manifest
        .parent()
        .expect("the fixture manifest has a parent directory");
    let selected = manifest.with_file_name(format!("S{}", &name[1..]));
    let mut variants = vec![name.to_ascii_uppercase()];
    for (offset, byte) in name.bytes().enumerate() {
        if byte.is_ascii_alphabetic() {
            let mut variant = name.to_owned();
            variant[offset..=offset].make_ascii_uppercase();
            variants.push(variant);
        }
    }
    for (index, variant) in variants.iter().enumerate() {
        let path = parent.join(variant);
        if path.symlink_metadata().is_ok() {
            // A case-insensitive lookup uses one entry for several spellings.
            fs::hard_link(manifest, parent.join(format!("link-{index}")))
                .expect("the fixture supports a hard link under a distinct name");
        } else {
            fs::hard_link(manifest, path)
                .expect("the fixture supports a hard link under a case variant");
        }
    }
    selected
}

#[cfg(unix)]
fn with_directory_listing_denied(parent: &Path, check: impl FnOnce()) {
    use std::os::unix::fs::PermissionsExt;

    let permissions = parent
        .metadata()
        .expect("the fixture directory has readable metadata")
        .permissions();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o111))
        .expect("the fixture directory accepts execute-only permissions");
    if fs::read_dir(parent).is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied) {
        check();
    }
    fs::set_permissions(parent, permissions)
        .expect("the fixture directory permissions can be restored");
}

#[cfg(unix)]
#[test]
fn ambiguous_reserved_spellings_block_editor_queries_and_program_reads() {
    use std::os::unix::fs::symlink;

    for name in ["stav.pkg.stav", "stav.pkg", "stav.lock.stav", "stav.lock"] {
        let dir = Dir::new();
        fs::create_dir(dir.0.join("hidden")).unwrap();
        let entry = "struct Root { port: Int }\ninclude \"./part.stav\"\n";
        let manifest = dir.file(&format!("hidden/{name}"), entry);
        let selected = &link_reserved_spellings(&manifest);
        with_directory_listing_denied(manifest.parent().unwrap(), || {
            let alias = dir.0.join("entry.stav");
            symlink(selected, &alias).unwrap();
            let mut server = initialized(json!({}));
            let part = dir.file("part.stav", "port = 1\n");
            open(&mut server, &part, "port = 1\n");
            let items = published(&mut server, &part);
            assert!(items.to_string().contains("no entry file"), "{items}");

            let text = "struct Root{port:Int=2}\n";
            open(&mut server, selected, text);
            let items = published(&mut server, selected);
            assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
            assert_eq!(items[0]["code"], "E0701");
            assert_eq!(
                items[0]["range"]["start"],
                json!({"line": 0, "character": 0})
            );
            let message = items[0]["message"].as_str().unwrap();
            for piece in [selected.to_str().unwrap(), name, "ambig", "list"] {
                assert!(message.contains(piece), "{message}");
            }
            let store = stav_lsp::interface::Store::new(Vec::new(), dir.0.join("cache"));
            let reference = stav_lsp::interface::Reference::Path(selected.clone());
            assert_eq!(store.read(&reference).unwrap_err(), message);
            let host = "#! interface 1 stav 0.1.0\n#! root Config\nstruct Config {}\n";
            for origin in [selected, &alias] {
                let errors =
                    stav_lsp::interface::read_host(origin, host, stav::MemoryLoader::new(), &dir.0)
                        .unwrap_err();
                let diagnostic = &errors.iter().next().unwrap().diagnostic;
                assert_eq!(diagnostic.code, "E0727");
                assert!(diagnostic.message.contains(message), "{errors}");
            }
            let params = at(selected, text, "port");
            for (method, expected) in [
                ("hover", Value::Null),
                ("definition", Value::Null),
                ("completion", Value::Null),
                ("formatting", json!([])),
                ("documentSymbol", json!([])),
                ("semanticTokens/full", json!({"data": []})),
            ] {
                assert_eq!(
                    request(
                        &mut server,
                        &format!("textDocument/{method}"),
                        params.clone()
                    ),
                    expected,
                    "{method}"
                );
            }

            for (source, code) in [
                ("import \"./entry.stav\" as data\nstruct Root {}\n", "E0701"),
                ("#! host ./entry.stav\nstruct Root {}\n", "E0729"),
            ] {
                let main = dir.file("main.stav", source);
                open(&mut server, &main, source);
                let items = published(&mut server, &main);
                assert_eq!(items[0]["code"], code, "{items}");
                assert!(
                    items[0]["message"].as_str().unwrap().contains("ambig"),
                    "{items}"
                );
            }
        });
    }
}

#[cfg(unix)]
#[test]
fn ambiguous_manifest_buffers_cannot_override_confirmed_files() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    fs::create_dir(dir.0.join("pkg")).unwrap();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    let backing = dir.file("demo.config.stav", valid);
    let manifest = dir.0.join("pkg/stav.pkg.stav");
    symlink(&backing, &manifest).unwrap();
    dir.file("pkg/stav.lock.stav", EMPTY_LOCK);
    let consumer = dir.file("pkg/main.stav", "struct Root {}\n");
    let importing = "import \"./demo.config.stav\" as data\nstruct Root { n: Int = data.n }\n";
    let main = dir.file("main.stav", importing);
    let selected = &link_reserved_spellings(&manifest);
    with_directory_listing_denied(manifest.parent().unwrap(), || {
        let mut server = initialized(json!({}));
        open(&mut server, selected, "let n = false\n");
        open(&mut server, &consumer, "struct Root {}\n");
        assert_eq!(published(&mut server, &consumer), json!([]));
        open(&mut server, &manifest, "name = false\nversion = \"1\"\n");
        let items = published(&mut server, &consumer);
        assert_eq!(items[0]["code"], "E0401", "{items}");
        assert_eq!(
            items[0]["relatedInformation"][0]["location"]["uri"],
            uri(&manifest)
        );

        fs::write(&backing, "let n = 1\n").unwrap();
        open(&mut server, &main, importing);
        assert_eq!(published(&mut server, &main), json!([]));
    });
}

#[cfg(unix)]
#[test]
fn verified_separate_manifest_links_can_supply_program_source() {
    for can_list in [true, false] {
        let dir = Dir::new();
        let parent = dir.0.join("pkg");
        fs::create_dir(&parent).unwrap();
        let manifest = dir.file("pkg/stav.pkg.stav", "name = \"app\"\nversion = \"1\"\n");
        let selected = parent.join("Stav.pkg.stav");
        if selected.exists() {
            continue;
        }
        if can_list {
            link_reserved_spellings(&manifest);
        } else {
            fs::hard_link(&manifest, &selected).unwrap();
        }
        let source = "import \"./pkg/Stav.pkg.stav\" as lib\nstruct Root { n: Int = lib.n }\n";
        let main = dir.file("main.stav", source);
        let check = || {
            let mut server = initialized(json!({}));
            open(&mut server, &selected, "let n = 1\n");
            open(&mut server, &main, source);
            assert_eq!(published(&mut server, &main), json!([]));
        };
        if can_list {
            check();
        } else {
            with_directory_listing_denied(&parent, check);
        }
    }
}

#[test]
fn uppercase_manifest_name_is_an_ordinary_source_and_does_not_create_a_package() {
    let dir = Dir::new();
    let source = "let answer = 42\nstruct Root { n: Int = answer }\n";
    let module = dir.file("STAV.PKG.stav", source);
    let importing = "import \"./STAV.PKG.stav\" as lib\nstruct Root { n: Int = lib.answer }\n";
    let main = dir.file("main.stav", importing);
    let mut server = initialized(json!({}));
    open(&mut server, &main, importing);
    assert_eq!(published(&mut server, &main), json!([]));
    open(&mut server, &module, source);
    assert_eq!(published(&mut server, &module), json!([]));
    let invalid = "struct Root { n: Int = false }\n";
    server.handle(&did_change(&module, 2, invalid));
    let errors = published(&mut server, &module);
    assert_eq!(errors[0]["code"], "E0401", "{errors}");
    assert_eq!(errors[0]["range"]["start"], position(invalid, "false"));
}

#[test]
fn ordinary_program_locations_and_tokens_follow_the_open_uri() {
    let dir = Dir::new();
    let stored = dir.file("STAV.PKG.stav", "");
    let selected = dir.0.join("stav.pkg.stav");
    let path = if selected.is_file() {
        &selected
    } else {
        &stored
    };
    let opened = uri(path).replacen("file://", "file://localhost", 1);
    let text = "struct Root { n: Int }\nn = 1\nn = 2\n";
    let mut server = initialized(json!({}));
    open(&mut server, &stored, "let other = false\n");
    notify(
        &mut server,
        "textDocument/didOpen",
        json!({"textDocument": {"uri": opened, "text": text}}),
    );
    let published = server
        .diagnostics()
        .into_iter()
        .find(|m| m["params"]["uri"] == opened)
        .unwrap();
    let error = &published["params"]["diagnostics"][0];
    assert_eq!(error["code"], "E0501");
    let labels = error["relatedInformation"].as_array().unwrap();
    assert_eq!(labels.len(), 2);
    for (label, line) in labels.iter().zip([1, 2]) {
        assert_eq!(label["location"]["uri"], opened);
        assert_eq!(label["location"]["range"]["start"]["line"], line);
    }

    let edited = "let count = 123\nstruct Root { n: Int = count }\n";
    notify(
        &mut server,
        "textDocument/didChange",
        json!({"textDocument": {"uri": opened}, "contentChanges": [{"text": edited}]}),
    );
    let params = json!({"textDocument": {"uri": opened}, "position": position(edited, "count }")});
    let definition = request(&mut server, "textDocument/definition", params.clone());
    assert_eq!(definition["uri"], opened);
    assert_eq!(definition["range"]["start"], position(edited, "count ="));
    let tokens = request(&mut server, "textDocument/semanticTokens/full", params);
    let control = dir.file("ordinary.stav", edited);
    open(&mut server, &control, edited);
    let expected = request(
        &mut server,
        "textDocument/semanticTokens/full",
        json!({"textDocument": {"uri": uri(&control)}}),
    );
    assert!(!expected["data"].as_array().unwrap().is_empty());
    assert_eq!(tokens, expected);
}

#[test]
fn unsaved_manifest_adds_a_package_root_until_closed() {
    let dir = Dir::new();
    let path = dir.0.join("demo.config.stav");
    let program = "struct Root { n: Int = 0 }\n";
    let manifest = dir.0.join("stav.pkg.stav");
    let mut server = initialized(json!({}));
    open(&mut server, &path, program);
    assert_eq!(published(&mut server, &path), json!([]));
    open(&mut server, &manifest, "name = \"app\"\nversion = \"0\"\n");
    assert_eq!(published(&mut server, &path)[0]["code"], "E0723");
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri": uri(&manifest)}}),
    );
    assert_eq!(published(&mut server, &path), json!([]));
}

#[test]
fn a_sibling_program_tracks_an_unsaved_legacy_manifest() {
    let dir = Dir::new();
    let source = "struct Root {}\n";
    let main = dir.file("main.stav", source);
    let old = dir.0.join("stav.pkg");
    let current = dir.0.join("stav.pkg.stav");
    let mut server = initialized(json!({}));
    open(&mut server, &main, source);
    assert_eq!(published(&mut server, &main), json!([]));

    open(&mut server, &old, "");
    let migration = published(&mut server, &main);
    assert_eq!(migration[0]["code"], "E0701", "{migration}");
    assert!(
        migration[0]["message"]
            .as_str()
            .unwrap()
            .contains("save the manifest as `stav.pkg.stav`")
    );

    server.handle(&did_change(&old, 2, "struct Root {}"));
    let messages = server.diagnostics();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["params"]["uri"], uri(&old));
    assert_eq!(messages[0]["params"]["diagnostics"], migration);

    open(&mut server, &current, "name = \"app\"\nversion = \"1\"\n");
    assert_eq!(published(&mut server, &main)[0]["code"], "E0723");
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&current)}}),
    );
    assert_eq!(published(&mut server, &main), migration);
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&old)}}),
    );
    assert_eq!(published(&mut server, &main), json!([]));
}

#[test]
fn package_imports_follow_open_root_and_dependency_manifests() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("util")).unwrap();
    let valid = "name = \"util\"\nversion = \"1\"\n";
    let dep = dir.file("util/stav.pkg.stav", valid);
    dir.file("util/lib.stav", LIB);
    let root_text = format!("{valid}deps.util.path = \"util\"\n");
    let root = dir.file("stav.pkg.stav", &root_text);
    dir.file(
        "stav.lock.stav",
        "format = 1\npackages = exact({ util = { version = \"1\", path = \"util\" } })\n",
    );
    let program = "import \"pkg/util\" as util\nstruct Root { n: Int = util.add(1, 2) }\n";
    let main = dir.file("main.stav", program);
    let mut server = initialized(json!({}));
    open(&mut server, &root, &root_text);
    open(&mut server, &main, program);
    assert_eq!(published(&mut server, &main), json!([]));
    notify(
        &mut server,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri(&root)}, "contentChanges":[{"text":valid}]}),
    );
    assert_eq!(published(&mut server, &main)[0]["code"], "E0723");
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&root)}}),
    );
    assert_eq!(published(&mut server, &main), json!([]));
    open(
        &mut server,
        &dep,
        &format!("{valid}deps.other.path = \"../other\"\n"),
    );
    assert_eq!(published(&mut server, &main)[0]["code"], "E0726");
    notify(
        &mut server,
        "textDocument/didChange",
        json!({"textDocument":{"uri":uri(&dep)}, "contentChanges":[{"text":valid}]}),
    );
    assert_eq!(published(&mut server, &main), json!([]));
}

#[test]
fn conflicting_manifest_assignments_link_both_open_buffer_ranges() {
    let dir = Dir::new();
    let path = dir.file("stav.pkg.stav", "");
    let text = "# 🦀\nname = \"app\"\nversion = \"1\"\nversion = \"2\"\n";
    let mut server = initialized(json!({}));
    open(&mut server, &path, text);
    let diagnostics = published(&mut server, &path);
    let item = &diagnostics[0];
    assert_eq!(item["code"], "E0501");
    let labels = item["relatedInformation"].as_array().unwrap();
    assert_eq!(labels.len(), 2);
    for (label, line) in labels.iter().zip([2, 3]) {
        assert_eq!(label["location"]["uri"], uri(&path));
        assert_eq!(
            label["location"]["range"],
            json!({
                "start": {"line":line, "character":10},
                "end": {"line":line, "character":13}
            })
        );
    }
}

#[test]
fn an_oversized_file_names_the_limit_and_no_host_setting() {
    let dir = Dir::new();
    let path = dir.0.join("app.stav");
    let mut server = initialized(json!({}));
    let text = format!("struct Root {{}}\n#{}", "x".repeat(stav::MAX_SOURCE_LEN));
    open(&mut server, &path, &text);
    let diagnostics = published(&mut server, &path);
    let message = diagnostics[0]["message"].as_str().unwrap();
    assert!(
        message.ends_with("is larger than 4 MiB\nhelp: split the file"),
        "{message}"
    );
}

#[test]
fn oversized_manifests_have_no_formatting_symbols_or_tokens() {
    let dir = Dir::new();
    let path = dir.0.join("stav.pkg.stav");
    let mut server = initialized(json!({}));
    let text = format!("struct Root {{  }}\n#{}", "x".repeat(stav::MAX_SOURCE_LEN));
    open(&mut server, &path, &text);
    assert_eq!(published(&mut server, &path)[0]["code"], "E0706");
    let params = json!({"textDocument":{"uri": uri(&path)}});
    for method in ["textDocument/formatting", "textDocument/documentSymbol"] {
        assert_eq!(request(&mut server, method, params.clone()), json!([]));
    }
    assert_eq!(
        request(&mut server, "textDocument/semanticTokens/full", params)["data"],
        json!([])
    );
}

#[cfg(unix)]
#[test]
fn manifest_aliases_cannot_be_entries_imports_or_includers() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("nested")).unwrap();
    let backing = dir.file(
        "nested/demo.config.stav",
        "struct Root { port: Int }\ninclude \"./part.stav\"\n",
    );
    let manifest = dir.0.join("nested/stav.pkg.stav");
    std::os::unix::fs::symlink("demo.config.stav", &manifest).unwrap();
    let alias = dir.0.join("alias.stav");
    std::os::unix::fs::symlink(&manifest, &alias).unwrap();
    let part = dir.file("part.stav", "port = 3\n");
    let mut server = initialized(json!({}));
    open(&mut server, &part, "port = 3\n");
    assert!(
        published(&mut server, &part)[0]["message"]
            .as_str()
            .unwrap()
            .contains("no entry file")
    );
    let invalid = "#! interface api\nname = \"app\"\nversion = 3\n";
    open(&mut server, &alias, invalid);
    let items = published(&mut server, &alias);
    assert_eq!(items[0]["code"], "E0401", "{items}");
    let program = "import \"./alias.stav\" as data\nstruct Root {}\n";
    let main = dir.file("main.stav", program);
    open(&mut server, &main, program);
    assert!(
        published(&mut server, &main)
            .to_string()
            .contains("package manifest")
    );
    fs::write(&backing, LIB).unwrap();
    let ordinary = dir.0.join("ordinary.stav");
    std::os::unix::fs::symlink(&backing, &ordinary).unwrap();
    for module in ["nested/demo.config.stav", "ordinary.stav"] {
        let source =
            format!("import \"./{module}\" as lib\nstruct Root {{ n: Int = lib.add(1, 2) }}\n");
        server.handle(&did_change(&main, 2, &source));
        assert_eq!(published(&mut server, &main), json!([]), "{module}");
    }
}

#[test]
fn an_unsaved_manifest_bounds_the_part_entry_search() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("inner")).unwrap();
    dir.file(
        "entry.stav",
        "struct Root { n: Int }\ninclude \"./inner/part.stav\"\n",
    );
    let text = "n = \"wrong\"\n";
    let part = dir.file("inner/part.stav", text);
    let mut server = initialized(json!({}));
    open(&mut server, &part, text);
    assert_eq!(published(&mut server, &part)[0]["code"], "E0401");
    #[cfg(unix)]
    std::os::unix::fs::symlink("inner/stav.pkg", dir.0.join("alias")).unwrap();
    for name in [
        "inner/stav.pkg.stav",
        "inner/stav.pkg",
        #[cfg(unix)]
        "alias",
    ] {
        let path = dir.0.join(name);
        open(&mut server, &path, "name = \"app\"\nversion = \"1\"\n");
        let diagnostics = published(&mut server, &part);
        assert!(
            diagnostics.to_string().contains("no entry file"),
            "{name}: {diagnostics}"
        );
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(&path)}}),
        );
        assert_eq!(published(&mut server, &part)[0]["code"], "E0401", "{name}");
    }
}

#[test]
fn manifest_consumers_prefer_the_exact_open_path_spelling() {
    let valid = "name = \"app\"\nversion = \"1\"\n";
    let invalid = "\nname = \"app\"\nversion = false\n";
    let program = "struct Root {}\n";
    for (directory, alias_directory) in [
        ("pkg", "pkg/."),
        ("pkg", "pkg/"),
        ("pkg/./nested", "pkg/.//nested"),
    ] {
        let dir = Dir::new();
        fs::create_dir_all(dir.0.join(directory)).unwrap();
        let manifest = dir.file(&format!("{directory}/stav.pkg.stav"), valid);
        let alias = dir.0.join(format!("{alias_directory}/stav.pkg.stav"));
        dir.file(&format!("{directory}/stav.lock.stav"), EMPTY_LOCK);
        let main = dir.file(&format!("{directory}/main.stav"), program);
        let mut server = initialized(json!({}));
        open(&mut server, &manifest, valid);
        open(&mut server, &alias, invalid);
        open(&mut server, &main, program);

        let check = |server: &mut Server, bad: Option<&Path>, selected: &Path| {
            let messages = server.diagnostics();
            let items = |path: &Path| {
                &messages
                    .iter()
                    .find(|m| m["params"]["uri"] == uri(path))
                    .unwrap()["params"]["diagnostics"]
            };
            for path in [&manifest, &alias] {
                if bad.is_some_and(|bad| bad.as_os_str() == path.as_os_str()) {
                    assert_eq!(items(path)[0]["code"], "E0401");
                    assert_eq!(items(path)[0]["range"]["start"], position(invalid, "false"));
                } else {
                    assert_eq!(items(path), &json!([]));
                }
            }
            if bad.is_some_and(|bad| bad.as_os_str() == selected.as_os_str()) {
                let item = &items(&main)[0];
                assert_eq!(item["code"], "E0401");
                let location = &item["relatedInformation"][0]["location"];
                assert_eq!(location["uri"], uri(selected));
                assert_eq!(location["range"], items(selected)[0]["range"]);
            } else {
                assert_eq!(items(&main), &json!([]));
            }
        };
        check(&mut server, Some(&alias), &manifest);
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(&manifest)}}),
        );
        check(&mut server, Some(&alias), &alias);
        server.handle(&did_change(&alias, 2, valid));
        assert_eq!(published(&mut server, &main), json!([]));
        open(&mut server, &manifest, invalid);
        check(&mut server, Some(&manifest), &manifest);
        server.handle(&did_change(&manifest, 2, valid));
        check(&mut server, None, &manifest);
    }
}

#[cfg(unix)]
#[test]
fn manifest_diagnostics_follow_the_requested_directory_spelling() {
    use std::os::unix::fs::symlink;

    let valid = "name = \"app\"\nversion = \"1\"\n";
    let invalid = "\nname = \"app\"\nversion = false\n";
    let program = "struct Root {}\n";
    for separator in ["/./", "//", "/././"] {
        for layout in ["sibling", "link-target", "link-parent"] {
            let dir = Dir::new();
            fs::create_dir_all(dir.0.join("pkg/shared")).unwrap();
            dir.file("pkg/stav.lock.stav", EMPTY_LOCK);
            let plain = if layout == "sibling" {
                dir.file("pkg/stav.pkg.stav", valid)
            } else {
                let target = if layout == "link-target" {
                    format!("shared{separator}stav.pkg.stav")
                } else {
                    "shared/stav.pkg.stav".to_owned()
                };
                symlink(target, dir.0.join("pkg/stav.pkg.stav")).unwrap();
                dir.file("pkg/shared/stav.pkg.stav", valid)
            };
            let (main, selected) = match layout {
                "sibling" => (
                    format!("pkg{separator}main.stav"),
                    format!("pkg{separator}stav.pkg.stav"),
                ),
                "link-target" => (
                    "pkg/main.stav".to_owned(),
                    format!("pkg/shared{separator}stav.pkg.stav"),
                ),
                _ => (
                    format!("pkg{separator}main.stav"),
                    format!("pkg{separator}shared/stav.pkg.stav"),
                ),
            };
            let main = dir.file(&main, program);
            let selected = dir.0.join(selected);
            let mut server = initialized(json!({}));
            open(&mut server, &plain, valid);
            open(&mut server, &selected, invalid);
            open(&mut server, &main, program);
            let check = |server: &mut Server, expected: &Path| {
                let items = published(server, &main);
                assert_eq!(items[0]["code"], "E0401", "{main:?}: {items}");
                let location = &items[0]["relatedInformation"][0]["location"];
                assert_eq!(location["uri"], uri(expected));
                assert_eq!(location["range"]["start"], position(invalid, "false"));
            };
            check(&mut server, &selected);
            server.handle(&did_change(&selected, 2, valid));
            server.handle(&did_change(&plain, 2, invalid));
            assert_eq!(published(&mut server, &main), json!([]));
            notify(
                &mut server,
                "textDocument/didClose",
                json!({"textDocument": {"uri": uri(&selected)}}),
            );
            check(&mut server, &plain);
        }
    }
}

#[cfg(unix)]
#[test]
fn linked_manifest_diagnostics_prefer_the_target_spelling_open_in_the_editor() {
    use std::os::unix::fs::symlink;

    let valid = "name = \"app\"\nversion = \"1\"\n";
    let invalid = "\nname = \"app\"\nversion = 3\n";
    let program = "struct Root {}\n";
    for target in ["STAV.PKG.STAV", "stav.pkg.stav"] {
        let dir = Dir::new();
        fs::create_dir(dir.0.join("shared")).unwrap();
        let lower = dir.file("shared/stav.pkg.stav", valid);
        let upper = dir.0.join("shared/STAV.PKG.STAV");
        if !upper.exists() {
            symlink("stav.pkg.stav", &upper).unwrap();
        }
        symlink(target, dir.0.join("shared/link")).unwrap();
        symlink("shared/link", dir.0.join("stav.pkg.stav")).unwrap();
        dir.file("stav.lock.stav", EMPTY_LOCK);
        let main = dir.file("main.stav", program);
        let (selected, other) = if target == "STAV.PKG.STAV" {
            (&upper, &lower)
        } else {
            (&lower, &upper)
        };
        let mut server = initialized(json!({}));
        open(&mut server, other, valid);
        open(&mut server, selected, invalid);
        open(&mut server, &main, program);
        let check = |server: &mut Server, path: &Path| {
            let items = published(server, &main);
            assert_eq!(items[0]["code"], "E0401", "{items}");
            let location = &items[0]["relatedInformation"][0]["location"];
            assert_eq!(location["uri"], uri(path));
            assert_eq!(location["range"]["start"], position(invalid, "3"));
        };
        check(&mut server, selected);
        server.handle(&did_change(selected, 2, valid));
        server.handle(&did_change(other, 2, invalid));
        assert_eq!(published(&mut server, &main), json!([]));
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri(selected)}}),
        );
        check(&mut server, other);
    }
}

#[cfg(unix)]
#[test]
fn save_and_watch_refresh_missing_manifest_targets_for_all_consumers() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    fs::create_dir(dir.0.join("links")).unwrap();
    let alias = dir.0.join("open.stav");
    let middle = dir.0.join("links/middle");
    symlink("links/middle", &alias).unwrap();
    let program = "struct Root {}\n";
    let entries = [
        dir.file("first.stav", program),
        dir.file("second.stav", program),
    ];
    let mut server = initialized(json!({}));
    symlink("ordinary.stav", &middle).unwrap();
    open(&mut server, &alias, "name = \"app\"\nversion = false\n");
    for entry in &entries {
        open(&mut server, entry, program);
    }
    let check = |server: &mut Server, selected: bool| {
        let messages = server.diagnostics();
        for entry in &entries {
            let items = &messages
                .iter()
                .find(|m| m["params"]["uri"] == uri(entry))
                .unwrap()["params"]["diagnostics"];
            if selected {
                assert_eq!(items[0]["code"], "E0401", "{items}");
                assert_eq!(
                    items[0]["relatedInformation"][0]["location"]["uri"],
                    uri(&alias)
                );
            } else {
                assert_eq!(items, &json!([]));
            }
        }
    };
    check(&mut server, false);
    fs::remove_file(&middle).unwrap();
    symlink("../stav.pkg.stav", &middle).unwrap();
    notify(
        &mut server,
        "textDocument/didSave",
        json!({"textDocument": {"uri": uri(&alias)}}),
    );
    check(&mut server, true);
    fs::remove_file(&middle).unwrap();
    symlink("ordinary.stav", &middle).unwrap();
    notify(
        &mut server,
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": uri(&middle), "type": 2}]}),
    );
    check(&mut server, false);
}

#[cfg(unix)]
#[test]
fn an_import_follows_a_retargeted_open_buffer_after_a_refresh() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let source = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.value }\n";
    let main = dir.file("main.stav", source);
    dir.file("lib.stav", "let value = 1\n");
    let alias = dir.0.join("alias.stav");
    symlink("missing.stav", &alias).unwrap();
    let mut server = initialized(json!({}));
    open(&mut server, &alias, "let value = false\n");
    open(&mut server, &main, source);
    assert_eq!(published(&mut server, &main), json!([]));

    fs::remove_file(&alias).unwrap();
    symlink("lib.stav", &alias).unwrap();
    notify(
        &mut server,
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{"uri": uri(&alias), "type": 2}]}),
    );
    assert_eq!(published(&mut server, &main)[0]["code"], "E0401");
    fs::remove_file(&alias).unwrap();
    symlink("missing.stav", &alias).unwrap();
    notify(
        &mut server,
        "textDocument/didSave",
        json!({"textDocument": {"uri": uri(&alias)}}),
    );
    assert_eq!(published(&mut server, &main), json!([]));
}

#[test]
fn program_diagnostics_link_to_root_and_dependency_manifest_edits() {
    for dependency in [false, true] {
        let dir = Dir::new();
        let valid = "name = \"util\"\nversion = \"1\"\n";
        let duplicate = "version = \"2\"\n";
        let manifest = if dependency {
            fs::create_dir(dir.0.join("util")).unwrap();
            dir.file(
                "stav.pkg.stav",
                &format!("{valid}deps.util.path = \"util\"\n"),
            );
            dir.file(
                "stav.lock.stav",
                "format = 1\npackages = exact({ util = { version = \"1\", path = \"util\" } })\n",
            );
            dir.file("util/stav.pkg.stav", &format!("{valid}{duplicate}"))
        } else {
            dir.file("stav.lock.stav", EMPTY_LOCK);
            dir.file("stav.pkg.stav", &format!("{valid}{duplicate}"))
        };
        let program = "struct Root {}\n";
        let main = dir.file("main.stav", program);
        let mut server = initialized(json!({}));
        open(&mut server, &main, program);
        let assert_conflict = |server: &mut Server, line: u32| {
            let items = published(server, &main);
            let item = &items[0];
            assert_eq!(item["code"], "E0501", "{items}");
            let related = item["relatedInformation"].as_array().unwrap();
            assert_eq!(related.len(), 2, "{item}");
            for (label, line) in related.iter().zip([line, line + 1]) {
                assert_eq!(
                    label["location"],
                    json!({
                        "uri": uri(&manifest),
                        "range": {
                            "start": {"line":line,"character":10},
                            "end": {"line":line,"character":13}
                        }
                    })
                );
            }
        };
        assert_conflict(&mut server, 1);
        open(&mut server, &manifest, &format!("\n{valid}{duplicate}"));
        assert_conflict(&mut server, 2);
        notify(
            &mut server,
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri(&manifest)},
                "contentChanges": [{"text": format!("\n\n{valid}{duplicate}")}]
            }),
        );
        assert_conflict(&mut server, 3);
        notify(
            &mut server,
            "textDocument/didChange",
            json!({
                "textDocument": {"uri": uri(&manifest)}, "contentChanges": [{"text": valid}]
            }),
        );
        assert_eq!(published(&mut server, &main), json!([]));
    }
}

#[cfg(unix)]
#[test]
fn a_path_dependency_prefers_the_manifest_open_under_its_declared_directory() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("real")).unwrap();
    std::os::unix::fs::symlink("real", dir.0.join("vendor")).unwrap();
    let valid = "name = \"util\"\nversion = \"1\"\n";
    let invalid = "name = \"util\"\nversion = 42\n";
    let canonical = dir.file("real/stav.pkg.stav", &format!("\n\n{invalid}"));
    let requested = dir.0.join("vendor/stav.pkg.stav");
    dir.file("real/lib.stav", LIB);
    let program = "import \"pkg/util\" as util\nstruct Root { n: Int = util.add(1, 2) }\n";
    let main = dir.file("main.stav", program);
    let assert_version = |server: &mut Server, path: &Path, line: u32| {
        let items = published(server, &main);
        assert_eq!(items[0]["code"], "E0401", "{items}");
        assert!(
            items[0]["message"]
                .as_str()
                .unwrap()
                .contains(&format!("`{}`", path.display())),
            "{items}"
        );
        assert_eq!(
            items[0]["relatedInformation"][0]["location"],
            json!({
                "uri": uri(path),
                "range": {
                    "start": {"line": line, "character": 10},
                    "end": {"line": line, "character": 12}
                }
            })
        );
    };
    fs::create_dir(dir.0.join("subdir")).unwrap();
    for dependency in ["vendor", "subdir/../vendor"] {
        dir.file(
            "stav.pkg.stav",
            &format!("{valid}deps.util.path = \"{dependency}\"\n"),
        );
        dir.file(
            "stav.lock.stav",
            &format!("format = 1\npackages = exact({{ util = {{ version = \"1\", path = \"{dependency}\" }} }})\n"),
        );
        let mut server = initialized(json!({}));
        open(&mut server, &canonical, valid);
        open(&mut server, &requested, invalid);
        open(&mut server, &main, program);
        assert_version(&mut server, &requested, 1);
        server.handle(&did_change(&requested, 2, &format!("\n{invalid}")));
        assert_version(&mut server, &requested, 2);
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(&requested)}}),
        );
        assert_eq!(published(&mut server, &main), json!([]));
        server.handle(&did_change(&canonical, 2, invalid));
        assert_version(&mut server, &canonical, 1);
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(&canonical)}}),
        );
        assert_version(&mut server, &requested, 3);
    }
}

#[test]
fn program_diagnostics_link_only_to_locations_in_the_manifest() {
    let dir = Dir::new();
    let path = dir.file("stav.pkg.stav", "name = \"app\"\nversion = 7\n");
    let program = "struct Root {}\n";
    let main = dir.file("main.stav", program);
    let mut server = initialized(json!({}));
    open(&mut server, &main, program);
    let items = published(&mut server, &main);
    assert_eq!(items[0]["code"], "E0401", "{items}");
    let related = items[0]["relatedInformation"].as_array().unwrap();
    assert_eq!(related.len(), 1, "{items}");
    assert_eq!(
        related[0]["location"],
        json!({
            "uri": uri(&path), "range": {
                "start": {"line": 1, "character": 10},
                "end": {"line": 1, "character": 11}
            }
        })
    );
    open(&mut server, &path, "name = \"app\"\n");
    let items = published(&mut server, &main);
    assert_eq!(items[0]["code"], "E0801", "{items}");
    assert!(!items.to_string().contains("schema.stav"), "{items}");
}

#[cfg(unix)]
#[test]
fn invalid_manifest_entries_report_read_errors_and_bound_includers() {
    for (kind, linked) in [
        ("dangling", false),
        ("directory", false),
        ("directory", true),
        ("fifo", false),
        ("fifo", true),
    ] {
        let dir = Dir::new();
        fs::create_dir(dir.0.join("inner")).unwrap();
        let manifest = dir.0.join("inner/stav.pkg.stav");
        let target = if linked {
            let backing = dir.0.join("backing");
            std::os::unix::fs::symlink(&backing, &manifest).unwrap();
            backing
        } else {
            manifest.clone()
        };
        match kind {
            "dangling" => std::os::unix::fs::symlink("missing", &target).unwrap(),
            "directory" => fs::create_dir(&target).unwrap(),
            _ => assert!(
                std::process::Command::new("mkfifo")
                    .arg(&target)
                    .status()
                    .unwrap()
                    .success()
            ),
        }
        dir.file(
            "entry.stav",
            "struct Root { n: Int }\ninclude \"./inner/part.stav\"\n",
        );
        let source = "n = 1\n";
        let part = dir.file("inner/part.stav", source);
        let mut server = initialized(json!({}));
        open(&mut server, &part, source);
        let items = published(&mut server, &part);
        let messages = items.to_string();
        assert!(
            messages.contains("stav.pkg.stav") && messages.contains("the packages cannot be used"),
            "{items}"
        );
        assert!(messages.contains("no entry file"), "{items}");
        let alias = dir.0.join("selected.stav");
        std::os::unix::fs::symlink(&manifest, &alias).unwrap();
        for selected in [&manifest, &alias] {
            open(&mut server, selected, "name = \"app\"\nversion = \"1\"\n");
            let direct = published(&mut server, selected);
            if kind == "dangling" {
                assert_eq!(direct, json!([]));
            } else {
                assert_eq!(direct[0]["code"], "E0701", "{direct}");
                let message = direct[0]["message"].as_str().unwrap();
                assert!(message.contains(selected.to_str().unwrap()), "{message}");
                assert!(message.contains("not a regular file"), "{message}");
                let params = json!({"textDocument":{"uri": uri(selected)}});
                assert_eq!(
                    request(&mut server, "textDocument/semanticTokens/full", params)["data"],
                    json!([])
                );
            }
            server.handle(&did_change(&part, 2, source));
            let after = published(&mut server, &part);
            if kind == "dangling" {
                assert_eq!(after[0]["code"], "E0723");
            } else {
                assert_eq!(after, items, "{kind}");
            }
            notify(
                &mut server,
                "textDocument/didClose",
                json!({"textDocument":{"uri": uri(selected)}}),
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn cached_manifest_refusals_reach_the_editor_without_a_download() {
    use stav_lsp::interface::Store;
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let url = "https://example.org/interface";
    let cache = dir.0.join("cache/stav");
    let hosts = cache.join("hosts");
    fs::create_dir_all(&hosts).unwrap();
    let copy = hosts.join(format!("{}.stav", blake3::hash(url.as_bytes()).to_hex()));
    let source = format!("#! host {url}\nstruct Root {{}}\n");
    let entry = dir.file("main.stav", &source);
    for name in ["stav.pkg", "stav.pkg.stav"] {
        let manifest = hosts.join(name);
        symlink("missing", &manifest).unwrap();
        symlink(name, &copy).unwrap();
        for offline in [false, true] {
            let mut server = Server::new(Options {
                store: Some(Store::new(vec![], cache.clone())),
                offline,
                ..Options::default()
            });
            request(&mut server, "initialize", json!({"capabilities": {}}));
            open(&mut server, &entry, &source);
            let diagnostics = published(&mut server, &entry);
            assert_eq!(diagnostics[0]["code"], "E0727", "{diagnostics}");
            let message = diagnostics[0]["message"].as_str().unwrap();
            let reason = if name == "stav.pkg" {
                "was renamed to `stav.pkg.stav`"
            } else {
                "a package manifest cannot serve as a host interface"
            };
            let cause = copy.metadata().unwrap_err().to_string();
            for expected in [copy.to_str().unwrap(), reason, &cause] {
                assert!(message.contains(expected), "{message}");
            }
            assert!(server.requests().is_empty());
            assert!(server.fetches().is_empty());
        }
        fs::remove_file(&copy).unwrap();
        fs::remove_file(manifest).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn direct_manifest_checks_use_the_active_package_cache() {
    let name = format!("b3-{}", "a".repeat(64));
    // Give only the test subprocess a private XDG cache. The child only reads the fixture.
    let Some(base) = std::env::var_os("STAV_TEST_PRIVATE_CACHE") else {
        let dir = Dir::new();
        let cached = dir.0.join("stav/pkgs").join(&name);
        for path in [
            &cached,
            &dir.0.join(&name),
            &dir.0.join("stav/pkgs/b3-short"),
            &cached.join("nested"),
        ] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("stav.pkg.stav"), "").unwrap();
        }
        std::os::unix::fs::symlink(&cached, dir.0.join("alias")).unwrap();
        std::os::unix::fs::symlink(cached.join("stav.pkg.stav"), dir.0.join("alias.stav")).unwrap();
        let unsaved = dir
            .0
            .join("stav/pkgs")
            .join(format!("b3-{}", "b".repeat(64)));
        fs::create_dir(&unsaved).unwrap();
        std::os::unix::fs::symlink(unsaved, dir.0.join("unsaved")).unwrap();
        let legacy = cached.join("legacy");
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join("stav.pkg"), "").unwrap();
        let local = dir.0.join("local");
        fs::create_dir(&local).unwrap();
        let current = cached.join("stav.pkg.stav");
        fs::write(&current, "name = \"a\"\nversion = \"1\"\n").unwrap();
        std::os::unix::fs::symlink(current, local.join("stav.pkg")).unwrap();
        let linked = dir
            .0
            .join("stav/pkgs")
            .join(format!("b3-{}", "c".repeat(64)));
        let tree = dir.0.join("tree");
        fs::create_dir(&tree).unwrap();
        std::os::unix::fs::symlink(&tree, &linked).unwrap();
        std::os::unix::fs::symlink(&linked, dir.0.join("linked-cache")).unwrap();
        let local_manifest = dir.0.join(&name).join("stav.pkg.stav");
        for directory in [&tree, &cached] {
            std::os::unix::fs::symlink(&local_manifest, directory.join("stav.pkg")).unwrap();
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "direct_manifest_checks_use_the_active_package_cache",
            ])
            .env("STAV_TEST_PRIVATE_CACHE", &dir.0)
            .env("XDG_CACHE_HOME", &dir.0)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    };
    let base = PathBuf::from(base);
    let cache = base.join("stav/pkgs");
    let text = "name = \"a\"\nversion = \"1\"\ndeps.b.path = \"../b\"\n";
    let cached = cache.join(&name);
    let local = base.join(&name);
    let short = cache.join("b3-short");
    let nested = cached.join("nested");
    let alias = base.join("alias");
    let unsaved = base.join("unsaved");
    for (directory, path, downloaded) in [
        (&cached, cached.join("stav.pkg.stav"), true),
        (&cached, base.join("alias.stav"), true),
        (&alias, alias.join("stav.pkg.stav"), true),
        (&unsaved, unsaved.join("stav.pkg.stav"), true),
        (&local, local.join("stav.pkg.stav"), false),
        (&short, short.join("stav.pkg.stav"), false),
        (&nested, nested.join("stav.pkg.stav"), false),
    ] {
        let mut server = initialized(json!({}));
        open(&mut server, &path, text);
        let items = published(&mut server, &path);
        if downloaded {
            assert_eq!(items[0]["code"], "E0726", "{items}");
        } else {
            assert_eq!(items, json!([]));
        }
        let main = directory.join("main.stav");
        open(&mut server, &main, "struct Root {}\n");
        let items = published(&mut server, &main);
        assert_eq!(
            items[0]["code"],
            if downloaded { "E0726" } else { "E0723" },
            "{items}"
        );
        if downloaded {
            assert_eq!(
                items[0]["relatedInformation"][0]["location"]["uri"],
                uri(&path),
                "{items}"
            );
        }
    }
    for (dir, guidance) in [
        (base.join("local"), SAVED_LEGACY_GUIDANCE),
        (cached.clone(), "cannot migrate a cached package"),
        (base.join("linked-cache"), "cannot migrate a cached package"),
    ] {
        let path = dir.join("stav.pkg");
        let mut server = initialized(json!({}));
        open(&mut server, &path, text);
        let items = published(&mut server, &path);
        assert_eq!(items[0]["code"], "E0701", "{items}");
        assert!(
            items[0]["message"].as_str().unwrap().contains(guidance),
            "{path:?}: {items}"
        );
    }
    let main = cached.join("legacy/main.stav");
    let mut server = initialized(json!({}));
    open(&mut server, &main, "struct Root {}\n");
    let items = published(&mut server, &main);
    assert!(
        items
            .to_string()
            .contains("cannot migrate a cached package"),
        "{items}"
    );
    let path = cached.join("legacy/stav.pkg");
    open(&mut server, &path, "struct Root { n: Int = 1 / 0 }");
    let items = published(&mut server, &path);
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert!(
        items[0]["message"]
            .as_str()
            .unwrap()
            .contains("cannot migrate a cached package")
    );
}

#[cfg(unix)]
#[test]
fn directory_spellings_cannot_supply_manifest_text() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    dir.file("data", valid);
    dir.file("stav.lock.stav", EMPTY_LOCK);
    let main = dir.file("main.stav", "struct Root {}\n");
    symlink("data", dir.0.join("middle")).unwrap();
    symlink("middle", dir.0.join("stav.pkg.stav")).unwrap();

    for suffix in ["/", "/."] {
        let alias = dir.0.join("alias");
        symlink(format!("middle{suffix}"), &alias).unwrap();
        for buffer in [
            dir.0.join(format!("data{suffix}")),
            dir.0.join(format!("middle{suffix}")),
            dir.0.join(format!("stav.pkg.stav{suffix}")),
            alias.clone(),
        ] {
            let mut server = initialized(json!({}));
            open(&mut server, &buffer, "version = false\n");
            open(&mut server, &main, "struct Root {}\n");
            assert_eq!(published(&mut server, &main), json!([]), "{buffer:?}");
            server.handle(&did_change(&buffer, 2, "name = false\n"));
            let updates = server.diagnostics();
            assert!(
                updates
                    .iter()
                    .all(|item| item["params"]["uri"] != uri(&main)),
                "{updates:?}"
            );
        }
        fs::remove_file(alias).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn directory_spellings_of_manifest_buffers_report_errors_and_never_supply_text() {
    use std::os::unix::fs::symlink;

    for name in ["stav.pkg.stav", "stav.pkg"] {
        for state in ["missing", "file", "directory"] {
            let dir = Dir::new();
            let manifest = dir.0.join(name);
            match state {
                "file" => fs::write(&manifest, "name = \"pkg\"\nversion = \"1\"\n").unwrap(),
                "directory" => fs::create_dir(&manifest).unwrap(),
                _ => {}
            }
            dir.file("stav.lock.stav", EMPTY_LOCK);
            let source = "struct Root {}\n";
            let main = dir.file("main.stav", source);
            symlink(name, dir.0.join("alias")).unwrap();
            for (suffix, link) in [("/", "slash"), ("/.", "dot")] {
                symlink(format!("{name}{suffix}"), dir.0.join(link)).unwrap();
                for buffer in [
                    dir.0.join(format!("{name}{suffix}")),
                    dir.0.join(format!("alias{suffix}")),
                    dir.0.join(link),
                ] {
                    let mut server = initialized(json!({}));
                    open(&mut server, &main, source);
                    let baseline = published(&mut server, &main);
                    open(&mut server, &buffer, "name=false");
                    for version in [1, 2] {
                        if version == 2 {
                            server.handle(&did_change(&buffer, version, "version=false"));
                        }
                        let items = published(&mut server, &buffer);
                        assert_eq!(items[0]["code"], "E0701", "{state} {buffer:?}: {items}");
                        let message = items[0]["message"].as_str().unwrap();
                        assert!(message.contains(buffer.to_str().unwrap()), "{message}");
                        let cause = buffer.metadata().err().map_or_else(
                            || "not a regular file".to_owned(),
                            |error| error.to_string(),
                        );
                        assert!(message.contains(&cause), "{message}");
                        let params = json!({"textDocument":{"uri":uri(&buffer)}});
                        assert_eq!(
                            request(&mut server, "textDocument/formatting", params),
                            json!([])
                        );
                    }
                    server.handle(&did_change(&main, 2, source));
                    assert_eq!(published(&mut server, &main), baseline, "{buffer:?}");
                }
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn manifest_consumers_require_a_possible_backing_file() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    dir.file("stav.lock.stav", EMPTY_LOCK);
    let program = "struct Root {}\n";
    let main = dir.file("main.stav", program);
    let manifest = dir.0.join("stav.pkg.stav");
    let middle = dir.0.join("middle");
    symlink("middle", &manifest).unwrap();
    fs::create_dir(dir.0.join("directory")).unwrap();
    dir.file("file", "");
    symlink("missing", dir.0.join("dangling")).unwrap();
    symlink("cycle", dir.0.join("cycle")).unwrap();
    assert!(
        std::process::Command::new("mkfifo")
            .arg(dir.0.join("fifo"))
            .status()
            .unwrap()
            .success()
    );

    for target in [
        "missing/new",
        "file/new",
        "dangling/new",
        "cycle/new",
        "missing/../new",
        "file/../new",
        "directory",
        "fifo",
        "cycle",
        "directory/new",
    ] {
        symlink(target, &middle).unwrap();
        for buffer in [dir.0.join(target), middle.clone(), manifest.clone()] {
            let mut server = initialized(json!({}));
            open(&mut server, &main, program);
            let disk = published(&mut server, &main);
            assert!(disk.to_string().contains("cannot read"), "{target}: {disk}");
            open(&mut server, &buffer, valid);
            server.handle(&did_change(&main, 2, program));
            let items = published(&mut server, &main);
            if target == "directory/new" {
                assert_eq!(items, json!([]), "{buffer:?}");
            } else {
                assert_eq!(items, disk, "{target}, {buffer:?}");
            }
        }
        fs::remove_file(&middle).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_cyclic_file_buffer_reports_the_lookup_error_and_refuses_formatting() {
    let dir = Dir::new();
    let cycle = dir.0.join("cycle.stav");
    std::os::unix::fs::symlink("cycle.stav", &cycle).unwrap();
    let cause = cycle.metadata().unwrap_err().to_string();
    let mut server = initialized(json!({}));
    open(&mut server, &cycle, "struct Root{port:Int=1}\n");
    for version in [1, 2] {
        if version == 2 {
            server.handle(&did_change(&cycle, version, "struct Root{port:Int=2}\n"));
        }
        let items = published(&mut server, &cycle);
        assert_eq!(items[0]["code"], "E0701", "{items}");
        let message = items[0]["message"].as_str().unwrap();
        assert!(message.contains(cycle.to_str().unwrap()), "{message}");
        assert!(message.contains(&cause), "{message}");
        let params = json!({"textDocument": {"uri": uri(&cycle)}});
        assert_eq!(
            request(&mut server, "textDocument/formatting", params),
            json!([])
        );
    }
}

#[cfg(unix)]
#[test]
fn manifest_link_lookup_errors_reach_buffer_diagnostics_and_block_tokens() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = Dir::new();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    dir.file("file", valid);
    let denied = dir.0.join("denied");
    fs::create_dir(&denied).unwrap();
    dir.file("denied/data", valid);
    let permissions = denied.metadata().unwrap().permissions();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
    symlink(".", dir.0.join("hop")).unwrap();
    let manifest = dir.0.join("stav.pkg.stav");
    let alias = dir.0.join("alias.stav");
    symlink(&manifest, &alias).unwrap();

    for target in ["denied/data", "file/child", "stav.pkg.stav", "file"] {
        symlink(target, &manifest).unwrap();
        let selected = if target == "file" {
            dir.0.join("hop/".repeat(40)).join("stav.pkg.stav")
        } else {
            manifest.clone()
        };
        for path in [&selected, &alias] {
            let mut server = initialized(json!({}));
            open(&mut server, path, valid);
            let items = published(&mut server, path);
            let tokens = request(
                &mut server,
                "textDocument/semanticTokens/full",
                json!({"textDocument":{"uri": uri(path)}}),
            );
            match path.metadata() {
                Ok(file) => {
                    assert!(file.is_file());
                    assert_eq!(items, json!([]));
                    assert!(!tokens["data"].as_array().unwrap().is_empty());
                }
                Err(cause) => {
                    assert_ne!(cause.kind(), io::ErrorKind::NotFound);
                    assert_eq!(items[0]["code"], "E0701", "{path:?}: {items}");
                    let message = items[0]["message"].as_str().unwrap();
                    assert!(
                        message.contains(path.to_str().unwrap())
                            && message.contains(&cause.to_string()),
                        "{message}"
                    );
                    assert_eq!(tokens["data"], json!([]));
                }
            }
        }
        fs::remove_file(&manifest).unwrap();
    }
    fs::set_permissions(denied, permissions).unwrap();
}

#[cfg(unix)]
#[test]
fn directory_required_manifest_links_keep_the_disk_read_error() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    let data = dir.0.join("data");
    let manifest = dir.0.join("stav.pkg.stav");
    symlink("data", dir.0.join("middle")).unwrap();
    dir.file("stav.lock.stav", EMPTY_LOCK);
    let main = dir.file("main.stav", "struct Root {}\n");

    for saved in [false, true] {
        if saved {
            fs::write(&data, valid).unwrap();
        }
        for target in ["data/", "data/.", "middle/", "middle/."] {
            symlink(target, &manifest).unwrap();
            let mut server = initialized(json!({}));
            open(&mut server, &data, valid);
            open(&mut server, &main, "struct Root {}\n");
            let errors = published(&mut server, &main);
            assert!(
                errors.to_string().contains("cannot read")
                    && errors.to_string().contains("stav.pkg.stav"),
                "{target}: {errors}"
            );
            open(&mut server, &manifest, "version = false\n");
            let errors = published(&mut server, &manifest);
            let cause = manifest.metadata().unwrap_err();
            if cause.kind() == io::ErrorKind::NotFound {
                assert!(
                    errors
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|error| error["code"] == "E0401"),
                    "{target}: {errors}"
                );
            } else {
                assert_eq!(errors[0]["code"], "E0701", "{target}: {errors}");
                assert!(
                    errors[0]["message"]
                        .as_str()
                        .unwrap()
                        .contains(&cause.to_string()),
                    "{errors}"
                );
            }
            fs::remove_file(&manifest).unwrap();
        }
    }
}

#[cfg(unix)]
#[test]
fn directory_spellings_cannot_supply_an_imported_buffer() {
    let dir = Dir::new();
    let module = dir.file("lib.stav", "let n = 1\n");
    let program = "import \"./lib.stav\" as lib\nstruct Root { n: Int = lib.n }\n";
    let main = dir.file("main.stav", program);
    for suffix in ["/", "/."] {
        let mut server = initialized(json!({}));
        open(
            &mut server,
            &dir.0.join(format!("lib.stav{suffix}")),
            "let n = false\n",
        );
        open(&mut server, &main, program);
        assert_eq!(
            published(&mut server, &main),
            json!([]),
            "{module:?}{suffix}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_manifest_consumer_tracks_the_open_symlink_target() {
    let dir = Dir::new();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    let invalid = "name = \"app\"\nversion = 1\n";
    fs::create_dir(dir.0.join("data")).unwrap();
    let target = dir.file("data/stav.pkg", valid);
    let manifest = dir.0.join("stav.pkg.stav");
    std::os::unix::fs::symlink(&target, &manifest).unwrap();
    dir.file("stav.lock.stav", EMPTY_LOCK);
    let source = "struct Root {}\n";
    let main = dir.file("main.stav", source);
    let mut server = initialized(json!({}));
    open(&mut server, &main, source);
    assert_eq!(published(&mut server, &main), json!([]));
    open(&mut server, &target, invalid);
    let items = published(&mut server, &main);
    assert_eq!(items[0]["code"], "E0401");
    assert_eq!(
        items[0]["relatedInformation"][0]["location"]["uri"],
        uri(&target)
    );
    notify(
        &mut server,
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri(&target)}, "contentChanges": [{"text": valid}]
        }),
    );
    assert_eq!(published(&mut server, &main), json!([]));
    open(&mut server, &manifest, invalid);
    assert_eq!(published(&mut server, &main)[0]["code"], "E0401");
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument": {"uri": uri(&manifest)}}),
    );
    assert_eq!(published(&mut server, &main), json!([]));
    fs::write(&target, invalid).unwrap();
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument": {"uri": uri(&target)}}),
    );
    assert_eq!(published(&mut server, &main)[0]["code"], "E0401");
}

#[cfg(unix)]
#[test]
fn backing_file_edits_refresh_consumers_until_the_last_one_closes() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("sub")).unwrap();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    let invalid = "name = false\nversion = \"1\"\n";
    let data = dir.file("data.stav", valid);
    std::os::unix::fs::symlink(&data, dir.0.join("sub/stav.pkg.stav")).unwrap();
    dir.file("sub/stav.lock.stav", EMPTY_LOCK);
    let source = "struct Root {}\n";
    let other = dir.file("other.stav", source);
    let main = dir.file("sub/main.stav", source);
    let second = dir.file("sub/second.stav", source);
    let mut server = initialized(json!({}));
    open(&mut server, &data, valid);
    for path in [&other, &main, &second] {
        open(&mut server, path, source);
    }
    assert_eq!(published(&mut server, &main), json!([]));
    server.handle(&did_change(&data, 2, invalid));
    assert_eq!(published(&mut server, &main)[0]["code"], "E0401");
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&main)}}),
    );
    server.handle(&did_change(&other, 2, source));
    server.diagnostics();
    server.handle(&did_change(&data, 3, valid));
    assert_eq!(published(&mut server, &second), json!([]));
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&second)}}),
    );
    server.diagnostics();
    server.handle(&did_change(&data, 4, invalid));
    let messages = server.diagnostics();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0]["params"]["uri"], uri(&data));
}

#[cfg(unix)]
#[test]
fn a_blocked_document_stops_publishing_package_diagnostics() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("sub")).unwrap();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    let data = dir.file("data.stav", valid);
    std::os::unix::fs::symlink(&data, dir.0.join("sub/stav.pkg.stav")).unwrap();
    dir.file("sub/stav.lock.stav", EMPTY_LOCK);
    let source = "struct Root {}\n";
    let main = dir.file("sub/main.stav", source);
    let other = dir.file("other.stav", source);
    let mut server = initialized(json!({}));
    open(&mut server, &data, valid);
    open(&mut server, &main, source);
    open(&mut server, &other, source);
    assert_eq!(published(&mut server, &main), json!([]));

    server.handle(&did_change(&main, 2, "#! interface invalid\n"));
    server.handle(&did_change(&data, 2, "name = false\n"));
    let messages = server.diagnostics();
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages.iter().all(|m| m["params"]["uri"] != uri(&other)));
    server.handle(&did_change(&data, 3, valid));
    let messages = server.diagnostics();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0]["params"]["uri"], uri(&data));
}

#[cfg(unix)]
#[test]
fn backing_file_edits_follow_only_the_selected_part_analysis() {
    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("pkg/parts")).unwrap();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    let data = dir.file("data.stav", valid);
    std::os::unix::fs::symlink(&data, dir.0.join("pkg/stav.pkg.stav")).unwrap();
    dir.file("pkg/stav.lock.stav", EMPTY_LOCK);
    let root = dir.file(
        "pkg/main.stav",
        "struct Root { n: Int }\ninclude \"./parts/part.stav\"\n",
    );
    let source = "n = 1\n";
    let part = dir.file("pkg/parts/part.stav", source);
    let mut server = initialized(json!({}));
    open(&mut server, &data, valid);
    open(&mut server, &part, source);
    assert_eq!(published(&mut server, &part), json!([]));
    server.handle(&did_change(&data, 2, "name = false\nversion = \"1\"\n"));
    assert_eq!(published(&mut server, &part)[0]["code"], "E0401");

    server.handle(&did_change(&part, 2, "let n = 1\n"));
    assert_eq!(published(&mut server, &part), json!([]));
    server.handle(&did_change(&data, 3, valid));
    let messages = server.diagnostics();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0]["params"]["uri"], uri(&data));

    fs::write(root, "struct Root {}\n").unwrap();
    server.handle(&did_change(&part, 3, source));
    assert!(
        published(&mut server, &part)
            .to_string()
            .contains("no entry file")
    );
    server.handle(&did_change(&data, 4, "name = false\nversion = \"1\"\n"));
    let messages = server.diagnostics();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert_eq!(messages[0]["params"]["uri"], uri(&data));
}

#[cfg(unix)]
#[test]
fn manifest_consumers_follow_buffers_on_dangling_link_chains() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    fs::create_dir(dir.0.join("app")).unwrap();
    fs::create_dir(dir.0.join("shared")).unwrap();
    symlink("shared", dir.0.join("linked")).unwrap();
    symlink("../linked/middle", dir.0.join("app/stav.pkg.stav")).unwrap();
    symlink("new.stav", dir.0.join("shared/middle")).unwrap();
    symlink("linked/middle", dir.0.join("alias.stav")).unwrap();
    dir.file("app/stav.lock.stav", EMPTY_LOCK);
    let source = "struct Root {}\n";
    let main = dir.file("app/main.stav", source);
    fs::create_dir(dir.0.join("other")).unwrap();
    let unrelated = dir.file("other/unrelated.stav", source);
    for name in [
        "shared/new.stav",
        "linked/new.stav",
        "shared/middle",
        "alias.stav",
    ] {
        let path = dir.0.join(name);
        let mut server = initialized(json!({}));
        open(&mut server, &main, source);
        open(&mut server, &unrelated, source);
        let missing = published(&mut server, &main);
        assert!(missing.to_string().contains("cannot read"), "{missing}");
        open(&mut server, &path, "name = false\nversion = \"1\"\n");
        let items = published(&mut server, &main);
        assert_eq!(items[0]["code"], "E0401", "{name}: {items}");
        assert_eq!(
            items[0]["relatedInformation"][0]["location"]["uri"],
            uri(&path)
        );
        server.handle(&did_change(&path, 2, "name = \"app\"\nversion = \"1\"\n"));
        assert_eq!(published(&mut server, &main), json!([]), "{name}");
        server.handle(&did_change(&unrelated, 2, source));
        let publications = server.diagnostics();
        assert_eq!(publications.len(), 1, "{publications:?}");
        assert_eq!(publications[0]["params"]["uri"], uri(&unrelated));
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri(&path)}}),
        );
        assert_eq!(published(&mut server, &main), missing, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_directory_alias_prefers_the_open_logical_manifest_to_its_backing_file() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let package = dir.0.join("package");
    let linked = dir.0.join("linked");
    fs::create_dir(&package).unwrap();
    symlink(&package, &linked).unwrap();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    let backing = dir.file("data", valid);
    let manifest = package.join("stav.pkg.stav");
    fs::create_dir(dir.0.join("shared")).unwrap();
    let middle = dir.0.join("shared/stav.pkg.stav");
    symlink("../data", &middle).unwrap();
    symlink("../shared/stav.pkg.stav", &manifest).unwrap();
    let middle_alias = dir.0.join("middle.stav");
    symlink(&middle, &middle_alias).unwrap();
    let alias = dir.0.join("alias.stav");
    symlink(&manifest, &alias).unwrap();
    dir.file("package/stav.lock.stav", EMPTY_LOCK);
    let source = "struct Root {}\n";
    dir.file("package/main.stav", source);
    let main = linked.join("main.stav");
    let requested = linked.join("stav.pkg.stav");
    let mut server = initialized(json!({}));
    open(&mut server, &main, source);
    let invalid = "name = false\nversion = \"1\"\n";
    let paths = [
        &backing,
        &middle_alias,
        &middle,
        &alias,
        &manifest,
        &requested,
    ];
    let mut items = published(&mut server, &main);
    assert_eq!(items, json!([]));
    for (line, path) in paths.into_iter().enumerate() {
        open(
            &mut server,
            path,
            &format!("{}{invalid}", "\n".repeat(line)),
        );
        items = published(&mut server, &main);
        assert_eq!(
            items[0]["relatedInformation"][0]["location"]["uri"],
            uri(path),
            "{items}"
        );
    }
    for (line, path) in paths.into_iter().enumerate().rev() {
        assert_eq!(items[0]["code"], "E0401", "{items}");
        let location = &items[0]["relatedInformation"][0]["location"];
        assert_eq!(location["uri"], uri(path), "{items}");
        assert_eq!(location["range"]["start"]["line"], line, "{items}");
        server.handle(&did_change(path, 3, valid));
        assert_eq!(published(&mut server, &main), json!([]));
        notify(
            &mut server,
            "textDocument/didClose",
            json!({"textDocument": {"uri": uri(path)}}),
        );
        items = published(&mut server, &main);
    }
    assert_eq!(items, json!([]));
}

#[cfg(unix)]
#[test]
fn legacy_manifest_entries_bound_part_search_and_report_the_rename() {
    for dangling in [false, true] {
        let dir = Dir::new();
        fs::create_dir(dir.0.join("inner")).unwrap();
        if dangling {
            std::os::unix::fs::symlink("missing", dir.0.join("inner/stav.pkg")).unwrap();
        } else {
            dir.file("inner/stav.pkg", "");
        }
        dir.file(
            "entry.stav",
            "struct Root { n: Int }\ninclude \"./inner/part.stav\"\n",
        );
        let text = "n = 1\n";
        let part = dir.file("inner/part.stav", text);
        let mut server = initialized(json!({}));
        open(&mut server, &part, text);
        let items = published(&mut server, &part).to_string();
        assert!(items.contains("was renamed to `stav.pkg.stav`"), "{items}");
        assert!(
            items.contains(if dangling { "repair" } else { "stav fetch" }),
            "{items}"
        );
        assert!(items.contains("no entry file"), "{items}");
        if dangling {
            let old = dir.0.join("inner/stav.pkg");
            let cause = old.metadata().unwrap_err();
            assert!(items.contains(&cause.to_string()), "{items}");
        }
    }
}

const SAVED_LEGACY_GUIDANCE: &str = if cfg!(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "redox"
)) {
    "run `stav fetch` in its directory to migrate it"
} else {
    "verify the destination is unused, rename the manifest manually, then run `stav fetch`"
};

#[test]
fn legacy_buffers_only_report_migration_and_do_not_answer_program_queries() {
    let text = "struct Root { x: Int = 1 / 0 }";
    for (saved, current, help) in [
        (false, false, "save the manifest as"),
        (true, false, SAVED_LEGACY_GUIDANCE),
        (true, true, "review both entries"),
    ] {
        let dir = Dir::new();
        let path = dir.0.join("stav.pkg");
        if saved {
            fs::write(&path, text).unwrap();
        }
        if current {
            dir.file("stav.pkg.stav", "");
        }
        let mut server = initialized(json!({}));
        open(&mut server, &path, text);
        let items = published(&mut server, &path);
        assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
        let message = items[0]["message"].as_str().unwrap();
        assert!(
            message.contains("was renamed to `stav.pkg.stav`") && message.contains(help),
            "{items}"
        );
        assert!(!message.contains("cannot read"), "{message}");
        for method in [
            "textDocument/hover",
            "textDocument/completion",
            "textDocument/definition",
        ] {
            assert!(request(&mut server, method, at(&path, text, "Root")).is_null());
        }
        let params = json!({"textDocument":{"uri":uri(&path)}});
        for method in ["textDocument/documentSymbol", "textDocument/formatting"] {
            assert_eq!(request(&mut server, method, params.clone()), json!([]));
        }
        assert_eq!(
            request(&mut server, "textDocument/semanticTokens/full", params)["data"],
            json!([])
        );
        server.handle(&did_change(
            &path,
            2,
            "#! host https://example.com/interface\n",
        ));
        assert_eq!(published(&mut server, &path), items);
        assert!(server.requests().is_empty());
    }
}

#[cfg(unix)]
#[test]
fn missing_manifest_buffers_require_a_directory_at_the_selected_or_linked_parent() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let valid = "name = \"pkg\"\nversion = \"1\"\n";
    let middle = dir.0.join("middle");
    let alias = dir.0.join("alias.stav");
    symlink(&middle, &alias).unwrap();
    for parent in [dir.file("file", ""), dir.0.join("missing")] {
        let manifest = parent.join("stav.pkg.stav");
        symlink(&manifest, &middle).unwrap();
        for selected in [&manifest, &alias] {
            let cause = selected.metadata().unwrap_err();
            let mut server = initialized(json!({}));
            open(&mut server, selected, valid);
            let errors = published(&mut server, selected);
            assert_eq!(errors[0]["code"], "E0701", "{errors}");
            let message = errors[0]["message"].as_str().unwrap();
            assert!(message.contains(selected.to_str().unwrap()), "{message}");
            assert!(message.contains(&cause.to_string()), "{message}");
        }
        fs::remove_file(&middle).unwrap();
    }
    let manifest = dir.0.join("stav.pkg.stav");
    symlink("missing/data", &manifest).unwrap();
    let mut server = initialized(json!({}));
    open(&mut server, &manifest, "name = \"pkg\"\nversion = false\n");
    assert_eq!(published(&mut server, &manifest)[0]["code"], "E0401");
    server.handle(&did_change(&manifest, 2, valid));
    assert_eq!(published(&mut server, &manifest), json!([]));
    let selected = dir.0.join("manifest-link.stav");
    symlink(&manifest, &selected).unwrap();
    open(&mut server, &selected, valid);
    let errors = published(&mut server, &selected);
    assert_eq!(errors[0]["code"], "E0701", "{errors}");
    let message = errors[0]["message"].as_str().unwrap();
    assert!(message.contains(selected.to_str().unwrap()), "{message}");
}

#[cfg(unix)]
#[test]
fn legacy_buffers_require_a_possible_manifest_entry() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Dir::new();
    let denied = dir.0.join("denied");
    fs::create_dir(&denied).unwrap();
    let permissions = denied.metadata().unwrap().permissions();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
    for parent in [dir.file("file", ""), dir.0.join("missing"), denied.clone()] {
        let path = parent.join("stav.pkg");
        if parent == denied
            && path.symlink_metadata().unwrap_err().kind() != io::ErrorKind::PermissionDenied
        {
            continue;
        }
        let cause = path.symlink_metadata().unwrap_err().to_string();
        let mut server = initialized(json!({}));
        open(&mut server, &path, "");
        let items = published(&mut server, &path);
        assert_eq!(items[0]["code"], "E0701", "{items}");
        let message = items[0]["message"].as_str().unwrap();
        assert!(
            message.contains(&cause) && message.contains(path.to_str().unwrap()),
            "{message}"
        );
        assert!(
            !message.contains("rename") && !message.contains("migrat"),
            "{message}"
        );
    }
    fs::set_permissions(denied, permissions).unwrap();
}

#[cfg(unix)]
#[test]
fn legacy_target_lookup_errors_reach_the_manifest_and_its_siblings() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = Dir::new();
    let denied = dir.0.join("denied");
    fs::create_dir(&denied).unwrap();
    dir.file("denied/source", "");
    dir.file("regular", "");
    let old = dir.0.join("stav.pkg");
    let source = "struct Root {}\n";
    let main = dir.file("main.stav", source);
    let permissions = denied.metadata().unwrap().permissions();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
    for target in ["stav.pkg", "regular/child", "denied/source"] {
        symlink(target, &old).unwrap();
        if let Err(cause) = old.metadata() {
            for (path, text) in [(&old, ""), (&main, source)] {
                let mut server = initialized(json!({}));
                open(&mut server, path, text);
                let items = published(&mut server, path);
                assert_eq!(items[0]["code"], "E0701", "{items}");
                let message = items[0]["message"].as_str().unwrap();
                assert!(
                    message.contains("was renamed to `stav.pkg.stav`"),
                    "{message}"
                );
                assert!(
                    message.contains(old.to_str().unwrap()) && message.contains(&cause.to_string()),
                    "{message}"
                );
                assert!(
                    !message.contains("stav fetch") && !message.contains("repair"),
                    "{message}"
                );
            }
        } else {
            assert_eq!(target, "denied/source");
        }
        fs::remove_file(&old).unwrap();
    }
    fs::set_permissions(denied, permissions).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn legacy_guidance_uses_the_entire_selected_link_path() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    fs::create_dir(dir.0.join("sub")).unwrap();
    dir.file("sub/src", "");
    let old = dir.0.join("sub/stav.pkg");
    symlink("src", &old).unwrap();
    // Each lookup on the way stays far below the 40 links that a system
    // follows, because a lookup that it starts again counts its links twice.
    let mut target = old.clone();
    for name in (0..20).map(|n| format!("link{n}.stav")) {
        let link = dir.0.join(name);
        symlink(&target, &link).unwrap();
        target = link;
    }
    symlink(&target, dir.0.join("selected.stav")).unwrap();
    symlink(".", dir.0.join("hop")).unwrap();
    let path = dir.0.join("hop/".repeat(20)).join("selected.stav");
    let cause = path.metadata().unwrap_err().to_string();
    assert!(old.is_file());

    let mut server = initialized(json!({}));
    open(&mut server, &path, "");
    let items = published(&mut server, &path);
    assert_eq!(items[0]["code"], "E0701", "{items}");
    let message = items[0]["message"].as_str().unwrap();
    for expected in [
        path.to_str().unwrap(),
        old.to_str().unwrap(),
        &cause,
        "was renamed to `stav.pkg.stav`",
    ] {
        assert!(message.contains(expected), "{message}");
    }
    assert!(
        !message.contains("stav fetch") && !message.contains("repair"),
        "{message}"
    );
}

#[cfg(unix)]
#[test]
fn dangling_legacy_diagnostics_keep_the_selected_path_and_cause() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let old = dir.0.join("stav.pkg");
    let alias = dir.0.join("alias.stav");
    let current = dir.0.join("stav.pkg.stav");
    symlink("missing", &old).unwrap();
    symlink(&old, &alias).unwrap();
    for conflict in [false, true] {
        if conflict {
            symlink(&old, &current).unwrap();
        }
        for path in [&old, &alias] {
            let mut server = initialized(json!({}));
            open(&mut server, path, "");
            let items = published(&mut server, path);
            assert_eq!(items[0]["code"], "E0701", "{items}");
            let message = items[0]["message"].as_str().unwrap();
            let cause = path.metadata().unwrap_err();
            let failure = format!("cannot read `{}`: {cause}", path.display());
            let rename = format!("`{}` was renamed to `stav.pkg.stav`", old.display());
            let help = if conflict {
                "review both entries"
            } else {
                "repair the broken symbolic link"
            };
            for expected in [&failure, &rename, help] {
                assert!(message.contains(expected), "{message}");
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn legacy_conflict_advice_preserves_the_relative_link_target() {
    for name in ["stav.pkg.stav", "STAV.PKG.STAV"] {
        let dir = Dir::new();
        let target = dir.file(name, "");
        let old = dir.0.join("stav.pkg");
        std::os::unix::fs::symlink(name, &old).unwrap();
        let mut server = initialized(json!({}));
        open(&mut server, &old, "");
        let diagnostics = published(&mut server, &old);
        assert_eq!(diagnostics[0]["code"], "E0701", "{diagnostics}");
        let message = diagnostics[0]["message"].as_str().unwrap();
        if target.with_file_name("stav.pkg.stav").exists() {
            assert!(message.contains("review both entries"), "{message}");
            assert!(message.contains("symbolic link targets"), "{message}");
        } else {
            assert!(message.contains(SAVED_LEGACY_GUIDANCE), "{message}");
        }
    }
}

#[cfg(unix)]
#[test]
fn legacy_lookup_errors_preserve_saved_and_unsaved_conflicts() {
    let dir = Dir::new();
    let old = dir.0.join("stav.pkg");
    std::os::unix::fs::symlink("stav.pkg", &old).unwrap();
    let cause = old.metadata().unwrap_err().to_string();
    let current = dir.0.join("stav.pkg.stav");
    for saved in [false, true] {
        let mut server = initialized(json!({}));
        if saved {
            std::os::unix::fs::symlink("missing", &current).unwrap();
        } else {
            open(&mut server, &current, "");
        }
        open(&mut server, &old, "");
        let items = published(&mut server, &old);
        let message = items[0]["message"].as_str().unwrap();
        assert!(
            message.contains(&cause) && message.contains("review both entries"),
            "{message}"
        );
    }
}

#[cfg(unix)]
#[test]
fn legacy_sibling_discovery_uses_the_stored_name_and_permitted_lookup() {
    let dir = Dir::new();
    let ordinary = dir.file("STAV.PKG", "");
    let old = dir.0.join("stav.pkg");
    let source = "struct Root {}\n";
    let main = dir.file("main.stav", source);
    let check = || {
        let mut server = initialized(json!({}));
        open(&mut server, &main, source);
        published(&mut server, &main)
    };
    assert_eq!(check(), json!([]));
    fs::remove_file(ordinary).unwrap();
    fs::write(&old, "").unwrap();
    with_directory_listing_denied(&dir.0, || {
        let items = check();
        let message = items[0]["message"].as_str().unwrap();
        assert!(
            message.contains("was renamed to `stav.pkg.stav`"),
            "{message}"
        );
        if old
            .with_file_name("STAV.PKG")
            .symlink_metadata()
            .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            assert!(message.contains(SAVED_LEGACY_GUIDANCE), "{message}");
        }
    });
}

#[cfg(unix)]
#[test]
fn legacy_manifest_migration_advice_requires_verified_spelling() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Dir::new();
    let path = dir.file("stav.pkg", "");
    for variant in [
        "STAV.PKG", "Stav.pkg", "sTav.pkg", "stAv.pkg", "staV.pkg", "stav.Pkg", "stav.pKg",
        "stav.pkG",
    ] {
        let alias = dir.0.join(variant);
        if !alias.exists() {
            fs::hard_link(&path, alias).unwrap();
        }
    }
    let mut server = initialized(json!({}));
    let permissions = dir.0.metadata().unwrap().permissions();
    fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o111)).unwrap();
    let can_list = fs::read_dir(&dir.0).is_ok();
    open(&mut server, &path, "");
    let items = published(&mut server, &path);
    fs::set_permissions(&dir.0, permissions).unwrap();

    assert_eq!(items[0]["code"], "E0701", "{items}");
    let message = items[0]["message"].as_str().unwrap();
    if can_list {
        assert!(message.contains("stav fetch"), "{message}");
    } else {
        assert!(
            message.contains("verify the stored name is exactly `stav.pkg`"),
            "{message}"
        );
        assert!(message.contains("`stav.pkg.stav` is unused"), "{message}");
        assert!(!message.contains("stav fetch"), "{message}");
    }
}

#[cfg(unix)]
#[test]
fn legacy_links_cannot_supply_entries_modules_or_parts() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let source = "struct Root { x: Int }\ninclude \"./part.stav\"\n";
    fs::create_dir(dir.0.join("old")).unwrap();
    let legacy = dir.0.join("old/stav.pkg");
    symlink("../data", &legacy).unwrap();
    dir.file("data", source);
    let alias = dir.0.join("alias.stav");
    symlink(&legacy, &alias).unwrap();
    let mut server = initialized(json!({}));
    open(&mut server, &alias, source);
    let items = published(&mut server, &alias);
    assert_eq!(items.as_array().unwrap().len(), 1, "{items}");
    assert!(
        items.to_string().contains("was renamed to `stav.pkg.stav`"),
        "{items}"
    );
    let part = dir.file("part.stav", "x = 1\n");
    open(&mut server, &part, "x = 1\n");
    assert!(
        published(&mut server, &part)
            .to_string()
            .contains("no entry file")
    );
    let main = dir.0.join("main.stav");
    for alias_open in [true, false] {
        if !alias_open {
            notify(
                &mut server,
                "textDocument/didClose",
                json!({"textDocument": {"uri": uri(&alias)}}),
            );
        }
        for statement in ["import \"./alias.stav\" as lib", "include \"./alias.stav\""] {
            open(
                &mut server,
                &main,
                &format!("struct Root {{}}\n{statement}\n"),
            );
            let items = published(&mut server, &main);
            let message = items[0]["message"].as_str().unwrap();
            assert!(
                message.contains("stav.pkg` was renamed to `stav.pkg.stav`"),
                "{items}"
            );
        }
    }
    fs::remove_file(&legacy).unwrap();
    symlink("stav.pkg.stav", &legacy).unwrap();
    let valid = "name = \"app\"\nversion = \"1\"\n";
    open(&mut server, &alias, "name = \"app\"\nversion = false\n");
    assert_eq!(published(&mut server, &alias)[0]["code"], "E0401");
    server.handle(&did_change(&alias, 2, valid));
    assert_eq!(published(&mut server, &alias), json!([]));
    dir.file("old/stav.pkg.stav", valid);
    open(&mut server, &alias, valid);
    assert_eq!(published(&mut server, &alias), json!([]));
    for statement in ["import \"./alias.stav\" as lib", "include \"./alias.stav\""] {
        open(
            &mut server,
            &main,
            &format!("struct Root {{}}\n{statement}\n"),
        );
        let items = published(&mut server, &main);
        let message = items[0]["message"].as_str().unwrap();
        assert!(
            message.contains("package manifest cannot be used as program source"),
            "{items}"
        );
    }
    open(&mut server, &legacy, valid);
    assert!(
        published(&mut server, &legacy)
            .to_string()
            .contains("review both entries")
    );
}

#[test]
fn lock_edits_are_checked_and_highlighted_without_enabling_packages() {
    let dir = Dir::new();
    let lock = dir.file("stav.lock.stav", EMPTY_LOCK);
    let source = "struct Root { count: Int = 1 }\n";
    let main = dir.file("lock.stav", source);
    let (mut server, types) = server_with_token_types();
    let invalid = "# edited\nformat = 9\npackages = exact({})\n";
    open(&mut server, &lock, invalid);
    open(&mut server, &main, source);
    let messages = server.diagnostics();
    for (path, expected) in [(&main, 0), (&lock, 1)] {
        let items = &messages
            .iter()
            .find(|item| item["params"]["uri"] == uri(path))
            .unwrap()["params"]["diagnostics"];
        assert_eq!(items.as_array().unwrap().len(), expected, "{items}");
        if path == &lock {
            assert_eq!(items[0]["code"], "E0723");
            assert_eq!(items[0]["range"]["start"], position(invalid, "9"));
        }
    }
    let edit = "format = 1\npackages =";
    server.handle(&did_change(&lock, 2, edit));
    let tokens = decoded_tokens(&mut server, &lock, edit, &types);
    assert!(
        tokens.contains(&(1, 0, "packages".into(), "property", 0)),
        "{tokens:?}"
    );
    assert!(
        request(
            &mut server,
            "textDocument/completion",
            at(&lock, edit, "packages")
        )
        .is_null()
    );
    server.handle(&did_change(&lock, 3, EMPTY_LOCK));
    assert_eq!(published(&mut server, &lock), json!([]));
}

#[test]
fn a_consumer_recovers_from_legacy_missing_and_edited_locks() {
    let dir = Dir::new();
    dir.file("stav.pkg.stav", "name = \"app\"\nversion = \"1\"\n");
    let legacy = dir.file("stav.lock", r#"{"format":1,"packages":{}}"#);
    let current = dir.0.join("stav.lock.stav");
    let source = "struct Root {}\n";
    let main = dir.file("main.stav", source);
    let mut server = initialized(json!({}));
    open(&mut server, &main, source);
    open(&mut server, &legacy, source);
    for event in server.diagnostics() {
        let items = &event["params"]["diagnostics"];
        assert_eq!(items[0]["code"], "E0723", "{items}");
        assert!(items[0]["message"].as_str().unwrap().contains("stav fetch"));
    }
    assert!(!current.exists());
    open(&mut server, &current, EMPTY_LOCK);
    assert_eq!(published(&mut server, &main), json!([]));
    server.handle(&did_change(&current, 2, "let x = 1\n"));
    assert_eq!(published(&mut server, &main)[0]["code"], "E0723");
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&current)}}),
    );
    assert_eq!(published(&mut server, &main)[0]["code"], "E0723");
    fs::write(&current, EMPTY_LOCK).unwrap();
    notify(
        &mut server,
        "workspace/didChangeWatchedFiles",
        json!({"changes":[{"uri":uri(&current),"type":1}]}),
    );
    assert_eq!(published(&mut server, &main), json!([]));
    assert_eq!(
        fs::read_to_string(legacy).unwrap(),
        r#"{"format":1,"packages":{}}"#
    );
}

#[test]
fn an_unsaved_legacy_lock_needs_a_regular_file_before_fetch() {
    let dir = Dir::new();
    let legacy = dir.0.join("stav.lock");
    let mut server = initialized(json!({}));
    open(&mut server, &legacy, r#"{"format":1,"packages":{}}"#);
    let items = published(&mut server, &legacy);
    assert_eq!(items[0]["code"], "E0723");
    let message = items[0]["message"].as_str().unwrap();
    for expected in [
        "save the intended JSON",
        "regular file",
        "stav fetch",
        "stav.lock.stav",
    ] {
        assert!(message.contains(expected), "{message}");
    }
    assert!(!legacy.exists());
}

#[cfg(unix)]
#[test]
fn legacy_lock_guidance_distinguishes_disk_entries_and_open_documents() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let source = "struct Root {}\n";
    let main = dir.file("main.stav", source);
    dir.file("stav.pkg.stav", "name = \"app\"\nversion = \"1\"\n");
    let legacy = dir.0.join("stav.lock");
    let current = dir.0.join("stav.lock.stav");
    let json = r#"{"format":1,"packages":{}}"#;
    dir.file("pins", json);
    symlink("pins", &legacy).unwrap();
    let mut server = initialized(json!({}));
    open(&mut server, &legacy, json);
    open(&mut server, &main, source);
    let events = server.diagnostics();
    assert_eq!(events.len(), 2);
    for event in events {
        let item = &event["params"]["diagnostics"][0];
        assert_eq!(item["code"], "E0723");
        let message = item["message"].as_str().unwrap();
        assert!(
            message.contains("preserve the link and its target") && message.contains("stav fetch"),
            "{message}"
        );
    }

    open(&mut server, &current, EMPTY_LOCK);
    let message = published(&mut server, &legacy);
    assert!(
        message.to_string().contains("open `stav.lock.stav`"),
        "{message}"
    );
    assert!(!current.exists());

    fs::write(&current, EMPTY_LOCK).unwrap();
    notify(
        &mut server,
        "textDocument/didSave",
        json!({"textDocument":{"uri":uri(&current)}}),
    );
    let message = published(&mut server, &legacy);
    assert!(
        message
            .to_string()
            .contains("entry occupying `stav.lock.stav`"),
        "{message}"
    );
    assert_eq!(fs::read_link(&legacy).unwrap(), Path::new("pins"));
}

#[cfg(unix)]
#[test]
fn lock_consumers_prefer_the_requested_name_then_track_its_open_target() {
    let dir = Dir::new();
    dir.file("stav.pkg.stav", "name = \"app\"\nversion = \"1\"\n");
    let backing = dir.file("pins", EMPTY_LOCK);
    let current = dir.0.join("stav.lock.stav");
    std::os::unix::fs::symlink("pins", &current).unwrap();
    let source = "struct Root {}\n";
    let main = dir.file("main.stav", source);
    let mut server = initialized(json!({}));
    open(&mut server, &backing, "format = 9");
    open(&mut server, &current, EMPTY_LOCK);
    open(&mut server, &main, source);
    assert_eq!(published(&mut server, &main), json!([]));
    notify(
        &mut server,
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&current)}}),
    );
    let items = published(&mut server, &main);
    assert_eq!(items[0]["code"], "E0723");
    assert_eq!(
        items[0]["relatedInformation"][0]["location"]["uri"],
        uri(&backing)
    );
    server.handle(&did_change(&backing, 2, EMPTY_LOCK));
    assert_eq!(published(&mut server, &main), json!([]));
}

#[test]
fn only_an_encoded_filename_can_supply_an_open_import_with_a_hash() {
    let dir = Dir::new();
    let module = dir.file("lib#draft.stav", "let answer = 42\n");
    let source = "import \"./lib#draft.stav\" as lib\nstruct Root { n: Int = lib.answer }\n";
    let main = dir.file("main.stav", source);
    let literal = uri(&module);
    let encoded = literal.replace('#', "%23");
    for (opened, expected) in [(literal, None), (encoded, Some("E0401"))] {
        let mut server = initialized(json!({}));
        notify(
            &mut server,
            "textDocument/didOpen",
            json!({"textDocument":{"uri":opened,"text":"let answer = false\n"}}),
        );
        open(&mut server, &main, source);
        let items = published(&mut server, &main);
        match expected {
            None => assert_eq!(items, json!([])),
            Some(code) => assert_eq!(items[0]["code"], code, "{items}"),
        }
    }
}

#[test]
fn mixed_case_local_file_uris_preserve_lock_roles() {
    let dir = Dir::new();
    let mut server = initialized(json!({}));
    for name in ["stav.lock.stav", "stav.lock"] {
        let path = dir.file(name, "");
        let opened = uri(&path).replacen("file://", "FILE://LocalHost", 1);
        let doc = json!({"uri":opened,"text":"struct Root{}"});
        notify(
            &mut server,
            "textDocument/didOpen",
            json!({"textDocument":doc}),
        );
        let events = server.diagnostics();
        let params = events
            .iter()
            .map(|event| &event["params"])
            .find(|params| params["uri"] == opened)
            .unwrap();
        assert_eq!(params["diagnostics"][0]["code"], "E0723", "{params}");
        if name == "stav.lock" {
            assert_eq!(
                request(
                    &mut server,
                    "textDocument/formatting",
                    json!({"textDocument":doc})
                ),
                json!([])
            );
        }
    }
}

#[test]
fn invalid_local_lock_uris_report_a_filename_error() {
    let mut server = initialized(json!({}));
    for uri in [
        "file:///%FF/stav.lock.stav",
        "file:///%GG/stav.lock.stav",
        "file:///%00/stav.lock.stav",
        "file:///tmp/app/stav.lock.stav#L1",
        "file:///tmp/app/stav.lock.stav?view=1",
        "FiLe://LOCALHOST/tmp/app/stav.pkg.stav?",
        "file:/tmp/app/stav.pkg#",
        "file:stav.lock.stav",
    ] {
        let document = json!({"uri":uri, "text":"struct Root {}"});
        notify(
            &mut server,
            "textDocument/didOpen",
            json!({"textDocument":document}),
        );
        let events = server.diagnostics();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["params"]["uri"], uri);
        let item = &events[0]["params"]["diagnostics"][0];
        assert_eq!(item["code"], "E0701", "{uri}: {events:?}");
        assert!(item["message"].as_str().unwrap().contains("filename"));
        for method in ["textDocument/documentSymbol", "textDocument/formatting"] {
            assert_eq!(
                request(&mut server, method, json!({"textDocument":document})),
                json!([])
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn links_to_lock_documents_cannot_supply_program_source() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("nested")).unwrap();
    let entry = "struct Root { n: Int }\ninclude \"./part.stav\"\n";
    let main = dir.0.join("main.stav");
    let part = dir.file("part.stav", "n = 1\n");
    for name in ["stav.lock.stav", "stav.lock"] {
        let lock = dir.file(&format!("nested/{name}"), entry);
        let alias = dir.0.join("alias.stav");
        std::os::unix::fs::symlink(lock, &alias).unwrap();
        let mut server = initialized(json!({}));
        open(&mut server, &alias, entry);
        assert_eq!(published(&mut server, &alias)[0]["code"], "E0723");
        open(&mut server, &part, "n = 1\n");
        assert!(
            published(&mut server, &part)
                .to_string()
                .contains("no entry file")
        );
        for load in [
            "import \"./alias.stav\" as data",
            "include \"./alias.stav\"",
        ] {
            open(&mut server, &main, &format!("struct Root {{}}\n{load}\n"));
            let items = published(&mut server, &main);
            assert!(items.to_string().contains("package lock"), "{items}");
        }
        fs::remove_file(alias).unwrap();
    }
}
