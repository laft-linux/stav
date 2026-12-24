//! The state of the server and its answer to each message.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use stav::ast::Item;
use stav::packages::{
    exact_entry_metadata, file_link_paths, file_target_until, read_entry_metadata,
    requested_file_link_paths, reserved_path, reserved_spelling, spelled_parent, stored_path,
};
use stav::{
    Checked, Completion, CompletionKind, Diagnostics, Edit, FileDiagnostic, FileId, Highlight,
    HighlightKind, Host, ImportRoot, Limits, LoadError, Loader, PackageError, Packages, Profile,
    RelPath, RenameError, RootSpec, Severity, SourceSpan, Span,
};
use stav_caps::DiskLoader;

use crate::interface::{self, Named, Reference, Site, Store};
use crate::position::{Cursor, Encoding, LineIndex};
use crate::{symbols, uri};

const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const SERVER_NOT_INITIALIZED: i64 = -32002;
/// The code of a valid request that cannot be carried out.
const REQUEST_FAILED: i64 = -32803;
/// The kind of the code actions, each of which removes a diagnostic.
const QUICK_FIX: &str = "quickfix";
/// The semantic token types, in the order their indexes refer to.
const TOKEN_TYPES: [&str; 14] = [
    "namespace",
    "type",
    "struct",
    "enum",
    "enumMember",
    "function",
    "parameter",
    "variable",
    "property",
    "keyword",
    "comment",
    "string",
    "number",
    "operator",
];
/// The semantic token modifiers, in the order their bits refer to.
const TOKEN_MODIFIERS: [&str; 3] = ["declaration", "documentation", "defaultLibrary"];
/// The code of a statement in a library root.
const LIBRARY_STATEMENT: &str = "E0209";
/// The code of a configuration root whose entry declares no root struct.
const NO_ROOT_STRUCT: &str = "E0710";
/// The code of an evaluation that ran out of steps.
const OUT_OF_STEPS: &str = "E0611";
/// The steps of the evaluation that finds a configuration's evaluation
/// errors. It runs after every change, so it gets a twenty-fifth of the
/// default steps, and a program that needs more is evaluated by `stav eval`.
/// The validation of a document that names a host interface gets as many.
const EDITOR_STEPS: u64 = 2_000_000;

/// How the server checks the documents.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The directory that serves `std/<name>` from `<name>.stav`.
    pub std_dir: Option<PathBuf>,
    /// The profile every root is checked under.
    pub profile: Profile,
    /// Where installed and fetched host interfaces are found. `None` takes
    /// the directories of the environment.
    pub store: Option<Store>,
    /// Whether the server never fetches a host interface, and uses only the
    /// copies it has.
    pub offline: bool,
}

/// How long the server waits before it tries again to download an
/// interface whose download failed.
const RETRY_AFTER: Duration = Duration::from_secs(60);

/// The documents the editor has open and what the server knows of them.
///
/// [`Server::handle`] answers one message from the editor and returns the
/// messages to send back. Diagnostics are not sent there: a change marks
/// its document, and [`Server::diagnostics`] publishes the marked ones, so
/// that the caller decides how long to wait after the last change.
pub struct Server {
    options: Options,
    encoding: Encoding,
    documents: BTreeMap<String, Document>,
    stale: BTreeSet<String>,
    /// Missing markers share their open-buffer lookup until analyses are invalidated.
    /// Scanning buffers for each root took 0.45 s for a 24-document debug refresh
    /// and 1.59 s for 48 documents in the same directory.
    unsaved_manifests: RefCell<BTreeMap<OsString, bool>>,
    /// What the analysis that is running has read. The loader of a root,
    /// which its host owns, adds to it too.
    reads: SharedReads,
    initialized: bool,
    shutdown: bool,
    /// Whether the editor can watch files for the server.
    watch: bool,
    /// Whether the editor reads the parameters of a signature as offsets
    /// into its label, and not only as their text.
    label_offsets: bool,
    /// Whether the editor takes edits that name the versions of documents.
    versioned_edits: bool,
    /// Where host interfaces are found, if anywhere.
    store: Option<Store>,
    /// The downloads of interfaces named by URLs.
    fetches: RefCell<Fetches>,
}

/// What the server knows of the interfaces that URLs name: which the user
/// was asked about, which are being downloaded, and which failed.
#[derive(Default)]
struct Fetches {
    /// The URL of each request that asks the user, by the request's id.
    asking: BTreeMap<String, String>,
    /// The URLs the user was asked about, with whether the user agreed.
    /// A URL still waiting for an answer has `None`.
    answers: BTreeMap<String, Option<bool>>,
    /// The URLs to download, which the caller of [`Server::fetches`] takes.
    queued: BTreeSet<String>,
    /// The URLs being downloaded.
    running: BTreeSet<String>,
    /// When each failed download failed, and why.
    failed: BTreeMap<String, (Instant, String)>,
    /// The requests to send to the editor.
    requests: Vec<Value>,
    /// The number of requests sent so far, which numbers their ids.
    sent: u64,
}

struct Document {
    path: Option<PathBuf>,
    buffer_key: OnceCell<Option<PathBuf>>,
    /// Rewalking every open document for each missing marker took 1.188 s
    /// to refresh 48 documents with distinct directory spellings in a debug
    /// build, compared with 0.209 s for one spelling.
    reserved_paths: OnceCell<Option<PackageBufferPaths>>,
    text: String,
    /// The version that the editor gave `text`, if it gave one.
    version: Option<i64>,
    analysis: Option<Analysis>,
    /// Package document links from the last selected analysis survive unrelated buffer edits.
    package_targets: BTreeSet<PathBuf>,
    /// What the analysis whose diagnostics were published last has read. It
    /// outlives the analysis, because a change discards every analysis and
    /// queues only the documents that read the changed file.
    reads: Reads,
    /// What the current analysis has read, unless it is published.
    unpublished_reads: Option<Reads>,
}

/// The files that an analysis read or tried to read.
#[derive(Default)]
struct Reads {
    /// The files, by the keys of their buffers.
    files: BTreeSet<PathBuf>,
    /// The paths that select no file and no place for one, such as a path in
    /// a missing directory. A later change may give them a file.
    unresolved: BTreeSet<PathBuf>,
}

impl Reads {
    fn insert(&mut self, path: &Path) {
        match buffer_key(path) {
            Some(key) => self.files.insert(key),
            None => self.unresolved.insert(path.to_owned()),
        };
    }

    fn append(&mut self, mut other: Reads) {
        self.files.append(&mut other.files);
        self.unresolved.append(&mut other.unresolved);
    }

    /// Returns whether the file whose buffer has the key `key` is among them.
    /// `resolved` keeps the keys that the unresolved paths have now, for the
    /// next call about the same change.
    fn contains(&self, key: &Path, resolved: &mut BTreeMap<PathBuf, Option<PathBuf>>) -> bool {
        // Comparing entries reads the file system. With 24 documents of 40
        // imports each open, an edit made 2242 `statx` calls without the
        // comparison of the names.
        let same = |read: &Path| may_name_one_entry(read, key) && same_logical_entry(read, key);
        self.files.contains(key)
            || self.files.iter().any(|read| same(read))
            || self.unresolved.iter().any(|path| {
                resolved
                    .entry(path.clone())
                    .or_insert_with(|| buffer_key(path))
                    .as_deref()
                    .is_some_and(same)
            })
    }
}

/// The reads of the running analysis, shared by the server and the loaders
/// that it gives to hosts. The lock keeps [`Server`] able to move between
/// threads, and nothing ever waits for it.
#[derive(Clone, Default)]
struct SharedReads(Arc<Mutex<Reads>>);

impl SharedReads {
    fn insert(&self, path: &Path) {
        let mut reads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        reads.insert(path);
    }

    /// Adds the file whose buffer has the key `key`.
    fn insert_key(&self, key: PathBuf) {
        let mut reads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        reads.files.insert(key);
    }

    fn take(&self) -> Reads {
        std::mem::take(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The logical entry selected by the editor and the file links through which
/// its text can supply a package document. A reserved entry ends the matching chain.
struct PackageBufferPaths {
    selected: PathBuf,
    links: Vec<PathBuf>,
}

fn current_package_document(path: &Path) -> bool {
    stav::manifest::is_manifest(path) || stav::lock::is_lock(path)
}

impl Document {
    fn reserved_paths(&self) -> Option<&PackageBufferPaths> {
        self.reserved_paths
            .get_or_init(|| {
                let path = self.file_path()?;
                let role = reserved_path(path).ok()?;
                Some(PackageBufferPaths {
                    selected: logical_path(path),
                    links: buffer_link_paths(path, role.as_deref()).collect(),
                })
            })
            .as_ref()
    }

    fn buffer_key(&self) -> Option<&Path> {
        self.buffer_key
            .get_or_init(|| buffer_key(self.path.as_deref()?))
            .as_deref()
    }

    fn file_path(&self) -> Option<&Path> {
        self.buffer_key()?;
        self.path.as_deref()
    }

    fn reserved(&self, uri: &str) -> std::io::Result<Option<PathBuf>> {
        let Some(path) = self.path.as_deref() else {
            if uri::local_file_resource(uri).is_some() {
                return Err(std::io::Error::other(
                    "invalid local file URI. Use an absolute UTF-8 filename with valid percent escapes and remove any query or fragment. Encode a literal `?` as `%3F` and `#` as `%23`",
                ));
            }
            return Ok(None);
        };
        if let Some(role) = reserved_path(path)? {
            if path.is_file() {
                return Ok(Some(role));
            }
            let current = current_package_document(&role);
            let target = file_target_until(path, |hop| {
                // A stored package document link is editable at its own name even if broken.
                (!current
                    || (hop == path
                        && hop.is_symlink()
                        && hop
                            .metadata()
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)))
                    && reserved_spelling(hop.to_owned()) == role
            });
            if target.is_some() {
                return Ok(Some(role));
            }
        } else if path.is_file()
            || !file_link_paths(path).any(|hop| {
                current_package_document(&hop)
                    || hop.ends_with("stav.pkg")
                    || hop.ends_with(stav::lock::LEGACY_FILE_NAME)
            })
        {
            return Ok(None);
        }
        let cause = path
            .metadata()
            .err()
            .unwrap_or_else(|| std::io::Error::other("not a regular file"));
        Err(std::io::Error::new(
            cause.kind(),
            format!("cannot read `{}`: {cause}", path.display()),
        ))
    }

    fn skip_syntax_queries(&self, uri: &str) -> bool {
        match self.reserved(uri) {
            Ok(Some(path)) => {
                !current_package_document(&path) || self.text.len() > stav::MAX_SOURCE_LEN
            }
            Ok(None) => false,
            Err(_) => true,
        }
    }
}

/// An open program can have a stored filename used for loading and a
/// different spelling selected by the editor.
#[derive(Clone, Copy)]
struct OpenProgram<'a> {
    stored: &'a Path,
    selected: &'a Path,
    uri: &'a str,
    text: &'a str,
}

struct Analysis {
    document_uri: String,
    package_targets: BTreeSet<PathBuf>,
    checked: Checked,
    file: Option<FileId>,
    /// Whether the root is a configuration root, which has a value.
    config: bool,
    /// Whether the document has statements but no entry includes it, so
    /// that it is checked as a library without the statement errors.
    orphan: bool,
    /// Diagnostics about the document that come from outside the program,
    /// such as packages that cannot be used.
    extra: Vec<Value>,
    /// The packages of the root, which locate the files of packages.
    packages: Option<Packages>,
    /// Whether the document cannot be checked, because its host interface
    /// cannot be used, so that only `extra` is published.
    blocked: bool,
    /// Whether the document is a host interface. Its modules are then
    /// checked as one source, so a name can resolve to another module.
    is_interface: bool,
    /// The entry of the root.
    entry: PathBuf,
    /// The interface the document is checked against.
    interface: Option<InterfaceFile>,
    /// What the validation against the interface found, once it ran.
    validated: Option<Option<Diagnostics>>,
}

/// A host interface that a root is checked against, for locating its
/// declarations and for finding other entries that name it.
#[derive(Clone)]
struct InterfaceFile {
    named: Named,
    loaded: interface::Loaded,
    /// The document whose text is loaded, or the file when none is open.
    uri: String,
}

impl InterfaceFile {
    fn stored(named: &Named, loaded: interface::Loaded) -> Self {
        Self {
            named: named.clone(),
            uri: uri::from_path(&loaded.origin),
            loaded,
        }
    }

    /// Returns the lines in the file before the interface: one for the
    /// cached copy of a URL, which starts with its validators.
    fn lines_before(&self) -> u32 {
        u32::from(matches!(self.named.reference, Reference::Url(_)))
    }
}

impl Analysis {
    /// Validates the program against its interface under the limits of the
    /// editor. A program without an interface, one with errors and one
    /// whose packages cannot be used are not validated.
    fn validate(&self) -> Option<Diagnostics> {
        if self.interface.is_none() || !self.extra.is_empty() || self.checked.errors().is_some() {
            return None;
        }
        self.checked.validate(&editor_limits()).err()
    }

