//! Measures how checking and evaluating grow with the size of a program.
//!
//! Each construct of the language has a generator, which writes one program of
//! a given size and the result that it must have. Each construct is measured at
//! three sizes. Every size is four times the one before, so a phase that is
//! linear grows fourfold. The report has no budget and fails only on a wrong
//! result.
//!
//! Run it with `cargo run --release --example scaling`, or name constructs
//! after `--` to measure only those. Each phase of each size runs in a fresh
//! process, because the peak resident size that Linux reports for a process
//! never falls. `perf stat` counts the instructions of that process from
//! outside, and the column shows `-` where it is missing. The cost of the
//! phases before is subtracted from the instructions. The peak includes the
//! phases before, and leaves out only what the process takes to generate the
//! program. The check includes the parsing of the file.
//!
//! `scaling CONSTRUCT PHASE SIZE` runs one phase in this process, which suits
//! a profiler.

use std::fmt::Write as _;
use std::io::Write as _;
use std::process::Command;
use std::time::Instant;

use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec};

/// Each phase with the index of the phase whose instructions it repeats.
const PHASES: [(&str, usize); 5] = [
    ("source", 0),
    ("parse", 0),
    ("check", 0),
    ("eval", 2),
    ("output", 3),
];

/// What a program must evaluate to.
enum Expected {
    /// The canonical JSON of the value.
    Json(String),
    /// The number of errors that the evaluation reports.
    Errors(usize),
}

type Generator = fn(usize) -> (String, Expected);

/// Each construct with its smallest size and its generator. The checker refuses
/// a `match` on a sum of 16 000 variants, so the sums are smaller.
const CONSTRUCTS: [(&str, usize, Generator); 14] = [
    ("lists", 2_000, lists),
    ("maps", 2_000, maps),
    ("blocks", 2_000, blocks),
    ("paths", 2_000, paths),
    ("lets", 2_000, lets),
    ("functions", 2_000, functions),
    ("structs", 2_000, structs),
    ("struct-chain", 2_000, struct_chain),
    ("reverse-chain", 2_000, reverse_chain),
    ("sums", 500, sums),
    ("self", 2_000, self_chain),
    ("contributions", 2_000, contributions),
    ("references", 2_000, references),
    ("conflicts", 2_000, conflicts),
];

/// Joins the text of `0..n` with commas.
fn join(n: usize, item: impl Fn(usize) -> String) -> String {
    (0..n).map(item).collect::<Vec<_>>().join(",")
}

/// Writes the text of `0..n` on a line each.
fn lines(n: usize, item: impl Fn(usize) -> String) -> String {
    (0..n).fold(String::new(), |mut out, i| {
        let _ = writeln!(out, "{}", item(i));
        out
    })
}

/// The key of entry `i`, padded so that the order of keys is that of numbers.
fn key(i: usize) -> String {
    format!("k{i:06}")
}

