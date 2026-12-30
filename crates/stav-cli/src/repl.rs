//! `stav repl`: a session over a program typed a construct at a time.
//!
//! The session is a library that the command owns. Its text is the texts
//! that checked, in the order they were typed or loaded, and it is read from
//! disk for no other name. An expression is checked and evaluated with the
//! names of that program. [`Program`] composes the text and moves every
//! diagnostic back to the text that the user knows.

#[cfg(unix)]
mod edit;
mod input;
mod program;

use std::borrow::Cow;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use stav::{
    CallOptions, CheckOptions, Checked, CheckedExpression, Diagnostics, Expression, Host,
    ImportRoot, Limits, LoadError, Loader, RelPath, RootSpec, Value,
};

use self::input::{Input, Reader};
use self::program::{Program, Text};
use crate::Status;
use crate::report::Emitter;
use crate::run::{Output, ProfileArg, enable_packages, format_of};
use crate::source::SourceError;
use crate::watch::Asked;

/// The name of the session, and of what the user types, in diagnostics. The
/// session is a file of this name in its root directory.
const SESSION: &str = "<repl>";

/// What `:help` prints.
const HELP: &str = "  <declaration>  struct, type, fn, import or let, kept for later lines\n  <expression>   checked and evaluated, and its value printed\n  # comment      a line whose first character is `#` is skipped\n  <blank line>   ends a construct that is not finished\n  :help          this list\n  :load <path>   adds the text of a file to the session, under the root directory\n  :quit          ends the session, as the end of the input does\n  :reset         forgets every declaration\n  :show          prints the session\n  :type <expr>   prints the type of an expression, which is not evaluated";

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
    /// The number of evaluation steps each construct gets.
    #[arg(long, value_name = "STEPS", default_value_t = Limits::default().steps)]
    pub(crate) fuel: u64,
    /// The total size in bytes of the values each construct builds.
    #[arg(long, value_name = "BYTES", default_value_t = Limits::default().value_bytes)]
    pub(crate) memory: u64,
    /// Keeps the history of what is typed on a terminal in memory only,
    /// instead of in the state directory of the user.
    #[arg(long)]
    pub(crate) no_history: bool,
}

/// Runs the session, reading one construct after another from standard input.
/// On a terminal that can move its cursor, the lines can be edited.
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
        texts: Vec::new(),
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
            "stav repl, one construct at a time, :help lists the commands"
        )?;
        #[cfg(unix)]
        if edit::is_possible() {
            return edit::run(session, !args.no_history, emitter);
        }
    }
    let mut reader = Reader::new(io::stdin().lock());
    let prompt = |further| {
        if !interactive {
            return Ok(());
        }
        let mut out = io::stdout().lock();
        out.write_all(if further { b"  ... " } else { b"stav> " })?;
        out.flush()
    };
    while let Some(input) = reader.next(prompt)? {
        let flow = session.run(input, emitter)?;
        emitter.finish()?;
        if flow == Flow::Quit {
            break;
        }
    }
    if interactive {
        writeln!(io::stdout().lock())?;
    }
    Ok(session.status())
}

/// Why a program has no result.
enum Failure {
    /// Something the input cannot change has been reported.
    Reported,
    /// The program is wrong, and the caller reports why.
    Wrong(Diagnostics),
}

impl Failure {
    /// Reports why `program` has no result.
    /// `typed` is the expression that was evaluated, if one was.
    fn report(
        &self,
        program: &Program<'_>,
        typed: Option<&Text>,
        emitter: &Emitter,
    ) -> io::Result<()> {
        match self {
            Self::Reported => Ok(()),
            Self::Wrong(errors) => emitter.diagnostics(&program.shown(errors, typed)),
        }
    }
}

/// Returns whether the only error is that a value has no data form, which is
/// found before anything is evaluated.
fn is_no_data(errors: &Diagnostics) -> bool {
    errors.iter().all(|found| found.diagnostic.code == "E0412")
}

/// What an input asked the session to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    /// Read the next input.
    Continue,
    /// End the session.
    Quit,
}

/// A session: the declarations it keeps and how it runs an input.
struct Session {
    /// The texts that checked, in the order they were typed or loaded.
    texts: Vec<Text>,
    /// The directory the session file is in.
    dir: PathBuf,
    /// The root supplied with `--root-dir`, when present.
    explicit_root: Option<PathBuf>,
    /// The profile the session is checked under.
    profile: ProfileArg,
    /// The limits of each input.
    limits: Limits,
    /// The directory that serves standard modules.
    std_dir: Option<PathBuf>,
    /// The format the values are printed in.
    output: Output,
    /// Whether an input was reported.
    failed: bool,
}

impl Session {
    /// Returns how the session ended.
    fn status(&self) -> Status {
        if self.failed {
            Status::Failure
        } else {
            Status::Success
        }
    }

