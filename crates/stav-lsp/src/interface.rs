//! Finding, reading and fetching the host interface that a file names.
//!
//! A file names its interface with a `#! host <ref>` directive among its
//! leading lines, or through a `stav.host.stav` file in its directory or one of
//! its parents. [`find`] returns the reference and where it was written,
//! and reports a mistake in naming it as `E0729`. A [`Store`] reads the
//! interface that a reference names: an installed interface by its name, a
//! file by its path, or the cached copy of a URL, which [`Store::refresh`]
//! downloads and revalidates.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::{env, process};

use serde_json::{Value, json};
use stav::ast::{Expr, Item, Key, Stmt};
use stav::packages::{reserved_path, reserved_path_on_disk, reserved_spelling};
use stav::{Diagnostic, Diagnostics, Host, HostRef, ImportRoot, Loader, RelPath, RootSpec, Span};

/// The largest interface that is read or downloaded, in bytes.
const MAX_SIZE: u64 = 4 * 1024 * 1024;
/// The longest `ETag` or `Last-Modified` value that is kept with a copy.
/// A longer one is dropped, so the first line of a cached copy stays short.
const MAX_HEADER_VALUE: usize = 1024;
/// The longest first line of a cached copy that is read, in bytes. It holds
/// two header values of at most [`MAX_HEADER_VALUE`] bytes, each of which
/// JSON may escape to twice its length.
const MAX_HEADER_LINE: u64 = 8 * 1024;
/// How long a cached copy is used before it is revalidated, in seconds.
const FRESH_FOR: u64 = 60 * 60;
/// How long a download may take in all.
const TIMEOUT: Duration = Duration::from_secs(30);
/// The most redirects that a download follows.
const MAX_REDIRECTS: u32 = 5;
/// The names of the file that names the interface of a directory tree. The
/// first one that a directory holds is used, and the second is the old name.
const HOST_FILES: [&str; 2] = ["stav.host.stav", "stav.host"];
const LEGACY_INTERFACE_ERROR: &str =
    "the package manifest `stav.pkg` was renamed to `stav.pkg.stav`. Choose a host interface file";

/// What a file names as its interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reference {
    /// An installed interface, such as `app` or `app/plugin`.
    Name(String),
    /// An interface file. The path is absolute, and it stays inside the
    /// repository of the file or `stav.host.stav` that names it.
    Path(PathBuf),
    /// An interface downloaded from an `https://` URL.
    Url(String),
}

/// Where a reference was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Site {
    /// A `#! host` directive of the file itself, with the span of the
    /// directive line.
    Directive(Span),
    /// A `stav.host.stav` file, by its path.
    HostFile(PathBuf),
}

/// An interface that a file names, and where it names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// The interface.
    pub reference: Reference,
    /// The reference as it is written, which messages show.
    pub written: String,
    /// Where the reference was written.
    pub site: Site,
}

/// A diagnostic from selecting a file or finding the interface it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamingError {
    /// Where the mistake is. The span of the diagnostic is in the text of
    /// the file for a directive, and in the text of the `stav.host.stav` for a
    /// `stav.host.stav`.
    pub site: Site,
    /// The error.
    pub diagnostic: Box<Diagnostic>,
}

impl std::fmt::Display for Reference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Reference::Name(name) => f.write_str(name),
            Reference::Path(path) => write!(f, "{}", path.display()),
            Reference::Url(url) => f.write_str(url),
        }
    }
}

/// The most errors of an interface that the notes of `E0727` list.
const MAX_NOTED: usize = 5;

/// Returns `E0727` for a file whose interface `named` cannot be used, for
/// the reason `message`. It stands at the directive, or at the start of
/// the file when a `stav.host.stav` names the interface.
pub fn unusable(named: &Named, message: impl Into<String>) -> Diagnostic {
    let span = match named.site {
        Site::Directive(span) => span,
        Site::HostFile(_) => Span { start: 0, end: 0 },
    };
    let diagnostic = Diagnostic::error("E0727", span, message);
    match &named.site {
        Site::Directive(_) => diagnostic,
        Site::HostFile(path) => {
            diagnostic.with_note(format!("`{}` names the interface", path.display()))
        }
    }
}

/// Returns `E0727` for a file whose interface `named`, of the text `text`,
/// has the errors `errors`. For an installed interface, the notes give the
/// first errors in full. For a path or a URL, they give only the code and
/// the line of each, because the text could be any file that the reference
/// reaches.
pub fn invalid(named: &Named, text: &str, errors: &stav::Diagnostics) -> Diagnostic {
    let mut diagnostic = unusable(
        named,
        format!("the host interface `{}` has errors", named.written),
    );
    for item in errors.iter().take(MAX_NOTED) {
        let found = &item.diagnostic;
        let line = text[..found.span.start.min(text.len())]
            .matches('\n')
            .count()
            + 1;
        let code = found
            .notes
            .first()
            .and_then(|note| note.strip_prefix("the error is `")?.strip_suffix('`'))
            .unwrap_or(found.code);
        diagnostic = diagnostic.with_note(match named.reference {
            Reference::Name(_) => format!("line {line}: {} [{code}]", found.message),
            Reference::Path(_) | Reference::Url(_) => format!("line {line}: {code}"),
        });
    }
    if errors.len() > MAX_NOTED {
        diagnostic = diagnostic.with_note(format!("and {} more", errors.len() - MAX_NOTED));
    }
    diagnostic.with_help("open the interface to see its errors in full")
}

