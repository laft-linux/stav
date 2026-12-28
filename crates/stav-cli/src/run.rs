//! The `check`, `eval`, `call` and `why` commands: type checking and
//! evaluating a program read from disk.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use stav::{
    Arg, AttrPath, CallOptions, Checked, Diagnostic, Diagnostics, Evaluated, FileDiagnostic,
    Format, Host, ImportRoot, Limits, LoadError, LookupError, MAX_SOURCE_LEN, RootSpec, Span,
    Value,
};
use stav_lsp::interface;

use crate::entry::Entry;
use crate::report::Emitter;
use crate::source::parse_size;
use crate::watch::{self, Asked};
use crate::{Status, read_error};
use crate::{exchange, hosted};
use stav_caps::loader::relative_to_root;

/// The profile a root is checked under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum ProfileArg {
    /// Refuses recursion, so every program is total.
    Config,
    /// Allows recursion between named functions.
    Script,
}

impl From<ProfileArg> for stav::Profile {
    fn from(arg: ProfileArg) -> Self {
        match arg {
            ProfileArg::Config => Self::Config,
            ProfileArg::Script => Self::Script,
        }
    }
}

/// The arguments that select a program's files: its entry file, import
/// root, standard modules and profile.
#[derive(Debug, clap::Args)]
pub(crate) struct SourceArgs {
    /// The entry file.
    pub(crate) entry: PathBuf,
    /// The directory that imports, part files and path literals cannot
    /// leave. Defaults to the directory of the entry file.
    #[arg(long, value_name = "DIR")]
    pub(crate) root_dir: Option<PathBuf>,
    /// Serves the module `std/<name>` from the file `<DIR>/<name>.stav`.
    #[arg(long, value_name = "DIR")]
    pub(crate) std: Option<PathBuf>,
    /// The profile the root is checked under. `config` refuses recursion and
    /// `script` allows recursion between named functions and recursive types
    /// that stop at a value.
    #[arg(long, value_enum, default_value_t = ProfileArg::Config)]
    pub(crate) profile: ProfileArg,
}

/// The arguments that select a configuration root: a program's files and
/// the struct the entry file is a body of.
#[derive(Debug, clap::Args)]
pub(crate) struct RootArgs {
    #[command(flatten)]
    pub(crate) source: SourceArgs,
    /// The name of the root struct, declared in the entry file, whose body
    /// the entry file is.
    #[arg(long, value_name = "STRUCT", default_value = "Root")]
    pub(crate) root: String,
}

/// The arguments of `check`.
#[derive(Debug, clap::Args)]
pub(crate) struct CheckArgs {
    #[command(flatten)]
    pub(crate) root: RootArgs,
    /// Checks against the cached copy of a host interface that a URL names,
    /// without revalidating it.
    #[arg(long)]
    pub(crate) offline: bool,
    /// The largest source file that the program may have: a number of bytes,
    /// or a whole number of KiB, MiB or GiB, such as `16MiB`. The files of
    /// packages, the manifest, the lock and a host interface keep 4 MiB.
    #[arg(long, value_name = "SIZE", default_value = "4MiB", value_parser = parse_size)]
    pub(crate) max_source_size: usize,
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
    /// The largest source file that the program may have: a number of bytes,
    /// or a whole number of KiB, MiB or GiB, such as `16MiB`. The files of
    /// packages, the manifest, the lock and a host interface keep 4 MiB.
    #[arg(long, value_name = "SIZE", default_value = "4MiB", value_parser = parse_size)]
    pub(crate) max_source_size: usize,
    /// Evaluates again whenever a file changes that the program read or
    /// looked for, until an interrupt. Clears the terminal between two runs,
    /// so it needs one on standard output.
    #[arg(long)]
    pub(crate) watch: bool,
}

