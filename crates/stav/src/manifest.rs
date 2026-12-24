//! The package manifest, `stav.pkg.stav`.
//!
//! A manifest is data only: attribute statements with literal values, checked
//! against the [`SCHEMA`] root struct. It declares the package's name, its
//! version, the oldest Stav it works with and the packages it imports, so a tool reads it without resolving
//! or evaluating anything else.

use std::collections::BTreeMap;
use std::path::Path;

use crate::ast::{self, Expr, Item, Key, LiteralKind, Stmt};
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic, NamedSource};
use crate::span::Span;
use crate::{
    AttrPath, FileId, Highlight, HighlightKind, HostBuilder, ImportRoot, Limits, MemoryLoader,
    NodeKind, RootSpec, Source, TokenKind, Value,
};

/// The reserved filename of the package manifest.
pub const FILE_NAME: &str = "stav.pkg.stav";

/// Returns whether the final path component names the package manifest.
pub fn is_manifest(path: &Path) -> bool {
    path.ends_with(FILE_NAME)
}

/// Highlights bare assignment keys as fields and classifies the remaining
/// tokens by spelling. Uses the recovered syntax even for incomplete input.
/// Returns no tokens for sources larger than [`crate::MAX_SOURCE_LEN`].
pub fn highlight(source: &str) -> Vec<Highlight> {
    if source.len() > crate::MAX_SOURCE_LEN {
        return Vec::new();
    }
    crate::parse(source)
        .tree
        .tokens()
        .filter_map(|token| {
            if matches!(token.kind(), TokenKind::Ident | TokenKind::TypeIdent)
                && matches!(
                    token.parent().kind(),
                    NodeKind::AttrPath | NodeKind::MapEntry
                )
            {
                Some(Highlight {
                    span: token.span(),
                    kind: HighlightKind::Field,
                    declaration: false,
                    builtin: false,
                })
            } else {
                Highlight::lexical(token.kind(), token.span())
            }
        })
        .collect()
}

/// The Stav source of the `Package` root struct and its `Dep` dependency
/// struct.
pub const SCHEMA: &str = r#"
struct Dep {
  url: Str = ""
  path: Str = ""
}

struct Package {
  name: Str where matches(r"[a-z][a-z0-9-]{0,63}")
  version: Str
  stav: Option<Str> = none
  deps: Map<Str, Dep> = {}
}
"#;

/// How a manifest declares a dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Dep {
    /// The `https://` URL of a `.tar.gz` or `.tar.xz` archive.
    Url(String),
    /// The directory of a package on the same machine, relative to the
    /// directory of the manifest or absolute. Only the root manifest may
    /// declare one, see [`check_package`].
    Path(String),
}

impl Dep {
    /// Returns the URL, when the dependency is declared with one.
    pub fn url(&self) -> Option<&str> {
        match self {
            Self::Url(url) => Some(url),
            Self::Path(_) => None,
        }
    }

    /// Returns the path, when the dependency is declared with one.
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Url(_) => None,
            Self::Path(path) => Some(path),
        }
    }
}

/// The data of a manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The package name.
    pub name: String,
    /// The version, as written.
    pub version: String,
    /// The dependencies, by their names in `pkg/<name>`.
    pub deps: BTreeMap<String, Dep>,
}

/// Checks `source` as the manifest of a root, which may declare a
/// dependency by `url` or by `path`, and returns its data.
///
/// # Errors
///
/// Returns `E0724` for a construct other than an attribute statement with
/// literal values, a dependency name outside `[a-z][a-z0-9-]{0,63}`, a
/// dependency without exactly one of `url` and `path`, and a dependency
/// URL that is not an `https://` `.tar.gz` or `.tar.xz` URL, and a `stav`
/// that is not a release such as `0.6`. Returns `E0735` alone when `stav`
/// names a newer release than this one. The
/// schema check reports `E0801` for a missing field and `E0803` for a package
/// name outside the pattern. A manifest is checked like a configuration root,
/// so every other code of a configuration root can appear too. A broken
/// schema is `E0600`.
///
/// ```
/// let manifest = stav::manifest::check(
///     "name = \"issue-links\"\nversion = \"0.3.0\"\n",
/// )
/// .expect("the manifest checks");
/// assert_eq!(manifest.name, "issue-links");
/// ```
pub fn check(source: &str) -> Result<Manifest, Diagnostics> {
    check_root(FILE_NAME, source)
}

/// Checks the local root manifest and names its path in diagnostics.
///
/// # Errors
///
/// Returns the same diagnostics as [`check`].
pub fn check_root(path: &str, source: &str) -> Result<Manifest, Diagnostics> {
    check_source(path, source, false)
}

