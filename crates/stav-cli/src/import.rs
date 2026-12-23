//! The `import` command: turning a data document into a program with inferred
//! types.

mod agree;
mod document;
mod infer;
mod json;
mod toml;
mod write;
mod yaml;

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use stav::{
    Diagnostic, Diagnostics, Host, ImportRoot, Limits, MAX_SOURCE_LEN, MemoryLoader, RootSpec, Span,
};

use self::document::{Object, Value};
use crate::Status;
use crate::entry::STDIN_NAME;
use crate::report::Emitter;
use crate::source::{SourceError, read_bounded, read_regular_file};

/// The bytes that an evaluation counts for each part of its value.
const PART_BYTES: u64 = 256;

/// The arguments of `import`.
#[derive(Debug, clap::Args)]
pub(crate) struct ImportArgs {
    /// The document, or `-` for standard input.
    #[arg(value_name = "FILE")]
    file: PathBuf,
    /// The format of the document. Defaults to the one that the extension of
    /// the file names, which is `.json`, `.toml`,
    /// `.yaml` or `.yml`.
    #[arg(long, value_enum, value_name = "FORMAT")]
    from: Option<Format>,
    /// The name of the root struct.
    #[arg(long, value_name = "STRUCT", default_value = "Root", value_parser = root_name)]
    root: String,
}

/// The format of a document.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
enum Format {
    Json,
    Toml,
    Yaml,
}

impl Format {
    /// Returns the format that the extension of `path` names.
    fn of(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "json" => Some(Self::Json),
            "toml" => Some(Self::Toml),
            "yaml" | "yml" => Some(Self::Yaml),
            _ => None,
        }
    }
}

fn root_name(text: &str) -> Result<String, String> {
    match infer::is_struct_name(text) {
        true => Ok(text.to_owned()),
        false => Err(
            "a struct needs a name that starts with an uppercase letter and that no built-in type has"
                .to_owned(),
        ),
    }
}

/// Prints the program of a document. Prints nothing when the document is
/// refused, or when the program would not hold its data.
///
/// # Errors
///
/// Returns an error when the document cannot be read or a stream cannot be
/// written.
pub(crate) fn run(args: &ImportArgs, emitter: &Emitter) -> io::Result<Status> {
    let stdin = args.file.as_os_str() == "-";
    let path = match stdin {
        true => Path::new(STDIN_NAME),
        false => &args.file,
    };
    let Some(format) = args.from.or_else(|| Format::of(&args.file)) else {
        writeln!(
            io::stderr().lock(),
            "error: the name `{}` does not tell the format, so give it with `--from`",
            path.display()
        )?;
        return Ok(Status::Usage);
    };
    let text = match stdin {
        true => read_bounded(io::stdin(), MAX_SOURCE_LEN),
        false => read_regular_file(path, MAX_SOURCE_LEN),
    };
    let text = match text {
        Ok(text) => text,
        Err(error @ SourceError::TooLarge(_)) => {
            emitter.diagnostic(&plain(error.at(path).to_string()))?;
            return Ok(Status::Failure);
        }
        Err(error) => return Err(error.at(path)),
    };
    let document = match format {
        Format::Json => json::read(&text),
        Format::Toml => toml::read(&text),
        Format::Yaml => yaml::read(&text),
    };
    let document = match document {
        Ok(document) => document,
        Err(refusal) => {
            emitter.source(&path.display().to_string(), &text, &[*refusal])?;
            return Ok(Status::Failure);
        }
    };
    drop(text);
    match program(&document, &args.root) {
        Ok(program) => {
            io::stdout().lock().write_all(program.as_bytes())?;
            Ok(Status::Success)
        }
        Err(refusal) => {
            emitter.diagnostic(&refusal)?;
            Ok(Status::Failure)
        }
    }
}

/// Returns an error that belongs to no place and has no code.
fn plain(message: impl Into<String>) -> Diagnostic {
    Diagnostic::error("", Span { start: 0, end: 0 }, message)
}

/// Returns the formatted program of `document`, which evaluates to its data.
fn program(document: &Object, root: &str) -> Result<String, Box<Diagnostic>> {
    let limits = Limits::default();
    if key_bytes(document) > limits.value_bytes {
        return Err(Box::new(beyond_limit(
            "its objects have more than 512 MiB of keys, each counted where it stands",
        )));
    }
    let schema = infer::infer(document, root);
    if schema.parts > limits.value_bytes / PART_BYTES {
        return Err(Box::new(beyond_limit(
            "its objects have so many different keys that its structs are too large",
        )));
    }
    let (text, _) = write::write(document, &schema).map_err(|_| too_large())?;
    let text = stav::format(&text).map_err(|errors| refused(errors.into_iter().next()))?;
    if text.len() > MAX_SOURCE_LEN {
        return Err(too_large());
    }
    let first = |errors: Diagnostics| refused(errors.iter().next().map(|e| e.diagnostic.clone()));
    let host = Host::new(MemoryLoader::new().with_file("import/main.stav", &*text));
    let spec = RootSpec::new(
        root,
        vec!["import/main.stav".into()],
        vec![ImportRoot::new("import")],
    );
    let evaluated = stav::check(&host, &spec)
        .and_then(|checked| checked.eval(&limits))
        .map_err(first)?;
    match agree::agrees(document, evaluated.value(), &schema) {
        true => Ok(text),
        false => Err(refused(None)),
    }
}

/// Returns the bytes of all keys of `object`. Aliases can repeat a long key so
/// often that even inferring the types would take minutes.
fn key_bytes(object: &Object) -> u64 {
    fn inside(value: &Value) -> u64 {
        match value {
            Value::List(items) => items.iter().map(inside).sum(),
            Value::Object(object) => key_bytes(object),
            _ => 0,
        }
    }
    let entries = object.iter();
    entries
        .map(|(key, value)| key.len() as u64 + inside(value))
        .sum()
}

fn too_large() -> Box<Diagnostic> {
    Box::new(beyond_limit(
        "it is larger than a source file may be, which is 4 MiB",
    ))
}

fn beyond_limit(reason: &str) -> Diagnostic {
    plain("the program of this document exceeds a limit of Stav").with_note(reason)
}

/// Says why a program cannot be printed that has the error `cause`, or that
/// holds other data than its document. Only a limit is no mistake of ours.
fn refused(cause: Option<Diagnostic>) -> Box<Diagnostic> {
    Box::new(match cause {
        Some(cause) if cause.is_limit() || matches!(cause.code, "E0211" | "E0706") => {
            beyond_limit(&cause.message)
        }
        Some(cause) => plain("internal error: the program of this document is not valid")
            .with_note(format!("{}: {}", cause.code, cause.message)),
        None => plain("internal error: the program does not hold the data of this document"),
    })
}

#[cfg(test)]
#[path = "import_tests.rs"]
mod tests;
