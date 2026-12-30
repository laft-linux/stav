//! Checks that arbitrary text never makes the evaluation of a data document
//! panic, and that every place it reports lies in the text.

#![no_main]
#![forbid(unsafe_code)]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use stav::{
    AttrPath, Checked, Document, DocumentFormat, Host, ImportRoot, Limits, MemoryLoader, RootSpec,
    Source,
};

const SCHEMA: &str = r#"
type Shape = point | circle(r: Int where 1..=9) | many(of: List<Leaf>)
struct Leaf { name: Str where nonEmpty }
struct Item {
  name: Str where nonEmpty
  size: Option<Float>
  shape: Shape as "the shape" = point
  hidden seen: Bool = false
}
struct Root {
  items: List<Item> = []
  tags: Set<Str where 1..=3> = []
  ports: Map<Str, Int where 1..=65535> = {}
  main: Option<Item>
  low: Int = 0
  high: Int = self.low + 1
  any: Data = {}
  check self.low < self.high : "low is #{self.low}"
}
"#;

static CHECKED: LazyLock<Checked> = LazyLock::new(|| {
    let mut host = Host::new(MemoryLoader::new());
    host.prelude.push(Source::new("schema.stav", SCHEMA));
    let root = RootSpec::new("Root", Vec::new(), vec![ImportRoot::new("app")]);
    stav::check(&host, &root).unwrap_or_else(|errors| panic!("{errors}"))
});

fuzz_target!(|text: &str| {
    let document = Document::new(DocumentFormat::Toml, "document.toml", text)
        .shorthand("Item", "name")
        .shorthand("Leaf", "name");
    let own = CHECKED.files().count();
    let inside = |file: Option<usize>, span: stav::Span| {
        assert!(file != Some(own) || text.get(span.range()).is_some());
    };
    match CHECKED.eval_document(&document, &Limits::default()) {
        Ok(evaluated) => {
            for path in ["items.0.name", "main.shape.circle.r", "any.a"] {
                for at in evaluated.spans(&AttrPath::new(path.split('.'))) {
                    inside(Some(at.file.index()), at.span);
                }
            }
        }
        Err(errors) => {
            assert!(!errors.is_empty());
            for error in errors.iter() {
                assert_ne!(error.diagnostic.code, "E0600", "{errors}");
                let file = error.file.map(|file| file.index());
                inside(file, error.diagnostic.span);
                for label in &error.diagnostic.labels {
                    inside(label.file.map(|file| file.index()).or(file), label.span);
                }
            }
        }
    }
});
