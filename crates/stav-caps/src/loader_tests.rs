use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{DiskLoader, Looked, ReportingLoader, relative_to_root};

use stav::{Host, ImportRoot, LoadError, Loader, MAX_SOURCE_LEN, MemoryLoader, RelPath, RootSpec};

/// The number that tells the trees of one process apart.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// A directory under `target/` with an import root `root` and an `outside`
/// directory beside it, removed when it drops.
struct Tree {
    base: PathBuf,
}

impl Tree {
    fn new(name: &str) -> Self {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/stav-caps-tests")
            .join(format!(
                "loader-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(base.join("root")).expect("the tree is writable");
        fs::create_dir_all(base.join("outside")).expect("the tree is writable");
        Self { base }
    }

    fn root(&self) -> ImportRoot {
        ImportRoot::new(self.base.join("root"))
    }

    fn write(&self, rel: &str, text: &str) {
        let path = self.base.join(rel);
        fs::write(&path, text).expect("the file is writable");
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

fn read(loader: &DiskLoader, root: &ImportRoot, rel: &str) -> Result<String, LoadError> {
    loader.read(root, &RelPath::new(rel).expect("the path is relative"))
}

#[test]
fn reads_a_file_inside_the_root() {
    let tree = Tree::new("inside");
    tree.write("root/lib.stav", "fn one() -> Int = 1\n");
    let loader = DiskLoader::default();
    let text = read(&loader, &tree.root(), "lib.stav").expect("the file is read");
    assert_eq!(text, "fn one() -> Int = 1\n");
}

#[test]
fn an_open_buffer_is_looked_up_by_the_real_path_of_its_file() {
    let tree = Tree::new("buffer-path");
    tree.write("root/lib.stav", "on disk");
    let real = tree.base.canonicalize().unwrap().join("root/lib.stav");
    let rel = RelPath::new("lib.stav").unwrap();
    for root in [
        tree.root(),
        ImportRoot::new(real.parent().unwrap()),
        ImportRoot::new(tree.base.join("root/.")),
    ] {
        let text = DiskLoader::read_with_buffer(&root, &rel, |path| {
            assert_eq!(path, real);
            Some("in the editor")
        });
        assert_eq!(text.unwrap(), "in the editor");
    }
}

#[cfg(unix)]
#[test]
fn a_fifo_is_no_source_and_does_not_block_the_reader() {
    let tree = Tree::new("fifo");
    let path = tree.base.join("root/pipe.stav");
    let made = std::process::Command::new("mkfifo").arg(&path).status();
    assert!(made.unwrap().success());
    let loader = DiskLoader::default();
    assert_eq!(
        read(&loader, &tree.root(), "pipe.stav"),
        Err(LoadError::NotAFile)
    );
}

#[test]
fn a_file_is_read_up_to_the_limit_of_the_host() {
    let tree = Tree::new("limit");
    let large = format!("let n = 1\n#{}\n", "x".repeat(MAX_SOURCE_LEN));
    tree.write("root/lib.stav", &large);
    tree.write("outside/words.stav", &large);
    let entry = "import \"./lib.stav\" as lib\nimport \"std/words\" as words\n\
                 struct Root { n: Int = lib.n + words.n }\n";
    tree.write("root/main.stav", entry);
    let root = RootSpec::new(
        "Root",
        vec![tree.base.join("root/main.stav")],
        vec![tree.root()],
    );
    let codes = |limit: usize| -> Vec<&str> {
        let mut host = Host::new(DiskLoader {
            std_dir: Some(tree.base.join("outside")),
        });
        host.max_source_len = limit;
        match stav::check(&host, &root) {
            Ok(_) => Vec::new(),
            Err(errors) => errors.iter().map(|e| e.diagnostic.code).collect(),
        }
    };
    assert!(codes(large.len()).is_empty());
    assert_eq!(codes(large.len() - 1), ["E0706", "E0706"]);
    assert_eq!(codes(MAX_SOURCE_LEN), ["E0706", "E0706"]);

    let loader = DiskLoader::default();
    let rel = RelPath::new("lib.stav").unwrap();
    assert_eq!(loader.read(&tree.root(), &rel), Err(LoadError::TooLarge));
    assert_eq!(
        loader.read_within(&tree.root(), &rel, 9),
        Err(LoadError::TooLarge)
    );
}

#[test]
fn a_missing_file_is_not_found() {
    let tree = Tree::new("missing");
    let loader = DiskLoader::default();
    assert!(matches!(
        read(&loader, &tree.root(), "none.stav"),
        Err(LoadError::NotFound)
    ));
}

#[test]
fn case_variants_of_reserved_names_follow_the_stored_spelling() {
    let tree = Tree::new("manifest-case");
    let root = tree.root();
    let loader = DiskLoader::default();
    for (name, variant, diagnostic) in [
        (
            "stav.pkg.stav",
            "STAV.PKG.STAV",
            "cannot be used as program source",
        ),
        ("stav.pkg", "STAV.PKG", "was renamed"),
        ("stav.lock", "STAV.LOCK", "stav fetch"),
        ("stav.lock.stav", "STAV.LOCK.STAV", "package lock"),
    ] {
        let lowercase = root.path().join(name);
        let uppercase = root.path().join(variant);
        fs::write(&uppercase, "ordinary").unwrap();
        assert_eq!(read(&loader, &root, variant).unwrap(), "ordinary");
        if lowercase.exists() {
            assert_eq!(read(&loader, &root, name).unwrap(), "ordinary");
        }
        fs::remove_file(&uppercase).unwrap();
        fs::write(&lowercase, "manifest").unwrap();
        if uppercase.exists() {
            let result = read(&loader, &root, variant);
            assert!(
                matches!(result, Err(LoadError::Other(message)) if message.contains(diagnostic))
            );
        } else {
            assert_eq!(read(&loader, &root, variant), Err(LoadError::NotFound));
            fs::write(&uppercase, "ordinary").unwrap();
            assert_eq!(read(&loader, &root, variant).unwrap(), "ordinary");
            fs::remove_file(&uppercase).unwrap();
            fs::hard_link(&lowercase, &uppercase).unwrap();
            assert_eq!(read(&loader, &root, variant).unwrap(), "manifest");
        }
    }
}

#[cfg(unix)]
#[test]
fn search_only_directory_distinguishes_manifest_and_program_links() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tree = Tree::new("manifest-no-list");
    let root = tree.root();
    let dir = root.path().join("sub");
    fs::create_dir(&dir).unwrap();
    tree.write("root/lib.stav", "ordinary");
    symlink("../lib.stav", dir.join("stav.pkg.stav")).unwrap();
    if dir.join("STAV.PKG.stav").exists() {
        return;
    }
    symlink("../lib.stav", dir.join("STAV.PKG.stav")).unwrap();
    let permissions = dir.metadata().unwrap().permissions();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
    let loader = DiskLoader::default();
    let ordinary = read(&loader, &root, "sub/STAV.PKG.stav");
    let manifest = read(&loader, &root, "sub/stav.pkg.stav");
    fs::set_permissions(&dir, permissions).unwrap();
    assert_eq!(ordinary.unwrap(), "ordinary");
    assert!(
        matches!(manifest, Err(LoadError::Other(message)) if message.contains("package manifest"))
    );
}

#[cfg(unix)]
#[test]
fn manifest_links_preserve_confinement_and_ordinary_missing_file_errors() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new("manifest-link-errors");
    tree.write("outside/stav.pkg", "name = \"outside\"");
    let root = tree.root();
    symlink("../outside/stav.pkg", root.path().join("outside.stav")).unwrap();
    symlink("missing.stav", root.path().join("ordinary.stav")).unwrap();
    let loader = DiskLoader::default();
    assert_eq!(
        read(&loader, &root, "outside.stav"),
        Err(LoadError::OutsideRoot)
    );
    assert_eq!(
        read(&loader, &root, "ordinary.stav"),
        Err(LoadError::NotFound)
    );
}

#[cfg(unix)]
#[test]
fn broken_module_links_confine_manifest_locations_and_directory_links() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new("missing-module-boundary");
    let root = tree.root();
    let base = root.path().canonicalize().unwrap();
    let loader = DiskLoader::default();
    fs::write(base.join("file"), "").unwrap();
    symlink("loop", base.join("loop")).unwrap();
    for (directory, outside, vcs) in [
        ("sub", false, false),
        ("../outside", true, false),
        (".git", false, true),
    ] {
        let directory = base.join(directory);
        fs::create_dir_all(&directory).unwrap();
        let alias = base.join("linked");
        symlink(&directory, &alias).unwrap();
        let missing = RelPath::new("linked/absent/module.stav").unwrap();
        let expected = if outside {
            LoadError::OutsideRoot
        } else if vcs {
            LoadError::Other("a file inside `.git` or `.jj` is never read".to_owned())
        } else {
            LoadError::NotFound
        };
        assert_eq!(loader.read(&root, &missing), Err(expected.clone()));
        assert_eq!(
            DiskLoader::read_with_buffer(&root, &missing, |_| Some("editor source")),
            Err(expected)
        );
        let marker = alias.join("stav.pkg");
        let module = base.join("lib.stav");
        symlink("linked/stav.pkg", &module).unwrap();
        for target in [
            alias.join("missing"),
            alias.join("absent/missing"),
            base.join("missing"),
            base.join("file/child"),
            base.join("loop"),
        ] {
            symlink(&target, &marker).unwrap();
            let rel = RelPath::new("lib.stav").unwrap();
            let cause = module.canonicalize().unwrap_err().to_string();
            for result in [
                loader.read(&root, &rel),
                DiskLoader::read_with_buffer(&root, &rel, |_| Some("editor source")),
            ] {
                if outside {
                    assert_eq!(result, Err(LoadError::OutsideRoot));
                } else if vcs {
                    assert_eq!(
                        result,
                        Err(LoadError::Other(
                            "a file inside `.git` or `.jj` is never read".to_owned()
                        ))
                    );
                } else {
                    assert!(
                        matches!(result, Err(LoadError::Other(message)) if message.contains("was renamed") && message.contains(&cause))
                    );
                }
            }
            fs::remove_file(&marker).unwrap();
        }
        fs::remove_file(module).unwrap();
        fs::remove_file(alias).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn missing_reserved_targets_keep_disk_errors_and_refuse_supplied_source() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new("missing-manifest-targets");
    let root = tree.root();
    let sub = root.path().canonicalize().unwrap().join("sub");
    fs::create_dir(&sub).unwrap();
    let loader = DiskLoader {
        std_dir: Some(sub.clone()),
    };
    for (name, role) in [
        ("stav.pkg", "was renamed to `stav.pkg.stav`"),
        ("stav.pkg.stav", "cannot be used as program source"),
        ("stav.lock.stav", "package lock"),
        ("stav.lock", "stav fetch"),
    ] {
        let marker = sub.join(name);
        let alias = sub.join("alias.stav");
        symlink(name, &alias).unwrap();
        for stored in [false, true] {
            if stored {
                symlink("missing", &marker).unwrap();
            }
            let cause = marker.canonicalize().unwrap_err().to_string();
            for file in [name, "alias.stav"] {
                let rel = RelPath::new(format!("sub/{file}")).unwrap();
                let mut disk = vec![
                    loader.read(&root, &rel),
                    loader.read_label_source(&root, &rel),
                    DiskLoader::read_with_buffer(&root, &rel, |_| None),
                ];
                if let Some(module) = file.strip_suffix(".stav") {
                    disk.push(loader.read_std_module(module).map(|s| s.into_owned()));
                }
                for result in disk {
                    if stored {
                        let Err(LoadError::Other(message)) = result else {
                            panic!("expected a failed lookup through {file}, got {result:?}");
                        };
                        assert!(
                            message.contains(&cause) && message.contains(role),
                            "{message}"
                        );
                        assert!(message.contains(marker.to_str().unwrap()), "{message}");
                    } else {
                        assert_eq!(result, Err(LoadError::NotFound), "{file}");
                    }
                }
                let supplied = DiskLoader::read_with_buffer(&root, &rel, |_| Some("let n = 1"));
                assert!(
                    matches!(supplied, Err(LoadError::Other(ref message)) if message.contains(role)),
                    "{supplied:?}"
                );
            }
        }
        fs::remove_file(alias).unwrap();
        fs::remove_file(marker).unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn long_import_roots_check_the_links_used_to_read_modules() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new("long-import-root");
    let dir = tree.root().path().canonicalize().unwrap();
    fs::create_dir(dir.join("sub")).unwrap();
    fs::write(dir.join("stav.pkg.stav"), "manifest").unwrap();
    fs::write(dir.join("demo.config.stav"), "ordinary").unwrap();
    let alias = "module-alias.stav";
    symlink("stav.pkg.stav", dir.join(alias)).unwrap();
    let mut long = dir.clone();
    while long.join(alias).symlink_metadata().is_ok() {
        long.push("sub/..");
    }
    assert_eq!(long.canonicalize().unwrap(), dir);
    let loader = DiskLoader {
        std_dir: Some(long.clone()),
    };
    let root = ImportRoot::new(long);
    let rel = RelPath::new(alias).unwrap();
    for result in [
        loader.read(&root, &rel),
        loader.read_label_source(&root, &rel),
        DiskLoader::read_with_buffer(&root, &rel, |_| Some("editor source")),
    ] {
        assert!(
            matches!(result, Err(LoadError::Other(reason)) if reason.contains("package manifest"))
        );
    }
    assert!(loader.std_module("module-alias").is_none());
    assert!(loader.is_file(&root, &rel));
    assert_eq!(
        read(&loader, &root, "demo.config.stav").unwrap(),
        "ordinary"
    );
    let rel = RelPath::new("demo.config.stav").unwrap();
    let text = DiskLoader::read_with_buffer(&root, &rel, |path| {
        (path == dir.join("demo.config.stav")).then_some("edit")
    });
    assert_eq!(text.unwrap(), "edit");
}

#[cfg(unix)]
#[test]
fn a_module_link_loop_keeps_its_legacy_rename_guidance() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new("legacy-loop");
    let root = tree.root();
    let sub = root.path().canonicalize().unwrap().join("sub");
    fs::create_dir(&sub).unwrap();
    let legacy = sub.join("stav.pkg");
    symlink("stav.pkg", &legacy).unwrap();
    symlink("stav.pkg", sub.join("alias.stav")).unwrap();
    let cause = legacy.canonicalize().unwrap_err().to_string();
    let rename = format!("`{}` was renamed to `stav.pkg.stav`", legacy.display());
    let rel = RelPath::new("sub/alias.stav").unwrap();
    let loader = DiskLoader::default();
    for result in [
        loader.read(&root, &rel),
        loader.read_label_source(&root, &rel),
        DiskLoader::read_with_buffer(&root, &rel, |_| Some("editor source")),
    ] {
        let Err(LoadError::Other(message)) = result else {
            panic!("expected a read error, got {result:?}");
        };
        assert!(
            message.contains(&cause) && message.contains(&rename),
            "{message}"
        );
    }
}

#[test]
fn a_directory_is_not_a_file() {
    let tree = Tree::new("directory");
    fs::create_dir_all(tree.base.join("root/dir")).expect("the directory is made");
    let loader = DiskLoader::default();
    assert!(matches!(
        read(&loader, &tree.root(), "dir"),
        Err(LoadError::NotAFile)
    ));
}

#[test]
fn a_file_that_is_not_utf8_is_an_error() {
    let tree = Tree::new("utf8");
    fs::write(tree.base.join("root/lib.stav"), [0xff, 0xfe]).expect("the file is writable");
    let loader = DiskLoader::default();
    assert!(matches!(
        read(&loader, &tree.root(), "lib.stav"),
        Err(LoadError::Other(_))
    ));
}

#[cfg(unix)]
#[test]
fn a_link_that_leaves_the_root_is_refused() {
    let tree = Tree::new("link");
    tree.write("outside/secret.stav", "let secret = 1\n");
    std::os::unix::fs::symlink(
        tree.base.join("outside/secret.stav"),
        tree.base.join("root/lib.stav"),
    )
    .expect("the link is made");
    let loader = DiskLoader::default();
    assert!(matches!(
        read(&loader, &tree.root(), "lib.stav"),
        Err(LoadError::OutsideRoot)
    ));
}

#[cfg(unix)]
#[test]
fn a_file_inside_version_control_data_is_refused() {
    let tree = Tree::new("vcs");
    fs::create_dir_all(tree.base.join("root/.git")).expect("the tree is writable");
    fs::create_dir_all(tree.base.join("root/.jj/repo")).expect("the tree is writable");
    tree.write("root/.git/config", "token = 1\n");
    tree.write("root/.jj/repo/store.stav", "let x = 1\n");
    std::os::unix::fs::symlink(
        tree.base.join("root/.git/config"),
        tree.base.join("root/lib.stav"),
    )
    .expect("the link is made");
    let loader = DiskLoader::default();
    for rel in ["lib.stav", ".jj/repo/store.stav"] {
        assert!(
            matches!(read(&loader, &tree.root(), rel), Err(LoadError::Other(_))),
            "{rel}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_a_file_inside_the_root_is_read() {
    let tree = Tree::new("link-inside");
    tree.write("root/real.stav", "let real = 1\n");
    std::os::unix::fs::symlink(
        tree.base.join("root/real.stav"),
        tree.base.join("root/alias.stav"),
    )
    .expect("the link is made");
    let loader = DiskLoader::default();
    assert_eq!(
        read(&loader, &tree.root(), "alias.stav").expect("the file is read"),
        "let real = 1\n"
    );
}

#[cfg(unix)]
#[test]
fn disk_links_compare_root_spellings_even_without_a_directory_listing() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tree = Tree::new("root-spelling");
    let base = tree.base.canonicalize().unwrap();
    let root = ImportRoot::new(base.join("root"));
    let alternate = base.join("ROOT");
    let same = alternate.is_dir();
    if !same {
        fs::create_dir(&alternate).unwrap();
    }
    fs::write(alternate.join("lib.stav"), "source").unwrap();
    symlink(alternate.join("lib.stav"), root.path().join("alias.stav")).unwrap();
    let alias = RelPath::new("alias.stav").unwrap();
    let permissions = base.metadata().unwrap().permissions();
    for mode in [0o755, 0o111] {
        fs::set_permissions(&base, fs::Permissions::from_mode(mode)).unwrap();
        let read = DiskLoader::default().read(&root, &alias);
        let metadata = DiskLoader::metadata(&root, Some(&alias)).map(|m| m.is_file());
        let same_dir = relative_to_root(&alternate, root.path());
        let stored = relative_to_root(&alternate.join("LIB.STAV"), root.path());
        fs::set_permissions(&base, permissions.clone()).unwrap();
        if same {
            assert_eq!(read.as_deref(), Ok("source"));
            assert_eq!(metadata, Ok(true));
            assert_eq!(same_dir.unwrap(), Path::new(""));
            assert_eq!(stored.unwrap(), Path::new("lib.stav"));
        } else {
            assert_eq!(read, Err(LoadError::OutsideRoot));
            assert_eq!(metadata, Err(LoadError::OutsideRoot));
            assert_eq!(same_dir, Err(LoadError::OutsideRoot));
        }
    }
    assert_eq!(
        relative_to_root(root.path(), root.path()).unwrap(),
        Path::new("")
    );
}

#[cfg(unix)]
#[test]
fn search_only_root_lookups_follow_the_filesystems_spelling_rules() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tree = Tree::new("root-aliases");
    let base = tree.base.canonicalize().unwrap();
    fs::create_dir(base.join("caf\u{e9}")).unwrap();
    symlink("root", base.join("link")).unwrap();
    for (name, alternate) in [("caf\u{e9}", "cafe\u{301}"), ("link", "LINK")] {
        let root = base.join(name);
        let alternate = base.join(alternate);
        let aliases = alternate.is_dir();
        if !aliases {
            symlink(&root, &alternate).unwrap();
        }
        let permissions = base.metadata().unwrap().permissions();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o111)).unwrap();
        let relative = relative_to_root(&alternate.join("module.stav"), &root);
        fs::set_permissions(&base, permissions).unwrap();
        let expected = if aliases {
            Ok(PathBuf::from("module.stav"))
        } else {
            Err(LoadError::OutsideRoot)
        };
        assert_eq!(relative, expected, "{name}");
    }
}

