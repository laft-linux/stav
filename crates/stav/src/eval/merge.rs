//! Merging contributions into the final value.
//!
//! Contributions form a trie keyed by attribute paths. Merging has three
//! phases. Structure registers declared defaults and selects priorities,
//! then validates static competitors of late whole values with `E0504`.
//! The dependency graph includes every contribution the merge may evaluate,
//! including lower whole values and possible fallback defaults. Finalization
//! computes attributes on demand, evaluates participating contributions after
//! their dependencies, and memoizes the resulting values.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use std::rc::Rc;

use super::body::{
    Blocks, Body, Contrib, DefaultFragment, Deferred, DeferredForm, Kind, Parts, Pending, Prio,
    Removal, Written,
};
use super::call::Building;
use super::env::Env;
use super::ids::Ids;
use super::opaque::{Need, Phase};
use super::possible::{Possibles, Reach};
use super::val::{Key, Val};
use super::whole::{Places, Whole};
use super::{Eval, R, Stop, grow};
use crate::check::FileId;
use crate::check::graph;
use crate::check::model::{SelfRead, UnitId};
use crate::check::types::{StructId, SumId, Type, TypeId};
use crate::diagnostic::{Diagnostic, FileDiagnostic};
use crate::edition::Edition;
use crate::numbers::Numbers;
use crate::span::{SourceSpan, Span};
use crate::value::{AttrPath, Value};

/// A node of the contribution trie: one attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct NodeId(u32);

impl NodeId {
    pub(crate) const ROOT: NodeId = NodeId(0);

    fn index(self) -> usize {
        self.0 as usize
    }
}

/// One step of an attribute path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Seg {
    /// A struct field, or a payload field below a variant.
    Field(u32),
    /// A map key: the string, or the variant name of a sum key.
    Key(Rc<str>),
    /// A computed entry's instance, used only in the static dependency graph.
    Placeholder(u32),
    /// Every key of a map, only in the path of a contribution that an
    /// evaluation may make under one of them.
    Any,
    /// The payload of a variant of a tagged sum.
    Variant(u32),
}

/// What `self` refers to at one depth.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Frame {
    /// A block instance of the merged value.
    Node(NodeId),
    /// A struct value being built, by its index on the building stack.
    Building(usize),
}

/// Values computed once per evaluation.
#[derive(Debug, Default)]
pub(crate) struct Caches {
    pub(crate) building: Vec<Building>,
    /// The `self` reads of each field default.
    pub(crate) reads: BTreeMap<(StructId, usize), Rc<Vec<SelfRead>>>,
    /// Read-free default fragments, independent of instance frames and paths.
    pub(crate) defaults: BTreeMap<(UnitId, usize), DefaultFragment>,
}

impl Caches {
    pub(crate) fn are_empty(&self) -> bool {
        self.building.is_empty() && self.reads.is_empty() && self.defaults.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Shape {
    /// Not reached by the structure phase.
    Open,
    /// An option that is `none`.
    Absent,
    /// A map entry that `absent` deletes: nothing lies at its path.
    Deleted,
    /// A struct or map that nothing sets.
    Unset,
    /// Contributions that conflict, already reported.
    Conflict,
    Struct(StructId),
    /// A map with the given key type.
    Map(TypeId),
    /// A sum selected by tagged blocks, with the selected variant once it
    /// is known.
    Tagged(Option<u32>),
    /// The payload of the selected variant of a tagged sum.
    Payload(SumId, u32),
    Leaf,
    /// An instance of an opaque field, whose value the merge never
    /// computes.
    Opaque,
    /// An option whose presence depends on an unchecked contribution: the
    /// deciding `none`, if one decides it, and the unchecked contribution.
    Undecided(Option<u32>, u32),
    /// An attribute that is unknown as a whole. The merge does not look
    /// inside it.
    Unknown,
}

#[derive(Debug, Clone)]
enum State {
    Open,
    Busy,
    Done(Val),
    Missing,
}

#[derive(Debug, Clone)]
struct Node {
    parent: Option<NodeId>,
    seg: Option<Seg>,
    depth: u32,
    children: BTreeMap<Seg, NodeId>,
    contribs: Ids,
    /// Declared defaults retained for the static dependency graph.
    checks: Ids,
    ty: TypeId,
    shape: Shape,
    winners: Ids,
    /// Deferred contributions to a struct, map, option or tagged sum,
    /// which must be evaluated before anything inside it is final.
    pending: Ids,
    defaults: bool,
    /// Whether possible fallback defaults were registered for this instance.
    checked_defaults: bool,
    /// Whether a late whole value was registered here before evaluation.
    late_whole: bool,
    /// Whether an evaluation may give this map other keys than the certain
    /// ones, so that the map is unknown and only its certain entries are
    /// merged.
    open: bool,
    /// Whether a literal that stayed whole sets the attribute.
    whole: bool,
    /// The strongest whole value that replaced lower parts at this boundary.
    replacement: Option<Prio>,
    state: State,
    coverage: Cell<[Option<bool>; PRIORITIES]>,
}

impl Node {
    fn new(parent: Option<NodeId>, seg: Option<Seg>, depth: u32) -> Self {
        Self {
            parent,
            seg,
            depth,
            children: BTreeMap::new(),
            contribs: Ids::default(),
            checks: Ids::default(),
            ty: TypeId::ERROR,
            shape: Shape::Open,
            winners: Ids::default(),
            pending: Ids::default(),
            defaults: false,
            checked_defaults: false,
            late_whole: false,
            open: false,
            whole: false,
            replacement: None,
            state: State::Open,
            coverage: Cell::new([None; PRIORITIES]),
        }
    }
}

/// The number of priority levels, for the coverage cache of a node.
const PRIORITIES: usize = 5;

/// The contribution trie.
#[derive(Debug, Clone, Default)]
pub(crate) struct Merge {
    pub(crate) contribs: Vec<Contrib>,
    nodes: Vec<Node>,
    locations: Vec<NodeId>,
    /// Attribute values expanded into sum selections, distinct from blocks.
    attributes: BTreeSet<u32>,
    /// Whether static whole validation has completed.
    static_checked: bool,
    /// Creator witnesses reused during structure and revalidated after mutations.
    fallback_creators: Option<RefCell<BTreeMap<NodeId, (NodeId, u32)>>>,
    /// Whether this trie is a disposable graph containing placeholder instances.
    pub(crate) graph_only: bool,
    /// The kinds of the `default(...)` winners that an including body
    /// dropped, so that validating whole values still sees them.
    dropped: BTreeMap<u32, Kind>,
    /// The contributions that an evaluation may or may not make.
    possible: Possibles,
    /// How many literals are whole.
    wholes: usize,
    /// Whether a contribution reached a part of a literal that is whole. The
    /// result is wrong then.
    misses_whole: bool,
    /// Whether a whole value of unknown parts was ever contributed.
    unknown_wholes: bool,
    /// Whether a contribution that can be a late whole value was ever added.
    may_be_late: bool,
    /// Whether the coverage of any attribute was ever asked for.
    measured: Cell<bool>,
}

impl Merge {
    /// Returns whether no root was merged.
    pub(super) fn is_empty(&self) -> bool {
        self.nodes.is_empty() && self.contribs.is_empty() && self.possible.is_empty()
    }

    /// Makes room for `count` contributions, the attributes that they set and
    /// some defaults. A list that grows step by step uses far more memory.
    fn reserve(&mut self, count: usize) {
        let count = count + count / 2;
        self.contribs.reserve(count);
        self.locations.reserve(count);
        self.nodes.reserve(count);
    }

    fn node(&self, n: NodeId) -> &Node {
        &self.nodes[n.index()]
    }

    fn node_mut(&mut self, n: NodeId) -> &mut Node {
        &mut self.nodes[n.index()]
    }

    fn invalidate_coverage(&self, n: NodeId, priority: Option<Prio>) {
        if !self.measured.get() {
            return;
        }
        let mut current = Some(n);
        while let Some(n) = current {
            let node = self.node(n);
            let mut cache = node.coverage.get();
            for (i, entry) in cache.iter_mut().enumerate() {
                if priority.is_none_or(|p| i < p as usize) {
                    *entry = None;
                }
            }
            node.coverage.set(cache);
            current = node.parent;
        }
    }

    fn set_type(&mut self, n: NodeId, ty: TypeId) {
        if self.node(n).ty != ty {
            self.node_mut(n).ty = ty;
            self.invalidate_coverage(n, None);
        }
    }

    fn set_shape(&mut self, n: NodeId, shape: Shape) {
        let node = self.node(n);
        let complete_before = matches!(node.shape, Shape::Struct(_) | Shape::Payload(..));
        let complete_after = matches!(shape, Shape::Struct(_) | Shape::Payload(..));
        // Coverage reads shape only for complete struct and payload markers.
        let coverage_changes = complete_before != complete_after
            && node.contribs.iter().any(|&id| {
                let contrib = self.contrib(id);
                contrib.complete && matches!(contrib.kind, Kind::Present)
            });
        self.node_mut(n).shape = shape;
        if coverage_changes {
            self.invalidate_coverage(n, None);
        }
    }

    fn set_kind(&mut self, id: u32, kind: Kind) {
        let priority = self.contrib(id).prio;
        self.dropped.remove(&id);
        self.note(&kind);
        self.contribs[id as usize].kind = kind;
        self.invalidate_coverage(self.locations[id as usize], Some(priority));
    }

    /// Remembers what the passes over all attributes have to look for.
    fn note(&mut self, kind: &Kind) {
        self.unknown_wholes |= matches!(kind, Kind::Unknown);
        self.may_be_late |= match kind {
            Kind::Deferred(deferred) => deferred.is_late(),
            Kind::Unchecked(_) => true,
            _ => false,
        };
    }

    /// Discards a winner that an including body overrides, keeping its kind
    /// for the validation of whole values.
    fn drop_winner(&mut self, id: u32) {
        let kind = std::mem::replace(&mut self.contribs[id as usize].kind, Kind::Spent);
        self.dropped.insert(id, kind);
        let priority = self.contrib(id).prio;
        self.invalidate_coverage(self.locations[id as usize], Some(priority));
    }

    /// Returns the kind of a contribution as the validation of whole values
    /// sees it: the kind it had before an including body dropped it.
    fn static_kind(&self, id: u32) -> &Kind {
        self.dropped.get(&id).unwrap_or(&self.contrib(id).kind)
    }

    pub(crate) fn child(&self, n: NodeId, seg: &Seg) -> Option<NodeId> {
        self.nodes.get(n.index())?.children.get(seg).copied()
    }

    fn child_or_new(&mut self, n: NodeId, seg: Seg) -> NodeId {
        if let Some(found) = self.child(n, &seg) {
            return found;
        }
        self.misses_whole |= self.node(n).whole;
        let id = NodeId(u32::try_from(self.nodes.len()).unwrap_or(u32::MAX));
        let depth = self.node(n).depth + 1;
        self.nodes
            .push(Node::new(Some(n), Some(seg.clone()), depth));
        self.node_mut(n).children.insert(seg, id);
        self.invalidate_coverage(n, None);
        id
    }

    fn insert(&mut self, base: NodeId, path: &[Seg], contrib: Contrib) {
        if let Kind::Possible(possible) = contrib.kind {
            let mut full = self.path(base);
            full.extend(path.iter().cloned());
            self.possible.add(&full, contrib.prio, possible);
            return;
        }
        let mut n = base;
        for seg in path {
            n = self.child_or_new(n, seg.clone());
        }
        self.attach(n, contrib);
    }

    /// Inserts a contribution at a path from the root. `trail` holds the
    /// steps of the path inserted before it, each with its attribute. The
    /// contributions of one block share most steps, so only the others are
    /// looked up.
    ///
    /// # Errors
    ///
    /// Returns the contribution when a literal has to be split before it can
    /// be inserted.
    fn insert_near(
        &mut self,
        trail: &mut Vec<(Seg, NodeId)>,
        path: Vec<Seg>,
        contrib: Contrib,
    ) -> Result<(), Box<Blocked>> {
        if matches!(contrib.kind, Kind::Possible(_)) {
            self.insert(NodeId::ROOT, &path, contrib);
            return Ok(());
        }
        let steps = trail.iter().zip(&path);
        let shared = steps.take_while(|((seg, _), step)| seg == *step).count();
        trail.truncate(shared);
        let mut n = trail.last().map_or(NodeId::ROOT, |&(_, n)| n);
        for seg in &path[shared..] {
            if self.node(n).whole {
                break;
            }
            n = self.child_or_new(n, seg.clone());
            trail.push((seg.clone(), n));
        }
        let node = self.node(n);
        let whole = match (node.whole, &contrib.kind) {
            (true, _) => Some(n),
            (false, Kind::Whole(_)) if !node.contribs.is_empty() || !node.children.is_empty() => {
                None
            }
            _ => {
                self.attach(n, contrib);
                return Ok(());
            }
        };
        Err(Box::new(Blocked {
            whole,
            path,
            contrib,
        }))
    }

    /// Returns the contribution at `n` that is a whole literal.
    pub(crate) fn whole_at(&self, n: NodeId) -> Option<u32> {
        let node = self.node(n);
        let mut contribs = node.contribs.iter().copied().filter(|_| node.whole);
        contribs.find(|&id| matches!(self.contrib(id).kind, Kind::Whole(_)))
    }

    /// Returns whether any literal is whole.
    pub(crate) fn has_wholes(&self) -> bool {
        self.wholes > 0
    }

    /// Returns the attributes directly inside `n`.
    pub(crate) fn children(&self, n: NodeId) -> impl Iterator<Item = NodeId> {
        self.node(n).children.values().copied()
    }

    /// Replaces the whole literal `id` at `n` by the contributions of its
    /// parts, of which the first is the one at `n` itself.
    pub(crate) fn replace_whole(&mut self, n: NodeId, id: u32, parts: Vec<Pending>) {
        self.set_kind(id, Kind::Present);
        self.node_mut(n).whole = false;
        self.wholes -= 1;
        for part in parts.into_iter().skip(1) {
            self.insert(n, &part.path, part.contrib);
        }
    }

    /// Adds a contribution to the attribute `n`.
    fn attach(&mut self, n: NodeId, contrib: Contrib) {
        self.note(&contrib.kind);
        let id = u32::try_from(self.contribs.len()).unwrap_or(u32::MAX);
        let priority = contrib.prio;
        let whole = matches!(contrib.kind, Kind::Whole(_));
        self.contribs.push(contrib);
        self.locations.push(n);
        self.invalidate_coverage(n, Some(priority));
        self.wholes += usize::from(whole);
        let node = self.node_mut(n);
        node.contribs.push(id);
        node.whole |= whole;
    }

    /// Returns what may change the attribute `n` beside its certain
    /// contributions: the possible ones, and the whole values of unknown
    /// parts at it and around it.
    fn reach(&self, n: NodeId) -> Reach {
        let mut reach = match self.possible.is_empty() {
            true => Reach::default(),
            false => self.possible.reach(&self.path(n)),
        };
        let mut current = self.unknown_wholes.then_some(n);
        while let Some(c) = current {
            let node = self.node(c);
            reach.above = reach.above.max(self.unknown_whole(&node.contribs));
            current = node.parent;
        }
        reach
    }

    /// Returns the highest priority of the whole values of unknown parts
    /// among `ids`.
    fn unknown_whole(&self, ids: &[u32]) -> Option<Prio> {
        ids.iter()
            .map(|&id| self.contrib(id))
            .filter(|c| matches!(c.kind, Kind::Unknown))
            .map(|c| c.prio)
            .max()
    }

    /// Returns whether an evaluation may not evaluate a contribution of the
    /// priority `prio` at `n`, because another one that may lie at, above or
    /// under `n` may replace it.
    fn may_be_replaced(&self, n: NodeId, prio: Prio) -> bool {
        let inside = match self.unknown_wholes {
            true => self.unknown_whole(&self.below(n)),
            false => None,
        };
        self.reach(n)
            .top()
            .max(inside)
            .is_some_and(|top| top >= prio)
    }

    /// Returns whether everything inside `n` is unknown, because what may
    /// lie at or around it, of the priority `above`, may replace it all. A
    /// declared default counts for nothing, because it cannot fail beside a
    /// contribution that replaces it. A contribution inside `n` that only
    /// certain contributions replace still takes part in the checks of
    /// whole values.
    fn is_unknown_throughout(&self, n: NodeId, above: Option<Prio>) -> bool {
        let highest = |ids: &[u32]| {
            let live = ids.iter().map(|&id| self.contrib(id));
            live.filter(|c| !matches!(c.kind, Kind::Spent))
                .map(|c| c.prio)
                .max()
        };
        if above.is_none() || highest(&self.node(n).contribs) > above {
            return false;
        }
        let inside = highest(&self.below(n));
        inside <= Some(Prio::Declared) || inside <= self.possible.reach(&self.path(n)).above
    }

    /// Records a possible fallback without evaluating or selecting it.
    fn insert_check(&mut self, base: NodeId, path: &[Seg], contrib: Contrib) {
        let mut n = base;
        for seg in path {
            n = self.child_or_new(n, seg.clone());
        }
        self.note(&contrib.kind);
        let id = u32::try_from(self.contribs.len()).unwrap_or(u32::MAX);
        let priority = contrib.prio;
        self.contribs.push(contrib);
        self.locations.push(n);
        self.invalidate_coverage(n, Some(priority));
        self.node_mut(n).checks.push(id);
    }

    /// Returns suspended defaults under `n`, excluding `n` itself.
    fn checks_below(&self, n: NodeId) -> Vec<u32> {
        let mut checks = Vec::new();
        let mut stack: Vec<NodeId> = self.node(n).children.values().copied().collect();
        while let Some(c) = stack.pop() {
            let node = self.node(c);
            checks.extend(node.checks.iter().copied());
            stack.extend(node.children.values().copied());
        }
        checks
    }

    fn static_at(&self, n: NodeId) -> Ids {
        self.node(n).contribs.clone()
    }

    fn path(&self, n: NodeId) -> Vec<Seg> {
        let mut segs = Vec::new();
        let mut current = Some(n);
        while let Some(c) = current {
            let node = self.node(c);
            if let Some(seg) = &node.seg {
                segs.push(seg.clone());
            }
            current = node.parent;
        }
        segs.reverse();
        segs
    }

    fn resolve(&self, path: &[Seg]) -> Option<NodeId> {
        let mut n = NodeId::ROOT;
        for seg in path {
            n = self.child(n, seg)?;
        }
        Some(n)
    }

    pub(crate) fn contrib(&self, id: u32) -> &Contrib {
        &self.contribs[id as usize]
    }

    /// Returns whether the contribution `id` is a default that an instance at
    /// or inside `n` declares.
    fn is_default_of(&self, id: u32, n: NodeId) -> bool {
        let mut current = self.contrib(id).default_owner;
        while let Some(c) = current.filter(|&c| c != n) {
            current = self.parent(c);
        }
        current.is_some()
    }

    /// Returns the contributions at `n`.
    pub(crate) fn contribs_at(&self, n: NodeId) -> &[u32] {
        &self.node(n).contribs
    }

    /// Returns the attribute that holds `n`.
    pub(crate) fn parent(&self, n: NodeId) -> Option<NodeId> {
        self.node(n).parent
    }

    /// Returns whether a contribution exists at or under `n`.
    fn is_set(&self, n: NodeId) -> bool {
        let mut stack = vec![n];
        while let Some(c) = stack.pop() {
            let node = self.node(c);
            if node
                .contribs
                .iter()
                .any(|&id| !matches!(self.contrib(id).kind, Kind::Spent))
            {
                return true;
            }
            stack.extend(node.children.values().copied());
        }
        false
    }

    /// Returns whether a contribution creates the entry `n` of a map. An
    /// entry that contributions only remove from has no value.
    fn creates_entry(&self, n: NodeId) -> bool {
        let sets = |&id: &u32| {
            !matches!(
                self.contrib(id).kind,
                Kind::Spent | Kind::Absent | Kind::Remove(_)
            )
        };
        let node = self.node(n);
        node.contribs.iter().any(sets) || node.children.values().any(|&child| self.is_set(child))
    }

    /// Returns whether `n` is an entry of a map whose keys are not known,
    /// and an evaluation may lack the entry.
    fn is_uncertain_entry(&self, n: NodeId) -> bool {
        let open = self.parent(n).is_some_and(|map| self.node(map).open);
        open && (!self.creates_entry(n) || self.possible.deletes(&self.path(n)))
    }

    /// Returns the contributions under `n`, not at it.
    fn below(&self, n: NodeId) -> Vec<u32> {
        self.below_where(n, |id| !matches!(self.contrib(id).kind, Kind::Spent))
    }

    /// Returns the contributions under `n` that the validation of whole
    /// values sees: those that [`Merge::below`] returns and the ones that an
    /// including body dropped.
    fn below_static(&self, n: NodeId) -> Vec<u32> {
        self.below_where(n, |id| !matches!(self.static_kind(id), Kind::Spent))
    }

    /// Returns the contributions under `n`, not at it, that `keep` accepts.
    fn below_where(&self, n: NodeId, keep: impl Fn(u32) -> bool) -> Vec<u32> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = self.node(n).children.values().copied().collect();
        while let Some(c) = stack.pop() {
            let node = self.node(c);
            out.extend(node.contribs.iter().copied().filter(|&id| keep(id)));
            stack.extend(node.children.values().copied());
        }
        out.sort_unstable();
        out
    }

    /// Returns the nodes the structure phase reached from `top`, `top`
    /// first, each before the nodes inside it.
    fn reached(&self, top: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![top];
        while let Some(n) = stack.pop() {
            out.push(n);
            let mut inner = self.inside(n);
            inner.reverse();
            stack.extend(inner);
        }
        out
    }

    /// Returns `nodes`, in the order of [`Merge::reached`], with each after
    /// the nodes inside it.
    fn innermost_first(&self, nodes: &[NodeId]) -> Vec<NodeId> {
        let mut order = Vec::with_capacity(nodes.len());
        let mut open: Vec<NodeId> = Vec::new();
        for &n in nodes {
            while let Some(last) = open.pop_if(|last| self.parent(n) != Some(*last)) {
                order.push(last);
            }
            open.push(n);
        }
        order.extend(open.into_iter().rev());
        order
    }

    /// Returns the nodes whose values make up the value of `n`.
    fn inside(&self, n: NodeId) -> Vec<NodeId> {
        let node = self.node(n);
        match node.shape {
            Shape::Struct(_) | Shape::Payload(..) => node
                .children
                .iter()
                .filter(|(seg, _)| matches!(seg, Seg::Field(_)))
                .map(|(_, &c)| c)
                .collect(),
            Shape::Map(..) => node
                .children
                .iter()
                .filter(|(seg, _)| matches!(seg, Seg::Key(_) | Seg::Placeholder(_)))
                .map(|(_, &c)| c)
                .filter(|&c| !self.is_uncertain_entry(c))
                .collect(),
            Shape::Tagged(Some(v)) => self.child(n, &Seg::Variant(v)).into_iter().collect(),
            _ => Vec::new(),
        }
    }
}

/// The position of each attribute in a list of them, by the number of the
/// attribute, or `u32::MAX` for one that is not in the list.
struct Positions(Vec<u32>);

impl Positions {
    fn get(&self, n: NodeId) -> Option<usize> {
        let position = *self.0.get(n.index())?;
        (position != u32::MAX).then_some(position as usize)
    }
}

/// A contribution that cannot be inserted beside a literal that is whole.
struct Blocked {
    /// The attribute of the literal, or none when the contribution is the
    /// literal.
    whole: Option<NodeId>,
    path: Vec<Seg>,
    contrib: Contrib,
}

/// Whether an optional attribute is present.
enum Presence {
    Absent,
    Present,
    Conflict(Vec<u32>),
    /// The presence depends on an unchecked contribution.
    Undecided(Option<u32>, u32),
    /// The presence depends on the application.
    Unknown,
}

/// What a selected path names.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Selected {
    /// The attribute.
    Node(NodeId),
    /// The `Option`, at this many steps of the path, is `none`.
    Absent(usize, NodeId),
    /// Nothing lies at this many steps of the path, or the attribute there
    /// is no struct to step into. The node is the last attribute of the
    /// path that exists.
    Missing(usize, NodeId),
}

