//! `stav repl`: a session over a program typed a line at a time.
//!
//! The session is a file the command owns. Its text is the declarations that
//! checked, in the order they were typed, and it is read from disk for no
//! other name. An expression is checked and evaluated as a binding of that
//! file plus a root struct whose one data field reads it, so its type is
//! inferred as it is in a file.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use stav::ast::{Item, Stmt};
use stav::{Checked, Host, ImportRoot, Limits, LoadError, Loader, RelPath, RootSpec, Value};

use crate::Status;
use crate::report::Emitter;
use crate::run::{Output, ProfileArg, enable_packages, format_of};
use crate::source::SourceError;
use crate::watch::Asked;

/// The name of the file the session is.
const SESSION: &str = "repl.stav";

/// The struct the repl adds to read a value.
const RESULT: &str = "struct Repl { result: Data = __repl }";

/// What every accepted declaration has to leave intact: the struct the
/// repl reads a value through, and the binding an expression writes.
const ACCEPT: &str = "let __repl = 0\nstruct Repl { result: Data = __repl }\n";

/// The words a line may start with and be a declaration.
const DECLARATIONS: [&str; 5] = ["struct", "type", "fn", "import", "let"];

/// The commands a line may start with a colon and be.
const HELP: &str = "  <declaration>  struct, type, fn, import or let, kept for later lines\n  <expression>   checked and evaluated, and its value printed\n  # comment      a line whose first character is `#` is skipped\n  :help          this list\n  :load <path>   adds the text of a file to the session, under the root directory\n  :quit          ends the session, as the end of the input does\n  :reset         forgets every declaration\n  :show          prints the session";

/// The arguments of `repl`.
#[derive(Debug, clap::Args)]
pub(crate) struct ReplArgs {
    /// The directory that imports and includes cannot leave, and whose
    /// `stav.pkg.stav` enables its packages. Defaults to the current directory.
    #[arg(long, value_name = "DIR")]
    pub(crate) root_dir: Option<PathBuf>,
    /// Serves the module `std/<name>` from the file `<DIR>/<name>.stav`.
    #[arg(long, value_name = "DIR")]
    pub(crate) std: Option<PathBuf>,
    /// The profile the session is checked under. `script` allows recursion
    /// between named functions, which is what a session is for.
    #[arg(long, value_enum, default_value_t = ProfileArg::Script)]
    pub(crate) profile: ProfileArg,
    /// The format the printed values are written in.
    #[arg(short, long, value_enum, default_value_t = Output::Json)]
    pub(crate) output: Output,
    /// The number of evaluation steps each line gets.
    #[arg(long, value_name = "STEPS", default_value_t = Limits::default().steps)]
    pub(crate) fuel: u64,
    /// The total size in bytes of the values each line builds.
    #[arg(long, value_name = "BYTES", default_value_t = Limits::default().value_bytes)]
    pub(crate) memory: u64,
}

/// Runs the session, reading one construct per line from standard input.
///
/// # Errors
///
/// Returns an error when the root directory or a loaded file cannot be read,
/// a diagnostic cannot be written, or standard output cannot be written.
pub(crate) fn run(args: &ReplArgs, emitter: &Emitter) -> io::Result<Status> {
    let root_dir = match &args.root_dir {
        Some(dir) => dir.clone(),
        None => PathBuf::from("."),
    };
    if !root_dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            format!("`{}` is not a directory", root_dir.display()),
        ));
    }
    let mut session = Session {
        chunks: Vec::new(),
        dir: root_dir,
        explicit_root: args.root_dir.clone(),
        profile: args.profile,
        limits: {
            let mut limits = Limits::default();
            limits.steps = args.fuel;
            limits.value_bytes = args.memory;
            limits
        },
        std_dir: args.std.clone(),
        output: args.output,
        failed: false,
    };
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    if interactive {
        writeln!(
            io::stdout().lock(),
            "stav repl, one construct per line, :help lists the commands"
        )?;
    }
    let stdin = io::stdin();
    let mut input = stdin.lock();
    loop {
        if interactive {
            io::stdout().lock().write_all(b"stav> ")?;
            io::stdout().lock().flush()?;
        }
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim_end();
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let flow = session.line(line, emitter)?;
        emitter.finish()?;
        if flow == Flow::Quit {
            break;
        }
    }
    if interactive {
        writeln!(io::stdout().lock())?;
    }
    Ok(if session.failed {
        Status::Failure
    } else {
        Status::Success
    })
}

