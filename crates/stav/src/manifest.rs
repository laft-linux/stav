//! The package manifest, `stav.pkg`.
//!
//! A manifest is data only: attribute statements with literal values, checked
//! against the [`SCHEMA`] root struct. It declares the package's name, its
//! version and the packages it imports, so a tool reads it without resolving
//! or evaluating anything else.

use std::collections::BTreeMap;

use crate::ast::{self, Expr, Item, Key, LiteralKind, Stmt};
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic, NamedSource};
use crate::span::Span;
use crate::{FileId, HostBuilder, ImportRoot, Limits, MemoryLoader, RootSpec, Source, Value};

/// The Stav source of the `Package` root struct and its `Dep` dependency
/// struct.
pub const SCHEMA: &str = r#"
struct Dep {
  url: Str
}

struct Package {
  name: Str where matches(r"[a-z][a-z0-9-]{0,63}")
  version: Str
  deps: Map<Str, Dep> = {}
}
"#;

/// The data of a manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The package name.
    pub name: String,
    /// The version, as written.
    pub version: String,
    /// The dependencies, by their names in `pkg/<name>`.
    pub deps: BTreeMap<String, String>,
}

/// Checks `source` as a manifest and returns its data.
///
/// # Errors
///
/// Returns `E0724` for a construct other than an attribute statement with
/// literal values, a dependency name outside `[a-z][a-z0-9-]{0,63}`, and a
/// dependency URL that is not an `https://` `.tar.gz` or `.tar.xz` URL. The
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
    let parsed = crate::parse(source);
    let files = vec![NamedSource {
        name: "stav.pkg".to_owned(),
        text: source.to_owned(),
    }];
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
    let parse_errors: Vec<FileDiagnostic> = parsed
        .diagnostics
        .iter()
        .cloned()
        .map(|diagnostic| FileDiagnostic {
            file: Some(FileId::new(0)),
            diagnostic,
        })
        .collect();
    if !errors.is_empty() {
        errors.extend(parse_errors);
        return Err(Diagnostics {
            files,
            items: errors,
        });
    }
    if !parse_errors.is_empty() {
        return Err(Diagnostics {
            files,
            items: parse_errors,
        });
    }
    let loader = MemoryLoader::new().with_file("stav.pkg", source);
    let mut builder = HostBuilder::new(loader);
    builder
        .prelude
        .push(Source::new("manifest/schema.stav", SCHEMA));
    let host = builder
        .build()
        .map_err(|error| internal(source, &format!("the manifest schema is invalid: {error}")))?;
    let root = RootSpec::new(
        "Package",
        vec!["stav.pkg".into()],
        vec![ImportRoot::new("")],
    );
    let checked = crate::check(&host, &root)?;
    let evaluated = checked.eval(&Limits::default())?;
    let value = evaluated.value();
    let Value::Struct { fields, .. } = value else {
        return Err(internal(source, "the manifest root is not a struct"));
    };
    let field = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value)
    };
    let Some(Value::Str(name)) = field("name") else {
        return Err(internal(source, "the manifest has no `name`"));
    };
    let Some(Value::Str(version)) = field("version") else {
        return Err(internal(source, "the manifest has no `version`"));
    };
    let entries = match field("deps") {
        Some(Value::Map(entries)) => entries,
        _ => return Err(internal(source, "the manifest has no `deps`")),
    };
    let (key_spans, string_spans) = spans(&parsed);
    let mut deps = BTreeMap::new();
    let mut errors = Vec::new();
    for (key, dep) in entries {
        let key_span = key_spans.get(key).copied();
        if !valid_name(key) {
            errors.push(entry(
                key_span.unwrap_or_else(|| whole(source)),
                &format!("`{key}` is not a dependency name: use `[a-z][a-z0-9-]{{0,63}}`"),
            ));
            continue;
        }
        let Value::Struct { fields, .. } = dep else {
            return Err(internal(source, "a dependency is not a `Dep`"));
        };
        let Some(Value::Str(url)) = fields
            .iter()
            .find(|(field, _)| field == "url")
            .map(|(_, value)| value)
        else {
            return Err(internal(source, "a dependency has no `url`"));
        };
        if !valid_url(url) {
            errors.push(entry(
                string_spans.get(url).copied().unwrap_or_else(|| whole(source)),
                &format!(
                    "`{key}` has a URL that is not an `https://` `.tar.gz` or `.tar.xz` URL: `{url}`"
                ),
            ));
            continue;
        }
        deps.insert(key.clone(), url.clone());
    }
    if !errors.is_empty() {
        return Err(Diagnostics {
            files,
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

/// Returns the spans of the keys and of the string values in the source.
fn spans(parsed: &crate::Parsed) -> (BTreeMap<String, Span>, BTreeMap<String, Span>) {
    let mut keys = BTreeMap::new();
    let mut strings = BTreeMap::new();
    for item in parsed.file().items() {
        let Item::Stmt(Stmt::Attr(attr)) = item else {
            continue;
        };
        if let Some(path) = attr.path() {
            for key in path.keys() {
                if let Some(text) = key_text(key) {
                    keys.entry(text).or_insert_with(|| key.span());
                }
            }
        }
        if let Some(value) = attr.value() {
            collect(value, &mut keys, &mut strings);
        }
    }
    (keys, strings)
}

fn collect(
    expression: Expr<'_>,
    keys: &mut BTreeMap<String, Span>,
    strings: &mut BTreeMap<String, Span>,
) {
    match expression {
        Expr::Str(string) => {
            if !string
                .parts()
                .any(|part| matches!(part, ast::StrPart::Interp(_)))
                && let Some(value) = string.value()
            {
                strings
                    .entry(value)
                    .or_insert_with(|| string.syntax().span());
            }
        }
        Expr::List(list) => {
            for item in list.items() {
                collect(item, keys, strings);
            }
        }
        Expr::Map(map) => {
            for entry in map.entries() {
                if let Some(key) = entry.key()
                    && let Some(text) = key_text(key)
                {
                    keys.entry(text).or_insert_with(|| key.span());
                }
                if let Some(value) = entry.value() {
                    collect(value, keys, strings);
                }
            }
        }
        Expr::StructLit(lit) => {
            for entry in lit.entries() {
                if let Some(key) = entry.key()
                    && let Some(text) = key_text(key)
                {
                    keys.entry(text).or_insert_with(|| key.span());
                }
                if let Some(value) = entry.value() {
                    collect(value, keys, strings);
                }
            }
        }
        Expr::Paren(paren) => {
            if let Some(inner) = paren.expr() {
                collect(inner, keys, strings);
            }
        }
        _ => {}
    }
}

fn key_text(key: Key<'_>) -> Option<String> {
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

fn entry(span: Span, message: &str) -> FileDiagnostic {
    FileDiagnostic {
        file: Some(FileId::new(0)),
        diagnostic: Diagnostic::error("E0724", span, message),
    }
}

fn internal(source: &str, message: &str) -> Diagnostics {
    Diagnostics {
        files: vec![NamedSource {
            name: "stav.pkg".to_owned(),
            text: source.to_owned(),
        }],
        items: vec![FileDiagnostic {
            file: Some(FileId::new(0)),
            diagnostic: Diagnostic::error("E0600", whole(source), message),
        }],
    }
}
