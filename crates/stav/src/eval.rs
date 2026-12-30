//! Evaluating checked programs.
//!
//! [`Checked::eval`] evaluates every statement of a root eagerly, in order,
//! into contributions: a path, a priority and a value, or a deferred value
//! for a right side that reads `self`. The contributions are merged by the
//! types of their paths and their priorities. Once the merge has selected
//! its winners, the `self` dependencies of every block instance are checked
//! for cycles, and only then are deferred values evaluated, each after the
//! attributes it reads. Refinements, required fields and references are
//! checked on the merged value, which is then converted to a [`Value`].
//!
//! Evaluation is total: every loop runs over a finite collection, no
//! function can call itself, and [`Limits`] turn evaluations that are
//! finite but too large into errors.

mod body;
mod builtins;
mod call;
mod document;
mod env;
mod expr;
mod finish;
mod fits;
pub(crate) mod frozen;
mod globals;
mod ids;
pub(crate) mod input;
pub(crate) mod machine;
mod merge;
mod opaque;
mod parse;
mod pattern;
mod possible;
#[cfg(test)]
mod recorder;
pub(crate) mod val;
mod validate;
mod whole;

pub use self::body::Prio as Priority;
pub use self::document::{Document, DocumentFormat};
pub use self::input::HostValues;

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use serde::de::DeserializeOwned;

use self::env::Env;
use self::frozen::Frozen;
use self::globals::Globals;
use self::merge::{NodeId, Seg, SpanTree};
use self::opaque::{Phase, Selection};
use self::val::{FnVal, Holds, MapVal, Seq, Size, StructVal, Val, VariantVal};
use self::validate::Validation;
use self::whole::Wholes;
use crate::call::{CallOptions, CancelToken, Program};
use crate::check::model::{Fact, UnitId};
use crate::check::types::{GlobalId, StructId, SumId, TypeId, Types};
use crate::check::{Checked, FileId};
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic, NamedSource};
use crate::record::{Record, Recorder};
use crate::regular_expression::{Invalid, Pattern, Scratch};
use crate::render::Format;
use crate::span::{SourceSpan, Span};
use crate::syntax::SyntaxTree;
use crate::value::{AttrPath, Key, Value};
use crate::watch::Stopped;

/// Limits on the work, the memory and the nesting one evaluation may use.
///
/// Evaluation always terminates, but a terminating program can still take
/// very long or build very large values, for example by doubling a string
/// in a loop. Crossing a limit stops evaluation with an error instead.
///
/// A host may construct a value with [`Limits::default`] and change the
/// fields it needs. Fields added in later releases do not break such a
/// value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// The number of evaluation steps. Evaluation counts one per expression and
    /// per statement evaluated, one per element of every collection it builds,
    /// one per 64 bytes of the strings and byte sequences it builds and of the
    /// elements of its collections, which count 16 bytes each, one per key it
    /// checks for duplicates in a map literal or comprehension, one per entry
    /// of the `Data` maps and one per element of the lists and sets it merges,
    /// one per part of a value that it splits into contributions or checks
    /// against a type with a refinement, or that leaves it as output, as a host
    /// argument, as the result of a call from the host or as the text of
    /// `toJson`, one per part of the result of a call whose type names an
    /// instantiation of a generic type, one per `include` from one body to
    /// another that it follows to find the `default(...)` winners that an
    /// including body overrides, and one per 64 bytes of every string that it
    /// gives to a built-in function, checks against a refinement, sorts, orders
    /// or looks up in a map.
    ///
    /// A regular expression costs a step for each unit of its size and at least
    /// one per byte of its text, up to 500 000 and once in an evaluation. A
    /// match costs one per 16 bytes of the string times the width of the
    /// pattern, and a sixteenth of that more for each group that `captures`
    /// gives. The size and the width follow the syntax of the pattern:
    /// `[a-z][a-z0-9-]{0,62}` has the size 250 and the width 63, and `\w+` has
    /// 6401 and 4.
    ///
    /// Comparing two values costs a step per pair of parts and one
    /// per 64 bytes of two strings, keys or byte sequences of one length. A
    /// part that a value repeats counts at each place. Crossing the limit is
    /// `E0611`.
    pub steps: u64,
    /// The total size in bytes of the strings, byte sequences and collections
    /// evaluation builds, counting intermediate values. A collection counts 128
    /// bytes and 16 for each element.
    ///
    /// A value that leaves the evaluation, as output, as a host argument, as
    /// the result of a call, as a prepared value or for the text of `toJson`,
    /// and the result of a call whose type names an instantiation of a generic
    /// type, counts 256 bytes for each part, hidden fields included, and the
    /// bytes of its strings, byte sequences and keys and of the names of its
    /// types, fields and variants. The name of an instantiation spells out its
    /// arguments. A part that the value repeats counts at each place.
    ///
    /// A value that is contributed to an attribute splits into contributions
    /// for its fields and map entries. Each counts 768 bytes, 24 for each step
    /// of its path and the bytes of its key, also when it loses.
    ///
    /// The maps, lists and sets that a merge of `Data` reads count as
    /// collections, and the label of a block and the key of an entry count
    /// each time their statement runs. A reference that names no declared block
    /// counts 256 bytes and the bytes of its path and label, and a symbol in the
    /// output 256 bytes and the bytes of its path, its type and its text.
    ///
    /// A regular expression counts 4096 bytes, the bytes of its text and 32 for
    /// each step that compiling it costs, once in an evaluation. The largest
    /// `captures` counts 32 bytes for each unit of the width times the number
    /// of groups.
    ///
    /// This bounds the memory that an evaluation can take. Crossing it is
    /// `E0612`.
    pub value_bytes: u64,
    /// The length in bytes of one string. Crossing it is `E0612`.
    pub string_bytes: u64,
    /// The number of elements of one list, set or map. Crossing it is
    /// `E0612`.
    pub collection_len: u64,
    /// How deeply calls and values may nest. Crossing it is `E0617`.
    ///
    /// Evaluation and the walks over its values grow their stack as they
    /// need to, so a host's thread may have any stack size. A platform
    /// that cannot grow a stack clamps the limit to 384.
    pub depth: u32,
}

impl Default for Limits {
    /// Returns 50 000 000 steps, 512 MiB of values, strings of up to
    /// 16 MiB, collections of up to 10 000 000 elements and a depth of
    /// 1000.
    fn default() -> Self {
        Self {
            steps: 50_000_000,
            value_bytes: 512 * 1024 * 1024,
            string_bytes: 16 * 1024 * 1024,
            collection_len: 10_000_000,
            depth: 1000,
        }
    }
}

/// How deeply an evaluation may nest when the platform cannot grow a
/// stack.
pub(crate) const NO_GROW_DEPTH: u32 = 384;

/// The stack kept free before a recursive walk moves to another segment.
const STACK_RED_ZONE: usize = 64 * 1024;

/// The stack of each segment a recursive walk moves to.
const STACK_SIZE: usize = 1024 * 1024;

/// Runs `f` on the current stack, or on a new segment when the current one
/// is nearly exhausted.
///
/// Every recursive walk over expressions or values enters a region of its
/// own, so that an evaluation bounded only by [`Limits::depth`] cannot
/// exhaust the stack of the host's thread.
pub(crate) fn grow<T>(f: impl FnOnce() -> T) -> T {
    stacker::maybe_grow(STACK_RED_ZONE, STACK_SIZE, f)
}

/// Returns the depth limit in force for an evaluation, which is clamped
/// where the platform cannot grow a stack.
fn effective_depth(limits: Limits, remaining: Option<usize>) -> u32 {
    if remaining.is_some() {
        limits.depth
    } else {
        limits.depth.min(NO_GROW_DEPTH)
    }
}

/// An evaluation error that stops evaluation.
pub(crate) enum Stop {
    /// Stops the evaluation with a diagnostic.
    Stop(Box<FileDiagnostic>),
    /// Returns a value from the enclosing function or lambda, for `try`.
    Return(Val),
}

pub(crate) type R<T> = Result<T, Stop>;

impl Stop {
    pub(crate) fn with_help(mut self, help: &str) -> Self {
        if let Stop::Stop(stop) = &mut self {
            stop.diagnostic.help = Some(help.to_owned());
        }
        self
    }
}

/// One contribution to the value of an attribute.
///
/// [`Evaluated::contributions`] returns them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contribution {
    /// The place that wrote the contribution.
    pub at: SourceSpan,
    /// The priority it was written with. [`Priority::Declared`] is that of
    /// the declared default of a field.
    pub priority: Priority,
    /// Whether the contribution takes part in the final value. On an
    /// attribute that merges as a whole, such as a scalar, a list or a
    /// set, the contributions of the winning priority take part and the
    /// others lost. A `default(...)` of the winning priority lost when
    /// the body of another winner, such as a part, includes the body that
    /// wrote it. On a struct, a map or an `Option`, every contribution
    /// takes part unless a higher `exact(...)` replaced it or an `absent`
    /// deleted the attribute, since its fields and keys merge one by one;
    /// a declared default counts there even when every field inside it
    /// lost. A `remove(...)` takes part when its priority is at least
    /// that of the contributions that merged, whether or not it removed an
    /// element, and an `absent` takes part when it deleted its entry. An
    /// `absent` that a higher contribution outranks lost, and what it
    /// deleted stays deleted. A
    /// part inside a value, such as an element of a list, comes from winning
    /// contributions only.
    pub won: bool,
    /// The `include` statements the contribution came through, from a
    /// part file or a block, the innermost first. The chain is empty for
    /// a contribution of the entry file, of an implicit part and of a
    /// declared default.
    pub through: Vec<SourceSpan>,
}

/// The result of evaluating a checked program: the merged value of the
/// root struct, and where each of its attributes came from.
#[derive(Debug, Clone)]
pub struct Evaluated {
    value: Value,
    diagnostics: Diagnostics,
    spans: SpanTree,
    symbols: Vec<finish::Symbol>,
    keys: FieldKeys,
    record: Record,
}

