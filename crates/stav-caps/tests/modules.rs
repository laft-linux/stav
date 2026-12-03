//! The three modules through a program: a call receives the capabilities
//! and reaches them through their methods.

use std::fs;
use std::path::PathBuf;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

use stav::{
    CallOptions, Capability, Host, HostBuilder, ImportRoot, Limits, MemoryLoader, Program,
    RootSpec, check,
};
use stav_caps::clock::{self, Clock};
use stav_caps::env::{self, Env};
use stav_caps::fs::{self as caps_fs, Dir};

/// The programs of these tests: one function per module.
const LIBRARY: &str = "import \"caps/fs\" as fs\n\
                       import \"caps/clock\" as clock\n\
                       import \"caps/env\" as env\n\n\
                       fn load(dir: fs.Dir, name: Str) -> Str = dir.read(name)\n\n\
                       fn entries(dir: fs.Dir) -> List<Str> = dir.list()\n\n\
                       fn stamp(clock: clock.Clock) -> Int = clock.now()\n\n\
                       fn variable(env: env.Env, name: Str) -> Option<Str> = env.lookup(name)\n\n\
                       fn present(dir: fs.Dir, name: Str) -> Bool = dir.exists(name)\n\n\
                       fn inner(dir: fs.Dir, sub: Str, name: Str) -> Str = dir.sub(sub).read(name)\n";

/// A directory under `target/` that is removed when it drops.
struct Tree {
    root: PathBuf,
}

static NEXT: AtomicU64 = AtomicU64::new(0);

