//! The packages a root imports: its manifest, its lock and the cache.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use crate::Span;
use crate::diagnostic::{Diagnostic, Diagnostics};
use crate::lock::{Lock, LockEntry};
use crate::manifest::{self, Dep};
use crate::{LoadError, MAX_SOURCE_LEN, RelPath, tree_hash};

/// Returns the manifest selected by a path and its forward file symlink chain.
/// A requested `stav.pkg` selects that legacy path directly. Otherwise the
/// first `stav.pkg.stav` takes precedence over the first `stav.pkg`.
/// A missing final entry may take its requested role in an existing directory.
/// Returns `Ok(None)` when no such entry selects a manifest.
///
/// Directory components are resolved by the filesystem. The result identifies
/// the file's role and does not establish that it may be read.
///
/// # Errors
///
/// Returns an error if a case variant cannot be distinguished from a separate
/// hard link, a lookup fails during inspection, or the role remains unresolved
/// after inspecting 64 paths.
pub fn manifest_path(path: &Path) -> io::Result<Option<PathBuf>> {
    selected_manifest(path, true)
        .map_err(|error| error.into_io_error(path.metadata().err().as_ref()))
}

/// Selects a manifest as in [`manifest_path`], using only entries on disk.
/// A dangling link can select a role by its stored name. A missing target
/// supplies no role of its own. If a non-directory component prevents a final
/// entry from existing and all stored names were ordinary, returns `Ok(None)`.
///
/// # Errors
///
/// Reports failures of the role inspection, including any previously verified
/// legacy name. Callers reporting a failed read retain its own lookup error.
pub fn manifest_path_on_disk(path: &Path) -> io::Result<Option<PathBuf>> {
    match selected_manifest(path, false) {
        Err(error)
            if error.legacy.is_none() && error.cause.kind() == io::ErrorKind::NotADirectory =>
        {
            Ok(None)
        }
        result => result.map_err(|error| error.into_io_error(None)),
    }
}

struct ManifestInspectionError {
    cause: io::Error,
    legacy: Option<PathBuf>,
}

impl ManifestInspectionError {
    fn into_io_error(self, lookup: Option<&io::Error>) -> io::Error {
        let mut error = self.cause;
        if let Some(lookup) = lookup
            && lookup.kind() != error.kind()
        {
            error = io::Error::new(error.kind(), format!("{lookup}. {error}"));
        }
        if let Some(legacy) = self.legacy {
            error = io::Error::new(
                error.kind(),
                format!(
                    "{error}. `{}` was renamed to `{}`",
                    legacy.display(),
                    manifest::FILE_NAME
                ),
            );
        }
        error
    }
}

fn selected_manifest(
    path: &Path,
    allow_unsaved: bool,
) -> Result<Option<PathBuf>, ManifestInspectionError> {
    let mut legacy = None;
    let mut hop = path.to_owned();
    for index in 0..64 {
        let stored = stored_manifest_name(&hop, allow_unsaved)
            .map_err(|error| {
                if index == 0 && error.raw_os_error().is_none() {
                    return error;
                }
                let action = if index == 0 {
                    "cannot inspect"
                } else {
                    "while following"
                };
                io::Error::new(
                    error.kind(),
                    format!("{action} `{}`: {error}", path.display()),
                )
            })
            .map_err(|cause| ManifestInspectionError {
                cause,
                legacy: legacy.take(),
            })?;
        let spelled = stored.map(|name| with_stored_name(&hop, &name));
        if let Some(role) = spelled {
            if manifest::is_manifest(&role) {
                return Ok(Some(role));
            }
            if role.ends_with("stav.pkg") {
                // Revisiting the first legacy entry closes a cycle with no current name.
                if index == 0 || legacy.as_ref() == Some(&role) {
                    return Ok(Some(role));
                }
                legacy.get_or_insert(role);
            }
        }
        let Some(next) = link_target(&hop, path).map_err(|cause| ManifestInspectionError {
            cause,
            legacy: legacy.take(),
        })?
        else {
            return Ok(legacy);
        };
        hop = next;
    }
    Err(ManifestInspectionError {
        cause: link_error(path, "file link inspection limit reached (64 paths)"),
        legacy,
    })
}

/// Yields the selected path followed by the targets of successive file symlinks.
///
/// Relative targets are joined to the link's parent. Iteration stops when the
/// final component cannot be read as a link or after yielding 64 paths.
/// A filesystem alias of a stored manifest is yielded with its reserved spelling.
pub fn file_link_paths(path: &Path) -> impl Iterator<Item = PathBuf> {
    requested_file_link_paths(path).map(manifest_spelling)
}

/// Walks the same file links as [`file_link_paths`], retaining the requested
/// basename of each hop so an editor can match its open buffer by spelling.
pub fn requested_file_link_paths(path: &Path) -> impl Iterator<Item = PathBuf> {
    std::iter::successors(Some(path.to_owned()), |hop| {
        link_target(hop.components().as_path(), path).ok().flatten()
    })
    .take(64)
}

/// Reads metadata for a package entry with the requested spelling on disk.
/// A dangling symlink has metadata of its own.
///
/// # Errors
///
/// Returns `NotFound` for a different spelling and propagates errors looking
/// up the entry or verifying its name in the parent directory.
pub fn exact_entry_metadata(path: &Path) -> io::Result<fs::Metadata> {
    entry_metadata(path, true)
}

/// Looks up a known package entry for reading. A missing or differently
/// spelled entry returns `None`. If the entry can be looked up but its
/// directory denies listing, the successful lookup is sufficient for a read.
/// With `follow_links`, returns the target's metadata after checking the link's name.
/// Use [`exact_entry_metadata`] before modifying an entry.
///
/// # Errors
///
/// Propagates other errors from looking up the entry or checking its spelling.
pub fn read_entry_metadata(path: &Path, follow_links: bool) -> io::Result<Option<fs::Metadata>> {
    let entry = entry_metadata(path, false).and_then(|entry| {
        if follow_links && entry.is_symlink() {
            path.metadata()
        } else {
            Ok(entry)
        }
    });
    match entry {
        Ok(entry) => Ok(Some(entry)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn entry_metadata(path: &Path, require_exact: bool) -> io::Result<fs::Metadata> {
    let metadata = path.symlink_metadata()?;
    match stored_name(path, &metadata) {
        Ok(Some(name)) if Some(name.as_os_str()) == path.file_name() => Ok(metadata),
        Ok(_) => Err(io::ErrorKind::NotFound.into()),
        Err(error)
            if error.kind() == io::ErrorKind::PermissionDenied
                && (!require_exact || has_distinct_case(path, &metadata)) =>
        {
            Ok(metadata)
        }
        Err(error) => Err(error),
    }
}

/// Returns the stored spelling of each verifiable directory entry in `path`.
/// Links retain their own names, including dangling links and separate hard
/// links. Missing or unverifiable components, separators and `..` are kept.
pub fn stored_path(path: &Path) -> PathBuf {
    let mut result = OsString::new();
    let mut rest = path.as_os_str().as_encoded_bytes();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                result.push(prefix.as_os_str());
                rest = &rest[prefix.as_os_str().len()..];
            }
            Component::Normal(name) => {
                // Between entry names the original path contains only
                // separators and dot components. Keep those verbatim.
                let Some(start) = rest
                    .windows(name.len())
                    .position(|part| part == name.as_encoded_bytes())
                else {
                    return path.to_owned();
                };
                let Ok(gap) = std::str::from_utf8(&rest[..start]) else {
                    return path.to_owned();
                };
                result.push(gap);
                let mut requested = result.clone();
                requested.push(name);
                let requested = Path::new(&requested);
                let stored = requested
                    .symlink_metadata()
                    .and_then(|entry| stored_name(requested, &entry));
                result.push(stored.ok().flatten().as_deref().unwrap_or(name));
                rest = &rest[start + name.len()..];
            }
            _ => {}
        }
    }
    let Ok(trailing) = std::str::from_utf8(rest) else {
        return path.to_owned();
    };
    result.push(trailing);
    result.into()
}