impl Drop for Evaluated {
    fn drop(&mut self) {
        let value = std::mem::replace(&mut self.value, Value::None);
        value.drop_deep();
    }
}

/// Declared field names and output keys for structs with renamed or hidden fields.
#[derive(Debug, Clone, Default)]
struct FieldKeys {
    /// Hidden fields have no key. Conflicting keys fall back to the declared name.
    by_field: BTreeMap<String, BTreeMap<String, Option<String>>>,
    /// An output key has no source name if declarations disagree about which field wrote it.
    by_key: BTreeMap<String, BTreeMap<String, Option<String>>>,
}

/// How a path step names a field of a struct that has a renamed or a
/// hidden field.
#[derive(Clone, Copy)]
enum Step<'k> {
    /// The field uses its declared name as its key, as fields outside the table do.
    Written,
    /// The field has a different key in the value.
    Key(&'k str),
    /// The field is hidden.
    Hidden,
    /// The struct has no field of that name.
    NoField,
}

/// Returns the names of the structs in `value`, without recursion.
fn struct_names(value: &Value) -> BTreeSet<&str> {
    let mut names = BTreeSet::new();
    let mut work = vec![value];
    while let Some(value) = work.pop() {
        if let Value::Struct { name, .. } = value {
            names.insert(name.as_str());
        }
        match value {
            Value::List(items) | Value::Set(items) => work.extend(items),
            Value::Map(entries)
            | Value::Struct {
                fields: entries, ..
            }
            | Value::Variant {
                fields: Some(entries),
                ..
            } => work.extend(entries.iter().map(|(_, item)| item)),
            _ => {}
        }
    }
    names
}

impl FieldKeys {
    /// Returns the keys of the structs in `value`. The name of a type that
    /// the value does not hold is never spelled out, because it can be far
    /// longer than the value.
    fn of(types: &Types, value: &Value) -> Self {
        let annotated = |s: &&crate::check::types::StructDef| {
            s.fields.iter().any(|f| f.hidden || f.key.is_some())
        };
        if !types.structs.iter().any(|s| annotated(&s)) {
            return Self::default();
        }
        let used = struct_names(value);
        let lengths: BTreeSet<usize> = used.iter().map(|name| name.len()).collect();
        let structs = || {
            types
                .structs
                .iter()
                .filter(|s| lengths.contains(&s.name.len()) && used.contains(&*s.name))
        };
        let names: BTreeSet<&str> = structs().filter(annotated).map(|s| &*s.name).collect();
        let mut table = Self::default();
        for s in structs().filter(|s| names.contains(&*s.name)) {
            let fields: BTreeMap<String, Option<String>> = s
                .fields
                .iter()
                .map(|f| {
                    let key = if f.hidden {
                        None
                    } else {
                        Some(f.key.clone().unwrap_or_else(|| f.name.clone()))
                    };
                    (f.name.clone(), key)
                })
                .collect();
            let sources = table.by_key.entry(s.name.to_string()).or_default();
            for (field, key) in &fields {
                if let Some(key) = key {
                    let source = sources
                        .entry(key.clone())
                        .or_insert_with(|| Some(field.clone()));
                    if source.as_ref() != Some(field) {
                        *source = None;
                    }
                }
            }
            match table.by_field.entry(s.name.to_string()) {
                Entry::Vacant(e) => {
                    e.insert(fields);
                }
                // A second struct of the same name: nothing in the value
                // tells the two apart, so a field with different keys
                // in the two structs is looked up as written.
                Entry::Occupied(mut e) => {
                    let known = e.get_mut();
                    let names: BTreeSet<String> =
                        known.keys().chain(fields.keys()).cloned().collect();
                    for name in names {
                        if known.get(&name) != fields.get(&name) {
                            known.insert(name.clone(), Some(name));
                        }
                    }
                }
            }
        }
        table
    }

    /// Returns how to look up the declared field `name` in `value`.
    fn step<'k>(&'k self, value: &Value, name: &str) -> Step<'k> {
        let Value::Struct { name: struct_, .. } = value else {
            return Step::Written;
        };
        let Some(fields) = self.by_field.get(struct_) else {
            return Step::Written;
        };
        match fields.get(name) {
            None => Step::NoField,
            Some(None) => Step::Hidden,
            Some(Some(key)) if key.as_str() == name => Step::Written,
            Some(Some(key)) => Step::Key(key),
        }
    }

    /// Finds the declared path through a selection and the keys its renderer reported.
    /// Returns `None` if the path cannot be traced to a unique field at every step.
    fn source_path(
        &self,
        prefix: &[String],
        mut value: &Value,
        relative: &AttrPath,
    ) -> Option<AttrPath> {
        let mut source = Vec::new();
        let mut keys = prefix.iter().chain(relative.keys()).enumerate();
        while let Some((index, step)) = keys.next() {
            let mut key = step.as_str();
            if let Value::Variant { name, .. } = value
                && key == name
            {
                source.push(name.clone());
                let Some((_, field)) = keys.next() else { break };
                key = field;
            }
            // The selection uses declared names. A same-named struct may have
            // resolved one as written even when that key came from another field.
            if index < prefix.len()
                && let Step::Key(output) = self.step(value, key)
            {
                key = output;
            }
            let field = if let Value::Struct { name, .. } = value
                && let Some(fields) = self.by_key.get(name)
            {
                fields.get(key)?.as_deref()?
            } else {
                key
            };
            source.push(field.to_owned());
            value = match value {
                Value::List(items) | Value::Set(items) => {
                    key.parse::<usize>().ok().and_then(|i| items.get(i))
                }
                _ => value.get(key),
            }?;
        }
        Some(AttrPath::new(source))
    }
}

impl Evaluated {
    /// Returns the value of the root struct.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Returns the record of the evaluation: the non-deterministic calls it
    /// made and the reads its host functions reported.
    pub fn record(&self) -> &Record {
        &self.record
    }

    /// Returns the value of the attribute at `path`.
    ///
    /// A path names a field as it is written in the source, whatever its key
    /// in the value.
    ///
    /// # Errors
    ///
    /// Returns `E0805` when `path` names no attribute of the value, with a
    /// message that says so when the path names a hidden field.
    pub fn value_at(&self, path: &AttrPath) -> Result<&Value, Diagnostics> {
        let mut hidden = None;
        self.lookup(path, &mut hidden).ok_or_else(|| {
            let message = match hidden {
                Some(_) => format!("`{path}` names a hidden field"),
                None => format!("there is no attribute `{path}`"),
            };
            self.error(path, "E0805", message)
        })
    }

    /// Returns the value at `path`, which names each field as it is
    /// written in the source.
    fn at(&self, path: &AttrPath) -> Option<&Value> {
        self.lookup(path, &mut None)
    }

    /// Returns the value at `path`, and sets `hidden` to the name of the
    /// first hidden field that the path meets.
    fn lookup(&self, path: &AttrPath, hidden: &mut Option<String>) -> Option<&Value> {
        self.value
            .walk(path, |value, name| match self.keys.step(value, name) {
                Step::Written => Key::Named(name),
                Step::Key(key) => Key::Under(key),
                Step::Hidden => {
                    hidden.get_or_insert_with(|| name.to_owned());
                    Key::Hidden
                }
                Step::NoField => Key::Hidden,
            })
    }

    /// Deserializes the value at `path` into `T`. A `Bytes` value can be
    /// read as raw bytes or as a sequence of byte values.
    ///
    /// # Errors
    ///
    /// Returns `E0805` when `path` names no attribute of the value or the
    /// value does not convert to `T`. The error points at the source of
    /// the attribute when it has one.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{AttrPath, Host, ImportRoot, Limits, MemoryLoader, RootSpec};
    ///
    /// let source = "struct Root { ports: List<Int> = [] }\nports = [80, 443]\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;
    /// let ports: Vec<u16> = evaluated.get(&AttrPath::new(["ports"]))?;
    /// assert_eq!(ports, [80, 443]);
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn get<T: DeserializeOwned>(&self, path: &AttrPath) -> Result<T, Diagnostics> {
        T::deserialize(self.value_at(path)?).map_err(|e| {
            self.error(
                path,
                "E0805",
                format!("`{path}` does not convert to the requested type: {e}"),
            )
        })
    }

    /// Returns the source locations of every contribution to `path`, the
    /// winners of the merge first, each group in the order of the
    /// contributions. A block contributes the span of its statement, an
    /// entry of a struct or map literal the span of the entry, and a
    /// declared default the span of its expression. An attribute without
    /// contributions of its own returns those of the attributes inside it.
    ///
    /// An element of a list or set, named by its position as in
    /// `packages.3`, returns the span of the element of the list literal
    /// that wrote it, or else of the contribution it came from. An element
    /// of a set returns the spans of every element equal to it.
    ///
    /// A payload field of a variant is named through the name of the
    /// variant, as in [`Value::at`]. For example, use `ready.check.cmd` for the field `cmd` of
    /// `ready = check(cmd = ["probe"])`. The variant returns the span of
    /// the call that wrote it, and a payload field the span of its
    /// argument. Inside a value, the fields and keys that a struct or map
    /// literal sets return the spans of their entries, the elements of a
    /// list literal their own spans, and nested variants and payload
    /// fields the spans of their calls and arguments, at any depth.
    ///
    /// A path further inside a value than the literals recorded, such as
    /// a payload field left to its default or a key of a `Data` map,
    /// returns the spans of the deepest attribute, element, entry or
    /// argument on the path. A path that names nothing in the value
    /// returns no spans, except the path of an entry that `absent`
    /// deleted, which returns what wrote the entry and the `absent`. A
    /// path names a field as it is written in the
    /// source, whatever the field's key in the value, and a hidden
    /// field has spans although it is in no value.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{AttrPath, Host, ImportRoot, Limits, MemoryLoader, RootSpec};
    ///
    /// let source = "type Ready = manual | check(cmd: List<Str>, interval: Int = 5)\n\
    ///               struct Root { ports: List<Int> = [], env: Map<Str, Str> = {}, \
    ///               ready: Ready = manual }\n\
    ///               ports = [80, 443]\nenv = { LANG = \"C\", TZ = \"UTC\" }\n\
    ///               ready = check(cmd = [\"probe\", \"-q\"])\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;
    /// let text = |path: &str| -> Vec<&str> {
    ///     let path: AttrPath = path.parse().unwrap();
    ///     evaluated.spans(&path).iter().map(|s| &source[s.span.range()]).collect()
    /// };
    /// assert_eq!(text("ports.1"), ["443"]);
    /// assert_eq!(text("env.TZ"), ["TZ = \"UTC\""]);
    /// assert_eq!(text("ready.check.cmd"), ["cmd = [\"probe\", \"-q\"]"]);
    /// assert_eq!(text("ready.check.cmd.1"), ["\"-q\""]);
    /// assert_eq!(text("ready.check.interval"), ["check(cmd = [\"probe\", \"-q\"])"]);
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn spans(&self, path: &AttrPath) -> Vec<SourceSpan> {
        self.spans
            .spans(path, self.at(path).is_some(), &|path| self.at(path))
    }

