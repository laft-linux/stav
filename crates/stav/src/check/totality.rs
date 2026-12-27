//! The call graph: under `config`, no function may call itself, directly or
//! through other functions, top-level `let` values or the defaults of types.

use std::collections::{BTreeMap, BTreeSet};

use super::Checker;
use super::decls::GlobalKind;
use super::graph;
use super::host::Profile;
use super::load::FileId;
use super::types::{AliasId, GlobalId, Nominal, StructId, SumId};
use crate::diagnostic::Diagnostic;
use crate::span::Span;

/// A declaration whose evaluation may evaluate other declarations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Node {
    /// A top-level function or `let`.
    Global(GlobalId),
    /// The field defaults of a struct, evaluated when a complete value of
    /// the struct is built.
    StructDefaults(StructId),
    /// The payload defaults of a sum type, evaluated when a variant is
    /// built.
    SumDefaults(SumId),
    /// The refinements of a type alias, checked wherever the alias is used.
    Alias(AliasId),
}

/// The edges of the call graph, each with the place of its first
/// occurrence.
#[derive(Debug, Clone, Default)]
pub(crate) struct CallGraph {
    pub(crate) edges: BTreeMap<(Node, Node), (FileId, Span)>,
    /// The edges in the order they were added, so that the edges of an
    /// unchecked definition can be taken back.
    pub(crate) added: Vec<(Node, Node)>,
    /// For each declaration, the structs and sums whose defaults, and those
    /// of all they hold, it already depends on. A call adds nothing for them.
    pub(crate) covered: BTreeMap<Node, BTreeSet<Nominal>>,
}

impl CallGraph {
    /// Records that evaluating `from` may evaluate `to`.
    pub(crate) fn depend(&mut self, from: Node, to: Node, file: FileId, span: Span) {
        if let std::collections::btree_map::Entry::Vacant(entry) = self.edges.entry((from, to)) {
            entry.insert((file, span));
            self.added.push((from, to));
        }
    }

    /// Removes the edges added after the first `len`.
    pub(crate) fn truncate(&mut self, len: usize) {
        if len < self.added.len() {
            self.covered.clear();
        }
        for edge in self.added.drain(len.min(self.added.len())..) {
            self.edges.remove(&edge);
        }
    }
}

impl Checker<'_> {
    fn node_index(&self, node: Node) -> usize {
        let (globals, structs) = (self.globals.len(), self.types.structs.len());
        let sums = self.types.sums.len();
        match node {
            Node::Global(g) => g.index(),
            Node::StructDefaults(s) => globals + s.index(),
            Node::SumDefaults(s) => globals + structs + s.index(),
            Node::Alias(a) => globals + structs + sums + a.index(),
        }
    }

    fn index_node(&self, index: usize) -> Node {
        let (globals, structs) = (self.globals.len(), self.types.structs.len());
        let sums = self.types.sums.len();
        if index < globals {
            Node::Global(GlobalId::new(index))
        } else if index < globals + structs {
            Node::StructDefaults(StructId::new(index - globals))
        } else if index < globals + structs + sums {
            Node::SumDefaults(SumId::new(index - globals - structs))
        } else {
            Node::Alias(AliasId::new(index - globals - structs - sums))
        }
    }

    fn node_name(&self, node: Node) -> String {
        match node {
            Node::Global(g) => format!("`{}`", self.globals[g.index()].name),
            Node::StructDefaults(s) => {
                format!("the defaults of `{}`", self.types.structure(s).name.show())
            }
            Node::SumDefaults(s) => format!("the defaults of `{}`", self.types.sum(s).name.show()),
            Node::Alias(a) => format!("the refinements of `{}`", self.aliases[a.index()].name),
        }
    }

    /// Reports cycles of the call graph and orders the top-level `let`
    /// declarations so that each comes after everything it uses.
    pub(super) fn check_totality(&mut self) {
        let total = self.globals.len()
            + self.types.structs.len()
            + self.types.sums.len()
            + self.aliases.len();
        let mut adj = vec![Vec::new(); total];
        for &(from, to) in self.watch.each(self.calls.edges.keys()) {
            adj[self.node_index(from)].push(self.node_index(to));
        }
        for list in &mut adj {
            list.sort_unstable();
            list.dedup();
        }
        if self.watch.stopped_now() {
            return;
        }
        let components = graph::components(&adj);
        let mut component_of = vec![0usize; total];
        for (id, component) in components.iter().enumerate() {
            for &node in component {
                component_of[node] = id;
            }
        }
        for cycle in graph::cycles_of(&adj, &components) {
            let nodes: Vec<Node> = cycle.iter().map(|&i| self.index_node(i)).collect();
            let is_let = |n: &Node| match n {
                Node::Global(g) => matches!(self.globals[g.index()].kind, GlobalKind::Let(_)),
                _ => false,
            };
            let named = nodes.iter().position(is_let);
            let at = named.unwrap_or(0);
            let (from, to) = (nodes[at], nodes[(at + 1) % nodes.len()]);
            let Some(&(file, span)) = self.calls.edges.get(&(from, to)) else {
                continue;
            };
            // A cycle is a whole strongly connected component, which can be
            // larger than the short cycle the note lists.
            let all_functions = components[component_of[cycle[0]]].iter().all(|&node| {
                match self.index_node(node) {
                    Node::Global(g) => matches!(self.globals[g.index()].kind, GlobalKind::Fn(_)),
                    _ => false,
                }
            });
            if self.profile == Profile::Script && all_functions {
                continue;
            }
            let mut chain: Vec<String> = nodes.iter().map(|n| self.node_name(*n)).collect();
            chain.push(self.node_name(nodes[0]));
            let note = format!("cycle: {}", chain.join(" -> "));
            let diagnostic = if named.is_some() {
                Diagnostic::error(
                    "E0305",
                    span,
                    format!("{} depends on itself", self.node_name(from)),
                )
                .with_note(note)
            } else {
                let message = if nodes.len() == 1 {
                    format!("{} calls itself", self.node_name(from))
                } else {
                    "functions may not call each other in a cycle".to_owned()
                };
                let mut diagnostic = Diagnostic::error("E0610", span, message)
                    .with_note(note)
                    .with_note("evaluation must terminate, so functions cannot recurse")
                    .with_help("iterate with `fold` over `range(...)`, for example `fold(range(1, n + 1), 1, fn(acc: Int, i: Int) = acc * i)`");
                if all_functions {
                    diagnostic = diagnostic
                        .with_note("the `script` profile allows recursion between functions");
                }
                for (hop, hop_span) in self.import_chain(file) {
                    diagnostic = diagnostic.with_label(Some(hop), hop_span, "imported here");
                }
                diagnostic
            };
            self.error(file, diagnostic);
        }
        self.let_order = components
            .into_iter()
            .flatten()
            .filter(|&i| i < self.globals.len())
            .map(GlobalId::new)
            .filter(|g| matches!(self.globals[g.index()].kind, GlobalKind::Let(_)))
            .collect();
    }
}
