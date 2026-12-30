//! The interface between the checker and the program that embeds it.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};

use super::load::MAX_SOURCE_LEN;
use crate::edition::Edition;
use crate::host_builder::Registry;
use crate::value::Value;

/// Reads source files for the checker.
///
/// The library never touches the filesystem itself. Every source file it
/// checks, other than the sources a [`Host`] passes in directly, comes from
/// a loader. A loader that reads from disk is expected to resolve symbolic
/// links and to refuse files whose real path leaves the import root.
pub trait Loader {
    // A loader that wraps another one, such as `ReportingLoader` of
    // `stav-caps`, has to forward every method, also one with a default.

    /// Returns the source of the module `std/<name>`, or `None` if the host
    /// has no such module.
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>>;

    /// Reads the source of `std/<name>`, preserving the reason a read failed.
    /// The default uses the host's existing standard module catalog.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError::NotFound`] for an absent module. File-backed
    /// loaders can also report why a selected file cannot supply source.
    fn read_std_module(&self, name: &str) -> Result<Cow<'static, str>, LoadError> {
        self.std_module(name).ok_or(LoadError::NotFound)
    }

    /// Reads the file `rel` inside the import root `root`.
    ///
    /// # Errors
    ///
    /// Returns a [`LoadError`] when the file does not exist, is not a
    /// regular file, leaves the import root once symbolic links are
    /// resolved, or cannot be read.
    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError>;

    /// Reads the file `rel` inside the import root `root` when it has at
    /// most `max_len` bytes. The checker reads every file of a program with
    /// it and gives it the limit of the host, [`Host::max_source_len`].
    ///
    /// The default reads the whole file with [`Loader::read`] and then
    /// refuses a text that is too large. A loader that reads from disk should
    /// override it, so that a large file never fills the memory. One that
    /// wraps another loader should forward it, because a limit of the other
    /// loader's [`Loader::read`] would hold otherwise.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError::TooLarge`] for a file of more than `max_len`
    /// bytes, or any other error of [`Loader::read`]. The default returns
    /// [`LoadError::Other`] when [`Loader::read`] itself finds the file too
    /// large, because it does not know that limit.
    fn read_within(
        &self,
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        within(self.read(root, rel), max_len)
    }

    /// Reads the source of `std/<name>` when it has at most `max_len` bytes,
    /// as [`Loader::read_within`] reads a file. The default uses
    /// [`Loader::read_std_module`].
    ///
    /// # Errors
    ///
    /// Returns [`LoadError::TooLarge`] for a module of more than `max_len`
    /// bytes, or any other error of [`Loader::read_std_module`].
    fn read_std_module_within(
        &self,
        name: &str,
        max_len: usize,
    ) -> Result<Cow<'static, str>, LoadError> {
        within(self.read_std_module(name), max_len)
    }

    /// Reads program text for a host interface's `values-from ... labels` directive.
    /// The default checks the literal filename. Loaders that resolve filesystem
    /// aliases must check the selected entry's stored name before serving its text.
    ///
    /// # Errors
    ///
    /// Returns a load error for a current or legacy package manifest or lock, or when
    /// [`Loader::read`] cannot read the source.
    fn read_label_source(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        let selected = Path::new(rel.as_str());
        if let Some((kind, current)) = crate::packages::reserved_document(selected) {
            let reason = if selected.ends_with(current) {
                format!("a package {kind} cannot be loaded as program source")
            } else {
                format!(
                    "{}. Choose a program source file",
                    crate::packages::legacy_advice(selected)
                )
            };
            return Err(LoadError::Other(reason));
        }
        self.read(root, rel)
    }

    /// Reads what [`Loader::read_label_source`] reads when it has at most
    /// `max_len` bytes, as [`Loader::read_within`] reads a file. The default
    /// uses [`Loader::read_label_source`].
    ///
    /// # Errors
    ///
    /// Returns [`LoadError::TooLarge`] for a file of more than `max_len`
    /// bytes, or any other error of [`Loader::read_label_source`].
    fn read_label_source_within(
        &self,
        root: &ImportRoot,
        rel: &RelPath,
        max_len: usize,
    ) -> Result<String, LoadError> {
        within(self.read_label_source(root, rel), max_len)
    }

    /// Tells the loader that the checker is about to read the file `path` of
    /// a package, which [`Packages`](crate::Packages) supplies and no loader reads. The file
    /// need not exist. The default does nothing. A host that watches the
    /// files of a program can keep the path.
    fn before_package_file(&self, path: &Path) {
        let _ = path;
    }

    /// Returns whether `rel` names a regular file inside `root` for a
    /// host interface's `paths` pattern. The default probes with [`Loader::read`].
    /// Disk loaders can match a package manifest without serving it as source.
    fn is_file(&self, root: &ImportRoot, rel: &RelPath) -> bool {
        self.read(root, rel).is_ok()
    }

    /// Returns the names of the standard modules the loader serves, which
    /// [`Host::interface`] writes into an interface. The default lists
    /// none.
    fn std_names(&self) -> Vec<String> {
        Vec::new()
    }

    /// Returns the names of the entries of the directory `dir` inside the
    /// import root `root`, or of the import root itself when `dir` is
    /// `None`, in any order. A loader that reads from disk applies the
    /// rules of [`Loader::read`]: the real path of the directory must stay
    /// inside the import root. A reader of a host interface lists
    /// directories for a `#! values-from` directive with a `paths` source.
    ///
    /// # Errors
    ///
    /// Returns a [`LoadError`] when the directory does not exist, is no
    /// directory, leaves the import root or cannot be listed. The default
    /// lists nothing and returns [`LoadError::Other`].
    fn list(&self, root: &ImportRoot, dir: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        let _ = (root, dir);
        Err(LoadError::Other(
            "this loader cannot list directories".to_owned(),
        ))
    }
}