    /// Returns every contribution to the attribute at `path`, the winning
    /// priority first and then in the order of the statements. A path that
    /// names nothing returns an empty list, except the path of an entry
    /// that `absent` deleted, which returns what wrote the entry and the
    /// `absent`. Paths resolve as in
    /// [`Evaluated::spans`]: a part inside a value, such as an element of
    /// a list, lists the places that wrote it among the winning
    /// contributions.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{AttrPath, Host, ImportRoot, Limits, MemoryLoader, Priority, RootSpec};
    ///
    /// let source = "struct Root { port: Int = 80 }\nport = default(8080)\nport = 443\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;
    /// let contributions = evaluated.contributions(&AttrPath::new(["port"]));
    /// assert_eq!(contributions.len(), 3);
    /// assert_eq!(contributions[0].priority, Priority::Plain);
    /// assert!(contributions[0].won);
    /// assert_eq!(contributions[1].priority, Priority::Default);
    /// assert!(!contributions[1].won);
    /// assert_eq!(contributions[2].priority, Priority::Declared);
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn contributions(&self, path: &AttrPath) -> Vec<Contribution> {
        self.spans
            .contributions(path, self.at(path).is_some(), &|path| self.at(path))
            .into_iter()
            .map(|c| Contribution {
                at: c.at,
                priority: c.prio,
                won: c.won,
                through: c.through,
            })
            .collect()
    }

    /// Returns the priority that won the merge of the attribute at `path`:
    /// [`Priority::Exact`] when it was set with `exact(...)`,
    /// [`Priority::Force`] with `force(...)`, [`Priority::Default`] with
    /// `default(...)`, [`Priority::Declared`] when only the declared
    /// default of its field set it, and [`Priority::Plain`] otherwise. An attribute that nothing but its
    /// declared default sets directly, such as a map whose keys are set
    /// one by one, returns the highest priority of the attributes inside
    /// it. Paths
    /// resolve as in [`Evaluated::spans`], so an element of a list has
    /// the priority of the list. A path that names nothing returns `None`,
    /// except the path of an entry that `absent` deleted, which returns
    /// the priority of the `absent`.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{AttrPath, Host, ImportRoot, Limits, MemoryLoader, Priority, RootSpec};
    ///
    /// let source = "struct Root { a: Int = 0, b: Int = 0, c: Int = 0, d: Int = 0, e: Int = 0 }\n\
    ///               a = force(1)\nb = default(2)\nc = 3\ne = exact(5)\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;
    /// let priority = |key: &str| evaluated.priority(&AttrPath::new([key]));
    /// assert_eq!(priority("a"), Some(Priority::Force));
    /// assert_eq!(priority("b"), Some(Priority::Default));
    /// assert_eq!(priority("c"), Some(Priority::Plain));
    /// assert_eq!(priority("d"), Some(Priority::Declared));
    /// assert_eq!(priority("e"), Some(Priority::Exact));
    /// assert_eq!(priority("f"), None);
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn priority(&self, path: &AttrPath) -> Option<Priority> {
        self.spans
            .priority(path, self.at(path).is_some(), &|path| self.at(path))
    }

    /// Returns every value of the symbol type named `ty` in the final
    /// value, with the place that wrote it, in the order of the value.
    /// Hosts validate these, for example against a package index.
    pub fn symbols(&self, ty: &str) -> impl Iterator<Item = (&str, SourceSpan)> {
        self.symbol_paths(ty).map(|(text, _, at)| (text, at))
    }

    /// Returns every value of the symbol type named `ty` in the final
    /// value, like [`Evaluated::symbols`], together with the path of the
    /// value that holds it, so that a host can name it in a diagnostic.
    /// An element of a list or set is named by its position, as in
    /// `packages.3`, and a payload field of a variant through the name of
    /// the variant, as in `jobs.web.build.native.deps.0`, the way
    /// [`Value::at`] steps into it. [`Evaluated::spans`] takes the same
    /// paths.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec, SymbolType};
    ///
    /// let source = "struct Root { packages: List<Pkg> = [] }\npackages = [shell, editor]\n";
    /// let mut host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// host.symbols.push(SymbolType {
    ///     name: "Pkg".to_owned(),
    ///     words: false,
    ///     strings: true,
    ///     constructor: "pkg".to_owned(),
    ///     parse: |text| Ok(text.to_owned()),
    ///     values: Vec::new(),
    ///     complete: false,
    ///     values_from: None,
    /// });
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let evaluated = stav::check(&host, &root)?.eval(&Limits::default())?;
    /// let found: Vec<String> = evaluated
    ///     .symbol_paths("Pkg")
    ///     .map(|(text, path, _)| format!("{path}: {text}"))
    ///     .collect();
    /// assert_eq!(found, ["packages.0: shell", "packages.1: editor"]);
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn symbol_paths(&self, ty: &str) -> impl Iterator<Item = (&str, &AttrPath, SourceSpan)> {
        self.symbols
            .iter()
            .filter(move |s| s.ty == ty)
            .map(|s| (s.text.as_str(), &s.path, s.at))
    }

    /// Renders the value in `format`, as [`Value::render`] describes.
    ///
    /// # Errors
    ///
    /// Returns `E0804` when the value cannot be expressed in `format`,
    /// pointing at the source of the attribute that cannot be rendered.
    pub fn render(&self, format: Format) -> Result<String, Diagnostics> {
        self.render_at(&AttrPath::root(), format)
    }

    /// Renders the value of the attribute at `path` in `format`, as
    /// [`Value::render`] describes.
    ///
    /// # Errors
    ///
    /// Returns `E0805` when `path` names no attribute of the value, and
    /// `E0804` when the attribute cannot be expressed in `format`, pointing
    /// at the source of the attribute that cannot be rendered. Its path is
    /// written from the root of the value.
    pub fn render_at(&self, path: &AttrPath, format: Format) -> Result<String, Diagnostics> {
        let value = self.value_at(path)?;
        value
            .render(format)
            .map_err(|e| self.render_error(path, value, format, e))
    }

    /// Renders the attribute at `path` as canonical JSON, as
    /// [`Value::to_canonical_json`] describes. The path uses declared field names.
    ///
    /// # Errors
    ///
    /// Returns `E0805` for a missing or hidden attribute and `E0804` at
    /// the source of a byte sequence in the selected value.
    pub fn render_canonical_at(&self, path: &AttrPath) -> Result<String, Diagnostics> {
        let value = self.value_at(path)?;
        value
            .to_canonical_json()
            .map_err(|e| self.render_error(path, value, Format::Json, e))
    }

    fn render_error(
        &self,
        path: &AttrPath,
        value: &Value,
        format: Format,
        error: crate::RenderError,
    ) -> Diagnostics {
        let mut prefix = path.keys();
        // Selecting the variant tag returns the variant itself. Its rendering
        // includes that tag again before the first payload field.
        if let Value::Variant { name, .. } = value
            && let Some((last, parent)) = prefix.split_last()
            && last == name
            && error.path.keys().first() == Some(name)
            && self
                .at(&AttrPath::new(parent))
                .is_some_and(|v| std::ptr::eq(v, value))
        {
            prefix = parent;
        }
        let full = AttrPath::new(prefix.iter().chain(error.path.keys()).cloned());
        let span = self
            .keys
            .source_path(prefix, &self.value, &error.path)
            .and_then(|source| self.spans(&source).first().copied());
        self.diagnostics([FileDiagnostic {
            file: span.map(|s| s.file),
            diagnostic: Diagnostic::error(
                "E0804",
                span.map_or(Span { start: 0, end: 0 }, |s| s.span),
                format!("cannot render `{full}` as {format}: {}", error.message),
            ),
        }])
    }

    /// Returns the value as canonical JSON, as
    /// [`Value::to_canonical_json`] describes.
    ///
    /// # Errors
    ///
    /// Returns a [`crate::RenderError`] identifying the path of a byte sequence.
    pub fn to_canonical_json(&self) -> Result<String, crate::RenderError> {
        self.value.to_canonical_json()
    }

    /// Returns diagnostics about this program, such as the errors of host
    /// validation, that render like the diagnostics of the checker and the
    /// evaluator.
    pub fn diagnostics(&self, items: impl IntoIterator<Item = FileDiagnostic>) -> Diagnostics {
        Diagnostics {
            files: self.diagnostics.files.clone(),
            items: items.into_iter().collect(),
        }
    }

    fn error(&self, path: &AttrPath, code: &'static str, message: String) -> Diagnostics {
        let span = self.spans(path).first().copied();
        let diagnostic = Diagnostic::error(
            code,
            span.map_or(Span { start: 0, end: 0 }, |s| s.span),
            message,
        );
        self.diagnostics([FileDiagnostic {
            file: span.map(|s| s.file),
            diagnostic,
        }])
    }
}

