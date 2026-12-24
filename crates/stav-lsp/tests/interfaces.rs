//! Documents that name a host interface, checked by the language server.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use stav::MemoryLoader;
use stav_lsp::interface::{Store, read_host};
use stav_lsp::{Options, Server};

const EDITOR: &str = "#! interface 1 stav 0.1.0\n#! root Config\n\n\
## The settings of the editor.\nstruct Config {\n  tab_width: Int = 4\n  name: Str\n}\n\n\
#! module editor/ui\n\n## The width of a text in columns.\nfn width(Str) -> Int\n";

/// An interface with a required and a refined field, written by a Stav that
/// writes the implicit parts of a host.
const SERVICE: &str = "#! interface 1 stav 0.6.0\n#! root Config\n\n\
struct Config {\n  name: Str\n  port: Int where 1..=65535 = 80\n  n: Int = 0\n}\n";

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

fn assert_reserved_origin(origin: &Path, root: &Path, reason: &str) {
    let errors = read_host(origin, EDITOR, MemoryLoader::new(), root)
        .expect_err("the package document cannot supply host declarations");
    assert_eq!(errors.len(), 1, "{errors}");
    let item = errors.iter().next().expect("one diagnostic");
    assert_eq!(item.diagnostic.code, "E0727");
    assert!(item.diagnostic.message.contains(reason), "{errors}");
    assert_eq!(item.diagnostic.span, stav::Span { start: 0, end: 0 });
    let file = item.file.expect("the diagnostic identifies the origin");
    assert_eq!(errors.file_name(file), origin.to_str());
    assert_eq!(errors.source(file), Some(EDITOR));
}

#[test]
fn standard_manifest_import_identifies_the_selected_module() {
    let dir = Dir::new();
    let std_dir = dir.0.join("std");
    fs::create_dir(&std_dir).unwrap();
    dir.file("std/stav.pkg.stav", "let n = 1\n");
    let mut server = server(Options {
        std_dir: Some(std_dir),
        ..dir.options(true)
    });
    let path = dir.0.join("repo/app.stav");
    let text = "import \"std/stav.pkg\" as data\nstruct Root {}\n";
    open(&mut server, &path, text);
    let diagnostics = published(&mut server, &path);
    assert_eq!(codes(&diagnostics), ["E0701"], "{diagnostics}");
    let message = diagnostics[0]["message"].as_str().unwrap();
    for detail in [
        "`std/stav.pkg`",
        "stav.pkg.stav`",
        "help: choose a program module",
    ] {
        assert!(message.contains(detail), "{message}");
    }
    assert_eq!(
        diagnostics[0]["range"],
        json!({"start": {"line": 0, "character": 7}, "end": {"line": 0, "character": 21}})
    );
}

#[test]
fn supplied_host_text_respects_the_origin_inside_and_outside_the_root() {
    let dir = Dir::new();
    let root = dir.0.join("repo");
    for parent in [&root, &dir.0] {
        for (name, reason) in [
            ("stav.pkg.stav", "cannot serve as a host interface"),
            ("stav.pkg", "was renamed to `stav.pkg.stav`"),
            (
                "stav.lock.stav",
                "a package lock cannot serve as a host interface",
            ),
            ("stav.lock", "stav fetch"),
        ] {
            let origin = parent.join(name);
            assert_reserved_origin(&origin, &root, reason);
            fs::write(&origin, "").unwrap();
            assert_reserved_origin(&origin, &root, reason);
        }
        for name in ["pkg.stav", "lock.stav"] {
            let ordinary = parent.join(name);
            read_host(&ordinary, EDITOR, MemoryLoader::new(), &root).unwrap();
            fs::write(&ordinary, "").unwrap();
            read_host(&ordinary, EDITOR, MemoryLoader::new(), &root).unwrap();
        }
    }
}

#[test]
fn ordinary_interface_spellings_keep_relative_labels_and_the_diagnostic_filename() {
    let dir = Dir::new();
    let root = dir.0.join("repo");
    let sub = root.join("interfaces");
    fs::create_dir(&sub).unwrap();
    let stored = sub.join("STAV.LOCK.stav");
    let alias = sub.join("stav.lock.stav");
    fs::write(&stored, EDITOR).unwrap();
    fs::write(sub.join("STAV.PKG.stav"), "person ada {}\n").unwrap();
    let labels = if sub.join("stav.pkg.stav").is_file() {
        "stav.pkg.stav"
    } else {
        "STAV.PKG.stav"
    };
    let text = format!(
        "#! interface 1 stav 0.1.0\n#! root Config\n#! symbol Person person words\n\
         #! values-from Person labels ./{labels} person\nstruct Config {{ owner: Person }}\n"
    );
    for origin in [&stored, &alias] {
        if !origin.is_file() {
            assert_reserved_origin(origin, &root, "a package lock");
            continue;
        }
        let (host, _) = read_host(origin, &text, stav_caps::DiskLoader::default(), &root).unwrap();
        assert_eq!(host.symbols[0].values, ["ada"]);

        let outside = dir.0.join("cache");
        read_host(origin, EDITOR, MemoryLoader::new(), &outside).unwrap();
        let errors = read_host(origin, &text, MemoryLoader::new(), &outside).unwrap_err();
        let item = errors.iter().next().unwrap();
        assert_eq!(item.diagnostic.code, "E0727");
        assert!(
            item.diagnostic
                .message
                .contains("not read from a known place"),
            "{errors}"
        );
        assert_eq!(errors.file_name(item.file.unwrap()), origin.to_str());
    }
}

#[cfg(unix)]
#[test]
fn supplied_host_text_follows_links_through_reserved_names() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let root = dir.0.join("repo");
    let backing = root.join("demo.config.stav");
    for (name, reason) in [
        ("stav.pkg.stav", "cannot serve as a host interface"),
        ("stav.pkg", "was renamed to `stav.pkg.stav`"),
        (
            "stav.lock.stav",
            "a package lock cannot serve as a host interface",
        ),
        ("stav.lock", "stav fetch"),
    ] {
        let origin = root.join(format!("{name}.link"));
        symlink(&backing, root.join(name)).unwrap();
        symlink(name, &origin).unwrap();
        assert_reserved_origin(&origin, &root, reason);
    }
    read_host(&backing, EDITOR, MemoryLoader::new(), &root).unwrap();
    let alias = root.join("ordinary.stav");
    symlink(&backing, &alias).unwrap();
    read_host(&alias, EDITOR, MemoryLoader::new(), &root).unwrap();
}

