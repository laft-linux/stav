//! Helpers shared by the command's integration tests.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Creates an empty directory named after the test and writes `files`
/// into it.
pub(crate) fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cli")
        .join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).expect("the fixture directory can be removed");
    }
    fs::create_dir_all(&dir).expect("the fixture directory can be created");
    for (path, text) in files {
        let path = dir.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("the fixture directory can be created");
        }
        fs::write(path, text).expect("the fixture file can be written");
    }
    dir
}

/// Runs `stav` with `args` in `dir`, feeding `stdin`, and returns its exit
/// status, standard output and standard error.
pub(crate) fn stav(dir: &Path, args: &[&str], stdin: &str) -> String {
    stav_bytes(dir, args, stdin.as_bytes())
}

/// Runs `stav` as [`stav`] does, with a standard input that may be no text.
pub(crate) fn stav_bytes(dir: &Path, args: &[&str], stdin: &[u8]) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_stav"))
        .args(args)
        .current_dir(dir)
        .env("HOME", dir.join("home"))
        .env("XDG_CACHE_HOME", dir.join("cache"))
        .env("XDG_DATA_HOME", dir.join("data"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .env("XDG_DATA_DIRS", dir.join("system"))
        .env_remove("NO_COLOR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the stav binary starts");
    if let Some(mut input) = child.stdin.take() {
        // A command that refuses its input stops reading it.
        match input.write_all(stdin) {
            Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
            written => written.expect("the standard input of stav can be written"),
        }
    }
    let output = child.wait_with_output().expect("stav finishes");
    format!(
        "status: {}\n--- stdout\n{}--- stderr\n{}",
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    )
}