/// Checks `source` as the manifest of a package at `path`, downloaded or
/// local, and returns its data. Every diagnostic names `path`, so that a
/// package's error is not read as one of the program's own manifest. A
/// package may not declare a dependency by `path`, since a downloaded
/// package must not name a directory of the machine that checks it.
///
/// # Errors
///
/// Returns what [`check`] returns, and `E0726` for a dependency declared
/// with a `path`.
pub fn check_package(path: &str, source: &str) -> Result<Manifest, Diagnostics> {
    check_source(path, source, true)
}

fn check_source(path: &str, source: &str, package: bool) -> Result<Manifest, Diagnostics> {
    let files = |text: &str| {
        vec![NamedSource {
            name: path.to_owned(),
            text: text.into(),
            section: None,
        }]
    };
    if source.len() > crate::MAX_SOURCE_LEN {
        return Err(Diagnostics {
            files: files(""),
            items: vec![FileDiagnostic {
                file: Some(FileId::new(0)),
                diagnostic: crate::check::load::too_large(path, crate::MAX_SOURCE_LEN),
            }],
        });
    }
    let parsed = crate::parse(source);
    let parse_errors: Vec<FileDiagnostic> = parsed
        .diagnostics
        .iter()
        .cloned()
        .map(|diagnostic| FileDiagnostic {
            file: Some(FileId::new(0)),
            diagnostic,
        })
        .collect();
    if parsed.tree.edition().is_none() {
        return Err(Diagnostics {
            files: files(source),
            items: parse_errors,
        });
    }
    // A manifest for a newer Stav can hold what this one does not know.
    if parse_errors.is_empty()
        && let Some(item) = needs_newer(&parsed)
    {
        return Err(Diagnostics {
            files: files(source),
            items: vec![item],
        });
    }
    let mut errors = Vec::new();
    for item in parsed.file().items() {
        match item {
            Item::Stmt(Stmt::Attr(attr)) => {
                if let Some(path) = attr.path()
                    && let Some(span) = path.keys().find_map(forbidden_key)
                {
                    errors.push(entry(
                        span,
                        "a manifest holds only attribute statements with literal values",
                    ));
                }
                if let Some(value) = attr.value()
                    && let Some(span) = forbidden(value)
                {
                    errors.push(entry(
                        span,
                        "a manifest holds only attribute statements with literal values",
                    ));
                }
            }
            other => errors.push(entry(
                other.syntax().span(),
                "a manifest holds only attribute statements with literal values",
            )),
        }
    }
    if !errors.is_empty() {
        errors.extend(parse_errors);
        return Err(Diagnostics {
            files: files(source),
            items: errors,
        });
    }
    if !parse_errors.is_empty() {
        return Err(Diagnostics {
            files: files(source),
            items: parse_errors,
        });
    }
    // Only the literal body reaches the schema checker. Give this in-memory entry
    // a private name so ordinary program loading always rejects the reserved name.
    const BODY: &str = "package-data.stav";
    let loader = MemoryLoader::new().with_file(BODY, source);
    let mut builder = HostBuilder::new(loader);
    builder
        .prelude
        .push(Source::new("manifest/schema.stav", SCHEMA));
    let host = builder.build().map_err(|error| {
        internal(
            path,
            source,
            &format!("the manifest schema is invalid: {error}"),
        )
    })?;
    let root = RootSpec::new("Package", vec![BODY.into()], vec![ImportRoot::new("")]);
    let manifest_diagnostics = |mut diagnostics: Diagnostics| {
        for file in &mut diagnostics.files {
            if file.name == BODY {
                file.name = path.to_owned();
            }
        }
        for item in &mut diagnostics.items {
            let diagnostic = &mut item.diagnostic;
            let help = match diagnostic.code {
                "E0501" => "keep a single value for the conflicting field",
                "E0801" => "set the required fields in the manifest",
                "E0401" | "E0430" if diagnostic.help.is_some() => {
                    "use a literal value of the type required by the manifest field"
                }
                _ => continue,
            };
            diagnostic.help = Some(help.to_owned());
        }
        diagnostics
    };
    let checked = crate::check(&host, &root).map_err(manifest_diagnostics)?;
    let evaluated = checked
        .eval(&Limits::default())
        .map_err(manifest_diagnostics)?;
    let value = evaluated.value();
    let Value::Struct { fields, .. } = value else {
        return Err(internal(path, source, "the manifest root is not a struct"));
    };
    let field = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    let Some(Value::Str(name)) = field("name") else {
        return Err(internal(path, source, "the manifest has no `name`"));
    };
    let Some(Value::Str(version)) = field("version") else {
        return Err(internal(path, source, "the manifest has no `version`"));
    };
    let entries = match field("deps") {
        Some(Value::Map(entries)) => entries,
        _ => return Err(internal(path, source, "the manifest has no `deps`")),
    };
    let spans = spans(&parsed);
    let mut deps = BTreeMap::new();
    let mut errors = Vec::new();
    if let Some((oldest, span)) = plain_string(&parsed, "stav")
        && release(&oldest).is_none()
    {
        errors.push(entry(
            span,
            "`stav` is not a release such as `0.6` or `0.6.2`",
        ));
    }
    for (key, dep) in entries {
        let dep_path = AttrPath::new(["deps", key]);
        let key_span = spans
            .get(&dep_path)
            .copied()
            .unwrap_or_else(|| whole(source));
        if !valid_name(key) {
            errors.push(entry(
                key_span,
                &format!("`{key}` is not a dependency name: use `[a-z][a-z0-9-]{{0,63}}`"),
            ));
            continue;
        }
        let Value::Struct { fields, .. } = dep else {
            return Err(internal(path, source, "a dependency is not a `Dep`"));
        };
        let string = |field: &str| match fields.iter().find(|(name, _)| name == field) {
            Some((_, Value::Str(text))) => Ok(text.as_str()),
            Some(_) => Err(internal(
                path,
                source,
                &format!("the `{field}` of a dependency is not a string"),
            )),
            None => Err(internal(
                path,
                source,
                &format!("a dependency has no `{field}`"),
            )),
        };
        let url = string("url")?;
        let path = string("path")?;
        let field_span = |field: &str| {
            spans
                .get(&dep_path.join(field))
                .copied()
                .unwrap_or(key_span)
        };
        let dep = match (url.is_empty(), path.is_empty()) {
            (true, true) => {
                errors.push(entry(
                    key_span,
                    &format!("`{key}` has neither a `url` nor a `path`: give exactly one"),
                ));
                continue;
            }
            (false, false) => {
                errors.push(entry(
                    key_span,
                    &format!("`{key}` has both a `url` and a `path`: give exactly one"),
                ));
                continue;
            }
            (false, true) => {
                if !valid_url(url) {
                    errors.push(entry(
                        field_span("url"),
                        &format!(
                            "`{key}` has a URL that is not an `https://` `.tar.gz` or `.tar.xz` URL: `{url}`"
                        ),
                    ));
                    continue;
                }
                Dep::Url(url.to_owned())
            }
            (true, false) => {
                if package {
                    errors.push(FileDiagnostic {
                        file: Some(FileId::new(0)),
                        diagnostic: Diagnostic::error(
                            "E0726",
                            field_span("path"),
                            format!(
                                "`{name}` depends on `{key}` by path, which only the root manifest may"
                            ),
                        )
                        .with_help(format!(
                            "declare `{key}` in the root manifest with its `path`, or give it a `url` here"
                        )),
                    });
                    continue;
                }
                Dep::Path(path.to_owned())
            }
        };
        deps.insert(key.clone(), dep);
    }
    if !errors.is_empty() {
        return Err(Diagnostics {
            files: files(source),
            items: errors,
        });
    }
    Ok(Manifest {
        name: name.clone(),
        version: version.clone(),
        deps,
    })
}