#[test]
fn a_document_is_checked_against_its_installed_interface() {
    let dir = Dir::new();
    let interface = dir.file("data/stav/hosts/editor.stav", EDITOR);
    let text = "#! host editor\nimport \"editor/ui\" as ui\ntab_width = ui.width(\"ab\")\n";
    let path = dir.file("repo/editor.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    assert_eq!(
        published(&mut server, &path),
        json!([]),
        "an older Stav wrote the interface, so a part may set `name`"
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
fn an_evaluation_error_against_an_interface_is_published() {
    let dir = Dir::new();
    dir.file("repo/app.stav", SERVICE);
    let head = "#! host ./app.stav\nname = \"n\"\n";
    let text = format!("{head}port = 70000\n");
    let path = dir.file("repo/main.stav", &text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, &text);
    let items = published(&mut server, &path);
    assert_eq!(codes(&items), ["E0803"], "{items}");
    assert_eq!(
        items[0]["range"]["start"],
        json!({"line": 2, "character": 7})
    );
    assert_eq!(items[0]["severity"], 1);

    let params = json!({
        "textDocument": {"uri": uri(&path), "version": 2},
        "contentChanges": [{"text": format!("{head}port = 80\n")}],
    });
    server.handle(&json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": params}));
    assert_eq!(published(&mut server, &path), json!([]));
}

#[test]
fn a_required_field_without_a_value_is_published_in_the_document() {
    let dir = Dir::new();
    dir.file("repo/app.stav", SERVICE);
    let text = "#! host ./app.stav\nport = 81\n";
    let path = dir.file("repo/main.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    let items = published(&mut server, &path);
    assert_eq!(codes(&items), ["E0801"], "{items}");
}

#[test]
fn a_rival_of_an_implicit_part_leads_to_the_part_in_the_interface() {
    let dir = Dir::new();
    let host = format!("{SERVICE}\n#! part defaults\nname = \"service\"\n");
    let interface = dir.file("repo/app.stav", &host);
    let text = "#! host ./app.stav\nname = \"mine\"\n";
    let path = dir.file("repo/main.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    let items = published(&mut server, &path);
    assert_eq!(codes(&items), ["E0501"], "{items}");
    assert_eq!(
        items[0]["range"]["start"],
        json!({"line": 1, "character": 7})
    );
    let line = host[..host.find("name = ").expect("the part sets it")]
        .matches('\n')
        .count();
    assert!(
        items[0]["relatedInformation"]
            .as_array()
            .is_some_and(|related| related.iter().any(|at| {
                at["location"]["uri"] == uri(&interface)
                    && at["location"]["range"]["start"]["line"] == line
            })),
        "{items}"
    );
}

#[test]
fn a_validation_too_long_for_the_editor_is_a_hint_not_an_error() {
    let dir = Dir::new();
    dir.file("repo/app.stav", SERVICE);
    let text = "#! host ./app.stav\nname = \"n\"\n\
                n = fold(range(0, 3000), 0, fn(a: Int, i: Int) = \
                a + fold(range(0, 1000), 0, fn(b: Int, j: Int) = b + j))\n";
    let path = dir.file("repo/main.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    let items = published(&mut server, &path);
    assert_eq!(items.as_array().map(Vec::len), Some(1), "{items}");
    assert_eq!(items[0]["severity"], 3);
    let message = items[0]["message"].as_str().expect("a message");
    let (first, second) = message.split_once(". ").expect("two sentences");
    assert!(first.contains("stops evaluating after"), "{message}");
    assert_eq!(second, "`stav check` allows more steps.");
}

#[test]
fn a_validation_that_nests_too_deeply_is_a_hint() {
    let dir = Dir::new();
    let host = SERVICE.replace("#! root Config\n", "#! root Config\n#! profile script\n");
    dir.file("repo/app.stav", &host);
    let text = "#! host ./app.stav\nfn deep(n: Int) -> Int = deep(n + 1)\n\
                name = \"n\"\nn = deep(0)\n";
    let path = dir.file("repo/main.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    let items = published(&mut server, &path);
    assert_eq!(items.as_array().map(Vec::len), Some(1), "{items}");
    assert_eq!(items[0]["severity"], 3);
    let message = items[0]["message"].as_str().expect("a message");
    assert!(message.contains("stops evaluating at a limit"), "{message}");
}

/// Writes `files` and opens the one named `opened`, and returns what is
/// published for it.
fn published_for(dir: &Dir, files: &[(&str, &str)], opened: &str) -> Value {
    for (name, text) in files {
        dir.file(name, text);
    }
    let path = dir.0.join(opened);
    let text = fs::read_to_string(&path).expect("the document exists");
    let mut server = server(dir.options(true));
    open(&mut server, &path, &text);
    published(&mut server, &path)
}

#[test]
fn an_implicit_part_named_like_a_file_does_not_stand_for_it() {
    let dir = Dir::new();
    let main = dir.0.join("repo/main.stav");
    let settings = dir.0.join("repo/settings.stav");
    let host = format!(
        "{SERVICE}\n#! part {}\nname = \"n\"\n\n#! part {}\nn = default(1)\n",
        main.display(),
        settings.display()
    );
    let files = [
        ("repo/app.stav", host.as_str()),
        (
            "repo/main.stav",
            "#! host ./app.stav\ninclude \"./settings.stav\"\nport = 70000\n",
        ),
        ("repo/settings.stav", "name = 1\n"),
    ];
    let items = published_for(&dir, &files, "repo/main.stav");
    let related = &items[0]["relatedInformation"][0]["location"]["uri"];
    assert_eq!(*related, uri(&settings), "{items}");

    dir.file("repo/settings.stav", "n = 2\n");
    let text = files[1].1;
    let mut server = server(dir.options(true));
    open(&mut server, &main, text);
    let items = published(&mut server, &main);
    assert_eq!(codes(&items), ["E0803"], "{items}");
    assert_eq!(
        items[0]["range"]["start"],
        json!({"line": 2, "character": 7})
    );
}

#[test]
fn an_error_in_an_indented_section_is_published() {
    let dir = Dir::new();
    let host = format!("{SERVICE}\n  #! part defaults\nname = \"n\"\nif 1 / 0 > 0 {{ n = 1 }}\n");
    let files = [
        ("repo/app.stav", host.as_str()),
        ("repo/main.stav", "#! host ./app.stav\nport = 81\n"),
    ];
    let items = published_for(&dir, &files, "repo/main.stav");
    assert_eq!(codes(&items), ["E0603"], "{items}");
    let related = &items[0]["relatedInformation"][0]["location"];
    assert_eq!(related["uri"], uri(&dir.0.join("repo/app.stav")), "{items}");
}

#[test]
fn an_open_host_file_shows_only_its_own_mistakes() {
    let dir = Dir::new();
    dir.file("repo/app.stav", SERVICE);
    let host = "repo/stav.host.stav";
    let good = [(host, "host = \"./app.stav\"\n")];
    assert_eq!(published_for(&dir, &good, host), json!([]));
    let bad = [(host, "host = \"./app.stav\"\nport = 81\n")];
    let items = published_for(&dir, &bad, host);
    assert_eq!(codes(&items), ["E0729"], "{items}");
    assert_eq!(items[0]["range"]["start"]["line"], 1, "{items}");
}

#[test]
fn a_file_that_another_file_includes_is_not_an_entry() {
    let dir = Dir::new();
    dir.file("repo/app.stav", SERVICE);
    dir.file("repo/stav.host.stav", "host = \"./app.stav\"\n");
    let files = [
        (
            "repo/main.stav",
            "import \"./values.stav\" as v\ninclude \"./a.stav\"\nname = \"n\"\nn = v.n\n",
        ),
        ("repo/a.stav", "include \"./b.stav\"\n"),
        ("repo/b.stav", "port = 81\n"),
        ("repo/values.stav", "let n = 1\n"),
    ];
    for opened in ["repo/a.stav", "repo/b.stav", "repo/values.stav"] {
        assert_eq!(published_for(&dir, &files, opened), json!([]), "{opened}");
    }
    dir.file("repo/b.stav", "port = 70000\n");
    let mut server = server(dir.options(true));
    let part = dir.0.join("repo/b.stav");
    open(&mut server, &part, "port = 70000\n");
    let items = published(&mut server, &part);
    assert_eq!(codes(&items), ["E0803"], "{items}");
    assert_eq!(
        items[0]["range"]["start"],
        json!({"line": 0, "character": 7})
    );
    let alone = published_for(
        &dir,
        &[("repo/alone.stav", "port = 81\n")],
        "repo/alone.stav",
    );
    assert_eq!(codes(&alone), ["E0801"], "{alone}");
}

fn change(server: &mut Server, path: &Path, text: &str) {
    let replies = server.handle(&json!({"jsonrpc": "2.0", "method": "textDocument/didChange", "params": {"textDocument": {"uri": uri(path), "version": 2}, "contentChanges": [{"text": text}]}}));
    assert!(replies.is_empty());
}

#[test]
fn an_edit_refreshes_the_files_that_were_validated_through_the_changed_file() {
    let dir = Dir::new();
    dir.file("repo/app.stav", SERVICE);
    dir.file("repo/stav.host.stav", "host = \"./app.stav\"\n");
    let outer = "include \"./part.stav\"\nname = \"n\"\n";
    let main = dir.file("repo/main.stav", outer);
    let part = dir.file("repo/part.stav", "port = 81\n");
    fs::create_dir(dir.0.join("repo/sub")).expect("the directory is created");
    let other = dir.file("repo/sub/other.stav", "name = \"o\"\n");
    let mut server = server(dir.options(true));
    open(&mut server, &main, outer);
    open(&mut server, &other, "name = \"o\"\n");
    open(&mut server, &part, "port = 81\n");
    assert_eq!(published(&mut server, &part), json!([]));

    change(&mut server, &other, "name = \"p\"\n");
    request(
        &mut server,
        "textDocument/hover",
        &part,
        "port = 81\n",
        "port",
    );
    assert_eq!(server.diagnostics().len(), 1);

    change(&mut server, &main, "name = \"n\"\n");
    let items = published(&mut server, &part);
    assert_eq!(codes(&items), ["E0801"], "{items}");
    change(&mut server, &main, outer);
    assert_eq!(published(&mut server, &part), json!([]));
}

#[test]
fn an_edit_refreshes_the_files_whose_interface_takes_values_from_it() {
    let dir = Dir::new();
    for sub in ["repo/interface", "repo/packages"] {
        fs::create_dir_all(dir.0.join(sub)).expect("the directory is created");
    }
    dir.file("repo/interface/host.stav", PEOPLE_HOST);
    let people = dir.file("repo/people.stav", "person ada { }\n");
    let text = "#! host ./interface/host.stav\nowners = [ada]\n";
    let path = dir.file("repo/conf.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    open(&mut server, &people, "person ada { }\n");
    assert_eq!(published(&mut server, &path), json!([]));
    change(&mut server, &people, "person grace { }\n");
    assert_eq!(codes(&published(&mut server, &path)), ["E0450"]);
}

fn close(server: &mut Server, path: &Path) {
    let replies = server.handle(&json!({"jsonrpc": "2.0", "method": "textDocument/didClose", "params": {"textDocument": {"uri": uri(path)}}}));
    assert!(replies.is_empty());
}

/// Publishes the waiting diagnostics and returns the URIs in the order in
/// which they were published, each with the codes of its diagnostics.
fn published_codes(server: &mut Server) -> Vec<(String, Vec<String>)> {
    server
        .diagnostics()
        .iter()
        .map(|message| {
            let params = &message["params"];
            let codes = codes(&params["diagnostics"]);
            (
                params["uri"].as_str().expect("a URI").to_owned(),
                codes.into_iter().map(str::to_owned).collect(),
            )
        })
        .collect()
}

fn found(path: &Path, codes: &[&str]) -> (String, Vec<String>) {
    let codes = codes.iter().map(|&code| code.to_owned()).collect();
    (uri(path), codes)
}

#[test]
fn a_relative_interface_that_is_open_is_read_from_the_editor() {
    let dir = Dir::new();
    let interface = dir.file("repo/app.stav", SERVICE);
    let directive = "#! host ./app.stav\nname = \"n\"\nport = 81\n";
    let by_host_file = "name = \"n\"\nport = 81\n";
    let first = dir.file("repo/a.stav", directive);
    let second = dir.file("repo/sub.stav", by_host_file);
    let other = dir.file("repo/other.stav", "#! host other\n");
    dir.file("repo/stav.host.stav", "host = \"./app.stav\"\n");
    let mut server = server(dir.options(true));
    open(&mut server, &first, directive);
    open(&mut server, &second, by_host_file);
    open(&mut server, &other, "#! host other\n");
    open(&mut server, &interface, SERVICE);
    server.diagnostics();

    change(&mut server, &interface, &SERVICE.replace("65535", "80"));
    assert_eq!(
        published_codes(&mut server),
        [
            found(&first, &["E0803"]),
            found(&interface, &[]),
            found(&second, &["E0803"]),
        ]
    );
    let shifted = SERVICE.replace("struct Config", "## The service.\nstruct Config");
    change(&mut server, &interface, &shifted);
    let place = request(
        &mut server,
        "textDocument/definition",
        &first,
        directive,
        "port",
    );
    assert_eq!(place["uri"], uri(&interface));
    assert_eq!(place["range"]["start"]["line"], 6);
    change(
        &mut server,
        &interface,
        "#! interface 1 stav 0.6.0\n#! root Missing\n",
    );
    assert_eq!(codes(&published(&mut server, &first)), ["E0727"]);
    close(&mut server, &interface);
    assert_eq!(
        published_codes(&mut server),
        [
            found(&first, &[]),
            found(&interface, &[]),
            found(&second, &[]),
        ],
        "the saved interface counts once it is closed"
    );
}

#[test]
fn a_relative_interface_that_is_not_saved_yet_is_read_from_the_editor() {
    let dir = Dir::new();
    let text = "#! host ./app.stav\nname = \"n\"\nport = 0\n";
    let path = dir.file("repo/a.stav", text);
    let interface = dir.0.join("repo/app.stav");
    let mut server = server(dir.options(true));
    open(&mut server, &path, text);
    assert_eq!(published_codes(&mut server), [found(&path, &["E0727"])]);
    open(&mut server, &interface, SERVICE);
    assert_eq!(codes(&published(&mut server, &path)), ["E0803"]);
    close(&mut server, &interface);
    assert_eq!(codes(&published(&mut server, &path)), ["E0727"]);

    dir.file("repo/app.stav", SERVICE);
    open(&mut server, &interface, SERVICE);
    assert_eq!(codes(&published(&mut server, &path)), ["E0803"]);
    let large = format!("{SERVICE}{}", "#".repeat(4 << 20));
    change(&mut server, &interface, &large);
    let items = published(&mut server, &path);
    assert_eq!(codes(&items), ["E0727"]);
    let message = items[0]["message"].as_str().expect("a message");
    assert!(message.contains("is larger than 4 MiB"), "{message}");
}

#[cfg(unix)]
#[test]
fn a_linked_interface_is_read_from_the_buffer_of_its_target() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let text = "#! host ./linked.stav\nname = \"n\"\nport = 81\n";
    let path = dir.file("repo/a.stav", text);
    let interface = dir.file("repo/app.stav", SERVICE);
    let link = dir.0.join("repo/linked.stav");
    symlink("app.stav", &link).expect("the link is created");
    let narrow = SERVICE.replace("65535", "80");
    let mut server = server(dir.options(true));
    open(&mut server, &path, text);
    assert_eq!(published(&mut server, &path), json!([]));
    for opened in [&interface, &link] {
        open(&mut server, opened, &narrow);
        assert_eq!(codes(&published(&mut server, &path)), ["E0803"]);
        close(&mut server, opened);
        assert_eq!(published(&mut server, &path), json!([]));
    }
}

#[test]
fn every_spelling_of_an_unsaved_interface_names_the_same_one() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("repo/sub")).expect("the directory is created");
    let entry = "#! host ./app.stav\ninclude \"./sub/part.stav\"\nname = \"n\"\n";
    let text = "#! host ../app.stav\nport = 81\n";
    dir.file("repo/main.stav", entry);
    let part = dir.file("repo/sub/part.stav", text);
    let interface = dir.0.join("repo/app.stav");
    let mut server = server(dir.options(true));
    open(&mut server, &interface, SERVICE);
    open(&mut server, &part, text);
    assert_eq!(published(&mut server, &part), json!([]));
    let place = request(&mut server, "textDocument/definition", &part, text, "port");
    assert_eq!(place["uri"], uri(&interface));
    assert_eq!(place["range"]["start"]["line"], 5);
}

#[cfg(unix)]
#[test]
fn an_unsaved_interface_reads_from_the_directory_that_a_link_to_it_selects() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    for sub in [
        "repo/schemas/host",
        "repo/schemas/packages",
        "repo/links",
        "repo/packages",
    ] {
        fs::create_dir_all(dir.0.join(sub)).expect("the directory is created");
    }
    dir.file("repo/schemas/people.stav", "person ada { }\n");
    dir.file("repo/people.stav", "person grace { }\n");
    symlink(
        "../schemas/host/new.stav",
        dir.0.join("repo/links/host.stav"),
    )
    .expect("the link is created");
    let interface = dir.0.join("repo/schemas/host/new.stav");
    let text = "#! host ./links/host.stav\nowners = [ada]\n";
    let path = dir.file("repo/conf.stav", text);
    let mut server = server(dir.options(true));
    open(&mut server, &interface, PEOPLE_HOST);
    open(&mut server, &path, text);
    assert_eq!(published(&mut server, &path), json!([]));
}

#[cfg(unix)]
#[test]
fn an_interface_open_under_its_own_name_wins_over_one_open_under_a_link() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let text = "#! host ./app.stav\nname = \"n\"\nport = 85\n";
    let path = dir.file("repo/conf.stav", text);
    let interface = dir.file("repo/app.stav", SERVICE);
    let links = ["a.stav", "z.stav"].map(|name| {
        let link = dir.0.join("repo").join(name);
        symlink("app.stav", &link).expect("the link is created");
        link
    });
    let mut server = server(dir.options(true));
    open(&mut server, &interface, &SERVICE.replace("65535", "80"));
    open(&mut server, &links[0], &SERVICE.replace("65535", "90"));
    open(&mut server, &links[1], &SERVICE.replace("65535", "70"));
    open(&mut server, &path, text);
    assert_eq!(codes(&published(&mut server, &path)), ["E0803"]);
    close(&mut server, &interface);
    assert_eq!(
        published(&mut server, &path),
        json!([]),
        "the first link counts when the file itself is closed"
    );
}

#[cfg(unix)]
#[test]
fn a_place_in_an_interface_is_in_the_document_that_gave_its_text() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let text = "#! host ./app.stav\nname = \"n\"\n";
    let path = dir.file("repo/conf.stav", text);
    dir.file("repo/app.stav", SERVICE);
    let link = dir.0.join("repo/linked.stav");
    symlink("app.stav", &link).expect("the link is created");
    let shifted = SERVICE.replace("struct Config", "## The service.\nstruct Config");
    let mut server = server(dir.options(true));
    open(&mut server, &link, &shifted);
    open(&mut server, &path, text);
    let place = request(&mut server, "textDocument/definition", &path, text, "name");
    assert_eq!(place["uri"], uri(&link));
    assert_eq!(place["range"]["start"]["line"], 5);
}

#[test]
fn references_of_an_interface_field_cover_the_files_that_name_the_interface() {
    let dir = Dir::new();
    let text = "#! host ./app.stav\nname = \"n\"\nport = 81\n";
    let interface = dir.file("repo/app.stav", SERVICE);
    let first = dir.file("repo/a.stav", text);
    let second = dir.file("repo/b.stav", text);
    let mut server = server(dir.options(true));
    open(&mut server, &first, text);
    open(&mut server, &second, text);
    let mut params = json!({
        "textDocument": {"uri": uri(&first)},
        "position": {"line": 2, "character": 1},
    });
    params["context"] = json!({"includeDeclaration": true});
    let message = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "textDocument/references",
        "params": params,
    });
    let found = server.handle(&message)[0]["result"].clone();
    let places: Vec<_> = found
        .as_array()
        .expect("a list")
        .iter()
        .map(|place| (&place["uri"], &place["range"]["start"]["line"]))
        .collect();
    assert_eq!(
        places,
        [
            (&json!(uri(&first)), &json!(2)),
            (&json!(uri(&interface)), &json!(5)),
            (&json!(uri(&second)), &json!(2)),
        ]
    );
}

