//! The packages a root imports: `pkg/<name>`, locked mode and the cache.

use std::fs;
use std::path::{Path, PathBuf};

use stav::{
    Checked, Diagnostics, Host, HostModule, ImportRoot, Limits, Lock, LockEntry, MemoryLoader,
    PackageError, Packages, RootSpec, check,
};

const A_URL: &str = "https://e.com/a.tar.gz";
const B_URL: &str = "https://e.com/b.tar.gz";
const A_HASH: &str = "b3:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const B_HASH: &str = "b3:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// The name of the tree of `hash` in the cache.
fn tree(hash: &str) -> String {
    format!("b3-{}", &hash[3..])
}

/// A project with a manifest, a lock and a cache, in a temporary directory.
struct Fixture {
    dir: PathBuf,
    cache: PathBuf,
    files: Vec<(String, String)>,
    host_modules: Vec<HostModule>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("packages")
            .join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let project = dir.join("project");
        fs::create_dir_all(&project).expect("the project directory is writable");
        let cache = dir.join("cache");
        fs::create_dir_all(&cache).expect("the cache directory is writable");
        Self {
            dir,
            cache,
            files: Vec::new(),
            host_modules: Vec::new(),
        }
    }

    fn project(&self) -> PathBuf {
        self.dir.join("project")
    }

    fn manifest(self, deps: &[(&str, &str)]) -> Self {
        let mut text = String::from("name = \"root\"\nversion = \"1.0.0\"\n");
        for (name, url) in deps {
            text.push_str(&format!("deps.{name}.url = \"{url}\"\n"));
        }
        fs::write(self.project().join("stav.pkg.stav"), text).expect("the manifest is written");
        self
    }

    /// Writes `text` as the manifest of the root.
    fn manifest_text(self, text: &str) -> Self {
        fs::write(self.project().join("stav.pkg.stav"), text).expect("the manifest is written");
        self
    }

    /// Writes `text` as the lock.
    fn lock_text(self, text: &str) -> Self {
        fs::write(self.project().join(stav::lock::FILE_NAME), text).expect("the lock is written");
        self
    }

    /// Writes the package `name` into the directory `name` beside the
    /// project, reached from the project as `../name`, with its manifest
    /// `deps` as `(name, url)` and its `files`.
    fn local(self, name: &str, deps: &[(&str, &str)], files: &[(&str, &str)]) -> Self {
        let tree = self.dir.join(name);
        let mut manifest = format!("name = \"{name}\"\nversion = \"1.0.0\"\n");
        for (dep, url) in deps {
            manifest.push_str(&format!("deps.{dep}.url = \"{url}\"\n"));
        }
        for (path, text) in [("stav.pkg.stav", manifest.as_str())]
            .iter()
            .chain(files.iter())
        {
            let target = tree.join(path);
            fs::create_dir_all(target.parent().expect("a parent")).expect("the tree is writable");
            fs::write(target, text).expect("the file is written");
        }
        self
    }

    /// Writes the lock with `entries` as `(name, version, url, hash)`.
    fn lock(self, entries: &[(&str, &str, &str, &str)]) -> Self {
        let mut lock = Lock::new();
        for &(name, version, url, hash) in entries {
            lock.packages.insert(
                name.to_owned(),
                LockEntry::Url {
                    version: version.to_owned(),
                    url: url.to_owned(),
                    hash: hash.to_owned(),
                },
            );
        }
        self.lock_text(&lock.to_stav().expect("the lock renders"))
    }

    /// Writes the package `name` with the tree `hash`, with its manifest
    /// `deps` as `(name, url)` and its `files`.
    fn package(
        self,
        name: &str,
        hash: &str,
        deps: &[(&str, &str)],
        files: &[(&str, &str)],
    ) -> Self {
        let tree = self
            .cache
            .join(format!("b3-{}", hash.strip_prefix("b3:").unwrap_or(hash)));
        let mut manifest = format!("name = \"{name}\"\nversion = \"1.0.0\"\n");
        for (dep, url) in deps {
            manifest.push_str(&format!("deps.{dep}.url = \"{url}\"\n"));
        }
        for (path, text) in [("stav.pkg.stav", manifest.as_str())]
            .iter()
            .chain(files.iter())
        {
            let target = tree.join(path);
            fs::create_dir_all(target.parent().expect("a parent")).expect("the tree is writable");
            fs::write(target, text).expect("the file is written");
        }
        self
    }

    fn file(mut self, path: &str, text: &str) -> Self {
        self.files.push((path.to_owned(), text.to_owned()));
        self
    }

    fn packages(&self) -> Result<Packages, PackageError> {
        Packages::from_lock(self.project(), &self.cache)
    }

    fn host(&self) -> Host {
        let mut loader = MemoryLoader::new();
        for (path, text) in &self.files {
            loader = loader.with_file(self.project().join(path), text);
        }
        let mut host = Host::new(loader);
        host.host_modules = self.host_modules.clone();
        host
    }

    fn root(&self, profile: stav::Profile) -> RootSpec {
        let mut root = RootSpec::new(
            "Root",
            vec![self.project().join("main.stav")],
            vec![ImportRoot::new(self.project())],
        );
        root.profile = profile;
        root.packages = Some(self.packages().expect("the packages load"));
        root
    }

    /// Checks the program, or renders its diagnostics.
    fn run(&self, profile: stav::Profile) -> Result<Checked, String> {
        let root = self.root(profile);
        match check(&self.host(), &root) {
            Ok(checked) => Ok(checked),
            Err(diagnostics) => Err(render(&diagnostics)),
        }
    }

    fn errors(&self) -> String {
        self.run(stav::Profile::Config)
            .expect_err("the program does not check")
    }
}

fn render(diagnostics: &Diagnostics) -> String {
    let mut out = String::new();
    for item in diagnostics.iter() {
        let d = &item.diagnostic;
        out.push_str(&format!("{}: {}\n", d.code, d.message));
        for label in &d.labels {
            out.push_str(&format!("  label: {}\n", label.message));
        }
        for note in &d.notes {
            out.push_str(&format!("  note: {note}\n"));
        }
        if let Some(help) = &d.help {
            out.push_str(&format!("  help: {help}\n"));
        }
    }
    out
}

const USES_TWICE: &str = "import \"pkg/a\" as a\n\nstruct Root {\n  x: Int = a.twice(2)\n}\n";

fn twice() -> &'static str {
    "fn twice(n: Int) -> Int = n * 2\n"
}

#[test]
fn a_root_imports_a_locked_package() {
    let fixture = Fixture::new("import")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())])
        .file("main.stav", USES_TWICE);
    let checked = fixture
        .run(stav::Profile::Config)
        .expect("the program checks");
    let evaluated = checked
        .eval(&Limits::default())
        .expect("the program evaluates");
    assert_eq!(json(&evaluated), "{\n  \"x\": 4\n}\n");
}

#[test]
fn the_files_of_a_package_keep_their_size_limit_whatever_the_host_sets() {
    let checked = |module: &str, limit: usize| {
        let fixture = Fixture::new("size-limit")
            .manifest(&[("a", A_URL)])
            .lock(&[("a", "1.0.0", A_URL, A_HASH)])
            .package("a", A_HASH, &[], &[("lib.stav", module)])
            .file("main.stav", USES_TWICE);
        let mut host = fixture.host();
        host.max_source_len = limit;
        check(&host, &fixture.root(stav::Profile::Config)).map_err(|errors| render(&errors))
    };
    let module = format!("{}#{}\n", twice(), "x".repeat(USES_TWICE.len()));
    checked(&module, USES_TWICE.len()).expect("the limit of the host is for its own files");
    let module = format!("{}#{}\n", twice(), "x".repeat(stav::MAX_SOURCE_LEN));
    assert_eq!(
        checked(&module, usize::MAX).unwrap_err(),
        "E0706: `pkg/a/lib.stav` is larger than 4 MiB\n  help: split the file\n"
    );
}

#[test]
fn manifests_are_reserved_in_roots_imports_and_includes() {
    let host = Host::new(MemoryLoader::new().with_file("app/stav.pkg.stav", "struct Root {}\n"));
    let mut root = RootSpec::new(
        "Root",
        vec!["app/stav.pkg.stav".into()],
        vec![ImportRoot::new("app")],
    );
    for selected in ["app/stav.pkg.stav", "editor/alias.stav"] {
        if selected != "app/stav.pkg.stav" {
            root.entry_display_paths
                .insert(root.entries[0].clone(), selected.into());
        }
        let errors = check(&host, &root).unwrap_err();
        let items: Vec<_> = errors.iter().collect();
        assert_eq!(items.len(), 1, "{errors}");
        assert_eq!(items[0].file, None);
        assert_eq!(items[0].diagnostic.code, "E0704");
        let message = &items[0].diagnostic.message;
        assert!(message.contains(&format!("`{selected}`")), "{message}");
        assert!(message.contains("package manifest"), "{message}");
        assert!(message.contains("stav.pkg.stav"), "{message}");
    }

    for statement in [
        "import \"./stav.pkg.stav\" as data",
        "include \"./stav.pkg.stav\"",
    ] {
        let fixture = Fixture::new("reserved_manifest")
            .manifest(&[("a", A_URL)])
            .lock(&[("a", "1.0.0", A_URL, A_HASH)])
            .package("a", A_HASH, &[], &[])
            .file("main.stav", &format!("{statement}\nstruct Root {{}}\n"));
        let errors = fixture.errors();
        assert!(
            errors.contains("E0704")
                && errors.contains("package manifest")
                && errors.contains("`./stav.pkg.stav`"),
            "{errors}"
        );
    }
}

#[test]
fn package_manifest_imports_point_to_program_modules() {
    for path in [
        "pkg/a/stav.pkg.stav",
        "pkg/a/nested/stav.pkg.stav",
        "pkg/a/stav.pkg",
        "pkg/a/nested/stav.pkg",
    ] {
        let literal = format!("\"{path}\"");
        let source = format!("import {literal} as data\nstruct Root {{}}\n");
        let fixture = Fixture::new("package_manifest_import")
            .manifest(&[("a", A_URL)])
            .lock(&[("a", "1.0.0", A_URL, A_HASH)])
            .package("a", A_HASH, &[], &[])
            .file("main.stav", &source);
        let errors = check(&fixture.host(), &fixture.root(stav::Profile::Config))
            .expect_err("a manifest cannot be imported");
        let items: Vec<_> = errors.iter().collect();
        assert_eq!(items.len(), 1, "{errors}");
        let error = &items[0].diagnostic;
        assert_eq!(error.code, "E0704", "{path}");
        assert_eq!(&source[error.span.range()], literal);
        assert!(error.message.contains("package manifest"), "{error:?}");
        assert_eq!(
            error.help.as_deref(),
            Some("import `pkg/a` or choose a program module in that package")
        );
    }
}

#[test]
fn a_manifest_import_from_an_empty_lock_suggests_an_available_module() {
    let fixture = Fixture::new("unknown_manifest_import")
        .manifest(&[])
        .lock(&[])
        .file(
            "main.stav",
            "import \"pkg/unknown/stav.pkg.stav\" as data\nstruct Root {}\n",
        );
    assert_eq!(
        fixture.errors(),
        "E0704: the import path `pkg/unknown/stav.pkg.stav` names the package manifest `stav.pkg.stav`\n  help: choose an available program module such as `./lib.stav` or a `std/...` module\n"
    );
}

#[test]
fn manifest_import_help_uses_the_importing_packages_dependencies() {
    let module =
        "import \"pkg/b/stav.pkg.stav\" as data\nimport \"pkg/a/stav.pkg.stav\" as other\n";
    let fixture = Fixture::new("transitive_manifest_import")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH), ("b", "1.0.0", B_URL, B_HASH)])
        .package("a", A_HASH, &[("b", B_URL)], &[("lib.stav", module)])
        .package("b", B_HASH, &[], &[("lib.stav", twice())])
        .file("main.stav", "import \"pkg/a\" as a\nstruct Root {}\n");
    let errors = check(&fixture.host(), &fixture.root(stav::Profile::Config)).unwrap_err();
    let items: Vec<_> = errors.iter().collect();
    assert_eq!(items.len(), 2, "{errors}");
    let expected = [
        (
            "\"pkg/b/stav.pkg.stav\"",
            "import `pkg/b` or choose a program module in that package",
        ),
        (
            "\"pkg/a/stav.pkg.stav\"",
            "choose an available program module such as `./lib.stav` or a `std/...` module",
        ),
    ];
    for (item, (literal, help)) in items.iter().zip(expected) {
        assert_eq!(
            item.file.and_then(|id| errors.file_name(id)),
            Some("pkg/a/lib.stav")
        );
        let d = &item.diagnostic;
        assert_eq!(d.code, "E0704");
        assert_eq!(&module[d.span.range()], literal);
        assert_eq!(d.help.as_deref(), Some(help));
    }
}

#[test]
fn dotted_package_modules_use_extensionless_imports() {
    for (path, valid) in [
        ("pkg/a/nested/demo.config.stav", false),
        ("pkg/a/nested/demo.config", true),
    ] {
        let fixture = Fixture::new("dotted_package_module")
            .manifest(&[("a", A_URL)])
            .lock(&[("a", "1.0.0", A_URL, A_HASH)])
            .package("a", A_HASH, &[], &[("nested/demo.config.stav", twice())])
            .file(
                "main.stav",
                &format!("import \"{path}\" as a\nstruct Root {{ x: Int = a.twice(2) }}\n"),
            );
        if valid {
            fixture
                .run(stav::Profile::Config)
                .expect("the module checks");
        } else {
            let errors = fixture.errors();
            assert!(
                errors.contains(&format!("E0704: unsupported import path `{path}`")),
                "{errors}"
            );
            assert!(errors.contains("without an extension"), "{errors}");
        }
    }
}

#[test]
fn dotted_program_and_module_names_check() {
    let loader = MemoryLoader::new()
        .with_file(
            "app/demo.config.stav",
            "import \"./demo.lib.stav\" as demo\nstruct Root { x: Int = demo.twice(2) }\n",
        )
        .with_file("app/demo.lib.stav", twice());
    let root = RootSpec::new(
        "Root",
        vec!["app/demo.config.stav".into()],
        vec![ImportRoot::new("app")],
    );
    check(&Host::new(loader), &root).unwrap();
}

#[test]
fn a_module_of_a_package_is_imported() {
    let fixture = Fixture::new("module")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package(
            "a",
            A_HASH,
            &[],
            &[("util.stav", "fn three() -> Int = 3\n")],
        )
        .file(
            "main.stav",
            "import \"pkg/a/util\" as util\n\nstruct Root { x: Int = util.three() }\n",
        );
    fixture
        .run(stav::Profile::Config)
        .expect("the module is imported");
}

#[test]
fn a_missing_module_of_a_package_is_e0701() {
    let fixture = Fixture::new("missing_module")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())])
        .file(
            "main.stav",
            "import \"pkg/a/nope\" as nope\n\nstruct Root { x: Int = 1 }\n",
        );
    let errors = fixture.errors();
    assert!(
        errors.contains("E0701: `pkg/a/nope.stav` does not exist"),
        "{errors}"
    );
}

#[test]
fn an_undeclared_dependency_is_e0704() {
    let fixture = Fixture::new("undeclared")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())])
        .package("b", B_HASH, &[], &[("lib.stav", twice())])
        .file(
            "main.stav",
            "import \"pkg/b\" as b\n\nstruct Root { x: Int = 1 }\n",
        );
    let errors = fixture.errors();
    assert!(
        errors.contains("E0704: `pkg/b` names a dependency that is not declared"),
        "{errors}"
    );
    assert!(
        errors.contains("help: declare `deps.b.url` in `stav.pkg.stav`"),
        "{errors}"
    );
}