    /// Returns the file of the program that was read from `path`. A section
    /// of the interface may have the same name, but it has no path.
    fn file_at(checked: &Checked, path: &Path) -> Option<FileId> {
        checked
            .files()
            .find(|(file, name)| Path::new(name) == path && checked.path(*file).is_some())
            .map(|(file, _)| file)
    }
}

/// Returns the limits that the editor evaluates a file under.
fn editor_limits() -> Limits {
    let mut limits = Limits::default();
    limits.steps = EDITOR_STEPS;
    limits
}

impl Server {
    /// Returns a server with no open documents.
    pub fn new(options: Options) -> Self {
        Self {
            encoding: Encoding::Utf16,
            documents: BTreeMap::new(),
            stale: BTreeSet::new(),
            unsaved_manifests: RefCell::default(),
            reads: SharedReads::default(),
            initialized: false,
            shutdown: false,
            watch: false,
            label_offsets: false,
            versioned_edits: false,
            store: options.store.clone().or_else(Store::from_env),
            options,
            fetches: RefCell::new(Fetches::default()),
        }
    }

    /// Returns the URLs of host interfaces that the server wants downloaded
    /// or revalidated, each once. The caller downloads each with
    /// [`Store::refresh`] away from the server's thread, and reports the
    /// result with [`Server::fetched`].
    pub fn fetches(&mut self) -> Vec<String> {
        let mut fetches = self.fetches.borrow_mut();
        let queued = std::mem::take(&mut fetches.queued);
        fetches.running.extend(queued.iter().cloned());
        queued.into_iter().collect()
    }

    /// Returns the store where interfaces are found and cached.
    pub fn store(&self) -> Option<&Store> {
        self.store.as_ref()
    }

    /// Records that the download of `url` ended with `result`: whether the
    /// copy changed, or why the download failed. A change checks every
    /// open document again.
    pub fn fetched(&mut self, url: &str, result: Result<bool, String>) {
        let mut fetches = self.fetches.borrow_mut();
        fetches.running.remove(url);
        let recheck = match result {
            Ok(changed) => {
                fetches.failed.remove(url);
                changed
            }
            Err(reason) => {
                fetches
                    .failed
                    .insert(url.to_owned(), (Instant::now(), reason));
                true
            }
        };
        drop(fetches);
        if recheck {
            self.refresh_all();
        }
    }

    /// Returns the requests that the server sends to the editor, such as
    /// asking whether to download an interface.
    pub fn requests(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.fetches.borrow_mut().requests)
    }

    /// Returns whether the editor asked the server to shut down.
    pub fn is_shut_down(&self) -> bool {
        self.shutdown
    }

    /// Returns whether a document changed since its diagnostics were last
    /// published.
    pub fn has_stale_diagnostics(&self) -> bool {
        !self.stale.is_empty()
    }

    /// Answers one message and returns the messages to send: the response
    /// of a request, and for a notification the requests it leads to.
    ///
    /// A request before `initialize` gets the error `-32002`, a request
    /// after `shutdown` and a message with an id but neither a method nor a
    /// result get `-32600`, and the editor's responses to the server's own
    /// requests are dropped. Notifications before `initialize` and after
    /// `shutdown` are dropped too.
    pub fn handle(&mut self, message: &Value) -> Vec<Value> {
        let id = message.get("id");
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            let response = message.get("result").is_some() || message.get("error").is_some();
            if response && let Some(id) = id.and_then(Value::as_str) {
                self.answered(id, &message["result"]);
            }
            return match id {
                Some(id) if !response => {
                    vec![error(id, INVALID_REQUEST, "the message has no method")]
                }
                _ => Vec::new(),
            };
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match id {
            Some(id) if !self.initialized && method != "initialize" => {
                vec![error(
                    id,
                    SERVER_NOT_INITIALIZED,
                    "the server is not initialized",
                )]
            }
            Some(id) if self.shutdown => {
                vec![error(id, INVALID_REQUEST, "the server is shut down")]
            }
            Some(id) => vec![match self.request(method, &params) {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err((code, text)) => error(id, code, &text),
            }],
            None if !self.initialized || self.shutdown => Vec::new(),
            None => self.notification(method, &params),
        }
    }

