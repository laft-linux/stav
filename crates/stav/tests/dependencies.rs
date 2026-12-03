//! The direct dependencies of the `stav` crate are a reviewed list, so that
//! a network crate cannot be added unnoticed: a check must never reach the
//! network, and fetching lives in the `stav` command. `blake3` is here for
//! the tree hash of a package by path, which a check computes itself, and
//! `toml` for the `parseToml` builtin.

use std::collections::BTreeSet;
use std::fs;

#[test]
fn the_direct_dependencies_are_the_reviewed_ones() {
    let manifest = fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .expect("the manifest is readable");
    let mut section = String::new();
    let mut found = Vec::new();
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line.to_owned();
            if line.ends_with(".dependencies]") {
                panic!("a target-specific dependency section is not reviewed: {line}");
            }
            continue;
        }
        if section != "[dependencies]" || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let name = line
            .split(['.', ' ', '='])
            .next()
            .expect("a dependency has a name");
        found.push(name.to_owned());
    }
    assert!(
        !found.is_empty(),
        "the crate has a `[dependencies]` section"
    );
    let found: BTreeSet<&str> = found.iter().map(String::as_str).collect();
    assert_eq!(
        found,
        BTreeSet::from([
            "blake3",
            "regex",
            "regex-syntax",
            "serde",
            "serde_json",
            "stacker",
            "toml",
        ]),
        "the dependencies of `stav` changed; review the list by hand, since the crate must hold no network code"
    );
}
