//! The `check`, `eval` and `why` commands: type checking and evaluating a
//! program read from disk.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use stav::{AttrPath, Checked, Diagnostics, Evaluated, Format, Host, ImportRoot, Limits, RootSpec};

use crate::loader::DiskLoader;
use crate::report::Emitter;
use crate::{Status, read_error};

/// The arguments that select a program: its entry file, root struct,
/// import root and standard modules.
#[derive(Debug, clap::Args)]
pub(crate) struct RootArgs {
    /// The entry file, a body of the root struct.
    pub(crate) entry: PathBuf,
    /// The name of the root struct, declared in the entry file.
    #[arg(long, value_name = "STRUCT", default_value = "Root")]
    pub(crate) root: String,
    /// The directory that imports, part files and path literals cannot
    /// leave. Defaults to the directory of the entry file.
    #[arg(long, value_name = "DIR")]
    pub(crate) root_dir: Option<PathBuf>,
    /// Serves the module `std/<name>` from the file `<DIR>/<name>.stav`.
    #[arg(long, value_name = "DIR")]
    pub(crate) std: Option<PathBuf>,
}

/// The format `eval` prints the value in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Output {
    /// Pretty printed JSON.
    Json,
    /// TOML, which needs a table.
    Toml,
    /// YAML in block style.
    Yaml,
}

/// The arguments of `eval`.
#[derive(Debug, clap::Args)]
pub(crate) struct EvalArgs {
    #[command(flatten)]
    pub(crate) root: RootArgs,
    /// The format the value is printed in.
    #[arg(short, long, value_enum, default_value_t = Output::Json)]
    pub(crate) output: Output,
    /// Prints canonical JSON (RFC 8785) on one line instead.
    #[arg(long, conflicts_with = "output")]
    pub(crate) canonical: bool,
    /// Prints only the attribute at this path, written the way
    /// diagnostics print paths, for example `server.port` or
    /// `labels."app.tier"`. Keys other than ASCII letters, digits, `_`
    /// and `-` go in double quotes, with the escapes of a string literal.
    #[arg(long, value_name = "ATTR")]
    pub(crate) path: Option<AttrPath>,
    /// The number of evaluation steps after which evaluation stops.
    #[arg(long, value_name = "STEPS", default_value_t = Limits::default().steps)]
    pub(crate) fuel: u64,
}

/// Type checks the program and reports its diagnostics.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read or a diagnostic
/// cannot be written.
pub(crate) fn check(args: &RootArgs, emitter: &Emitter) -> io::Result<Status> {
    match checked(args, emitter)? {
        Some(checked) => {
            emitter.diagnostics(checked.warnings())?;
            Ok(Status::Success)
        }
        None => Ok(Status::Failure),
    }
}

/// Type checks and evaluates the program, and prints its value or the
/// value of one attribute on standard output.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read, a diagnostic
/// cannot be written, or standard output cannot be written.
pub(crate) fn eval(args: &EvalArgs, emitter: &Emitter) -> io::Result<Status> {
    let Some(checked) = checked(&args.root, emitter)? else {
        return Ok(Status::Failure);
    };
    emitter.diagnostics(checked.warnings())?;
    let limits = Limits {
        steps: args.fuel,
        ..Limits::default()
    };
    let rendered = checked
        .eval(&limits)
        .and_then(|evaluated| render(&evaluated, args));
    match rendered {
        Ok(text) => {
            io::stdout().lock().write_all(text.as_bytes())?;
            Ok(Status::Success)
        }
        Err(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            Ok(Status::Failure)
        }
    }
}

/// The arguments of `why`.
#[derive(Debug, clap::Args)]
pub(crate) struct WhyArgs {
    #[command(flatten)]
    pub(crate) root: RootArgs,
    /// The attribute to explain, written the way `eval --path` takes it.
    pub(crate) path: AttrPath,
    /// The number of evaluation steps after which evaluation stops.
    #[arg(long, value_name = "STEPS", default_value_t = Limits::default().steps)]
    pub(crate) fuel: u64,
}