#[cfg(unix)]
#[test]
fn distinct_directory_symlink_names_stay_outside_the_selected_root() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tree = Tree::new("root-link-identity");
    let base = tree.base.canonicalize().unwrap();
    let root = base.join("first");
    let hard_link = base.join("second");
    let distinct = base.join("third");
    symlink("root", &root).unwrap();
    fs::hard_link(&root, &hard_link).unwrap();
    symlink("root", &distinct).unwrap();
    let upper = base.join("FIRST");
    let case_alias = upper.is_dir();
    if !case_alias {
        fs::hard_link(&root, &upper).unwrap();
    }
    let manifest = Path::new("stav.pkg.stav");
    fs::write(root.join(manifest), "").unwrap();
    let permissions = base.metadata().unwrap().permissions();
    for mode in [0o755, 0o111] {
        fs::set_permissions(&base, fs::Permissions::from_mode(mode)).unwrap();
        let direct = relative_to_root(&root.join(manifest), &root);
        let linked = relative_to_root(&hard_link.join(manifest), &root);
        let separate = relative_to_root(&distinct.join(manifest), &root);
        let alternate = relative_to_root(&upper.join(manifest), &root);
        fs::set_permissions(&base, permissions.clone()).unwrap();
        assert_eq!(direct.unwrap(), manifest, "mode {mode:o}");
        assert_eq!(linked, Err(LoadError::OutsideRoot), "mode {mode:o}");
        assert_eq!(separate, Err(LoadError::OutsideRoot), "mode {mode:o}");
        let expected = if case_alias {
            Ok(manifest.to_owned())
        } else {
            Err(LoadError::OutsideRoot)
        };
        assert_eq!(alternate, expected, "mode {mode:o}");
    }
}