impl<'c> Eval<'c> {
    /// Structures all contributions, validates static whole competitors,
    /// checks every dependency that the attributes at `paths` may need,
    /// and finalizes those attributes. Returns what each path names, with
    /// its merged value.
    pub(crate) fn merge_all(
        &mut self,
        pending: Vec<Pending>,
        paths: &[Vec<Seg>],
    ) -> R<Vec<(Selected, Val)>> {
        self.tables.merge.reserve(pending.len());
        self.tables.merge.nodes.push(Node::new(None, None, 0));
        let mut trail = Vec::new();
        for p in pending {
            if p.path.len() > self.depth as usize {
                let at = p.contrib.at();
                return Err(self.fail(
                    at,
                    "E0617",
                    format!("an attribute path is longer than {} steps", self.depth),
                ));
            }
            self.place(&mut trail, p)?;
        }
        let Some(root_ty) = self.root_ty else {
            let at = SourceSpan {
                file: FileId::new(0),
                span: Span { start: 0, end: 0 },
            };
            return Err(self.bug(at.file, at.span, "a root evaluation has no root"));
        };
        self.type_paths(NodeId::ROOT, root_ty);
        self.tables.merge.fallback_creators = Some(RefCell::new(BTreeMap::new()));
        self.structure(NodeId::ROOT, root_ty)?;
        self.static_paths(NodeId::ROOT, root_ty)?;
        if !self.tables.errors.is_empty() {
            return Ok(Vec::new());
        }
        self.phase = Phase::Shapes;
        if self.prepare_default_shapes()? {
            self.static_paths(NodeId::ROOT, root_ty)?;
        }
        self.tables.merge.static_checked = true;
        if !self.tables.errors.is_empty() {
            return Ok(Vec::new());
        }
        self.withdraw_uncertain()?;
        self.phase = Phase::Needs;
        let mut selected = Vec::with_capacity(paths.len());
        for (i, path) in paths.iter().enumerate() {
            selected.push(self.select(i, path)?);
        }
        let targets: Vec<NodeId> = selected
            .iter()
            .filter_map(|s| match s {
                Selected::Node(n) => Some(*n),
                _ => None,
            })
            .collect();
        let stops: Vec<NodeId> = selected
            .iter()
            .filter_map(|s| match s {
                Selected::Absent(_, n) | Selected::Missing(_, n) => Some(*n),
                Selected::Node(_) => None,
            })
            .collect();
        let mut fallback_owners: BTreeSet<NodeId> = self
            .tables
            .merge
            .nodes
            .iter()
            .filter(|node| !node.checks.is_empty())
            .filter_map(|node| node.parent)
            .collect();
        let mut creators = BTreeMap::new();
        fallback_owners.retain(|&owner| {
            self.potential_fallback_with(owner, |boundary| {
                *creators
                    .entry(boundary)
                    .or_insert_with(|| self.fallback_creator(boundary))
            })
        });
        let mut order = self.check_cycles(NodeId::ROOT, &fallback_owners, &targets, &stops)?;
        order.retain(|n| !stops.contains(n));
        self.tables.merge.fallback_creators = None;
        if !self.tables.errors.is_empty() {
            return Ok(Vec::new());
        }
        if self.tables.merge.misses_whole {
            return Err(self.bug(
                self.root_span().file,
                self.root_span().span,
                "a contribution lies inside a whole literal",
            ));
        }
        for n in order {
            let node = self.tables.merge.node(n);
            let deferred = !node.pending.is_empty()
                || node
                    .winners
                    .iter()
                    .any(|&id| matches!(self.tables.merge.contrib(id).kind, Kind::Deferred(_)))
                || node.contribs.iter().any(|&id| {
                    matches!(
                        self.tables.merge.contrib(id).kind,
                        Kind::Remove(Removal::Deferred(_))
                    )
                })
                || !node.checks.is_empty()
                    && node
                        .parent
                        .is_some_and(|owner| fallback_owners.contains(&owner))
                    && !self.covered(n, Prio::Declared)
                    && !self.tables.merge.may_be_replaced(n, Prio::Declared);
            if deferred {
                self.finalize(n)?;
            }
        }
        let mut found = Vec::with_capacity(selected.len());
        for (i, s) in selected.into_iter().enumerate() {
            let s = match s {
                Selected::Node(_) => s,
                Selected::Absent(_, n) | Selected::Missing(_, n) => {
                    self.settle(n)?;
                    self.select(i, &paths[i])?
                }
            };
            let value = match s {
                Selected::Node(n) => self.finalize(n)?,
                Selected::Absent(..) | Selected::Missing(..) => Val::None,
            };
            let s = match s {
                Selected::Node(n) => match self.none_above(n) {
                    Some(none) => {
                        Selected::Absent(self.tables.merge.node(none).depth as usize, none)
                    }
                    None => s,
                },
                _ => s,
            };
            // Nothing sets the attribute and it has no default, so it has
            // no value, unless it is an `Option`, which is `none`.
            let s = match s {
                Selected::Node(n)
                    if self.is_missing(n)
                        && !matches!(self.tables.merge.node(n).shape, Shape::Absent) =>
                {
                    Selected::Missing(self.tables.merge.node(n).depth as usize, n)
                }
                _ => s,
            };
            found.push((s, value));
        }
        Ok(found)
    }

    /// Inserts a contribution, and splits the literals that share a part of
    /// its path first.
    fn place(&mut self, trail: &mut Vec<(Seg, NodeId)>, pending: Pending) -> R<()> {
        let mut waiting = vec![pending];
        while let Some(Pending { path, contrib }) = waiting.pop() {
            let Err(blocked) = self.tables.merge.insert_near(trail, path, contrib) else {
                continue;
            };
            let Blocked {
                whole,
                path,
                contrib,
            } = *blocked;
            if let Some(n) = whole {
                self.open_whole(n)?;
                waiting.push(Pending { path, contrib });
                continue;
            }
            let parts = self.split_whole(&contrib)?;
            waiting.extend(parts.into_iter().rev().map(|part| {
                let mut path = path.clone();
                path.extend(part.path);
                Pending {
                    path,
                    contrib: part.contrib,
                }
            }));
        }
        Ok(())
    }

    /// Returns the outermost `Option` above `n` that is `none`. Its
    /// presence is known only once the deferred contributions around `n`
    /// are settled, so `select` could not see it.
    fn none_above(&self, n: NodeId) -> Option<NodeId> {
        let mut none = None;
        let mut current = self.tables.merge.node(n).parent;
        while let Some(c) = current {
            if matches!(self.tables.merge.node(c).shape, Shape::Absent) {
                none = Some(c);
            }
            current = self.tables.merge.node(c).parent;
        }
        none
    }

    /// Returns what the field path `path`, the selected attribute `index`,
    /// names once the structure of the root is known. The deferred
    /// contributions are not settled yet, so a path that names nothing may
    /// name an attribute once they are. Stops with `E0619` when a presence
    /// on the path depends on an unchecked contribution.
    fn select(&mut self, index: usize, path: &[Seg]) -> R<Selected> {
        let mut n = NodeId::ROOT;
        for (depth, seg) in path.iter().enumerate() {
            self.tables
                .selection
                .reasons
                .entry(n)
                .or_insert((index, None));
            match self.tables.merge.node(n).shape {
                Shape::Absent => return Ok(Selected::Absent(depth, n)),
                Shape::Undecided(none, unchecked) => {
                    return Err(self.opaque_need(n, Need::Presence { none, unchecked }));
                }
                Shape::Struct(_) => {}
                _ => return Ok(Selected::Missing(depth, n)),
            }
            match self.tables.merge.child(n, seg) {
                Some(child) => n = child,
                None => return Ok(Selected::Missing(depth + 1, n)),
            }
        }
        self.tables
            .selection
            .reasons
            .entry(n)
            .or_insert((index, None));
        Ok(Selected::Node(n))
    }

    /// Exposes participating fixed default shapes before the dependency graph.
    /// Defaults below unresolved late wholes remain suspended fallbacks.
    /// At one non-optional map path both whole maps may contribute keys.
    /// Returns whether it changed any attribute.
    fn prepare_default_shapes(&mut self) -> R<bool> {
        let mut changed = false;
        let mut index = 0;
        while index < self.tables.merge.nodes.len() {
            let n = NodeId(u32::try_from(index).unwrap_or(u32::MAX));
            index += 1;
            if self.tables.merge.node(n).pending.is_empty() {
                continue;
            }
            let mut current = Some(n);
            let mut waiting = false;
            while let Some(c) = current {
                let ancestor = self.tables.merge.node(c);
                waiting |= ancestor.shape == Shape::Unknown;
                let shared_map = c == n
                    && matches!(
                        self.c.types.get(self.c.types.peel(ancestor.ty)),
                        Type::Map(_, _)
                    );
                waiting |= !shared_map
                    && ancestor.pending.iter().any(|&id| {
                        let kind = &self.tables.merge.contrib(id).kind;
                        (matches!(kind, Kind::Deferred(d) if d.is_late())
                            || matches!(kind, Kind::Unchecked(_)))
                            && !self.covered(c, self.tables.merge.contrib(id).prio)
                    });
                current = ancestor.parent;
            }
            if waiting {
                continue;
            }
            loop {
                let candidate = self.tables.merge.node(n).pending.iter().copied().find(|&id| {
                    let contrib = self.tables.merge.contrib(id);
                    contrib.prio == Prio::Declared
                        && matches!(&contrib.kind, Kind::Deferred(d) if d.form == DeferredForm::Value && !d.is_late())
                        && !self.covered(n, contrib.prio)
                });
                let Some(id) = candidate else { break };
                changed = true;
                let contrib = self.tables.merge.contrib(id).clone();
                let Kind::Deferred(deferred) = &contrib.kind else {
                    break;
                };
                if self.tables.merge.may_be_replaced(n, contrib.prio) {
                    self.tables.merge.set_kind(id, Kind::Unknown);
                } else {
                    let out = self.run_deferred(deferred, &contrib)?;
                    self.tables.merge.set_kind(id, Kind::Spent);
                    for p in out {
                        self.tables.merge.insert(n, &p.path, p.contrib);
                    }
                }
                self.refresh_default_checks(n);
                let ty = self.tables.merge.node(n).ty;
                self.structure(n, ty)?;
            }
        }
        Ok(changed)
    }

    /// Makes every suspended contribution that an evaluation may not evaluate
    /// a whole value of unknown parts, so that it is not evaluated and none
    /// of its reads can be part of a cycle. Each one may leave others
    /// uncertain in turn.
    fn withdraw_uncertain(&mut self) -> R<()> {
        if self.validation.is_none() {
            return Ok(());
        }
        let mut changed = true;
        while changed {
            changed = false;
            let mut index = 0;
            while index < self.tables.merge.nodes.len() {
                let n = NodeId(u32::try_from(index).unwrap_or(u32::MAX));
                index += 1;
                let uncertain: Vec<u32> = self
                    .tables
                    .merge
                    .node(n)
                    .pending
                    .iter()
                    .copied()
                    .filter(|&id| {
                        let prio = self.tables.merge.contrib(id).prio;
                        !self.covered(n, prio) && self.tables.merge.may_be_replaced(n, prio)
                    })
                    .collect();
                if uncertain.is_empty() {
                    continue;
                }
                for id in uncertain {
                    self.tables.merge.set_kind(id, Kind::Unknown);
                }
                self.restructure(n)?;
                changed = true;
            }
        }
        Ok(())
    }

    /// Structures `n` again after a contribution at it changed.
    fn restructure(&mut self, n: NodeId) -> R<()> {
        match self.tables.merge.node(n).shape {
            Shape::Payload(s, v) => self.payload(n, s, v),
            _ => self.structure(n, self.tables.merge.node(n).ty),
        }
    }

    /// Rebuilds fallbacks whose eligibility changed when a fixed shape arrived.
    fn refresh_default_checks(&mut self, top: NodeId) {
        let mut stack = vec![top];
        while let Some(n) = stack.pop() {
            let mut checks = std::mem::take(&mut self.tables.merge.node_mut(n).checks);
            checks.retain(|id| !self.tables.merge.is_default_of(id, top));
            let node = self.tables.merge.node_mut(n);
            node.checks = checks;
            node.checked_defaults = false;
            node.late_whole = false;
            stack.extend(node.children.values().copied());
        }
    }

    /// Returns a place for diagnostics about `n`: its first contribution,
    /// or the first one inside it, or the first one of an enclosing node.
    pub(crate) fn node_at(&self, n: NodeId) -> SourceSpan {
        let merge = &self.tables.merge;
        let first = |ids: &[u32]| {
            ids.iter()
                .map(|&id| merge.contrib(id))
                .find(|c| c.prio != Prio::Declared)
                .or_else(|| ids.first().map(|&id| merge.contrib(id)))
                .map(Contrib::at)
        };
        if let Some(at) = first(&merge.node(n).contribs) {
            return at;
        }
        if n != NodeId::ROOT
            && let Some(at) = first(&merge.below(n))
        {
            return at;
        }
        let mut current = merge.node(n).parent;
        while let Some(c) = current {
            if let Some(at) = first(&merge.node(c).contribs) {
                return at;
            }
            current = merge.node(c).parent;
        }
        SourceSpan {
            file: self
                .c
                .entries
                .first()
                .map_or(FileId::new(0), |&u| self.unit_file(u)),
            span: Span { start: 0, end: 0 },
        }
    }

    /// Returns the place that `node_at` gives for the entry `key` of the map
    /// `n`: its first contribution, which need not be the one that won.
    pub(crate) fn entry_at(&self, n: NodeId, key: &str) -> SourceSpan {
        let entry = self.tables.merge.child(n, &Seg::Key(key.into()));
        self.node_at(entry.unwrap_or(n))
    }

    fn structure(&mut self, n: NodeId, ty: TypeId) -> R<()> {
        if self.tables.merge.node(n).depth > self.depth {
            return Err(self.fail(
                self.node_at(n),
                "E0617",
                format!("a value nests more than {} levels deep", self.depth),
            ));
        }
        grow(|| self.structure_inner(n, ty))
    }