    /// Publishes the diagnostics of every document that changed since they
    /// were last published, in the order of their URIs, with the version of
    /// the text that they describe.
    pub fn diagnostics(&mut self) -> Vec<Value> {
        let stale = std::mem::take(&mut self.stale);
        stale
            .into_iter()
            .map(|uri| {
                let items = match self.documents.contains_key(&uri) {
                    true => self.document_diagnostics(&uri),
                    false => Vec::new(),
                };
                let mut params = json!({"uri": uri, "diagnostics": items});
                if let Some(document) = self.documents.get_mut(&uri) {
                    if let Some(version) = document.version {
                        params["version"] = json!(version);
                    }
                    if let Some(reads) = document.unpublished_reads.take() {
                        document.reads = reads;
                    }
                }
                json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/publishDiagnostics",
                    "params": params,
                })
            })
            .collect()
    }

    fn request(&mut self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => Ok(self.initialize(params)),
            "shutdown" => {
                self.shutdown = true;
                Ok(Value::Null)
            }
            "textDocument/hover" => self.at(params, Self::hover),
            "textDocument/definition" => match self.at_interface(params, Self::definition)? {
                Some(found) => Ok(found),
                None => self.at(params, Self::definition),
            },
            "textDocument/references" => self.references(params),
            "textDocument/rename" => self.rename(params),
            "textDocument/codeAction" => self.code_actions(params),
            "textDocument/signatureHelp" => self.at(params, Self::signature_help),
            "textDocument/completion" => self.at(params, Self::completion),
            "textDocument/formatting" => Ok(self.formatting(&document_uri(params)?)),
            "textDocument/documentSymbol" => Ok(self.symbols(&document_uri(params)?)),
            "textDocument/semanticTokens/full" => Ok(self.tokens(&document_uri(params)?)),
            _ => Err((METHOD_NOT_FOUND, format!("unknown method `{method}`"))),
        }
    }

    fn notification(&mut self, method: &str, params: &Value) -> Vec<Value> {
        match method {
            "initialized" if self.watch => return vec![watch_files()],
            "textDocument/didSave" | "workspace/didChangeWatchedFiles" => {
                self.refresh_all();
                return Vec::new();
            }
            _ => {}
        }
        let Ok(uri) = document_uri(params) else {
            return Vec::new();
        };
        match method {
            "textDocument/didOpen" => {
                let text = params["textDocument"]["text"].as_str().unwrap_or_default();
                self.documents.insert(
                    uri.clone(),
                    Document {
                        path: uri::to_path(&uri),
                        buffer_key: OnceCell::new(),
                        reserved_paths: OnceCell::new(),
                        text: text.to_owned(),
                        version: params["textDocument"]["version"].as_i64(),
                        analysis: None,
                        package_targets: BTreeSet::new(),
                        reads: Reads::default(),
                        unpublished_reads: None,
                    },
                );
                self.changed(uri, true);
            }
            "textDocument/didChange" => {
                let text = params["contentChanges"]
                    .as_array()
                    .and_then(|changes| changes.last())
                    .and_then(|change| change["text"].as_str());
                let Some(document) = self.documents.get_mut(&uri) else {
                    return Vec::new();
                };
                document.version = params["textDocument"]["version"].as_i64();
                if let Some(text) = text {
                    document.text = text.to_owned();
                    document.package_targets.clear();
                    self.changed(uri, false);
                }
            }
            "textDocument/didClose" => {
                self.documents.remove(&uri);
                self.changed(uri, true);
            }
            _ => {}
        }
        Vec::new()
    }

    /// Imports can use any open buffer, so queries always need fresh analyses.
    /// Republish the documents that read the changed file, and every document
    /// when package data can change, or when opening or closing an unsaved file
    /// can change a host interface's path markers.
    /// With 24 independent programs open, a full refresh on one edit would
    /// check and publish all 24 again.
    fn changed(&mut self, uri: String, opened_or_closed: bool) {
        if uri::to_path(&uri)
            .filter(|path| buffer_target(path).is_some())
            .is_some_and(|path| {
                let Ok(role) = reserved_path(&path) else {
                    return false;
                };
                role.as_deref().is_some_and(current_package_document)
                    || (opened_or_closed
                        && role
                            .as_deref()
                            .unwrap_or(&path)
                            .metadata()
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound))
                    || (self
                        .documents
                        .values()
                        .any(|doc| !doc.package_targets.is_empty())
                        && buffer_link_paths(&path, role.as_deref()).any(|hop| {
                            self.documents
                                .values()
                                .flat_map(|doc| &doc.package_targets)
                                .any(|target| same_logical_entry(target, &hop))
                        }))
            })
        {
            self.refresh_all();
        } else {
            self.forget_analyses();
            if let Some(key) = uri::to_path(&uri).as_deref().and_then(buffer_key) {
                let mut resolved = BTreeMap::new();
                self.queue(|other, document| {
                    other == uri || document.reads.contains(&key, &mut resolved)
                });
            }
        }
        self.stale.insert(uri);
    }

    fn refresh_all(&mut self) {
        self.forget_analyses();
        self.queue(|_, _| true);
    }

    /// Queues the open documents that `select` returns true for, given their
    /// URIs, so that their diagnostics are published again.
    fn queue(&mut self, mut select: impl FnMut(&str, &Document) -> bool) {
        for (uri, document) in &self.documents {
            if select(uri, document) {
                self.stale.insert(uri.clone());
            }
        }
    }

    fn forget_analyses(&mut self) {
        self.unsaved_manifests.get_mut().clear();
        for document in self.documents.values_mut() {
            document.buffer_key.take();
            document.reserved_paths.take();
            document.analysis = None;
        }
    }

    fn initialize(&mut self, params: &Value) -> Value {
        self.initialized = true;
        self.watch =
            params["capabilities"]["workspace"]["didChangeWatchedFiles"]["dynamicRegistration"]
                .as_bool()
                .unwrap_or(false);
        self.label_offsets = params["capabilities"]["textDocument"]["signatureHelp"]["signatureInformation"]
            ["parameterInformation"]["labelOffsetSupport"]
            == true;
        self.versioned_edits =
            params["capabilities"]["workspace"]["workspaceEdit"]["documentChanges"] == true;
        let utf8 = params["capabilities"]["general"]["positionEncodings"]
            .as_array()
            .is_some_and(|encodings| encodings.iter().any(|e| e == "utf-8"));
        self.encoding = if utf8 {
            Encoding::Utf8
        } else {
            Encoding::Utf16
        };
        json!({
            "capabilities": {
                "positionEncoding": self.encoding.name(),
                "textDocumentSync": {"openClose": true, "change": 1, "save": true},
                "hoverProvider": true,
                "definitionProvider": true,
                "referencesProvider": true,
                "renameProvider": true,
                "codeActionProvider": {"codeActionKinds": [QUICK_FIX]},
                "completionProvider": {"triggerCharacters": ["."]},
                "signatureHelpProvider": {"triggerCharacters": ["(", ","]},
                "documentFormattingProvider": true,
                "documentSymbolProvider": true,
                "semanticTokensProvider": {
                    "legend": {"tokenTypes": TOKEN_TYPES, "tokenModifiers": TOKEN_MODIFIERS},
                    "full": true,
                },
            },
            "serverInfo": {"name": "stav-lsp", "version": env!("CARGO_PKG_VERSION")},
        })
    }

    /// Answers a request about a position of a document with `answer`,
    /// given the analysis, the document's file and the byte offset.
    fn at<T: Default>(
        &mut self,
        params: &Value,
        answer: fn(&Self, &Analysis, FileId, usize) -> T,
    ) -> Result<T, (i64, String)> {
        let uri = document_uri(params)?;
        let line = params["position"]["line"].as_u64();
        let character = params["position"]["character"].as_u64();
        let (Some(line), Some(character)) = (line, character) else {
            return Err((INVALID_PARAMS, "the request has no position".to_owned()));
        };
        let line = u32::try_from(line).unwrap_or(u32::MAX);
        let character = u32::try_from(character).unwrap_or(u32::MAX);
        self.analyze(&uri);
        let Some(document) = self.documents.get(&uri) else {
            return Ok(T::default());
        };
        let Some(analysis) = &document.analysis else {
            return Ok(T::default());
        };
        let Some(file) = analysis.file else {
            return Ok(T::default());
        };
        let offset = LineIndex::new(&document.text, self.encoding).offset(line, character);
        Ok(answer(self, analysis, file, offset))
    }

    /// Answers a request about a position of an open interface with the first
    /// open program that names the interface and has an answer. Returns
    /// `None` when there is none, or when the document is no interface.
    fn at_interface<T: Default + PartialEq>(
        &mut self,
        params: &Value,
        answer: fn(&Self, &Analysis, FileId, usize) -> T,
    ) -> Result<Option<T>, (i64, String)> {
        let point = self.at(params, |server, analysis, file, offset| {
            let shown = server
                .shown(analysis, file)
                .filter(|_| analysis.is_interface)?;
            Some(shown.place(Span {
                start: offset,
                end: offset,
            }))
        })?;
        let Some(point) = point else {
            return Ok(None);
        };
        self.analyze_all();
        Ok(self.programs().find_map(|analysis| {
            analysis.checked.files().find_map(|(file, _)| {
                let offset = self.shown(analysis, file)?.span(&point)?.start;
                Some(answer(self, analysis, file, offset)).filter(|found| *found != T::default())
            })
        }))
    }

    fn analyze_all(&mut self) {
        let open: Vec<String> = self.documents.keys().cloned().collect();
        for uri in &open {
            self.analyze(uri);
        }
    }

    /// Returns the programs of the open documents that are no interfaces.
    fn programs(&self) -> impl Iterator<Item = &Analysis> {
        let analyses = self.documents.values().filter_map(|d| d.analysis.as_ref());
        analyses.filter(|analysis| !analysis.is_interface)
    }

    fn hover(&self, analysis: &Analysis, file: FileId, offset: usize) -> Value {
        let checked = &analysis.checked;
        let Some(root) = checked.syntax(file) else {
            return Value::Null;
        };
        let node = root
            .cover(offset)
            .or_else(|| offset.checked_sub(1).and_then(|before| root.cover(before)));
        let Some(found) = node.and_then(|node| checked.describe(node)) else {
            return Value::Null;
        };
        let mut value = format!("```stav\n{}\n```", found.detail);
        if let Some(doc) = found.doc {
            value.push_str("\n\n");
            value.push_str(&doc);
        }
        json!({"contents": {"kind": "markdown", "value": value}})
    }

    fn definition(&self, analysis: &Analysis, file: FileId, offset: usize) -> Value {
        let checked = &analysis.checked;
        let Some(root) = checked.syntax(file) else {
            return Value::Null;
        };
        let node = root
            .cover(offset)
            .or_else(|| offset.checked_sub(1).and_then(|before| root.cover(before)));
        node.and_then(|node| checked.describe(node))
            .and_then(|found| found.definition)
            .and_then(|at| self.location(analysis, at))
            .unwrap_or(Value::Null)
    }

    /// Returns the places of the declarations that the name at a position
    /// belongs to.
    fn declared(&self, analysis: &Analysis, file: FileId, offset: usize) -> BTreeSet<Place> {
        let checked = &analysis.checked;
        checked
            .occurrences(file)
            .iter()
            .filter(|found| (found.span.start..=found.span.end).contains(&offset))
            .filter_map(|found| {
                let shown = self.shown(analysis, found.declaration.file)?;
                Some(shown.place(found.declaration.span))
            })
            .collect()
    }

    /// Finds the names that belong to the same declarations as the name at a
    /// position, in the programs of all open documents. A place that several
    /// programs read is given once.
    fn references(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let declared = match self.at_interface(params, Self::declared)? {
            Some(declared) => declared,
            None => self.at(params, |server, analysis, file, offset| {
                if analysis.is_interface {
                    return BTreeSet::new();
                }
                server.declared(analysis, file, offset)
            })?,
        };
        if declared.is_empty() {
            return Ok(Value::Null);
        }
        let with_declaration = params["context"]["includeDeclaration"] != false;
        self.analyze_all();
        let mut found: BTreeMap<Place, Value> = BTreeMap::new();
        for analysis in self.programs() {
            let checked = &analysis.checked;
            let shown: Vec<(FileId, Shown<'_>)> = checked
                .files()
                .filter_map(|(file, _)| Some((file, self.shown(analysis, file)?)))
                .collect();
            let wanted: BTreeSet<SourceSpan> = shown
                .iter()
                .flat_map(|(file, shown)| {
                    declared.iter().filter_map(|place| {
                        Some(SourceSpan {
                            file: *file,
                            span: shown.span(place)?,
                        })
                    })
                })
                .collect();
            if wanted.is_empty() {
                continue;
            }
            for (file, shown) in &shown {
                let Some(uri) = &shown.uri else { continue };
                for name in checked.occurrences(*file) {
                    let at = SourceSpan {
                        file: *file,
                        span: name.span,
                    };
                    if !wanted.contains(&name.declaration)
                        || (!with_declaration && name.declaration == at)
                    {
                        continue;
                    }
                    let location = json!({"uri": uri, "range": shown.range(name.span)});
                    let place = shown.place(name.span);
                    // The document's own analysis has the name that the editor
                    // opened the file under.
                    if Some(*file) == analysis.file {
                        found.insert(place, location);
                    } else {
                        found.entry(place).or_insert(location);
                    }
                }
            }
        }
        Ok(found.into_values().collect())
    }

    /// Renames the declaration that the name at a position belongs to, in the
    /// programs of all open documents. Each program checks its own edits, and
    /// all programs that read a file must need the same edits of it.
    fn rename(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let Some(name) = params["newName"].as_str() else {
            return Err((INVALID_PARAMS, "the request has no new name".to_owned()));
        };
        let failed = |message: String| (REQUEST_FAILED, message);
        self.analyze_all();
        if let Some(path) = self.changed_file() {
            self.refresh_all();
            return Err(failed(format!(
                "`{}` changed since it was checked. Try again",
                path.display()
            )));
        }
        let target = self.at(params, |server, analysis, file, offset| {
            Some(server.rename_target(analysis, file, offset))
        })?;
        target
            .unwrap_or_else(|| Err("the document is not checked as a program".to_owned()))
            .and_then(|declared| self.rename_everywhere(&declared, name))
            .map_err(failed)
    }

    /// Finds a file of the open programs whose text is no longer the one that
    /// was checked. An editor may not report the changes on disk.
    fn changed_file(&self) -> Option<PathBuf> {
        self.programs().find_map(|analysis| {
            let checked = &analysis.checked;
            checked.files().find_map(|(file, _)| {
                let path = checked.path(file).filter(|_| Some(file) != analysis.file)?;
                let text = self.source_of(&path, buffer_key(&path).as_deref());
                (text.as_deref() != checked.source(file)).then_some(path)
            })
        })
    }

    /// Returns the place of the declaration that the name at `offset` belongs
    /// to, or why it cannot be renamed.
    fn rename_target(
        &self,
        analysis: &Analysis,
        file: FileId,
        offset: usize,
    ) -> Result<Place, String> {
        if analysis.is_interface {
            return Err("a host interface declares the name".to_owned());
        }
        let checked = &analysis.checked;
        let declaration = checked
            .rename_target(file, offset)
            .map_err(|error| self.rename_error(analysis, &error))?;
        let shown = self.shown(analysis, declaration.file);
        let shown = shown.ok_or("the declaration is in no file on disk")?;
        Ok(shown.place(declaration.span))
    }

    /// Returns the message of `error` with the place it names.
    fn rename_error(&self, analysis: &Analysis, error: &RenameError) -> String {
        let place = error.place.and_then(|at| {
            let shown = self.shown(analysis, at.file)?;
            let (line, character) = shown.position(at.span.start);
            let file = shown.path.display();
            Some(format!(" (at {file}:{}:{})", line + 1, character + 1))
        });
        format!("{}{}", error.message, place.unwrap_or_default())
    }

    fn rename_everywhere(&self, declared: &Place, name: &str) -> Result<Value, String> {
        let mut edits: BTreeMap<Place, String> = BTreeMap::new();
        let mut uris: BTreeMap<PathBuf, String> = BTreeMap::new();
        let mut programs = Vec::new();
        for analysis in self.programs() {
            let checked = &analysis.checked;
            let shown: Vec<(FileId, Shown<'_>)> = checked
                .files()
                .filter_map(|(file, _)| Some((file, self.shown(analysis, file)?)))
                .collect();
            let declaration = shown.iter().find_map(|(file, shown)| {
                let span = shown.span(declared)?;
                Some(SourceSpan { file: *file, span })
            });
            let mut own: BTreeSet<Edit> = BTreeSet::new();
            if let Some(declaration) = declaration {
                if analysis.blocked {
                    let entry = analysis.entry.display();
                    return Err(format!("`{entry}`, which uses the name, cannot be checked"));
                }
                own = checked
                    .rename(declaration, name)
                    .map_err(|error| self.rename_error(analysis, &error))?
                    .into_iter()
                    .collect();
            }
            for (file, shown) in &shown {
                for edit in own.iter().filter(|edit| edit.file == *file) {
                    let place = shown.place(edit.span);
                    if let Some(uri) = &shown.uri {
                        uris.entry(place.file.clone())
                            .or_insert_with(|| uri.clone());
                    }
                    edits.insert(place, edit.text.clone());
                }
            }
            programs.push((analysis, shown, own));
        }
        let edited: BTreeSet<&Path> = edits.keys().map(|place| place.file.as_path()).collect();
        for path in &edited {
            self.check_editable(path)?;
        }
        for (analysis, shown, own) in &programs {
            if !shown.iter().any(|(_, shown)| edited.contains(shown.key())) {
                continue;
            }
            for (file, shown) in shown {
                let path = analysis.checked.path(*file);
                let current =
                    |edit: &&Edit| path.is_some() && analysis.checked.path(edit.file) == path;
                let own: BTreeMap<Place, &String> = own
                    .iter()
                    .filter(current)
                    .map(|edit| (shown.place(edit.span), &edit.text))
                    .collect();
                let wanted = edits.iter().filter(|(place, _)| place.file == shown.key());
                if !own.iter().map(|(place, text)| (place, *text)).eq(wanted) {
                    return Err(format!(
                        "the open programs do not agree on what the name means in `{}`",
                        shown.path.display()
                    ));
                }
                if own.is_empty() {
                    continue;
                }
                let source = analysis.checked.source(*file).unwrap_or_default();
                let mut text = source.to_owned();
                for place in own.keys().rev() {
                    if let Some(span) = shown.span(place) {
                        text.replace_range(span.range(), own[place]);
                    }
                }
                if declares_root(source) != declares_root(&text) {
                    return Err(format!(
                        "`{}` is checked as a configuration only while it declares a struct `Root`",
                        shown.path.display()
                    ));
                }
            }
        }
        Ok(self.workspace_edit(&edits, &uris))
    }

    /// Returns the fixes of the diagnostics that touch a range of a document.
    fn code_actions(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        let uri = document_uri(params)?;
        let point = |name: &str| {
            let point = &params["range"][name];
            let number = |part: &str| {
                let number = point[part].as_u64()?;
                Some(u32::try_from(number).unwrap_or(u32::MAX))
            };
            number("line").zip(number("character"))
        };
        let Some(range) = point("start").zip(point("end")) else {
            return Err((INVALID_PARAMS, "the request has no range".to_owned()));
        };
        // A kind stands for the kinds below it, and the empty kind for all.
        let only = params["context"]["only"].as_array();
        let covers = |kind: &Value| kind == QUICK_FIX || kind == "";
        if only.is_some_and(|only| !only.is_empty() && !only.iter().any(covers)) {
            return Ok(json!([]));
        }
        self.analyze(&uri);
        if self.touched(&uri, range).is_empty() {
            return Ok(json!([]));
        }
        self.analyze_all();
        if self.changed_file().is_some() {
            self.refresh_all();
            self.analyze_all();
        }
        Ok(self.fixes(&uri, &self.touched(&uri, range)).into())
    }

    /// Returns the diagnostics of the document `uri` that touch a range, by
    /// their index as [`stav::Fix`] gives it. A document that is not checked
    /// as a program has none.
    fn touched(&self, uri: &str, (start, end): ((u32, u32), (u32, u32))) -> Vec<usize> {
        let document = self.documents.get(uri);
        let Some((document, analysis)) =
            document.and_then(|document| Some((document, document.analysis.as_ref()?)))
        else {
            return Vec::new();
        };
        let checked = &analysis.checked;
        let Some(path) = analysis.file.and_then(|file| checked.path(file)) else {
            return Vec::new();
        };
        if analysis.blocked {
            return Vec::new();
        }
        let index = LineIndex::new(&document.text, self.encoding);
        let (start, end) = (index.offset(start.0, start.1), index.offset(end.0, end.1));
        let found = found(checked).iter().enumerate().filter(|(_, item)| {
            let span = item.diagnostic.span;
            span.start <= end
                && start <= span.end
                && item.file.and_then(|file| checked.path(file)).as_ref() == Some(&path)
        });
        found.map(|(index, _)| index).collect()
    }

    /// Returns a code action for each fix of the diagnostics `touched` of the
    /// document `uri`. A fix that edits a file that must not change is left
    /// out, and so is one that another open program with the file has not.
    fn fixes(&self, uri: &str, touched: &[usize]) -> Vec<Value> {
        let document = self.documents.get(uri);
        let Some((document, analysis)) =
            document.and_then(|document| Some((document, document.analysis.as_ref()?)))
        else {
            return Vec::new();
        };
        let index = LineIndex::new(&document.text, self.encoding);
        let mut known = BTreeSet::new();
        let mut actions = Vec::new();
        for fix in analysis.checked.fixes_of(touched.iter().copied()) {
            let Some(item) = found(&analysis.checked).iter().nth(fix.diagnostic) else {
                continue;
            };
            let Some(file) = item.file else { continue };
            let mut uris = BTreeMap::new();
            let Some(edits) = self.placed(analysis, &fix, &mut uris) else {
                continue;
            };
            let editable = |place: &Place| self.check_editable(&place.file).is_ok();
            // A file with two roles has one diagnostic for each.
            if known.contains(&(fix.title.clone(), edits.clone()))
                || !edits.keys().all(editable)
                || !self.agreed(analysis, item, &edits)
            {
                continue;
            }
            actions.push(json!({
                "title": fix.title,
                "kind": QUICK_FIX,
                "diagnostics": [self.diagnostic(analysis, file, &index, &item.diagnostic)],
                "edit": self.workspace_edit(&edits, &uris),
            }));
            known.insert((fix.title, edits));
        }
        actions
    }

    /// Returns the edits of `fix` by where the editor sees them, and adds the
    /// URIs of their files to `uris`. Returns `None` when a file is not on
    /// disk.
    fn placed(
        &self,
        analysis: &Analysis,
        fix: &stav::Fix,
        uris: &mut BTreeMap<PathBuf, String>,
    ) -> Option<BTreeMap<Place, String>> {
        let edits = fix.edits.iter().map(|edit| {
            let shown = self.shown(analysis, edit.file)?;
            let place = shown.place(edit.span);
            uris.insert(place.file.clone(), shown.uri?);
            Some((place, edit.text.clone()))
        });
        edits.collect()
    }

    /// Returns whether every other open program that reads a file of `edits`
    /// has a fix with the same edits for `item`, a diagnostic of `analysis`.
    /// The text that is wrong in one program can be right in another.
    fn agreed(
        &self,
        analysis: &Analysis,
        item: &FileDiagnostic,
        edits: &BTreeMap<Place, String>,
    ) -> bool {
        let at = |analysis: &Analysis, item: &FileDiagnostic| {
            let shown = self.shown(analysis, item.file?)?;
            Some(shown.place(item.diagnostic.span))
        };
        let place = at(analysis, item);
        let mut others = self
            .programs()
            .filter(|other| !std::ptr::eq(*other, analysis));
        others.all(|other| {
            let checked = &other.checked;
            let mut files = checked.files();
            let reads = files.any(|(file, _)| {
                let shown = self.shown(other, file);
                shown.is_some_and(|shown| edits.keys().any(|edit| edit.file == shown.key()))
            });
            if !reads {
                return true;
            }
            let same = found(checked).iter().enumerate().filter(|(_, own)| {
                own.diagnostic.code == item.diagnostic.code && at(other, own) == place
            });
            let same: Vec<usize> = same.map(|(index, _)| index).collect();
            !other.blocked
                && checked.fixes_of(same).iter().any(|fix| {
                    self.placed(other, fix, &mut BTreeMap::new()).as_ref() == Some(edits)
                })
        })
    }

    /// Refuses to edit the file whose buffer has the key `path` when it
    /// belongs to a downloaded package or to the std catalog, or when two
    /// open documents hold its text.
    fn check_editable(&self, path: &Path) -> Result<(), String> {
        let shown = path.display();
        let std_dir = self.options.std_dir.as_deref().map(real);
        if std_dir.is_some_and(|dir| path.starts_with(dir)) {
            return Err(format!("`{shown}` is a standard module"));
        }
        if package_cache().is_some_and(|cache| stav::packages::in_package_cache(path, &cache)) {
            return Err(format!("`{shown}` belongs to a downloaded package"));
        }
        let open = self.documents.values();
        let open = open.filter(|document| document.buffer_key() == Some(path));
        if open.count() > 1 {
            return Err(format!("`{shown}` is open under two names"));
        }
        Ok(())
    }

    /// Returns the protocol form of `edits`. An open document is named by its
    /// own URI, and any other file by the one in `uris`.
    fn workspace_edit(
        &self,
        edits: &BTreeMap<Place, String>,
        uris: &BTreeMap<PathBuf, String>,
    ) -> Value {
        let mut files: BTreeMap<&Path, Vec<Value>> = BTreeMap::new();
        for (place, text) in edits {
            let point = |(line, character)| json!({"line": line, "character": character});
            let range = json!({"start": point(place.start), "end": point(place.end)});
            let edits = files.entry(&place.file).or_default();
            edits.push(json!({"range": range, "newText": text}));
        }
        let files = files.into_iter().map(|(path, edits)| {
            let open = self.supplier_of_key(path).map(|(uri, _)| uri);
            let version = open.and_then(|uri| self.documents[uri].version);
            let uri = open.or_else(|| uris.get(path).map(String::as_str));
            (uri.unwrap_or_default().to_owned(), version, edits)
        });
        match self.versioned_edits {
            true => {
                let changes = files.map(|(uri, version, edits)| {
                    json!({"textDocument": {"uri": uri, "version": version}, "edits": edits})
                });
                json!({"documentChanges": changes.collect::<Vec<_>>()})
            }
            false => {
                let changes = files.map(|(uri, _, edits)| (uri, Value::Array(edits)));
                json!({"changes": changes.collect::<serde_json::Map<_, _>>()})
            }
        }
    }

    fn signature_help(&self, analysis: &Analysis, file: FileId, offset: usize) -> Value {
        let Some(found) = analysis.checked.signature(file, offset) else {
            return Value::Null;
        };
        // The protocol counts the offsets in a label in UTF-16 code units,
        // whatever the encoding of positions is.
        let units = |end: usize| found.label[..end].encode_utf16().count();
        let parameters: Vec<Value> = found
            .parameters
            .iter()
            .map(|span| match self.label_offsets {
                true => json!({"label": [units(span.start), units(span.end)]}),
                false => json!({"label": found.label[span.range()]}),
            })
            .collect();
        // A client marks no parameter for an index past the last one, and
        // the first one for a missing index.
        let active = found.active.unwrap_or(parameters.len());
        let mut signature = json!({"label": found.label, "parameters": parameters});
        if let Some(doc) = &found.doc {
            signature["documentation"] = json!({"kind": "markdown", "value": doc});
        }
        json!({"signatures": [signature], "activeSignature": 0, "activeParameter": active})
    }

    fn completion(&self, analysis: &Analysis, file: FileId, offset: usize) -> Value {
        let items: Vec<Value> = analysis
            .checked
            .complete(file, offset)
            .into_iter()
            .map(completion_item)
            .collect();
        json!({"isIncomplete": false, "items": items})
    }

    fn formatting(&self, uri: &str) -> Value {
        let Some(document) = self.documents.get(uri) else {
            return Value::Null;
        };
        if document.skip_syntax_queries(uri) {
            return json!([]);
        }
        let Ok(formatted) = stav::format(&document.text) else {
            return json!([]);
        };
        if formatted == document.text {
            return json!([]);
        }
        let index = LineIndex::new(&document.text, self.encoding);
        json!([{
            "range": range(&index, Span { start: 0, end: document.text.len() }),
            "newText": formatted,
        }])
    }

    fn symbols(&self, uri: &str) -> Value {
        let Some(document) = self.documents.get(uri) else {
            return Value::Null;
        };
        if document.skip_syntax_queries(uri) {
            return json!([]);
        }
        let parsed = stav::parse(&document.text);
        let index = LineIndex::new(&document.text, self.encoding);
        Value::Array(symbols::outline(parsed.tree.root(), &index))
    }

    /// Returns the semantic tokens of the document `uri`, relative to each
    /// other as the protocol encodes them. A token that spans lines is
    /// split into one token per line.
    fn tokens(&mut self, uri: &str) -> Value {
        self.analyze(uri);
        let mut data = Vec::new();
        let Some(document) = self.documents.get(uri) else {
            return json!({"data": data});
        };
        let Ok(role) = document.reserved(uri) else {
            return json!({"data": data});
        };
        let highlights = if let Some(role) = role {
            if document.text.len() > stav::MAX_SOURCE_LEN {
                return json!({"data": data});
            }
            if stav::lock::is_lock(&role) {
                stav::lock::highlight(&document.text)
            } else if stav::manifest::is_manifest(&role) {
                stav::manifest::highlight(&document.text)
            } else {
                return json!({"data": data});
            }
        } else if let Some((analysis, file)) = document
            .analysis
            .as_ref()
            .and_then(|analysis| Some((analysis, analysis.file?)))
        {
            analysis.checked.highlight(file)
        } else {
            return json!({"data": data});
        };
        let text = &document.text;
        let index = LineIndex::new(text, self.encoding);
        let mut cursor = Cursor::new(&index);
        let (mut last_line, mut last_start) = (0, 0);
        for highlight in highlights {
            let (kind, modifiers) = token_type(&highlight);
            let Some(written) = text.get(highlight.span.range()) else {
                continue;
            };
            let mut start = highlight.span.start;
            for piece in written.split_inclusive('\n') {
                let end = start + piece.trim_end_matches(['\n', '\r']).len();
                let (line, character) = cursor.position(start);
                let (_, end_character) = cursor.position(end);
                start += piece.len();
                if end_character <= character {
                    continue;
                }
                let delta_start = match line == last_line {
                    true => character - last_start,
                    false => character,
                };
                data.extend([
                    line - last_line,
                    delta_start,
                    end_character - character,
                    kind,
                    modifiers,
                ]);
                (last_line, last_start) = (line, character);
            }
        }
        json!({"data": data})
    }

    /// Analyzes the document `uri` unless its analysis is current.
    fn analyze(&mut self, uri: &str) {
        let Some(document) = self.documents.get(uri) else {
            return;
        };
        if document.analysis.is_some() {
            return;
        }
        let mut analysis = document
            .file_path()
            .filter(|path| matches!(reserved_path(path), Ok(None)))
            .map(|path| {
                self.analysis_of(OpenProgram {
                    stored: &reserved_spelling(path.to_owned()),
                    selected: path,
                    uri,
                    text: &document.text,
                })
            });
        if let Some(document) = self.documents.get_mut(uri) {
            document.package_targets = analysis
                .as_mut()
                .map(|analysis| std::mem::take(&mut analysis.package_targets))
                .unwrap_or_default();
            document.unpublished_reads = Some(self.reads.take());
            document.analysis = analysis;
        }
    }

    /// Checks the open document. A host interface is checked as one, and so is
    /// a `stav.host.stav`.
    /// A document that names an interface is checked against it, as an
    /// entry of its root or through an entry that includes it. Otherwise,
    /// a document that declares `Root` is the entry of a configuration
    /// root, and any other is a library root. A document that has
    /// statements is no library: it is checked through the entry that
    /// includes it, when [`Server::includer`] finds one. So is a document
    /// that does not parse, which may be a part being typed.
    fn analysis_of(&self, document: OpenProgram<'_>) -> Analysis {
        let OpenProgram {
            stored: path, text, ..
        } = document;
        if text.starts_with("#! interface ") {
            return self.interface_analysis(document);
        }
        if interface::is_host_file(path) {
            let index = LineIndex::new(text, self.encoding);
            let found = interface::check_host_file(path, text).err();
            let found = found.map(|error| plain_diagnostic(&index, &error));
            return self.blocked(document, found.into_iter().collect());
        }
        match interface::find(path, text) {
            Ok(None) => {}
            Ok(Some(named)) => return self.hosted_analysis(document, &named),
            Err(error) => {
                let index = LineIndex::new(text, self.encoding);
                let value = match &error.site {
                    Site::Directive(_) => plain_diagnostic(&index, &error.diagnostic),
                    Site::HostFile(host) => {
                        let at_start = stav::Diagnostic::error(
                            "E0729",
                            Span { start: 0, end: 0 },
                            error.diagnostic.message.clone(),
                        )
                        .with_note(format!("`{}` names the interface", host.display()));
                        let mut value = plain_diagnostic(&index, &at_start);
                        if let Some(location) =
                            file_location(host, &error.diagnostic, self.encoding)
                        {
                            value["relatedInformation"] = json!([{
                                "location": location,
                                "message": error.diagnostic.message,
                            }]);
                        }
                        value
                    }
                };
                return self.blocked(document, vec![value]);
            }
        }
        if let Some(analysis) = self.config_analysis(path, text, document) {
            return analysis;
        }
        let mut analysis = self.root_analysis(path, document, false);
        let broken = stav::parse(text)
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error);
        if !broken && !analysis.has_code(LIBRARY_STATEMENT) {
            return analysis;
        }
        let found = self.includer(path, |candidate, source| {
            if let Ok(Some(named)) = interface::find(candidate, source) {
                return self.hosted_part(candidate, document, &named);
            }
            self.config_analysis(candidate, source, document)
        });
        if let Some(found) = found {
            return found;
        }
        if !analysis.has_code(LIBRARY_STATEMENT) {
            return analysis;
        }
        analysis.orphan = true;
        let index = LineIndex::new(text, self.encoding);
        analysis.extra.push(json!({
            "range": range(&index, Span { start: 0, end: 0 }),
            "severity": 3,
            "source": "stav",
            "message": "no entry file that declares `Root` includes this file, so its \
                        statements are not checked",
        }));
        analysis
    }

    /// Returns the analysis of a document that is not checked, whose
    /// diagnostics are `extra` alone. The plain check of the document still
    /// serves the outline and highlighting.
    fn blocked(&self, document: OpenProgram<'_>, extra: Vec<Value>) -> Analysis {
        let mut analysis = self
            .config_analysis(document.stored, document.text, document)
            .unwrap_or_else(|| self.root_analysis(document.stored, document, false));
        analysis.blocked = true;
        analysis.package_targets.clear();
        analysis.extra = extra;
        analysis
    }

    /// Checks a host interface that the editor has open, and reports its
    /// errors, or its warnings when it has none, in full.
    fn interface_analysis(&self, document: OpenProgram<'_>) -> Analysis {
        let OpenProgram {
            stored: path, text, ..
        } = document;
        let index = LineIndex::new(text, self.encoding);
        let root = interface::import_root(path);
        let overlay = self.overlay(document);
        let (Ok(found) | Err(found)) =
            interface::check_host(path, text, overlay, &root, stav::MAX_SOURCE_LEN);
        let found = found
            .iter()
            .map(|item| plain_diagnostic(&index, &item.diagnostic))
            .collect();
        let mut analysis = self.blocked(document, found);
        analysis.is_interface = true;
        analysis
    }

    /// Validates the analysis of the document `uri` against its interface,
    /// unless that is done. A file that another file of the interface
    /// includes is no entry, so errors of its own validation do not count.
    /// It is then analyzed through the entry that [`Server::outermost`]
    /// finds.
    fn validate(&mut self, uri: &str) {
        let Some(document) = self.documents.get(uri) else {
            return;
        };
        let Some(analysis) = &document.analysis else {
            return;
        };
        if analysis.interface.is_none() || analysis.validated.is_some() {
            return;
        }
        let mut found = analysis.validate();
        let failed = found
            .iter()
            .flat_map(Diagnostics::iter)
            .any(|item| !item.diagnostic.is_limit());
        let mut outermost = document.file_path().filter(|_| failed).and_then(|path| {
            let document = OpenProgram {
                stored: &reserved_spelling(path.to_owned()),
                selected: path,
                uri,
                text: &document.text,
            };
            self.outermost(analysis, document)
        });
        if let Some(outermost) = &outermost {
            found = outermost.validate();
        }
        let Some(document) = self.documents.get_mut(uri) else {
            return;
        };
        document
            .unpublished_reads
            .get_or_insert_default()
            .append(self.reads.take());
        if let Some(outermost) = &mut outermost {
            document
                .package_targets
                .append(&mut outermost.package_targets);
        }
        document.analysis = outermost.or(document.analysis.take());
        if let Some(analysis) = &mut document.analysis {
            analysis.validated = Some(found);
        }
    }

    /// Returns the analysis of `document` through the entry that no other
    /// file with the same interface includes, starting from the entry of
    /// `analysis`. Returns `None` when that entry is included by no file.
    fn outermost(&self, analysis: &Analysis, document: OpenProgram<'_>) -> Option<Analysis> {
        let interface = analysis.interface.as_ref()?;
        let mut seen = BTreeSet::from([analysis.entry.clone()]);
        let mut inner = analysis.entry.clone();
        let mut outermost = None;
        while let Some(found) = self.includer(&inner, |candidate, source| {
            let named = interface::find(candidate, source).ok()??;
            if seen.contains(candidate) || named.reference != interface.named.reference {
                return None;
            }
            let mut found = self.hosted_root(candidate, document, interface);
            if Analysis::file_at(&found.checked, &inner).is_none() {
                found.file = None;
            }
            Some(found)
        }) {
            inner.clone_from(&found.entry);
            seen.insert(inner.clone());
            outermost = Some(found);
        }
        outermost
    }

    /// Checks the open document against the interface `named`, as an
    /// entry of the interface's root, or through an entry that names the
    /// same interface and includes it, when the document has errors as an
    /// entry.
    fn hosted_analysis(&self, document: OpenProgram<'_>, named: &Named) -> Analysis {
        let OpenProgram {
            stored: path, text, ..
        } = document;
        let index = LineIndex::new(text, self.encoding);
        let interface = match (&named.reference, &self.store) {
            (Reference::Url(url), Some(store)) => self
                .cached(store, named, url)
                .map(|loaded| InterfaceFile::stored(named, loaded)),
            _ => self
                .read_interface(named)
                .map_err(|reason| plain_diagnostic(&index, &interface::unusable(named, reason))),
        };
        let interface = match interface {
            Ok(interface) => interface,
            Err(mut value) => {
                if value["range"].is_null() {
                    value["range"] = range(&index, site_span(named));
                }
                return self.blocked(document, vec![value]);
            }
        };
        let analysis = self.hosted_root(path, document, &interface);
        if analysis.blocked || !analysis.checked.errors().is_some_and(|e| !e.is_empty()) {
            return analysis;
        }
        let found = self.includer(path, |candidate, source| {
            match interface::find(candidate, source) {
                Ok(Some(other)) if other.reference == named.reference => {
                    Some(self.hosted_root(candidate, document, &interface))
                }
                _ => None,
            }
        });
        found.filter(|f| !f.blocked).unwrap_or(analysis)
    }

    /// Checks `document`, a part file that names no interface, through the
    /// entry `entry`, which names `named`. The interface is read as it is
    /// stored, without a download.
    fn hosted_part(
        &self,
        entry: &Path,
        document: OpenProgram<'_>,
        named: &Named,
    ) -> Option<Analysis> {
        let interface = self.read_interface(named).ok()?;
        Some(self.hosted_root(entry, document, &interface)).filter(|a| !a.blocked)
    }

    /// Reads the interface that `named` names: the editor's text of an
    /// interface file that is open, and the stored text of any other
    /// interface.
    fn read_interface(&self, named: &Named) -> Result<InterfaceFile, String> {
        let stored = || {
            let loaded = interface::read(self.store.as_ref(), &named.reference)?;
            Ok(InterfaceFile::stored(named, loaded))
        };
        let Reference::Path(path) = &named.reference else {
            return stored();
        };
        self.reads.insert(path);
        if !matches!(reserved_path(path), Ok(None)) {
            return stored();
        }
        match self.supplier(path) {
            Some((_, text)) if text.len() > stav::MAX_SOURCE_LEN => {
                Err(format!("`{}` is larger than 4 MiB", path.display()))
            }
            Some((uri, text)) => Ok(InterfaceFile {
                named: named.clone(),
                loaded: interface::Loaded {
                    text: text.to_owned(),
                    age: None,
                    origin: path.clone(),
                },
                uri: uri.to_owned(),
            }),
            None => stored(),
        }
    }

    /// Returns the URI and the text of the open document that supplies the
    /// file at `path`: the one opened under the file's own name, or the first
    /// that was opened under a link to it.
    fn supplier(&self, path: &Path) -> Option<(&str, &str)> {
        self.supplier_of_key(&buffer_key(path)?)
    }

    /// Returns what [`Server::supplier`] does, for the file whose buffer has
    /// the key `key`.
    fn supplier_of_key(&self, key: &Path) -> Option<(&str, &str)> {
        let open = |matches: &dyn Fn(&Document, &Path) -> bool| {
            self.documents
                .iter()
                .find(|(_, doc)| doc.buffer_key().is_some_and(|other| matches(doc, other)))
        };
        open(&|doc, other| other == key && doc.path.as_deref() == Some(key))
            .or_else(|| open(&|_, other| other == key))
            .or_else(|| {
                open(&|_, other| may_name_one_entry(other, key) && same_logical_entry(other, key))
            })
            .map(|(uri, doc)| (uri.as_str(), doc.text.as_str()))
    }

    /// Checks the root of `interface` with `entry` as its entry, and finds
    /// `document` among its files.
    fn hosted_root(
        &self,
        entry: &Path,
        document: OpenProgram<'_>,
        interface: &InterfaceFile,
    ) -> Analysis {
        let InterfaceFile { named, loaded, .. } = interface;
        let dir = interface::import_root(entry);
        match interface::read_host(&loaded.origin, &loaded.text, self.overlay(document), &dir) {
            Ok((host, root)) => {
                let mut analysis = self.check_root(host, root, entry, &dir, document);
                analysis.config = false;
                analysis.interface = Some(interface.clone());
                analysis
            }
            Err(errors) => {
                let index = LineIndex::new(document.text, self.encoding);
                let error = interface::invalid(named, &loaded.text, &errors);
                self.blocked(document, vec![plain_diagnostic(&index, &error)])
            }
        }
    }

    /// Returns the cached copy of the interface at `url`, and queues its
    /// revalidation when it is due. Without a copy, it asks the user
    /// whether to download it the first time, queues the download once the
    /// user agrees, and returns a note that the interface is not available,
    /// or `E0727` when the server is offline.
    fn cached(&self, store: &Store, named: &Named, url: &str) -> Result<interface::Loaded, Value> {
        let mut fetches = self.fetches.borrow_mut();
        if let Ok(loaded) = store.read(&named.reference) {
            if !self.options.offline && store.is_due(url) && fetches.may_start(url) {
                fetches.queued.insert(url.to_owned());
            }
            return Ok(loaded);
        }
        let note = |message: String| {
            json!({
                "range": Value::Null,
                "severity": 3,
                "source": "stav",
                "message": message,
            })
        };
        if let Some(reason) = store.checked_cache_path(url).err().or_else(|| {
            self.options
                .offline
                .then(|| format!("no copy of `{url}` is cached, and the server is offline"))
        }) {
            let error = interface::unusable(named, reason);
            let index = LineIndex::new("", self.encoding);
            let mut value = plain_diagnostic(&index, &error);
            value["range"] = Value::Null;
            value["severity"] = json!(1);
            return Err(value);
        }
        let answer = fetches.answers.get(url).copied();
        Err(note(match answer {
            None => {
                fetches.sent += 1;
                let id = format!("stav/fetch/{}", fetches.sent);
                fetches.requests.push(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "window/showMessageRequest",
                    "params": {
                        "type": 3,
                        "message": format!("A Stav file names the host interface at {url}. Download it?"),
                        "actions": [{"title": "Download"}, {"title": "Not now"}],
                    },
                }));
                fetches.asking.insert(id, url.to_owned());
                fetches.answers.insert(url.to_owned(), None);
                format!("the host interface at `{url}` is not available until it is downloaded")
            }
            Some(None) => {
                format!("the host interface at `{url}` is not available until it is downloaded")
            }
            Some(Some(false)) => {
                format!(
                    "the host interface at `{url}` is not available, because its download was declined"
                )
            }
            Some(Some(true)) => {
                if fetches.may_start(url) {
                    fetches.queued.insert(url.to_owned());
                }
                match fetches.failed.get(url) {
                    Some((_, reason)) => {
                        format!("the host interface at `{url}` is not available: {reason}")
                    }
                    None => format!("the host interface at `{url}` is being downloaded"),
                }
            }
        }))
    }

    /// Records the user's answer to the request `id`, when it asked whether
    /// to download an interface.
    fn answered(&mut self, id: &str, result: &Value) {
        let mut fetches = self.fetches.borrow_mut();
        let Some(url) = fetches.asking.remove(id) else {
            return;
        };
        let agreed = result["title"] == "Download";
        fetches.answers.insert(url.clone(), Some(agreed));
        if agreed {
            fetches.queued.insert(url);
        }
        drop(fetches);
        self.refresh_all();
    }

    /// Returns the analysis of the entry that includes the document at
    /// `path`. `check` returns the analysis of a candidate entry, given
    /// its path and text, or `None` when it is no candidate. The candidates
    /// are the other `.stav` files of the document's directory, then of
    /// each directory above it. The search ends at the first directory
    /// that has a candidate, a current or legacy manifest, or a repository root.
    fn includer(
        &self,
        path: &Path,
        check: impl Fn(&Path, &str) -> Option<Analysis>,
    ) -> Option<Analysis> {
        let parent = spelled_parent(path)?;
        for dir in parent.ancestors() {
            let mut candidates: Vec<(PathBuf, bool)> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    let entry = entry.ok()?;
                    let regular = entry.file_type().is_ok_and(|kind| kind.is_file());
                    Some((entry.path(), regular))
                })
                .filter(|(p, _)| {
                    p.extension().is_some_and(|e| e == "stav")
                        && p != path
                        && matches!(reserved_path(p), Ok(None))
                })
                .collect();
            candidates.sort();
            // The listing has the stored names, so the directory of regular
            // files is resolved once for all of them.
            let stored = OnceCell::new();
            let mut found_entry = false;
            for (candidate, regular) in candidates {
                let key = match candidate.file_name().filter(|_| regular) {
                    Some(name) => {
                        let dir = stored.get_or_init(|| stored_path(&real(dir)));
                        Some(dir.join(name))
                    }
                    None => buffer_key(&candidate),
                };
                match &key {
                    Some(key) => self.reads.insert_key(key.clone()),
                    None => self.reads.insert(&candidate),
                }
                let Some(source) = self.source_of(&candidate, key.as_deref()) else {
                    continue;
                };
                let Some(analysis) = check(&candidate, &source) else {
                    continue;
                };
                found_entry = true;
                if analysis.file.is_some() {
                    return Some(analysis);
                }
            }
            let boundary = self.has_manifest(&dir.join(stav::manifest::FILE_NAME))
                || self.has_manifest(&dir.join("stav.pkg"))
                || [".git", ".jj"].iter().any(|name| dir.join(name).exists());
            if found_entry || boundary {
                return None;
            }
        }
        None
    }

    fn has_manifest(&self, path: &Path) -> bool {
        match read_entry_metadata(path, false) {
            Ok(None) => self.has_unsaved_manifest(path),
            Ok(Some(_)) | Err(_) => true,
        }
    }

    fn has_unsaved_manifest(&self, path: &Path) -> bool {
        *self
            .unsaved_manifests
            .borrow_mut()
            .entry(path.as_os_str().to_owned())
            .or_insert_with(|| !present(path) && self.open_package_document(path, |_| {}).is_some())
    }

    fn open_package_document(
        &self,
        path: &Path,
        mut on_target: impl FnMut(&Path),
    ) -> Option<(&str, &str)> {
        buffer_target(path)?;
        let exact = |path: &Path| {
            self.documents
                .iter()
                .filter(|(_, doc)| doc.path.as_deref() == Some(path) && doc.file_path().is_some())
                // Path equality ignores interior dots and repeated separators.
                .min_by_key(|(_, doc)| {
                    doc.path.as_ref().map(|p| p.as_os_str()) != Some(path.as_os_str())
                })
        };
        if let Some((uri, doc)) = exact(path) {
            return Some((uri, &doc.text));
        }
        requested_file_link_paths(path)
            .enumerate()
            .find_map(|(index, requested)| {
                let selected = if index == 0 {
                    None
                } else {
                    self.documents.iter().find(|(_, doc)| {
                        doc.path.as_deref().map(Path::as_os_str) == Some(requested.as_os_str())
                            && doc.file_path().is_some()
                    })
                };
                let hop = reserved_spelling(requested);
                let logical = logical_path(&hop);
                if hop != path {
                    on_target(&logical);
                }
                let exists = OnceCell::new();
                let matches = |candidate: &Path| {
                    // Differently named entries can only alias if both exist.
                    (candidate.file_name() == logical.file_name()
                        || *exists.get_or_init(|| logical.symlink_metadata().is_ok()))
                        && same_logical_entry(candidate, &logical)
                };
                selected
                    .or_else(|| exact(&hop))
                    .or_else(|| normalized_alias(&hop, &logical).and_then(|path| exact(&path)))
                    .or_else(|| exact(&logical))
                    .or_else(|| {
                        self.documents.iter().find(|(_, doc)| {
                            doc.reserved_paths().is_some_and(|p| matches(&p.selected))
                        })
                    })
                    .or_else(|| {
                        self.documents.iter().find(|(_, doc)| {
                            doc.reserved_paths()
                                .is_some_and(|p| p.links.iter().any(|hop| matches(hop)))
                        })
                    })
                    .map(|(uri, doc)| (uri.as_str(), doc.text.as_str()))
            })
    }

    /// Returns the text of the file at `path`: the editor's when it is
    /// open, else the file's when it is a regular file small enough to be
    /// a source.
    fn source_of(&self, path: &Path, key: Option<&Path>) -> Option<String> {
        if let Some((_, text)) = key.and_then(|key| self.supplier_of_key(key)) {
            return Some(text.to_owned());
        }
        interface::read_limited(path, stav::MAX_SOURCE_LEN as u64).ok()
    }

    /// Returns the loader of a root: the open documents from the editor,
    /// and every other file from disk.
    fn overlay(&self, document: OpenProgram<'_>) -> Overlay {
        let mut open = BTreeMap::new();
        for doc in self.documents.values() {
            let Some(key) = doc.buffer_key() else {
                continue;
            };
            if doc.path.as_deref() == Some(key) || !open.contains_key(key) {
                open.insert(key.to_owned(), doc.text.clone());
            }
        }
        if let Some(key) = buffer_key(document.stored) {
            open.insert(key, document.text.to_owned());
        }
        Overlay {
            disk: DiskLoader {
                std_dir: self.options.std_dir.clone(),
            },
            open,
            reads: self.reads.clone(),
        }
    }

    /// Checks the configuration root whose entry is `entry` with the text
    /// `text`, or returns `None` when the entry declares no root struct. An
    /// alias declares one only when it names a struct, which the check finds.
    fn config_analysis(
        &self,
        entry: &Path,
        text: &str,
        document: OpenProgram<'_>,
    ) -> Option<Analysis> {
        declares_root(text)
            .then(|| self.root_analysis(entry, document, true))
            .filter(|analysis| !analysis.has_code(NO_ROOT_STRUCT))
    }

    /// Checks the plain root whose entry is `entry`, and finds `document`
    /// among its files.
    fn root_analysis(&self, entry: &Path, document: OpenProgram<'_>, config: bool) -> Analysis {
        let mut root = match config {
            true => RootSpec::new("Root", Vec::new(), Vec::new()),
            false => RootSpec::library(Vec::new(), Vec::new()),
        };
        root.profile = self.options.profile;
        let dir = entry.parent().unwrap_or(Path::new("/"));
        self.check_root(
            Host::new(self.overlay(document)),
            root,
            entry,
            dir,
            document,
        )
    }

    /// Checks `root` with `host`, with `entry` as its entry under the
    /// import root `dir`, and finds the open document among its files.
    fn check_root(
        &self,
        host: Host,
        mut root: RootSpec,
        entry: &Path,
        dir: &Path,
        document: OpenProgram<'_>,
    ) -> Analysis {
        let displayed = if entry == document.stored {
            if entry != document.selected {
                root.entry_display_paths
                    .insert(entry.to_owned(), document.selected.to_owned());
            }
            document.selected
        } else {
            document.stored
        };
        root.entries = vec![entry.to_owned()];
        root.import_roots = vec![ImportRoot::new(dir)];
        let mut extra = Vec::new();
        let index = LineIndex::new(document.text, self.encoding);
        let problem = |message: String| {
            json!({
                "range": range(&index, Span { start: 0, end: 0 }),
                "severity": 1,
                "source": "stav",
                "message": message,
            })
        };
        let targets = RefCell::new(BTreeSet::new());
        let spelled = spelled_parent(entry).filter(|parent| parent == dir);
        let dir = spelled.as_deref().unwrap_or(dir);
        if self.has_manifest(&dir.join(stav::manifest::FILE_NAME)) {
            let open_lock_uri = Cell::new(None);
            match package_cache().map(|cache| {
                Packages::from_lock_with_documents(dir, cache, |path| {
                    self.open_package_document(path, |target| {
                        targets.borrow_mut().insert(target.to_owned());
                    })
                    .map(|(uri, source)| {
                        if stav::lock::is_lock(path) {
                            open_lock_uri.set(Some(uri));
                        }
                        source.to_owned()
                    })
                })
            }) {
                Some(Ok(packages)) => root.packages = Some(packages),
                Some(Err(PackageError::Manifest(errors))) => {
                    extra = self.package_diagnostics(&errors, None);
                }
                Some(Err(PackageError::Lock(mut diagnostic))) => {
                    diagnostic.message =
                        format!("the packages cannot be used: {}", diagnostic.message);
                    let mut value = plain_diagnostic(&index, &diagnostic);
                    if let Some(uri) = open_lock_uri.get() {
                        value["relatedInformation"] = json!([{
                            "location": {"uri": uri, "range": range(&index, diagnostic.span)},
                            "message": "the selected package lock",
                        }]);
                    }
                    extra.push(value);
                }
                Some(Err(error)) => {
                    extra.push(problem(format!("the packages cannot be used: {error}")))
                }
                None => extra.push(problem(
                    "there is no package cache: set XDG_CACHE_HOME or HOME to an absolute path"
                        .to_owned(),
                )),
            }
        } else if self.has_manifest(&dir.join("stav.pkg")) {
            let legacy = dir.join("stav.pkg");
            extra.push(plain_diagnostic(
                &index,
                &self.legacy_diagnostic(&legacy, &legacy),
            ));
        }
        let packages = root.packages.clone();
        let config = root.root_struct.is_some();
        let checked = stav::analyze(&host, &root);
        let file = Analysis::file_at(&checked, displayed);
        Analysis {
            document_uri: document.uri.to_owned(),
            package_targets: targets.into_inner(),
            checked,
            file,
            config,
            orphan: false,
            extra,
            packages,
            blocked: false,
            is_interface: false,
            entry: entry.to_owned(),
            interface: None,
            validated: None,
        }
    }

    fn legacy_diagnostic(&self, path: &Path, selected: &Path) -> stav::Diagnostic {
        use std::io::{Error, ErrorKind};

        let error = |message| stav::Diagnostic::error("E0701", Span { start: 0, end: 0 }, message);
        let read_error =
            |path: &Path, cause: &Error| format!("cannot read `{}`: {cause}", path.display());
        let entry = match read_entry_metadata(path, false) {
            Ok(None) if !self.has_unsaved_manifest(path) => {
                return error(match selected.metadata() {
                    Err(cause) => read_error(selected, &cause),
                    Ok(_) => format!("no package manifest is stored at `{}`", path.display()),
                });
            }
            Ok(entry) => entry,
            Err(cause) => return error(read_error(path, &cause)),
        };
        let mut diagnostic = error(format!(
            "`{}` was renamed to `stav.pkg.stav`",
            path.display()
        ));
        let mut guidance = match selected.metadata() {
            Ok(target) if target.is_file() => Some(stav_caps::LEGACY_MANIFEST_HELP),
            Ok(_) => Some("move the old entry aside and create the package manifest"),
            Err(cause) if cause.kind() == ErrorKind::NotFound && entry.is_none() => {
                Some("save the manifest as `stav.pkg.stav`")
            }
            Err(cause)
                if cause.kind() == ErrorKind::NotFound
                    && entry.as_ref().is_some_and(|entry| entry.is_symlink())
                    && (selected == path || matches!(path.try_exists(), Ok(false))) =>
            {
                diagnostic = diagnostic.with_note(read_error(selected, &cause));
                Some("repair the broken symbolic link before migrating the manifest")
            }
            Err(cause) => {
                diagnostic = diagnostic.with_note(read_error(selected, &cause));
                None
            }
        };

        let dir = spelled_parent(path).unwrap_or_else(|| PathBuf::from("."));
        if package_cache().is_some_and(|cache| stav_caps::in_package_cache(&dir.join("."), &cache))
        {
            return diagnostic.with_help(
                "cannot migrate a cached package. Rename the manifest in the package source and publish a new archive",
            );
        }
        if entry.is_some()
            && let Err(cause) = exact_entry_metadata(path)
        {
            diagnostic =
                diagnostic.with_note(format!("cannot verify the stored filename: {cause}"));
            guidance = Some(
                "verify the stored name is exactly `stav.pkg` and that `stav.pkg.stav` is unused before renaming the manifest manually",
            );
        }
        let current = dir.join(stav::manifest::FILE_NAME);
        let guidance = match read_entry_metadata(&current, false) {
            Ok(None)
                if !present(&current) && self.open_package_document(&current, |_| {}).is_none() =>
            {
                guidance
            }
            Ok(_) => Some(
                "review both entries and preserve their contents and any symbolic link targets before changing either",
            ),
            Err(cause) => return diagnostic.with_note(read_error(&current, &cause)),
        };
        if let Some(help) = guidance {
            diagnostic.with_help(help)
        } else {
            diagnostic
        }
    }

    fn legacy_lock_diagnostic(&self, role: &Path, path: &Path) -> stav::Diagnostic {
        let current = role.with_file_name(stav::lock::FILE_NAME);
        let help = if package_cache()
            .is_some_and(|cache| stav::packages::in_package_cache(path, &cache))
        {
            "work in a local copy with the intended JSON in an independent regular `stav.lock` and `stav.lock.stav` unused, then run `stav fetch`".to_owned()
        } else if !present(&current) && self.open_package_document(&current, |_| {}).is_some() {
            "review and preserve the open `stav.lock.stav` and the intended JSON pins before running `stav fetch`. For JSON conversion, keep only an independent regular `stav.lock` on disk".to_owned()
        } else {
            stav::packages::legacy_lock_help(role)
        };
        let mut diagnostic = stav::Diagnostic::error(
            "E0723",
            Span { start: 0, end: 0 },
            format!("`{}` is a legacy package lock", role.display()),
        )
        .with_help(help);
        if role.symlink_metadata().is_ok()
            && let Err(cause) = path.metadata()
        {
            diagnostic = diagnostic.with_note(format!("cannot read `{}`: {cause}", path.display()));
        }
        diagnostic
    }

    fn document_diagnostics(&mut self, uri: &str) -> Vec<Value> {
        self.analyze(uri);
        self.validate(uri);
        let Some(document) = self.documents.get(uri) else {
            return Vec::new();
        };
        let role = match document.reserved(uri) {
            Ok(role) => role,
            Err(error) => {
                let diagnostic =
                    stav::Diagnostic::error("E0701", Span { start: 0, end: 0 }, error.to_string());
                return vec![plain_diagnostic(
                    &LineIndex::new("", self.encoding),
                    &diagnostic,
                )];
            }
        };
        if let Some(path) = document.path.as_deref()
            && let Some(role) = role
        {
            let name = path.display().to_string();
            let checked = if stav::lock::is_lock(&role) {
                stav::lock::check(&name, &document.text).map(|_| ())
            } else if stav::manifest::is_manifest(&role) {
                stav::packages::check_manifest(path, &document.text, package_cache().as_deref())
                    .map(|_| ())
            } else {
                let diagnostic = if role.ends_with(stav::lock::LEGACY_FILE_NAME) {
                    self.legacy_lock_diagnostic(&role, path)
                } else {
                    self.legacy_diagnostic(&role, path)
                };
                return vec![plain_diagnostic(
                    &LineIndex::new("", self.encoding),
                    &diagnostic,
                )];
            };
            return match checked {
                Ok(_) => Vec::new(),
                Err(errors) => self.package_diagnostics(&errors, Some((&name, uri))),
            };
        }
        let Some(analysis) = &document.analysis else {
            let parsed = stav::parse(&document.text);
            let index = LineIndex::new(&document.text, self.encoding);
            return parsed
                .diagnostics
                .iter()
                .map(|diagnostic| plain_diagnostic(&index, diagnostic))
                .collect();
        };
        if analysis.blocked {
            return analysis.extra.clone();
        }
        let checked = &analysis.checked;
        let mut found = analysis.extra.clone();
        let Some(file) = analysis.file else {
            // Includers are selected only when they loaded the document.
            // Here the selected entry itself may have failed before loading.
            let start = LineIndex::new("", self.encoding);
            found.extend(
                checked
                    .errors()
                    .into_iter()
                    .flat_map(Diagnostics::iter)
                    .filter(|item| item.file.is_none())
                    .map(|item| plain_diagnostic(&start, &item.diagnostic)),
            );
            return found;
        };
        let hosted = analysis.interface.is_some();
        let plain = (analysis.config && checked.errors().is_none())
            .then(|| checked.eval(&editor_limits()).err())
            .flatten();
        let evaluated = match hosted {
            true => analysis.validated.as_ref().and_then(Option::as_ref),
            false => plain.as_ref(),
        };
        let lists: Vec<&Diagnostics> = match checked.errors() {
            Some(errors) => vec![errors],
            None => evaluated.into_iter().chain([checked.warnings()]).collect(),
        };
        let index = LineIndex::new(&document.text, self.encoding);
        let mut elsewhere: BTreeMap<FileId, (Vec<Value>, Option<Span>)> = BTreeMap::new();
        for item in lists.iter().flat_map(|list| list.iter()) {
            if analysis.orphan && item.diagnostic.code == LIBRARY_STATEMENT {
                continue;
            }
            let hint = match item.diagnostic.code {
                OUT_OF_STEPS if hosted => Some(format!(
                    "the editor stops evaluating after {EDITOR_STEPS} steps, so further evaluation \
                     errors are not shown. `stav check` allows more steps."
                )),
                OUT_OF_STEPS => Some(format!(
                    "the editor stops evaluating after {EDITOR_STEPS} steps, so evaluation errors \
                     are not shown; `stav eval` evaluates in full"
                )),
                _ if hosted && item.diagnostic.is_limit() => Some(format!(
                    "the editor stops evaluating at a limit, so further evaluation errors are not \
                     shown: {}",
                    item.diagnostic.message
                )),
                _ => None,
            };
            if let Some(message) = hint {
                found.push(json!({
                    "range": range(&index, Span { start: 0, end: 0 }),
                    "severity": 3,
                    "source": "stav",
                    "message": message,
                }));
                continue;
            }
            let error = item.diagnostic.severity == Severity::Error;
            match item.file {
                Some(other)
                    if other != file
                        && error
                        && evaluated.is_some()
                        && checked.interface_section(other).is_some() =>
                {
                    found.push(self.section_diagnostic(
                        analysis,
                        file,
                        other,
                        &index,
                        &item.diagnostic,
                    ));
                }
                Some(other) if other != file => {
                    if error {
                        let at = SourceSpan {
                            file: other,
                            span: item.diagnostic.span,
                        };
                        if let Some(location) = self.location(analysis, at) {
                            let (related, label) = elsewhere.entry(other).or_default();
                            related.push(json!({
                                "location": location,
                                "message": item.diagnostic.message,
                            }));
                            let mut labels = item.diagnostic.labels.iter();
                            let here = labels.find(|label| label.file == Some(file));
                            *label = label.or(here.map(|label| label.span));
                        }
                    }
                }
                _ => found.push(self.diagnostic(analysis, file, &index, &item.diagnostic)),
            }
        }
        let dir = document.path.as_deref().and_then(Path::parent);
        for (other, (related, label)) in elsewhere {
            let name = checked
                .files()
                .find(|(f, _)| *f == other)
                .map_or("", |(_, n)| n);
            let shown = dir
                .and_then(|dir| Path::new(name).strip_prefix(dir).ok())
                .map_or(name.into(), Path::to_string_lossy);
            let span = checked
                .link_to(file, other)
                .or(label)
                .unwrap_or(Span { start: 0, end: 0 });
            let kind = match hosted && evaluated.is_some() {
                true => "evaluation error",
                false => "error",
            };
            let count = match related.len() {
                1 => format!("an {kind}"),
                n => format!("{n} {kind}s"),
            };
            let consequence = match hosted && evaluated.is_some() {
                true => "",
                false => ", so this file is not fully checked",
            };
            found.push(json!({
                "range": range(&index, span),
                "severity": 1,
                "source": "stav",
                "message": format!("`{shown}` has {count}{consequence}"),
                "relatedInformation": related,
            }));
        }
        found
    }

    /// Renders package document spans against the source retained by the checker. A
    /// consuming program links to the primary span as well as the labels.
    fn package_diagnostics(
        &self,
        errors: &Diagnostics,
        document: Option<(&str, &str)>,
    ) -> Vec<Value> {
        let Some((file, name)) = errors.files().find(|(_, name)| match document {
            Some((path, _)) => *name == path,
            None => stav::manifest::is_manifest(Path::new(name)),
        }) else {
            let index = LineIndex::new("", self.encoding);
            return errors
                .iter()
                .map(|item| plain_diagnostic(&index, &item.diagnostic))
                .collect();
        };
        let path = Path::new(name);
        let disk_path = if path.components().any(|part| part == Component::ParentDir) {
            let logical = logical_path(path);
            normalized_alias(path, &logical).unwrap_or(logical)
        } else {
            path.to_owned()
        };
        let uri = document
            .map(|(_, uri)| uri)
            .or_else(|| self.open_package_document(path, |_| {}).map(|(uri, _)| uri))
            .map_or_else(|| uri::from_path(&disk_path), str::to_owned);
        let name = self
            .documents
            .get(&uri)
            .and_then(|doc| doc.path.as_deref())
            .unwrap_or(&disk_path)
            .display();
        let index = LineIndex::new(errors.source(file).unwrap_or_default(), self.encoding);
        let consumer = document.is_none();
        errors
            .iter()
            .map(|item| {
                let primary = item.file == Some(file);
                let mut diagnostic = item.diagnostic.clone();
                if consumer || !primary {
                    diagnostic.span = Span { start: 0, end: 0 };
                }
                if consumer {
                    diagnostic.message = format!(
                        "the packages cannot be used: `{name}`: {}",
                        diagnostic.message
                    );
                }
                let mut value = plain_diagnostic(&index, &diagnostic);
                let labels = diagnostic
                    .labels
                    .iter()
                    .filter(|label| label.file.or(item.file) == Some(file))
                    .map(|label| (label.span, label.message.as_str()));
                let origin = (consumer && primary)
                    .then_some((item.diagnostic.span, item.diagnostic.message.as_str()));
                let mut seen = BTreeSet::new();
                let related: Vec<_> = labels
                    .chain(origin)
                    .filter(|(span, _)| seen.insert(*span))
                    .map(|(span, message)| {
                        json!({
                            "location": {"uri": uri, "range": range(&index, span)},
                            "message": message,
                        })
                    })
                    .collect();
                if !related.is_empty() {
                    value["relatedInformation"] = Value::Array(related);
                }
                value
            })
            .collect()
    }

    /// Returns the protocol form of a diagnostic about `file`, with its
    /// labels as related information.
    fn diagnostic(
        &self,
        analysis: &Analysis,
        file: FileId,
        index: &LineIndex<'_>,
        diagnostic: &stav::Diagnostic,
    ) -> Value {
        let mut value = plain_diagnostic(index, diagnostic);
        let related: Vec<Value> = diagnostic
            .labels
            .iter()
            .filter_map(|label| {
                let at = SourceSpan {
                    file: label.file.unwrap_or(file),
                    span: label.span,
                };
                Some(json!({
                    "location": self.location(analysis, at)?,
                    "message": label.message,
                }))
            })
            .collect();
        if !related.is_empty() {
            value["relatedInformation"] = Value::Array(related);
        }
        value
    }

    /// Returns the protocol form of an evaluation error of `file` whose
    /// diagnostic is about `section`, a section of the host interface. It
    /// stands at its first label in `file`, or at the start of `file`, and
    /// the section is related information.
    fn section_diagnostic(
        &self,
        analysis: &Analysis,
        file: FileId,
        section: FileId,
        index: &LineIndex<'_>,
        diagnostic: &stav::Diagnostic,
    ) -> Value {
        let mut labels = diagnostic.labels.iter();
        let label = labels.find(|label| label.file == Some(file));
        let shown = stav::Diagnostic {
            span: label.map_or(Span { start: 0, end: 0 }, |label| label.span),
            ..diagnostic.clone()
        };
        let shown = shown.with_label(Some(section), diagnostic.span, "in the host interface");
        self.diagnostic(analysis, section, index, &shown)
    }

    /// Returns the location of a span of a file of the program, when the
    /// file is on disk: a file of the root, a std module of `--std` or a
    /// file of a package.
    fn location(&self, analysis: &Analysis, at: SourceSpan) -> Option<Value> {
        let shown = self.shown(analysis, at.file)?;
        Some(json!({"uri": shown.uri.as_ref()?, "range": shown.range(at.span)}))
    }

    /// Returns how the editor sees a file of the program.
    fn shown<'a>(&self, analysis: &'a Analysis, file: FileId) -> Option<Shown<'a>> {
        let checked = &analysis.checked;
        let mut shown = Shown {
            path: PathBuf::new(),
            uri: None,
            index: LineIndex::new(checked.source(file)?, self.encoding),
            lines_before: 0,
            key: OnceCell::new(),
        };
        if Some(file) == analysis.file {
            shown.path = uri::to_path(&analysis.document_uri)?;
            shown.uri = Some(analysis.document_uri.clone());
            return Some(shown);
        }
        let name = checked.files().find(|(f, _)| *f == file)?.1;
        let interface = analysis
            .interface
            .as_ref()
            .filter(|_| checked.interface_section(file).is_some());
        if let Some(interface) = interface {
            shown.index = LineIndex::new(&interface.loaded.text, self.encoding);
            shown.lines_before = interface.lines_before();
            shown.path.clone_from(&interface.loaded.origin);
            shown.uri = Some(interface.uri.clone());
            return Some(shown);
        }
        let path = if let Some(module) = name.strip_prefix("std/") {
            let dir = self.options.std_dir.as_ref();
            dir.map(|dir| dir.join(format!("{module}.stav")))
        } else if let Some((package, rel)) = name
            .strip_prefix("pkg/")
            .and_then(|rest| rest.split_once('/'))
        {
            let dir = analysis.packages.as_ref().and_then(|p| p.dir(package));
            dir.map(|dir| dir.join(rel))
        } else {
            Some(PathBuf::from(name))
        };
        match path.filter(|path| path.is_absolute()) {
            Some(path) => {
                shown.uri = Some(uri::from_path(&path));
                shown.path = path;
            }
            None => shown.path = PathBuf::from(name),
        }
        Some(shown)
    }
}