#[cfg(unix)]
#[test]
fn requested_vcs_paths_cannot_link_back_to_program_sources() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tree = Tree::new("vcs-link");
    tree.write("root/module.stav", "ordinary");
    let root = tree.root();
    for name in [".git", ".jj"] {
        symlink(".", root.path().join(name)).unwrap();
        let rel = RelPath::new(format!("{name}/module.stav")).unwrap();
        let error = LoadError::Other("a file inside `.git` or `.jj` is never read".to_owned());
        assert_eq!(DiskLoader::default().read(&root, &rel), Err(error.clone()));
        assert_eq!(DiskLoader::metadata(&root, Some(&rel)).unwrap_err(), error);
        let alternate = name.to_ascii_uppercase();
        let same = root.path().join(&alternate).exists();
        if !same {
            fs::create_dir(root.path().join(&alternate)).unwrap();
            fs::write(root.path().join(&alternate).join("module.stav"), "source").unwrap();
        }
        let permissions = root.path().metadata().unwrap().permissions();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o111)).unwrap();
        let result = read(
            &DiskLoader::default(),
            &root,
            &format!("{alternate}/module.stav"),
        );
        fs::set_permissions(root.path(), permissions).unwrap();
        if same {
            assert_eq!(result, Err(error));
        } else {
            assert_eq!(result.as_deref(), Ok("source"));
        }
    }
}

