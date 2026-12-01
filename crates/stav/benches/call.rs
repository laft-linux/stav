//! Benchmarks of one call on a prepared program.
//!
//! Run with `cargo bench --package stav --bench call`. The recorded run used
//! an AMD Ryzen 7 7700 with 16 CPUs.

use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use stav::{CallOptions, Host, ImportRoot, Limits, MemoryLoader, RootSpec, check};

const SOURCE: &str = "let base = 10\nfn add(a: Int, b: Int) -> Int = a + b\nfn total(a: Int) -> Int = base + add(a, 1)\n";

fn call(c: &mut Criterion) {
    let loader = MemoryLoader::new().with_file("app/lib.stav", SOURCE);
    let host = Host::new(loader);
    let root = RootSpec::library(vec!["app/lib.stav".into()], vec![ImportRoot::new("app")]);
    let program = check(&host, &root)
        .expect("the benchmark program checks")
        .prepare(&Limits::default())
        .expect("the benchmark program prepares");
    let add = program
        .function::<(i64, i64), i64>("add")
        .expect("`add` takes two `Int`s");
    let total = program
        .function::<(i64,), i64>("total")
        .expect("`total` takes an `Int`");
    let opts = CallOptions::default();
    c.bench_function("call", |b| {
        b.iter(|| {
            black_box(add.call(&opts, (2, 3))).expect("the call succeeds");
        });
    });
    c.bench_function("call_reading_a_frozen_value", |b| {
        b.iter(|| {
            black_box(total.call(&opts, (2,))).expect("the call succeeds");
        });
    });
}

criterion_group!(benches, call);
criterion_main!(benches);