#[test]
fn a_transitive_dependency_is_importable_only_by_its_dependent() {
    let fixture = Fixture::new("transitive")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH), ("b", "1.0.0", B_URL, B_HASH)])
        .package(
            "a",
            A_HASH,
            &[("b", B_URL)],
            &[(
                "lib.stav",
                "import \"pkg/b\" as b\n\nfn six() -> Int = b.twice(3)\n",
            )],
        )
        .package("b", B_HASH, &[], &[("lib.stav", twice())])
        .file(
            "main.stav",
            "import \"pkg/a\" as a\nimport \"pkg/b\" as b\n\nstruct Root { x: Int = a.six() }\n",
        );
    let errors = fixture.errors();
    assert!(
        errors.contains("E0704: `pkg/b` names a dependency that is not declared"),
        "{errors}"
    );
    let fixture = Fixture::new("transitive_ok")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH), ("b", "1.0.0", B_URL, B_HASH)])
        .package(
            "a",
            A_HASH,
            &[("b", B_URL)],
            &[(
                "lib.stav",
                "import \"pkg/b\" as b\n\nfn six() -> Int = b.twice(3)\n",
            )],
        )
        .package("b", B_HASH, &[], &[("lib.stav", twice())])
        .file(
            "main.stav",
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.six() }\n",
        );
    let checked = fixture
        .run(stav::Profile::Config)
        .expect("the program checks");
    assert_eq!(
        json(&checked.eval(&Limits::default()).expect("evaluates")),
        "{\n  \"x\": 6\n}\n"
    );
}

#[test]
fn a_package_importing_an_undeclared_dependency_is_e0704() {
    let fixture = Fixture::new("pkg_undeclared")
        .manifest(&[("a", A_URL), ("b", B_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH), ("b", "1.0.0", B_URL, B_HASH)])
        .package(
            "a",
            A_HASH,
            &[],
            &[(
                "lib.stav",
                "import \"pkg/b\" as b\n\nfn six() -> Int = b.twice(3)\n",
            )],
        )
        .package("b", B_HASH, &[], &[("lib.stav", twice())])
        .file(
            "main.stav",
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.six() }\n",
        );
    let errors = fixture.errors();
    assert!(
        errors
            .contains("help: declare `deps.b.url` in the manifest of the package that imports it"),
        "{errors}"
    );
}

#[test]
fn a_locked_package_missing_from_the_cache_is_e0721() {
    let fixture = Fixture::new("missing")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    fs::remove_dir_all(fixture.cache.join(tree(A_HASH))).expect("the tree is removed");
    let error = fixture.packages().expect_err("the package is missing");
    let text = error.to_string();
    assert!(
        text.contains("E0721: `a` is locked, but it is not in the cache"),
        "{text}"
    );
    let PackageError::Lock(diagnostic) = error else {
        panic!("the error is about the lock: {text}");
    };
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(
            format!(
                "run `stav fetch`, which fills `{}`",
                fixture.cache.display()
            )
            .as_str(),
        )
    );
}

#[test]
fn a_lock_that_does_not_describe_the_manifest_is_e0723() {
    let missing = Fixture::new("lock_missing")
        .manifest(&[("a", A_URL)])
        .lock(&[])
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    let text = missing.packages().expect_err("no entry").to_string();
    assert!(
        text.contains("E0723: `")
            && text.contains(
                "stav.lock.stav` does not describe the manifest: the root manifest depends on `a`, but the lock has no entry for it"
            ),
        "{text}"
    );

    let other = Fixture::new("lock_url")
        .manifest(&[("a", "https://e.com/new.tar.gz")])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    let text = other.packages().expect_err("another URL").to_string();
    assert!(
        text.contains("the root manifest depends on `a` at `https://e.com/new.tar.gz`, but the lock names `https://e.com/a.tar.gz`"),
        "{text}"
    );

    let extra = Fixture::new("lock_extra")
        .manifest(&[])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    let text = extra.packages().expect_err("an extra entry").to_string();
    assert!(
        text.contains(
            "does not describe the manifest: it has an entry for `a`, which no manifest declares"
        ),
        "{text}"
    );

    let format = Fixture::new("lock_format")
        .manifest(&[("a", A_URL)])
        .lock_text("format = 2\npackages = exact({})\n")
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    let text = format.packages().expect_err("another format").to_string();
    assert!(
        text.contains("has the lock format 2, but this Stav reads format 1"),
        "{text}"
    );

    let none = Fixture::new("lock_none")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    fs::remove_file(none.project().join(stav::lock::FILE_NAME)).expect("no lock");
    let text = none.packages().expect_err("no lock").to_string();
    assert!(
        text.contains("does not exist: the dependencies of"),
        "{text}"
    );
}

#[test]
fn only_fetch_can_convert_a_legacy_lock() {
    let fixture = Fixture::new("legacy-lock").manifest(&[]);
    let legacy = fixture.project().join("stav.lock");
    let current = fixture.project().join("stav.lock.stav");
    let json = r#"{"format":1,"packages":{}}"#;
    fs::write(&legacy, json).unwrap();
    let PackageError::Lock(diagnostic) = fixture.packages().unwrap_err() else {
        panic!("expected a lock diagnostic");
    };
    assert_eq!(diagnostic.code, "E0723");
    assert!(diagnostic.message.contains(current.to_str().unwrap()));
    let help = diagnostic.help.unwrap();
    assert!(
        help.contains("stav fetch") && help.contains("convert `stav.lock` to `stav.lock.stav`"),
        "{help}"
    );
    assert!(!current.exists());
    assert_eq!(fs::read_to_string(&legacy).unwrap(), json);

    fs::write(&legacy, "malformed legacy data").unwrap();
    let fixture = fixture.lock(&[]);
    assert!(fixture.packages().unwrap().is_empty());
    fs::remove_file(fixture.project().join("stav.pkg.stav")).unwrap();
    assert!(
        matches!(fixture.packages(), Err(PackageError::Io { path, .. }) if path.ends_with("stav.pkg.stav"))
    );
}

#[test]
fn a_differently_spelled_legacy_lock_keeps_the_missing_lock_advice() {
    let fixture = Fixture::new("ordinary-lock-spelling").manifest(&[]);
    let other = fixture.project().join("STAV.LOCK");
    fs::write(&other, "ordinary file").unwrap();
    let PackageError::Lock(diagnostic) = fixture.packages().unwrap_err() else {
        panic!("expected a missing lock diagnostic");
    };
    assert_eq!(diagnostic.code, "E0723");
    assert!(diagnostic.message.contains("does not exist"));
    assert!(diagnostic.message.contains(stav::lock::FILE_NAME));
    assert_eq!(diagnostic.help.as_deref(), Some("run `stav fetch`"));
    assert_eq!(fs::read_to_string(other).unwrap(), "ordinary file");
}

#[test]
fn a_differently_spelled_current_lock_destination_has_preservation_advice() {
    let fixture = Fixture::new("occupied-current-lock").manifest(&[]);
    let other = fixture.project().join("STAV.LOCK.stav");
    let legacy = fixture.project().join(stav::lock::LEGACY_FILE_NAME);
    let current = fixture.project().join(stav::lock::FILE_NAME);
    let json = r#"{"format":1,"packages":{}}"#;
    fs::write(&other, "ordinary file").unwrap();
    for migrating in [false, true] {
        if migrating {
            fs::write(&legacy, json).unwrap();
        }
        let PackageError::Lock(diagnostic) = fixture.packages().unwrap_err() else {
            panic!("expected a lock diagnostic");
        };
        assert_eq!(diagnostic.code, "E0723");
        let help = diagnostic.help.unwrap();
        if current.exists() {
            assert!(
                diagnostic.message.contains("occupied"),
                "{}",
                diagnostic.message
            );
            assert!(
                help.contains("preserve")
                    && help.contains("move it aside")
                    && help.contains("stav fetch"),
                "{help}"
            );
            if migrating {
                assert_eq!(stav::packages::legacy_lock_help(&legacy), help);
            }
        } else if migrating {
            assert!(help.contains("convert `stav.lock`"), "{help}");
        } else {
            assert_eq!(help, "run `stav fetch`");
        }
        assert_eq!(fs::read_to_string(&other).unwrap(), "ordinary file");
        if migrating {
            assert_eq!(fs::read_to_string(&legacy).unwrap(), json);
        }
    }
}

#[test]
fn an_invalid_current_lock_requires_repair_even_with_a_legacy_lock() {
    let fixture = Fixture::new("invalid-current").manifest(&[]);
    let current = fixture.project().join("stav.lock.stav");
    let json = r#"{"format":1,"packages":{}}"#;
    fs::write(fixture.project().join("stav.lock"), json).unwrap();
    for source in [
        json,
        "format = 1\npackages = exact({ a = { version = 1, path = \"../a\" } })",
        "format = 1\npackages = exact({ a = { version = \"1\", url = \"x\", hash = \"b3:00\" } })",
        "let f = 1\nformat = f\npackages = exact({})",
    ] {
        fs::write(&current, source).unwrap();
        let PackageError::Lock(diagnostic) = fixture.packages().unwrap_err() else {
            panic!("expected a lock diagnostic for {source}");
        };
        assert_eq!(diagnostic.code, "E0723");
        assert!(diagnostic.message.contains(current.to_str().unwrap()));
        assert!(diagnostic.help.unwrap().contains("correct the lock"));
        assert_eq!(fs::read_to_string(&current).unwrap(), source);
    }
}

#[test]
fn package_loaders_summarize_the_selected_lock_error() {
    let fixture = Fixture::new("lock-diagnostic").manifest(&[]).lock(&[]);
    #[cfg(unix)]
    let dir = {
        let alias = fixture.dir.join("alias");
        std::os::unix::fs::symlink(fixture.project(), &alias).unwrap();
        alias
    };
    #[cfg(not(unix))]
    let dir = fixture.project();
    let path = dir.join(stav::lock::FILE_NAME);
    for source in [
        "format = 1\npackages = exact({ lib = { version = \"1\", url = \"u\", hash = \"b3:abc\" } })",
        "format = 1\npackages = exact({ lib = { version = none, path = \"p\" } })",
        "format = 2\npackages = exact({})",
        "format = 1\npackages = { lib = {}, lib = {} }",
        "format = [",
    ] {
        let direct = stav::lock::check(path.to_str().unwrap(), source).unwrap_err();
        let first = direct.iter().next().unwrap();
        assert_eq!(direct.file_name(first.file.unwrap()), path.to_str());
        let expected = format!("`{}`: {}", path.display(), first.diagnostic.message);

        let open = Packages::from_lock_with_documents(&dir, &fixture.cache, |selected| {
            (selected == path).then(|| source.to_owned())
        });
        fs::write(&path, source).unwrap();
        let disk = Packages::from_lock(&dir, &fixture.cache);
        for result in [open, disk] {
            let PackageError::Lock(error) = result.unwrap_err() else {
                panic!("expected a lock diagnostic for {source}");
            };
            assert_eq!(error.code, "E0723");
            assert_eq!(error.message, expected);
            assert_eq!(
                error.help.as_deref(),
                Some("correct the lock document or restore a valid copy")
            );
        }
    }
}

#[test]
fn checked_inputs_keep_the_unsaved_current_lock() {
    let fixture = Fixture::new("open-lock")
        .manifest(&[])
        .lock(&[])
        .file("main.stav", "struct Root {}\n");
    let mut root = fixture.root(stav::Profile::Config);
    let lock = fixture.project().join("stav.lock.stav");
    let source = "# edited\nformat = 1\npackages = exact({})\n";
    for saved in [true, false] {
        if saved {
            fs::write(&lock, "invalid on disk").unwrap();
        } else {
            fs::remove_file(&lock).unwrap();
        }
        let open = |path: &Path| (path == lock).then(|| source.to_owned());
        assert!(
            Packages::from_lock_with_manifests(fixture.project(), &fixture.cache, open).is_err()
        );
        root.packages = Some(
            Packages::from_lock_with_documents(fixture.project(), &fixture.cache, open).unwrap(),
        );
        let checked = check(&fixture.host(), &root).unwrap();
        assert!(
            checked
                .inputs()
                .any(|input| input == (lock.as_path(), source))
        );
        assert_eq!(lock.exists(), saved);
    }
    let error = Packages::from_lock_with_documents(fixture.project(), &fixture.cache, |path| {
        (path == lock).then(|| " ".repeat(stav::MAX_SOURCE_LEN + 1))
    })
    .unwrap_err();
    assert!(
        matches!(error, PackageError::Lock(d) if d.code == "E0723" && d.message.contains("larger than"))
    );
}

#[cfg(unix)]
#[test]
fn a_lock_link_requires_a_regular_file_or_a_possible_unsaved_target() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("lock-link").manifest(&[]);
    let lock = fixture.project().join("stav.lock.stav");
    let source = "format = 1\npackages = exact({})\n";
    fs::write(
        fixture.project().join("stav.lock"),
        r#"{"format":1,"packages":{}}"#,
    )
    .unwrap();
    symlink("target", &lock).unwrap();
    let load = || {
        Packages::from_lock_with_documents(fixture.project(), &fixture.cache, |path| {
            (path == lock).then(|| source.to_owned())
        })
    };
    let PackageError::Lock(diagnostic) = fixture.packages().unwrap_err() else {
        panic!("expected a dangling lock diagnostic");
    };
    assert_eq!(diagnostic.code, "E0723");
    assert!(!diagnostic.help.unwrap().contains("stav fetch"));
    assert!(load().unwrap().is_empty());
    let target = fixture.project().join("target");
    fs::write(&target, source).unwrap();
    assert!(fixture.packages().unwrap().is_empty());
    fs::remove_file(&target).unwrap();
    fs::create_dir(&target).unwrap();
    assert!(
        matches!(load(), Err(PackageError::Lock(d)) if d.code == "E0723" && d.message.contains("not a regular file"))
    );
}

#[test]
fn only_stored_lock_names_supply_package_data() {
    let fixture = Fixture::new("stored-lock").manifest(&[]);
    fs::write(
        fixture.project().join("STAV.LOCK.stav"),
        "format = 1\npackages = exact({})\n",
    )
    .unwrap();
    fs::write(
        fixture.project().join("STAV.LOCK"),
        r#"{"format":1,"packages":{}}"#,
    )
    .unwrap();
    let PackageError::Lock(diagnostic) = fixture.packages().unwrap_err() else {
        panic!("expected a missing or misspelled lock diagnostic");
    };
    assert_eq!(diagnostic.code, "E0723");
    assert!(!diagnostic.help.unwrap().contains("convert"));
}

#[test]
fn a_dependency_of_a_package_is_checked_against_the_lock() {
    let fixture = Fixture::new("dep_url")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH), ("b", "1.0.0", B_URL, B_HASH)])
        .package(
            "a",
            A_HASH,
            &[("b", "https://e.com/other.tar.gz")],
            &[("lib.stav", twice())],
        )
        .package("b", B_HASH, &[], &[("lib.stav", twice())]);
    let text = fixture
        .packages()
        .expect_err("another URL for b")
        .to_string();
    assert!(
        text.contains("does not describe the manifest: the manifest of `a` depends on `b` at `https://e.com/other.tar.gz`, but the lock names `https://e.com/b.tar.gz`"),
        "{text}"
    );
}

