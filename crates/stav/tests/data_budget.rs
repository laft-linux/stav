//! Holds [`stav::DataReader`] to its budget of time and memory.
//!
//! The test compares a read of a document with `serde_json::from_str` on
//! compact JSON of the same data, and measures how long a reader takes to
//! prepare. It is ignored by default, because it takes three minutes and its
//! numbers mean something only in an optimized build:
//!
//! ```sh
//! cargo test --profile budget -p stav --test data_budget -- --ignored --nocapture
//! ```
//!
//! The `budget` profile optimizes across crates, as an application that cares
//! about its speed does. With `--release` in its place the test measures the
//! plain release profile.
//!
//! It runs on Linux only, because the kernel reports the peak memory of a
//! process in `/proc/self/status`.
//!
//! Every measurement is a process of its own, for which the test binary
//! starts itself again, so none finds the heap that another one grew. The
//! variants take turns, and each round reads a document as JSON and as Stav
//! one directly after the other. The ratios are the medians of the ratios of
//! all rounds. Both runs of a round meet about the same load, so it mostly
//! cancels out, and the median drops the rounds where it does not. On a
//! machine with three times more work than cores, that ratio stayed within
//! 0.07 over six repetitions of 40 rounds, while the ratio of the shortest
//! times went from 1.29 to 1.94 for the same document.
//!
//! The limit for preparing counts the memory that preparing allocates, and not
//! the program code that runs for the first time. The kernel maps that code in
//! large pieces, and how much of it depends on the layout of the binary and on
//! what is in the page cache. One binary took between 0.9 and 2.1 MiB in all,
//! of which the reader allocated about 0.1 MiB. A process of its own therefore
//! loads the code before it measures the allocated memory. The table shows both.

#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::fs;
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use stav::{
    AttrPath, Checked, DataReader, Edition, Host, ImportRoot, Limits, MemoryLoader, RootSpec,
    Source, string_literal,
};

/// How often every variant is measured.
const ROUNDS: usize = 40;
/// The sizes of the documents in KiB.
const SIZES: [usize; 4] = [256, 1024, 4096, 65536];
/// How much more than JSON a read may take, in time and in memory.
const READ_LIMIT: f64 = 2.0;
const PREPARE_LIMIT_MS: f64 = 1.0;
/// Counts only the memory that preparing allocates.
const PREPARE_LIMIT_KIB: f64 = 2048.0;

/// Holds what a process that measures has to do: a shape, a variant and the
/// path of the document.
const JOB: &str = "STAV_DATA_BUDGET_JOB";
/// Stands before the result in the output of such a process.
const RESULT: &str = "measured:";

/// One shape of data.
trait Shape: DeserializeOwned + Serialize + PartialEq + Debug + 'static {
    const NAME: &'static str;
    /// The declarations, with `Root` as the root struct.
    const SCHEMA: &'static str;
    /// Writes a document with `count` elements, without the alignment.
    fn text(count: usize) -> String;
}

/// A small generator of repeatable numbers.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % n
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }

    fn date(&mut self) -> String {
        let (year, month, day) = (self.below(4), self.below(12), self.below(28));
        format!("202{}-{:02}-{:02}", 3 + year, 1 + month, 1 + day)
    }
}

/// Writes `value` as a literal, or `none`.
fn optional(value: Option<String>) -> String {
    value.unwrap_or_else(|| "none".to_owned())
}

/// Many small structs of the same kind.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Records {
    schema: i64,
    entries: BTreeMap<String, Record>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Record {
    name: String,
    size: i64,
    tags: Vec<String>,
    ok: bool,
}

impl Shape for Records {
    const NAME: &'static str = "records";
    const SCHEMA: &'static str = "
struct Entry {
  name: Str where 1..=64
  size: Int where 0..=1000000000
  tags: List<Str where 1..=16> where ..=8
  ok: Bool
}
struct Root { schema: Int, entries: Map<Str, Entry> }";

    fn text(count: usize) -> String {
        let mut text = String::from("schema = 1\nentries = exact(\n{\n");
        for i in 0..count {
            text.push_str(&format!(
                "\"entry-{i:06}\" = {{\nname = \"package number {i}\",\nsize = {},\n\
                 tags = [\"alpha\", \"beta\", \"t{}\"],\nok = {},\n}},\n",
                i * 37,
                i % 13,
                i % 3 != 0,
            ));
        }
        text.push_str("},\n)\n");
        text
    }
}