/// The reason of [`LoadError::Other`] for a file that a loader refuses by a
/// limit of its own. The checker reports it as `E0706`.
pub(crate) const LOADER_LIMIT: &str = "it is larger than the loader accepts";

/// Holds a text that was read without a limit to `max_len` bytes.
fn within<T: AsRef<str>>(read: Result<T, LoadError>, max_len: usize) -> Result<T, LoadError> {
    match read {
        Ok(text) if text.as_ref().len() > max_len => Err(LoadError::TooLarge),
        Err(LoadError::TooLarge) => Err(LoadError::Other(LOADER_LIMIT.to_owned())),
        read => read,
    }
}

/// The largest limit in bytes that a host can have, whatever it sets in
/// [`Host::max_source_len`]. It is 1 GiB at most, so that every index into
/// the text, the tokens and the syntax tree of one file fits 32 bits.
///
/// It is also at most a sixteenth of the largest allocation. A written byte
/// takes up to six when it is escaped, and a growing string doubles its
/// capacity, so no text that is written reaches that bound.
pub const MAX_SOURCE_LIMIT: usize = {
    let space = isize::MAX as usize / 16;
    if space > 1 << 30 { 1 << 30 } else { space }
};

/// Returns the limit in force for the `max_source_len` of a host.
pub(crate) fn source_limit(max_source_len: usize) -> usize {
    max_source_len.min(MAX_SOURCE_LIMIT)
}

/// Why a [`Loader`] could not read a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// No file exists at the path.
    NotFound,
    /// The path names something other than a regular file.
    NotAFile,
    /// The real path of the file, with symbolic links resolved, leaves the
    /// import root.
    OutsideRoot,
    /// The file is larger than the reader accepts.
    TooLarge,
    /// The file could not be read for another reason, described here.
    Other(String),
}

/// A directory that the files of a root may reference.
///
/// Imports, part files and path literals of a file cannot leave the import
/// root the file belongs to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ImportRoot {
    path: PathBuf,
}