#[test]
fn the_root_manifest_settles_the_url_of_a_dependency() {
    let fixture = Fixture::new("root_wins")
        .manifest(&[("c", "https://e.com/root-c.tar.gz"), ("z", B_URL)])
        .lock(&[
            ("c", "1.0.0", "https://e.com/root-c.tar.gz", A_HASH),
            ("z", "1.0.0", B_URL, B_HASH),
        ])
        .package("c", A_HASH, &[], &[("lib.stav", twice())])
        .package(
            "z",
            B_HASH,
            &[("c", A_URL)],
            &[(
                "lib.stav",
                "import \"pkg/c\" as c\n\nfn six() -> Int = c.twice(3)\n",
            )],
        )
        .file(
            "main.stav",
            "import \"pkg/z\" as z\n\nstruct Root { x: Int = z.six() }\n",
        );
    assert_eq!(
        json(
            &fixture
                .run(stav::Profile::Config)
                .expect("the program checks")
                .eval(&Limits::default())
                .expect("evaluates")
        ),
        "{\n  \"x\": 6\n}\n"
    );
}

#[test]
fn two_packages_that_disagree_on_a_url_are_e0723() {
    let fixture = Fixture::new("url_conflict")
        .manifest(&[("a", A_URL), ("z", B_URL)])
        .lock(&[
            ("a", "1.0.0", A_URL, A_HASH),
            ("z", "1.0.0", B_URL, B_HASH),
            ("b", "1.0.0", B_URL, B_HASH),
        ])
        .package(
            "a",
            A_HASH,
            &[("b", "https://e.com/other.tar.gz")],
            &[("lib.stav", twice())],
        )
        .package("z", B_HASH, &[("b", B_URL)], &[("lib.stav", twice())])
        .package("b", B_HASH, &[], &[("lib.stav", twice())]);
    let text = fixture
        .packages()
        .expect_err("the URLs disagree")
        .to_string();
    assert!(
        text.contains("does not describe the manifest: the manifest of `a` depends on `b` at `https://e.com/other.tar.gz`, but the lock names `https://e.com/b.tar.gz`"),
        "{text}"
    );
}

#[test]
fn a_dependency_cycle_checks() {
    let fixture = Fixture::new("cycle")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH), ("b", "1.0.0", B_URL, B_HASH)])
        .package("a", A_HASH, &[("b", B_URL)], &[("lib.stav", twice())])
        .package("b", B_HASH, &[("a", A_URL)], &[("lib.stav", twice())])
        .file("main.stav", USES_TWICE);
    assert_eq!(fixture.packages().expect("the cycle resolves").len(), 2);
    fixture
        .run(stav::Profile::Config)
        .expect("the program checks");
}

#[test]
fn a_std_module_cannot_import_a_package() {
    let fixture = Fixture::new("std_pkg")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    let loader = MemoryLoader::new()
        .with_file(
            "project/main.stav",
            "import \"std/util\" as util\n\nstruct Root { x: Int = 1 }\n",
        )
        .with_std(
            "util",
            "import \"pkg/a\" as a\n\nfn six() -> Int = a.twice(3)\n",
        );
    let mut root = RootSpec::new(
        "Root",
        vec!["project/main.stav".into()],
        vec![ImportRoot::new("project")],
    );
    root.packages = Some(fixture.packages().expect("the packages load"));
    let diagnostics =
        check(&Host::new(loader), &root).expect_err("a std module cannot import a package");
    assert!(
        render(&diagnostics)
            .contains("E0704: a standard module cannot use the import path `pkg/a`"),
        "{diagnostics}"
    );
}

#[test]
fn a_manifest_that_does_not_check_is_reported() {
    let fixture = Fixture::new("bad_manifest");
    fs::write(
        fixture.project().join("stav.pkg.stav"),
        "name = \"root\"\nversion = \"1.0.0\"\nfn f() -> Int = 1\n",
    )
    .expect("the manifest is written");
    let error = fixture
        .packages()
        .expect_err("the manifest is not data only");
    assert!(matches!(error, PackageError::Manifest(_)), "{error}");
    let PackageError::Manifest(diagnostics) = error else {
        panic!()
    };
    assert!(render(&diagnostics).contains("E0724"), "{diagnostics}");
}

#[test]
fn a_cached_package_with_a_manifest_that_does_not_check_names_the_package() {
    let fixture = Fixture::new("bad_cached_manifest")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    fs::write(
        fixture.cache.join(tree(A_HASH)).join("stav.pkg.stav"),
        "name = \"a\"\nversion = \"1.0.0\"\nimport \"./x.stav\" as x\n",
    )
    .expect("the manifest is written");
    let error = fixture
        .packages()
        .expect_err("the manifest is not data only");
    assert!(matches!(error, PackageError::Manifest(_)), "{error}");
    let PackageError::Manifest(diagnostics) = error else {
        panic!()
    };
    let text = render(&diagnostics);
    assert!(text.contains("E0724"), "{text}");
    assert!(
        text.contains(&format!(
            "note: the manifest of the locked package `a`, in `{}`",
            fixture.cache.join(tree(A_HASH)).display()
        )),
        "{text}"
    );
}

#[test]
fn a_cached_package_without_a_manifest_is_e0721() {
    let fixture = Fixture::new("no_cached_manifest")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    fs::remove_file(fixture.cache.join(tree(A_HASH)).join("stav.pkg.stav"))
        .expect("the manifest is removed");
    let error = fixture.packages().expect_err("the tree has no manifest");
    assert!(
        matches!(&error, PackageError::Lock(d) if d.code == "E0721"),
        "{error}"
    );
    let text = error.to_string();
    assert!(
        text.contains("E0721: `a` is locked, but its tree in the cache has no manifest"),
        "{text}"
    );
    let PackageError::Lock(diagnostic) = error else {
        panic!()
    };
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(
            format!(
                "remove `{}` and run `stav fetch`",
                fixture.cache.join(tree(A_HASH)).display()
            )
            .as_str()
        )
    );
}

#[test]
fn only_stored_manifest_names_supply_package_data() {
    let source = "name = \"root\"\nversion = \"1\"\n";
    let fixture = Fixture::new("stored-manifest").lock(&[]);
    fs::write(fixture.project().join("STAV.PKG.stav"), source).unwrap();
    assert!(
        matches!(fixture.packages(), Err(PackageError::Io { error, .. })
        if error.kind() == std::io::ErrorKind::NotFound)
    );

    fs::remove_file(fixture.project().join("STAV.PKG.stav")).unwrap();
    let fixture = fixture
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[]);
    let dep = fixture.cache.join(tree(A_HASH));
    fs::remove_file(dep.join("stav.pkg.stav")).unwrap();
    for name in ["STAV.PKG.stav", "STAV.PKG"] {
        fs::write(dep.join(name), source).unwrap();
        let Err(PackageError::Lock(error)) = fixture.packages() else {
            panic!("a cached package requires its own manifest");
        };
        assert_eq!(error.code, "E0721");
        assert!(error.help.unwrap().contains("remove"));
        fs::remove_file(dep.join(name)).unwrap();
    }

    let fixture = fixture
        .manifest_text("name = \"root\"\nversion = \"1\"\ndeps.a.path = \"../a\"\n")
        .lock_text(PATH_LOCK);
    fs::create_dir(fixture.dir.join("a")).unwrap();
    fs::write(fixture.dir.join("a/STAV.PKG.stav"), source).unwrap();
    assert!(
        matches!(fixture.packages(), Err(PackageError::Io { path, error })
        if path.ends_with("a/stav.pkg.stav") && error.kind() == std::io::ErrorKind::NotFound)
    );
}

#[test]
fn a_locked_legacy_archive_needs_an_updated_package() {
    let fixture = Fixture::new("legacy_cached_manifest")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[]);
    let dir = fixture.cache.join(tree(A_HASH));
    let current = dir.join("stav.pkg.stav");
    let legacy = dir.join("stav.pkg");
    fs::rename(&current, &legacy).unwrap();
    let PackageError::Lock(diagnostic) = fixture.packages().unwrap_err() else {
        panic!("a legacy archive requires a new lock entry");
    };
    assert_eq!(diagnostic.code, "E0721");
    assert_eq!(
        diagnostic.help.as_deref(),
        Some(
            "obtain a package with `stav.pkg.stav`, then run `stav fetch --update a` when it is available"
        )
    );
    assert!(legacy.is_file());
    assert!(!current.exists());

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("missing", &current).unwrap();
        let PackageError::Lock(diagnostic) = fixture.packages().unwrap_err() else {
            panic!("a dangling manifest needs cache repair");
        };
        assert_eq!(diagnostic.code, "E0721");
        assert_eq!(
            diagnostic.help.as_deref(),
            Some(format!("remove `{}` and run `stav fetch`", dir.display()).as_str())
        );
    }
}

#[test]
fn a_path_literal_in_a_package_is_e0702() {
    let fixture = Fixture::new("package_path")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package(
            "a",
            A_HASH,
            &[],
            &[("lib.stav", "let data: Path = ./data.toml\n")],
        )
        .file("main.stav", USES_TWICE);
    let errors = fixture.errors();
    assert!(
        errors.contains(
            "E0702: the path `./data.toml` is in the package `a`, which has no import root"
        ),
        "{errors}"
    );
    assert!(
        errors
            .contains("help: declare the path in a file of the program and pass it to the package"),
        "{errors}"
    );
}

#[test]
fn a_package_cannot_import_a_host_module() {
    let fixture = Fixture::new("host_module")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package(
            "a",
            A_HASH,
            &[],
            &[(
                "lib.stav",
                "import \"editor/api\" as api\n\nfn f() -> Int = api.version\n",
            )],
        )
        .file(
            "main.stav",
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.f() }\n",
        );
    let mut fixture = fixture;
    fixture.host_modules = vec![HostModule {
        path: "editor/api".to_owned(),
        source: "let version: Int = 7\n".to_owned(),
    }];
    let errors = fixture.errors();
    assert!(
        errors.contains("E0704: a package cannot import the host module `editor/api`"),
        "{errors}"
    );
    assert!(
        errors.contains(
            "help: the host allows it with `Packages::allow_host_module(\"editor/api\")`"
        ),
        "{errors}"
    );
    let mut root = fixture.root(stav::Profile::Config);
    root.packages
        .as_mut()
        .expect("packages")
        .allow_host_module("editor/api");
    let checked = check(&fixture.host(), &root).expect("the allowed module is imported");
    assert_eq!(
        json(&checked.eval(&Limits::default()).expect("evaluates")),
        "{\n  \"x\": 7\n}\n"
    );
}

#[test]
fn a_std_module_cannot_import_a_host_module() {
    let mut fixture = Fixture::new("std_host");
    fixture.host_modules = vec![HostModule {
        path: "editor/api".to_owned(),
        source: "let version: Int = 7\n".to_owned(),
    }];
    let loader = MemoryLoader::new()
        .with_file(
            "project/main.stav",
            "import \"std/util\" as util\n\nstruct Root { x: Int = 1 }\n",
        )
        .with_std("util", "import \"editor/api\" as api\n");
    let mut host = Host::new(loader);
    host.host_modules = fixture.host_modules.clone();
    let root = RootSpec::new(
        "Root",
        vec!["project/main.stav".into()],
        vec![ImportRoot::new("project")],
    );
    let diagnostics = check(&host, &root).expect_err("a std module cannot import a host module");
    let text = render(&diagnostics);
    assert!(
        text.contains("E0704: a standard module cannot use the import path `editor/api`"),
        "{text}"
    );
}

#[test]
fn a_relative_import_stays_inside_its_package() {
    let inside = Fixture::new("relative")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package(
            "a",
            A_HASH,
            &[],
            &[
                (
                    "lib.stav",
                    "import \"./util.stav\" as util\n\nfn six() -> Int = util.three() * 2\n",
                ),
                ("util.stav", "fn three() -> Int = 3\n"),
            ],
        )
        .file(
            "main.stav",
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.six() }\n",
        );
    let checked = inside
        .run(stav::Profile::Config)
        .expect("the relative import resolves");
    assert_eq!(
        json(&checked.eval(&Limits::default()).expect("evaluates")),
        "{\n  \"x\": 6\n}\n"
    );

    let outside = Fixture::new("relative_out")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package(
            "a",
            A_HASH,
            &[],
            &[(
                "lib.stav",
                "import \"../x.stav\" as x\n\nfn f() -> Int = x.y\n",
            )],
        )
        .file(
            "main.stav",
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.f() }\n",
        );
    let errors = outside.errors();
    assert!(
        errors.contains("E0702: the import path `../x.stav` leaves its package"),
        "{errors}"
    );
}

#[cfg(unix)]
#[test]
fn a_link_that_leaves_a_package_is_refused() {
    let fixture = Fixture::new("link")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package(
            "a",
            A_HASH,
            &[],
            &[(
                "lib.stav",
                "import \"./out.stav\" as out\n\nfn f() -> Int = out.y\n",
            )],
        )
        .file(
            "main.stav",
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.f() }\n",
        );
    let outside = fixture.dir.join("outside.stav");
    fs::write(&outside, "fn y() -> Int = 1\n").expect("the outside file is written");
    std::os::unix::fs::symlink(&outside, fixture.cache.join(tree(A_HASH)).join("out.stav"))
        .expect("the link is created");
    let errors = fixture.errors();
    assert!(
        errors.contains("E0702: `pkg/a/out.stav` leaves its import root once links are resolved"),
        "{errors}"
    );
}

#[test]
fn without_packages_a_pkg_import_is_e0704() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"pkg/a\" as a\n\nstruct Root { x: Int = 1 }\n",
    );
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let errors = check(&Host::new(loader), &root).expect_err("`pkg/` is not enabled");
    let text = render(&errors);
    assert!(
        text.contains("E0704: unsupported import path `pkg/a`"),
        "{text}"
    );
}

#[test]
fn pkg_is_a_reserved_namespace() {
    let mut builder = stav::HostBuilder::new(MemoryLoader::new());
    builder.module("pkg/a");
    let error = builder.build().expect_err("`pkg/` is reserved");
    assert!(
        error.to_string().contains("`pkg/a` is under `pkg/`"),
        "{error}"
    );
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"pkg/a\" as a\n\nstruct Root { x: Int = 1 }\n",
    );
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let mut host = Host::new(loader);
    host.host_modules.push(HostModule {
        path: "pkg/a".to_owned(),
        source: String::new(),
    });
    let errors = check(&host, &root).expect_err("a host module under `pkg/` is unreachable");
    assert!(render(&errors).contains("E0704: unsupported import path `pkg/a`"));
}

#[test]
fn a_package_that_recurses_fails_a_config_root_with_its_import_chain() {
    let fixture = Fixture::new("recursion")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package(
            "a",
            A_HASH,
            &[],
            &[("lib.stav", "fn loop(n: Int) -> Int = loop(n)\n")],
        )
        .file(
            "main.stav",
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = a.loop(1) }\n",
        );
    let errors = fixture.errors();
    assert!(errors.contains("E0610: `loop` calls itself"), "{errors}");
    assert!(errors.contains("imported here"), "{errors}");
    fixture
        .run(stav::Profile::Script)
        .expect("the script profile allows recursion");
}

#[test]
fn a_package_holds_libraries_only() {
    let fixture = Fixture::new("library")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", "x = 1\n")])
        .file(
            "main.stav",
            "import \"pkg/a\" as a\n\nstruct Root { x: Int = 1 }\n",
        );
    let errors = fixture.errors();
    assert!(errors.contains("E0209"), "{errors}");
}

