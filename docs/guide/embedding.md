# Embedding in Rust

The `stav` crate is the whole language as a library. A Rust program can load, check and evaluate Stav programs and read their values straight into its own types, without rendering them to text first.

The library performs no I/O of its own. The program that embeds it, the **host**, hands it source files through a loader. The host can also add a prelude of schemas, standard modules, domain types and validation of its own.

## Setup

Add `stav` to your dependencies, and `serde` with its `derive` feature:

```sh
cargo add stav
cargo add serde --features derive
```

## Check, evaluate, read

Embedding takes four steps:

1. Build a `Host` around a `Loader`. `MemoryLoader` serves files from memory.
2. Describe the program with a `RootSpec`: the name of the root struct, the entry files in order, and the import roots that files may reference.
3. Call `stav::check` to load and type check the program, then `eval` on the result to evaluate it within `Limits`.
4. Read values with `get`, which converts the attribute at a path into any type that implements `serde::Deserialize`.

This program layers a production file over a base file. Both are entry files of the root struct `Config`, so their contributions merge as if they were one file:

```rust
use std::collections::BTreeMap;
use std::process::ExitCode;

use serde::Deserialize;
use stav::{AttrPath, Diagnostics, Format, Host, ImportRoot, Limits, MemoryLoader, RootSpec};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

#[derive(Deserialize)]
struct Upstream {
    url: String,
    weight: u8,
}

#[derive(Deserialize)]
struct Config {
    listen: String,
    log_level: Level,
    upstreams: BTreeMap<String, Upstream>,
}

const BASE: &str = r#"
type Level = debug | info | warn | error

struct Upstream {
  url:    Str where matches(r"https?://.*")
  weight: Int where 1..=100 = 10
}

struct Config {
  listen:    Str = "127.0.0.1:8080"
  log_level: Level = info
  upstreams: Map<Str, Upstream> = {} block upstream
}

upstream primary { url = "https://a.example.org", weight = 90 }
"#;

const PRODUCTION: &str = r#"
listen    = "0.0.0.0:443"
log_level = warn

upstream backup { url = "https://b.example.org" }
"#;

fn load() -> Result<Config, Diagnostics> {
    let loader = MemoryLoader::new()
        .with_file("config/base.stav", BASE)
        .with_file("config/production.stav", PRODUCTION);
    let host = Host::new(loader);
    let root = RootSpec::new(
        "Config",
        vec!["config/base.stav".into(), "config/production.stav".into()],
        vec![ImportRoot::new("config")],
    );

    let checked = stav::check(&host, &root)?;
    for warning in checked.warnings().iter() {
        eprintln!("warning[{}]: {}", warning.diagnostic.code, warning.diagnostic.message);
    }
    let evaluated = checked.eval(&Limits::default())?;

    let weight: u8 = evaluated.get(&AttrPath::new(["upstreams", "primary", "weight"]))?;
    assert_eq!(weight, 90);
    print!("{}", evaluated.render(Format::Toml)?);

    evaluated.get(&AttrPath::root())
}

fn main() -> ExitCode {
    match load() {
        Ok(config) => {
            println!("listening on {} at level {:?}", config.listen, config.log_level);
            for (name, upstream) in &config.upstreams {
                println!("{name}: {} (weight {})", upstream.url, upstream.weight);
            }
            ExitCode::SUCCESS
        }
        Err(diagnostics) => {
            eprint!("{diagnostics}");
            ExitCode::FAILURE
        }
    }
}
```

It prints the value as TOML and then the fields it read:

```text
listen = "0.0.0.0:443"
log_level = "warn"

[upstreams.backup]
url = "https://b.example.org"
weight = 10

[upstreams.primary]
url = "https://a.example.org"
weight = 90
listening on 0.0.0.0:443 at level Warn
backup: https://b.example.org (weight 10)
primary: https://a.example.org (weight 90)
```

`get` deserializes the selected value directly through serde. These mappings apply to individual fields and to values nested inside collections.

| Stav | Rust |
| --- | --- |
| `Bool`, `Int`, `Float`, `Str` | `bool`, `i64` or a smaller integer (range checked), `f64`, `String` |
| `Bytes` | `Vec<u8>` or a type that deserializes bytes |
| `List<T>`, `Set<T>` | `Vec<T>`, `BTreeSet<T>` |
| `Map<Str, V>` | `BTreeMap<String, V>` |
| struct | a struct with `#[derive(Deserialize)]` |
| sum type without payloads | an `enum` with unit variants |
| sum type with payloads | an externally tagged `enum` |
| `Option<T>` | `Option<T>` |
| `Path` | `PathBuf`: the directory of its import root, as the host gave it, joined with the path inside the root |
| `Ref<T>`, symbol types | `String`, or a type of your own that deserializes from a string |
| `Data` | any type that matches its shape |

JSON, TOML and YAML represent a `Path` relative to its import root. For example, with import root `app`, the path `app/files/x.conf` renders as `./files/x.conf`. For a destination of `app/sub/out.stav`, `Checked::render_stav` writes `path("../files/x.conf")` because the path is relative to the destination file's parent directory. Both files must be in the same import root.

A host that needs to read the file converts the path with `get`, or reads the import root and the relative path from `Value::Path`, which holds both. A `Value::Path` that a host passes where a `Data` value is expected, such as a host value for a `Data` field, becomes its import-root-relative text and loses its import root, so pass a path where a `Path` is expected when the program or the host needs the file.

`AttrPath::root()` names the whole value, and `AttrPath::new(["upstreams", "primary"])` names an attribute inside it. An element of a list or set is named by its position, counted from zero, so `AttrPath::new(["servers", "0"])` is the first element of `servers`. A payload field of a variant follows the name of the variant, so the field `cmd` of `ready = check(cmd = ["probe"])` is `ready.check.cmd`. A path that names no attribute, or a value that does not convert, is the error `E0805`.

`Evaluated::value()` exposes the value tree, where `Value::Bytes(Vec<u8>)` holds the original bytes. When a host supplies `Data`, set elements must be free of `Bytes` at every depth. Lists and maps outside sets can contain bytes. JSON, TOML and YAML rendering all refuse bytes at any depth and identify their path. `Value::to_canonical_json()` and `Evaluated::to_canonical_json()` both return `Result<String, RenderError>` and report the same path.

```rust
# use stav::{AttrPath, Host, ImportRoot, Limits, MemoryLoader, RootSpec};
# fn main() -> Result<(), Box<dyn std::error::Error>> {
let source = r#"struct Root { payload: Bytes = b64"AP8=" }"#;
# let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
# let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
# let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;
let path = AttrPath::new(["payload"]);
let bytes: Vec<u8> = evaluated.get(&path)?;
assert_eq!(bytes, [0, 255]);
assert_eq!(evaluated.to_canonical_json().unwrap_err().path, path);
# Ok(())
# }
```

### Write values as Stav

