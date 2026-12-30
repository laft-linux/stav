//! Loading and type checking whole programs.
//!
//! [`check`] loads every file of a root through the host's [`Loader`],
//! resolves imports and part files, resolves every name and type checks
//! every declaration, expression and statement, and enforces the totality
//! rules: no recursive functions, bindings or types, and no cycles of
//! imports or part files. Body-local `self` cycles produce provisional
//! warnings. Evaluation checks the winning dependencies per block instance
//! after merging. Nothing is evaluated during checking.

pub(crate) mod address;
mod body;
pub(crate) mod builtins;
mod call;
mod complete;
pub(crate) mod contents;
pub(crate) mod decls;
mod expr;
mod expression;
mod facts;
mod first;
mod fixes;
pub(crate) mod graph;
mod highlight;
pub(crate) mod host;
mod host_fns;
mod interface;
pub(crate) mod load;
pub(crate) mod model;
pub(crate) mod name;
mod opaque;
mod pattern;
mod references;
mod rename;
mod schema;
mod signature;
pub(crate) mod suggest;
mod summary;
mod tool;
mod totality;
pub(crate) mod types;
mod unread;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use complete::{Completion, CompletionKind};
pub use decls::is_builtin_type_name;
pub use expression::{CheckedExpression, Expression, FunctionType, PreparedExpression};
pub use fixes::Fix;
pub use highlight::{Highlight, HighlightKind};
pub use host::{
    FieldName, Host, HostModule, ImplicitRefs, ImportRoot, LoadError, Loader, MAX_SOURCE_LIMIT,
    MemoryLoader, Profile, RelPath, RootSpec, Source, SymbolType, ValueSource,
};
pub use load::{FileId, MAX_SOURCE_LEN};
pub use references::Occurrence;
pub use rename::{Edit, RenameError};
pub use schema::{SchemaField, SchemaIndex, SchemaStruct, SchemaSum, SchemaVariant};
pub use signature::SignatureHelp;
pub use tool::Description;

use self::decls::{AliasDef, AliasState, FileScope, Global};
use self::host_fns::HostFns;
use self::load::{Origin, Program, Role, file_kind};
use self::model::{Fact, LocalId, SelfRead, Target, Unit, UnitId};
use self::suggest::Suggestion;
use self::totality::{CallGraph, Node};
use self::types::{StructId, SumId, TypeId, Types};
use crate::call::CancelToken;
use crate::diagnostic::{
    Diagnostic, Diagnostics, FileDiagnostic, InterfaceSection, NamedSource, Proposal, Severity,
};
use crate::edition::Edition;
use crate::span::Span;
use crate::syntax::SyntaxNode;
use crate::watch::{Stopped, Watch};

/// A program that passed every check, ready to be evaluated, or, from
/// [`analyze`], one that has errors, whose analysis a tool may still read.
///
/// It owns every source file of the root, the declarations with their
/// resolved types, the type and meaning of every expression, and the
/// warnings found on the way.
#[derive(Debug)]
pub struct Checked {
    pub(crate) program: Program,
    pub(crate) types: Types,
    /// Reachability of byte values in the finalized type graph.
    pub(crate) contents: contents::Contents,
    pub(crate) globals: Vec<Global>,
    pub(crate) units: Vec<Unit>,
    /// The profile this root was checked under.
    pub(crate) profile: crate::check::host::Profile,
    /// The root struct, or `None` for a library root, which has no value.
    pub(crate) root: Option<StructId>,
    pub(crate) root_ty: Option<types::TypeId>,
    pub(crate) entries: Vec<UnitId>,
    pub(crate) implicit_parts: Vec<UnitId>,
    pub(crate) let_order: Vec<types::GlobalId>,
    /// The unit of each file that is not a part file, by file.
    pub(crate) file_units: Vec<Option<UnitId>>,
    calls: CallGraph,
    /// The names of the type aliases, which the call graph refers to.
    alias_names: Vec<String>,
    /// The structs that references name, each with one target map.
    ref_targets: BTreeSet<StructId>,
    target_maps: model::TargetMaps,
    warnings: Diagnostics,
    /// The errors, with the warnings, of a program that does not check.
    /// Nothing evaluates a program with errors.
    errors: Option<Diagnostics>,
    /// What the checker found in a program that does not load or parse,
    /// which is no part of its errors.
    withheld: Vec<FileDiagnostic>,
    /// The edits proposed for the diagnostics of the checker.
    proposals: Vec<(FileId, Proposal)>,
    inputs: std::sync::OnceLock<Vec<(PathBuf, InputText)>>,
    /// The text that each file of a host module has as an input.
    host_inputs: BTreeMap<FileId, String>,
    /// The type aliases, by alias identifier.
    pub(crate) aliases: Vec<AliasDef>,
    /// The names each file declares or imports, by file.
    pub(crate) scopes: Vec<Arc<decls::FileScope>>,
    /// The names the prelude declares, which every file sees.
    pub(crate) prelude: decls::FileScope,
    pub(crate) type_refs: Vec<(FileId, usize, decls::TypeItem)>,
    pub(crate) field_refs: Vec<(FileId, usize, model::FieldRef)>,
    registry: std::sync::Arc<crate::host_builder::Registry>,
    /// The largest source file of the host, which bounds a document that is
    /// written too.
    pub(crate) max_source_len: usize,
    pub(crate) symbols: Vec<SymbolType>,
    /// The implicit references of the host, each with the structs its
    /// target names.
    pub(crate) implicit_refs: Vec<(Vec<StructId>, ImplicitRefs)>,
    /// The names of the implicit parts whose text comes from data.
    pub(crate) data_parts: BTreeSet<String>,
    pub(crate) spec: RootSpec,
    /// Whether the program names a host function that is not deterministic.
    pub(crate) nondeterministic: bool,
    /// The host functions of those modules, with their signatures.
    pub(crate) host_fns: HostFns,
    /// The operator of every `/` whose operands are both `Int`s, by file
    /// and the start of the operator.
    pub(crate) int_divisions: BTreeSet<(FileId, usize)>,
    /// The reader that proves written documents, for the edition of the first
    /// one, or none when it does not support the schema.
    pub(crate) document_reader: std::sync::OnceLock<(Edition, Option<crate::DataReader>)>,
    /// The code of the expressions that evaluations ran more than once.
    pub(crate) cells: crate::eval::machine::Cells,
    /// The code of a validation, which looks for unknown values.
    pub(crate) validated: crate::eval::machine::Cells,
}

impl Checked {
    /// Returns the positions of the fields that lead from the root struct to
    /// the target map of the references to `target`, or `None` when no
    /// reference names it.
    pub(crate) fn ref_target(&self, target: StructId) -> Option<Vec<usize>> {
        self.ref_targets
            .contains(&target)
            .then(|| self.target_maps.path(target))?
    }

    /// Rechecks a generated entry against the original sources and host registrations.
    pub(crate) fn check_rendered_entry(&self, entry: load::File) -> Self {
        let host = self.captured_host();
        let (program, found) = load::load_captured_entry(&host, &self.spec, entry, &self.program);
        check_unstopped(&host, &self.spec, program, found, false, |_| {})
    }

