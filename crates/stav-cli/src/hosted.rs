//! Checking a file that names a host interface: finding and reading the
//! interface, revalidating a copy that a URL names, validating the file
//! against it, and refusing to evaluate such a file.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use stav::{Diagnostic, Host, ImportRoot, Limits, RootSpec, Span};
use stav_caps::DiskLoader;
use stav_lsp::interface::{self, Named, NamingError, Reference, Site, Store};

use crate::report::{Emitter, InterfaceFile};
use crate::run::{CheckArgs, SourceArgs, check_root_within, enable_packages, source_of};
use crate::{Status, read_error};

/// Returns the interface that the entry file names, `Some(Err(()))` after
/// reporting a mistake in naming it, or `None` when it names none.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read or a diagnostic
/// cannot be written.
pub(crate) fn named(entry: &Path, emitter: &Emitter) -> io::Result<Option<Result<Named, ()>>> {
    let text = fs::read_to_string(entry).map_err(|e| read_error(entry, &e))?;
    match interface::find(entry, &text) {
        Ok(found) => Ok(found.map(Ok)),
        Err(error) => {
            report_naming(entry, &text, &error, emitter)?;
            Ok(Some(Err(())))
        }
    }
}

/// Reports `E0729` in the entry file or in the `stav.host` it is about.
fn report_naming(
    entry: &Path,
    text: &str,
    error: &NamingError,
    emitter: &Emitter,
) -> io::Result<()> {
    match &error.site {
        Site::Directive(_) => emitter.source(
            &entry.display().to_string(),
            text,
            &[*error.diagnostic.clone()],
        ),
        Site::HostFile(path) => {
            let host_text = fs::read_to_string(path).unwrap_or_default();
            emitter.source(
                &path.display().to_string(),
                &host_text,
                &[*error.diagnostic.clone()],
            )
        }
    }
}

/// Checks an entry file that is itself a host interface, which starts with
/// `#! interface`, and reports its errors. Returns `None` for any other
/// file.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read or a diagnostic
/// cannot be written.
pub(crate) fn check_interface(args: &CheckArgs, emitter: &Emitter) -> io::Result<Option<Status>> {
    let entry = &args.root.source.entry;
    let text = fs::read_to_string(entry).map_err(|e| read_error(entry, &e))?;
    if !text.starts_with("#! interface ") {
        return Ok(None);
    }
    let loader = DiskLoader { std_dir: None };
    let root = interface::import_root(entry);
    match interface::read_host_within(entry, &text, loader, &root, args.max_source_size) {
        Ok(_) => Ok(Some(Status::Success)),
        Err(errors) => {
            emitter.diagnostics(&errors)?;
            Ok(Some(Status::Failure))
        }
    }
}

/// Refuses to evaluate a package document or an entry that names a host
/// interface. Returns the exit status when the entry is refused.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read or a diagnostic
/// cannot be written.
pub(crate) fn refuse(args: &SourceArgs, emitter: &Emitter) -> io::Result<Option<Status>> {
    let entry = &args.entry;
    if let Some(status) = crate::run::document_command(
        entry,
        args.root_dir.as_deref(),
        crate::run::DocumentAction::Refuse("evaluated as a program"),
        emitter,
    )? {
        return Ok(Some(status));
    }
    Ok(match named(entry, emitter)? {
        None => None,
        Some(Err(())) => Some(Status::Failure),
        Some(Ok(named)) => {
            writeln!(
                io::stderr().lock(),
                "error: `{}` names the host interface `{}`, which `stav` checks but cannot evaluate; evaluate it with the application",
                entry.display(),
                named.written
            )?;
            Some(Status::Usage)
        }
    })
}

/// Checks the entry file against the interface `named`, after revalidating
/// a copy that a URL names unless `--offline` is set, and validates it once
/// it checks. Reports why when the interface cannot be used or the file has
/// errors. A limit that stops the validation is no error of the file.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read or a diagnostic
/// cannot be written.
pub(crate) fn check(args: &CheckArgs, named: &Named, emitter: &Emitter) -> io::Result<Status> {
    let program = program(
        &args.root.source,
        named,
        args.offline,
        args.max_source_size,
        emitter,
    )?;
    let Some((host, root, interface)) = program else {
        return Ok(Status::Failure);
    };
    let emitter = &emitter.with_interface(interface);
    let Some(checked) = check_root_within(host, root, args.max_source_size, emitter)? else {
        return Ok(Status::Failure);
    };
    emitter.diagnostics(checked.warnings())?;
    let Err(found) = checked.validate(&Limits::default()) else {
        return Ok(Status::Success);
    };
    emitter.validation(&found)?;
    Ok(match found.iter().all(|item| item.diagnostic.is_limit()) {
        true => Status::Success,
        false => Status::Failure,
    })
}

