//! Tests for a check that ends early, wherever that is.

use std::fs;
use std::path::Path;

use super::*;
use crate::{Host, ImportRoot, MemoryLoader, RootSpec};

/// How many places of each check are tried.
const PLACES: usize = 96;

/// Returns the files that the sections of a fixture hold.
fn files(fixture: &str) -> Vec<(String, String)> {
    let sections = fixture.split("#- ").skip(1);
    sections
        .filter_map(|section| {
            let (header, body) = section.split_once('\n')?;
            let name = header.strip_prefix("file ")?;
            Some((format!("app/{}", name.trim()), body.to_owned()))
        })
        .collect()
}

#[test]
fn a_check_can_stop_at_every_question() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/check");
    let mut stops = 0;
    for entry in fs::read_dir(dir).expect("the fixtures are readable") {
        let path = entry.expect("the fixtures are readable").path();
        let text = fs::read_to_string(&path).expect("a fixture is readable");
        let mut files = files(&text);
        if files.is_empty() {
            files.push(("app/main.stav".into(), text));
        }
        let first = files[0].0.clone();
        let loader = files
            .into_iter()
            .fold(MemoryLoader::new(), |loader, (name, text)| {
                loader.with_file(name, text)
            });
        let host = Host::new(loader);
        let root = RootSpec::new("Root", vec![first.into()], vec![ImportRoot::new("app")]);
        let check = |watch: &Watch<'_>| crate::check::run(&host, &root, false, watch).err();

        let whole = Watch::fused(usize::MAX);
        assert_eq!(check(&whole), None);
        let questions = usize::MAX - whole.fuse.get().expect("the fuse is not burnt down");
        for place in (0..questions).step_by(questions.div_ceil(PLACES)) {
            let ended = check(&Watch::fused(place));
            assert_eq!(ended, Some(Stopped), "{} at {place}", path.display());
            stops += 1;
        }
    }
    assert!(stops > 5000, "only {stops} places were tried");
}
