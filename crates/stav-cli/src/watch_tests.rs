use std::fs;

use super::*;

/// The name of a file and what happens to it.
type Change<'a> = (&'a str, &'a dyn Fn(&Path));

#[test]
fn a_change_after_the_first_look_differs_from_the_kept_state() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/watch-tests")
        .join(std::process::id().to_string());
    fs::create_dir_all(&dir).unwrap();
    let changes: [Change<'_>; 4] = [
        ("written", &|path| fs::write(path, "ab").unwrap()),
        ("removed", &|path| fs::remove_file(path).unwrap()),
        ("replaced", &|path| {
            fs::remove_file(path).unwrap();
            fs::create_dir(path).unwrap();
        }),
        ("unchanged", &|_| {}),
    ];
    let asked = Asked::recording();
    for (name, change) in changes {
        let path = dir.join(name);
        fs::write(&path, "a").unwrap();
        asked.add(&path);
        change(&path);
        // The program looks at the changed file once more.
        asked.add(&path);
    }
    let missing = dir.join("missing");
    asked.add(&missing);
    fs::write(&missing, "").unwrap();
    asked.add(&dir);
    fs::write(dir.join("other"), "").unwrap();

    let changed: Vec<_> = asked
        .take()
        .into_iter()
        .filter(|(path, before)| stamp(path) != *before)
        .map(|(path, _)| path.file_name().unwrap().to_owned())
        .collect();
    fs::remove_dir_all(&dir).unwrap();
    assert_eq!(changed, ["missing", "removed", "replaced", "written"]);
}
