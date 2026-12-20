//! Host interfaces: a Stav file that describes what a host provides, so that
//! a tool without the host's code can check the files written against it.

use std::any::TypeId;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic, NamedSource};
use crate::host_builder::Registry;
use crate::host_fn::{HostError, StavTy};
use crate::lexer::lex;
use crate::span::Span;
use crate::token::TokenKind;
use crate::{
    FieldName, FileId, Host, HostModule, ImportRoot, LoadError, Loader, Profile, RelPath, RootSpec,
    Source, SymbolType, ValueSource,
};

/// The version of the interface format that this crate reads and writes.
const FORMAT: &str = "1";

/// The version of this crate, which an interface records.
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The most bytes that the sections of an interface may take together.
/// Each section is the whole text with the rest blanked, so an interface
/// takes its size times the number of its sections, and this bounds the
/// memory and time that reading one costs.
const MAX_SECTION_BYTES: usize = 32 * 1024 * 1024;

/// The most values of a symbol type that one `#! values` line holds, so
/// that a long list stays readable and diffs well.
const VALUES_PER_LINE: usize = 8;

/// The import root of the file that checks an interface by importing every
/// module of it. No loader serves this directory.
const PROBE_ROOT: &str = "\u{0}interface";

impl Host {
    /// Writes the interface of the host for the root `root`: a Stav file
    /// that holds the prelude, the source of every host module with the
    /// signatures of its functions and its opaque types, the standard
    /// modules that [`Loader::std_names`] lists, and a header with the root
    /// struct, the profile, whether attributes must be unique per body, the
    /// opaque fields, the symbol types with the values they offer, and the
    /// host modules that packages may import.
    ///
    /// A tool that reads the interface with [`Host::from_interface`] checks
    /// files as this host checks them, without evaluating them. The output
    /// depends only on the host and the root, so writing it twice gives the
    /// same bytes.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::MissingStd`] when the loader lists a standard
    /// module that it has no source for, and [`HostError::DirectiveInSource`]
    /// when a source has a line comment that starts with `#! `, and
    /// [`HostError::InvalidSymbolValue`] when a value of a symbol type is
    /// empty or contains whitespace.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{HostBuilder, HostFn, MemoryLoader, RootSpec};
    ///
    /// let mut builder = HostBuilder::new(MemoryLoader::new());
    /// builder
    ///     .module("editor/ui")
    ///     .function("width", HostFn::new(|s: String| Ok(s.len() as i64)).doc("Columns of a text."));
    /// let host = builder.build().unwrap();
    /// let text = host.interface(&RootSpec::new("Config", vec![], vec![])).unwrap();
    /// assert!(text.contains("#! module editor/ui\n"));
    /// assert!(text.contains("## Columns of a text.\nfn width(Str) -> Int\n"));
    /// ```
    pub fn interface(&self, root: &RootSpec) -> Result<String, HostError> {
        let mut out = format!("#! interface {FORMAT} stav {VERSION}\n");
        match &root.root_struct {
            Some(name) => out.push_str(&format!("#! root {name}\n")),
            None => out.push_str("#! library\n"),
        }
        let profile = match root.profile {
            Profile::Config => "config",
            Profile::Script => "script",
        };
        out.push_str(&format!("#! profile {profile}\n"));
        if root.unique_attributes {
            out.push_str("#! unique-attributes\n");
        }
        for field in &root.opaque {
            out.push_str(&format!("#! opaque {field}\n"));
        }
        for symbol in &self.symbols {
            out.push_str(&format!("#! symbol {} {}", symbol.name, symbol.constructor));
            if symbol.words {
                out.push_str(" words");
            }
            if symbol.strings {
                out.push_str(" strings");
            }
            if symbol.complete {
                out.push_str(" complete");
            }
            out.push('\n');
            let written: Vec<&String> = match &symbol.values_from {
                Some(ValueSource::Labels { file, kind }) => vec![file, kind],
                Some(ValueSource::Paths { pattern }) => vec![pattern],
                None => symbol.values.iter().collect(),
            };
            let bad_pattern = match &symbol.values_from {
                Some(ValueSource::Paths { pattern }) => split_pattern(pattern).is_none(),
                _ => false,
            };
            if let Some(value) = written
                .iter()
                .find(|v| v.is_empty() || v.contains(char::is_whitespace) || bad_pattern)
            {
                return Err(HostError::InvalidSymbolValue {
                    symbol: symbol.name.clone(),
                    value: (*value).clone(),
                });
            }
            match &symbol.values_from {
                Some(ValueSource::Labels { file, kind }) => {
                    out.push_str(&format!(
                        "#! values-from {} labels {file} {kind}\n",
                        symbol.name
                    ));
                }
                Some(ValueSource::Paths { pattern }) => {
                    out.push_str(&format!("#! values-from {} paths {pattern}\n", symbol.name));
                }
                None => {
                    for chunk in symbol.values.chunks(VALUES_PER_LINE) {
                        out.push_str(&format!("#! values {} {}\n", symbol.name, chunk.join(" ")));
                    }
                }
            }
        }
        let allowed = root
            .packages
            .as_ref()
            .map_or(&[][..], |packages| packages.allowed_host_modules());
        for path in allowed {
            out.push_str(&format!("#! package-module {path}\n"));
        }

        let prelude: Vec<&str> = self.prelude.iter().map(|s| s.text.as_str()).collect();
        for source in &self.prelude {
            refuse_directives(&source.name, &source.text)?;
        }
        if !prelude.is_empty() {
            out.push('\n');
            push_source(&mut out, &prelude.join("\n\n"));
        }

        let modules: BTreeMap<TypeId, &str> = self
            .registry
            .types
            .iter()
            .map(|decl| (decl.id, decl.module.as_str()))
            .collect();
        let names: BTreeMap<TypeId, &str> = self
            .registry
            .types
            .iter()
            .map(|decl| (decl.id, decl.name.as_str()))
            .collect();
        for module in &self.host_modules {
            refuse_directives(&module.path, &module.source)?;
            out.push_str(&format!("\n#! module {}\n", module.path));
            let functions: Vec<_> = self
                .registry
                .functions
                .iter()
                .filter(|f| f.module == module.path)
                .collect();
            let mut aliases: BTreeMap<&str, String> = BTreeMap::new();
            let taken = identifiers(&module.source);
            for function in &functions {
                for ty in function.params.iter().chain([&function.result]) {
                    for leaf in ty.leaves() {
                        let id = match leaf {
                            StavTy::Nominal { id, .. } | StavTy::Opaque { id, .. } => id,
                            _ => continue,
                        };
                        let Some(&other) = modules.get(id) else {
                            continue;
                        };
                        if other != module.path && !aliases.contains_key(other) {
                            let alias = fresh_alias(other, &taken, aliases.values());
                            aliases.insert(other, alias);
                        }
                    }
                }
            }
            for (path, alias) in &aliases {
                out.push_str(&format!("import \"{path}\" as {alias}\n"));
            }
            if !aliases.is_empty() {
                out.push('\n');
            }
            if !module.source.trim().is_empty() {
                push_source(&mut out, &module.source);
                out.push('\n');
            }
            let render = |ty: &StavTy| render(ty, &modules, &aliases);
            for function in functions.iter().filter(|f| f.receiver.is_none()) {
                push_doc(&mut out, function.doc.as_deref());
                let params: Vec<String> = function.params.iter().map(render).collect();
                out.push_str(&format!(
                    "fn {}({}) -> {}\n",
                    function.name,
                    params.join(", "),
                    render(&function.result)
                ));
            }
            let opaques = self
                .registry
                .types
                .iter()
                .filter(|decl| decl.opaque && decl.module == module.path);
            for opaque in opaques {
                push_doc(&mut out, opaque.doc.as_deref());
                out.push_str(&format!("opaque {}\n", opaque.name));
                let methods = functions.iter().filter(|f| f.receiver == Some(opaque.id));
                for method in methods {
                    push_doc(&mut out, method.doc.as_deref());
                    let params: Vec<String> = method.params.iter().skip(1).map(render).collect();
                    out.push_str(&format!(
                        "fn {}.{}({}) -> {}\n",
                        names.get(&opaque.id).copied().unwrap_or_default(),
                        method.name,
                        params.join(", "),
                        render(&method.result)
                    ));
                }
            }
        }

        let mut std_names = self.loader.std_names();
        std_names.sort();
        std_names.dedup();
        for name in std_names {
            let Some(source) = self.loader.std_module(&name) else {
                return Err(HostError::MissingStd { name });
            };
            let path = format!("std/{name}");
            refuse_directives(&path, &source)?;
            out.push_str(&format!("\n#! module {path}\n"));
            push_source(&mut out, &source);
        }
        Ok(out)
    }