/// Returns the portion of an absolute path below an absolute directory, using
/// stored entry names where available. Ordinary and verbatim Windows paths
/// can name the same drive or UNC share. Links retain their own names. Returns
/// `None` for paths outside the directory, relative paths or parent steps.
pub fn relative_to_directory(path: &Path, root: &Path) -> Option<PathBuf> {
    if !root.is_absolute()
        || !path.is_absolute()
        || path.iter().chain(root.iter()).any(|p| p == "..")
    {
        return None;
    }
    let path = stored_path(path);
    let root = stored_path(root);
    let mut parts = path.components();
    let mut directories = root.components();
    #[cfg(windows)]
    {
        use std::path::Prefix::UNC;

        let same_volume = match (
            directory_volume(&mut parts)?,
            directory_volume(&mut directories)?,
        ) {
            (UNC(server, share), UNC(root_server, root_share)) => {
                same_unc_name(server, root_server) && same_unc_name(share, root_share)
            }
            (volume, root_volume) => volume == root_volume,
        };
        if !same_volume {
            return None;
        }
    }
    let mut prefix = PathBuf::new();
    let mut base = PathBuf::new();
    for expected in &mut directories {
        let actual = parts.next()?;
        prefix.push(actual);
        base.push(expected);
        if actual != expected && !same_directory_spelling(&prefix, &base) {
            return None;
        }
    }
    Some(parts.as_path().to_owned())
}

#[cfg(windows)]
fn same_unc_name(left: &OsStr, right: &OsStr) -> bool {
    if left.eq_ignore_ascii_case(right) {
        return true;
    }
    let (Some(left), Some(right)) = (left.to_str(), right.to_str()) else {
        return false;
    };
    // Accept reciprocal case pairs within one UTF-16 unit. Expansions and
    // normalization cannot establish volume identity.
    let case_pair = |lower: char, upper: char| {
        lower.len_utf16() == 1
            && upper.len_utf16() == 1
            && lower.to_uppercase().eq([upper])
            && upper.to_lowercase().eq([lower])
    };
    let mut right = right.chars();
    left.chars().all(|a| {
        right
            .next()
            .is_some_and(|b| a == b || case_pair(a, b) || case_pair(b, a))
    }) && right.next().is_none()
}

#[cfg(windows)]
fn directory_volume<'a>(parts: &mut std::path::Components<'a>) -> Option<std::path::Prefix<'a>> {
    use std::path::Prefix;

    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => (parts.next()? == Component::RootDir)
            .then_some(Prefix::Disk(drive.to_ascii_uppercase())),
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            // A bare verbatim share has no RootDir component.
            if parts.clone().next() == Some(Component::RootDir) {
                parts.next();
            }
            Some(Prefix::UNC(server, share))
        }
        other => Some(other),
    }
}

#[cfg(unix)]
fn same_directory_spelling(path: &Path, root: &Path) -> bool {
    if !path.parent().is_some_and(|parent| {
        fs::read_dir(parent).is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied)
    }) {
        return false;
    }
    let Ok(entry) = path.symlink_metadata() else {
        return false;
    };
    if entry.is_symlink() {
        return same_entry_alias(path, root) && path.is_dir();
    }
    entry.is_dir()
        && root
            .symlink_metadata()
            .is_ok_and(|other| identity(&entry) == identity(&other))
}

#[cfg(not(unix))]
fn same_directory_spelling(_path: &Path, _root: &Path) -> bool {
    false
}

#[cfg(unix)]
fn identity(metadata: &fs::Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

fn same_entry(_metadata: &fs::Metadata, other: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        Ok(identity(_metadata) == identity(&other.symlink_metadata()?))
    }
    #[cfg(not(unix))]
    {
        other.symlink_metadata().map(|_| true)
    }
}

fn case_variant(name: &OsStr, other: &OsStr) -> bool {
    if name.is_ascii() && other.is_ascii() {
        return name.eq_ignore_ascii_case(other);
    }
    matches!((name.to_str(), other.to_str()), (Some(a), Some(b))
        if a.to_lowercase().to_uppercase() == b.to_lowercase().to_uppercase())
}