/// Returns whether `path` has the name of a `stav.host.stav`, or its old name
/// `stav.host`. Such a file names the interface of other files and is no
/// program.
pub fn is_host_file(path: &Path) -> bool {
    let name = path.file_name();
    HOST_FILES.iter().any(|host| name == Some(OsStr::new(host)))
}

/// Checks the text of the `stav.host.stav` at `path`. It does not read the
/// interface that the file names.
///
/// # Errors
///
/// Returns `E0729` as [`find`] does for a file that the `stav.host.stav`
/// applies to.
pub fn check_host_file(path: &Path, text: &str) -> Result<(), Box<Diagnostic>> {
    let (value, span) = host_field(text)?;
    reference(&value, &directory_of(path), span).map(|_| ())
}

/// Finds the interface that the file at `path`, whose text is `text`,
/// names. A `#! host` directive wins over a `stav.host.stav` file.
///
/// # Errors
///
/// Returns `E0729` for a `#! host` directive after the leading lines of the
/// file or a second one, for a `stav.host.stav` that holds anything but one
/// `host` field with a plain string, and for a reference of no valid form
/// or a path that leaves its repository or has an ambiguous reserved spelling.
/// Returns `E0701` when the spelling of the file being checked is ambiguous.
pub fn find(path: &Path, text: &str) -> Result<Option<Named>, NamingError> {
    if is_host_file(path) {
        return Ok(None);
    }
    let start = Span { start: 0, end: 0 };
    if reserved_path(path)
        .map_err(|error| NamingError {
            site: Site::Directive(start),
            diagnostic: Box::new(Diagnostic::error("E0701", start, error.to_string())),
        })?
        .is_some()
    {
        return Ok(None);
    }
    let dir = directory_of(path);
    match stav::host_directive(text) {
        Ok(Some(directive)) => resolve_directive(directive, text, &dir).map(Some),
        Ok(None) => find_host_file(&dir),
        Err(diagnostic) => {
            let span = diagnostic.span;
            let line = text[..span.start].rfind('\n').map_or(0, |i| i + 1);
            let start = span.start - text[line..span.start].trim_start_matches([' ', '\t']).len();
            let end = text[span.end..]
                .find('\n')
                .map_or(text.len(), |i| span.end + i);
            // An invalid first reference takes precedence over a duplicate.
            if let Ok(Some(first)) = stav::host_directive(&text[..start]) {
                resolve_directive(first, text, &dir)?;
            }
            Err(NamingError {
                site: Site::Directive(Span { start, end }),
                diagnostic: Box::new(diagnostic),
            })
        }
    }
}

fn resolve_directive(
    directive: stav::HostDirective<'_>,
    text: &str,
    dir: &Path,
) -> Result<Named, NamingError> {
    let site = Site::Directive(directive.span);
    let reference =
        resolve(directive.reference, dir, directive.reference_span).map_err(|diagnostic| {
            NamingError {
                site: site.clone(),
                diagnostic,
            }
        })?;
    Ok(Named {
        reference,
        written: text[directive.reference_span.range()].to_owned(),
        site,
    })
}

/// Searches for a `stav.host.stav` from `dir` upward.
fn find_host_file(dir: &Path) -> Result<Option<Named>, NamingError> {
    for dir in searched_dirs(dir) {
        for path in HOST_FILES.map(|name| dir.join(name)) {
            if let Ok(metadata) = fs::symlink_metadata(&path)
                && metadata.is_file()
                && is_trusted(dir, &metadata)
            {
                return read_host_file(dir, path).map(Some);
            }
        }
    }
    Ok(None)
}

/// Returns `dir` and the directories above it, up to the root of the
/// repository or the home directory.
fn searched_dirs(dir: &Path) -> impl Iterator<Item = &Path> {
    let home = env::var_os("HOME").map(|home| {
        let home = PathBuf::from(home);
        home.canonicalize().unwrap_or(home)
    });
    let mut last = false;
    dir.ancestors().take_while(move |dir| {
        let ended = last;
        last = ended || is_repository(dir) || home.as_deref() == Some(*dir);
        !ended
    })
}