#[test]
fn only_the_names_of_a_hosted_file_itself_are_renamed() {
    let dir = Dir::new();
    let interface = dir.file("data/stav/hosts/editor.stav", EDITOR);
    let text = "#! host editor\nimport \"editor/ui\" as ui\nlet wide = 2\nstruct Extra { n: Int }\n\
                name = \"a\"\ntab_width = ui.width(\"a\") + wide\n";
    let path = dir.file("repo/main.stav", text);
    let mut server = server(dir.options(true));
    let mut rename = |path: &Path, text: &str, needle: &str, name: &str| {
        open(&mut server, path, text);
        let offset = text.find(needle).expect("the needle occurs");
        let line = text[..offset].matches('\n').count();
        let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
        let params = json!({"textDocument": {"uri": uri(path)}, "position": {"line": line, "character": offset - start}, "newName": name});
        let request =
            json!({"jsonrpc": "2.0", "id": 9, "method": "textDocument/rename", "params": params});
        server.handle(&request).remove(0)
    };
    let edits = rename(&path, text, "wide", "narrow")["result"]["changes"][uri(&path)].clone();
    assert_eq!(edits.as_array().map(Vec::len), Some(2), "{edits}");
    let reason = |reply: Value| reply["error"]["message"].as_str().map(str::to_owned);
    assert_eq!(
        reason(rename(&path, text, "width(", "x")).as_deref(),
        Some("the host declares the name")
    );
    assert_eq!(
        reason(rename(&path, text, "tab_width", "x")).as_deref(),
        Some("the host declares the name")
    );
    assert_eq!(
        reason(rename(&path, text, "Extra", "Config")).as_deref(),
        Some("the application looks up the type `Config` by its name")
    );
    assert_eq!(
        reason(rename(&interface, EDITOR, "width(", "x")).as_deref(),
        Some("a host interface declares the name")
    );
}