impl ImportRoot {
    /// Returns an import root for the directory `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the directory of the import root.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// A normalized path inside an import root, such as `lib/net.stav`.
///
/// It consists of one or more `/`-separated components, none of which is
/// empty, `.` or `..`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RelPath(String);

impl RelPath {
    /// Returns the path for the components of `path`, normalizing `.` and
    /// `..` lexically. Returns `None` if the path is absolute, not UTF-8,
    /// empty, or leaves its starting directory.
    pub fn new(path: impl AsRef<Path>) -> Option<Self> {
        let mut parts: Vec<&str> = Vec::new();
        for component in path.as_ref().components() {
            match component {
                Component::Normal(part) => parts.push(part.to_str()?),
                Component::CurDir => {}
                Component::ParentDir => {
                    parts.pop()?;
                }
                Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        Self::from_parts(parts)
    }

    /// Returns the path with the components `parts`, or `None` when there
    /// are none or one is empty, `.`, `..` or contains a `/`.
    pub(crate) fn from_parts<'a>(parts: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let parts: Vec<&str> = parts.into_iter().collect();
        let valid = |part: &&str| !matches!(*part, "" | "." | "..") && !part.contains('/');
        (!parts.is_empty() && parts.iter().all(valid)).then(|| Self(parts.join("/")))
    }

    /// Returns the path as text, with `/` between components.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns the path as a relative [`Path`].
    pub fn to_path(&self) -> PathBuf {
        self.0.split('/').collect()
    }

    /// Returns the components of the directory that contains the file.
    pub(crate) fn dir(&self) -> Vec<&str> {
        let mut parts: Vec<&str> = self.0.split('/').collect();
        parts.pop();
        parts
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A source text the host passes in directly, such as a prelude file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// The name the file has in diagnostics, for example `prelude/system.stav`.
    pub name: String,
    /// The source text.
    pub text: String,
}

impl Source {
    /// Returns a source with the given name and text.
    pub fn new(name: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            text: text.into(),
        }
    }
}

/// A domain type whose values the host validates after evaluation, such as
/// a package reference.
///
/// Where a symbol type is expected, an identifier is a literal of that type.
/// Symbol words and string literals are literals of it when the host allows
/// them. The constructor converts any string value.
#[derive(Debug, Clone)]
pub struct SymbolType {
    /// The type name, which starts with an uppercase letter.
    pub name: String,
    /// Whether symbol words such as `name@1.2:static` are literals of the
    /// type.
    pub words: bool,
    /// Whether string literals are literals of the type.
    pub strings: bool,
    /// The name of the built-in function that converts a `Str` into a value
    /// of the type, for example `pkg`.
    pub constructor: String,
    /// Checks the text of a literal when it is evaluated, and returns its
    /// canonical text or a message that says what is wrong.
    pub parse: fn(&str) -> Result<String, String>,
    /// The values that completion offers where the type is expected, such
    /// as the packages a repository has. They are suggestions only: `parse`
    /// still decides what is valid. An interface writes them, so a value
    /// must not contain whitespace.
    pub values: Vec<String>,
    /// Whether `values` lists every valid value of the type, `false` by
    /// default. When set, a literal whose text is not among `values` is
    /// `E0450` when the program is checked, and any other value is `E0613`
    /// when it is evaluated, before `parse` runs.
    pub complete: bool,
    /// Where an interface reader finds `values`, instead of a copy of them
    /// in the interface, `None` by default. The host itself supplies
    /// `values` as always: this only tells [`Host::interface`] to write
    /// the place rather than the list, so that the interface does not
    /// change when the place gains a value. A reader collects the values
    /// from the place every time it reads the interface with
    /// [`Host::from_interface_at`].
    pub values_from: Option<ValueSource>,
}

/// Where the values of a symbol type live, for a tool that reads a host
/// interface.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValueSource {
    /// The labels of the top-level blocks of kind `kind` in the file
    /// `file`, such as the ids of `maintainer <id> { ... }` blocks. A label
    /// written as a word or as a plain string counts, and an interpolated
    /// one does not.
    Labels {
        /// The file, relative to the interface file, with `/` between
        /// components. It must not contain whitespace.
        file: String,
        /// The block kind, which must not contain whitespace.
        kind: String,
    },
    /// The names that the one `*` of `pattern` matches among the paths
    /// that exist, such as the directories of `../packages/*/package.stav`
    /// that hold a `package.stav`. The `*` is a whole component of the
    /// path, and no other component holds one. Names that start with `.`
    /// are left out.
    Paths {
        /// The pattern, relative to the interface file, with `/` between
        /// components. It must not contain whitespace.
        pattern: String,
    },
}

/// A module whose source the host supplies for one evaluation, imported as
/// `"<namespace>/<module>"`.
///
/// Its top-level `let` declarations with a type annotation are inputs:
/// [`Checked::eval_with`](crate::Checked::eval_with) can give them other
/// values in every evaluation without checking the program again. Its entry
/// in [`Checked::inputs`](crate::Checked::inputs) is composed of the module's
/// version, the signatures of the functions a [`HostBuilder`] registered for
/// it and its source; a plain `HostModule` as built here has no version and
/// no functions.
///
/// [`HostBuilder`]: crate::HostBuilder
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostModule {
    /// The import path, a namespace and a module name such as `ns/target`.
    pub path: String,
    /// The source text, which may contain declarations only.
    pub source: String,
}

/// Labels that a host lets references to a struct name, in addition to
/// the labels of the struct's target map.
///
/// The host derives them from the merged value of the root, for example a
/// group for every user that has no explicit group. The function must be
/// deterministic and total. It runs after merging and before references
/// are checked, and cannot change the value.
#[derive(Debug, Clone)]
pub struct ImplicitRefs {
    /// The name of the struct the labels are targets for, for example
    /// `Group`, or `Group<Int>` for an instance of a generic struct.
    pub target: String,
    /// Returns the labels from the evaluated root. Its visible fields use
    /// their output keys, and hidden fields are absent.
    pub labels: fn(&Value) -> Vec<String>,
}

/// Everything a host program contributes to the checking of a root.
pub struct Host {
    /// Files whose declarations are in scope, unqualified, in every file.
    pub prelude: Vec<Source>,
    /// Part files included at the start of the root body, before every entry
    /// file.
    pub implicit_parts: Vec<Source>,
    /// The domain types the host validates after evaluation.
    pub symbols: Vec<SymbolType>,
    /// The modules the host supplies for this evaluation.
    pub host_modules: Vec<HostModule>,
    /// Labels that references may name although no block declares them.
    pub implicit_refs: Vec<ImplicitRefs>,
    /// The largest source file the host accepts, in bytes. A larger one is
    /// `E0706`. It is [`MAX_SOURCE_LEN`] unless the host sets it.
    ///
    /// The limit guards the memory of the application against a file from
    /// somebody else, so an application that owns its data may raise it. It
    /// covers the sources that the host passes in and every file that the
    /// loader reads, and [`Checked::render_stav`](crate::Checked::render_stav)
    /// and its siblings write no larger file. The files of packages keep the
    /// limit of [`MAX_SOURCE_LEN`], because others write them. A host from an
    /// interface accepts a prelude, an implicit part and a module of
    /// [`MAX_SOURCE_LEN`] even when its own limit is lower.
    ///
    /// A check takes more time as well as more memory for a larger file. No
    /// value raises the limit above [`MAX_SOURCE_LIMIT`].
    ///
    /// The limit counts the text of one file. An evaluation has [`Limits`] of
    /// its own, which an application with large files may have to raise too.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec};
    ///
    /// let source = "struct Root { name: Str }\nname = \"web\"\n";
    /// let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// host.max_source_len = 16 * 1024 * 1024;
    /// assert!(stav::check(&host, &root).is_ok());
    /// host.max_source_len = 16;
    /// let errors = stav::check(&host, &root).unwrap_err();
    /// assert!(errors.to_string().contains("`app/main.stav` is larger than 16 bytes"));
    /// ```
    ///
    /// [`Limits`]: crate::Limits
    pub max_source_len: usize,
    /// Reads every other source file.
    pub loader: Box<dyn Loader>,
    /// The names of the implicit parts whose text comes from data.
    pub(crate) data_parts: BTreeSet<String>,
    /// The functions and types the host registered through a builder.
    pub(crate) registry: std::sync::Arc<Registry>,
}

impl Host {
    /// Returns a host without prelude, implicit parts, symbol types, host
    /// modules or implicit reference targets, which reads files through
    /// `loader`.
    pub fn new(loader: impl Loader + 'static) -> Self {
        Self {
            prelude: Vec::new(),
            implicit_parts: Vec::new(),
            symbols: Vec::new(),
            host_modules: Vec::new(),
            implicit_refs: Vec::new(),
            max_source_len: MAX_SOURCE_LEN,
            loader: Box::new(loader),
            data_parts: BTreeSet::new(),
            registry: Default::default(),
        }
    }

