use std::collections::BTreeSet;

use super::{blank_outside, fresh_alias, newer_writer, valid_section};
use crate::Edition;

#[test]
fn blanking_keeps_offsets_and_line_feeds() {
    let text = "é = 1\nkeep\nnö\n";
    let start = text.find("keep").unwrap();
    let blanked = blank_outside(text, start, start + 5, None);
    assert_eq!(blanked.len(), text.len());
    assert_eq!(blanked, "      \nkeep\n   \n");
    let kept = crate::Span { start: 0, end: 1 };
    assert_eq!(
        blank_outside(text, start, start + 5, Some(kept)),
        "é    \nkeep\n   \n"
    );
}

#[test]
fn section_paths_are_host_or_std_modules() {
    for path in ["editor/ui", "std/strings", "ns-x/mod_2"] {
        assert!(valid_section(path), "{path}");
    }
    for path in [
        "pkg/x",
        "editor",
        "editor/ui/x",
        "Editor/ui",
        "editor/",
        "/ui",
        "./x",
    ] {
        assert!(!valid_section(path), "{path}");
    }
}

#[test]
fn an_alias_avoids_the_names_a_section_uses() {
    let taken = BTreeSet::from(["events".to_owned()]);
    let others = ["events2".to_owned()];
    assert_eq!(
        fresh_alias("editor/events", &taken, others.iter(), Edition::FIRST),
        "events3"
    );
    assert_eq!(
        fresh_alias("editor/match", &BTreeSet::new(), [].iter(), Edition::FIRST),
        "match2"
    );
    assert_eq!(
        fresh_alias(
            "editor/2d-view",
            &BTreeSet::new(),
            [].iter(),
            Edition::FIRST
        ),
        "m2d_view"
    );
    assert_eq!(
        fresh_alias("editor/probe", &BTreeSet::new(), [].iter(), Edition::FIRST),
        "probe"
    );
    assert_eq!(
        fresh_alias("editor/probe", &BTreeSet::new(), [].iter(), Edition::PROBE),
        "probe2"
    );
}

#[test]
fn only_a_newer_writer_is_named() {
    assert!(newer_writer("999.0.0").is_some());
    assert!(newer_writer("0.0.1").is_none());
    assert!(newer_writer("not a version").is_none());
}