impl Checked {
    /// Evaluates the program under `opts`, which are [`CallOptions`] or
    /// `&Limits`.
    ///
    /// Statements are evaluated in order: the host's implicit parts first,
    /// then the entry files. Their contributions are merged by priority,
    /// `self` is resolved on the merged value, and the final value is
    /// checked for missing required fields, refinements and references.
    ///
    /// # Errors
    ///
    /// Returns the diagnostics of the evaluation when it fails: the first
    /// error of evaluating an expression, such as a division by zero or a
    /// crossed limit, or every conflict of the merge, every `self` cycle,
    /// every missing required field, every violated refinement and every
    /// reference to an undeclared block. `E0616` means that the deadline
    /// passed or the token was tripped.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, Limits, MemoryLoader, RootSpec};
    ///
    /// let base = "struct Root { port: Int = 80 }\nport = default(8080)\n";
    /// let prod = "port = 443\n";
    /// let loader = MemoryLoader::new()
    ///     .with_file("app/base.stav", base)
    ///     .with_file("app/prod.stav", prod);
    /// let root = RootSpec::new(
    ///     "Root",
    ///     vec!["app/base.stav".into(), "app/prod.stav".into()],
    ///     vec![ImportRoot::new("app")],
    /// );
    /// let evaluated = stav::check(&Host::new(loader), &root)?.eval(&Limits::default())?;
    /// assert_eq!(evaluated.to_canonical_json().unwrap(), r#"{"port":443}"#);
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn eval<'a>(&self, opts: impl Into<CallOptions<'a>>) -> Result<Evaluated, Diagnostics> {
        self.eval_with(opts, &HostValues::new())
    }

    /// Evaluates the program under `opts`, like [`Checked::eval`], with
    /// `values` for the annotated top-level `let` declarations of host
    /// modules in place of the values written in the modules.
    ///
    /// One checked program can be evaluated with different values, for
    /// example once for every target a host builds for, without checking
    /// it again. [`HostValues`] shows how.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Checked::eval`], and `E0614` when a value
    /// names no annotated `let` of a host module or does not fit the type
    /// of its declaration. A value that violates a refinement of the type
    /// is `E0803`.
    pub fn eval_with<'a>(
        &self,
        opts: impl Into<CallOptions<'a>>,
        values: &HostValues,
    ) -> Result<Evaluated, Diagnostics> {
        self.eval_selected(opts, values, &[AttrPath::root()])
    }

    /// Evaluates the attributes at `paths` and what they need, under `opts`
    /// as [`Checked::eval`] takes them, and with the host values `values` of
    /// [`Checked::eval_with`], which is this function for the root path.
    ///
    /// Every statement of the root is evaluated, in order, and so is every
    /// declared default that reads no `self` and may fill a field, because
    /// they decide which contributions exist. The merge decides winners,
    /// shapes and presence for the whole root. Only then does evaluation
    /// restrict itself to the selected attributes: it reports the `self`
    /// cycles, evaluates the deferred contributions and checks the required
    /// fields of what they need, and checks refinements on the selected
    /// values. References are checked only when the root path is selected,
    /// so a selected `Ref` that names no block is returned as written.
    ///
    /// The result holds the root struct with only the fields that lead to
    /// the selected attributes, in declaration order, and each selected
    /// attribute with its whole value. An `Option` on the way that is
    /// `none` is `none` in the value. A struct on the way that has no
    /// value, and a selected attribute that has none, are left out of the
    /// value, unless they are an `Option`, which is `none`. Its methods
    /// answer for paths at or under a selected attribute, and give `E0805`
    /// or nothing elsewhere.
    ///
    /// This is how a host evaluates a root with opaque fields (see
    /// [`RootSpec::opaque`](crate::RootSpec::opaque)): it selects the
    /// attributes it needs before it knows the types of those fields.
    ///
    /// # Errors
    ///
    /// Returns `E0805` when a path names no field at every step, through
    /// structs and `Option`s of structs, or lies inside an opaque field, and
    /// the errors of [`Checked::eval_with`] that the selected attributes
    /// meet. `E0619` stops the evaluation when it needs an opaque field: a
    /// selected attribute needs it, or an evaluated statement, function or
    /// default reads it. The attributes are computed from the outermost one,
    /// so an opaque field that several of them need is reported for the
    /// outermost, whatever order the paths are in.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{AttrPath, FieldName, Host, HostValues, ImportRoot, Limits, MemoryLoader, RootSpec};
    ///
    /// let source = "struct Repo { url: Str }\n\
    ///               struct System { repos: Map<Str, Repo> = {} block repo, package: Pkgs }\n\
    ///               struct Root { system: System }\n\
    ///               system {\n  package.mesa.x11 = false\n  \
    ///               repo core { url = \"https://example.org/core\" }\n}\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let mut root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// root.opaque = vec![FieldName::new("System", "package")];
    /// let checked = stav::check(&host, &root)?;
    /// let repos = AttrPath::new(["system", "repos"]);
    /// let found = checked.eval_selected(&Limits::default(), &HostValues::new(), &[repos.clone()])?;
    /// let url: String = found.get(&repos.join("core").join("url"))?;
    /// assert_eq!(url, "https://example.org/core");
    ///
    /// let whole = checked.eval(&Limits::default()).unwrap_err();
    /// assert_eq!(whole.iter().next().unwrap().diagnostic.code, "E0619");
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn eval_selected<'a>(
        &self,
        opts: impl Into<CallOptions<'a>>,
        values: &HostValues,
        paths: &[AttrPath],
    ) -> Result<Evaluated, Diagnostics> {
        self.evaluate_paths(opts.into(), values, paths, false)
    }

    /// Evaluates a checked expression with deterministic host calls and
    /// compares its public value after applying the declared refinements.
    pub(crate) fn compare_rendered_expression(
        &self,
        unit: UnitId,
        node: usize,
        ty: TypeId,
        expected: &Value,
    ) -> Result<(), String> {
        let mut eval = Eval::new(self, CallOptions::default(), None);
        eval.require_determinism = true;
        let cx = expr::Cx {
            unit,
            file: eval.unit_file(unit),
            env: Env::default(),
            frames: &[],
        };
        let result = (|| {
            let e = eval.expr_at(unit, node)?;
            let value = eval.statement_unit(&cx, e)?;
            eval.refine(ty, &value, cx.at(e.syntax().span()))?;
            Ok(value)
        })();
        match result {
            Err(Stop::Stop(d)) => {
                let diagnostic = d.diagnostic;
                Err(
                    match diagnostic
                        .labels
                        .iter()
                        .find(|label| label.file == d.file && label.span == diagnostic.span)
                    {
                        Some(label) => format!("{}: {}", diagnostic.message, label.message),
                        None => diagnostic.message,
                    },
                )
            }
            Err(Stop::Return(_)) => Err("the expression returned early".into()),
            Ok(_) if !eval.tables.errors.is_empty() => {
                Err(eval.tables.errors.remove(0).diagnostic.message)
            }
            Ok(value) if &value.to_value(&self.types, &self.spec.import_roots) == expected => {
                Ok(())
            }
            Ok(_) => Err("the expression evaluates to a different value".into()),
        }
    }

    /// Evaluates the generated document, stopping before any nondeterministic host call.
    pub(crate) fn verify_rendered_value(&self, limits: &Limits) -> Result<Evaluated, Diagnostics> {
        self.evaluate_paths(limits.into(), &HostValues::new(), &[AttrPath::root()], true)
    }

    fn evaluate_paths(
        &self,
        opts: CallOptions<'_>,
        values: &HostValues,
        paths: &[AttrPath],
        require_determinism: bool,
    ) -> Result<Evaluated, Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        let files = self.named_sources();
        let (root, root_ty) = self.rooted()?;
        let mut fields = Vec::with_capacity(paths.len());
        let mut errors = Vec::new();
        for path in paths {
            match self.field_path(path, root) {
                Ok(segs) => fields.push(segs),
                Err(error) => errors.push(*error),
            }
        }
        if !errors.is_empty() {
            return Err(Diagnostics {
                files,
                items: errors,
            });
        }
        let listed: Vec<AttrPath> = paths.to_vec();
        let mut chosen: Vec<(&AttrPath, Vec<Seg>)> = paths.iter().zip(fields).collect();
        chosen.sort_by_key(|(path, _)| path.keys().len());
        let paths: Vec<AttrPath> = chosen.iter().map(|(path, _)| (*path).clone()).collect();
        let fields: Vec<Vec<Seg>> = chosen.into_iter().map(|(_, segs)| segs).collect();
        let run = |opts: CallOptions<'_>, split: bool| {
            let mut eval = Eval::new(self, opts, Some((root, root_ty)));
            eval.require_determinism = require_determinism;
            eval.tables.selection.paths.clone_from(&paths);
            eval.tables.selection.listed.clone_from(&listed);
            eval.wholes.disabled = split;
            #[cfg(any(test, fuzzing))]
            if crate::work::is_splitting() {
                eval.wholes.disabled = true;
            }
            let inputs = eval.host_inputs(values);
            eval.tables.inputs = inputs;
            let result = eval.run(&fields);
            (eval, result)
        };
        let (mut eval, mut result) = run(opts, false);
        let failed = result.is_err() || !eval.tables.errors.is_empty();
        if failed && eval.wholes.used && !eval.is_cancelled() {
            (eval, result) = run(opts, true);
        }
        self.evaluated(eval, result, files)
    }

    /// Returns the root struct, which a library root does not have.
    fn rooted(&self) -> Result<(StructId, TypeId), Diagnostics> {
        self.root.zip(self.root_ty).ok_or_else(|| {
            self.diagnostics([FileDiagnostic {
                file: None,
                diagnostic: Diagnostic::error(
                    "E0710",
                    Span { start: 0, end: 0 },
                    "a library root has no value",
                )
                .with_help("call a function of the program through `Program::function`"),
            }])
        })
    }

    /// Returns what `eval` made of the root, with the texts of `files`.
    fn evaluated(
        &self,
        mut eval: Eval<'_>,
        result: R<(Value, SpanTree, Vec<finish::Symbol>)>,
        files: Vec<NamedSource>,
    ) -> Result<Evaluated, Diagnostics> {
        let record = eval.take_record();
        match result {
            Ok((value, spans, symbols)) if eval.tables.errors.is_empty() => {
                let at = eval.root_span();
                if let Err(Stop::Stop(stop)) = eval.check_cancelled(at) {
                    let mut items = eval.tables.errors;
                    items.push(*stop);
                    return Err(Diagnostics {
                        files,
                        items: sorted(items),
                    });
                }
                Ok(Evaluated {
                    keys: FieldKeys::of(&self.types, &value),
                    value,
                    diagnostics: Diagnostics {
                        files,
                        items: Vec::new(),
                    },
                    spans,
                    symbols,
                    record,
                })
            }
            Ok(_) => Err(Diagnostics {
                files,
                items: sorted(eval.tables.errors),
            }),
            Err(Stop::Stop(stop)) => {
                let mut items = eval.tables.errors;
                items.push(*stop);
                Err(Diagnostics {
                    files,
                    items: sorted(items),
                })
            }
            Err(Stop::Return(_)) => {
                let at = eval.root_span();
                let mut items = eval.tables.errors;
                items.push(FileDiagnostic {
                    file: Some(at.file),
                    diagnostic: Diagnostic::error(
                        "E0600",
                        at.span,
                        "internal error: a `try` returned past its function",
                    ),
                });
                Err(Diagnostics {
                    files,
                    items: sorted(items),
                })
            }
        }
    }
}