/// A file of a program as the editor sees it.
struct Shown<'a> {
    /// The path, or the name in the program when the file is not on disk.
    path: PathBuf,
    /// The URI, unless the file is not on disk.
    uri: Option<String>,
    index: LineIndex<'a>,
    /// The lines of the file on disk before the text of the program.
    lines_before: u32,
    /// What identifies the file among the files of all programs.
    key: OnceCell<PathBuf>,
}

/// A range of a file, the same in every program that reads the file.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    file: PathBuf,
    start: (u32, u32),
    end: (u32, u32),
}

impl Shown<'_> {
    fn key(&self) -> &Path {
        self.key.get_or_init(|| {
            let key = self.uri.as_ref().and_then(|_| buffer_key(&self.path));
            key.unwrap_or_else(|| self.path.clone())
        })
    }

    fn position(&self, offset: usize) -> (u32, u32) {
        let (line, character) = self.index.position(offset);
        (line + self.lines_before, character)
    }

    fn place(&self, span: Span) -> Place {
        Place {
            file: self.key().to_owned(),
            start: self.position(span.start),
            end: self.position(span.end),
        }
    }

    /// Returns the bytes of `place` in the text of the program, when it is a
    /// place of this file.
    fn span(&self, place: &Place) -> Option<Span> {
        if place.file != self.key() {
            return None;
        }
        let offset = |(line, character): (u32, u32)| {
            let line = line.checked_sub(self.lines_before)?;
            Some(self.index.offset(line, character))
        };
        Some(Span {
            start: offset(place.start)?,
            end: offset(place.end)?,
        })
    }

    fn range(&self, span: Span) -> Value {
        let point = |offset| {
            let (line, character) = self.position(offset);
            json!({"line": line, "character": character})
        };
        json!({"start": point(span.start), "end": point(span.end)})
    }
}

