//! Generates a root of 2 000 recipe-like entry files of about 40 lines
//! each, then checks and evaluates it three times and prints how long each
//! round took.
//!
//! Run it with `cargo run --release --example recipes`. With `--assert`, the
//! run fails when the fastest round exceeds the time budget or the process
//! exceeds the memory budget, which needs the peak resident size that Linux
//! reports for a process. On an AMD Ryzen 7 7700 a round takes about 0.25 s
//! and the process peaks at about 225 MB.

use std::fmt::Write as _;
use std::io::Write as _;
use std::time::{Duration, Instant};

use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source, SymbolType};

const RECIPES: usize = 2_000;
const ROUNDS: usize = 3;
const TIME_BUDGET: Duration = Duration::from_millis(1_500);
const MEMORY_BUDGET: u64 = 300_000_000;

const PRELUDE: &str = r#"
type Build =
  | native(features: List<Str> = [], bins: List<Str> = [])
  | configured(options: List<Str> = [])
  | custom(build: Str, install: Str)

struct Source {
  url:    Str where matches(r"https://.*")
  sha256: Str where 64..=64
}

struct Package {
  version:  Str where nonEmpty
  summary:  Str
  license:  Set<License> = []
  source:   Source
  build:    Build
  deps:     List<Ref<Package>> = []
  tools:    Set<Pkg> = []
  env:      Map<Str, Str> = {}
  install:  Str = ""
  jobs:     Int where 1..=64 = 4
  url:      Str = "https://example.org/#{self.version}"
}

struct Root { packages: Map<Str, Package> = {} block package }
"#;

fn accept(text: &str) -> Result<String, String> {
    Ok(text.to_owned())
}

fn recipe(i: usize) -> String {
    let mut out = String::new();
    let dep = |k: usize| format!("pkg{}", k % RECIPES);
    let _ = write!(
        out,
        r##"# Recipe {i}
let base = "pkg{i}"
let mirrors = {{ a = "https://a.example.org", b = "https://b.example.org" }}

package {base} {{
  version = "{major}.{minor}.{patch}"
  summary = "Package number {i}, generated for the benchmark"
  license = [MIT, Apache-2.0]
  source {{
    url    = "https://example.org/#{{base}}/#{{base}}-#{{self.version}}.tar.gz"
    sha256 = "{hash}"
  }}
  build {kind} {{
    {payload}
  }}
  deps  = [{d1}, {d2}, {d3}]
  tools = [compiler, builder@4.4, pkgtool:static]
  env {{
    CFLAGS  = "-O2 -pipe"
    LDFLAGS = "-Wl,--as-needed"
    NAME    = base
  }}
  for name, m in mirrors {{
    env = {{ "MIRROR_#{{upper(name)}}" = m }}
  }}
  jobs = default(if {i} % 2 == 0 {{ 8 }} else {{ 2 }})
  summary = default("no summary")
  if {i} % 5 == 0 {{
    deps = [{d4}]
    env {{ STATIC = "1" }}
  }}
  install = """
    install -Dm755 build/#{{base}} "$DESTDIR/usr/bin/#{{base}}"
    install -Dm644 README.md "$DESTDIR/usr/share/doc/#{{base}}/README"
    for f in docs/*.md; do
      install -Dm644 "$f" "$DESTDIR/usr/share/doc/#{{base}}/$(basename "$f")"
    done
    printf 'installed %s\n' "#{{self.version}}"
    """
}}
"##,
        base = format_args!("pkg{i}"),
        major = i % 7,
        minor = i % 13,
        patch = i % 5,
        hash = format_args!("{:064x}", i * 7919),
        kind = ["native", "configured", "custom"][i % 3],
        payload = [
            r#"features = ["a", "b"], bins = ["tool"]"#,
            r#"options = ["-Ddocs=false", "-Dtests=false"]"#,
            r#"build = "build -j#{4}", install = "build install""#,
        ][i % 3],
        d1 = dep(i + 1),
        d2 = dep(i + 7),
        d3 = dep(i * 3 + 11),
        d4 = dep(i + 100),
    );
    out
}

