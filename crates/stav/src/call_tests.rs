use super::CallOptions;
use crate::work::measured;
use crate::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, check};

#[test]
fn a_call_does_no_more_work_in_a_larger_program() {
    let work = |others: usize| {
        let mut source = "let base = 40\nfn total(n: Int) -> Int = base + n\n".to_owned();
        for i in 0..others {
            source.push_str(&format!(
                "let v{i} = {i}\nfn f{i}(n: Int) -> Int = v{i} + n\n"
            ));
        }
        let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
        let root = RootSpec::library(vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
        let program = check(&host, &root).unwrap();
        let program = program.prepare(&Limits::default()).unwrap();
        let total = program.function::<(i64,), i64>("total").unwrap();
        let (value, work) = measured(|| total.call(&CallOptions::default(), (2,)));
        assert_eq!(value.unwrap(), 42);
        work
    };
    assert_eq!(work(300), work(0));
}