/// Serves the open documents from the editor and every other file from
/// disk. Documents are matched by their real paths, so a document open
/// through a symbolic link is found by a file that imports its target.
struct Overlay {
    disk: DiskLoader,
    open: BTreeMap<PathBuf, String>,
    reads: SharedReads,
}

impl Overlay {
    fn buffer(&self, path: &Path) -> Option<&String> {
        let key = buffer_key(path)?;
        self.open.get(&key).or_else(|| {
            self.open
                .iter()
                .find_map(|(other, text)| same_logical_entry(other, &key).then_some(text))
        })
    }
}

impl Loader for Overlay {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.disk.std_module(name)
    }

    fn read_std_module(&self, name: &str) -> Result<Cow<'static, str>, LoadError> {
        self.disk.read_std_module(name)
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.read_within(root, rel, stav::MAX_SOURCE_LEN)
    }

    fn read_within(
        &self,
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        self.reads.insert(&root.path().join(rel.to_path()));
        let buffer = |path: &Path| self.buffer(path).map(String::as_str);
        DiskLoader::read_with_buffer_within(root, rel, max_len, buffer)
    }

    fn read_label_source(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.read(root, rel)
    }

    fn read_label_source_within(
        &self,
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        self.read_within(root, rel, max_len)
    }

    fn is_file(&self, root: &ImportRoot, rel: &RelPath) -> bool {
        DiskLoader::is_file_with_buffer(root, rel, |path| self.buffer(path).is_some())
    }

    fn list(&self, root: &ImportRoot, dir: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        self.disk.list(root, dir)
    }
}

