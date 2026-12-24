//! Validating a program without the application that runs it.
//!
//! A validation runs the evaluator with [`Val::Unknown`] in place of every
//! value that only the application can supply. An expression whose result
//! depends on such a value is unknown too. A statement that depends on one
//! runs its bodies without reporting their errors, and what they contribute
//! may only make values unknown. A check of an evaluation fails here only
//! when it fails for every value that an unknown may stand for. An error
//! other than a limit therefore means that every evaluation fails, possibly
//! earlier and with another error.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use super::finish::UNKNOWN_MESSAGE;
use super::merge::{NodeId, Seg};
use super::val::{Holds, PartId, Val};
use super::{Eval, Limits, R, Stop, sorted};
use crate::check::Checked;
use crate::check::builtins::Builtin;
use crate::check::model::UnitId;
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic};
use crate::span::SourceSpan;
use crate::syntax::{NodeKind, SyntaxNode};
use crate::value::AttrPath;

/// A syntax node, by its unit and its index.
type Site = (UnitId, usize);

/// What a validation tracks beside the state of an evaluation.
#[derive(Debug, Default)]
pub(crate) struct Validation {
    /// Whether the host was built from an interface, which has no parser
    /// for its symbols.
    pub(crate) interface: bool,
    /// Whether an evaluation may not run the current statement, because one
    /// around it depends on an unknown value.
    possible: bool,
    /// Whether a body may or may not include another one, so that it is
    /// uncertain which `default(...)` an including body overrides.
    includes_possibly: bool,
    /// Whether a part captured an unknown value, so that two parts of one
    /// expression may or may not be the same part.
    ambiguous: bool,
    /// The expression that made each part, by the identity of the part,
    /// and whether the part captured an unknown value.
    parts: Vec<(Site, bool)>,
    /// The parts included into each block, by the expression that made
    /// them, and whether one of them captured an unknown value.
    included: BTreeMap<(Vec<Seg>, Site), bool>,
    /// Whether a document held a symbol that no parser could judge.
    met_symbol: Cell<bool>,
    /// Whether each code that was left out holds a `try` of the function
    /// around it, by its unit and syntax node.
    returns: BTreeMap<Site, bool>,
}

impl Validation {
    /// Records the part `id` that the expression `site` made.
    pub(crate) fn part(&mut self, id: u32, site: Site, holds: Holds) {
        let captured = holds != Holds::Known;
        self.ambiguous |= captured;
        if id as usize == self.parts.len() {
            self.parts.push((site, captured));
        }
    }
}