/// Returns the span of the first expression that is not a literal value.
fn forbidden(expression: Expr<'_>) -> Option<Span> {
    match expression {
        Expr::Literal(literal) => {
            (literal.kind() == Some(LiteralKind::Absent)).then(|| literal.syntax().span())
        }
        Expr::Str(string) => string
            .parts()
            .any(|part| matches!(part, ast::StrPart::Interp(_)))
            .then(|| string.syntax().span()),
        Expr::List(list) => list.items().find_map(forbidden),
        Expr::Map(map) => map.entries().find_map(|entry| {
            entry
                .value()
                .and_then(forbidden)
                .or_else(|| entry.key().and_then(forbidden_key))
        }),
        Expr::StructLit(lit) => lit.entries().find_map(|entry| {
            entry
                .value()
                .and_then(forbidden)
                .or_else(|| entry.key().and_then(forbidden_key))
        }),
        Expr::Paren(paren) => paren.expr().and_then(forbidden),
        Expr::Symbol(_) => None,
        other => Some(other.syntax().span()),
    }
}

/// Returns the span of an interpolated key, which is no literal value.
fn forbidden_key(key: Key<'_>) -> Option<Span> {
    match key {
        Key::Str(string) => string
            .parts()
            .any(|part| matches!(part, ast::StrPart::Interp(_)))
            .then(|| string.syntax().span()),
        Key::Name(_) => None,
    }
}