    fn captured_host(&self) -> Host {
        Host {
            symbols: self.symbols.clone(),
            implicit_refs: self
                .implicit_refs
                .iter()
                .map(|(_, refs)| refs.clone())
                .collect(),
            registry: self.registry.clone(),
            max_source_len: self.max_source_len,
            ..Host::new(MemoryLoader::new())
        }
    }

    /// Checks the argument of a generated exact assignment in the prelude
    /// at the selected attribute's type, then evaluates it at the destination.
    pub(crate) fn verify_rendered_expression(
        &self,
        entry: load::File,
        path: &crate::AttrPath,
        value: &crate::Value,
    ) -> Result<(), String> {
        let mut program = self.program.clone();
        let file = FileId::new(program.files.len());
        program.files.push(entry);
        let mut target = None;
        let checked = check_unstopped(
            &self.captured_host(),
            &self.spec,
            program,
            Vec::new(),
            false,
            |checker| target = checker.check_rendered_argument(file, path),
        );
        if let Some(error) = checked
            .errors()
            .and_then(|errors| {
                errors
                    .iter()
                    .find(|d| d.diagnostic.severity == Severity::Error)
            })
            .or_else(|| {
                let mut warnings = checked.warnings().iter();
                warnings.find(|d| d.file == Some(file) && questions_value(&d.diagnostic))
            })
        {
            return Err(error.diagnostic.message.clone());
        }
        let (unit, expression, ty) = target.ok_or("cannot resolve the attribute type")?;
        checked.compare_rendered_expression(unit, expression, ty, value)
    }

    /// Returns the profile this root was checked under.
    pub fn profile(&self) -> crate::check::host::Profile {
        self.profile
    }

    /// Returns the canonical address of a top-level function, or `None` when
    /// no entry file reaches it or its name names two functions.
    pub(crate) fn address_of(&self, function: crate::check::types::GlobalId) -> Option<String> {
        crate::check::address::address_of(&self.program, &self.globals, function)
    }

    /// Returns whether some file of the program names a host function that
    /// is marked as non-deterministic. When this is `false`, the evaluation
    /// of the whole root depends on nothing outside [`Checked::inputs`].
    ///
    /// A name in code that the checker leaves unchecked does not count, such
    /// as a definition that reads an opaque field, because no evaluation runs
    /// that code.
    pub fn may_be_nondeterministic(&self) -> bool {
        self.nondeterministic
    }

    /// Returns the errors of a program that does not check, with its
    /// warnings, or `None` for a program that checks.
    pub fn errors(&self) -> Option<&Diagnostics> {
        self.errors.as_ref()
    }

    /// Returns the warnings found while checking, without the errors of a
    /// program that does not check, which [`Checked::errors`] holds.
    pub fn warnings(&self) -> &Diagnostics {
        &self.warnings
    }

    /// Returns diagnostics about this program that render like the
    /// diagnostics of the checker and the evaluator, with the names and
    /// texts of its files.
    ///
    /// A host uses this to report the warnings of [`Checked::warnings`]
    /// together with the errors of a failed [`Checked::eval`], or together
    /// with the errors of its own validation, in one list.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec};
    ///
    /// let source = "type Level = debug | info\nstruct Root { n: Int = 0 }\n\
    ///               let info: Level = Level.debug\nfn level() -> Level = info\nn = 1 / 0\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = stav::check(&host, &root)?;
    /// let errors = checked.eval(&Limits::default()).unwrap_err();
    /// let all = checked.diagnostics(checked.warnings().iter().chain(errors.iter()).cloned());
    /// let codes: Vec<&str> = all.iter().map(|d| d.diagnostic.code).collect();
    /// assert_eq!(codes, ["W0302", "E0603"]);
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn diagnostics(&self, items: impl IntoIterator<Item = FileDiagnostic>) -> Diagnostics {
        Diagnostics {
            files: self.named_sources(),
            items: items.into_iter().collect(),
        }
    }