#[test]
fn names_in_an_open_interface_belong_to_the_module_that_declares_them() {
    let dir = Dir::new();
    let host = "#! interface 1 stav 0.6.0\n#! root Config\n\
                struct Config { name: Str, port: Int = 80 }\n\
                #! module app/a\nlet one: Int = 1\n\
                #! module app/b\nlet one: Int = 2\nlet two: Int = one\nopaque Handle\n\
                fn open(Str) -> Handle\nfn Handle.line(Int) -> Str\n";
    let text = "#! host ./app.stav\nimport \"app/a\" as a\nimport \"app/b\" as b\n\
                fn get(h: b.Handle) -> Str = h.line(1)\nname = \"n\"\nport = b.two + a.one\n";
    let interface = dir.file("repo/app.stav", host);
    let path = dir.file("repo/conf.stav", text);
    let mut server = server(dir.options(true));
    open(&mut server, &interface, host);
    open(&mut server, &path, text);
    let mut references = |path: &Path, text: &str, needle: &str| -> Vec<String> {
        let found = request(&mut server, "textDocument/references", path, text, needle);
        let places = found.as_array().map_or(&[][..], Vec::as_slice).iter();
        let shown = places.map(|place| {
            let name = place["uri"].as_str().and_then(|uri| uri.rsplit('/').next());
            let start = &place["range"]["start"];
            let name = name.expect("a URI");
            format!("{name}:{}:{}", start["line"], start["character"])
        });
        shown.collect()
    };
    let second = ["app.stav:6:4", "app.stav:7:15"];
    let first = ["app.stav:4:4", "conf.stav:5:17"];
    let handle = [
        "app.stav:8:7",
        "app.stav:9:16",
        "app.stav:10:3",
        "conf.stav:3:12",
    ];
    let method = ["app.stav:10:10", "conf.stav:3:31"];
    for needle in ["one: Int = 2", "one\nopaque"] {
        assert_eq!(references(&interface, host, needle), second, "{needle}");
    }
    assert_eq!(references(&interface, host, "one: Int = 1"), first);
    assert_eq!(references(&path, text, "one"), first);
    assert_eq!(references(&interface, host, "Handle\nfn open"), handle);
    assert_eq!(references(&path, text, "Handle"), handle);
    assert_eq!(references(&interface, host, "line("), method);
    assert_eq!(references(&path, text, "line("), method);
    assert_eq!(references(&interface, host, "open("), ["app.stav:9:3"]);
    let used = "one\nopaque";
    let place = request(
        &mut server,
        "textDocument/definition",
        &interface,
        host,
        used,
    );
    assert_eq!(place["range"]["start"]["line"], 6);
}