impl Checked {
    /// Returns the fields that `path` names from the root struct, or
    /// `E0805` when it names something else.
    fn field_path(&self, path: &AttrPath, root: StructId) -> Result<Vec<Seg>, Box<FileDiagnostic>> {
        let types = &self.types;
        let mut s = root;
        let mut segs = Vec::new();
        let keys = path.keys();
        for (k, key) in keys.iter().enumerate() {
            let def = types.structure(s);
            let prefix = AttrPath::new(keys[..k].iter().cloned());
            let Some((i, field)) = def.field(key) else {
                let help = crate::check::suggest::did_you_mean(
                    key,
                    def.fields.iter().map(|f| f.name.as_str()),
                );
                return Err(opaque::no_field(
                    format!(
                        "`{path}` names no field: `{}` has no field `{key}`",
                        def.name.show()
                    ),
                    help,
                ));
            };
            if field.hidden {
                return Err(opaque::no_field(
                    format!("`{path}` names a hidden field"),
                    Some("a hidden field is in no value".to_owned()),
                ));
            }
            segs.push(Seg::Field(u32::try_from(i).unwrap_or(u32::MAX)));
            if k + 1 == keys.len() {
                break;
            }
            let here = prefix.join(key.clone());
            if field.opaque {
                return Err(opaque::no_field(
                    format!(
                        "`{path}` lies inside the opaque field `{}.{key}`",
                        def.name.show()
                    ),
                    Some(format!("select `{here}`, or an attribute outside it")),
                ));
            }
            let inner = types
                .unwrap_option(field.ty)
                .unwrap_or_else(|| types.peel(field.ty));
            match types.get(inner) {
                crate::check::types::Type::Struct(next) => s = *next,
                _ => {
                    return Err(opaque::no_field(
                        format!(
                            "`{path}` names no field: `{here}` is a `{}`, and only fields can be selected",
                            types.show_plain(field.ty)
                        ),
                        Some(format!("select `{here}`")),
                    ));
                }
            }
        }
        Ok(segs)
    }
}

/// Returns diagnostics in the order of their places in the source.
fn sorted(mut items: Vec<FileDiagnostic>) -> Vec<FileDiagnostic> {
    items.sort_by_key(|d| (d.file, d.diagnostic.span.start, d.diagnostic.span.end));
    items
}

/// Returns the bytes that `value_bytes` counts for a collection of `len`
/// elements, beside what is inside them. A list of one element took 90 bytes
/// and a struct with one field 180.
pub(crate) fn collection_bytes(len: u64) -> u64 {
    len.saturating_mul(16).saturating_add(128)
}

/// The steps and bytes that a piece of work was charged.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Spent {
    steps: u64,
    bytes: u64,
}

impl Spent {
    /// Returns what was spent after `before`.
    pub(crate) fn since(self, before: Spent) -> Spent {
        Spent {
            steps: self.steps.saturating_sub(before.steps),
            bytes: self.bytes.saturating_sub(before.bytes),
        }
    }
}

/// How many calls, innermost first, a diagnostic names.
const SHOWN_CALLS: usize = 8;

/// What a call being evaluated runs.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Called {
    Function(GlobalId),
    Lambda,
}

/// What an evaluation of a root fills, and a short call of a function mostly
/// leaves as it is. A thread keeps the empty ones of its last call, because
/// making and dropping them takes longer than such a call.
#[derive(Default)]
pub(crate) struct Tables {
    /// The calls being evaluated, innermost last, with the function and the
    /// place of the call.
    pub(crate) calls: Vec<(Called, SourceSpan)>,
    /// The empty list for the arguments of the next call by the host.
    pub(crate) args: Vec<Val>,
    machine: machine::Machine,
    pub(crate) merge: merge::Merge,
    pub(crate) caches: merge::Caches,
    pub(crate) regexes: BTreeMap<String, Result<Rc<Pattern>, Invalid>>,
    /// The most bytes that one `captures` needed so far.
    pub(crate) group_bytes: u64,
    /// The memory of a match, which the next one uses again.
    pub(crate) scratch: Scratch,
    /// The parts included into the blocks of the root so far, by the path
    /// of the block.
    pub(crate) included: BTreeSet<(Vec<merge::Seg>, val::PartId)>,
    /// The bodies that contribute to the root, and which of them each
    /// body includes.
    pub(crate) bodies: body::Bodies,
    /// The identity of every part value evaluated so far.
    pub(crate) part_ids: BTreeMap<body::PartKey, u32>,
    /// The steps that comparing the keys of `part_ids` may still take.
    pub(crate) key_steps: Option<Rc<std::cell::Cell<u64>>>,
    /// Errors that do not stop the current phase: host values that name no
    /// input, found before evaluation starts, and merge conflicts. `run`
    /// stops after the phase that reported them.
    pub(crate) errors: Vec<FileDiagnostic>,
    /// The path to the part of a document that failed to convert, the
    /// innermost step first.
    pub(crate) reading: Vec<String>,
    /// The attributes being finalized, innermost last.
    pub(crate) finalizing: Vec<NodeId>,
    pub(crate) selection: Selection,
    /// The code of units that only the `for` statements that run now need,
    /// sorted by the unit and the node of the expression.
    pub(crate) looped: Vec<((UnitId, usize), Rc<machine::Code>)>,
    /// The `part { }` bodies being evaluated, innermost last.
    pub(crate) parts: Vec<body::PartFrame>,
    /// The values the host supplied for top-level `let` declarations of
    /// host modules.
    pub(crate) inputs: BTreeMap<GlobalId, std::sync::Arc<Value>>,
    /// The record of each top-level `let` evaluated at prepare.
    pub(crate) records: BTreeMap<GlobalId, Record>,
}

impl Tables {
    /// Returns whether nothing was added beside the calls and the machine, so
    /// that another evaluation can take them.
    fn are_empty(&self) -> bool {
        // A new field has to be looked at here. The memory of a match holds
        // nothing of the call.
        let Self {
            calls: _,
            args: _,
            machine: _,
            merge,
            caches,
            regexes,
            group_bytes,
            scratch: _,
            included,
            bodies,
            part_ids,
            key_steps,
            errors,
            reading,
            finalizing,
            selection,
            looped,
            parts,
            inputs,
            records,
        } = self;
        merge.is_empty()
            && caches.are_empty()
            && regexes.is_empty()
            && *group_bytes == 0
            && included.is_empty()
            && bodies.are_empty()
            && part_ids.is_empty()
            && key_steps.is_none()
            && errors.is_empty()
            && reading.is_empty()
            && finalizing.is_empty()
            && selection.is_empty()
            && looped.is_empty()
            && parts.is_empty()
            && inputs.is_empty()
            && records.is_empty()
    }
}

/// The state of one evaluation.
pub(crate) struct Eval<'c> {
    pub(crate) c: &'c Checked,
    /// The root struct being evaluated, which every caller that evaluates a
    /// root has and a call of a function does not need.
    pub(crate) root: Option<StructId>,
    pub(crate) root_ty: Option<TypeId>,
    limits: Limits,
    /// The depth limit in force, clamped where a stack cannot grow.
    depth: u32,
    require_determinism: bool,
    /// Whether the result leaves out where the attributes came from.
    without_origins: bool,
    steps: u64,
    bytes: u64,
    /// The part of `steps` and `bytes` that was charged for results that the
    /// evaluation keeps, such as a compiled regular expression.
    kept: Spent,
    pub(crate) nesting: u32,
    /// The deadline of the call, when the host gave one.
    pub(crate) deadline: Option<std::time::Instant>,
    /// The cancellation flag of the call, when the host gave a token.
    pub(crate) cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    /// The top-level `let`s that are evaluated before anything else, each
    /// after those that it reads.
    pub(crate) order: &'c [GlobalId],
    pub(crate) globals: Globals,
    /// The calls and reads this evaluation made.
    pub(crate) record: Recorder,
    /// The records of the frozen values, for a call that thaws one.
    pub(crate) frozen_records: Option<&'c BTreeMap<GlobalId, Record>>,
    /// The values the prepared program froze, for a call to copy when it
    /// reads one.
    pub(crate) frozen: Option<&'c BTreeMap<GlobalId, Frozen>>,
    pub(crate) phase: Phase,
    /// The state of a validation, or none in an evaluation.
    pub(crate) validation: Option<Box<Validation>>,
    /// What few calls of a function need.
    pub(crate) tables: Box<Tables>,
    /// The storage that the compiler of the machine writes to.
    spare: Option<Box<machine::Code>>,
    /// How many `for` statements are running, whose expressions run again.
    pub(crate) loops: u32,
    /// The literals that stay in one piece in the merge.
    pub(crate) wholes: Wholes<'c>,
}

