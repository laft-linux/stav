//! Holds the evaluator to the recorded behavior of the fixture programs.
//!
//! `tests/baseline/recorded.txt` has the behavior of every program under
//! `tests/fixtures` that checks, and of the programs beside it, which are
//! written for this test and together use every construct of an expression.
//! [`super::recorder`] says how a program is run and how to write one.
//!
//! Each line is one way to run a program: its result, the steps and bytes
//! that it was charged, and one hash for each part of its record. The parts
//! are the complete result with spans, contributions, priorities, symbols
//! and record, where the program stops under limits of steps, of bytes, of
//! both, of the length of a string, of the length of a collection and of the
//! depth, and for a call how a cancelled one stops.
//!
//! A fixture that was added later has no record, and is not compared. This
//! writes the records again, which is right only for a change that is meant
//! to alter what a program gives or costs:
//!
//! ```sh
//! cargo test -p stav --lib write_the_baseline -- --ignored
//! ```
//!
//! With `STAV_BASELINE_TEXT=<directory>`, the command writes the complete
//! text of every record into that directory instead. Writing it at two
//! revisions and comparing the directories shows every line that differs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::recorder::{Detail, Phase, record};

/// The lines of a part of a record that a failure shows.
const SHOWN_LINES: usize = 12;

struct Program {
    /// The path under `tests`, with `/` between components.
    name: String,
    text: String,
    detail: Detail,
}

fn tests_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// Returns every program to record, once for each text.
fn programs() -> Vec<Program> {
    let mut found = Vec::new();
    let mut directories = vec!["baseline".to_owned(), "fixtures".to_owned()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(tests_dir().join(&directory)).expect("a readable directory")
        {
            let path = entry.expect("a readable directory").path();
            let file = path.file_name().and_then(|name| name.to_str());
            let name = format!("{directory}/{}", file.expect("a UTF-8 name"));
            if path.is_dir() {
                // The programs of other directories have formats of their own.
                if !["format", "hints"].contains(&file.expect("a UTF-8 name")) {
                    directories.push(name);
                }
            } else if name.ends_with(".stav") {
                found.push((name, path));
            }
        }
    }
    found.sort();
    let mut seen = BTreeSet::new();
    let texts = found.into_iter().map(|(name, path)| {
        let text = std::fs::read_to_string(path).expect("a UTF-8 program");
        let detail = match is_own(&name) {
            true => Detail {
                strikes: 400,
                fields: 4,
            },
            false => Detail {
                strikes: 12,
                fields: 2,
            },
        };
        Program { name, text, detail }
    });
    texts
        .filter(|program| seen.insert(program.text.clone()))
        .collect()
}

/// Returns whether the program was written for the baseline.
fn is_own(name: &str) -> bool {
    name.starts_with("baseline/")
}

/// Records every program that checks, by its name.
fn records() -> BTreeMap<String, Vec<Phase>> {
    let programs = programs();
    let next = AtomicUsize::new(0);
    let records = Mutex::new(BTreeMap::new());
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(program) = programs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let phases = match record(&program.text, program.detail) {
                        Ok(phases) => phases,
                        Err(errors) if is_own(&program.name) => {
                            panic!("{} does not check:\n{errors}", program.name)
                        }
                        Err(_) => continue,
                    };
                    let mut records = records.lock().expect("no thread panicked");
                    records.insert(program.name.clone(), phases);
                }
            });
        }
    });
    records.into_inner().expect("no thread panicked")
}

/// Returns the recorded line of a phase.
fn summary(phase: &Phase) -> String {
    let mut line = format!("  {} | {} |", phase.name, phase.outcome);
    for (part, text) in &phase.parts {
        let hash = blake3::hash(text.as_bytes()).to_hex();
        write!(line, " {part}={}", &hash[..10]).expect("a string takes any text");
    }
    line
}

/// Says how the line `now` of `phase` differs from the recorded one.
fn difference(recorded: &str, now: &str, phase: &Phase) -> String {
    let split = |line: &str| -> (String, BTreeSet<String>) {
        let (head, hashes) = line.rsplit_once(" |").unwrap_or((line, ""));
        let hashes = hashes.split_whitespace().map(str::to_owned);
        (head.trim().to_owned(), hashes.collect())
    };
    let ((before, old), (after, new)) = (split(recorded), split(now));
    let mut out = String::new();
    if before != after {
        writeln!(out, "  recorded: {before}\n  now:      {after}").expect("a string");
    } else {
        writeln!(out, "  {after}").expect("a string");
    }
    for (part, text) in &phase.parts {
        let changed = |hash: &&String| hash.split('=').next() == Some(part);
        if new.difference(&old).any(|hash| changed(&hash)) {
            writeln!(out, "  its part `{part}` differs, and is now:").expect("a string");
            for line in text.lines().take(SHOWN_LINES) {
                writeln!(out, "    {line}").expect("a string");
            }
        }
    }
    out
}

/// The records of the programs that the tests of the machine write, each after
/// the hash of its text. A line has the outcome of a phase and the start of the
/// hash of each part, without the names, because these programs are many.
const MACHINE: &str = "baseline/machine.txt";

