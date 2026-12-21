//! Holds every released edition to the results its programs gave when it
//! was released.
//!
//! `tests/fixtures/editions/<N>/` is the frozen corpus of edition N: a copy
//! of every fixture program of `tests/fixtures` that checked when the
//! edition was released, at the same relative path, each beside the result
//! it gave then. A program that evaluated has its canonical JSON in
//! `<name>.json`. A program that failed to evaluate has `<name>.errors`,
//! with one line for each diagnostic, `<code> <file> <start>..<end>`, which
//! gives its code, the file of its primary span and the byte range of that
//! span, or `-` in place of a file for a diagnostic about the whole
//! program. The lines are sorted. Messages, help and notes are not
//! recorded, because they may improve in any release. `BLAKE3SUMS` lists
//! the BLAKE3 hash of every other file of the corpus as `<hash>  <path>`.
//!
//! A corpus never changes once it is written, and the tests here fail on
//! any difference: a program whose result differs, and a file that was
//! changed, removed or added without its hash. The one exception is a
//! breaking fix of behavior that contradicts the documentation of an
//! edition or breaks a language invariant, which updates the results it
//! changes and their hashes by hand, as `AGENTS.md` describes. Programs keep the fixture
//! format of the other fixture tests, and this file reads them with its own
//! copy of those rules, so the rules must keep reading every corpus as
//! they read it when it was written.
//!
//! A corpus is written once, for the latest edition, in the release that
//! adds it. This is the only way to write one, and it refuses to replace a
//! corpus that exists:
//!
//! ```sh
//! STAV_FREEZE_EDITION=<N> cargo test -p stav --test frozen_editions -- --ignored
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use stav::{
    Edition, Host, HostModule, ImplicitRefs, ImportRoot, Limits, MemoryLoader, RootSpec, Source,
    SymbolType, Value, check,
};

const ROOT_DIR: &str = "app";

/// The fixture directories that a corpus copies, under `tests/fixtures`.
const SOURCES: [&str; 4] = ["check", "eval", "format/formatted", "format/unformatted"];

/// The file of a corpus that lists the hashes of its other files.
const HASHES: &str = "BLAKE3SUMS";

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn corpus_dir(edition: Edition) -> PathBuf {
    fixtures_dir()
        .join("editions")
        .join(edition.number().to_string())
}

fn released_editions() -> Vec<Edition> {
    (Edition::FIRST.number()..=Edition::LATEST.number())
        .map(|number| Edition::new(number).expect("every edition up to the latest is read"))
        .collect()
}

fn lowercase(text: &str) -> Result<String, String> {
    if text.contains(' ') {
        return Err("a symbol has no spaces".to_owned());
    }
    Ok(text.to_lowercase())
}

fn user_groups(root: &Value) -> Vec<String> {
    match root.get("users") {
        Some(Value::Map(users)) => users.iter().map(|(name, _)| name.clone()).collect(),
        _ => Vec::new(),
    }
}

