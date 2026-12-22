//! The `fix` command: moving the files of a program to a newer edition.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use stav::{
    AttrPath, Checked, Diagnostic, Diagnostics, Edition, FileDiagnostic, Host, ImportRoot, Limits,
    LoadError, Loader, RelPath, RootSpec, Span, Value,
};

use crate::entry::Entry;
use crate::report::Emitter;
use crate::run::{DocumentAction, RootArgs, check_root, document_command};
use crate::{Status, hosted, io_error, read_error};

/// The arguments of `fix`.
#[derive(Debug, clap::Args)]
pub(crate) struct FixArgs {
    #[command(flatten)]
    pub(crate) root: RootArgs,
    /// The edition to move the files to.
    #[arg(long, value_name = "N")]
    pub(crate) edition: u32,
    /// Checks against the cached copy of a host interface that a URL names,
    /// without revalidating it.
    #[arg(long)]
    pub(crate) offline: bool,
}

/// Moves the entry file and every other file of its program inside its
/// import root to the requested edition, one edition at a time.
///
/// After every step the program is checked, and evaluated when the
/// command can evaluate it, and its value must equal the value before.
/// The files are written, each through a temporary file and a rename, only
/// when every step of every file succeeded. A file already in the edition
/// or a later one is left as it is.
///
/// # Errors
///
/// Returns an error when a file cannot be read or written, or a diagnostic
/// cannot be written.
pub(crate) fn run(args: &FixArgs, emitter: &Emitter) -> io::Result<Status> {
    let Some(target) = Edition::new(args.edition) else {
        let (first, latest) = (Edition::FIRST.number(), Edition::LATEST.number());
        let read = match first == latest {
            true => format!("only edition {first}"),
            false => format!("editions {first} to {latest}"),
        };
        writeln!(
            io::stderr().lock(),
            "error: this release of Stav reads {read}, not edition {}",
            args.edition
        )?;
        return Ok(Status::Usage);
    };
    let source = &args.root.source;
    let refusal = DocumentAction::Refuse("moved to another edition");
    if let Some(status) =
        document_command(&source.entry, source.root_dir.as_deref(), refusal, emitter)?
    {
        return Ok(status);
    }
    let entry = Entry::read(&source.entry, stav::MAX_SOURCE_LEN)?;
    let program = match hosted::named(&entry, emitter)? {
        Some(Err(())) => return Ok(Status::Failure),
        Some(Ok(named)) => hosted::program(source, &entry, &named, args.offline, emitter)?
            .map(|(host, root, interface)| (host, root, Some(interface))),
        None => {
            crate::run::program(&args.root, &entry, emitter)?.map(|(host, root)| (host, root, None))
        }
    };
    let Some((mut host, root, interface)) = program else {
        return Ok(Status::Failure);
    };
    let evaluates = interface.is_none();
    let hosted = interface.map(|interface| emitter.with_interface(interface));
    let emitter = hosted.as_ref().unwrap_or(emitter);
    let Some(mut checked) = check_root(&host, root.clone(), emitter)? else {
        return Ok(Status::Failure);
    };
    let before = match evaluates {
        true => match checked.eval(&Limits::default()) {
            Ok(evaluated) => Some(evaluated.value().clone()),
            Err(errors) => {
                emitter.diagnostics(&errors)?;
                return Ok(Status::Failure);
            }
        },
        false => None,
    };
    let mut texts = BTreeMap::new();
    loop {
        let moved = match next_step(&checked, target) {
            Ok(moved) => moved,
            Err(errors) => {
                emitter.diagnostics(&errors)?;
                return Ok(Status::Failure);
            }
        };
        if moved.is_empty() {
            break;
        }
        texts.extend(moved.clone());
        checked = match step(&mut host, &root, moved, before.as_ref()) {
            Ok(checked) => checked,
            Err(errors) => {
                emitter.diagnostics(&errors)?;
                return Ok(Status::Failure);
            }
        };
    }
    if !texts.is_empty() && before.is_none() {
        writeln!(
            io::stderr().lock(),
            "note: the program names a host interface, so it was checked and no value was compared"
        )?;
    }
    write(&texts)?;
    Ok(Status::Success)
}