/// Indexes keys by their full path. String fields point to the literal itself.
fn spans(parsed: &crate::Parsed) -> BTreeMap<AttrPath, Span> {
    let mut spans = BTreeMap::new();
    for item in parsed.file().items() {
        let Item::Stmt(Stmt::Attr(attr)) = item else {
            continue;
        };
        if let (Some(keys), Some(value)) = (attr.path(), attr.value()) {
            let mut path = AttrPath::root();
            for key in keys.keys() {
                if let Some(text) = key_text(key) {
                    path = path.join(text);
                    spans.entry(path.clone()).or_insert_with(|| key.span());
                }
            }
            collect(value, path, &mut spans);
        }
    }
    spans
}

fn collect(expression: Expr<'_>, path: AttrPath, spans: &mut BTreeMap<AttrPath, Span>) {
    let entry = |entry: ast::MapEntry<'_>| {
        if let (Some(key), Some(value)) = (entry.key(), entry.value())
            && let Some(text) = key_text(key)
        {
            let child = path.join(text);
            spans.entry(child.clone()).or_insert_with(|| key.span());
            collect(value, child, spans);
        }
    };
    match expression {
        Expr::Str(string) => {
            spans.insert(path, string.syntax().span());
        }
        Expr::Map(map) => map.entries().for_each(entry),
        Expr::StructLit(lit) => lit.entries().for_each(entry),
        Expr::Paren(paren) => {
            if let Some(inner) = paren.expr() {
                collect(inner, path, spans);
            }
        }
        _ => {}
    }
}

/// Decodes a bare or quoted literal key. Interpolated keys have no literal text.
pub(crate) fn key_text(key: Key<'_>) -> Option<String> {
    match key {
        Key::Name(token) => Some(token.text().to_owned()),
        Key::Str(string) => string.value(),
    }
}

fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_lowercase()
        && name.len() <= 64
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn valid_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let path = rest.split(['?', '#']).next().unwrap_or(rest);
    let Some((_, path)) = path.split_once('/') else {
        return false;
    };
    path.ends_with(".tar.gz") || path.ends_with(".tar.xz")
}

fn whole(source: &str) -> Span {
    Span {
        start: 0,
        end: source.len(),
    }
}

/// Returns `E0735` when the manifest states a release of Stav that is newer
/// than this one.
fn needs_newer(parsed: &crate::Parsed) -> Option<FileDiagnostic> {
    const THIS: &str = env!("CARGO_PKG_VERSION");
    let (oldest, span) = plain_string(parsed, "stav")?;
    if release(&oldest)? <= release(THIS.split(['-', '+']).next()?)? {
        return None;
    }
    let name = plain_string(parsed, "name").map_or_else(
        || "this package".to_owned(),
        |(name, _)| format!("`{}`", name.escape_debug()),
    );
    let message = format!("{name} needs Stav {oldest} or newer, and this is Stav {THIS}");
    let diagnostic = Diagnostic::error("E0735", span, message)
        .with_help("install a newer Stav, or use an older release of the package");
    Some(FileDiagnostic {
        file: Some(FileId::new(0)),
        diagnostic,
    })
}

/// Reads a release of two or three numbers, such as `0.6` or `0.6.2`.
fn release(text: &str) -> Option<[u32; 3]> {
    let mut numbers = [0; 3];
    let mut count = 0;
    for part in text.split('.') {
        let digits = part.bytes().all(|b| b.is_ascii_digit());
        if !digits || (part.len() > 1 && part.starts_with('0')) {
            return None;
        }
        *numbers.get_mut(count)? = part.parse().ok()?;
        count += 1;
    }
    (count >= 2).then_some(numbers)
}

/// Returns the first value of the top-level field `name` that is a plain
/// string, and its span.
fn plain_string(parsed: &crate::Parsed, name: &str) -> Option<(String, Span)> {
    parsed.file().items().find_map(|item| {
        let Item::Stmt(Stmt::Attr(attr)) = item else {
            return None;
        };
        let mut keys = attr.path()?.keys();
        if key_text(keys.next()?)? != name || keys.next().is_some() {
            return None;
        }
        let Expr::Str(string) = attr.value()? else {
            return None;
        };
        Some((string.value()?, string.syntax().span()))
    })
}

fn entry(span: Span, message: &str) -> FileDiagnostic {
    FileDiagnostic {
        file: Some(FileId::new(0)),
        diagnostic: Diagnostic::error("E0724", span, message),
    }
}

fn internal(path: &str, source: &str, message: &str) -> Diagnostics {
    Diagnostics {
        files: vec![NamedSource {
            name: path.to_owned(),
            text: source.into(),
            section: None,
        }],
        items: vec![FileDiagnostic {
            file: Some(FileId::new(0)),
            diagnostic: Diagnostic::error("E0600", whole(source), message),
        }],
    }
}