#[test]
fn an_error_in_an_included_file_stands_at_the_include() {
    let dir = Dir::new();
    let host = format!("{SERVICE}\n#! module app/ui\n\nlet one = 1\n");
    let files = [
        ("repo/app.stav", host.as_str()),
        (
            "repo/main.stav",
            "#! host ./app.stav\nimport \"app/ui\" as ui\nname = \"n\"\ninclude \"./settings.stav\"\n",
        ),
        ("repo/settings.stav", "include \"./deep.stav\"\n"),
        ("repo/deep.stav", "port = 70000\n"),
    ];
    let items = published_for(&dir, &files, "repo/main.stav");
    assert_eq!(items.as_array().map(Vec::len), Some(1), "{items}");
    assert_eq!(
        items[0]["range"],
        json!({"start": {"line": 3, "character": 0}, "end": {"line": 3, "character": 25}})
    );
    assert_eq!(items[0]["message"], "`deep.stav` has an evaluation error");
    let related = &items[0]["relatedInformation"][0];
    assert_eq!(
        related["location"]["uri"],
        uri(&dir.0.join("repo/deep.stav"))
    );
}

#[test]
fn a_file_is_not_validated_after_a_package_error() {
    let dir = Dir::new();
    let files = [
        ("repo/app.stav", SERVICE),
        ("repo/stav.pkg.stav", "name = 1\n"),
        (
            "repo/main.stav",
            "#! host ./app.stav\nname = \"n\"\nport = 70000\n",
        ),
    ];
    let items = published_for(&dir, &files, "repo/main.stav");
    assert!(!items.as_array().expect("a list").is_empty());
    assert!(!codes(&items).contains(&"E0803"), "{items}");
}