    /// Returns every file of the program with its display name, in the order
    /// the files were loaded.
    pub fn files(&self) -> impl Iterator<Item = (FileId, &str)> {
        self.program
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| (FileId::new(i), f.name.as_str()))
    }

    /// Returns the source text of a file.
    pub fn source(&self, file: FileId) -> Option<&str> {
        self.program
            .files
            .get(file.index())
            .map(|f| f.parsed.tree.root().text())
    }

    /// Returns the edition of a file of the program, or `None` when the
    /// program has no such file or the file's directive is repeated or
    /// cannot be read.
    ///
    /// Every file has an edition, the files that the host serves included:
    /// the one its `#! edition` directive declares, or the first edition
    /// when it has none. Only [`analyze`] keeps a file whose directive
    /// cannot be read.
    pub fn edition(&self, file: FileId) -> Option<Edition> {
        self.program
            .files
            .get(file.index())
            .and_then(|f| f.parsed.tree.edition())
    }

    /// Returns the path of a file of the program that lies inside one of
    /// its import roots: the directory of the import root joined with the
    /// path of the file inside it. Returns `None` for any other file, such
    /// as a standard module, a file of a package, a host module or a source
    /// that the host passed in, and for a `FileId` of another program.
    pub fn path(&self, file: FileId) -> Option<PathBuf> {
        match &self.program.files.get(file.index())?.origin {
            Origin::Path { root, rel } => {
                let root = self.spec.import_roots.get(*root)?;
                Some(root.path().join(rel.to_path()))
            }
            _ => None,
        }
    }

    /// Returns which section of the host interface `file` is, or `None` for
    /// a file that is no section and for a program that was not checked
    /// against an interface.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, InterfaceSection, MemoryLoader};
    ///
    /// let interface = "#! interface 1 stav 0.6.0\n#! root Config\n\n\
    ///                  struct Config { n: Int }\n\n#! part app/main.stav\nn = 1\n";
    /// let loader = MemoryLoader::new().with_file("app/main.stav", "");
    /// let (host, mut root) = Host::from_interface("app.stav", interface, loader)?;
    /// root.entries.push("app/main.stav".into());
    /// root.import_roots.push(ImportRoot::new("app"));
    /// let checked = stav::check(&host, &root)?;
    /// let files: Vec<_> = checked
    ///     .files()
    ///     .map(|(file, name)| (name, checked.interface_section(file)))
    ///     .collect();
    /// assert_eq!(files, [
    ///     ("app.stav", Some(InterfaceSection::Prelude)),
    ///     ("app/main.stav", Some(InterfaceSection::Part)),
    ///     ("app/main.stav", None),
    /// ]);
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn interface_section(&self, file: FileId) -> Option<InterfaceSection> {
        self.program.section(self.program.files.get(file.index())?)
    }

    /// Returns the span of the `import` or the `include` in `from` that
    /// leads to the file `to`, directly or through other files. One that
    /// names `to` itself comes first, and then the first in the text.
    /// Returns `None` when none leads there.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec};
    ///
    /// let entry = "import \"./b.stav\" as b\nstruct Root { n: Int }\ninclude \"./a.stav\"\n";
    /// let loader = MemoryLoader::new()
    ///     .with_file("app/main.stav", entry)
    ///     .with_file("app/a.stav", "n = 1\n")
    ///     .with_file("app/b.stav", "let n = 1\n");
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = stav::check(&Host::new(loader), &root)?;
    /// let file = |name: &str| checked.files().find(|(_, n)| *n == name).unwrap().0;
    /// let span = checked.link_to(file("app/main.stav"), file("app/a.stav")).unwrap();
    /// assert_eq!(&entry[span.range()], "include \"./a.stav\"");
    /// assert!(checked.link_to(file("app/a.stav"), file("app/b.stav")).is_none());
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn link_to(&self, from: FileId, to: FileId) -> Option<Span> {
        self.program.link(from, to)
    }

    /// Returns every input the program was read from, once each and ordered
    /// by path.
    ///
    /// A file inside an import root is named by the import root joined with
    /// its relative path, a standard module by `std/<name>`, a host module
    /// by its import path such as `ns/target`, and a prelude file or
    /// implicit part by the name the host gave it. With packages, the
    /// manifest, the lock and the manifest of every package are inputs
    /// too, and so is the directory of a package by path, which stands for
    /// the `b3:` hash of its tree at the time of the check.
    /// Each manifest retains its exact path spelling and checked text.
    /// Equivalent paths are ordered by their spelling, then by text.
    ///
    /// A host module stands for more than its source: the host may change
    /// the version or the signature of a function without touching the
    /// source, and a program that calls it then means something else. Its
    /// text is therefore composed: a line `version <length>`, the version's
    /// own bytes on the line after it when the host gave one, or a line
    /// `version 0` when it gave none; a line `signatures <count>`; one line
    /// for each function or method the host registered for the module, in
    /// the order it registered them, as `function <name>(<types>) -> <type>`
    /// or `method <name>(<types>) -> <type>`, where the types name the
    /// module that declares each nominal or opaque type, as `ns/rules.Event`,
    /// and a method lists its receiver as its first type; and then the
    /// source exactly.
    ///
    /// The program depends only on these texts and on the configuration of
    /// the host, so a host can key a cache of evaluations by hashing both
    /// with a hash function of its choice. When
    /// [`Checked::may_be_nondeterministic`] is true, these texts alone are
    /// no such key: the evaluation depends on something else too, and only
    /// the record of the evaluation says what.
    pub fn inputs(&self) -> impl Iterator<Item = (&Path, &str)> {
        let inputs = self.inputs.get_or_init(|| self.sorted_inputs());
        inputs.iter().filter_map(|(path, input)| match input {
            InputText::File(file) => {
                let text = self.host_inputs.get(file).map(String::as_str);
                let text = text.or_else(|| self.source(*file));
                text.map(|text| (path.as_path(), text))
            }
            InputText::Package(text) => Some((path.as_path(), text.as_str())),
        })
    }

    /// Returns the path of every distinct input of the program in order. The
    /// first file loaded from a path stands for it. With packages, the
    /// manifest and the lock are inputs too, since they decide what is checked.
    fn sorted_inputs(&self) -> Vec<(PathBuf, InputText)> {
        let mut out = BTreeMap::new();
        for (i, file) in self.program.files.iter().enumerate() {
            let path = match &file.origin {
                Origin::Path { root, rel } => self
                    .spec
                    .import_roots
                    .get(*root)
                    .map_or_else(|| rel.to_path(), |r| r.path().join(rel.to_path())),
                Origin::Package { name, rel } => self
                    .spec
                    .packages
                    .as_ref()
                    .map_or_else(|| PathBuf::from(&file.name), |p| p.file_path(name, rel)),
                _ => PathBuf::from(&file.name),
            };
            out.entry(path)
                .or_insert_with(|| InputText::File(FileId::new(i)));
        }
        let Some(packages) = &self.spec.packages else {
            return out.into_iter().collect();
        };
        let mut package_inputs = BTreeSet::new();
        for (path, text) in packages.texts() {
            out.remove(&path);
            // A manifest callback can distinguish spellings that compare equal as paths.
            package_inputs.insert((path.into_os_string(), text));
        }
        let mut inputs: Vec<_> = out.into_iter().collect();
        inputs.extend(
            package_inputs
                .into_iter()
                .map(|(name, text)| (PathBuf::from(name), InputText::Package(text))),
        );
        inputs.sort_by(|a, b| a.0.cmp(&b.0));
        inputs
    }

    /// Returns the names and texts of the files, for diagnostics.
    pub(crate) fn named_sources(&self) -> Vec<NamedSource> {
        diagnostics(&self.program, Vec::new()).files
    }

    /// Returns whether a top-level `let` reads `self`.
    pub(crate) fn let_reads(&self, g: types::GlobalId) -> bool {
        matches!(
            &self.globals[g.index()].kind,
            decls::GlobalKind::Let(decls::LetGlobal {
                state: decls::LetState::Done { reads, .. },
                ..
            }) if !reads.is_empty()
        )
    }

    /// Returns whether an evaluation starts with the top-level `let` `g`.
    /// One that reads `self` is evaluated where it is used, and one that reads
    /// an opaque field is not evaluated at all.
    pub(crate) fn is_evaluated_first(&self, g: types::GlobalId) -> bool {
        !self.let_unchecked(g) && !self.let_reads(g)
    }

    /// Returns whether the value of a top-level `let` reads an opaque
    /// field, so that it is never evaluated.
    pub(crate) fn let_unchecked(&self, g: types::GlobalId) -> bool {
        matches!(
            &self.globals[g.index()].kind,
            decls::GlobalKind::Let(l) if l.unchecked.is_some()
        )
    }

    /// Returns the annotated type of a top-level `let`.
    pub(crate) fn let_annotation(&self, g: types::GlobalId) -> Option<types::TypeId> {
        match &self.globals[g.index()].kind {
            decls::GlobalKind::Let(l) => l.annotation,
            decls::GlobalKind::Fn(_) => None,
        }
    }

    /// Returns the files loaded from the host module with the import path
    /// `path`.
    pub(crate) fn host_module_files(&self, path: &str) -> Vec<FileId> {
        self.program
            .files
            .iter()
            .enumerate()
            .filter(|(_, f)| matches!(&f.origin, Origin::HostModule(p) if p == path))
            .map(|(i, _)| FileId::new(i))
            .collect()
    }

    /// Returns whether the host was built from an interface, which declares
    /// what a host has without what it does.
    pub(crate) fn is_from_interface(&self) -> bool {
        self.registry.interface
    }

    /// Returns whether the host was built from an interface that does not
    /// say which implicit parts and which implicit reference targets the
    /// application has.
    pub(crate) fn is_from_older_interface(&self) -> bool {
        self.registry.older_interface
    }

    /// Returns whether the application may give a top-level `let` another
    /// value than the written one: an annotated `let` of a host module, or
    /// any `let` of a host module that an interface declares.
    pub(crate) fn let_from_application(&self, g: types::GlobalId) -> bool {
        let file = self.program.file(self.globals[g.index()].file);
        matches!(file.origin, Origin::HostModule(_))
            && !self.is_fn(g)
            && (self.is_from_interface() || self.let_annotation(g).is_some())
    }

    /// Returns whether a top-level declaration is a function.
    pub(crate) fn is_fn(&self, g: types::GlobalId) -> bool {
        matches!(self.globals[g.index()].kind, decls::GlobalKind::Fn(_))
    }
}