fn distinguishes_case(path: &Path, metadata: &fs::Metadata, variant: &OsStr) -> bool {
    if path.file_name() == Some(variant) {
        return false;
    }
    match same_entry(metadata, &path.with_file_name(variant)) {
        Ok(same) => !same,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

fn has_distinct_case(path: &Path, metadata: &fs::Metadata) -> bool {
    let Some(text) = path
        .file_name()
        .and_then(OsStr::to_str)
        .filter(|s| s.is_ascii())
    else {
        return false;
    };
    ascii_case_variants(text)
        .any(|variant| distinguishes_case(path, metadata, OsStr::new(&variant)))
}

fn ascii_case_variants(name: &str) -> impl Iterator<Item = String> + '_ {
    [name.to_ascii_lowercase(), name.to_ascii_uppercase()]
        .into_iter()
        .chain(name.bytes().enumerate().filter_map(|(index, byte)| {
            if !byte.is_ascii_alphabetic() {
                return None;
            }
            let mut mixed = name.to_owned();
            if byte.is_ascii_lowercase() {
                mixed[index..=index].make_ascii_uppercase();
            } else {
                mixed[index..=index].make_ascii_lowercase();
            }
            Some(mixed)
        }))
}

/// Whether two filenames in the same directory can be identified as aliases
/// without listing it. Compares the entries themselves, including symlinks.
/// A single link identifies an entry even for non-ASCII aliases. For multiple
/// links, ASCII case variants must yield more spellings than there are links.
/// An inconclusive lookup returns false.
#[cfg(unix)]
pub fn same_entry_alias(left: &Path, right: &Path) -> bool {
    let (Some(name), Some(other)) = (left.file_name(), right.file_name()) else {
        return false;
    };
    if left.parent() != right.parent()
        && !matches!((left.with_file_name(".").metadata(), right.with_file_name(".").metadata()),
            (Ok(a), Ok(b)) if identity(&a) == identity(&b))
    {
        return false;
    }
    let Ok(entry) = left.symlink_metadata() else {
        return false;
    };
    if entry.is_dir() || !same_entry(&entry, right).unwrap_or(false) {
        return false;
    }
    alias_evidence(left, name, other, &entry) == Some(true)
}

// The names already select the same inode in the same directory. A missing
// case variant distinguishes separate links. When every lookup agrees, an
// ASCII-insensitive lookup is proven only if the spellings outnumber the links.
#[cfg(unix)]
fn alias_evidence(path: &Path, name: &OsStr, other: &OsStr, entry: &fs::Metadata) -> Option<bool> {
    if name == other || entry.nlink() == 1 {
        return Some(true);
    }
    if !case_variant(name, other) {
        return Some(false);
    }
    let text = other.to_str()?;
    let mut spellings = BTreeSet::from([name.to_owned(), other.to_owned()]);
    for variant in ascii_case_variants(&text.to_ascii_lowercase()) {
        if spellings.insert(OsString::from(&variant)) {
            match same_entry(entry, &path.with_file_name(&variant)) {
                Ok(true) => {}
                Ok(false) => return Some(false),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(false),
                Err(_) => {
                    spellings.remove(OsStr::new(&variant));
                }
            }
        }
    }
    // ASCII aliases alone cannot prove that a filesystem also folds Unicode.
    (name.eq_ignore_ascii_case(other) && spellings.len() as u64 > entry.nlink()).then_some(true)
}

#[cfg(windows)]
fn expanded_name(path: &Path) -> Option<OsString> {
    use normpath::PathExt;
    use std::path::Prefix;

    // expand leaves verbatim paths unchanged. Use the drive or share for
    // the lookup only, preserving the original prefix in the returned path.
    let mut parts = path.components();
    let lookup;
    let path = match parts.next() {
        Some(Component::Prefix(prefix)) if prefix.kind().is_verbatim() => {
            let mut root = match prefix.kind() {
                Prefix::VerbatimDisk(drive) => PathBuf::from(format!("{}:\\", char::from(drive))),
                Prefix::VerbatimUNC(server, share) => Path::new(r"\\").join(server).join(share),
                _ => return None,
            };
            parts.next(); // The drive or share already includes the root.
            root.push(parts.as_path());
            lookup = root;
            &lookup
        }
        _ => path,
    };
    Some(path.expand().ok()?.file_name()?.to_owned())
}

// None means the lookup succeeded and only ordinary hard-link names remain,
// but the listing does not establish which one supplied the entry.
fn stored_name(path: &Path, _metadata: &fs::Metadata) -> io::Result<Option<OsString>> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    #[cfg(windows)]
    let expanded = expanded_name(path);
    #[cfg(windows)]
    let lookup = expanded.as_deref().unwrap_or(name);
    #[cfg(not(windows))]
    let lookup = name;
    let entries = match fs::read_dir(path.with_file_name(".")) {
        Ok(entries) => entries,
        #[cfg(windows)]
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied && lookup != name => {
            return Ok(Some(lookup.to_owned()));
        }
        Err(error) => return Err(error),
    };
    let mut candidates = Vec::new();
    for entry in entries {
        let entry = entry?;
        let stored = entry.file_name();
        if stored == name {
            return Ok(Some(stored));
        }
        let candidate = stored == lookup || case_variant(&stored, lookup);
        #[cfg(unix)]
        let candidate = (candidate
            || std::os::unix::fs::DirEntryExt::ino(&entry) == _metadata.ino())
            && same_entry(_metadata, &entry.path()).unwrap_or(false);
        if candidate {
            candidates.push(stored);
        }
    }
    if candidates.len() > 1 {
        if let Some(index) = candidates.iter().position(|stored| stored == lookup) {
            return Ok(Some(candidates.swap_remove(index)));
        }
        if candidates.iter().any(|stored| case_variant(stored, lookup)) {
            candidates.retain(|stored| case_variant(stored, lookup));
        } else if ![manifest::FILE_NAME, "stav.pkg"]
            .iter()
            .any(|marker| case_variant(lookup, OsStr::new(marker)))
        {
            candidates.retain(|stored| stored != manifest::FILE_NAME && stored != "stav.pkg");
            if candidates.len() > 1 {
                return Ok(None);
            }
        }
        if candidates.len() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ambiguous package entry spelling",
            ));
        }
    }
    candidates
        .pop()
        .map(Some)
        .ok_or_else(|| io::ErrorKind::NotFound.into())
}

/// Returns the stored spelling of a filename that can select a current or
/// legacy manifest. Other names and missing files keep their requested paths.
/// When listing is denied on Unix, a different spelling selects a reserved
/// name only when both lookups can be identified as aliases of one entry.
/// An ambiguous spelling is kept. Use [`manifest_path`] to select source files.
pub fn manifest_spelling(path: PathBuf) -> PathBuf {
    match stored_manifest_name(&path, false) {
        Ok(Some(name)) => with_stored_name(&path, &name),
        _ => path,
    }
}

/// Returns the parent of a file, retaining the spelling of its directory
/// prefix so that sibling names can be matched against editor buffers.
/// Paths without a final filename have the usual `Path::parent` behavior.
pub fn spelled_parent(path: &Path) -> Option<PathBuf> {
    let parent = path.parent()?;
    let mut prefix = parent.as_os_str().to_owned();
    if let Some(name) = path.file_name()
        && let Some(between) = path
            .as_os_str()
            .as_encoded_bytes()
            .strip_prefix(parent.as_os_str().as_encoded_bytes())
            .and_then(|tail| tail.strip_suffix(name.as_encoded_bytes()))
        && let Ok(separators) = std::str::from_utf8(between)
    {
        // Only separators and directory dots can lie between parent and name.
        prefix.push(separators);
    }
    Some(prefix.into())
}

fn with_stored_name(path: &Path, name: &OsStr) -> PathBuf {
    spelled_parent(path).unwrap_or_default().join(name)
}

// A custom short name can itself be a reserved spelling. Expansion then
// identifies the ordinary entry even when neither marker matches its long name.
#[cfg(any(windows, test))]
fn expanded_manifest_name<'a>(requested: &OsStr, expanded: Option<&'a OsStr>) -> Option<&'a OsStr> {
    expanded.filter(|stored| {
        !case_variant(requested, stored)
            && [manifest::FILE_NAME, "stav.pkg"].iter().any(|marker| {
                let marker = OsStr::new(marker);
                case_variant(requested, marker) || case_variant(stored, marker)
            })
    })
}

