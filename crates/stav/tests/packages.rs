//! The packages a root imports: `pkg/<name>`, locked mode and the cache.

use std::fs;
use std::path::{Path, PathBuf};

use stav::{
    Checked, Diagnostics, Host, HostModule, ImportRoot, Limits, MemoryLoader, PackageError,
    Packages, RootSpec, check,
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
        fs::write(self.project().join("stav.pkg"), text).expect("the manifest is written");
        self
    }

    /// Writes `text` as the manifest of the root.
    fn manifest_text(self, text: &str) -> Self {
        fs::write(self.project().join("stav.pkg"), text).expect("the manifest is written");
        self
    }

    /// Writes `text` as the lock.
    fn lock_text(self, text: &str) -> Self {
        fs::write(self.project().join("stav.lock"), text).expect("the lock is written");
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
        for (path, text) in [("stav.pkg", manifest.as_str())].iter().chain(files.iter()) {
            let target = tree.join(path);
            fs::create_dir_all(target.parent().expect("a parent")).expect("the tree is writable");
            fs::write(target, text).expect("the file is written");
        }
        self
    }

    /// Writes the lock with `entries` as `(name, version, url, hash)`.
    fn lock(self, entries: &[(&str, &str, &str, &str)]) -> Self {
        self.lock_raw(entries, 1)
    }

    fn lock_raw(self, entries: &[(&str, &str, &str, &str)], format: u32) -> Self {
        let mut text = format!("{{\n  \"format\": {format},\n  \"packages\": {{\n");
        for (name, version, url, hash) in entries {
            text.push_str(&format!(
                "    \"{name}\": {{\n      \"hash\": \"{hash}\",\n      \"url\": \"{url}\",\n      \"version\": \"{version}\"\n    }},\n"
            ));
        }
        if !entries.is_empty() {
            text.truncate(text.len() - 2);
        }
        text.push_str(if entries.is_empty() {
            "  }\n}\n"
        } else {
            "\n  }\n}\n"
        });
        fs::write(self.project().join("stav.lock"), text).expect("the lock is written");
        self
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
        for (path, text) in [("stav.pkg", manifest.as_str())].iter().chain(files.iter()) {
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
        errors.contains("help: declare `deps.b.url` in `stav.pkg`"),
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
                "stav.lock` does not describe the manifest: the root manifest depends on `a`, but the lock has no entry for it"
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
        .lock_raw(&[("a", "1.0.0", A_URL, A_HASH)], 2)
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
    fs::remove_file(none.project().join("stav.lock")).expect("no lock");
    let text = none.packages().expect_err("no lock").to_string();
    assert!(
        text.contains("does not exist: the dependencies of"),
        "{text}"
    );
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
        fixture.project().join("stav.pkg"),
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
        fixture.cache.join(tree(A_HASH)).join("stav.pkg"),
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
    fs::remove_file(fixture.cache.join(tree(A_HASH)).join("stav.pkg"))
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
        paths.contains(&fixture.project().join("stav.pkg")),
        "{paths:?}"
    );
    assert!(
        paths.contains(&fixture.project().join("stav.lock")),
        "{paths:?}"
    );
    assert!(
        paths.contains(&fixture.cache.join(tree(A_HASH)).join("lib.stav")),
        "{paths:?}"
    );
    assert!(
        paths.contains(&fixture.cache.join(tree(A_HASH)).join("stav.pkg")),
        "{paths:?}"
    );
}

const PATH_LOCK: &str = "{\n  \"format\": 1,\n  \"packages\": {\n    \"a\": {\n      \"path\": \"../a\",\n      \"version\": \"1.0.0\"\n    }\n  }\n}\n";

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
                "stav.pkg",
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
    let manifest = by_path.dir.join("a").join("stav.pkg");
    assert!(
        text.contains(&format!("--> {}:3:6", manifest.display())),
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
                "stav.pkg",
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
        text.contains(&format!("--> {}:3:6", tree.join("stav.pkg").display())),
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
    let lock = "{\n  \"format\": 1,\n  \"packages\": {\n    \"a\": {\n      \"path\": \"../a\",\n      \"version\": \"1.0.0\"\n    },\n    \"z\": {\n      \"hash\": \"b3:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\",\n      \"url\": \"https://e.com/b.tar.gz\",\n      \"version\": \"1.0.0\"\n    }\n  }\n}\n";
    let fixture = Fixture::new("path_wins")
        .manifest_text(
            "name = \"root\"\nversion = \"1.0.0\"\n\ndeps.a.path = \"../a\"\ndeps.z.url = \"https://e.com/b.tar.gz\"\n",
        )
        .lock_text(lock)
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
fn a_lock_that_is_a_fifo_is_refused_without_blocking() {
    let fixture = Fixture::new("fifo-lock").manifest(&[]);
    let lock = fixture.project().join("stav.lock");
    let made = std::process::Command::new("mkfifo")
        .arg(&lock)
        .status()
        .expect("mkfifo runs");
    assert!(made.success());
    let error = fixture.packages().expect_err("a FIFO is no lock");
    assert!(
        error.to_string().contains("is not a regular file"),
        "{error}"
    );
}

#[test]
fn a_lock_larger_than_a_source_is_refused() {
    let fixture = Fixture::new("huge-lock")
        .manifest(&[])
        .lock_text(&" ".repeat(stav::MAX_SOURCE_LEN + 1));
    let error = fixture.packages().expect_err("the lock is too large");
    assert!(error.to_string().contains("is larger than"), "{error}");
}