#[cfg(unix)]
#[test]
fn standard_modules_reject_both_names_of_a_manifest_symlink() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new("std-manifest");
    tree.write("root/lib.stav", "let n = 1");
    fs::create_dir(tree.base.join("root/sub")).unwrap();
    symlink("../lib.stav", tree.base.join("root/sub/stav.pkg.stav")).unwrap();
    let dir = tree.base.join("root");
    symlink("sub/stav.pkg.stav", dir.join("alias.stav")).unwrap();
    symlink("lib.stav", dir.join("stav.pkg.stav")).unwrap();
    symlink("lib.stav", dir.join("stav.pkg")).unwrap();
    symlink("stav.pkg", dir.join("old.stav")).unwrap();
    tree.write("outside/stav.pkg.stav", "outside");
    symlink("../outside/stav.pkg.stav", dir.join("outside.stav")).unwrap();
    symlink("lib.stav", dir.join("demo.config.stav")).unwrap();
    let loader = DiskLoader { std_dir: Some(dir) };
    assert!(loader.std_module("alias").is_none());
    assert!(loader.std_module("stav.pkg").is_none());
    for (module, manifest) in [
        ("stav.pkg", "stav.pkg.stav"),
        ("alias", "stav.pkg.stav"),
        ("old", "stav.pkg"),
    ] {
        let Err(LoadError::Other(reason)) = loader.read_std_module(module) else {
            panic!("expected a manifest refusal for std/{module}");
        };
        assert!(reason.contains(&format!("{manifest}`")), "{reason}");
        assert_eq!(reason.contains("was renamed"), module == "old", "{reason}");
    }
    assert_eq!(
        loader.read_std_module("outside"),
        Err(LoadError::OutsideRoot)
    );
    assert_eq!(
        loader.std_module("demo.config").as_deref(),
        Some("let n = 1")
    );
}