fn stored_manifest_name(path: &Path, allow_unsaved: bool) -> io::Result<Option<OsString>> {
    let Some(name) = path.file_name() else {
        return Ok(None);
    };
    let selected = match path.symlink_metadata() {
        Ok(selected) => selected,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let reserved = name == manifest::FILE_NAME || name == "stav.pkg";
            let can_be_file = allow_unsaved
                && reserved
                && path
                    .as_os_str()
                    .as_encoded_bytes()
                    .ends_with(name.as_encoded_bytes())
                && path.with_file_name(".").is_dir();
            return Ok(can_be_file.then(|| name.to_owned()));
        }
        Err(error) => return Err(error),
    };
    #[cfg(windows)]
    let expanded = expanded_name(path);
    #[cfg(windows)]
    if let Some(stored) = expanded_manifest_name(name, expanded.as_deref()) {
        return Ok(Some(stored.to_owned()));
    }
    #[cfg(windows)]
    let name = expanded.as_deref().unwrap_or(name);
    for marker in [manifest::FILE_NAME, "stav.pkg"] {
        let reserved = OsStr::new(marker);
        let similar = case_variant(name, reserved);
        let marker_entry = same_entry(&selected, &path.with_file_name(reserved));
        #[cfg(unix)]
        let possible_alias = match &marker_entry {
            Ok(same) => *same,
            Err(error) => error.kind() != io::ErrorKind::NotFound,
        };
        #[cfg(not(unix))]
        let possible_alias = false;
        if !similar && !possible_alias {
            continue;
        }
        match stored_name(path, &selected) {
            Ok(stored) => return Ok(stored),
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
            Err(error) => return Err(error),
        }
        if name == manifest::FILE_NAME || name == "stav.pkg" {
            return Ok(Some(name.to_owned()));
        }
        if selected.is_dir() {
            continue;
        }
        let same = match marker_entry {
            Ok(same) => same,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error),
        };
        #[cfg(unix)]
        let evidence = if same {
            alias_evidence(path, name, reserved, &selected)
        } else {
            Some(false)
        };
        #[cfg(not(unix))]
        let evidence = if !same || has_distinct_case(path, &selected) {
            Some(false)
        } else {
            None
        };
        match evidence {
            Some(true) => return Ok(Some(reserved.to_owned())),
            None if similar => {
                return Err(io::Error::other(format!(
                    "ambiguous manifest spelling `{}`: use the exact name `{marker}` or allow directory listing to distinguish a separate hard link",
                    path.display()
                )));
            }
            _ => {}
        }
    }
    Ok(None)
}

fn unlisted_case_alias(
    path: &Path,
    name: &OsStr,
    reserved: &OsStr,
    selected: &fs::Metadata,
) -> bool {
    #[cfg(unix)]
    if !selected.is_dir() {
        return same_entry_alias(path, &path.with_file_name(reserved));
    }
    case_variant(name, reserved)
        && !has_distinct_case(path, selected)
        && (name.is_ascii()
            || !(distinguishes_case(path, selected, &name.to_ascii_uppercase())
                || distinguishes_case(path, selected, &name.to_ascii_lowercase())))
        && same_entry(selected, &path.with_file_name(reserved)).unwrap_or(false)
}

/// Resolves a file or an unsaved filename whose parent directory exists.
/// Each file symlink must select a filename without a trailing separator or dot.
/// If `stop` recognizes a name, returns it before checking its backing entry.
/// This lets an editor check a manifest at its own name even with a broken link.
pub fn file_target_until(path: &Path, stop: impl Fn(&Path) -> bool) -> Option<Cow<'_, Path>> {
    let mut hop = Cow::Borrowed(path);
    for _ in 0..64 {
        let name = hop.file_name()?;
        if !hop
            .as_os_str()
            .as_encoded_bytes()
            .ends_with(name.as_encoded_bytes())
        {
            return None;
        }
        if stop(&hop) {
            return Some(hop);
        }
        match link_target(&hop, path).ok()? {
            Some(target) => hop = Cow::Owned(target),
            None => {
                let possible = match path.metadata() {
                    Ok(entry) => entry.is_file(),
                    Err(error) => {
                        error.kind() == io::ErrorKind::NotFound
                            && hop
                                .symlink_metadata()
                                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                            && hop.with_file_name(".").is_dir()
                    }
                };
                return possible.then_some(hop);
            }
        }
    }
    None
}

fn link_error(path: &Path, cause: impl std::fmt::Display) -> io::Error {
    io::Error::other(format!(
        "cannot determine the file role of `{}`: {cause}. Use a shorter path or a directly accessible filename",
        path.display()
    ))
}

enum FileLink {
    Path(PathBuf),
    #[cfg(target_os = "linux")]
    AnonymousFile,
    NoTarget,
}