/// Holds a program that a test of the machine writes to its record in
/// `tests/baseline/machine.txt`. These records come from an evaluator over the
/// syntax tree, which shared no code with the machine. This adds the records of
/// new programs, and writes those that changed again:
///
/// ```sh
/// STAV_BASELINE_WRITE=1 cargo test -p stav --lib machine::tests
/// ```
pub(super) fn compare_with_recorded(text: &str, phases: &[Phase]) {
    static RECORDED: Mutex<Option<BTreeMap<String, String>>> = Mutex::new(None);
    let name = blake3::hash(text.as_bytes()).to_hex()[..16].to_owned();
    let lines: Vec<String> = phases.iter().map(short).collect();
    let path = tests_dir().join(MACHINE);
    let expected = {
        let mut recorded = RECORDED.lock().expect("no writer panicked");
        let recorded = recorded.get_or_insert_with(|| by_name(&path));
        if std::env::var_os("STAV_BASELINE_WRITE").is_some() {
            recorded.insert(name.clone(), lines.join("\n"));
            let entries = recorded
                .iter()
                .map(|(name, lines)| format!("{name}\n{lines}\n"));
            std::fs::write(&path, entries.collect::<String>()).expect("the records are writable");
        }
        recorded.get(&name).cloned()
    };
    let expected = expected.unwrap_or_else(|| panic!("no record `{name}` of\n{text}"));
    let expected: Vec<&str> = expected.lines().collect();
    assert_eq!(phases.len(), expected.len(), "the ways to run\n{text}");
    let mut out = String::new();
    let changed = phases.iter().zip(&lines).zip(expected);
    for ((phase, now), expected) in changed.filter(|((_, now), expected)| now != expected) {
        let name = &phase.name;
        writeln!(out, "{name}\n  recorded: {expected}\n  now:      {now}").expect("a string");
        let hashes = |line: &str| -> Vec<String> {
            let hashes = line.rsplit(" | ").next().unwrap_or_default();
            hashes.split(' ').map(str::to_owned).collect()
        };
        let hashes = hashes(now).into_iter().zip(hashes(expected));
        for ((part, text), (now, expected)) in phase.parts.iter().zip(hashes) {
            if now != expected {
                let shown: Vec<&str> = text.lines().take(SHOWN_LINES).collect();
                let shown = shown.join("\n    ");
                writeln!(out, "  its part `{part}` is now\n    {shown}").expect("a string");
            }
        }
    }
    assert!(out.is_empty(), "record `{name}` differs\n{out}of\n{text}");
}

/// Returns the line of a phase in the records of the machine.
fn short(phase: &Phase) -> String {
    let mut line = format!("  {} |", phase.outcome);
    for (_, text) in &phase.parts {
        let hash = blake3::hash(text.as_bytes()).to_hex();
        write!(line, " {}", &hash[..4]).expect("a string takes any text");
    }
    line
}

/// Reads records that each follow a line with their name.
fn by_name(path: &Path) -> BTreeMap<String, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut records = BTreeMap::<String, String>::new();
    let mut name = "";
    for line in text.lines() {
        if !line.starts_with("  ") {
            name = line;
            continue;
        }
        let lines = records.entry(name.to_owned()).or_default();
        if !lines.is_empty() {
            lines.push('\n');
        }
        lines.push_str(line);
    }
    records
}

#[test]
fn programs_give_and_cost_what_was_recorded() {
    compare(&records());
}

/// Fails when `records` differ from the recorded ones.
fn compare(records: &BTreeMap<String, Vec<Phase>>) {
    let recorded = std::fs::read_to_string(tests_dir().join("baseline/recorded.txt"))
        .expect("the records are readable");
    let mut problems = Vec::new();
    for name in records.keys().filter(|name| is_own(name)) {
        if !recorded.lines().any(|line| line == name) {
            problems.push(format!("{name} has no record\n"));
        }
    }
    let mut lines = recorded.lines().peekable();
    while let Some(name) = lines.next() {
        let mut expected = Vec::new();
        while let Some(line) = lines.next_if(|line| line.starts_with("  ")) {
            expected.push(line);
        }
        let Some(phases) = records.get(name) else {
            problems.push(format!("{name} is gone or does not check\n"));
            continue;
        };
        if phases.len() != expected.len() {
            let names: Vec<&str> = phases.iter().map(|phase| phase.name.as_str()).collect();
            let was = expected.len();
            problems.push(format!("{name} ran in {was} ways and now in {names:?}\n"));
        }
        for (phase, expected) in phases.iter().zip(expected) {
            let now = summary(phase);
            if now != expected {
                problems.push(format!("{name}\n{}", difference(expected, &now, phase)));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} records differ. `STAV_BASELINE_TEXT`, which the module of this test describes, \
         shows each line that differs. The first ones are:\n\n{}",
        problems.len(),
        problems[..problems.len().min(8)].join("\n")
    );
}

#[test]
#[ignore = "writes the records of the baseline again"]
fn write_the_baseline() {
    let records = records();
    if let Some(directory) = std::env::var_os("STAV_BASELINE_TEXT") {
        for (name, phases) in &records {
            let path = Path::new(&directory).join(format!("{name}.txt"));
            std::fs::create_dir_all(path.parent().expect("a file has a directory"))
                .expect("the directory can be created");
            let mut text = String::new();
            for phase in phases {
                writeln!(text, "== {} | {}", phase.name, phase.outcome).expect("a string");
                for (part, lines) in &phase.parts {
                    writeln!(text, "-- {part}\n{lines}").expect("a string");
                }
            }
            std::fs::write(path, text).expect("the text can be written");
        }
        return;
    }
    let mut text = String::new();
    for (name, phases) in &records {
        writeln!(text, "{name}").expect("a string");
        for phase in phases {
            writeln!(text, "{}", summary(phase)).expect("a string");
        }
    }
    std::fs::write(tests_dir().join("baseline/recorded.txt"), text)
        .expect("the records can be written");
}