    fn structure_inner(&mut self, n: NodeId, ty: TypeId) -> R<()> {
        self.tables.merge.set_type(n, ty);
        {
            let node = self.tables.merge.node_mut(n);
            node.winners = Ids::default();
            node.pending = Ids::default();
        }
        if self.open_replaced(n)? {
            self.type_paths(n, ty);
        }
        if self.node_field(n).is_some() {
            let shape = match self.validation {
                Some(_) => Shape::Unknown,
                None => Shape::Opaque,
            };
            self.tables.merge.set_shape(n, shape);
            return Ok(());
        }
        if self.replace_or_delete(n) {
            return Ok(());
        }
        if self.tables.merge.is_uncertain_entry(n) {
            self.tables.merge.set_shape(n, Shape::Unknown);
            return Ok(());
        }
        let reach = self.tables.merge.reach(n);
        let types = &self.c.types;
        let option = types.unwrap_option(ty).is_some();
        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        if let Type::Sum(s) = types.get(inner)
            && types.sum(*s).is_nullary()
        {
            let ids = self.tables.merge.node(n).contribs.clone();
            for &id in &ids {
                if let Kind::Select(variant) = self.tables.merge.contrib(id).kind {
                    self.tables.merge.set_kind(
                        id,
                        Kind::Value(Val::Tag(
                            *s,
                            self.c.types.sums[s.index()].decl.unwrap_or(*s),
                            variant,
                        )),
                    );
                }
            }
        }
        let structural = matches!(
            types.get(inner),
            Type::Struct(_) | Type::Map(_, _) | Type::Data
        ) || matches!(types.get(inner), Type::Sum(s) if !types.sum(*s).is_nullary());
        self.classify_wholes(n);
        if option {
            match self.presence(n, reach)? {
                Presence::Absent => {
                    self.tables.merge.set_shape(n, Shape::Absent);
                    return Ok(());
                }
                Presence::Conflict(ids) => {
                    let whole_conflict = !self.tables.merge.static_checked
                        && structural
                        && self.whole_conflict(n).is_some();
                    if !whole_conflict {
                        self.conflict(n, &ids, "E0501")?;
                    }
                    self.tables.merge.set_shape(n, Shape::Conflict);
                    return Ok(());
                }
                Presence::Undecided(none, unchecked) => {
                    self.tables
                        .merge
                        .set_shape(n, Shape::Undecided(none, unchecked));
                    return Ok(());
                }
                Presence::Unknown => {
                    self.tables.merge.set_shape(n, Shape::Unknown);
                    return Ok(());
                }
                Presence::Present => {}
            }
        }
        let deferred: Ids = self
            .tables
            .merge
            .node(n)
            .contribs
            .iter()
            .copied()
            .filter(|&id| {
                matches!(
                    self.tables.merge.contrib(id).kind,
                    Kind::Deferred(_) | Kind::Unchecked(_)
                )
            })
            .collect();
        if self.tables.merge.node(n).whole {
            let shape = match self.c.types.get(inner) {
                Type::Struct(s) => Shape::Struct(*s),
                Type::Map(key, _) => Shape::Map(*key),
                _ => Shape::Leaf,
            };
            self.tables.merge.set_shape(n, shape);
            return Ok(());
        }
        match self.c.types.get(inner).clone() {
            Type::Struct(s) => {
                if n != NodeId::ROOT && self.tables.merge.is_unknown_throughout(n, reach.above) {
                    self.tables.merge.set_shape(n, Shape::Unknown);
                    return Ok(());
                }
                if !option
                    && n != NodeId::ROOT
                    && !self.tables.merge.is_set(n)
                    && reach.top().is_none()
                    && (self.tables.merge.static_checked
                        || self.tables.merge.node(n).checks.is_empty())
                {
                    self.tables.merge.set_shape(n, Shape::Unset);
                    return Ok(());
                }
                self.tables.merge.node_mut(n).pending = deferred;
                self.tables.merge.set_shape(n, Shape::Struct(s));
                let waiting = self.enclosing_whole_pending(n);
                if !waiting || !self.tables.merge.static_checked {
                    self.add_defaults(n, s, waiting)?;
                }
                let types = &self.c.types;
                for (i, field) in types.structure(s).fields.iter().enumerate() {
                    let child = self.tables.merge.child_or_new(n, field_seg(i));
                    self.structure(child, field.ty)?;
                }
            }
            Type::Map(k, v) => {
                let open = !self.keys_are_known(n, reach);
                if open && (reach.above.is_some() || !self.tables.merge.is_set(n)) {
                    self.tables.merge.set_shape(n, Shape::Unknown);
                    return Ok(());
                }
                self.tables.merge.node_mut(n).open = open;
                if !option
                    && !self.tables.merge.is_set(n)
                    && (self.tables.merge.static_checked
                        || self.tables.merge.node(n).checks.is_empty())
                {
                    self.tables.merge.set_shape(n, Shape::Unset);
                    return Ok(());
                }
                self.tables.merge.node_mut(n).pending = deferred;
                self.tables.merge.set_shape(n, Shape::Map(k));
                let children: Vec<NodeId> = self
                    .tables
                    .merge
                    .node(n)
                    .children
                    .iter()
                    .filter(|(seg, _)| matches!(seg, Seg::Key(_) | Seg::Placeholder(_)))
                    .map(|(_, &c)| c)
                    .collect();
                for child in children {
                    self.structure(child, v)?;
                }
            }
            Type::Sum(s) if self.has_selection(n) => self.tagged(n, s, deferred, reach)?,
            _ => {
                let candidates: Ids = self
                    .tables
                    .merge
                    .node(n)
                    .contribs
                    .iter()
                    .copied()
                    .filter(|&id| match &self.tables.merge.contrib(id).kind {
                        Kind::Value(Val::None) => !option,
                        Kind::Value(_) | Kind::Deferred(_) | Kind::Unchecked(_) => true,
                        _ => false,
                    })
                    .collect();
                let top = candidates
                    .iter()
                    .map(|&id| self.tables.merge.contrib(id).prio)
                    .max();
                let selects = matches!(self.c.types.get(inner), Type::Sum(s) if !self.c.types.sum(*s).is_nullary());
                if reach.above.max(reach.mark) >= top && reach.top().is_some()
                    || selects && reach.mark.max(reach.below).is_some()
                {
                    self.tables.merge.set_shape(n, Shape::Unknown);
                    return Ok(());
                }
                let mut winners: Ids = candidates
                    .iter()
                    .copied()
                    .filter(|&id| Some(self.tables.merge.contrib(id).prio) == top)
                    .collect();
                if top == Some(Prio::Default)
                    && !matches!(
                        self.c.types.get(inner),
                        Type::List(_) | Type::Set(_) | Type::Data
                    )
                {
                    if self.inclusion_is_unknown(&winners) {
                        self.tables.merge.set_shape(n, Shape::Unknown);
                        return Ok(());
                    }
                    self.drop_included(&mut winners)?;
                }
                winners.sort_by_key(|id| self.tables.merge.contrib(id).seq);
                let node = self.tables.merge.node_mut(n);
                node.winners = winners;
                self.tables.merge.set_shape(n, Shape::Leaf);
            }
        }
        Ok(())
    }

    /// Returns whether every evaluation gives the map `n` the same keys: no
    /// contribution that may lie at or around it can set it as a whole, and
    /// the ones that may lie inside it lie under keys that certain
    /// contributions create, and delete none.
    fn keys_are_known(&mut self, n: NodeId, reach: Reach) -> bool {
        if reach.above.is_some() {
            return false;
        }
        if reach.top().is_none() {
            return true;
        }
        let path = self.tables.merge.path(n);
        let Some(keys) = self.tables.merge.possible.keys(&path) else {
            return false;
        };
        let children: Vec<Option<NodeId>> = keys
            .iter()
            .map(|key| self.tables.merge.child(n, key))
            .collect();
        self.tables.merge.is_set(n)
            && children.into_iter().all(|child| {
                child.is_some_and(|child| {
                    !self.replace_or_delete(child) && self.tables.merge.creates_entry(child)
                })
            })
    }

    /// Returns whether `n` lies at or inside an attribute that is unknown as
    /// a whole.
    pub(crate) fn under_unknown(&self, n: NodeId) -> bool {
        if self.validation.is_none() {
            return false;
        }
        let mut current = Some(n);
        while let Some(c) = current {
            let node = self.tables.merge.node(c);
            if node.shape == Shape::Unknown {
                return true;
            }
            current = node.parent;
        }
        false
    }

    /// Replaces or deletes the attribute, and returns whether it is deleted.
    /// An `exact` value at `n` discards every contribution of a lower
    /// priority at or under it. An `absent` that no contribution at or under
    /// it outranks leaves the entry out and discards every other
    /// contribution there, also one of its own priority, and one that a
    /// higher contribution outranks is discarded itself.
    fn replace_or_delete(&mut self, n: NodeId) -> bool {
        let decides = |&id: &u32| {
            let contrib = self.tables.merge.contrib(id);
            contrib.prio == Prio::Exact || matches!(contrib.kind, Kind::Absent)
        };
        if !self.tables.merge.node(n).contribs.iter().any(decides) {
            return false;
        }
        let live = |merge: &Merge, id: u32| !matches!(merge.contrib(id).kind, Kind::Spent);
        let at: Vec<u32> = self
            .tables
            .merge
            .node(n)
            .contribs
            .iter()
            .copied()
            .filter(|&id| live(&self.tables.merge, id))
            .collect();
        if at
            .iter()
            .any(|&id| self.tables.merge.contrib(id).prio == Prio::Exact)
        {
            self.replace_lower(n, Prio::Exact);
            let lower: Vec<u32> = self
                .tables
                .merge
                .node(n)
                .contribs
                .iter()
                .copied()
                .chain(self.tables.merge.below(n))
                .filter(|&id| {
                    live(&self.tables.merge, id) && self.tables.merge.contrib(id).prio < Prio::Exact
                })
                .collect();
            for id in lower {
                self.tables.merge.set_kind(id, Kind::Spent);
            }
        }
        let absent = |merge: &Merge, id: u32| {
            live(merge, id) && matches!(merge.contrib(id).kind, Kind::Absent)
        };
        let absents: Vec<u32> = at
            .iter()
            .copied()
            .filter(|&id| absent(&self.tables.merge, id))
            .collect();
        if absents.is_empty() {
            return false;
        }
        let top = absents
            .iter()
            .map(|&id| self.tables.merge.contrib(id).prio)
            .max()
            .unwrap_or(Prio::Declared);
        let higher = |id: &u32| {
            let c = self.tables.merge.contrib(*id);
            live(&self.tables.merge, *id) && c.prio > top
        };
        let kept = at
            .iter()
            .any(|id| higher(id) && !absent(&self.tables.merge, *id))
            || self.tables.merge.below(n).iter().any(higher);
        if kept {
            for id in absents {
                self.tables.merge.set_kind(id, Kind::Spent);
            }
            self.replace_lower(n, top.successor());
            return false;
        }
        self.replace_lower(n, top);
        let ids: Vec<u32> = self
            .tables
            .merge
            .node(n)
            .contribs
            .iter()
            .copied()
            .chain(self.tables.merge.node(n).checks.iter().copied())
            .chain(self.tables.merge.below(n))
            .chain(self.tables.merge.checks_below(n))
            .filter(|&id| live(&self.tables.merge, id) && !absent(&self.tables.merge, id))
            .collect();
        for id in ids {
            self.tables.merge.set_kind(id, Kind::Spent);
        }
        self.tables.merge.set_shape(n, Shape::Deleted);
        true
    }

    /// Types every attribute at and inside `n` that has a fixed path, those of
    /// absent options and unselected variants too, and finds the late whole
    /// values among them.
    fn type_paths(&mut self, n: NodeId, ty: TypeId) {
        let mut open = vec![(n, ty)];
        while let Some((n, ty)) = open.pop() {
            self.tables.merge.set_type(n, ty);
            self.classify_wholes(n);
            self.typed_children(n, &mut open);
        }
    }

    /// Types the attributes as [`Self::type_paths`] does, and reports the late
    /// whole values that conflict with a part or another value of theirs.
    fn static_paths(&mut self, n: NodeId, ty: TypeId) -> R<()> {
        if !self.tables.merge.may_be_late {
            return Ok(());
        }
        self.tables.merge.set_type(n, ty);
        self.classify_wholes(n);
        if self.is_structural(ty)
            && let Some(ids) = self.whole_conflict(n)
        {
            self.conflict(n, &ids, "E0504")?;
        }
        if self.tables.merge.node(n).shape == Shape::Unknown {
            return Ok(());
        }
        let mut children = Vec::new();
        self.typed_children(n, &mut children);
        for (child, ty) in children {
            grow(|| self.static_paths(child, ty))?;
        }
        Ok(())
    }

    /// Returns whether the value of a type has attributes inside it, or its
    /// `Option` does.
    fn is_structural(&self, ty: TypeId) -> bool {
        let types = &self.c.types;
        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        match types.get(inner) {
            Type::Struct(_) | Type::Map(_, _) | Type::Data => true,
            Type::Sum(s) => !types.sum(*s).is_nullary(),
            _ => false,
        }
    }

    /// Adds the attributes inside `n` that its type gives a type to `out`. The
    /// fields of a variant are inside the sum.
    fn typed_children(&self, n: NodeId, out: &mut Vec<(NodeId, TypeId)>) {
        let types = &self.c.types;
        let node = self.tables.merge.node(n);
        let inner = types
            .unwrap_option(node.ty)
            .unwrap_or_else(|| types.peel(node.ty));
        let inner = types.get(inner);
        for (seg, &child) in &node.children {
            match (seg, inner) {
                (Seg::Field(i), Type::Struct(s)) => {
                    let field = types.structure(*s).fields.get(*i as usize);
                    out.extend(field.map(|field| (child, field.ty)));
                }
                (Seg::Key(_) | Seg::Placeholder(_), Type::Map(_, value)) => {
                    out.push((child, *value));
                }
                (Seg::Variant(v), Type::Sum(s)) => {
                    let variant = types.sum(*s).variants.get(*v as usize);
                    let fields = variant.and_then(|variant| variant.fields.as_ref());
                    out.extend(fields.into_iter().flatten().enumerate().filter_map(
                        |(i, field)| {
                            Some((self.tables.merge.child(child, &field_seg(i))?, field.ty))
                        },
                    ));
                }
                _ => {}
            }
        }
    }

    /// Classifies only expressions that genuinely read `self` as late wholes.
    fn classify_wholes(&mut self, n: NodeId) {
        if !self.tables.merge.may_be_late {
            return;
        }
        let node = self.tables.merge.node(n);
        let late = self.is_structural(node.ty)
            && node.contribs.iter().chain(&node.checks).any(|&id| {
                matches!(&self.tables.merge.contrib(id).kind, Kind::Deferred(d) if d.is_late())
                    || matches!(&self.tables.merge.contrib(id).kind, Kind::Unchecked(u) if u.whole)
            });
        self.tables.merge.node_mut(n).late_whole |= late;
    }

    /// Returns a late whole and its forbidden static competitors. A
    /// `default(...)` winner that an including body dropped still counts,
    /// because two whole values at one path conflict whatever the bodies
    /// that wrote them.
    fn whole_conflict(&self, n: NodeId) -> Option<Vec<u32>> {
        let at = self.tables.merge.static_at(n);
        let option = self
            .c
            .types
            .unwrap_option(self.tables.merge.node(n).ty)
            .is_some();
        for &id in &at {
            let contrib = self.tables.merge.contrib(id);
            if !matches!(self.tables.merge.static_kind(id), Kind::Deferred(d) if d.is_late())
                || contrib.prio == Prio::Exact
            {
                continue;
            }
            let mut competitors: Vec<u32> = at
                .iter()
                .copied()
                .chain(self.tables.merge.below_static(n))
                .filter(|&other| {
                    let other_contrib = self.tables.merge.contrib(other);
                    let kind = self.tables.merge.static_kind(other);
                    other != id
                        && !matches!(kind, Kind::Absent | Kind::Remove(_) | Kind::Spent)
                        && other_contrib.prio != Prio::Declared
                        && !(option
                            && at.contains(&other)
                            && (matches!(kind, Kind::Value(Val::None) | Kind::Unknown)
                                || matches!(kind, Kind::Unchecked(u) if u.whole)))
                        && other_contrib.prio <= contrib.prio
                        && !self.may_be_deleted(n, other)
                })
                .collect();
            if !competitors.is_empty() {
                competitors.sort_by_key(|&other| self.tables.merge.contrib(other).seq);
                let mut ids = vec![id];
                ids.extend(competitors);
                return Some(ids);
            }
        }
        None
    }

    /// Returns whether an evaluation may delete or replace the contribution
    /// `id`, which lies at or inside `n`, before it checks the whole values
    /// at `n`. A possible contribution may, and so may a certain one inside
    /// an attribute that is unknown as a whole, where none was applied.
    fn may_be_deleted(&self, n: NodeId, id: u32) -> bool {
        if self.validation.is_none() {
            return false;
        }
        let at = self.tables.merge.locations[id as usize];
        let above = self
            .tables
            .merge
            .possible
            .reach(&self.tables.merge.path(at))
            .above;
        if above >= Some(self.tables.merge.contrib(id).prio) {
            return true;
        }
        let mut current = Some(at);
        while let Some(c) = current.filter(|&c| c != n) {
            current = self.tables.merge.node(c).parent;
            if current.is_some_and(|c| self.tables.merge.node(c).shape == Shape::Unknown) {
                return true;
            }
        }
        false
    }

    /// Defers implicit defaults until enclosing whole values have supplied
    /// their fields, so those defaults cannot become provisional winners.
    fn enclosing_whole_pending(&self, n: NodeId) -> bool {
        let mut current = Some(n);
        while let Some(c) = current {
            let node = self.tables.merge.node(c);
            if matches!(
                node.shape,
                Shape::Struct(_) | Shape::Map(_) | Shape::Tagged(_)
            ) && node.pending.iter().any(|&id| {
                let contrib = self.tables.merge.contrib(id);
                if matches!(&contrib.kind, Kind::Deferred(d) if !d.is_late())
                    && self.covered(c, contrib.prio)
                {
                    return false;
                }
                !self.tables.merge.static_checked
                    || c == n
                    || !self.covered_path(c, n, contrib.prio)
            }) {
                return true;
            }
            if matches!(node.seg, Some(Seg::Placeholder(_))) {
                break;
            }
            current = node.parent;
        }
        false
    }

    /// Whether higher contributions, including supplied whole-value parts,
    /// determine every part of `n`. One slot per priority makes each node's
    /// recursive coverage scan run once per unchanged set of higher contributions.
    /// Mutations invalidate only affected nodes and ancestors, never value
    /// memoization or winner selection.
    fn covered(&self, n: NodeId, priority: Prio) -> bool {
        if let Some(found) = self.tables.merge.node(n).coverage.get()[priority as usize] {
            return found;
        }
        self.tables.merge.measured.set(true);
        let result = grow(|| self.covered_inner(n, priority));
        let node = self.tables.merge.node(n);
        let mut cache = node.coverage.get();
        cache[priority as usize] = Some(result);
        node.coverage.set(cache);
        result
    }

