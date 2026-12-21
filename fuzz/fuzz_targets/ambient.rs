//! Evaluates generated, well-typed programs with no capabilities and
//! checks that evaluation reads no input.
//!
//! The programs are built from a small grammar whose expressions are typed
//! by construction. The loader counts every read the program asks for and
//! panics if one happens during evaluation, so a hidden file read in the
//! evaluator fails the target. Evaluation performs no network access: the
//! library has no such code, and the loader is its only input.

#![no_main]
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use libfuzzer_sys::fuzz_target;
use stav::{Host, ImportRoot, Limits, LoadError, Loader, MemoryLoader, RelPath, RootSpec, check};

/// Reads the generated program, and panics if evaluation asks for a read.
struct Recording {
    inner: MemoryLoader,
    evaluating: Arc<AtomicBool>,
}

impl Recording {
    fn check(&self) {
        assert!(
            !self.evaluating.load(Ordering::Relaxed),
            "evaluation read an input"
        );
    }
}

impl Loader for Recording {
    fn std_module(&self, name: &str) -> Option<std::borrow::Cow<'static, str>> {
        self.check();
        self.inner.std_module(name)
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.check();
        self.inner.read(root, rel)
    }
}

/// Reads a generator from the input bytes, using zero when they run out.
struct Gen<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Gen<'_> {
    fn byte(&mut self) -> u8 {
        let byte = self.bytes.get(self.at).copied().unwrap_or(0);
        self.at += 1;
        byte
    }

    fn int(&mut self, depth: u32) -> String {
        match self.byte() % 5 {
            0 => "0".to_owned(),
            1 => "1".to_owned(),
            2 if depth < 3 => format!("({} + {})", self.int(depth + 1), self.int(depth + 1)),
            3 if depth < 3 => "len(range(0, 3))".to_owned(),
            _ if depth < 3 => format!(
                "fold(range(0, 3), 0, fn(a: Int, x: Int) = a + {})",
                self.int(depth + 1)
            ),
            _ => "2".to_owned(),
        }
    }

    fn list(&mut self, depth: u32) -> String {
        match self.byte() % 4 {
            0 => "[]".to_owned(),
            1 => format!("[{}]", self.int(depth + 1)),
            2 if depth < 3 => "range(0, 3)".to_owned(),
            _ if depth < 3 => format!("map({}, fn(x: Int) = x + 1)", self.list(depth + 1)),
            _ => "[1, 2]".to_owned(),
        }
    }

    fn string(&mut self, depth: u32) -> String {
        match self.byte() % 3 {
            0 => "\"a\"".to_owned(),
            1 if depth < 3 => format!("\"#{{{}}}\"", self.int(depth + 1)),
            _ => "trim(\" a \")".to_owned(),
        }
    }

    fn data(&mut self, depth: u32) -> String {
        match self.byte() % 4 {
            0 => "none".to_owned(),
            1 if depth < 3 => format!("{{ a = {} }}", self.int(depth + 1)),
            2 if depth < 3 => format!("[{}]", self.int(depth + 1)),
            _ => "true".to_owned(),
        }
    }

    fn program(&mut self) -> String {
        let mut program = String::from(
            "struct Root { n: Int = 0, s: Str = \"\", xs: List<Int> = [], d: Data = none }\n",
        );
        let statements = 2 + self.byte() % 5;
        for _ in 0..statements {
            let line = match self.byte() % 4 {
                0 => format!("n = {}\n", self.int(0)),
                1 => format!("s = {}\n", self.string(0)),
                2 => format!("xs = {}\n", self.list(0)),
                _ => format!("d = {}\n", self.data(0)),
            };
            program.push_str(&line);
        }
        program
    }
}

fn run(data: &[u8]) {
    let program = Gen { bytes: data, at: 0 }.program();
    let evaluating = Arc::new(AtomicBool::new(false));
    let host = Host::new(Recording {
        inner: MemoryLoader::new().with_file("app/main.stav", program),
        evaluating: evaluating.clone(),
    });
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    let Ok(checked) = check(&host, &root) else {
        return;
    };
    evaluating.store(true, Ordering::Relaxed);
    if let Ok(evaluated) = checked.eval(&Limits::default()) {
        evaluated
            .to_canonical_json()
            .expect("the generated values render as JSON");
    }
}

fuzz_target!(|data: &[u8]| {
    run(data);
});