#[test]
fn the_inputs_list_the_manifest_the_lock_and_the_package_files() {
    let fixture = Fixture::new("inputs")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("lib.stav", twice())])
        .file("main.stav", USES_TWICE);
    let checked = fixture
        .run(stav::Profile::Config)
        .expect("the program checks");
    let paths: Vec<PathBuf> = checked
        .inputs()
        .map(|(path, _)| path.to_path_buf())
        .collect();
    assert!(
        paths.contains(&fixture.project().join("stav.pkg.stav")),
        "{paths:?}"
    );
    assert!(
        paths.contains(&fixture.project().join(stav::lock::FILE_NAME)),
        "{paths:?}"
    );
    assert!(
        paths.contains(&fixture.cache.join(tree(A_HASH)).join("lib.stav")),
        "{paths:?}"
    );
    assert!(
        paths.contains(&fixture.cache.join(tree(A_HASH)).join("stav.pkg.stav")),
        "{paths:?}"
    );
}

const PATH_LOCK: &str =
    "format = 1\npackages = exact({ a = { version = \"1.0.0\", path = \"../a\" } })\n";

#[test]
fn a_path_dependency_is_read_from_its_directory() {
    let fixture = Fixture::new("path_import")
        .manifest_text("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"../a\"\n")
        .lock_text(PATH_LOCK)
        .local("a", &[], &[("lib.stav", twice())])
        .file("main.stav", USES_TWICE);
    let checked = fixture
        .run(stav::Profile::Config)
        .expect("the program checks");
    assert_eq!(
        json(
            &checked
                .eval(&Limits::default())
                .expect("the program evaluates")
        ),
        "{\n  \"x\": 4\n}\n"
    );
}

#[test]
fn path_dependency_diagnostics_name_the_manifest_supplied_by_the_callback() {
    let fixture = Fixture::new("path_manifest_buffer")
        .manifest_text("name = \"root\"\nversion = \"1\"\ndeps.a.path = \"../a\"\n")
        .lock_text(PATH_LOCK)
        .local("a", &[], &[]);
    let requested = fixture.project().join("../a/stav.pkg.stav");
    let canonical = requested.canonicalize().unwrap();
    for selected in [&requested, &canonical] {
        let error = Packages::from_lock_with_manifests(fixture.project(), &fixture.cache, |path| {
            (path == selected || path == canonical).then(|| "name = \"a\"\nversion = 42\n".into())
        })
        .unwrap_err();
        let PackageError::Manifest(errors) = error else {
            panic!("expected a manifest diagnostic, got {error}");
        };
        let item = errors.iter().next().unwrap();
        assert_eq!(item.diagnostic.code, "E0401");
        assert_eq!(errors.file_name(item.file.unwrap()), selected.to_str());
    }
}

#[cfg(unix)]
#[test]
fn dependency_manifest_callbacks_try_each_distinct_spelling_in_order() {
    let requested_edit = "name = \"a\"\nversion = false\n";
    let canonical_edit = "\nname = \"a\"\nversion = 3\n";
    for dep in ["./dep", "././dep", ".//dep", "dep"] {
        let fixture = Fixture::new("dep-spelling")
            .manifest_text(&format!(
                "name = \"root\"\nversion = \"1\"\ndeps.a.path = \"{dep}\"\n"
            ))
            .lock_text(&PATH_LOCK.replace("../a", dep));
        let root = fixture.project().canonicalize().unwrap();
        let root_manifest = root.join("stav.pkg.stav");
        let canonical = root.join("dep/stav.pkg.stav");
        fs::create_dir(root.join("dep")).unwrap();
        fs::write(&canonical, "name = \"a\"\nversion = \"1\"\n").unwrap();
        let requested = root.join(dep).join("stav.pkg.stav");
        for supply_requested in [false, true] {
            let calls = std::cell::RefCell::new(Vec::new());
            let result = Packages::from_lock_with_manifests(&root, &fixture.cache, |path| {
                calls.borrow_mut().push(path.as_os_str().to_owned());
                if supply_requested && path.as_os_str() == requested.as_os_str() {
                    Some(requested_edit.to_owned())
                } else if dep != "dep" && path.as_os_str() == canonical.as_os_str() {
                    Some(canonical_edit.to_owned())
                } else {
                    None
                }
            });
            let mut expected = vec![root_manifest.as_os_str(), requested.as_os_str()];
            if !supply_requested && dep != "dep" {
                expected.push(canonical.as_os_str());
            }
            assert_eq!(calls.into_inner(), expected);
            if dep == "dep" && !supply_requested {
                result.unwrap();
                continue;
            }
            let PackageError::Manifest(errors) = result.unwrap_err() else {
                panic!("expected a manifest diagnostic");
            };
            let item = errors.iter().next().unwrap();
            let file = item.file.unwrap();
            let (path, edit) = if supply_requested {
                (&requested, requested_edit)
            } else {
                (&canonical, canonical_edit)
            };
            assert_eq!(item.diagnostic.code, "E0401");
            assert_eq!(errors.file_name(file), path.to_str());
            assert_eq!(errors.source(file), Some(edit));
        }
    }
}

#[cfg(unix)]
#[test]
fn checked_inputs_keep_each_path_alias_and_its_open_manifest() {
    let fixture = Fixture::new("aliased_inputs")
        .manifest_text(
            "name = \"root\"\nversion = \"1\"\ndeps.a.path = \"../a\"\ndeps.b.path = \"../b\"\n",
        )
        .lock_text(
            r#"format = 1
packages = exact({ a = { version = "1", path = "../a" }, b = { version = "1", path = "../b" } })
"#,
        )
        .local("storage", &[], &[])
        .file("main.stav", "struct Root {}\n");
    let storage = fixture.dir.join("storage");
    for alias in ["a", "b"] {
        std::os::unix::fs::symlink(&storage, fixture.dir.join(alias)).unwrap();
    }
    let manifests = ["a", "b"].map(|alias| {
        (
            fixture.project().join(format!("../{alias}/stav.pkg.stav")),
            format!("name = \"{alias}\"\nversion = \"1\"\n"),
        )
    });
    let packages = Packages::from_lock_with_manifests(fixture.project(), &fixture.cache, |path| {
        manifests
            .iter()
            .find(|(selected, _)| selected == path)
            .map(|(_, text)| text.clone())
    })
    .unwrap();
    let mut root = fixture.root(stav::Profile::Config);
    root.packages = Some(packages);
    let checked = check(&fixture.host(), &root).unwrap();
    for (path, text) in manifests {
        assert!(
            checked
                .inputs()
                .any(|input| input == (path.as_path(), text.as_str())),
            "{path:?}"
        );
    }
    let tree = storage.canonicalize().unwrap();
    let hash = format!("b3:{}", stav::tree_hash(&tree).unwrap());
    assert!(
        checked
            .inputs()
            .any(|input| input == (tree.as_path(), hash.as_str()))
    );
}

#[test]
fn checked_inputs_keep_the_exact_spelling_and_text_of_each_manifest() {
    let mut manifest = String::from("name = \"root\"\nversion = \"1\"\n");
    let mut lock = Lock::new();
    let dependencies = [
        ("a", "./dep", "3"),
        ("b", "dep", "4"),
        ("c", "././dep", "3"),
        ("d", ".//dep", "3"),
        ("e", "dep", "4"),
    ];
    for (name, path, _) in dependencies {
        manifest.push_str(&format!("deps.{name}.path = \"{path}\"\n"));
        lock.packages.insert(
            name.to_owned(),
            LockEntry::Path {
                path: path.to_owned(),
                version: "1".to_owned(),
            },
        );
    }
    let fixture = Fixture::new("manifest_input_spellings")
        .manifest_text(&manifest)
        .lock_text(&lock.to_stav().unwrap())
        .file("main.stav", "struct Root {}\n");
    let tree = fixture.project().join("dep");
    fs::create_dir(&tree).unwrap();
    fs::write(
        tree.join("stav.pkg.stav"),
        "name = \"dep\"\nversion = \"1\"\n",
    )
    .unwrap();
    let mut expected = dependencies
        .map(|(_, path, version)| {
            (
                fixture
                    .project()
                    .join(path)
                    .join("stav.pkg.stav")
                    .into_os_string(),
                format!("name = \"dep\"\nversion = \"{version}\"\n"),
            )
        })
        .to_vec();
    expected.sort();
    expected.dedup();
    let packages = Packages::from_lock_with_manifests(fixture.project(), &fixture.cache, |path| {
        expected
            .iter()
            .find(|(name, _)| name == path.as_os_str())
            .map(|(_, text)| text.clone())
    })
    .unwrap();
    let mut root = fixture.root(stav::Profile::Config);
    root.packages = Some(packages);
    let checked = check(&fixture.host(), &root).unwrap();
    let manifest_path = tree.join("stav.pkg.stav");
    let found: Vec<_> = checked
        .inputs()
        .filter(|(path, _)| *path == manifest_path)
        .map(|(path, text)| (path.as_os_str().to_owned(), text.to_owned()))
        .collect();
    assert_eq!(found, expected);
    let tree = tree.canonicalize().unwrap();
    let hashes: Vec<_> = checked
        .inputs()
        .filter(|(path, _)| *path == tree)
        .map(|(_, hash)| hash)
        .collect();
    assert_eq!(hashes, [format!("b3:{}", stav::tree_hash(&tree).unwrap())]);
}

#[test]
fn checked_inputs_keep_both_texts_when_a_dependency_uses_the_root_manifest_path() {
    let root_text = "name = \"root\"\nversion = \"1\"\ndeps.a.path = \".\"\n";
    let dependency_text = "name = \"a\"\nversion = \"2\"\n";
    let fixture = Fixture::new("root_manifest_input")
        .manifest_text(root_text)
        .lock_text(&PATH_LOCK.replace("../a", "."))
        .file("main.stav", "struct Root {}\n");
    let dir = fixture.project().canonicalize().unwrap();
    let manifest = dir.join("stav.pkg.stav");
    let first = std::cell::Cell::new(true);
    let packages = Packages::from_lock_with_manifests(&dir, &fixture.cache, |path| {
        (path.as_os_str() == manifest.as_os_str()).then(|| {
            if first.replace(false) {
                root_text
            } else {
                dependency_text
            }
            .to_owned()
        })
    })
    .unwrap();
    let mut root = RootSpec::new(
        "Root",
        vec![fixture.project().join("main.stav")],
        vec![ImportRoot::new(fixture.project())],
    );
    root.packages = Some(packages);
    let checked = check(&fixture.host(), &root).unwrap();
    let texts: Vec<_> = checked
        .inputs()
        .filter(|(path, _)| path.as_os_str() == manifest.as_os_str())
        .map(|(_, text)| text)
        .collect();
    assert_eq!(texts, [dependency_text, root_text]);
}

#[test]
fn the_version_of_a_path_entry_is_not_compared() {
    let fixture = Fixture::new("path_version")
        .manifest_text("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"../a\"\n")
        .lock_text(&PATH_LOCK.replace("\"1.0.0\"", "\"0.0.1\""))
        .local("a", &[], &[("lib.stav", twice())])
        .file("main.stav", USES_TWICE);
    fixture
        .run(stav::Profile::Config)
        .expect("the version of the entry is the one at the last fetch");
}

#[test]
fn a_path_dependency_whose_lock_entry_is_a_url_is_e0723() {
    let by_path = Fixture::new("path_lock_url")
        .manifest_text("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"../a\"\n")
        .lock(&[("a", "1.0.0", A_URL, A_HASH)])
        .local("a", &[], &[("lib.stav", twice())]);
    let text = by_path
        .packages()
        .expect_err("the lock names a URL")
        .to_string();
    assert!(
        text.contains(
            "the root manifest depends on `a` at `../a`, but the lock names `https://e.com/a.tar.gz`"
        ),
        "{text}"
    );

    let by_url = Fixture::new("url_lock_path")
        .manifest(&[("a", A_URL)])
        .lock_text(PATH_LOCK)
        .package("a", A_HASH, &[], &[("lib.stav", twice())]);
    let text = by_url
        .packages()
        .expect_err("the lock names a path")
        .to_string();
    assert!(
        text.contains(
            "the root manifest depends on `a` at `https://e.com/a.tar.gz`, but the lock names `../a`"
        ),
        "{text}"
    );
}

#[test]
fn a_path_dependency_inside_a_package_is_e0726() {
    let by_path = Fixture::new("path_in_path")
        .manifest_text("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"../a\"\n")
        .lock_text(PATH_LOCK)
        .local(
            "a",
            &[],
            &[(
                "stav.pkg.stav",
                "name = \"a\"\nversion = \"1.0.0\"\ndeps.b.path = \"../b\"\n",
            )],
        );
    let text = by_path
        .packages()
        .expect_err("a package names no path")
        .to_string();
    assert!(
        text.contains("E0726") && text.contains("`a` depends on `b` by path"),
        "{text}"
    );
    let manifest = by_path.project().join("../a/stav.pkg.stav");
    assert!(
        text.contains(&format!("--> {}:3:15", manifest.display())),
        "{text}"
    );

    let downloaded = Fixture::new("path_in_url")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1.0.0", A_URL, A_HASH), ("b", "1.0.0", B_URL, B_HASH)])
        .package(
            "a",
            A_HASH,
            &[],
            &[(
                "stav.pkg.stav",
                "name = \"a\"\nversion = \"1.0.0\"\ndeps.b.path = \"../b\"\n",
            )],
        )
        .package("b", B_HASH, &[], &[("lib.stav", twice())]);
    let text = downloaded
        .packages()
        .expect_err("a downloaded package names no path")
        .to_string();
    assert!(
        text.contains("E0726") && text.contains("`a` depends on `b` by path"),
        "{text}"
    );
    let tree = downloaded.cache.join(tree(A_HASH));
    assert!(
        text.contains(&format!(
            "--> {}:3:15",
            tree.join("stav.pkg.stav").display()
        )),
        "{text}"
    );
}

#[test]
fn a_path_dependency_without_a_manifest_is_reported() {
    let fixture = Fixture::new("path_missing")
        .manifest_text("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"../a\"\n")
        .lock_text(PATH_LOCK);
    let error = fixture
        .packages()
        .expect_err("the directory does not exist");
    assert!(
        matches!(&error, PackageError::Io { path, .. } if path.ends_with("a")),
        "{error}"
    );
    assert!(error.to_string().starts_with("cannot read `"), "{error}");
}

#[test]
fn the_root_manifest_settles_a_path_against_a_url() {
    let lock = format!(
        r#"format = 1
packages = exact({{
  a = {{ version = "1.0.0", path = "../a" }},
  z = {{ version = "1.0.0", url = "{B_URL}", hash = "{B_HASH}" }}
}})
"#
    );
    let fixture = Fixture::new("path_wins")
        .manifest_text(
            "name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"../a\"\ndeps.z.url = \"https://e.com/b.tar.gz\"\n",
        )
        .lock_text(&lock)
        .local("a", &[], &[("lib.stav", twice())])
        .package(
            "z",
            B_HASH,
            &[("a", A_URL)],
            &[(
                "lib.stav",
                "import \"pkg/a\" as a\n\nfn six() -> Int = a.twice(3)\n",
            )],
        )
        .file(
            "main.stav",
            "import \"pkg/z\" as z\n\nstruct Root { x: Int = z.six() }\n",
        );
    assert_eq!(
        json(
            &fixture
                .run(stav::Profile::Config)
                .expect("the program checks")
                .eval(&Limits::default())
                .expect("the program evaluates")
        ),
        "{\n  \"x\": 6\n}\n"
    );
}

