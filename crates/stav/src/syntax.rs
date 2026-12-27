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
use crate::numbers::Numbers;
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
    token_parents: Numbers,
    nodes: Nodes,
    /// The children of all nodes as [`Element`]s, those of one node next to
    /// each other.
    elements: Numbers,
    root: usize,
}

/// The nodes in the order in which they were finished, one list for each
/// property.
#[derive(Debug, Clone)]
struct Nodes {
    kinds: Vec<NodeKind>,
    starts: Numbers,
    ends: Numbers,
    /// The parent of each node. The root, which has none, has its own index.
    parents: Numbers,
    /// Where the children of each node start among the elements. They end
    /// where those of the next node start.
    first_children: Numbers,
}

impl Nodes {
    fn start(&self, element: Element, tokens: &Tokens) -> usize {
        match element.is_node() {
            true => self.starts.get(element.index()),
            false => tokens.start(element.index()),
        }
    }

    fn end(&self, element: Element, tokens: &Tokens) -> usize {
        match element.is_node() {
            true => self.ends.get(element.index()),
            false => tokens.start(element.index() + 1),
        }
    }
}

/// A child of a node as one number: twice its index, plus one for a node.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Element(usize);

impl Element {
    fn node(index: usize) -> Self {
        Self(2 * index + 1)
    }

    fn token(index: usize) -> Self {
        Self(2 * index)
    }

    fn is_node(self) -> bool {
        self.0 % 2 == 1
    }

    fn index(self) -> usize {
        self.0 / 2
    }
}

impl SyntaxTree {
    /// Returns the source text, shared with the tree.
    pub(crate) fn source(&self) -> Arc<str> {
        self.source.clone()
    }

    /// Returns every node of `kind`, in the order of their indexes.
    pub(crate) fn nodes_of(&self, kind: NodeKind) -> impl Iterator<Item = SyntaxNode<'_>> {
        let kinds = self.nodes.kinds.iter().enumerate();
        kinds
            .filter(move |(_, found)| **found == kind)
            .filter_map(|(index, _)| self.node(index))
    }

    /// Returns whether the source has a token of `kind`.
    pub(crate) fn has_token(&self, kind: TokenKind) -> bool {
        self.tokens.kinds().contains(&kind)
    }

    /// Returns every token in source order, including trivia.
    pub(crate) fn tokens(&self) -> impl Iterator<Item = SyntaxToken<'_>> {
        (0..self.tokens.len()).map(|index| SyntaxToken { tree: self, index })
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
            index: self.root,
        }
    }

    /// Returns the number of nodes in the tree. Node indexes run from zero
    /// up to this number, and the root has the largest index.
    pub(crate) fn node_count(&self) -> usize {
        self.nodes.kinds.len()
    }

    /// Returns the node with the given index, as returned by
    /// [`SyntaxNode::index`].
    pub(crate) fn node(&self, index: usize) -> Option<SyntaxNode<'_>> {
        (index < self.node_count()).then_some(SyntaxNode { tree: self, index })
    }

    /// Returns where the children of the node at `index` are among the
    /// elements.
    fn child_range(&self, index: usize) -> Range<usize> {
        let end = match index == self.root {
            true => self.elements.len(),
            false => self.nodes.first_children.get(index + 1),
        };
        self.nodes.first_children.get(index)..end
    }

    fn element(&self, index: usize) -> SyntaxElement<'_> {
        let element = Element(self.elements.get(index));
        let index = element.index();
        match element.is_node() {
            true => SyntaxElement::Node(SyntaxNode { tree: self, index }),
            false => SyntaxElement::Token(SyntaxToken { tree: self, index }),
        }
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

    /// Returns what construct the node is.
    pub fn kind(self) -> NodeKind {
        self.tree.nodes.kinds[self.index]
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
        let nodes = &self.tree.nodes;
        Span {
            start: nodes.starts.get(self.index),
            end: nodes.ends.get(self.index),
        }
    }

    /// Returns the source text the node covers.
    pub fn text(self) -> &'a str {
        &self.tree.source[self.span().range()]
    }

    /// Returns the node that contains this one, or `None` for the root.
    pub fn parent(self) -> Option<SyntaxNode<'a>> {
        let tree = self.tree;
        (self.index != tree.root).then(|| SyntaxNode {
            tree,
            index: tree.nodes.parents.get(self.index),
        })
    }

    /// Returns the child nodes in source order, without tokens.
    pub fn children(self) -> impl Iterator<Item = SyntaxNode<'a>> {
        self.children_with_tokens()
            .filter_map(|element| match element {
                SyntaxElement::Node(node) => Some(node),
                SyntaxElement::Token(_) => None,
            })
    }

    /// Returns the child nodes and tokens in source order.
    pub fn children_with_tokens(self) -> impl Iterator<Item = SyntaxElement<'a>> {
        let tree = self.tree;
        tree.child_range(self.index)
            .map(move |index| tree.element(index))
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

    /// Returns the siblings before the node, the nearest first. Finding the
    /// node among its siblings takes time logarithmic in their number.
    pub(crate) fn preceding(self) -> impl Iterator<Item = SyntaxElement<'a>> {
        let tree = self.tree;
        let siblings = match self.parent() {
            Some(parent) => tree.child_range(parent.index),
            None => 0..0,
        };
        let start = self.span().start;
        let (mut from, mut to) = (siblings.start, siblings.end);
        while from < to {
            let middle = from.midpoint(to);
            if tree.element(middle).span().start < start {
                from = middle + 1;
            } else {
                to = middle;
            }
        }
        let at = (from..siblings.end)
            .find(|&i| tree.elements.get(i) == Element::node(self.index).0)
            .unwrap_or(siblings.start);
        (siblings.start..at).rev().map(move |i| tree.element(i))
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

    /// Returns the node that contains the token.
    pub fn parent(self) -> SyntaxNode<'a> {
        SyntaxNode {
            tree: self.tree,
            index: self.tree.token_parents.get(self.index),
        }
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

