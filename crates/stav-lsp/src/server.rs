//! The state of the server and its answer to each message.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use stav::{
    Checked, Completion, CompletionKind, Diagnostics, FileId, Highlight, HighlightKind, Host,
    ImportRoot, Limits, LoadError, Loader, NodeKind, PackageError, Packages, Profile, RelPath,
    RootSpec, Severity, SourceSpan, Span, SyntaxElement, SyntaxNode, TokenKind,
};
use stav_caps::DiskLoader;

use crate::interface::{self, Named, Reference, Site, Store};
use crate::position::{Cursor, Encoding, LineIndex};
use crate::{symbols, uri};

const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const SERVER_NOT_INITIALIZED: i64 = -32002;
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
/// The code of an evaluation that ran out of steps.
const OUT_OF_STEPS: &str = "E0611";
/// The steps of the evaluation that finds a configuration's evaluation
/// errors. It runs after every change, so it gets a twenty-fifth of the
/// default steps, and a program that needs more is evaluated by `stav eval`.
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
    initialized: bool,
    shutdown: bool,
    /// Whether the editor can watch files for the server.
    watch: bool,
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
    text: String,
    analysis: Option<Analysis>,
}

struct Analysis {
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
    /// The interface the document is checked against.
    interface: Option<InterfaceFile>,
}

/// A host interface that a root is checked against, for locating its
/// declarations.
struct InterfaceFile {
    /// The file that holds it.
    origin: PathBuf,
    /// Its text.
    text: String,
    /// The lines in the file before the interface: one for the cached copy
    /// of a URL, which starts with its validators.
    offset: u32,
    /// The names of the files of its sections: its own name and the paths
    /// of its modules.
    sections: BTreeSet<String>,
}