/// The text an input of the program has: that of a loaded file, or that of a
/// file of the packages.
#[derive(Debug)]
enum InputText {
    File(FileId),
    Package(String),
}

/// Returns the text that each file of a host module has as an input of the
/// program.
fn host_inputs(program: &Program, host: &Host) -> BTreeMap<FileId, String> {
    let files = program.files.iter().enumerate();
    files
        .filter_map(|(i, file)| match &file.origin {
            Origin::HostModule(module) => {
                let text = host_input(host, module, file.parsed.tree.root().text());
                Some((FileId::new(i), text))
            }
            _ => None,
        })
        .collect()
}

/// Returns the text a type of a signature has in the inputs of a program: a
/// nominal or opaque type under the module that declares it, with the name
/// the host gave it, and a collection of those.
fn host_type_name(
    types: &[crate::host_builder::RegisteredType],
    ty: &crate::host_fn::StavTy,
) -> String {
    let declared = |id: &std::any::TypeId| {
        types
            .iter()
            .find(|decl| decl.id == *id)
            .map(|decl| format!("{}.{}", decl.module, decl.name))
    };
    match ty {
        crate::host_fn::StavTy::List(item) => {
            format!("List<{}>", host_type_name(types, item))
        }
        crate::host_fn::StavTy::Set(item) => {
            format!("Set<{}>", host_type_name(types, item))
        }
        crate::host_fn::StavTy::Map(value) => {
            format!("Map<Str, {}>", host_type_name(types, value))
        }
        crate::host_fn::StavTy::Option(item) => {
            format!("Option<{}>", host_type_name(types, item))
        }
        crate::host_fn::StavTy::Nominal { id, .. } | crate::host_fn::StavTy::Opaque { id, .. } => {
            declared(id).unwrap_or_else(|| ty.to_string())
        }
        _ => ty.to_string(),
    }
}

/// Returns the text of a host module: its version, the signatures of the
/// functions the host registered for it, and its source.
fn host_input(host: &Host, module: &str, source: &str) -> String {
    let version = host
        .registry
        .versions
        .get(module)
        .map_or("", String::as_str);
    let functions: Vec<&crate::host_builder::RegisteredFunction> = host
        .registry
        .functions
        .iter()
        .filter(|function| function.module == module)
        .collect();
    let mut text = format!("version {}\n", version.len());
    if !version.is_empty() {
        text.push_str(version);
        text.push('\n');
    }
    text.push_str(&format!("signatures {}\n", functions.len()));
    for function in functions {
        let kind = match function.receiver {
            Some(_) => "method",
            None => "function",
        };
        let params = function
            .params
            .iter()
            .map(|ty| host_type_name(&host.registry.types, ty))
            .collect::<Vec<_>>()
            .join(", ");
        let result = host_type_name(&host.registry.types, &function.result);
        text.push_str(&format!("{kind} {}({params}) -> {result}\n", function.name));
    }
    text.push_str(source);
    text
}

/// Loads and type checks the root `root` of `host`.
///
/// Every file of the root is read through the host's loader, parsed and
/// checked. No part of the program is evaluated.
///
/// # Errors
///
/// Returns every error found, together with the warnings, when a file
/// cannot be loaded, has syntax errors, or does not type check. Once files
/// load and parse, as many independent errors as possible are reported in
/// one run.
///
/// # Examples
///
/// ```
/// use stav::{Host, ImportRoot, MemoryLoader, RootSpec};
///
/// let loader = MemoryLoader::new().with_file(
///     "app/main.stav",
///     "type Level = debug | info\nstruct Root { level: Level = info }\nlevel = debgu\n",
/// );
/// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
/// let errors = stav::check(&Host::new(loader), &root).unwrap_err();
/// let error = &errors.iter().next().unwrap().diagnostic;
/// assert_eq!(error.code, "E0302");
/// assert_eq!(error.help.as_deref(), Some("did you mean `debug`?"));
/// ```
pub fn check(host: &Host, root: &RootSpec) -> Result<Checked, Diagnostics> {
    check_with(host, root, &CheckOptions::default())
}

/// The options of a check: a deadline and a cancellation token, for a host
/// that checks source it did not write.
///
/// There are no limits, because the size of the source bounds a check.
#[derive(Debug, Clone, Copy, Default)]
#[non_exhaustive]
pub struct CheckOptions<'a> {
    /// The moment after which the check stops with `E0616`.
    pub deadline: Option<std::time::Instant>,
    /// A token that the host trips from another thread to stop the check
    /// with `E0616`.
    pub cancel: Option<&'a CancelToken>,
}

/// Loads and type checks the root `root` of `host`, as [`check`] does, until
/// the deadline of `opts` passes or its token is tripped.
///
/// The check notices it within a few milliseconds. It then frees what it
/// had built, which takes tens of milliseconds for files of several megabytes.
/// A [`Loader`] that blocks delays the end, because nothing interrupts it.
///
/// # Errors
///
/// Returns the errors of [`check`]. A check that stopped returns `E0616`
/// alone, without a file: which other errors it would have found by then
/// depends on the clock.
///
/// # Examples
///
/// ```
/// use std::time::{Duration, Instant};
/// use stav::{CheckOptions, Host, ImportRoot, MemoryLoader, RootSpec, check_with};
///
/// let source = "struct Root { port: Int }\nport = 80\n";
/// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
/// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
///
/// let mut opts = CheckOptions::default();
/// opts.deadline = Some(Instant::now() + Duration::from_secs(5));
/// assert!(check_with(&host, &root, &opts).is_ok());
///
/// opts.deadline = Some(Instant::now());
/// let errors = check_with(&host, &root, &opts).unwrap_err();
/// assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0616");
/// ```
pub fn check_with(
    host: &Host,
    root: &RootSpec,
    opts: &CheckOptions<'_>,
) -> Result<Checked, Diagnostics> {
    let watch = Watch::new(opts);
    let mut checked = run(host, root, false, &watch).map_err(|Stopped| watch.diagnostics())?;
    match checked.errors.take() {
        Some(errors) => Err(errors),
        None => Ok(checked),
    }
}