impl Checked {
    /// Evaluates the program without the application, and reports errors
    /// only when every evaluation of it would fail.
    ///
    /// A host function in an interface has no body, so an evaluation cannot
    /// call it. Validation calls none. It evaluates the program as far as
    /// the files alone decide, with every value that
    /// only the application can supply **unknown**: the result of every
    /// call of a host function or a method, the annotated top-level `let`s
    /// of host modules, whose values the host may give, every value of an
    /// opaque type, and, for a host built from an interface, every symbol
    /// and every top-level `let` of a host module. An expression whose
    /// result depends on an unknown value is unknown, and so is an attribute
    /// that a statement that depends on one may change. The bodies of such a
    /// statement run, but their errors are not reported. No host function
    /// is called, for any host. The parser of a symbol type does run, except
    /// for a host built from an interface.
    ///
    /// An opaque field of the root is unknown too, and so is the result of
    /// all code that an evaluation refuses to run because it reads one.
    ///
    /// An error is reported only when every evaluation of the whole program
    /// fails, whatever the functions of the application return. Such an
    /// evaluation may stop earlier, with another error than the reported
    /// one. `Ok(())` does not mean that a file is right: an error that
    /// depends on an unknown value is not reported, and [`Checked::eval`]
    /// may still find it. A library root has only its top-level `let`s to
    /// evaluate.
    ///
    /// The implicit parts of the host are evaluated as [`Checked::eval`]
    /// evaluates them, also those of an interface. One that
    /// [`Host::push_data_part`] added may set anything, so its text is not
    /// read. A reference is checked only when the host has no implicit
    /// reference targets for its struct. An interface that an older Stav
    /// wrote does not say which implicit parts and targets the application
    /// has. A validation against it assumes a part that may set anything,
    /// and checks no reference.
    ///
    /// Reaching a limit stops validation. That is not an error of the
    /// program, because the application evaluates it under its own limits
    /// and with other work to do. [`Diagnostic::is_limit`] tells such a
    /// diagnostic from an error.
    ///
    /// [`Host::push_data_part`]: crate::Host::push_data_part
    ///
    /// # Errors
    ///
    /// Returns the diagnostics of the check when the program does not
    /// check, and otherwise the errors that make every evaluation fail, in
    /// the form that [`Checked::eval`] gives them. When
    /// validation reaches a limit, it returns the errors that it found
    /// before and the diagnostic of the limit, which is `E0611`, `E0612` or
    /// `E0617`.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, Limits, MemoryLoader};
    ///
    /// let interface = "#! interface 1 stav 0.6.0\n#! root Config\n\n\
    ///                  struct Config {\n  port: Int where 1..=65535 = 8080\n  \
    ///                  cols: Int where 1..=65535 = 80\n}\n\n\
    ///                  #! module app/ui\n\nfn width(Str) -> Int\n";
    /// let codes = |source: &str| -> Result<Vec<&'static str>, stav::Diagnostics> {
    ///     let loader = MemoryLoader::new().with_file("app/main.stav", source);
    ///     let (host, mut root) = Host::from_interface("app.stav", interface, loader)?;
    ///     root.entries.push("app/main.stav".into());
    ///     root.import_roots.push(ImportRoot::new("app"));
    ///     Ok(match stav::check(&host, &root)?.validate(&Limits::default()) {
    ///         Ok(()) => Vec::new(),
    ///         Err(errors) => errors.iter().map(|e| e.diagnostic.code).collect(),
    ///     })
    /// };
    /// assert_eq!(codes("port = 70000\n")?, ["E0803"]);
    /// assert!(codes("import \"app/ui\" as ui\ncols = ui.width(\"x\")\n")?.is_empty());
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn validate(&self, limits: &Limits) -> Result<(), Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        let mut eval = Eval::new(self, *limits, self.root.zip(self.root_ty), None, None);
        eval.validation = Some(Validation {
            interface: self.is_from_interface(),
            ..Validation::default()
        });
        eval.selection.paths = vec![AttrPath::root()];
        let stopped = match eval.run_validation() {
            Ok(()) => None,
            Err(stop) => Some(eval.stop_diagnostic(stop)),
        };
        #[cfg(any(test, fuzzing))]
        eval.note_spent();
        let mut items = eval.errors;
        items.extend(stopped);
        if items.is_empty() {
            return Ok(());
        }
        Err(Diagnostics {
            files: self.named_sources(),
            items: sorted(items),
        })
    }
}

