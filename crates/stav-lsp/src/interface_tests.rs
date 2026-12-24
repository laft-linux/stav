use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use stav::Span;

use super::{
    Answer, Cached, Header, Loaded, Named, Reference, Site, Store, find, host_field, is_due, now,
    read_host, reference, update, write_atomically,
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
fn an_invalid_path_is_reported_before_a_repeated_directive() {
    let dir = Dir::new();
    dir.dir(".jj");
    let text = "#! host ../i.stav\n#! host other\n";
    let error = find(&dir.0.join("main.stav"), text).unwrap_err();
    assert_eq!(
        error.site,
        Site::Directive(span_of(text, "#! host ../i.stav"))
    );
    assert_eq!(error.diagnostic.span, span_of(text, "../i.stav"));
    assert_eq!(
        error.diagnostic.message,
        "the path `../i.stav` leads outside the repository"
    );
}

#[test]
fn a_directive_inside_a_string_is_not_one() {
    let dir = Dir::new();
    dir.dir(".jj");
    let text = "x = \"\"\"\n#! host app\n\"\"\"\n#! hostile app\n";
    assert_eq!(find(&dir.0.join("main.stav"), text).unwrap(), None);
}

#[test]
fn an_indented_directive_is_one() {
    let dir = Dir::new();
    dir.dir(".jj");
    let text = "  #! host app\n";
    let named = find(&dir.0.join("main.stav"), text).unwrap().unwrap();
    assert_eq!(named.site, Site::Directive(span_of(text, "#! host app")));
    let text = "x = 1\n\t#! host app\n";
    let error = find(&dir.0.join("main.stav"), text).unwrap_err();
    assert_eq!(error.site, Site::Directive(span_of(text, "#! host app")));
    assert!(error.diagnostic.message.contains("after the leading lines"));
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
    let host = dir.file("stav.host.stav", "# The host.\nhost = \"app\"\n");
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
fn the_old_name_of_a_host_file_counts_where_the_new_one_is_missing() {
    let dir = Dir::new();
    dir.dir(".jj");
    dir.file("stav.host.stav", "host = \"outer\"\n");
    let old = dir.file("sub/stav.host", "host = \"old\"\n");
    let entry = dir.0.join("sub/main.stav");
    assert_eq!(find(&entry, "").unwrap().unwrap().site, Site::HostFile(old));
    let new = dir.file("sub/stav.host.stav", "host = \"new\"\n");
    assert_eq!(find(&entry, "").unwrap().unwrap().site, Site::HostFile(new));
}

#[test]
fn a_host_file_does_not_name_an_interface_for_itself() {
    let dir = Dir::new();
    dir.dir(".jj");
    let text = "host = \"app\"\n";
    let host = dir.file("stav.host.stav", text);
    assert_eq!(find(&host, text).unwrap(), None);
}

#[test]
fn a_directive_wins_over_a_stav_host() {
    let dir = Dir::new();
    dir.dir(".jj");
    dir.file("stav.host.stav", "host = \"app\"\n");
    let named = find(&dir.0.join("main.stav"), "#! host other\n")
        .unwrap()
        .unwrap();
    assert_eq!(named.reference, Reference::Name("other".into()));
}

#[test]
fn the_search_stops_at_a_repository_root() {
    let dir = Dir::new();
    dir.file("stav.host.stav", "host = \"app\"\n");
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
    let trusted = dir.file("stav.host.stav", "host = \"app\"\n");
    dir.file("shared/stav.host.stav", "host = \"planted\"\n");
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
    let trusted = dir.file("stav.host.stav", "host = \"app\"\n");
    let secret = dir.file("secret.txt", "private text\n");
    dir.dir("linked");
    std::os::unix::fs::symlink(&secret, dir.0.join("linked/stav.host.stav")).unwrap();
    let named = find(&dir.0.join("linked/main.stav"), "").unwrap().unwrap();
    assert_eq!(named.site, Site::HostFile(trusted));
}

#[test]
fn a_stav_host_with_another_statement_is_an_error() {
    let dir = Dir::new();
    dir.dir(".jj");
    let text = "host = \"app\"\nother = 1\n";
    let host = dir.file("stav.host.stav", text);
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

#[cfg(unix)]
#[test]
fn parent_steps_after_directory_links_respect_the_interface_boundary() {
    let dir = Dir::new();
    let repo = dir.dir("repo");
    dir.dir("repo/.jj");
    for destination in ["repo/allowed", "outside"] {
        dir.dir(&format!("{destination}/subdir"));
        dir.file(&format!("{destination}/demo.config.stav"), "selected");
    }
    dir.file("repo/demo.config.stav", "other");
    let store = Store::new(vec![], dir.dir("cache"));
    let main = repo.join("main.stav");
    std::os::unix::fs::symlink("allowed/subdir", repo.join("inside")).unwrap();
    let named = find(&main, "#! host ./inside/../demo.config.stav\n")
        .unwrap()
        .unwrap();
    assert_eq!(store.read(&named.reference).unwrap().text, "selected");
    std::os::unix::fs::symlink("../outside/subdir", repo.join("leaves")).unwrap();
    let written = "./leaves/../demo.config.stav";
    let message = error_message(&main, &format!("#! host {written}\n"));
    assert_eq!(
        message,
        format!("the path `{written}` leads outside the repository")
    );
}

#[cfg(unix)]
#[test]
fn legacy_lock_host_aliases_report_how_to_handle_the_selected_lock() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let json = r#"{"format":1,"packages":{}}"#;
    dir.file("regular/stav.lock", json);
    dir.file("conflict/stav.lock", json);
    dir.file(
        "conflict/stav.lock.stav",
        "format = 1\npackages = exact({})\n",
    );
    dir.file("linked/pins", json);
    symlink("pins", dir.0.join("linked/stav.lock")).unwrap();
    let main = dir.0.join("main.stav");

    for (folder, advice) in [
        (
            "regular",
            "run `stav fetch` in the package directory to convert `stav.lock` to `stav.lock.stav`",
        ),
        ("conflict", "Move any competing entry aside"),
        ("linked", "preserve the link and its target"),
    ] {
        let written = format!("./{folder}-alias.stav");
        let alias = dir.0.join(&written);
        symlink(format!("{folder}/stav.lock"), &alias).unwrap();
        let message = error_message(&main, &format!("#! host {written}\nname = \"demo\"\n"));
        let errors =
            read_host(&alias, "", stav_caps::loader::DiskLoader::default(), &dir.0).unwrap_err();
        let supplied = &errors.iter().next().unwrap().diagnostic;
        assert_eq!(supplied.code, "E0727");
        for message in [&message, &supplied.message] {
            assert!(message.contains(written.as_str()), "{message}");
            assert!(
                message.contains("a legacy package lock cannot serve as a host interface"),
                "{message}"
            );
            assert!(message.contains(advice), "{message}");
        }
    }
}

#[cfg(unix)]
#[test]
fn host_references_check_the_repository_boundary_before_the_manifest_role() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    dir.dir("repo/.jj");
    let repo = dir.dir("repo");
    let other = dir.dir("other");
    dir.file("other/stav.pkg.stav", "");
    symlink(&other, repo.join("away")).unwrap();
    symlink("../other/stav.pkg.stav", repo.join("existing")).unwrap();
    symlink("../other/stav.pkg", repo.join("missing")).unwrap();
    dir.file("repo/regular", "");
    symlink("regular", repo.join("stav.pkg.stav")).unwrap();
    symlink("stav.pkg.stav", repo.join("alias")).unwrap();

    let main = repo.join("main.stav");
    for written in [
        "../other/stav.pkg.stav",
        "../other/stav.pkg",
        "./away/stav.pkg",
        "./existing",
        "./missing",
        "./alias",
    ] {
        dir.file("repo/stav.host.stav", &format!("host = \"{written}\"\n"));
        for source in [format!("#! host {written}\n"), String::new()] {
            let error = find(&main, &source).unwrap_err().diagnostic;
            assert_eq!(error.code, "E0729");
            if written == "./alias" {
                assert!(
                    error
                        .message
                        .contains("a package manifest cannot serve as a host interface"),
                    "{}",
                    error.message
                );
            } else {
                assert_eq!(
                    error.message,
                    format!("the path `{written}` leads outside the repository")
                );
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn host_references_and_values_from_follow_the_physical_directory_boundary() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use stav_caps::loader::DiskLoader;

    const HOST: &str = "#! interface 1 stav 0.1.0\n#! root Config\n\
        #! symbol Person person words\n#! values-from Person labels ./people.stav person\n\
        struct Config { owner: Option<Person> }\n";
    let dir = Dir::new();
    let repo = dir.dir("repo");
    dir.dir("repo/.git");
    dir.dir("repo/interfaces/sub");
    dir.file("repo/interfaces/host.stav", HOST);
    dir.file("repo/interfaces/people.stav", "person ada {}\n");
    dir.file("repo/people.stav", "person wrong {}\n");
    symlink("repo", dir.0.join("alias")).unwrap();
    let same = dir.0.join("REPO").is_dir();
    if !same {
        dir.dir("REPO/interfaces/sub");
        dir.file("REPO/interfaces/host.stav", HOST);
        dir.file("REPO/interfaces/people.stav", "person other {}\n");
    }
    let store = Store::new(vec![], dir.dir("cache"));
    let main = repo.join("main.stav");
    for (name, inside) in [("alias", true), ("REPO", same)] {
        let hop = format!("hop-{name}");
        symlink(format!("../{name}/interfaces/sub"), repo.join(&hop)).unwrap();
        let written = format!("./{hop}/../host.stav");
        dir.file("repo/stav.host.stav", &format!("host = \"{written}\"\n"));
        let directive = format!("#! host {written}\n");
        for mode in [0o755, 0o111] {
            fs::set_permissions(&dir.0, fs::Permissions::from_mode(mode)).unwrap();
            let check_values = |origin: &Path, root: &Path| {
                read_host(origin, HOST, DiskLoader::default(), root)
                    .map(|(host, _)| host.symbols[0].values.clone())
            };
            for source in [&directive[..], ""] {
                let found = find(&main, source);
                if inside {
                    let loaded = store.read(&found.unwrap().unwrap().reference).unwrap();
                    assert_eq!(loaded.text, HOST);
                    assert_eq!(check_values(&loaded.origin, &repo).unwrap(), ["ada"]);
                } else {
                    let error = found.unwrap_err().diagnostic;
                    assert_eq!(error.code, "E0729");
                    assert!(error.message.contains("outside the repository"));
                }
            }
            let selected = repo.join(&written);
            let direct = check_values(&selected, &repo);
            if inside {
                assert_eq!(direct.unwrap(), ["ada"]);
            } else {
                let errors = direct.unwrap_err();
                assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0727");
            }
            let root = repo.join(&hop).join("..");
            let actual = dir.0.join(name).join("interfaces/host.stav");
            let expected = if inside { "ada" } else { "other" };
            assert_eq!(check_values(&actual, &root).unwrap(), [expected]);
            fs::set_permissions(&dir.0, fs::Permissions::from_mode(0o755)).unwrap();
        }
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

#[cfg(target_os = "linux")]
#[test]
fn installed_host_search_continues_only_for_verified_ordinary_links() {
    use std::os::unix::fs::symlink;

    for (target, hops, refusal) in [
        ("ordinary.stav", 41, None),
        ("stav.pkg", 41, Some("was renamed")),
        (
            "stav.pkg.stav",
            41,
            Some("cannot serve as a host interface"),
        ),
        (
            "ordinary.stav",
            65,
            Some("file link inspection limit reached"),
        ),
    ] {
        let dir = Dir::new();
        let hosts = dir.dir("first/stav/hosts");
        let selected = hosts.join("app.stav");
        let mut next = dir.file(target, "struct First {}");
        for index in 1..hops {
            let link = hosts.join(index.to_string());
            symlink(next, &link).unwrap();
            next = link;
        }
        symlink(next, &selected).unwrap();
        let cause = selected.metadata().unwrap_err();
        let later = dir.dir("later/stav/hosts").join("app.stav");
        let store = Store::new(
            vec![dir.0.join("first"), dir.0.join("later")],
            dir.dir("cache"),
        );
        let reference = Reference::Name("app".into());
        symlink("absent", &later).unwrap();
        let error = store.read(&reference).unwrap_err();
        let failed_read = format!("cannot read `{}`: {cause}", selected.display());
        if let Some(reason) = refusal {
            assert!(error.contains(reason), "{error}");
            assert!(error.contains(selected.to_str().unwrap()), "{error}");
            assert!(error.contains(&cause.to_string()), "{error}");
        } else {
            assert_eq!(error, failed_read);
        }

        fs::remove_file(&later).unwrap();
        fs::write(&later, "struct Later {}").unwrap();
        if refusal.is_some() {
            assert_eq!(store.read(&reference).unwrap_err(), error);
        } else {
            let loaded = store.read(&reference).unwrap();
            assert_eq!(loaded.origin, later);
            assert_eq!(loaded.text, "struct Later {}");
        }
    }
}

#[cfg(unix)]
#[test]
fn installed_host_search_skips_impossible_filenames_only_after_ordinary_links() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let hosts = dir.dir("first/stav/hosts");
    let file = dir.file("file", "");
    let later = dir.dir("later/stav/hosts").join("review.stav");
    let selected = hosts.join("review.stav");
    let store = Store::new(
        vec![dir.0.join("first"), dir.0.join("later")],
        dir.dir("cache"),
    );
    let reference = Reference::Name("review".into());
    for (name, refusal) in [
        ("child.stav", None),
        ("stav.pkg", Some("was renamed")),
        ("stav.pkg.stav", Some("cannot serve as a host interface")),
    ] {
        let link = hosts.join(name);
        symlink(file.join("stav.pkg.stav"), &link).unwrap();
        symlink(name, &selected).unwrap();
        let cause = selected.metadata().unwrap_err().to_string();
        let error = store.read(&reference).unwrap_err();
        assert!(error.contains(selected.to_str().unwrap()), "{error}");
        assert_eq!(error.matches(&cause).count(), 1, "{error}");
        fs::write(&later, "struct Later {}").unwrap();
        if let Some(reason) = refusal {
            assert!(error.contains(reason), "{error}");
            assert_eq!(store.read(&reference).unwrap_err(), error);
        } else {
            assert_eq!(store.read(&reference).unwrap().origin, later);
        }
        fs::remove_file(&later).unwrap();
        fs::remove_file(&selected).unwrap();
        fs::remove_file(&link).unwrap();
    }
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

#[cfg(unix)]
#[test]
fn an_installed_interface_cannot_link_to_a_manifest() {
    for name in ["stav.pkg.stav", "stav.pkg"] {
        let dir = Dir::new();
        dir.dir(".jj");
        let backing = dir.file("package/demo.config.stav", "#! interface 1 stav 1\n");
        let manifest = dir.0.join("package").join(name);
        std::os::unix::fs::symlink(backing, &manifest).unwrap();
        let hosts = dir.dir("data/stav/hosts");
        std::os::unix::fs::symlink(manifest, hosts.join("app.stav")).unwrap();
        let span = Span { start: 0, end: 0 };
        let error = reference("./app.stav", &hosts, span).unwrap_err();
        assert_eq!(error.code, "E0729");
        let expected = if name == "stav.pkg" {
            "`stav.pkg` was renamed to `stav.pkg.stav`"
        } else {
            "cannot serve as a host interface"
        };
        assert!(error.message.contains(expected), "{error:?}");
        let store = Store::new(vec![dir.0.join("data")], dir.dir("cache"));
        let error = store.read(&Reference::Name("app".into())).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}

#[cfg(unix)]
#[test]
fn host_readers_keep_the_selected_path_and_verified_manifest_role_on_lookup_failure() {
    use std::os::unix::fs::symlink;

    use stav_caps::loader::DiskLoader;

    let dir = Dir::new();
    dir.dir(".jj");
    dir.file("file", "");
    dir.dir("sub");
    symlink("stav.pkg", dir.0.join("sub/stav.pkg")).unwrap();
    symlink("stav.pkg.stav", dir.0.join("sub/stav.pkg.stav")).unwrap();
    symlink("sub/stav.pkg", dir.0.join("alias.stav")).unwrap();
    let broken = dir.dir("broken").join("stav.pkg");
    symlink("absent", &broken).unwrap();
    let main = dir.0.join("main.stav");
    let store = Store::new(vec![], dir.0.join("cache"));
    let host = "#! interface 1 stav 0.1.0\n#! root Config\nstruct Config {}\n";

    for (relative, reason) in [
        ("file/stav.pkg", None),
        ("file/stav.pkg.stav", None),
        ("missing/stav.pkg", None),
        ("missing/ordinary.stav", None),
        ("sub/stav.pkg", Some("was renamed")),
        ("broken/stav.pkg", Some("was renamed")),
        ("alias.stav", Some("was renamed")),
        (
            "sub/stav.pkg.stav",
            Some("cannot serve as a host interface"),
        ),
    ] {
        let path = dir.0.join(relative);
        let cause = path.metadata().unwrap_err().to_string();
        let written = format!("./{relative}");
        dir.file("stav.host.stav", &format!("host = \"{written}\"\n"));
        let check = |message: &str| {
            assert!(message.contains(relative), "{message}");
            assert_eq!(message.matches(&cause).count(), 1, "{message}");
            if let Some(reason) = reason {
                assert!(message.contains(reason), "{message}");
            } else {
                assert!(!message.contains("manifest"), "{message}");
                assert!(!message.contains("renamed"), "{message}");
            }
        };
        for text in [format!("#! host {written}\n"), String::new()] {
            match find(&main, &text) {
                Err(error) => check(&error.diagnostic.message),
                Ok(Some(named)) => check(&store.read(&named.reference).unwrap_err()),
                Ok(None) => panic!("expected a host reference"),
            }
        }
        check(&store.read(&Reference::Path(path.clone())).unwrap_err());
        let errors = read_host(&path, host, DiskLoader::default(), &dir.0).unwrap_err();
        let item = errors.iter().next().unwrap();
        assert_eq!(errors.file_name(item.file.unwrap()), path.to_str());
        check(&item.diagnostic.message);
    }
}

#[cfg(unix)]
#[test]
fn missing_host_manifests_keep_the_disk_error_and_supplied_origins_keep_the_role() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    dir.dir(".jj");
    dir.dir("sub");
    let main = dir.0.join("main.stav");
    let store = Store::new(vec![], dir.0.join("cache"));
    for name in ["stav.pkg", "stav.pkg.stav"] {
        let target = format!("sub/{name}");
        let alias = format!("{name}-alias");
        symlink(&target, dir.0.join(&alias)).unwrap();
        for selected in [&target, &alias] {
            let path = dir.0.join(selected);
            let cause = path.metadata().unwrap_err().to_string();
            let written = format!("./{selected}");
            dir.file("stav.host.stav", &format!("host = \"{written}\"\n"));
            let check = |message: &str| {
                assert!(message.contains(selected), "{message}");
                assert_eq!(message.matches(&cause).count(), 1, "{message}");
                assert!(!message.contains("was renamed"), "{message}");
            };
            for source in [format!("#! host {written}\n"), String::new()] {
                check(&find(&main, &source).unwrap_err().diagnostic.message);
            }
            check(&store.read(&Reference::Path(path.clone())).unwrap_err());
            let errors =
                read_host(&path, "", stav_caps::loader::DiskLoader::default(), &dir.0).unwrap_err();
            let item = errors.iter().next().unwrap();
            assert_eq!(item.diagnostic.code, "E0727");
            let reason = if name == "stav.pkg" {
                "was renamed"
            } else {
                "cannot serve as a host interface"
            };
            assert!(item.diagnostic.message.contains(reason), "{errors:?}");
        }
    }
}

#[cfg(unix)]
#[test]
fn label_sources_report_the_lookup_cause_and_only_verified_legacy_names() {
    use std::os::unix::fs::symlink;

    use stav_caps::loader::DiskLoader;

    let dir = Dir::new();
    dir.file("file", "");
    dir.dir("sub");
    symlink("stav.pkg", dir.0.join("sub/stav.pkg")).unwrap();
    for (relative, legacy) in [("file/stav.pkg", false), ("sub/stav.pkg", true)] {
        let host = format!(
            "#! interface 1 stav 0.1.0\n#! root Config\n#! symbol Person person words\n\
             #! values-from Person labels {relative} person\nstruct Config {{ owner: Option<Person> }}\n"
        );
        let errors = read_host(
            &dir.0.join("host.stav"),
            &host,
            DiskLoader::default(),
            &dir.0,
        )
        .unwrap_err();
        let message = &errors.iter().next().unwrap().diagnostic.message;
        let cause = dir.0.join(relative).metadata().unwrap_err().to_string();
        assert!(message.contains(relative), "{message}");
        assert_eq!(message.matches(&cause).count(), 1, "{message}");
        assert_eq!(message.contains("was renamed"), legacy, "{message}");
    }
}

#[cfg(unix)]
#[test]
fn installed_and_cached_interfaces_keep_broken_manifest_link_errors() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let hosts = dir.dir("data/stav/hosts");
    let cache = dir.dir("cache");
    dir.dir("cache/hosts");
    let store = Store::new(vec![dir.0.join("data")], cache);
    let url = "https://example.org/interface";
    let legacy = dir.0.join("stav.pkg");
    for (reference, path) in [
        (
            Reference::Name("editor".to_owned()),
            hosts.join("editor.stav"),
        ),
        (Reference::Url(url.to_owned()), store.cache_path(url)),
    ] {
        symlink(&legacy, &path).unwrap();
        let error = store.read(&reference).unwrap_err();
        let cause = path.metadata().unwrap_err().to_string();
        assert!(error.contains(path.to_str().unwrap()), "{error}");
        assert_eq!(error.matches(&cause).count(), 1, "{error}");
        assert!(!error.contains("was renamed"), "{error}");
        for target in ["missing", "stav.pkg", "stav.pkg.stav"] {
            symlink(target, &legacy).unwrap();
            let cause = path.metadata().unwrap_err().to_string();
            let error = store.read(&reference).unwrap_err();
            assert!(error.contains(path.to_str().unwrap()), "{error}");
            assert!(error.contains("was renamed"), "{error}");
            assert_eq!(error.matches(&cause).count(), 1, "{error}");
            fs::remove_file(&legacy).unwrap();
        }
    }
}

#[cfg(unix)]
#[test]
fn refreshing_a_cached_interface_preserves_manifest_links() {
    use std::os::unix::fs::symlink;

    let dir = Dir::new();
    let store = Store::new(vec![], dir.dir("cache"));
    dir.dir("cache/hosts");
    let url = "invalid URL";
    let copy = store.cache_path(url);
    for name in ["stav.pkg", "stav.pkg.stav"] {
        let manifest = dir.0.join(name);
        symlink(&manifest, &copy).unwrap();
        let refusal = store.read(&Reference::Url(url.into())).unwrap_err();
        let cause = copy.metadata().unwrap_err().to_string();
        assert!(refusal.contains(copy.to_str().unwrap()), "{refusal}");
        assert!(refusal.contains(&cause), "{refusal}");
        assert!(!refusal.contains("package manifest"), "{refusal}");
        assert!(!store.is_due(url));
        assert_eq!(store.refresh(url).unwrap_err(), refusal);
        symlink("target", &manifest).unwrap();
        for saved in [false, true] {
            if saved {
                fs::write(dir.0.join("target"), "{\"checked\":0}\nstruct Root {}\n").unwrap();
            }
            let refusal = store.read(&Reference::Url(url.into())).unwrap_err();
            assert!(refusal.contains("package manifest"), "{refusal}");
            assert!(!store.is_due(url));
            assert_eq!(store.refresh(url).unwrap_err(), refusal);
            assert_eq!(fs::read_link(&copy).unwrap(), manifest);
        }
        fs::remove_file(dir.0.join("target")).unwrap();
        fs::remove_file(&manifest).unwrap();
        fs::remove_file(&copy).unwrap();
    }
}