/// Returns the text of every file of the import roots of `checked` that is
/// in an edition before `target`, moved to the edition after its own, by
/// its path. Returns every construct that needs a manual change when any
/// file has one.
fn next_step(checked: &Checked, target: Edition) -> Result<BTreeMap<PathBuf, String>, Diagnostics> {
    let mut moved = BTreeMap::new();
    let mut refusals = Vec::new();
    for (file, _) in checked.files() {
        let Some(path) = checked.path(file) else {
            continue;
        };
        if moved.contains_key(&path) || checked.edition(file).is_none_or(|e| e >= target) {
            continue;
        }
        match checked.fix(file) {
            Ok(text) => {
                moved.insert(path, text);
            }
            Err(errors) => refusals.extend(errors.iter().cloned()),
        }
    }
    match refusals.is_empty() {
        true => Ok(moved),
        false => Err(checked.diagnostics(refusals)),
    }
}

/// Checks the program of `host` and `root` with the texts of `moved` in
/// place of the files at their paths, and compares its value with
/// `before` unless that is `None`. The texts stay in the loader of `host`
/// for the steps after this one.
///
/// # Errors
///
/// Returns the errors of the program, or `E0734` when it evaluates to
/// another value.
fn step(
    host: &mut Host,
    root: &RootSpec,
    moved: BTreeMap<PathBuf, String>,
    before: Option<&Value>,
) -> Result<Checked, Diagnostics> {
    let inner = std::mem::replace(&mut host.loader, Box::new(stav::MemoryLoader::new()));
    host.loader = Box::new(Moved {
        inner,
        texts: moved,
    });
    let checked = stav::check(host, root)?;
    let Some(before) = before else {
        return Ok(checked);
    };
    let evaluated = checked.eval(&Limits::default())?;
    let Some(at) = difference(before, evaluated.value()) else {
        return Ok(checked);
    };
    let message = match at.keys().is_empty() {
        true => "the moved program evaluates to another value".to_owned(),
        false => format!("the moved program gives another value at `{at}`"),
    };
    let diagnostic = Diagnostic::error("E0734", Span { start: 0, end: 0 }, message)
        .with_note(
            "a rewrite rule of Stav changed the meaning of the program, which is a mistake of Stav",
        )
        .with_help(
            "no file was changed, so report the program to Stav and move it by hand meanwhile",
        );
    Err(checked.diagnostics([FileDiagnostic {
        file: None,
        diagnostic,
    }]))
}

/// Returns the path of the first part of `after` that differs from
/// `before`, or `None` when the two are equal.
fn difference(before: &Value, after: &Value) -> Option<AttrPath> {
    let mut keys = Vec::new();
    differs(before, after, &mut keys).then(|| AttrPath::new(keys))
}

/// Returns whether `after` differs from `before`, and leaves the keys of
/// the first part that differs in `keys`.
fn differs(before: &Value, after: &Value, keys: &mut Vec<String>) -> bool {
    if before == after {
        return false;
    }
    let same_shape = std::mem::discriminant(before) == std::mem::discriminant(after);
    let (Some(old), Some(new), true) = (entries(before), entries(after), same_shape) else {
        return true;
    };
    for (key, value) in &old {
        keys.push(key.clone());
        match new.iter().find(|(k, _)| k == key) {
            Some((_, other)) if !differs(value, other, keys) => {
                keys.pop();
            }
            _ => return true,
        }
    }
    if let Some((key, _)) = new.iter().find(|(k, _)| !old.iter().any(|(o, _)| o == k)) {
        keys.push(key.clone());
    }
    true
}

/// Returns the parts of a struct, map, list or set under their keys, the
/// decimal index of each element for a list or set, or `None` for any
/// other value.
fn entries(value: &Value) -> Option<Vec<(String, &Value)>> {
    match value {
        Value::Struct { fields, .. } | Value::Map(fields) => {
            Some(fields.iter().map(|(k, v)| (k.clone(), v)).collect())
        }
        Value::List(items) | Value::Set(items) => Some(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v))
                .collect(),
        ),
        _ => None,
    }
}

