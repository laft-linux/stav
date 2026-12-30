//! Loading the files of a root: entry files, the prelude, implicit parts,
//! imported modules and part files.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::RangeInclusive;
use std::path::{Component, Path};

use super::graph;
use super::host::{Host, ImportRoot, LOADER_LIMIT, LoadError, RelPath, RootSpec, source_limit};
use crate::ast::{Expr, FileKind, FnDecl, Item};
use crate::diagnostic::{Diagnostic, FileDiagnostic, InterfaceSection, Proposal};
use crate::edition::{self, Edition};
use crate::packages::{Packages, legacy_advice, reserved_document};
use crate::parser::{Parsed, parse_watched};
use crate::span::Span;
use crate::syntax::{NodeKind, SyntaxElement, SyntaxNode};
use crate::token::TokenKind;
use crate::watch::{Stopped, Watch};

/// The size in bytes up to which a host accepts a source file unless it sets
/// another limit in [`Host::max_source_len`]. A larger file is reported as
/// `E0706`.
///
/// It is also the fixed limit of the files that others write: the files of
/// packages, the package manifest and lock, and the sections of an interface.
pub const MAX_SOURCE_LEN: usize = 4 * 1024 * 1024;

/// Identifies one file of a checked program.
///
/// A file loaded in two roles, for example imported as a module and
/// included as a part file, has one identifier per role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileId(u32);

impl FileId {
    /// Returns the identifier of the file at `index` of the file list.
    ///
    /// The file list stays below 2^32 entries, since every file takes
    /// memory to hold.
    pub(crate) fn new(index: usize) -> Self {
        debug_assert!(u32::try_from(index).is_ok(), "fewer than 2^32 files exist");
        Self(index as u32)
    }

    /// Returns the position of the file in the program's file list.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Where the text of a file comes from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Origin {
    /// A file inside the import root with the given index.
    Path { root: usize, rel: RelPath },
    /// The module `std/<name>` served by the loader.
    Std(String),
    /// The file `rel` of the locked package `name`.
    Package { name: String, rel: RelPath },
    /// The host module with the given import path.
    HostModule(String),
    /// A source the host passed in directly, by its position among the
    /// prelude files or the implicit parts.
    Host(usize),
}

/// What a file is loaded as, which decides the items it may contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Role {
    /// A prelude file: declarations in scope everywhere.
    Prelude,
    /// An entry file: a body of the root struct.
    Entry,
    /// A module, loaded through `import`.
    Module,
    /// A part file, loaded through `include "path"` or as an implicit part.
    Part,
    /// An expression that a host adds to a checked program, or one of its types.
    Expression,
}

/// An `import` of a file, resolved.
#[derive(Debug, Clone)]
pub(crate) struct ImportLink {
    pub(crate) alias: String,
    pub(crate) alias_span: Span,
    /// The imported module, or `None` when it could not be loaded.
    pub(crate) target: Option<FileId>,
}

/// A loaded and parsed file.
#[derive(Debug, Clone)]
pub(crate) struct File {
    pub(crate) name: String,
    pub(crate) origin: Origin,
    pub(crate) role: Role,
    pub(crate) parsed: Parsed,
    /// The edits proposed for the syntax errors of a file that a loader read.
    pub(crate) proposals: Vec<Proposal>,
    pub(crate) imports: Vec<ImportLink>,
    /// The part file of every `include "path"` node, by node index.
    pub(crate) includes: BTreeMap<usize, FileId>,
}

/// Every file of a root and how they reference each other.
#[derive(Debug, Clone)]
pub(crate) struct Program {
    pub(crate) files: Vec<File>,
    pub(crate) prelude: Vec<FileId>,
    pub(crate) implicit_parts: Vec<FileId>,
    pub(crate) entries: Vec<FileId>,
    /// The files that every file imports or includes, with the span of the
    /// `import` or the `include`.
    edges: Vec<Vec<(usize, Span)>>,
    /// Whether the sources of the host are the sections of an interface.
    interface: bool,
    /// Host module paths registered when the files were loaded.
    pub(crate) host_modules: Vec<String>,
    /// Host modules the registry makes available to packages.
    package_modules: Vec<String>,
}

impl Program {
    /// Returns which section of an interface `file` is, by where it was
    /// loaded from. Its display name could be that of any file.
    pub(crate) fn section(&self, file: &File) -> Option<InterfaceSection> {
        match (&file.origin, file.role) {
            _ if !self.interface => None,
            (Origin::Host(_), Role::Part) => Some(InterfaceSection::Part),
            (Origin::Host(_), _) => Some(InterfaceSection::Prelude),
            (Origin::HostModule(_) | Origin::Std(_), _) => Some(InterfaceSection::Module),
            (Origin::Path { .. } | Origin::Package { .. }, _) => None,
        }
    }