impl Tree {
    fn new(name: &str) -> Self {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/stav-caps-tests")
            .join(format!(
                "host-{name}-{}-{}",
                process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        fs::create_dir_all(&root).expect("the tree is writable");
        Self { root }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Returns the prepared program, with the three modules registered.
fn program() -> Program {
    let loader = MemoryLoader::new().with_file("app/lib.stav", LIBRARY);
    let mut builder = HostBuilder::new(loader);
    caps_fs::register(&mut builder);
    clock::register(&mut builder);
    env::register(&mut builder);
    let host: Host = builder.build().expect("the host is valid");
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    check(&host, &root)
        .expect("the program checks")
        .prepare(&Limits::default())
        .expect("the bindings evaluate")
}

#[test]
fn a_program_reads_through_the_directory_capability() {
    let tree = Tree::new("read");
    fs::write(tree.root.join("index.md"), "the index\n").expect("the file is written");
    let dir = Capability::new(Dir::open(&tree.root).expect("the tree opens"));
    let program = program();
    let load = program
        .function::<(Capability<Dir>, String), String>("load")
        .expect("`load` takes a `Dir` and a `Str`");
    let (value, record) = load
        .call_recorded(&CallOptions::default(), (dir, "index.md".to_owned()))
        .expect("the file is read");
    assert_eq!(value, "the index\n");
    let input = record
        .inputs()
        .iter()
        .find(|input| input.name.ends_with("index.md"))
        .expect("the read is recorded");
    assert_ne!(input.digest, stav::Digest::new([0; 32]));
}

#[test]
fn a_program_lists_a_directory() {
    let tree = Tree::new("list");
    fs::write(tree.root.join("b.md"), "b").expect("the file is written");
    fs::write(tree.root.join("a.md"), "a").expect("the file is written");
    let dir = Capability::new(Dir::open(&tree.root).expect("the tree opens"));
    let program = program();
    let entries = program
        .function::<(Capability<Dir>,), Vec<String>>("entries")
        .expect("`entries` takes a `Dir`");
    assert_eq!(
        entries
            .call(&CallOptions::default(), (dir,))
            .expect("the directory is listed"),
        ["a.md", "b.md"]
    );
}

#[test]
fn a_program_reads_the_clock_it_was_given() {
    let clock = Capability::new(Clock::fixed(1_000));
    let program = program();
    let stamp = program
        .function::<(Capability<Clock>,), i64>("stamp")
        .expect("`stamp` takes a `Clock`");
    assert_eq!(
        stamp
            .call(&CallOptions::default(), (clock,))
            .expect("the clock is read"),
        1_000
    );
}

#[test]
fn a_program_reads_only_the_environment_the_host_names() {
    let path = std::env::var("PATH").expect("the tests run with a PATH");
    let allowed = Capability::new(Env::new().allow("PATH").allow("HOME"));
    let program = program();
    let variable = program
        .function::<(Capability<Env>, String), Option<String>>("variable")
        .expect("`variable` takes an `Env` and a `Str`");
    assert_eq!(
        variable
            .call(
                &CallOptions::default(),
                (allowed.clone(), "PATH".to_owned())
            )
            .expect("the variable is read"),
        Some(path)
    );
    assert_eq!(
        variable
            .call(&CallOptions::default(), (allowed, "SHELL".to_owned()))
            .expect("the name is checked"),
        None
    );
}

#[test]
fn a_program_takes_a_narrower_directory() {
    let tree = Tree::new("sub");
    let nested = tree.root.join("one");
    fs::create_dir_all(&nested).expect("the directory is writable");
    fs::write(nested.join("index.md"), "inner\n").expect("the file is written");
    let dir = Capability::new(Dir::open(&tree.root).expect("the tree opens"));
    let program = program();
    let inner = program
        .function::<(Capability<Dir>, String, String), String>("inner")
        .expect("`inner` takes a `Dir` and two `Str`s");
    assert_eq!(
        inner
            .call(
                &CallOptions::default(),
                (dir.clone(), "one".to_owned(), "index.md".to_owned())
            )
            .expect("the narrower directory reads"),
        "inner\n"
    );
    let diagnostics = inner
        .call(
            &CallOptions::default(),
            (dir, "..".to_owned(), "index.md".to_owned()),
        )
        .expect_err("a capability cannot widen");
    let first = diagnostics.iter().next().expect("one diagnostic");
    assert_eq!(first.diagnostic.code, "E0618");
    assert!(
        first.diagnostic.message.contains("leaves the directory"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_program_asks_whether_a_name_exists() {
    let tree = Tree::new("exists");
    fs::write(tree.root.join("index.md"), "text").expect("the file is written");
    let dir = Capability::new(Dir::open(&tree.root).expect("the tree opens"));
    let program = program();
    let present = program
        .function::<(Capability<Dir>, String), bool>("present")
        .expect("`present` takes a `Dir` and a `Str`");
    for (name, expected) in [("index.md", true), ("gone.md", false), ("../gone", false)] {
        assert_eq!(
            present
                .call(&CallOptions::default(), (dir.clone(), name.to_owned()))
                .expect("the name is checked"),
            expected,
            "{name}"
        );
    }
}

#[test]
fn a_failed_read_is_reported_with_its_message() {
    let tree = Tree::new("failed");
    let dir = Capability::new(Dir::open(&tree.root).expect("the tree opens"));
    let program = program();
    let load = program
        .function::<(Capability<Dir>, String), String>("load")
        .expect("`load` takes a `Dir` and a `Str`");
    let diagnostics = load
        .call(&CallOptions::default(), (dir, "gone.md".to_owned()))
        .expect_err("the file is missing");
    let first = diagnostics.iter().next().expect("one diagnostic");
    assert_eq!(first.diagnostic.code, "E0618");
    assert!(
        first.diagnostic.message.contains("gone.md"),
        "{}",
        first.diagnostic.message
    );
    assert!(
        first.diagnostic.message.contains("caps/fs"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_program_holds_the_capability_only_as_a_parameter() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"caps/fs\" as fs\n\nstruct Root { dir: fs.Dir }\n",
    );
    let mut builder = HostBuilder::new(loader);
    caps_fs::register(&mut builder);
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let diagnostics = check(&host, &root).expect_err("a field holds no capability");
    let first = diagnostics.iter().next().expect("one diagnostic");
    assert_eq!(first.diagnostic.code, "E0412", "{diagnostics}");
    assert!(
        first.diagnostic.message.contains("a field cannot hold"),
        "{}",
        first.diagnostic.message
    );
}

#[test]
fn a_reply_holding_a_capability_does_not_check() {
    let loader = MemoryLoader::new().with_file(
        "app/main.stav",
        "import \"caps/fs\" as fs\nimport \"caps/http\" as http\n\nstruct Root { r: http.Reply<fs.Dir, Int> }\n",
    );
    let mut builder = HostBuilder::new(loader);
    caps_fs::register(&mut builder);
    stav_caps::http::register(&mut builder);
    let host = builder.build().expect("the host is valid");
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let diagnostics = check(&host, &root).expect_err("a reply holds no capability");
    let first = diagnostics.iter().next().expect("one diagnostic");
    assert_eq!(first.diagnostic.code, "E0412", "{diagnostics}");
}