Every writer takes the [edition](/reference/editions) of the file that its text goes into as its last argument and writes text that means the value in that edition. A host that replaces a file passes the edition that `stav::edition` reads from it, and a host that writes a new file passes the edition it chooses, usually `Edition::FIRST` until it moves its files to a newer one. `render_stav` and `render_stav_source` start a document of a later edition with its `#! edition` directive and check it under that edition. `render_stav_at` writes no directive, because its text goes into a file whose directive already stands. A field name that the edition reads as a keyword is written as a quoted key, such as `"name" = 1`, and so is the label of a block. So is a payload field that a block of its variant assigns, such as `md on { "name" = 1 }`. A name that the edition reserves where the text cannot quote it, such as a variant, a payload field of a variant call, or a field or payload field written as a block, is [E0807](/reference/error-codes#e0807).

Use `checked.render_stav(destination, value, &limits, edition)` for data that a program writes and rereads, such as a lock file. [A data reader](#read-data-documents) reads such a document back without an evaluation. Supply the complete root value. The method returns the source text only after checking that it evaluates to the supplied value. Verification uses the sources, implicit parts and host registrations captured at check time.

The renderer writes `Bytes` using the same [canonical byte literal](/reference/lexical-structure#byte-literals) as `stav fmt`. Even 1 MiB of arbitrary bytes needs at most 1,398,109 bytes for the literal, including its prefix and quotes. The [size limit of a source file](#the-size-of-a-source-file) applies to the whole formatted document, including keys, indentation and line breaks. If the document would be too large, rendering returns a diagnostic naming the field and limit before producing any output.

Passing bytes directly to a host function does not render a document. The evaluation budget and the host operation's own limits apply. A document can refer to a large file by path or to stored content by digest.

Declare the root under its configured name in the host prelude. The data document contains only assignments, using declared field names and leaving hidden fields to their defaults. After unwrapping `Option`, a top-level field declared as a scalar or an all-nullary sum uses a plain assignment. Composite types and `Data` use `exact(...)` for every value, including scalars and `none`. When a bare variant name would resolve to another meaning or produce a warning, the renderer writes `Type.variant`. A shadowed type qualifier prevents rendering when the variant needs it.

Use `checked.render_stav_source(destination, value, &limits, edition)` for a first configuration or a migrated file that people will edit. Each struct may supply a subset of its visible fields in declaration order. The writer uses normal priority, including for struct blocks and labelled entries. Omitted fields can inherit current and future defaults. Verification reports E0807 if merging changes a written field, for example when an implicit part adds an element to a supplied list.

To write a command-line setting into an entry file, use `render_stav_at` with the declared attribute path. It returns one expression, with paths relative to the destination. The host supplies the priority and controls the names in scope. The writer checks the expression at the attribute’s declared type and evaluates it with the prelude. It returns `E0807` if verification fails or produces a different value.

```rust
# use std::path::Path;
# use stav::{AttrPath, Edition, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source, Value};
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let mut host = Host::new(MemoryLoader::new().with_file("app/in.stav", ""));
# host.prelude.push(Source::new("schema.stav", "struct Root { version: Str = \"1\" }"));
# let root = RootSpec::new("Root", vec!["app/in.stav".into()], vec![ImportRoot::new("app")]);
# let checked = stav::check(&host, &root)?;
# let version_from_cli = "2".to_owned();
let destination = Path::new("app/generated.stav");
let version = Value::Str(version_from_cli);
let path = AttrPath::new(["version"]);
let text = checked.render_stav_at(destination, &path, &version, Edition::FIRST)?;
let entry = format!("version = exact({text})\n");
# host.loader = Box::new(MemoryLoader::new().with_file(destination, &entry));
# let root = RootSpec::new("Root", vec![destination.into()], root.import_roots);
# let result = stav::check(&host, &root)?.eval(&Limits::default())?;
# assert_eq!(result.value_at(&AttrPath::new(["version"]))?, &version);
# Ok(())
# }
```

In a `Data` field, the renderer accepts plain scalars, paths, lists, sets and maps whose keys are in string order. A local `let` with a built-in element type distinguishes a set from a list, even when empty, as in `(let items: Set<Int> = [] in items)`. A struct or variant requires a statically typed field. The public `Value::Map` stores variant keys as strings. Inside `Data`, a map with those keys in string order renders as a string-keyed map.

A field with a host symbol type uses a word when the type accepts words and the text lexes as one. Otherwise the renderer quotes the text if the type accepts strings, or calls the registered constructor with the quoted text. For a host that needs to quote arbitrary text, `stav::string_literal(text)` produces a single-line string literal that reads back exactly, including control characters and interpolation openers.

A missing hidden default, a reference, a `FnName` type or a path from another import root produces [E0807](/reference/error-codes#e0807).

A field declared with a key, as `content_type: Str as "Content-Type"`, is in the `Value` under that key, and a `hidden` field is in no value, so a path that names one is `E0805`. Paths still use the names as written: `value_at`, `get`, `spans` and `priority` take `content_type`. A Rust struct therefore renames such a field as it renames a map key, with `#[serde(rename = "Content-Type")]`. `Checked::schema()` lists the key of every field, whether it is hidden and the text of its default, and a value passed in `HostValues` names the fields as they are written.

### Read data documents

An application that keeps its own state in Stav, such as a lock file or the sessions of an editor, writes the file with `render_stav` and reads it back often. `checked.data_reader(edition)` prepares a `DataReader` for such documents. It checks a document against the schema and deserializes it into a Rust type in one pass over the text, without checking and evaluating it as a program. In an optimized build, a read takes at most twice the time and the memory that reading the same data from compact JSON takes, which a test of the crate measures on three kinds of data.

Prepare the reader once for each schema and keep it. It takes the schema from the prelude and nothing from the entry files, it can be shared between threads, and it outlives the checked program. The same checked program writes the documents:

```rust
use std::collections::BTreeMap;
use std::error::Error;
use std::path::Path;

use serde::Deserialize;
use stav::{Edition, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source, Value};

const SCHEMA: &str = r#"
struct Session {
  file: Str where nonEmpty
  line: Int where 1.. = 1
}

struct State {
  theme:    Str = "dark"
  sessions: Map<Str, Session> = {}
}
"#;

#[derive(Debug, PartialEq, Deserialize)]
struct Session {
    file: String,
    line: u32,
}

#[derive(Deserialize)]
struct State {
    theme: String,
    sessions: BTreeMap<String, Session>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut host = Host::new(MemoryLoader::new().with_file("state/empty.stav", ""));
    host.prelude.push(Source::new("schema.stav", SCHEMA));
    let entries = vec!["state/empty.stav".into()];
    let root = RootSpec::new("State", entries, vec![ImportRoot::new("state")]);
    let schema = stav::check(&host, &root)?;
    let reader = schema.data_reader(Edition::FIRST)?;

    let session = Value::Struct {
        name: "Session".to_owned(),
        fields: vec![
            ("file".to_owned(), Value::Str("notes.txt".to_owned())),
            ("line".to_owned(), Value::Int(12)),
        ],
    };
    let state = Value::Struct {
        name: "State".to_owned(),
        fields: vec![
            ("theme".to_owned(), Value::Str("light".to_owned())),
            ("sessions".to_owned(), Value::Map(vec![("main".to_owned(), session)])),
        ],
    };
    let destination = Path::new("state/state.stav");
    let text = schema.render_stav(destination, &state, &Limits::default(), Edition::FIRST)?;

    let state: State = reader.read(&text)?;
    assert_eq!(state.theme, "light");
    assert_eq!(state.sessions["main"].file, "notes.txt");
    assert_eq!(state.sessions["main"].line, 12);
    Ok(())
}
```

The library does no I/O here either, so the application stores `text` and loads it again. Replace the file as a whole: write a new file beside it and rename it over the old one. A document that was cut short can still read, because a cut between two root fields leaves a valid document when the missing fields have defaults, and a cut inside the last number leaves a shorter number.

The reader sets no limit on the size of a document, because the application holds the text already and a read takes memory in proportion to it. An application that reads files from others checks their size before it loads them.

A field that a document omits has its declared default, and an `Option` without a default is `none`. A document that was written before the schema gained a field with a default therefore still reads.

One bad entry of a map does not have to lose the others. Read the values of the map as `Lenient`, and an entry that breaks the schema or does not fit the Rust type becomes `Lenient::Refused` with the reason, while the reader goes on with the next one:

```rust
# use std::collections::BTreeMap;
# use serde::Deserialize;
# use stav::{Edition, Host, ImportRoot, MemoryLoader, RootSpec, Source};
# const SCHEMA: &str = "struct Session { file: Str where nonEmpty, line: Int where 1.. = 1 }\nstruct State { sessions: Map<Str, Session> = {} }\n";
# #[derive(Debug, PartialEq, Deserialize)]
# struct Session {
#     file: String,
#     line: u32,
# }
use stav::Lenient;

#[derive(Deserialize)]
struct State {
    sessions: BTreeMap<String, Lenient<Session>>,
}

# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let mut host = Host::new(MemoryLoader::new().with_file("state/empty.stav", ""));
# host.prelude.push(Source::new("schema.stav", SCHEMA));
# let root = RootSpec::new("State", vec!["state/empty.stav".into()], vec![ImportRoot::new("state")]);
# let reader = stav::check(&host, &root)?.data_reader(Edition::FIRST)?;
let text = r#"sessions = exact({
  "draft" = { file = "draft.txt", line = 0 },
  "main" = { file = "notes.txt", line = 12 },
})
"#;
let state: State = reader.read(text)?;
for (name, session) in &state.sessions {
    match session {
        Lenient::Valid(session) => println!("{name}: {}", session.file),
        Lenient::Refused(reason) => eprintln!("skipped {name}: {reason}"),
    }
}
# let refused = "line 2, column 42: 0 is not in 1..";
# assert_eq!(state.sessions["draft"], Lenient::Refused(refused.to_owned()));
# assert!(matches!(&state.sessions["main"], Lenient::Valid(session) if session.line == 12));
# Ok(())
# }
```

The value of a refused entry must still be plain data with matching brackets, and the keys of the map must still be in order. `Lenient` keeps a broken entry only where it is the value type of a map.

The reader takes the forms that `render_stav` writes and nothing else. Spaces, line breaks and trailing commas are free, but fields stand in the order of their declaration, map keys and set elements in canonical order, and composite root fields inside `exact(...)`. It refuses comments, references to names, function calls, operators, interpolation, blocks, `let`, `include` and `import`, even where the document is valid Stav. The document must also be written in the edition that the reader was prepared for. A file that people edit therefore stays with `check` and `eval`, which accept the whole language and report every problem with its code.

A schema can use `Bool`, `Int`, `Float`, `Str`, `Bytes`, `List`, `Set`, `Map`, `Option`, structs and sum types, with refinements by ranges, `nonEmpty` and `matches`. `data_reader` returns [E0808](/reference/error-codes#e0808) for a schema that needs an evaluation, such as one with a `check` clause, a refinement that calls a function or a top-level `let`, and for types such as `Path` and `Data`. Declare the root in the prelude. A default has to be a literal in the form that `render_stav` writes: `1.0` rather than `1` for a `Float`, quoted map keys, fields in the order of their declaration, and `8080` rather than `8000 + 80`.

When `read` refuses a document, the `DataError` holds one message and the span of the text it is about. The reader never falls back to an evaluation on its own, so the application decides when to pay for one. An application that wants to accept the document anyway, or to show the diagnostics of the compiler, serves it as an entry file and calls `check` and `eval`. One that can do without the state keeps the refused file under another name and starts from the defaults.

### Read settings in TOML

Some users write their settings in TOML and others in Stav. One schema can serve both. `checked.eval_document(&document, &limits)` evaluates a TOML document as the value of the root struct, with the types, defaults, refinements and `check` clauses of the schema. The entries of the program do not matter, so a host checks its schema once and reads any number of documents against it:

```rust
use std::error::Error;

use serde::Deserialize;
use stav::{
    AttrPath, Document, DocumentFormat, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source,
};

const SCHEMA: &str = r#"
struct Mount {
  path: Str where nonEmpty
  writable: Bool = false
}

struct Settings {
  jobs: Int where 1..=64 = 4
  mounts: List<Mount> = []
}
"#;

#[derive(Deserialize)]
struct Settings {
    jobs: u32,
    mounts: Vec<Mount>,
}

#[derive(Debug, PartialEq, Deserialize)]
struct Mount {
    path: String,
    writable: bool,
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut host = Host::new(MemoryLoader::new());
    host.prelude.push(Source::new("schema.stav", SCHEMA));
    let root = RootSpec::new("Settings", Vec::new(), vec![ImportRoot::new("app")]);
    let schema = stav::check(&host, &root)?;

    let read = |text: &str| {
        let document = Document::new(DocumentFormat::Toml, "settings.toml", text)
            .shorthand("Mount", "path");
        schema.eval_document(&document, &Limits::default())
    };

    let text = "mounts = ['/srv', { path = '/tmp', writable = true }]\n";
    let settings: Settings = read(text)?.get(&AttrPath::root())?;
    assert_eq!(settings.jobs, 4);
    assert_eq!(settings.mounts[0].path, "/srv");
    assert!(settings.mounts[1].writable);

    let errors = read("jbos = 8\n\n[[mounts]]\npath = 1\n").unwrap_err();
    let found: Vec<_> = errors.iter().map(|error| &error.diagnostic).collect();
    assert_eq!(found[0].message, "`Settings` has no field `jbos`");
    assert_eq!(found[0].help.as_deref(), Some("did you mean `jobs`?"));
    assert_eq!(found[1].message, "expected `Str`, found an `Int`");
    Ok(())
}
```

Every error points at its line and column in the document, and one run reports all wrong names and types. The spans of the result point into the document too, so a check that the host makes itself, such as whether a directory exists, can name the line with `Evaluated::spans` and `Evaluated::diagnostics`.

`shorthand("Mount", "path")` lets a value that is no table stand for a `Mount` with only that field. The language has no such conversion. In a program, a function of the prelude is as short, such as `fn mount(path: Str) -> Mount = Mount { path = path }`. A host reads each of several documents on its own and combines the values by its own rules.

A host that evaluates the Stav files of its users, and wants each of them to be complete in one file, gives a loader that holds only that file. An import then fails with [E0701](/reference/error-codes#e0701), which the host can reword:

```rust
use stav::{Host, ImportRoot, MemoryLoader, RootSpec};

let text = "import \"./more.stav\" as more\n";
let loader = MemoryLoader::new().with_file("app/settings.stav", text);
let entries = vec!["app/settings.stav".into()];
let root = RootSpec::new("Settings", entries, vec![ImportRoot::new("app")]);
# let mut host = Host::new(loader);
# host.prelude.push(stav::Source::new("schema.stav", "struct Settings {}"));
let errors = stav::check(&host, &root).unwrap_err();
let items = errors.iter().cloned().map(|mut error| {
    if error.diagnostic.code == "E0701" {
        error.diagnostic.message = "settings cannot import other files".to_owned();
        error.diagnostic.help = None;
    }
    error
});
let errors = errors.with_items(items.collect::<Vec<_>>());
assert!(errors.to_string().contains("settings cannot import other files"), "{errors}");
```

## Call a function

A host that runs the same program many times, such as an editor calling a plugin for every keystroke, evaluates the top-level bindings once and calls functions afterwards. The types in these examples are the host's own:

```rust
# use stav::{Host, ImportRoot, MemoryLoader, RootSpec};
# type Settings = String;
# type Buffer = String;
# type Edit = String;
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let source = "fn update(settings: Str, buffer: Str) -> List<Str> = [settings ++ buffer]\n";
# let host = Host::new(MemoryLoader::new().with_file("plugin/main.stav", source));
# let root = RootSpec::library(vec!["plugin/main.stav".into()], vec![ImportRoot::new("plugin")]);
# let (settings, buffer) = ("tab".to_owned(), "text".to_owned());
use stav::{CallOptions, Limits};

let program = stav::check(&host, &root)?.prepare(&Limits::default())?;
let update = program.function::<(Settings, Buffer), Vec<Edit>>("update")?;
let edits = update.call(&CallOptions::default(), (settings, buffer))?;
# assert_eq!(edits, ["tabtext"]);
# Ok(())
# }
```

`prepare` evaluates every top-level `let` once, under the given limits, and reports an error there rather than in a later call. `Program` is immutable and `Send + Sync`, so one program serves many threads. Each call is independent: a call that reads a top-level value copies it and is charged for the copy, so the same call is charged the same whatever ran before it and on whichever thread. The address is a top-level function of an entry file, or `alias.name` through an import alias of an entry file. A handle whose signature differs from the declared one fails at the lookup, with both signatures.

When the host has no Rust type for a parameter, as an editor has none for the settings a plugin declares, use a dynamic handle. The host states the contract it expects with a `Signature` and passes each argument as a `Value`:

```rust
# use stav::{CallOptions, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Value};
# type Buffer = String;
# type Edit = String;
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let source = "fn update(width: Int, buffer: Str) -> List<Str> = [buffer]\n";
# let host = Host::new(MemoryLoader::new().with_file("plugin/main.stav", source));
# let root = RootSpec::library(vec!["plugin/main.stav".into()], vec![ImportRoot::new("plugin")]);
# let program = stav::check(&host, &root)?.prepare(&Limits::default())?;
# let settings = Value::Int(80);
# let buffer = Value::Str("text".to_owned());
use stav::{Arg, Param, Signature};

let expect = Signature::new()
    .param(Param::Dynamic) // the plugin's settings, any type
    .param(Param::of::<Buffer>())
    .returns(Param::of::<Vec<Edit>>());
let update = program.function_dyn("update", &expect)?;
// `settings` and `buffer` are `Value`s that the host built.
let edits = update.call(&CallOptions::default(), vec![Arg::Value(settings), Arg::Value(buffer)])?;
# assert_eq!(edits, Value::List(vec![Value::Str("text".to_owned())]));
# Ok(())
# }
```

Use `Box<[u8]>` for a `Bytes` parameter or return type in a typed function signature. `Vec<u8>` in a typed signature stands for `List<Int>`, even though serde can read a `Bytes` field into `Vec<u8>`.

A `Param::Dynamic` parameter accepts whatever the function declares, and `Param::of` names a type exactly. The lookup checks the arity, every typed parameter and the result, so a plugin whose signature changed fails when the host loads it rather than on the first call. Each argument is checked against its parameter's type before evaluation starts, and a value that does not fit is `E0824`, naming the parameter and the first path where it differs. A capability travels as `Arg::Capability`, and only a parameter typed `Param::capability::<T>()` takes one.

`CallOptions` sets the limits of a call, a deadline, and a cancellation token that the host trips from another thread. A deadline and a token stop a call with `E0616`. `call_recorded` returns the record of what a call depended on outside its inputs and arguments: the non-deterministic host calls it made, the reads its host functions reported, and the records of the frozen values it read. An empty record means that the result can be cached under the inputs and the arguments.

An evaluation also keeps where every attribute came from, which `Evaluated::spans`, `Evaluated::contributions` and `Evaluated::priority` read. A host that only reads the value sets `without_origins` in the options, and the evaluation then takes less time and memory.

### Values from Rust types

`stav::to_value` turns a Rust type into a `Value` through serde, so a host derives `Serialize` for what it passes instead of building the value by hand. The result is a `Value` too, and `Deserialize` reads it into a Rust type:

```rust
use serde::{Deserialize, Serialize};
use stav::{
    Arg, CallOptions, Host, ImportRoot, Limits, MemoryLoader, Param, RootSpec, Signature,
};

#[derive(Serialize)]
struct Window {
    title: String,
    workspace: Option<u32>,
    state: State,
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Tiled,
    Floating { width: u32, height: u32 },
}

#[derive(Debug, Deserialize, PartialEq)]
struct Rule {
    opacity: f64,
    border: u32,
}

const RULES: &str = r#"
type State = tiled | floating(width: Int, height: Int)
struct Window { title: Str, workspace: Option<Int>, state: State, urgent: Bool = false }
struct Rule { opacity: Float, border: Int }

fn rule(window: Window) -> Rule = Rule {
  opacity = if window.urgent { 1.0 } else { 0.9 }
  border  = match window.state { tiled => 2, floating(..) => 0 }
}
"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let host = Host::new(MemoryLoader::new().with_file("config/rules.stav", RULES));
    let root = RootSpec::library(vec!["config/rules.stav".into()], vec![ImportRoot::new("config")]);
    let program = stav::check(&host, &root)?.prepare(&Limits::default())?;
    let rule = program.function_dyn("rule", &Signature::new().param(Param::Dynamic))?;

    let window = Window {
        title: "notes".to_owned(),
        workspace: None,
        state: State::Floating { width: 640, height: 480 },
    };
    let argument = Arg::Value(stav::to_value(&window)?);
    let found = rule.call(&CallOptions::default(), vec![argument])?;
    assert_eq!(Rule::deserialize(&found)?, Rule { opacity: 0.9, border: 0 });
#     let tiled = Window { state: State::Tiled, ..window };
#     let found = rule.call(&CallOptions::default(), vec![Arg::Value(stav::to_value(&tiled)?)])?;
#     assert_eq!(Rule::deserialize(&found)?.border, 2);
    Ok(())
}
```

The conversion does not know the Stav type. The call checks the value against it, matches the fields of structs and payloads by name, and fills a field of a struct that is left out from its default. A payload needs every field, also one with a default or an `Option` type. A field that the struct does not declare is `E0824`, so `#[serde(skip)]` one that only the host needs. An integer that `Int` does not hold is an error of the conversion with the path of the integer, and an integer never becomes a `Float`. A variant needs names for its payload, so `Floating(u32, u32)` does not convert. An argument names a field as the declaration does, and a result has it [under its key](#write-values-as-stav), so a type with a renamed field needs one name for each direction, as in `#[serde(rename(serialize = "content_type", deserialize = "Content-Type"))]`.

`HostValues` takes the same values for the declarations of [host modules](#what-a-host-can-add).

### The functions that a host can call

A menu, a completion or a check of a key binding needs to know which functions there are. `Checked::functions` lists every function that a dynamic handle can call, with its address, its parameters, the type of its result, its doc comment and the place of its name. For a file such as

```stav
struct Window { title: Str }

## Closes the window.
fn close(window: Window) -> List<Str> = ["close #{window.title}"]

fn columns(count: Int) -> Int = count
```

a host finds the functions that take a window:

```rust
# use stav::{Host, ImportRoot, MemoryLoader, RootSpec};
# fn main() -> Result<(), stav::Diagnostics> {
# let source = "struct Window { title: Str }\n\n## Closes the window.\nfn close(window: Window) -> List<Str> = [\"close #{window.title}\"]\n\nfn columns(count: Int) -> Int = count\n";
# let host = Host::new(MemoryLoader::new().with_file("config/keys.stav", source));
# let root = RootSpec::library(vec!["config/keys.stav".into()], vec![ImportRoot::new("config")]);
let checked = stav::check(&host, &root)?;
let mut actions = checked.functions();
actions.retain(|function| function.params.len() == 1 && function.params[0].ty == "Window");

assert_eq!(actions.len(), 1);
assert_eq!(actions[0].address, "close");
assert_eq!(actions[0].doc.as_deref(), Some("Closes the window."));
# Ok(())
# }
```

The functions of the entry files come first, then those of the modules that they import. A function that no handle can call is not listed, such as one with type parameters or one that returns a function.

### Evaluate an expression

An application can offer a prompt in which a user tries an expression with the names of the configuration. `checked.with_expression(&expression, &options)` checks one. The expression sees the declarations and the imports of the first entry file, the prelude and the built-in functions, and the parameters that the application adds. `prepare` evaluates the top-level bindings, and `call` gives the value for the arguments. A prepared expression can be called again whenever the state of the application changes:

```rust
use std::error::Error;

use stav::{
    Arg, CallOptions, CheckOptions, Expression, Host, ImportRoot, Limits, MemoryLoader, RootSpec,
    Source, Value,
};

const PRELUDE: &str = r#"
struct Window { title: Str, floating: Bool = false }
type Action = close | go(to: Int)
struct Root { gap: Int = 0 }
"#;

const MAIN: &str = r#"
fn tiled(windows: List<Window>) -> List<Str> =
  [for w in windows if !w.floating -> w.title]

gap = 4
"#;

fn main() -> Result<(), Box<dyn Error>> {
    let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", MAIN));
    host.prelude.push(Source::new("prelude.stav", PRELUDE));
    let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let checked = stav::check(&host, &root)?;

    let expression = Expression::new("len(tiled(windows))").param("windows", "List<Window>");
    let expression = checked.with_expression(&expression, &CheckOptions::default())?;
    assert_eq!(expression.ty(), "Int");

    let limits = Limits::default();
    let prepared = expression.prepare(&limits)?;
    let window = Value::Map(vec![("title".into(), Value::Str("mail".into()))]);
    let windows = Value::List(vec![window.clone(), window]);
    let count = prepared.call(&CallOptions::from(&limits), vec![Arg::Value(windows)])?;
    assert_eq!(count, Value::Int(2));

    let action = Expression::new("close").expect("Action");
    let action = checked.with_expression(&action, &CheckOptions::default())?;
    assert_eq!(action.ty(), "Action");

    let wrong = Expression::new("tield([])");
    let errors = checked.with_expression(&wrong, &CheckOptions::default()).unwrap_err();
    let error = &errors.iter().next().expect("the name is wrong").diagnostic;
    assert_eq!((error.span.start, error.span.end), (0, 5));
    assert_eq!(error.help.as_deref(), Some("did you mean `tiled`?"));
    Ok(())
}
```

An error in the expression has the file `<expression>` and a place that counts from the start of its text. `expect` gives the type to check against, which a variant such as `close` and an empty `[]` need. A wrong parameter or type is [E0826](/reference/error-codes#e0826).

`ty` gives the type for a prompt that shows it, without refinements and cut after 4,096 bytes, and `function` its parts when it is a function. A function is no value, so `prepare` refuses it with [E0412](/reference/error-codes#e0412). An application that wants to call a function that the user named adds a parameter for the argument and checks `(name)(argument)`.

Each expression checks the whole program once more. That is fast enough for something that a person types, and it reads no file.

## Source from somebody else

A plugin or a file from the network may be written to cost as much as it can. Stav has no recursion that runs forever, no ambient access and no panics, but each step takes time and memory. These bound it:

| step | bounded by | how to stop it |
|---|---|---|
| reading a file | [`Host::max_source_len`](#the-size-of-a-source-file) for each file | the loader, which decides what it reads |
| checking | the size of the source | the deadline and the token of `CheckOptions` |
| evaluating and preparing | [the limits](/reference/totality#limits) | the deadline and the token of `CallOptions` |
| calling | the limits, once for each call | the deadline and the token of `CallOptions` |

The limits are deterministic: a program that crosses one does so on every machine. A deadline and a token depend on the clock, so they belong around the limits and do not replace them. The same options serve every step:

```rust
# use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec};
# fn main() -> Result<(), stav::Diagnostics> {
# let source = "struct Root { size: Int = 2 }\nfn double(n: Int) -> Int = n * 2\n";
# let host = Host::new(MemoryLoader::new().with_file("plugin/main.stav", source));
# let root = RootSpec::new("Root", vec!["plugin/main.stav".into()], vec![ImportRoot::new("plugin")]);
use std::time::{Duration, Instant};
use stav::{CallOptions, CancelToken, CheckOptions};

let closing = CancelToken::new();
let deadline = Some(Instant::now() + Duration::from_secs(2));

let mut checking = CheckOptions::default();
checking.deadline = deadline;
checking.cancel = Some(&closing);

let mut options = CallOptions::default();
options.limits.steps = 1_000_000;
options.deadline = deadline;
options.cancel = Some(&closing);

let checked = stav::check_with(&host, &root, &checking)?;
let evaluated = checked.eval(&options)?;
let program = checked.prepare(&options)?;
# assert_eq!(evaluated.to_canonical_json().unwrap(), r#"{"size":2}"#);
# let double = program.function::<(i64,), i64>("double").unwrap();
# assert_eq!(double.call(&options, (4,)).unwrap(), 8);
# Ok(())
# }
```

A step that stops returns [`E0616`](/reference/error-codes#e0616). From a check it is the only diagnostic, because what else was found by then depends on the clock. The step ends a few milliseconds after the deadline, plus the time to free what it had built, which takes tens of milliseconds for files of several megabytes. A loader or a host function that blocks delays the end: a host function that waits polls `CallCx::cancelled` itself.

`analyze` and `DataReader::read` take no options. The first is for the files of an editor, and the time of the second grows with the document, whose size the host knows.

## Capabilities

Some parameters have no data form, such as the directory a plugin may read. The host declares an **opaque type** for the authority and registers its methods. A closure receives the capability as `Capability<T>`, which reads through `&T` and never `&mut T`:

```rust
# use stav::{ImportRoot, MemoryLoader, RootSpec};
# struct Dir(String);
# fn read_text(dir: &Dir, name: &str) -> Result<String, stav::HostError> {
#     Ok(format!("{}/{name}", dir.0))
# }
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let loader = MemoryLoader::new();
use stav::{Capability, HostBuilder, HostFn};

let mut builder = HostBuilder::new(loader);
builder.module("app/fs").opaque::<Dir>("Dir").method(
    "read",
    HostFn::new(|dir: Capability<Dir>, name: String| read_text(&dir, &name)),
);
let host = builder.build()?;
# let _ = host;
# Ok(())
# }
```

The Stav side takes the opaque type as a parameter and calls its methods:

```stav
import "app/fs" as fs

fn load(dir: fs.Dir, name: Str) -> Str = dir.read(name)
```

A typed handle takes `Capability<Dir>` in its tuple, and the host decides the reach when it builds the capability. Attenuation is a narrower capability returned by a method. A dynamic handle uses `Param::capability::<Dir>()` and passes `Arg::Capability`.

```rust
# use stav::{CallOptions, Capability, HostBuilder, HostFn, Limits};
# use stav::{ImportRoot, MemoryLoader, RootSpec};
# struct Dir(String);
# fn read_text(dir: &Dir, name: &str) -> Result<String, stav::HostError> {
#     Ok(format!("{}/{name}", dir.0))
# }
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let source = "import \"app/fs\" as fs\n\nfn load(dir: fs.Dir, name: Str) -> Str = dir.read(name)\n";
# let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/main.stav", source));
# builder.module("app/fs").opaque::<Dir>("Dir").method(
#     "read",
#     HostFn::new(|dir: Capability<Dir>, name: String| read_text(&dir, &name)),
# );
# let host = builder.build()?;
# let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
# let program = stav::check(&host, &root)?.prepare(&Limits::default())?;
# let dir = Dir("site".to_owned());
let load = program.function::<(Capability<Dir>, String), String>("load")?;
let text = load.call(&CallOptions::default(), (Capability::new(dir), "index.md".to_string()))?;
# assert_eq!(text, "site/index.md");
# Ok(())
# }
```

A capability is not data. It cannot be a struct field, a sum payload, a `Data` value or a comparison, and it never reaches a rendered value. It can be a parameter, a result, a `let` binding, a list element and a lambda capture, so it never outlives the call that received it. A host function may return one, and a binding that holds one is evaluated per call rather than frozen.

## Diagnostics

`check` and `eval` return `Diagnostics` when they fail. It holds every error found, each with its code, message, location, notes and help, together with the names and texts of the files they refer to. Its `Display` form lists them with file, line and column. With `weight = 900` in the production file, the program above prints:

```text
error[E0803]: value violates a refinement
  --> config/production.stav:5:59
  label: config/production.stav:5:59: 900 is not in 1..=100
  label: config/base.stav:6:11: constraint declared here
```

Warnings do not stop a program. `Checked::warnings` returns them after a successful check. Evaluation can still fail after that, and its errors come without the warnings. `Checked::diagnostics` builds one `Diagnostics` from any list of diagnostics of the program, so a host can report every warning together with the errors of evaluation or of its own validation:

```rust
# use stav::{Diagnostics, Host, ImportRoot, Limits, MemoryLoader, RootSpec};
# fn main() -> Result<(), Diagnostics> {
# let source = "struct Root { port: Int = 8080 }\n";
# let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
# let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
let checked = stav::check(&host, &root)?;
let evaluated = match checked.eval(&Limits::default()) {
    Ok(evaluated) => evaluated,
    Err(errors) => {
        let all = checked.warnings().iter().chain(errors.iter()).cloned();
        return Err(checked.diagnostics(all));
    }
};
# assert!(evaluated.render(stav::Format::Json)?.contains("8080"));
# Ok(())
# }
```

A host can report problems of its own the same way. `Diagnostic::error` and `Diagnostic::warning` take any code, and `with_label`, `with_note` and `with_help` add the rest. A `FileDiagnostic` pairs a diagnostic with the file its span points into, as given by `Checked::files`, `Diagnostics::files` or the `file` of a `SourceSpan`. `Checked::diagnostics`, `Evaluated::diagnostics` and `Diagnostics::with_items` turn such lists into `Diagnostics` that render exactly like those of Stav.

`Diagnostics::with_items` also replaces diagnostics of Stav. A host that wants its own code and wording for an import that leaves its import root, [`E0702`](../reference/error-codes#e0702), maps the errors of a failed check:

```rust
# use stav::{Diagnostic, FileDiagnostic, Host, ImportRoot, MemoryLoader, RootSpec};
# let source = "import \"../outside.stav\" as outside\nstruct Root { n: Int = 1 }\n";
# let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
# let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
let errors = stav::check(&host, &root).unwrap_err();
let ours = errors.with_items(errors.iter().map(|item| match item.diagnostic.code {
    "E0702" => FileDiagnostic {
        file: item.file,
        diagnostic: Diagnostic::error("H0002", item.diagnostic.span, "imports stay inside the project")
            .with_help("move the file into the project"),
    },
    _ => item.clone(),
}));
# assert!(ours.to_string().contains("error[H0002]: imports stay inside the project"));
```

[Diagnostics](../reference/diagnostics) describes the parts of a diagnostic, and [Error codes](../reference/error-codes) lists every code.

## For a tool: a program with errors

An editor works on programs that do not check yet. `analyze` checks a root like `check` does and returns the result in every case: `errors()` holds the errors with the warnings, and `warnings()` the warnings alone. The checker runs on a program with a syntax error or an import that the loader cannot read too: a broken construct and the names of a missing file get an unknown type, and the rest of the program keeps its types. While a file fails to load or parse, only those failures are reported, because what the checker would add then is mostly their consequence. Nothing evaluates a program with errors, so `eval`, `prepare` and their siblings return them instead.

```rust
use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, analyze};

let loader = MemoryLoader::new().with_file("app/main.stav", "struct Root { port: Int = \"8080\" }\n");
let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
let analyzed = analyze(&Host::new(loader), &root);
let errors = analyzed.errors().expect("the port is not an Int");
assert_eq!(errors.len(), 1);
assert!(analyzed.warnings().is_empty());
assert!(analyzed.eval(&Limits::default()).is_err());
```

From there a tool reads what the checker found. `syntax(file)` gives the syntax tree of a file, `SyntaxNode::cover` finds the node at a byte offset, and `describe(node)` says what a node stands for: the declaration it names with its doc comment and the span of its declared name, or else its type. When the node itself has no meaning, the nearest ancestor that has one is described. That is what hover and go to definition are made of.

`complete(file, offset)` returns what can be written at a byte offset, each candidate with its kind and with the detail and doc comment that `describe` shows for it. After `.` or `?.` the candidates are the declarations of a module, the variants of a sum type or the fields of a struct value. At the start of a statement they are the fields and block kinds of the body, and in a type the types in scope. Elsewhere they are the names in scope, with the variants first where a sum type is expected. The program does not have to parse, so completion works on the line that is being typed, and the word typed so far is left for the tool to filter on.

`highlight(file)` returns what each token of a file is, in source order: a keyword, a comment, a string, a number or an operator, and for a name what the checker resolved it to, such as a module, a struct, a sum type, a variant, a function, a parameter, a binding or a field. It marks the names that declarations declare and the ones the language or the host provides. An editor colors a file with it, and it works as far as the parser recovered a file that does not parse.

`fixes()` returns edits that remove a diagnostic, for a misspelled name with one close candidate, a help that says all of what to write and a `let` that nothing reads. Each `Fix` names its diagnostic by its index in `errors()`, or in `warnings()` for a program without errors. Its edits apply together, and several fixes of one diagnostic are alternatives. Every fix is tried before it is returned, which takes a check of the whole program, so `fixes()` stops after some megabytes of source. `fixes_of(diagnostics)` returns the fixes of the given diagnostics alone.

## Reading files from disk

`MemoryLoader` suits tests and programs that embed their sources. To read from disk, use `stav_caps::DiskLoader`, and set its `std_dir` to serve `std/<name>` from `<name>.stav` files. A host with other sources implements `Loader` itself. It has two methods: `std_module` returns the source of `std/<name>`, and `read` returns a file inside an import root.

The library normalizes paths and refuses paths that leave their import root before it asks the loader. `DiskLoader` also resolves symbolic links and refuses files whose real path leaves the root, files that are not regular files, files larger than [the limit of the host](#the-size-of-a-source-file), and text that is not UTF-8:

```rust
use std::path::PathBuf;

use stav::{Host, ImportRoot, Limits, RootSpec};
use stav_caps::DiskLoader;

fn main() {
    let dir = PathBuf::from("config");
    let root = RootSpec::new("Root", vec![dir.join("main.stav")], vec![ImportRoot::new(&dir)]);
    let host = Host::new(DiskLoader::default());
    let result = stav::check(&host, &root)
        .and_then(|checked| checked.eval(&Limits::default()));
    match result {
        Ok(evaluated) => match evaluated.to_canonical_json() {
            Ok(json) => println!("{json}"),
            Err(error) => eprintln!("{error}"),
        },
        Err(diagnostics) => eprint!("{diagnostics}"),
    }
}
```

### Watching the files of a program

A host that reloads a program has to watch every file that a check asked for. That includes a file that does not exist yet and the files of a check that failed. `stav_caps::ReportingLoader` wraps another loader and reports each path before the loader looks at it:

```rust
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

use stav::{Host, ImportRoot, RootSpec};
use stav_caps::{DiskLoader, Looked, ReportingLoader};

fn main() {
    let paths = Rc::new(RefCell::new(BTreeSet::<PathBuf>::new()));
    let watched = Rc::clone(&paths);
    let report = move |looked: Looked<'_>| {
        watched.borrow_mut().insert(looked.path().to_owned());
    };
    let host = Host::new(ReportingLoader::new(DiskLoader::default(), None, report));
    let root = RootSpec::new("Root", vec!["config/main.stav".into()], vec![ImportRoot::new("config")]);
    let checked = stav::check(&host, &root);
    // The file does not exist, and its path is reported all the same.
    assert!(checked.is_err());
    assert!(paths.borrow().contains(&PathBuf::from("config/main.stav")));
}
```

A path is reported before it is read, so a host that takes the modification time of the file at that moment does not miss a change during the check. Waiting for the next change is up to the host.

### The size of a source file

The checker refuses a source file of more than 4 MiB with [`E0706`](/reference/error-codes#e0706), because checking a file takes many times its size in memory, and a file from somebody else must not fill it. An application that owns its data can raise the limit with `max_source_len`, a field of `Host` and of `HostBuilder`:

```rust
use stav::{Edition, HostBuilder, ImportRoot, Limits, MemoryLoader, RootSpec, Source};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let notes = format!("text = \"{}\"\n", "x".repeat(5 * 1024 * 1024));
let mut builder = HostBuilder::new(MemoryLoader::new().with_file("app/notes.stav", notes));
builder.prelude.push(Source::new("schema.stav", "struct Notes { text: Str }\n"));
builder.max_source_len = 16 * 1024 * 1024;
let host = builder.build()?;

let root = RootSpec::new("Notes", vec!["app/notes.stav".into()], vec![ImportRoot::new("app")]);
let checked = stav::check(&host, &root)?;
let limits = Limits::default();
let evaluated = checked.eval(&limits)?;
let destination = "app/copy.stav".as_ref();
let copy = checked.render_stav(destination, evaluated.value(), &limits, Edition::FIRST)?;
assert!(copy.len() > stav::MAX_SOURCE_LEN);
# Ok(())
# }
```

The limit covers the sources that the host passes in, every file that the loader reads, and the documents that the program writes with `render_stav` and its siblings. `Limits` bounds the evaluation on its own, so a host with large files may have to raise its limits on strings and values too. The files of packages, the manifest and the lock may have at most 4 MiB whatever the host sets.

A higher limit costs time as well as memory. A check of a large file takes longer, and for some programs the time grows faster than the size. No value raises the limit above 1 GiB, or above 128 MiB on a 32-bit target.

A host that is read from an [interface](#host-interfaces) accepts sections of 4 MiB even when its own limit is lower. `Host::from_interface_within` takes the limit of the new host, and reads the files that supply labels under it.

The checker reads each file with `Loader::read_within`, which takes the limit, and `DiskLoader` never reads more than that. A loader that wraps another one forwards the method, `Loader::read_std_module_within` and `Loader::read_label_source_within`. Without that, the wrapped loader keeps its own limit.

## What a host can add

`Host::new` returns a host with nothing but a loader. Its public fields add the rest:

| Field | Purpose |
| --- | --- |
| `prelude` | Files whose declarations are in scope, unqualified, in every file of the program. A file that declares a name the prelude already declares is an error. |
| `implicit_parts` | Part files included at the start of the root body, before every entry file. They suit defaults that every program gets. `Host::push_data_part` adds one whose text comes from data, such as the settings of one machine, which a [host interface](#host-interfaces) does not hold. |
| `symbols` | Domain types such as package names, whose values the host validates after evaluation. |
| `host_modules` | Modules whose source the host generates for one evaluation, imported as `"<namespace>/<module>"`. |
| `implicit_refs` | Labels that `Ref<T>` values may name although no block declares them, derived from the merged value. |
| `max_source_len` | [The largest source file](#the-size-of-a-source-file) in bytes, 4 MiB by default. |
| `loader` | Reads every other source file, and serves `std/<name>`. A loader that can list directories implements `Loader::list` too, which a host interface with a `paths` source of values needs. |

The program below uses most of them. The prelude declares the schema, so the entry file only fills it in. An implicit part sets defaults. `Pkg` is a symbol type, so bare names and symbol words such as `compiler@19.1:static` are package literals where a `Pkg` is expected, and `pkg("2fa")` converts any string. The host module `build/target` tells the program which architecture it is evaluated for. Its `values` are the packages that completion offers where a `Pkg` is expected. They are suggestions, and `parse` still decides what is valid, unless `complete` says that they are every package there is. `values_from` writes where the values live into the [host interface](#host-interfaces) instead of the list: `ValueSource::Labels` names the block labels of a file, and `ValueSource::Paths` a pattern of paths. The host still supplies `values` itself. After evaluation, the host checks every package against a list it knows and reports unknown ones as diagnostics that point at the source:

```rust,no_run
use std::process::ExitCode;

use stav::{
    Diagnostic, Diagnostics, FileDiagnostic, Format, Host, HostModule, ImportRoot, Limits,
    MemoryLoader, RootSpec, Source, SymbolType,
};

const PRELUDE: &str = r#"
type Arch = x86_64 | aarch64

struct Image {
  arch:     Arch
  packages: Set<Pkg> = []
  hostname: Str
}

struct Root { image: Image }
"#;

const DEFAULTS: &str = r#"
image {
  hostname = default("localhost")
  packages = [coreutils]
}
"#;

const MAIN: &str = r#"
import "build/target" as target

image {
  arch     = target.arch
  hostname = "builder"
  packages = [compiler@19.1:static, editor, pkg("2fa"), ripgrep]
}
"#;

const KNOWN: [&str; 4] = ["coreutils", "compiler@19.1:static", "editor", "2fa"];

/// Accepts names of letters, digits and `-`, with an optional version
/// after `@` and variant after `:`.
fn parse_pkg(text: &str) -> Result<String, String> {
    let name = text.split(['@', ':']).next().unwrap_or("");
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(format!("`{name}` is not a package name"));
    }
    Ok(text.to_owned())
}

fn build(arch: &str) -> Result<String, Diagnostics> {
    let mut host = Host::new(MemoryLoader::new().with_file("image/main.stav", MAIN));
    host.prelude.push(Source::new("prelude/image.stav", PRELUDE));
    host.implicit_parts.push(Source::new("parts/defaults.stav", DEFAULTS));
    host.symbols.push(SymbolType {
        name: "Pkg".to_owned(),
        words: true,
        strings: false,
        constructor: "pkg".to_owned(),
        parse: parse_pkg,
        values: KNOWN.iter().map(|known| (*known).to_owned()).collect(),
        complete: false,
        values_from: None,
    });
    host.host_modules.push(HostModule {
        path: "build/target".to_owned(),
        source: format!("let arch: Arch = {arch}\n"),
    });

    let root = RootSpec::new("Root", vec!["image/main.stav".into()], vec![ImportRoot::new("image")]);
    let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;

    let unknown: Vec<FileDiagnostic> = evaluated
        .symbol_paths("Pkg")
        .filter(|(name, _, _)| !KNOWN.contains(name))
        .map(|(name, path, at)| FileDiagnostic {
            file: Some(at.file),
            diagnostic: Diagnostic::error("H0001", at.span, format!("`{path}`: unknown package `{name}`")),
        })
        .collect();
    if !unknown.is_empty() {
        return Err(evaluated.diagnostics(unknown));
    }
    evaluated.render(Format::Json)
}

fn main() -> ExitCode {
    match build("aarch64") {
        Ok(json) => {
            print!("{json}");
            ExitCode::SUCCESS
        }
        Err(diagnostics) => {
            eprint!("{diagnostics}");
            ExitCode::FAILURE
        }
    }
}
```

It prints:

```text
error[H0001]: `image.packages.4`: unknown package `ripgrep`
  --> image/main.stav:7:57
```

Without `ripgrep`, it prints the image:

```json
{
  "image": {
    "arch": "aarch64",
    "packages": [
      "2fa",
      "compiler@19.1:static",
      "coreutils",
      "editor"
    ],
    "hostname": "builder"
  }
}
```

A few details are worth knowing:

- **Symbol types.** `words` allows symbol words such as `name@1.2:variant`, and `strings` allows string literals. The `parse` function checks the text of every literal when it is evaluated and returns its canonical text, or a message that becomes the error `E0613`. Stav checks whether a symbol exists only when `complete` is set: then a literal that is not among `values` is [`E0450`](../reference/error-codes#e0450) when the program is checked, and a computed value that is not among them is `E0613` when it is evaluated, before `parse` runs. For any other check, `Evaluated::symbols` returns every symbol of a type with the place that wrote it, for the host to validate, and `Evaluated::symbol_paths` adds the path of the value that holds it, such as `image.packages.4`, for the host's messages.
- **Host modules** keep evaluation pure. Their source is an input of the evaluation exactly like a file, so the same files with the same host module sources and the same registered functions always give the same value.
- **Host values.** A top-level `let` of a host module with a type annotation, such as `let arch: Arch = x86_64`, is an input of the program. The program is checked once against the annotation, and `Checked::eval_with` takes a `HostValues` that supplies a different `Value` for it in each evaluation. Where an evaluation supplies none, the value written in the module is used. A host that builds for several targets checks once and evaluates once per target. A value has the shape of the annotated type. A struct may leave out a field with a default or an `Option` type, which then takes its default or `none` as in a struct literal, and a field without either is required. Values for a host module that the program does not import are ignored, so one set of values serves every program. A value that names no such `let` of an imported module, or does not fit its type, is [`E0614`](../reference/error-codes#e0614), and one that violates a refinement is [`E0803`](../reference/error-codes#e0803). The values are inputs of the evaluation like the source files, so a cache must key on them too.

```rust
# use stav::{Format, Host, HostModule, HostValues, ImportRoot, Limits, MemoryLoader, RootSpec, Source, Value};
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let main = "import \"build/target\" as target\nstruct Root { arch: Arch = target.arch }\n";
# let mut host = Host::new(MemoryLoader::new().with_file("image/main.stav", main));
# host.prelude.push(Source::new("prelude/arch.stav", "type Arch = x86_64 | aarch64\n"));
# host.host_modules.push(HostModule {
#     path: "build/target".to_owned(),
#     source: "let arch: Arch = x86_64\n".to_owned(),
# });
# let root = RootSpec::new("Root", vec!["image/main.stav".into()], vec![ImportRoot::new("image")]);
let checked = stav::check(&host, &root)?;
for arch in ["x86_64", "aarch64"] {
    let values = HostValues::new().with("build/target", "arch", Value::Str(arch.to_owned()));
    let evaluated = checked.eval_with(&Limits::default(), &values)?;
    print!("{}", evaluated.render(Format::Json)?);
}
# Ok(())
# }
```
- **Host validation.** Rules that relate several fields, or that need outside knowledge such as a package index, belong to the host. `Evaluated::spans` returns where each attribute was written, down to the entry of a struct or map literal, the element of a list, and the call and the arguments of a variant with payload, at any depth. The paths are those of `Value::at`, so `spans` of `ready.check.cmd.0` is the first element of the list written as the `cmd` argument of `check(...)`. A part of a value that no literal wrote, such as a payload field left to its default, returns the spans of the closest part around it that was written. `Evaluated::priority` says whether the winning value was set with `force(...)`, `default(...)`, a plain assignment or only the declared default, for rules that treat a forced value differently. `Evaluated::diagnostics` wraps the host's own diagnostics so that they render exactly like those of Stav. Choose codes that cannot be confused with the `E` and `W` codes of the language.
- **Two phases.** A host that must evaluate part of a root before it can type the rest marks fields opaque and evaluates selected attributes, as [Two-phase hosts](./two-phase-hosts) describes.
- **Caching.** `Checked::inputs` lists every input the program was read from. For a host module it gives more than the source: the module's version, the signatures of the functions the host registered for it and the source, because a host can change either of the first two without touching the source. A host can key a cache of evaluations by hashing the inputs together with the host values it passes. When `Checked::may_be_nondeterministic` is true, the inputs are no key on their own, because the evaluation also depends on something outside them.
- **Limits.** `Limits::default()` allows 50 000 000 evaluation steps, 512 MiB of values and a depth of 1000. A host can raise or lower them for each evaluation. [Totality and limits](../reference/totality) explains how they are counted.
- **Unique attributes.** With `RootSpec::unique_attributes` set to `true`, two statements of one body that set the same attribute path are [`E0310`](../reference/error-codes#e0310) instead of merging, since one body never needs to set a path twice. Bodies and files still merge with each other as usual. A host whose files are written by hand, such as recipes, sets it to catch a repeated line. The interface of such a root carries it, so `stav check` and the editor report it too.
- **Profiles.** `RootSpec::profile` chooses `Profile::Config`, which is total by construction, or `Profile::Script`, which allows recursion between named functions and recursive types that stop at an empty value, and relies on the step and depth limits. `Checked::profile()` reports the profile of a checked root.

## Values the host treats specially

Stav has no annotations on fields and no union types. A host marks a value by its type instead, because a type follows the value wherever it ends up, and a mark on one field would miss the same value in another field. A setting that may name a file outside the import root is a string that the host resolves itself.

### Values of a kind

Give values that the host treats specially, such as values that name a program to run, a [symbol type](#what-a-host-can-add) of their own instead of `Str`. `Evaluated::symbol_paths` then finds every one of them, wherever a field, a map entry, a list element or a variant payload holds it, and also in a value that `parseJson` built. Each comes with its path and the place that wrote it, which for a value read from a document is the `parseJson` call:

```rust
use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source, SymbolType};

const PRELUDE: &str = r#"
struct Job {
  run:   Cmd
  after: List<Cmd> = []
}

struct Root {
  jobs:  Map<Str, Job> = {} block job
  hooks: Result<Map<Str, Cmd>, Str> = ok({})
}
"#;

const MAIN: &str = r##"
job build { run = "make", after = ["notify"] }

hooks = parseJson(r#"{"lint": "check-style"}"#)
"##;

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let mut host = Host::new(MemoryLoader::new().with_file("ci/main.stav", MAIN));
host.prelude.push(Source::new("prelude/ci.stav", PRELUDE));
host.symbols.push(SymbolType {
    name: "Cmd".to_owned(),
    words: false,
    strings: true,
    constructor: "cmd".to_owned(),
    parse: |text| Ok(text.to_owned()),
    values: Vec::new(),
    complete: false,
    values_from: None,
});
let root = RootSpec::new("Root", vec!["ci/main.stav".into()], vec![ImportRoot::new("ci")]);
let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;

let programs: Vec<String> = evaluated
    .symbol_paths("Cmd")
    .map(|(text, path, _)| format!("{path}: {text}"))
    .collect();
assert_eq!(
    programs,
    ["jobs.build.run: make", "jobs.build.after.0: notify", "hooks.ok.value.lint: check-style"]
);
let (_, _, at) = evaluated.symbol_paths("Cmd").last().ok_or("no hook")?;
assert!(MAIN[at.span.range()].starts_with("parseJson("));
# Ok(())
# }
```

A group of settings whose presence matters, such as the limits of a sandbox, gets a struct type of its own. Every `Value::Struct` carries the name of its struct, so the host finds the group wherever it is in the value:

```rust
use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, Value};

const SOURCE: &str = r#"
struct Sandbox { network: Bool = false }

struct Job {
  run:     Str
  sandbox: Option<Sandbox> = none
}

struct Root { jobs: Map<Str, Job> = {} block job }

job build { run = "make" }
job fetch { run = "fetch-sources", sandbox = { network = true } }
"#;

fn structs<'a>(value: &'a Value, name: &str, found: &mut Vec<&'a Value>) {
    let items: Vec<&Value> = match value {
        Value::Struct { name: own, fields } => {
            if own == name {
                found.push(value);
            }
            fields.iter().map(|(_, item)| item).collect()
        }
        Value::Map(entries) => entries.iter().map(|(_, item)| item).collect(),
        Value::Variant { fields: Some(fields), .. } => fields.iter().map(|(_, item)| item).collect(),
        Value::List(items) | Value::Set(items) => items.iter().collect(),
        _ => Vec::new(),
    };
    for item in items {
        structs(item, name, found);
    }
}

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let host = Host::new(MemoryLoader::new().with_file("ci/main.stav", SOURCE));
let root = RootSpec::new("Root", vec!["ci/main.stav".into()], vec![ImportRoot::new("ci")]);
let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;

let mut sandboxes = Vec::new();
structs(evaluated.value(), "Sandbox", &mut sandboxes);
assert_eq!(sandboxes.len(), 1);
assert_eq!(sandboxes[0].get("network"), Some(&Value::Bool(true)));
# Ok(())
# }
```

### Files outside the import root

A `Path` cannot leave its import root, which is what lets a host read or copy the file it names without a policy of its own. A path that would leave it is [`E0702`](/reference/error-codes#e0702). A setting that may name a file elsewhere, or a URL, is therefore a `Str` or a symbol type that the host resolves after evaluation under its own rules. To resolve a relative name against the directory of the file that wrote it, the host takes the file from `Evaluated::spans`, or from the span that `symbol_paths` gives for a symbol, and its name from `Checked::files`:

```rust
use std::path::{Path, PathBuf};

use stav::{AttrPath, Host, ImportRoot, Limits, MemoryLoader, RootSpec};

const SOURCE: &str = r#"
struct Root { stylesheet: Str }

stylesheet = "../shared/site.css"
"#;

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let host = Host::new(MemoryLoader::new().with_file("site/main.stav", SOURCE));
let root = RootSpec::new("Root", vec!["site/main.stav".into()], vec![ImportRoot::new("site")]);
let checked = stav::check(&host, &root)?;
let evaluated = checked.eval(&Limits::default())?;

let path = AttrPath::new(["stylesheet"]);
let name: String = evaluated.get(&path)?;
let written = evaluated.spans(&path)[0].file;
let (_, file) = checked.files().find(|(id, _)| *id == written).ok_or("an unknown file")?;
let resolved = Path::new(file).parent().unwrap_or(Path::new("")).join(name);
assert_eq!(resolved, PathBuf::from("site/../shared/site.css"));
# Ok(())
# }
```

### A file or a URL

A setting that is either a file inside the import root or a URL is a sum type with a payload variant for each:

<!-- file: assets.stav -->

```stav
type Source = file(path: Path) | url(href: Str)

struct Asset { source: Source }

struct Root { assets: Map<Str, Asset> = {} block asset }

asset bundle { source = file(./dist/app.tar) }
asset manual { source = url("https://example.org/manual.tar") }
```

<!-- run: eval -o yaml assets.stav -->

```yaml
assets:
  bundle:
    source:
      file:
        path: "./dist/app.tar"
  manual:
    source:
      url:
        href: "https://example.org/manual.tar"
```

The host reads the choice into an externally tagged `enum`, where the path converts into the directory of its import root joined with the path inside it:

```rust
# use std::path::PathBuf;
# use serde::Deserialize;
# use stav::{AttrPath, Host, ImportRoot, Limits, MemoryLoader, RootSpec};
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Source {
    File { path: PathBuf },
    Url { href: String },
}
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let source = "type Source = file(path: Path) | url(href: Str)\nstruct Root { source: Source }\nsource = file(./dist/app.tar)\n";
# let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
# let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
# let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;

let source: Source = evaluated.get(&AttrPath::new(["source"]))?;
assert_eq!(source, Source::File { path: PathBuf::from("app/dist/app.tar") });
# Ok(())
# }
```

## Editions

Every file declares its [edition](/reference/editions), and edition 1 without a directive. `RootSpec::editions` bounds the editions of the files of a root: its entries, the files that they import and include, and the files of its packages. A file of an edition that the root does not accept is [E0732](/reference/error-codes#e0732). The host's own sources are not bounded, because the host chose them: the prelude, the implicit parts, the host modules and the standard modules. `Checked::edition` gives the edition of every file of a checked program, the host's sources included.

The default accepts every edition that the release of Stav reads. Choose the bounds by who must read the files:

- A host whose files must stay readable by its own older versions sets the maximum to the newest edition that those versions read. A later release of Stav that adds an edition then changes nothing for the host until it raises the maximum.
- A host that has moved every file it serves to a newer edition and no longer wants the old one sets the minimum.
- A host that pins one release of Stav and keeps its files for years sets both.

A host that evaluates files spread over many repositories, which its releases of several years must all read, pins both bounds to the editions that its oldest supported release reads:

```rust
use stav::{Edition, Host, ImportRoot, Limits, MemoryLoader, RootSpec, Source};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let loader = MemoryLoader::new().with_file("recipes/hello.stav", "#! edition 1\nname = \"hello\"\n");
let mut host = Host::new(loader);
host.prelude.push(Source::new("schema.stav", "struct Recipe { name: Str }\n"));
let mut root = RootSpec::new("Recipe", vec!["recipes/hello.stav".into()], vec![ImportRoot::new("recipes")]);
root.editions = Edition::FIRST..=Edition::FIRST;
let checked = stav::check(&host, &root)?;
let value = checked.eval(&Limits::default())?;
assert_eq!(value.to_canonical_json()?, r#"{"name":"hello"}"#);
# Ok(())
# }
```

## Host interfaces

Files written for an application name what it provides: the prelude, host modules and their functions, opaque types and symbol types. `stav check` and the language server can check them only through a [host interface](./host-interfaces), a Stav file that describes all of it. `Host::interface` writes the interface of a host for one root:

```rust
use stav::{HostBuilder, HostFn, MemoryLoader, RootSpec, Source};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let mut builder = HostBuilder::new(MemoryLoader::new());
builder.module("editor/ui").function(
    "width",
    HostFn::new(|text: String| Ok(text.chars().count() as i64))
        .doc("The width of a text in columns."),
);
let mut host = builder.build()?;
host.prelude.push(Source::new("prelude.stav", "struct Config { tab_width: Int = 4 }
"));

let interface = host.interface(&RootSpec::new("Config", vec![], vec![]))?;
assert!(interface.starts_with("#! interface 1 stav "));
assert!(interface.contains("## The width of a text in columns.\nfn width(Str) -> Int\n"));
# Ok(())
# }
```

The interface holds the header of the root, the prelude, a section for every host module, with its source, the signatures of its functions and its opaque types, and a section for every implicit part. The header also names the structs that `implicit_refs` has targets for, because a tool cannot derive those labels. An interface is one file, so it has one edition: the header states the edition of the host's sources, and their own `#! edition` directives are left out. `Host::interface` fails when the sources are of different editions. A source with neither a directive nor code, such as a module made only of registered functions or a source that holds only comments, reads the same in every edition and takes the edition of the others. The header also carries the editions that the root accepts, so a tool that checks against the interface refuses the files that the application refuses. `HostFn::doc` gives a function a doc comment, and `ModuleBuilder::opaque_doc` gives one to the opaque type declared last. A loader whose standard modules are part of what the application provides lists them in `Loader::std_names`, and the interface holds them too.

The host passed to `Host::interface` should come from the application's code alone, not from the data of one run, so that the interface changes exactly when the application's API does. An implicit part whose text is such data is added with `Host::push_data_part`. The interface then holds only its name, and a tool assumes that the part may set anything. The mark follows the name of the part, so `Host::interface` fails when no part has the name any more. A function whose signature names a type of a module that only this part imports is not available to a file that is checked against the interface, unless the file imports the module itself. A part that is missing from the interface is worse: a tool would report the attributes that it sets as missing, and a value that it overrides as wrong. The interface of a library root holds no parts, because a library has no root struct for them to set.

`Host::interface` reads the text back before it returns it, so it fails instead of writing an interface that no tool can read. It names the module or the part that has the error. An implicit part that imports a package is such a case, because an interface holds no packages. Either move the import out of the part, or add the part with `Host::push_data_part`, which leaves its text out.

An application installs one interface for each root, named `<app>` or `<app>/<root>`, into `stav/hosts/` of a data directory.

`Host::from_interface` reads an interface back into a host and a root that check files without the application. It takes a loader for every other file, though not for standard modules, which come from the interface alone. It returns the `E0727` errors of an interface that cannot be used, including a root struct or an opaque field that the interface does not declare. Its host functions and methods have no body, so evaluating a call of one fails. `Host::from_interface_at` does the same for an interface file at a known path inside an import root, and reads the files that its `#! values-from` lines name, relative to that path.

`Checked::validate` evaluates a program without calling a host function, as [Evaluation errors](./host-interfaces#evaluation-errors) shows. An error that it returns means that every evaluation by the application fails. An evaluation may fail earlier with another error, for example one that a host function returns, so the application does not always report the same one. A limit that stopped the validation is no such error, and `Diagnostic::is_limit` tells the two apart:

```rust
use stav::{Host, ImportRoot, Limits, MemoryLoader};

# fn main() -> Result<(), Box<dyn std::error::Error>> {
let interface = "#! interface 1 stav 0.6.0\n#! root Config\nstruct Config { title: Str }\n";
let loader = MemoryLoader::new().with_file("etc/editor.stav", "");
let (host, mut root) = Host::from_interface("host.stav", interface, loader)?;
root.entries.push("etc/editor.stav".into());
root.import_roots.push(ImportRoot::new("etc"));
let found = stav::check(&host, &root)?
    .validate(&Limits::default())
    .expect_err("nothing sets the title");
let mut errors = found.iter().filter(|item| !item.diagnostic.is_limit());
assert_eq!(errors.next().map(|item| item.diagnostic.code), Some("E0801"));
# Ok(())
# }
```

## The API documentation

The full API, with every type and method, is on [docs.rs](https://docs.rs/stav).