/// Returns the host that the interface `named` describes, the root of the
/// entry file under it and the file of the interface, after revalidating a
/// copy that a URL names unless `offline` is set. No file that the interface
/// takes labels from may be larger than `max_source_size`. Returns `None`
/// after reporting why the interface cannot be used.
///
/// # Errors
///
/// Returns an error when the entry file cannot be read or a diagnostic
/// cannot be written.
pub(crate) fn program(
    args: &SourceArgs,
    named: &Named,
    offline: bool,
    max_source_size: usize,
    emitter: &Emitter,
) -> io::Result<Option<(Host, RootSpec, InterfaceFile)>> {
    let entry_text = fs::read_to_string(&args.entry).map_err(|e| read_error(&args.entry, &e))?;
    let report = |diagnostic: Diagnostic| {
        emitter.source(
            &args.entry.display().to_string(),
            &entry_text,
            &[diagnostic],
        )
    };
    let Some(store) = Store::from_env() else {
        report(interface::unusable(
            named,
            "no data or cache directory is known, because `HOME` is not set",
        ))?;
        return Ok(None);
    };
    if let Reference::Url(url) = &named.reference
        && !offline
        && store.is_due(url)
        && let Err(reason) = store.refresh(url)
    {
        match store.read(&named.reference) {
            Ok(copy) => {
                let age = copy.age.unwrap_or_default();
                let span = match named.site {
                    Site::Directive(span) => span,
                    Site::HostFile(_) => Span { start: 0, end: 0 },
                };
                report(
                    Diagnostic::warning(
                        "W0727",
                        span,
                        format!("`{url}` could not be revalidated, so its cached copy is used"),
                    )
                    .with_note(reason)
                    .with_note(format!("the copy was last checked {}", ago(age))),
                )?;
            }
            Err(_) => {
                report(interface::unusable(
                    named,
                    format!("`{url}` cannot be fetched: {reason}"),
                ))?;
                return Ok(None);
            }
        }
    }
    let loaded = match store.read(&named.reference) {
        Ok(loaded) => loaded,
        Err(reason) => {
            report(interface::unusable(named, reason))?;
            return Ok(None);
        }
    };
    let loader = DiskLoader { std_dir: None };
    let (entry, import_root) = match args.root_dir {
        Some(_) => source_of(args)?,
        None => repository_source(&args.entry)?,
    };
    let (host, mut root) = match interface::read_host_within(
        &loaded.origin,
        &loaded.text,
        loader,
        &import_root,
        max_source_size,
    ) {
        Ok(read) => read,
        Err(errors) => {
            report(interface::invalid(named, &loaded.text, &errors))?;
            return Ok(None);
        }
    };
    root.entries.push(entry);
    root.import_roots.push(ImportRoot::new(&import_root));
    if !enable_packages(&mut root, &import_root, emitter)? {
        return Ok(None);
    }
    let file = InterfaceFile {
        path: loaded.origin.display().to_string(),
        lines_before: usize::from(matches!(named.reference, Reference::Url(_))),
    };
    Ok(Some((host, root, file)))
}

/// Returns the entry and the import root of `entry`, whose import root is
/// the root of its repository. Both are relative to the working directory
/// when the root is inside it, and absolute otherwise.
fn repository_source(entry: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let cwd = env::current_dir()?;
    let absolute = interface::normalize(&cwd.join(entry));
    let root = interface::import_root(&absolute);
    Ok(match root.strip_prefix(&cwd) {
        Ok(relative) => {
            let rest = absolute.strip_prefix(&root).unwrap_or(&absolute);
            (relative.join(rest), relative.to_path_buf())
        }
        Err(_) => (absolute, root),
    })
}

/// Returns how long ago `seconds` is, in the largest whole unit.
fn ago(seconds: u64) -> String {
    let (count, unit) = match seconds {
        s if s < 120 => (s, "second"),
        s if s < 2 * 3600 => (s / 60, "minute"),
        s if s < 2 * 86400 => (s / 3600, "hour"),
        s => (s / 86400, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}