    /// Adds `part` to [`Host::implicit_parts`] and marks it as a part whose
    /// text comes from data, such as the settings of one machine, rather
    /// than from the code of the application.
    ///
    /// An evaluation treats it as any other implicit part. An interface
    /// must not change with such data, so [`Host::interface`] writes only
    /// the name of the part, and [`Checked::validate`] assumes that the
    /// part may set anything.
    ///
    /// The mark belongs to the name of the part, not to its text. After a
    /// change of the name in [`Host::implicit_parts`], or a removal of the
    /// part, [`Host::interface`] fails, because it can no longer tell which
    /// text to leave out.
    ///
    /// The interface does not hold the imports of the part either. When this
    /// part is the only source that imports a module, a function whose
    /// signature names a type of that module is not available to a file that
    /// is checked against the interface, unless the file imports the module
    /// itself.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, MemoryLoader, RootSpec, Source};
    ///
    /// let mut host = Host::new(MemoryLoader::new());
    /// host.prelude.push(Source::new("schema.stav", "struct Config { name: Str }\n"));
    /// host.push_data_part(Source::new("machine", "name = \"n1\"\n"));
    /// let interface = host.interface(&RootSpec::new("Config", vec![], vec![])).unwrap();
    /// assert!(interface.ends_with("\n#! part machine\n"));
    /// ```
    ///
    /// [`Checked::validate`]: crate::Checked::validate
    pub fn push_data_part(&mut self, part: Source) {
        self.data_parts.insert(part.name.clone());
        self.implicit_parts.push(part);
    }
}

impl fmt::Debug for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Host")
            .field("prelude", &self.prelude)
            .field("implicit_parts", &self.implicit_parts)
            .field("data_parts", &self.data_parts)
            .field("symbols", &self.symbols)
            .field("host_modules", &self.host_modules)
            .field("implicit_refs", &self.implicit_refs)
            .field("max_source_len", &self.max_source_len)
            .field("functions", &self.registry.functions.len())
            .field("types", &self.registry.types.len())
            .finish_non_exhaustive()
    }
}