    /// Returns the span of the first `import` or `include` of `from` that
    /// leads to `to`, directly or through other files.
    pub(crate) fn link(&self, from: FileId, to: FileId) -> Option<Span> {
        let mut links = self.edges.get(from.index())?.clone();
        links.sort_by_key(|(_, span)| span.start);
        let reaches = |start: usize| {
            let mut seen = BTreeSet::from([from.index()]);
            let mut stack = vec![start];
            while let Some(file) = stack.pop() {
                if file == to.index() {
                    return true;
                }
                if seen.insert(file) {
                    stack.extend(self.edges[file].iter().map(|(target, _)| *target));
                }
            }
            false
        };
        let direct = links.iter().find(|(target, _)| *target == to.index());
        direct
            .or_else(|| links.iter().find(|(target, _)| reaches(*target)))
            .map(|(_, span)| *span)
    }

    pub(crate) fn file(&self, id: FileId) -> &File {
        &self.files[id.index()]
    }
}

struct Loader<'h> {
    host: &'h Host,
    watch: &'h Watch<'h>,
    captured: Option<BTreeMap<(Origin, Role), &'h File>>,
    packages: Option<&'h Packages>,
    /// The editions that the files of the root may declare.
    editions: RangeInclusive<Edition>,
    host_modules: &'h [String],
    package_modules: &'h [String],
    files: Vec<File>,
    keys: BTreeMap<(Origin, Role), FileId>,
    queue: Vec<FileId>,
    /// Import and include edges with the span of the referencing node.
    edges: Vec<Vec<(usize, Span)>>,
    /// The signature imports, as the file, the index of its import and the
    /// module named. Each links to its module once loading ends, if the
    /// program loads that module through an import of its own.
    signature_imports: Vec<(FileId, usize, Origin)>,
    diagnostics: Vec<FileDiagnostic>,
}

/// Loads and parses every file of the root, and reports files that cannot
/// be loaded, unsupported import paths, syntax errors, items that do not
/// belong in their file and cycles of imports and part files.
pub(crate) fn load(
    host: &Host,
    spec: &RootSpec,
    watch: &Watch<'_>,
) -> Result<(Program, Vec<FileDiagnostic>), Stopped> {
    load_entries(host, spec, None, None, watch)
}

/// Resolves the supplied entry using only sources in the checked program.
pub(crate) fn load_captured_entry(
    host: &Host,
    spec: &RootSpec,
    entry: File,
    captured: &Program,
) -> (Program, Vec<FileDiagnostic>) {
    load_entries(host, spec, Some(entry), Some(captured), &Watch::never())
        .expect("nothing stops this loader")
}

/// Resolves the entries again using only the sources in `program`, whose
/// parsed texts may differ from those that it was loaded with.
pub(crate) fn reload(
    host: &Host,
    spec: &RootSpec,
    program: &Program,
) -> (Program, Vec<FileDiagnostic>) {
    load_entries(host, spec, None, Some(program), &Watch::never())
        .expect("nothing stops this loader")
}