/// Returns the paths on which the search of [`find`] for the `stav.host.stav` of
/// the file at `path` depends: each place where one can stand, and the
/// directories that would make the root of a repository of its directory.
/// Someone who watches them sees when the answer of [`find`] changes.
pub fn searched(path: &Path) -> Vec<PathBuf> {
    searched_dirs(&directory_of(path))
        .flat_map(|dir| {
            let names = HOST_FILES.into_iter().chain([".git", ".jj"]);
            names.map(|name| dir.join(name))
        })
        .collect()
}

/// Returns the real path of the directory that holds the file at `path`.
fn directory_of(path: &Path) -> PathBuf {
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf())
}

/// Returns whether a `stav.host.stav` with `metadata` in `dir` may be used: the
/// current user or root owns it, and not every user can write `dir`. A
/// `stav.host.stav` that is a symbolic link is never used, so that it cannot
/// make a tool read and quote another file.
#[cfg(unix)]
fn is_trusted(dir: &Path, metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    let owner = metadata.uid();
    let owned = owner == 0 || owner == rustix::process::geteuid().as_raw();
    owned && fs::metadata(dir).is_ok_and(|dir| dir.mode() & 0o002 == 0)
}

/// Returns whether a `stav.host.stav` may be used. Without unix ownership and
/// modes, every one may.
#[cfg(not(unix))]
fn is_trusted(_dir: &Path, _metadata: &fs::Metadata) -> bool {
    true
}

/// Reads the `stav.host.stav` at `path` in `dir`, and the reference it holds.
fn read_host_file(dir: &Path, path: PathBuf) -> Result<Named, NamingError> {
    let site = Site::HostFile(path.clone());
    let error = |diagnostic| NamingError {
        site: site.clone(),
        diagnostic,
    };
    let text = read_limited(&path, MAX_SIZE).map_err(|message| {
        error(Box::new(Diagnostic::error(
            "E0729",
            Span { start: 0, end: 0 },
            message,
        )))
    })?;
    let (value, span) = host_field(&text).map_err(error)?;
    let reference = reference(&value, dir, span).map_err(error)?;
    Ok(Named {
        reference,
        written: value,
        site,
    })
}

/// Returns the value of the single `host` field of a `stav.host.stav` and the
/// span of its string.
fn host_field(text: &str) -> Result<(String, Span), Box<Diagnostic>> {
    let parsed = stav::parse(text);
    if let Some(first) = parsed.diagnostics.first() {
        return Err(Box::new(Diagnostic::error(
            "E0729",
            first.span,
            format!("the host file does not parse: {}", first.message),
        )));
    }
    host_value(&parsed).map_err(|(span, message)| {
        Box::new(
            Diagnostic::error("E0729", span, message)
                .with_help("a host file holds one line such as `host = \"app\"`"),
        )
    })
}

/// Returns the value of the single `host` field of a parsed `stav.host.stav`
/// and the span of its string, or the span of a mistake and its message.
fn host_value(parsed: &stav::Parsed) -> Result<(String, Span), (Span, &'static str)> {
    let mut items = parsed.file().items();
    let Some(item) = items.next() else {
        return Err((Span { start: 0, end: 0 }, "the host file names no host"));
    };
    if let Some(extra) = items.next() {
        return Err((
            extra.syntax().span(),
            "a host file holds nothing but the `host` field",
        ));
    }
    let Item::Stmt(Stmt::Attr(attr)) = item else {
        return Err((
            item.syntax().span(),
            "a host file holds only the `host` field",
        ));
    };
    let mut keys = attr.path().into_iter().flat_map(|path| path.keys());
    let is_host = match (keys.next(), keys.next()) {
        (Some(Key::Name(name)), None) => name.text() == "host",
        (Some(Key::Str(name)), None) => name.value().as_deref() == Some("host"),
        _ => false,
    };
    if !is_host {
        let span = attr
            .path()
            .map_or(attr.syntax().span(), |path| path.syntax().span());
        return Err((span, "a host file holds only the `host` field"));
    }
    match attr.value() {
        Some(Expr::Str(string)) => match string.value() {
            Some(value) => Ok((value, string.syntax().span())),
            None => Err((
                string.syntax().span(),
                "the `host` field is not a plain string",
            )),
        },
        Some(other) => Err((other.syntax().span(), "the `host` field is not a string")),
        None => Err((attr.syntax().span(), "the `host` field has no value")),
    }
}

/// Reads `text`, written at `span` by a file or `stav.host.stav` in `dir`, as a
/// reference.
fn reference(text: &str, dir: &Path, span: Span) -> Result<Reference, Box<Diagnostic>> {
    resolve(HostRef::parse(text, span)?, dir, span)
}