    /// Runs one input.
    fn run(&mut self, input: Input, emitter: &Emitter) -> io::Result<Flow> {
        match input {
            Input::Command(line) => return self.command(line[1..].trim_end(), emitter),
            Input::Type(text, at) => {
                self.type_of(&Text::new(SESSION, text).after_command(at), emitter)?;
            }
            Input::Declaration(text) if text.split_whitespace().next() == Some("include") => {
                self.report(
                    "an `include` adds attributes to a root, and a session has no root; declare the value instead",
                )?;
            }
            Input::Declaration(text) => self.declare(Text::new(SESSION, text), true, emitter)?,
            Input::Expression(text) => self.value(&Text::new(SESSION, text), emitter)?,
            Input::Invalid(line, column) => {
                self.report(&format!("the input is not UTF-8 at {line}:{column}"))?;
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
                self.texts.clear();
                Ok(Flow::Continue)
            }
            "show" => {
                let texts: Vec<&str> = self.texts.iter().map(Text::as_str).collect();
                writeln!(io::stdout().lock(), "{}", texts.join("\n"))?;
                Ok(Flow::Continue)
            }
            "load" if !argument.is_empty() => {
                let path = if self.dir == Path::new(".") {
                    PathBuf::from(argument)
                } else {
                    self.dir.join(argument)
                };
                match read_source(&path, self.explicit_root.as_deref(), emitter) {
                    Ok(Some(text)) => {
                        let text = Text::new(path.display().to_string(), text);
                        self.declare(text, false, emitter)?;
                        Ok(Flow::Continue)
                    }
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
            "type" => {
                self.report("`type` needs an expression")?;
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

    /// Adds `text` to the session when it checks and its bindings have a
    /// value. With `echo`, the value of its first binding is printed.
    fn declare(&mut self, text: Text, echo: bool, emitter: &Emitter) -> io::Result<()> {
        if let Err(errors) = text.parse() {
            return self.refuse(&errors, emitter);
        }
        let name = text.first_binding().filter(|_| echo);
        let program = Program::declaring(&self.texts, &text);
        let checked = self.check(&program, emitter)?;
        let value = checked.and_then(|checked| {
            let warnings = program.shown(checked.warnings(), None);
            Ok((self.first_value(*checked, name)?, warnings))
        });
        let (value, warnings) = match value {
            Ok(found) => found,
            Err(failure) => {
                self.failed = true;
                return failure.report(&program, None, emitter);
            }
        };
        emitter.diagnostics(&warnings)?;
        self.texts.push(text);
        match value {
            Some(value) => self.print(&value, true),
            None => Ok(()),
        }
    }

    /// Evaluates every binding of a program, and returns the value of the
    /// binding `name`. One that holds a function or a part has no data form,
    /// and the session keeps it without printing it.
    fn first_value(
        &self,
        checked: Checked,
        name: Option<String>,
    ) -> Result<Option<Value>, Failure> {
        if let Some(name) = name {
            match self.evaluate(self.expression(&checked, &name)?) {
                Err(Failure::Wrong(errors)) if is_no_data(&errors) => {}
                value => return value.map(Some),
            }
        }
        checked.prepare(&self.limits).map_err(Failure::Wrong)?;
        Ok(None)
    }

    /// Checks and evaluates `text` as an expression, and prints its value.
    fn value(&mut self, text: &Text, emitter: &Emitter) -> io::Result<()> {
        let program = Program::of(&self.texts);
        let checked = self.check(&program, emitter)?;
        let value = checked.and_then(|checked| self.expression(&checked, text.code()));
        match value.and_then(|expression| self.evaluate(expression)) {
            Ok(value) => self.print(&value, false),
            Err(failure) => {
                self.failed = true;
                failure.report(&program, Some(text), emitter)
            }
        }
    }

    /// Checks `text` as an expression, and prints its type.
    fn type_of(&mut self, text: &Text, emitter: &Emitter) -> io::Result<()> {
        let program = Program::of(&self.texts);
        let checked = self.check(&program, emitter)?;
        match checked.and_then(|checked| self.expression(&checked, text.code())) {
            Ok(expression) => writeln!(io::stdout().lock(), "{}", expression.ty()),
            Err(failure) => {
                self.failed = true;
                failure.report(&program, Some(text), emitter)
            }
        }
    }

    /// Checks `text` as an expression with the names of the session.
    fn expression(&self, checked: &Checked, text: &str) -> Result<CheckedExpression, Failure> {
        checked
            .with_expression(&Expression::new(text), &CheckOptions::default())
            .map_err(Failure::Wrong)
    }

    /// Evaluates every binding of the session, and then the expression.
    fn evaluate(&self, expression: CheckedExpression) -> Result<Value, Failure> {
        let ready = expression.prepare(&self.limits).map_err(Failure::Wrong)?;
        ready
            .call(&CallOptions::from(&self.limits), Vec::new())
            .map_err(Failure::Wrong)
    }

    /// Reports the syntax errors of a text.
    fn refuse(&mut self, errors: &Diagnostics, emitter: &Emitter) -> io::Result<()> {
        self.failed = true;
        emitter.diagnostics(errors)
    }

    /// Checks `program` as a library root, where a binding that nothing
    /// reads is no warning.
    fn check(
        &self,
        program: &Program<'_>,
        emitter: &Emitter,
    ) -> io::Result<Result<Box<Checked>, Failure>> {
        let (host, mut root) = self.host_and_root(program);
        if !enable_packages(&mut root, &self.dir, &Asked::default(), emitter)? {
            return Ok(Err(Failure::Reported));
        }
        Ok(stav::check(&host, &root)
            .map(Box::new)
            .map_err(Failure::Wrong))
    }

    /// Returns the host that serves `program`, and its root without packages.
    fn host_and_root(&self, program: &Program<'_>) -> (Host, RootSpec) {
        let host = Host::new(SessionLoader {
            dir: self.dir.clone(),
            source: program.source().to_owned(),
            disk: stav_caps::DiskLoader {
                std_dir: self.std_dir.clone(),
            },
        });
        let entry = if self.dir == Path::new(".") {
            PathBuf::from(SESSION)
        } else {
            self.dir.join(SESSION)
        };
        let mut root = RootSpec::library(vec![entry.clone()], vec![ImportRoot::new(&self.dir)]);
        root.entry_display_paths.insert(entry, SESSION.into());
        root.profile = self.profile.into();
        (host, root)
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

/// The loader of a session: the file [`SESSION`] under the session's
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
