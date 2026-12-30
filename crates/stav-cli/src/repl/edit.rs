//! The session on a terminal, where what is typed can be edited, found again
//! and completed.

use std::env;
use std::fs::{DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::thread;

use nix::sys::signal::{SigSet, Signal, raise};
use nix::sys::termios::{SetArg, tcgetattr, tcsetattr};
use rustyline::completion::Completer;
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::FileHistory;
use rustyline::validate::{ValidationContext, ValidationResult, Validator};
use rustyline::{CompletionType, Config, Context, Editor, Helper};
use stav::{analyze, lex};

use super::input::{Reader, is_declaration};
use super::program::{Program, Text};
use super::{Flow, SESSION, Session};
use crate::Status;
use crate::cache::packages;
use crate::report::Emitter;
use crate::watch::Asked;

/// The number of constructs that the history holds.
const HISTORY_LEN: usize = 1_000;

/// The names of the commands, without their colon.
const COMMANDS: [&str; 6] = ["help", "load", "quit", "reset", "show", "type"];

/// The terminals that cannot move their cursor.
const PLAIN_TERMINALS: [&str; 4] = ["", "dumb", "cons25", "emacs"];

/// Turns off the marks that a terminal puts around pasted text.
const PASTE_MARKS_OFF: &[u8] = b"\x1b[?2004l";

/// Returns whether the terminal can show the editor.
pub(super) fn is_possible() -> bool {
    let terminal = env::var("TERM").unwrap_or_default();
    !PLAIN_TERMINALS.contains(&terminal.to_ascii_lowercase().as_str())
}

/// Runs `session` on the terminal until the user ends it. With
/// `keep_history`, the history is read from the state directory of the user
/// and written there.
///
/// The terminal is in its own mode while a construct runs, so an interrupt
/// ends the command then.
///
/// # Errors
///
/// Returns an error when the terminal or a stream cannot be read or written.
pub(super) fn run(session: Session, keep_history: bool, emitter: &Emitter) -> io::Result<Status> {
    restore_when_terminated()?;
    let config = Config::builder()
        .max_history_size(HISTORY_LEN)
        .map_err(io_error)?
        .history_ignore_space(true)
        .completion_type(CompletionType::List)
        .completion_show_all_if_ambiguous(true)
        .build();
    let history = FileHistory::with_config(&config);
    let mut editor = Editor::with_history(config, history).map_err(io_error)?;
    let mut history = None;
    if keep_history && let Some(path) = history_path() {
        let opened = create(&path).and_then(|()| editor.load_history(&path).map_err(io_error));
        history = kept(path, opened)?;
    }
    editor.set_helper(Some(session));
    loop {
        let text = match editor.readline("stav> ") {
            Ok(text) => text + "\n",
            Err(ReadlineError::Interrupted) => continue,
            Err(ReadlineError::Eof) => break,
            Err(error) => return Err(io_error(error)),
        };
        let mut reader = Reader::new(text.as_bytes());
        while let Some(input) = reader.next(|_| Ok(()))? {
            if let Some(text) = input.text()
                && editor.add_history_entry(text).map_err(io_error)?
                && let Some(path) = history.take()
            {
                let written = editor.append_history(&path).map_err(io_error);
                history = kept(path, written)?;
            }
            let session = editor.helper_mut().expect("the editor has the session");
            let flow = session.run(input, emitter)?;
            emitter.finish()?;
            if flow == Flow::Quit {
                return Ok(session.status());
            }
        }
    }
    let session = editor.helper().expect("the editor has the session");
    Ok(session.status())
}

/// Returns `path` when `result` is a success, and otherwise warns that the
/// history stays in memory.
fn kept(path: PathBuf, result: io::Result<()>) -> io::Result<Option<PathBuf>> {
    let Err(error) = result else {
        return Ok(Some(path));
    };
    writeln!(
        io::stderr().lock(),
        "warning: the history is kept in memory only, because `{}` cannot be used: {error}",
        path.display()
    )?;
    Ok(None)
}

/// Returns the file of the history, under `$XDG_STATE_HOME` or
/// `~/.local/state`, when one of them is an absolute path.
fn history_path() -> Option<PathBuf> {
    let dir = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
    };
    let state = dir("XDG_STATE_HOME").or_else(|| Some(dir("HOME")?.join(".local/state")))?;
    Some(state.join("stav/repl_history"))
}

