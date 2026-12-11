//! Documents that name a host interface, checked by the language server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use stav_lsp::interface::Store;
use stav_lsp::{Options, Server};

const EDITOR: &str = "#! interface 1 stav 0.1.0\n#! root Config\n\n\
## The settings of the editor.\nstruct Config {\n  tab_width: Int = 4\n  name: Str\n}\n\n\
#! module editor/ui\n\n## The width of a text in columns.\nfn width(Str) -> Int\n";

const URL: &str = "https://example.com/editor.stav";

/// A directory of its own for one test: a repository for the documents,
/// a data directory and a cache directory.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "stav-lsp-hosts-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        for sub in ["repo/.jj", "data/stav/hosts", "cache/stav/hosts"] {
            fs::create_dir_all(path.join(sub)).expect("the directory is created");
        }
        Self(path.canonicalize().expect("the directory exists"))
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, text).expect("the file is written");
        path
    }

    fn options(&self, offline: bool) -> Options {
        Options {
            store: Some(Store::new(
                vec![self.0.join("data")],
                self.0.join("cache/stav"),
            )),
            offline,
            ..Options::default()
        }
    }

    /// Writes a copy of `text` for `URL`, checked `age` seconds ago.
    fn cache(&self, text: &str, age: u64) -> PathBuf {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_secs();
        let header = json!({"etag": "\"v1\"", "last_modified": null, "checked": now - age});
        let name = format!(
            "cache/stav/hosts/{}.stav",
            blake3::hash(URL.as_bytes()).to_hex()
        );
        self.file(&name, &format!("{header}\n{text}"))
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

fn server(options: Options) -> Server {
    let mut server = Server::new(options);
    let replies = server.handle(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"capabilities": {}}}),
    );
    assert!(replies[0]["result"]["capabilities"].is_object());
    server
}