fn load_entries(
    host: &Host,
    spec: &RootSpec,
    supplied: Option<File>,
    captured: Option<&Program>,
    watch: &Watch<'_>,
) -> Result<(Program, Vec<FileDiagnostic>), Stopped> {
    let host_modules = captured.map_or_else(
        || {
            host.host_modules
                .iter()
                .map(|module| module.path.clone())
                .collect()
        },
        |program| program.host_modules.clone(),
    );
    let package_modules = captured.map_or(&host.registry.package_modules, |program| {
        &program.package_modules
    });
    let mut loader = Loader {
        host,
        watch,
        host_modules: &host_modules,
        package_modules,
        captured: captured.map(|program| {
            program
                .files
                .iter()
                .map(|f| ((f.origin.clone(), f.role), f))
                .collect()
        }),
        packages: spec.packages.as_ref(),
        editions: spec.editions.clone(),
        files: Vec::new(),
        keys: BTreeMap::new(),
        queue: Vec::new(),
        edges: Vec::new(),
        signature_imports: Vec::new(),
        diagnostics: Vec::new(),
    };
    let prelude = (0..captured.map_or(host.prelude.len(), |p| p.prelude.len()))
        .filter_map(|i| loader.open(Origin::Host(i), Role::Prelude, None))
        .collect();
    let implicit_parts = (0..captured
        .map_or(host.implicit_parts.len(), |p| p.implicit_parts.len()))
        .filter_map(|i| loader.open(Origin::Host(i), Role::Part, None))
        .collect();
    let mut entries = Vec::new();
    let mut listed = BTreeMap::new();
    let paths = if supplied.is_some() {
        &[][..]
    } else {
        &spec.entries
    };
    for entry in paths {
        let display_path = spec.entry_display_paths.get(entry);
        let selected = display_path.unwrap_or(entry);
        match locate(&spec.import_roots, entry) {
            Some((root, rel)) => {
                let origin = Origin::Path { root, rel };
                if let Some(first) = listed.insert(origin.clone(), selected) {
                    loader.diagnostics.push(FileDiagnostic {
                        file: None,
                        diagnostic: Diagnostic::error(
                            "E0708",
                            Span { start: 0, end: 0 },
                            format!(
                                "entry file `{}` is listed more than once",
                                selected.display()
                            ),
                        )
                        .with_note(format!("it is the same file as `{}`", first.display()))
                        .with_help("list every entry file once"),
                    });
                    continue;
                }
                if let Some(diagnostic) =
                    reserved_source_error(&origin, selected, Span { start: 0, end: 0 })
                {
                    loader.diagnostics.push(FileDiagnostic {
                        file: None,
                        diagnostic,
                    });
                    continue;
                }
                let role = match spec.root_struct {
                    Some(_) => Role::Entry,
                    None => Role::Module,
                };
                entries.extend(loader.open_root_file(
                    origin,
                    role,
                    &spec.import_roots,
                    None,
                    display_path.map(|path| path.as_path()),
                ));
            }
            None => loader.diagnostics.push(FileDiagnostic {
                file: None,
                diagnostic: Diagnostic::error(
                    "E0702",
                    Span { start: 0, end: 0 },
                    format!(
                        "entry file `{}` is not inside an import root",
                        selected.display()
                    ),
                )
                .with_help("add the directory that contains it to the import roots"),
            }),
        }
    }
    if let Some(entry) = supplied {
        if let Some(diagnostic) = reserved_source_error(
            &entry.origin,
            Path::new(&entry.name),
            Span { start: 0, end: 0 },
        ) {
            loader.diagnostics.push(FileDiagnostic {
                file: None,
                diagnostic,
            });
        } else {
            let id = FileId::new(loader.files.len());
            loader.files.push(entry);
            loader.edges.push(Vec::new());
            loader.queue.push(id);
            loader.bound(id, None);
            entries.push(id);
        }
    }
    while let Some(file) = loader.queue.pop() {
        watch.finished()?;
        loader.scan(file, &spec.import_roots);
    }
    watch.finished()?;
    for (file, index, origin) in std::mem::take(&mut loader.signature_imports) {
        loader.files[file.index()].imports[index].target =
            loader.keys.get(&(origin, Role::Module)).copied();
    }
    loader.report_cycles();
    let diagnostics = loader.diagnostics;
    let program = Program {
        files: loader.files,
        prelude,
        implicit_parts,
        entries,
        edges: loader.edges,
        interface: host.registry.interface,
        host_modules,
        package_modules: package_modules.clone(),
    };
    Ok((program, diagnostics))
}

/// Returns the import root that contains `path`, the innermost one when
/// several do, and the path relative to it. A root that `path` only
/// reaches by leaving it, such as `.` for `../main.stav`, does not contain
/// it.
pub(crate) fn locate(roots: &[ImportRoot], path: &Path) -> Option<(usize, RelPath)> {
    let path = normalize(path)?;
    roots
        .iter()
        .enumerate()
        .filter_map(|(i, root)| {
            let root = normalize(root.path())?;
            let rest = path.strip_prefix(root.as_slice())?;
            Some((
                root.len(),
                i,
                RelPath::from_parts(rest.iter().map(String::as_str))?,
            ))
        })
        .max_by_key(|&(len, i, _)| (len, std::cmp::Reverse(i)))
        .map(|(_, i, rel)| (i, rel))
}

/// Returns the components of `path` with `.` and `..` resolved lexically.
/// A leading root or prefix is kept as a component of its own.
fn normalize(path: &Path) -> Option<Vec<String>> {
    let mut parts: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.last().is_none_or(|last| last == "/" || last == "..") {
                    parts.push("..".to_owned());
                } else {
                    parts.pop();
                }
            }
            Component::RootDir => parts.push("/".to_owned()),
            Component::Prefix(prefix) => parts.push(prefix.as_os_str().to_str()?.to_owned()),
            Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
        }
    }
    Some(parts)
}

/// Joins a relative path such as `./a.stav` or `../lib/b.stav` with the
/// directory of `from`, and returns the components of the result. Returns
/// `None` when the result leaves the import root.
pub(crate) fn join_relative(from: &RelPath, path: &str) -> Option<Vec<String>> {
    let mut parts: Vec<String> = from.dir().into_iter().map(str::to_owned).collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part.to_owned()),
        }
    }
    Some(parts)
}

