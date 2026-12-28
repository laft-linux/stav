//! The `stav` command: formats, type checks and evaluates Stav programs.
//!
//! The exit status is 0 on success, 1 when a diagnostic is an error, or
//! when `fmt --check` finds a file that would change, 2 on a usage error and
//! 3 when a file or a stream cannot be read or written outside of
//! diagnostics, which includes an arguments or fixture file the command
//! cannot use.

#![forbid(unsafe_code)]

mod cache;
mod entry;
mod excerpt;
mod exchange;
mod fetch;
mod fix;
mod fmt;
mod hosted;
mod import;
mod init;
mod repl;
mod report;
mod run;
mod source;
mod watch;

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use crate::report::{Color, Emitter, MessageFormat};

/// With the allocator of musl a file of one megabyte takes twice as long. This
/// one takes a seventh more memory for it.
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// Formats, type checks and evaluates Stav programs.
#[derive(Debug, Parser)]
#[command(name = "stav", version = env!("STAV_VERSION"))]
struct Cli {
    /// How diagnostics are written to standard error.
    #[arg(long, global = true, value_enum, default_value_t = MessageFormat::Human)]
    message_format: MessageFormat,
    /// When diagnostics are colored.
    #[arg(long, global = true, value_enum, default_value_t = Color::Auto)]
    color: Color,
    /// How many errors are shown in the human format, or 0 for all of them.
    #[arg(long, global = true, value_name = "N", default_value_t = 20)]
    max_errors: usize,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
#[command(defer = true)]
enum Command {
    /// Writes a first program as `app.stav` and prints the command that
    /// evaluates it.
    Init(init::InitArgs),
    /// Prints a program with inferred types that holds the data of a JSON,
    /// TOML or YAML document.
    ///
    /// The program is a starting point to correct and to refine. It is printed
    /// only when it evaluates to the data of the document. Comments of a
    /// document are not kept.
    Import(import::ImportArgs),
    /// Formats files in place.
    Fmt {
        /// Lists the files that would change instead of changing them.
        #[arg(long)]
        check: bool,
        /// The largest source file to format: a number of bytes, or a whole
        /// number of KiB, MiB or GiB, such as `16MiB`. A package manifest and
        /// a lock keep 4 MiB.
        #[arg(long, value_name = "SIZE", default_value = "4MiB", value_parser = source::parse_size)]
        max_source_size: usize,
        /// The files to format. A directory stands for every `.stav` file
        /// below it, skipping entries whose names start with a dot and
        /// symbolic links, and `-` for standard input.
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<PathBuf>,
    },
    /// Checks a program, a package manifest or a package lock.
    ///
    /// A program that names a host interface is also validated, which finds the
    /// evaluation errors that the application cannot avoid.
    ///
    /// Checking a package directory validates `stav.pkg.stav` and any existing
    /// `stav.lock.stav` without fetching dependencies. Select either file to check it alone.
    ///
    /// With `-` as the entry, the program is read from standard input.
    Check(run::CheckArgs),
    /// Type checks and evaluates a program, and prints its value.
    ///
    /// With `-` as the entry, the program is read from standard input.
    Eval(run::EvalArgs),
    /// Calls a function of a library root and prints its result.
    Call(run::CallArgs),
    /// Explains the value of an attribute: every contribution to it, with
    /// its priority and where it was written.
    Why(run::WhyArgs),
    /// Moves a file and the other files of its program inside its import
    /// root to a newer edition, and proves that the value stays the same.
    Fix(fix::FixArgs),
    /// Resolves the manifest's dependencies and writes `stav.lock.stav`.
    ///
    /// Converts a legacy `stav.lock` from JSON and preserves its pins.
    Fetch(fetch::FetchArgs),
    /// Reads declarations and expressions one at a time and prints
    /// the value of each expression.
    Repl(repl::ReplArgs),
    /// Runs the language server on standard input and output, for an
    /// editor to start.
    Lsp(LspArgs),
    /// Prints the explanation of a diagnostic code, with an example and
    /// its fix.
    Explain {
        /// The code, such as E0501 or W0302.
        code: String,
    },
}

/// How a command ended, ordered from best to worst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Status {
    /// Everything succeeded.
    Success,
    /// A diagnostic is an error, or a file would change.
    Failure,
    /// The command cannot do what it was asked, such as evaluating a file
    /// that names a host interface.
    Usage,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let emitter = Emitter::new(cli.message_format, cli.color, cli.max_errors);
    let result = match &cli.command {
        Command::Fmt {
            check,
            max_source_size,
            paths,
        } => fmt::run(paths, *check, *max_source_size, &emitter),
        Command::Init(args) => init::run(args),
        Command::Import(args) => import::run(args, &emitter),
        Command::Check(args) => run::check(args, &emitter),
        Command::Eval(args) => run::eval(args, &emitter),
        Command::Call(args) => run::call(args, &emitter),
        Command::Why(args) => run::why(args, &emitter),
        Command::Fix(args) => fix::run(args, &emitter),
        Command::Repl(args) => repl::run(args, &emitter),
        Command::Fetch(args) => fetch::run(args, &emitter),
        Command::Lsp(args) => return lsp(args),
        Command::Explain { code } => return explain(code),
    };
    match result.and_then(|status| emitter.finish().map(|()| status)) {
        Ok(Status::Success) => ExitCode::SUCCESS,
        Ok(Status::Failure) => ExitCode::from(1),
        Ok(Status::Usage) => ExitCode::from(2),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => ExitCode::from(3),
        Err(error) => {
            // Standard error may be closed as well, and nothing else is
            // left to report the failure on.
            let _ = writeln!(io::stderr().lock(), "error: {error}");
            let _ = emitter.finish();
            ExitCode::from(3)
        }
    }
}