    /// Reads the interface `text` and returns a host and a root that check
    /// files as the application that wrote it checks them. `name` supplies
    /// the logical filename for the reserved-name check and appears in
    /// diagnostics. The loader reads files outside the interface. The
    /// interface supplies all standard modules.
    ///
    /// The root has the root struct, the profile and the opaque fields of
    /// the interface, and no entries or import roots, which the caller adds.
    /// The host functions of the interface have no body: a check succeeds,
    /// and an evaluation that calls one fails with `E0618`.
    ///
    /// # Errors
    ///
    /// Returns `E0727` when the name selects a reserved package document.
    /// Returns diagnostics in the interface file when the text is no
    /// interface of a format this crate reads, when a directive is unknown
    /// or misplaced, when the root struct or an opaque field of the header
    /// is not declared, and when a section has an error of its own. A note
    /// gives the code of each such error, and another says so when a newer
    /// version of Stav wrote the interface.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader};
    ///
    /// let interface = "#! interface 1 stav 0.1.0\n#! root Config\n\n\
    ///                  struct Config { width: Int = 80 }\n\n\
    ///                  #! module editor/ui\n\nfn width(Str) -> Int\n";
    /// let loader = MemoryLoader::new()
    ///     .with_file("etc/editor.stav", "import \"editor/ui\" as ui\nwidth = ui.width(\"abc\")\n");
    /// let (host, mut root) = Host::from_interface("editor.stav", interface, loader).unwrap();
    /// root.entries.push("etc/editor.stav".into());
    /// root.import_roots.push(ImportRoot::new("etc"));
    /// assert!(stav::check(&host, &root).is_ok());
    /// ```
    pub fn from_interface(
        name: &str,
        text: &str,
        loader: impl Loader + 'static,
    ) -> Result<(Host, RootSpec), Diagnostics> {
        Self::from_selected_interface(name, text, loader, Path::new(name), None)
    }