fn resolve(reference: HostRef<'_>, dir: &Path, span: Span) -> Result<Reference, Box<Diagnostic>> {
    let text = match reference {
        HostRef::Name(name) => return Ok(Reference::Name(name.to_owned())),
        HostRef::Url(url) => {
            validate_interface_url(url).map_err(|message| {
                Box::new(Diagnostic::error("E0729", span, message).with_help(
                    "use a valid HTTPS server name and optional numeric port, without user information",
                ))
            })?;
            return Ok(Reference::Url(url.to_owned()));
        }
        HostRef::Path(path) => path,
    };
    let bound = repository(dir).unwrap_or(dir);
    let joined = dir.join(text);
    let resolved = joined.canonicalize();
    let boundary_path = match &resolved {
        Ok(path) => path.clone(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let target = stav::packages::file_link_paths(&joined)
                .last()
                .unwrap_or_else(|| joined.clone());
            // The missing suffix cannot be canonicalized, but an existing
            // parent may lead outside through a directory link.
            target
                .ancestors()
                .skip(1)
                .find_map(|parent| {
                    let real = parent.canonicalize().ok()?;
                    Some(normalize(&real.join(target.strip_prefix(parent).ok()?)))
                })
                .unwrap_or_else(|| normalize(&target))
        }
        Err(_) => normalize(&joined),
    };
    if relative_to_directory(&boundary_path, bound).is_none() {
        let message = match repository(dir) {
            Some(_) => format!("the path `{text}` leads outside the repository"),
            None => format!("the path `{text}` leads outside the directory that names it"),
        };
        return Err(Box::new(Diagnostic::error("E0729", span, message)));
    }
    // Keep the selected spelling for role checks and failed reads. A
    // missing directory followed by `..` must still fail at lookup.
    if resolved.is_ok()
        || !joined
            .symlink_metadata()
            .is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound)
    {
        check_referenced_interface(&joined)
            .map_err(|message| Box::new(Diagnostic::error("E0729", span, message)))?;
    }
    Ok(Reference::Path(resolved.unwrap_or_else(|_| {
        unsaved_target(&joined).unwrap_or(joined)
    })))
}

/// Returns the path that the file `path` will have once it is saved, so that
/// every spelling and every link names an unsaved file alike. Returns `None`
/// when its directory does not exist.
fn unsaved_target(path: &Path) -> Option<PathBuf> {
    let target = stav::packages::file_target_until(path, |_| false)?;
    let dir = target.parent()?.canonicalize().ok()?;
    Some(dir.join(target.file_name()?))
}

/// Checks the request URI and TLS server name before a URL selects a cached interface.
fn validate_interface_url(url: &str) -> Result<(), &'static str> {
    let uri: ureq::http::Uri = url.parse().map_err(|_| "invalid host interface URL")?;
    let authority = uri
        .authority()
        .ok_or("the host interface URL has no host")?;
    if authority.as_str().contains('@') {
        return Err("the host interface URL contains user information");
    }
    let host = authority.host();
    // The URI parser returns no port for both an omitted port and an invalid one.
    if let Some(port) = authority.as_str()[host.len()..].strip_prefix(':')
        && !port.is_empty()
        && authority.port().is_none()
    {
        return Err("the host interface URL has an invalid port");
    }
    let name = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    rustls_pki_types::ServerName::try_from(name)
        .map_err(|_| "the host interface URL has an invalid server name")?;
    Ok(())
}

/// Returns the import root of the file at `path` when it is checked
/// against a host interface: the root of the repository that holds it, so
/// that it may import any file of the repository as the application does,
/// or its directory outside a repository. The home directory is never the
/// root, even when it is a repository. `path` is used as it is given,
/// without resolving symbolic links, so that the root contains it.
pub fn import_root(path: &Path) -> PathBuf {
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let home = env::var_os("HOME").map(PathBuf::from);
    dir.ancestors()
        .take_while(|ancestor| home.as_deref() != Some(*ancestor))
        .find(|ancestor| is_repository(ancestor))
        .unwrap_or(dir)
        .to_path_buf()
}

/// Returns the nearest directory from `dir` upward that holds `.git` or
/// `.jj`.
fn repository(dir: &Path) -> Option<&Path> {
    dir.ancestors().find(|dir| is_repository(dir))
}

/// Returns whether `dir` is the root of a repository.
fn is_repository(dir: &Path) -> bool {
    dir.join(".git").exists() || dir.join(".jj").exists()
}

/// Reads the interface `text` from the file `origin` for files under the
/// import root `root`. When `origin` lies inside `root`, the files that its
/// `#! values-from` directives name are read with `loader`, relative to it.
///
/// # Errors
///
/// Returns `E0727` if the origin selects a current or legacy package manifest or lock
/// or cannot name a regular file, including an unsaved file in an existing
/// directory. Otherwise returns any errors reported by
/// [`Host::from_selected_interface`].
pub fn read_host(
    origin: &Path,
    text: &str,
    loader: impl Loader + 'static,
    root: &Path,
) -> Result<(Host, RootSpec), Diagnostics> {
    read_host_within(origin, text, loader, root, stav::MAX_SOURCE_LEN)
}

