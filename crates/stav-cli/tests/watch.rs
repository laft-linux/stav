//! Runs `stav eval --watch` on a pseudoterminal and changes the files of the
//! program while it waits.

#![cfg(unix)]

mod support;

use std::fs::{self, File};
use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use nix::pty::openpty;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use support::{fixture, stav};

/// How long a test waits for an output, which only a failure reaches.
const LIMIT: Duration = Duration::from_secs(120);

/// What the command writes before every run but the first.
const CLEAR: &str = "\x1b[2J\x1b[H";

/// An entry that imports one module and shows its value.
const ENTRY: &str =
    "import \"./lib.stav\" as lib\nstruct Root {\n  text: Str\n}\ntext = lib.text\n";

/// A running `stav eval --watch` and what it wrote to its terminal.
struct Watch {
    child: Child,
    output: Receiver<Vec<u8>>,
    unread: String,
}

impl Watch {
    /// Starts the command in `dir` with `args` after `eval --watch`.
    fn start(dir: &Path, args: &[&str]) -> Self {
        let pty = openpty(None, None).expect("a pseudoterminal opens");
        let errors = pty.slave.try_clone().expect("the terminal can be shared");
        let child = Command::new(env!("CARGO_BIN_EXE_stav"))
            .args(["eval", "--watch", "--color", "never"])
            .args(args)
            .current_dir(dir)
            .env("HOME", dir.join("home"))
            .env("XDG_CACHE_HOME", dir.join("cache"))
            .env("XDG_DATA_HOME", dir.join("data"))
            .stdin(Stdio::null())
            .stdout(pty.slave)
            .stderr(errors)
            .spawn()
            .expect("the stav binary starts");
        let (send, output) = mpsc::channel();
        let mut master = File::from(pty.master);
        thread::spawn(move || {
            let mut block = [0; 4096];
            while let Ok(len @ 1..) = master.read(&mut block) {
                if send.send(block[..len].to_vec()).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            output,
            unread: String::new(),
        }
    }

    /// Waits until the command wrote `text`, and returns what it wrote before.
    fn wait_for(&mut self, text: &str) -> String {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(at) = self.unread.find(text) {
                let rest = self.unread.split_off(at + text.len());
                let mut before = std::mem::replace(&mut self.unread, rest);
                before.truncate(at);
                return before;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            match self.output.recv_timeout(left) {
                Ok(block) => {
                    let block = String::from_utf8_lossy(&block).replace('\r', "");
                    self.unread.push_str(&block);
                }
                Err(error) => panic!("no `{text}` ({error}) in: {}", self.unread),
            }
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The text of the module that gives `value` to [`ENTRY`].
fn lib(value: &str) -> String {
    format!("let text = \"{value}\"\n")
}

#[test]
fn a_missing_import_recovers_when_its_file_appears() {
    let dir = fixture("watch_missing_import", &[("app.stav", ENTRY)]);
    let mut watch = Watch::start(&dir, &["app.stav"]);
    watch.wait_for("`lib.stav` does not exist");
    fs::write(dir.join("lib.stav"), lib("found")).unwrap();
    let before = watch.wait_for("{\n  \"text\": \"found\"\n}\n");
    assert!(before.ends_with(CLEAR), "{before:?}");
}

#[test]
fn a_deleted_import_recovers_when_it_is_restored() {
    let dir = fixture(
        "watch_restored_import",
        &[("app.stav", ENTRY), ("lib.stav", &lib("first"))],
    );
    let mut watch = Watch::start(&dir, &["app.stav"]);
    let before = watch.wait_for("{\n  \"text\": \"first\"\n}\n");
    assert_eq!(before, "");
    fs::remove_file(dir.join("lib.stav")).unwrap();
    watch.wait_for("`lib.stav` does not exist");
    fs::write(dir.join("lib.stav"), lib("restored")).unwrap();
    watch.wait_for("\"restored\"");
}

#[test]
fn a_syntax_error_in_an_import_recovers() {
    let dir = fixture(
        "watch_syntax_error",
        &[("app.stav", ENTRY), ("lib.stav", &lib("first"))],
    );
    let mut watch = Watch::start(&dir, &["app.stav"]);
    watch.wait_for("\"first\"");
    fs::write(dir.join("lib.stav"), "let text = = 1\n").unwrap();
    watch.wait_for("error[");
    fs::write(dir.join("lib.stav"), lib("repaired")).unwrap();
    watch.wait_for("\"repaired\"");
}

#[test]
fn a_deleted_entry_recovers_and_its_imports_stay_watched() {
    let dir = fixture(
        "watch_deleted_entry",
        &[("app.stav", ENTRY), ("lib.stav", &lib("first"))],
    );
    let mut watch = Watch::start(&dir, &["app.stav"]);
    watch.wait_for("\"first\"");
    fs::remove_file(dir.join("app.stav")).unwrap();
    watch.wait_for("error: cannot read `app.stav`: no such file or directory\n");
    fs::write(dir.join("lib.stav"), lib("second")).unwrap();
    watch.wait_for(CLEAR);
    watch.wait_for("error: cannot read `app.stav`");
    fs::write(dir.join("app.stav"), ENTRY).unwrap();
    watch.wait_for("\"second\"");
}

#[test]
fn saving_through_a_rename_and_many_saves_in_a_row_show_the_last_text() {
    let dir = fixture(
        "watch_saves",
        &[("app.stav", ENTRY), ("lib.stav", &lib("first"))],
    );
    let mut watch = Watch::start(&dir, &["app.stav"]);
    watch.wait_for("\"first\"");
    let save = |value: &str| {
        fs::write(dir.join("lib.stav~"), lib(value)).unwrap();
        fs::rename(dir.join("lib.stav~"), dir.join("lib.stav")).unwrap();
    };
    save("renamed");
    watch.wait_for("\"renamed\"");
    for count in 1..200 {
        save(&"x".repeat(count));
    }
    save("last");
    watch.wait_for("\"last\"");
}

#[test]
fn a_change_during_an_evaluation_is_not_lost() {
    let slow = "import \"./lib.stav\" as lib
struct Root {
  text: Str
  sum:  Int
}
text = lib.text
sum  = fold(range(0, 300000), 0, fn(acc: Int, n: Int) = acc + n)
";
    let dir = fixture(
        "watch_during_evaluation",
        &[("app.stav", slow), ("lib.stav", &lib("0"))],
    );
    let mut watch = Watch::start(&dir, &["app.stav"]);
    watch.wait_for("\"text\": \"0\"");
    for round in 1..4 {
        fs::write(dir.join("lib.stav"), lib(&"x".repeat(round))).unwrap();
        watch.wait_for(CLEAR);
        let text = "y".repeat(10 * round);
        fs::write(dir.join("lib.stav"), lib(&text)).unwrap();
        watch.wait_for(&format!("\"text\": \"{text}\""));
    }
}

#[test]
fn a_host_file_that_appears_or_goes_is_seen() {
    let dir = fixture(
        "watch_host_file",
        &[("sub/app.stav", "struct Root {\n  a: Int = 1\n}\n")],
    );
    let mut watch = Watch::start(&dir, &["sub/app.stav"]);
    watch.wait_for("\"a\": 1");
    for host in ["stav.host", "sub/stav.host"] {
        fs::write(dir.join(host), "host = \"editor\"\n").unwrap();
        watch.wait_for("names the host interface `editor`");
        fs::remove_file(dir.join(host)).unwrap();
        watch.wait_for("\"a\": 1");
    }
}

#[test]
fn a_standard_module_that_appears_is_seen() {
    let entry = ENTRY.replace("./lib.stav", "std/lib");
    let dir = fixture("watch_std", &[("app.stav", &entry)]);
    let mut watch = Watch::start(&dir, &["--std", "std", "app.stav"]);
    watch.wait_for("there is no module `std/lib`");
    fs::create_dir(dir.join("std")).unwrap();
    fs::write(dir.join("std/lib.stav"), lib("standard")).unwrap();
    watch.wait_for("\"standard\"");
}

#[test]
fn every_file_of_the_package_setup_is_seen() {
    let entry = ENTRY.replace("./lib.stav", "pkg/greet/words");
    let dir = fixture("watch_packages", &[("app.stav", &entry)]);
    let mut watch = Watch::start(&dir, &["app.stav"]);
    watch.wait_for("unsupported import path");
    fs::write(
        dir.join("stav.pkg.stav"),
        "name = \"app\"\nversion = \"1.0.0\"\ndeps.greet.path = \"greet\"\n",
    )
    .unwrap();
    watch.wait_for("stav.lock.stav");
    fs::write(
        dir.join("stav.lock.stav"),
        "format = 1\npackages = exact({ greet = { version = \"1.0.0\", path = \"greet\" } })\n",
    )
    .unwrap();
    watch.wait_for("cannot read `greet`");
    // The package appears whole, as a copy that is renamed into its place.
    fs::create_dir(dir.join("copy")).unwrap();
    fs::write(
        dir.join("copy/stav.pkg.stav"),
        "name = \"greet\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    fs::rename(dir.join("copy"), dir.join("greet")).unwrap();
    watch.wait_for("`pkg/greet/words.stav` does not exist");
    fs::write(dir.join("greet/words.stav"), lib("hello")).unwrap();
    watch.wait_for("\"hello\"");
    fs::write(dir.join("greet/words.stav"), lib("goodbye")).unwrap();
    watch.wait_for("\"goodbye\"");
}

#[test]
fn a_package_that_reaches_the_cache_is_seen() {
    let entry = ENTRY.replace("./lib.stav", "pkg/greet");
    let hash = "0".repeat(64);
    let lock = format!(
        "format = 1\npackages = exact({{ greet = {{ version = \"1.0.0\", url = \"https://example.com/greet.tar.gz\", hash = \"b3:{hash}\" }} }})\n"
    );
    let dir = fixture(
        "watch_cache",
        &[
            ("app.stav", &entry),
            (
                "stav.pkg.stav",
                "name = \"app\"\nversion = \"1.0.0\"\ndeps.greet.url = \"https://example.com/greet.tar.gz\"\n",
            ),
            ("stav.lock.stav", &lock),
            (
                "tree/stav.pkg.stav",
                "name = \"greet\"\nversion = \"1.0.0\"\n",
            ),
            ("tree/lib.stav", &lib("cached")),
        ],
    );
    let mut watch = Watch::start(&dir, &["app.stav"]);
    watch.wait_for("it is not in the cache");
    let packages = dir.join("cache/stav/pkgs");
    fs::create_dir_all(&packages).unwrap();
    fs::rename(dir.join("tree"), packages.join(format!("b3-{hash}"))).unwrap();
    watch.wait_for("\"cached\"");
}

#[test]
fn an_interrupt_ends_the_command_quietly() {
    let dir = fixture(
        "watch_interrupt",
        &[("app.stav", "struct Root {\n  a: Int = 1\n}\n")],
    );
    let mut watch = Watch::start(&dir, &["app.stav"]);
    watch.wait_for("{\n  \"a\": 1\n}\n");
    let pid = i32::try_from(watch.child.id()).unwrap();
    kill(Pid::from_raw(pid), Signal::SIGINT).unwrap();
    let status = watch.child.wait().unwrap();
    assert_eq!(status.signal(), Some(Signal::SIGINT as i32));
    let rest: Vec<u8> = watch.output.iter().flatten().collect();
    assert_eq!((watch.unread.as_str(), rest.as_slice()), ("", &b""[..]));
}

#[test]
fn watching_needs_a_terminal_and_a_file() {
    let dir = fixture(
        "watch_usage",
        &[("app.stav", "struct Root {\n  a: Int = 1\n}\n")],
    );
    assert_eq!(
        stav(&dir, &["eval", "--watch", "app.stav"], ""),
        "status: 2\n--- stdout\n--- stderr\nerror: `--watch` needs a terminal on standard output\n"
    );
    assert_eq!(
        stav(&dir, &["eval", "--watch", "-"], "a = 1\n"),
        "status: 2\n--- stdout\n--- stderr\nerror: `--watch` cannot watch standard input\n"
    );
}