impl Fetches {
    /// Returns whether a download of `url` may start: none is queued or
    /// running, and none failed in the last minute.
    fn may_start(&self, url: &str) -> bool {
        !self.queued.contains(url)
            && !self.running.contains(url)
            && self
                .failed
                .get(url)
                .is_none_or(|(at, _)| at.elapsed() >= RETRY_AFTER)
    }
}

/// Returns where `named` is written in the document: the directive, or the
/// start of the document for a `stav.host.stav`.
fn site_span(named: &Named) -> Span {
    match named.site {
        Site::Directive(span) => span,
        Site::HostFile(_) => Span { start: 0, end: 0 },
    }
}

/// Returns the location of `diagnostic` in the file at `path`, which the
/// server reads from disk.
fn file_location(path: &Path, diagnostic: &stav::Diagnostic, encoding: Encoding) -> Option<Value> {
    let text = interface::read_limited(path, stav::MAX_SOURCE_LEN as u64).ok()?;
    let index = LineIndex::new(&text, encoding);
    Some(json!({"uri": uri::from_path(path), "range": range(&index, diagnostic.span)}))
}

impl Analysis {
    fn has_code(&self, code: &str) -> bool {
        self.checked
            .errors()
            .is_some_and(|errors| errors.iter().any(|item| item.diagnostic.code == code))
    }
}

