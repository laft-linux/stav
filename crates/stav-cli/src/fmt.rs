//! The `fmt` command: formatting files in place or checking their layout.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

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

/// Returns the formatted text, or `None` after reporting the syntax errors
/// that keep `text` from being formatted.
fn format(name: &str, text: &str, emitter: &Emitter) -> io::Result<Option<String>> {
    match stav::format(text) {
        Ok(formatted) => Ok(Some(formatted)),
        Err(diagnostics) => {
            emitter.source(name, text, &diagnostics)?;
            Ok(None)
        }
    }
}