impl<'c> Eval<'c> {
    pub(crate) fn new(
        c: &'c Checked,
        opts: CallOptions<'_>,
        rooted: Option<(StructId, TypeId)>,
    ) -> Self {
        let globals = Globals::all(c.globals.len());
        Self::with_storage(c, opts, rooted, globals, Box::default())
    }

    /// Returns an evaluation of a call of `program`, which reads the values
    /// that the program holds.
    pub(crate) fn of_call(program: &'c Program, opts: CallOptions<'_>) -> Self {
        let c = &program.checked;
        let globals = Globals::Read(BTreeMap::new());
        let rooted = c.root.zip(c.root_ty);
        Self {
            order: &program.unfrozen,
            frozen: Some(&program.frozen),
            frozen_records: Some(&program.records),
            ..Self::with_storage(c, opts, rooted, globals, machine::spare())
        }
    }

    /// Ends the evaluation of a call, and keeps its storage for the next call
    /// of this thread.
    #[inline]
    pub(crate) fn retire(self) {
        machine::keep(self.tables);
    }

    #[inline]
    fn with_storage(
        c: &'c Checked,
        opts: CallOptions<'_>,
        rooted: Option<(StructId, TypeId)>,
        globals: Globals,
        tables: Box<Tables>,
    ) -> Self {
        let CallOptions {
            limits,
            deadline,
            cancel,
            without_origins,
        } = opts;
        let (root, root_ty) = match rooted {
            Some((root, root_ty)) => (Some(root), Some(root_ty)),
            None => (None, None),
        };
        let depth = effective_depth(limits, stacker::remaining_stack());
        Self {
            c,
            root,
            root_ty,
            limits,
            depth,
            deadline,
            cancel: cancel.map(CancelToken::flag),
            require_determinism: false,
            without_origins,
            steps: 0,
            bytes: 0,
            kept: Spent::default(),
            nesting: 0,
            order: &c.let_order,
            globals,
            record: Recorder::default(),
            frozen_records: None,
            frozen: None,
            phase: Phase::Statements,
            validation: None,
            tables,
            spare: None,
            loops: 0,
            wholes: Wholes::default(),
        }
    }

    fn run(&mut self, paths: &[Vec<Seg>]) -> R<(Value, SpanTree, Vec<finish::Symbol>)> {
        if !self.tables.errors.is_empty() {
            return Ok((Value::None, SpanTree::default(), Vec::new()));
        }
        self.globals_in_order(false)?;
        let pending = self.bodies()?;
        let found = self.merge_all(pending, paths)?;
        if !self.tables.errors.is_empty() {
            return Ok((Value::None, SpanTree::default(), Vec::new()));
        }
        self.finish(&found, paths)
    }

    /// Returns the unit of a file that is not a part file.
    pub(crate) fn file_unit(&self, file: FileId) -> Option<UnitId> {
        self.c.file_units.get(file.index()).copied().flatten()
    }

    pub(crate) fn unit_file(&self, unit: UnitId) -> FileId {
        self.c
            .units
            .get(unit.index())
            .map_or(FileId::new(0), |u| u.file)
    }