fn open(server: &mut Server, path: &Path, text: &str) {
    let replies = server.handle(&json!({"jsonrpc": "2.0", "method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri(path), "languageId": "stav", "version": 1, "text": text}}}));
    assert!(replies.is_empty());
}

fn published(server: &mut Server, path: &Path) -> Value {
    server
        .diagnostics()
        .into_iter()
        .find(|message| message["params"]["uri"] == uri(path))
        .map(|message| message["params"]["diagnostics"].clone())
        .expect("the document has diagnostics")
}

fn request(server: &mut Server, method: &str, path: &Path, text: &str, needle: &str) -> Value {
    let offset = text.find(needle).expect("the needle occurs");
    let line = text[..offset].matches('\n').count();
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let params = json!({"textDocument": {"uri": uri(path)}, "position": {"line": line, "character": offset - start}});
    let replies =
        server.handle(&json!({"jsonrpc": "2.0", "id": 9, "method": method, "params": params}));
    replies[0]["result"].clone()
}

fn codes(items: &Value) -> Vec<&str> {
    items
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(|item| item["code"].as_str())
        .collect()
}

#[test]
fn a_document_is_checked_against_its_installed_interface_without_evaluating() {
    let dir = Dir::new();
    let interface = dir.file("data/stav/hosts/editor.stav", EDITOR);
    let text = "#! host editor\nimport \"editor/ui\" as ui\ntab_width = ui.width(\"ab\")\n";
    let path = dir.file("repo/editor.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    assert_eq!(
        published(&mut server, &path),
        json!([]),
        "`name` has no value, which only evaluation finds"
    );
    let hover = request(&mut server, "textDocument/hover", &path, text, "width(");
    let shown = hover["contents"]["value"].as_str().expect("a hover");
    assert!(shown.contains("fn width(Str) -> Int"), "{shown}");
    assert!(shown.contains("The width of a text in columns."), "{shown}");
    let found = request(
        &mut server,
        "textDocument/definition",
        &path,
        text,
        "width(",
    );
    assert_eq!(found["uri"], uri(&interface));
    let line = EDITOR[..EDITOR.find("fn width").expect("declared")]
        .matches('\n')
        .count();
    assert_eq!(found["range"]["start"]["line"], line);
}

#[test]
fn a_type_error_against_an_interface_is_published() {
    let dir = Dir::new();
    dir.file("data/stav/hosts/editor.stav", EDITOR);
    dir.file("repo/stav.host", "host = \"editor\"\n");
    let text = "tab_width = \"wide\"\n";
    let path = dir.file("repo/editor.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    assert_eq!(codes(&published(&mut server, &path)), ["E0401"]);
}

#[test]
fn an_interface_that_is_not_installed_is_e0727_at_the_directive() {
    let dir = Dir::new();
    let text = "#! host kagee\ntab_width = 2\n";
    let path = dir.file("repo/editor.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    let items = published(&mut server, &path);
    assert_eq!(codes(&items), ["E0727"]);
    assert_eq!(items[0]["range"]["end"]["character"], 13);
}

#[test]
fn a_misplaced_directive_is_e0729() {
    let dir = Dir::new();
    let text = "tab_width = 2\n#! host editor\n";
    let path = dir.file("repo/editor.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    assert_eq!(codes(&published(&mut server, &path)), ["E0729"]);
}

#[test]
fn an_open_interface_reports_its_own_errors() {
    let dir = Dir::new();
    let text = "#! interface 1 stav 0.1.0\n#! library\n\n#! module app/a\nlet n: Int = \"x\"\n";
    let path = dir.file("repo/app.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    let items = published(&mut server, &path);
    assert_eq!(codes(&items), ["E0727"]);
    assert_eq!(items[0]["range"]["start"]["line"], 4);
}

#[test]
fn a_url_without_a_copy_is_downloaded_only_after_the_user_agrees() {
    let dir = Dir::new();
    let text = format!("#! host {URL}\ntab_width = 2\n");
    let path = dir.file("repo/editor.stav", &text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, &text);
    let items = published(&mut server, &path);
    assert_eq!(items[0]["severity"], 3, "{items}");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["method"], "window/showMessageRequest");
    assert!(
        server.fetches().is_empty(),
        "nothing is downloaded before the answer"
    );
    let id = requests[0]["id"].clone();
    server.handle(&json!({"jsonrpc": "2.0", "id": id, "result": {"title": "Download"}}));
    assert_eq!(server.fetches(), [URL]);
    server.fetched(URL, Err("the network is down".to_owned()));
    let items = published(&mut server, &path);
    assert!(
        items[0]["message"]
            .as_str()
            .is_some_and(|m| m.contains("the network is down")),
        "{items}"
    );
    assert!(
        server.fetches().is_empty(),
        "a failed download waits a minute"
    );
    assert!(server.requests().is_empty(), "the user is asked once");
}

#[test]
fn a_declined_download_leaves_a_note() {
    let dir = Dir::new();
    let text = format!("#! host {URL}\ntab_width = 2\n");
    let path = dir.file("repo/editor.stav", &text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, &text);
    published(&mut server, &path);
    let id = server.requests()[0]["id"].clone();
    server.handle(&json!({"jsonrpc": "2.0", "id": id, "result": {"title": "Not now"}}));
    assert!(server.fetches().is_empty());
    let items = published(&mut server, &path);
    assert!(
        items[0]["message"]
            .as_str()
            .is_some_and(|m| m.contains("declined")),
        "{items}"
    );
}

#[test]
fn a_fresh_copy_is_used_without_the_network_and_a_stale_one_is_revalidated() {
    let dir = Dir::new();
    let copy = dir.cache(EDITOR, 10);
    let text = format!("#! host {URL}\nimport \"editor/ui\" as ui\ntab_width = ui.width(\"ab\")\n");
    let path = dir.file("repo/editor.stav", &text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, &text);
    assert_eq!(published(&mut server, &path), json!([]));
    assert!(server.fetches().is_empty());
    assert!(
        server.requests().is_empty(),
        "a cached URL was allowed before"
    );
    let found = request(
        &mut server,
        "textDocument/definition",
        &path,
        &text,
        "width(",
    );
    assert_eq!(found["uri"], uri(&copy));
    let line = EDITOR[..EDITOR.find("fn width").expect("declared")]
        .matches('\n')
        .count();
    assert_eq!(
        found["range"]["start"]["line"],
        line + 1,
        "the copy starts with its validators"
    );

    dir.cache(EDITOR, 7200);
    server.handle(&json!({"jsonrpc": "2.0", "method": "textDocument/didSave", "params": {"textDocument": {"uri": uri(&path)}}}));
    assert_eq!(published(&mut server, &path), json!([]));
    assert_eq!(server.fetches(), [URL]);
}

#[test]
fn offline_without_a_copy_is_e0727() {
    let dir = Dir::new();
    let text = format!("#! host {URL}\ntab_width = 2\n");
    let path = dir.file("repo/editor.stav", &text);
    let mut server = server(dir.options(true));
    open(&mut server, &path, &text);
    let items = published(&mut server, &path);
    assert_eq!(codes(&items), ["E0727"]);
    assert_eq!(items[0]["range"]["start"]["line"], 0, "{items}");
    assert!(server.requests().is_empty());
}

#[test]
fn every_download_question_has_its_own_id() {
    let dir = Dir::new();
    let mut server = server(dir.options(false));
    let mut ids = Vec::new();
    for index in 0..4 {
        let text = format!("#! host https://example.com/{index}.stav\ntab_width = 2\n");
        let path = dir.file(&format!("repo/{index}.stav"), &text);
        open(&mut server, &path, &text);
        server.diagnostics();
        let requests = server.requests();
        let id = requests.last().expect("a question")["id"].clone();
        if index < 2 {
            server.handle(&json!({"jsonrpc": "2.0", "id": id, "result": {"title": "Not now"}}));
        }
        ids.push(id);
    }
    let mut unique = ids.clone();
    unique.sort_by_key(Value::to_string);
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "{ids:?}");
}

#[test]
fn a_part_is_checked_through_the_hosted_entry_that_includes_it() {
    let dir = Dir::new();
    dir.file("data/stav/hosts/editor.stav", EDITOR);
    dir.file(
        "repo/editor.stav",
        "#! host editor\ninclude \"./part.stav\"\nname = \"main\"\n",
    );
    let text = "import \"editor/ui\" as ui\ntab_width = ui.width(2)\n";
    let path = dir.file("repo/part.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    assert_eq!(codes(&published(&mut server, &path)), ["E0401"]);
}

#[test]
fn definition_into_a_url_copy_skips_its_header_line() {
    let dir = Dir::new();
    let copy = dir.cache(EDITOR, 0);
    let text = format!("#! host {URL}\nimport \"editor/ui\" as ui\ntab_width = ui.width(\"ab\")\n");
    let path = dir.file("repo/editor.stav", &text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, &text);
    assert_eq!(published(&mut server, &path), json!([]));
    let found = request(
        &mut server,
        "textDocument/definition",
        &path,
        &text,
        "width(",
    );
    assert_eq!(found["uri"], uri(&copy));
    let line = EDITOR[..EDITOR.find("fn width").expect("declared")]
        .matches('\n')
        .count();
    assert_eq!(found["range"]["start"]["line"], line + 1);
}

#[test]
fn a_document_that_names_an_interface_may_import_across_its_repository() {
    let dir = Dir::new();
    dir.file("data/stav/hosts/editor.stav", EDITOR);
    fs::create_dir_all(dir.0.join("repo/common")).expect("the directory is created");
    fs::create_dir_all(dir.0.join("repo/conf")).expect("the directory is created");
    dir.file("repo/common/width.stav", "let tab: Int = 2\n");
    let text = "#! host editor\nimport \"../common/width.stav\" as width\ntab_width = width.tab\n";
    let path = dir.file("repo/conf/editor.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    assert_eq!(published(&mut server, &path), json!([]));
}

#[cfg(unix)]
#[test]
fn a_document_opened_through_a_linked_directory_is_checked() {
    let dir = Dir::new();
    dir.file("data/stav/hosts/editor.stav", EDITOR);
    fs::create_dir_all(dir.0.join("repo/conf")).expect("the directory is created");
    std::os::unix::fs::symlink(dir.0.join("repo"), dir.0.join("linked")).expect("the link is made");
    let text = "#! host editor\ntab_width = \"wide\"\n";
    dir.file("repo/conf/editor.stav", text);
    let path = dir.0.join("linked/conf/editor.stav");
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    assert_eq!(codes(&published(&mut server, &path)), ["E0401"]);
}

const PEOPLE_HOST: &str = "#! interface 1 stav 0.1.0
#! root Config
#! symbol Person person words strings complete
#! values-from Person labels ../people.stav person
#! symbol Pkg pkg words strings complete
#! values-from Pkg paths ../packages/*/package.stav

struct Config {
  owners: Set<Person> = []
  needs: Set<Pkg> = []
}
";

fn notify(server: &mut Server, method: &str) {
    let replies =
        server.handle(&json!({"jsonrpc": "2.0", "method": method, "params": {"changes": []}}));
    assert!(replies.is_empty());
}

#[test]
fn values_from_files_follow_edits_and_new_directories() {
    let dir = Dir::new();
    for sub in ["repo/interface", "repo/packages/gh"] {
        fs::create_dir_all(dir.0.join(sub)).expect("the directory is created");
    }
    dir.file("repo/interface/host.stav", PEOPLE_HOST);
    dir.file("repo/packages/gh/package.stav", "");
    let people = dir.file("repo/people.stav", "person ada { }\n");
    let text = "#! host ./interface/host.stav\nowners = [ada]\nneeds = [gh, zed]\n";
    let path = dir.file("repo/conf.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    assert_eq!(codes(&published(&mut server, &path)), ["E0450"]);
    let offered = request(&mut server, "textDocument/completion", &path, text, "ada]");
    let labels: Vec<&str> = offered["items"]
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert!(labels.contains(&"ada"), "{labels:?}");

    fs::create_dir_all(dir.0.join("repo/packages/zed")).expect("the directory is created");
    dir.file("repo/packages/zed/package.stav", "");
    notify(&mut server, "workspace/didChangeWatchedFiles");
    assert_eq!(published(&mut server, &path), json!([]));

    open(&mut server, &people, "person grace { }\n");
    let offered = request(&mut server, "textDocument/completion", &path, text, "ada]");
    let labels: Vec<&str> = offered["items"]
        .as_array()
        .expect("a list")
        .iter()
        .filter_map(|item| item["label"].as_str())
        .collect();
    assert!(
        labels.contains(&"grace") && !labels.contains(&"ada"),
        "{labels:?}"
    );
    notify(&mut server, "textDocument/didSave");
    assert_eq!(codes(&published(&mut server, &path)), ["E0450"]);
}