/// Removes the `.` and `..` components of `path` without reading the
/// file system.
fn normalize(path: &Path) -> PathBuf {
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

/// Returns whether `text` declares a struct or a type alias named `Root` at
/// its top level.
fn declares_root(text: &str) -> bool {
    let parsed = stav::parse(text);
    parsed.file().items().any(|item| {
        let name = match item {
            Item::Struct(item) => item.name(),
            Item::Type(item) if item.aliased().is_some() => item.name(),
            _ => None,
        };
        name.is_some_and(|name| name.text() == "Root")
    })
}

/// Returns the directory of the package cache, which `stav fetch` fills:
/// `$XDG_CACHE_HOME/stav/pkgs`, or `~/.cache/stav/pkgs`.
fn package_cache() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".cache"))
        })
        .filter(|base| base.is_absolute())?;
    Some(base.join("stav").join("pkgs"))
}

/// Whether a directory entry exists, including a broken symbolic link.
fn present(path: &Path) -> bool {
    !path
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// Keeps a package document buffer distinct from the program file it may link to.
fn buffer_key(path: &Path) -> Option<PathBuf> {
    Some(logical_path(&buffer_target(path)?))
}

/// A verified regular package document can supply its own text even when expanding
/// its symlink would exceed the platform's path length limit.
fn buffer_target(path: &Path) -> Option<Cow<'_, Path>> {
    if let Some(role) = reserved_path(path).ok()? {
        return (path.is_file() || file_target_until(path, |_| false).is_some())
            .then_some(Cow::Owned(role));
    }
    file_target_until(path, |_| false)
}