/// Prints the explanation of `code`. An unknown code is a usage error.
fn explain(code: &str) -> ExitCode {
    let Some(text) = stav::explain(code) else {
        let _ = writeln!(
            io::stderr().lock(),
            "error: `{code}` is not a Stav diagnostic code"
        );
        return ExitCode::from(2);
    };
    match io::stdout().lock().write_all(text.as_bytes()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(3),
    }
}

/// Returns an error that says `path` cannot be read and why.
fn read_error(path: &Path, error: &io::Error) -> io::Error {
    io_error("read", path, error)
}

/// Returns an error that says `verb` failed on `path` and why, in words
/// that do not depend on the operating system.
fn io_error(verb: &str, path: &Path, error: &io::Error) -> io::Error {
    let reason = match error.kind() {
        io::ErrorKind::NotFound => "no such file or directory".to_owned(),
        io::ErrorKind::Other => error.to_string(),
        kind => kind.to_string(),
    };
    io::Error::new(
        error.kind(),
        format!("cannot {verb} `{}`: {reason}", path.display()),
    )
}

/// The options of `stav lsp`.
#[derive(Debug, clap::Args)]
struct LspArgs {
    /// The directory that serves `std/<name>` from `<name>.stav`.
    #[arg(long, value_name = "DIR")]
    std: Option<std::path::PathBuf>,
    /// The profile every document is checked under.
    #[arg(long, value_enum, default_value = "config")]
    profile: run::ProfileArg,
    /// Never downloads a host interface, and checks only against the
    /// copies that are cached.
    #[arg(long)]
    offline: bool,
}

/// Serves an editor until it exits. The status is 0 when the editor shut
/// the server down before exiting and 1 otherwise, as the protocol asks.
fn lsp(args: &LspArgs) -> ExitCode {
    let served = args
        .std
        .as_deref()
        .map(std::path::absolute)
        .transpose()
        .and_then(|std_dir| {
            let options = stav_lsp::Options {
                std_dir,
                profile: args.profile.into(),
                offline: args.offline,
                ..stav_lsp::Options::default()
            };
            stav_lsp::run(io::BufReader::new(io::stdin()), io::stdout(), options)
        });
    match served {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "error: {error}");
            ExitCode::from(3)
        }
    }
}