    /// Reads the interface `text` as [`Host::from_interface`] does, for an
    /// interface file at `path` inside the import root `root`. The basename
    /// of `path` determines whether the file is reserved. Diagnostics use
    /// the supplied display name `name`. On each call, the loader reads
    /// the files named by `#! values-from` directives relative to `path`.
    ///
    /// # Errors
    ///
    /// Returns `E0727` for a reserved `path`, an invalid interface, or a
    /// `#! values-from` directive whose file leaves `root`, cannot be read
    /// or does not parse.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RelPath};
    ///
    /// let interface = "#! interface 1 stav 0.1.0\n#! root Config\n\
    ///                  #! symbol Person person words\n\
    ///                  #! values-from Person labels ../people.stav person\n\n\
    ///                  struct Config { owner: Option<Person> }\n";
    /// let loader = MemoryLoader::new().with_file("repo/people.stav", "person ada {}\n");
    /// let path = RelPath::new("interface/config.stav").unwrap();
    /// let (host, _) =
    ///     Host::from_interface_at("config.stav", interface, loader, &ImportRoot::new("repo"), &path)
    ///         .unwrap();
    /// assert_eq!(host.symbols[0].values, ["ada"]);
    /// ```
    pub fn from_interface_at(
        name: &str,
        text: &str,
        loader: impl Loader + 'static,
        root: &ImportRoot,
        path: &RelPath,
    ) -> Result<(Host, RootSpec), Diagnostics> {
        Self::from_selected_interface(
            name,
            text,
            loader,
            Path::new(path.as_str()),
            Some((root, path)),
        )
    }

    /// Reads a supplied interface with a verified origin. Diagnostics retain
    /// `name`. The filename of `selected` determines its role. A filesystem
    /// caller must check the forward links and pass the verified spelling.
    /// When supplied, `at` gives the verified root-relative filename used
    /// to locate files for label and path directives.
    ///
    /// # Errors
    ///
    /// Returns `E0727` for a reserved origin or an invalid interface, as in
    /// [`Host::from_interface_at`].
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::Path;
    /// use stav::{Host, MemoryLoader};
    /// use stav::packages::{reserved_path, reserved_spelling};
    ///
    /// # fn read(path: &Path, text: &str) -> Result<(), Box<dyn std::error::Error>> {
    /// let selected = reserved_path(path)?.unwrap_or_else(|| reserved_spelling(path.to_owned()));
    /// let (host, root) = Host::from_selected_interface(
    ///     &path.display().to_string(), text, MemoryLoader::new(), &selected, None,
    /// )?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn from_selected_interface(
        name: &str,
        text: &str,
        loader: impl Loader + 'static,
        selected: &Path,
        at: Option<(&ImportRoot, &RelPath)>,
    ) -> Result<(Host, RootSpec), Diagnostics> {
        if let Some((kind, current)) = crate::packages::reserved_document(selected) {
            let message = format!(
                "the package {kind} `{}` cannot serve as a host interface",
                selected.display()
            );
            let help = if selected.ends_with(current) {
                "choose a host interface file".to_owned()
            } else {
                crate::packages::legacy_advice(selected)
            };
            return Err(Diagnostics::single(
                name.to_owned(),
                text,
                Diagnostic::error("E0727", Span { start: 0, end: 0 }, message).with_help(help),
            ));
        }
        let inner: Rc<dyn Loader> = Rc::new(loader);
        let fail = |items: Vec<Diagnostic>| Diagnostics {
            files: vec![NamedSource {
                name: name.to_owned(),
                text: text.to_owned(),
            }],
            items: items
                .into_iter()
                .map(|diagnostic| FileDiagnostic {
                    file: Some(FileId::new(0)),
                    diagnostic,
                })
                .collect(),
        };
        let mut interface = Interface::read(text).map_err(fail)?;
        let errors = interface.read_values(&*inner, at);
        if !errors.is_empty() {
            return Err(fail(errors));
        }
        let std = Rc::new(interface.std_sections(text));
        let mut entries = Vec::new();
        for (index, section) in interface.modules.iter().enumerate() {
            entries.push(format!("import \"{}\" as m{index}\n", section.path));
        }
        let probe_text = entries.concat();
        let probe = interface.host(
            name,
            text,
            InterfaceLoader {
                std: Rc::clone(&std),
                inner: Rc::clone(&inner),
                probe: Some(probe_text),
            },
        );
        let mut probe_root = interface.root();
        probe_root.entries = vec![PathBuf::from(PROBE_ROOT).join("probe.stav")];
        probe_root.import_roots = vec![ImportRoot::new(PROBE_ROOT)];
        if let Err(errors) = crate::check(&probe, &probe_root) {
            let mut sections: BTreeSet<String> =
                interface.modules.iter().map(|m| m.path.clone()).collect();
            sections.insert(name.to_owned());
            let newer = newer_writer(&interface.version);
            let items = errors
                .items
                .iter()
                .filter(|item| item.diagnostic.severity == crate::Severity::Error)
                .map(|item| {
                    let in_section = item
                        .file
                        .and_then(|file| errors.files.get(file.index()))
                        .is_some_and(|file| sections.contains(&file.name));
                    let span = match in_section {
                        true => item.diagnostic.span,
                        false => Span { start: 0, end: 0 },
                    };
                    let mut diagnostic =
                        Diagnostic::error("E0727", span, item.diagnostic.message.clone())
                            .with_note(format!("the error is `{}`", item.diagnostic.code));
                    if let Some(note) = &newer {
                        diagnostic = diagnostic.with_note(note.clone());
                    }
                    diagnostic
                })
                .collect();
            return Err(fail(items));
        }
        let host = interface.host(
            name,
            text,
            InterfaceLoader {
                std,
                inner,
                probe: None,
            },
        );
        Ok((host, interface.root()))
    }
}