/// Returns whether `path` is relative to the file that contains it.
pub(crate) fn is_relative(path: &str) -> bool {
    path.starts_with("./") || path.starts_with("../")
}

pub(crate) fn reserved_source_error(
    origin: &Origin,
    selected: &Path,
    span: Span,
) -> Option<Diagnostic> {
    let (Origin::Path { rel, .. } | Origin::Package { rel, .. }) = origin else {
        return None;
    };
    let file = Path::new(rel.as_str());
    let (kind, current) = reserved_document(file)?;
    let help = if file.ends_with(current) {
        "choose a program, module or part file".to_owned()
    } else {
        legacy_advice(file)
    };
    Some(
        Diagnostic::error(
            "E0704",
            span,
            format!(
                "`{}` cannot be used as program source because it selects the package {kind} `{}`",
                selected.display(),
                file.file_name()?.to_string_lossy()
            ),
        )
        .with_help(help),
    )
}

impl Loader<'_> {
    fn host_source(&self, role: Role, index: usize) -> Option<(String, String)> {
        let sources = match role {
            Role::Prelude => &self.host.prelude,
            _ => &self.host.implicit_parts,
        };
        sources.get(index).map(|s| (s.name.clone(), s.text.clone()))
    }

    /// Returns the file for `origin` in `role`, loading it if needed.
    /// `site` is the file and span of the reference, for diagnostics.
    fn open(&mut self, origin: Origin, role: Role, site: Option<(FileId, Span)>) -> Option<FileId> {
        self.open_root_file(origin, role, &[], site, None)
    }

    fn open_root_file(
        &mut self,
        origin: Origin,
        role: Role,
        roots: &[ImportRoot],
        site: Option<(FileId, Span)>,
        display_path: Option<&Path>,
    ) -> Option<FileId> {
        if let Some(&id) = self.keys.get(&(origin.clone(), role)) {
            return Some(id);
        }
        let file = match self.parsed_file(&origin, role, roots, display_path) {
            Ok(found) => found,
            Err(diagnostic) => {
                let (file, span) =
                    site.map_or((None, Span { start: 0, end: 0 }), |(f, s)| (Some(f), s));
                self.diagnostics.push(FileDiagnostic {
                    file,
                    diagnostic: Diagnostic {
                        span,
                        ..*diagnostic
                    },
                });
                return None;
            }
        };
        let id = FileId::new(self.files.len());
        self.files.push(file);
        self.edges.push(Vec::new());
        self.keys.insert((origin, role), id);
        self.queue.push(id);
        self.bound(id, site);
        Some(id)
    }

    /// Reports `E0732` when `id` is a file of the root whose edition the
    /// root does not accept, at its directive or at its start, with a label
    /// at the reference `site` that reached it. The host's own sources are
    /// not bounded.
    fn bound(&mut self, id: FileId, site: Option<(FileId, Span)>) {
        let file = &self.files[id.index()];
        if !matches!(file.origin, Origin::Path { .. } | Origin::Package { .. }) {
            return;
        }
        let Some(declared) = file.parsed.tree.edition() else {
            return;
        };
        if self.editions.contains(&declared) {
            return;
        }
        let span = edition::header(file.parsed.tree.root().text())
            .directive
            .unwrap_or(Span { start: 0, end: 0 });
        let mut diagnostic = edition::excluded(declared, &self.editions, span);
        if let Some((from, at)) = site {
            let reached = match file.role {
                Role::Part => "the file is included here",
                _ => "the file is imported here",
            };
            diagnostic = diagnostic.with_label(Some(from), at, reached);
        }
        self.error(id, diagnostic);
    }

    /// Returns the largest size of a file from `origin`, and what helps when a
    /// file is larger.
    fn size_limit(&self, origin: &Origin) -> (usize, &'static str) {
        let limit = source_limit(self.host.max_source_len);
        let limit = match origin {
            Origin::Package { .. } => return (MAX_SOURCE_LEN, "split the file"),
            Origin::Std(_) | Origin::HostModule(_) | Origin::Host(_)
                if self.host.registry.interface =>
            {
                limit.max(MAX_SOURCE_LEN)
            }
            _ => limit,
        };
        (
            limit,
            "split the file, or raise the limit that the host sets for its files",
        )
    }

    fn parsed_file(
        &self,
        origin: &Origin,
        role: Role,
        roots: &[ImportRoot],
        display_path: Option<&Path>,
    ) -> Result<File, Box<Diagnostic>> {
        let span = Span { start: 0, end: 0 };
        let file = |name, parsed, proposals| File {
            name,
            parsed,
            proposals,
            origin: origin.clone(),
            role,
            imports: Vec::new(),
            includes: BTreeMap::new(),
        };
        if let Some(captured) = &self.captured {
            return captured
                .get(&(origin.clone(), role))
                .map(|f| file(f.name.clone(), f.parsed.clone(), Vec::new()))
                .ok_or_else(|| {
                    let name = match origin {
                        Origin::Path { rel, .. } => rel.to_string(),
                        Origin::Std(name) => format!("std/{name}"),
                        Origin::Package { name, rel } => format!("pkg/{name}/{rel}"),
                        Origin::HostModule(path) => path.clone(),
                        Origin::Host(index) => format!("host source {index}"),
                    };
                    Box::new(
                        Diagnostic::error(
                            "E0807",
                            span,
                            format!("the checked schema did not capture `{name}`"),
                        )
                        .with_help("check the schema with this dependency in scope"),
                    )
                });
        }
        let (limit, help) = self.size_limit(origin);
        let oversized = |name: &str| too_large(name, limit).with_help(help);
        let load_error = |name: &str, error| match error {
            LoadError::TooLarge => oversized(name),
            error => load_error(name, error),
        };
        let (name, text) = match origin {
            Origin::Host(index) => self
                .host_source(role, *index)
                .ok_or_else(|| Box::new(Diagnostic::error("E0701", span, "missing host source"))),
            Origin::Package { name, rel } => {
                let full = format!("pkg/{name}/{rel}");
                let packages = self
                    .packages
                    .expect("the resolver gives a package origin only with packages");
                self.host
                    .loader
                    .before_package_file(&packages.file_path(name, rel));
                match packages.read(name, rel) {
                    Ok(text) => Ok((full, text)),
                    Err(error) => Err(Box::new(load_error(&full, error))),
                }
            }
            Origin::Std(name) => {
                let full = format!("std/{name}");
                match self.host.loader.read_std_module_within(name, limit) {
                    Ok(text) => Ok((full, text.into_owned())),
                    Err(LoadError::NotFound) => Err(Box::new(Diagnostic::error(
                        "E0701",
                        span,
                        format!("there is no module `{full}`"),
                    ))),
                    Err(error) => {
                        let error = load_error(&full, error);
                        Err(Box::new(match error.code {
                            "E0706" => error,
                            _ => error.with_help("choose a program module available under `std/`"),
                        }))
                    }
                }
            }
            Origin::HostModule(path) => self
                .host
                .host_modules
                .iter()
                .find(|module| &module.path == path)
                .map(|module| (path.clone(), module.source.clone()))
                .ok_or_else(|| {
                    Box::new(Diagnostic::error(
                        "E0701",
                        span,
                        format!("there is no host module `{path}`"),
                    ))
                }),
            Origin::Path { root, rel } => {
                let Some(import_root) = roots.get(*root) else {
                    return Err(Box::new(Diagnostic::error(
                        "E0701",
                        span,
                        "missing import root",
                    )));
                };
                let path = import_root.path().join(rel.to_path());
                let name = display_path.unwrap_or(&path).display().to_string();
                match self.host.loader.read_within(import_root, rel, limit) {
                    Ok(text) => Ok((name, text)),
                    Err(error) => Err(Box::new(load_error(&name, error))),
                }
            }
        }?;
        if text.len() > limit {
            return Err(Box::new(oversized(&name)));
        }
        // Nobody reads the diagnostic of a loader that is stopped.
        let (parsed, proposals) = parse_watched(&text, self.watch)
            .map_err(|Stopped| Diagnostic::error("E0616", span, "the check is stopped"))?;
        Ok(file(name, parsed, proposals))
    }

    /// Resolves the imports and part file includes of `file` and queues the
    /// files they name. A file whose edition directive cannot be read is not
    /// scanned, because its text may mean something else in its edition.
    fn scan(&mut self, file: FileId, roots: &[ImportRoot]) {
        if self.files[file.index()].parsed.tree.edition().is_none() {
            return;
        }
        let mut imports = Vec::new();
        let mut includes = Vec::new();
        {
            let f = &self.files[file.index()];
            for item in f.parsed.file().items() {
                if let Item::Import(import) = item {
                    let path = import
                        .path()
                        .and_then(|p| p.value().map(|v| (v, p.syntax().span())));
                    let alias = import.alias().map(|a| (a.text().to_owned(), a.span()));
                    imports.push((path, alias, import.syntax().span()));
                }
            }
            for node in f.parsed.tree.nodes_of(NodeKind::Include) {
                includes.extend(include_path(node).map(|path| (node.index(), path)));
            }
        }
        let role = self.files[file.index()].role;
        if role == Role::Prelude && !imports.is_empty() {
            for (_, _, span) in &imports {
                self.error(
                    file,
                    Diagnostic::error("E0707", *span, "a prelude file cannot import modules")
                        .with_help("declare what the prelude needs in the prelude itself"),
                );
            }
            imports.clear();
        }
        let used = self.names_outside_signatures(file);
        let mut links = Vec::new();
        for (path, alias, span) in imports {
            let Some((alias, alias_span)) = alias else {
                continue;
            };
            let signature_only = used.as_ref().is_some_and(|used| !used.contains(&alias));
            let target = path.and_then(|(path, path_span)| {
                if signature_only {
                    let from = self.files[file.index()].origin.clone();
                    match self.resolve(&from, &path, Role::Module, path_span) {
                        Ok(origin) => self.signature_imports.push((file, links.len(), origin)),
                        Err(diagnostic) => self.error(file, *diagnostic),
                    }
                    return None;
                }
                self.follow(file, &path, path_span, Role::Module, roots)
                    .inspect(|&target| self.edges[file.index()].push((target.index(), span)))
            });
            links.push(ImportLink {
                alias,
                alias_span,
                target,
            });
        }
        let mut resolved = BTreeMap::new();
        for (node, (path, path_span, span)) in includes {
            if let Some(target) = self.follow(file, &path, path_span, Role::Part, roots) {
                self.edges[file.index()].push((target.index(), span));
                resolved.insert(node, target);
            }
        }
        let f = &mut self.files[file.index()];
        f.imports = links;
        f.includes = resolved;
    }

    /// Returns the names that a module section of an interface writes
    /// outside its imports and host function signatures, or `None` for
    /// any other file. An import whose alias is not among them is a
    /// signature import, which names the types of signatures, adds no edge
    /// to the import graph and loads nothing.
    fn names_outside_signatures(&self, file: FileId) -> Option<BTreeSet<String>> {
        let f = &self.files[file.index()];
        if !self.host.registry.interface || !matches!(f.origin, Origin::HostModule(_)) {
            return None;
        }
        let mut names = BTreeSet::new();
        let mut stack = vec![f.parsed.tree.root()];
        while let Some(node) = stack.pop() {
            let skipped = match node.kind() {
                NodeKind::Import => true,
                NodeKind::FnDecl => FnDecl::cast(node).is_some_and(FnDecl::is_signature),
                _ => false,
            };
            if skipped {
                continue;
            }
            for element in node.children_with_tokens() {
                match element {
                    SyntaxElement::Node(child) => stack.push(child),
                    SyntaxElement::Token(token)
                        if matches!(token.kind(), TokenKind::Ident | TokenKind::TypeIdent) =>
                    {
                        names.insert(token.text().to_owned());
                    }
                    SyntaxElement::Token(_) => {}
                }
            }
        }
        Some(names)
    }

    /// Resolves the import or part file path `path` written in `file`, and
    /// returns the file it names, loading it if needed.
    fn follow(
        &mut self,
        file: FileId,
        path: &str,
        span: Span,
        role: Role,
        roots: &[ImportRoot],
    ) -> Option<FileId> {
        let from = self.files[file.index()].origin.clone();
        match self.resolve(&from, path, role, span) {
            Ok(origin) => self.open_root_file(origin, role, roots, Some((file, span)), None),
            Err(diagnostic) => {
                self.error(file, *diagnostic);
                None
            }
        }
    }

    fn resolve(
        &self,
        from: &Origin,
        path: &str,
        role: Role,
        span: Span,
    ) -> Result<Origin, Box<Diagnostic>> {
        let what = if role == Role::Part {
            "part file"
        } else {
            "import"
        };
        if is_relative(path) {
            let host_source = || {
                Box::new(
                    Diagnostic::error(
                        "E0704",
                        span,
                        format!("a host source cannot use the relative {what} path `{path}`"),
                    )
                    .with_help("use a `std/...` path or a host module path"),
                )
            };
            let (base, home) = match from {
                Origin::Path { rel, .. } => (rel, "import root"),
                Origin::Package { name: _, rel } => (rel, "package"),
                _ => return Err(host_source()),
            };
            let rel = join_relative(base, path)
                .and_then(|parts| RelPath::from_parts(parts.iter().map(String::as_str)));
            let outside = || {
                Box::new(Diagnostic::error(
                    "E0702",
                    span,
                    format!("the {what} path `{path}` leaves its {home}"),
                ))
            };
            if !path.ends_with(".stav") {
                let file = rel
                    .as_ref()
                    .map_or(Path::new(path), |rel| Path::new(rel.as_str()));
                let (kind, action) = if role == Role::Part {
                    ("part file", "included")
                } else {
                    ("program module", "imported")
                };
                let help = if let Some((document, current)) = reserved_document(file) {
                    if current == crate::lock::FILE_NAME && rel.is_none() {
                        return Err(outside());
                    }
                    let help =
                        format!("choose a `.stav` {kind} (package {document}s cannot be {action})");
                    if file.ends_with(crate::lock::LEGACY_FILE_NAME) {
                        format!("{help}. {}", legacy_advice(file))
                    } else {
                        help
                    }
                } else {
                    format!("write `{path}.stav` if it names a {kind}")
                };
                return Err(Box::new(
                    Diagnostic::error(
                        "E0704",
                        span,
                        format!("the relative {what} path `{path}` does not end in `.stav`"),
                    )
                    .with_help(help),
                ));
            }
            let rel = rel.ok_or_else(outside)?;
            let origin = match from {
                Origin::Package { name, .. } => Origin::Package {
                    name: name.clone(),
                    rel,
                },
                Origin::Path { root, .. } => Origin::Path { root: *root, rel },
                _ => return Err(host_source()),
            };
            if let Some(diagnostic) = reserved_source_error(&origin, Path::new(path), span) {
                return Err(Box::new(diagnostic));
            }
            return Ok(origin);
        }
        let (namespace, module) = path.split_once('/').unwrap_or((path, ""));
        let valid_module = !module.is_empty()
            && module
                .split('/')
                .all(|part| !matches!(part, "" | "." | ".."));
        if namespace == "std" && valid_module && role == Role::Module {
            return Ok(Origin::Std(module.to_owned()));
        }
        let help = if role == Role::Part {
            "part files are named by relative paths such as `./part.stav`"
        } else {
            "write a relative path such as `./lib.stav`, a `std/...` path or a host module path"
        };
        let unsupported = || {
            Box::new(
                Diagnostic::error("E0704", span, format!("unsupported {what} path `{path}`"))
                    .with_help(help),
            )
        };
        if let Origin::Std(_) = from {
            return Err(Box::new(
                Diagnostic::error(
                    "E0704",
                    span,
                    format!("a standard module cannot use the {what} path `{path}`"),
                )
                .with_help("a standard module imports only other `std/...` modules"),
            ));
        }
        if namespace == "pkg" && role == Role::Module {
            return self.package(from, path, module, valid_module, span);
        }
        let registered = !matches!(namespace, "std" | "pkg")
            && self
                .host_modules
                .iter()
                .any(|path| path.split_once('/').is_some_and(|(ns, _)| ns == namespace));
        if registered && valid_module && role == Role::Module {
            if let Origin::Package { .. } = from
                && !self.packages.is_some_and(|p| p.host_module_allowed(path))
                && !self.package_modules.iter().any(|m| m == path)
            {
                return Err(Box::new(
                    Diagnostic::error(
                        "E0704",
                        span,
                        format!("a package cannot import the host module `{path}`"),
                    )
                    .with_help(format!(
                        "the host allows it with `Packages::allow_host_module(\"{path}\")`"
                    )),
                ));
            }
            return Ok(Origin::HostModule(path.to_owned()));
        }
        Err(unsupported())
    }

    /// Resolves `pkg/<name>` to the `lib.stav` of the package and
    /// `pkg/<name>/<module>` to its `<module>.stav`, when the importing
    /// package's manifest declares the dependency.
    fn package(
        &self,
        from: &Origin,
        path: &str,
        module: &str,
        valid: bool,
        span: Span,
    ) -> Result<Origin, Box<Diagnostic>> {
        let unsupported = || {
            Box::new(
                Diagnostic::error("E0704", span, format!("unsupported import path `{path}`"))
                    .with_help("write `pkg/<name>` or `pkg/<name>/<module>`, without an extension"),
            )
        };
        if !valid {
            return Err(unsupported());
        }
        let (name, rest) = module.split_once('/').unwrap_or((module, ""));
        let importer = match from {
            Origin::Package { name, .. } => Some(name.as_str()),
            _ => None,
        };
        let may_import = self.packages.is_some_and(|p| p.may_import(importer, name));
        let file = rest.rsplit('/').next().unwrap_or(rest);
        if let Some((kind, current)) = reserved_document(Path::new(file)) {
            let help = if may_import {
                format!("import `pkg/{name}` or choose a program module in that package")
            } else {
                "choose an available program module such as `./lib.stav` or a `std/...` module"
                    .to_owned()
            };
            return Err(Box::new(
                Diagnostic::error(
                    "E0704",
                    span,
                    format!("the import path `{path}` names the package {kind} `{current}`"),
                )
                .with_help(help),
            ));
        }
        if self.packages.is_none() || module.ends_with(".stav") {
            return Err(unsupported());
        }
        if !may_import {
            let owner = if importer.is_some() {
                "the manifest of the package that imports it"
            } else {
                "`stav.pkg.stav`"
            };
            return Err(Box::new(
                Diagnostic::error(
                    "E0704",
                    span,
                    format!("`{path}` names a dependency that is not declared"),
                )
                .with_help(format!("declare `deps.{name}.url` in {owner}")),
            ));
        }
        let rel = if rest.is_empty() {
            "lib.stav".to_owned()
        } else {
            format!("{rest}.stav")
        };
        let rel = RelPath::from_parts(rel.split('/')).ok_or_else(unsupported)?;
        Ok(Origin::Package {
            name: name.to_owned(),
            rel,
        })
    }

    fn error(&mut self, file: FileId, diagnostic: Diagnostic) {
        self.diagnostics.push(FileDiagnostic {
            file: Some(file),
            diagnostic,
        });
    }

    fn report_cycles(&mut self) {
        let adj: Vec<Vec<usize>> = self
            .edges
            .iter()
            .map(|edges| {
                let mut targets: Vec<usize> = edges.iter().map(|(t, _)| *t).collect();
                targets.sort_unstable();
                targets.dedup();
                targets
            })
            .collect();
        for cycle in graph::cycles(&adj) {
            let last = cycle[cycle.len() - 1];
            let first = cycle[0];
            let Some(&(_, span)) = self.edges[last].iter().find(|(t, _)| *t == first) else {
                continue;
            };
            let mut chain: Vec<&str> = cycle.iter().map(|&f| self.files[f].name.as_str()).collect();
            chain.push(&self.files[first].name);
            let note = format!("cycle: {}", chain.join(" -> "));
            let message = if cycle.len() == 1 {
                format!("`{}` imports or includes itself", self.files[first].name)
            } else {
                "imports and part files form a cycle".to_owned()
            };
            self.error(
                FileId::new(last),
                Diagnostic::error("E0703", span, message).with_note(note),
            );
        }
    }
}