/// The result of checking a candidate session.
enum Candidate {
    /// The candidate checks.
    Checked(Box<Checked>),
    /// Something the line cannot change has been reported.
    Reported,
    /// The candidate does not check, and the caller reports why.
    Rejected(stav::Diagnostics),
}

/// What a line asked the session to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    /// Read the next line.
    Continue,
    /// End the session.
    Quit,
}

/// A session: the declarations it keeps and how it reads a line.
struct Session {
    /// The declarations that checked, in the order they were typed.
    chunks: Vec<String>,
    /// The directory the session file is in.
    dir: PathBuf,
    /// The root supplied with `--root-dir`, when present.
    explicit_root: Option<PathBuf>,
    /// The profile the session is checked under.
    profile: ProfileArg,
    /// The limits of each line.
    limits: Limits,
    /// The directory that serves standard modules.
    std_dir: Option<PathBuf>,
    /// The format the values are printed in.
    output: Output,
    /// Whether a line was reported.
    failed: bool,
}

impl Session {
    /// Reads one line, which was trimmed of its trailing whitespace.
    fn line(&mut self, line: &str, emitter: &Emitter) -> io::Result<Flow> {
        if let Some(command) = line.strip_prefix(':') {
            return self.command(command, emitter);
        }
        if line.split_whitespace().next() == Some("include") {
            self.report(
                "an `include` adds attributes to a root, and a session has no root; declare the value instead",
            )?;
            return Ok(Flow::Continue);
        }
        if is_declaration(line) {
            return self.declare(line, emitter);
        }
        match self.value(line, emitter)? {
            Ok(value) => self.print(&value, false)?,
            Err(diagnostics) => {
                if let Some(diagnostics) = diagnostics {
                    emitter.diagnostics(&diagnostics)?;
                }
                self.failed = true;
            }
        }
        Ok(Flow::Continue)
    }

    /// Runs the command that follows the colon.
    fn command(&mut self, command: &str, emitter: &Emitter) -> io::Result<Flow> {
        let (name, argument) = match command.split_once(char::is_whitespace) {
            Some((name, argument)) => (name, argument.trim()),
            None => (command, ""),
        };
        match name {
            "quit" => Ok(Flow::Quit),
            "help" => {
                writeln!(io::stdout().lock(), "{HELP}")?;
                Ok(Flow::Continue)
            }
            "reset" => {
                self.chunks.clear();
                Ok(Flow::Continue)
            }
            "show" => {
                writeln!(io::stdout().lock(), "{}", self.chunks.join("\n"))?;
                Ok(Flow::Continue)
            }
            "load" if !argument.is_empty() => {
                let path = if self.dir == Path::new(".") {
                    PathBuf::from(argument)
                } else {
                    self.dir.join(argument)
                };
                match read_source(&path, self.explicit_root.as_deref(), emitter) {
                    Ok(Some(text)) => self.declare(&text, emitter),
                    Ok(None) => {
                        self.failed = true;
                        Ok(Flow::Continue)
                    }
                    Err(error) => {
                        self.report(&error.to_string())?;
                        Ok(Flow::Continue)
                    }
                }
            }
            "load" => {
                self.report("`load` needs the path of a file")?;
                Ok(Flow::Continue)
            }
            other => {
                self.report(&format!(
                    "`:{other}` is not a command, and `:help` lists the commands"
                ))?;
                Ok(Flow::Continue)
            }
        }
    }