    fn covered_inner(&self, n: NodeId, priority: Prio) -> bool {
        let node = self.tables.merge.node(n);
        if node.contribs.iter().any(|&id| {
            let c = self.tables.merge.contrib(id);
            c.prio > priority && matches!(c.kind, Kind::Unknown)
        }) {
            return true;
        }
        let option = self.c.types.unwrap_option(node.ty);
        let inner = option.unwrap_or_else(|| self.c.types.peel(node.ty));
        let whole = |kind: &Kind| match kind {
            Kind::Unchecked(u) => u.whole && !matches!(self.c.types.get(inner), Type::Struct(_)),
            _ => false,
        };
        if option.is_some()
            && node.contribs.iter().any(|&id| {
                let c = self.tables.merge.contrib(id);
                c.prio > priority
                    && (matches!(c.kind, Kind::Value(Val::None) | Kind::Deferred(_))
                        || whole(&c.kind))
            })
        {
            return true;
        }
        if matches!(self.c.types.get(inner), Type::Map(_, _)) {
            return false;
        }
        if node.contribs.iter().any(|&id| {
            let c = self.tables.merge.contrib(id);
            c.prio > priority
                && match &c.kind {
                    Kind::Value(_) | Kind::Deferred(_) => true,
                    Kind::Unchecked(_) => whole(&c.kind),
                    Kind::Present => {
                        c.complete && matches!(node.shape, Shape::Struct(_) | Shape::Payload(..))
                    }
                    Kind::Select(_) => {
                        self.tables.merge.attributes.contains(&id)
                            || matches!(
                                self.c.types.get(inner),
                                Type::Sum(s) if self.c.types.sum(*s).is_nullary()
                            )
                    }
                    _ => false,
                }
        }) {
            return true;
        }
        let Type::Struct(s) = self.c.types.get(inner) else {
            return false;
        };
        let fields = &self.c.types.structure(*s).fields;
        if fields.is_empty() {
            return node.contribs.iter().any(|&id| {
                let c = self.tables.merge.contrib(id);
                c.prio > priority && matches!(c.kind, Kind::Present)
            });
        }
        fields.iter().enumerate().all(|(i, _)| {
            self.tables
                .merge
                .child(n, &field_seg(i))
                .is_some_and(|child| self.covered(child, priority))
        })
    }

    /// Whether a higher contribution replaces lower parts at this path.
    fn replaced(&self, n: NodeId, priority: Prio) -> bool {
        self.tables
            .merge
            .node(n)
            .replacement
            .is_some_and(|p| p > priority)
            || self.covered(n, priority)
    }

    /// Records a replacement even if its value has no children here.
    fn replace_lower(&mut self, n: NodeId, priority: Prio) {
        if self
            .tables
            .merge
            .node(n)
            .replacement
            .is_some_and(|p| p >= priority)
        {
            return;
        }
        self.tables.merge.node_mut(n).replacement = Some(priority);
        let ids: Vec<u32> = self
            .tables
            .merge
            .node(n)
            .contribs
            .iter()
            .copied()
            .chain(self.tables.merge.below(n))
            .collect();
        for id in ids {
            if self.tables.merge.contrib(id).prio < priority {
                self.tables.merge.set_kind(id, Kind::Spent);
            }
        }
    }

    /// Whether a higher contribution between `base` and `n`
    /// makes `n` independent of the whole value at `base`.
    fn covered_path(&self, base: NodeId, n: NodeId, priority: Prio) -> bool {
        let mut current = Some(n);
        while let Some(c) = current {
            if self.replaced(c, priority) {
                return true;
            }
            if c == base {
                break;
            }
            current = self.tables.merge.node(c).parent;
        }
        false
    }

    /// Adds a whole value's supplied parts without replacing missing map keys.
    fn insert_generated(&mut self, base: NodeId, pending: Pending) {
        let mut n = base;
        if self.replaced(n, pending.contrib.prio) {
            return;
        }
        if matches!(pending.contrib.kind, Kind::Possible(_)) {
            self.tables.merge.insert(n, &pending.path, pending.contrib);
            return;
        }
        for seg in &pending.path {
            n = self.tables.merge.child_or_new(n, seg.clone());
            if self.replaced(n, pending.contrib.prio) {
                return;
            }
            if pending.contrib.complete && matches!(seg, Seg::Key(_) | Seg::Placeholder(_)) {
                self.replace_lower(n, pending.contrib.prio);
            }
        }
        let node = self.tables.merge.node(n);
        let inner = self
            .c
            .types
            .unwrap_option(node.ty)
            .unwrap_or_else(|| self.c.types.peel(node.ty));
        if pending.contrib.complete
            && matches!(pending.contrib.kind, Kind::Present)
            && (self.c.types.as_struct(inner).is_some() || matches!(node.shape, Shape::Payload(..)))
        {
            self.replace_lower(n, pending.contrib.prio);
        }
        self.tables.merge.insert(n, &[], pending.contrib);
    }

    /// Whether a whole value has supplied this complete struct instance.
    /// In the graph, an opaque expression constructs its own defaults, so its
    /// result cannot leave omitted fields for the placeholder's defaults.
    fn supplied(&self, n: NodeId) -> bool {
        self.tables.merge.node(n).contribs.iter().any(|id| {
            let c = self.tables.merge.contrib(*id);
            c.complete && matches!(c.kind, Kind::Present)
                || self.tables.merge.graph_only
                    && matches!(&c.kind, Kind::Deferred(d) if d.form == DeferredForm::Value)
        })
    }

    /// Whether an instance can be created where its enclosing whole lacks it.
    fn potential_fallback(&self, n: NodeId) -> bool {
        self.potential_fallback_with(n, |boundary| self.fallback_creator(boundary))
    }

    fn potential_fallback_with(&self, n: NodeId, mut creator: impl FnMut(NodeId) -> bool) -> bool {
        let mut current = Some(n);
        let mut boundaries = Vec::new();
        while let Some(c) = current {
            let node = self.tables.merge.node(c);
            let option = self.c.types.unwrap_option(node.ty).is_some();
            if option {
                boundaries.push(c);
            }
            let computed_map = node.contribs.iter().chain(&node.checks).any(|&id| {
                matches!(&self.tables.merge.contrib(id).kind, Kind::Deferred(d) if d.form == DeferredForm::MapLiteral)
            });
            if node.late_whole || computed_map {
                return !boundaries.is_empty() && boundaries.into_iter().all(&mut creator);
            }
            if !option
                && matches!(
                    node.seg,
                    Some(Seg::Key(_) | Seg::Placeholder(_) | Seg::Variant(_))
                )
            {
                boundaries.push(c);
            }
            current = node.parent;
        }
        false
    }

    /// Finds applicable contributions that can create an absent instance.
    /// An instance's own defaults cannot create it, but a conditional default
    /// of an enclosing instance can. A genuine whole supplies complete values.
    fn fallback_creator(&self, boundary: NodeId) -> bool {
        let applicable = |n: NodeId, id: u32| {
            let contrib = self.tables.merge.contrib(id);
            !matches!(contrib.kind, Kind::Spent)
                && !self.tables.merge.is_default_of(id, boundary)
                && !self.declared_replaced(n, id)
                && !(n == boundary
                    && (matches!(contrib.kind, Kind::Value(Val::None))
                        || matches!(&contrib.kind, Kind::Deferred(d) if d.is_late())
                        || matches!(&contrib.kind, Kind::Unchecked(u) if u.whole)))
        };
        // A witness survives additions only while it remains attached and
        // applicable. Rechecking also observes spent or replaced defaults,
        // newly typed boundaries and refreshed suspended checks.
        if let Some(cache) = &self.tables.merge.fallback_creators {
            let witness = cache.borrow().get(&boundary).copied();
            if let Some((n, id)) = witness {
                let node = self.tables.merge.node(n);
                let attached = node.contribs.contains(&id) || node.checks.contains(&id);
                let selection = self.tables.merge.node(boundary).parent != Some(n)
                    || matches!(
                        (&self.tables.merge.node(boundary).seg, &self.tables.merge.contrib(id).kind),
                        (Some(Seg::Variant(v)), Kind::Select(selected)) if v == selected
                    );
                if attached && selection && applicable(n, id) {
                    return true;
                }
            }
        }
        let remember = |n, id| {
            if let Some(cache) = &self.tables.merge.fallback_creators {
                cache.borrow_mut().insert(boundary, (n, id));
            }
            true
        };
        let node = self.tables.merge.node(boundary);
        if let (Some(Seg::Variant(variant)), Some(parent)) = (&node.seg, node.parent)
            && let Some(id) = self
                .tables
                .merge
                .node(parent)
                .contribs
                .iter()
                .chain(&self.tables.merge.node(parent).checks)
                .copied()
                .find(|&id| {
                    matches!(self.tables.merge.contrib(id).kind, Kind::Select(v) if v == *variant)
                        && applicable(parent, id)
                })
        {
            return remember(parent, id);
        }
        let mut stack = vec![boundary];
        while let Some(n) = stack.pop() {
            let node = self.tables.merge.node(n);
            if let Some(id) = node
                .contribs
                .iter()
                .chain(&node.checks)
                .copied()
                .find(|&id| applicable(n, id))
            {
                return remember(n, id);
            }
            stack.extend(node.children.values().copied());
        }
        false
    }

    fn has_selection(&self, n: NodeId) -> bool {
        self.tables
            .merge
            .node(n)
            .contribs
            .iter()
            .any(|&id| matches!(self.tables.merge.contrib(id).kind, Kind::Select(_)))
    }

    /// Returns the winners of priority `default` that take no part because
    /// the body of another of `winners` includes their body. Costs a step
    /// for every include followed the first time a body is searched, and
    /// one for every body tested against the bodies that another reaches.
    fn included_winners(&mut self, winners: &[u32]) -> R<Vec<u32>> {
        let bodies: BTreeSet<u32> = winners
            .iter()
            .filter_map(|&id| self.tables.merge.contrib(id).body)
            .collect();
        if bodies.len() < 2 {
            return Ok(Vec::new());
        }
        let mut included: BTreeSet<u32> = BTreeSet::new();
        for &body in &bodies {
            if included.contains(&body) {
                continue;
            }
            let (reached, followed) = self.tables.bodies.reached_by(body);
            let (tested, other) = if reached.len() < bodies.len() {
                (reached, &bodies)
            } else {
                (&bodies, reached)
            };
            included.extend(tested.iter().filter(|b| other.contains(b)));
            let steps = followed + tested.len() as u64;
            if let Some(&first) = winners.first() {
                self.charge(steps, self.tables.merge.contrib(first).at())?;
            }
        }
        Ok(winners
            .iter()
            .copied()
            .filter(|&id| {
                self.tables
                    .merge
                    .contrib(id)
                    .body
                    .is_some_and(|body| included.contains(&body))
            })
            .collect())
    }

    /// Removes from `winners`, which merge as one value, the ones that an
    /// including body overrides, and discards them so that they take no
    /// part anywhere.
    fn drop_included(&mut self, winners: &mut Ids) -> R<()> {
        let dropped = self.included_winners(winners)?;
        for &id in &dropped {
            self.tables.merge.drop_winner(id);
        }
        winners.retain(|id| !dropped.contains(&id));
        Ok(())
    }

    /// Decides whether an optional attribute is present: when a
    /// contribution sets it, or something inside it, with a higher
    /// priority than every `none`. When `default` is the highest priority
    /// there, the contributions whose body the body of another one
    /// includes take no part in the decision. Such a `none` is discarded,
    /// and so is every other one at the attribute itself when the
    /// attribute is `none`.
    ///
    /// What lies inside the attribute can only make it present, so what may
    /// lie there leaves a decision for `none` uncertain, but not one for a
    /// value.
    fn presence(&mut self, n: NodeId, reach: Reach) -> R<Presence> {
        let merge = &self.tables.merge;
        let mut none: Vec<u32> = Vec::new();
        let mut present: Vec<u32> = Vec::new();
        let node = merge.node(n);
        let checks = node.checks.iter().filter(|_| !merge.static_checked);
        for &id in node.contribs.iter().chain(checks) {
            if !merge.static_checked && self.declared_replaced(n, id) {
                continue;
            }
            match merge.contrib(id).kind {
                Kind::Value(Val::None) => none.push(id),
                Kind::Spent => {}
                _ => present.push(id),
            }
        }
        present.extend(merge.below(n).into_iter().filter(|&id| {
            merge.static_checked || !self.declared_replaced(merge.locations[id as usize], id)
        }));
        if !merge.static_checked {
            present.extend(merge.checks_below(n));
        }
        let prio = |id: &u32| self.tables.merge.contrib(*id).prio;
        let top = none.iter().chain(&present).map(prio).max();
        if reach.top().is_some() && reach.top() >= top {
            let undecided = none.iter().map(prio).max().max(reach.above);
            if present.iter().map(prio).max() <= undecided {
                return Ok(Presence::Unknown);
            }
        }
        if top != Some(Prio::Default) {
            return Ok(self.decide_presence(n, &none, &present));
        }
        let winners: Vec<u32> = none
            .iter()
            .chain(&present)
            .copied()
            .filter(|id| prio(id) == Prio::Default)
            .collect();
        let at_default = |ids: &[u32]| ids.iter().any(|id| prio(id) == Prio::Default);
        if at_default(&none) && at_default(&present) && self.inclusion_is_unknown(&winners) {
            return Ok(Presence::Unknown);
        }
        let dropped = self.included_winners(&winners)?;
        none.retain(|id| !dropped.contains(id));
        present.retain(|id| !dropped.contains(id));
        let decided = self.decide_presence(n, &none, &present);
        for id in dropped {
            let is_none = matches!(self.tables.merge.contrib(id).kind, Kind::Value(Val::None));
            if self.tables.merge.locations[id as usize] == n
                && (is_none || matches!(decided, Presence::Absent))
            {
                self.tables.merge.drop_winner(id);
            }
        }
        Ok(decided)
    }

    /// Decides presence from the `none` contributions at an optional
    /// attribute and the contributions at or under it that are present.
    fn decide_presence(&self, n: NodeId, none: &[u32], present: &[u32]) -> Presence {
        let merge = &self.tables.merge;
        let node = merge.node(n);
        let unchecked = |id: &&u32| matches!(merge.contrib(**id).kind, Kind::Unchecked(_));
        let earliest = |ids: &mut dyn Iterator<Item = &u32>| {
            ids.copied().min_by_key(|&id| merge.contrib(id).seq)
        };
        let own = present.iter().filter(unchecked).filter(|&&id| {
            node.contribs.contains(&id)
                && matches!(&merge.contrib(id).kind, Kind::Unchecked(u) if u.whole)
        });
        if let Some(id) = earliest(&mut own.into_iter()) {
            return Presence::Undecided(None, id);
        }
        let deciding = none.iter().copied().max_by_key(|&id| {
            (
                merge.contrib(id).prio,
                std::cmp::Reverse(merge.contrib(id).seq),
            )
        });
        if let Some(deciding) = deciding {
            let prio = merge.contrib(deciding).prio;
            let mut open = present.iter().filter(unchecked).filter(|&&id| {
                let contrib = merge.contrib(id);
                contrib.prio != Prio::Declared && contrib.prio <= prio
            });
            if let Some(id) = earliest(&mut open) {
                return Presence::Undecided(Some(deciding), id);
            }
        }
        let top = |ids: &[u32]| ids.iter().map(|&id| merge.contrib(id).prio).max();
        match (top(none), top(present)) {
            (_, None) => Presence::Absent,
            (None, Some(_)) => Presence::Present,
            (Some(a), Some(b)) if a > b => Presence::Absent,
            (Some(a), Some(b)) if a < b => Presence::Present,
            (Some(a), _) => {
                let mut ids: Vec<u32> = none
                    .iter()
                    .chain(present)
                    .copied()
                    .filter(|&id| merge.contrib(id).prio == a)
                    .collect();
                ids.sort_by_key(|&id| merge.contrib(id).seq);
                Presence::Conflict(ids)
            }
        }
    }

    /// Whether a higher late boundary always removes an enclosing default.
    fn declared_replaced(&self, n: NodeId, id: u32) -> bool {
        let contrib = self.tables.merge.contrib(id);
        let Some(owner) = contrib.default_owner else {
            return false;
        };
        let mut current = Some(n);
        while let Some(c) = current {
            let node = self.tables.merge.node(c);
            if owner == c {
                break;
            }
            let types = &self.c.types;
            let inner = types
                .unwrap_option(node.ty)
                .unwrap_or_else(|| types.peel(node.ty));
            if (types.unwrap_option(node.ty).is_some()
                || matches!(
                    types.get(inner),
                    Type::Struct(_) | Type::Sum(_) | Type::Data
                ))
                && node.contribs.iter().chain(&node.checks).any(|&other| {
                    let candidate = self.tables.merge.contrib(other);
                    candidate.prio > contrib.prio
                        && (matches!(&candidate.kind, Kind::Deferred(d) if d.is_late())
                            || matches!(&candidate.kind, Kind::Unchecked(u) if u.whole))
                })
            {
                return true;
            }
            current = node.parent;
        }
        false
    }

    /// Registers or installs defaults with identical eligibility and suspension.
    fn instance_defaults(
        &mut self,
        n: NodeId,
        file: FileId,
        span: Span,
        fields: Vec<(TypeId, Option<usize>)>,
        validation_only: bool,
    ) -> R<()> {
        if validation_only && !self.potential_fallback(n)
            || (!validation_only || self.tables.merge.graph_only) && self.supplied(n)
        {
            return Ok(());
        }
        let node = self.tables.merge.node_mut(n);
        let installed = if validation_only {
            &mut node.checked_defaults
        } else {
            &mut node.defaults
        };
        if std::mem::replace(installed, true) {
            return Ok(());
        }
        let Some(unit) = self.file_unit(file) else {
            return Err(self.bug(file, span, "a declaration has no unit"));
        };
        let body = Body {
            unit,
            file,
            base: Vec::new(),
            frames: Blocks::from([self.tables.merge.path(n).into()]),
            env: Env::default(),
            via: None,
            body: None,
            defer_values: true,
        };
        for (i, (ty, default)) in fields.into_iter().enumerate() {
            let Some(default) = default else { continue };
            let child = self.tables.merge.child_or_new(n, field_seg(i));
            if validation_only && !self.tables.merge.node(child).checks.is_empty()
                || self.tables.merge.node(child).contribs.iter().any(|&id| {
                    let c = self.tables.merge.contrib(id);
                    c.prio == Prio::Declared
                        && !matches!(c.kind, Kind::Spent)
                        && !self.declared_replaced(child, id)
                })
            {
                continue;
            }
            let span = self.tree(file).node(default).map_or(span, |e| e.span());
            let template = Contrib {
                prio: Prio::Declared,
                kind: Kind::Present,
                file,
                span,
                via: None,
                seq: 0,
                parts: None,
                complete: false,
                default_owner: Some(n),
                body: None,
                raisable: false,
            };
            let e = self.expr_at(unit, default)?;
            let mut out = Vec::new();
            self.contribute(&body, Vec::new(), ty, e, &template, &mut out)?;
            let adds_nothing = matches!(
                out.as_slice(),
                [Pending { path, contrib }] if path.is_empty()
                    && matches!(contrib.kind, Kind::Present | Kind::Value(Val::None))
            );
            if (validation_only || !adds_nothing) && self.open_inside(child)? {
                self.type_paths(child, ty);
            }
            for p in out {
                if validation_only {
                    self.tables.merge.insert_check(child, &p.path, p.contrib);
                } else {
                    self.tables.merge.insert(child, &p.path, p.contrib);
                }
            }
        }
        Ok(())
    }

    fn add_defaults(&mut self, n: NodeId, s: StructId, validation_only: bool) -> R<()> {
        let def = self.c.types.structure(s);
        let fields = def.fields.iter().map(|f| (f.ty, f.default)).collect();
        self.instance_defaults(n, def.file, def.span, fields, validation_only)
    }