impl Server {
    /// Returns a server with no open documents.
    pub fn new(options: Options) -> Self {
        Self {
            encoding: Encoding::Utf16,
            documents: BTreeMap::new(),
            stale: BTreeSet::new(),
            initialized: false,
            shutdown: false,
            watch: false,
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
            self.forget_analyses();
            self.stale.extend(self.documents.keys().cloned());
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
    /// were last published.
    pub fn diagnostics(&mut self) -> Vec<Value> {
        let stale = std::mem::take(&mut self.stale);
        stale
            .into_iter()
            .map(|uri| {
                let items = match self.documents.contains_key(&uri) {
                    true => self.document_diagnostics(&uri),
                    false => Vec::new(),
                };
                json!({
                    "jsonrpc": "2.0",
                    "method": "textDocument/publishDiagnostics",
                    "params": {"uri": uri, "diagnostics": items},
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
            "textDocument/definition" => self.at(params, Self::definition),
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
                self.forget_analyses();
                self.stale.extend(self.documents.keys().cloned());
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
                        text: text.to_owned(),
                        analysis: None,
                    },
                );
                self.changed(uri);
            }
            "textDocument/didChange" => {
                let text = params["contentChanges"]
                    .as_array()
                    .and_then(|changes| changes.last())
                    .and_then(|change| change["text"].as_str());
                if let (Some(text), Some(document)) = (text, self.documents.get_mut(&uri)) {
                    document.text = text.to_owned();
                    self.changed(uri);
                }
            }
            "textDocument/didClose" => {
                self.documents.remove(&uri);
                self.forget_analyses();
                self.stale.insert(uri);
            }
            _ => {}
        }
        Vec::new()
    }

    /// Marks `uri` for new diagnostics. Every analysis is dropped, because
    /// any of them may read the document through an import.
    fn changed(&mut self, uri: String) {
        self.forget_analyses();
        self.stale.insert(uri);
    }

    fn forget_analyses(&mut self) {
        for document in self.documents.values_mut() {
            document.analysis = None;
        }
    }

    fn initialize(&mut self, params: &Value) -> Value {
        self.initialized = true;
        self.watch =
            params["capabilities"]["workspace"]["didChangeWatchedFiles"]["dynamicRegistration"]
                .as_bool()
                .unwrap_or(false);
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
                "completionProvider": {"triggerCharacters": ["."]},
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
    fn at(
        &mut self,
        params: &Value,
        answer: fn(&Self, &Analysis, FileId, usize) -> Value,
    ) -> Result<Value, (i64, String)> {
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
            return Ok(Value::Null);
        };
        let Some(analysis) = &document.analysis else {
            return Ok(Value::Null);
        };
        let Some(file) = analysis.file else {
            return Ok(Value::Null);
        };
        let offset = LineIndex::new(&document.text, self.encoding).offset(line, character);
        Ok(answer(self, analysis, file, offset))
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
        let Some((analysis, file)) = document
            .analysis
            .as_ref()
            .and_then(|analysis| Some((analysis, analysis.file?)))
        else {
            return json!({"data": data});
        };
        let text = &document.text;
        let index = LineIndex::new(text, self.encoding);
        let mut cursor = Cursor::new(&index);
        let (mut last_line, mut last_start) = (0, 0);
        for highlight in analysis.checked.highlight(file) {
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
        let Some(path) = document.path.clone() else {
            return;
        };
        let analysis = self.analysis_of(&path, &document.text);
        if let Some(document) = self.documents.get_mut(uri) {
            document.analysis = Some(analysis);
        }
    }

    /// Checks the document at `path`. A host interface is checked as one.
    /// A document that names an interface is checked against it, as an
    /// entry of its root or through an entry that includes it. Otherwise,
    /// a document that declares `Root` is the entry of a configuration
    /// root, and any other is a library root. A document that has
    /// statements is no library: it is checked through the entry that
    /// includes it, when [`Server::includer`] finds one. So is a document
    /// that does not parse, which may be a part being typed.
    fn analysis_of(&self, path: &Path, text: &str) -> Analysis {
        if text.starts_with("#! interface ") {
            return self.interface_analysis(path, text);
        }
        match interface::find(path, text) {
            Ok(None) => {}
            Ok(Some(named)) => return self.hosted_analysis(path, text, &named),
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
                return self.blocked(path, text, vec![value]);
            }
        }
        let config = declares_root(text);
        let mut analysis = self.root_analysis(path, text, path, config);
        let broken = stav::parse(text)
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error);
        if config || !(broken || analysis.has_code(LIBRARY_STATEMENT)) {
            return analysis;
        }
        let found = self.includer(path, |candidate, source| {
            if let Ok(Some(named)) = interface::find(candidate, source) {
                return self.hosted_part(candidate, text, path, &named);
            }
            declares_root(source).then(|| self.root_analysis(candidate, text, path, true))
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
            "message": "no entry file that declares `struct Root` includes this file, so its \
                        statements are not checked",
        }));
        analysis
    }

    /// Returns the analysis of a document that is not checked, whose
    /// diagnostics are `extra` alone. The plain check of the document still
    /// serves the outline and highlighting.
    fn blocked(&self, path: &Path, text: &str, extra: Vec<Value>) -> Analysis {
        let mut analysis = self.root_analysis(path, text, path, declares_root(text));
        analysis.blocked = true;
        analysis.extra = extra;
        analysis
    }

    /// Checks a host interface that the editor has open, and reports its
    /// errors in full.
    fn interface_analysis(&self, path: &Path, text: &str) -> Analysis {
        let index = LineIndex::new(text, self.encoding);
        let root = interface::import_root(path);
        let errors = match interface::read_host(path, text, self.overlay(), &root) {
            Ok(_) => Vec::new(),
            Err(errors) => errors
                .iter()
                .map(|item| plain_diagnostic(&index, &item.diagnostic))
                .collect(),
        };
        self.blocked(path, text, errors)
    }