/// Does what [`read_host`] does for a host with the size limit
/// `max_source_len`, which the files that the directives name follow too.
///
/// # Errors
///
/// Returns the errors of [`read_host`].
pub fn read_host_within(
    origin: &Path,
    text: &str,
    loader: impl Loader + 'static,
    root: &Path,
    max_source_len: usize,
) -> Result<(Host, RootSpec), Diagnostics> {
    let (name, selected, path) = located(origin, text, root)?;
    let root = ImportRoot::new(root);
    let at = path.as_ref().map(|path| (&root, path));
    Host::from_interface_within(&name, text, loader, &selected, at, max_source_len)
}

/// Checks the interface `text` from the file `origin` for its author, and
/// returns the warnings about it. Takes the arguments of [`read_host_within`].
///
/// # Errors
///
/// Returns the errors of [`read_host`].
pub fn check_host(
    origin: &Path,
    text: &str,
    loader: impl Loader + 'static,
    root: &Path,
    max_source_len: usize,
) -> Result<Diagnostics, Diagnostics> {
    let (name, selected, path) = located(origin, text, root)?;
    let root = ImportRoot::new(root);
    let at = path.as_ref().map(|path| (&root, path));
    Host::check_selected_interface(&name, text, loader, &selected, at, max_source_len)
}

/// Returns the name, the verified spelling and the path inside `root` of
/// the interface file `origin`.
fn located(
    origin: &Path,
    text: &str,
    root: &Path,
) -> Result<(String, PathBuf, Option<RelPath>), Diagnostics> {
    let name = origin.display().to_string();
    if let Err(message) = check_supplied_interface(origin) {
        let diagnostic = Diagnostic::error("E0727", Span { start: 0, end: 0 }, message);
        return Err(Diagnostics::single(name, text, diagnostic));
    }
    let selected = reserved_spelling(origin.to_owned());
    let path = place(&selected, root);
    Ok((name, selected, path))
}

/// Returns the path of `file` inside the directory `root`, or `None` when
/// it lies outside.
fn place(file: &Path, root: &Path) -> Option<RelPath> {
    let cwd = env::current_dir().ok()?;
    let file = cwd.join(file);
    let parent = file.parent()?;
    let parent = parent.canonicalize().unwrap_or_else(|_| parent.to_owned());
    let root = cwd.join(root);
    let root = root.canonicalize().unwrap_or(root);
    let relative = relative_to_directory(&parent, &root)?;
    RelPath::new(relative.join(file.file_name()?))
}

/// Returns the suffix under the directory, allowing another spelling of
/// the same ancestor. Only the prefix is a directory identity check. Host
/// references can name files that an ordinary module loader would exclude.
fn relative_to_directory(path: &Path, directory: &Path) -> Option<PathBuf> {
    if path
        .components()
        .chain(directory.components())
        .any(|part| part == Component::ParentDir)
    {
        return None;
    }
    if let Ok(relative) = path.strip_prefix(directory)
        && !relative.has_root()
    {
        return Some(relative.to_owned());
    }
    stav::packages::relative_to_directory(path, directory)
}

/// Resolves the `.` and `..` components of `path` without reading the
/// filesystem, for a path whose file may not exist yet.
pub fn normalize(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other),
        }
    }
    normal
}

fn check_interface_path(
    path: &Path,
    supplied: bool,
    lookup_error: Option<&std::io::Error>,
) -> Result<(), String> {
    let role = if supplied {
        reserved_path(path).map_err(|error| error.to_string())
    } else {
        reserved_path_on_disk(path).map_err(|inspection| match lookup_error {
            Some(lookup) if lookup.kind() != inspection.kind() => format!("{lookup}. {inspection}"),
            _ => inspection.to_string(),
        })
    }?;
    let Some(role) = role else {
        return Ok(());
    };
    let reason = if stav::manifest::is_manifest(&role) {
        "a package manifest cannot serve as a host interface"
    } else if stav::lock::is_lock(&role) {
        "a package lock cannot serve as a host interface"
    } else if role.ends_with(stav::lock::LEGACY_FILE_NAME) {
        &format!(
            "a legacy package lock cannot serve as a host interface: {}",
            stav::packages::legacy_lock_help(&role)
        )
    } else {
        LEGACY_INTERFACE_ERROR
    };
    let shown = path.display();
    if let Some(error) = lookup_error {
        if !supplied || role.symlink_metadata().is_ok() {
            return Err(format!("cannot read `{shown}`: {error}. {reason}"));
        }
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(format!("cannot read `{shown}`: {error}"));
        }
    }
    Err(format!("cannot use `{shown}`: {reason}"))
}

fn check_supplied_interface(path: &Path) -> Result<(), String> {
    let metadata = path.metadata();
    check_interface_path(path, true, metadata.as_ref().err())?;
    match metadata {
        Ok(metadata) if metadata.is_file() => Ok(()),
        Ok(_) => Err(format!("`{}` is not a regular file", path.display())),
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && stav::packages::file_target_until(path, |_| false).is_some() =>
        {
            Ok(())
        }
        Err(error) => Err(format!("cannot read `{}`: {error}", path.display())),
    }
}