/// A catalog of models: nested maps, many fields, options, floats and a sum
/// type.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Catalog {
    version: i64,
    providers: BTreeMap<String, Provider>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Provider {
    name: String,
    api: Option<String>,
    package: String,
    env: Vec<String>,
    doc: Option<String>,
    models: BTreeMap<String, Model>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Model {
    name: String,
    family: Option<String>,
    release_date: String,
    knowledge: Option<String>,
    attachment: bool,
    reasoning: bool,
    tool_call: bool,
    temperature: bool,
    input: Vec<String>,
    output: Vec<String>,
    cost: Option<Cost>,
    limit: Limit,
    status: Status,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Cost {
    input: f64,
    output: f64,
    cache_read: Option<f64>,
    cache_write: Option<f64>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Limit {
    context: i64,
    output: i64,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Stable,
    Beta,
    Deprecated {
        since: String,
        replacement: Option<String>,
    },
}

impl Shape for Catalog {
    const NAME: &'static str = "catalog";
    const SCHEMA: &'static str = "
type Status = stable | beta | deprecated(since: Str where 10..=10, replacement: Option<Str>)
struct Cost {
  input: Float
  output: Float
  cache_read: Option<Float>
  cache_write: Option<Float>
}
struct Limit { context: Int where 1..=100000000, output: Int where 1..=100000000 }
struct Model {
  name: Str where 1..=100
  family: Option<Str>
  release_date: Str where 10..=10
  knowledge: Option<Str>
  attachment: Bool = false
  reasoning: Bool = false
  tool_call: Bool = false
  temperature: Bool = true
  input: List<Str> where 1..=8
  output: List<Str> where 1..=8
  cost: Option<Cost>
  limit: Limit
  status: Status = stable
}
struct Provider {
  name: Str where 1..=100
  api: Option<Str>
  package: Str
  env: List<Str>
  doc: Option<Str>
  models: Map<Str, Model>
}
struct Root { version: Int, providers: Map<Str, Provider> }";

    /// `count` is the number of models, with up to 40 for each provider.
    fn text(count: usize) -> String {
        let mut random = Random(7);
        let mut text = String::from("version = 3\nproviders = exact(\n{\n");
        for p in 0..count.div_ceil(40) {
            let models: BTreeMap<_, _> = (p * 40..((p + 1) * 40).min(count))
                .map(|i| model(&mut random, i))
                .collect();
            let api = (p % 3 != 0).then(|| format!("\"https://api.provider-{p}.example.org/v1\""));
            let doc =
                (p % 4 != 0).then(|| format!("\"https://provider-{p}.example.org/docs/models\""));
            text.push_str(&format!(
                "\"provider-{p:04}\" = {{\nname = \"Provider {p}\",\napi = {},\n\
                 package = \"@example/openai-compatible\",\nenv = [\"PROVIDER_{p}_API_KEY\"],\n\
                 doc = {},\nmodels = {{\n",
                optional(api),
                optional(doc),
            ));
            for (key, model) in models {
                text.push_str(&format!("\"{key}\" = {model},\n"));
            }
            text.push_str("},\n},\n");
        }
        text.push_str("},\n)\n");
        text
    }
}

/// Returns the key and the text of the model `i`.
fn model(random: &mut Random, i: usize) -> (String, String) {
    let family = random.pick(&["opal", "granite", "basalt", "quartz", "mica-mini"]);
    let major = 1 + random.below(6);
    let price = random.pick(&[0.05, 0.15, 0.4, 1.0, 1.25, 2.5, 3.0, 15.0]);
    let shown_family = (!random.one_in(3)).then(|| format!("\"{family}\""));
    let released = random.date();
    let knowledge = random
        .one_in(2)
        .then(|| format!("\"{}\"", &random.date()[..7]));
    let (attachment, reasoning) = (random.one_in(2), random.one_in(2));
    let (tool_call, temperature) = (!random.one_in(5), !random.one_in(5));
    let input = random.pick(&[
        "\"text\"",
        "\"text\", \"image\"",
        "\"text\", \"image\", \"pdf\"",
    ]);
    let cost = (!random.one_in(6)).then(|| {
        let read = random.one_in(2).then(|| format!("{:?}", price / 8.0));
        let write = random.one_in(4).then(|| format!("{:?}", price * 1.25));
        format!(
            "{{ input = {price:?}, output = {:?}, cache_read = {}, cache_write = {} }}",
            price * 4.0,
            optional(read),
            optional(write)
        )
    });
    let context = random.pick(&[32_768, 128_000, 200_000, 1_000_000]);
    let output = random.pick(&[4_096, 8_192, 64_000, 128_000]);
    let status = match random.below(8) {
        0 => "beta".to_owned(),
        1 => {
            let since = random.date();
            let replacement = random
                .one_in(2)
                .then(|| format!("\"{family}-{}\"", major + 1));
            let replacement = optional(replacement);
            format!("deprecated(since = \"{since}\", replacement = {replacement})")
        }
        _ => "stable".to_owned(),
    };
    let text = format!(
        "{{\nname = \"{family} {major} build {i}\",\nfamily = {},\nrelease_date = \"{released}\",\n\
         knowledge = {},\nattachment = {attachment},\nreasoning = {reasoning},\n\
         tool_call = {tool_call},\ntemperature = {temperature},\ninput = [{input}],\n\
         output = [\"text\"],\ncost = {},\n\
         limit = {{ context = {context}, output = {output} }},\nstatus = {status},\n}}",
        optional(shown_family),
        optional(knowledge),
        optional(cost),
    );
    (format!("{family}-{major}-{i:05}"), text)
}

/// Long strings, of which a quarter has escapes and a quarter has text outside
/// ASCII.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Text {
    notes: Vec<Note>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Note {
    title: String,
    body: String,
}

impl Shape for Text {
    const NAME: &'static str = "text";
    const SCHEMA: &'static str = "
struct Note { title: Str where 1..=100, body: Str where ..=100000 }
struct Root { notes: List<Note> }";

    fn text(count: usize) -> String {
        const PLAIN: [&str; 10] = [
            "the", "session", "reader", "keeps", "every", "message", "in", "order", "of", "arrival",
        ];
        const WIDE: [&str; 6] = [
            "caf\u{e9}",
            "na\u{ef}ve",
            "\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442}",
            "\u{732b}\u{306f}\u{5bdd}\u{308b}",
            "stra\u{df}e",
            "plain",
        ];
        let mut random = Random(11);
        let mut text = String::from("notes = exact(\n[\n");
        for i in 0..count {
            let (escapes, wide) = (i % 4 == 2, i % 4 == 3);
            let mut body = String::new();
            for n in 0..60 + random.below(400) {
                let word = match wide {
                    true => random.pick(&WIDE),
                    false => random.pick(&PLAIN),
                };
                match n {
                    0 => {}
                    _ if escapes && n % 12 == 0 => body.push('\n'),
                    _ => body.push(' '),
                }
                match escapes && n % 25 == 24 {
                    true => body.push_str(&format!("\"{word}\"")),
                    false => body.push_str(word),
                }
            }
            let body = string_literal(&body);
            text.push_str(&format!("{{\ntitle = \"Note {i}\",\nbody = {body},\n}},\n"));
        }
        text.push_str("],\n)\n");
        text
    }
}

/// Checks `text` as the only entry of a program with the schema of `T`.
fn checked<T: Shape>(text: &str) -> Checked {
    let mut host = Host::new(MemoryLoader::new().with_file("app/data.stav", text));
    host.prelude.push(Source::new("schema.stav", T::SCHEMA));
    let root = ImportRoot::new("app");
    let spec = RootSpec::new("Root", vec!["app/data.stav".into()], vec![root]);
    stav::check(&host, &spec).expect("the program checks")
}

fn prepare<T: Shape>() -> DataReader {
    let checked = checked::<T>("");
    checked
        .data_reader(Edition::FIRST)
        .expect("a reader supports the schema")
}

/// Returns a document of `T` as [`Checked::render_stav`] writes it.
fn document<T: Shape>(count: usize) -> String {
    stav::format(&T::text(count)).expect("the document parses")
}

/// Proves that [`document`] writes what [`Checked::render_stav`] does, and
/// that the reader and an evaluation read the same data from it.
fn prove<T: Shape>() {
    let text = document::<T>(100);
    let limits = Limits::default();
    let checked = checked::<T>(&text);
    let evaluated = checked.eval(&limits).expect("the document evaluates");
    let destination = Path::new("app/data.stav");
    let rendered = checked
        .render_stav(destination, evaluated.value(), &limits, Edition::FIRST)
        .expect("the value renders");
    assert_eq!(text, rendered);
    let value: T = evaluated.get(&AttrPath::root()).expect("the value fits");
    let read: T = prepare::<T>().read(&text).expect("the document reads");
    assert_eq!(read, value);
}

/// Returns the largest document of whole elements that stays within `size`,
/// to about three percent.
fn fill<T: Shape>(size: usize) -> String {
    let mut count = 80;
    loop {
        let text = document::<T>(count);
        if text.len() <= size && text.len() * 100 >= size * 97 {
            return text;
        }
        let ratio = (size as f64 * 0.985 / text.len() as f64).min(8.0);
        count = (count as f64 * ratio) as usize;
    }
}

/// Writes the documents of `T` and the same data as JSON.
fn write<T: Shape>(directory: &Path) {
    prove::<T>();
    let reader = prepare::<T>();
    for size in SIZES {
        let text = fill::<T>(size * 1024);
        let data: T = reader.read(&text).expect("the document reads");
        let json = serde_json::to_string(&data).expect("the data has a JSON form");
        assert_eq!(
            serde_json::from_str::<T>(&json).expect("the JSON reads"),
            data
        );
        fs::write(path::<T>(directory, size, "stav"), text).expect("the directory is writable");
        fs::write(path::<T>(directory, size, "json"), json).expect("the directory is writable");
    }
}

fn path<T: Shape>(directory: &Path, size: usize, variant: &str) -> PathBuf {
    directory.join(format!("{}-{size}.{variant}", T::NAME))
}

/// Returns a size that the kernel reports for this process, in KiB.
fn status(key: &str) -> i64 {
    let status = fs::read_to_string("/proc/self/status").expect("procfs is mounted");
    let line = status.lines().find_map(|line| line.strip_prefix(key));
    let number = line.and_then(|line| line.split_whitespace().next());
    number
        .and_then(|number| number.parse().ok())
        .expect("the kernel reports the size")
}

/// Prints the time that `work` takes in nanoseconds, and by how many KiB the
/// peak resident size grows while its result still exists.
fn measure<R>(work: impl FnOnce() -> R) {
    fs::write("/proc/self/clear_refs", "5").expect("the peak can be reset");
    let before = status("VmRSS:");
    let start = Instant::now();
    let result = work();
    let time = start.elapsed().as_nanos();
    let growth = status("VmHWM:") - before;
    black_box(result);
    eprintln!("\n{RESULT} {time} {growth}");
}

/// Does what [`JOB`] asks of this process.
fn work<T: Shape>(variant: &str, path: &str) {
    if variant == "prepare" {
        return measure(prepare::<T>);
    }
    // A thread has a heap of its own, so the memory that preparing the reader
    // gave back is not there for the measured work to use again. The JSON
    // variant prepares one too, so that both start from the same state.
    let reader = std::thread::spawn(prepare::<T>)
        .join()
        .expect("the reader prepares");
    if variant == "allocate" {
        return measure(prepare::<T>);
    }
    let open = || fs::read_to_string(path).expect("the document exists");
    match variant {
        "stav" => measure(|| {
            let text = open();
            let data: T = reader.read(&text).expect("the document reads");
            (text, data)
        }),
        "json" => measure(|| {
            let text = open();
            let data: T = serde_json::from_str(&text).expect("the JSON reads");
            (text, data)
        }),
        _ => panic!("unknown variant `{variant}`"),
    }
}

/// The measurements of one variant.
#[derive(Default)]
struct Samples {
    ms: Vec<f64>,
    kib: Vec<f64>,
}

impl Samples {
    /// Measures `variant` once in a process of its own.
    fn add<T: Shape>(&mut self, variant: &str, path: &Path) {
        let program = std::env::current_exe().expect("the test binary has a path");
        let output = Command::new(program)
            .args(["--ignored", "--exact", "data_reader_stays_within_budget"])
            .args(["--nocapture", "--test-threads=1"])
            .env(JOB, format!("{} {variant} {}", T::NAME, path.display()))
            .output()
            .expect("the test binary starts");
        let output = String::from_utf8_lossy(&output.stderr);
        let result = output.lines().find_map(|line| line.strip_prefix(RESULT));
        let numbers = result.map(|line| line.split_whitespace().map(|n| n.parse::<f64>()));
        match numbers.and_then(|mut n| n.next()?.ok().zip(n.next()?.ok())) {
            Some((ns, kib)) => {
                self.ms.push(ns / 1e6);
                self.kib.push(kib);
            }
            None => panic!("the measuring process failed:\n{output}"),
        }
    }
}

fn median(numbers: &[f64]) -> f64 {
    let mut sorted = numbers.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

/// Returns the median of how much more `stav` took than `json` in a round.
fn ratio(json: &[f64], stav: &[f64]) -> f64 {
    let ratios: Vec<f64> = json.iter().zip(stav).map(|(j, s)| s / j).collect();
    median(&ratios)
}

/// What was measured for one shape.
#[derive(Default)]
struct Measured {
    prepare: Samples,
    /// Preparing once more, when the program code is already loaded.
    allocate: Samples,
    /// JSON and Stav for each of [`SIZES`].
    reads: [[Samples; 2]; SIZES.len()],
}

impl Measured {
    fn round<T: Shape>(&mut self, directory: &Path) {
        self.prepare.add::<T>("prepare", directory);
        self.allocate.add::<T>("allocate", directory);
        for (size, [json, stav]) in SIZES.into_iter().zip(&mut self.reads) {
            json.add::<T>("json", &path::<T>(directory, size, "json"));
            stav.add::<T>("stav", &path::<T>(directory, size, "stav"));
        }
    }

    /// Prints the rows of this shape and returns what misses its limit.
    fn report(&self, shape: &str) -> Vec<String> {
        let mut misses = Vec::new();
        let mut hold = |what: String, value: f64, limit: f64| {
            if value > limit {
                misses.push(format!("{shape}, {what}: {value:.2} is over {limit}"));
            }
        };
        for (size, [json, stav]) in SIZES.into_iter().zip(&self.reads) {
            let time = ratio(&json.ms, &stav.ms);
            let memory = ratio(&json.kib, &stav.kib);
            eprintln!(
                "{shape:<8} {size:>7} {:>8.2} {:>8.2} {time:>6.2} {:>8.0} {:>8.0} {memory:>6.2}",
                median(&json.ms),
                median(&stav.ms),
                median(&json.kib),
                median(&stav.kib),
            );
            hold(format!("time at {size} KiB against JSON"), time, READ_LIMIT);
            hold(
                format!("memory at {size} KiB against JSON"),
                memory,
                READ_LIMIT,
            );
        }
        let ms = median(&self.prepare.ms);
        let kib = median(&self.prepare.kib);
        let allocated = median(&self.allocate.kib);
        eprintln!(
            "{shape:<8} prepare {:>8} {ms:>8.2} {:>6} {:>8} {kib:>8.0}  {allocated:.0} allocated",
            "", "", ""
        );
        hold("milliseconds to prepare".to_owned(), ms, PREPARE_LIMIT_MS);
        hold(
            "KiB allocated to prepare".to_owned(),
            allocated,
            PREPARE_LIMIT_KIB,
        );
        misses
    }
}

#[test]
#[ignore = "measures time and memory, which needs an optimized build"]
fn data_reader_stays_within_budget() {
    if let Ok(job) = std::env::var(JOB) {
        let mut parts = job.splitn(3, ' ');
        let mut part = || parts.next().expect("a job has three parts");
        let (shape, variant, path) = (part(), part(), part());
        return match shape {
            Records::NAME => work::<Records>(variant, path),
            Catalog::NAME => work::<Catalog>(variant, path),
            Text::NAME => work::<Text>(variant, path),
            _ => panic!("unknown shape `{shape}`"),
        };
    }
    if cfg!(debug_assertions) {
        panic!("only an optimized build can be measured");
    }

    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join("data_budget");
    fs::create_dir_all(&directory).expect("the target directory is writable");
    write::<Records>(&directory);
    write::<Catalog>(&directory);
    write::<Text>(&directory);

    let (mut records, mut catalog, mut text) = (
        Measured::default(),
        Measured::default(),
        Measured::default(),
    );
    for _ in 0..ROUNDS {
        records.round::<Records>(&directory);
        catalog.round::<Catalog>(&directory);
        text.round::<Text>(&directory);
    }

    eprintln!("\nmedians of {ROUNDS:<10}          ms                      KiB");
    eprintln!("shape        KiB     json     stav  ratio     json     stav  ratio");
    let misses = [
        records.report(Records::NAME),
        catalog.report(Catalog::NAME),
        text.report(Text::NAME),
    ]
    .concat();
    assert!(misses.is_empty(), "over budget:\n{}", misses.join("\n"));
}
