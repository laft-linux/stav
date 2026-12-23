# Stav

Stav is a statically typed, eager and total configuration language. A program is a set of `.stav` files written in block syntax. Stav type checks the whole program before it evaluates anything, merges the contributions of every file by priority, and produces a value that hosts can read through serde. JSON, TOML and YAML output is available for values those formats can express.

- **Total.** Under the default `config` profile, evaluation always terminates. Functions cannot call themselves, types cannot be recursive and loops run over finite collections. Step, size and depth limits stop evaluations that are finite but too large, and they bound the `script` profile, which allows recursion.
- **Deterministic.** Evaluation reads only what the host provides, and the `stav` command provides nothing but the source files. The same inputs give the same value, byte for byte. A host that registers a function that is not deterministic, such as one that reads the clock, learns when a program uses it.
- **Static.** Type errors, unknown names and broken imports are reported before anything runs, with the closest valid name as a hint.

Stav is young. Until 1.0, a minor release may change the language and the API.

## Example

`app.stav` declares its schema and then fills it in:

```stav
type Level = debug | info | warn | error

struct Upstream {
  url:    Str where matches(r"https?://.*")
  weight: Int where 1..=100 = 10
}

struct Root {
  listen:    Str = "127.0.0.1:8080"
  log_level: Level = info
  upstreams: Map<Str, Upstream> = {} block upstream
}

fn local(port: Int where 1..=65535) -> Upstream =
  Upstream { url = "http://127.0.0.1:#{port}" }

log_level = warn

upstream primary { url = "https://a.example.org", weight = 90 }
upstream backup { url = "https://b.example.org" }

upstreams.dev = local(9000)
```

`stav eval -o toml app.stav` prints:

```toml
listen = "127.0.0.1:8080"
log_level = "warn"

[upstreams.backup]
url = "https://b.example.org"
weight = 10

[upstreams.dev]
url = "http://127.0.0.1:9000"
weight = 10

[upstreams.primary]
url = "https://a.example.org"
weight = 90
```

With `weight = 900` for `primary`, `stav eval app.stav` prints nothing on standard output, exits with status 1 and reports:

```text
error[E0803]: value violates a refinement
   ┌─ app.stav:19:60
   │
 5 │   weight: Int where 1..=100 = 10
   │           ----------------- constraint declared here
   ·
19 │ upstream primary { url = "https://a.example.org", weight = 900 }
   │                                                            ^^^
   │                                                            │
   │                                                            900 is not in 1..=100
```

## Installation

```sh
cargo install stav-cli
```

This installs the `stav` command. Building it needs Rust 1.89 or newer.

## Commands

- `stav init [DIR]` writes the example above as `app.stav` and prints the command that evaluates it.
- `stav import <FILE>` prints a program with inferred types that holds the data of a JSON, TOML or YAML document.
- `stav fmt <PATH>...` formats files in place. A directory stands for every `.stav` file below it, skipping hidden entries and symbolic links. `--check` lists the files that would change instead of changing them, and `-` formats standard input to standard output.
- `stav check <ENTRY>` type checks a program and reports its errors and warnings.
- `stav fetch [DIR]` downloads the dependencies of a package's `stav.pkg.stav` into the cache and writes `stav.lock.stav`. `--update [NAME]` re-resolves them.
- `stav eval <ENTRY>` type checks and evaluates a program and prints its value as JSON. `-o toml` and `-o yaml` select another format, `--canonical` prints canonical JSON (RFC 8785) on one line, and `--path upstreams.dev` prints a single attribute.

A `Bytes` field holds arbitrary bytes, including invalid UTF-8. Hosts can read it as `Vec<u8>` or write it as a byte literal with the checked Stav source renderer. JSON, TOML and YAML output report the path of a `Bytes` value anywhere in the selected output.

`check` and `eval` take the root struct `Root` from the entry file, and `--root` names another one. Imports and part files cannot leave the directory of the entry file unless `--root-dir` names a wider one. `--std <DIR>` serves the modules `std/<name>` from the files `<DIR>/<name>.stav`. `--message-format json` writes diagnostics as one JSON object per line.

A program whose directory holds a `stav.pkg.stav` imports the packages it declares as `pkg/<name>`, read from the files `stav fetch` locked.

The exit status is 0 on success, 1 when a diagnostic is an error or `fmt --check` finds a file that would change, 2 on a usage error, and 3 when a file cannot be read or written.

## Embedding

The `stav` crate is the whole language as a library. It performs no I/O of its own: a `Host` hands it source files through a `Loader`, and can add a prelude, standard modules, domain types and validation. `MemoryLoader` serves files from memory, `stav_caps::DiskLoader` reads them from disk, and a host with other sources implements `Loader` itself.

Add `stav` to your dependencies, and `serde` with the `derive` feature to convert values into your own types:

```rust
use std::collections::BTreeMap;

use serde::Deserialize;
use stav::{AttrPath, Diagnostics, Host, ImportRoot, Limits, MemoryLoader, RootSpec};

#[derive(Debug, Deserialize)]
struct Upstream {
    url: String,
    weight: u8,
}

const SOURCE: &str = r#"
struct Upstream {
  url:    Str
  weight: Int where 1..=100 = 10
}

struct Root { upstreams: Map<Str, Upstream> = {} block upstream }

upstream primary { url = "https://a.example.org", weight = 90 }
upstream backup { url = "https://b.example.org" }
"#;

fn main() -> Result<(), Diagnostics> {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", SOURCE));
    let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    let checked = stav::check(&host, &root)?;
    let evaluated = checked.eval(&Limits::default())?;
    let upstreams: BTreeMap<String, Upstream> = evaluated.get(&AttrPath::new(["upstreams"]))?;
    assert_eq!(upstreams["backup"].url, "https://b.example.org");
    assert_eq!(upstreams["backup"].weight, 10);
    Ok(())
}
```

`check` and `eval` return `Diagnostics` on failure. Its `Display` form lists every error with its code, file, line and column.

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.