#[test]
fn a_standard_module_is_served_from_its_directory() {
    let tree = Tree::new("std");
    fs::create_dir_all(tree.base.join("outside/std")).expect("the directory is made");
    tree.write("outside/std/strings.stav", "fn empty() -> Str = \"\"\n");
    let loader = DiskLoader {
        std_dir: Some(tree.base.join("outside/std")),
    };
    assert_eq!(
        loader
            .std_module("strings")
            .expect("the module is served")
            .as_ref(),
        "fn empty() -> Str = \"\"\n"
    );
    assert!(loader.std_module("none").is_none());
    assert_eq!(loader.read_std_module("none"), Err(LoadError::NotFound));
    assert_eq!(loader.read_std_module("stav.pkg"), Err(LoadError::NotFound));
    let without = DiskLoader::default();
    assert!(without.std_module("strings").is_none());
}

#[test]
fn a_root_that_does_not_exist_is_not_found() {
    let loader = DiskLoader::default();
    let root = ImportRoot::new(Path::new("no-such-directory-for-the-loader-tests"));
    assert!(matches!(
        read(&loader, &root, "lib.stav"),
        Err(LoadError::NotFound)
    ));
}

fn list(
    loader: &DiskLoader,
    root: &ImportRoot,
    dir: Option<&str>,
) -> Result<Vec<String>, LoadError> {
    let dir = dir.map(|d| RelPath::new(d).expect("the path is relative"));
    loader.list(root, dir.as_ref())
}

