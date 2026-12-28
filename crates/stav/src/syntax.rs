//! The lossless syntax tree.
//!
//! A [`SyntaxTree`] holds every token of a source text, including whitespace,
//! comments, line feeds and text that could not be parsed. Nodes group tokens
//! into grammar constructs. Reading the tokens of the tree in order yields
//! the source text byte for byte.
//!
//! Whitespace and comments sit between nodes rather than at their edges: a
//! node starts at its first meaningful token and ends at its last one. Line
//! feeds that the grammar ignores, for example inside parentheses, are kept
//! in the node they occur in.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use crate::edition::Edition;
use crate::span::Span;
use crate::token::{TokenKind, Tokens};

/// The kind of a [`SyntaxNode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeKind {
    /// A whole source file: its declarations and statements.
    File,
    /// Tokens that could not be parsed. A diagnostic always explains them,
    /// unless the lexer already reported the tokens themselves.
    Error,

    /// `import "path" as alias`.
    Import,
    /// `struct Name { fields }`.
    Struct,
    /// A field of a struct: `name: Type = default block kind`.
    Field,
    /// A check of a struct: `check condition : message`.
    StructCheck,
    /// `type Name = variant | variant`.
    TypeDecl,
    /// A variant of a sum type, with an optional parameter list.
    Variant,
    /// `fn name(params) -> Type = body`, or a host function of an
    /// interface, `fn Type.name(Type) -> Type`, which has no body.
    FnDecl,
    /// `opaque Name`, an opaque type of an interface.
    OpaqueDecl,
    /// The parenthesized parameters of a function, lambda or variant.
    ParamList,
    /// A parameter: `name: Type = default`, or only a type in a host
    /// function of an interface.
    Param,
    /// `let name: Type = value`, as a statement or a top-level declaration.
    Let,

    /// `{ statements }`, the body of a block, an `if`, a `for` or a `part`.
    Body,
    /// `path = value`.
    Attr,
    /// The dotted path of an attribute statement, such as `a.b."c"`.
    AttrPath,
    /// `kind label { body }`, with an optional label.
    Block,
    /// `include value`.
    Include,
    /// `if condition { body } else { body }` as a statement.
    IfStmt,
    /// `for name in collection { body }`.
    ForStmt,

    /// A literal token: an integer, a float, a byte sequence, a path, `true`, `false` or
    /// `none`.
    Literal,
    /// A string in any of its forms, including its interpolations.
    Str,
    /// `#{ expression }` inside a string.
    Interp,
    /// An identifier in expression position.
    Name,
    /// A symbol word such as `compiler@19:static` in expression position.
    Symbol,
    /// `self`.
    SelfExpr,
    /// `[items]`.
    List,
    /// `[for x in xs if guard -> value]`.
    ListComp,
    /// `{ key = value }`, a map literal or a struct literal without a type
    /// name.
    Map,
    /// `key = value` inside a map or struct literal, or a bare `name` in a
    /// struct literal.
    MapEntry,
    /// `{for x in xs if guard -> key = value}`.
    MapComp,
    /// `Type { key = value }`.
    StructLit,
    /// `base with { key = value }`, a record update.
    WithExpr,
    /// `(expression)`.
    Paren,
    /// `callee(arguments)`.
    Call,
    /// The parenthesized arguments of a call or a predicate.
    ArgList,
    /// An argument, positional or named as in `name = value`.
    Arg,
    /// `base.field` or `base?.field`.
    FieldExpr,
    /// `base[index]`.
    IndexExpr,
    /// `lhs op rhs`.
    BinaryExpr,
    /// `!operand` or `-operand`.
    UnaryExpr,
    /// `if condition { value } else { value }` as an expression.
    IfExpr,
    /// `match scrutinee { arms }`.
    MatchExpr,
    /// `pattern if guard => value` inside a `match`.
    MatchArm,
    /// `let bindings in body`.
    LetExpr,
    /// `name: Type = value` inside a `let ... in` expression.
    Binding,
    /// `fn(params) -> Type = body`.
    Lambda,
    /// `try expression`.
    TryExpr,
    /// `part { body }`.
    PartExpr,

    /// The name of a type, optionally qualified: `Str` or `alias.Type`.
    TypePath,
    /// A type name with optional type arguments, such as `Map<Str, Int>`.
    NamedType,
    /// `<types>` after a type name.
    TypeArgList,
    /// `<names>` after a declaration's name: `struct Box<T>`.
    TypeParamList,
    /// `Fn(types) -> Type`.
    FnType,
    /// `Type where predicate && predicate`.
    RefinedType,
    /// A range predicate such as `1..=16`, `..5` or `0..`.
    RangePredicate,
    /// A named predicate such as `nonEmpty` or `matches(r"...")`.
    NamedPredicate,

    /// `_`.
    WildcardPat,
    /// A literal pattern: an integer, a string, `true`, `false` or `none`.
    LiteralPat,
    /// A name pattern: a binder or a nullary variant, optionally qualified.
    NamePat,
    /// A variant pattern with field patterns, such as `check(cmd, ..)`.
    VariantPat,
    /// `name` or `name = pattern` inside a variant pattern.
    FieldPat,
    /// `pattern | pattern`.
    OrPat,
}