/// The profile a root is checked under.
///
/// A `config` root is total by construction: the checker refuses recursion,
/// so evaluation always terminates within the limits. A `script` root allows
/// recursion between named functions, and its termination relies on the step
/// and depth limits alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Profile {
    /// The default: recursion between functions is refused.
    #[default]
    Config,
    /// Recursion between named functions is allowed.
    Script,
}

/// What to check: the root struct, the entry files, the import roots and
/// the opaque fields.
///
/// A host builds one with [`RootSpec::new`] and may then assign its public
/// fields. Later versions may add fields with defaults, so a `RootSpec`
/// cannot be built with a struct literal.
///
/// # Examples
///
/// ```
/// use stav::{ImportRoot, RootSpec};
///
/// let mut root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
/// root.entries.push("app/local.stav".into());
/// assert_eq!(root.root_struct.as_deref(), Some("Root"));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RootSpec {
    /// The name of the root struct, declared in the prelude or in an entry
    /// file. `None` makes a library root, whose entries are modules and
    /// which has no value: see [`RootSpec::library`].
    pub root_struct: Option<String>,
    /// The entry files, in evaluation order: bodies of the root struct, or
    /// modules when there is no root struct. Each must lie inside one of the
    /// import roots.
    pub entries: Vec<PathBuf>,
    /// The paths to show in diagnostics for entries selected under another
    /// spelling, keyed by their path in `entries`. Loading and import
    /// resolution always use the entry path.
    pub entry_display_paths: BTreeMap<PathBuf, PathBuf>,
    /// The directories that files of the root may reference.
    pub import_roots: Vec<ImportRoot>,
    /// The fields whose types the check leaves open, empty by default.
    ///
    /// What the root writes for an opaque field is parsed but not checked,
    /// and so is every definition that reads one: a right-hand side, a
    /// `let` value, a function body, a field default, or the head of an
    /// `if`, `for` or `include` statement or the interpolated label of a
    /// block. Building a value of a struct that holds an opaque field
    /// counts as a read. Evaluation stops with `E0619` when it needs an
    /// opaque field or reaches code that reads one, so a host evaluates
    /// such a root with [`Checked::eval_selected`](crate::Checked::eval_selected),
    /// for attributes that do not depend on the opaque fields. A field that
    /// does not exist fails the check with `E0302`.
    pub opaque: Vec<FieldName>,
    /// The profile the root is checked under, [`Profile::Config`] by
    /// default.
    pub profile: Profile,
    /// The packages the root's files may import through `pkg/<name>`, read
    /// from the lock by [`Packages::from_lock`]. `None` by default, which
    /// makes every `pkg/` import `E0704`.
    ///
    /// [`Packages::from_lock`]: crate::Packages::from_lock
    pub packages: Option<crate::Packages>,
    /// Whether two statements of one body may not set the same attribute
    /// path, `false` by default. When set, such a repeat is `E0310`, in
    /// every file of the root. Contributions of different bodies and files
    /// merge as usual either way.
    pub unique_attributes: bool,
    /// The editions that the files of the root may declare, every edition
    /// that this release reads by default.
    ///
    /// The bounds apply to the entries, the files that they import and
    /// include, and the files of packages. A file of an edition outside
    /// them is `E0732`. The host's own sources are not bounded: the
    /// prelude, the implicit parts, the host modules and the standard
    /// modules. A range that holds no edition refuses every file of the
    /// root.
    ///
    /// ```
    /// use stav::{Edition, ImportRoot, RootSpec};
    ///
    /// let mut root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// assert_eq!(root.editions, Edition::FIRST..=Edition::LATEST);
    /// root.editions = Edition::FIRST..=Edition::FIRST;
    /// ```
    pub editions: RangeInclusive<Edition>,
}

