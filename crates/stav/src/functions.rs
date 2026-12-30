//! The functions of a checked program that a host can call.

use std::collections::BTreeSet;

use crate::call::callable;
use crate::check::decls::GlobalKind;
use crate::check::types::{GlobalId, Type};
use crate::check::{Checked, address};
use crate::span::SourceSpan;

/// A function that a host can call, as [`Checked::functions`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FunctionInfo {
    /// The address that [`Program::function_dyn`](crate::Program::function_dyn)
    /// and a value of the type `FnName` take: the name of a function of an
    /// entry file, or `alias.name` for one of a module that an entry file
    /// imports.
    pub address: String,
    /// The parameters in declaration order.
    pub params: Vec<ParamInfo>,
    /// The type of the result, written like [`ParamInfo::ty`].
    pub result: String,
    /// The doc comment, without the `##` markers.
    pub doc: Option<String>,
    /// The name in the declaration.
    pub definition: SourceSpan,
}

/// A parameter of a [`FunctionInfo`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParamInfo {
    /// The name of the parameter.
    pub name: String,
    /// The declared type, as
    /// [`FunctionDyn::params`](crate::FunctionDyn::params) writes it: without
    /// refinements and with every alias expanded.
    pub ty: String,
}

impl Checked {
    /// Returns every function that a host can call through a dynamic handle,
    /// for a menu, a completion or a check of a configuration.
    ///
    /// The functions of the entry files come first, then those of the modules
    /// that the entry files import, each file in the order of its text. Every
    /// address resolves with
    /// [`Program::function_dyn`](crate::Program::function_dyn) when each
    /// parameter is left [`Param::Dynamic`](crate::Param::Dynamic). A function
    /// that no handle can call is left out: one with type parameters, one
    /// with a parameter that is a function or a part, one whose result is or
    /// holds a function, a part or a capability, and one whose address names
    /// two functions. The address uses the first alias of its module. A
    /// function of the prelude has no address and is left out too.
    ///
    /// For a program with errors, the list has the functions whose signatures
    /// the checker understood.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec};
    ///
    /// let source = "## Moves the focus.\nfn focus(steps: Int, wrap: Bool = true) -> Int = steps\n\
    ///               fn twice<T>(x: T) -> List<T> = [x, x]\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/keys.stav", source));
    /// let root = RootSpec::library(vec!["app/keys.stav".into()], vec![ImportRoot::new("app")]);
    /// let functions = stav::check(&host, &root)?.functions();
    ///
    /// assert_eq!(functions.len(), 1);
    /// assert_eq!(functions[0].address, "focus");
    /// assert_eq!(functions[0].params[0].ty, "Int");
    /// assert_eq!(functions[0].doc.as_deref(), Some("Moves the focus."));
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn functions(&self) -> Vec<FunctionInfo> {
        let entries = &self.program.entries;
        let imported = entries
            .iter()
            .flat_map(|&entry| &self.program.file(entry).imports)
            .filter_map(|link| link.target);
        let mut seen = BTreeSet::new();
        entries
            .iter()
            .copied()
            .chain(imported)
            .filter(|&file| seen.insert(file))
            .flat_map(|file| {
                let mut declared: Vec<usize> = (0..self.globals.len())
                    .filter(|&global| self.globals[global].file == file)
                    .collect();
                declared.sort_by_key(|&global| self.globals[global].span.start);
                declared
            })
            .filter_map(|global| self.function_info(GlobalId::new(global)))
            .collect()
    }

    fn function_info(&self, id: GlobalId) -> Option<FunctionInfo> {
        let global = &self.globals[id.index()];
        let GlobalKind::Fn(sig) = &global.kind else {
            return None;
        };
        let types = &self.types;
        let no_value = |ty| matches!(types.get(types.peel(ty)), Type::Fn(..) | Type::Part(_));
        if sig.params.iter().any(|param| no_value(param.ty)) {
            return None;
        }
        let mut types = sig.params.iter().map(|param| param.ty).chain([sig.ret]);
        if types.any(|ty| self.types.has_error(ty)) {
            return None;
        }
        let address = address::address_of(&self.program, &self.globals, id)?;
        callable(self, sig, &address).ok()?;
        Some(FunctionInfo {
            address,
            params: sig
                .params
                .iter()
                .map(|param| ParamInfo {
                    name: param.name.clone(),
                    ty: self.types.render_plain(param.ty),
                })
                .collect(),
            result: self.types.render_plain(sig.ret),
            doc: self.describe_global(id).and_then(|found| found.doc),
            definition: SourceSpan {
                file: global.file,
                span: global.span,
            },
        })
    }
}