#[test]
fn a_type_error_against_an_interface_is_published() {
    let dir = Dir::new();
    dir.file("data/stav/hosts/editor.stav", EDITOR);
    dir.file("repo/stav.host.stav", "host = \"editor\"\n");
    let text = "tab_width = \"wide\"\n";
    let path = dir.file("repo/editor.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    assert_eq!(codes(&published(&mut server, &path)), ["E0401"]);
}

#[cfg(unix)]
#[test]
fn installed_host_search_skips_absent_targets_and_refuses_stored_package_documents() {
    use std::os::unix::fs::symlink;

    for (name, reason) in [
        ("stav.pkg", "was renamed"),
        (
            "stav.lock.stav",
            "a package lock cannot serve as a host interface",
        ),
        ("stav.lock", "stav fetch"),
        ("stav.pkg.stav", "cannot serve as a host interface"),
    ] {
        let dir = Dir::new();
        let unavailable = dir.file("unavailable", "");
        let later = dir.0.join("later/stav/hosts");
        fs::create_dir_all(&later).unwrap();
        let selected = dir.0.join("data/stav/hosts/review.stav");
        symlink(name, &selected).unwrap();
        let cause = selected.metadata().unwrap_err().to_string();
        let source = "#! host review\nname = \"editor\"\n";
        let entry = dir.file("repo/main.stav", source);
        let check = || {
            let mut options = dir.options(true);
            options.store = Some(Store::new(
                vec![unavailable.clone(), dir.0.join("data"), dir.0.join("later")],
                dir.0.join("cache/stav"),
            ));
            let mut server = server(options);
            open(&mut server, &entry, source);
            published(&mut server, &entry)
        };
        let failure = |reason: Option<&str>, missing: bool| {
            let diagnostics = check();
            assert_eq!(codes(&diagnostics), ["E0727"], "{diagnostics}");
            let message = diagnostics[0]["message"].as_str().unwrap();
            assert!(message.contains(selected.to_str().unwrap()), "{message}");
            assert_eq!(message.contains(&cause), missing, "{message}");
            if let Some(reason) = reason {
                assert!(message.contains(reason), "{message}");
            } else {
                assert!(!message.contains("manifest"), "{message}");
            }
        };

        failure(None, true);
        fs::write(later.join("review.stav"), EDITOR).unwrap();
        assert_eq!(check(), json!([]));
        symlink("target", selected.with_file_name(name)).unwrap();
        failure(Some(reason), true);
        fs::write(selected.with_file_name("target"), EDITOR).unwrap();
        failure(Some(reason), false);
    }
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

#[cfg(unix)]
#[test]
fn an_unresolved_reference_does_not_read_a_lexically_matching_interface() {
    let dir = Dir::new();
    dir.file("repo/later.stav", EDITOR);
    let written = "./missing/../later.stav";
    let text = format!("#! host {written}\nname = \"editor\"\n");
    let entry = dir.file("repo/main.stav", &text);
    let mut server = server(dir.options(true));
    open(&mut server, &entry, &text);
    let items = published(&mut server, &entry);
    assert_eq!(codes(&items), ["E0727"], "{items}");
    assert!(
        items[0]["message"].as_str().unwrap().contains(written),
        "{items}"
    );
}

#[cfg(unix)]
#[test]
fn relative_host_references_through_directory_links_reject_package_documents() {
    use std::os::unix::fs::symlink;

    let written = "./outside/package/../inside.stav";
    for (name, reason) in [
        ("stav.pkg.stav", "cannot serve as a host interface"),
        ("stav.pkg", "was renamed to `stav.pkg.stav`"),
        (
            "stav.lock.stav",
            "a package lock cannot serve as a host interface",
        ),
        ("stav.lock", "stav fetch"),
    ] {
        let dir = Dir::new();
        let repo = dir.0.join("repo");
        fs::create_dir_all(repo.join("allowed/inside/subdir")).unwrap();
        fs::create_dir(repo.join("outside")).unwrap();
        symlink("../allowed/inside/subdir", repo.join("outside/package")).unwrap();
        dir.file(&format!("repo/allowed/inside/{name}"), EDITOR);
        symlink(name, repo.join("allowed/inside/inside.stav")).unwrap();
        let directive = format!("#! host {written}\n");
        let entry = dir.file("repo/main.stav", &directive);
        for (text, in_host_file) in [(directive.as_str(), false), ("", true)] {
            if in_host_file {
                dir.file("repo/stav.host.stav", &format!("host = \"{written}\"\n"));
            }
            let mut server = server(dir.options(true));
            open(&mut server, &entry, text);
            let items = published(&mut server, &entry);
            assert_eq!(codes(&items), ["E0729"], "{items}");
            assert!(
                items[0]["message"].as_str().unwrap().contains(reason),
                "{items}"
            );
            if in_host_file {
                let location = &items[0]["relatedInformation"][0]["location"];
                assert_eq!(location["uri"], uri(&repo.join("stav.host.stav")));
                assert_eq!(location["range"]["start"]["character"], 7);
            } else {
                assert_eq!(items[0]["range"]["start"]["character"], 8);
                assert_eq!(items[0]["range"]["end"]["character"], 8 + written.len());
            }
        }
    }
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
fn a_warning_about_idle_code_of_an_interface_is_shown_in_the_interface() {
    let dir = Dir::new();
    let interface = "#! interface 1 stav 0.6.0\n#! root Config\n\nstruct Config { name: Str = \"\" }\nlet host = \"a\"\nlet url = \"${host}/b\"\n";
    let path = dir.file("repo/app.stav", interface);
    dir.file("repo/.jj/repo", "");
    let text = "#! host ./app.stav\nname = url\n";
    let entry = dir.file("repo/main.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &entry, text);
    assert_eq!(published(&mut server, &entry), json!([]));
    open(&mut server, &path, interface);
    let items = published(&mut server, &path);
    assert_eq!(codes(&items), ["W0116"], "{items}");
    assert_eq!(items[0]["severity"], 2);
    assert_eq!(
        items[0]["range"]["start"],
        json!({"line": 5, "character": 11})
    );
}

#[test]
fn an_invalid_cached_url_is_reported_at_the_host_field() {
    let dir = Dir::new();
    let url = "https://example.org:no/i.stav";
    let field = format!("host = \"{url}\"");
    let host_file = dir.file("repo/stav.host.stav", &field);
    dir.file(
        &format!(
            "cache/stav/hosts/{}.stav",
            blake3::hash(url.as_bytes()).to_hex()
        ),
        &format!("{{\"checked\":0}}\n{EDITOR}"),
    );
    let text = "tab_width = 2\n";
    let entry = dir.file("repo/editor.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &entry, text);
    let items = published(&mut server, &entry);
    assert_eq!(codes(&items), ["E0729"], "{items}");
    let location = &items[0]["relatedInformation"][0]["location"];
    assert_eq!(location["uri"], uri(&host_file));
    assert_eq!(location["range"]["start"]["character"], 7);
    assert_eq!(location["range"]["end"]["character"], field.len());
    assert!(server.requests().is_empty());
    assert!(server.fetches().is_empty());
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

#[cfg(unix)]
#[test]
fn imports_through_a_legacy_link_loop_report_the_rename_with_or_without_a_buffer() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let sub = dir.0.join("repo/sub");
    fs::create_dir(&sub).unwrap();
    let legacy = sub.join("stav.pkg");
    let alias = sub.join("alias.stav");
    symlink("stav.pkg", &legacy).unwrap();
    symlink("stav.pkg", &alias).unwrap();
    let reason = legacy.canonicalize().unwrap_err().to_string();
    let rename = format!("`{}` was renamed to `stav.pkg.stav`", legacy.display());
    let main = dir.0.join("repo/main.stav");
    for with_buffer in [false, true] {
        let mut server = server(dir.options(false));
        if with_buffer {
            open(&mut server, &alias, "let x = 1\n");
        }
        open(
            &mut server,
            &main,
            "import \"./sub/alias.stav\" as lib\nstruct Root {}\n",
        );
        let items = published(&mut server, &main);
        assert_eq!(codes(&items), ["E0701"], "{items}");
        let message = items[0]["message"].as_str().unwrap();
        for detail in ["sub/alias.stav", &reason, &rename] {
            assert!(message.contains(detail), "{message}");
        }
    }
}

const PEOPLE_HOST: &str = "#! interface 1 stav 0.1.0
#! root Config
#! symbol Person person words strings complete
#! values-from Person labels ../people.stav person
#! symbol Pkg pkg words strings complete
#! values-from Pkg paths ../packages/*/stav.pkg.stav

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
    dir.file("repo/packages/gh/stav.pkg.stav", "");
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

    let offered = request(&mut server, "textDocument/completion", &path, text, "gh,");
    assert!(
        offered["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "gh"),
        "{offered}"
    );

    fs::create_dir_all(dir.0.join("repo/packages/zed")).expect("the directory is created");
    dir.file("repo/packages/zed/stav.pkg.stav", "");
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

#[cfg(unix)]
#[test]
fn path_marker_completions_follow_manifest_links_and_open_buffers() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    for sub in [
        "interface",
        "packages/saved",
        "packages/edited",
        "packages/directory",
        "packages/dangling",
    ] {
        fs::create_dir_all(dir.0.join("repo").join(sub)).unwrap();
    }
    dir.file("repo/people.stav", "");
    let packages = dir.0.join("repo/packages");
    fs::create_dir_all(dir.0.join("outside")).unwrap();
    symlink(dir.0.join("outside"), packages.join("outside")).unwrap();
    let manifest = "stav.pkg.stav";
    fs::create_dir(packages.join("directory").join(manifest)).unwrap();
    symlink("missing", packages.join("dangling").join(manifest)).unwrap();
    let valid = "name = \"pkg\"\nversion = \"1\"\n";
    dir.file("repo/packages/saved/stav.pkg.stav", valid);
    symlink(manifest, packages.join("saved/marker")).unwrap();
    let text = "#! host ./interface/host.stav\nneeds = [edited]\n";
    let path = dir.file("repo/conf.stav", text);
    let mut server = server(dir.options(false));
    let check = |server: &mut Server, expected: &[&str]| {
        let items = request(server, "textDocument/completion", &path, text, "edited]");
        let labels: Vec<_> = items["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["label"].as_str())
            .collect();
        for label in ["saved", "edited", "outside", "dangling", "directory"] {
            assert_eq!(
                labels.contains(&label),
                expected.contains(&label),
                "{labels:?}"
            );
        }
    };
    dir.file(
        "repo/interface/host.stav",
        &PEOPLE_HOST.replace(manifest, "marker"),
    );
    open(&mut server, &path, text);
    check(&mut server, &["saved"]);
    let marker = packages.join("edited/marker");
    open(&mut server, &marker, "");
    assert_eq!(published(&mut server, &path), json!([]));
    check(&mut server, &["saved", "edited"]);
    server.handle(&json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri(&marker)}}}));
    assert_eq!(codes(&published(&mut server, &path)), ["E0450"]);
    check(&mut server, &["saved"]);
    dir.file("repo/interface/host.stav", PEOPLE_HOST);
    notify(&mut server, "workspace/didChangeWatchedFiles");
    let edited = packages.join("edited").join(manifest);
    for sub in ["outside", "dangling", "directory"] {
        open(&mut server, &packages.join(sub).join(manifest), valid);
    }
    assert_eq!(codes(&published(&mut server, &path)), ["E0450"]);
    check(&mut server, &["saved"]);
    open(&mut server, &edited, valid);
    assert_eq!(published(&mut server, &path), json!([]));
    check(&mut server, &["saved", "edited"]);
    server.handle(&json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri(&edited)}}}));
    assert_eq!(codes(&published(&mut server, &path)), ["E0450"]);
    check(&mut server, &["saved"]);
}