/// Type checks the program and reports its diagnostics. A program that names
/// a host interface is validated against it once it checks.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read or a diagnostic
/// cannot be written.
pub(crate) fn check(args: &CheckArgs, emitter: &Emitter) -> io::Result<Status> {
    let path = &args.root.source.entry;
    let root = args.root.source.root_dir.as_deref();
    let entry = if is_stdin(path) {
        Entry::stdin(args.max_source_size)?
    } else {
        if let Some(status) = check_document(path, root, emitter)? {
            return Ok(status);
        }
        Entry::read(path, args.max_source_size)?
    };
    if let Some(status) = hosted::check_interface(&entry, emitter)? {
        return Ok(status);
    }
    let checked = match hosted::named(&entry, emitter)? {
        Some(Ok(named)) => {
            return hosted::check(args, &entry, &named, emitter);
        }
        Some(Err(())) => return Ok(Status::Failure),
        None => match program(&args.root, &entry, emitter)? {
            Some((host, root)) => {
                check_with_fixes(host, root, entry.max_len, emitter, |_, _| true)?
            }
            None => None,
        },
    };
    Ok(match checked {
        Some(_) => Status::Success,
        None => Status::Failure,
    })
}

/// Returns whether `check` and `eval` read the entry `path` from standard
/// input.
pub(crate) fn is_stdin(path: &Path) -> bool {
    path.as_os_str() == "-"
}

/// Checks an entry that is a package directory or document, and returns
/// `None` for any other.
fn check_document(
    entry: &Path,
    root: Option<&Path>,
    emitter: &Emitter,
) -> io::Result<Option<Status>> {
    if entry.is_dir() {
        if let Some(manifest) = first_document(entry, &[stav::manifest::FILE_NAME, "stav.pkg"])?
            && let Some(status) = document_command(
                &manifest,
                root,
                DocumentAction::CheckPackage(entry),
                emitter,
            )?
        {
            return Ok(Some(status));
        }
        return Ok(None);
    }
    document_command(entry, root, DocumentAction::Check, emitter)
}

