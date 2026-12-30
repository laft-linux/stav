//! The direct dependencies of the `stav` crate are a reviewed list, so that
//! a network crate cannot be added unnoticed: a check must never reach the
//! network, and fetching lives in the `stav` command. `blake3` is here for
//! the tree hash of a package by path, which a check computes itself, and
//! `toml_parser` with `toml_datetime` read TOML documents. On Unix, `libc` supplies `O_NONBLOCK`
//! so opening a package source replaced by a FIFO cannot block. On Linux,
//! `rustix` identifies procfs links without opening their targets. On Windows,
//! `normpath` expands short names to identify the selected package entry.

use std::collections::BTreeSet;
use std::fs;

#[test]
fn the_direct_dependencies_are_the_reviewed_ones() {
    let manifest = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("the manifest is readable");
    let manifest: toml::Table = manifest.parse().expect("the manifest is valid TOML");
    let dependencies = manifest["dependencies"]
        .as_table()
        .expect("the manifest has a dependencies table");
    let found: BTreeSet<&str> = dependencies.keys().map(String::as_str).collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "blake3",
            "regex-automata",
            "regex-syntax",
            "serde",
            "serde_json",
            "stacker",
            "toml_datetime",
            "toml_parser",
        ]),
        "the dependencies of `stav` changed; review the list by hand, since the crate must hold no network code"
    );
    let reviewed_target: toml::Table = r#"["cfg(unix)".dependencies]
        libc.workspace = true
        ['cfg(target_os = "linux")'.dependencies]
        rustix = { workspace = true, features = ["fs"] }
        ["cfg(windows)".dependencies]
        normpath.workspace = true"#
        .parse()
        .expect("the reviewed target table is valid TOML");
    assert_eq!(
        manifest.get("target"),
        Some(&toml::Value::Table(reviewed_target)),
        "the reviewed target dependencies are libc on Unix, rustix on Linux and normpath on Windows"
    );
}