#[cfg(target_os = "linux")]
#[test]
fn unsaved_manifest_markers_use_the_resolved_interface_root() {
    let dir = Dir::new();
    let repo = dir.0.join("repo");
    let relative = Path::new("crates/alongpackagename/stav.pkg.stav");
    let marker = repo.join(relative);
    fs::create_dir_all(marker.parent().unwrap()).unwrap();
    fs::create_dir(repo.join("sub")).unwrap();
    let host = "#! interface 1 stav 0.1.0\n#! root Config\n\
        #! symbol Pkg pkg words strings complete\n\
        #! values-from Pkg paths crates/*/stav.pkg.stav\n\
        struct Config { needs: Set<Pkg> = [alongpackagename] }\n";
    dir.file("repo/host.stav", host);
    let mut long = repo.clone();
    while long.join(relative).symlink_metadata().unwrap_err().kind() == std::io::ErrorKind::NotFound
    {
        long.push("sub/..");
    }
    for root in [repo, long] {
        let path = root.join("host.stav");
        assert!(path.is_file());
        let mut server = server(dir.options(false));
        open(&mut server, &path, host);
        assert_eq!(codes(&published(&mut server, &path)), ["E0727"]);
        open(&mut server, &marker, "name = \"pkg\"\nversion = \"1\"\n");
        assert_eq!(published(&mut server, &path), json!([]));
    }
}