/// Builds the host, root and limits of a fixture program. `#! render`
/// is accepted and has no effect, because a corpus records canonical JSON
/// alone.
fn program(text: &str) -> (Host, RootSpec, Limits) {
    let mut loader = MemoryLoader::new();
    let mut prelude = Vec::new();
    let mut parts = Vec::new();
    let mut modules = Vec::new();
    let mut symbols = Vec::new();
    let mut implicit = Vec::new();
    let mut limits = Limits::default();
    let mut root_struct = "Root".to_owned();
    let mut entries: Vec<PathBuf> = Vec::new();
    let mut files: Vec<PathBuf> = Vec::new();
    let mut sections: Vec<(String, String, String)> = Vec::new();
    let mut current: Option<(String, String, String)> = None;
    for line in text.split_inclusive('\n') {
        if let Some(header) = line.strip_prefix("#- ") {
            if let Some(section) = current.take() {
                sections.push(section);
            }
            let (kind, name) = header
                .trim()
                .split_once(' ')
                .expect("a section has a kind and a name");
            current = Some((kind.to_owned(), name.to_owned(), String::new()));
            continue;
        }
        match &mut current {
            Some((_, _, body)) => body.push_str(line),
            None => {
                let Some(option) = line
                    .strip_prefix("#! ")
                    .filter(|option| option.split_whitespace().next() != Some("edition"))
                else {
                    current = Some(("file".to_owned(), "main.stav".to_owned(), line.to_owned()));
                    continue;
                };
                let words: Vec<&str> = option.split_whitespace().collect();
                match words.as_slice() {
                    ["root", name] => root_struct = (*name).to_owned(),
                    ["entries", paths @ ..] => {
                        entries = paths.iter().map(|p| Path::new(ROOT_DIR).join(p)).collect();
                    }
                    ["symbol", name, constructor, flags @ ..] => symbols.push(SymbolType {
                        name: (*name).to_owned(),
                        words: flags.contains(&"words"),
                        strings: flags.contains(&"strings"),
                        constructor: (*constructor).to_owned(),
                        parse: lowercase,
                        values: Vec::new(),
                        complete: false,
                        values_from: None,
                    }),
                    ["implicit", target] => implicit.push(ImplicitRefs {
                        target: (*target).to_owned(),
                        labels: user_groups,
                    }),
                    ["render", ..] => {}
                    ["steps", n] => limits.steps = n.parse().expect("a step limit"),
                    _ => panic!("unknown option {option:?}"),
                }
            }
        }
    }
    if let Some(section) = current.take() {
        sections.push(section);
    }
    for (kind, name, body) in sections {
        match kind.as_str() {
            "file" => {
                let path = Path::new(ROOT_DIR).join(&name);
                files.push(path.clone());
                loader = loader.with_file(path, body);
            }
            "std" => loader = loader.with_std(name, body),
            "prelude" => prelude.push(Source::new(name, body)),
            "part" => parts.push(Source::new(name, body)),
            "host" => modules.push(HostModule {
                path: name,
                source: body,
            }),
            _ => panic!("unknown section kind {kind:?}"),
        }
    }
    if entries.is_empty() {
        entries.extend(files.first().cloned());
    }
    let mut host = Host::new(loader);
    host.prelude = prelude;
    host.implicit_parts = parts;
    host.host_modules = modules;
    host.symbols = symbols;
    host.implicit_refs = implicit;
    let root = RootSpec::new(root_struct, entries, vec![ImportRoot::new(ROOT_DIR)]);
    (host, root, limits)
}

/// Returns the extension and the text of the result of a program, or
/// `None` when it does not check.
fn result(text: &str) -> Option<(&'static str, String)> {
    let (host, root, limits) = program(text);
    let checked = check(&host, &root).ok()?;
    match checked.eval(&limits) {
        Ok(evaluated) => {
            let json = evaluated
                .to_canonical_json()
                .expect("a fixture value renders as canonical JSON");
            Some(("json", format!("{json}\n")))
        }
        Err(diagnostics) => {
            let mut lines: Vec<String> = diagnostics
                .iter()
                .map(|item| {
                    let file = item
                        .file
                        .and_then(|file| diagnostics.file_name(file))
                        .unwrap_or("-")
                        .replace('\\', "/");
                    let span = item.diagnostic.span;
                    format!(
                        "{} {file} {}..{}\n",
                        item.diagnostic.code, span.start, span.end
                    )
                })
                .collect();
            lines.sort();
            Some(("errors", lines.concat()))
        }
    }
}

/// Returns the path of every file under `dir` relative to it, with `/`
/// between components, in sorted order.
fn relative_files(dir: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), String::new())];
    while let Some((path, prefix)) = pending.pop() {
        for entry in fs::read_dir(&path).expect("the corpus directory is readable") {
            let entry = entry.expect("the corpus directory is readable");
            let name = entry
                .file_name()
                .into_string()
                .expect("the file names of a corpus are UTF-8");
            let relative = format!("{prefix}{name}");
            if entry
                .file_type()
                .expect("the file type is readable")
                .is_dir()
            {
                pending.push((entry.path(), format!("{relative}/")));
            } else {
                files.push(relative);
            }
        }
    }
    files.sort();
    files
}

fn hash(path: &Path) -> String {
    let bytes = fs::read(path).expect("the corpus file is readable");
    blake3::hash(&bytes).to_hex().to_string()
}

#[test]
fn frozen_corpora_match_their_hashes() {
    for edition in released_editions() {
        let dir = corpus_dir(edition);
        let list = fs::read_to_string(dir.join(HASHES))
            .unwrap_or_else(|_| panic!("edition {} has no {HASHES}", edition.number()));
        let mut recorded: Vec<(&str, &str)> = list
            .lines()
            .map(|line| {
                line.split_once("  ")
                    .unwrap_or_else(|| panic!("{HASHES} has a malformed line {line:?}"))
            })
            .map(|(hash, path)| (path, hash))
            .collect();
        recorded.sort();
        let present: Vec<String> = relative_files(&dir)
            .into_iter()
            .filter(|path| path != HASHES)
            .collect();
        let mut problems = Vec::new();
        for path in &present {
            match recorded.binary_search_by_key(&path.as_str(), |(path, _)| path) {
                Ok(i) if recorded[i].1 == hash(&dir.join(path)) => {}
                Ok(_) => problems.push(format!("{path} was changed")),
                Err(_) => problems.push(format!("{path} was added")),
            }
        }
        for (path, _) in &recorded {
            if present.binary_search_by(|p| p.as_str().cmp(path)).is_err() {
                problems.push(format!("{path} was removed"));
            }
        }
        assert!(
            problems.is_empty(),
            "the frozen corpus of edition {} at {} differs from its {HASHES}:\n{}",
            edition.number(),
            dir.display(),
            problems.join("\n")
        );
    }
}