fn check_referenced_interface(path: &Path) -> Result<(), String> {
    let metadata = path.metadata();
    check_interface_path(path, false, metadata.as_ref().err())?;
    // A reference to a missing reserved filename still reports the lookup
    // failure at the reference. A cached link to it cannot be refreshed.
    if let Err(error) = metadata
        && reserved_path(path)
            .map_err(|error| error.to_string())?
            .is_some()
    {
        return Err(format!("cannot read `{}`: {error}", path.display()));
    }
    Ok(())
}

/// Reads the regular file at `path`, which must hold UTF-8 text of at most
/// `limit` bytes. The file's type is checked before it is opened, because
/// opening a FIFO blocks.
pub(crate) fn read_limited(path: &Path, limit: u64) -> Result<String, String> {
    let metadata = fs::metadata(path);
    check_interface_path(path, false, metadata.as_ref().err())?;
    let shown = path.display();
    let metadata = metadata.map_err(|error| format!("cannot read `{shown}`: {error}"))?;
    if !metadata.is_file() {
        return Err(format!("`{shown}` is not a regular file"));
    }
    let too_large = || format!("`{shown}` is larger than 4 MiB");
    if metadata.len() > limit {
        return Err(too_large());
    }
    let file = File::open(path).map_err(|error| format!("cannot read `{shown}`: {error}"))?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read `{shown}`: {error}"))?;
    if bytes.len() as u64 > limit {
        return Err(too_large());
    }
    String::from_utf8(bytes).map_err(|_| format!("`{shown}` is not UTF-8 text"))
}

/// Where interfaces are installed, and where copies of interfaces named by
/// a URL are cached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    data_dirs: Vec<PathBuf>,
    cache_dir: PathBuf,
}

/// An interface that a [`Store`] read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// The text of the interface.
    pub text: String,
    /// For the copy of a URL, the seconds since it was last checked.
    pub age: Option<u64>,
    /// The file that was read, to show where the interface comes from.
    pub origin: PathBuf,
}

/// Reads the interface that `reference` names. A path is read as it is, so
/// it needs no store, and a name or a URL is read from `store`.
///
/// # Errors
///
/// Returns a message when a name or a URL has no store, and the errors of
/// [`Store::read`].
///
/// # Examples
///
/// ```
/// use stav_lsp::interface::{Reference, read};
///
/// # let dir = std::env::temp_dir().join(format!("stav-lsp-doc-{}", std::process::id()));
/// # std::fs::create_dir_all(&dir).unwrap();
/// let path = dir.join("app.stav");
/// std::fs::write(&path, "#! interface 1 stav 0.6.0\n#! root Config\n").unwrap();
/// let loaded = read(None, &Reference::Path(path.clone())).unwrap();
/// assert!(loaded.text.starts_with("#! interface"));
/// assert_eq!(loaded.origin, path);
/// assert!(read(None, &Reference::Name("app".into())).is_err());
/// # std::fs::remove_dir_all(&dir).unwrap();
/// ```
pub fn read(store: Option<&Store>, reference: &Reference) -> Result<Loaded, String> {
    match (reference, store) {
        (Reference::Path(path), _) => Ok(Loaded {
            text: read_limited(path, MAX_SIZE)?,
            age: None,
            origin: path.clone(),
        }),
        (_, Some(store)) => store.read(reference),
        (_, None) => {
            Err("no data or cache directory is known, because `HOME` is not set".to_owned())
        }
    }
}

impl Store {
    /// Returns the store of the current user: installed interfaces in
    /// `$XDG_DATA_HOME` and then `$XDG_DATA_DIRS`, and cached copies in
    /// `$XDG_CACHE_HOME/stav`. An unset, empty or relative variable takes
    /// its default, `~/.local/share`, `/usr/local/share:/usr/share` and
    /// `~/.cache`. Returns `None` when the data or the cache directory has
    /// no value and `$HOME` is not set either.
    pub fn from_env() -> Option<Store> {
        Self::from_vars(|name| env::var_os(name))
    }