#[test]
fn lists_a_directory_and_the_root_in_order() {
    let tree = Tree::new("list");
    fs::create_dir_all(tree.base.join("root/packages/b")).expect("the tree is writable");
    fs::create_dir_all(tree.base.join("root/packages/a")).expect("the tree is writable");
    tree.write("root/packages/c.stav", "");
    let loader = DiskLoader::default();
    assert_eq!(
        list(&loader, &tree.root(), Some("packages")).expect("the directory is listed"),
        ["a", "b", "c.stav"]
    );
    assert_eq!(
        list(&loader, &tree.root(), None).expect("the root is listed"),
        ["packages"]
    );
}

#[test]
fn listing_a_missing_directory_or_a_file_fails() {
    let tree = Tree::new("list-missing");
    tree.write("root/lib.stav", "");
    let loader = DiskLoader::default();
    assert_eq!(
        list(&loader, &tree.root(), Some("nope")),
        Err(LoadError::NotFound)
    );
    assert!(matches!(
        list(&loader, &tree.root(), Some("lib.stav")),
        Err(LoadError::Other(_))
    ));
}

#[cfg(unix)]
#[test]
fn a_link_to_a_directory_outside_the_root_is_not_listed() {
    let tree = Tree::new("list-outside");
    std::os::unix::fs::symlink(tree.base.join("outside"), tree.base.join("root/out"))
        .expect("the link is created");
    let loader = DiskLoader::default();
    assert_eq!(
        list(&loader, &tree.root(), Some("out")),
        Err(LoadError::OutsideRoot)
    );
}

#[test]
fn a_directory_inside_git_is_not_listed() {
    let tree = Tree::new("list-git");
    fs::create_dir_all(tree.base.join("root/.git/refs")).expect("the tree is writable");
    let loader = DiskLoader::default();
    assert!(matches!(
        list(&loader, &tree.root(), Some(".git")),
        Err(LoadError::Other(_))
    ));
}

#[test]
fn interface_paths_match_regular_package_manifests() {
    let tree = Tree::new("manifest-markers");
    let dir = tree.base.join("root/packages");
    fs::create_dir_all(dir.join("found")).unwrap();
    fs::write(dir.join("found/stav.pkg.stav"), [0xff]).unwrap();
    fs::create_dir_all(dir.join("directory/stav.pkg.stav")).unwrap();
    fs::create_dir_all(dir.join("missing")).unwrap();
    #[cfg(unix)]
    {
        tree.write("outside/stav.pkg.stav", "");
        std::os::unix::fs::symlink(tree.base.join("outside"), dir.join("outside")).unwrap();
    }
    let interface = "#! interface 1 stav 1\n#! root Config\n#! symbol Person person words strings complete\n#! values-from Person paths ../packages/*/stav.pkg.stav\n\nstruct Config {}\n";
    let (host, _) = stav::Host::from_interface_at(
        "host.stav",
        interface,
        DiskLoader::default(),
        &tree.root(),
        &RelPath::new("interface/host.stav").unwrap(),
    )
    .unwrap();
    assert_eq!(host.symbols[0].values, ["found"]);
    assert!(
        read(
            &DiskLoader::default(),
            &tree.root(),
            "packages/found/stav.pkg.stav"
        )
        .is_err()
    );
}

#[cfg(unix)]
#[test]
fn path_markers_can_link_to_a_manifest_without_loading_it() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new("linked-markers");
    let dir = tree.base.join("root/packages");
    for name in [
        "linked",
        "legacy",
        "binary",
        "dangling",
        "outside",
        "directory",
    ] {
        fs::create_dir_all(dir.join(name)).unwrap();
    }
    tree.write("root/packages/linked/stav.pkg.stav", "name = \"pkg\"");
    fs::write(dir.join("binary/marker"), [0xff]).unwrap();
    tree.write("outside/stav.pkg.stav", "");
    symlink("stav.pkg.stav", dir.join("linked/marker")).unwrap();
    tree.write("root/packages/legacy/stav.pkg", "name = \"pkg\"");
    symlink("stav.pkg", dir.join("legacy/marker")).unwrap();
    symlink("missing", dir.join("dangling/marker")).unwrap();
    symlink(
        tree.base.join("outside/stav.pkg.stav"),
        dir.join("outside/marker"),
    )
    .unwrap();
    fs::create_dir(dir.join("directory/marker")).unwrap();
    let interface = "#! interface 1 stav 1\n#! root Config\n#! symbol Pkg pkg words strings complete\n#! values-from Pkg paths packages/*/marker\n\nstruct Config {}\n";
    let (host, _) = stav::Host::from_interface_at(
        "host.stav",
        interface,
        DiskLoader::default(),
        &tree.root(),
        &RelPath::new("host.stav").unwrap(),
    )
    .unwrap();
    assert_eq!(host.symbols[0].values, ["binary", "legacy", "linked"]);
    for marker in ["packages/legacy/marker", "packages/linked/marker"] {
        assert!(read(&DiskLoader::default(), &tree.root(), marker).is_err());
    }
}

