//! The state of the server and its answer to each message.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
use stav::{
    Checked, Completion, CompletionKind, Diagnostics, FileId, Highlight, HighlightKind, Host,
    ImportRoot, Limits, LoadError, Loader, NodeKind, PackageError, Packages, Profile, RelPath,
    RootSpec, Severity, SourceSpan, Span, SyntaxElement, SyntaxNode, TokenKind,
};
use stav_caps::DiskLoader;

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
/// default steps, and a program that needs more is evaluated by `stav check`.
const EDITOR_STEPS: u64 = 2_000_000;

/// How the server checks the documents.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The directory that serves `std/<name>` from `<name>.stav`.
    pub std_dir: Option<PathBuf>,
    /// The profile every root is checked under.
    pub profile: Profile,
}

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
}

impl Server {
    /// Returns a server with no open documents.
    pub fn new(options: Options) -> Self {
        Self {
            options,
            encoding: Encoding::Utf16,
            documents: BTreeMap::new(),
            stale: BTreeSet::new(),
            initialized: false,
            shutdown: false,
            watch: false,
        }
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

    /// Checks the document at `path`. A document that declares `Root` is
    /// the entry of a configuration root, and any other is a library root.
    /// A document that has statements is no library: it is checked through
    /// the entry that includes it, when [`Server::includer`] finds one. So
    /// is a document that does not parse, which may be a part being typed.
    fn analysis_of(&self, path: &Path, text: &str) -> Analysis {
        let config = declares_root(text);
        let mut analysis = self.root_analysis(path, text, path, config);
        let broken = stav::parse(text)
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error);
        if config || !(broken || analysis.has_code(LIBRARY_STATEMENT)) {
            return analysis;
        }
        if let Some(found) = self.includer(path, text) {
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

    /// Returns the analysis of the configuration entry that includes the
    /// document at `path`. The candidates are the files that declare
    /// `Root` in the document's directory, then in each directory above
    /// it. The search ends at the first directory that has a candidate,
    /// or at one that holds `stav.pkg`, `.git` or `.jj`.
    fn includer(&self, path: &Path, text: &str) -> Option<Analysis> {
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
                if !declares_root(&source) {
                    continue;
                }
                found_entry = true;
                let analysis = self.root_analysis(&candidate, text, path, true);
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

    /// Checks the root whose entry is `entry`, under the entry's directory,
    /// and finds `document`, whose text is `text`, among its files. The
    /// open documents are read from the editor rather than from disk.
    fn root_analysis(&self, entry: &Path, text: &str, document: &Path, config: bool) -> Analysis {
        let dir = entry.parent().unwrap_or(Path::new("/")).to_owned();
        let open = self
            .documents
            .values()
            .filter_map(|d| Some((real(d.path.as_deref()?), d.text.clone())))
            .collect();
        let loader = Overlay {
            disk: DiskLoader {
                std_dir: self.options.std_dir.clone(),
            },
            open,
        };
        let entries = vec![entry.to_owned()];
        let roots = vec![ImportRoot::new(&dir)];
        let mut root = match config {
            true => RootSpec::new("Root", entries, roots),
            false => RootSpec::library(entries, roots),
        };
        root.profile = self.options.profile;
        let mut extra = Vec::new();
        if dir.join("stav.pkg").is_file() {
            match package_cache().map(|cache| Packages::from_lock(&dir, cache)) {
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
        let checked = stav::analyze(&Host::new(loader), &root);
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
                         are not shown; `stav check` evaluates in full"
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