#[cfg(unix)]
#[test]
fn unsaved_vcs_entries_cannot_supply_host_path_markers() {
    let dir = Dir::new();
    let repo = dir.0.join("repo");
    fs::create_dir_all(repo.join("packages/demo")).unwrap();
    fs::create_dir(repo.join("interface")).unwrap();
    dir.file("repo/people.stav", "");
    let text = "#! host ./interface/host.stav\nneeds = [demo]\n";
    let path = dir.file("repo/conf.stav", text);
    for marker in [".git", ".jj"] {
        dir.file(
            "repo/interface/host.stav",
            &PEOPLE_HOST.replace("stav.pkg.stav", marker),
        );
        let mut server = server(dir.options(false));
        open(&mut server, &repo.join("packages/demo").join(marker), "");
        open(&mut server, &path, text);
        assert_eq!(codes(&published(&mut server, &path)), ["E0450"], "{marker}");
        let items = request(&mut server, "textDocument/completion", &path, text, "demo]");
        assert!(
            items["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["label"] != "demo"),
            "{marker}: {items}"
        );
    }
}

#[cfg(unix)]
#[test]
fn linked_marker_directories_respect_disk_confinement_for_open_buffers() {
    let dir = Dir::new();
    let package = dir.0.join("repo/packages/demo");
    fs::create_dir_all(&package).unwrap();
    fs::create_dir(dir.0.join("repo/interface")).unwrap();
    dir.file("repo/people.stav", "");
    let text = "#! host ./interface/host.stav\nneeds = [demo]\n";
    let path = dir.file("repo/conf.stav", text);
    fs::write(package.join("saved"), "").unwrap();
    for parent in [".git", ".jj", "ordinary"] {
        std::os::unix::fs::symlink(".", package.join(parent)).unwrap();
        for marker in ["saved", "unsaved"] {
            let suffix = format!("{parent}/{marker}");
            dir.file(
                "repo/interface/host.stav",
                &PEOPLE_HOST.replace("stav.pkg.stav", &suffix),
            );
            let mut server = server(dir.options(false));
            open(&mut server, &package.join(marker), "");
            open(&mut server, &path, text);
            let diagnostics = published(&mut server, &path);
            let expected = parent == "ordinary";
            if expected {
                assert_eq!(diagnostics, json!([]), "{suffix}");
            } else {
                assert_eq!(codes(&diagnostics), ["E0450"], "{suffix}");
            }
            let items = request(&mut server, "textDocument/completion", &path, text, "demo]");
            assert_eq!(
                items["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| item["label"] == "demo"),
                expected,
                "{suffix}: {items}"
            );
        }
    }
}

#[cfg(unix)]
#[test]
fn unsaved_manifest_markers_complete_through_alternate_directory_spellings() {
    let dir = Dir::new();
    let repo = dir.0.join("repo");
    fs::create_dir_all(repo.join("Packages/demo")).unwrap();
    if !repo.join("packages").is_dir() {
        std::os::unix::fs::symlink("Packages", repo.join("packages")).unwrap();
    }
    fs::create_dir(repo.join("interface")).unwrap();
    dir.file("repo/people.stav", "");
    let text = "#! host ./interface/host.stav\nneeds = [demo]\n";
    let path = dir.file("repo/conf.stav", text);
    for (lookup, opened) in [("packages", "Packages"), ("Packages", "packages")] {
        dir.file(
            "repo/interface/host.stav",
            &PEOPLE_HOST.replace("packages", lookup),
        );
        let mut server = server(dir.options(false));
        open(&mut server, &path, text);
        assert_eq!(codes(&published(&mut server, &path)), ["E0450"]);
        let marker = repo.join(opened).join("demo/stav.pkg.stav");
        open(&mut server, &marker, "name = \"demo\"\nversion = \"1\"\n");
        assert_eq!(published(&mut server, &path), json!([]));
        let items = request(&mut server, "textDocument/completion", &path, text, "demo]");
        assert!(
            items["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == "demo"),
            "{items}"
        );
        server.handle(&json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri(&marker)}}}));
        assert_eq!(codes(&published(&mut server, &path)), ["E0450"]);
    }
}

#[cfg(unix)]
#[test]
fn unsaved_manifest_completes_in_a_searchable_unlistable_directory() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Dir::new();
    let package = dir.0.join("repo/packages/demo");
    fs::create_dir_all(&package).unwrap();
    fs::create_dir(dir.0.join("repo/interface")).unwrap();
    dir.file("repo/interface/host.stav", PEOPLE_HOST);
    dir.file("repo/people.stav", "");
    let text = "#! host ./interface/host.stav\nneeds = [demo]\n";
    let path = dir.file("repo/conf.stav", text);
    let mut server = server(dir.options(false));
    open(&mut server, &path, text);
    let permissions = package.metadata().unwrap().permissions();
    fs::set_permissions(&package, fs::Permissions::from_mode(0o311)).unwrap();
    let unlistable = fs::read_dir(&package)
        .is_err_and(|error| error.kind() == std::io::ErrorKind::PermissionDenied);
    let items = if unlistable {
        open(
            &mut server,
            &package.join("stav.pkg.stav"),
            "name = \"demo\"\nversion = \"1\"\n",
        );
        Some(request(
            &mut server,
            "textDocument/completion",
            &path,
            text,
            "demo]",
        ))
    } else {
        None
    };
    fs::set_permissions(&package, permissions).unwrap();
    if let Some(items) = items {
        assert!(
            items["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == "demo"),
            "{items}"
        );
    }
}

#[cfg(unix)]
#[test]
fn label_links_accept_ordinary_files_and_refuse_package_locks() {
    let dir = Dir::new();
    let interface = dir.0.join("repo/host.stav");
    let main = dir.0.join("repo/main.stav");
    let alias = dir.0.join("repo/labels.stav");
    let host = "#! interface 1 stav 0.1.0\n#! root Config\n#! symbol Person person words\n\
        #! values-from Person labels ./labels.stav person\nstruct Config { owner: Option<Person> }\n";
    fs::write(&interface, host).unwrap();
    for name in ["stav.lock.stav", "stav.lock"] {
        let origin = dir.file(&format!("repo/{name}"), "person ada {}\n");
        std::os::unix::fs::symlink(origin, &alias).unwrap();
        let mut server = server(dir.options(true));
        open(&mut server, &alias, "person edit {}\n");
        open(&mut server, &main, "#! host ./host.stav\n");
        let items = published(&mut server, &main);
        assert_eq!(codes(&items), ["E0727"], "{items}");
        open(&mut server, &interface, host);
        let items = published(&mut server, &interface);
        assert_eq!(codes(&items), ["E0727"], "{items}");
        assert!(
            items[0]["message"]
                .as_str()
                .unwrap()
                .contains("package lock"),
            "{items}"
        );
        fs::remove_file(&alias).unwrap();
    }
    let ordinary = dir.file("repo/lock.stav", "person ada {}\n");
    std::os::unix::fs::symlink(ordinary, &alias).unwrap();
    let (host, _) = read_host(
        &interface,
        host,
        stav_caps::DiskLoader::default(),
        &dir.0.join("repo"),
    )
    .unwrap();
    assert_eq!(host.symbols[0].values, ["ada"]);
}

#[test]
fn a_hosted_program_uses_the_open_lock_and_recovers_after_a_disk_save() {
    let dir = Dir::new();
    dir.file("data/stav/hosts/editor.stav", EDITOR);
    dir.file("repo/stav.pkg.stav", "name = \"app\"\nversion = \"1\"\n");
    let valid = "format = 1\npackages = exact({})\n";
    let lock = dir.file("repo/stav.lock.stav", "format = 9\npackages = {}\n");
    let source = "#! host editor\nname = \"app\"\n";
    let main = dir.file("repo/main.stav", source);
    let mut server = server(dir.options(true));
    open(&mut server, &main, source);
    assert_eq!(codes(&published(&mut server, &main)), ["E0723"]);
    open(&mut server, &lock, valid);
    assert_eq!(published(&mut server, &main), json!([]));
    server.handle(&json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri(&lock)}}}));
    assert_eq!(codes(&published(&mut server, &main)), ["E0723"]);
    fs::write(lock, valid).unwrap();
    notify(&mut server, "textDocument/didSave");
    assert_eq!(published(&mut server, &main), json!([]));
}