/// Writes the type `ty` of a signature, naming a type of another module
/// through its alias in `aliases`.
fn render(
    ty: &StavTy,
    modules: &BTreeMap<TypeId, &str>,
    aliases: &BTreeMap<&str, String>,
) -> String {
    let inner = |t: &StavTy| render(t, modules, aliases);
    match ty {
        StavTy::List(t) => format!("List<{}>", inner(t)),
        StavTy::Set(t) => format!("Set<{}>", inner(t)),
        StavTy::Map(t) => format!("Map<Str, {}>", inner(t)),
        StavTy::Option(t) => format!("Option<{}>", inner(t)),
        StavTy::Nominal { id, name, .. } | StavTy::Opaque { id, name, .. } => {
            match modules.get(id).and_then(|other| aliases.get(other)) {
                Some(alias) => format!("{alias}.{name}"),
                None => name.clone(),
            }
        }
        other => other.to_string(),
    }
}

/// Returns an alias for the module `path` that no identifier of a section
/// and no other alias uses: its last segment with the characters that an
/// identifier cannot hold replaced, followed by a number if it is taken.
fn fresh_alias<'a>(
    path: &str,
    taken: &BTreeSet<String>,
    others: impl Iterator<Item = &'a String> + Clone,
) -> String {
    let last = path.rsplit('/').next().unwrap_or(path);
    let mut base: String = last
        .chars()
        .map(|c| match c.is_ascii_alphanumeric() {
            true => c.to_ascii_lowercase(),
            false => '_',
        })
        .collect();
    if !base.starts_with(|c: char| c.is_ascii_lowercase()) {
        base.insert(0, 'm');
    }
    let free = |alias: &String| !taken.contains(alias) && !others.clone().any(|o| o == alias);
    if free(&base) && TokenKind::keyword(&base).is_none() {
        return base;
    }
    (2..)
        .map(|n| format!("{base}{n}"))
        .find(free)
        .expect("some numbered alias is free")
}

/// Returns the identifiers of `source`.
fn identifiers(source: &str) -> BTreeSet<String> {
    lex(source)
        .tokens
        .iter()
        .filter(|token| token.kind == TokenKind::Ident)
        .map(|token| token.text(source).to_owned())
        .collect()
}

/// Appends `source`, ending it with a line feed.
fn push_source(out: &mut String, source: &str) {
    out.push_str(source.trim_end());
    out.push('\n');
}

/// Appends a doc comment of `doc`, one `##` line for each of its lines.
fn push_doc(out: &mut String, doc: Option<&str>) {
    for line in doc.into_iter().flat_map(str::lines) {
        match line.is_empty() {
            true => out.push_str("##\n"),
            false => out.push_str(&format!("## {line}\n")),
        }
    }
}

