use stav::MemoryLoader;

use super::*;

const MAIN: &str = "struct Server { port: Int, tags: List<Str> }\nstruct Root { servers: Map<Str, Server> }\nservers.a = Server { port = 80, tags = [\"x\"] }\nservers.b = Server { port = 81, tags = [\"y\", \"z\"] }\n";

fn program() -> (Host, RootSpec) {
    let host = Host::new(MemoryLoader::new().with_file("app/main.stav", MAIN));
    let root = RootSpec::new(
        "Root",
        vec!["app/main.stav".into()],
        vec![ImportRoot::new("app")],
    );
    (host, root)
}

fn value(host: &Host, root: &RootSpec) -> Value {
    stav::check(host, root)
        .and_then(|checked| checked.eval(&Limits::default()))
        .expect("the program evaluates")
        .value()
        .clone()
}

#[test]
fn a_moved_text_with_another_value_names_the_first_path_that_differs() {
    let (mut host, root) = program();
    let before = value(&host, &root);
    let edited = MAIN.replace("\"y\", \"z\"", "\"y\", \"w\"");
    let moved = BTreeMap::from([(PathBuf::from("app/main.stav"), edited)]);
    let errors = step(&mut host, &root, moved, Some(&before)).expect_err("the value differs");
    let found: Vec<(&str, &str)> = errors
        .iter()
        .map(|d| (d.diagnostic.code, d.diagnostic.message.as_str()))
        .collect();
    assert_eq!(
        found,
        [(
            "E0734",
            "the moved program gives another value at `servers.b.tags.1`"
        )]
    );
}

#[test]
fn a_moved_text_with_the_same_value_passes_and_stays_served() {
    let (mut host, root) = program();
    let before = value(&host, &root);
    let edited = format!("# moved\n{MAIN}");
    let moved = BTreeMap::from([(PathBuf::from("app/main.stav"), edited.clone())]);
    let checked = step(&mut host, &root, moved, Some(&before)).expect("the value is the same");
    let (file, _) = checked.files().next().expect("a file");
    assert_eq!(checked.source(file), Some(edited.as_str()));
    let again = step(&mut host, &root, BTreeMap::new(), Some(&before)).expect("still the same");
    assert_eq!(again.source(file), Some(edited.as_str()));
}

#[test]
fn a_moved_text_that_does_not_check_reports_its_errors() {
    let (mut host, root) = program();
    let moved = BTreeMap::from([(PathBuf::from("app/main.stav"), "servers = 1\n".to_owned())]);
    let errors = step(&mut host, &root, moved, None).expect_err("the text does not check");
    assert!(errors.iter().all(|d| d.diagnostic.code != "E0734"));
}