#[test]
fn the_tree_of_a_path_dependency_is_an_input() {
    let fixture = Fixture::new("path_inputs")
        .manifest_text("name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"../a\"\n")
        .lock_text(PATH_LOCK)
        .local("a", &[], &[("lib.stav", twice())])
        .file("main.stav", USES_TWICE);
    let tree = fs::canonicalize(fixture.dir.join("a")).expect("the directory exists");
    let inputs = || {
        fixture
            .run(stav::Profile::Config)
            .expect("the program checks")
            .inputs()
            .map(|(path, text)| (path.to_path_buf(), text.to_owned()))
            .collect::<Vec<_>>()
    };
    let hash = format!("b3:{}", stav::tree_hash(&tree).expect("the tree is hashed"));
    assert!(
        inputs().contains(&(tree.clone(), hash.clone())),
        "the hash of the tree is an input under its directory"
    );
    fs::write(tree.join("other.stav"), "y = 2\n").expect("the file is written");
    let after = inputs();
    assert!(
        !after.contains(&(tree.clone(), hash)),
        "an edit changes the input"
    );
    assert!(
        after
            .iter()
            .any(|(path, text)| path == &tree && text.starts_with("b3:")),
        "{after:?}"
    );
}

#[test]
fn malformed_package_paths_are_e0704() {
    for (i, path) in [
        "pkg",
        "pkg/",
        "pkg/a/",
        "pkg//a",
        "pkg/a/../b",
        "pkg/a/./b",
        "pkg/a/b.stav",
    ]
    .into_iter()
    .enumerate()
    {
        let fixture = Fixture::new(&format!("malformed-{i}"))
            .manifest(&[("a", A_URL)])
            .lock(&[("a", "1.0.0", A_URL, A_HASH)])
            .package("a", A_HASH, &[], &[("lib.stav", twice())])
            .file(
                "main.stav",
                &format!("import \"{path}\" as a\n\nstruct Root {{ x: Int = 1 }}\n"),
            );
        let errors = fixture.errors();
        assert!(
            errors.contains(&format!("E0704: unsupported import path `{path}`")),
            "{path}: {errors}"
        );
    }
}

/// Renders the value of an evaluation as JSON.
fn json(evaluated: &stav::Evaluated) -> String {
    evaluated
        .value()
        .render(stav::Format::Json)
        .expect("the value renders")
}

#[cfg(unix)]
#[test]
fn package_reads_refuse_fifos_without_blocking() {
    let (finished, result) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let fixture = Fixture::new("fifo-inputs")
            .manifest(&[("a", A_URL)])
            .lock(&[("a", "1", A_URL, A_HASH)])
            .package("a", A_HASH, &[], &[("lib.stav", twice())])
            .file("main.stav", USES_TWICE);
        let cached = fixture.cache.join(tree(A_HASH));
        // Replace the module first so each read still reaches the file under test.
        for path in [
            cached.join("lib.stav"),
            cached.join("stav.pkg.stav"),
            fixture.project().join(stav::lock::FILE_NAME),
            fixture.project().join("stav.pkg.stav"),
        ] {
            fs::remove_file(&path).unwrap();
            assert!(
                std::process::Command::new("mkfifo")
                    .arg(&path)
                    .status()
                    .unwrap()
                    .success()
            );
            if path.ends_with("lib.stav") {
                let errors = fixture.errors();
                assert!(
                    errors.contains("E0705") && errors.contains("is not a regular file"),
                    "{errors}"
                );
            } else {
                let error = fixture
                    .packages()
                    .expect_err("a FIFO is not a regular file");
                if path.ends_with(stav::lock::FILE_NAME) {
                    assert!(
                        matches!(&error, PackageError::Lock(d) if d.code == "E0723" && d.message.contains(path.to_str().unwrap())),
                        "{error}"
                    );
                } else {
                    assert!(
                        matches!(&error, PackageError::Io { path: failed, .. } if *failed == path),
                        "{error}"
                    );
                }
                assert!(
                    error.to_string().contains("is not a regular file"),
                    "{error}"
                );
            }
        }
        finished.send(()).unwrap();
    });
    if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
        result.recv_timeout(std::time::Duration::from_secs(10))
    {
        panic!("reading a FIFO blocked");
    }
    reader.join().unwrap();
}

#[test]
fn a_lock_larger_than_a_source_is_refused() {
    let fixture = Fixture::new("huge-lock")
        .manifest(&[])
        .lock_text(&" ".repeat(stav::MAX_SOURCE_LEN + 1));
    let error = fixture.packages().expect_err("the lock is too large");
    assert!(error.to_string().contains("is larger than"), "{error}");
}

#[test]
fn a_cached_manifest_overlay_uses_dependency_rules_without_changing_disk_reads() {
    let fixture = Fixture::new("cached-overlay")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[]);
    let path = fixture.cache.join(tree(A_HASH)).join("stav.pkg.stav");
    for root in [fixture.project(), fixture.cache.join(tree(A_HASH))] {
        let error = Packages::from_lock_with_manifests(root, &fixture.cache, |requested| {
            (requested == path)
                .then(|| "name = \"a\"\nversion = \"1\"\ndeps.b.path = \"../b\"\n".to_owned())
        })
        .unwrap_err();
        assert!(error.to_string().contains("E0726"), "{error}");
    }
    fixture.packages().expect("the manifest on disk is valid");
}

#[test]
fn an_unsaved_root_manifest_requires_its_directory() {
    let fixture = Fixture::new("unsaved-root");
    fs::write(fixture.project().join("file"), "").unwrap();
    for suffix in ["missing", "file"] {
        let dir = fixture.project().join(suffix);
        let error = Packages::from_lock_with_manifests(&dir, &fixture.cache, |_| {
            Some("name = \"app\"\nversion = \"1\"\n".to_owned())
        })
        .unwrap_err();
        assert!(
            matches!(&error, PackageError::Io { path, .. } if *path == dir.join("stav.pkg.stav")),
            "{error}"
        );
    }
}