    /// Keeps a declaration when the session accepts it, giving whether it
    /// did.
    fn declare(&mut self, text: &str, emitter: &Emitter) -> io::Result<Flow> {
        self.chunks.push(text.to_owned());
        let tail = self.accept();
        let accepted = match self.check(&tail, true, emitter)? {
            Candidate::Checked(checked) => {
                let offset = self.chunk_offset();
                self.warn(&checked, &tail, offset, emitter)?;
                true
            }
            Candidate::Reported => false,
            Candidate::Rejected(diagnostics) => {
                emitter.diagnostics(&diagnostics)?;
                false
            }
        };
        if !accepted {
            self.chunks.pop();
            self.failed = true;
            return Ok(Flow::Continue);
        }
        let Some(name) = binding(text) else {
            return Ok(Flow::Continue);
        };
        if text.contains('\n') {
            return Ok(Flow::Continue);
        }
        match self.value(&name, emitter)? {
            Ok(value) => self.print(&value, true)?,
            // A binding that holds a function or a part has no data form,
            // and the session keeps it without printing it.
            Err(Some(diagnostics)) if only_unknown_data(&diagnostics) => {}
            Err(diagnostics) => {
                if let Some(diagnostics) = diagnostics {
                    emitter.diagnostics(&diagnostics)?;
                }
                self.failed = true;
            }
        }
        Ok(Flow::Continue)
    }

    /// Returns the byte offset the last chunk starts at.
    fn chunk_offset(&self) -> usize {
        let before: usize = self
            .chunks
            .iter()
            .take(self.chunks.len().saturating_sub(1))
            .map(|chunk| chunk.len() + 1)
            .sum();
        before
    }

    /// Returns the text that a session with a new chunk checks with. It reads
    /// every binding, because a later line may.
    fn accept(&self) -> String {
        let session = stav::parse(&self.chunks.join("\n"));
        let names: BTreeSet<&str> = session
            .file()
            .items()
            .filter_map(|item| match item {
                Item::Stmt(Stmt::Let(decl)) => Some(decl.name()?.text()),
                _ => None,
            })
            .collect();
        let mut tail = ACCEPT.to_owned();
        for name in names {
            tail.push_str(&format!("let __repl_{name} = {name}\n"));
        }
        tail
    }

    /// Reports the warnings the last chunk introduced, for a session checked
    /// with `tail`.
    fn warn(
        &self,
        checked: &Checked,
        tail: &str,
        offset: usize,
        emitter: &Emitter,
    ) -> io::Result<()> {
        let mut source = self.chunks.join("\n");
        source.push('\n');
        source.push_str(tail);
        let Some(session) = checked
            .files()
            .map(|(file, _)| file)
            .find(|file| checked.source(*file) == Some(source.as_str()))
        else {
            return Ok(());
        };
        let warnings = checked.warnings();
        if warnings
            .iter()
            .any(|item| item.file == Some(session) && item.diagnostic.span.start >= offset)
        {
            emitter.diagnostics(warnings)?;
        }
        Ok(())
    }

    /// Checks and evaluates `line` as an expression, giving its value or
    /// the diagnostics that stop it, or none when they have been reported
    /// already.
    fn value(
        &mut self,
        line: &str,
        emitter: &Emitter,
    ) -> io::Result<Result<Value, Option<stav::Diagnostics>>> {
        let tail = format!("let __repl = {line}\n{RESULT}\n");
        let checked = match self.check(&tail, true, emitter)? {
            Candidate::Checked(checked) => *checked,
            Candidate::Reported => return Ok(Err(None)),
            Candidate::Rejected(diagnostics) => return Ok(Err(Some(diagnostics))),
        };
        let evaluated = match checked.eval(&self.limits) {
            Ok(evaluated) => evaluated,
            Err(diagnostics) => return Ok(Err(Some(diagnostics))),
        };
        match evaluated.value().get("result") {
            Some(value) => Ok(Ok(value.clone())),
            None => {
                self.report("the value of the expression has no data form")?;
                Ok(Err(None))
            }
        }
    }

    /// Checks the session with `tail` after it, reporting what stops it.
    /// A declaration checks as a library root and an evaluation as a
    /// configuration root, which is the only kind that has a value.
    fn check(&self, tail: &str, config: bool, emitter: &Emitter) -> io::Result<Candidate> {
        let mut source = self.chunks.join("\n");
        if !source.is_empty() {
            source.push('\n');
        }
        source.push_str(tail);
        let loader = SessionLoader {
            dir: self.dir.clone(),
            source,
            disk: stav_caps::DiskLoader {
                std_dir: self.std_dir.clone(),
            },
        };
        let host = Host::new(loader);
        let entry = if self.dir == Path::new(".") {
            PathBuf::from(SESSION)
        } else {
            self.dir.join(SESSION)
        };
        let mut root = if config {
            RootSpec::new("Repl", vec![entry], vec![ImportRoot::new(&self.dir)])
        } else {
            RootSpec::library(vec![entry], vec![ImportRoot::new(&self.dir)])
        };
        root.profile = self.profile.into();
        if !enable_packages(&mut root, &self.dir, &Asked::default(), emitter)? {
            return Ok(Candidate::Reported);
        }
        Ok(match stav::check(&host, &root) {
            Ok(checked) => Candidate::Checked(Box::new(checked)),
            Err(diagnostics) => Candidate::Rejected(diagnostics),
        })
    }