/// Returns the plain string an `include` names, with the span of the
/// string and of the whole statement.
fn include_path(node: SyntaxNode<'_>) -> Option<(String, Span, Span)> {
    let include = crate::ast::Include::cast(node)?;
    let Some(Expr::Str(string)) = include.value() else {
        return None;
    };
    let value = string.value()?;
    Some((value, string.syntax().span(), node.span()))
}

/// Returns `E0706` for a file that has more than `limit` bytes.
pub(crate) fn too_large(name: &str, limit: usize) -> Diagnostic {
    Diagnostic::error(
        "E0706",
        Span { start: 0, end: 0 },
        format!("`{name}` is larger than {}", size(limit)),
    )
}

/// Writes a number of bytes in the largest unit that gives a whole number.
pub(crate) fn size(bytes: usize) -> String {
    for (shift, unit) in [(30, "GiB"), (20, "MiB"), (10, "KiB")] {
        if bytes > 0 && bytes.trailing_zeros() >= shift {
            return format!("{} {unit}", bytes >> shift);
        }
    }
    match bytes {
        1 => "1 byte".to_owned(),
        _ => format!("{bytes} bytes"),
    }
}

fn load_error(name: &str, error: LoadError) -> Diagnostic {
    let span = Span { start: 0, end: 0 };
    match error {
        LoadError::NotFound => Diagnostic::error("E0701", span, format!("`{name}` does not exist")),
        LoadError::NotAFile => {
            Diagnostic::error("E0705", span, format!("`{name}` is not a regular file"))
        }
        LoadError::OutsideRoot => Diagnostic::error(
            "E0702",
            span,
            format!("`{name}` leaves its import root once links are resolved"),
        ),
        LoadError::TooLarge => too_large(name, MAX_SOURCE_LEN),
        LoadError::Other(reason) if reason == LOADER_LIMIT => Diagnostic::error(
            "E0706",
            span,
            format!("`{name}` is larger than the loader accepts"),
        )
        .with_help("split the file, or raise the limit of the loader"),
        LoadError::Other(reason) => {
            Diagnostic::error("E0701", span, format!("cannot read `{name}`: {reason}"))
        }
    }
}

/// Returns the item rules of a file loaded in `role`.
pub(crate) fn file_kind(role: Role) -> FileKind {
    match role {
        Role::Entry => FileKind::Entry,
        Role::Prelude | Role::Module | Role::Expression => FileKind::Library,
        Role::Part => FileKind::Part,
    }
}

#[cfg(test)]
#[path = "load_tests.rs"]
mod tests;