#[cfg(unix)]
#[test]
fn supplied_manifests_require_a_possible_file_in_each_package_location() {
    use std::os::unix::fs::symlink;

    let valid = "name = \"app\"\nversion = \"1\"\n";
    for location in ["root", "local", "cached"] {
        let fixture = Fixture::new(&format!("supplied-{location}"));
        let (fixture, dir) = match location {
            "root" => {
                let dir = fixture.project();
                (fixture.manifest(&[]).lock(&[]), dir)
            }
            "local" => {
                let dir = fixture.project().join("../a");
                (
                    fixture
                        .manifest_text("name = \"app\"\nversion = \"1\"\ndeps.a.path = \"../a\"\n")
                        .lock_text(PATH_LOCK)
                        .local("a", &[], &[]),
                    dir,
                )
            }
            _ => {
                let dir = fixture.cache.join(tree(A_HASH));
                (
                    fixture
                        .manifest(&[("a", A_URL)])
                        .lock(&[("a", "1", A_URL, A_HASH)])
                        .package("a", A_HASH, &[], &[]),
                    dir,
                )
            }
        };
        let manifest = dir.join("stav.pkg.stav");
        let load = || {
            Packages::from_lock_with_manifests(fixture.project(), &fixture.cache, |path| {
                (path == manifest).then(|| valid.to_owned())
            })
        };
        fs::remove_file(&manifest).unwrap();
        load().expect("an unsaved manifest can supply the missing file");
        fs::create_dir(&manifest).unwrap();
        assert_eq!(
            load().unwrap_err().to_string(),
            fixture.packages().unwrap_err().to_string()
        );
        fs::remove_dir(&manifest).unwrap();
        fs::write(dir.join("file"), "").unwrap();
        for target in [
            "stav.pkg.stav",
            "/dev/null",
            "missing/new",
            "file/new",
            "missing/../new",
            "file/../new",
            "new/",
            "new/.",
            "file/",
            "file/.",
        ] {
            symlink(target, &manifest).unwrap();
            let disk = fixture.packages().unwrap_err().to_string();
            assert_eq!(
                load().unwrap_err().to_string(),
                disk,
                "{location}: {target}"
            );
            fs::remove_file(&manifest).unwrap();
        }
        if location != "local" {
            // Local dependency hashing also checks the entries on disk.
            symlink("new", dir.join("middle")).unwrap();
            symlink("middle", &manifest).unwrap();
            load().expect("a valid link chain can select an unsaved file");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_cached_package_module_cannot_link_to_a_manifest() {
    let fixture = Fixture::new("linked-manifest")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("nested/demo.config.stav", twice())])
        .file("main.stav", USES_TWICE);
    let package = fixture.cache.join(tree(A_HASH));
    std::os::unix::fs::symlink("demo.config.stav", package.join("nested/stav.pkg.stav")).unwrap();
    std::os::unix::fs::symlink("nested/stav.pkg.stav", package.join("lib.stav")).unwrap();
    let errors = fixture.errors();
    assert!(errors.contains("package manifest"), "{errors}");
    fs::remove_file(package.join("lib.stav")).unwrap();
    std::os::unix::fs::symlink("nested/demo.config.stav", package.join("lib.stav")).unwrap();
    fixture
        .run(stav::Profile::Config)
        .expect("the dotted module checks");
}

#[cfg(unix)]
#[test]
fn a_path_dependency_disk_error_names_its_declared_directory() {
    let fixture = Fixture::new("declared-directory")
        .manifest_text("name = \"root\"\nversion = \"1\"\ndeps.a.path = \"vendor\"\n")
        .lock_text(&PATH_LOCK.replace("../a", "vendor"))
        .local("real", &[], &[]);
    let vendor = fixture.project().join("vendor");
    std::os::unix::fs::symlink(fixture.dir.join("real"), &vendor).unwrap();
    let manifest = vendor.join("stav.pkg.stav");
    fs::write(&manifest, "name = \"a\"\nversion = 42\n").unwrap();
    let PackageError::Manifest(errors) = fixture.packages().unwrap_err() else {
        panic!("expected a manifest diagnostic");
    };
    let item = errors.iter().next().unwrap();
    assert_eq!(item.diagnostic.code, "E0401");
    assert_eq!(errors.file_name(item.file.unwrap()), manifest.to_str());
    fs::remove_file(&manifest).unwrap();
    assert!(matches!(fixture.packages(), Err(PackageError::Io { path, .. }) if path == manifest));
}

#[cfg(unix)]
#[test]
fn stored_paths_keep_the_final_symlink_even_when_its_target_is_missing() {
    use stav::packages::stored_path;

    let fixture = Fixture::new("stored-link-name");
    let link = fixture.project().join("Data");
    std::os::unix::fs::symlink("missing", &link).unwrap();
    assert_eq!(stored_path(&link), link);
    let alternate = link.with_file_name("data");
    let expected = if alternate.symlink_metadata().is_ok() {
        &link
    } else {
        &alternate
    };
    assert_eq!(&stored_path(&alternate), expected);
}

#[cfg(unix)]
#[test]
fn hard_links_keep_distinct_manifest_roles_in_a_search_only_directory() {
    use stav::packages::{exact_entry_metadata, manifest_path, stored_path};
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new("hard-link-names");
    let dir = fixture.project();
    let reserved = dir.join("stav.pkg.stav");
    let ordinary = dir.join("STAV.PKG.stav");
    fs::write(&reserved, "").unwrap();
    if ordinary.exists() {
        return;
    }
    fs::hard_link(&reserved, &ordinary).unwrap();
    let uppercase = dir.join("STAV.PKG.STAV");
    let unicode = dir.join("ſtav.pkg.stav");
    fs::hard_link(&reserved, &uppercase).unwrap();
    fs::hard_link(&reserved, &unicode).unwrap();
    let permissions = dir.metadata().unwrap().permissions();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
    let paths = [
        manifest_path(&ordinary).unwrap(),
        manifest_path(&uppercase).unwrap(),
        manifest_path(&unicode).unwrap(),
        manifest_path(&reserved).unwrap(),
    ];
    let exact = exact_entry_metadata(&ordinary);
    let stored = stored_path(&ordinary);
    fs::set_permissions(&dir, permissions).unwrap();
    assert_eq!(paths, [None, None, None, Some(reserved)]);
    assert!(exact.is_ok());
    assert_eq!(stored, ordinary);
}

#[cfg(unix)]
#[test]
fn ambiguous_manifest_spellings_in_a_package_cannot_supply_module_source() {
    use stav::packages::manifest_path;
    use std::os::unix::fs::{PermissionsExt, symlink};

    let fixture = Fixture::new("ambiguous-package-module")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[])
        .file("main.stav", USES_TWICE);
    let package = fixture.cache.join(tree(A_HASH)).canonicalize().unwrap();
    let module = package.join("lib.stav");
    let legacy = fixture.dir.join("stav.pkg");
    let alias = fixture.dir.join("alias.stav");
    symlink(&module, &legacy).unwrap();
    symlink("stav.pkg", &alias).unwrap();
    for reserved in ["stav.pkg.stav", "stav.pkg"] {
        let dir = package.join(format!("{reserved}-files"));
        fs::create_dir(&dir).unwrap();
        let exact = dir.join(reserved);
        let upper = dir.join(reserved.to_ascii_uppercase());
        fs::write(&exact, twice()).unwrap();
        let insensitive = upper.exists();
        if insensitive {
            for i in 1..16 {
                fs::hard_link(&exact, dir.join(format!("other-{i}"))).unwrap();
            }
        } else {
            fs::hard_link(&exact, &upper).unwrap();
            for (i, byte) in reserved.bytes().enumerate() {
                if byte.is_ascii_lowercase() {
                    let mut variant = reserved.to_owned();
                    variant[i..=i].make_ascii_uppercase();
                    fs::hard_link(&exact, dir.join(variant)).unwrap();
                }
            }
        }
        symlink(&upper, &module).unwrap();
        let permissions = dir.metadata().unwrap().permissions();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
        let denied = fs::read_dir(&dir).is_err();
        let selected = manifest_path(&module);
        let through_legacy = manifest_path(&alias);
        let result = fixture.run(stav::Profile::Config);
        let exact_role = manifest_path(&exact);
        fs::set_permissions(&dir, permissions).unwrap();
        assert_eq!(exact_role.unwrap(), Some(exact.clone()));
        if denied {
            let message = selected.unwrap_err().to_string();
            for detail in [
                upper.to_str().unwrap(),
                "ambiguous",
                reserved,
                "allow directory listing",
            ] {
                assert!(message.contains(detail), "{message}");
            }
            let errors = result.unwrap_err();
            let message_with_legacy = through_legacy.unwrap_err().to_string();
            for detail in [
                alias.display().to_string(),
                upper.display().to_string(),
                "allow directory listing".to_owned(),
                format!("`{}` was renamed to `stav.pkg.stav`", legacy.display()),
            ] {
                assert!(
                    message_with_legacy.contains(&detail),
                    "{message_with_legacy}"
                );
            }
            assert!(
                errors.contains("E0701") && errors.contains(&message),
                "{errors}"
            );
        }
        assert_eq!(
            manifest_path(&module).unwrap(),
            insensitive.then_some(exact)
        );
        if !insensitive {
            fixture.run(stav::Profile::Config).unwrap();
        }
        fs::remove_file(&module).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn separate_case_spellings_can_account_for_all_links() {
    use stav::packages::same_entry_alias;

    let fixture = Fixture::new("case-links");
    let dir = fixture.project();
    let original = dir.join("ab");
    let alternate = dir.join("AB");
    fs::write(&original, "").unwrap();
    if alternate.exists() {
        return;
    }
    for name in ["Ab", "aB", "AB"] {
        fs::hard_link(&original, dir.join(name)).unwrap();
    }
    assert!(!same_entry_alias(&original, &alternate));
    assert!(!same_entry_alias(&alternate, &original));
}

#[cfg(unix)]
#[test]
fn external_hard_links_preserve_search_only_manifest_aliases() {
    use stav::packages::{manifest_path, same_entry_alias};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let fixture = Fixture::new("external-links");
    let dir = fixture.project();
    let permissions = dir.metadata().unwrap().permissions();
    for name in ["stav.pkg.stav", "stav.pkg"] {
        let reserved = dir.join(name);
        let alternate = dir.join(name.to_ascii_uppercase());
        for link in [false, true] {
            if link {
                symlink("missing", &reserved).unwrap();
            } else {
                fs::write(&reserved, "").unwrap();
            }
            let alias = alternate.symlink_metadata().is_ok();
            for count in 1..=3 {
                fs::hard_link(&reserved, fixture.dir.join(format!("outside-{count}"))).unwrap();
                fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
                let selected = manifest_path(&alternate).unwrap();
                let same = same_entry_alias(&alternate, &reserved);
                fs::set_permissions(&dir, permissions.clone()).unwrap();
                assert_eq!(same, alias);
                assert_eq!(selected.as_ref(), alias.then_some(&reserved));
            }
            for count in 1..=3 {
                fs::remove_file(fixture.dir.join(format!("outside-{count}"))).unwrap();
            }
            fs::remove_file(&reserved).unwrap();
        }
    }
}

#[test]
fn unicode_manifest_names_follow_the_stored_entry() {
    use stav::packages::{manifest_path, stored_path};

    let fixture = Fixture::new("unicode-manifest");
    let dir = fixture.project();
    for (name, alias) in [
        ("stav.pkg.stav", "ſtav.pkg.stav"),
        ("stav.pkg.stav", "stav.pKg.stav"),
        ("stav.pkg", "ſtav.pkg"),
    ] {
        let reserved = dir.join(name);
        let alternate = dir.join(alias);
        fs::write(&reserved, "").unwrap();
        if alternate.exists() {
            assert_eq!(stored_path(&alternate), reserved);
            assert_eq!(manifest_path(&alternate).unwrap().as_ref(), Some(&reserved));
        } else {
            fs::hard_link(&reserved, &alternate).unwrap();
            assert_eq!(manifest_path(&alternate).unwrap(), None);
            fs::remove_file(&alternate).unwrap();
        }
        fs::remove_file(&reserved).unwrap();
        fs::write(&alternate, "").unwrap();
        assert_eq!(manifest_path(&alternate).unwrap(), None);
        if reserved.exists() {
            assert_eq!(manifest_path(&reserved).unwrap(), None);
            let entry = fs::read_dir(&dir).unwrap().next().unwrap().unwrap();
            assert_eq!(stored_path(&reserved), entry.path());
        }
        fs::remove_file(&alternate).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn search_only_manifest_lookups_distinguish_aliases_from_separate_links() {
    use stav::packages::{exact_entry_metadata, manifest_spelling};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let fixture = Fixture::new("search-only-manifest-alias");
    let dir = fixture.project();
    let target = dir.join("demo.config.stav");
    fs::write(&target, "").unwrap();
    let permissions = dir.metadata().unwrap().permissions();
    for (marker, spelling) in [("stav.pkg.stav", "ſtav.pkg.stav"), ("stav.pkg", "ſtav.pkg")] {
        let reserved = dir.join(marker);
        let alternate = dir.join(spelling);
        symlink(&target, &reserved).unwrap();
        let alias = alternate.symlink_metadata().is_ok();
        if !alias {
            symlink(&target, &alternate).unwrap();
        }
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
        let selected = manifest_spelling(alternate.clone());
        let exact = exact_entry_metadata(&alternate);
        fs::set_permissions(&dir, permissions.clone()).unwrap();
        if alias {
            assert_eq!(selected, reserved);
            assert!(exact.is_err());
        } else {
            assert_eq!(selected, alternate);
            fs::remove_file(&alternate).unwrap();
            fs::hard_link(&reserved, &alternate).unwrap();
            let uppercase = dir.join(spelling.to_ascii_uppercase());
            if uppercase.symlink_metadata().is_err() {
                fs::hard_link(&reserved, &uppercase).unwrap();
            }
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o111)).unwrap();
            let selected = manifest_spelling(alternate.clone());
            fs::set_permissions(&dir, permissions.clone()).unwrap();
            assert_eq!(selected, alternate);
        }
    }
}

#[test]
fn cache_membership_and_manifest_rules_follow_stored_directory_names() {
    use stav::packages::{check_manifest, in_package_cache, stored_path};

    let fixture = Fixture::new("cache-spellings");
    let cache = fixture.cache.join("stav/pkgs");
    let digest = tree(A_HASH);
    let downloaded = cache.join(&digest);
    fs::create_dir_all(&downloaded).unwrap();
    fs::write(cache.join("active"), "").unwrap();
    fs::write(downloaded.join("downloaded"), "").unwrap();
    let source = "name = \"a\"\nversion = \"1\"\ndeps.b.path = \"../b\"\n";
    for ancestor in ["cache", "CACHE"] {
        for basename in ["pkgs", "PKGS"] {
            for child in [digest.clone(), format!("b3-{}", "A".repeat(64))] {
                let parent = fixture.dir.join(ancestor).join("stav").join(basename);
                let dir = parent.join(&child);
                fs::create_dir_all(&dir).unwrap();
                let active = parent.join("active").exists();
                let restricted = dir.join("downloaded").exists();
                let path = dir.join("stav.pkg.stav");
                fs::write(&path, source).unwrap();
                assert_eq!(in_package_cache(&dir, &cache), active, "{dir:?}");
                assert_eq!(in_package_cache(&path, &cache), active, "{path:?}");
                let checked = check_manifest(&path, source, Some(&cache));
                if restricted {
                    let errors = checked.unwrap_err();
                    assert!(errors.to_string().contains("E0726"), "{path:?}: {errors}");
                    assert_eq!(stored_path(&path), downloaded.join("stav.pkg.stav"));
                } else {
                    checked.unwrap();
                }
            }
        }
    }
}

#[test]
fn stored_paths_keep_parent_steps_and_missing_components() {
    use stav::packages::stored_path;

    let fixture = Fixture::new("stored-ancestors");
    let dir = fixture.project().join("Café");
    fs::create_dir_all(dir.join("Child")).unwrap();
    let alternate = fixture.project().join("Cafe\u{301}");
    let normalized = if alternate.exists() { &dir } else { &alternate };
    fs::create_dir_all(alternate.join("Child")).unwrap();
    let selected = alternate.join("CHILD");
    let child = if selected.exists() { "Child" } else { "CHILD" };
    let suffix = "./../missing//part/";
    assert_eq!(
        stored_path(&selected.join(suffix)).as_os_str(),
        normalized.join(child).join(suffix).as_os_str(),
    );
}

#[test]
fn an_exact_hard_link_with_an_unrelated_name_remains_an_ordinary_program() {
    use stav::packages::{manifest_path, stored_path};

    let fixture = Fixture::new("stored-hard-link");
    let manifest = fixture.project().join("stav.pkg.stav");
    let program = fixture.project().join("demo.config.stav");
    fs::write(&manifest, "").unwrap();
    fs::hard_link(&manifest, &program).unwrap();
    assert_eq!(manifest_path(&program).unwrap(), None);
    assert_eq!(stored_path(&program), program);
    assert_eq!(manifest_path(&manifest).unwrap(), Some(manifest));
}

#[cfg(unix)]
#[test]
fn normalization_aliases_of_ordinary_hard_links_keep_their_program_role() {
    use stav::packages::{exact_entry_metadata, manifest_path, stored_path};

    let fixture = Fixture::new("normalized-hard-links");
    let dir = fixture.project();
    let composed = dir.join("caf\u{e9}.stav");
    let decomposed = dir.join("cafe\u{301}.stav");
    fs::write(&composed, "").unwrap();
    if !decomposed.try_exists().unwrap() {
        return;
    }
    let stored = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    let alias = if stored == composed {
        &decomposed
    } else {
        assert_eq!(stored, decomposed);
        &composed
    };
    for marker in ["stav.pkg.stav", "stav.pkg"] {
        let reserved = dir.join(marker);
        fs::hard_link(&stored, &reserved).unwrap();
        let other = dir.join("demo.config.stav");
        for multiple in [false, true] {
            if multiple {
                fs::hard_link(&stored, &other).unwrap();
            }
            assert_eq!(manifest_path(alias).unwrap(), None);
            assert_eq!(manifest_path(&stored).unwrap(), None);
            assert_eq!(manifest_path(&reserved).unwrap().as_ref(), Some(&reserved));
            assert_eq!(&stored_path(alias), if multiple { alias } else { &stored });
            assert!(exact_entry_metadata(alias).is_err());
        }
        fs::remove_file(&other).unwrap();
        fs::remove_file(&reserved).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn cache_roles_follow_case_aliases_of_the_cache_and_selected_storage() {
    use stav::packages::{check_manifest, in_package_cache};
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("case-cache");
    let cache = fixture.dir.join("CACHE");
    if !cache.is_dir() {
        return;
    }
    let entry = cache.join(tree(A_HASH));
    let storage = fixture.project();
    let alternate = fixture.dir.join("PROJECT");
    fs::create_dir(storage.join("child")).unwrap();
    symlink(&storage, &entry).unwrap();
    symlink(alternate.join("child"), storage.join("hop")).unwrap();
    symlink(&entry, fixture.dir.join("linked")).unwrap();
    let source = "name = \"a\"\nversion = \"1\"\ndeps.b.path = \"../b\"\n";
    for directory in [&entry, &entry.join("hop/.."), &fixture.dir.join("linked")] {
        assert!(in_package_cache(directory, &fixture.cache), "{directory:?}");
        let path = directory.join("stav.pkg.stav");
        let errors = check_manifest(&path, source, Some(&fixture.cache)).unwrap_err();
        assert!(errors.to_string().contains("E0726"));
    }
    assert!(!in_package_cache(&alternate, &fixture.cache));
}

#[cfg(unix)]
#[test]
fn manifest_paths_keep_the_first_reserved_name_through_directory_aliases() {
    use stav::packages::manifest_path;
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("manifest-names");
    let dir = fixture.project();
    let alias = fixture.dir.join("alias");
    symlink(&dir, &alias).unwrap();
    symlink("stav.pkg.stav", dir.join("entry.stav")).unwrap();
    symlink("demo.config.stav", dir.join("stav.pkg.stav")).unwrap();
    fs::write(dir.join("demo.config.stav"), "").unwrap();
    symlink("loop.stav", dir.join("loop.stav")).unwrap();
    for name in ["entry.stav", "stav.pkg.stav"] {
        assert_eq!(
            manifest_path(&alias.join(name)).unwrap(),
            Some(alias.join("stav.pkg.stav"))
        );
    }
    let cycle = alias.join("loop.stav");
    let error = manifest_path(&cycle).unwrap_err().to_string();
    assert!(error.contains(cycle.to_str().unwrap()), "{error}");
    assert!(
        error.contains(&cycle.metadata().unwrap_err().to_string()),
        "{error}"
    );
    for name in ["demo.config.stav", "lock.stav"] {
        assert_eq!(manifest_path(&alias.join(name)).unwrap(), None);
    }
}

#[cfg(unix)]
#[test]
fn unresolved_link_chains_report_the_limit_and_any_earlier_legacy_name() {
    use stav::packages::manifest_path;
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("link-limit");
    let root = fixture.project();
    let legacy = root.join("stav.pkg");
    let selected = root.join("selected.stav");
    let current = root.join("stav.pkg.stav");
    symlink("stav.pkg", &selected).unwrap();
    symlink("0", &legacy).unwrap();
    for i in 0..63 {
        symlink((i + 1).to_string(), root.join(i.to_string())).unwrap();
    }
    symlink("stav.pkg.stav", root.join("63")).unwrap();
    for (path, saw_legacy) in [(&selected, true), (&root.join("0"), false)] {
        let error = manifest_path(path).unwrap_err().to_string();
        assert!(error.contains(path.to_str().unwrap()), "{error}");
        assert!(error.contains("file link inspection limit"), "{error}");
        if let Err(cause) = path.metadata() {
            assert!(error.contains(&cause.to_string()), "{error}");
        }
        assert_eq!(error.contains("was renamed"), saw_legacy, "{error}");
        if saw_legacy {
            assert!(error.contains(legacy.to_str().unwrap()), "{error}");
        }
    }
    assert_eq!(manifest_path(&root.join("1")).unwrap(), Some(current));
    assert_eq!(manifest_path(&legacy).unwrap(), Some(legacy));
    symlink("absent", root.join("dangling.stav")).unwrap();
    assert_eq!(manifest_path(&root.join("dangling.stav")).unwrap(), None);
}

#[cfg(unix)]
#[test]
fn cache_protection_follows_directory_links_to_external_storage() {
    use stav::packages::{check_manifest, in_package_cache};
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("external-cache-entry");
    let base = &fixture.dir;
    let name = tree(A_HASH);
    let external = fixture.project();
    let entry = fixture.cache.join(&name);
    fs::create_dir(external.join("nested")).unwrap();
    symlink("../project", &entry).unwrap();
    symlink("cache", base.join("cache-alias")).unwrap();
    symlink(
        Path::new("cache-alias").join(&name).join("."),
        base.join("hop"),
    )
    .unwrap();
    symlink("hop/.", base.join("local")).unwrap();
    symlink("local/nested", base.join("nested-alias")).unwrap();
    symlink("project", base.join("ordinary")).unwrap();
    symlink("../project", fixture.cache.join("b3-short")).unwrap();
    let source = "name = \"a\"\nversion = \"1\"\ndeps.b.path = \"../b\"\n";
    fs::write(external.join("stav.pkg"), source).unwrap();
    symlink("stav.pkg", external.join("stav.pkg.stav")).unwrap();
    symlink(
        "local/nested/./../stav.pkg.stav",
        base.join("selected.stav"),
    )
    .unwrap();
    symlink("nested-alias/../.", base.join("returned")).unwrap();
    symlink("local/../project", base.join("outside")).unwrap();
    symlink("cycle", base.join("cycle")).unwrap();
    let case_alias = fixture.cache.join(format!("b3-{}", "A".repeat(64)));
    if case_alias.is_dir() {
        let selected = case_alias.join("stav.pkg.stav");
        let alias = base.join("selected-by-case.stav");
        symlink(&selected, &alias).unwrap();
        for path in [selected, alias] {
            let errors = check_manifest(&path, source, Some(&fixture.cache)).unwrap_err();
            assert!(errors.to_string().contains("E0726"), "{errors}");
        }
    }
    let uppercase = fixture.cache.join(format!("b3-{}", "C".repeat(64)));
    symlink("../project", &uppercase).unwrap();
    symlink("project", base.join(&name)).unwrap();
    fs::create_dir(external.join("nested/child")).unwrap();
    symlink(external.join("nested"), external.join("absolute-child")).unwrap();
    let normal_entry = fixture.cache.join(tree(B_HASH));
    fs::create_dir_all(normal_entry.join("nested")).unwrap();

    for (dir, protected, downloaded) in [
        (entry.join("nested/.."), true, true),
        (entry.join("nested/child/.."), true, false),
        (entry.join("nested/child/../.."), true, true),
        (entry.join("absolute-child/.."), true, true),
        (entry.join(".."), false, false),
        (entry, true, true),
        (normal_entry.join("nested/.."), true, true),
        (normal_entry.join(".."), true, false),
        (base.join("cache-alias").join(&name), true, true),
        (base.join("hop"), true, true),
        (base.join("local/."), true, true),
        (base.join("local/nested"), true, false),
        (base.join("nested-alias"), true, false),
        (base.join("nested-alias/.."), true, true),
        (base.join("returned"), true, true),
        (base.join("returned/nested"), true, false),
        (base.join("outside"), false, false),
        (base.join("cycle"), false, false),
        (uppercase, true, false),
        (base.join(&name), false, false),
        (base.join("ordinary/nested/.."), false, false),
        (fixture.cache.join("b3-short"), true, false),
        (external, false, false),
        (base.join("ordinary"), false, false),
        (base.join("local/../project"), false, false),
    ] {
        assert_eq!(in_package_cache(&dir, &fixture.cache), protected, "{dir:?}");
        let path = dir.join("stav.pkg.stav");
        let result = check_manifest(&path, source, Some(&fixture.cache));
        if downloaded {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("E0726"), "{error}");
            assert!(
                error.contains(&format!("{}:3:15", path.display())),
                "{error}"
            );
        } else {
            result.unwrap();
        }
    }
    let selected = base.join("selected.stav");
    assert!(in_package_cache(&selected, &fixture.cache));
    let error = check_manifest(&selected, source, Some(&fixture.cache))
        .unwrap_err()
        .to_string();
    assert!(error.contains("E0726"), "{error}");
    assert!(
        error.contains(&format!("{}:3:15", selected.display())),
        "{error}"
    );
}

#[cfg(unix)]
#[test]
fn cache_roles_follow_selected_links_back_into_the_same_tree() {
    use stav::packages::{check_manifest, in_package_cache};
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("cache-tree-reentry");
    let storage = fixture.dir.join("storage");
    let package = storage.join("pkg");
    let alternate = fixture.dir.join("alternate");
    let entry = fixture.cache.join(tree(A_HASH));
    fs::create_dir_all(package.join("child")).unwrap();
    symlink(&package, &entry).unwrap();
    symlink(&storage, &alternate).unwrap();
    symlink(alternate.join("pkg/child"), package.join("hop")).unwrap();
    symlink(entry.join("child"), fixture.dir.join("selected-child")).unwrap();
    let second = storage.join("second");
    fs::create_dir(&second).unwrap();
    let second_entry = fixture.cache.join(tree(B_HASH));
    symlink(&second, &second_entry).unwrap();
    symlink(&second_entry, package.join("other")).unwrap();
    symlink(alternate.join("pkg/child"), second.join("back")).unwrap();
    symlink(package.join("stav.pkg.stav"), package.join("absolute.stav")).unwrap();
    symlink("../pkg/stav.pkg.stav", package.join("relative.stav")).unwrap();
    symlink(
        alternate.join("pkg/stav.pkg.stav"),
        package.join("another.stav"),
    )
    .unwrap();
    let source = "name = \"a\"\nversion = \"1\"\ndeps.b.path = \"../b\"\n";
    fs::write(package.join("stav.pkg.stav"), source).unwrap();
    fs::write(package.join("demo.config.stav"), "").unwrap();
    assert!(!in_package_cache(&entry.join("hop/../.."), &fixture.cache));
    for (dir, cached) in [
        (entry.clone(), true),
        (entry.join("hop/.."), true),
        (entry.join("other/back/.."), true),
        (fixture.dir.join("selected-child/../hop/.."), true),
        (entry.join("../pkg/hop/.."), false),
        (entry.join("other/../pkg/hop/.."), false),
        (alternate.join("pkg/hop/.."), false),
    ] {
        assert_eq!(in_package_cache(&dir, &fixture.cache), cached, "{dir:?}");
        for name in [
            "stav.pkg.stav",
            "absolute.stav",
            "relative.stav",
            "another.stav",
            "demo.config.stav",
        ] {
            let path = dir.join(name);
            let result = check_manifest(&path, source, Some(&fixture.cache));
            assert_eq!(in_package_cache(&path, &fixture.cache), cached, "{path:?}");
            if cached && name != "demo.config.stav" {
                let error = result.unwrap_err().to_string();
                assert!(error.contains("E0726"), "{error}");
                assert!(
                    error.contains(&format!("{}:3:15", path.display())),
                    "{error}"
                );
            } else {
                result.unwrap();
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn package_module_links_check_the_resolved_directory_spelling() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let fixture = Fixture::new("package-root-spelling")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[])
        .file("main.stav", USES_TWICE);
    let cache_entry = fixture.cache.join(tree(A_HASH));
    let parent = fixture.dir.join("storage");
    fs::create_dir(&parent).unwrap();
    let repo = parent.join("repo");
    fs::rename(&cache_entry, &repo).unwrap();
    symlink(&repo, &cache_entry).unwrap();
    let alternate = parent.join("REPO");
    let alias = alternate.is_dir();
    if !alias {
        fs::create_dir(&alternate).unwrap();
    }
    let outside = parent.join("outside");
    fs::create_dir(&outside).unwrap();
    let permissions = parent.metadata().unwrap().permissions();
    for (directory, inside) in [(&repo, true), (&alternate, alias), (&outside, false)] {
        for name in ["stav.pkg", "demo.config.stav"] {
            fs::write(directory.join(name), twice()).unwrap();
            let target = Path::new("..")
                .join(directory.file_name().unwrap())
                .join(name);
            let module = repo.join("lib.stav");
            symlink(target, &module).unwrap();
            for mode in [0o755, 0o111] {
                fs::set_permissions(&parent, fs::Permissions::from_mode(mode)).unwrap();
                let result = fixture.run(stav::Profile::Config);
                fs::set_permissions(&parent, permissions.clone()).unwrap();
                if !inside {
                    let error = result.unwrap_err();
                    assert!(error.contains("E0702"), "{error}");
                } else if name == "stav.pkg" {
                    let error = result.unwrap_err();
                    assert!(
                        error.contains("stav.pkg` was renamed to `stav.pkg.stav`"),
                        "{error}"
                    );
                } else {
                    result.unwrap();
                }
            }
            fs::remove_file(module).unwrap();
        }
    }
}

#[cfg(unix)]
#[test]
fn cached_module_links_confine_the_manifest_and_the_missing_target() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("missing-module-boundary")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[])
        .file("main.stav", USES_TWICE);
    let package = fixture.cache.join(tree(A_HASH));
    let inside = package.join("sub");
    let outside = fixture.dir.join("outside");
    fs::create_dir(&inside).unwrap();
    fs::create_dir(&outside).unwrap();
    symlink(&inside, package.join("inside")).unwrap();
    symlink(&outside, package.join("outside")).unwrap();
    let module = package.join("lib.stav");
    for (target, expected) in [
        ("inside/absent/missing", "E0701"),
        ("outside/absent/missing", "E0702"),
        ("inside/../missing", "E0701"),
        ("outside/../missing", "E0702"),
    ] {
        symlink(target, &module).unwrap();
        let errors = fixture.errors();
        assert!(
            errors.contains(expected) && errors.contains("pkg/a/lib.stav"),
            "{errors}"
        );
        assert!(!errors.contains("was renamed"), "{errors}");
        fs::remove_file(&module).unwrap();
    }
    for role in ["inside", "outside"] {
        let marker = package.join(role).join("stav.pkg");
        symlink(Path::new(role).join("stav.pkg"), &module).unwrap();
        for target in ["inside", "outside"] {
            let directory = package.join(target);
            fs::write(directory.join("present"), twice()).unwrap();
            symlink("absent/directory", directory.join("dangling")).unwrap();
            for suffix in [
                "missing",
                "absent/sub/missing",
                "dangling/missing",
                "present",
            ] {
                symlink(directory.join(suffix), &marker).unwrap();
                let errors = fixture.errors();
                assert!(errors.contains("pkg/a/lib.stav"), "{errors}");
                if role == "inside" && target == "inside" {
                    assert!(
                        errors.contains("E0701") && errors.contains("was renamed"),
                        "{errors}"
                    );
                    if let Err(cause) = module.canonicalize() {
                        assert!(errors.contains(&cause.to_string()), "{errors}");
                    }
                } else {
                    assert!(
                        errors.contains("E0702") && !errors.contains("was renamed"),
                        "{errors}"
                    );
                }
                fs::remove_file(&marker).unwrap();
            }
            fs::remove_file(directory.join("dangling")).unwrap();
        }
        fs::remove_file(&module).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn package_module_links_distinguish_current_and_legacy_manifests() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("legacy-package-module")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[("nested/demo.config.stav", twice())])
        .file("main.stav", USES_TWICE);
    let package = fixture.cache.join(tree(A_HASH));
    symlink("nested/stav.pkg", package.join("lib.stav")).unwrap();
    let errors = fixture.errors();
    assert!(
        errors.contains("`pkg/a/lib.stav` does not exist"),
        "{errors}"
    );
    assert!(!errors.contains("was renamed"), "{errors}");

    let legacy = package.join("nested/stav.pkg");
    symlink("stav.pkg.stav", &legacy).unwrap();
    let cause = legacy.canonicalize().unwrap_err().to_string();
    let errors = fixture.errors();
    assert!(errors.contains(&cause), "{errors}");
    assert!(
        errors.contains("stav.pkg` was renamed to `stav.pkg.stav`"),
        "{errors}"
    );

    fs::remove_file(&legacy).unwrap();
    symlink("demo.config.stav", &legacy).unwrap();
    let errors = fixture.errors();
    assert!(
        errors.contains("stav.pkg` was renamed to `stav.pkg.stav`"),
        "{errors}"
    );

    fs::rename(
        package.join("nested/demo.config.stav"),
        package.join("nested/stav.pkg.stav"),
    )
    .unwrap();
    symlink("stav.pkg.stav", package.join("nested/demo.config.stav")).unwrap();
    let errors = fixture.errors();
    assert!(
        errors.contains("a package manifest cannot be used as program source"),
        "{errors}"
    );
}

#[test]
fn missing_manifest_names_require_a_possible_file() {
    use stav::packages::manifest_path;

    let fixture = Fixture::new("missing-manifest-roles");
    let root = fixture.project();
    fs::write(root.join("file"), "").unwrap();
    for name in ["stav.pkg", "stav.pkg.stav"] {
        let unsaved = root.join(name);
        assert_eq!(manifest_path(&unsaved).unwrap().as_ref(), Some(&unsaved));
        assert_eq!(
            manifest_path(&root.join("missing").join(name)).unwrap(),
            None
        );
        let invalid = root.join("file").join(name);
        let cause = invalid.symlink_metadata().unwrap_err();
        let result = manifest_path(&invalid);
        if cause.kind() == std::io::ErrorKind::NotFound {
            assert_eq!(result.unwrap(), None);
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.kind(), cause.kind());
            assert!(error.to_string().contains(&cause.to_string()), "{error}");
            assert!(!error.to_string().contains("renamed"), "{error}");
        }
    }
}

#[cfg(unix)]
#[test]
fn only_a_supplied_origin_can_select_a_missing_current_manifest() {
    use stav::packages::{manifest_path, manifest_path_on_disk};
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("disk-and-supplied-manifest");
    let root = fixture.project();
    let entry = root.join("alias.stav");
    let legacy = root.join("stav.pkg");
    let current = root.join("stav.pkg.stav");
    symlink("stav.pkg", &entry).unwrap();
    symlink("stav.pkg.stav", &legacy).unwrap();

    assert_eq!(manifest_path_on_disk(&current).unwrap(), None);
    assert_eq!(
        manifest_path_on_disk(&entry).unwrap().as_ref(),
        Some(&legacy)
    );
    assert_eq!(manifest_path(&entry).unwrap().as_ref(), Some(&current));
    symlink("missing", &current).unwrap();
    assert_eq!(manifest_path_on_disk(&entry).unwrap(), Some(current));
    assert_eq!(
        manifest_path_on_disk(&legacy).unwrap().as_ref(),
        Some(&legacy)
    );
}

#[cfg(unix)]
#[test]
fn a_failed_module_lookup_preserves_only_earlier_verified_legacy_names() {
    use stav::packages::resolve_module_source;
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("invalid-manifest-target");
    let root = fixture.project();
    fs::write(root.join("file"), "").unwrap();
    let target = root.join("file/stav.pkg");
    let cause = target.symlink_metadata().unwrap_err().to_string();
    let legacy = root.join("stav.pkg");
    symlink(&target, &legacy).unwrap();
    let through_legacy = root.join("old.stav");
    symlink(&legacy, &through_legacy).unwrap();
    let ordinary = root.join("ordinary.stav");
    symlink(&target, &ordinary).unwrap();
    for (path, renamed) in [
        (ordinary, false),
        (through_legacy, true),
        (legacy.clone(), true),
    ] {
        let Err(stav::LoadError::Other(message)) =
            resolve_module_source(&path, path.canonicalize(), |_| Ok(()), || false)
        else {
            panic!("expected a module read error");
        };
        assert_eq!(message.matches(&cause).count(), 1, "{message}");
        assert_eq!(message.contains("was renamed"), renamed, "{message}");
        if renamed {
            assert!(message.contains(legacy.to_str().unwrap()), "{message}");
        }
    }
}

#[cfg(unix)]
#[test]
fn failed_cached_module_inspection_confines_the_legacy_manifest() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("failed-module-inspection")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[])
        .file("main.stav", USES_TWICE);
    let package = fixture.cache.join(tree(A_HASH)).canonicalize().unwrap();
    let module = package.join("lib.stav");
    for (directory, inside) in [
        (package.join("sub"), true),
        (fixture.dir.join("outside"), false),
    ] {
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("file"), "").unwrap();
        symlink("loop", directory.join("loop")).unwrap();
        let marker = directory.join("stav.pkg");
        symlink(&marker, &module).unwrap();
        for target in ["file/child", "loop"] {
            symlink(target, &marker).unwrap();
            let cause = module.canonicalize().unwrap_err().to_string();
            let errors = fixture.errors();
            assert!(errors.contains("pkg/a/lib.stav"), "{errors}");
            if inside {
                assert!(
                    errors.contains("E0701") && errors.contains(&cause),
                    "{errors}"
                );
                assert!(
                    errors.contains(&format!(
                        "`{}` was renamed to `stav.pkg.stav`",
                        marker.display()
                    )),
                    "{errors}"
                );
            } else {
                assert!(errors.contains("E0702"), "{errors}");
                assert!(
                    !errors.contains("was renamed") && !errors.contains(marker.to_str().unwrap()),
                    "{errors}"
                );
            }
            fs::remove_file(&marker).unwrap();
        }
        fs::remove_file(&module).unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn cached_module_reports_distinct_lookup_errors_only_for_confined_markers() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("module-lookup-errors")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[])
        .file("main.stav", USES_TWICE);
    let package = fixture.cache.join(tree(A_HASH)).canonicalize().unwrap();
    let selected = package.join("lib.stav");
    let file = package.join("file");
    fs::write(&file, "").unwrap();
    let impossible = file.join("child");
    let inspection = impossible.symlink_metadata().unwrap_err().to_string();
    let mut target = impossible;
    for index in 0..41 {
        let link = package.join(index.to_string());
        symlink(target, &link).unwrap();
        target = link;
    }
    for (dir, inside) in [
        (package.join("sub"), true),
        (fixture.dir.join("outside"), false),
    ] {
        fs::create_dir(&dir).unwrap();
        let marker = dir.join("stav.pkg");
        symlink(&target, &marker).unwrap();
        symlink(&marker, &selected).unwrap();
        let lookup = selected.canonicalize().unwrap_err().to_string();
        assert_ne!(lookup, inspection);
        let errors = fixture.errors();
        assert!(errors.contains("pkg/a/lib.stav"), "{errors}");
        for detail in [
            lookup.as_str(),
            inspection.as_str(),
            marker.to_str().unwrap(),
            "was renamed",
            "E0701",
        ] {
            assert_eq!(
                errors.matches(detail).count(),
                usize::from(inside),
                "{errors}"
            );
        }
        assert_eq!(errors.contains("E0702"), !inside, "{errors}");
        fs::remove_file(&selected).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_locked_module_link_loop_reports_the_legacy_manifest_and_io_error() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("locked-module-loop")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)])
        .package("a", A_HASH, &[], &[])
        .file("main.stav", USES_TWICE);
    let package = fixture.cache.join(tree(A_HASH)).canonicalize().unwrap();
    let sub = package.join("sub");
    fs::create_dir(&sub).unwrap();
    let legacy = sub.join("stav.pkg");
    symlink("stav.pkg", &legacy).unwrap();
    symlink("sub/stav.pkg", package.join("lib.stav")).unwrap();
    let errors = fixture.errors();
    for detail in [
        "E0701".to_owned(),
        "pkg/a/lib.stav".to_owned(),
        legacy.canonicalize().unwrap_err().to_string(),
        format!("`{}` was renamed to `stav.pkg.stav`", legacy.display()),
    ] {
        assert!(errors.contains(&detail), "{errors}");
    }
}