impl RootSpec {
    /// Returns a root whose entry files `entries` are bodies of the struct
    /// named `root_struct`, and whose files may reference the directories
    /// `import_roots`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::PathBuf;
    ///
    /// use stav::{ImportRoot, RootSpec};
    ///
    /// let root = RootSpec::new(
    ///     "Config",
    ///     vec![PathBuf::from("etc/app.stav")],
    ///     vec![ImportRoot::new("etc")],
    /// );
    /// assert_eq!(root.root_struct.as_deref(), Some("Config"));
    /// assert_eq!(root.entries, [PathBuf::from("etc/app.stav")]);
    /// assert!(root.opaque.is_empty());
    /// ```
    pub fn new(
        root_struct: impl Into<String>,
        entries: Vec<PathBuf>,
        import_roots: Vec<ImportRoot>,
    ) -> Self {
        Self {
            root_struct: Some(root_struct.into()),
            entries,
            entry_display_paths: BTreeMap::new(),
            import_roots,
            opaque: Vec::new(),
            profile: Profile::Config,
            packages: None,
            unique_attributes: false,
            editions: Edition::FIRST..=crate::edition::newest(),
        }
    }

    /// Returns a library root: a program whose entry files are modules with
    /// declarations, top-level `let` bindings and imports, and which has no
    /// root struct. A library root is called through
    /// [`Program`](crate::Program) and has no configuration value, so
    /// [`Checked::eval`](crate::Checked::eval) refuses it with `E0710`.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::path::PathBuf;
    ///
    /// use stav::{ImportRoot, RootSpec};
    ///
    /// let root = RootSpec::library(
    ///     vec![PathBuf::from("etc/rules.stav")],
    ///     vec![ImportRoot::new("etc")],
    /// );
    /// assert_eq!(root.root_struct, None);
    /// ```
    pub fn library(entries: Vec<PathBuf>, import_roots: Vec<ImportRoot>) -> Self {
        Self {
            root_struct: None,
            entries,
            entry_display_paths: BTreeMap::new(),
            import_roots,
            opaque: Vec::new(),
            profile: Profile::Config,
            packages: None,
            unique_attributes: false,
            editions: Edition::FIRST..=crate::edition::newest(),
        }
    }
}