    /// Expands an attribute sum value into its selection and payload.
    fn expand_sum_payload(&mut self, n: NodeId, s: SumId, id: u32) -> R<()> {
        let contrib = self.tables.merge.contrib(id).clone();
        let Kind::Value(value) = &contrib.kind else {
            return Ok(());
        };
        let (variant, fields, set) = match value {
            Val::Tag(_, _, v) => (*v, Vec::new(), Vec::new()),
            Val::Variant(v) => (v.index, v.fields.clone(), v.set.clone()),
            _ => return Ok(()),
        };
        self.tables.merge.set_kind(id, Kind::Select(variant));
        self.tables.merge.attributes.insert(id);
        self.tables.merge.invalidate_coverage(n, Some(contrib.prio));
        let params: Vec<(String, TypeId)> = self
            .c
            .types
            .sum(s)
            .variants
            .get(variant as usize)
            .and_then(|v| v.fields.as_ref())
            .map(|f| f.iter().map(|p| (p.name.clone(), p.ty)).collect())
            .unwrap_or_default();
        let payload = self.tables.merge.child_or_new(n, Seg::Variant(variant));
        let template = contrib.payload();
        let complete = contrib.complete;
        let mut out = Vec::new();
        if complete {
            out.push(Pending {
                path: Vec::new(),
                contrib: template.with(Kind::Present),
            });
        }
        for (i, ((name, ty), value)) in params.into_iter().zip(fields).enumerate() {
            if complete || set.get(i).copied().unwrap_or(true) {
                let template = template.part(&name);
                self.decompose(vec![field_seg(i)], ty, value, &template, &mut out)?;
            } else {
                self.charge(1, contrib.at())?;
            }
        }
        for p in out {
            if complete {
                self.insert_generated(payload, p);
            } else {
                self.tables.merge.insert(payload, &p.path, p.contrib);
            }
        }
        Ok(())
    }

    /// Structures a sum selected by tagged blocks. Whole values become a
    /// selection and payload contributions at their own priority.
    fn tagged(&mut self, n: NodeId, s: SumId, deferred: Ids, reach: Reach) -> R<()> {
        let ids = self.tables.merge.node(n).contribs.clone();
        for &id in &ids {
            self.expand_sum_payload(n, s, id)?;
        }
        let selections: Vec<u32> = self
            .tables
            .merge
            .node(n)
            .contribs
            .iter()
            .copied()
            .filter(|&id| matches!(self.tables.merge.contrib(id).kind, Kind::Select(_)))
            .collect();
        let top = selections
            .iter()
            .map(|&id| self.tables.merge.contrib(id).prio)
            .max();
        let pending = deferred
            .iter()
            .map(|&id| self.tables.merge.contrib(id).prio)
            .max();
        let undecided = pending.is_some() && pending >= top;
        let reached = reach.above.max(reach.mark);
        if reached.is_some() && reached >= top.max(pending) {
            self.tables.merge.set_shape(n, Shape::Unknown);
            return Ok(());
        }
        self.tables.merge.node_mut(n).pending = deferred;
        if undecided {
            self.tables.merge.set_shape(n, Shape::Tagged(None));
            return Ok(());
        }
        let mut winners: Vec<u32> = selections
            .into_iter()
            .filter(|&id| Some(self.tables.merge.contrib(id).prio) == top)
            .collect();
        winners.sort_by_key(|&id| self.tables.merge.contrib(id).seq);
        let variants: Vec<u32> = winners
            .iter()
            .filter_map(|&id| match self.tables.merge.contrib(id).kind {
                Kind::Select(v) => Some(v),
                _ => None,
            })
            .collect();
        let Some(&variant) = variants.first() else {
            self.tables.merge.set_shape(n, Shape::Tagged(None));
            return Ok(());
        };
        if variants.iter().any(|&v| v != variant) {
            self.conflict(n, &winners, "E0502")?;
            self.tables.merge.set_shape(n, Shape::Conflict);
            return Ok(());
        }
        self.tables.merge.set_shape(n, Shape::Tagged(Some(variant)));
        let payload = self.tables.merge.child_or_new(n, Seg::Variant(variant));
        self.payload(payload, s, variant)
    }

    fn payload(&mut self, n: NodeId, s: SumId, variant: u32) -> R<()> {
        self.tables.merge.set_type(n, TypeId::ERROR);
        self.tables.merge.set_shape(n, Shape::Payload(s, variant));
        let params: Vec<TypeId> = self
            .c
            .types
            .sum(s)
            .variants
            .get(variant as usize)
            .and_then(|v| v.fields.as_ref())
            .map(|f| f.iter().map(|p| p.ty).collect())
            .unwrap_or_default();
        let waiting = self.enclosing_whole_pending(n);
        if !waiting || !self.tables.merge.static_checked {
            let def = self.c.types.sum(s);
            let fields = def
                .variants
                .get(variant as usize)
                .and_then(|v| v.fields.as_ref())
                .into_iter()
                .flatten()
                .map(|f| (f.ty, f.default))
                .collect();
            self.instance_defaults(n, def.file, def.span, fields, waiting)?;
        }
        for (i, ty) in params.into_iter().enumerate() {
            let child = self.tables.merge.child_or_new(n, field_seg(i));
            self.structure(child, ty)?;
        }
        Ok(())
    }

    /// Returns the merged value of an attribute, computing it on first use.
    pub(crate) fn finalize(&mut self, n: NodeId) -> R<Val> {
        match &self.tables.merge.node(n).state {
            State::Done(v) => return Ok(v.clone()),
            State::Missing => return Ok(Val::None),
            State::Busy => {
                let at = self.node_at(n);
                let path = self.display_path(n);
                return Err(self.fail(
                    at,
                    "E0607",
                    format!("`self` dependencies form a cycle through `{path}`"),
                ));
            }
            State::Open => {}
        }
        self.tables.merge.node_mut(n).state = State::Busy;
        self.tables.finalizing.push(n);
        let result = grow(|| self.finalize_inner(n));
        self.tables.finalizing.pop();
        match result {
            Ok(Some(value)) => {
                self.tables.merge.node_mut(n).state = State::Done(value.clone());
                Ok(value)
            }
            Ok(None) => {
                self.tables.merge.node_mut(n).state = State::Missing;
                Ok(Val::None)
            }
            Err(e) => {
                self.tables.merge.node_mut(n).state = State::Open;
                Err(e)
            }
        }
    }

    /// Returns whether an attribute has no value after finalizing.
    fn is_missing(&self, n: NodeId) -> bool {
        matches!(self.tables.merge.node(n).state, State::Missing)
    }

    fn finalize_inner(&mut self, n: NodeId) -> R<Option<Val>> {
        self.settle(n)?;
        if self.under_unknown(n) {
            return Ok(Some(Val::Unknown));
        }
        if let Some(whole) = self.whole_literal(n) {
            return self.finish_whole(&whole, self.node_at(n)).map(Some);
        }
        match self.tables.merge.node(n).shape.clone() {
            Shape::Unknown => Ok(Some(Val::Unknown)),
            Shape::Open | Shape::Unset | Shape::Deleted => Ok(None),
            Shape::Absent => Ok(self.tables.merge.is_set(n).then_some(Val::None)),
            Shape::Conflict => Ok(Some(Val::None)),
            Shape::Struct(s) => {
                let count = self.c.types.structure(s).fields.len();
                let mut values = Vec::with_capacity(count);
                for i in 0..count {
                    let child = self.tables.merge.child_or_new(n, field_seg(i));
                    let value = self.finalize(child)?;
                    let field = &self.c.types.structure(s).fields[i];
                    if self.is_missing(child) && field.is_required(&self.c.types) {
                        self.missing(n, child);
                    }
                    values.push(value);
                }
                self.new_struct(s, values, self.node_at(n)).map(Some)
            }
            Shape::Map(k) => {
                let at = self.node_at(n);
                let children: Vec<(Seg, NodeId)> = self
                    .tables
                    .merge
                    .node(n)
                    .children
                    .iter()
                    .map(|(s, &c)| (s.clone(), c))
                    .collect();
                let mut entries = Vec::with_capacity(children.len());
                for (seg, child) in children {
                    let Seg::Key(text) = seg else { continue };
                    let value = self.finalize(child)?;
                    if self.is_missing(child) {
                        continue;
                    }
                    entries.push((self.entry_key(child, k, &text, at)?, value));
                }
                if self.tables.merge.node(n).open {
                    return Ok(Some(Val::Unknown));
                }
                self.new_map(entries, at).map(Some)
            }
            Shape::Tagged(Some(v)) => match self.tables.merge.child(n, &Seg::Variant(v)) {
                Some(child) => self.finalize(child).map(Some),
                None => Ok(None),
            },
            Shape::Tagged(None) => Ok(None),
            Shape::Payload(s, variant) => {
                let at = self.node_at(n);
                let variants = &self.c.types.sum(s).variants;
                let params = variants.get(variant as usize);
                let Some(params) = params.and_then(|v| v.fields.as_ref()) else {
                    return self.new_variant(s, variant as usize, None, at).map(Some);
                };
                let mut values = Vec::with_capacity(params.len());
                for (i, param) in params.iter().enumerate() {
                    let child = self.tables.merge.child_or_new(n, field_seg(i));
                    let value = self.finalize(child)?;
                    if self.is_missing(child)
                        && param.default.is_none()
                        && self.c.types.unwrap_option(param.ty).is_none()
                    {
                        self.missing(n, child);
                    }
                    values.push(value);
                }
                self.new_variant(s, variant as usize, Some(values), at)
                    .map(Some)
            }
            Shape::Leaf => self.leaf(n),
            Shape::Opaque => Err(self.opaque_need(n, Need::Field)),
            Shape::Undecided(none, unchecked) => {
                Err(self.opaque_need(n, Need::Presence { none, unchecked }))
            }
        }
    }

    /// Returns the literal that sets the attribute `n` and stayed whole.
    pub(crate) fn whole_literal(&self, n: NodeId) -> Option<Rc<Whole>> {
        match &self
            .tables
            .merge
            .contrib(self.tables.merge.whole_at(n)?)
            .kind
        {
            Kind::Whole(whole) => Some(whole.clone()),
            _ => None,
        }
    }

    /// Returns the keys, of the type `ty`, of the entries that every evaluation
    /// gives the unknown map `n`.
    pub(crate) fn certain_keys(&mut self, n: NodeId, ty: TypeId) -> R<Vec<Val>> {
        let at = self.node_at(n);
        let mut keys = Vec::new();
        for entry in self.tables.merge.inside(n) {
            if let (Some(Seg::Key(text)), State::Done(_)) = (
                self.tables.merge.node(entry).seg.clone(),
                &self.tables.merge.node(entry).state,
            ) {
                keys.push(self.entry_key(entry, ty, &text, at)?);
            }
        }
        Ok(keys)
    }

    /// Returns the key `text` of the entry `n` as a value of the key type
    /// `ty`, where `at` is the place of the map.
    fn entry_key(&mut self, n: NodeId, ty: TypeId, text: &Rc<str>, at: SourceSpan) -> R<Val> {
        let Some(sum) = self.c.types.as_sum(ty) else {
            return Ok(Val::Str(text.clone()));
        };
        let def = self.c.types.sum(sum);
        match def.variant(text) {
            Some((index, _)) => self.new_variant(sum, index, None, at),
            None => Err(self.fail(
                self.node_at(n),
                "E0604",
                format!("`{text}` is not a variant of `{}`", def.name.show()),
            )),
        }
    }

    /// Returns the opaque field that `n` is an instance of.
    pub(crate) fn node_field(&self, n: NodeId) -> Option<(StructId, usize)> {
        let node = self.tables.merge.node(n);
        let Some(Seg::Field(i)) = node.seg else {
            return None;
        };
        let parent = self.tables.merge.node(node.parent?);
        let types = &self.c.types;
        let inner = types
            .unwrap_option(parent.ty)
            .unwrap_or_else(|| types.peel(parent.ty));
        let Type::Struct(s) = types.get(inner) else {
            return None;
        };
        let i = i as usize;
        types
            .structure(*s)
            .fields
            .get(i)
            .filter(|f| f.opaque)
            .map(|_| (*s, i))
    }

    /// Returns where the opaque field that `n` is an instance of is
    /// declared.
    pub(crate) fn opaque_declaration(&self, n: NodeId) -> (FileId, Span) {
        match self.node_field(n) {
            Some((s, i)) => {
                let def = self.c.types.structure(s);
                (def.file, def.fields.get(i).map_or(def.span, |f| f.span))
            }
            None => {
                let at = self.node_at(n);
                (at.file, at.span)
            }
        }
    }

    fn missing(&mut self, parent: NodeId, child: NodeId) {
        let at = if parent == NodeId::ROOT {
            SourceSpan {
                file: self
                    .c
                    .entries
                    .first()
                    .map_or(FileId::new(0), |&u| self.unit_file(u)),
                span: Span { start: 0, end: 0 },
            }
        } else {
            self.node_at(parent)
        };
        let path = self.display_path(child);
        self.tables.errors.push(FileDiagnostic {
            file: Some(at.file),
            diagnostic: Diagnostic::error(
                "E0801",
                at.span,
                format!("the required field `{path}` has no value"),
            )
            .with_help("set it, or give the field a default"),
        });
    }

    /// Evaluates the deferred contributions to the structs, maps, options
    /// and tagged sums around `n`, outermost first, and merges in what they
    /// contribute.
    fn settle(&mut self, n: NodeId) -> R<()> {
        loop {
            let mut outermost = None;
            let mut current = Some(n);
            while let Some(c) = current {
                if self
                    .tables
                    .merge
                    .node(c)
                    .pending
                    .iter()
                    .any(|&id| !self.covered_path(c, n, self.tables.merge.contrib(id).prio))
                {
                    outermost = Some(c);
                }
                current = self.tables.merge.node(c).parent;
            }
            let Some(c) = outermost else { return Ok(()) };
            let mut pending = std::mem::take(&mut self.tables.merge.node_mut(c).pending);
            pending.sort_by_key(|id| std::cmp::Reverse(self.tables.merge.contrib(id).prio));
            for &id in &pending {
                let contrib = self.tables.merge.contrib(id).clone();
                if self.replaced(c, contrib.prio) {
                    self.tables.merge.set_kind(id, Kind::Spent);
                } else if self.tables.merge.may_be_replaced(c, contrib.prio) {
                    self.tables.merge.set_kind(id, Kind::Unknown);
                } else if let Kind::Unchecked(_) = &contrib.kind {
                    if !self.covered_path(c, n, contrib.prio) {
                        return Err(self.opaque_need(n, Need::Contribution(id)));
                    }
                } else if let Kind::Deferred(deferred) = &contrib.kind {
                    let ty = self.tables.merge.node(c).ty;
                    let types = &self.c.types;
                    let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
                    if deferred.is_late()
                        && (types.unwrap_option(ty).is_some()
                            || matches!(
                                types.get(inner),
                                Type::Struct(_) | Type::Sum(_) | Type::Data
                            ))
                    {
                        self.replace_lower(c, contrib.prio);
                    }
                    let out = self.run_deferred(deferred, &contrib)?;
                    self.tables.merge.set_kind(id, Kind::Spent);
                    for p in out {
                        if p.path.is_empty()
                            && matches!(p.contrib.kind, Kind::Value(Val::None))
                            && self
                                .c
                                .types
                                .unwrap_option(self.tables.merge.node(c).ty)
                                .is_some()
                        {
                            let ids = self
                                .tables
                                .merge
                                .node(c)
                                .contribs
                                .iter()
                                .copied()
                                .chain(self.tables.merge.below(c))
                                .collect::<Vec<_>>();
                            for other in ids {
                                if self.tables.merge.contrib(other).prio <= contrib.prio {
                                    self.tables.merge.set_kind(other, Kind::Spent);
                                }
                            }
                        }
                        self.insert_generated(c, p);
                    }
                }
                self.restructure(c)?;
                if self.tables.merge.node(c).shape == Shape::Unknown {
                    return Ok(());
                }
            }
        }
    }

    fn run_deferred(&mut self, deferred: &Deferred, template: &Contrib) -> R<Vec<Pending>> {
        let mut frames = Vec::with_capacity(deferred.frames.len());
        for path in &*deferred.frames {
            match self.tables.merge.resolve(path) {
                Some(node) => frames.push(Frame::Node(node)),
                None => {
                    return Err(self.bug(
                        template.file,
                        template.span,
                        "a block of `self` is missing",
                    ));
                }
            }
        }
        self.evaluate_deferred(deferred, &frames, template)
    }