/// Fails when `source` has a directive, which an interface that holds it
/// would read.
fn refuse_directives(name: &str, source: &str) -> Result<(), HostError> {
    match directives(source).is_empty() {
        true => Ok(()),
        false => Err(HostError::DirectiveInSource {
            source: name.to_owned(),
        }),
    }
}

/// A directive: a line comment that starts with `#! ` at the start of a
/// line, as its span and its words.
struct Directive<'a> {
    span: Span,
    words: Vec<&'a str>,
}

/// Returns the directives of `text`.
fn directives(text: &str) -> Vec<Directive<'_>> {
    lex(text)
        .tokens
        .iter()
        .filter(|token| token.kind == TokenKind::Comment)
        .filter(|token| token.span.start == 0 || text[..token.span.start].ends_with('\n'))
        .filter_map(|token| {
            let rest = token.text(text).strip_prefix("#! ")?;
            Some(Directive {
                span: token.span,
                words: rest.split_whitespace().collect(),
            })
        })
        .collect()
}

/// A module section of an interface: its path, and the bytes of the
/// interface that hold its source.
struct Section {
    path: String,
    start: usize,
    end: usize,
}

/// A symbol type that an interface declares.
struct Symbol {
    name: String,
    constructor: String,
    words: bool,
    strings: bool,
    complete: bool,
    values: Vec<String>,
    /// Where the values live, with the span of the directive that says so.
    values_from: Option<(ValueSource, Span)>,
}

/// What the header and the sections of an interface say.
struct Interface {
    version: String,
    root: Option<String>,
    profile: Profile,
    unique_attributes: bool,
    opaque: Vec<FieldName>,
    symbols: Vec<Symbol>,
    package_modules: Vec<String>,
    /// The bytes of the prelude.
    prelude: (usize, usize),
    modules: Vec<Section>,
}

impl Interface {
    /// Reads the header and finds the sections, or returns the `E0727`
    /// errors of both.
    fn read(text: &str) -> Result<Self, Vec<Diagnostic>> {
        let directives = directives(text);
        let mut errors = Vec::new();
        let error = |span: Span, message: String| Diagnostic::error("E0727", span, message);
        let first_token = lex(text)
            .tokens
            .iter()
            .find(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Newline))
            .map_or(0, |t| t.span.start);
        let Some(first) = directives.first().filter(|d| d.span.start == first_token) else {
            return Err(vec![
                error(
                    Span { start: 0, end: 0 },
                    "the file is not a host interface".to_owned(),
                )
                .with_help("an interface starts with `#! interface 1 stav <version>`"),
            ]);
        };
        let version = match first.words.as_slice() {
            ["interface", format, "stav", version] if *format == FORMAT => (*version).to_owned(),
            ["interface", format, "stav", version] => {
                let mut diagnostic = error(
                    first.span,
                    format!(
                        "the interface has format {format}, and this tool reads format {FORMAT}"
                    ),
                );
                if let Some(note) = newer_writer(version) {
                    diagnostic = diagnostic.with_note(note);
                }
                return Err(vec![diagnostic]);
            }
            _ => {
                return Err(vec![
                    error(
                        first.span,
                        "the first line of an interface is malformed".to_owned(),
                    )
                    .with_help("write `#! interface 1 stav <version>`"),
                ]);
            }
        };

        let tokens = lex(text).tokens;
        let header_end = tokens
            .iter()
            .find(|t| {
                !matches!(t.kind, TokenKind::Whitespace | TokenKind::Newline)
                    && !directives
                        .iter()
                        .any(|d| d.span == t.span && d.words.first() != Some(&"module"))
            })
            .map_or(text.len(), |t| t.span.start);