#[cfg(unix)]
#[test]
fn manifest_links_keep_the_directory_spelling_of_each_hop() {
    use stav::packages::{file_link_paths, manifest_path};
    use std::ffi::OsStr;
    use std::os::unix::{ffi::OsStrExt, fs::symlink};

    let fixture = Fixture::new("manifest-spelling");
    let root = fixture.project().join(OsStr::from_bytes(b"pkg-\\xff"));
    fs::create_dir_all(root.join("shared")).unwrap();
    fs::write(root.join("shared/stav.pkg.stav"), "").unwrap();
    symlink("shared/./stav.pkg.stav", root.join("select")).unwrap();
    let selected = root.join(".//select");
    let expected = root.join(".//shared/./stav.pkg.stav");
    assert_eq!(
        manifest_path(&selected).unwrap().unwrap().as_os_str(),
        expected.as_os_str()
    );
    let hops: Vec<_> = file_link_paths(&selected)
        .map(PathBuf::into_os_string)
        .collect();
    assert_eq!(hops, [selected.into_os_string(), expected.into_os_string()]);
}

#[cfg(target_os = "linux")]
#[test]
fn long_relative_link_chains_keep_manifest_and_editor_roles() {
    use stav::packages::{check_manifest, file_link_paths, file_target_until, manifest_path};
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("long-link");
    let root = fixture.project().canonicalize().unwrap();
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    let cached_tree = fixture.cache.join(tree(A_HASH));
    symlink(&nested, &cached_tree).unwrap();
    symlink(&cached_tree, root.join("cached")).unwrap();
    let long = format!("{}.stav", "h".repeat(110));
    let manifest = nested.join("stav.pkg.stav");
    let source = "name = \"app\"\nversion = \"1\"\ndeps.a.path = \"../a\"\n";
    fs::write(&manifest, source).unwrap();
    symlink("stav.pkg.stav", nested.join(&long)).unwrap();
    for (directory, cached) in [("nested", false), ("cached", true)] {
        let alias = root.join("alias.stav");
        symlink(Path::new(directory).join(&long), &alias).unwrap();
        let mut selected = root.clone();
        while selected.as_os_str().len() + "/nested/../alias.stav".len() <= 4080 {
            selected.push("nested/..");
        }
        selected.push("alias.stav");
        assert_eq!(fs::read_to_string(&selected).unwrap(), source);
        let role = manifest_path(&selected).unwrap().unwrap();
        assert_eq!(role.file_name().unwrap(), "stav.pkg.stav");
        assert_eq!(role.canonicalize().unwrap(), manifest);
        assert_eq!(file_link_paths(&selected).last().unwrap(), role);
        assert_eq!(file_target_until(&selected, |_| false).unwrap(), role);
        let result = check_manifest(&selected, source, Some(&fixture.cache));
        if cached {
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("E0726") && error.contains(selected.to_string_lossy().as_ref()),
                "{error}"
            );
        } else {
            result.unwrap();
        }

        fs::remove_file(&manifest).unwrap();
        symlink("open.stav", &manifest).unwrap();
        assert_eq!(manifest_path(&selected).unwrap().unwrap(), role);
        assert_eq!(
            file_target_until(&selected, |hop| hop == role).unwrap(),
            role
        );
        assert_eq!(
            file_link_paths(&selected).last().unwrap(),
            role.with_file_name("open.stav")
        );
        assert_eq!(
            file_target_until(&selected, |_| false).unwrap(),
            role.with_file_name("open.stav")
        );
        fs::remove_file(&manifest).unwrap();
        fs::write(&manifest, source).unwrap();
        fs::remove_file(alias).unwrap();
    }
}

