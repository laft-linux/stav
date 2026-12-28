//! The addresses of top-level functions, as the call API names them.

use super::decls::{FnSig, Global, GlobalKind};
use super::load::{FileId, Program};
use super::types::{GlobalId, Type, TypeId, Types};

/// Why an address names no function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AddressError {
    /// No function has the address.
    NotFound,
    /// Two functions of the entry files have the address.
    Ambiguous,
}

/// Returns the top-level function that `address` names among the entry
/// files.
pub(crate) fn find_function(
    program: &Program,
    globals: &[Global],
    address: &str,
) -> Result<GlobalId, AddressError> {
    let parts: Vec<&str> = address.split('.').collect();
    let mut found: Vec<GlobalId> = Vec::new();
    match parts.as_slice() {
        [name] => {
            for &entry in &program.entries {
                found.extend(function_in(globals, entry, name));
            }
        }
        [alias, name] => {
            // An alias that two entries bind to different modules names no
            // single function, whatever those modules declare.
            let targets: std::collections::BTreeSet<FileId> = program
                .entries
                .iter()
                .flat_map(|&entry| program.file(entry).imports.iter())
                .filter(|link| link.alias == *alias)
                .filter_map(|link| link.target)
                .collect();
            if targets.len() > 1 {
                return Err(AddressError::Ambiguous);
            }
            for target in targets {
                found.extend(function_in(globals, target, name));
            }
        }
        _ => return Err(AddressError::NotFound),
    }
    found.sort_unstable();
    found.dedup();
    match found.as_slice() {
        [] => Err(AddressError::NotFound),
        [global] => Ok(*global),
        _ => Err(AddressError::Ambiguous),
    }
}

/// Returns the top-level functions of `file` named `name`.
fn function_in(globals: &[Global], file: FileId, name: &str) -> Vec<GlobalId> {
    globals
        .iter()
        .enumerate()
        .filter(|(_, global)| {
            global.file == file && global.name == name && matches!(global.kind, GlobalKind::Fn(_))
        })
        .map(|(index, _)| GlobalId::new(index))
        .collect()
}

/// Returns the canonical address of a top-level function, or `None` when no
/// entry file reaches it or the address it would have names two functions.
///
/// The address is the bare name for a function of an entry file, or
/// `alias.name` through the first import alias of the first entry file that
/// reaches the function's module. A candidate that the call API would not
/// resolve to exactly this function is no address.
pub(crate) fn address_of(
    program: &Program,
    globals: &[Global],
    global: GlobalId,
) -> Option<String> {
    let def = globals.get(global.index())?;
    if !matches!(def.kind, GlobalKind::Fn(_)) {
        return None;
    }
    let candidate = if program.entries.contains(&def.file) {
        def.name.clone()
    } else {
        let mut candidate = None;
        'entries: for &entry in &program.entries {
            for link in &program.file(entry).imports {
                if link.target == Some(def.file) {
                    candidate = Some(format!("{}.{}", link.alias, def.name));
                    break 'entries;
                }
            }
        }
        candidate?
    };
    (find_function(program, globals, &candidate).ok() == Some(global)).then_some(candidate)
}

/// Returns whether the declared signature of a function is exactly the
/// function type `f`, with refinements left out at every depth.
pub(crate) fn fn_sig_matches(types: &Types, sig: &FnSig, f: TypeId) -> bool {
    match types.get(types.peel(f)) {
        Type::Fn(params, ret) => {
            params.len() == sig.params.len()
                && params
                    .iter()
                    .zip(sig.params.iter())
                    .all(|(param, def)| types.same(*param, def.ty))
                && types.same(*ret, sig.ret)
        }
        _ => false,
    }
}

/// Returns the declared signature of a function as Stav writes it.
pub(crate) fn fn_sig_text(types: &Types, sig: &FnSig) -> String {
    let params: Vec<String> = sig.params.iter().map(|p| types.show(p.ty)).collect();
    format!("Fn({}) -> {}", params.join(", "), types.show(sig.ret))
}
