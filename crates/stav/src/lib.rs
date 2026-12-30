//! Stav, a statically typed, eager and total configuration language.
//!
//! A Stav program is a set of `.stav` files written in block syntax. This
//! crate is the whole language: it parses, formats, type checks and
//! evaluates programs, merges the contributions of every file by priority,
//! and turns the result into a [`Value`] that renders to JSON, TOML or YAML
//! or converts to Rust types through serde.
//!
//! Evaluation always terminates, reads nothing except the files the host
//! serves, and gives the same value for the same inputs. The whole program
//! is type checked before any of it is evaluated. The crate performs no
//! I/O of its own. Reading the packages of a root and hashing the tree
//! of a package by path are the two places where the crate reads files
//! itself.
//!
//! # Embedding
//!
//! A [`Host`] is what the embedding program contributes: a [`Loader`] that
//! serves source files, and optionally a prelude, standard modules, symbol
//! types and host modules. A [`RootSpec`] names the root struct, the entry
//! files and the import roots. [`check`] loads and type checks the program,
//! [`Checked::eval`] evaluates it into an [`Evaluated`] value, and
//! [`Evaluated::get`] converts an attribute into any type that implements
//! [`serde::Deserialize`]. [`to_value`] converts in the other direction, for
//! the arguments of a call. Every failure is reported as [`Diagnostics`].
//!
//! ```
//! use serde::Deserialize;
//! use stav::{AttrPath, Format, Host, ImportRoot, Limits, MemoryLoader, RootSpec};
//!
//! #[derive(Deserialize)]
//! struct Server {
//!     name: String,
//!     port: u16,
//! }
//!
//! let source = "struct Server {\n  name: Str\n  port: Int where 1..=65535 = 80\n}\n\
//!               struct Root { server: Server }\n\
//!               server { name = \"web\", port = 8080 }\n";
//! let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
//! let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
//! let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;
//!
//! let server: Server = evaluated.get(&AttrPath::new(["server"]))?;
//! assert_eq!((server.name.as_str(), server.port), ("web", 8080));
//! assert_eq!(
//!     evaluated.render(Format::Toml)?,
//!     "[server]\nname = \"web\"\nport = 8080\n"
//! );
//! # Ok::<(), stav::Diagnostics>(())
//! ```
//!
//! # Other entry points
//!
//! [`Checked::data_reader`] prepares a [`DataReader`], which reads the
//! documents that [`Checked::render_stav`] writes into Rust types without
//! evaluating them.
//!
//! [`lex`] splits source text into tokens, [`parse`] builds a lossless
//! [`SyntaxTree`] with a typed view in [`ast`], and [`format()`] lays source
//! text out in its canonical form.

#![forbid(unsafe_code)]

pub mod ast;
mod bytes;
mod call;
mod check;
mod data;
mod de;
mod diagnostic;
mod document;
mod edition;
mod eval;
mod explain;
mod fix;
mod format;
mod functions;
mod host_builder;
mod host_directive;
mod host_fn;
mod interface;
mod lexer;
pub mod lock;
pub mod manifest;
mod numbers;
pub mod packages;
mod parser;
mod record;
mod regular_expression;
mod render;
mod ser;
mod span;
mod syntax;
mod token;
mod tree;
mod value;
mod watch;
#[cfg(any(test, fuzzing))]
mod work;

#[cfg(fuzzing)]
#[doc(hidden)]
pub use watch::check_stopping_at;
#[cfg(fuzzing)]
#[doc(hidden)]
pub use work::{charged, splitting};

pub use call::{
    Arg, Arguments, CallError, CallOptions, CancelToken, Function, FunctionDyn, LookupError, Param,
    Program, Signature,
};
pub use check::{
    CheckOptions, Checked, CheckedExpression, Completion, CompletionKind, Description, Edit,
    Expression, FieldName, FileId, Fix, FunctionType, Highlight, HighlightKind, Host, HostModule,
    ImplicitRefs, ImportRoot, LoadError, Loader, MAX_SOURCE_LEN, MAX_SOURCE_LIMIT, MemoryLoader,
    Occurrence, PreparedExpression, Profile, RelPath, RenameError, RootSpec, SchemaField,
    SchemaIndex, SchemaStruct, SchemaSum, SchemaVariant, SignatureHelp, Source, SymbolType,
    ValueSource, analyze, check, check_with, is_builtin_type_name,
};
pub use data::{DataError, DataReader, Lenient};
pub use de::ConvertError;
pub use diagnostic::{
    Diagnostic, Diagnostics, FileDiagnostic, InterfaceSection, Label, Marks, Severity,
};
pub use edition::{Edition, edition};
pub use eval::{Contribution, Document, DocumentFormat, Evaluated, HostValues, Limits, Priority};
pub use explain::explain;
pub use format::format;
pub use functions::{FunctionInfo, ParamInfo};
pub use host_builder::HostBuilder;
pub use host_directive::{HostDirective, HostRef, host_directive};
pub use host_fn::{
    CallCx, Capability, HostError, HostFn, HostFunction, HostValue, StavTy, StavType,
};
pub use lexer::{Lexed, lex};
pub use lock::{Lock, LockEntry, LockError};
pub use manifest::Manifest;
pub use packages::{PackageError, Packages};
pub use parser::{Ending, MAX_DEPTH, Parsed, ending, parse, unfinished_since};
pub use record::{Call, Digest, Input, Record};
pub use render::{Format, RenderError};
pub use ser::to_value;
pub use span::{SourceSpan, Span};
pub use syntax::{NodeKind, SyntaxElement, SyntaxNode, SyntaxToken, SyntaxTree};
pub use token::{Token, TokenKind};
pub use tree::tree_hash;
pub use value::{AttrPath, AttrPathError, Value, string_literal};

/// What the `stav` command shares with this crate. It is no part of the API of
/// the crate and changes without notice.
#[doc(hidden)]
pub mod internal {
    pub use crate::document::toml::read as read_toml;
    pub use crate::document::{Data, Entry, MAX_DEPTH, Node, Unread};
}

/// Compiles the Rust examples of the repository's README as doctests.
#[cfg(doctest)]
#[doc = include_str!("../../../README.md")]
struct ReadmeDoctests;