/// Returns the first stored document in order of preference, including dangling links.
fn first_document(dir: &Path, names: &[&str]) -> io::Result<Option<PathBuf>> {
    for name in names {
        let path = dir.join(name);
        if stav::packages::read_entry_metadata(&path, false)
            .map_err(|error| read_error(&path, &error))?
            .is_some()
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// How a command handles a package document after checking its location.
pub(crate) enum DocumentAction<'a> {
    /// Check the selected text against the package schema.
    Check,
    /// Check the manifest and any lock in the selected package directory.
    CheckPackage(&'a Path),
    /// Report that a package document cannot supply program source for this action.
    Refuse(&'static str),
}

/// Handles a package document before a command reads its entry as program source.
pub(crate) fn document_command(
    path: &Path,
    dir: Option<&Path>,
    action: DocumentAction<'_>,
    emitter: &Emitter,
) -> io::Result<Option<Status>> {
    if interface::is_host_file(path) {
        return host_file_command(path, &action, emitter).map(Some);
    }
    let Some(role) = crate::source::reserved_path(path).transpose() else {
        return Ok(None);
    };
    let resolved = if let Some(dir) = dir {
        let resolved = path.canonicalize();
        if !confined_document(
            dir,
            path,
            role.as_deref().ok(),
            resolved.as_deref().ok(),
            emitter,
        )? {
            return Ok(Some(Status::Failure));
        }
        Some(resolved)
    } else {
        None
    };
    let role = role?;
    if !crate::source::verify_document(path, &role, emitter)? {
        return Ok(Some(Status::Failure));
    }
    let resolved = resolved
        .transpose()
        .map_err(|error| read_error(path, &error))?;
    if let DocumentAction::Refuse(action) = action {
        emitter.document_refusal(
            path,
            if stav::lock::is_lock(&role) {
                "a package lock"
            } else {
                "a package manifest"
            },
            action,
        )?;
        return Ok(Some(Status::Usage));
    }
    let text = crate::source::read_file_as(resolved.as_deref().unwrap_or(path), path)?;
    let result = if stav::lock::is_lock(&role) {
        stav::lock::check(&path.display().to_string(), &text).map(|_| ())
    } else {
        let cache = crate::cache::Cache::discover()
            .ok()
            .map(|cache| cache.pkgs());
        stav::packages::check_manifest(path, &text, cache.as_deref()).map(|_| ())
    };
    let status = match result {
        Ok(_) => Status::Success,
        Err(errors) => {
            emitter.diagnostics(&errors)?;
            Status::Failure
        }
    };
    if let DocumentAction::CheckPackage(package) = action
        && let Some(lock) = first_document(
            package,
            &[stav::lock::FILE_NAME, stav::lock::LEGACY_FILE_NAME],
        )?
        && let Some(lock_status) = document_command(&lock, dir, DocumentAction::Check, emitter)?
    {
        return Ok(Some(status.max(lock_status)));
    }
    Ok(Some(status))
}

/// Handles a `stav.host.stav`, which names the interface of other files.
fn host_file_command(
    path: &Path,
    action: &DocumentAction<'_>,
    emitter: &Emitter,
) -> io::Result<Status> {
    if let DocumentAction::Refuse(action) = action {
        emitter.document_refusal(path, "a host file", action)?;
        return Ok(Status::Usage);
    }
    let text = crate::source::read_file(path)?;
    let Err(error) = interface::check_host_file(path, &text) else {
        return Ok(Status::Success);
    };
    emitter.source(&path.display().to_string(), &text, &[*error])?;
    Ok(Status::Failure)
}

/// Checks the requested entry, the path supplying its role and the final file.
fn confined_document(
    dir: &Path,
    path: &Path,
    role: Option<&Path>,
    resolved: Option<&Path>,
    emitter: &Emitter,
) -> io::Result<bool> {
    let root = canonical_root(dir)?;
    let (root_name, root_links) = absolute_spelling(dir)?;
    let check = || -> Result<(), LoadError> {
        // An unresolved chain can still have passed through a legacy package document.
        let legacy = if role.is_none() {
            crate::source::legacy_link(path)
        } else {
            None
        };
        for entry in
            std::iter::once(path).chain(role.or(legacy.as_deref()).filter(|role| *role != path))
        {
            let (requested, links) =
                absolute_spelling(entry).map_err(|error| LoadError::Other(error.to_string()))?;
            // Parent steps shared with the explicit root are part of its spelling.
            let shared = links
                .iter()
                .zip(&root_links)
                .take_while(|(a, b)| relative_to_root(a, b).is_ok_and(|p| p.as_os_str().is_empty()))
                .count();
            for name in links[shared..].iter().chain([&requested]) {
                match relative_to_root(name, &root_name) {
                    Err(LoadError::OutsideRoot) => relative_to_root(name, &root)?,
                    result => result?,
                };
            }
            match entry_location(entry) {
                Ok(location) => {
                    relative_to_root(&location, &root)?;
                }
                // A failed target lookup is reported with its role-specific context.
                Err(_) if resolved.is_none() => {}
                Err((_, error)) => return Err(LoadError::Other(error.to_string())),
            }
        }
        if let Some(real) = resolved {
            relative_to_root(real, &root)?;
        }
        Ok(())
    };
    if let Err(error) = check() {
        let span = Span { start: 0, end: 0 };
        let diagnostic = match error {
            LoadError::Other(message) => Diagnostic::error(
                "E0701",
                span,
                format!("cannot read `{}`: {message}", path.display()),
            ),
            _ => Diagnostic::error(
                "E0702",
                span,
                format!("entry file `{}` is outside its import root", path.display()),
            )
            .with_help("choose a root directory that contains the entry and its target"),
        };
        emitter.diagnostic(&diagnostic)?;
        return Ok(false);
    }
    Ok(true)
}

/// Removes parent steps, retaining the names of links crossed by those steps
/// so a directory link outside the root cannot serve as an entry into it.
fn absolute_spelling(path: &Path) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    let mut result = PathBuf::new();
    let mut links = Vec::new();
    for part in std::path::absolute(path)?.components() {
        if part == std::path::Component::ParentDir {
            if result.is_symlink() {
                let target = fs::canonicalize(&result).map_err(|e| read_error(path, &e))?;
                links.push(std::mem::replace(&mut result, target));
            }
            result.pop();
        } else {
            result.push(part);
        }
    }
    Ok((result, links))
}

/// Type checks and evaluates the program, once or with `--watch` after each
/// change, and prints its value or the value of one attribute on standard
/// output.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read, a diagnostic
/// cannot be written, or standard output cannot be written.
pub(crate) fn eval(args: &EvalArgs, emitter: &Emitter) -> io::Result<Status> {
    if args.watch {
        watch::run(args, emitter)
    } else {
        eval_once(args, emitter, &Asked::default(), true)
    }
}

/// Does what [`eval`] does without `--watch`, and adds the paths that the
/// program asks for to `asked`. When it is the `last` work of the process, the
/// program and its value are left to the end of the process, which frees them
/// all at once.
///
/// # Errors
///
/// Returns the errors of [`eval`].
pub(crate) fn eval_once(
    args: &EvalArgs,
    emitter: &Emitter,
    asked: &Asked,
    last: bool,
) -> io::Result<Status> {
    let source = &args.root.source;
    let stdin = is_stdin(&source.entry);
    let entry = match hosted::evaluable(source, stdin, args.max_source_size, asked, emitter)? {
        Ok(entry) => entry,
        Err(status) => return Ok(status),
    };
    let Some(checked) = checked_within(&args.root, &entry, emitter)? else {
        return Ok(Status::Failure);
    };
    emitter.diagnostics(checked.warnings())?;
    let mut limits = Limits::default();
    limits.steps = args.fuel;
    let mut opts = CallOptions::from(&limits);
    opts.without_origins = true;
    let rendered = checked.eval(opts).and_then(|evaluated| {
        let text = render(&evaluated, args);
        if last {
            std::mem::forget(evaluated);
        }
        // Only this error names the place that an attribute came from.
        text.or_else(|_| render(&checked.eval(&limits)?, args))
    });
    if last {
        std::mem::forget(checked);
    }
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

/// The default step limit of a call.
const CALL_STEPS: u64 = 10_000_000;

/// The arguments of `call`.
#[derive(Debug, clap::Args)]
pub(crate) struct CallArgs {
    #[command(flatten)]
    pub(crate) source: SourceArgs,
    /// The address of the function: `decide` for a top-level function of the
    /// entry file, or `rules.decide` for a function of a module reached
    /// through an import alias.
    pub(crate) function: String,
    /// A JSON file holding an array with one element per parameter, or `-`
    /// for standard input. Without it the function takes no parameter.
    #[arg(long, value_name = "FILE")]
    pub(crate) args: Option<PathBuf>,
    /// The format the result is printed in.
    #[arg(short, long, value_enum, default_value_t = Output::Json)]
    pub(crate) output: Output,
    /// The number of evaluation steps after which the call stops.
    #[arg(long, value_name = "STEPS", default_value_t = CALL_STEPS)]
    pub(crate) fuel: u64,
    /// The total size in bytes of the values the call builds.
    #[arg(long, value_name = "BYTES", default_value_t = Limits::default().value_bytes)]
    pub(crate) memory: u64,
    /// The number of milliseconds after which the call stops.
    #[arg(long, value_name = "MILLIS")]
    pub(crate) wall_time: Option<u64>,
    /// A JSON file holding the canned responses of a `fetch` exchange: an
    /// array of rounds, each an array of responses, one per request, written
    /// as the canonical JSON of a variant with its fields. The replies the
    /// call returns are followed until a `done`, and its result is printed.
    #[arg(long, value_name = "FILE")]
    pub(crate) fixture: Option<PathBuf>,
}

/// Type checks a library root, calls a function of it with the arguments
/// from a JSON file, and prints the result on standard output.
///
/// # Errors
///
/// Returns an error when the entry file, the arguments or the fixture cannot
/// be read, a diagnostic cannot be written, or standard output cannot be
/// written.
pub(crate) fn call(args: &CallArgs, emitter: &Emitter) -> io::Result<Status> {
    let entry = match hosted::evaluable(
        &args.source,
        false,
        MAX_SOURCE_LEN,
        &Asked::default(),
        emitter,
    )? {
        Ok(entry) => entry,
        Err(status) => return Ok(status),
    };
    let Some(checked) = checked_library(&args.source, &entry, emitter)? else {
        return Ok(Status::Failure);
    };
    emitter.diagnostics(checked.warnings())?;
    let values = match read_arguments(args.args.as_deref()) {
        Ok(values) => values,
        Err(ArgumentsError::Read(error)) => return Err(error),
        Err(ArgumentsError::Value { at, reason }) => {
            let message = if at.is_empty() {
                format!("an argument cannot be read: {reason}")
            } else {
                format!("the argument at `{at}` cannot be read: {reason}")
            };
            emitter.diagnostics(&checked.diagnostics([FileDiagnostic {
                file: None,
                diagnostic: Diagnostic::error("E0824", Span { start: 0, end: 0 }, message),
            }]))?;
            return Ok(Status::Failure);
        }
    };
    let mut limits = Limits::default();
    limits.steps = args.fuel;
    limits.value_bytes = args.memory;
    let program = match checked.prepare(&limits) {
        Ok(program) => program,
        Err(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            return Ok(Status::Failure);
        }
    };
    let arguments = values.into_iter().map(Arg::Value).collect();
    let mut fixture = exchange::Fixture::read(args.fixture.as_deref())?;
    let mut opts = CallOptions::default();
    opts.limits = limits;
    opts.deadline = args
        .wall_time
        .map(|millis| Instant::now() + Duration::from_millis(millis));
    let value = match exchange::run(
        &program,
        &args.function,
        arguments,
        &opts,
        fixture.as_mut(),
        emitter,
    )? {
        exchange::Step::Done(value) => value,
        exchange::Step::Failed => return Ok(Status::Failure),
    };
    let format = format_of(args.output);
    match value.render(format) {
        Ok(text) => {
            io::stdout().lock().write_all(text.as_bytes())?;
            Ok(Status::Success)
        }
        Err(error) => {
            writeln!(
                io::stderr().lock(),
                "error: cannot render the result as {format}: {error}"
            )?;
            Ok(Status::Failure)
        }
    }
}

/// Writes why a function could not be looked up. The expected signature of
/// a call has one dynamic parameter per argument, so a mismatch can only be
/// the number of arguments.
pub(crate) fn report_lookup(error: &LookupError, arguments: usize) -> io::Result<()> {
    let stderr = io::stderr();
    let mut stderr = stderr.lock();
    match error {
        LookupError::Mismatch { found, .. } => writeln!(
            stderr,
            "error: the function is `{found}`, but the call has {arguments} {}",
            if arguments == 1 {
                "argument"
            } else {
                "arguments"
            }
        ),
        LookupError::NotFound { address } => {
            writeln!(stderr, "error: there is no function `{address}`")
        }
        _ => writeln!(stderr, "error: {error}"),
    }
}

/// Returns the output format of a value.
pub(crate) fn format_of(output: Output) -> Format {
    match output {
        Output::Json => Format::Json,
        Output::Toml => Format::Toml,
        Output::Yaml => Format::Yaml,
    }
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
    let entry = match hosted::evaluable(
        &args.root.source,
        false,
        MAX_SOURCE_LEN,
        &Asked::default(),
        emitter,
    )? {
        Ok(entry) => entry,
        Err(status) => return Ok(status),
    };
    let Some(checked) = checked(&args.root, &entry, emitter)? else {
        return Ok(Status::Failure);
    };
    emitter.diagnostics(checked.warnings())?;
    let mut limits = Limits::default();
    limits.steps = args.fuel;
    let evaluated = match checked.eval(&limits) {
        Ok(evaluated) => evaluated,
        Err(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            return Ok(Status::Failure);
        }
    };
    let contributions = evaluated.contributions(&args.path);
    match evaluated.render_canonical_at(&args.path) {
        Ok(text) => writeln!(io::stdout().lock(), "{} = {text}", args.path)?,
        // Hidden fields and deleted entries still have contributions to explain.
        Err(_) if !contributions.is_empty() && evaluated.value_at(&args.path).is_err() => {}
        Err(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            return Ok(Status::Failure);
        }
    }
    let diagnostics = evaluated.diagnostics([]);
    emitter.why(&diagnostics, &contributions)?;
    Ok(Status::Success)
}

/// Loads and type checks a configuration root, or reports why it does not
/// check.
fn checked(args: &RootArgs, entry: &Entry, emitter: &Emitter) -> io::Result<Option<Checked>> {
    match program(args, entry, emitter)? {
        Some((host, root)) => check_root(&host, root, emitter),
        None => Ok(None),
    }
}

/// Does what [`checked`] does for a command with `--max-source-size`.
fn checked_within(
    args: &RootArgs,
    entry: &Entry,
    emitter: &Emitter,
) -> io::Result<Option<Checked>> {
    match program(args, entry, emitter)? {
        Some((host, root)) => check_root_within(host, root, entry.max_len, emitter),
        None => Ok(None),
    }
}

/// Returns the host and the root of a configuration root, or `None` after
/// reporting why its packages cannot be used.
pub(crate) fn program(
    args: &RootArgs,
    entry: &Entry,
    emitter: &Emitter,
) -> io::Result<Option<(Host, RootSpec)>> {
    let (path, import_root) = source_of(&args.source, entry)?;
    let host = host_of(&args.source, entry, &path);
    let mut root = RootSpec::new(
        args.root.clone(),
        Vec::new(),
        vec![ImportRoot::new(&import_root)],
    );
    entry.add_to(&mut root, path);
    root.profile = args.source.profile.into();
    if !enable_packages(&mut root, &import_root, &entry.asked, emitter)? {
        return Ok(None);
    }
    Ok(Some((host, root)))
}

/// Loads and type checks a library root, or reports why it does not check.
fn checked_library(
    args: &SourceArgs,
    entry: &Entry,
    emitter: &Emitter,
) -> io::Result<Option<Checked>> {
    let (path, import_root) = source_of(args, entry)?;
    let host = host_of(args, entry, &path);
    let mut root = RootSpec::library(vec![path], vec![ImportRoot::new(&import_root)]);
    root.profile = args.profile.into();
    if !enable_packages(&mut root, &import_root, &entry.asked, emitter)? {
        return Ok(None);
    }
    check_root(&host, root, emitter)
}

/// Enables the packages of a root whose import root holds `stav.pkg.stav`, or
/// reports why they cannot be used.
pub(crate) fn enable_packages(
    root: &mut RootSpec,
    dir: &Path,
    asked: &Asked,
    emitter: &Emitter,
) -> io::Result<bool> {
    use crate::cache::{PackagesError, packages};
    use stav::PackageError;
    match packages(dir, asked) {
        Ok(packages) => {
            root.packages = packages;
            Ok(true)
        }
        Err(PackagesError::Package(PackageError::Manifest(diagnostics))) => {
            emitter.diagnostics(&diagnostics)?;
            Ok(false)
        }
        Err(PackagesError::Package(PackageError::Lock(diagnostic))) => {
            emitter.diagnostic(&diagnostic)?;
            Ok(false)
        }
        Err(PackagesError::Package(PackageError::Io { path, error })) => {
            Err(read_error(&path, &error))
        }
        Err(PackagesError::Cache(message)) => {
            let _ = writeln!(io::stderr().lock(), "error: {message}");
            Ok(false)
        }
    }
}

/// Returns the entry file as the loader sees it, and the directory that
/// confines it.
///
/// # Errors
///
/// Returns an error when the root directory cannot be read.
pub(crate) fn source_of(args: &SourceArgs, entry: &Entry) -> io::Result<(PathBuf, PathBuf)> {
    let path = &entry.path;
    Ok(match &args.root_dir {
        Some(dir) => (entry_in(dir, path)?, dir.clone()),
        None => (
            path.clone(),
            path.parent().unwrap_or(Path::new("")).to_owned(),
        ),
    })
}

/// Returns the host that serves the entry, which the root names `path`, and
/// the program's standard modules.
fn host_of(args: &SourceArgs, entry: &Entry, path: &Path) -> Host {
    Host::new(entry.loader(path, args.std.clone()))
}

/// Does what [`check_root`] does under the limit of `--max-source-size`.
pub(crate) fn check_root_within(
    mut host: Host,
    root: RootSpec,
    max_source_size: usize,
    emitter: &Emitter,
) -> io::Result<Option<Checked>> {
    host.max_source_len = max_source_size;
    check_root(&host, root, &emitter.with_size_option())
}

/// Type checks the program at `root` for `stav check`, under the limit of
/// `--max-source-size`. Reports its errors, or the warnings that `shown`
/// selects, with their fixes when the diagnostics are for programs.
pub(crate) fn check_with_fixes(
    mut host: Host,
    mut root: RootSpec,
    max_source_size: usize,
    emitter: &Emitter,
    shown: impl Fn(&Checked, &FileDiagnostic) -> bool,
) -> io::Result<Option<Checked>> {
    let emitter = &emitter.with_size_option();
    let checked = if emitter.is_json() {
        host.max_source_len = max_source_size;
        store_entries(&mut root);
        // Fixes are found from the analysis of a program with errors too.
        let checked = stav::analyze(&host, &root);
        if checked.errors().is_some() {
            emitter.checked(&checked, |_| true)?;
            return Ok(None);
        }
        checked
    } else {
        match check_root_within(host, root, max_source_size, emitter)? {
            Some(checked) => checked,
            None => return Ok(None),
        }
    };
    emitter.checked(&checked, |item| shown(&checked, item))?;
    Ok(Some(checked))
}

/// Type checks the program at `root` and reports its errors.
pub(crate) fn check_root(
    host: &Host,
    mut root: RootSpec,
    emitter: &Emitter,
) -> io::Result<Option<Checked>> {
    store_entries(&mut root);
    match stav::check(host, &root) {
        Ok(checked) => Ok(Some(checked)),
        Err(diagnostics) => {
            emitter.diagnostics(&diagnostics)?;
            Ok(None)
        }
    }
}

/// Lets the loader find each entry of `root` under its stored name, while
/// diagnostics keep the name it was given.
fn store_entries(root: &mut RootSpec) {
    for entry in &mut root.entries {
        let stored = stored_entry(entry);
        if stored != *entry {
            root.entry_display_paths
                .insert(stored.clone(), entry.clone());
            *entry = stored;
        }
    }
}

/// Returns the path that the checker loads for the entry `path`: the stored
/// spelling of a name that is reserved for a package document.
pub(crate) fn stored_entry(path: &Path) -> PathBuf {
    let path = path.to_owned();
    match path.file_name().and_then(|name| name.to_str()) {
        Some(
            stav::manifest::FILE_NAME
            | "stav.pkg"
            | stav::lock::FILE_NAME
            | stav::lock::LEGACY_FILE_NAME,
        ) => stav::packages::reserved_spelling(path),
        _ => path,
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
    let real_dir = canonical_root(dir)?;
    if entry.file_name().is_none() {
        return Ok(entry.to_owned());
    }
    let location = entry_location(entry).map_err(|(path, error)| read_error(path, &error))?;
    Ok(match location.strip_prefix(real_dir) {
        Ok(rest) if !rest.as_os_str().is_empty() => dir.join(rest),
        _ => entry.to_owned(),
    })
}

fn canonical_root(dir: &Path) -> io::Result<PathBuf> {
    let real_dir = fs::canonicalize(dir).map_err(|e| read_error(dir, &e))?;
    if !real_dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            format!("`{}` is not a directory", dir.display()),
        ));
    }
    Ok(real_dir)
}

/// Resolves the parent directory while retaining a final symlink as the requested entry.
fn entry_location(entry: &Path) -> Result<PathBuf, (&Path, io::Error)> {
    let (Some(parent), Some(name)) = (entry.parent(), entry.file_name()) else {
        return fs::canonicalize(entry).map_err(|e| (entry, e));
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let real_parent = fs::canonicalize(parent).map_err(|e| (parent, e))?;
    Ok(real_parent.join(name))
}

/// Returns the text `eval` prints: the value at the selected path in the
/// selected format.
fn render(evaluated: &Evaluated, args: &EvalArgs) -> Result<String, Diagnostics> {
    let path = args.path.clone().unwrap_or_default();
    if args.canonical {
        let mut text = evaluated.render_canonical_at(&path)?;
        text.push('\n');
        return Ok(text);
    }
    evaluated.render_at(&path, format_of(args.output))
}

/// Why the arguments of a call could not be read.
enum ArgumentsError {
    /// The file or stream cannot be read, or does not hold JSON.
    Read(io::Error),
    /// An element cannot be a value of the program.
    Value {
        /// The path of the element inside the arguments.
        at: String,
        /// Why the element cannot be a value.
        reason: String,
    },
}

/// Returns the arguments a call takes, read from the JSON file at `path`,
/// or from standard input for `-`, or none when `path` is `None`.
///
/// # Errors
///
/// Returns [`ArgumentsError::Read`] when the file or standard input cannot
/// be read or does not hold a JSON array, and [`ArgumentsError::Value`] when
/// an element cannot be a value of the program, such as an integer beyond
/// the range of `Int`.
fn read_arguments(path: Option<&Path>) -> Result<Vec<Value>, ArgumentsError> {
    let Some(path) = path else {
        return Ok(Vec::new());
    };
    let (name, text) = if path == Path::new("-") {
        let mut text = String::new();
        io::stdin()
            .lock()
            .read_to_string(&mut text)
            .map_err(|e| ArgumentsError::Read(read_error(Path::new("standard input"), &e)))?;
        ("`standard input`".to_owned(), text)
    } else {
        let text =
            fs::read_to_string(path).map_err(|e| ArgumentsError::Read(read_error(path, &e)))?;
        (format!("`{}`", path.display()), text)
    };
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        ArgumentsError::Read(invalid_arguments(&name, &format!("it is not JSON: {e}")))
    })?;
    let serde_json::Value::Array(items) = json else {
        return Err(ArgumentsError::Read(invalid_arguments(
            &name,
            "it is not a JSON array",
        )));
    };
    let mut path = Vec::new();
    let mut values = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        path.push(index.to_string());
        match value_of(item, &mut path) {
            Ok(value) => {
                path.pop();
                values.push(value);
            }
            Err(reason) => {
                return Err(ArgumentsError::Value {
                    at: AttrPath::new(path).to_string(),
                    reason,
                });
            }
        }
    }
    Ok(values)
}