/// A lossless syntax tree of one source text.
///
/// The tree owns a copy of the source. Its [`root`](Self::root) is always a
/// [`NodeKind::File`] node that spans the whole text.
#[derive(Debug, Clone)]
pub struct SyntaxTree {
    source: Arc<str>,
    /// The edition of the source, or `None` when its directive cannot be
    /// read.
    edition: Option<Edition>,
    tokens: Tokens,
    /// The nodes in the order in which they were finished, so that a node
    /// comes right after the last one inside it.
    nodes: Vec<Node>,
}

/// The index that stands for no node.
const NO_NODE: u32 = u32::MAX;

/// A node by the tokens it covers and the nodes around it. The tokens that no
/// child covers are its own.
#[derive(Debug, Clone)]
struct Node {
    kind: NodeKind,
    /// The index of its first token.
    start: u32,
    /// The index after its last token.
    end: u32,
    /// The root, which has no parent, has [`NO_NODE`].
    parent: u32,
    first_child: u32,
    /// The next child of the same parent.
    next: u32,
}

impl SyntaxTree {
    /// Returns the source text, shared with the tree.
    pub(crate) fn source(&self) -> Arc<str> {
        self.source.clone()
    }

    /// Returns every node of `kind`, in the order of their indexes.
    pub(crate) fn nodes_of(&self, kind: NodeKind) -> impl Iterator<Item = SyntaxNode<'_>> {
        let nodes = self.nodes.iter().enumerate();
        nodes
            .filter(move |(_, node)| node.kind == kind)
            .map(|(index, _)| SyntaxNode { tree: self, index })
    }

    /// Returns whether the source has a token of `kind`.
    pub(crate) fn has_token(&self, kind: TokenKind) -> bool {
        self.tokens.kinds().contains(&kind)
    }

    /// Returns every token in source order, including trivia.
    pub(crate) fn tokens(&self) -> impl Iterator<Item = SyntaxToken<'_>> {
        (0..self.tokens.len()).map(|index| SyntaxToken { tree: self, index })
    }

    /// Returns the token at `index`, if there is one.
    pub(crate) fn token(&self, index: usize) -> Option<SyntaxToken<'_>> {
        (index < self.tokens.len()).then_some(SyntaxToken { tree: self, index })
    }

    /// Returns the edition of the source: the edition of its directive, or
    /// the first edition when it has none. Returns `None` when the directive
    /// cannot be read, and the source was then parsed under the first
    /// edition.
    pub(crate) fn edition(&self) -> Option<Edition> {
        self.edition
    }

    /// Returns the root node, which covers the whole source text.
    pub fn root(&self) -> SyntaxNode<'_> {
        SyntaxNode {
            tree: self,
            index: self.nodes.len() - 1,
        }
    }

    /// Returns the number of nodes in the tree. Node indexes run from zero
    /// up to this number, and the root has the largest index.
    pub(crate) fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Returns the node with the given index, as returned by
    /// [`SyntaxNode::index`].
    pub(crate) fn node(&self, index: usize) -> Option<SyntaxNode<'_>> {
        (index < self.node_count()).then_some(SyntaxNode { tree: self, index })
    }
}