impl Eval<'_> {
    fn run_validation(&mut self) -> R<()> {
        self.globals_in_order(false)?;
        if self.root.is_none() {
            return Ok(());
        }
        let pending = self.bodies()?;
        let found = self.merge_all(pending, &[Vec::new()])?;
        if !self.errors.is_empty() {
            return Ok(());
        }
        self.final_refinements(NodeId::ROOT)?;
        if let Some((_, root)) = found.first() {
            self.charge(self.size(root).parts, self.node_at(NodeId::ROOT))?;
            self.check_refs(root, None)?;
        }
        Ok(())
    }

    fn stop_diagnostic(&self, stop: Stop) -> FileDiagnostic {
        match stop {
            Stop::Stop(stop) => *stop,
            Stop::Return(_) => {
                let at = self.root_span();
                FileDiagnostic {
                    file: Some(at.file),
                    diagnostic: Diagnostic::error(
                        "E0600",
                        at.span,
                        "internal error: a `try` returned past its function",
                    ),
                }
            }
        }
    }

    /// Gives up the value of an expression because the code of `skipped`,
    /// which belongs to it, depends on an unknown value and does not run.
    ///
    /// # Errors
    ///
    /// A `try` in that code may have returned from the function around it.
    /// The function then ends here with an unknown result, because an error
    /// further on is not certain.
    pub(crate) fn left_out<'a>(
        &mut self,
        unit: UnitId,
        skipped: impl IntoIterator<Item = SyntaxNode<'a>>,
    ) -> R<Val> {
        let Some(validation) = &mut self.validation else {
            return Ok(Val::Unknown);
        };
        for node in skipped {
            let returns = validation
                .returns
                .entry((unit, node.index()))
                .or_insert_with(|| holds_try(node));
            if *returns {
                return Err(Stop::Return(Val::Unknown));
            }
        }
        Ok(Val::Unknown)
    }

    /// Returns `stop`, which ended a walk that had found the errors `found`.
    /// When it is the failure of a limit, a validation keeps those errors.
    /// An evaluation drops them.
    pub(crate) fn keep_found(
        &mut self,
        stop: Stop,
        found: impl IntoIterator<Item = FileDiagnostic>,
    ) -> Stop {
        if self.validation.is_some()
            && let Stop::Stop(limit) = &stop
            && limit.diagnostic.is_limit()
        {
            self.errors.extend(found);
        }
        stop
    }

    /// Returns whether a symbol in a document is unknown, and records that
    /// the document held one.
    pub(crate) fn symbol_is_unknown(&self) -> bool {
        let Some(validation) = self.validation.as_ref().filter(|v| v.interface) else {
            return false;
        };
        validation.met_symbol.set(true);
        true
    }

    /// Returns whether a document held an unknown symbol since the last
    /// call.
    pub(crate) fn met_unknown_symbol(&self) -> bool {
        self.validation
            .as_ref()
            .is_some_and(|v| v.met_symbol.take())
    }

    /// Sets whether the code that runs next is code that an evaluation may
    /// not run, and returns whether the code before it was.
    pub(crate) fn set_possible(&mut self, possible: bool) -> bool {
        match &mut self.validation {
            Some(validation) => std::mem::replace(&mut validation.possible, possible),
            None => false,
        }
    }

    /// Returns whether an evaluation may not run the current code.
    pub(crate) fn is_possible(&self) -> bool {
        self.validation.as_ref().is_some_and(|v| v.possible)
    }

    /// Records that a body may or may not include another one.
    pub(crate) fn include_possibly(&mut self) {
        if let Some(validation) = &mut self.validation {
            validation.includes_possibly = true;
        }
    }

    /// Returns whether the part `id` captured an unknown value, so that
    /// another part with that identity may differ from it.
    pub(crate) fn captured_unknown(&self, id: PartId) -> bool {
        let (Some(validation), PartId::Value(id)) = (&self.validation, id) else {
            return false;
        };
        let part = validation.parts.get(id as usize);
        part.is_some_and(|&(_, captured)| captured)
    }

    /// Records that the part `id` is included into the block at `base`, and
    /// returns whether it may be the same part as an earlier one there
    /// without being certain to be: one expression made both, and one of
    /// them captured an unknown value. The block then holds its
    /// contributions once or twice.
    pub(crate) fn repeats_unknown(&mut self, base: &[Seg], id: PartId) -> bool {
        let (Some(validation), PartId::Value(id)) = (&mut self.validation, id) else {
            return false;
        };
        let Some(&(site, captured)) = validation.parts.get(id as usize) else {
            return false;
        };
        let key = (base.to_vec(), site);
        let Some(earlier) = validation.included.get_mut(&key) else {
            validation.included.insert(key, captured);
            return false;
        };
        *earlier |= captured;
        *earlier
    }

    /// Returns whether it is uncertain which of `winners`, contributions of
    /// priority `default`, the body of another one overrides.
    pub(crate) fn inclusion_is_unknown(&self, winners: &[u32]) -> bool {
        let Some(validation) = &self.validation else {
            return false;
        };
        let bodies = || -> BTreeSet<Option<u32>> {
            winners
                .iter()
                .map(|&id| self.merge.contrib(id).body)
                .collect()
        };
        winners.len() > 1
            && (validation.ambiguous || validation.includes_possibly && bodies().len() > 1)
    }

    /// Returns the result of a built-in function when one of `values` holds
    /// an unknown, or `None` when it runs as usual: a priority marker, and
    /// `len` and `nonEmpty` of a collection whose length is known.
    pub(crate) fn unknown_builtin(
        &self,
        b: Builtin,
        values: &[Val],
        at: SourceSpan,
    ) -> Option<R<Val>> {
        match b {
            Builtin::Default | Builtin::Force | Builtin::Exact | Builtin::Remove => None,
            Builtin::Len | Builtin::NonEmpty if matches!(values, [Val::List(_) | Val::Map(_)]) => {
                None
            }
            Builtin::Fail => Some(Err(self.fail(
                at,
                "E0608",
                format!("evaluation failed: {}", UNKNOWN_MESSAGE),
            ))),
            _ => Some(Ok(Val::Unknown)),
        }
    }
}

/// Returns whether `node` holds a `try` that returns from the function
/// around it. One inside a lambda returns from the lambda, and a part holds
/// none.
fn holds_try(node: SyntaxNode<'_>) -> bool {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        match node.kind() {
            NodeKind::TryExpr => return true,
            NodeKind::Lambda | NodeKind::PartExpr => {}
            _ => stack.extend(node.children()),
        }
    }
    false
}

#[cfg(test)]
#[path = "validate_tests.rs"]
mod tests;
