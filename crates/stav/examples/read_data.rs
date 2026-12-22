//! Times a [`stav::DataReader`] against `serde_json` on the same data.
//!
//! Run it with `cargo run --release --example read_data`. The argument is the
//! size of the document in KiB, 1024 by default.
#![allow(clippy::print_stdout, reason = "the example prints its result")]

use std::collections::BTreeMap;
use std::error::Error;
use std::hint::black_box;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use stav::{Edition, Host, ImportRoot, MemoryLoader, RootSpec, Source};

const SCHEMA: &str = "
type Status = active | beta | retired
struct Cost { input: Float where 0.., output: Float where 0.., cache: Option<Float> }
struct Model {
  name: Str where 1..=64
  family: Option<Str>
  released: Str where 7..=10
  tools: Bool
  input: List<Str where nonEmpty> where ..=8
  cost: Option<Cost>
  context: Int where 1..
  status: Status
}
struct Catalog { version: Int, models: Map<Str, Model> }";

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Catalog {
    version: i64,
    models: BTreeMap<String, Model>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Model {
    name: String,
    family: Option<String>,
    released: String,
    tools: bool,
    input: Vec<String>,
    cost: Option<Cost>,
    context: u32,
    status: Status,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Cost {
    input: f64,
    output: f64,
    cache: Option<f64>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Active,
    Beta,
    Retired,
}

/// Writes a document with `count` models, laid out as `render_stav` does.
fn document(count: usize) -> Result<String, Box<dyn Error>> {
    let mut text = String::from("version = 1\nmodels = exact({\n");
    for i in 0..count {
        let status = ["active", "beta", "retired"][i % 3];
        let family = ["none", "\"small\"", "\"large\""][i % 3];
        let cost = match i % 4 {
            0 => "none".to_owned(),
            _ => format!("{{ input = {}.5, output = 1.25e-3, cache = none }}", i % 90),
        };
        text.push_str(&format!(
            "\"model-{i:06}\" = {{ name = \"Model number {i}\", family = {family}, \
             released = \"2026-0{}\", tools = {}, input = [\"text\", \"image\"], cost = {cost}, \
             context = {}, status = {status} }}\n",
            1 + i % 9,
            i % 2 == 0,
            1024 * (1 + i % 200),
        ));
    }
    text.push_str("})\n");
    stav::format(&text).map_err(|errors| format!("{errors:?}").into())
}

/// Returns the shortest of many runs of `read`.
fn time<T>(read: impl Fn() -> T) -> Duration {
    let run = |_| {
        let start = Instant::now();
        let read = read();
        let elapsed = start.elapsed();
        black_box(read);
        elapsed
    };
    (0..200).map(run).min().unwrap_or_default()
}

fn main() -> Result<(), Box<dyn Error>> {
    let size = std::env::args()
        .nth(1)
        .map_or(Ok(1024), |arg| arg.parse())?;
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", ""));
    host.prelude.push(Source::new("schema.stav", SCHEMA));
    let root = ImportRoot::new("app");
    let spec = RootSpec::new("Catalog", vec!["app/main.stav".into()], vec![root]);
    let reader = stav::check(&host, &spec)?.data_reader(Edition::FIRST)?;

    let per_model = document(100)?.len() / 100;
    let text = document(size * 1024 / per_model)?;
    let catalog: Catalog = reader.read(&text)?;
    let json = serde_json::to_string(&catalog)?;
    assert_eq!(serde_json::from_str::<Catalog>(&json)?, catalog);

    let stav = time(|| reader.read::<Catalog>(&text).expect("the document reads"));
    let serde = time(|| serde_json::from_str::<Catalog>(&json).expect("the document reads"));
    println!("stav  {:>8} bytes  {stav:?}", text.len());
    println!("json  {:>8} bytes  {serde:?}", json.len());
    println!("ratio {:.2}", stav.as_secs_f64() / serde.as_secs_f64());
    Ok(())
}