        let mut interface = Self {
            version,
            root: Some("Root".to_owned()),
            profile: Profile::Config,
            unique_attributes: false,
            opaque: Vec::new(),
            symbols: Vec::new(),
            package_modules: Vec::new(),
            prelude: (0, text.len()),
            modules: Vec::new(),
        };
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let mut sections: Vec<(String, Span)> = Vec::new();
        for directive in &directives[1..] {
            let span = directive.span;
            let words = directive.words.as_slice();
            let keyword = words.first().copied().unwrap_or("");
            if keyword == "module" {
                match words {
                    ["module", path] if valid_section(path) => {
                        if sections.iter().any(|(p, _)| p == path) {
                            errors.push(error(span, format!("two sections are named `{path}`")));
                        }
                        sections.push(((*path).to_owned(), span));
                    }
                    _ => errors.push(
                        error(span, "a `#! module` directive names an invalid path".to_owned())
                            .with_help("name a host module `<namespace>/<module>` or a standard module `std/<name>`"),
                    ),
                }
                continue;
            }
            if span.start >= header_end {
                errors.push(error(
                    span,
                    format!("the `#! {keyword}` directive is only allowed in the header"),
                ));
                continue;
            }
            let once = matches!(
                keyword,
                "root" | "library" | "profile" | "unique-attributes"
            );
            let group = if keyword == "library" {
                "root"
            } else {
                keyword
            };
            if once && !seen.insert(group) {
                errors.push(error(span, format!("the header sets the {group} twice")));
                continue;
            }
            match words {
                ["root", name] if is_type_name(name) => interface.root = Some((*name).to_owned()),
                ["library"] => interface.root = None,
                ["profile", "config"] => interface.profile = Profile::Config,
                ["profile", "script"] => interface.profile = Profile::Script,
                ["unique-attributes"] => interface.unique_attributes = true,
                ["opaque", field] => match field.split_once('.') {
                    Some((structure, name)) if is_type_name(structure) && !name.is_empty() => {
                        interface.opaque.push(FieldName::new(structure, name));
                    }
                    _ => errors.push(error(span, format!("`{field}` names no field"))),
                },
                ["symbol", name, constructor, flags @ ..]
                    if is_type_name(name)
                        && flags
                            .iter()
                            .all(|f| matches!(*f, "words" | "strings" | "complete")) =>
                {
                    interface.symbols.push(Symbol {
                        name: (*name).to_owned(),
                        constructor: (*constructor).to_owned(),
                        words: flags.contains(&"words"),
                        strings: flags.contains(&"strings"),
                        complete: flags.contains(&"complete"),
                        values: Vec::new(),
                        values_from: None,
                    });
                }
                [keyword @ ("values" | "values-from"), name, rest @ ..] => {
                    let Some(symbol) = interface.symbols.iter_mut().find(|s| s.name == *name)
                    else {
                        errors.push(error(
                            span,
                            format!(
                                "`#! {keyword}` names `{name}`, which no earlier `#! symbol` declares"
                            ),
                        ));
                        continue;
                    };
                    if symbol.values_from.is_some()
                        || (*keyword == "values-from" && !symbol.values.is_empty())
                    {
                        errors.push(
                            error(
                                span,
                                format!("the values of `{name}` are given more than once"),
                            )
                            .with_help(
                                "give them with `#! values` lines or one `#! values-from` line",
                            ),
                        );
                        continue;
                    }
                    match (*keyword, rest) {
                        ("values", values) => {
                            symbol.values.extend(values.iter().map(|v| (*v).to_owned()));
                        }
                        ("values-from", ["labels", file, kind]) => {
                            let source = ValueSource::Labels {
                                file: (*file).to_owned(),
                                kind: (*kind).to_owned(),
                            };
                            symbol.values_from = Some((source, span));
                        }
                        ("values-from", ["paths", pattern]) if split_pattern(pattern).is_some() => {
                            let source = ValueSource::Paths {
                                pattern: (*pattern).to_owned(),
                            };
                            symbol.values_from = Some((source, span));
                        }
                        ("values-from", ["paths", ..]) => errors.push(
                            error(span, "`paths` takes one pattern with one `*` component".to_owned())
                                .with_help(format!(
                                    "write `#! values-from {name} paths <dir>/*/<file>`, where `*` stands for a whole name"
                                )),
                        ),
                        ("values-from", ["labels", ..]) => errors.push(
                            error(span, "`labels` takes a file and a block kind".to_owned())
                                .with_help(format!("write `#! values-from {name} labels <file> <kind>`")),
                        ),
                        (_, [source, ..]) => errors.push(
                            error(span, format!("`{source}` is no source of values"))
                                .with_help("the sources are `labels <file> <kind>` and `paths <pattern>`"),
                        ),
                        (_, []) => errors.push(
                            error(span, "`#! values-from` needs a source".to_owned())
                                .with_help(format!("write `#! values-from {name} labels <file> <kind>`")),
                        ),
                    }
                }
                ["package-module", path] => interface.package_modules.push((*path).to_owned()),
                _ => errors.push(error(
                    span,
                    format!("the directive `#! {}` is invalid", words.join(" ")),
                )),
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        if (sections.len() + 1).saturating_mul(text.len()) > MAX_SECTION_BYTES {
            return Err(vec![
                error(
                    Span { start: 0, end: 0 },
                    format!(
                        "the interface is too large: {} sections of {} bytes exceed the limit of 32 MiB",
                        sections.len() + 1,
                        text.len()
                    ),
                )
                .with_help("split the interface by root, or leave out modules that files do not import"),
            ]);
        }
        let line_end = |span: Span| {
            text[span.end..]
                .find('\n')
                .map_or(text.len(), |i| span.end + i + 1)
        };
        interface.prelude = (0, sections.first().map_or(text.len(), |(_, s)| s.start));
        for (index, (path, span)) in sections.iter().enumerate() {
            let end = sections
                .get(index + 1)
                .map_or(text.len(), |(_, next)| next.start);
            interface.modules.push(Section {
                path: path.clone(),
                start: line_end(*span),
                end,
            });
        }
        Ok(interface)
    }

    /// Returns the sources of the standard modules of the interface, by
    /// name without `std/`.
    fn std_sections(&self, text: &str) -> BTreeMap<String, String> {
        self.modules
            .iter()
            .filter_map(|m| {
                let name = m.path.strip_prefix("std/")?;
                Some((name.to_owned(), blank_outside(text, m.start, m.end)))
            })
            .collect()
    }

    /// Returns a host with the sections of the interface, which reads every
    /// other file through `loader`.
    /// Fills the values of every symbol type whose `#! values-from`
    /// directive names a place, read with `loader` relative to the file at
    /// `at`, and returns an error for each place that cannot be read.
    fn read_values(
        &mut self,
        loader: &dyn Loader,
        at: Option<(&ImportRoot, &RelPath)>,
    ) -> Vec<Diagnostic> {
        let mut errors = Vec::new();
        for symbol in &mut self.symbols {
            let Some((source, span)) = &symbol.values_from else {
                continue;
            };
            let error = |message: String| Diagnostic::error("E0727", *span, message);
            let Some((root, path)) = at else {
                errors.push(
                    error(
                        "the values of the directive are found next to the interface, which is not read from a known place"
                            .to_owned(),
                    )
                    .with_help("check the file from inside the import root that holds the interface"),
                );
                continue;
            };
            let dir: PathBuf = path.dir().into_iter().collect();
            let found = match source {
                ValueSource::Labels { file, kind } => labels(loader, root, &dir, file, kind),
                ValueSource::Paths { pattern } => paths(loader, root, &dir, pattern),
            };
            match found {
                Ok(values) => symbol.values = values,
                Err(message) => errors.push(error(message)),
            }
        }
        errors
    }

    fn host(&self, name: &str, text: &str, loader: InterfaceLoader) -> Host {
        let mut host = Host::new(loader);
        let (start, end) = self.prelude;
        host.prelude
            .push(Source::new(name, blank_outside(text, start, end)));
        host.host_modules = self
            .modules
            .iter()
            .filter(|m| !m.path.starts_with("std/"))
            .map(|m| HostModule {
                path: m.path.clone(),
                source: blank_outside(text, m.start, m.end),
            })
            .collect();
        host.symbols = self
            .symbols
            .iter()
            .map(|s| SymbolType {
                name: s.name.clone(),
                words: s.words,
                strings: s.strings,
                constructor: s.constructor.clone(),
                parse: accept,
                values: s.values.clone(),
                complete: s.complete,
                values_from: s.values_from.as_ref().map(|(source, _)| source.clone()),
            })
            .collect();
        host.registry = Registry {
            interface: true,
            package_modules: self.package_modules.clone(),
            ..Registry::default()
        }
        .into();
        host
    }

    /// Returns the root that the header describes, without entries.
    fn root(&self) -> RootSpec {
        let mut root = match &self.root {
            Some(name) => RootSpec::new(name.clone(), Vec::new(), Vec::new()),
            None => RootSpec::library(Vec::new(), Vec::new()),
        };
        root.profile = self.profile;
        root.opaque = self.opaque.clone();
        root.unique_attributes = self.unique_attributes;
        root
    }
}

/// Returns the labels of the top-level blocks of kind `kind` in `file`,
/// relative to the directory `dir` of the import root `root`, in order and
/// without repeats, or the message of an error.
fn labels(
    loader: &dyn Loader,
    root: &ImportRoot,
    dir: &std::path::Path,
    file: &str,
    kind: &str,
) -> Result<Vec<String>, String> {
    let rel = RelPath::new(dir.join(file))
        .ok_or_else(|| format!("`{file}` leaves the import root of the interface"))?;
    let source = loader
        .read_label_source(root, &rel)
        .map_err(|reason| format!("`{file}` cannot be read: {}", load_reason(&reason)))?;
    let parsed = crate::parse(&source);
    if parsed
        .diagnostics
        .iter()
        .any(|d| d.severity == crate::Severity::Error)
    {
        return Err(format!(
            "`{file}` does not parse, so its labels are unknown"
        ));
    }
    let mut seen = BTreeSet::new();
    Ok(parsed
        .file()
        .items()
        .filter_map(|item| match item {
            crate::ast::Item::Stmt(crate::ast::Stmt::Block(block)) => Some(block),
            _ => None,
        })
        .filter(|block| block.kind().is_some_and(|k| k.text() == kind))
        .filter_map(|block| crate::ast::static_key(block.label()?))
        .filter(|label| seen.insert(label.clone()))
        .collect())
}

/// Returns the names that the `*` of `pattern`, relative to the directory
/// `dir` of the import root `root`, matches among the paths that exist, in
/// order, or the message of an error.
fn paths(
    loader: &dyn Loader,
    root: &ImportRoot,
    dir: &std::path::Path,
    pattern: &str,
) -> Result<Vec<String>, String> {
    let leaves = || format!("`{pattern}` leaves the import root of the interface");
    let (before, after) =
        split_pattern(pattern).ok_or_else(|| format!("`{pattern}` is no pattern"))?;
    let probe = RelPath::new(dir.join(before).join("*")).ok_or_else(leaves)?;
    let listed = RelPath::from_parts(probe.dir());
    let names = loader.list(root, listed.as_ref()).map_err(|reason| {
        format!(
            "the directory of `{pattern}` cannot be listed: {}",
            load_reason(&reason)
        )
    })?;
    let base = listed.map(|rel| rel.to_path()).unwrap_or_default();
    let mut values: Vec<String> = names
        .into_iter()
        .filter(|name| !name.starts_with('.'))
        .filter(|name| {
            after.is_empty()
                || RelPath::new(base.join(name).join(after))
                    .is_some_and(|rel| loader.is_file(root, &rel))
        })
        .collect();
    values.sort_unstable();
    Ok(values)
}

/// Splits a pattern of `paths` at its `*` component, into the path before
/// it and the path after it, either of which may be empty. Returns `None`
/// unless exactly one component is `*` and no other holds one.
fn split_pattern(pattern: &str) -> Option<(&str, &str)> {
    let parts: Vec<&str> = pattern.split('/').collect();
    let star = parts.iter().position(|part| *part == "*")?;
    if parts.iter().filter(|part| part.contains('*')).count() != 1 {
        return None;
    }
    let before = parts[..star].join("/").len();
    let after_start = parts[..=star].join("/").len();
    let after = pattern.get(after_start..)?.trim_start_matches('/');
    Some((&pattern[..before], after))
}

/// Returns why a file could not be read, as a clause of a message.
fn load_reason(error: &LoadError) -> String {
    match error {
        LoadError::NotFound => "it does not exist".to_owned(),
        LoadError::NotAFile => "it is not a regular file".to_owned(),
        LoadError::OutsideRoot => "it leaves the import root once links are resolved".to_owned(),
        LoadError::TooLarge => format!("it is larger than {} MiB", crate::MAX_SOURCE_LEN >> 20),
        LoadError::Other(reason) => reason.clone(),
    }
}

/// Accepts the text of any symbol literal, because a tool that reads an
/// interface cannot run the host's check of it.
fn accept(text: &str) -> Result<String, String> {
    Ok(text.to_owned())
}

/// Returns `text` with every character outside `start..end` replaced by
/// spaces, except line feeds. The offsets and lines of the result are those
/// of the interface, so a diagnostic in a section points into the interface.
fn blank_outside(text: &str, start: usize, end: usize) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, c) in text.char_indices() {
        if (start..end).contains(&index) || c == '\n' {
            out.push(c);
        } else {
            out.extend(std::iter::repeat_n(' ', c.len_utf8()));
        }
    }
    out
}