#[cfg(target_os = "linux")]
fn long_directory(fixture: &Fixture, length: usize) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::symlink;

    let component = "d".repeat(100);
    let mut ancestor = PathBuf::from("project");
    for _ in 0..4 {
        ancestor.push(&component);
    }
    let mut dir = fixture.dir.join(&ancestor);
    fs::create_dir_all(&dir).expect("the long directory's ancestor is writable");
    dir = dir.canonicalize().expect("the ancestor exists");
    let mut short = fixture.dir.join("short");
    symlink(ancestor, &short).expect("the short link selects the ancestor");
    while dir.as_os_str().len() < length {
        let len = (length - dir.as_os_str().len()).min(component.len());
        let component = "d".repeat(len);
        dir.push(&component);
        short.push(component);
        fs::create_dir(&short).expect("the long directory is writable through its shorter path");
    }
    (dir, short)
}

#[cfg(target_os = "linux")]
#[test]
fn a_readable_manifest_uses_open_text_when_its_expanded_link_is_too_long() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("long-open-manifest")
        .manifest(&[("a", A_URL)])
        .lock(&[("a", "1", A_URL, A_HASH)]);
    let (cache, short_cache) = long_directory(&fixture, 3909);
    let dir = cache.join(tree(A_HASH));
    let short = short_cache.join(tree(A_HASH));
    fs::create_dir(&short).unwrap();
    let target = "a".repeat(200);
    fs::write(short.join(&target), "name = \"a\"\nversion = \"1\"\n").unwrap();
    symlink(&target, short.join("stav.pkg.stav")).unwrap();
    fs::write(
        short.join(stav::lock::FILE_NAME),
        "format = 1\npackages = exact({})\n",
    )
    .unwrap();
    let manifest = dir.join("stav.pkg.stav");
    assert_eq!(
        dir.join(target).metadata().unwrap_err().raw_os_error(),
        Some(libc::ENAMETOOLONG)
    );

    let project = fixture.project();
    let absent_cache = fixture.dir.join("absent");
    for (root, active_cache) in [(&dir, &absent_cache), (&dir, &cache), (&project, &cache)] {
        Packages::from_lock(root, active_cache).expect("the saved manifest checks");
        let error = Packages::from_lock_with_manifests(root, active_cache, |path| {
            (path == manifest).then(|| "name = \"a\"\nversion = 42\n".to_owned())
        })
        .unwrap_err();
        let PackageError::Manifest(errors) = error else {
            panic!("expected a manifest diagnostic, got {error}");
        };
        let item = errors.iter().next().unwrap();
        assert_eq!(item.diagnostic.code, "E0401");
        assert_eq!(errors.file_name(item.file.unwrap()), manifest.to_str());
    }
}

#[cfg(target_os = "linux")]
fn make_fifo(path: &Path) {
    assert!(
        std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .expect("mkfifo can run")
            .success()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn an_uninspectable_link_in_a_readable_chain_cannot_supply_source() {
    use stav::packages::{check_manifest, file_target_until, manifest_path};
    use std::os::unix::fs::{FileTypeExt, symlink};

    let fixture = Fixture::new("uninspectable-link");
    let (dir, short) = long_directory(&fixture, 4061);
    let target = format!("{}.stav", "h".repeat(110));
    symlink(&target, short.join("alias.stav")).unwrap();
    symlink("alias.stav", short.join("stav.pkg")).unwrap();
    symlink("stav.pkg", short.join("old.stav")).unwrap();
    symlink("stav.pkg.stav", short.join(&target)).unwrap();
    let manifest = short.join("stav.pkg.stav");
    let selected = dir.join("alias.stav");
    assert_eq!(
        dir.join(&target)
            .symlink_metadata()
            .unwrap_err()
            .raw_os_error(),
        Some(libc::ENAMETOOLONG)
    );
    for fifo in [false, true] {
        if fifo {
            make_fifo(&manifest);
            assert!(selected.metadata().unwrap().file_type().is_fifo());
        } else {
            fs::write(&manifest, "").unwrap();
            assert_eq!(fs::read_to_string(&selected).unwrap(), "");
        }
        let error = manifest_path(&selected).unwrap_err().to_string();
        assert!(
            error.contains("Use a shorter path")
                && error.contains(selected.to_string_lossy().as_ref())
        );
        assert!(file_target_until(&selected, |_| false).is_none());
        let old = dir.join("old.stav");
        let error = manifest_path(&old).unwrap_err().to_string();
        assert!(error.contains("Use a shorter path"), "{error}");
        assert!(error.contains(old.to_str().unwrap()), "{error}");
        assert!(
            error.contains(&format!(
                "`{}` was renamed to `stav.pkg.stav`",
                dir.join("stav.pkg").display()
            )),
            "{error}"
        );
        let error = check_manifest(&selected, "", Some(&fixture.cache))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("E0701") && error.contains("Use a shorter path"),
            "{error}"
        );
        fs::remove_file(&manifest).unwrap();
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_uninspectable_directory_link_protects_an_unsaved_cached_manifest() {
    use stav::packages::{check_manifest, in_package_cache};
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("uninspectable-cache");
    let (dir, short) = long_directory(&fixture, 4061);
    let cached = fixture.cache.join(tree(A_HASH));
    fs::create_dir(&cached).unwrap();
    let target = "h".repeat(118);
    symlink(&cached, short.join(&target)).unwrap();
    symlink(&target, short.join("alias")).unwrap();
    let directory = dir.join("alias");
    let manifest = directory.join("stav.pkg.stav");
    assert!(directory.is_dir());
    assert_eq!(
        dir.join(&target)
            .symlink_metadata()
            .unwrap_err()
            .raw_os_error(),
        Some(libc::ENAMETOOLONG)
    );
    assert_eq!(
        manifest.metadata().unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );

    let source = "name = \"app\"\nversion = \"1\"\ndeps.a.path = \"../a\"\n";
    assert!(in_package_cache(&directory, &fixture.cache));
    assert!(in_package_cache(&manifest, &fixture.cache));
    let error = check_manifest(&manifest, source, Some(&fixture.cache))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("E0701") && error.contains("Use a shorter path"),
        "{error}"
    );
    assert!(error.contains(manifest.to_str().unwrap()), "{error}");

    let absent_cache = fixture.dir.join("absent");
    assert!(!in_package_cache(&directory, &absent_cache));
    check_manifest(&manifest, source, Some(&absent_cache)).unwrap();
    assert!(!in_package_cache(&dir.join("missing"), &fixture.cache));
    check_manifest(&dir.join("stav.pkg.stav"), source, Some(&fixture.cache)).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn an_unverifiable_descriptor_keeps_the_selected_path_and_legacy_rename() {
    use stav::packages::manifest_path;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("legacy-descriptor");
    let root = fixture.project();
    let input = root.join("input");
    fs::write(&input, "").unwrap();
    let file = fs::File::open(&input).unwrap();
    fs::hard_link(&input, root.join("other")).unwrap();
    fs::remove_file(input).unwrap();

    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    let legacy = sub.join("stav.pkg");
    let selected = root.join("alias.stav");
    symlink(format!("/proc/self/fd/{}", file.as_raw_fd()), &legacy).unwrap();
    symlink("sub/stav.pkg", &selected).unwrap();

    let message = manifest_path(&selected).unwrap_err().to_string();
    for detail in [
        format!("`{}`", selected.display()),
        "the descriptor has no verifiable filename".to_owned(),
        format!("`{}` was renamed to `stav.pkg.stav`", legacy.display()),
    ] {
        assert!(message.contains(&detail), "{message}");
    }
    assert_eq!(manifest_path(&legacy).unwrap(), Some(legacy));
}

#[cfg(target_os = "linux")]
#[test]
fn procfs_descriptors_preserve_named_and_anonymous_file_roles() {
    use stav::packages::{file_link_paths, in_package_cache, manifest_path};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, symlink};

    let fixture = Fixture::new("descriptor-roles");
    let root = fixture.project();
    let manifest = fixture.cache.join("stav.pkg");
    make_fifo(&manifest);
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&manifest)
        .unwrap();
    let descriptor = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
    assert_eq!(manifest_path(&descriptor).unwrap(), Some(manifest.clone()));
    fs::remove_file(&manifest).unwrap();
    assert_eq!(file.metadata().unwrap().nlink(), 0);
    symlink("stav.pkg", fixture.cache.join("stav.pkg (deleted)")).unwrap();
    assert_eq!(manifest_path(&descriptor).unwrap(), None);
    assert_eq!(file_link_paths(&descriptor).last().unwrap(), descriptor);
    assert!(!in_package_cache(&descriptor, &fixture.cache));

    let legacy = root.join("stav.pkg");
    symlink(&descriptor, &legacy).unwrap();
    symlink("stav.pkg", root.join("alias.stav")).unwrap();
    assert_eq!(
        manifest_path(&root.join("alias.stav")).unwrap(),
        Some(legacy)
    );

    let input = root.join("input");
    fs::write(&input, "").unwrap();
    let regular = fs::File::open(&input).unwrap();
    let fd = PathBuf::from(format!("/proc/self/fd/{}", regular.as_raw_fd()));
    let other = root.join("stav.pkg.stav");
    fs::hard_link(&input, &other).unwrap();
    let manifest_link = fs::File::open(&other).unwrap();
    let manifest_fd = PathBuf::from(format!("/proc/self/fd/{}", manifest_link.as_raw_fd()));
    assert_eq!(manifest_path(&fd).unwrap(), None);
    assert_eq!(manifest_path(&manifest_fd).unwrap().as_ref(), Some(&other));
    fs::remove_file(&input).unwrap();
    symlink("stav.pkg", root.join("input (deleted)")).unwrap();
    assert!(
        manifest_path(&fd)
            .unwrap_err()
            .to_string()
            .contains("no verifiable filename")
    );
    fs::remove_file(other).unwrap();
    assert_eq!(manifest_path(&fd).unwrap(), None);

    for name in ["stav.pkg", "stav.pkg.stav"] {
        let original = fixture.dir.join(name);
        let collision = fixture.dir.join(format!("{name} (deleted)"));
        for fifo in [false, true] {
            if fifo {
                make_fifo(&original);
            } else {
                fs::write(&original, "").unwrap();
            }
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&original)
                .unwrap();
            let fd = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
            fs::hard_link(&original, &collision).unwrap();
            fs::remove_file(&original).unwrap();
            assert_eq!(fd.read_link().unwrap(), collision.canonicalize().unwrap());
            assert!(
                manifest_path(&fd)
                    .unwrap_err()
                    .to_string()
                    .contains("no verifiable filename")
            );
            fs::remove_file(&collision).unwrap();
        }
    }

    let (pipe, _writer) = std::io::pipe().unwrap();
    let pipe_fd = PathBuf::from(format!("/proc/self/fd/{}", pipe.as_raw_fd()));
    assert!(pipe_fd.read_link().unwrap().is_relative());
    assert_eq!(manifest_path(&pipe_fd).unwrap(), None);
    assert_eq!(file_link_paths(&pipe_fd).last().unwrap(), pipe_fd);
    assert!(!in_package_cache(&pipe_fd, &fixture.cache));
}