/// A node of a [`SyntaxTree`]: a grammar construct and its children.
///
/// A node is a cheap handle that borrows the tree.
#[derive(Clone, Copy)]
pub struct SyntaxNode<'a> {
    tree: &'a SyntaxTree,
    index: usize,
}

impl<'a> SyntaxNode<'a> {
    /// Returns the tree that holds the node.
    pub(crate) fn tree(self) -> &'a SyntaxTree {
        self.tree
    }

    /// Returns the edition of the file that holds the node, which decides
    /// what its text means. A file whose directive cannot be read was
    /// parsed under the first edition.
    pub(crate) fn edition(self) -> Edition {
        self.tree.edition.unwrap_or(Edition::FIRST)
    }

    fn data(self) -> &'a Node {
        &self.tree.nodes[self.index]
    }

    /// Returns what construct the node is.
    #[inline]
    pub fn kind(self) -> NodeKind {
        self.data().kind
    }

    /// Returns the deepest node whose span contains the byte `offset`,
    /// starting from this one, or `None` when the offset is outside it.
    ///
    /// Whitespace and comments are not part of any node's span, so an
    /// offset there gives the node that surrounds it, up to this one.
    pub fn cover(self, offset: usize) -> Option<SyntaxNode<'a>> {
        let span = self.span();
        if !(span.start..span.end).contains(&offset) {
            return None;
        }
        let mut node = self;
        while let Some(child) = node
            .children()
            .find(|child| (child.span().start..child.span().end).contains(&offset))
        {
            node = child;
        }
        Some(node)
    }

    /// Returns whether the node is in `tree`.
    pub(crate) fn belongs_to(self, tree: &SyntaxTree) -> bool {
        std::ptr::eq(self.tree, tree)
    }

    /// Returns this node and its ancestors, nearest first.
    pub fn ancestors(self) -> impl Iterator<Item = SyntaxNode<'a>> {
        std::iter::successors(Some(self), |node| node.parent())
    }

    /// Returns the bytes the node covers, from the start of its first token
    /// to the end of its last token. A node without tokens has an empty span
    /// where it would have started.
    pub fn span(self) -> Span {
        let node = self.data();
        Span {
            start: self.tree.tokens.start(node.start as usize),
            end: self.tree.tokens.start(node.end as usize),
        }
    }

    /// Returns the source text the node covers.
    pub fn text(self) -> &'a str {
        &self.tree.source[self.span().range()]
    }

    /// Returns the node that contains this one, or `None` for the root.
    pub fn parent(self) -> Option<SyntaxNode<'a>> {
        let parent = self.data().parent;
        (parent != NO_NODE).then_some(SyntaxNode {
            tree: self.tree,
            index: parent as usize,
        })
    }

    /// Returns the child nodes in source order, without tokens.
    pub fn children(self) -> impl Iterator<Item = SyntaxNode<'a>> {
        let tree = self.tree;
        let child = move |index: u32| {
            (index != NO_NODE).then_some(SyntaxNode {
                tree,
                index: index as usize,
            })
        };
        std::iter::successors(child(self.data().first_child), move |node| {
            child(node.data().next)
        })
    }

    /// Returns each child node with the kinds of the direct tokens before it,
    /// and the index of the first of these tokens.
    pub(crate) fn children_after_tokens(
        self,
    ) -> impl Iterator<Item = (usize, &'a [TokenKind], SyntaxNode<'a>)> {
        let kinds = self.tree.tokens.kinds();
        let mut token = self.data().start;
        self.children().map(move |child| {
            let from = token as usize;
            let node = child.data();
            token = node.end;
            let before = kinds.get(from..node.start as usize);
            (from, before.unwrap_or_default(), child)
        })
    }

    /// Returns the child nodes and tokens in source order.
    pub fn children_with_tokens(self) -> impl Iterator<Item = SyntaxElement<'a>> {
        let node = self.data();
        Elements {
            tree: self.tree,
            token: node.start,
            end: node.end,
            child: node.first_child,
        }
    }

    /// Returns the indexes of the node and of every node inside it. They are
    /// next to each other, because a node is finished right after the last
    /// one inside it.
    pub(crate) fn subtree(self) -> Range<usize> {
        let mut first = self;
        while let Some(child) = first.children().next() {
            first = child;
        }
        first.index..self.index + 1
    }

    /// Returns the siblings before the node, the nearest first.
    pub(crate) fn preceding(self) -> impl Iterator<Item = SyntaxElement<'a>> {
        let tree = self.tree;
        let parent = self.data().parent;
        let first = self.parent().map_or(0, |parent| parent.data().start);
        let before = move |node: SyntaxNode<'a>| {
            let sibling = tree.node(node.subtree().start.checked_sub(1)?)?;
            (sibling.data().parent == parent).then_some(sibling)
        };
        let mut token = match parent {
            NO_NODE => first,
            _ => self.data().start,
        };
        let mut sibling = before(self);
        std::iter::from_fn(move || {
            if let Some(node) = sibling.filter(|node| node.data().end == token) {
                token = node.data().start;
                sibling = before(node);
                return Some(SyntaxElement::Node(node));
            }
            token = token.checked_sub(1).filter(|&token| token >= first)?;
            let index = token as usize;
            Some(SyntaxElement::Token(SyntaxToken { tree, index }))
        })
    }

    /// Returns the index of the node in its tree. Every node of a tree has
    /// a distinct index, and nodes are indexed in the order the parser
    /// produced them.
    pub fn index(self) -> usize {
        self.index
    }
}