/// Returns whether `path` names a host module or a standard module.
fn valid_section(path: &str) -> bool {
    let segment = |s: &str| {
        s.starts_with(|c: char| c.is_ascii_lowercase())
            && s.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
    };
    match path.split_once('/') {
        Some((namespace, module)) => namespace != "pkg" && segment(namespace) && segment(module),
        None => false,
    }
}

fn is_type_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_uppercase())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Returns a note that a newer Stav wrote an interface of `version`, when
/// it did.
fn newer_writer(version: &str) -> Option<String> {
    let parse = |v: &str| -> Option<Vec<u64>> {
        v.split('-')
            .next()?
            .split('.')
            .map(|part| part.parse().ok())
            .collect()
    };
    let (theirs, ours) = (parse(version)?, parse(VERSION)?);
    (theirs > ours).then(|| {
        format!(
            "stav {version} wrote the interface, and this tool is stav {VERSION}; update the tool"
        )
    })
}

/// Serves the standard modules of an interface and the file that checks
/// it, and reads every other file through the caller's loader.
struct InterfaceLoader {
    std: Rc<BTreeMap<String, String>>,
    inner: Rc<dyn Loader>,
    probe: Option<String>,
}

impl Loader for InterfaceLoader {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.std.get(name).map(|text| Cow::Owned(text.clone()))
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        match &self.probe {
            Some(text) if root.path() == std::path::Path::new(PROBE_ROOT) => Ok(text.clone()),
            _ => self.inner.read(root, rel),
        }
    }

    fn read_label_source(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.inner.read_label_source(root, rel)
    }

    fn is_file(&self, root: &ImportRoot, rel: &RelPath) -> bool {
        self.inner.is_file(root, rel)
    }

    fn std_names(&self) -> Vec<String> {
        self.std.keys().cloned().collect()
    }

    fn list(&self, root: &ImportRoot, dir: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        self.inner.list(root, dir)
    }
}

#[cfg(test)]
#[path = "interface_tests.rs"]
mod tests;