/// Returns an error that says `name` does not hold arguments and why.
fn invalid_arguments(name: &str, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("cannot read arguments from {name}: {reason}"),
    )
}

/// Converts a JSON element to the value model, as its JSON rendering reads:
/// a number is an `Int` when it fits one, a `Float` when it does not fit an
/// `Int` but is not an integer, and a reason otherwise, and an object is a
/// map.
pub(crate) fn value_of(json: &serde_json::Value, path: &mut Vec<String>) -> Result<Value, String> {
    match json {
        serde_json::Value::Null => Ok(Value::None),
        serde_json::Value::Bool(value) => Ok(Value::Bool(*value)),
        serde_json::Value::Number(number) => match number.as_i64() {
            Some(value) => Ok(Value::Int(value)),
            None if number.is_u64() => Err(format!(
                "the integer `{number}` is beyond the range of `Int`"
            )),
            None => number
                .as_f64()
                .map(Value::Float)
                .ok_or_else(|| format!("the number `{number}` cannot be a value")),
        },
        serde_json::Value::String(text) => Ok(Value::Str(text.clone())),
        serde_json::Value::Array(items) => {
            let mut values = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                path.push(index.to_string());
                // The segment stays in `path` when the element does not fit,
                // so the caller reports where it stands.
                let value = value_of(item, path)?;
                path.pop();
                values.push(value);
            }
            Ok(Value::List(values))
        }
        serde_json::Value::Object(entries) => {
            let mut entries: Vec<_> = entries.iter().collect();
            entries.sort_by_key(|(key, _)| *key);
            let mut fields = Vec::with_capacity(entries.len());
            for (key, item) in entries {
                path.push(key.clone());
                let value = value_of(item, path)?;
                path.pop();
                fields.push((key.clone(), value));
            }
            Ok(Value::Map(fields))
        }
    }
}