impl fmt::Debug for SyntaxNode<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let span = self.span();
        write!(f, "{:?}@{}..{}", self.kind(), span.start, span.end)
    }
}

impl fmt::Display for SyntaxNode<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

/// A token of a [`SyntaxTree`].
///
/// A token is a cheap handle that borrows the tree.
#[derive(Clone, Copy)]
pub struct SyntaxToken<'a> {
    tree: &'a SyntaxTree,
    index: usize,
}

impl<'a> SyntaxToken<'a> {
    /// Returns what the token is.
    pub fn kind(self) -> TokenKind {
        self.tree.tokens.kind(self.index)
    }

    /// Returns the bytes the token covers.
    pub fn span(self) -> Span {
        self.tree.tokens.span(self.index)
    }

    /// Returns the source text of the token.
    pub fn text(self) -> &'a str {
        &self.tree.source[self.span().range()]
    }

    /// Returns the node that contains the token. Finding it takes time
    /// logarithmic in the size of the file, and linear in the nesting.
    pub fn parent(self) -> SyntaxNode<'a> {
        let tree = self.tree;
        let token = self.index as u32;
        // The nodes end in the order in which they were finished.
        let first = tree.nodes.partition_point(|node| node.end <= token);
        let mut node = tree.node(first).unwrap_or_else(|| tree.root());
        while node.data().start > token
            && let Some(parent) = node.parent()
        {
            node = parent;
        }
        node
    }
}

impl fmt::Debug for SyntaxToken<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let span = self.span();
        write!(
            f,
            "{:?}@{}..{} {:?}",
            self.kind(),
            span.start,
            span.end,
            self.text()
        )
    }
}

impl fmt::Display for SyntaxToken<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.text())
    }
}

/// A child of a [`SyntaxNode`]: either a node or a token.
#[derive(Debug, Clone, Copy)]
pub enum SyntaxElement<'a> {
    /// A child node.
    Node(SyntaxNode<'a>),
    /// A child token.
    Token(SyntaxToken<'a>),
}

impl<'a> SyntaxElement<'a> {
    /// Returns the bytes the element covers.
    pub fn span(self) -> Span {
        match self {
            Self::Node(node) => node.span(),
            Self::Token(token) => token.span(),
        }
    }

    /// Returns the source text of the element.
    pub fn text(self) -> &'a str {
        match self {
            Self::Node(node) => node.text(),
            Self::Token(token) => token.text(),
        }
    }
}

