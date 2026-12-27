//! The `--watch` option of `eval`: evaluating again when a file changes that
//! the program read or looked for.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::Metadata;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, SystemTime};

use crate::Status;
use crate::report::Emitter;
use crate::run::{EvalArgs, eval_once, is_stdin};

/// The time between two looks at the files.
const INTERVAL: Duration = Duration::from_millis(200);

/// Clears the screen of a terminal and moves its cursor to the start.
const CLEAR: &str = "\x1b[2J\x1b[H";

/// What a path names: nothing, a directory, or anything else with its size
/// and modification time. A directory has neither, because they change with
/// every temporary file that an editor writes into it.
type State = Option<Option<(u64, Option<SystemTime>)>>;

/// The state of a path itself and of what it leads to through links.
type Stamp = [State; 2];

fn stamp(path: &Path) -> Stamp {
    let state = |metadata: Metadata| {
        (!metadata.is_dir()).then(|| (metadata.len(), metadata.modified().ok()))
    };
    [path.symlink_metadata(), path.metadata()].map(|found| found.ok().map(state))
}

/// The paths that a run asked for, found or not, each with its state before
/// the run first looked at it. A change after that differs from the state,
/// also when it comes before the end of the run. The default keeps nothing,
/// for a command that runs once.
#[derive(Clone, Default)]
pub(crate) struct Asked(Option<Rc<RefCell<BTreeMap<PathBuf, Stamp>>>>);

impl Asked {
    fn recording() -> Self {
        Self(Some(Rc::default()))
    }

    /// Returns whether [`Asked::add`] keeps a path.
    pub(crate) fn is_recording(&self) -> bool {
        self.0.is_some()
    }

    /// Adds `path`, which the run is about to look at.
    pub(crate) fn add(&self, path: &Path) {
        if let Some(paths) = &self.0 {
            let mut paths = paths.borrow_mut();
            if !paths.contains_key(path) {
                paths.insert(path.to_owned(), stamp(path));
            }
        }
    }

    fn take(&self) -> BTreeMap<PathBuf, Stamp> {
        self.0
            .as_ref()
            .map(|paths| paths.take())
            .unwrap_or_default()
    }
}

/// Evaluates the program as `eval` does, and again after each change of a
/// path that the last run asked for. After a run that failed, the paths of
/// the last run that worked count too. Refuses standard input as the entry,
/// and a standard output that is no terminal.
///
/// # Errors
///
/// Returns an error when standard output or standard error cannot be written.
/// Any other failure is shown like an error of the program.
pub(crate) fn run(args: &EvalArgs, emitter: &Emitter) -> io::Result<Status> {
    let refusal = if is_stdin(&args.root.source.entry) {
        Some("cannot watch standard input")
    } else if !io::stdout().is_terminal() {
        Some("needs a terminal on standard output")
    } else {
        None
    };
    if let Some(refusal) = refusal {
        writeln!(io::stderr().lock(), "error: `--watch` {refusal}")?;
        return Ok(Status::Usage);
    }
    let mut worked: Vec<PathBuf> = Vec::new();
    loop {
        let kept: Vec<Stamp> = worked.iter().map(|path| stamp(path)).collect();
        let asked = Asked::recording();
        let status = match eval_once(args, emitter, &asked, false) {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Err(error),
            Err(error) => {
                writeln!(io::stderr().lock(), "error: {error}")?;
                Status::Failure
            }
            Ok(status) => status,
        };
        emitter.finish()?;
        io::stdout().flush()?;
        let mut watched = asked.take();
        if status == Status::Success {
            worked = watched.keys().cloned().collect();
        } else {
            for (path, stamp) in worked.iter().zip(kept) {
                watched.entry(path.clone()).or_insert(stamp);
            }
        }
        loop {
            thread::sleep(INTERVAL);
            if watched.iter().any(|(path, before)| stamp(path) != *before) {
                break;
            }
        }
        let mut stdout = io::stdout().lock();
        stdout.write_all(CLEAR.as_bytes())?;
        stdout.flush()?;
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