/// Uses stored path spellings and resolves links in the containing directory only.
fn logical_path(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => stored_path(&real(dir).join(name)),
        _ => path.to_owned(),
    }
}

/// Removes `..` only when it does not cross a directory link to another entry.
fn normalized_alias(path: &Path, logical: &Path) -> Option<PathBuf> {
    let normalized = normalize(path);
    (normalized != path && same_logical_entry(&logical_path(&normalized), logical))
        .then_some(normalized)
}

/// Returns whether a file system may store one entry for the names of both
/// paths: equal names, names that differ only in case, and any names beyond
/// ASCII, whose folding depends on the file system.
fn may_name_one_entry(left: &Path, right: &Path) -> bool {
    match (left.file_name(), right.file_name()) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b) || !(a.is_ascii() && b.is_ascii()),
        _ => true,
    }
}

/// A search-only directory can hide the stored spelling of an entry.
fn same_logical_entry(left: &Path, right: &Path) -> bool {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    if left == right {
        return true;
    }
    #[cfg(unix)]
    if left.file_name() != right.file_name() {
        return stav::packages::same_entry_alias(left, right);
    } else if let (Some(a), Some(b)) = (left.parent(), right.parent())
        && let (Ok(a), Ok(b)) = (a.metadata(), b.metadata())
    {
        return a.is_dir() && b.is_dir() && (a.dev(), a.ino()) == (b.dev(), b.ino());
    }
    false
}

/// A package document's buffer represents its selected entry even when another
/// package document uses the same backing file.
fn buffer_link_paths<'a>(
    path: &'a Path,
    role: Option<&'a Path>,
) -> impl Iterator<Item = PathBuf> + 'a {
    let mut links = file_link_paths(path);
    let mut done = false;
    std::iter::from_fn(move || {
        if done {
            return None;
        }
        let hop = links.next()?;
        done = Some(hop.as_path()) == role;
        Some(logical_path(&hop))
    })
}

/// Returns `path` with its symbolic links resolved. A document that is not
/// saved yet has no file, so only its directory is resolved then.
fn real(path: &Path) -> PathBuf {
    if let Ok(found) = std::fs::canonicalize(path) {
        return found;
    }
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => {
            std::fs::canonicalize(dir).map_or_else(|_| path.to_owned(), |dir| dir.join(name))
        }
        _ => path.to_owned(),
    }
}

/// Returns the error response to the request `id`.
fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Returns the request that asks the editor to report changes of the files
/// that a check reads from disk: sources, the names of interfaces,
/// manifests and locks.
fn watch_files() -> Value {
    let watchers: Vec<Value> = ["**/*.stav", "**/stav.host", "**/stav.pkg", "**/stav.lock"]
        .iter()
        .map(|glob| json!({"globPattern": glob}))
        .collect();
    json!({
        "jsonrpc": "2.0",
        "id": "stav/watch",
        "method": "client/registerCapability",
        "params": {"registrations": [{
            "id": "stav/watch",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": {"watchers": watchers},
        }]},
    })
}

fn document_uri(params: &Value) -> Result<String, (i64, String)> {
    params["textDocument"]["uri"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| (INVALID_PARAMS, "the request names no document".to_owned()))
}

/// Returns the diagnostics of the check, whose indexes a [`stav::Fix`] names.
fn found(checked: &Checked) -> &Diagnostics {
    checked.errors().unwrap_or(checked.warnings())
}

fn range(index: &LineIndex<'_>, span: Span) -> Value {
    let (start_line, start) = index.position(span.start);
    let (end_line, end) = index.position(span.end);
    json!({
        "start": {"line": start_line, "character": start},
        "end": {"line": end_line, "character": end},
    })
}

/// Returns the protocol form of a diagnostic, with its help and notes
/// appended to the message.
fn plain_diagnostic(index: &LineIndex<'_>, diagnostic: &stav::Diagnostic) -> Value {
    let mut message = diagnostic.message.clone();
    if let Some(help) = &diagnostic.help {
        let help = match diagnostic.code {
            // An editor has no way to raise the limit that the help names.
            "E0706" => "split the file",
            _ => help,
        };
        message.push_str(&format!("\nhelp: {help}"));
    }
    for note in &diagnostic.notes {
        message.push_str(&format!("\nnote: {note}"));
    }
    let severity = match diagnostic.severity {
        Severity::Error => 1,
        _ => 2,
    };
    json!({
        "range": range(index, diagnostic.span),
        "severity": severity,
        "code": diagnostic.code,
        "source": "stav",
        "message": message,
    })
}

/// Returns the index of the token type of `highlight` and the bits of its
/// modifiers, in [`TOKEN_TYPES`] and [`TOKEN_MODIFIERS`].
fn token_type(highlight: &Highlight) -> (u32, u32) {
    let kind = match highlight.kind {
        HighlightKind::Module => 0,
        HighlightKind::Type => 1,
        HighlightKind::Struct => 2,
        HighlightKind::Sum => 3,
        HighlightKind::Variant => 4,
        HighlightKind::Function => 5,
        HighlightKind::Parameter => 6,
        HighlightKind::Variable => 7,
        HighlightKind::Field => 8,
        HighlightKind::Keyword => 9,
        HighlightKind::Comment | HighlightKind::DocComment => 10,
        HighlightKind::Number => 12,
        HighlightKind::Operator => 13,
        HighlightKind::String => 11,
        _ => 11,
    };
    let mut modifiers = 0;
    if highlight.declaration {
        modifiers |= 1;
    }
    if highlight.kind == HighlightKind::DocComment {
        modifiers |= 2;
    }
    if highlight.builtin {
        modifiers |= 4;
    }
    (kind, modifiers)
}

fn completion_item(completion: Completion) -> Value {
    let kind = match completion.kind {
        CompletionKind::Field => 5,
        CompletionKind::Variant => 20,
        CompletionKind::Function => 3,
        CompletionKind::Binding => 6,
        CompletionKind::Module => 9,
        CompletionKind::Type => 22,
        CompletionKind::Value => 12,
        _ => 14,
    };
    let mut item = json!({
        "label": completion.label,
        "kind": kind,
        "detail": completion.detail,
    });
    if let Some(doc) = completion.doc {
        item["documentation"] = json!({"kind": "markdown", "value": doc});
    }
    item
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