/// The children of a node in source order.
struct Elements<'a> {
    tree: &'a SyntaxTree,
    /// The next token that the children cover.
    token: u32,
    end: u32,
    /// The next child that is a node.
    child: u32,
}

impl<'a> Iterator for Elements<'a> {
    type Item = SyntaxElement<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let tree = self.tree;
        if self.child != NO_NODE {
            let index = self.child as usize;
            let node = &tree.nodes[index];
            if node.start == self.token {
                (self.token, self.child) = (node.end, node.next);
                return Some(SyntaxElement::Node(SyntaxNode { tree, index }));
            }
        }
        if self.token >= self.end {
            return None;
        }
        let index = self.token as usize;
        self.token += 1;
        Some(SyntaxElement::Token(SyntaxToken { tree, index }))
    }
}

/// Builds a [`SyntaxTree`] bottom up, while the parser goes through the
/// tokens in order.
///
/// Nodes wait on a stack until the node that contains them is finished.
pub(crate) struct Builder {
    nodes: Vec<Node>,
    pending: Vec<u32>,
    open: Vec<(NodeKind, Checkpoint)>,
}

/// A place in the text where a node can start.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Checkpoint {
    /// How many nodes wait there.
    pending: usize,
    token: u32,
}

impl Builder {
    /// Returns a builder for a tree over `token_count` tokens. Its list has
    /// room for the usual number of nodes, because one that grows step by step
    /// uses far more memory.
    pub(crate) fn new(token_count: usize) -> Self {
        Self {
            nodes: Vec::with_capacity(token_count * 5 / 8),
            pending: Vec::new(),
            open: Vec::new(),
        }
    }

    /// Starts a node with the token `next`.
    pub(crate) fn start_node(&mut self, kind: NodeKind, next: usize) {
        self.open.push((kind, self.checkpoint(next)));
    }

    /// Returns a position before the token `next` that
    /// [`Builder::start_node_at`] can later wrap into a node, together with
    /// everything after it.
    pub(crate) fn checkpoint(&self, next: usize) -> Checkpoint {
        Checkpoint {
            pending: self.pending.len(),
            token: next as u32,
        }
    }

    pub(crate) fn start_node_at(&mut self, checkpoint: Checkpoint, kind: NodeKind) {
        self.open.push((kind, checkpoint));
    }

    /// Finishes the innermost open node before the token `next`. A node
    /// without tokens is empty at the start of that token.
    pub(crate) fn finish_node(&mut self, next: usize) {
        let Some((kind, at)) = self.open.pop() else {
            return;
        };
        let index = self.nodes.len() as u32;
        let mut following = NO_NODE;
        while self.pending.len() > at.pending
            && let Some(child) = self.pending.pop()
        {
            let node = &mut self.nodes[child as usize];
            node.parent = index;
            node.next = following;
            following = child;
        }
        self.nodes.push(Node {
            kind,
            start: at.token,
            end: next as u32,
            parent: NO_NODE,
            first_child: following,
            next: NO_NODE,
        });
        self.pending.push(index);
    }

    /// Returns the tree. The last finished node becomes the root, and it
    /// spans the whole source.
    ///
    /// # Panics
    ///
    /// Panics if no node was finished, because every tree has a root.
    pub(crate) fn finish(
        mut self,
        source: &str,
        tokens: Tokens,
        edition: Option<Edition>,
    ) -> SyntaxTree {
        let root = self
            .nodes
            .last_mut()
            .expect("the root node is finished before the tree");
        root.start = 0;
        root.end = tokens.len() as u32;
        SyntaxTree {
            source: source.into(),
            edition,
            tokens,
            nodes: self.nodes,
        }
    }
}