#[test]
fn frozen_programs_give_their_recorded_results() {
    for edition in released_editions() {
        let dir = corpus_dir(edition);
        let files = relative_files(&dir);
        let mut programs = 0;
        let mut problems = Vec::new();
        for path in files.iter().filter(|path| path.ends_with(".stav")) {
            programs += 1;
            let stem = path.strip_suffix(".stav").expect("the path ends in .stav");
            let text = fs::read_to_string(dir.join(path)).expect("the program is UTF-8");
            let recorded: Vec<&String> = ["json", "errors"]
                .iter()
                .map(|extension| format!("{stem}.{extension}"))
                .filter_map(|name| files.binary_search(&name).ok().map(|i| &files[i]))
                .collect();
            let [recorded] = recorded.as_slice() else {
                problems.push(format!("{path} has no single recorded result"));
                continue;
            };
            let expected = fs::read_to_string(dir.join(recorded)).expect("the result is UTF-8");
            match result(&text) {
                None => problems.push(format!("{path} no longer checks")),
                Some((extension, actual)) => {
                    let now = format!("{stem}.{extension}");
                    if **recorded != now || actual != expected {
                        problems.push(format!(
                            "{path} gives a different result\n\
                             recorded in {recorded}:\n{expected}now in {now}:\n{actual}\
                             only a breaking fix of behavior that contradicts the docs or \
                             breaks an invariant updates this entry, by hand as AGENTS.md \
                             describes\n"
                        ));
                    }
                }
            }
        }
        assert!(programs > 0, "{} holds no programs", dir.display());
        assert!(
            problems.is_empty(),
            "programs of the frozen corpus of edition {} at {} changed:\n{}",
            edition.number(),
            dir.display(),
            problems.join("\n")
        );
    }
}

/// Writes the frozen corpus of the edition that `STAV_FREEZE_EDITION`
/// names, which must be the latest. Without the variable, it writes
/// nothing.
#[test]
#[ignore = "writes the frozen corpus of a new edition"]
fn freeze_the_latest_edition() {
    let Some(number) = std::env::var_os("STAV_FREEZE_EDITION") else {
        eprintln!("set STAV_FREEZE_EDITION to the number of the latest edition to freeze it");
        return;
    };
    let number: u32 = number
        .to_str()
        .and_then(|number| number.parse().ok())
        .expect("STAV_FREEZE_EDITION is an edition number");
    assert_eq!(
        Edition::new(number),
        Some(Edition::LATEST),
        "only the latest edition, {}, can be frozen",
        Edition::LATEST.number()
    );
    let dir = corpus_dir(Edition::LATEST);
    assert!(
        !dir.exists(),
        "{} exists, and a frozen corpus is never written again",
        dir.display()
    );
    for source in SOURCES {
        let mut paths: Vec<PathBuf> = fs::read_dir(fixtures_dir().join(source))
            .expect("the fixture directory exists")
            .map(|entry| entry.expect("the fixture directory is readable").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "stav"))
            .collect();
        paths.sort();
        for path in paths {
            let bytes = fs::read(&path).expect("the fixture is readable");
            let text = String::from_utf8(bytes.clone()).expect("the fixture is UTF-8");
            let Some((extension, result)) = result(&text) else {
                continue;
            };
            let target = dir
                .join(source)
                .join(path.file_name().expect("the fixture has a name"));
            fs::create_dir_all(target.parent().expect("the target has a directory"))
                .expect("the corpus directory can be created");
            fs::write(&target, bytes).expect("the program can be written");
            fs::write(target.with_extension(extension), result).expect("the result can be written");
        }
    }
    let list: String = relative_files(&dir)
        .iter()
        .map(|path| format!("{}  {path}\n", hash(&dir.join(path))))
        .collect();
    fs::write(dir.join(HASHES), list).expect("the hash list can be written");
}