    pub(crate) fn tree(&self, file: FileId) -> &'c SyntaxTree {
        &self.c.program.file(file).parsed.tree
    }

    pub(crate) fn fact(&self, unit: UnitId, node: usize) -> &'c Fact {
        self.c
            .units
            .get(unit.index())
            .and_then(|u| u.facts.get(node))
            .unwrap_or(&Fact::None)
    }

    /// Returns the expression with the given node index in the file of
    /// `unit`.
    pub(crate) fn expr_at(&self, unit: UnitId, node: usize) -> R<crate::ast::Expr<'c>> {
        let file = self.unit_file(unit);
        self.tree(file)
            .node(node)
            .and_then(crate::ast::Expr::cast)
            .ok_or_else(|| self.bug(file, Span { start: 0, end: 0 }, "an expression is missing"))
    }

    /// Returns an error for a state that the checker rules out.
    pub(crate) fn bug(&self, file: FileId, span: Span, what: &str) -> Stop {
        Stop::Stop(Box::new(FileDiagnostic {
            file: Some(file),
            diagnostic: Diagnostic::error("E0600", span, format!("internal error: {what}"))
                .with_note("the checker accepted a program that cannot be evaluated"),
        }))
    }

    /// Returns an error that stops evaluation, with the calls that led to
    /// it as labels.
    pub(crate) fn stop(&self, at: SourceSpan, diagnostic: Diagnostic) -> Stop {
        let mut diagnostic = diagnostic;
        if matches!(diagnostic.code, "E0611" | "E0612")
            && let Some((_, raise)) = diagnostic
                .help
                .as_deref()
                .and_then(|h| h.split_once(", or "))
            && self.grows_accumulator(at).is_some()
        {
            diagnostic.help = Some(format!(
                "build the list in linear time with a comprehension, `map` or a `for` statement, or {raise}"
            ));
        }
        for (called, site) in self.tables.calls.iter().rev().take(SHOWN_CALLS) {
            let name = match called {
                Called::Function(g) => self.c.globals[g.index()].name.as_str(),
                Called::Lambda => "fn",
            };
            diagnostic = diagnostic.with_label(
                Some(site.file),
                site.span,
                format!("in this call of `{name}`"),
            );
        }
        Stop::Stop(Box::new(FileDiagnostic {
            file: Some(at.file),
            diagnostic,
        }))
    }

    pub(crate) fn fail(
        &self,
        at: SourceSpan,
        code: &'static str,
        message: impl Into<String>,
    ) -> Stop {
        self.stop(at, Diagnostic::error(code, at.span, message))
    }

    /// Counts one evaluation step.
    pub(crate) fn step(&mut self, at: SourceSpan) -> R<()> {
        self.check_cancelled(at)?;
        self.charge(1, at)
    }

    /// Stops the evaluation with `E0616` when the host cancelled the call or
    /// its deadline passed.
    #[inline]
    pub(crate) fn check_cancelled(&self, at: SourceSpan) -> R<()> {
        if self.is_cancelled() {
            return Err(self.cancelled(at));
        }
        Ok(())
    }

    /// Returns whether the host cancelled the call or its deadline passed.
    pub(crate) fn is_cancelled(&self) -> bool {
        let cancelled = self
            .cancel
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed));
        cancelled
            || self
                .deadline
                .is_some_and(|deadline| std::time::Instant::now() >= deadline)
    }

    /// Runs `work`, which matches with the memory of the evaluation and asks
    /// whether to stop.
    pub(crate) fn with_scratch<T>(
        &mut self,
        at: SourceSpan,
        work: impl FnOnce(&mut Scratch, &mut dyn FnMut() -> bool) -> Result<T, Stopped>,
    ) -> R<T> {
        let mut scratch = std::mem::take(&mut self.tables.scratch);
        let result = work(&mut scratch, &mut || self.is_cancelled());
        self.tables.scratch = scratch;
        result.map_err(|Stopped| self.cancelled(at))
    }

    /// Returns the error of an evaluation that was cancelled or passed its
    /// deadline.
    pub(crate) fn cancelled(&self, at: SourceSpan) -> Stop {
        let cancelled = self
            .cancel
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed));
        let what = if cancelled {
            "the host cancelled the evaluation"
        } else {
            "the evaluation passed its deadline"
        };
        self.stop(at, Diagnostic::error("E0616", at.span, what))
    }

    /// Checks the cancellation flag and the deadline every 4096 iterations
    /// of a loop over values.
    ///
    /// A built-in function that walks a collection is one step of the
    /// evaluation, so without this a token tripped during it would be
    /// observed only when it returns.
    #[inline]
    pub(crate) fn loop_check(&self, index: usize, at: SourceSpan) -> R<()> {
        if index.is_multiple_of(4096) {
            self.check_cancelled(at)
        } else {
            Ok(())
        }
    }

    /// Sorts `items` with `order`, checking the cancellation flag and the
    /// deadline every 1024 comparisons.
    ///
    /// A sort is one step of the evaluation, so a token tripped while it
    /// runs would otherwise be observed only when it returns. The bound
    /// keeps a cancelled call within the time one comparison loop takes.
    pub(crate) fn sort_by<T>(
        &self,
        items: &mut [T],
        at: SourceSpan,
        order: impl Fn(&T, &T) -> std::cmp::Ordering,
    ) -> R<()> {
        let mut comparisons = 0u32;
        let mut stopped = false;
        items.sort_by(|a, b| {
            comparisons = comparisons.wrapping_add(1);
            if !stopped && comparisons.is_multiple_of(1024) {
                stopped = self.is_cancelled();
            }
            if stopped {
                std::cmp::Ordering::Equal
            } else {
                order(a, b)
            }
        });
        if stopped {
            return Err(self.cancelled(at));
        }
        Ok(())
    }

    /// Counts `n` evaluation steps.
    pub(crate) fn charge(&mut self, n: u64, at: SourceSpan) -> R<()> {
        self.steps = self.steps.saturating_add(n);
        if self.steps > self.limits.steps {
            return Err(self.stop(
                at,
                Diagnostic::error(
                    "E0611",
                    at.span,
                    format!("evaluation needs more than {} steps", self.limits.steps),
                )
                .with_help("make the computation smaller, or raise the step limit"),
            ));
        }
        Ok(())
    }

    /// Runs `work`, whose result the evaluation keeps, so that doing the work
    /// around it again does not charge for it again.
    pub(crate) fn keep<T>(&mut self, work: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let before = self.spent();
        let result = work(self)?;
        self.kept = Spent {
            steps: self.steps.saturating_sub(before.steps),
            bytes: self.bytes.saturating_sub(before.bytes),
        };
        Ok(result)
    }

    /// Returns what the evaluation was charged so far, apart from the results
    /// it keeps.
    pub(crate) fn spent(&self) -> Spent {
        Spent {
            steps: self.steps,
            bytes: self.bytes,
        }
        .since(self.kept)
    }

    /// Charges work that is not done again, because its result is known, as
    /// if it was done.
    pub(crate) fn charge_again(&mut self, spent: Spent, at: SourceSpan) -> R<()> {
        self.hold(spent.bytes, at)?;
        self.charge(spent.steps, at)
    }

    /// Enters one level of nesting.
    pub(crate) fn enter(&mut self, at: SourceSpan) -> R<()> {
        self.nesting += 1;
        if self.nesting > self.depth {
            return Err(self.stop(
                at,
                Diagnostic::error(
                    "E0617",
                    at.span,
                    format!("evaluation nests more than {} levels deep", self.depth),
                )
                .with_help("flatten the chain of calls or of `self` dependencies, or raise the depth limit"),
            ));
        }
        Ok(())
    }

    pub(crate) fn leave(&mut self) {
        self.nesting = self.nesting.saturating_sub(1);
    }

    fn too_large(&self, at: SourceSpan, what: String) -> Stop {
        self.stop(
            at,
            Diagnostic::error("E0612", at.span, what)
                .with_help("make the value smaller, or raise the size limits"),
        )
    }

    /// Counts `bytes` towards the size of the values built, and a step for
    /// each 64 of them.
    pub(crate) fn allocate(&mut self, bytes: u64, at: SourceSpan) -> R<()> {
        self.hold(bytes, at)?;
        self.charge(bytes / 64, at)
    }

    /// Counts `bytes` towards the size of the values built, for work whose
    /// steps are charged by its parts.
    pub(crate) fn hold(&mut self, bytes: u64, at: SourceSpan) -> R<()> {
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > self.limits.value_bytes {
            return Err(self.size_limit(at));
        }
        Ok(())
    }

    /// Returns the failure of values that do not fit under the size limit.
    pub(crate) fn size_limit(&self, at: SourceSpan) -> Stop {
        self.too_large(
            at,
            format!(
                "evaluation builds more than {} bytes of values",
                self.limits.value_bytes
            ),
        )
    }

    /// Returns the number of bytes of values that still fit under the size
    /// limit.
    pub(crate) fn value_budget(&self) -> u64 {
        self.limits.value_bytes.saturating_sub(self.bytes)
    }

    /// Checks a collection's length and depth against the limits, without
    /// charging them.
    pub(crate) fn check_collection(&self, len: usize, depth: u32, at: SourceSpan) -> R<()> {
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        if len > self.limits.collection_len {
            return Err(self.too_large(
                at,
                format!(
                    "a collection has more than {} elements",
                    self.limits.collection_len
                ),
            ));
        }
        if depth > self.depth {
            return Err(self.depth_stop(at));
        }
        Ok(())
    }

    /// Returns the failure of a value that nests deeper than the depth
    /// limit.
    pub(crate) fn depth_stop(&self, at: SourceSpan) -> Stop {
        self.stop(
            at,
            Diagnostic::error(
                "E0617",
                at.span,
                format!("a value nests more than {} levels deep", self.depth),
            )
            .with_help("make the value shallower, or raise the depth limit"),
        )
    }

    /// Checks a string's length against the limit, without charging it.
    pub(crate) fn check_string(&self, len: usize, at: SourceSpan) -> R<()> {
        if u64::try_from(len).unwrap_or(u64::MAX) > self.limits.string_bytes {
            return Err(self.too_large(
                at,
                format!("a string is longer than {} bytes", self.limits.string_bytes),
            ));
        }
        Ok(())
    }

    /// Checks a total step and byte cost against the remaining limits,
    /// without charging it.
    pub(crate) fn check_budget(&self, steps: u64, bytes: u64, at: SourceSpan) -> R<()> {
        if self.steps.saturating_add(steps) > self.limits.steps {
            return Err(self.stop(
                at,
                Diagnostic::error(
                    "E0611",
                    at.span,
                    format!("evaluation needs more than {} steps", self.limits.steps),
                )
                .with_help("make the computation smaller, or raise the step limit"),
            ));
        }
        if self.bytes.saturating_add(bytes) > self.limits.value_bytes {
            return Err(self.too_large(
                at,
                format!(
                    "evaluation builds more than {} bytes of values",
                    self.limits.value_bytes
                ),
            ));
        }
        Ok(())
    }

    fn collection(&mut self, len: usize, depth: u32, at: SourceSpan) -> R<()> {
        self.check_collection(len, depth, at)?;
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        self.charge(len.saturating_add(len / 4), at)?;
        self.hold(collection_bytes(len), at)
    }

    /// Checks that a collection of `len` elements may be built, before
    /// building it.
    pub(crate) fn reserve(&mut self, len: u64, at: SourceSpan) -> R<()> {
        if len > self.limits.collection_len {
            return Err(self.too_large(
                at,
                format!(
                    "a collection has more than {} elements",
                    self.limits.collection_len
                ),
            ));
        }
        Ok(())
    }

    /// Charges for reading the strings among `values`, a step for each 64
    /// bytes of each of them.
    pub(crate) fn charge_texts<'a>(
        &mut self,
        values: impl IntoIterator<Item = &'a Val>,
        at: SourceSpan,
    ) -> R<()> {
        let steps = values
            .into_iter()
            .map(|value| match value {
                Val::Str(text) | Val::FnName(text) => text.len(),
                Val::Path(path) => path.rel.len(),
                Val::Symbol(symbol) => symbol.text.len(),
                Val::Ref(target) => target.label.len(),
                _ => 0,
            })
            .fold(0u64, |steps, len| steps.saturating_add(len as u64 / 64));
        self.charge(steps, at)
    }

    /// Returns whether two values are equal. It charges a step for each pair
    /// of parts it compares, and for their texts.
    pub(crate) fn equals(&mut self, lhs: &Val, rhs: &Val, at: SourceSpan) -> R<bool> {
        lhs.try_equals(rhs, &mut |steps| {
            self.check_cancelled(at)?;
            self.charge(steps, at)
        })
    }

    /// Returns the size of `value`.
    pub(crate) fn size(&self, value: &Val) -> Size {
        value.size(&self.c.types, &self.c.spec.import_roots)
    }

    /// Charges for turning `value` into another form, such as the output, an
    /// argument of a host function or a text, before any part of it is built.
    pub(crate) fn charge_copy(&mut self, value: &Val, at: SourceSpan) -> R<()> {
        let size = self.size(value);
        self.charge(size.parts, at)?;
        self.hold(size.bytes(), at)
    }

    /// Reserves a single byte payload after charging its exact size and checking cancellation.
    fn byte_buffer(&mut self, len: usize, at: SourceSpan) -> R<Vec<u8>> {
        self.check_cancelled(at)?;
        self.allocate(len as u64, at)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| self.size_limit(at))?;
        Ok(bytes)
    }

    /// Copies a byte sequence after charging its size to the value budget.
    pub(crate) fn new_bytes(&mut self, source: &[u8], at: SourceSpan) -> R<Val> {
        let mut bytes = self.byte_buffer(source.len(), at)?;
        bytes.extend_from_slice(source);
        Ok(Val::Bytes(Rc::new(bytes)))
    }

    pub(crate) fn new_str(
        &mut self,
        text: impl AsRef<str> + Into<Rc<str>>,
        at: SourceSpan,
    ) -> R<Val> {
        let len = text.as_ref().len();
        self.check_string(len, at)?;
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        self.allocate(len, at)?;
        Ok(Val::Str(text.into()))
    }

    /// Builds the name of a top-level function, which is data, and charges
    /// its bytes.
    pub(crate) fn new_fn_name(&mut self, text: String, at: SourceSpan) -> R<Val> {
        self.check_string(text.len(), at)?;
        let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
        self.allocate(len, at)?;
        Ok(Val::FnName(text.into()))
    }

    /// Checks that a string of `len` bytes may be built, before building
    /// it.
    pub(crate) fn reserve_str(&mut self, len: usize, at: SourceSpan) -> R<()> {
        self.check_string(len, at)
    }

    /// Returns how deeply a collection holding `items` nests and its size, with
    /// `text` bytes of names, checking the cancellation flag as it scans.
    pub(crate) fn extent<'a>(
        &self,
        items: impl IntoIterator<Item = &'a Val>,
        text: u64,
        at: SourceSpan,
    ) -> R<(u32, Size)> {
        let (mut depth, mut size) = (0, Size::scalar(text));
        for (i, item) in items.into_iter().enumerate() {
            self.loop_check(i, at)?;
            if let Val::Int(_) = item {
                size.parts = size.parts.saturating_add(1);
                continue;
            }
            depth = depth.max(item.depth());
            let inner = self.size(item);
            size.parts = size.parts.saturating_add(inner.parts);
            size.text = size.text.saturating_add(inner.text);
        }
        Ok((depth.saturating_add(1), size))
    }

    /// Returns what [`Eval::extent`] does for a map with `entries`.
    pub(crate) fn map_extent(&self, entries: &[(Val, Val)], at: SourceSpan) -> R<(u32, Size)> {
        let keys = entries.iter().map(|(key, _)| self.size(key).text);
        let keys = keys.fold(0, u64::saturating_add);
        self.extent(entries.iter().map(|(_, v)| v), keys, at)
    }

    /// Returns how far a value built from `items` depends on an unknown one,
    /// which only a validation has.
    fn holds<'a>(&self, items: impl IntoIterator<Item = &'a Val>) -> Holds {
        if self.validation.is_none() {
            return Holds::Known;
        }
        items.into_iter().map(Val::holds).max().unwrap_or_default()
    }

    /// Removes adjacent equal values and releases their storage, checking the
    /// cancellation flag as it scans.
    fn dedup_sorted(&self, items: &mut Vec<Val>, at: SourceSpan) -> R<()> {
        let mut write = 0;
        for read in 0..items.len() {
            self.loop_check(read, at)?;
            if write == 0 || !items[write - 1].equals(&items[read]) {
                items.swap(write, read);
                write += 1;
            }
        }
        items.truncate(write);
        items.shrink_to_fit();
        Ok(())
    }

    /// Checks and charges for the list of `start..end` as building it does.
    fn charge_range(&mut self, start: i64, end: i64, at: SourceSpan) -> R<()> {
        let len = i128::from(end) - i128::from(start);
        let len = u64::try_from(len.max(0)).unwrap_or(u64::MAX);
        self.reserve(len, at)?;
        if len > 0 {
            self.check_cancelled(at)?;
        }
        self.collection(usize::try_from(len).unwrap_or(usize::MAX), 1, at)
    }

    pub(crate) fn new_list(&mut self, items: Vec<Val>, at: SourceSpan) -> R<Val> {
        let (depth, size) = self.extent(&items, 0, at)?;
        self.collection(items.len(), depth, at)?;
        let holds = self.holds(&items);
        Ok(Val::List(Rc::new(Seq {
            items,
            depth,
            size,
            holds,
        })))
    }

    /// Finishes `list`, whose elements were added one by one, as
    /// [`Eval::new_list`] does.
    fn finish_list(&mut self, mut list: Rc<Seq>, at: SourceSpan) -> R<Val> {
        let (depth, size) = self.extent(&list.items, 0, at)?;
        self.collection(list.items.len(), depth, at)?;
        let holds = self.holds(&list.items);
        match Rc::get_mut(&mut list) {
            Some(seq) => {
                (seq.depth, seq.size, seq.holds) = (depth, size, holds);
                Ok(Val::List(list))
            }
            None => Err(self.bug(at.file, at.span, "a list is shared before it is built")),
        }
    }

    /// Builds a set from elements in any order. One that holds an unknown may
    /// equal another, so the set is then unknown as a whole.
    pub(crate) fn new_set(&mut self, mut items: Vec<Val>, at: SourceSpan) -> R<Val> {
        let holds = self.holds(&items);
        if holds == Holds::Unknown {
            return Ok(Val::Unknown);
        }
        self.charge_texts(&items, at)?;
        self.sort_by(&mut items, at, |a, b| a.order(b))?;
        self.dedup_sorted(&mut items, at)?;
        let (depth, size) = self.extent(&items, 0, at)?;
        self.collection(items.len(), depth, at)?;
        Ok(Val::Set(Rc::new(Seq {
            items,
            depth,
            size,
            holds,
        })))
    }

    /// Builds a map from entries whose keys are distinct.
    pub(crate) fn new_map(&mut self, mut entries: Vec<(Val, Val)>, at: SourceSpan) -> R<Val> {
        self.charge_texts(entries.iter().map(|(key, _)| key), at)?;
        self.sort_by(&mut entries, at, |a, b| a.0.order(&b.0))?;
        let (depth, size) = self.map_extent(&entries, at)?;
        self.collection(entries.len(), depth, at)?;
        let holds = self.holds(entries.iter().map(|(_, v)| v));
        Ok(Val::Map(Rc::new(MapVal {
            entries,
            depth,
            size,
            holds,
        })))
    }

    pub(crate) fn new_struct(&mut self, id: StructId, fields: Vec<Val>, at: SourceSpan) -> R<Val> {
        self.new_struct_set(id, fields, None, at)
    }

    /// Builds a struct value, with which fields were set rather than
    /// defaulted, or `None` when all were.
    pub(crate) fn new_struct_set(
        &mut self,
        id: StructId,
        fields: Vec<Val>,
        set: Option<Vec<bool>>,
        at: SourceSpan,
    ) -> R<Val> {
        let (depth, size) = self.extent(&fields, self.c.types.struct_text(id), at)?;
        self.collection(fields.len(), depth, at)?;
        let holds = self.holds(&fields);
        Ok(Val::Struct(Rc::new(StructVal {
            id,
            decl: self.c.types.structs[id.index()].decl.unwrap_or(id),
            fields,
            set: set.map(Rc::from),
            depth,
            size,
            holds,
        })))
    }

    pub(crate) fn new_variant(
        &mut self,
        sum: SumId,
        index: usize,
        fields: Option<Vec<Val>>,
        at: SourceSpan,
    ) -> R<Val> {
        let set = fields.as_ref().map(|f| vec![true; f.len()]);
        self.new_variant_set(sum, index, fields.zip(set), at)
    }

    /// Builds a variant, with its payload fields and which of them were
    /// given rather than defaulted.
    pub(crate) fn new_variant_set(
        &mut self,
        sum: SumId,
        index: usize,
        payload: Option<(Vec<Val>, Vec<bool>)>,
        at: SourceSpan,
    ) -> R<Val> {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        let decl = self.c.types.sums[sum.index()].decl.unwrap_or(sum);
        let Some((fields, set)) = payload else {
            return Ok(Val::Tag(sum, decl, index));
        };
        let names = self.c.types.variant_text(sum, index);
        let (depth, size) = self.extent(&fields, names, at)?;
        self.collection(fields.len(), depth, at)?;
        let holds = self.holds(&fields);
        Ok(Val::Variant(Rc::new(VariantVal {
            sum,
            decl,
            index,
            fields,
            set,
            depth,
            size,
            holds,
        })))
    }

    /// Evaluates every top-level `let` in an order where each comes after
    /// the declarations it uses.
    pub(crate) fn globals_in_order(&mut self, track: bool) -> R<()> {
        let order = self.order;
        for &g in order {
            #[cfg(test)]
            crate::work::count();
            if self.globals.get(g).is_some() || !self.c.is_evaluated_first(g) {
                continue;
            }
            if self.frozen.is_some_and(|values| values.contains_key(&g)) {
                continue;
            }
            if track {
                self.record.push_scope();
            }
            let value = match self.tables.inputs.remove(&g) {
                Some(input) => self.host_input(g, &input)?,
                None => self.global_let(g, &[])?,
            };
            if track {
                let own = self.record.pop_scope();
                self.tables.records.insert(g, own);
            }
            self.globals.set(g, value);
        }
        Ok(())
    }

    /// Returns the calls and reads this evaluation made, and leaves an empty
    /// record behind.
    pub(crate) fn take_record(&mut self) -> Record {
        #[cfg(any(test, fuzzing))]
        self.note_spent();
        self.record.take_all()
    }

    /// Tells the counters for tests what this evaluation was charged.
    #[cfg(any(test, fuzzing))]
    pub(crate) fn note_spent(&self) {
        crate::work::note_spent(self.steps, self.bytes);
    }

    /// Returns the value of every top-level `let` that was evaluated, for a
    /// prepared program to freeze.
    pub(crate) fn freeze(&self) -> BTreeMap<GlobalId, Val> {
        self.globals.copied()
    }

    /// Evaluates the value of a top-level `let`, checking it against its
    /// annotation.
    /// A validation leaves the value unknown where the application may give
    /// another one than the written one.
    pub(crate) fn global_let(&mut self, g: GlobalId, frames: &[merge::Frame]) -> R<Val> {
        if self.validation.is_some() && self.c.let_from_application(g) {
            return Ok(Val::Unknown);
        }
        let global = &self.c.globals[g.index()];
        let file = global.file;
        let Some(unit) = self.file_unit(file) else {
            return Err(self.bug(file, global.span, "a declaration has no unit"));
        };
        let decl = self
            .tree(file)
            .node(global.node)
            .and_then(crate::ast::Let::cast);
        let Some(value) = decl.and_then(crate::ast::Let::value) else {
            return Err(self.bug(file, global.span, "a `let` has no value"));
        };
        let cx = expr::Cx {
            unit,
            file,
            env: Env::default(),
            frames,
        };
        let val = self.statement_unit(&cx, value)?;
        if let Some(annotation) = self.c.let_annotation(g) {
            self.refine(
                annotation,
                &val,
                SourceSpan {
                    file,
                    span: value.syntax().span(),
                },
            )?;
        }
        Ok(val)
    }

    /// Copies a frozen value into this evaluation the first time a call
    /// reads it, once per call and under the call's limits.
    fn thaw(&mut self, g: GlobalId, at: SourceSpan) -> R<Val> {
        let values: Option<&'c BTreeMap<GlobalId, Frozen>> = self.frozen;
        let Some(frozen) = values.and_then(|values| values.get(&g)) else {
            return Err(self.bug(at.file, at.span, "a frozen binding is missing"));
        };
        frozen.check(self, at)?;
        let value = self.keep(|eval| frozen.to_val(eval, at))?;
        if let Some(record) = self.frozen_records.and_then(|records| records.get(&g)) {
            self.record.to_cumulative(record);
        }
        self.globals.set(g, value.clone());
        Ok(value)
    }

    /// Returns the value of a top-level `let` or function.
    pub(crate) fn global(
        &mut self,
        g: GlobalId,
        at: SourceSpan,
        frames: &[merge::Frame],
    ) -> R<Val> {
        if let Some(value) = self.globals.get(g).cloned() {
            if let Some(record) = self.tables.records.get(&g) {
                self.record.dependency(record);
            }
            return Ok(value);
        }
        if self.frozen.is_some_and(|values| values.contains_key(&g)) {
            return self.thaw(g, at);
        }
        if self.c.is_fn(g) {
            return Ok(Val::Fn(Rc::new(FnVal::Global(g))));
        }
        let root = [merge::Frame::Node(NodeId::ROOT)];
        let frames = match self.c.let_reads(g) {
            true if frames.is_empty() => &root[..],
            true => &frames[..1],
            false => frames,
        };
        let value = self.keep(|eval| eval.global_let(g, frames))?;
        self.globals.set(g, value.clone());
        Ok(value)
    }
}

#[cfg(test)]
#[path = "eval_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "eval/baseline_tests.rs"]
mod baseline_tests;
