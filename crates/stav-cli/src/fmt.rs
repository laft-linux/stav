//! The `fmt` command: formatting files in place or checking their layout.

use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use stav::Span;

use crate::entry::STDIN_NAME;
use crate::source::{read_file, read_stream, reserved_path, verify_document};

use crate::report::Emitter;
use crate::{Status, io_error, read_error};

/// Formats every file in `paths`, or with `check` lists the files whose
/// layout would change on standard output and changes nothing.
///
/// A directory stands for every `.stav` file below it, each directory in
/// the order of its entry names. The path `-` reads standard input and,
/// unless `check` is set, writes the formatted text to standard output.
///
/// A byte order mark at the start of a file and the carriage return of each
/// CRLF line end are removed first, so such a file changes.
///
/// # Errors
///
/// Returns an error when a file cannot be read or written, or has more than
/// `max_len` bytes. A package manifest or lock has a fixed limit of
/// [`stav::MAX_SOURCE_LEN`].
pub(crate) fn run(
    paths: &[PathBuf],
    check: bool,
    max_len: usize,
    emitter: &Emitter,
) -> io::Result<Status> {
    let mut status = Status::Success;
    for path in paths {
        if path.as_os_str() == "-" {
            status = status.max(stdin(check, max_len, emitter)?);
            continue;
        }
        let mut files = Vec::new();
        collect(path, &mut files)?;
        for file in files {
            status = status.max(file_in_place(&file, check, max_len, emitter)?);
        }
    }
    Ok(status)
}

/// Adds `path` to `files`, or every `.stav` file below it when it is a
/// directory.
///
/// `path` itself is followed when it is a symbolic link. Inside a
/// directory, symbolic links and entries whose names start with a dot are
/// skipped.
fn collect(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if !path.is_dir() {
        files.push(path.to_owned());
        return Ok(());
    }
    let mut entries = fs::read_dir(path)
        .and_then(|entries| entries.collect::<io::Result<Vec<_>>>())
        .map_err(|e| read_error(path, &e))?;
    entries.sort_by_key(fs::DirEntry::path);
    for entry in entries {
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| read_error(&path, &e))?;
        if kind.is_dir() {
            collect(&path, files)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "stav") {
            files.push(path);
        }
    }
    Ok(())
}

fn file_in_place(
    path: &Path,
    check: bool,
    max_len: usize,
    emitter: &Emitter,
) -> io::Result<Status> {
    let text = if let Some(role) = reserved_path(path)? {
        if !verify_document(path, &role, emitter)? {
            return Ok(Status::Failure);
        }
        read_file(path)?
    } else {
        let file = File::open(path).map_err(|e| read_error(path, &e))?;
        read_stream(file, path, max_len)?
    };
    let name = path.display().to_string();
    let Some(formatted) = format(&name, &text, emitter)? else {
        return Ok(Status::Failure);
    };
    if formatted == text {
        return Ok(Status::Success);
    }
    if check {
        writeln!(io::stdout().lock(), "{name}")?;
        return Ok(Status::Failure);
    }
    fs::write(path, formatted).map_err(|e| io_error("write", path, &e))?;
    Ok(Status::Success)
}

fn stdin(check: bool, max_len: usize, emitter: &Emitter) -> io::Result<Status> {
    let text = read_stream(io::stdin(), Path::new(STDIN_NAME), max_len)?;
    let Some(formatted) = format(STDIN_NAME, &text, emitter)? else {
        return Ok(Status::Failure);
    };
    let mut out = io::stdout().lock();
    if !check {
        out.write_all(formatted.as_bytes())?;
        return Ok(Status::Success);
    }
    if formatted == text {
        return Ok(Status::Success);
    }
    writeln!(out, "{STDIN_NAME}")?;
    Ok(Status::Failure)
}

/// Returns the formatted text, or `None` after reporting the errors that keep
/// `text` from being formatted, at their positions in `text`.
fn format(name: &str, text: &str, emitter: &Emitter) -> io::Result<Option<String>> {
    match stav::format(&repair(text)) {
        Ok(formatted) => Ok(Some(formatted)),
        Err(mut diagnostics) => {
            let removed = Removed::from(text);
            for diagnostic in &mut diagnostics {
                diagnostic.span = removed.restore(diagnostic.span);
                for label in &mut diagnostic.labels {
                    label.span = removed.restore(label.span);
                }
            }
            emitter.source(name, text, &diagnostics)?;
            Ok(None)
        }
    }
}

/// Returns `text` without a byte order mark at its start and with LF for each
/// CRLF. A carriage return elsewhere stays, and is an error.
fn repair(text: &str) -> Cow<'_, str> {
    let text = text.strip_prefix(MARK).unwrap_or(text);
    if text.contains('\r') {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

/// Returns whether [`run`] formats `text` although the language refuses its
/// byte order mark or line ends.
pub(crate) fn repairs(text: &str) -> bool {
    stav::format(&repair(text)).is_ok()
}

/// The byte order mark.
const MARK: char = '\u{feff}';

/// What [`repair`] removed from a text.
struct Removed {
    /// The bytes of the byte order mark.
    mark: usize,
    /// The offset in the repaired text of each LF that followed a removed
    /// carriage return, in order.
    returns: Vec<usize>,
}

impl Removed {
    fn from(text: &str) -> Self {
        let rest = text.strip_prefix(MARK).unwrap_or(text);
        let pairs = rest.match_indices("\r\n").enumerate();
        Self {
            mark: text.len() - rest.len(),
            returns: pairs.map(|(before, (at, _))| at - before).collect(),
        }
    }

    /// Returns where `span` of the repaired text is in the original.
    fn restore(&self, span: Span) -> Span {
        let restore = |offset: usize| {
            self.mark + offset + self.returns.partition_point(|line_end| *line_end < offset)
        };
        Span {
            start: restore(span.start),
            end: restore(span.end),
        }
    }
}