/// Checks a root for a tool, such as an editor, and returns what the
/// checker found whether or not the program has errors.
///
/// [`check`] returns a [`Checked`] only for a program without errors. A
/// tool works on programs with errors too, so this returns the analysis in
/// every case: [`Checked::errors`] holds the errors with the warnings, and
/// [`Checked::warnings`] the warnings alone.
///
/// The checker runs on every program, also on one with syntax errors or an
/// import that the loader cannot read. A broken construct and the names of
/// a missing file get an unknown type, so the rest of the program keeps its
/// types and [`Checked::describe`] answers for it. While any file fails to
/// load or parse, only those failures are reported, because what the
/// checker would add then is mostly their consequence. Once every file
/// parses, the checker's errors are reported as [`check`] reports them.
///
/// Nothing evaluates a program with errors: the methods that would, such as
/// [`Checked::eval`] and [`Checked::prepare`], return its errors instead.
///
/// # Examples
///
/// ```
/// use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, analyze};
///
/// let loader = MemoryLoader::new().with_file(
///     "app/main.stav",
///     "struct Root { port: Int = \"8080\" }\n",
/// );
/// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
/// let analyzed = analyze(&Host::new(loader), &root);
/// let errors = analyzed.errors().expect("the port is not an Int");
/// assert_eq!(errors.iter().next().unwrap().diagnostic.code, "E0401");
/// assert!(analyzed.warnings().is_empty());
/// assert!(analyzed.eval(&Limits::default()).is_err());
/// ```
pub fn analyze(host: &Host, root: &RootSpec) -> Checked {
    run(host, root, true, &Watch::never()).expect("nothing stops this check")
}

/// Loads and checks a root. With `tolerant`, the checker runs on a program
/// that fails to load or parse too, for the types a tool reads; without it,
/// such a program is not checked, because its checker diagnostics would not
/// be reported.
pub(crate) fn run(
    host: &Host,
    root: &RootSpec,
    tolerant: bool,
    watch: &Watch<'_>,
) -> Result<Checked, Stopped> {
    let (program, found) = load::load(host, root, watch)?;
    check_loaded(host, root, program, found, tolerant, watch, |_| {})
}

