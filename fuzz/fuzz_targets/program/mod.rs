//! Reads an input as a program, for the targets that evaluate one.
//!
//! The input is split at lines `#-` into the entry file, a file the entry
//! may import or include as `./lib.stav`, and the module `std/lib`. Unless
//! the entry file declares its own `struct Root`, a fixed schema is put
//! before it, so that bare statements evaluate against it.

use stav::{Host, MemoryLoader, SymbolType};

const SCHEMA: &str = "type Level = debug | info | warn\n\
    type Build = make(target: Str = \"all\") | cargo(features: List<Str> = [])\n\
    struct Item {\n  v: Int = 0\n  w: Str = \"#{self.v}\"\n  tags: Set<Str> = []\n  \
    level: Level = info\n  build: Build = make()\n  after: List<Ref<Item>> = []\n}\n\
    struct Root {\n  n: Int = 0\n  s: Str = \"\"\n  d: Data = none\n  list: List<Int> = []\n  \
    items: Map<Str, Item> = {} block item\n  opt: Option<Item>\n  pkgs: Set<Pkg> = []\n  \
    f: Float where 0.0..=1.0 = 0.5\n}\n";

fn parse(text: &str) -> Result<String, String> {
    if text.is_empty() || text.contains(' ') {
        return Err("a symbol is not empty and has no spaces".to_owned());
    }
    Ok(text.to_owned())
}

pub fn host(input: &str) -> Host {
    let mut parts = input.splitn(3, "\n#-\n");
    let main = parts.next().unwrap_or_default();
    let lib = parts.next().unwrap_or_default();
    let module = parts.next().unwrap_or_default();
    let main = if main.contains("struct Root") {
        main.to_owned()
    } else {
        format!("{SCHEMA}{main}")
    };
    let loader = MemoryLoader::new()
        .with_file("app/main.stav", main)
        .with_file("app/lib.stav", lib)
        .with_std("lib", module);
    let mut host = Host::new(loader);
    host.symbols = vec![SymbolType {
        name: "Pkg".to_owned(),
        words: true,
        strings: true,
        constructor: "pkg".to_owned(),
        parse,
        values: Vec::new(),
        complete: false,
        values_from: None,
    }];
    host
}