    /// Merges the winning contributions of an attribute that is neither a
    /// struct, a map nor a tagged sum.
    fn leaf(&mut self, n: NodeId) -> R<Option<Val>> {
        let winners = self.tables.merge.node(n).winners.clone();
        if winners.is_empty() {
            return Ok(None);
        }
        for &id in &winners {
            let contrib = self.tables.merge.contrib(id).clone();
            if let Kind::Unchecked(_) = &contrib.kind {
                return Err(self.opaque_need(n, Need::Contribution(id)));
            }
            let Kind::Deferred(deferred) = &contrib.kind else {
                continue;
            };
            let out = self.run_deferred(deferred, &contrib)?;
            let (value, parts) = out
                .into_iter()
                .find(|p| p.path.is_empty())
                .and_then(|p| match p.contrib.kind {
                    Kind::Value(v) => Some((v, p.contrib.parts)),
                    Kind::Unknown => Some((Val::Unknown, None)),
                    _ => None,
                })
                .unwrap_or((Val::None, None));
            self.tables.merge.set_kind(id, Kind::Value(value));
            self.tables.merge.contribs[id as usize].parts = parts;
        }
        let mut values: Vec<(Val, u32)> = Vec::with_capacity(winners.len());
        for id in winners.iter().copied() {
            if let Kind::Value(v) = &self.tables.merge.contrib(id).kind {
                values.push((v.clone(), id));
            }
        }
        let ty = self.tables.merge.node(n).ty;
        let types = &self.c.types;
        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        let at = self.node_at(n);
        if matches!(types.get(inner), Type::List(_) | Type::Set(_))
            && self.list_is_unknown(&winners, &values)
        {
            return Ok(Some(Val::Unknown));
        }
        if matches!(types.get(inner), Type::List(_) | Type::Set(_))
            && values.iter().any(|(v, _)| v.is_none())
            && values.iter().any(|(v, _)| !v.is_none())
        {
            self.decide_included_none(n, &mut values)?;
        }
        if values.iter().all(|(v, _)| v.is_none()) {
            return Ok(Some(Val::None));
        }
        let mut removed: Vec<Val> = Vec::new();
        for id in self.removals(n) {
            let removal = match &self.tables.merge.contrib(id).kind {
                Kind::Remove(removal) => removal.clone(),
                _ => continue,
            };
            let value = match removal {
                Removal::Value(value) => value,
                Removal::Deferred(deferred) => {
                    let contrib = self.tables.merge.contrib(id).clone();
                    let out = self.run_deferred(&deferred, &contrib)?;
                    let value = out
                        .into_iter()
                        .find(|p| p.path.is_empty())
                        .and_then(|p| match p.contrib.kind {
                            Kind::Value(v) => Some(v),
                            Kind::Unknown => Some(Val::Unknown),
                            _ => None,
                        })
                        .unwrap_or(Val::None);
                    self.tables
                        .merge
                        .set_kind(id, Kind::Remove(Removal::Value(value.clone())));
                    value
                }
            };
            removed.push(value);
        }
        match self.c.types.get(inner) {
            Type::Data => self.merge_data(n, &mut Vec::new(), values, at).map(Some),
            Type::List(_) | Type::Set(_) if values.iter().all(|(v, _)| !v.is_none()) => {
                let parts: usize = values.iter().map(|(v, _)| v.items().len()).sum();
                self.charge(parts as u64, at)?;
                let mut items = Vec::with_capacity(parts);
                'items: for item in values.iter().flat_map(|(v, _)| v.items()) {
                    for other in &removed {
                        if item.holds_unknown() || other.holds_unknown() {
                            return Ok(Some(Val::Unknown));
                        }
                        if self.equals(item, other, at)? {
                            continue 'items;
                        }
                    }
                    items.push(item.clone());
                }
                if matches!(self.c.types.get(inner), Type::Set(_)) {
                    self.new_set(items, at).map(Some)
                } else {
                    self.new_list(items, at).map(Some)
                }
            }
            Type::Int
                if values.len() > 1
                    && self.c.types.unwrap_option(ty).is_none()
                    && self.merge_edition(n).larger_int_wins() =>
            {
                if values.iter().any(|(v, _)| v.holds_unknown()) {
                    return Ok(Some(Val::Unknown));
                }
                let largest = values.iter().filter_map(|(v, _)| match v {
                    Val::Int(i) => Some(*i),
                    _ => None,
                });
                match largest.max() {
                    Some(i) => Ok(Some(Val::Int(i))),
                    None => self.scalar(n, &[], values, at).map(Some),
                }
            }
            _ if values.iter().any(|(v, _)| v.holds_unknown()) => {
                self.scalar(n, &[], values, at).map(Some)
            }
            _ => match self.earlier_dropped_equal(n, &values, at)? {
                Some(value) => Ok(Some(value)),
                None => self.scalar(n, &[], values, at).map(Some),
            },
        }
    }

    /// Returns the edition that decides how the contributions at `n` merge:
    /// the edition of the file that declares the nearest field at or above
    /// `n`, which is the file of the root struct for the root. The files
    /// that contribute never decide it.
    fn merge_edition(&self, n: NodeId) -> Edition {
        let types = &self.c.types;
        let mut current = n;
        let declaring = loop {
            let node = self.tables.merge.node(current);
            match (&node.seg, node.parent) {
                (Some(Seg::Field(_)), Some(parent)) => break self.tables.merge.node(parent),
                (_, Some(parent)) => current = parent,
                (_, None) => break node,
            }
        };
        let file = match declaring.shape {
            Shape::Payload(s, _) => {
                let sum = types.sum(types.sum(s).decl.unwrap_or(s));
                (!sum.builtin).then_some(sum.file)
            }
            _ => {
                let ty = declaring.ty;
                let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
                types.as_struct(inner).map(|s| types.structure(s).file)
            }
        };
        file.and_then(|f| self.c.edition(f))
            .unwrap_or(Edition::FIRST)
    }

    /// Returns the value of the earliest winner at `n` that an including
    /// body dropped, when it comes before every winner in `values` and
    /// every one of them and every other dropped winner compares equal to
    /// it. Equal winners then give the value they gave before any was
    /// dropped. A dropped winner that was not evaluated takes no part, and
    /// one that holds an unknown leaves the value unknown.
    fn earlier_dropped_equal(
        &mut self,
        n: NodeId,
        values: &[(Val, u32)],
        at: SourceSpan,
    ) -> R<Option<Val>> {
        let merge = &self.tables.merge;
        let dropped: Vec<(Val, u32)> = merge
            .node(n)
            .contribs
            .iter()
            .filter_map(|id| match merge.dropped.get(id) {
                Some(Kind::Value(v)) => Some((v.clone(), *id)),
                _ => None,
            })
            .collect();
        let seq = |id: u32| merge.contrib(id).seq;
        let Some((first, first_id)) = dropped.iter().min_by_key(|(_, id)| seq(*id)) else {
            return Ok(None);
        };
        if values.iter().any(|(_, id)| seq(*id) < seq(*first_id)) {
            return Ok(None);
        }
        if dropped.iter().any(|(v, _)| v.holds_unknown()) {
            return Ok(Some(Val::Unknown));
        }
        let first = first.clone();
        for (value, _) in values.iter().chain(&dropped) {
            if !self.equals(value, &first, at)? {
                return Ok(None);
            }
        }
        Ok(Some(first))
    }

    /// Applies the rule of an including body to the winners of an optional
    /// list or set at priority `default` when some evaluated to `none` and
    /// others to a value, as it applies to a literal `none` when presence is
    /// decided. The winners that the body of another one includes do not
    /// decide whether the value is `none`. When the others are all `none`,
    /// only they remain. When they all have a value, the winners with a
    /// value remain and merge as a list or set. Otherwise the others
    /// remain and conflict.
    fn decide_included_none(&mut self, n: NodeId, values: &mut Vec<(Val, u32)>) -> R<()> {
        let ids: Vec<u32> = values.iter().map(|(_, id)| *id).collect();
        if ids
            .first()
            .is_none_or(|&id| self.tables.merge.contrib(id).prio != Prio::Default)
        {
            return Ok(());
        }
        let dropped = self.included_winners(&ids)?;
        if dropped.is_empty() {
            return Ok(());
        }
        let deciding = values.iter().filter(|(_, id)| !dropped.contains(id));
        let none = deciding.clone().all(|(v, _)| v.is_none());
        let present = deciding.clone().all(|(v, _)| !v.is_none());
        let spent: Vec<u32> = values
            .iter()
            .filter(|(v, id)| {
                if none {
                    !v.is_none()
                } else if present {
                    v.is_none()
                } else {
                    dropped.contains(id)
                }
            })
            .map(|(_, id)| *id)
            .collect();
        values.retain(|(_, id)| !spent.contains(id));
        for &id in &spent {
            self.tables.merge.set_kind(id, Kind::Spent);
        }
        self.tables
            .merge
            .node_mut(n)
            .winners
            .retain(|id| !spent.contains(&id));
        Ok(())
    }

    /// Returns whether the winners of a list or a set do not decide its
    /// elements: one of them is unknown, or a `none` competes and it is
    /// uncertain which of them another one overrides.
    fn list_is_unknown(&self, winners: &[u32], values: &[(Val, u32)]) -> bool {
        values.iter().any(|(v, _)| matches!(v, Val::Unknown))
            || values.iter().any(|(v, _)| v.is_none())
                && winners
                    .first()
                    .is_some_and(|&id| self.tables.merge.contrib(id).prio == Prio::Default)
                && self.inclusion_is_unknown(winners)
    }

    /// Returns the value of equal winners, or reports `E0501` and returns
    /// the first. A winner that holds an unknown conflicts with nothing, and
    /// leaves the value unknown when it is not the only one.
    fn scalar(
        &mut self,
        n: NodeId,
        keys: &[String],
        values: Vec<(Val, u32)>,
        at: SourceSpan,
    ) -> R<Val> {
        if let [(value, _)] = values.as_slice()
            && value.holds_unknown()
        {
            return Ok(value.clone());
        }
        let mut known = values.iter().filter(|(v, _)| !v.holds_unknown());
        let Some(first) = known.next().map(|(v, _)| v.clone()) else {
            return Ok(match values.is_empty() {
                true => Val::None,
                false => Val::Unknown,
            });
        };
        let uncertain = values.iter().any(|(v, _)| v.holds_unknown());
        let mut agree = true;
        for (value, _) in known {
            agree = self.equals(value, &first, at)?;
            if !agree {
                break;
            }
        }
        if !agree {
            let ids: Vec<u32> = values.iter().map(|(_, id)| *id).collect();
            let shown: Vec<Val> = values.into_iter().map(|(v, _)| v).collect();
            self.report_conflict(n, keys, &ids, Some(&shown), "E0501")?;
        }
        Ok(if uncertain { Val::Unknown } else { first })
    }

    /// Merges `Data` values by their shape: maps and structs per key,
    /// lists by concatenation, sets by union, anything else as a scalar.
    fn merge_data(
        &mut self,
        n: NodeId,
        keys: &mut Vec<String>,
        values: Vec<(Val, u32)>,
        at: SourceSpan,
    ) -> R<Val> {
        grow(|| {
            if values.iter().any(|(v, _)| matches!(v, Val::Unknown)) {
                return Ok(Val::Unknown);
            }
            let shape = |v: &Val| match v {
                Val::Map(_) | Val::Struct(_) => 0,
                Val::List(_) => 1,
                Val::Set(_) => 2,
                _ => 3,
            };
            let Some(first) = values.first().map(|(v, _)| shape(v)) else {
                return Ok(Val::None);
            };
            if values.iter().any(|(v, _)| shape(v) != first) {
                let ids: Vec<u32> = values.iter().map(|(_, id)| *id).collect();
                let shown: Vec<Val> = values.into_iter().map(|(v, _)| v).collect();
                self.report_conflict(n, keys, &ids, Some(&shown), "E0503")?;
                return Ok(Val::None);
            }
            match first {
                0 => {
                    if let Some((Val::Struct(s), _)) = values.first()
                        && values
                            .iter()
                            .all(|(v, _)| matches!(v, Val::Struct(o) if self.c.types.same_struct_decl(o.id, s.id)))
                    {
                        let id = s.id;
                        let count = s.fields.len();
                        let mut fields = Vec::with_capacity(count);
                        for i in 0..count {
                            let name = self.c.types.structure(id).fields[i].name.clone();
                            let column = values
                                .iter()
                                .filter_map(|(v, c)| match v {
                                    Val::Struct(s) => s.fields.get(i).map(|f| (f.clone(), *c)),
                                    _ => None,
                                })
                                .collect();
                            keys.push(name);
                            let merged = self.merge_data(n, keys, column, at);
                            keys.pop();
                            fields.push(merged?);
                        }
                        return self.new_struct(id, fields, at);
                    }
                    let mut grouped: BTreeMap<Key, Vec<(Val, u32)>> = BTreeMap::new();
                    for (index, (value, id)) in values.iter().enumerate() {
                        self.loop_check(index, at)?;
                        let entries = self.entries(value);
                        self.merged_items(entries.len(), at)?;
                        for (key, item) in entries {
                            grouped.entry(Key(key)).or_default().push((item, *id));
                        }
                    }
                    let mut entries = Vec::with_capacity(grouped.len());
                    for (Key(key), items) in grouped {
                        keys.push(key.text(&self.c.types));
                        let merged = self.merge_data(n, keys, items, at);
                        keys.pop();
                        entries.push((key, merged?));
                    }
                    self.new_map(entries, at)
                }
                1 | 2 => {
                    let len = values.iter().map(|(v, _)| v.items().len()).sum();
                    self.merged_items(len, at)?;
                    let mut items = Vec::with_capacity(len);
                    for (value, _) in &values {
                        items.extend_from_slice(value.items());
                    }
                    match first {
                        1 => self.new_list(items, at),
                        _ => self.new_set(items, at),
                    }
                }
                _ => self.scalar(n, keys, values, at),
            }
        })
    }

    /// Counts `len` elements or entries that a merge copies.
    fn merged_items(&mut self, len: usize, at: SourceSpan) -> R<()> {
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        self.charge(len, at)?;
        self.hold(super::collection_bytes(len), at)
    }

    /// Returns the entries of a map, or the fields of a struct keyed by
    /// their names.
    fn entries(&self, value: &Val) -> Vec<(Val, Val)> {
        match value {
            Val::Map(m) => m.entries.clone(),
            Val::Struct(s) => self
                .c
                .types
                .structure(s.id)
                .fields
                .iter()
                .zip(&s.fields)
                .map(|(f, v)| (Val::Str(f.name.as_str().into()), v.clone()))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn conflict(&mut self, n: NodeId, ids: &[u32], code: &'static str) -> R<()> {
        self.report_conflict(n, &[], ids, None, code)
    }

    /// Reports contributions of equal priority that do not agree, citing
    /// every one of them.
    ///
    /// # Errors
    ///
    /// A limit that describing a value reaches stops a validation, which
    /// keeps the conflict without the values it did not describe. An
    /// evaluation records the limit in place of the conflict and goes on.
    fn report_conflict(
        &mut self,
        n: NodeId,
        keys: &[String],
        ids: &[u32],
        values: Option<&[Val]>,
        code: &'static str,
    ) -> R<()> {
        let mut path = self.attr_path(n);
        for key in keys {
            path = path.join(key.clone());
        }
        let Some(&first) = ids.first() else {
            return Ok(());
        };
        let primary = self.tables.merge.contrib(first).at();
        let (message, help) = match code {
            "E0502" => (
                format!("tagged blocks select different variants of `{path}`"),
                "keep the blocks of one variant, or select the variant with `force(...)`",
            ),
            "E0504" => (
                format!(
                    "a late whole value for `{path}` has other contributions at equal or lower priority"
                ),
                "remove the other contributions, raise their priority, or compute the whole value without `self`",
            ),
            "E0503" => (
                format!("`Data` values of different shapes for `{path}`"),
                self.conflict_help(n, ids, keys.is_empty()),
            ),
            _ => (
                format!("conflicting values for `{path}`"),
                self.conflict_help(n, ids, keys.is_empty()),
            ),
        };
        let mut diagnostic = Diagnostic::error(code, primary.span, message).with_help(help);
        for (i, &id) in ids.iter().enumerate() {
            let contrib = self.tables.merge.contrib(id).clone();
            let kind = self.tables.merge.static_kind(id).clone();
            if code == "E0504"
                && matches!(kind, Kind::Present)
                && ids.iter().any(|&other| {
                    let other_kind = self.tables.merge.static_kind(other);
                    let other = self.tables.merge.contrib(other);
                    other.file == contrib.file
                        && other.span.start >= contrib.span.start
                        && other.span.end <= contrib.span.end
                        && (other.span != contrib.span
                            || matches!(
                                other_kind,
                                Kind::Value(_) | Kind::Deferred(_) | Kind::Select(_)
                            ))
                })
            {
                continue;
            }
            let what = match (values.and_then(|v| v.get(i)), &kind) {
                (Some(value), _) | (None, Kind::Value(value)) => {
                    match self.describe(value, code, contrib.at()) {
                        Ok(text) => text,
                        Err(stop) if self.validation.is_some() => {
                            self.tables.errors.push(FileDiagnostic {
                                file: Some(primary.file),
                                diagnostic,
                            });
                            return Err(stop);
                        }
                        Err(Stop::Stop(stop)) => {
                            self.tables.errors.push(*stop);
                            return Ok(());
                        }
                        Err(Stop::Return(_)) => return Ok(()),
                    }
                }
                (None, Kind::Select(v)) => {
                    let name = self.variant_name(n, *v);
                    format!("`{name}`")
                }
                (None, Kind::Present | Kind::Whole(_) | Kind::Spent) => "present".to_owned(),
                (None, Kind::Deferred(_)) => "a value that reads `self`".to_owned(),
                (None, Kind::Unchecked(_)) => "an unchecked value".to_owned(),
                (None, Kind::Absent) => "`absent`".to_owned(),
                (None, Kind::Remove(_)) => "a removal".to_owned(),
                (None, Kind::Unknown | Kind::Possible(_)) => {
                    "a value that depends on the application".to_owned()
                }
            };
            let mut label = format!("{what} ({})", contrib.prio.name());
            if let Some(site) = contrib.via.as_ref().and_then(|v| v.first()) {
                label.push_str(&format!(", included from {}", self.location(*site)));
            }
            diagnostic = diagnostic.with_label(Some(contrib.file), contrib.span, label);
        }
        self.tables.errors.push(FileDiagnostic {
            file: Some(primary.file),
            diagnostic,
        });
        Ok(())
    }

    /// Returns the help for the conflicting values `ids` at `n`, or inside
    /// it when they are not the `whole` values. It names a priority only
    /// when giving it to one of the values settles the conflict: each value
    /// is the whole right side of an attribute, and no two come from one
    /// place.
    fn conflict_help(&self, n: NodeId, ids: &[u32], whole: bool) -> &'static str {
        const KEEP: &str = "keep one of them";
        let contrib = |id: &u32| self.tables.merge.contrib(*id);
        let (own, inner): (Vec<u32>, Vec<u32>) = ids
            .iter()
            .partition(|&&id| self.tables.merge.locations[id as usize] == n);
        let Some(prio) = own.first().map(|id| contrib(id).prio) else {
            return KEEP;
        };
        let mut places = BTreeMap::new();
        let mut settles = whole
            && own.iter().map(contrib).all(|c| {
                c.raisable
                    && c.prio == prio
                    && places.insert((c.file, c.span.start), c.span.end).is_none()
            });
        // A struct or map that conflicts with `none` is cited with its
        // fields, which take the priority of the same statement.
        settles &= inner.iter().map(contrib).all(|c| {
            let before = places.range(..=(c.file, c.span.start)).next_back();
            before.is_some_and(|((file, _), end)| *file == c.file && c.span.end <= *end)
        });
        // `exact` around a value with fields would also drop the fields that
        // other contributions set.
        let has_fields = own.iter().any(|&id| self.has_fields(n, id));
        match prio {
            Prio::Default if settles => {
                "keep one of them, or write the one that should win without `default(...)`"
            }
            Prio::Plain if settles => {
                "keep one of them, or mark the one that should win with `force(...)`"
            }
            Prio::Force if settles && !has_fields => {
                "keep one of them, or replace `force(...)` with `exact(...)` around the one that should win"
            }
            _ => KEEP,
        }
    }

    /// Returns whether the contribution `id` at `n` is a struct, a map or a
    /// variant with a payload, or may turn out to be one.
    fn has_fields(&self, n: NodeId, id: u32) -> bool {
        let types = &self.c.types;
        let ty = self.tables.merge.node(n).ty;
        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        let sum = types.as_sum(inner).map(|s| types.sum(s));
        match self.tables.merge.static_kind(id) {
            Kind::Present | Kind::Whole(_) => true,
            Kind::Value(value) => {
                matches!(value, Val::Map(_) | Val::Struct(_) | Val::Variant(_))
            }
            Kind::Select(variant) => sum
                .and_then(|sum| sum.variants.get(*variant as usize))
                .is_some_and(|variant| variant.fields.is_some()),
            Kind::Deferred(_) => {
                matches!(
                    types.get(inner),
                    Type::Struct(_) | Type::Map(..) | Type::Data
                ) || sum.is_some_and(|sum| !sum.is_nullary())
            }
            _ => false,
        }
    }

    fn describe(&mut self, value: &Val, code: &str, at: SourceSpan) -> R<String> {
        if code == "E0503" {
            return Ok(match value {
                Val::Map(_) | Val::Struct(_) => "a map",
                Val::List(_) => "a list",
                Val::Set(_) => "a set",
                _ => "a scalar",
            }
            .to_owned());
        }
        self.describe_value(value, at)
    }

    fn variant_name(&self, n: NodeId, variant: u32) -> Cow<'c, str> {
        let ty = self.tables.merge.node(n).ty;
        let types = &self.c.types;
        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
        types
            .as_sum(inner)
            .and_then(|s| types.sum(s).variants.get(variant as usize))
            .map_or_else(|| variant.to_string().into(), |v| v.name.as_str().into())
    }

    /// Returns `file:line:column` of a place.
    pub(crate) fn location(&self, at: SourceSpan) -> String {
        let file = self.c.program.file(at.file);
        let text = file.parsed.tree.root().text();
        let before = text.get(..at.span.start).unwrap_or(text);
        let line = before.matches('\n').count() + 1;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let column = before[start..].chars().count() + 1;
        format!("{}:{line}:{column}", file.name)
    }

    /// Returns the name of the step from the parent of `n` to `n`.
    pub(crate) fn key_name(&self, n: NodeId) -> Cow<'_, str> {
        let node = self.tables.merge.node(n);
        let Some(parent) = node.parent else {
            return Cow::Borrowed("");
        };
        let types = &self.c.types;
        let parent_node = self.tables.merge.node(parent);
        match &node.seg {
            Some(Seg::Key(k)) => Cow::Borrowed(k),
            Some(Seg::Placeholder(i)) => format!("#{i}").into(),
            Some(Seg::Variant(v)) => self.variant_name(parent, *v),
            Some(Seg::Field(i)) => {
                let i = *i as usize;
                let name = match parent_node.shape {
                    Shape::Payload(s, v) => types
                        .sum(s)
                        .variants
                        .get(v as usize)
                        .and_then(|v| v.fields.as_ref())
                        .and_then(|f| f.get(i))
                        .map(|p| p.name.as_str()),
                    _ => {
                        let ty = parent_node.ty;
                        let inner = types.unwrap_option(ty).unwrap_or_else(|| types.peel(ty));
                        types
                            .as_struct(inner)
                            .and_then(|s| types.structure(s).fields.get(i))
                            .map(|f| f.name.as_str())
                    }
                };
                name.map_or_else(|| format!("#{i}").into(), Cow::Borrowed)
            }
            Some(Seg::Any) | None => Cow::Borrowed(""),
        }
    }

    pub(crate) fn attr_path(&self, n: NodeId) -> AttrPath {
        let mut keys = Vec::new();
        let mut current = Some(n);
        while let Some(c) = current {
            if c != NodeId::ROOT {
                keys.push(self.key_name(c).into_owned());
            }
            current = self.tables.merge.node(c).parent;
        }
        keys.reverse();
        AttrPath::new(keys)
    }

    pub(crate) fn display_path(&self, n: NodeId) -> String {
        if self.tables.merge.graph_only && n != NodeId::ROOT {
            let mut keys = Vec::new();
            let mut current = Some(n);
            while let Some(c) = current {
                if c != NodeId::ROOT {
                    keys.push(match self.tables.merge.node(c).seg {
                        Some(Seg::Placeholder(i)) => format!("#{i}"),
                        _ => AttrPath::new(vec![self.key_name(c).into_owned()]).to_string(),
                    });
                }
                current = self.tables.merge.node(c).parent;
            }
            keys.reverse();
            return keys.join(".");
        }
        let path = self.attr_path(n);
        if path.keys().is_empty() {
            "the root".to_owned()
        } else {
            path.to_string()
        }
    }

    /// Checks computed-entry instances in a disposable trie, never in the value
    /// being merged. Only participating literals can introduce placeholders.
    fn check_cycles(
        &mut self,
        top: NodeId,
        fallback_owners: &BTreeSet<NodeId>,
        targets: &[NodeId],
        stops: &[NodeId],
    ) -> R<Vec<NodeId>> {
        let mut pending = Vec::new();
        for n in self.tables.merge.reached(top) {
            pending.extend(self.computed_literals(n).into_iter().map(|id| (n, id)));
        }
        if pending.is_empty() {
            return self.dependency_order(top, fallback_owners, targets, stops);
        }
        let graph = self.tables.merge.clone();
        let original = std::mem::replace(&mut self.tables.merge, graph);
        let original_len = original.nodes.len();
        self.tables.merge.graph_only = true;
        self.tables.merge.fallback_creators = Some(RefCell::new(BTreeMap::new()));
        let result = (|| {
            let mut expanded = BTreeSet::new();
            while let Some((n, id)) = pending.pop() {
                if !expanded.insert(id) {
                    continue;
                }
                let contrib = self.tables.merge.contrib(id).clone();
                let Kind::Deferred(deferred) = &contrib.kind else {
                    continue;
                };
                let types = &self.c.types;
                let inner = types
                    .unwrap_option(deferred.ty)
                    .unwrap_or_else(|| types.peel(deferred.ty));
                let Type::Map(_, value_ty) = *types.get(inner) else {
                    continue;
                };
                let out = self.computed_instances(deferred, &contrib)?;
                let mut instances = BTreeSet::new();
                for p in out {
                    let Some(seg) = p.path.first() else { continue };
                    let instance = self.tables.merge.child_or_new(n, seg.clone());
                    instances.insert(instance);
                    self.tables.merge.insert(n, &p.path, p.contrib);
                }
                self.tables.merge.static_checked = false;
                for instance in instances {
                    self.structure(instance, value_ty)?;
                    for child in self.tables.merge.reached(instance) {
                        pending.extend(
                            self.computed_literals(child)
                                .into_iter()
                                .map(|id| (child, id)),
                        );
                    }
                }
                self.tables.merge.static_checked = true;
            }
            let mut owners: BTreeSet<NodeId> = self
                .tables
                .merge
                .nodes
                .iter()
                .filter(|node| !node.checks.is_empty())
                .filter_map(|node| node.parent)
                .collect();
            self.tables.merge.fallback_creators = None;
            let mut creators = BTreeMap::new();
            owners.retain(|&owner| {
                self.potential_fallback_with(owner, |boundary| {
                    *creators
                        .entry(boundary)
                        .or_insert_with(|| self.fallback_creator(boundary))
                })
            });
            self.dependency_order(top, &owners, targets, stops)
        })();
        self.tables.merge = original;
        self.tables
            .selection
            .reasons
            .retain(|n, _| n.index() < original_len);
        result.map(|order| {
            order
                .into_iter()
                .filter(|n| n.index() < original_len)
                .collect()
        })
    }

    /// Returns participating computed-key literals at one graph node.
    fn computed_literals(&self, n: NodeId) -> Vec<u32> {
        let node = self.tables.merge.node(n);
        let literal = |id| match &self.tables.merge.contrib(id).kind {
            Kind::Deferred(deferred) => deferred.form == DeferredForm::MapLiteral,
            _ => false,
        };
        node.pending
            .iter()
            .chain(&node.winners)
            .chain(&node.checks)
            .copied()
            .filter(|&id| {
                literal(id)
                    && !self.declared_replaced(n, id)
                    && !self.covered_path(n, n, self.tables.merge.contrib(id).prio)
                    && !self
                        .tables
                        .merge
                        .may_be_replaced(n, self.tables.merge.contrib(id).prio)
                    && (!node.checks.contains(&id)
                        || node
                            .parent
                            .is_some_and(|owner| self.potential_fallback(owner)))
            })
            .collect()
    }

    /// Reports cycles among the deferred contributions the merge may evaluate
    /// for the attributes that `targets` need, at and inside `top`, and stops
    /// when there is one. Otherwise returns the needed attributes in an order
    /// where each comes after the attributes it depends on, and records why
    /// each is needed. The paths at `stops` name nothing yet: their reads
    /// are checked for cycles, but the attributes they hold are not needed.
    /// A shared static fallback-owner snapshot avoids rescanning each owner
    /// per field. Finalizing in dependency order never recurses along a long
    /// chain of dependencies.
    ///
    /// Without `self` reads, an attribute depends only on those inside it.
    /// The order then needs no graph.
    fn dependency_order(
        &mut self,
        top: NodeId,
        fallback_owners: &BTreeSet<NodeId>,
        targets: &[NodeId],
        stops: &[NodeId],
    ) -> R<Vec<NodeId>> {
        let nodes = self.tables.merge.reached(top);
        let reads = self.tables.merge.contribs.iter().any(|c| {
            let deferred = c.kind.deferred();
            deferred.is_some_and(|d| !d.reads.is_empty())
        });
        if !reads && targets == [top] && stops.is_empty() {
            return Ok(self.tables.merge.innermost_first(&nodes));
        }
        let mut index = Positions(vec![u32::MAX; self.tables.merge.nodes.len()]);
        for (i, &n) in nodes.iter().enumerate() {
            index.0[n.index()] = u32::try_from(i).unwrap_or(u32::MAX);
        }
        let mut edges: Vec<Vec<(usize, Option<u32>)>> = vec![Vec::new(); nodes.len()];
        for (i, &n) in nodes.iter().enumerate() {
            for c in self.tables.merge.inside(n) {
                if let Some(j) = index.get(c) {
                    edges[i].push((j, None));
                }
            }
            let node = self.tables.merge.node(n);
            if node.shape == Shape::Unknown {
                continue;
            }
            let mut leaf_deferred = node.winners.clone();
            leaf_deferred.extend(self.removals(n));
            if node
                .parent
                .is_some_and(|owner| fallback_owners.contains(&owner))
                && !self.covered(n, Prio::Declared)
                && !self.tables.merge.may_be_replaced(n, Prio::Declared)
            {
                leaf_deferred.extend(node.checks.iter().copied());
            }
            let structural = node.pending.clone();
            for &id in &leaf_deferred {
                for target in self.read_targets(id) {
                    if let Some(j) = index.get(target) {
                        edges[i].push((j, Some(id)));
                    }
                }
            }
            if !structural.is_empty() {
                let below = self.tables.merge.reached(n);
                for &id in &structural {
                    let targets = self.read_targets(id);
                    let computed_map = matches!(
                        &self.tables.merge.contrib(id).kind,
                        Kind::Deferred(d) if d.form == DeferredForm::MapLiteral
                    );
                    for &m in &below {
                        if computed_map && m != n {
                            continue;
                        }
                        if self.covered_path(n, m, self.tables.merge.contrib(id).prio) {
                            continue;
                        }
                        let Some(k) = index.get(m) else { continue };
                        for &target in &targets {
                            if let Some(j) = index.get(target) {
                                edges[k].push((j, Some(id)));
                            }
                        }
                    }
                }
            }
        }
        let adj: Vec<Vec<usize>> = edges
            .iter()
            .map(|list| {
                let mut targets: Vec<usize> = list.iter().map(|(t, _)| *t).collect();
                targets.sort_unstable();
                targets.dedup();
                targets
            })
            .collect();
        let needed = self.needed(&nodes, &index, &edges, targets, stops);
        let mut found: Vec<FileDiagnostic> = Vec::new();
        let components: Vec<Vec<usize>> = graph::components(&adj)
            .into_iter()
            .filter(|component| component.iter().any(|&i| needed[i]))
            .collect();
        for cycle in graph::cycles_of(&adj, &components) {
            let mut diagnostic: Option<(FileId, Diagnostic)> = None;
            for (k, &from) in cycle.iter().enumerate() {
                let to = cycle[(k + 1) % cycle.len()];
                let Some(id) = edges[from]
                    .iter()
                    .find(|(t, c)| *t == to && c.is_some())
                    .and_then(|(_, c)| *c)
                else {
                    continue;
                };
                let contrib = self.tables.merge.contrib(id).clone();
                let message = format!(
                    "`{}` reads `{}`",
                    self.display_path(nodes[from]),
                    self.display_path(nodes[to])
                );
                diagnostic = Some(match diagnostic {
                    None => (
                        contrib.file,
                        Diagnostic::error(
                            "E0607",
                            contrib.span,
                            "`self` dependencies form a cycle",
                        )
                        .with_label(
                            Some(contrib.file),
                            contrib.span,
                            message,
                        ),
                    ),
                    Some((file, d)) => (
                        file,
                        d.with_label(Some(contrib.file), contrib.span, message),
                    ),
                });
            }
            let Some((file, diagnostic)) = diagnostic else {
                continue;
            };
            let mut chain: Vec<String> =
                cycle.iter().map(|&k| self.display_path(nodes[k])).collect();
            chain.push(self.display_path(nodes[cycle[0]]));
            found.push(FileDiagnostic {
                file: Some(file),
                diagnostic: diagnostic.with_note(format!("cycle: {}", chain.join(" -> "))),
            });
        }
        if found.is_empty() {
            return Ok(components
                .into_iter()
                .flatten()
                .filter(|&i| needed[i])
                .map(|i| nodes[i])
                .collect());
        }
        let first = found.remove(0);
        self.tables.errors.extend(found);
        Err(Stop::Stop(Box::new(first)))
    }

    /// Returns which of `nodes` the attributes `targets` need: the nodes
    /// that `edges` reach from them, and that the reads of `stops` reach.
    /// Records, for each, the target that needs it and the last contribution
    /// on the way whose `self` read needed it, unless the attribute that
    /// holds it has the same reason.
    fn needed(
        &mut self,
        nodes: &[NodeId],
        index: &Positions,
        edges: &[Vec<(usize, Option<u32>)>],
        targets: &[NodeId],
        stops: &[NodeId],
    ) -> Vec<bool> {
        let mut needed = vec![false; nodes.len()];
        let mut reasons: Vec<(usize, Option<SourceSpan>)> = vec![(0, None); nodes.len()];
        let mut queue: std::collections::VecDeque<(usize, bool)> = Default::default();
        let mut start = |start: &[NodeId], whole: bool, needed: &mut Vec<bool>| {
            for &target in start {
                let Some(i) = index.get(target) else {
                    continue;
                };
                if !needed[i] {
                    needed[i] = true;
                    reasons[i] = self
                        .tables
                        .selection
                        .reasons
                        .get(&target)
                        .copied()
                        .unwrap_or((0, None));
                    queue.push_back((i, whole));
                }
            }
        };
        start(targets, true, &mut needed);
        start(stops, false, &mut needed);
        while let Some((i, whole)) = queue.pop_front() {
            for &(j, via) in &edges[i] {
                if needed[j] || via.is_none() && !whole {
                    continue;
                }
                needed[j] = true;
                let read_by = via.map(|id| self.tables.merge.contrib(id).at());
                reasons[j] = (reasons[i].0, read_by.or(reasons[i].1));
                queue.push_back((j, true));
            }
        }
        for (i, &n) in nodes.iter().enumerate() {
            if !needed[i] {
                continue;
            }
            let parent = self
                .tables
                .merge
                .parent(n)
                .and_then(|parent| index.get(parent));
            if parent.is_some_and(|p| needed[p] && reasons[p] == reasons[i]) {
                self.tables.selection.reasons.remove(&n);
            } else {
                self.tables.selection.reasons.insert(n, reasons[i]);
            }
        }
        needed
    }

    /// Returns the removals at `n` that take part: their priority is at
    /// least that of the winning contributions.
    fn removals(&self, n: NodeId) -> Vec<u32> {
        let top = self.winning_prio(n);
        let takes_part = |id: &&u32| {
            let c = self.tables.merge.contrib(**id);
            matches!(c.kind, Kind::Remove(_)) && Some(c.prio) >= top
        };
        let contribs = &self.tables.merge.node(n).contribs;
        contribs.iter().filter(takes_part).copied().collect()
    }

    /// Returns the highest priority among the winners of `n`.
    fn winning_prio(&self, n: NodeId) -> Option<Prio> {
        let winners = self.tables.merge.node(n).winners.iter();
        winners.map(|&id| self.tables.merge.contrib(id).prio).max()
    }

    /// Returns the attributes a deferred contribution reads through
    /// `self`.
    fn read_targets(&self, id: u32) -> Vec<NodeId> {
        let Some(deferred) = self.tables.merge.contrib(id).kind.deferred() else {
            return Vec::new();
        };
        deferred
            .reads
            .iter()
            .filter_map(|read| {
                let frame = deferred.frames.get(read.depth)?;
                let block = self.tables.merge.resolve(frame)?;
                self.tables.merge.child(block, &field_seg(read.field))
            })
            .collect()
    }

    /// Returns the `self` reads of a field default.
    pub(crate) fn default_reads(&mut self, s: StructId, field: usize) -> Rc<Vec<SelfRead>> {
        if let Some(found) = self.tables.caches.reads.get(&(s, field)) {
            return found.clone();
        }
        let def = self.c.types.structure(s);
        let mut reads = Vec::new();
        if let (Some(node), Some(unit)) = (
            def.fields.get(field).and_then(|f| f.default),
            self.file_unit(def.file),
        ) && let crate::check::model::Fact::Expr(fact) = self.fact(unit, node)
        {
            reads = fact.reads.to_vec();
        }
        let reads = Rc::new(reads);
        self.tables.caches.reads.insert((s, field), reads.clone());
        reads
    }

    /// Returns the merged value of an attribute once it is final.
    pub(crate) fn final_value(&self, n: NodeId) -> Option<Val> {
        match &self.tables.merge.node(n).state {
            State::Done(v) => Some(v.clone()),
            _ => None,
        }
    }

    pub(crate) fn node_type(&self, n: NodeId) -> TypeId {
        self.tables.merge.node(n).ty
    }

    /// Returns the attributes whose values make up the value of `n`.
    pub(crate) fn inside_nodes(&self, n: NodeId) -> Vec<NodeId> {
        self.tables.merge.inside(n)
    }

    /// Returns the attributes of `nodes` that no other of them holds, in
    /// their order.
    pub(crate) fn outermost(&self, nodes: &[NodeId]) -> Vec<NodeId> {
        let held = |n: NodeId| {
            let mut current = self.tables.merge.node(n).parent;
            while let Some(c) = current {
                if nodes.contains(&c) {
                    return true;
                }
                current = self.tables.merge.node(c).parent;
            }
            false
        };
        let mut out: Vec<NodeId> = Vec::new();
        for &n in nodes {
            if !held(n) && !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }

    /// Returns the indexes of the fields that lead from the root to `n`,
    /// which order the attributes as the value holds them.
    pub(crate) fn field_indexes(&self, n: NodeId) -> Vec<u32> {
        let mut indexes = Vec::new();
        let mut current = Some(n);
        while let Some(c) = current {
            if let Some(Seg::Field(i)) = self.tables.merge.node(c).seg {
                indexes.push(i);
            }
            current = self.tables.merge.node(c).parent;
        }
        indexes.reverse();
        indexes
    }

    /// Returns where each attribute of the final value came from, for the
    /// attributes `roots` and everything inside them, none holding another.
    pub(crate) fn walk_spans(&self, roots: &[NodeId]) -> SpanTree {
        if self.without_origins {
            return SpanTree::default();
        }
        let mut builder = SpanBuilder::default();
        builder.tree.nodes.reserve(self.tables.merge.nodes.len());
        builder
            .tree
            .places
            .reserve(self.tables.merge.contribs.len());
        let mut stack = Vec::new();
        let top = builder.add_node(SpanNode::default());
        let mut above: BTreeMap<usize, BTreeMap<String, usize>> = BTreeMap::new();
        for &root in roots {
            let mut slot = top;
            for key in self.attr_path(root).keys() {
                let children = above.entry(slot).or_default();
                slot = *children
                    .entry(key.clone())
                    .or_insert_with(|| builder.add_node(SpanNode::default()));
            }
            stack.push((root, slot));
        }
        for (slot, children) in above {
            let children = children.into_iter().map(|(key, slot)| (key.into(), slot));
            builder.add_children(slot, &mut children.collect());
        }
        let mut children = Vec::new();
        while let Some((n, slot)) = stack.pop() {
            let node = self.tables.merge.node(n);
            let mut ids = node.contribs.clone();
            ids.sort_by_key(|id| {
                let c = self.tables.merge.contrib(id);
                (std::cmp::Reverse(c.prio), c.seq)
            });
            let top = self.winning_prio(n);
            let many = ids.len() > SCANNED;
            let winners: HashSet<u32> = match many {
                true => node.winners.iter().copied().collect(),
                false => HashSet::new(),
            };
            let mut seen: HashSet<Place> = HashSet::new();
            let start = builder.tree.places.len();
            for &id in &ids {
                let c = self.tables.merge.contrib(id);
                let won = match &c.kind {
                    Kind::Spent => false,
                    Kind::Absent => true,
                    Kind::Remove(_) => Some(c.prio) >= top,
                    _ if node.winners.is_empty() => true,
                    _ if many => winners.contains(&id),
                    _ => holds(&node.winners, &id),
                };
                let place = builder.place(c.at(), c.prio, won, c.via.as_deref());
                let new = match many {
                    true => seen.insert(place),
                    false => !holds(&builder.tree.places[start..], &place),
                };
                if new {
                    builder.tree.places.push(place);
                }
            }
            let spans = Run::new(start, builder.tree.places.len());
            let prio = node
                .contribs
                .iter()
                .map(|&id| self.tables.merge.contrib(id).prio)
                .max();
            for c in self.tables.merge.inside(n) {
                let index = builder.add_node(SpanNode::default());
                children.push((self.key_name(c), index));
                stack.push((c, index));
            }
            if let Shape::Leaf = node.shape {
                children.extend(self.leaf_spans(&mut builder, n, prio));
            }
            let mut inside = SpanNode::PLAIN;
            if let Some(id) = self.tables.merge.whole_at(n)
                && let contrib = self.tables.merge.contrib(id)
                && let Kind::Whole(whole) = &contrib.kind
            {
                inside = u32::try_from(builder.tree.wholes.len()).unwrap_or(SpanNode::PLAIN);
                let places = self.whole_places(whole, self.attr_path(n), contrib);
                builder.tree.wholes.push(places);
            }
            builder.tree.nodes[slot] = SpanNode {
                spans,
                prio,
                whole: inside,
                transparent: matches!(node.shape, Shape::Tagged(Some(_))),
                ..SpanNode::default()
            };
            builder.add_children(slot, &mut children);
        }
        builder.tree
    }
}