    /// Checks the document at `path` against the interface `named`: as an
    /// entry of the interface's root, or through an entry that names the
    /// same interface and includes it, when the document has errors as an
    /// entry.
    fn hosted_analysis(&self, path: &Path, text: &str, named: &Named) -> Analysis {
        let index = LineIndex::new(text, self.encoding);
        let Some(store) = &self.store else {
            let error = interface::unusable(
                named,
                "no data or cache directory is known, because `HOME` is not set",
            );
            return self.blocked(path, text, vec![plain_diagnostic(&index, &error)]);
        };
        let loaded = match &named.reference {
            Reference::Url(url) => self.cached(store, named, url),
            reference => store
                .read(reference)
                .map_err(|reason| plain_diagnostic(&index, &interface::unusable(named, reason))),
        };
        let loaded = match loaded {
            Ok(loaded) => loaded,
            Err(mut value) => {
                if value["range"].is_null() {
                    value["range"] = range(&index, site_span(named));
                }
                return self.blocked(path, text, vec![value]);
            }
        };
        let analysis = self.hosted_root(path, text, path, named, &loaded);
        if analysis.blocked || !analysis.checked.errors().is_some_and(|e| !e.is_empty()) {
            return analysis;
        }
        let found = self.includer(path, |candidate, source| {
            match interface::find(candidate, source) {
                Ok(Some(other)) if other.reference == named.reference => {
                    Some(self.hosted_root(candidate, text, path, named, &loaded))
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
        text: &str,
        document: &Path,
        named: &Named,
    ) -> Option<Analysis> {
        let loaded = self.store.as_ref()?.read(&named.reference).ok()?;
        Some(self.hosted_root(entry, text, document, named, &loaded)).filter(|a| !a.blocked)
    }

    /// Checks the root of the interface `loaded`, which `named` names, with
    /// `entry` as its entry, and finds `document` among its files.
    fn hosted_root(
        &self,
        entry: &Path,
        text: &str,
        document: &Path,
        named: &Named,
        loaded: &interface::Loaded,
    ) -> Analysis {
        let name = loaded.origin.display().to_string();
        let dir = interface::import_root(entry);
        match interface::read_host(&loaded.origin, &loaded.text, self.overlay(), &dir) {
            Ok((host, root)) => {
                let mut sections: BTreeSet<String> = loaded
                    .text
                    .lines()
                    .filter_map(|line| line.strip_prefix("#! module "))
                    .map(|path| path.trim().to_owned())
                    .collect();
                sections.insert(name);
                let file = InterfaceFile {
                    origin: loaded.origin.clone(),
                    text: loaded.text.clone(),
                    offset: u32::from(matches!(named.reference, Reference::Url(_))),
                    sections,
                };
                let dir = interface::import_root(entry);
                let mut analysis = self.check_root(host, root, entry, &dir, text, document);
                analysis.config = false;
                analysis.interface = Some(file);
                analysis
            }
            Err(errors) => {
                let index = LineIndex::new(text, self.encoding);
                let error = interface::invalid(named, &loaded.text, &errors);
                self.blocked(document, text, vec![plain_diagnostic(&index, &error)])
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
        if self.options.offline {
            let error = interface::unusable(
                named,
                format!("no copy of `{url}` is cached, and the server is offline"),
            );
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
        self.forget_analyses();
        self.stale.extend(self.documents.keys().cloned());
    }

    /// Returns the analysis of the entry that includes the document at
    /// `path`. `check` returns the analysis of a candidate entry, given
    /// its path and text, or `None` when it is no candidate. The candidates
    /// are the other `.stav` files of the document's directory, then of
    /// each directory above it. The search ends at the first directory
    /// that has a candidate, or at one that holds `stav.pkg`, `.git` or
    /// `.jj`.
    fn includer(
        &self,
        path: &Path,
        check: impl Fn(&Path, &str) -> Option<Analysis>,
    ) -> Option<Analysis> {
        for dir in path.ancestors().skip(1) {
            let mut candidates: Vec<PathBuf> = std::fs::read_dir(dir)
                .into_iter()
                .flatten()
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|p| p.extension().is_some_and(|e| e == "stav") && p != path)
                .collect();
            candidates.sort();
            let mut found_entry = false;
            for candidate in candidates {
                let Some(source) = self.source_of(&candidate) else {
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
            let boundary = ["stav.pkg", ".git", ".jj"]
                .iter()
                .any(|name| dir.join(name).exists());
            if found_entry || boundary {
                return None;
            }
        }
        None
    }

    /// Returns the text of the file at `path`: the editor's when it is
    /// open, else the file's when it is a regular file small enough to be
    /// a source.
    fn source_of(&self, path: &Path) -> Option<String> {
        if let Some(document) = self
            .documents
            .values()
            .find(|d| d.path.as_deref() == Some(path))
        {
            return Some(document.text.clone());
        }
        let metadata = std::fs::metadata(path).ok()?;
        let small = usize::try_from(metadata.len()).is_ok_and(|len| len <= stav::MAX_SOURCE_LEN);
        if !metadata.is_file() || !small {
            return None;
        }
        std::fs::read_to_string(path).ok()
    }

    /// Returns the loader of a root: the open documents from the editor,
    /// and every other file from disk.
    fn overlay(&self) -> Overlay {
        let open = self
            .documents
            .values()
            .filter_map(|d| Some((real(d.path.as_deref()?), d.text.clone())))
            .collect();
        Overlay {
            disk: DiskLoader {
                std_dir: self.options.std_dir.clone(),
            },
            open,
        }
    }

    /// Checks the plain root whose entry is `entry`, and finds `document`,
    /// whose text is `text`, among its files.
    fn root_analysis(&self, entry: &Path, text: &str, document: &Path, config: bool) -> Analysis {
        let mut root = match config {
            true => RootSpec::new("Root", Vec::new(), Vec::new()),
            false => RootSpec::library(Vec::new(), Vec::new()),
        };
        root.profile = self.options.profile;
        let dir = entry.parent().unwrap_or(Path::new("/"));
        self.check_root(Host::new(self.overlay()), root, entry, dir, text, document)
    }

    /// Checks `root` with `host`, with `entry` as its entry under the
    /// import root `dir`, and finds `document`, whose text is `text`, among
    /// its files.
    fn check_root(
        &self,
        host: Host,
        mut root: RootSpec,
        entry: &Path,
        dir: &Path,
        text: &str,
        document: &Path,
    ) -> Analysis {
        root.entries = vec![entry.to_owned()];
        root.import_roots = vec![ImportRoot::new(dir)];
        let mut extra = Vec::new();
        if dir.join("stav.pkg").is_file() {
            match package_cache().map(|cache| Packages::from_lock(dir, cache)) {
                Some(Ok(packages)) => root.packages = Some(packages),
                Some(Err(error)) => extra.extend(package_errors(&error)),
                None => extra.push((
                    None,
                    "there is no package cache: set XDG_CACHE_HOME or HOME to an absolute path"
                        .to_owned(),
                )),
            }
        }
        let packages = root.packages.clone();
        let config = root.root_struct.is_some();
        let checked = stav::analyze(&host, &root);
        let file = checked
            .files()
            .find(|(_, name)| Path::new(name) == document)
            .map(|(file, _)| file);
        let index = LineIndex::new(text, self.encoding);
        let extra = extra
            .into_iter()
            .map(|(code, message)| {
                let mut value = json!({
                    "range": range(&index, Span { start: 0, end: 0 }),
                    "severity": 1,
                    "source": "stav",
                    "message": message,
                });
                if let Some(code) = code {
                    value["code"] = json!(code);
                }
                value
            })
            .collect();
        Analysis {
            checked,
            file,
            config,
            orphan: false,
            extra,
            packages,
            blocked: false,
            interface: None,
        }
    }

    fn document_diagnostics(&mut self, uri: &str) -> Vec<Value> {
        self.analyze(uri);
        let Some(document) = self.documents.get(uri) else {
            return Vec::new();
        };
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
            return found;
        };
        let evaluated = match checked.errors() {
            None if analysis.config => {
                let mut limits = Limits::default();
                limits.steps = EDITOR_STEPS;
                checked.eval(&limits).err()
            }
            _ => None,
        };
        let lists: Vec<&Diagnostics> = match checked.errors() {
            Some(errors) => vec![errors],
            None => evaluated.iter().chain([checked.warnings()]).collect(),
        };
        let index = LineIndex::new(&document.text, self.encoding);
        let mut elsewhere: BTreeMap<FileId, Vec<Value>> = BTreeMap::new();
        for item in lists.iter().flat_map(|list| list.iter()) {
            if analysis.orphan && item.diagnostic.code == LIBRARY_STATEMENT {
                continue;
            }
            if item.diagnostic.code == OUT_OF_STEPS {
                found.push(json!({
                    "range": range(&index, Span { start: 0, end: 0 }),
                    "severity": 3,
                    "source": "stav",
                    "message": format!(
                        "the editor stops evaluating after {EDITOR_STEPS} steps, so evaluation errors \
                         are not shown; `stav eval` evaluates in full"
                    ),
                }));
                continue;
            }
            match item.file {
                Some(other) if other != file => {
                    if item.diagnostic.severity == Severity::Error {
                        let at = SourceSpan {
                            file: other,
                            span: item.diagnostic.span,
                        };
                        if let Some(location) = self.location(analysis, at) {
                            elsewhere.entry(other).or_default().push(json!({
                                "location": location,
                                "message": item.diagnostic.message,
                            }));
                        }
                    }
                }
                _ => found.push(self.diagnostic(analysis, file, &index, &item.diagnostic)),
            }
        }
        let dir = document.path.as_deref().and_then(Path::parent);
        let tree = checked.syntax(file);
        for (other, related) in elsewhere {
            let name = checked
                .files()
                .find(|(f, _)| *f == other)
                .map_or("", |(_, n)| n);
            let shown = dir
                .and_then(|dir| Path::new(name).strip_prefix(dir).ok())
                .map_or(name.into(), Path::to_string_lossy);
            let span = match (tree, dir) {
                (Some(tree), Some(dir)) => import_span(tree, dir, Path::new(name)),
                _ => Span { start: 0, end: 0 },
            };
            let count = match related.len() {
                1 => "an error".to_owned(),
                n => format!("{n} errors"),
            };
            found.push(json!({
                "range": range(&index, span),
                "severity": 1,
                "source": "stav",
                "message": format!("`{shown}` has {count}, so this file is not fully checked"),
                "relatedInformation": related,
            }));
        }
        found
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

    /// Returns the location of a span of a file of the program, when the
    /// file is on disk: a file of the root, a std module of `--std` or a
    /// file of a package.
    fn location(&self, analysis: &Analysis, at: SourceSpan) -> Option<Value> {
        let checked = &analysis.checked;
        let name = checked.files().find(|(f, _)| *f == at.file)?.1;
        if let Some(interface) = analysis
            .interface
            .as_ref()
            .filter(|interface| interface.sections.contains(name))
        {
            let index = LineIndex::new(&interface.text, self.encoding);
            let mut range = range(&index, at.span);
            for end in ["start", "end"] {
                let line = range[end]["line"].as_u64().unwrap_or_default();
                range[end]["line"] = json!(line + u64::from(interface.offset));
            }
            return Some(json!({"uri": uri::from_path(&interface.origin), "range": range}));
        }
        let path = if let Some(module) = name.strip_prefix("std/") {
            self.options
                .std_dir
                .as_ref()?
                .join(format!("{module}.stav"))
        } else if let Some(rest) = name.strip_prefix("pkg/") {
            let (package, rel) = rest.split_once('/')?;
            analysis.packages.as_ref()?.dir(package)?.join(rel)
        } else {
            PathBuf::from(name)
        };
        if !path.is_absolute() {
            return None;
        }
        let text = checked.source(at.file)?;
        let index = LineIndex::new(text, self.encoding);
        Some(json!({"uri": uri::from_path(&path), "range": range(&index, at.span)}))
    }
}

/// Serves the open documents from the editor and every other file from
/// disk. Documents are matched by their real paths, so a document open
/// through a symbolic link is found by a file that imports its target.
struct Overlay {
    disk: DiskLoader,
    open: BTreeMap<PathBuf, String>,
}

impl Loader for Overlay {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.disk.std_module(name)
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        match self.open.get(&real(&root.path().join(rel.as_str()))) {
            Some(text) if text.len() > stav::MAX_SOURCE_LEN => Err(LoadError::TooLarge),
            Some(text) => Ok(text.clone()),
            None => self.disk.read(root, rel),
        }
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
/// start of the document for a `stav.host`.
fn site_span(named: &Named) -> Span {
    match named.site {
        Site::Directive(span) => span,
        Site::HostFile(_) => Span { start: 0, end: 0 },
    }
}

/// Returns the location of `diagnostic` in the file at `path`, which the
/// server reads from disk.
fn file_location(path: &Path, diagnostic: &stav::Diagnostic, encoding: Encoding) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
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

/// Returns the span of the import in `tree` that names `target`, a file
/// of the program, resolving relative paths against `dir`. Falls back to
/// the first import, then to the start of the file.
fn import_span(tree: SyntaxNode<'_>, dir: &Path, target: &Path) -> Span {
    let imports: Vec<SyntaxNode<'_>> = tree
        .children()
        .filter(|node| node.kind() == NodeKind::Import)
        .collect();
    let names = |node: &SyntaxNode<'_>| {
        stav::ast::Import::cast(*node)
            .and_then(|import| import.path()?.value())
            .is_some_and(|path| normalize(&dir.join(path)) == target)
    };
    imports
        .iter()
        .find(|node| names(node))
        .or(imports.first())
        .map_or(Span { start: 0, end: 0 }, |node| node.span())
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

/// Returns whether `text` declares a struct named `Root` at its top level.
fn declares_root(text: &str) -> bool {
    let parsed = stav::parse(text);
    parsed
        .tree
        .root()
        .children()
        .filter(|node| node.kind() == NodeKind::Struct)
        .any(|node| {
            node.children_with_tokens().any(|element| {
                matches!(element, SyntaxElement::Token(token)
                    if token.kind() == TokenKind::TypeIdent && token.text() == "Root")
            })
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

/// Returns the code and message of each reason why the packages of a
/// root cannot be used, each with its help.
fn package_errors(error: &PackageError) -> Vec<(Option<String>, String)> {
    let item = |file: Option<&str>, d: &stav::Diagnostic| {
        let mut message = match file {
            Some(file) => format!("the packages cannot be used: `{file}`: {}", d.message),
            None => format!("the packages cannot be used: {}", d.message),
        };
        if let Some(help) = &d.help {
            message.push_str(&format!("\nhelp: {help}"));
        }
        (Some(d.code.to_string()), message)
    };
    match error {
        PackageError::Manifest(diagnostics) => diagnostics
            .iter()
            .map(|found| {
                let file = found.file.and_then(|f| diagnostics.file_name(f));
                item(file, &found.diagnostic)
            })
            .collect(),
        PackageError::Lock(diagnostic) => vec![item(None, diagnostic)],
        PackageError::Io { .. } => vec![(None, format!("the packages cannot be used: {error}"))],
    }
}

/// Returns the error response to the request `id`.
fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// Returns the request that asks the editor to report changes of the files
/// that a check reads from disk: sources, manifests and locks.
fn watch_files() -> Value {
    let watchers: Vec<Value> = ["**/*.stav", "**/stav.pkg", "**/stav.lock"]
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