#[test]
fn differences_name_the_first_part_that_differs() {
    let s = |fields: Vec<(&str, Value)>| Value::Struct {
        name: "S".to_owned(),
        fields: fields.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    };
    let map = |entries: Vec<(&str, Value)>| {
        Value::Map(
            entries
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v))
                .collect(),
        )
    };
    let path = |before: &Value, after: &Value| difference(before, after).map(|p| p.to_string());
    let a = s(vec![
        ("x", Value::Int(1)),
        ("m", map(vec![("k", Value::Int(2))])),
    ]);
    assert_eq!(path(&a, &a), None);
    let b = s(vec![
        ("x", Value::Int(1)),
        ("m", map(vec![("k", Value::Int(3))])),
    ]);
    assert_eq!(path(&a, &b).as_deref(), Some("m.k"));
    let c = s(vec![
        ("x", Value::Int(1)),
        ("m", map(vec![("k", Value::Int(2)), ("l", Value::None)])),
    ]);
    assert_eq!(path(&a, &c).as_deref(), Some("m.l"));
    assert_eq!(path(&c, &a).as_deref(), Some("m.l"));
    let list = Value::List(vec![Value::Int(1)]);
    assert_eq!(path(&list, &Value::List(vec![])).as_deref(), Some("0"));
    assert_eq!(
        path(&list, &Value::Set(vec![Value::Int(1)])).as_deref(),
        Some("")
    );
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/fix-tests");
        let path = target.join(format!(
            "{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("the test directory is writable");
        let path = fs::canonicalize(&path).expect("the test directory has a canonical path");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Returns the sorted names of the entries of `dir`, each symbolic link
/// marked with a trailing `@`.
fn entries_of(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("the directory is readable")
        .map(|entry| {
            let entry = entry.expect("the directory is readable");
            let link = entry.file_type().is_ok_and(|t| t.is_symlink());
            let mark = if link { "@" } else { "" };
            format!("{}{mark}", entry.file_name().to_string_lossy())
        })
        .collect();
    names.sort();
    names
}

fn texts<const N: usize>(files: [(&Path, &str); N]) -> BTreeMap<PathBuf, String> {
    files
        .into_iter()
        .map(|(path, text)| (path.to_owned(), text.to_owned()))
        .collect()
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_stays_a_link_and_the_file_it_names_is_rewritten() {
    let temp = TempDir::new();
    let real = temp.path.join("real.stav");
    let link = temp.path.join("link.stav");
    fs::write(&real, "old\n").unwrap();
    std::os::unix::fs::symlink("real.stav", &link).unwrap();
    write(&texts([(&link, "new\n")])).unwrap();
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_link(&link).unwrap(), Path::new("real.stav"));
    assert_eq!(fs::read_to_string(&real).unwrap(), "new\n");
    assert_eq!(entries_of(&temp.path), ["link.stav@", "real.stav"]);
}

#[cfg(unix)]
#[test]
fn a_rewritten_file_keeps_its_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new();
    let file = temp.path.join("main.stav");
    fs::write(&file, "old\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    write(&texts([(&file, "new\n")])).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "new\n");
    let mode = fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o7777, 0o640);
}

#[cfg(unix)]
#[test]
fn entries_at_temporary_names_are_left_alone() {
    let temp = TempDir::new();
    let file = temp.path.join("main.stav");
    let victim = temp.path.join("victim");
    let first = temporary(&file, 0);
    let second = temporary(&file, 1);
    let fixed = temp.path.join(".main.stav.stav-fix");
    fs::write(&file, "old\n").unwrap();
    fs::write(&victim, "precious\n").unwrap();
    std::os::unix::fs::symlink("victim", &first).unwrap();
    fs::write(&second, "mine\n").unwrap();
    fs::write(&fixed, "also mine\n").unwrap();
    let before = entries_of(&temp.path);
    let prepared = prepare(&file, &file, "new\n").unwrap();
    assert_eq!(prepared, temporary(&file, 2));
    assert_eq!(fs::read_to_string(&prepared).unwrap(), "new\n");
    fs::remove_file(prepared).unwrap();
    write(&texts([(&file, "new\n")])).unwrap();
    assert_eq!(fs::read_to_string(&file).unwrap(), "new\n");
    assert_eq!(fs::read_to_string(&victim).unwrap(), "precious\n");
    assert_eq!(fs::read_link(&first).unwrap(), Path::new("victim"));
    assert_eq!(fs::read_to_string(&second).unwrap(), "mine\n");
    assert_eq!(fs::read_to_string(&fixed).unwrap(), "also mine\n");
    assert_eq!(entries_of(&temp.path), before);
}

#[cfg(unix)]
#[test]
fn a_file_reached_through_two_paths_is_written_once() {
    let temp = TempDir::new();
    let real = temp.path.join("real.stav");
    let link = temp.path.join("link.stav");
    fs::write(&real, "old\n").unwrap();
    std::os::unix::fs::symlink("real.stav", &link).unwrap();
    write(&texts([(&link, "new\n"), (&real, "new\n")])).unwrap();
    assert_eq!(fs::read_to_string(&real).unwrap(), "new\n");
    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(entries_of(&temp.path), ["link.stav@", "real.stav"]);
}

#[cfg(unix)]
#[test]
fn a_read_only_file_is_refused_before_anything_is_written() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new();
    let first = temp.path.join("a.stav");
    let read_only = temp.path.join("z.stav");
    fs::write(&first, "old\n").unwrap();
    fs::write(&read_only, "old\n").unwrap();
    fs::set_permissions(&read_only, fs::Permissions::from_mode(0o444)).unwrap();
    if fs::OpenOptions::new().write(true).open(&read_only).is_ok() {
        return;
    }
    let error = write(&texts([(&first, "new\n"), (&read_only, "new\n")])).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("cannot write `{}`: permission denied", read_only.display())
    );
    assert_eq!(fs::read_to_string(&first).unwrap(), "old\n");
    assert_eq!(fs::read_to_string(&read_only).unwrap(), "old\n");
    assert_eq!(entries_of(&temp.path), ["a.stav", "z.stav"]);
}

#[cfg(unix)]
#[test]
fn a_failure_on_a_later_file_leaves_no_temporary_and_no_file_changed() {
    use std::os::unix::fs::PermissionsExt;

    let temp = TempDir::new();
    let locked = temp.path.join("locked");
    let first = temp.path.join("a.stav");
    let later = locked.join("z.stav");
    fs::create_dir(&locked).unwrap();
    fs::write(&first, "old\n").unwrap();
    fs::write(&later, "old\n").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let probe = locked.join("probe");
    if File::create_new(&probe).is_ok() {
        let _ = fs::remove_file(probe);
        return;
    }
    let result = write(&texts([(&first, "new\n"), (&later, "new\n")]));
    let listing = entries_of(&locked);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let error = result.unwrap_err();
    assert_eq!(
        error.to_string(),
        format!("cannot write `{}`: permission denied", later.display())
    );
    assert_eq!(fs::read_to_string(&first).unwrap(), "old\n");
    assert_eq!(fs::read_to_string(&later).unwrap(), "old\n");
    assert_eq!(entries_of(&temp.path), ["a.stav", "locked"]);
    assert_eq!(listing, ["z.stav"]);
}