#[cfg(unix)]
#[test]
fn mixed_document_links_select_the_first_current_or_explicit_legacy_name() {
    use stav::packages::{manifest_path, reserved_path, reserved_path_on_disk};
    use std::os::unix::fs::symlink;

    let tree = Tree::new("mixed-documents");
    let root = tree.root();
    let dir = root.path();
    for (name, target) in [
        ("program.stav", "stav.lock"),
        ("stav.lock", "stav.pkg"),
        ("stav.pkg", "stav.lock.stav"),
    ] {
        symlink(target, dir.join(name)).unwrap();
    }
    let alias = dir.join("program.stav");
    assert_eq!(
        reserved_path_on_disk(&alias).unwrap(),
        Some(dir.join("stav.lock"))
    );
    assert_eq!(
        reserved_path(&alias).unwrap(),
        Some(dir.join("stav.lock.stav"))
    );
    symlink("stav.pkg.stav", dir.join("stav.lock.stav")).unwrap();
    tree.write("root/stav.pkg.stav", "");
    assert_eq!(
        reserved_path_on_disk(&alias).unwrap(),
        Some(dir.join("stav.lock.stav"))
    );
    assert_eq!(
        manifest_path(&alias).unwrap(),
        Some(dir.join("stav.pkg.stav"))
    );
    for name in ["stav.lock", "stav.pkg", "stav.lock.stav", "stav.pkg.stav"] {
        assert_eq!(
            reserved_path(&dir.join(name)).unwrap(),
            Some(dir.join(name))
        );
    }
}

#[cfg(unix)]
#[test]
fn lock_links_preserve_confinement_errors_for_modules_and_labels() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new("lock-confinement");
    let root = tree.root();
    tree.write("outside/stav.lock.stav", "");
    fs::create_dir(root.path().join(".git")).unwrap();
    tree.write("root/.git/stav.lock", "");
    let loader = DiskLoader {
        std_dir: Some(root.path().to_owned()),
    };
    for (name, target) in [
        ("outside", "../outside/stav.lock.stav"),
        ("hidden", ".git/stav.lock"),
    ] {
        let file = format!("{name}.stav");
        symlink(target, root.path().join(&file)).unwrap();
        let rel = RelPath::new(&file).unwrap();
        for result in [
            loader.read(&root, &rel),
            loader.read_label_source(&root, &rel),
            loader.read_std_module(name).map(|s| s.into_owned()),
            DiskLoader::read_with_buffer(&root, &rel, |_| Some("let x = 1")),
        ] {
            if name == "outside" {
                assert_eq!(result, Err(LoadError::OutsideRoot));
            } else {
                assert!(
                    matches!(result, Err(LoadError::Other(ref reason)) if reason.contains(".git")),
                    "{result:?}"
                );
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn ambiguous_lock_spellings_refuse_source_and_keep_legacy_migration_advice() {
    use stav::packages::{reserved_path, reserved_path_on_disk};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tree = Tree::new("ambiguous-lock");
    let root = tree.root();
    let sub = root.path().join("sub");
    fs::create_dir(&sub).unwrap();
    let name = "stav.lock.stav";
    let exact = sub.join(name);
    let upper = sub.join(name.to_ascii_uppercase());
    fs::write(&exact, "let x = 1").unwrap();
    if upper.exists() {
        for index in 0..16 {
            fs::hard_link(&exact, sub.join(format!("other-{index}"))).unwrap();
        }
    } else {
        fs::hard_link(&exact, &upper).unwrap();
        for (index, byte) in name.bytes().enumerate() {
            if byte.is_ascii_lowercase() {
                let mut variant = name.to_owned();
                variant[index..=index].make_ascii_uppercase();
                fs::hard_link(&exact, sub.join(variant)).unwrap();
            }
        }
    }
    let alias = root.path().join("program.stav");
    symlink("stav.lock", &alias).unwrap();
    symlink("sub/STAV.LOCK.STAV", root.path().join("stav.lock")).unwrap();
    let permissions = sub.metadata().unwrap().permissions();
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o111)).unwrap();
    let denied = fs::read_dir(&sub).is_err();
    let roles = [reserved_path(&alias), reserved_path_on_disk(&alias)];
    let module = read(&DiskLoader::default(), &root, "program.stav");
    fs::set_permissions(&sub, permissions).unwrap();
    if denied {
        for message in roles.map(|result| result.unwrap_err().to_string()) {
            for detail in [
                "ambiguous lock spelling",
                "allow directory listing",
                "stav fetch",
                "stav.lock.stav",
            ] {
                assert!(message.contains(detail), "{message}");
            }
        }
        assert!(
            matches!(module, Err(LoadError::Other(message)) if message.contains("ambiguous lock spelling"))
        );
    }
}

/// A loader that writes down its calls.
struct Noting(Rc<RefCell<Vec<String>>>);

impl Noting {
    fn note(&self, call: &str) {
        self.0.borrow_mut().push(call.to_owned());
    }
}

impl Loader for Noting {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.note(&format!("std_module {name}"));
        None
    }

    fn read_std_module(&self, name: &str) -> Result<Cow<'static, str>, LoadError> {
        self.note(&format!("read_std_module {name}"));
        Err(LoadError::NotFound)
    }

    fn read(&self, _: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.note(&format!("read {rel}"));
        Err(LoadError::NotFound)
    }

    fn read_within(
        &self,
        _: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        self.note(&format!("read_within {rel} {max_len}"));
        Err(LoadError::TooLarge)
    }

    fn read_std_module_within(
        &self,
        name: &str,
        max_len: usize,
    ) -> Result<Cow<'static, str>, LoadError> {
        self.note(&format!("read_std_module_within {name} {max_len}"));
        Err(LoadError::TooLarge)
    }

    fn read_label_source(&self, _: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.note(&format!("read_label_source {rel}"));
        Err(LoadError::NotFound)
    }

    fn read_label_source_within(
        &self,
        _: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        self.note(&format!("read_label_source_within {rel} {max_len}"));
        Err(LoadError::TooLarge)
    }

    fn before_package_file(&self, path: &Path) {
        self.note(&format!("before_package_file {}", path.display()));
    }

    fn is_file(&self, _: &ImportRoot, rel: &RelPath) -> bool {
        self.note(&format!("is_file {rel}"));
        true
    }

    fn std_names(&self) -> Vec<String> {
        vec!["units".to_owned()]
    }

    fn list(&self, _: &ImportRoot, _: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        self.note("list");
        Ok(vec!["a".to_owned()])
    }
}