fn lists(n: usize) -> (String, Expected) {
    let items = join(n, |i| i.to_string());
    (
        format!("struct Root {{ items: List<Int> }}\nitems = [{items}]\n"),
        Expected::Json(format!(r#"{{"items":[{items}]}}"#)),
    )
}

fn maps(n: usize) -> (String, Expected) {
    let entries = lines(n, |i| format!("  {} = {i}", key(i)));
    let json = join(n, |i| format!(r#""{}":{i}"#, key(i)));
    (
        format!("struct Root {{ items: Map<Str, Int> }}\nitems = {{\n{entries}}}\n"),
        Expected::Json(format!(r#"{{"items":{{{json}}}}}"#)),
    )
}

const ITEMS: &str = "struct Item { a: Int, b: Int = 1 }
struct Root { items: Map<Str, Item> = {} block item }
";

fn items_json(n: usize) -> Expected {
    let json = join(n, |i| format!(r#""{}":{{"a":{i},"b":1}}"#, key(i)));
    Expected::Json(format!(r#"{{"items":{{{json}}}}}"#))
}

fn blocks(n: usize) -> (String, Expected) {
    let body = lines(n, |i| format!("item {} {{ a = {i} }}", key(i)));
    (format!("{ITEMS}{body}"), items_json(n))
}

fn paths(n: usize) -> (String, Expected) {
    let body = lines(n, |i| format!("items.{}.a = {i}", key(i)));
    (format!("{ITEMS}{body}"), items_json(n))
}

fn lets(n: usize) -> (String, Expected) {
    let chain = lines(n, |i| format!("let v{} = v{i} + 1", i + 1));
    (
        format!("struct Root {{ last: Int }}\nlet v0 = 0\n{chain}last = v{n}\n"),
        Expected::Json(format!(r#"{{"last":{n}}}"#)),
    )
}

fn functions(n: usize) -> (String, Expected) {
    let declared = lines(n, |i| format!("fn f{i}(x: Int) -> Int = base(x) + {i}"));
    let calls = join(n, |i| format!("f{i}(1)"));
    let json = join(n, |i| (i + 2).to_string());
    (
        format!(
            "struct Root {{ items: List<Int> }}\nfn base(x: Int) -> Int = x + 1\n{declared}items = [{calls}]\n"
        ),
        Expected::Json(format!(r#"{{"items":[{json}]}}"#)),
    )
}

fn structs(n: usize) -> (String, Expected) {
    let fields = lines(n, |i| format!("  {}: Int", key(i)));
    let set = lines(n, |i| format!("{} = {i}", key(i)));
    let json = join(n, |i| format!(r#""{}":{i}"#, key(i)));
    (
        format!("struct Root {{\n{fields}}}\n{set}"),
        Expected::Json(format!("{{{json}}}")),
    )
}

fn struct_chain(n: usize) -> (String, Expected) {
    let chain = lines(n, |i| format!("struct S{} {{ a: Option<S{i}> }}", i + 1));
    (
        format!("struct S0 {{ a: Int = 0 }}\n{chain}struct Root {{ top: S{n} = {{}} }}\n"),
        Expected::Json(r#"{"top":{"a":null}}"#.to_owned()),
    )
}

/// Every struct needs the one declared after it. The root does not hold the
/// chain, because its value would nest too deeply.
fn reverse_chain(n: usize) -> (String, Expected) {
    let chain = lines(n, |i| format!("struct S{i} {{ a: S{} }}", i + 1));
    (
        format!("{chain}struct S{n} {{ a: Int }}\nstruct Root {{ x: Int = 0 }}\n"),
        Expected::Json(r#"{"x":0}"#.to_owned()),
    )
}

fn sums(n: usize) -> (String, Expected) {
    let variants = lines(n, |i| format!("  | {}(x: Int)", key(i)));
    let arms = lines(n, |i| format!("  {}(x) => x + {i}", key(i)));
    let values = join(n, |i| format!("{}(1)", key(i)));
    let json = join(n, |i| format!(r#"{{"{}":{{"x":1}}}}"#, key(i)));
    let last = key(n - 1);
    (
        format!(
            "type Sum =\n{variants}\nfn number(s: Sum) -> Int = match s {{\n{arms}}}\nstruct Root {{ items: List<Sum>, last: Int }}\nitems = [{values}]\nlast = number({last}(1))\n"
        ),
        Expected::Json(format!(r#"{{"items":[{json}],"last":{n}}}"#)),
    )
}

fn self_chain(n: usize) -> (String, Expected) {
    let fields = lines(n, |i| {
        format!("  {}: Int = self.{} + 1", key(i + 1), key(i))
    });
    let json = join(n + 1, |i| format!(r#""{}":{i}"#, key(i)));
    (
        format!("struct Root {{\n  {}: Int = 0\n{fields}}}\n", key(0)),
        Expected::Json(format!("{{{json}}}")),
    )
}

fn contributions(n: usize) -> (String, Expected) {
    let body = lines(n, |i| format!("items = [{i}]"));
    let json = join(n, |i| i.to_string());
    (
        format!("struct Root {{ items: List<Int> }}\n{body}"),
        Expected::Json(format!(r#"{{"items":[{json}]}}"#)),
    )
}

fn references(n: usize) -> (String, Expected) {
    let next = |i: usize| key((i + 1) % n);
    let body = lines(n, |i| format!("item {} {{ next = {} }}", key(i), next(i)));
    let json = join(n, |i| format!(r#""{}":{{"next":"{}"}}"#, key(i), next(i)));
    (
        format!(
            "struct Item {{ next: Ref<Item> }}\nstruct Root {{ items: Map<Str, Item> = {{}} block item }}\n{body}"
        ),
        Expected::Json(format!(r#"{{"items":{{{json}}}}}"#)),
    )
}

fn conflicts(n: usize) -> (String, Expected) {
    let body = lines(n, |i| format!("items.{0} = 1\nitems.{0} = 2", key(i)));
    (
        format!("struct Root {{ items: Map<Str, Int> = {{}} }}\n{body}"),
        Expected::Errors(n),
    )
}

fn print(line: &str) {
    let _ = writeln!(std::io::stdout(), "{line}");
}

/// The peak resident set size of this process in bytes, from the high water
/// mark the kernel keeps. Zero where `/proc` does not report it.
fn peak_resident_bytes() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .map_or(0, |kib| kib * 1024)
}

/// Runs a program up to `phase` and prints the nanoseconds of that phase alone
/// and the peak of the process in bytes.
fn run(generator: Generator, phase: &str, size: usize) -> Result<(), String> {
    let (source, expected) = generator(size);
    let done = |start: Instant| {
        let nanos = start.elapsed().as_nanos();
        print(&format!("{nanos} {}", peak_resident_bytes()));
        Ok(())
    };
    if phase == "source" {
        return done(Instant::now());
    }
    if phase == "parse" {
        let start = Instant::now();
        let parsed = stav::parse(&source);
        let printed = done(start);
        drop(parsed);
        return printed;
    }
    let host = Host::new(MemoryLoader::new().with_file("repo/root.stav", source));
    let root = RootSpec::new(
        "Root",
        vec!["repo/root.stav".into()],
        vec![ImportRoot::new("repo")],
    );
    let start = Instant::now();
    let checked = stav::check(&host, &root).map_err(|errors| errors.to_string())?;
    if phase == "check" {
        return done(start);
    }
    let start = Instant::now();
    let result = checked.eval(&Limits::default());
    if phase == "eval" {
        return done(start);
    }
    let start = Instant::now();
    let right = match (&result, &expected) {
        (Ok(value), Expected::Json(json)) => {
            value.to_canonical_json().map_err(|e| e.to_string())? == *json
        }
        (Err(errors), Expected::Errors(count)) => {
            errors.to_string().matches("error[").count() == *count
        }
        (Err(errors), Expected::Json(_)) => return Err(errors.to_string()),
        (Ok(_), Expected::Errors(_)) => false,
    };
    if !right {
        return Err("the result is not the expected one".to_owned());
    }
    done(start)
}

/// What one process measured.
#[derive(Clone, Copy)]
struct Sample {
    instructions: Option<u64>,
    nanos: u64,
    peak: u64,
}

/// Runs one phase in a fresh process, under `perf stat` where it works.
fn measure(construct: &str, phase: &str, size: usize) -> Result<Sample, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let size = size.to_string();
    let args = [construct, phase, &size];
    let counted = Command::new("perf")
        .args(["stat", "-x", ",", "-e", "instructions:u"])
        .arg(&exe)
        .args(args)
        .output()
        .ok()
        .and_then(|output| {
            let text = String::from_utf8_lossy(&output.stderr).into_owned();
            let line = text.lines().find(|line| line.contains("instructions:u"))?;
            let count = line.split(',').next()?.parse::<u64>().ok()?;
            Some((output, count))
        });
    let (output, instructions) = match counted {
        Some((output, count)) => (output, Some(count)),
        None => {
            let output = Command::new(&exe).args(args).output();
            (output.map_err(|error| error.to_string())?, None)
        }
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut numbers = text.split_whitespace().map(str::parse::<u64>);
    match (output.status.success(), numbers.next(), numbers.next()) {
        (true, Some(Ok(nanos)), Some(Ok(peak))) => Ok(Sample {
            instructions,
            nanos,
            peak,
        }),
        _ => Err(format!(
            "{construct} {phase} {size} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )),
    }
}

/// Measures every phase of one construct at every size and prints a line for
/// each phase.
fn report(construct: &str, smallest: usize) -> Result<(), String> {
    let sizes = [smallest, smallest * 4, smallest * 16];
    print(&format!("{construct} at sizes {sizes:?}"));
    let mut phases: Vec<Vec<Sample>> = Vec::new();
    for (number, (phase, before)) in PHASES.into_iter().enumerate() {
        let samples = sizes
            .iter()
            .map(|&size| measure(construct, phase, size))
            .collect::<Result<Vec<_>, _>>()?;
        phases.push(samples);
        if number == 0 {
            continue;
        }
        let mut row = format!("  {phase:<7}");
        let mut last = None;
        for (i, sample) in phases[number].iter().enumerate() {
            let own = sample
                .instructions
                .zip(phases[before][i].instructions)
                .map(|(all, before)| all.saturating_sub(before) as f64 / 1e6);
            let growth = own
                .zip(last)
                .filter(|&(_, last): &(f64, f64)| last >= 0.1)
                .map(|(own, last)| own / last);
            let show = |value: Option<f64>| value.map_or("-".to_owned(), |v| format!("{v:.1}"));
            let _ = write!(
                row,
                " |{:>9} {:>5}{:>8.1}{:>7.1}",
                show(own),
                show(growth),
                sample.nanos as f64 / 1e6,
                sample.peak.saturating_sub(phases[0][i].peak) as f64 / 1e6,
            );
            last = own;
        }
        print(&row);
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let find = |name: &str| CONSTRUCTS.iter().find(|(known, ..)| *known == name);
    let result = if let [name, phase, size] = args.as_slice()
        && let Some((.., generator)) = find(name)
        && PHASES.iter().any(|(known, _)| known == phase)
        && let Ok(size) = size.parse()
    {
        run(*generator, phase, size)
    } else if let Some(unknown) = args.iter().find(|name| find(name).is_none()) {
        Err(format!("unknown construct `{unknown}`"))
    } else {
        print("millions of instructions, their growth, milliseconds and peak in MB for each size");
        CONSTRUCTS
            .iter()
            .filter(|(name, ..)| args.is_empty() || args.iter().any(|arg| arg == name))
            .try_for_each(|(name, smallest, _)| report(name, *smallest))
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