/// Checks and evaluates the root once and returns the time the check took, the
/// time check and evaluation took together, and the size of the canonical
/// JSON, which is rendered after the timing stops.
fn round(host: &Host, root: &RootSpec) -> Result<(Duration, Duration, usize), String> {
    let start = Instant::now();
    let checked = stav::check(host, root).map_err(|diagnostics| diagnostics.to_string())?;
    let checked_at = start.elapsed();
    let evaluated = checked
        .eval(&Limits::default())
        .map_err(|diagnostics| diagnostics.to_string())?;
    let total = start.elapsed();
    let json = evaluated
        .to_canonical_json()
        .map_err(|error| error.to_string())?;
    Ok((checked_at, total, json.len()))
}

/// The peak resident set size of this process in bytes, from the high water
/// mark the kernel keeps. `None` where `/proc` does not report it.
fn peak_resident_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    let kib = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    Some(kib * 1024)
}

fn main() {
    let argument = std::env::args().nth(1);
    if let Some(arg) = &argument
        && arg != "--assert"
    {
        eprintln!("unknown argument `{arg}`: the only argument is `--assert`");
        std::process::exit(2);
    }
    let mut loader = MemoryLoader::new();
    let mut entries = Vec::with_capacity(RECIPES);
    let mut lines = 0;
    for i in 0..RECIPES {
        let text = recipe(i);
        lines += text.lines().count();
        let path = format!("repo/recipes/pkg{i}/package.stav");
        loader = loader.with_file(&path, text);
        entries.push(path.into());
    }
    let mut host = Host::new(loader);
    host.prelude = vec![Source::new("prelude/package.stav", PRELUDE)];
    host.symbols = ["Pkg", "License"]
        .iter()
        .map(|name| SymbolType {
            name: (*name).to_owned(),
            words: true,
            strings: true,
            constructor: name.to_lowercase(),
            parse: accept,
            values: Vec::new(),
            complete: false,
            values_from: None,
        })
        .collect();
    let root = RootSpec::new("Root", entries, vec![ImportRoot::new("repo")]);
    let mut stdout = std::io::stdout().lock();
    let mut fastest = Duration::MAX;
    for number in 1..=ROUNDS {
        let (checked_at, total, json) = match round(&host, &root) {
            Ok(times) => times,
            Err(diagnostics) => {
                eprintln!("{diagnostics}");
                std::process::exit(1);
            }
        };
        fastest = fastest.min(total);
        let _ = writeln!(
            stdout,
            "{RECIPES} recipes, {lines} lines, round {number} of {ROUNDS}: check {:.0} ms, eval {:.0} ms, total {:.0} ms, {json} bytes of canonical JSON",
            checked_at.as_secs_f64() * 1000.0,
            (total - checked_at).as_secs_f64() * 1000.0,
            total.as_secs_f64() * 1000.0,
        );
    }
    if argument.is_none() {
        return;
    }
    let Some(peak) = peak_resident_bytes() else {
        eprintln!(
            "the peak resident size of this process cannot be read here, so the memory budget cannot be checked"
        );
        std::process::exit(1);
    };
    let _ = writeln!(
        stdout,
        "fastest round {:.0} ms of a {:.0} ms budget, peak resident {:.0} MB of a {:.0} MB budget",
        fastest.as_secs_f64() * 1000.0,
        TIME_BUDGET.as_secs_f64() * 1000.0,
        peak as f64 / 1_000_000.0,
        MEMORY_BUDGET as f64 / 1_000_000.0,
    );
    let over_time = fastest > TIME_BUDGET;
    let over_memory = peak > MEMORY_BUDGET;
    if over_time {
        eprintln!(
            "the fastest round of {:.0} ms exceeds the time budget of {:.0} ms",
            fastest.as_secs_f64() * 1000.0,
            TIME_BUDGET.as_secs_f64() * 1000.0
        );
    }
    if over_memory {
        eprintln!(
            "the peak resident size of {:.0} MB exceeds the memory budget of {:.0} MB",
            peak as f64 / 1_000_000.0,
            MEMORY_BUDGET as f64 / 1_000_000.0
        );
    }
    if over_time || over_memory {
        std::process::exit(1);
    }
}