#[test]
fn a_path_is_reported_before_the_same_method_looks_at_it() {
    let notes = Rc::new(RefCell::new(Vec::new()));
    let reported = Rc::clone(&notes);
    let loader = ReportingLoader::new(
        Noting(Rc::clone(&notes)),
        Some("std".into()),
        move |looked: Looked<'_>| {
            let text = match looked {
                Looked::File(path) => format!("file {}", path.display()),
                Looked::Directory(path) => format!("directory {}", path.display()),
            };
            reported.borrow_mut().push(text);
        },
    );
    let (root, here) = (ImportRoot::new("app"), ImportRoot::new(""));
    let rel = RelPath::new("a/b.stav").expect("a relative path");
    let dir = RelPath::new("a").expect("a relative path");
    assert_eq!(loader.std_module("m"), None);
    assert_eq!(loader.read_std_module("m"), Err(LoadError::NotFound));
    assert_eq!(
        loader.read_std_module_within("m", 7),
        Err(LoadError::TooLarge)
    );
    assert_eq!(loader.read(&root, &rel), Err(LoadError::NotFound));
    assert_eq!(loader.read_within(&root, &rel, 7), Err(LoadError::TooLarge));
    assert_eq!(
        loader.read_label_source(&root, &rel),
        Err(LoadError::NotFound)
    );
    let label = loader.read_label_source_within(&root, &rel, 7);
    assert_eq!(label, Err(LoadError::TooLarge));
    loader.before_package_file(Path::new("cache/p.stav"));
    assert!(loader.is_file(&root, &rel));
    assert_eq!(loader.std_names(), ["units"]);
    for (root, dir) in [(&root, Some(&dir)), (&root, None), (&here, None)] {
        assert_eq!(loader.list(root, dir), Ok(vec!["a".to_owned()]));
    }
    assert_eq!(
        *notes.borrow(),
        [
            "file std/m.stav",
            "std_module m",
            "file std/m.stav",
            "read_std_module m",
            "file std/m.stav",
            "read_std_module_within m 7",
            "file app/a/b.stav",
            "read a/b.stav",
            "file app/a/b.stav",
            "read_within a/b.stav 7",
            "file app/a/b.stav",
            "read_label_source a/b.stav",
            "file app/a/b.stav",
            "read_label_source_within a/b.stav 7",
            "file cache/p.stav",
            "before_package_file cache/p.stav",
            "file app/a/b.stav",
            "is_file a/b.stav",
            "directory app/a",
            "list",
            "directory app",
            "list",
            "directory .",
            "list",
        ]
    );
}

#[test]
fn a_check_that_fails_reports_the_broken_and_the_missing_file() {
    let main = "import \"./broken.stav\" as broken\nimport \"./missing.stav\" as missing\nstruct Root {}\n";
    let paths = Rc::new(RefCell::new(BTreeSet::new()));
    let seen = Rc::clone(&paths);
    let host = Host::new(ReportingLoader::new(
        MemoryLoader::new()
            .with_file("app/main.stav", main)
            .with_file("app/broken.stav", "let = 1\n"),
        None,
        move |looked: Looked<'_>| {
            if let Looked::File(path) = looked {
                seen.borrow_mut().insert(path.display().to_string());
            }
        },
    ));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    stav::check(&host, &root).expect_err("the program does not check");
    let expected = ["app/broken.stav", "app/main.stav", "app/missing.stav"];
    assert!(paths.borrow().iter().eq(expected), "{:?}", paths.borrow());
}

#[test]
fn an_interface_reports_the_directory_whose_names_it_reads() {
    let paths = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&paths);
    let loader = ReportingLoader::new(
        MemoryLoader::new().with_file("repo/packages/tar/package.stav", ""),
        None,
        move |looked: Looked<'_>| {
            if let Looked::Directory(path) = looked {
                seen.borrow_mut().push(path.to_owned());
            }
        },
    );
    let interface = "#! interface 1 stav 0.1.0\n#! root Config\n#! symbol Key key words\n\
                     #! values-from Key paths ../packages/*/package.stav\n\nstruct Config {}\n";
    let path = RelPath::new("interface/config.stav").expect("a relative path");
    let root = ImportRoot::new("repo");
    let (host, _) = Host::from_interface_at("config.stav", interface, loader, &root, &path)
        .expect("the interface is read");
    assert_eq!(host.symbols[0].values, ["tar"]);
    assert_eq!(*paths.borrow(), [Path::new("repo/packages")]);
}