/// A place that wrote a value: its span, and where the parts inside it
/// were written when a literal recorded them.
#[derive(Debug, Clone, Copy)]
struct Origin<'a> {
    at: SourceSpan,
    parts: Option<&'a Parts>,
    /// The winning contribution that wrote the part, when a literal
    /// recorded it.
    from: Option<&'a Contrib>,
}

impl<'a> Origin<'a> {
    fn new(from: &'a Contrib, written: &'a Written) -> Self {
        Self {
            at: SourceSpan {
                file: from.file,
                span: written.span,
            },
            parts: written.parts.as_deref(),
            from: Some(from),
        }
    }

    /// Returns the record of the contribution that wrote the part.
    fn place(&self, builder: &mut SpanBuilder) -> Place {
        let (prio, via) = self
            .from
            .map_or((Prio::Plain, None), |c| (c.prio, c.via.as_deref()));
        builder.place(self.at, prio, true, via)
    }
}

impl<'c> Eval<'c> {
    /// Adds the span nodes inside the attribute `n` that holds a whole
    /// value, and returns them keyed for its node.
    ///
    /// The elements of a list concatenate the winning contributions. Each
    /// element has the span of the element of the list literal that wrote
    /// it, or else of the contribution it came from. An element of a set
    /// has the spans of every element equal to it. Inside an element, and
    /// inside any other value, the fields, keys, elements and variant
    /// payloads that literals wrote have the spans of their entries,
    /// arguments, elements and calls.
    fn leaf_spans(
        &self,
        builder: &mut SpanBuilder,
        n: NodeId,
        prio: Option<Prio>,
    ) -> Vec<(Cow<'_, str>, usize)> {
        let Some(value) = self.final_value(n) else {
            return Vec::new();
        };
        let winners = self.tables.merge.node(n).winners.iter().filter_map(|&id| {
            let c = self.tables.merge.contrib(id);
            match &c.kind {
                Kind::Value(v) => Some((c, v)),
                _ => None,
            }
        });
        let (set, items) = match &value {
            Val::List(s) => (false, s),
            Val::Set(s) => (true, s),
            _ => {
                let origins: Vec<Origin<'_>> = winners
                    .map(|(c, _)| Origin {
                        at: c.at(),
                        parts: c.parts.as_deref(),
                        from: Some(c),
                    })
                    .collect();
                return self.add_spans(builder, self.inner_origins(&value, &origins), prio);
            }
        };
        let mut written = Vec::new();
        for (c, v) in winners {
            match c.parts.as_deref() {
                Some(Parts::Elements(elements)) if set || elements.len() == v.items().len() => {
                    written.extend(elements.iter().map(|(v, w)| (v, Origin::new(c, w))));
                }
                _ => written.extend(v.items().iter().map(|v| {
                    let origin = Origin {
                        at: c.at(),
                        parts: None,
                        from: Some(c),
                    };
                    (v, origin)
                })),
            }
        }
        let children = element_origins(set, &items.items, vec![written]);
        self.add_spans(builder, children, prio)
    }