    /// Writes a value to standard output in the chosen format.
    fn print(&mut self, value: &Value, echo_binding: bool) -> io::Result<()> {
        let format = format_of(self.output);
        let text = match value.render(format) {
            Ok(text) => text,
            // A binding that TOML cannot display still stays in the session.
            Err(error)
                if echo_binding
                    && format == stav::Format::Toml
                    && !matches!(value.at(&error.path), Some(Value::Bytes(_))) =>
            {
                return Ok(());
            }
            Err(error) => {
                self.report(&format!("cannot render the value as {format}: {error}"))?;
                return Ok(());
            }
        };
        io::stdout().lock().write_all(text.as_bytes())?;
        io::stdout().lock().flush()
    }

    /// Writes `error: message` to standard error and marks the session as
    /// failed.
    fn report(&mut self, message: &str) -> io::Result<()> {
        self.failed = true;
        writeln!(io::stderr().lock(), "error: {message}")
    }
}

/// Returns whether `diagnostics` hold nothing but a value that has no data
/// form, which a binding may hold without one.
fn only_unknown_data(diagnostics: &stav::Diagnostics) -> bool {
    diagnostics.iter().all(|item| {
        item.diagnostic.code == "E0412"
            && item
                .diagnostic
                .message
                .starts_with("a `Data` value cannot hold")
    })
}

/// Reads program source, returning `None` for a package document.
fn read_source(path: &Path, root: Option<&Path>, emitter: &Emitter) -> io::Result<Option<String>> {
    if crate::run::document_command(
        path,
        root,
        crate::run::DocumentAction::Refuse("loaded as program source"),
        emitter,
    )?
    .is_some()
    {
        return Ok(None);
    }
    crate::source::read_regular_file(path, stav::MAX_SOURCE_LEN)
        .map(Some)
        .map_err(|error| match error {
            SourceError::NotFile => io::Error::other(format!("`{}` is not a file", path.display())),
            SourceError::TooLarge(_) => io::Error::new(
                io::ErrorKind::FileTooLarge,
                format!(
                    "`{}` is larger than {} bytes",
                    path.display(),
                    stav::MAX_SOURCE_LEN
                ),
            ),
            SourceError::InvalidUtf8 => crate::read_error(path, &io::ErrorKind::InvalidData.into()),
            SourceError::Io(error) => crate::read_error(path, &error),
        })
}

/// Returns whether `line` is a declaration rather than an expression.
fn is_declaration(line: &str) -> bool {
    let first = line.split_whitespace().next().unwrap_or("");
    DECLARATIONS.contains(&first)
}

/// Returns the name a `let` line binds, if it binds one.
fn binding(text: &str) -> Option<String> {
    let rest = text.trim_start().strip_prefix("let")?;
    let rest = rest.trim_start();
    let name: String = rest
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() || name.chars().next()?.is_ascii_digit() {
        return None;
    }
    let after = rest[name.len()..].trim_start();
    (after.starts_with(':') || after.starts_with('=')).then_some(name)
}

/// The loader of a session: the file `repl.stav` under the session's
/// directory is the session text, and every other file is read from disk.
struct SessionLoader {
    /// The directory the session file is in.
    dir: PathBuf,
    /// The text of the session.
    source: String,
    /// The loader of every other file.
    disk: stav_caps::DiskLoader,
}

impl Loader for SessionLoader {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.disk.std_module(name)
    }

    fn read_std_module(&self, name: &str) -> Result<Cow<'static, str>, LoadError> {
        self.disk.read_std_module(name)
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        if root.path() == self.dir.as_path() && rel.to_path() == Path::new(SESSION) {
            return Ok(self.source.clone());
        }
        self.disk.read(root, rel)
    }

    fn list(&self, root: &ImportRoot, dir: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        self.disk.list(root, dir)
    }
}