/// A field of a struct, named by the struct and the field, such as
/// `System.package`.
///
/// The struct is found as the root struct is, among the structs of the
/// prelude and the entry files.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FieldName {
    structure: String,
    field: String,
}

impl FieldName {
    /// Returns the name of the field `field` of the struct `structure`.
    pub fn new(structure: impl Into<String>, field: impl Into<String>) -> Self {
        Self {
            structure: structure.into(),
            field: field.into(),
        }
    }

    /// Returns the name of the struct.
    pub fn structure(&self) -> &str {
        &self.structure
    }

    /// Returns the name of the field.
    pub fn field(&self) -> &str {
        &self.field
    }
}

impl fmt::Display for FieldName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.structure, self.field)
    }
}

/// A [`Loader`] that serves files and standard modules from memory.
///
/// It suits tests and hosts that embed their sources. Files are keyed by
/// the path of their import root joined with their relative path.
///
/// # Examples
///
/// ```
/// use stav::{Host, ImportRoot, MemoryLoader, RootSpec};
///
/// let loader = MemoryLoader::new()
///     .with_file("app/main.stav", "struct Root { port: Int = 80 }\nport = 8080\n");
/// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
/// let checked = stav::check(&Host::new(loader), &root);
/// assert!(checked.is_ok());
/// ```
#[derive(Debug, Clone, Default)]
pub struct MemoryLoader {
    files: BTreeMap<PathBuf, String>,
    std: BTreeMap<String, String>,
}

impl MemoryLoader {
    /// Returns a loader without files.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the loader with a file at `path`, replacing any file at the
    /// same path.
    pub fn with_file(mut self, path: impl Into<PathBuf>, text: impl Into<String>) -> Self {
        self.files.insert(path.into(), text.into());
        self
    }

    /// Returns the loader with the module `std/<name>`.
    pub fn with_std(mut self, name: impl Into<String>, text: impl Into<String>) -> Self {
        self.std.insert(name.into(), text.into());
        self
    }
}

impl Loader for MemoryLoader {
    fn std_module(&self, name: &str) -> Option<Cow<'static, str>> {
        self.std.get(name).map(|text| Cow::Owned(text.clone()))
    }

    fn read(&self, root: &ImportRoot, rel: &RelPath) -> Result<String, LoadError> {
        self.files
            .get(&root.path().join(rel.to_path()))
            .cloned()
            .ok_or(LoadError::NotFound)
    }

    fn list(&self, root: &ImportRoot, dir: Option<&RelPath>) -> Result<Vec<String>, LoadError> {
        let base = match dir {
            Some(dir) => root.path().join(dir.to_path()),
            None => root.path().to_path_buf(),
        };
        if self.files.contains_key(&base) {
            return Err(LoadError::Other("not a directory".to_owned()));
        }
        let names: BTreeSet<String> = self
            .files
            .keys()
            .filter_map(|path| path.strip_prefix(&base).ok()?.components().next())
            .filter_map(|first| first.as_os_str().to_str().map(str::to_owned))
            .collect();
        if names.is_empty() {
            return Err(LoadError::NotFound);
        }
        Ok(names.into_iter().collect())
    }
}