/// Checks a file graph as [`check_loaded`] does, with nothing that stops it.
fn check_unstopped(
    host: &Host,
    root: &RootSpec,
    program: Program,
    found: Vec<FileDiagnostic>,
    tolerant: bool,
    check_extra: impl FnOnce(&mut Checker<'_>),
) -> Checked {
    let watch = Watch::never();
    check_loaded(host, root, program, found, tolerant, &watch, check_extra)
        .expect("nothing stops this check")
}

/// Checks a loaded file graph, including any diagnostics recorded while loading it.
/// A file whose edition directive cannot be read reports the errors of its
/// directives alone.
fn check_loaded(
    host: &Host,
    root: &RootSpec,
    program: Program,
    mut found: Vec<FileDiagnostic>,
    tolerant: bool,
    watch: &Watch<'_>,
    check_extra: impl FnOnce(&mut Checker<'_>),
) -> Result<Checked, Stopped> {
    for (i, file) in program.files.iter().enumerate() {
        let in_file = |diagnostic| FileDiagnostic {
            file: Some(FileId::new(i)),
            diagnostic,
        };
        let syntax = watch.each(&file.parsed.diagnostics).cloned();
        found.extend(syntax.map(in_file));
        if file.parsed.tree.edition().is_some() {
            let misplaced = file
                .parsed
                .file()
                .validate_watched(file_kind(file.role), watch);
            found.extend(watch.each(misplaced).map(in_file));
        }
    }
    watch.finished()?;
    let loaded = !found
        .iter()
        .any(|d| d.diagnostic.severity == Severity::Error);
    if root.unique_attributes {
        for (i, file) in program.files.iter().enumerate() {
            if file.parsed.tree.edition().is_none() {
                continue;
            }
            let repeated = crate::ast::repeated_attributes(file.parsed.file());
            found.extend(repeated.into_iter().map(|diagnostic| FileDiagnostic {
                file: Some(FileId::new(i)),
                diagnostic,
            }));
        }
    }
    let (checked, parts) = {
        let mut checker = Checker::new(&program, host, root.profile, watch);
        if loaded || tolerant {
            checker.run(root, check_extra);
            watch.finished()?;
        }
        if !found
            .iter()
            .any(|d| d.diagnostic.severity == Severity::Error)
        {
            checker.report_unread_lets();
        }
        checker.finish()
    };
    let withheld = match loaded {
        true => {
            found.extend(checked);
            Vec::new()
        }
        false => checked,
    };
    watch.finished()?;
    let diagnostics = diagnostics(&program, found);
    let warnings = Diagnostics {
        files: diagnostics.files.clone(),
        items: diagnostics
            .iter()
            .filter(|found| found.diagnostic.severity != Severity::Error)
            .cloned()
            .collect(),
    };
    let errors = diagnostics.has_errors().then_some(diagnostics);
    let host_inputs = host_inputs(&program, host);
    let mut file_units = vec![None; program.files.len()];
    for (index, unit) in parts.units.iter().enumerate().rev() {
        if unit.target.is_none() {
            file_units[unit.file.index()] = Some(UnitId::new(index));
        }
    }
    let mut types = parts.types;
    let root_ty = parts
        .root
        .map(|root| types.intern(types::Type::Struct(root)));
    watch.finished()?;
    Ok(Checked {
        program,
        contents: contents::Contents::new(&types),
        types,
        profile: root.profile,
        root_ty,
        globals: parts.globals,
        units: parts.units,
        root: parts.root,
        entries: parts.entries,
        implicit_parts: parts.implicit_parts,
        let_order: parts.let_order,
        file_units,
        calls: parts.calls,
        alias_names: parts.alias_names,
        ref_targets: parts.ref_targets,
        target_maps: parts.target_maps,
        warnings,
        errors,
        withheld,
        proposals: parts.proposals,
        inputs: std::sync::OnceLock::new(),
        host_inputs,
        registry: host.registry.clone(),
        max_source_len: host::source_limit(host.max_source_len),
        symbols: host.symbols.clone(),
        implicit_refs: parts
            .implicit_targets
            .into_iter()
            .zip(host.implicit_refs.iter().cloned())
            .collect(),
        data_parts: host.data_parts.clone(),
        spec: root.clone(),
        nondeterministic: parts.nondeterministic,
        host_fns: parts.host_fns,
        int_divisions: parts.int_divisions,
        aliases: parts.aliases,
        type_refs: parts.type_refs,
        field_refs: parts.field_refs,
        scopes: parts.scopes,
        prelude: parts.prelude,
        document_reader: std::sync::OnceLock::new(),
        cells: crate::eval::machine::Cells::default(),
        validated: crate::eval::machine::Cells::default(),
    })
}

/// What a run of the checker produced.
struct Parts {
    proposals: Vec<(FileId, Proposal)>,
    types: Types,
    globals: Vec<Global>,
    units: Vec<Unit>,
    root: Option<StructId>,
    entries: Vec<UnitId>,
    implicit_parts: Vec<UnitId>,
    let_order: Vec<types::GlobalId>,
    calls: CallGraph,
    ref_targets: BTreeSet<StructId>,
    target_maps: model::TargetMaps,
    implicit_targets: Vec<Vec<StructId>>,
    alias_names: Vec<String>,
    host_fns: HostFns,
    nondeterministic: bool,
    int_divisions: BTreeSet<(FileId, usize)>,
    aliases: Vec<AliasDef>,
    type_refs: Vec<(FileId, usize, decls::TypeItem)>,
    field_refs: Vec<(FileId, usize, model::FieldRef)>,
    scopes: Vec<Arc<decls::FileScope>>,
    prelude: decls::FileScope,
}

fn diagnostics(program: &Program, items: Vec<FileDiagnostic>) -> Diagnostics {
    Diagnostics {
        files: program
            .files
            .iter()
            .map(|f| NamedSource {
                name: f.name.clone(),
                text: f.parsed.tree.source(),
                section: program.section(f),
            })
            .collect(),
        items,
    }
}

/// A binding in a lexical scope.
#[derive(Debug, Clone, Copy)]
enum Binding {
    Local(LocalId),
    /// A binding of a `let ... in` expression that is not visible yet,
    /// because the reference is in its own value or an earlier one. Names
    /// resolve past it, and it only explains a name that resolves to
    /// nothing.
    Pending,
}

/// A `${name}` in the text of a string, where `name` is a binding in scope.
struct DollarName {
    file: FileId,
    span: Span,
    name: String,
    binding: DollarBinding,
}

/// The binding that a `${name}` names.
#[derive(Clone, Copy)]
enum DollarBinding {
    /// A local binding of the given type.
    Local(TypeId),
    /// A top-level `let`, and whether it could be used at the place when it
    /// reads `self`.
    Global { global: types::GlobalId, late: bool },
}

/// Returns whether a warning about generated text casts doubt on its value.
/// `W0116` does not, because a `${name}` in a value is the text it holds.
pub(crate) fn questions_value(warning: &Diagnostic) -> bool {
    warning.code != "W0116"
}

/// Where `self` may be used, and what it refers to.
#[derive(Debug, Clone)]
enum SelfMode {
    /// `self` is not allowed. The text says where the expression is, for
    /// example "a function body".
    Forbidden(&'static str),
    /// In the default of a field of the given struct.
    Default(StructId),
    /// In a body.
    Body(BodyCx),
}

/// The blocks around a statement of a body, outermost first.
#[derive(Debug, Clone)]
struct BodyCx {
    /// Identifies the body: an entry file, a part file instance or a
    /// `part { }` expression.
    top: u32,
    frames: Vec<Frame>,
    graph: body::SelfGraph,
}

/// One block around a statement.
#[derive(Debug, Clone)]
struct Frame {
    target: Target,
    /// The keys from the top of the body to the block, which identify the
    /// block in the `self` graph.
    path: Vec<String>,
}

/// How many bindings a scope compares one by one. An index of so few takes
/// longer to maintain than the comparisons take.
const SCANNED: usize = 32;

/// The lexical bindings in scope, innermost last.
#[derive(Debug, Clone, Default)]
struct Scope {
    bindings: Vec<(String, Binding)>,
    /// The places of the bindings of each name, once there are more than
    /// [`SCANNED`].
    index: HashMap<String, Vec<usize>>,
}

impl Scope {
    /// Returns a mark that [`Scope::truncate`] returns to.
    fn len(&self) -> usize {
        self.bindings.len()
    }

    fn push(&mut self, binding: (String, Binding)) {
        self.bindings.push(binding);
        if self.bindings.len() <= SCANNED {
            return;
        }
        let known = match self.index.is_empty() {
            true => 0,
            false => self.bindings.len() - 1,
        };
        for (place, (name, _)) in self.bindings.iter().enumerate().skip(known) {
            self.index.entry(name.clone()).or_default().push(place);
        }
    }

    /// Removes the bindings pushed since `mark`.
    fn truncate(&mut self, mark: usize) {
        if mark <= SCANNED {
            self.index.clear();
            self.bindings.truncate(mark);
            return;
        }
        for (name, _) in self.bindings.drain(mark..).rev() {
            if let Some(places) = self.index.get_mut(&name) {
                places.pop();
                if places.is_empty() {
                    self.index.remove(&name);
                }
            }
        }
    }

    /// Returns the bindings of `name`, innermost first.
    fn all(&self, name: &str) -> impl Iterator<Item = Binding> {
        let scanned = match self.index.is_empty() {
            true => &self.bindings[..],
            false => &[],
        };
        let scanned = scanned.iter().rev();
        let scanned = scanned.filter(move |(found, _)| found == name);
        let places = self.index.get(name).into_iter().flatten().rev();
        let found = places.filter_map(|&place| self.bindings.get(place));
        found.chain(scanned).map(|(_, binding)| *binding)
    }

    /// Returns the innermost visible binding of `name`.
    fn lookup(&self, name: &str) -> Option<LocalId> {
        self.all(name).find_map(|binding| match binding {
            Binding::Local(id) => Some(id),
            Binding::Pending => None,
        })
    }

    /// Returns whether `name` is a binding of an enclosing `let ... in`
    /// expression that is not visible yet.
    fn is_pending(&self, name: &str) -> bool {
        self.all(name)
            .any(|binding| matches!(binding, Binding::Pending))
    }

    /// Returns the names in scope, each once and in order.
    fn names(&self) -> impl Iterator<Item = &str> {
        let names = self.bindings.iter().map(|(name, _)| name.as_str());
        names.collect::<BTreeSet<&str>>().into_iter()
    }
}

/// The context an expression is checked in.
#[derive(Debug, Clone)]
struct Cx {
    unit: UnitId,
    file: FileId,
    scope: Scope,
    self_mode: SelfMode,
    /// The declaration whose body is being checked, for the call graph.
    owner: Option<Node>,
    /// The `self` reads of the expression being checked.
    reads: Vec<SelfRead>,
    /// References to top-level `let` declarations of this file that start
    /// at or after this offset are forward references.
    limit: Option<usize>,
    /// Whether a map or struct literal checked next contributes per field,
    /// so that it may leave required fields out.
    partial: bool,
    /// The first read of an opaque field in the definition being checked.
    unchecked: Option<std::sync::Arc<model::Read>>,
    /// The return type of the innermost function or lambda whose declared
    /// return type `try` can return from.
    return_ty: Option<TypeId>,
}

impl Cx {
    fn new(unit: UnitId, file: FileId, self_mode: SelfMode, owner: Option<Node>) -> Self {
        Self {
            unit,
            file,
            scope: Scope::default(),
            self_mode,
            owner,
            reads: Vec::new(),
            limit: None,
            partial: false,
            unchecked: None,
            return_ty: None,
        }
    }

    fn lookup(&self, name: &str) -> Option<LocalId> {
        self.scope.lookup(name)
    }
}

/// How many diagnostics of one check, or of one document, may suggest a name.
pub(crate) const SUGGESTIONS: usize = 100;

/// The state of a checking run.
struct Checker<'p> {
    program: &'p Program,
    watch: &'p Watch<'p>,
    /// How many more diagnostics may suggest a name. Each suggestion scans
    /// every candidate, so a program with many misspellings stops getting
    /// them, and checking stays linear in its size.
    suggestions: std::cell::Cell<usize>,
    host: &'p Host,
    /// The profile the root is checked under.
    profile: crate::check::host::Profile,
    diagnostics: Vec<FileDiagnostic>,
    /// The edits proposed for the diagnostics.
    proposals: Vec<(FileId, Proposal)>,
    seen: BTreeSet<(Option<FileId>, &'static str, Span, String)>,
    types: Types,
    scopes: Vec<Arc<FileScope>>,
    prelude: FileScope,
    globals: Vec<Global>,
    units: Vec<Unit>,
    unit_keys: BTreeMap<(FileId, Option<StructId>), UnitId>,
    root: Option<StructId>,
    entries: Vec<UnitId>,
    implicit_parts: Vec<UnitId>,
    entry_tops: BTreeMap<FileId, u32>,
    next_top: u32,
    calls: CallGraph,
    let_order: Vec<types::GlobalId>,
    ref_targets: BTreeSet<StructId>,
    ref_uses: Vec<(FileId, Span, StructId)>,
    /// Every type name that resolved, with the node of its path and what it
    /// names, for tools.
    type_refs: Vec<(FileId, usize, decls::TypeItem)>,
    /// Every attribute path that ends at a field, with the node of its path
    /// and the field it sets, for tools.
    field_refs: Vec<(FileId, usize, model::FieldRef)>,
    /// The target maps of every struct, once the declared types are known.
    target_maps: Option<model::TargetMaps>,
    aliases: Vec<decls::Alias<'p>>,
    pending_predicates: Vec<decls::PendingPredicate<'p>>,
    predicate_args: Vec<decls::PredicateArgs<'p>>,
    /// Every `${name}` in a string whose name is a binding.
    dollar_names: Vec<DollarName>,
    /// Which bindings the program reads.
    lets: unread::Lets,
    /// The part file units created but not checked yet, with the file and
    /// the struct they are a body of. Checking them from a queue instead of
    /// at their `include` keeps long chains of part files off the stack.
    parts: Vec<(UnitId, FileId, StructId)>,
    /// The opaque fields the root asks for.
    opaque: opaque::Requested,
    /// The first opaque field that values of each struct and sum hold.
    holders: opaque::Holders,
    /// The host functions the imported host modules expose.
    host_fns: HostFns,
    /// Whether the program names a host function that is not deterministic.
    nondeterministic: bool,
    /// The operator of every `/` whose operands are both `Int`s, by file
    /// and the start of the operator.
    int_divisions: BTreeSet<(FileId, usize)>,
    /// The span of the argument of a host call whose signature the note of
    /// a diagnostic about it shows, with the note.
    signature_note: Option<(Span, String)>,
    /// The type parameters of the declaration being resolved.
    param_scope: Vec<(String, TypeId)>,
    /// The generic declarations whose fields are being resolved, with their
    /// own type arguments, for the self-reference rule.
    decl_stack: Vec<(decls::DeclKey, Vec<TypeId>)>,
    /// How many aliases are being resolved, whose own parameters make a
    /// self-reference by another declaration legal.
    alias_depth: usize,
    /// The generic struct instantiations whose fields are not filled yet.
    struct_pending: Vec<StructId>,
    /// The generic sum instantiations whose variants are not filled yet.
    sum_pending: Vec<SumId>,
    /// What [`Checker::unrefined`] made of each closed type.
    unrefined: BTreeMap<TypeId, TypeId>,
}

impl<'p> Checker<'p> {
    /// Returns a suggestion of the candidates closest to `name`,
    /// while the check has suggestions left.
    fn did_you_mean<'a>(
        &self,
        name: &str,
        candidates: impl IntoIterator<Item = &'a str>,
    ) -> Option<Suggestion> {
        self.take_suggestion()?;
        Suggestion::closest(name, candidates)
    }

    /// Uses up one of the suggestions of the check, or returns `None` when
    /// none is left.
    fn take_suggestion(&self) -> Option<()> {
        self.suggestions.set(self.suggestions.get().checked_sub(1)?);
        Some(())
    }

    /// Returns whether the check has suggestions left, so that a caller
    /// can skip gathering candidates.
    fn may_suggest(&self) -> bool {
        self.suggestions.get() > 0
    }

    fn new(
        program: &'p Program,
        host: &'p Host,
        profile: crate::check::host::Profile,
        watch: &'p Watch<'p>,
    ) -> Self {
        Self {
            program,
            watch,
            suggestions: std::cell::Cell::new(SUGGESTIONS),
            host,
            profile,
            diagnostics: Vec::new(),
            proposals: Vec::new(),
            seen: BTreeSet::new(),
            types: Types::new(),
            scopes: (0..program.files.len()).map(|_| Arc::default()).collect(),
            prelude: FileScope::default(),
            globals: Vec::new(),
            units: Vec::new(),
            unit_keys: BTreeMap::new(),
            root: None,
            entries: Vec::new(),
            implicit_parts: Vec::new(),
            entry_tops: BTreeMap::new(),
            next_top: 0,
            calls: CallGraph::default(),
            let_order: Vec::new(),
            ref_targets: BTreeSet::new(),
            ref_uses: Vec::new(),
            type_refs: Vec::new(),
            field_refs: Vec::new(),
            target_maps: None,
            aliases: Vec::new(),
            pending_predicates: Vec::new(),
            predicate_args: Vec::new(),
            dollar_names: Vec::new(),
            lets: unread::Lets::new(&program.files),
            parts: Vec::new(),
            opaque: BTreeMap::new(),
            holders: (Vec::new(), Vec::new()),
            host_fns: HostFns::default(),
            nondeterministic: false,
            int_divisions: BTreeSet::new(),
            signature_note: None,
            param_scope: Vec::new(),
            decl_stack: Vec::new(),
            alias_depth: 0,
            struct_pending: Vec::new(),
            sum_pending: Vec::new(),
            unrefined: BTreeMap::new(),
        }
    }

    /// Runs every pass over the program. Once the watch stops the check, the
    /// passes that are left do not run, because what they rely on may be
    /// missing.
    fn run(&mut self, spec: &RootSpec, check_extra: impl FnOnce(&mut Self)) {
        let declarations: [&dyn Fn(&mut Self); 11] = [
            &Self::declare,
            &Self::check_interface_forms,
            &Self::declare_opaque_types,
            &Self::declare_interface_opaques,
            &|checker| checker.find_opaque_structs(&spec.opaque),
            &Self::resolve_declarations,
            &Self::declare_host_functions,
            &Self::check_opaque_fields,
            &|checker| checker.find_root(spec.root_struct.as_deref()),
            &Self::check_structure,
            &Self::check_declaration_bodies,
        ];
        for pass in declarations {
            pass(self);
            if self.watch.stopped_now() {
                return;
            }
        }
        if let Some(root) = self.root {
            for &file in &self.program.implicit_parts {
                let unit = self.part_unit(file, root);
                self.implicit_parts.push(unit);
            }
            for &file in &self.program.entries {
                let unit = self.entry_body(file, root);
                self.entries.push(unit);
            }
        }
        check_extra(self);
        while !self.parts.is_empty() || !self.predicate_args.is_empty() {
            self.check_parts();
            self.check_predicate_args();
            if self.watch.stopped() {
                return;
            }
        }
        if self.watch.stopped_now() {
            return;
        }
        self.check_totality();
        self.report_dollar_names();
    }

    /// Checks the argument inside the generated priority marker as a complete
    /// value, without evaluating contributions to any enclosing document.
    fn check_rendered_argument(
        &mut self,
        file: FileId,
        path: &crate::AttrPath,
    ) -> Option<(UnitId, usize, TypeId)> {
        use crate::ast::{Expr, Item, Stmt};
        let Item::Stmt(Stmt::Attr(attr)) = self.program.file(file).parsed.file().items().next()?
        else {
            return None;
        };
        let Expr::Call(call) = attr.value()? else {
            return None;
        };
        let expr = call.args()?.args().next()?.value()?;
        let root_ty = self.types.intern(types::Type::Struct(self.root?));
        let (ty, _) = self.types.attribute_type(root_ty, path)?;
        let unit = self.file_unit(file);
        let mut cx = Cx::new(
            unit,
            file,
            SelfMode::Forbidden("a rendered expression"),
            None,
        );
        self.expr(&mut cx, expr, Some(ty));
        Some((unit, expr.syntax().index(), ty))
    }

    /// Returns the structs that the target of each implicit reference
    /// names: the structs of that name, and the structs that aliases of
    /// that name stand for.
    fn implicit_targets(&self) -> Vec<Vec<StructId>> {
        self.host
            .implicit_refs
            .iter()
            .map(|implicit| {
                let mut found: Vec<StructId> = (0..self.types.structs.len())
                    .map(StructId::new)
                    .filter(|&s| *self.types.structure(s).name == *implicit.target)
                    .collect();
                for (i, alias) in self.aliases.iter().enumerate() {
                    if alias.name == implicit.target
                        && let decls::TypeItem::Struct(s) =
                            self.expand_alias(decls::TypeItem::Alias(types::AliasId::new(i)))
                    {
                        found.push(s);
                    }
                }
                found.sort_unstable();
                found.dedup();
                found
            })
            .collect()
    }

    /// Returns the diagnostics, and what the evaluator needs. Nothing
    /// evaluates a program whose diagnostics hold an error, so the parts
    /// are returned in every case.
    fn finish(mut self) -> (Vec<FileDiagnostic>, Parts) {
        self.diagnostics
            .sort_by_key(|d| (d.file, d.diagnostic.span.start, d.diagnostic.span.end));
        let implicit_targets = self.implicit_targets();
        let alias_names = self.aliases.iter().map(|a| a.name.clone()).collect();
        let aliases = self
            .aliases
            .iter()
            .map(|alias| AliasDef {
                name: alias.name.clone(),
                file: alias.file,
                span: alias.span,
                ty: match alias.state {
                    AliasState::Done(ty) => Some(ty),
                    _ => None,
                },
                doc: alias.doc.clone(),
            })
            .collect();
        let parts = Parts {
            proposals: self.proposals,
            types: self.types,
            globals: self.globals,
            units: self.units,
            root: self.root,
            entries: self.entries,
            implicit_parts: self.implicit_parts,
            let_order: self.let_order,
            calls: self.calls,
            implicit_targets,
            alias_names,
            ref_targets: self.ref_targets,
            target_maps: self.target_maps.unwrap_or_default(),
            host_fns: self.host_fns,
            nondeterministic: self.nondeterministic,
            int_divisions: self.int_divisions,
            aliases,
            type_refs: self.type_refs,
            field_refs: self.field_refs,
            scopes: self.scopes,
            prelude: self.prelude,
        };
        (self.diagnostics, parts)
    }

    fn report(&mut self, file: Option<FileId>, diagnostic: Diagnostic) {
        let key = (
            file.map(|file| self.first_role(file)),
            diagnostic.code,
            diagnostic.span,
            diagnostic.message.clone(),
        );
        if self.seen.insert(key) {
            self.diagnostics.push(FileDiagnostic { file, diagnostic });
        }
    }

    /// Returns the first loaded file with the text of `file`, which is
    /// another one when a file is both imported and an entry or a part.
    fn first_role(&self, file: FileId) -> FileId {
        let loaded = self.program.file(file);
        let origin = &loaded.origin;
        if matches!(origin, Origin::Host(_)) || loaded.role == Role::Expression {
            return file;
        }
        self.program
            .files
            .iter()
            .position(|other| other.origin == *origin)
            .map_or(file, FileId::new)
    }

    fn error(&mut self, file: FileId, diagnostic: Diagnostic) {
        self.report(Some(file), diagnostic);
    }

    /// Returns the imports that lead from an entry file to `file`, outermost
    /// first: the file that imports the next one and the span of its import.
    /// A file that no entry reaches has no chain.
    pub(super) fn import_chain(&self, file: FileId) -> Vec<(FileId, Span)> {
        let mut parents: BTreeMap<FileId, (FileId, Span)> = BTreeMap::new();
        let mut seen: BTreeSet<FileId> = self.program.entries.iter().copied().collect();
        let mut queue: std::collections::VecDeque<FileId> =
            self.program.entries.iter().copied().collect();
        while let Some(current) = queue.pop_front() {
            for link in &self.program.file(current).imports {
                let Some(target) = link.target else {
                    continue;
                };
                if seen.insert(target) {
                    parents.insert(target, (current, link.alias_span));
                    queue.push_back(target);
                }
            }
        }
        let mut chain = Vec::new();
        let mut current = file;
        while let Some(&(parent, span)) = parents.get(&current) {
            chain.push((parent, span));
            current = parent;
        }
        chain.reverse();
        chain
    }

    fn fact(&mut self, cx: &Cx, node: SyntaxNode<'_>, fact: Fact) {
        if matches!(fact, Fact::Unchecked(_) | Fact::Opaque(_)) {
            self.lets.skip(cx.file);
        }
        if let Some(unit) = self.units.get_mut(cx.unit.index()) {
            unit.facts.set(node.index(), fact);
        }
    }

    /// Returns the unit of a file that is not a part file, creating it on
    /// first use.
    fn file_unit(&mut self, file: FileId) -> UnitId {
        self.unit(file, None).0
    }

    /// Returns the unit of `file` in the context `target`, and whether it
    /// was just created.
    fn unit(&mut self, file: FileId, target: Option<StructId>) -> (UnitId, bool) {
        if let Some(&unit) = self.unit_keys.get(&(file, target)) {
            return (unit, false);
        }
        let unit = UnitId::new(self.units.len());
        let count = self.program.file(file).parsed.tree.node_count();
        self.units.push(Unit {
            file,
            target,
            facts: facts::Facts::new(count),
            locals: Vec::new(),
        });
        self.unit_keys.insert((file, target), unit);
        (unit, true)
    }

    fn new_top(&mut self) -> u32 {
        self.next_top += 1;
        self.next_top
    }

    fn role(&self, file: FileId) -> Role {
        self.program.file(file).role
    }
}