/// Type checks and evaluates the program, and explains the attribute at a
/// path on standard output: its value, then every contribution to it with
/// its priority, whether it takes part in the value, and the `include`
/// statements it came through. A path that names nothing is an error.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read, a diagnostic
/// cannot be written, or standard output cannot be written.
pub(crate) fn why(args: &WhyArgs, emitter: &Emitter) -> io::Result<Status> {
    let Some(checked) = checked(&args.root, emitter)? else {
        return Ok(Status::Failure);
    };
    emitter.diagnostics(checked.warnings())?;
    let limits = Limits {
        steps: args.fuel,
        ..Limits::default()
    };
    let evaluated = match checked.eval(&limits) {
        Ok(evaluated) => evaluated,
        Err(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            return Ok(Status::Failure);
        }
    };
    let contributions = evaluated.contributions(&args.path);
    let value = evaluated.value_at(&args.path);
    if contributions.is_empty()
        && let Err(diagnostics) = &value
    {
        emitter.diagnostics(diagnostics)?;
        return Ok(Status::Failure);
    }
    if let Ok(value) = &value {
        writeln!(
            io::stdout().lock(),
            "{} = {}",
            args.path,
            value.to_canonical_json()
        )?;
    }
    let diagnostics = evaluated.diagnostics([]);
    emitter.why(&diagnostics, &contributions)?;
    Ok(Status::Success)
}

/// Loads and type checks the program, or reports why it does not check.
fn checked(args: &RootArgs, emitter: &Emitter) -> io::Result<Option<Checked>> {
    fs::metadata(&args.entry).map_err(|e| read_error(&args.entry, &e))?;
    let (import_root, entry) = match &args.root_dir {
        Some(dir) => (dir.clone(), entry_in(dir, &args.entry)?),
        None => (
            args.entry.parent().unwrap_or(Path::new("")).to_owned(),
            args.entry.clone(),
        ),
    };
    let host = Host::new(DiskLoader {
        std_dir: args.std.clone(),
    });
    let root = RootSpec::new(
        args.root.clone(),
        vec![entry],
        vec![ImportRoot::new(import_root)],
    );
    match stav::check(&host, &root) {
        Ok(checked) => Ok(Some(checked)),
        Err(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            Ok(None)
        }
    }
}

/// Returns the entry file as a path below the root directory `dir`, so
/// that the two compare by their real locations rather than by how they
/// were written. The file name of the entry is kept, so that the loader
/// still confines an entry that is a symbolic link. An entry outside `dir`
/// is returned unchanged, for the checker to report.
///
/// # Errors
///
/// Returns an error when `dir` does not exist or is not a directory.
fn entry_in(dir: &Path, entry: &Path) -> io::Result<PathBuf> {
    let real_dir = fs::canonicalize(dir).map_err(|e| read_error(dir, &e))?;
    if !real_dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            format!("`{}` is not a directory", dir.display()),
        ));
    }
    let (Some(parent), Some(name)) = (entry.parent(), entry.file_name()) else {
        return Ok(entry.to_owned());
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let real_parent = fs::canonicalize(parent).map_err(|e| read_error(parent, &e))?;
    Ok(match real_parent.strip_prefix(&real_dir) {
        Ok(rest) => dir.join(rest).join(name),
        Err(_) => entry.to_owned(),
    })
}

/// Returns the text `eval` prints: the value at the selected path in the
/// selected format.
fn render(evaluated: &Evaluated, args: &EvalArgs) -> Result<String, Diagnostics> {
    let path = args.path.clone().unwrap_or_default();
    if args.canonical {
        let mut text = evaluated.value_at(&path)?.to_canonical_json();
        text.push('\n');
        return Ok(text);
    }
    let format = match args.output {
        Output::Json => Format::Json,
        Output::Toml => Format::Toml,
        Output::Yaml => Format::Yaml,
    };
    evaluated.render_at(&path, format)
}