    /// Returns the store that the environment variables that `var` returns
    /// describe.
    fn from_vars(var: impl Fn(&str) -> Option<OsString>) -> Option<Store> {
        let absolute = |name: &str| {
            var(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let home = absolute("HOME");
        let data_home = absolute("XDG_DATA_HOME")
            .or_else(|| home.as_ref().map(|home| home.join(".local").join("share")))?;
        let cache_home =
            absolute("XDG_CACHE_HOME").or_else(|| home.as_ref().map(|home| home.join(".cache")))?;
        let mut data_dirs = vec![data_home];
        let listed: Vec<PathBuf> = var("XDG_DATA_DIRS")
            .map(|dirs| {
                env::split_paths(&dirs)
                    .filter(|path| path.is_absolute())
                    .collect()
            })
            .unwrap_or_default();
        match listed.is_empty() {
            true => data_dirs.extend(["/usr/local/share", "/usr/share"].map(PathBuf::from)),
            false => data_dirs.extend(listed),
        }
        Some(Store::new(data_dirs, cache_home.join("stav")))
    }

    /// Returns a store with explicit directories. The first of `data_dirs`
    /// stands for `$XDG_DATA_HOME` and the others for `$XDG_DATA_DIRS`.
    /// `cache_dir` is the cache directory of Stav, and copies are kept in
    /// its `hosts` directory.
    pub fn new(data_dirs: Vec<PathBuf>, cache_dir: PathBuf) -> Store {
        Store {
            data_dirs,
            cache_dir,
        }
    }

    /// Reads the interface that `reference` names. A name is looked up in
    /// the data directories in order, and a path is read as it is. For a
    /// URL, the cached copy is read, and the network is never touched.
    ///
    /// # Errors
    ///
    /// Returns a message when no installed interface has the name, when a
    /// URL has no cached copy, and when the file is not a regular file, is
    /// larger than 4 MiB or is not UTF-8.
    pub fn read(&self, reference: &Reference) -> Result<Loaded, String> {
        match reference {
            Reference::Name(name) => {
                let relative = Path::new("stav").join("hosts").join(format!("{name}.stav"));
                let mut first_failure = None;
                for dir in &self.data_dirs {
                    let path = dir.join(&relative);
                    match path.metadata() {
                        Ok(_) => {
                            return Ok(Loaded {
                                text: read_limited(&path, MAX_SIZE)?,
                                age: None,
                                origin: path,
                            });
                        }
                        Err(error) if path.is_symlink() => {
                            check_interface_path(&path, false, Some(&error))?;
                            first_failure.get_or_insert_with(|| {
                                format!("cannot read `{}`: {error}", path.display())
                            });
                        }
                        Err(_) => {}
                    }
                }
                Err(first_failure
                    .unwrap_or_else(|| format!("no interface named `{name}` is installed")))
            }
            Reference::Path(_) => read(None, reference),
            Reference::Url(url) => {
                let path = self.checked_cache_path(url)?;
                if !path.exists() {
                    return Err(format!("no copy of `{url}` is cached"));
                }
                let content = read_limited(&path, MAX_HEADER_LINE + MAX_SIZE)?;
                let cached = Cached::parse(&content)
                    .ok_or_else(|| format!("the cached copy of `{url}` is damaged"))?;
                Ok(Loaded {
                    text: cached.text,
                    age: Some(now().saturating_sub(cached.header.checked)),
                    origin: path,
                })
            }
        }
    }

    /// Returns whether the cached copy of `url` was last checked an hour
    /// ago or earlier, or there is no copy that can be read. A path that
    /// cannot be selected as an interface is never due for a download.
    pub fn is_due(&self, url: &str) -> bool {
        self.checked_cache_path(url)
            .is_ok_and(|path| Self::read_header(&path).is_none_or(|h| is_due(h.checked, now())))
    }

    /// Downloads `url` or revalidates its cached copy, and updates the
    /// copy. A copy is revalidated with a conditional request. Returns
    /// whether the text of the copy changed.
    ///
    /// # Errors
    ///
    /// Returns a message when the request fails, when the server answers
    /// with a status other than `200` or `304`, and when the copy cannot be
    /// written. The cached copy is then left as it was.
    pub fn refresh(&self, url: &str) -> Result<bool, String> {
        let path = self.checked_cache_path(url)?;
        let old = read_limited(&path, MAX_HEADER_LINE + MAX_SIZE)
            .ok()
            .and_then(|content| Cached::parse(&content));
        let answer = request(url, old.as_ref().map(|old| &old.header))?;
        let (copy, changed) = update(old, answer, now())?;
        write_atomically(&path, &copy.render())?;
        Ok(changed)
    }

    /// Returns the path of the cached copy of `url`.
    fn cache_path(&self, url: &str) -> PathBuf {
        let hash = blake3::hash(url.as_bytes());
        self.cache_dir
            .join("hosts")
            .join(format!("{}.stav", hash.to_hex()))
    }

    /// Returns the cache path if it can be selected as an interface.
    pub(crate) fn checked_cache_path(&self, url: &str) -> Result<PathBuf, String> {
        let path = self.cache_path(url);
        // The hash filename is ordinary. A file link can select a package document.
        if path.is_symlink() {
            check_referenced_interface(&path)?;
        }
        Ok(path)
    }

    /// Reads only the first line of a checked cache path.
    fn read_header(path: &Path) -> Option<Header> {
        if !fs::metadata(path).ok()?.is_file() {
            return None;
        }
        let mut line = String::new();
        BufReader::new(File::open(path).ok()?.take(MAX_HEADER_LINE))
            .read_line(&mut line)
            .ok()?;
        Header::parse(line.strip_suffix('\n')?)
    }
}

/// Returns whether a copy last checked at `checked` is due a revalidation
/// at `now`, both in seconds since the Unix epoch. A copy checked in the
/// future is due, so that a wrong clock cannot keep a copy forever.
fn is_due(checked: u64, now: u64) -> bool {
    now.checked_sub(checked).is_none_or(|age| age >= FRESH_FOR)
}

/// Returns the current time in seconds since the Unix epoch.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// The first line of a cached copy: the validators that the server sent
/// and the time of the last check.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Header {
    etag: Option<String>,
    last_modified: Option<String>,
    /// When the copy was last checked, in seconds since the Unix epoch.
    checked: u64,
}

impl Header {
    /// Reads a header from its JSON line.
    fn parse(line: &str) -> Option<Header> {
        let value: Value = serde_json::from_str(line).ok()?;
        let text = |name: &str| match &value[name] {
            Value::Null => Some(None),
            Value::String(text) => Some(Some(text.clone())),
            _ => None,
        };
        Some(Header {
            etag: text("etag")?,
            last_modified: text("last_modified")?,
            checked: value["checked"].as_u64()?,
        })
    }

