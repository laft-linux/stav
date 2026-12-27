//! Compares `matches` and `captures` with the `regex` crate: which patterns
//! they accept, which strings match and what the groups hold.
//!
//! The first line of the input is the pattern, and each other line is a
//! string.

#![no_main]
#![forbid(unsafe_code)]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use stav::{CallOptions, Host, ImportRoot, Limits, MemoryLoader, Program, RootSpec};

const SOURCE: &str = "fn plain(s: Str, p: Str) -> Bool = matches(s, p)\n\
                      fn groups(s: Str, p: Str) -> Option<List<Str>> = captures(s, p)\n";

static PROGRAM: LazyLock<Program> = LazyLock::new(|| {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", SOURCE));
    let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let checked = stav::check(&host, &root).expect("the program checks");
    checked
        .prepare(&Limits::default())
        .expect("the program prepares")
});

/// What the crate makes of a pattern.
enum Reference {
    Refused,
    Accepted(regex::Regex),
    /// The text around the pattern that anchors it changes its meaning, or
    /// the pattern is close to the limit of the compiled size.
    Unknown,
}

fn reference(pattern: &str) -> Reference {
    if regex_syntax::Parser::new().parse(pattern).is_err() {
        return Reference::Refused;
    }
    let anchored = |size| {
        regex::RegexBuilder::new(&format!("\\A(?:{pattern})\\z"))
            .size_limit(size)
            .build()
    };
    // The two compiled forms differ a little in size, so a pattern near the
    // limit of 1 MiB may pass in one of them alone.
    match (anchored(1 << 19), anchored(1 << 21)) {
        (Ok(regex), _) => Reference::Accepted(regex),
        (_, Err(regex::Error::CompiledTooBig(_))) => Reference::Refused,
        _ => Reference::Unknown,
    }
}

fuzz_target!(|input: &str| {
    let mut lines = input.split('\n');
    let pattern = lines.next().unwrap_or_default();
    let reference = match reference(pattern) {
        Reference::Accepted(regex) => Some(regex),
        Reference::Refused => None,
        Reference::Unknown => return,
    };
    let plain = PROGRAM
        .function::<(String, String), bool>("plain")
        .expect("the function exists");
    let groups = PROGRAM
        .function::<(String, String), Option<Vec<String>>>("groups")
        .expect("the function exists");
    let options = CallOptions::default();
    for text in lines.take(8) {
        let found = match plain.call(&options, (text.to_owned(), pattern.to_owned())) {
            Ok(found) => found,
            Err(errors) => {
                let error = &errors.iter().next().expect("one error").diagnostic;
                // A limit of the program is no answer about the pattern.
                let refused = error.code == "E0609"
                    && !error.message.contains("written size")
                    && !error.message.contains("128 KiB");
                assert!(!refused || reference.is_none(), "{pattern:?}: {errors}");
                return;
            }
        };
        let reference = reference
            .as_ref()
            .unwrap_or_else(|| panic!("{pattern:?} is accepted"));
        assert_eq!(found, reference.is_match(text), "{pattern:?} on {text:?}");
        let expected: Option<Vec<String>> = reference.captures(text).map(|all| {
            let text =
                |one: Option<regex::Match<'_>>| one.map_or("", |one| one.as_str()).to_owned();
            all.iter().skip(1).map(text).collect()
        });
        if let Ok(found) = groups.call(&options, (text.to_owned(), pattern.to_owned())) {
            assert_eq!(found, expected, "{pattern:?} on {text:?}");
        }
    }
});
