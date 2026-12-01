//! What an evaluation or a call depended on beyond its inputs and arguments.

use std::cell::RefCell;
use std::collections::BTreeSet;

use crate::check::model::UnitId;
use crate::span::SourceSpan;

/// The digest of something a host function read: 32 bytes, as SHA-256 gives.
///
/// A host with another algorithm pads or truncates its digest. The type is
/// compared and hashed whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    /// Returns a digest from its 32 bytes.
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Returns the 32 bytes of the digest.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// A call of a host function that is marked as non-deterministic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Call {
    /// The function's canonical address: its module path and its name, such
    /// as `app/text.slugify`.
    pub function: String,
    /// The call in the program.
    pub at: SourceSpan,
}

/// Something a host function read outside its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// The name the host gave the read.
    pub name: String,
    /// The digest the host gave for what it read.
    pub digest: Digest,
}

/// What an evaluation or a call depended on beyond its inputs and arguments.
///
/// An empty record means that the result depends on nothing else, and can be
/// cached under [`Checked::inputs`](crate::Checked::inputs) and the arguments.
/// A record is returned with a failure too, so a failure that a
/// non-deterministic read caused is never cached.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    calls: Vec<Call>,
    inputs: Vec<Input>,
}

impl Record {
    /// Returns the non-deterministic calls, in the order the evaluation made
    /// them.
    pub fn calls(&self) -> &[Call] {
        &self.calls
    }

    /// Returns the reads, in the order the host functions reported them, with
    /// duplicates.
    pub fn inputs(&self) -> &[Input] {
        &self.inputs
    }

    pub(crate) fn push_call(&mut self, call: Call) {
        self.calls.push(call);
    }

    pub(crate) fn push_input(&mut self, input: Input) {
        self.inputs.push(input);
    }

    pub(crate) fn merge(&mut self, other: &Record) {
        self.calls.extend(other.calls.iter().cloned());
        self.inputs.extend(other.inputs.iter().cloned());
    }

    /// Appends the entries of `other` that this record does not hold yet.
    pub(crate) fn merge_unique(&mut self, other: &Record) {
        for call in &other.calls {
            if !self.calls.contains(call) {
                self.calls.push(call.clone());
            }
        }
        for input in &other.inputs {
            if !self.inputs.contains(input) {
                self.inputs.push(input.clone());
            }
        }
    }
}

/// The records being built while one evaluation runs.
///
/// The cumulative record collects every call and read in the order the
/// evaluation makes it. Each scope is the record of one part of the
/// evaluation: a top-level `let` at prepare, or a read-free default fragment
/// that may be reused. A host call goes into the cumulative record and into
/// every open scope, so a scope can be handed out as the record of that part.
#[derive(Default)]
pub(crate) struct Recorder {
    all: RefCell<Record>,
    scopes: RefCell<Vec<Scope>>,
}

#[derive(Default)]
struct Scope {
    record: Record,
    /// The default fragments whose first evaluation this scope has seen.
    fragments: BTreeSet<(UnitId, usize)>,
}

impl Recorder {
    /// Opens the record of one part of the evaluation.
    pub(crate) fn push_scope(&self) {
        self.scopes.borrow_mut().push(Scope::default());
    }

    /// Closes the innermost scope and returns its record.
    pub(crate) fn pop_scope(&self) -> Record {
        self.scopes
            .borrow_mut()
            .pop()
            .map_or_else(Record::default, |scope| scope.record)
    }

    /// Returns the cumulative record and leaves an empty one behind.
    pub(crate) fn take_all(&self) -> Record {
        self.all.take()
    }

    /// Records a non-deterministic call in the cumulative record and every
    /// open scope.
    pub(crate) fn call(&self, call: Call) {
        self.all.borrow_mut().push_call(call.clone());
        for scope in self.scopes.borrow_mut().iter_mut() {
            scope.record.push_call(call.clone());
        }
    }

    /// Records a read in the cumulative record and every open scope.
    pub(crate) fn input(&self, input: Input) {
        self.all.borrow_mut().push_input(input.clone());
        for scope in self.scopes.borrow_mut().iter_mut() {
            scope.record.push_input(input.clone());
        }
    }

    /// Adds a record of something the current part read, such as a frozen
    /// value or a reused default fragment, at the point of the read.
    pub(crate) fn dependency(&self, record: &Record) {
        for scope in self.scopes.borrow_mut().iter_mut() {
            scope.record.merge(record);
        }
    }

    /// Adds the record of a frozen value to the cumulative record of a call.
    pub(crate) fn to_cumulative(&self, record: &Record) {
        self.all.borrow_mut().merge(record);
    }

    /// Marks a default fragment as first evaluated in every open scope, so a
    /// later reuse in the same part does not add its entries twice.
    pub(crate) fn first_fragment(&self, key: (UnitId, usize)) {
        for scope in self.scopes.borrow_mut().iter_mut() {
            scope.fragments.insert(key);
        }
    }

    /// Adds the record of a reused default fragment to every open scope that
    /// has not seen it before.
    pub(crate) fn reuse_fragment(&self, key: (UnitId, usize), record: &Record) {
        for scope in self.scopes.borrow_mut().iter_mut() {
            if scope.fragments.insert(key) {
                scope.record.merge(record);
            }
        }
    }
}