    /// Returns the JSON line of the header, without a line feed.
    fn line(&self) -> String {
        json!({
            "etag": self.etag,
            "last_modified": self.last_modified,
            "checked": self.checked,
        })
        .to_string()
    }

    /// Returns the headers of a conditional request for the copy.
    fn conditions(&self) -> Vec<(&'static str, &str)> {
        let mut conditions = Vec::new();
        if let Some(etag) = &self.etag {
            conditions.push(("If-None-Match", etag.as_str()));
        }
        if let Some(last_modified) = &self.last_modified {
            conditions.push(("If-Modified-Since", last_modified.as_str()));
        }
        conditions
    }
}

/// A cached copy of an interface named by a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cached {
    header: Header,
    text: String,
}

impl Cached {
    /// Reads a copy from the content of its file.
    fn parse(content: &str) -> Option<Cached> {
        let (line, text) = content.split_once('\n')?;
        Some(Cached {
            header: Header::parse(line)?,
            text: text.to_owned(),
        })
    }

    /// Returns the content of the file of the copy.
    fn render(&self) -> String {
        format!("{}\n{}", self.header.line(), self.text)
    }
}

/// What a server answered to a request for an interface.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Answer {
    /// `304`: the copy is current.
    NotModified,
    /// `200`: the interface and its validators.
    Content {
        text: String,
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

/// Returns the copy to cache after `answer` at `now`, and whether its text
/// differs from the text of `old`.
fn update(old: Option<Cached>, answer: Answer, now: u64) -> Result<(Cached, bool), String> {
    match answer {
        Answer::NotModified => {
            let mut copy = old.ok_or("the server answered 304 to a request without a copy")?;
            copy.header.checked = now;
            Ok((copy, false))
        }
        Answer::Content {
            text,
            etag,
            last_modified,
        } => {
            let changed = old.is_none_or(|old| old.text != text);
            let header = Header {
                etag,
                last_modified,
                checked: now,
            };
            Ok((Cached { header, text }, changed))
        }
    }
}

/// Requests `url`, conditionally when `old` is the header of a copy.
fn request(url: &str, old: Option<&Header>) -> Result<Answer, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        .https_only(true)
        .max_redirects(MAX_REDIRECTS)
        .http_status_as_error(false)
        .user_agent(concat!("stav/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut request = agent.get(url);
    for (name, value) in old.map(Header::conditions).unwrap_or_default() {
        request = request.header(name, value);
    }
    let mut response = request.call().map_err(|error| error.to_string())?;
    let validator = |name: &str| {
        response
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .filter(|value| value.len() <= MAX_HEADER_VALUE)
            .map(str::to_owned)
    };
    match response.status().as_u16() {
        304 => Ok(Answer::NotModified),
        200 => {
            let etag = validator("etag");
            let last_modified = validator("last-modified");
            let body = response
                .body_mut()
                .with_config()
                .limit(MAX_SIZE)
                .read_to_vec()
                .map_err(|error| error.to_string())?;
            let text = String::from_utf8(body).map_err(|_| format!("`{url}` is not UTF-8 text"))?;
            Ok(Answer::Content {
                text,
                etag,
                last_modified,
            })
        }
        status => Err(format!("the server answered `{url}` with status {status}")),
    }
}

/// Writes `content` to a temporary file next to `path` and renames it into
/// place, so that a reader sees either the old or the new content.
fn write_atomically(path: &Path, content: &str) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or(Path::new("."));
    let failed = |error: std::io::Error| format!("cannot write `{}`: {error}", path.display());
    fs::create_dir_all(dir).map_err(failed)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temporary = dir.join(format!(
        ".{name}.{}.{}.tmp",
        process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let written = fs::write(&temporary, content).and_then(|()| fs::rename(&temporary, path));
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(failed(error));
    }
    Ok(())
}

#[cfg(test)]
#[path = "interface_tests.rs"]
mod tests;