    /// Adds a span node for each part of a value with the places that
    /// wrote it, and the nodes inside each, and returns them keyed for
    /// the node of the value. A part that no place wrote gets no node.
    fn add_spans<'n>(
        &self,
        builder: &mut SpanBuilder,
        children: Vec<(Cow<'n, str>, &Val, Vec<Origin<'_>>)>,
        prio: Option<Prio>,
    ) -> Vec<(Cow<'n, str>, usize)> {
        grow(|| {
            let mut out = Vec::new();
            for (key, value, origins) in children {
                if origins.is_empty() {
                    continue;
                }
                let start = builder.tree.places.len();
                for origin in &origins {
                    let place = origin.place(builder);
                    builder.tree.places.push(place);
                }
                let spans = Run::new(start, builder.tree.places.len());
                let index = builder.add_node(SpanNode {
                    spans,
                    prio,
                    ..SpanNode::default()
                });
                if !origins.iter().all(|origin| origin.parts.is_none()) {
                    let inner = self.inner_origins(value, &origins);
                    let mut inner = self.add_spans(builder, inner, prio);
                    builder.add_children(index, &mut inner);
                }
                out.push((key, index));
            }
            out
        })
    }

    /// Returns the parts of `value` with the places that wrote each,
    /// given the places that wrote `value`: the elements of a list or
    /// set, the fields of a struct, the entries of a map, and the variant
    /// of a value with payload, whose parts are its payload fields.
    fn inner_origins<'v, 'a>(
        &self,
        value: &'v Val,
        origins: &[Origin<'a>],
    ) -> Vec<(Cow<'c, str>, &'v Val, Vec<Origin<'a>>)> {
        let types = &self.c.types;
        let named: Vec<(Cow<'c, str>, &Val)> = match value {
            Val::List(s) | Val::Set(s) => {
                let groups = origins
                    .iter()
                    .filter_map(|o| match o.parts {
                        Some(Parts::Elements(elements)) => o.from.map(|from| {
                            elements
                                .iter()
                                .map(|(v, w)| (v, Origin::new(from, w)))
                                .collect()
                        }),
                        _ => None,
                    })
                    .collect();
                return element_origins(matches!(value, Val::Set(_)), &s.items, groups);
            }
            Val::Variant(v) => {
                let Some(variant) = types.sum(v.sum).variants.get(v.index as usize) else {
                    return Vec::new();
                };
                let calls: Vec<Origin<'a>> = origins
                    .iter()
                    .filter_map(|o| match o.parts {
                        Some(Parts::Payload(call)) => o.from.map(|from| Origin::new(from, call)),
                        _ => None,
                    })
                    .collect();
                if !calls.is_empty() {
                    return vec![(variant.name.as_str().into(), value, calls)];
                }
                let params = variant.fields.iter().flatten();
                params
                    .map(|p| Cow::from(p.name.as_str()))
                    .zip(&v.fields)
                    .collect()
            }
            Val::Struct(s) => {
                let fields = &types.structure(s.id).fields;
                fields
                    .iter()
                    .map(|f| Cow::from(f.name.as_str()))
                    .zip(&s.fields)
                    .collect()
            }
            Val::Map(m) => m
                .entries
                .iter()
                .map(|(k, v)| (Cow::from(k.text(types)), v))
                .collect(),
            _ => return Vec::new(),
        };
        named
            .into_iter()
            .map(|(name, inner)| {
                let found = origins
                    .iter()
                    .filter_map(|o| match o.parts {
                        Some(Parts::Entries(entries)) => {
                            let i = entries
                                .binary_search_by(|(k, _)| k.as_str().cmp(&*name))
                                .ok()?;
                            o.from.map(|from| Origin::new(from, &entries[i].1))
                        }
                        _ => None,
                    })
                    .collect();
                (name, inner, found)
            })
            .collect()
    }
}

/// Returns the elements of a list or set, keyed by position, with the
/// places that wrote each. Each group holds the written elements that
/// make up the whole value. An element of a list gets its element of each
/// group as long as the value, and an element of a set every written
/// element equal to it.
fn element_origins<'c, 'v, 'a>(
    set: bool,
    items: &'v [Val],
    groups: Vec<Vec<(&Val, Origin<'a>)>>,
) -> Vec<(Cow<'c, str>, &'v Val, Vec<Origin<'a>>)> {
    let mut found: Vec<Vec<Origin<'a>>> = vec![Vec::new(); items.len()];
    if set {
        let mut written: Vec<(&Val, Origin<'a>)> = groups.into_iter().flatten().collect();
        written.sort_by(|a, b| a.0.order(b.0));
        for (slot, item) in found.iter_mut().zip(items) {
            let start = written.partition_point(|(v, _)| v.order(item).is_lt());
            let equal = written[start..].iter().take_while(|(v, _)| v.equals(item));
            slot.extend(equal.map(|(_, o)| *o));
        }
    } else {
        for group in groups.into_iter().filter(|g| g.len() == items.len()) {
            for (slot, (_, origin)) in found.iter_mut().zip(group) {
                slot.push(origin);
            }
        }
    }
    items
        .iter()
        .zip(found)
        .enumerate()
        .map(|(i, (item, origins))| (i.to_string().into(), item, origins))
        .collect()
}

/// The most contributions to one attribute whose record scans the ones before
/// each. Beyond them it keeps sets. For 64 contributions the sets took 6
/// percent more instructions in the whole evaluation than the scan.
const SCANNED: usize = 256;

/// Returns whether `item` is among `items`.
fn holds<T: PartialEq>(items: &[T], item: &T) -> bool {
    items.iter().any(|other| {
        #[cfg(test)]
        crate::work::count();
        other == item
    })
}

fn field_seg(i: usize) -> Seg {
    Seg::Field(u32::try_from(i).unwrap_or(u32::MAX))
}

/// One contribution to an attribute, with what [`Contribution`] reports of
/// it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Placed {
    pub(crate) at: SourceSpan,
    pub(crate) prio: Prio,
    pub(crate) won: bool,
    pub(crate) through: Vec<SourceSpan>,
}

/// A [`Placed`] as a [`SpanTree`] holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Place {
    at: SourceSpan,
    /// The position in the tree of the statements that the contribution came
    /// through.
    through: u32,
    prio: Prio,
    won: bool,
}

/// Where each attribute of an evaluated value came from.
///
/// The parts of all nodes lie next to each other in a few lists, because a
/// large value has a node for each of its parts, and most of them have one
/// place and few children. With lists of its own for each node, the tree
/// took three times the memory.
#[derive(Debug, Clone, Default)]
pub(crate) struct SpanTree {
    nodes: Vec<SpanNode>,
    /// The nodes inside each node, those of one node next to each other and
    /// sorted by key.
    children: Vec<u32>,
    /// The keys of `children`, one after the other.
    keys: String,
    /// Where the key of each child ends in `keys`.
    key_ends: Numbers,
    places: Vec<Place>,
    /// The distinct lists of `include` statements of the places.
    through: Vec<Vec<SourceSpan>>,
    /// The places inside the attributes that whole literals set.
    wholes: Vec<Places>,
}

#[derive(Debug, Clone)]
pub(super) struct SpanNode {
    children: Run,
    pub(super) spans: Run,
    /// The highest priority of the contributions to the attribute.
    pub(super) prio: Option<Prio>,
    /// The position in `wholes` of the places inside the attribute, or
    /// [`SpanNode::PLAIN`] when its children have them.
    whole: u32,
    /// A tagged sum, whose one child is named by its variant.
    transparent: bool,
}

impl SpanNode {
    const PLAIN: u32 = u32::MAX;
}

impl Default for SpanNode {
    fn default() -> Self {
        Self {
            children: Run::default(),
            spans: Run::default(),
            prio: None,
            whole: Self::PLAIN,
            transparent: false,
        }
    }
}

/// The positions of the items of one node in a list of a [`SpanTree`].
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Run {
    start: u32,
    end: u32,
}

impl Run {
    fn new(start: usize, end: usize) -> Self {
        let position = |i: usize| u32::try_from(i).unwrap_or(u32::MAX);
        Self {
            start: position(start),
            end: position(end),
        }
    }

    fn range(self) -> Range<usize> {
        self.start as usize..self.end as usize
    }
}

/// A [`SpanTree`] that is being built.
#[derive(Debug, Default)]
pub(super) struct SpanBuilder {
    pub(super) tree: SpanTree,
    /// The position of each list in `through` of the tree.
    through: BTreeMap<Vec<SourceSpan>, u32>,
}

impl SpanBuilder {
    /// Adds a node and returns its index.
    pub(super) fn add_node(&mut self, node: SpanNode) -> usize {
        self.tree.nodes.push(node);
        self.tree.nodes.len() - 1
    }

    /// Sets the nodes inside a node, which come with their keys in any
    /// order, and leaves `children` empty.
    pub(super) fn add_children(&mut self, node: usize, children: &mut Vec<(Cow<'_, str>, usize)>) {
        children.sort();
        let tree = &mut self.tree;
        let start = tree.children.len();
        for (key, child) in children.drain(..) {
            tree.children.push(u32::try_from(child).unwrap_or(u32::MAX));
            tree.keys.push_str(&key);
            tree.key_ends.push(tree.keys.len());
        }
        tree.nodes[node].children = Run::new(start, tree.children.len());
    }

    /// Adds a node with the places `places`, each with its priority and
    /// whether it won, and returns its index.
    pub(super) fn add_placed<'p>(
        &mut self,
        places: impl IntoIterator<Item = (SourceSpan, Prio, bool, Option<&'p Vec<SourceSpan>>)>,
        prio: Option<Prio>,
    ) -> usize {
        let start = self.tree.places.len();
        for (at, prio, won, through) in places {
            let place = self.place(at, prio, won, through);
            self.tree.places.push(place);
        }
        self.add_node(SpanNode {
            spans: Run::new(start, self.tree.places.len()),
            prio,
            ..SpanNode::default()
        })
    }

    /// Returns the record of a contribution that came through the `include`
    /// statements `through`.
    fn place(
        &mut self,
        at: SourceSpan,
        prio: Prio,
        won: bool,
        through: Option<&Vec<SourceSpan>>,
    ) -> Place {
        let through = through.map_or(&[][..], Vec::as_slice);
        let position = self.through.get(through).copied().unwrap_or_else(|| {
            let position = u32::try_from(self.tree.through.len()).unwrap_or(u32::MAX);
            self.tree.through.push(through.to_vec());
            self.through.insert(through.to_vec(), position);
            position
        });
        Place {
            at,
            through: position,
            prio,
            won,
        }
    }
}

impl SpanTree {
    /// Returns the child of `node` named `key`.
    fn child(&self, node: &SpanNode, key: &str) -> Option<&SpanNode> {
        let Range { mut start, mut end } = node.children.range();
        while start < end {
            let middle = start + (end - start) / 2;
            match self.key(middle).cmp(key) {
                Ordering::Less => start = middle + 1,
                Ordering::Greater => end = middle,
                Ordering::Equal => return Some(&self.nodes[self.children[middle] as usize]),
            }
        }
        None
    }

    /// Returns the key of the child at `position` in `children`.
    fn key(&self, position: usize) -> &str {
        let start = position.checked_sub(1).map_or(0, |i| self.key_ends.get(i));
        &self.keys[start..self.key_ends.get(position)]
    }

    /// Returns the contributions to the attribute of `node`.
    fn placed(&self, node: &SpanNode) -> impl Iterator<Item = Placed> {
        let places = &self.places[node.spans.range()];
        places.iter().map(|place| Placed {
            at: place.at,
            prio: place.prio,
            won: place.won,
            through: self.through[place.through as usize].clone(),
        })
    }

    /// Returns the node that holds the parts of `node`, with its tree. The
    /// parts of a whole literal have a tree of their own.
    fn inside<'t>(
        &'t self,
        node: &'t SpanNode,
        value: ValueAt<'_, 't>,
    ) -> (&'t SpanTree, &'t SpanNode) {
        let whole = self.wholes.get(node.whole as usize);
        let tree = whole.map_or(self, |places| places.tree(value(&places.path)));
        match (whole, tree.nodes.first()) {
            (Some(_), Some(top)) => (tree, top),
            _ => (self, node),
        }
    }

    /// Returns the node of the attribute at `path`, with its tree. When the
    /// tree ends before the path does, `inside` says whether the path still
    /// names a part of the value, which then gets the deepest attribute on the
    /// path.
    fn find<'t>(
        &'t self,
        path: &AttrPath,
        inside: bool,
        value: ValueAt<'_, 't>,
    ) -> Option<(&'t SpanTree, &'t SpanNode)> {
        let mut current = (self, self.nodes.first()?);
        for key in path.keys() {
            let (tree, node) = current.0.inside(current.1, value);
            match tree.child(node, key) {
                Some(child) => current = (tree, child),
                None if inside => break,
                None => return None,
            }
        }
        Some(current)
    }

    /// Returns the nodes inside `node`, in the order of their keys, each with
    /// its tree.
    fn below<'t>(
        &'t self,
        node: &'t SpanNode,
        value: ValueAt<'_, 't>,
    ) -> impl Iterator<Item = (&'t SpanTree, &'t SpanNode)> {
        let children = move |(tree, node): (&'t SpanTree, &'t SpanNode)| {
            let (tree, node) = tree.inside(node, value);
            let children = tree.children[node.children.range()].iter().rev();
            children.map(move |&child| (tree, &tree.nodes[child as usize]))
        };
        let mut stack: Vec<(&SpanTree, &SpanNode)> = children((self, node)).collect();
        std::iter::from_fn(move || {
            let found = stack.pop()?;
            stack.extend(children(found));
            Some(found)
        })
    }

    /// Returns the spans of the attribute at `path`, as
    /// [`Evaluated::spans`](crate::Evaluated::spans) describes.
    pub(crate) fn spans<'t>(
        &'t self,
        path: &AttrPath,
        inside: bool,
        value: ValueAt<'_, 't>,
    ) -> Vec<SourceSpan> {
        let mut places: Vec<SourceSpan> = Vec::new();
        for placed in self.contributions(path, inside, value) {
            if !places.contains(&placed.at) {
                places.push(placed.at);
            }
        }
        places
    }

    /// Returns the contributions to the attribute at `path`, as
    /// [`Evaluated::contributions`](crate::Evaluated::contributions)
    /// describes.
    pub(crate) fn contributions<'t>(
        &'t self,
        path: &AttrPath,
        inside: bool,
        value: ValueAt<'_, 't>,
    ) -> Vec<Placed> {
        let Some((tree, node)) = self.find(path, inside, value) else {
            return Vec::new();
        };
        let mut out: Vec<Placed> = tree.placed(node).collect();
        if !out.is_empty() && !node.transparent {
            return out;
        }
        for (tree, inner) in tree.below(node, value) {
            for placed in tree.placed(inner) {
                if !out.contains(&placed) {
                    out.push(placed);
                }
            }
        }
        out
    }

    /// Returns the winning priority of the attribute at `path`, as
    /// [`Evaluated::priority`](crate::Evaluated::priority) describes.
    pub(crate) fn priority<'t>(
        &'t self,
        path: &AttrPath,
        inside: bool,
        value: ValueAt<'_, 't>,
    ) -> Option<Prio> {
        let (tree, node) = self.find(path, inside, value)?;
        if node.prio > Some(Prio::Declared) && !node.transparent {
            return node.prio;
        }
        tree.below(node, value)
            .filter_map(|(_, n)| n.prio)
            .chain(node.prio)
            .max()
    }
}

/// Finds the part of the evaluated value at a path.
pub(crate) type ValueAt<'f, 't> = &'f dyn Fn(&AttrPath) -> Option<&'t Value>;

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;