/// Creates the file of the history when it is missing. Only the user can
/// read it, or enter a directory that is created for it.
fn create(path: &Path) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let mut options = OpenOptions::new();
    options.append(true).create(true).mode(0o600).open(path)?;
    Ok(())
}

fn io_error(error: ReadlineError) -> io::Error {
    match error {
        ReadlineError::Io(error) => error,
        ReadlineError::Errno(error) => error.into(),
        error => io::Error::other(error),
    }
}

/// Starts a thread that gives the terminal its present mode back before a
/// signal ends the command. Every other way out restores it in the editor.
fn restore_when_terminated() -> io::Result<()> {
    let mode = tcgetattr(io::stdin())?;
    let signals = SigSet::from_iter([Signal::SIGTERM, Signal::SIGHUP]);
    signals.thread_block()?;
    thread::spawn(move || {
        if let Ok(signal) = signals.wait() {
            let _ = tcsetattr(io::stdin(), SetArg::TCSANOW, &mode);
            let _ = nix::unistd::write(io::stdout(), PASTE_MARKS_OFF);
            let _ = signals.thread_unblock();
            let _ = raise(signal);
        }
    });
    Ok(())
}

impl Helper for Session {}

impl Highlighter for Session {}

impl Hinter for Session {
    type Hint = String;
}

impl Validator for Session {
    /// Lets the editor add a line while the last construct is unfinished.
    fn validate(&self, context: &mut ValidationContext<'_>) -> rustyline::Result<ValidationResult> {
        let text = format!("{}\n", context.input());
        let mut reader = Reader::new(text.as_bytes());
        while reader.next(|_| Ok(()))?.is_some() {}
        Ok(if reader.cut_off() {
            ValidationResult::Incomplete
        } else {
            ValidationResult::Valid(None)
        })
    }
}

impl Completer for Session {
    type Candidate = String;

    fn complete(
        &self,
        text: &str,
        cursor: usize,
        _: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<String>)> {
        Ok(self.completions(text, cursor).unwrap_or_default())
    }
}

impl Session {
    /// Returns what the word before `cursor` in `text` can become, and where
    /// that word starts.
    fn completions(&self, text: &str, cursor: usize) -> Option<(usize, Vec<String>)> {
        let mut from = 0;
        if let Some(command) = text[..cursor].strip_prefix(':') {
            let Some(at) = command.find(char::is_whitespace) else {
                let found = COMMANDS.iter().filter(|name| name.starts_with(command));
                return Some((1, found.map(ToString::to_string).collect()));
            };
            if &command[..at] != "type" {
                return None;
            }
            from = 1 + at;
        }
        let mut typed = Text::new(SESSION, text);
        if from > 0 {
            typed = typed.after_command(from);
        }
        let (program, binding) = if from == 0 && is_declaration(text) {
            (Program::declaring(&self.texts, &typed), None)
        } else {
            let (program, binding) = Program::typing(&self.texts, &typed);
            (program, Some(binding))
        };
        let offset = program.place(cursor)?;
        let (host, mut root) = self.host_and_root(&program);
        root.packages = packages(&self.dir, &Asked::default()).ok().flatten();
        let checked = analyze(&host, &root);
        let (file, _) = checked.files().find(|(_, name)| *name == SESSION)?;
        let source = program.source();
        let word = lex(source)
            .tokens
            .iter()
            .find(|token| token.span.start < offset && offset <= token.span.end)
            .map(|token| &source[token.span.start..offset])
            .filter(|word| word.starts_with(|c: char| c.is_alphabetic() || c == '_'))
            .unwrap_or("");
        let found = checked.complete(file, offset).into_iter();
        let names = found
            .map(|completion| completion.label)
            .filter(|name| name.starts_with(word) && Some(name) != binding.as_ref())
            .collect();
        Some((cursor - word.len(), names))
    }
}
