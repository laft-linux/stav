use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use stav::Span;

use super::{
    Answer, Cached, Header, Loaded, Named, Reference, Site, Store, find, host_field, is_due, now,
    reference, update, write_atomically,
};

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "stav-lsp-interface-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        make_dir(&path);
        Self(path.canonicalize().unwrap())
    }

    fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        make_dir(&path);
        path
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        make_dir(path.parent().unwrap());
        fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Creates a directory that only its owner can write, whatever the umask.
fn make_dir(path: &Path) {
    fs::create_dir_all(path).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn span_of(text: &str, part: &str) -> Span {
    let start = text.find(part).unwrap();
    Span {
        start,
        end: start + part.len(),
    }
}

fn error_message(path: &Path, text: &str) -> String {
    let error = find(path, text).unwrap_err();
    assert_eq!(error.diagnostic.code, "E0729");
    error.diagnostic.message
}

#[test]
fn a_directive_after_comments_names_the_host() {
    let dir = Dir::new();
    dir.dir(".jj");
    let text = "# A comment.\n## A doc comment.\n\n#! host app/plugin\nlet x = 1\n";
    let named = find(&dir.0.join("main.stav"), text).unwrap();
    assert_eq!(
        named,
        Some(Named {
            reference: Reference::Name("app/plugin".into()),
            written: "app/plugin".into(),
            site: Site::Directive(span_of(text, "#! host app/plugin")),
        })
    );
}

#[test]
fn a_directive_after_code_is_an_error() {
    let dir = Dir::new();
    let text = "let x = 1\n#! host app\n";
    let error = find(&dir.0.join("main.stav"), text).unwrap_err();
    assert_eq!(error.site, Site::Directive(span_of(text, "#! host app")));
    assert_eq!(error.diagnostic.code, "E0729");
    assert!(error.diagnostic.message.contains("after the leading lines"));
}

#[test]
fn a_second_directive_is_an_error() {
    let dir = Dir::new();
    let text = "#! host app\n#! host other\n";
    let error = find(&dir.0.join("main.stav"), text).unwrap_err();
    assert_eq!(error.site, Site::Directive(span_of(text, "#! host other")));
    assert_eq!(error.diagnostic.message, "the file names its host twice");
}

#[test]
fn a_directive_inside_a_string_or_indented_is_not_one() {
    let dir = Dir::new();
    dir.dir(".jj");
    let text = "x = \"\"\"\n#! host app\n\"\"\"\n  #! host app\n#! hostile app\n";
    assert_eq!(find(&dir.0.join("main.stav"), text).unwrap(), None);
}

#[test]
fn other_directives_are_ignored() {
    let dir = Dir::new();
    dir.dir(".jj");
    let text = "#! module app/ui\n#! host app\n";
    let named = find(&dir.0.join("main.stav"), text).unwrap().unwrap();
    assert_eq!(named.reference, Reference::Name("app".into()));
}

#[test]
fn a_stav_host_above_the_file_names_the_host() {
    let dir = Dir::new();
    dir.dir(".jj");
    let host = dir.file("stav.host", "# The host.\nhost = \"app\"\n");
    dir.dir("a/b");
    let named = find(&dir.0.join("a/b/main.stav"), "let x = 1\n").unwrap();
    assert_eq!(
        named,
        Some(Named {
            reference: Reference::Name("app".into()),
            written: "app".into(),
            site: Site::HostFile(host),
        })
    );
}

#[test]
fn a_directive_wins_over_a_stav_host() {
    let dir = Dir::new();
    dir.dir(".jj");
    dir.file("stav.host", "host = \"app\"\n");
    let named = find(&dir.0.join("main.stav"), "#! host other\n")
        .unwrap()
        .unwrap();
    assert_eq!(named.reference, Reference::Name("other".into()));
}

#[test]
fn the_search_stops_at_a_repository_root() {
    let dir = Dir::new();
    dir.file("stav.host", "host = \"app\"\n");
    dir.dir("repo/.jj");
    dir.dir("repo/sub");
    assert_eq!(find(&dir.0.join("repo/sub/main.stav"), "").unwrap(), None);
}

#[cfg(unix)]
#[test]
fn a_stav_host_in_a_world_writable_directory_is_ignored() {
    use std::os::unix::fs::PermissionsExt;

    let dir = Dir::new();
    dir.dir(".jj");
    let trusted = dir.file("stav.host", "host = \"app\"\n");
    dir.file("shared/stav.host", "host = \"planted\"\n");
    fs::set_permissions(dir.0.join("shared"), fs::Permissions::from_mode(0o777)).unwrap();
    let named = find(&dir.0.join("shared/main.stav"), "").unwrap().unwrap();
    assert_eq!(named.reference, Reference::Name("app".into()));
    assert_eq!(named.site, Site::HostFile(trusted));
}

#[cfg(unix)]
#[test]
fn a_stav_host_that_is_a_link_is_ignored() {
    let dir = Dir::new();
    dir.dir(".jj");
    let trusted = dir.file("stav.host", "host = \"app\"\n");
    let secret = dir.file("secret.txt", "private text\n");
    dir.dir("linked");
    std::os::unix::fs::symlink(&secret, dir.0.join("linked/stav.host")).unwrap();
    let named = find(&dir.0.join("linked/main.stav"), "").unwrap().unwrap();
    assert_eq!(named.site, Site::HostFile(trusted));
}

#[test]
fn a_stav_host_with_another_statement_is_an_error() {
    let dir = Dir::new();
    dir.dir(".jj");
    let text = "host = \"app\"\nother = 1\n";
    let host = dir.file("stav.host", text);
    let error = find(&dir.0.join("main.stav"), "").unwrap_err();
    assert_eq!(error.site, Site::HostFile(host));
    assert_eq!(error.diagnostic.span, span_of(text, "other = 1"));
}

#[test]
fn a_stav_host_holds_only_a_plain_host_string() {
    let valid = host_field("host = \"app\"\n").unwrap();
    assert_eq!(
        valid,
        ("app".to_owned(), span_of("host = \"app\"", "\"app\""))
    );
    assert!(host_field("\"host\" = \"app\"\n").is_ok());
    for text in [
        "",
        "# Only a comment.\n",
        "name = \"app\"\n",
        "host.x = \"app\"\n",
        "host = 1\n",
        "host = \"#{x}\"\n",
        "host = [\"app\"]\n",
        "host = \"app\n",
        "let host = \"app\"\n",
        "include \"./x.stav\"\n",
    ] {
        let error = host_field(text).unwrap_err();
        assert_eq!(error.code, "E0729", "{text:?}");
        assert!(error.span.end <= text.len(), "{text:?}");
    }
}

#[test]
fn references_of_each_form_are_read() {
    let dir = Dir::new();
    dir.dir(".jj");
    let target = dir.file("app.stav", "");
    let span = Span { start: 0, end: 0 };
    let read = |text: &str| reference(text, &dir.0, span);
    assert_eq!(read("app"), Ok(Reference::Name("app".into())));
    assert_eq!(
        read("app-2/root-1"),
        Ok(Reference::Name("app-2/root-1".into()))
    );
    assert_eq!(read(&"a".repeat(64)), Ok(Reference::Name("a".repeat(64))));
    assert_eq!(read("./app.stav"), Ok(Reference::Path(target)));
    assert_eq!(
        read("./missing/../later.stav"),
        Ok(Reference::Path(dir.0.join("later.stav")))
    );
    assert_eq!(
        read("https://example.org/app.stav"),
        Ok(Reference::Url("https://example.org/app.stav".into()))
    );
    for invalid in [
        "",
        "App",
        "1app",
        "app_x",
        "a/b/c",
        "app/",
        &"a".repeat(65),
        "/etc/app.stav",
        "app.stav",
        "http://example.org/app.stav",
        "https://",
        "https://user@example.org/app.stav",
        "https://user:pass@example.org/",
        "https://example.org/a b",
    ] {
        let error = read(invalid).unwrap_err();
        assert_eq!(error.code, "E0729", "{invalid:?}");
    }
}

#[test]
fn a_path_may_not_leave_the_repository() {
    let dir = Dir::new();
    dir.dir("repo/.jj");
    dir.dir("repo/sub");
    dir.file("outside.stav", "");
    let inside = dir.file("repo/app.stav", "");
    let named = find(&dir.0.join("repo/sub/main.stav"), "#! host ../app.stav\n")
        .unwrap()
        .unwrap();
    assert_eq!(named.reference, Reference::Path(inside));
    let message = error_message(
        &dir.0.join("repo/sub/main.stav"),
        "#! host ../../outside.stav\n",
    );
    assert!(message.contains("outside the repository"), "{message}");
}

#[test]
fn without_a_repository_a_path_stays_in_its_directory() {
    let dir = Dir::new();
    dir.dir("sub");
    dir.file("app.stav", "");
    let span = Span { start: 0, end: 0 };
    let error = reference("../app.stav", &dir.0.join("sub"), span).unwrap_err();
    assert!(
        error.message.contains("outside the directory"),
        "{}",
        error.message
    );
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_may_not_leave_the_repository() {
    let dir = Dir::new();
    dir.dir("repo/.jj");
    let outside = dir.file("outside.stav", "");
    std::os::unix::fs::symlink(&outside, dir.0.join("repo/link.stav")).unwrap();
    let message = error_message(&dir.0.join("repo/main.stav"), "#! host ./link.stav\n");
    assert!(message.contains("outside the repository"), "{message}");
}

#[test]
fn a_name_is_read_from_the_first_data_directory_that_has_it() {
    let dir = Dir::new();
    let path = dir.file("usr/stav/hosts/app/plugin.stav", "struct Root {}\n");
    let store = Store::new(
        vec![dir.dir("home"), dir.0.join("usr"), dir.dir("other")],
        dir.dir("cache"),
    );
    let loaded = store.read(&Reference::Name("app/plugin".into())).unwrap();
    assert_eq!(
        loaded,
        Loaded {
            text: "struct Root {}\n".into(),
            age: None,
            origin: path,
        }
    );
    assert!(store.read(&Reference::Name("missing".into())).is_err());
}

#[test]
fn a_file_larger_than_4_mib_is_refused() {
    let dir = Dir::new();
    let store = Store::new(vec![], dir.dir("cache"));
    let limit = 4 * 1024 * 1024;
    let large = dir.file("large.stav", &" ".repeat(limit + 1));
    let error = store.read(&Reference::Path(large)).unwrap_err();
    assert!(error.contains("larger than 4 MiB"), "{error}");
    let fits = dir.file("fits.stav", &" ".repeat(limit));
    assert!(store.read(&Reference::Path(fits)).is_ok());
}

#[cfg(unix)]
#[test]
fn a_fifo_is_refused_without_opening_it() {
    let dir = Dir::new();
    let fifo = dir.0.join("fifo.stav");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success());
    let store = Store::new(vec![], dir.dir("cache"));
    let error = store.read(&Reference::Path(fifo)).unwrap_err();
    assert!(error.contains("not a regular file"), "{error}");
}

#[test]
fn a_cached_copy_round_trips_with_its_age() {
    let dir = Dir::new();
    let store = Store::new(vec![], dir.dir("cache"));
    let url = "https://example.org/app.stav";
    let reference = Reference::Url(url.into());
    assert!(store.is_due(url));
    let error = store.read(&reference).unwrap_err();
    assert!(error.contains("no copy"), "{error}");

    let copy = Cached {
        header: Header {
            etag: Some("\"v1\"".into()),
            last_modified: None,
            checked: now() - 2 * 60 * 60,
        },
        text: "struct Root {}\n".into(),
    };
    let path = store.cache_path(url);
    assert_eq!(path.parent(), Some(dir.0.join("cache/hosts").as_path()));
    write_atomically(&path, &copy.render()).unwrap();
    assert!(store.is_due(url));
    let loaded = store.read(&reference).unwrap();
    assert_eq!(loaded.text, copy.text);
    assert!(loaded.age.unwrap() >= 2 * 60 * 60);
    assert_eq!(loaded.origin, path);

    let fresh = Cached {
        header: Header {
            checked: now(),
            ..copy.header
        },
        ..copy
    };
    write_atomically(&path, &fresh.render()).unwrap();
    assert!(!store.is_due(url));
    assert!(store.read(&reference).unwrap().age.unwrap() < 60);
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
}

#[test]
fn a_damaged_copy_is_due_and_cannot_be_read() {
    let dir = Dir::new();
    let store = Store::new(vec![], dir.dir("cache"));
    let url = "https://example.org/app.stav";
    write_atomically(&store.cache_path(url), "not json\nstruct Root {}\n").unwrap();
    assert!(store.is_due(url));
    assert!(store.read(&Reference::Url(url.into())).is_err());
}

#[test]
fn a_header_round_trips_through_its_line() {
    let header = Header {
        etag: Some("W/\"a\\b\"".into()),
        last_modified: Some("Wed, 21 Oct 2026 07:28:00 GMT".into()),
        checked: 1_700_000_000,
    };
    let line = header.line();
    assert!(!line.contains('\n'));
    assert_eq!(Header::parse(&line), Some(header.clone()));
    assert_eq!(
        header.conditions(),
        [
            ("If-None-Match", "W/\"a\\b\""),
            ("If-Modified-Since", "Wed, 21 Oct 2026 07:28:00 GMT"),
        ]
    );
    let bare = Header::parse(r#"{"etag":null,"last_modified":null,"checked":5}"#).unwrap();
    assert!(bare.conditions().is_empty());
    assert_eq!(
        Header::parse(r#"{"etag":1,"last_modified":null,"checked":5}"#),
        None
    );
    assert_eq!(Header::parse(r#"{"etag":null,"last_modified":null}"#), None);
}

#[test]
fn a_copy_is_due_after_an_hour_or_from_the_future() {
    assert!(!is_due(1000, 1000));
    assert!(!is_due(1000, 1000 + 3599));
    assert!(is_due(1000, 1000 + 3600));
    assert!(is_due(1001, 1000));
}

#[test]
fn an_answer_updates_the_copy() {
    let old = Cached {
        header: Header {
            etag: Some("\"v1\"".into()),
            last_modified: None,
            checked: 10,
        },
        text: "old".into(),
    };
    let (kept, changed) = update(Some(old.clone()), Answer::NotModified, 20).unwrap();
    assert!(!changed);
    assert_eq!(kept.text, "old");
    assert_eq!(kept.header.etag, old.header.etag);
    assert_eq!(kept.header.checked, 20);

    let content = |text: &str| Answer::Content {
        text: text.into(),
        etag: Some("\"v2\"".into()),
        last_modified: Some("Thu, 01 Jan 2026 00:00:00 GMT".into()),
    };
    let (replaced, changed) = update(Some(old.clone()), content("new"), 30).unwrap();
    assert!(changed);
    assert_eq!(replaced.text, "new");
    assert_eq!(replaced.header.etag.as_deref(), Some("\"v2\""));
    assert_eq!(replaced.header.checked, 30);
    let (_, changed) = update(Some(old), content("old"), 30).unwrap();
    assert!(!changed);
    let (_, changed) = update(None, content("new"), 30).unwrap();
    assert!(changed);
    assert!(update(None, Answer::NotModified, 30).is_err());
}

#[cfg(unix)]
#[test]
fn the_store_follows_the_environment_and_its_defaults() {
    let vars = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    };
    let store = Store::from_vars(vars(&[("HOME", "/home/u")])).unwrap();
    assert_eq!(
        store,
        Store::new(
            ["/home/u/.local/share", "/usr/local/share", "/usr/share"]
                .map(PathBuf::from)
                .to_vec(),
            PathBuf::from("/home/u/.cache/stav"),
        )
    );
    let store = Store::from_vars(vars(&[
        ("XDG_DATA_HOME", "/data"),
        ("XDG_DATA_DIRS", "/a:relative:/b"),
        ("XDG_CACHE_HOME", "/cache"),
        ("HOME", "relative"),
    ]))
    .unwrap();
    assert_eq!(
        store,
        Store::new(
            ["/data", "/a", "/b"].map(PathBuf::from).to_vec(),
            PathBuf::from("/cache/stav"),
        )
    );
    assert_eq!(Store::from_vars(vars(&[("XDG_DATA_HOME", "/data")])), None);
}