#[cfg(target_os = "linux")]
fn is_procfs_link(link: &Path) -> io::Result<bool> {
    use rustix::fs::{Mode, OFlags, PROC_SUPER_MAGIC, fstatfs, open};

    // A bind mount can give the link and its parent different filesystem types.
    let fd = open(
        link,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(fstatfs(fd)?.f_type == PROC_SUPER_MAGIC)
}

#[cfg(target_os = "linux")]
fn proc_link_target(link: &Path, target: PathBuf, selected: &Path) -> io::Result<FileLink> {
    let bytes = target.as_os_str().as_encoded_bytes();
    let deleted = bytes.ends_with(b" (deleted)");
    let anonymous = target.is_relative()
        && (bytes.starts_with(b"pipe:[")
            || bytes.starts_with(b"socket:[")
            || bytes.starts_with(b"anon_inode:"));
    if target.is_absolute() || deleted || anonymous {
        let unverifiable = || link_error(selected, "the descriptor has no verifiable filename");
        let file = link.metadata().map_err(|_| unverifiable())?;
        if (deleted && file.nlink() == 0) || (anonymous && !deleted) {
            return Ok(FileLink::AnonymousFile);
        }
        // A deletion description can name a surviving hard link. For a named
        // descriptor the displayed entry itself must still identify the file,
        // even if another directory has been mounted over its parent.
        if deleted || !same_entry(&file, &target).unwrap_or(false) {
            return Err(unverifiable());
        }
    }
    Ok(FileLink::Path(target))
}

fn read_link(link: &Path, selected: &Path, existing_target: bool) -> io::Result<FileLink> {
    match link.read_link() {
        Ok(target) => {
            #[cfg(target_os = "linux")]
            if is_procfs_link(link).map_err(|error| link_error(selected, error))? {
                return proc_link_target(link, target, selected);
            }
            Ok(FileLink::Path(target))
        }
        Err(error) => match link.symlink_metadata() {
            Ok(entry) if entry.is_symlink() => Err(link_error(selected, error)),
            Err(_) if existing_target || selected.exists() => Err(link_error(selected, error)),
            _ => Ok(FileLink::NoTarget),
        },
    }
}

fn link_target(link: &Path, selected: &Path) -> io::Result<Option<PathBuf>> {
    let FileLink::Path(target) = read_link(link, selected, false)? else {
        return Ok(None);
    };
    let parent = spelled_parent(link).ok_or(io::ErrorKind::InvalidInput)?;
    let joined = parent.join(&target);
    // A relative target can exceed the path length limit only after joining
    // it to the selected parent. Keep the final link visible for the next hop.
    if let Err(error) = joined.symlink_metadata()
        && (error.kind() != io::ErrorKind::NotFound || selected.exists())
    {
        if target.is_relative()
            && let Ok(dir) = parent.canonicalize()
        {
            let shorter = dir.join(&target);
            match shorter.symlink_metadata() {
                Ok(_) => return Ok(Some(shorter)),
                Err(e) if e.kind() == io::ErrorKind::NotFound && !selected.exists() => {
                    return Ok(Some(shorter));
                }
                Err(_) => {}
            }
        }
        if selected.exists() {
            return Err(link_error(selected, error));
        }
    }
    Ok(Some(joined))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CacheLocation {
    Outside,
    Inside,
    TreeRoot,
}

fn is_tree_name(name: &OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    bytes.len() == 67
        && bytes.starts_with(b"b3-")
        && bytes[3..]
            .iter()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn cache_entry_location(path: &Path, cache: &Path) -> CacheLocation {
    if !path.starts_with(cache) {
        return CacheLocation::Outside;
    }
    if path.parent() == Some(cache) && path.file_name().is_some_and(is_tree_name) {
        return CacheLocation::TreeRoot;
    }
    CacheLocation::Inside
}

struct CacheWalk {
    cache: PathBuf,
    #[cfg(unix)]
    cache_id: (u64, u64),
    resolved: PathBuf,
    anchors: Vec<(PathBuf, CacheLocation)>,
    links_left: usize,
    downloaded_manifest: bool,
}

impl CacheWalk {
    fn resolve(path: &Path, cache: &Path, check_file: bool) -> io::Result<Option<Self>> {
        let cache_path = match cache.canonicalize() {
            Ok(path) => path,
            Err(error) if cache.is_dir() => return Err(link_error(cache, error)),
            Err(_) => return Ok(None),
        };
        #[cfg(windows)]
        let cache_path = stored_path(&cache_path);
        let mut walk = Self {
            #[cfg(unix)]
            cache_id: identity(&cache.metadata()?),
            cache: cache_path,
            resolved: PathBuf::new(),
            anchors: Vec::new(),
            links_left: 64,
            downloaded_manifest: false,
        };
        walk.walk(&std::path::absolute(path)?, check_file, path, false)?;
        Ok(Some(walk))
    }

    fn location(&self) -> CacheLocation {
        let mut location = cache_entry_location(&self.resolved, &self.cache);
        for (root, role) in &self.anchors {
            if self.resolved == *root {
                location = location.max(*role);
            } else if self.resolved.starts_with(root) {
                location = location.max(CacheLocation::Inside);
            }
        }
        location
    }

    fn parent(&mut self, inherited: usize) {
        // A link target may return to its selecting tree by another spelling.
        // Only a parent step can leave roots selected during this walk.
        self.anchors
            .extract_if(inherited.., |(root, _)| *root == self.resolved)
            .for_each(drop);
        self.resolved.pop();
        if self.location() == CacheLocation::Outside {
            self.anchors.truncate(inherited);
        }
    }

    fn enter(&mut self, physical: PathBuf) {
        // Some filesystems preserve lookup spelling in canonical paths. Use
        // the same spelling on reentry to a root already selected by this walk.
        #[cfg(unix)]
        if let Ok(metadata) = physical.symlink_metadata()
            && metadata.is_dir()
        {
            let id = identity(&metadata);
            if id == self.cache_id {
                self.resolved.clone_from(&self.cache);
                return;
            }
            for (root, _) in &self.anchors {
                if root.metadata().is_ok_and(|entry| identity(&entry) == id) {
                    self.resolved.clone_from(root);
                    return;
                }
            }
        }
        #[cfg(windows)]
        let physical = if physical.parent() != self.resolved.parent() {
            stored_path(&physical)
        } else {
            physical
        };
        self.resolved = physical;
    }

    fn push_name(&mut self, name: &OsStr) {
        let cache_child = self.resolved == self.cache;
        self.resolved.push(name);
        if !(cfg!(windows) || cache_child) {
            return;
        }
        if let Ok(selected) = self.resolved.symlink_metadata() {
            if let Ok(Some(stored)) = stored_name(&self.resolved, &selected) {
                self.resolved.set_file_name(stored);
            } else if cache_child {
                let lower = name.to_ascii_lowercase();
                if is_tree_name(&lower)
                    && unlisted_case_alias(&self.resolved, name, &lower, &selected)
                {
                    self.resolved.set_file_name(lower);
                }
            }
        }
    }

    fn walk(
        &mut self,
        path: &Path,
        check_file: bool,
        selected: &Path,
        existing_target: bool,
    ) -> io::Result<()> {
        let inherited = self.anchors.len();
        let mut components = path.components().peekable();
        while let Some(component) = components.next() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => self.parent(inherited),
                Component::RootDir | Component::Prefix(_) => self.resolved.push(component),
                Component::Normal(name) => {
                    let final_file = check_file && components.peek().is_none();
                    let at_tree_root = final_file && self.location() == CacheLocation::TreeRoot;
                    self.push_name(name);
                    if at_tree_root {
                        let stored = stored_manifest_name(&self.resolved, true)?;
                        if stored.as_deref() == Some(OsStr::new(manifest::FILE_NAME)) {
                            self.downloaded_manifest = true;
                            return Ok(());
                        }
                    }
                    match read_link(&self.resolved, selected, existing_target)? {
                        FileLink::Path(target) => {
                            // A directory link can be verifiable even if the manifest
                            // below it exists only in an editor buffer.
                            let exists = existing_target || self.resolved.exists();
                            if self.links_left == 0 {
                                if exists || selected.exists() {
                                    return Err(link_error(
                                        selected,
                                        "too many links in the package path",
                                    ));
                                }
                                continue;
                            }
                            let location = self.location();
                            self.links_left -= 1;
                            self.resolved.pop();
                            self.walk(&target, final_file, selected, exists)?;
                            if location > self.location() {
                                self.anchors.push((self.resolved.clone(), location));
                            }
                        }
                        #[cfg(target_os = "linux")]
                        FileLink::AnonymousFile => {}
                        FileLink::NoTarget => {
                            if let Ok(physical) = self.resolved.canonicalize() {
                                self.enter(physical);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Whether the requested path or its target belongs to the active package cache.
/// Also protects a path whose existing links prevent verifying its location.
pub fn in_package_cache(path: &Path, pkgs: &Path) -> bool {
    CacheWalk::resolve(path, pkgs, false).map_or(true, |walk| {
        walk.is_some_and(|walk| walk.location() != CacheLocation::Outside)
    })
}

/// Checks a selected manifest using its location in the active package cache.
/// `cache` names the directory holding the `b3-<hash>` trees.
/// A manifest at the root of a downloaded tree uses the dependency schema,
/// including when the requested path or its containing directory is a symlink.
/// With no cache, the selected manifest uses the local root schema.
///
/// # Errors
///
/// Returns the diagnostics of [`manifest::check_root`] or [`manifest::check_package`]
/// with the requested path as the source name. Returns `E0701` if a link
/// or an ambiguous spelling prevents selecting the schema.
pub fn check_manifest(
    path: &Path,
    source: &str,
    cache: Option<&Path>,
) -> Result<manifest::Manifest, Diagnostics> {
    let name = path.display().to_string();
    let downloaded = cache
        .map_or(Ok(None), |cache| CacheWalk::resolve(path, cache, true))
        .map(|walk| walk.is_some_and(|walk| walk.downloaded_manifest));
    match downloaded {
        Ok(true) => manifest::check_package(&name, source),
        Ok(false) => manifest::check_root(&name, source),
        Err(error) => Err(Diagnostics::single(
            name,
            "",
            Diagnostic::error("E0701", Span { start: 0, end: 0 }, error.to_string()),
        )),
    }
}

/// A locked package, as the files of a root may import it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Locked {
    /// The directory of the package's files: its tree in the cache, or
    /// the directory of a package by path.
    tree: PathBuf,
    /// The dependencies the package's own files may import, by name.
    deps: BTreeSet<String>,
    /// The selected manifest path and the contents checked at that path.
    manifest: (PathBuf, String),
    /// The hash of the tree at the time of the check, for a package by
    /// path, whose files are read live and may change. [`None`] for a
    /// package in the cache, whose hash names its tree.
    hash: Option<String>,
}

/// Why the packages of a root cannot be used.
#[derive(Debug)]
pub enum PackageError {
    /// A manifest does not check, or a package declares a dependency by
    /// path, which only the root manifest may (`E0726`).
    Manifest(Diagnostics),
    /// The lock does not describe the manifests, or a locked package is
    /// missing from the cache or has no manifest in its tree. The
    /// diagnostic belongs to no file.
    Lock(Box<Diagnostic>),
    /// The manifest, the lock or a file of a package cannot be read.
    Io {
        /// The file that cannot be read.
        path: PathBuf,
        /// Why.
        error: io::Error,
    },
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Manifest(diagnostics) => write!(f, "{diagnostics}"),
            Self::Lock(diagnostic) => write!(f, "{}: {}", diagnostic.code, diagnostic.message),
            Self::Io { path, error } => write!(f, "cannot read `{}`: {error}", path.display()),
        }
    }
}

impl std::error::Error for PackageError {}

/// The packages a root may import, read from its lock and the cache.
///
/// A host builds one with [`Packages::from_lock`] and assigns it to
/// [`RootSpec::packages`](crate::RootSpec::packages). It reads the manifest
/// and the lock of the root's directory and the packages in the cache, and
/// never fetches: a host that wants packages runs `stav fetch` first.
///
/// Every file may import exactly the dependencies its own package's
/// manifest declares, through `pkg/<name>` and `pkg/<name>/<module>`. The
/// root's own files use the root manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packages {
    dir: PathBuf,
    cache: PathBuf,
    packages: BTreeMap<String, Locked>,
    /// The dependencies the root's own files may import, and the ones the
    /// root manifest settles for every package.
    root: BTreeMap<String, Dep>,
    /// The host modules a package may import.
    allowed: Vec<String>,
    manifest_text: String,
    lock_text: String,
}

impl Packages {
    /// Returns the packages of the root in `dir`, which holds `stav.pkg.stav`
    /// and `stav.lock`, with their files under `cache`, the `pkgs`
    /// directory of the Stav cache.
    ///
    /// The lock must describe the manifests: every dependency, with its
    /// URL or its path, has an entry, the root manifest's entries settle
    /// the dependencies of every package, and the lock has no entry that
    /// no manifest declares. Otherwise the result is `E0723`. Every locked
    /// package that was downloaded must be in the cache with a `stav.pkg.stav`
    /// in its tree, otherwise it is `E0721`. A package by path is read
    /// from the directory its path names, relative to `dir`, and its tree
    /// is hashed now; the version of its entry is not compared. The
    /// manifest of every package is checked, and its diagnostics keep
    /// their codes with a note that names the package and its tree.
    /// If the selected manifest belongs to a downloaded tree, it also
    /// follows the dependency schema and cannot declare dependencies by path.
    ///
    /// # Errors
    ///
    /// Returns a [`PackageError`] when the manifest does not check, the
    /// lock does not describe the manifests, a locked package is missing
    /// from the cache or has no manifest, a package by path cannot be
    /// read or hashed, the manifest of a package does not check or
    /// declares a dependency by path, or a file cannot be read.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::PackageError;
    ///
    /// let error = stav::Packages::from_lock("project", "cache").expect_err("there is no manifest");
    /// assert!(matches!(error, PackageError::Io { .. }));
    /// ```
    pub fn from_lock(dir: impl AsRef<Path>, cache: impl AsRef<Path>) -> Result<Self, PackageError> {
        Self::from_lock_with_manifests(dir, cache, |_| None)
    }

    /// Loads packages as in [`Self::from_lock`], using the text supplied by
    /// `open` for any root or dependency manifest it recognizes. Other
    /// manifests and the lock are read from disk. Supplied text can represent
    /// a regular file or an unsaved final filename in an existing directory,
    /// including through file symlinks. It cannot replace a directory or
    /// repair an invalid path.
    ///
    /// # Errors
    ///
    /// Returns the same errors as [`Self::from_lock`], checking each
    /// supplied manifest in its usual root or dependency context.
    pub fn from_lock_with_manifests(
        dir: impl AsRef<Path>,
        cache: impl AsRef<Path>,
        open: impl Fn(&Path) -> Option<String>,
    ) -> Result<Self, PackageError> {
        let dir = dir.as_ref();
        let cache = cache.as_ref();
        Self::load(dir, cache, open).map_err(|mut error| {
            if let PackageError::Lock(diagnostic) = &mut error
                && in_package_cache(&dir.join("."), cache)
            {
                diagnostic.help = Some(
                    "check the package through the consuming project, or fetch and check a local copy"
                        .to_owned(),
                );
            }
            error
        })
    }

    fn load(
        dir: &Path,
        cache: &Path,
        open: impl Fn(&Path) -> Option<String>,
    ) -> Result<Self, PackageError> {
        let manifest_path = dir.join(manifest::FILE_NAME);
        let manifest_text = read_manifest(&manifest_path, open(&manifest_path))?;
        let root = check_manifest(&manifest_path, &manifest_text, Some(cache))
            .map_err(PackageError::Manifest)?;
        let lock_path = dir.join("stav.lock");
        let lock_text = match read_text(&lock_path) {
            Ok(text) => text,
            Err(PackageError::Io { error, .. }) if error.kind() == io::ErrorKind::NotFound => {
                return Err(lock_error(
                    &lock_path,
                    "run `stav fetch`",
                    format!(
                        "does not exist: the dependencies of `{}` are not fetched",
                        manifest_path.display()
                    ),
                ));
            }
            Err(error) => return Err(error),
        };
        let lock = Lock::parse(&lock_text).map_err(|error| {
            lock_error(
                &lock_path,
                "run `stav fetch --update` to rewrite the lock",
                error.to_string(),
            )
        })?;
        let mut packages = Self {
            dir: dir.to_owned(),
            cache: cache.to_owned(),
            packages: BTreeMap::new(),
            root: root.deps.clone(),
            allowed: Vec::new(),
            manifest_text,
            lock_text,
        };
        packages.verify(&root, &lock.packages, open)?;
        Ok(packages)
    }

    /// Lets the packages import the host module `path`, such as
    /// `editor/api`. By default a package sees no host module, because a
    /// host module may hold generated constants and free host functions
    /// that the host meant for its own files. Allow only modules whose
    /// constants are not secret and whose free functions carry no
    /// authority.
    pub fn allow_host_module(&mut self, path: impl Into<String>) {
        self.allowed.push(path.into());
    }

    /// Returns whether no package is locked.
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    /// Returns the number of locked packages.
    pub fn len(&self) -> usize {
        self.packages.len()
    }

    /// Returns the directory of the files of the package `name`, whose
    /// files a program names `pkg/<name>/<path>`: its tree in the cache,
    /// or the directory of a package by path.
    pub fn dir(&self, name: &str) -> Option<&Path> {
        self.packages.get(name).map(|locked| locked.tree.as_path())
    }

    /// The manifest, the lock, the manifest of every package and the hash
    /// of the tree of every package by path, which decide what is checked.
    /// The hash stands under the directory of its package, which is never
    /// a file.
    pub(crate) fn texts(&self) -> Vec<(PathBuf, String)> {
        let mut out = vec![
            (
                self.dir.join(manifest::FILE_NAME),
                self.manifest_text.clone(),
            ),
            (self.dir.join("stav.lock"), self.lock_text.clone()),
        ];
        for package in self.packages.values() {
            out.push(package.manifest.clone());
            if let Some(hash) = &package.hash {
                out.push((package.tree.clone(), format!("b3:{hash}")));
            }
        }
        out
    }

    /// Returns whether the files of the package `from` may import the
    /// locked package `name`. `from` is `None` for the root's own files.
    pub(crate) fn may_import(&self, from: Option<&str>, name: &str) -> bool {
        let declared = match from {
            Some(from) => self
                .packages
                .get(from)
                .expect("the resolver names only locked packages")
                .deps
                .contains(name),
            None => self.root.contains_key(name),
        };
        declared && self.packages.contains_key(name)
    }

    /// Returns the host modules that packages may import.
    pub(crate) fn allowed_host_modules(&self) -> &[String] {
        &self.allowed
    }

    /// Returns whether a package may import the host module `path`.
    pub(crate) fn host_module_allowed(&self, path: &str) -> bool {
        self.allowed.iter().any(|allowed| allowed == path)
    }

    /// The path a file of a package is known by: inside the cache, or
    /// inside the directory of a package by path.
    pub(crate) fn file_path(&self, name: &str, rel: &RelPath) -> PathBuf {
        self.packages
            .get(name)
            .expect("the resolver names only locked packages")
            .tree
            .join(rel.to_path())
    }

    /// Reads the file `rel` of the package `name` from the cache.
    pub(crate) fn read(&self, name: &str, rel: &RelPath) -> Result<String, LoadError> {
        let Some(package) = self.packages.get(name) else {
            return Err(LoadError::NotFound);
        };
        let base = fs::canonicalize(&package.tree).map_err(load_error)?;
        let requested = base.join(rel.to_path());
        let real = resolve_module_source(
            &requested,
            |path| {
                if path.starts_with(&base) || relative_to_directory(path, &base).is_some() {
                    Ok(())
                } else {
                    Err(LoadError::OutsideRoot)
                }
            },
            || false,
        )?;
        let bytes = read_bytes(&real).map_err(|error| match error {
            ReadError::Io(error) => load_error(error),
            ReadError::NotAFile => LoadError::NotAFile,
            ReadError::TooLarge => LoadError::TooLarge,
        })?;
        String::from_utf8(bytes).map_err(|_| LoadError::Other("not valid UTF-8".to_owned()))
    }
}

// Resolve directory links and parent steps while retaining the selected file entry.
fn entry_location(path: &Path) -> Result<PathBuf, LoadError> {
    let name = path.file_name().ok_or(LoadError::NotFound)?;
    let parent = path
        .with_file_name(".")
        .canonicalize()
        .map_err(load_error)?;
    Ok(parent.join(name))
}

// Follow dangling links, including a link in a directory component. Beyond
// the first missing entry there is no filesystem identity left to inspect.
fn confine_missing_target(
    requested: &Path,
    confine: &impl Fn(&Path) -> Result<(), LoadError>,
) -> Result<(), LoadError> {
    let mut target = requested.to_owned();
    'links: for _ in 0..64 {
        let mut missing_name = None;
        for prefix in target.ancestors() {
            match prefix.canonicalize() {
                Ok(mut real) => {
                    real.extend(missing_name);
                    return confine(&real);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(load_error(error)),
            }
            if let Some(next) = link_target(prefix, requested).map_err(load_error)? {
                if prefix == requested {
                    confine(&entry_location(prefix)?)?;
                }
                target = next;
                continue 'links;
            }
            missing_name = prefix.file_name();
        }
        return Err(LoadError::NotFound);
    }
    Err(load_error(link_error(
        requested,
        "file link inspection limit reached (64 paths)",
    )))
}

/// Resolves a selected module and checks its file links before returning its target.
/// The caller checks the selected path's import boundary first. `confine` checks
/// the resolved target or its deepest existing ancestor, and the location of
/// any selected manifest. An editor buffer can supply a missing filename in
/// an existing directory.
///
/// # Errors
///
/// Returns a confinement or resolution error, or a refusal to use a manifest
/// as source. A failed lookup through a stored manifest retains the filesystem
/// error alongside the reason the source was refused.
pub fn resolve_module_source(
    requested: &Path,
    confine: impl Fn(&Path) -> Result<(), LoadError>,
    has_buffer: impl FnOnce() -> bool,
) -> Result<PathBuf, LoadError> {
    let resolved = requested.canonicalize();
    let supplied = match &resolved {
        Ok(real) => {
            confine(real)?;
            has_buffer()
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            confine_missing_target(requested, &confine)?;
            file_target_until(requested, |_| false).is_some() && has_buffer()
        }
        Err(_) => false,
    };
    let selection = selected_manifest(requested, supplied);
    let role = match &selection {
        Ok(role) => role,
        Err(error) => &error.legacy,
    };
    if let Some(path) = role {
        confine(&entry_location(requested)?)?;
        if path != requested {
            confine(&entry_location(path)?)?;
        }
    }
    let Some(path) =
        selection.map_err(|error| load_error(error.into_io_error(resolved.as_ref().err())))?
    else {
        return resolved.map_err(load_error);
    };
    let reason = if manifest::is_manifest(&path) {
        format!(
            "a package manifest cannot be used as program source (`{}`)",
            path.display()
        )
    } else {
        format!(
            "the package manifest `{}` was renamed to `{}`. Choose a program source file",
            path.display(),
            manifest::FILE_NAME
        )
    };
    Err(LoadError::Other(match resolved {
        Ok(_) => reason,
        Err(error) => format!("{error}. {reason}"),
    }))
}

impl Packages {
    /// Checks the lock against the root manifest and the manifest of every
    /// locked package, and that every locked package is in the cache.
    fn verify(
        &mut self,
        root: &manifest::Manifest,
        lock: &BTreeMap<String, LockEntry>,
        open: impl Fn(&Path) -> Option<String>,
    ) -> Result<(), PackageError> {
        let lock_path = self.dir.join("stav.lock");
        let rewrite = "run `stav fetch --update` to rewrite the lock";
        let mut queue: Vec<(String, Dep, String)> = root
            .deps
            .iter()
            .map(|(name, dep)| (name.clone(), dep.clone(), "the root manifest".to_owned()))
            .collect();
        while let Some((name, dep, dependent)) = queue.pop() {
            let Some(entry) = lock.get(&name) else {
                return Err(lock_error(
                    &lock_path,
                    rewrite,
                    format!(
                        "does not describe the manifest: {dependent} depends on `{name}`, but the lock has no entry for it"
                    ),
                ));
            };
            let same = match (entry, &dep) {
                (LockEntry::Url { url, .. }, Dep::Url(declared)) => url == declared,
                (LockEntry::Path { path, .. }, Dep::Path(declared)) => path == declared,
                _ => false,
            };
            if !same {
                return Err(lock_error(
                    &lock_path,
                    rewrite,
                    format!(
                        "does not describe the manifest: {dependent} depends on `{name}` at `{}`, but the lock names `{}`",
                        dep.url()
                            .or(dep.path())
                            .expect("a dependency has a URL or a path"),
                        entry
                            .url()
                            .or(entry.path())
                            .expect("a lock entry has a URL or a path")
                    ),
                ));
            }
            if self.packages.contains_key(&name) {
                continue;
            }
            let (tree, manifest_path, source, hash) = match entry {
                LockEntry::Url { .. } => {
                    let tree = self.cache.join(format!(
                        "b3-{}",
                        entry.tree_hex().expect(
                            "a lock that parse read gives a downloaded package a tree hash"
                        )
                    ));
                    if !read_entry_metadata(&tree, true)
                        .map_err(|error| PackageError::Io {
                            path: tree.clone(),
                            error,
                        })?
                        .is_some_and(|entry| entry.is_dir())
                    {
                        return Err(PackageError::Lock(Box::new(
                            Diagnostic::error(
                                "E0721",
                                Span { start: 0, end: 0 },
                                format!("`{name}` is locked, but it is not in the cache"),
                            )
                            .with_help(format!(
                                "run `stav fetch`, which fills `{}`",
                                self.cache.display()
                            )),
                        )));
                    }
                    let path = tree.join(manifest::FILE_NAME);
                    let source = match read_manifest(&path, open(&path)) {
                        Ok(source) => source,
                        Err(PackageError::Io { error, .. })
                            if error.kind() == io::ErrorKind::NotFound =>
                        {
                            let legacy_only = legacy_cached_manifest(&tree).map_err(|error| {
                                PackageError::Io {
                                    path: tree.clone(),
                                    error,
                                }
                            })?;
                            let help = if legacy_only {
                                format!(
                                    "obtain a package with `stav.pkg.stav`, then run `stav fetch --update {name}` when it is available"
                                )
                            } else {
                                format!("remove `{}` and run `stav fetch`", tree.display())
                            };
                            return Err(PackageError::Lock(Box::new(
                                Diagnostic::error(
                                    "E0721",
                                    Span { start: 0, end: 0 },
                                    format!(
                                        "`{name}` is locked, but its tree in the cache has no manifest"
                                    ),
                                )
                                .with_help(help),
                            )));
                        }
                        Err(error) => return Err(error),
                    };
                    (tree, path, source, None)
                }
                LockEntry::Path { path, .. } => {
                    let directory = self.dir.join(path);
                    let tree = fs::canonicalize(&directory).map_err(|error| PackageError::Io {
                        path: directory.clone(),
                        error,
                    })?;
                    let requested = directory.join(manifest::FILE_NAME);
                    let canonical = tree.join(manifest::FILE_NAME);
                    let (path, buffer) = match open(&requested) {
                        None if requested.as_os_str() != canonical.as_os_str()
                            && let Some(buffer) = open(&canonical) =>
                        {
                            (canonical, Some(buffer))
                        }
                        buffer => (requested, buffer),
                    };
                    let source = read_manifest(&path, buffer)?;
                    let hash = tree_hash(&tree).map_err(|error| PackageError::Io {
                        path: directory,
                        error,
                    })?;
                    (tree, path, source, Some(hash))
                }
            };
            let package = manifest::check_package(&manifest_path.display().to_string(), &source)
                .map_err(|diagnostics| {
                    PackageError::Manifest(diagnostics.with_note_each(format!(
                        "the manifest of the locked package `{name}`, in `{}`",
                        tree.display()
                    )))
                })?;
            queue.extend(package.deps.iter().map(|(dep, declared)| {
                (
                    dep.clone(),
                    root.deps.get(dep).unwrap_or(declared).clone(),
                    format!("the manifest of `{name}`"),
                )
            }));
            self.packages.insert(
                name,
                Locked {
                    tree,
                    deps: package.deps.keys().cloned().collect(),
                    manifest: (manifest_path, source),
                    hash,
                },
            );
        }
        if let Some(name) = lock.keys().find(|name| !self.packages.contains_key(*name)) {
            return Err(lock_error(
                &lock_path,
                rewrite,
                format!(
                    "does not describe the manifest: it has an entry for `{name}`, which no manifest declares"
                ),
            ));
        }
        Ok(())
    }
}

fn lock_error(path: &Path, help: &str, message: String) -> PackageError {
    PackageError::Lock(Box::new(
        Diagnostic::error(
            "E0723",
            Span { start: 0, end: 0 },
            format!("`{}` {message}", path.display()),
        )
        .with_help(help),
    ))
}

/// Returns whether a cached tree has only the legacy manifest, as a regular file.
///
/// # Errors
///
/// Propagates errors looking up either manifest entry.
pub fn legacy_cached_manifest(tree: &Path) -> io::Result<bool> {
    Ok(
        read_entry_metadata(&tree.join(manifest::FILE_NAME), false)?.is_none()
            && read_entry_metadata(&tree.join("stav.pkg"), false)?
                .is_some_and(|entry| entry.is_file()),
    )
}

fn read_manifest(path: &Path, open: Option<String>) -> Result<String, PackageError> {
    let missing = path
        .symlink_metadata()
        .is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
    if !missing {
        entry_metadata(path, false).map_err(|error| PackageError::Io {
            path: path.to_owned(),
            error,
        })?;
    }
    if let Some(source) = open
        && (path.is_file() || file_target_until(path, |_| false).is_some())
    {
        return Ok(source);
    }
    read_text(path)
}

/// Reads a manifest or a lock as bounded UTF-8 text.
fn read_text(path: &Path) -> Result<String, PackageError> {
    let io_error = |error| PackageError::Io {
        path: path.to_path_buf(),
        error,
    };
    let bytes = read_bytes(path).map_err(|error| {
        io_error(match error {
            ReadError::Io(error) => error,
            ReadError::NotAFile => {
                io::Error::new(io::ErrorKind::InvalidInput, "is not a regular file")
            }
            ReadError::TooLarge => io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("is larger than {MAX_SOURCE_LEN} bytes"),
            ),
        })
    })?;
    String::from_utf8(bytes)
        .map_err(|error| io_error(io::Error::new(io::ErrorKind::InvalidData, error)))
}

enum ReadError {
    Io(io::Error),
    NotAFile,
    TooLarge,
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, ReadError> {
    let validate = |metadata: fs::Metadata| {
        if !metadata.is_file() {
            return Err(ReadError::NotAFile);
        }
        if metadata.len() > MAX_SOURCE_LEN as u64 {
            return Err(ReadError::TooLarge);
        }
        Ok(())
    };
    validate(fs::metadata(path).map_err(ReadError::Io)?)?;
    let mut options = File::options();
    options.read(true);
    // A FIFO can replace the regular file between the metadata check and open.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = options.open(path).map_err(ReadError::Io)?;
    validate(file.metadata().map_err(ReadError::Io)?)?;
    let mut bytes = Vec::new();
    file.take(MAX_SOURCE_LEN as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(ReadError::Io)?;
    if bytes.len() > MAX_SOURCE_LEN {
        return Err(ReadError::TooLarge);
    }
    Ok(bytes)
}

fn load_error(error: io::Error) -> LoadError {
    match error.kind() {
        io::ErrorKind::NotFound => LoadError::NotFound,
        _ => LoadError::Other(error.to_string()),
    }
}

#[cfg(test)]
#[path = "packages_tests.rs"]
mod tests;