/// A loader that serves moved texts in place of the files at their paths,
/// and every other file from the loader it wraps.
struct Moved {
    inner: Box<dyn Loader>,
    texts: BTreeMap<PathBuf, String>,
}

impl Loader for Moved {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.inner.std_module(name)
    }

    fn read_std_module(&self, name: &str) -> Result<Cow<'static, str>, LoadError> {
        self.inner.read_std_module(name)
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        match self.texts.get(&root.path().join(rel.to_path())) {
            Some(text) => Ok(text.clone()),
            None => self.inner.read(root, rel),
        }
    }

    fn read_label_source(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        match self.texts.get(&root.path().join(rel.to_path())) {
            Some(text) => Ok(text.clone()),
            None => self.inner.read_label_source(root, rel),
        }
    }

    fn is_file(&self, root: &ImportRoot, rel: &RelPath) -> bool {
        self.inner.is_file(root, rel)
    }

    fn std_names(&self) -> Vec<String> {
        self.inner.std_names()
    }

    fn list(&self, root: &ImportRoot, dir: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        self.inner.list(root, dir)
    }
}

/// Writes every text of `texts` to the file at its path: first each to a
/// temporary file of its own beside the file, then each over the file by a
/// rename, so that no file is ever left half written. A symbolic link stays
/// a link, and the file it names is replaced, once even when several paths
/// name it. Nothing is written when any file cannot be written, such as a
/// read-only one, and no temporary file is left behind on an error.
fn write(texts: &BTreeMap<PathBuf, String>) -> io::Result<()> {
    let mut files = BTreeMap::new();
    for (path, text) in texts {
        let file = fs::canonicalize(path).map_err(|e| read_error(path, &e))?;
        fs::OpenOptions::new()
            .write(true)
            .open(&file)
            .map_err(|e| io_error("write", path, &e))?;
        files.entry(file).or_insert((path, text));
    }
    let mut renames = Vec::new();
    for (file, &(path, text)) in &files {
        match prepare(path, file, text) {
            Ok(temporary) => renames.push((temporary, file, path)),
            Err(error) => {
                remove(renames);
                return Err(error);
            }
        }
    }
    let mut renames = renames.into_iter();
    while let Some((temporary, file, path)) = renames.next() {
        if let Err(error) = fs::rename(&temporary, file) {
            let _ = fs::remove_file(&temporary);
            remove(renames);
            return Err(io_error("write", path, &error));
        }
    }
    Ok(())
}

/// Removes the temporary files of `renames`.
fn remove<'f>(renames: impl IntoIterator<Item = (PathBuf, &'f PathBuf, &'f PathBuf)>) {
    for (temporary, ..) in renames {
        let _ = fs::remove_file(temporary);
    }
}

/// Writes `text` to a new temporary file beside `file`, the file that
/// `path` names, with the permissions of `file`, and returns its path. The
/// temporary file gets a name that no entry of the directory has, so an
/// existing entry is never followed, overwritten or removed.
fn prepare(path: &Path, file: &Path, text: &str) -> io::Result<PathBuf> {
    let permissions = fs::metadata(file)
        .map_err(|e| read_error(path, &e))?
        .permissions();
    let mut attempt = 0;
    let (mut created, temporary) = loop {
        let temporary = temporary(file, attempt);
        match File::create_new(&temporary) {
            Ok(created) => break (created, temporary),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
            Err(e) => return Err(io_error("write", path, &e)),
        }
    };
    let written = created
        .write_all(text.as_bytes())
        .and_then(|()| created.set_permissions(permissions))
        .and_then(|()| created.sync_all());
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(io_error("write", path, &error));
    }
    Ok(temporary)
}

/// Returns the path of the temporary file that the attempt numbered
/// `attempt` of this process names to write a new text of `file`.
fn temporary(file: &Path, attempt: u64) -> PathBuf {
    let mut name = std::ffi::OsString::from(".");
    name.push(file.file_name().unwrap_or_default());
    name.push(format!(".{}.{attempt}.stav-fix", std::process::id()));
    file.with_file_name(name)
}

#[cfg(test)]
#[path = "fix_tests.rs"]
mod tests;