/// Builds a [`SyntaxTree`] bottom up.
///
/// Children wait on a stack until the node that contains them is finished,
/// then move into one contiguous run of `elements`.
pub(crate) struct Builder {
    nodes: Nodes,
    elements: Numbers,
    token_parents: Numbers,
    pending: Vec<Element>,
    open: Vec<(NodeKind, usize)>,
}

impl Builder {
    /// Returns a builder for a tree over `token_count` tokens. Its lists have
    /// room for the usual number of nodes, because one that grows step by step
    /// uses far more memory.
    pub(crate) fn new(token_count: usize) -> Self {
        let nodes = token_count * 5 / 8;
        Self {
            nodes: Nodes {
                kinds: Vec::with_capacity(nodes),
                starts: Numbers::with_capacity(nodes),
                ends: Numbers::with_capacity(nodes),
                parents: Numbers::with_capacity(nodes),
                first_children: Numbers::with_capacity(nodes),
            },
            elements: Numbers::with_capacity(token_count + token_count / 2),
            token_parents: Numbers::zeros(token_count),
            pending: Vec::new(),
            open: Vec::new(),
        }
    }

    pub(crate) fn start_node(&mut self, kind: NodeKind) {
        self.open.push((kind, self.pending.len()));
    }

    /// Returns a position that [`Builder::start_node_at`] can later wrap
    /// into a node, together with everything added after it.
    pub(crate) fn checkpoint(&self) -> usize {
        self.pending.len()
    }

    pub(crate) fn start_node_at(&mut self, checkpoint: usize, kind: NodeKind) {
        self.open.push((kind, checkpoint.min(self.pending.len())));
    }

    pub(crate) fn tokens(&mut self, indexes: Range<usize>) {
        self.pending.extend(indexes.map(Element::token));
    }

    /// Finishes the innermost open node. `tokens` gives the spans of the
    /// children, and a node without any is empty at the start of the token
    /// `next`.
    pub(crate) fn finish_node(&mut self, tokens: &Tokens, next: usize) {
        let Some((kind, first)) = self.open.pop() else {
            return;
        };
        let nodes = &mut self.nodes;
        let index = nodes.kinds.len();
        let children = &self.pending[first..];
        let start = children
            .first()
            .map_or_else(|| tokens.start(next), |&child| nodes.start(child, tokens));
        let end = children
            .last()
            .map_or(start, |&child| nodes.end(child, tokens));
        nodes.kinds.push(kind);
        nodes.starts.push(start);
        nodes.ends.push(end);
        nodes.parents.push(index);
        nodes.first_children.push(self.elements.len());
        for child in children {
            let parents = match child.is_node() {
                true => &mut nodes.parents,
                false => &mut self.token_parents,
            };
            parents.set(child.index(), index);
        }
        self.elements.extend(children.iter().map(|child| child.0));
        self.pending.truncate(first);
        self.pending.push(Element::node(index));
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
            .kinds
            .len()
            .checked_sub(1)
            .expect("the root node is finished before the tree");
        self.nodes.starts.set(root, 0);
        self.nodes.ends.set(root, source.len());
        SyntaxTree {
            root,
            source: source.into(),
            edition,
            tokens,
            token_parents: self.token_parents,
            nodes: self.nodes,
            elements: self.elements,
        }
    }
}
