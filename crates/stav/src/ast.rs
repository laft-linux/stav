//! A typed view of the syntax tree.
//!
//! Each type here wraps a [`SyntaxNode`] of one [`NodeKind`] and offers
//! accessors for the parts of its construct. The wrappers are cheap copies
//! of a node handle. Accessors return `None` or skip an element when that
//! part is missing, which happens only in a tree with syntax errors.
//!
//! Start from [`Parsed::file`](crate::Parsed::file), or wrap any node with
//! the `cast` function of the type that matches its kind.

use std::borrow::Cow;

use crate::diagnostic::Diagnostic;
use crate::span::Span;
use crate::syntax::{NodeKind, SyntaxElement, SyntaxNode, SyntaxToken};
use crate::token::TokenKind;
use crate::watch::Watch;

/// Returns the doc comment directly before `node`, without the `##`
/// markers and their one leading space, with the lines joined by `\n`.
///
/// The doc comment is the block of consecutive `##` lines directly before
/// `node`. A blank line or any other comment between the block and `node`
/// leaves `node` without a doc comment.
pub fn doc_comment(node: SyntaxNode<'_>) -> Option<String> {
    let lines = doc_tokens(node);
    if lines.is_empty() {
        return None;
    }
    let text: Vec<&str> = lines
        .iter()
        .map(|line| {
            let line = line.text().trim_end();
            let line = line.strip_prefix("##").unwrap_or(line);
            line.strip_prefix(' ').unwrap_or(line)
        })
        .collect();
    Some(text.join("\n"))
}

/// Returns the `##` tokens of the doc block that attaches to `node`.
fn doc_tokens(node: SyntaxNode<'_>) -> Vec<SyntaxToken<'_>> {
    let mut lines = Vec::new();
    let mut line_feeds = 0;
    for element in node.preceding() {
        match element {
            SyntaxElement::Token(token) if token.kind() == TokenKind::DocComment => {
                lines.push(token);
                line_feeds = 0;
            }
            SyntaxElement::Token(token) if token.kind() == TokenKind::Newline => {
                line_feeds += 1;
                if line_feeds > 1 {
                    break;
                }
            }
            SyntaxElement::Token(token)
                if matches!(token.kind(), TokenKind::Whitespace | TokenKind::Pipe) => {}
            _ => break,
        }
    }
    lines.reverse();
    lines
}

/// Returns a warning for every doc block that attaches to no declaration,
/// field or variant.
fn dangling_doc_blocks(file: SourceFile<'_>, watch: &Watch<'_>) -> Vec<Diagnostic> {
    if !file.0.tree().has_token(TokenKind::DocComment) {
        return Vec::new();
    }
    let mut attached = std::collections::BTreeSet::new();
    let mut attach = |node: SyntaxNode<'_>| {
        attached.extend(doc_tokens(node).iter().map(|t| t.span().start));
    };
    for item in file.items() {
        match item {
            Item::Struct(decl) => {
                attach(decl.syntax());
                for field in decl.fields() {
                    attach(field.syntax());
                }
            }
            Item::Type(decl) => {
                attach(decl.syntax());
                for variant in decl.variants() {
                    attach(variant.syntax());
                }
            }
            Item::Fn(decl) => attach(decl.syntax()),
            Item::Opaque(decl) => attach(decl.syntax()),
            Item::Stmt(Stmt::Let(decl)) => attach(decl.syntax()),
            Item::Import(_) | Item::Stmt(_) => {}
        }
    }
    let mut diagnostics = Vec::new();
    let mut block: Option<Span> = None;
    let mut line_feeds = 0;
    let end_block = |block: &mut Option<Span>, diagnostics: &mut Vec<Diagnostic>| {
        if let Some(span) = block.take() {
            diagnostics.push(
                Diagnostic::warning("W0101", span, "this doc comment documents nothing").with_help(
                    "put it directly above a declaration, field or variant, or write `#` for an ordinary comment",
                ),
            );
        }
    };
    for token in watch.each(file.0.tree().tokens()) {
        match token.kind() {
            TokenKind::DocComment if !attached.contains(&token.span().start) => {
                if line_feeds > 1 {
                    end_block(&mut block, &mut diagnostics);
                }
                line_feeds = 0;
                let span = token.span();
                block = Some(block.map_or(span, |b| Span {
                    start: b.start,
                    end: span.end,
                }));
            }
            TokenKind::Newline => line_feeds += 1,
            TokenKind::Whitespace => {}
            _ => {
                end_block(&mut block, &mut diagnostics);
                line_feeds = 0;
            }
        }
    }
    end_block(&mut block, &mut diagnostics);
    diagnostics
}

trait AstNode<'a>: Sized {
    fn cast(node: SyntaxNode<'a>) -> Option<Self>;
}

macro_rules! node {
    ($(#[$doc:meta])* $name:ident = $kind:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy)]
        pub struct $name<'a>(SyntaxNode<'a>);

        impl<'a> $name<'a> {
            const KIND: NodeKind = NodeKind::$kind;

            /// Returns the node as this type when it has the matching kind.
            pub fn cast(node: SyntaxNode<'a>) -> Option<Self> {
                (node.kind() == Self::KIND).then_some(Self(node))
            }

            /// Returns the underlying syntax node.
            pub fn syntax(self) -> SyntaxNode<'a> {
                self.0
            }
        }

        impl<'a> AstNode<'a> for $name<'a> {
            fn cast(node: SyntaxNode<'a>) -> Option<Self> {
                Self::cast(node)
            }
        }
    };
}

macro_rules! choice {
    (
        $(#[$doc:meta])*
        $name:ident { $($(#[$variant_doc:meta])* $variant:ident($ty:ident),)* }
    ) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy)]
        pub enum $name<'a> {
            $($(#[$variant_doc])* $variant($ty<'a>),)*
        }

        impl<'a> $name<'a> {
            /// Returns the node as this type when it has one of the matching
            /// kinds.
            pub fn cast(node: SyntaxNode<'a>) -> Option<Self> {
                match node.kind() {
                    $($ty::KIND => Some(Self::$variant($ty(node))),)*
                    _ => None,
                }
            }

            /// Returns the underlying syntax node.
            pub fn syntax(self) -> SyntaxNode<'a> {
                match self {
                    $(Self::$variant(inner) => inner.syntax(),)*
                }
            }
        }

        impl<'a> AstNode<'a> for $name<'a> {
            fn cast(node: SyntaxNode<'a>) -> Option<Self> {
                Self::cast(node)
            }
        }
    };
}

/// One step of an attribute path that a statement writes: a key, or the
/// kind and label of a labeled block.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Key(String),
    Labeled(String, String),
}

/// Returns an error for every statement that sets an attribute path that
/// an earlier statement of the same body already sets. Each file top level
/// and each body in braces is compared on its own. A path with a computed
/// key or label cannot be compared and is left out.
pub(crate) fn repeated_attributes(file: SourceFile<'_>) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let top = file.items().filter_map(|item| match item {
        Item::Stmt(statement) => Some(statement),
        _ => None,
    });
    repeated_in(top, &mut diagnostics);
    let mut stack = vec![file.0];
    while let Some(node) = stack.pop() {
        if let Some(body) = Body::cast(node) {
            repeated_in(body.statements(), &mut diagnostics);
        }
        stack.extend(node.children());
    }
    diagnostics.sort_by_key(|d| d.span.start);
    diagnostics
}

/// Reports the first path of each of `statements` that an earlier one of
/// them already sets.
fn repeated_in<'a>(statements: impl Iterator<Item = Stmt<'a>>, out: &mut Vec<Diagnostic>) {
    let mut seen: std::collections::BTreeMap<Vec<Step>, Span> = std::collections::BTreeMap::new();
    for statement in statements {
        let mut written = Vec::new();
        writes(statement, &[], &mut written);
        let repeated = written
            .iter()
            .find_map(|(path, span)| seen.get(path).map(|first| (path, *span, *first)));
        if let Some((path, span, first)) = repeated {
            out.push(
                Diagnostic::error(
                    "E0310",
                    span,
                    format!("`{}` is already set in this body", render_steps(path)),
                )
                .with_label(None, first, "first set here")
                .with_help("set it once, or merge the two statements into one"),
            );
        }
        for (path, span) in written {
            seen.entry(path).or_insert(span);
        }
    }
}

/// Collects the paths that `statement` sets, under `prefix`, with the span
/// to point at for each. A block sets its own path and the paths of its
/// body.
fn writes(statement: Stmt<'_>, prefix: &[Step], out: &mut Vec<(Vec<Step>, Span)>) {
    match statement {
        Stmt::Attr(attr) => {
            let Some(path) = attr.path() else { return };
            let keys: Option<Vec<Step>> = path
                .keys()
                .map(|key| static_key(key).map(|text| Step::Key(text.into_owned())))
                .collect();
            if let Some(keys) = keys {
                out.push(([prefix, &keys].concat(), path.syntax().span()));
            }
        }
        Stmt::Block(block) => {
            let Some(kind) = block.kind() else { return };
            let (step, end) = match block.label() {
                None => (Step::Key(kind.text().to_owned()), kind.span().end),
                Some(label) => match static_key(label) {
                    Some(text) => (
                        Step::Labeled(kind.text().to_owned(), text.into_owned()),
                        label.span().end,
                    ),
                    None => return,
                },
            };
            let path = [prefix, &[step]].concat();
            let span = Span {
                start: kind.span().start,
                end,
            };
            out.push((path.clone(), span));
            for inner in block.body().into_iter().flat_map(Body::statements) {
                writes(inner, &path, out);
            }
        }
        Stmt::Let(_) | Stmt::Include(_) | Stmt::If(_) | Stmt::For(_) => {}
    }
}

/// Returns the text of a key, or `None` when it interpolates.
pub(crate) fn static_key(key: Key<'_>) -> Option<Cow<'_, str>> {
    match key {
        Key::Name(token) => Some(Cow::Borrowed(token.text())),
        Key::Str(string) => string.content(),
    }
}

/// Renders a path as it is written, such as `a.b` or `artifact x86_64.url`.
fn render_steps(path: &[Step]) -> String {
    let key = |text: &str| {
        let plain = text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
        if plain {
            text.to_owned()
        } else {
            format!("{text:?}")
        }
    };
    path.iter()
        .map(|step| match step {
            Step::Key(text) => key(text),
            Step::Labeled(kind, label) => format!("{kind} {}", key(label)),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn child<'a, N: AstNode<'a>>(node: SyntaxNode<'a>) -> Option<N> {
    node.children().find_map(N::cast)
}

fn children<'a, N: AstNode<'a>>(node: SyntaxNode<'a>) -> impl Iterator<Item = N> {
    node.children().filter_map(N::cast)
}

fn tokens(node: SyntaxNode<'_>) -> impl Iterator<Item = SyntaxToken<'_>> {
    node.children_with_tokens()
        .filter_map(|element| match element {
            SyntaxElement::Token(token) => Some(token),
            SyntaxElement::Node(_) => None,
        })
}

fn token(node: SyntaxNode<'_>, kind: TokenKind) -> Option<SyntaxToken<'_>> {
    tokens(node).find(|token| token.kind() == kind)
}

fn is_name(token: &SyntaxToken<'_>) -> bool {
    matches!(token.kind(), TokenKind::Ident | TokenKind::TypeIdent)
}

/// Returns the direct identifier tokens of `node`.
fn names(node: SyntaxNode<'_>) -> impl Iterator<Item = SyntaxToken<'_>> {
    tokens(node).filter(is_name)
}

/// Returns the first child of type `N` that comes after the first direct
/// token of kind `after` and before any later direct token in `before`.
fn child_after<'a, N: AstNode<'a>>(
    node: SyntaxNode<'a>,
    after: TokenKind,
    before: &[TokenKind],
) -> Option<N> {
    let mut seen = false;
    for (_, mut kinds, child) in node.children_after_tokens() {
        if !seen {
            let Some(found) = kinds.iter().position(|&kind| kind == after) else {
                continue;
            };
            seen = true;
            kinds = &kinds[found + 1..];
        }
        if kinds.iter().any(|kind| before.contains(kind)) {
            return None;
        }
        if let Some(found) = N::cast(child) {
            return Some(found);
        }
    }
    None
}

/// Returns the first identifier token after the first direct token of kind
/// `after`.
fn name_after(node: SyntaxNode<'_>, after: TokenKind) -> Option<SyntaxToken<'_>> {
    tokens(node)
        .skip_while(|token| token.kind() != after)
        .skip(1)
        .find(is_name)
}

/// Returns the name of a field, parameter or binding, which may be a symbol
/// word written by mistake.
fn binding_name(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    tokens(node).find(|token| is_name(token) || token.kind() == TokenKind::SymWord)
}

/// Returns the first key, a name or a string, among `elements`.
fn first_key<'a>(mut elements: impl Iterator<Item = SyntaxElement<'a>>) -> Option<Key<'a>> {
    elements.find_map(Key::from_element)
}

/// Returns the first token of `node`, looking into its first child nodes.
fn first_token(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    let mut node = node;
    loop {
        match node.children_with_tokens().next()? {
            SyntaxElement::Token(token) => return Some(token),
            SyntaxElement::Node(child) => node = child,
        }
    }
}

/// The kinds of files, which differ in the items they may contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// A file evaluated as the body of a root struct. It may contain every
    /// kind of item.
    Entry,
    /// A file loaded through `import`. It contains imports and
    /// declarations, including top-level `let`, but no other statements.
    Library,
    /// A file loaded through `include "path"`. It contains imports, `let`
    /// and statements, but no `struct`, `type` or `fn` declarations.
    Part,
}

node! {
    /// A whole source file.
    SourceFile = File
}

impl<'a> SourceFile<'a> {
    pub(crate) fn from_root(root: SyntaxNode<'a>) -> Self {
        Self(root)
    }

    /// Returns the declarations and statements of the file in order.
    pub fn items(self) -> impl Iterator<Item = Item<'a>> {
        children(self.0)
    }

    /// Checks that the file contains only the items a file of `kind` may
    /// contain, and returns an error for each item that does not belong,
    /// followed by a warning for each doc comment that documents nothing.
    ///
    /// A library cannot contain statements other than `let` (`E0209`), and
    /// a part file cannot declare a `struct`, `type` or `fn` (`E0214`). A
    /// doc block that no declaration, field or variant follows directly is
    /// `W0101`.
    pub fn validate(self, kind: FileKind) -> Vec<Diagnostic> {
        self.validate_watched(kind, &Watch::never())
    }

    /// Validates the items as [`SourceFile::validate`] does, until `watch`
    /// stops it.
    pub(crate) fn validate_watched(self, kind: FileKind, watch: &Watch<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        for item in watch.each(self.items()) {
            let node = item.syntax();
            let span = first_token(node).map_or(node.span(), SyntaxToken::span);
            match (kind, item) {
                (FileKind::Library, Item::Stmt(stmt)) if !matches!(stmt, Stmt::Let(_)) => {
                    diagnostics.push(
                        Diagnostic::error("E0209", span, "a library cannot contain statements")
                            .with_help("move the statement into an entry file or a part file"),
                    );
                }
                (FileKind::Part, Item::Struct(_) | Item::Type(_) | Item::Fn(_)) => {
                    let keyword = first_token(node).map_or("", SyntaxToken::text);
                    diagnostics.push(
                        Diagnostic::error(
                            "E0214",
                            span,
                            format!("a part file cannot contain a `{keyword}` declaration"),
                        )
                        .with_help("move the declaration into a library and import it"),
                    );
                }
                _ => {}
            }
        }
        diagnostics.extend(dangling_doc_blocks(self, watch));
        diagnostics
    }
}

/// An item at the top level of a file.
#[derive(Debug, Clone, Copy)]
pub enum Item<'a> {
    /// `import "path" as alias`.
    Import(Import<'a>),
    /// A struct declaration.
    Struct(StructDecl<'a>),
    /// A sum type declaration.
    Type(TypeDecl<'a>),
    /// A function declaration.
    Fn(FnDecl<'a>),
    /// An opaque type declaration of an interface.
    Opaque(OpaqueDecl<'a>),
    /// A statement. A top-level `let` is also a declaration that
    /// importing files can reach.
    Stmt(Stmt<'a>),
}

impl<'a> Item<'a> {
    /// Returns the node as this type when it has one of the matching
    /// kinds.
    pub fn cast(node: SyntaxNode<'a>) -> Option<Self> {
        Some(match node.kind() {
            Import::KIND => Self::Import(Import(node)),
            StructDecl::KIND => Self::Struct(StructDecl(node)),
            TypeDecl::KIND => Self::Type(TypeDecl(node)),
            FnDecl::KIND => Self::Fn(FnDecl(node)),
            OpaqueDecl::KIND => Self::Opaque(OpaqueDecl(node)),
            _ => Self::Stmt(Stmt::cast(node)?),
        })
    }

    /// Returns the underlying syntax node.
    pub fn syntax(self) -> SyntaxNode<'a> {
        match self {
            Self::Import(inner) => inner.0,
            Self::Struct(inner) => inner.0,
            Self::Type(inner) => inner.0,
            Self::Fn(inner) => inner.0,
            Self::Opaque(inner) => inner.0,
            Self::Stmt(inner) => inner.syntax(),
        }
    }
}

impl<'a> AstNode<'a> for Item<'a> {
    fn cast(node: SyntaxNode<'a>) -> Option<Self> {
        Self::cast(node)
    }
}

node! {
    /// `import "path" as alias`.
    Import = Import
}

impl<'a> Import<'a> {
    /// Returns the string that names the imported file or module.
    pub fn path(self) -> Option<Str<'a>> {
        child(self.0)
    }

    /// Returns the name the module is bound to.
    pub fn alias(self) -> Option<SyntaxToken<'a>> {
        name_after(self.0, TokenKind::AsKw)
    }
}

node! {
    /// `struct Name { fields }`.
    StructDecl = Struct
}

impl<'a> StructDecl<'a> {
    /// Returns the name of the struct.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        names(self.0).next()
    }

    /// Returns the type parameters.
    pub fn type_params(self) -> Option<TypeParamList<'a>> {
        child(self.0)
    }

    /// Returns the fields in declaration order.
    pub fn fields(self) -> impl Iterator<Item = Field<'a>> {
        children(self.0)
    }

    /// Returns the checks in declaration order.
    pub fn checks(self) -> impl Iterator<Item = StructCheck<'a>> {
        children(self.0)
    }
}

node! {
    /// A check of a struct: `check condition : message`.
    StructCheck = StructCheck
}

impl<'a> StructCheck<'a> {
    /// Returns the condition, which holds for every valid value.
    pub fn condition(self) -> Option<Expr<'a>> {
        child(self.0)
    }

    /// Returns the message, shown when the condition does not hold.
    pub fn message(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Colon, &[])
    }
}

node! {
    /// A struct field: `[hidden] name: Type [as "key"] = default
    /// block kind`.
    Field = Field
}

impl<'a> Field<'a> {
    /// Returns the name of the field.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        tokens(self.0)
            .take_while(|token| token.kind() != TokenKind::Colon)
            .filter(|token| is_name(token) || token.kind() == TokenKind::SymWord)
            .last()
    }

    /// Returns whether the field is declared `hidden`, so that it is in
    /// no output.
    pub fn hidden(self) -> bool {
        self.name()
            .zip(tokens(self.0).next())
            .is_some_and(|(name, first)| name.span() != first.span())
    }

    /// Returns the type of the field.
    pub fn ty(self) -> Option<Type<'a>> {
        child(self.0)
    }

    /// Returns the key of the field, the string literal after `as`.
    pub fn key(self) -> Option<Str<'a>> {
        child_after(self.0, TokenKind::AsKw, &[])
    }

    /// Returns the default value, when the field declares one.
    pub fn default(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Eq, &[])
    }

    /// Returns the block kind of a `block kind` clause.
    pub fn block_kind(self) -> Option<SyntaxToken<'a>> {
        name_after(self.0, TokenKind::BlockKw)
    }
}

node! {
    /// `type Name = variant | variant`, a sum type, or `type Name = Type`,
    /// an alias.
    TypeDecl = TypeDecl
}

impl<'a> TypeDecl<'a> {
    /// Returns the name of the type.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        names(self.0).next()
    }

    /// Returns the type parameters.
    pub fn type_params(self) -> Option<TypeParamList<'a>> {
        child(self.0)
    }

    /// Returns the variants of a sum type in declaration order. An alias
    /// has none.
    pub fn variants(self) -> impl Iterator<Item = Variant<'a>> {
        children(self.0)
    }

    /// Returns the type that an alias such as `type Port = Int` names, or
    /// `None` for a sum type.
    pub fn aliased(self) -> Option<Type<'a>> {
        child(self.0)
    }
}

node! {
    /// A variant of a sum type, such as `info` or `notify(fd: Int)`.
    Variant = Variant
}

impl<'a> Variant<'a> {
    /// Returns the name of the variant.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        names(self.0).next()
    }

    /// Returns the payload fields, or `None` for a variant without
    /// parentheses.
    pub fn params(self) -> Option<ParamList<'a>> {
        child(self.0)
    }
}

node! {
    /// `fn name(params) -> Type = body`.
    FnDecl = FnDecl
}

impl<'a> FnDecl<'a> {
    /// Returns the name of the function, which follows the dot of a method
    /// name such as `Buffer.line`.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        let mut first = None;
        let mut method = false;
        for element in self.0.children_with_tokens() {
            let token = match element {
                SyntaxElement::Token(token) => token,
                SyntaxElement::Node(node) if node.kind() == NodeKind::ParamList => break,
                SyntaxElement::Node(_) => continue,
            };
            match token.kind() {
                TokenKind::Dot => method = true,
                _ if !is_name(&token) => {}
                _ if first.is_some() => return if method { Some(token) } else { first },
                _ => first = Some(token),
            }
        }
        if method { None } else { first }
    }

    /// Returns the opaque type that a host function's dotted name, such as
    /// `Buffer.line`, makes it a method of.
    pub fn receiver(self) -> Option<SyntaxToken<'a>> {
        token(self.0, TokenKind::Dot)?;
        names(self.0).next()
    }

    /// Returns whether the declaration has no `=` and so no body, as a host
    /// function of an interface has none.
    pub fn is_signature(self) -> bool {
        token(self.0, TokenKind::Eq).is_none()
    }

    /// Returns the type parameters.
    pub fn type_params(self) -> Option<TypeParamList<'a>> {
        child(self.0)
    }

    /// Returns the parameters.
    pub fn params(self) -> Option<ParamList<'a>> {
        child(self.0)
    }

    /// Returns the declared return type.
    pub fn return_type(self) -> Option<Type<'a>> {
        child_after(self.0, TokenKind::Arrow, &[])
    }

    /// Returns the expression the function evaluates to.
    pub fn body(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Eq, &[])
    }
}

node! {
    /// `opaque Name`, an opaque type that an interface declares.
    OpaqueDecl = OpaqueDecl
}

impl<'a> OpaqueDecl<'a> {
    /// Returns the name of the type.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        token(self.0, TokenKind::TypeIdent)
    }
}

node! {
    /// The type parameters of a declaration, such as `<T, U>`.
    TypeParamList = TypeParamList
}

impl<'a> TypeParamList<'a> {
    /// Returns the parameter names in order.
    pub fn params(self) -> impl Iterator<Item = SyntaxToken<'a>> {
        names(self.0)
    }
}

node! {
    /// The parenthesized parameters of a function, lambda or variant.
    ParamList = ParamList
}

impl<'a> ParamList<'a> {
    /// Returns the parameters in order.
    pub fn params(self) -> impl Iterator<Item = Param<'a>> {
        children(self.0)
    }
}

node! {
    /// A parameter: `name: Type = default`. A lambda parameter may have
    /// no type.
    Param = Param
}

impl<'a> Param<'a> {
    /// Returns the name of the parameter.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        binding_name(self.0)
    }

    /// Returns the type of the parameter, when it has one.
    pub fn ty(self) -> Option<Type<'a>> {
        child(self.0)
    }

    /// Returns the default value, when the parameter declares one.
    pub fn default(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Eq, &[])
    }
}

node! {
    /// `let name: Type = value`, as a statement or a top-level declaration.
    Let = Let
}

impl<'a> Let<'a> {
    /// Returns the bound name.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        binding_name(self.0)
    }

    /// Returns the type annotation, when there is one.
    pub fn ty(self) -> Option<Type<'a>> {
        child(self.0)
    }

    /// Returns the bound value.
    pub fn value(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Eq, &[])
    }
}

choice! {
    /// A statement of a body, or of the top level of an entry or part file.
    Stmt {
        /// `let name = value`.
        Let(Let),
        /// `path = value`.
        Attr(Attr),
        /// `kind label { body }`.
        Block(Block),
        /// `include value`.
        Include(Include),
        /// `if condition { body } else { body }`.
        If(IfStmt),
        /// `for name in collection { body }`.
        For(ForStmt),
    }
}

node! {
    /// `{ statements }`.
    Body = Body
}

impl<'a> Body<'a> {
    /// Returns the statements in order.
    pub fn statements(self) -> impl Iterator<Item = Stmt<'a>> {
        children(self.0)
    }
}

node! {
    /// `path = value`.
    Attr = Attr
}

impl<'a> Attr<'a> {
    /// Returns the attribute path on the left of `=`.
    pub fn path(self) -> Option<AttrPath<'a>> {
        child(self.0)
    }

    /// Returns the contributed value.
    pub fn value(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Eq, &[])
    }
}

node! {
    /// A dotted attribute path such as `a.b."c"`.
    AttrPath = AttrPath
}

impl<'a> AttrPath<'a> {
    /// Returns the keys of the path in order.
    pub fn keys(self) -> impl Iterator<Item = Key<'a>> {
        self.0.children_with_tokens().filter_map(Key::from_element)
    }
}

/// A key written as a name or as a string: an attribute path segment, a
/// block label or a map key.
#[derive(Debug, Clone, Copy)]
pub enum Key<'a> {
    /// A key written as an identifier.
    Name(SyntaxToken<'a>),
    /// A key written as a string.
    Str(Str<'a>),
}

impl<'a> Key<'a> {
    fn from_element(element: SyntaxElement<'a>) -> Option<Self> {
        match element {
            SyntaxElement::Token(token) if is_name(&token) => Some(Self::Name(token)),
            SyntaxElement::Node(node) => match node.kind() {
                NodeKind::Str => Str::cast(node).map(Self::Str),
                NodeKind::Name => first_token(node).map(Self::Name),
                _ => None,
            },
            SyntaxElement::Token(_) => None,
        }
    }

    /// Returns the bytes the key covers.
    pub fn span(self) -> Span {
        match self {
            Self::Name(token) => token.span(),
            Self::Str(string) => string.syntax().span(),
        }
    }
}

node! {
    /// `kind label { body }`, with an optional label.
    Block = Block
}

impl<'a> Block<'a> {
    /// Returns the block kind, the identifier the block starts with.
    pub fn kind(self) -> Option<SyntaxToken<'a>> {
        names(self.0).next()
    }

    /// Returns the label, when the block has one.
    pub fn label(self) -> Option<Key<'a>> {
        first_key(
            self.0
                .children_with_tokens()
                .skip_while(|element| !matches!(element, SyntaxElement::Token(t) if is_name(t)))
                .skip(1),
        )
    }

    /// Returns the body of the block.
    pub fn body(self) -> Option<Body<'a>> {
        child(self.0)
    }
}

node! {
    /// `include value`. With a plain string, the value names a part file.
    Include = Include
}

impl<'a> Include<'a> {
    /// Returns the included value.
    pub fn value(self) -> Option<Expr<'a>> {
        child(self.0)
    }
}

node! {
    /// `if condition { body } else { body }` as a statement.
    IfStmt = IfStmt
}

impl<'a> IfStmt<'a> {
    /// Returns the condition.
    pub fn condition(self) -> Option<Expr<'a>> {
        child(self.0)
    }

    /// Returns the body evaluated when the condition holds.
    pub fn then_body(self) -> Option<Body<'a>> {
        child(self.0)
    }

    /// Returns what follows `else`, when there is an `else`.
    pub fn else_branch(self) -> Option<ElseBranch<'a>> {
        child_after(self.0, TokenKind::ElseKw, &[])
    }
}

choice! {
    /// What follows `else` in an `if` statement.
    ElseBranch {
        /// `else { body }`.
        Body(Body),
        /// `else if ...`.
        If(IfStmt),
    }
}

node! {
    /// `for name in collection { body }`, `for key, value in map { body }` or
    /// `for index, value in list { body }`.
    ForStmt = ForStmt
}

impl<'a> ForStmt<'a> {
    /// Returns the one or two names bound for each element.
    pub fn names(self) -> impl Iterator<Item = SyntaxToken<'a>> {
        loop_names(self.0)
    }

    /// Returns the collection iterated over.
    pub fn collection(self) -> Option<Expr<'a>> {
        child(self.0)
    }

    /// Returns the body evaluated for each element.
    pub fn body(self) -> Option<Body<'a>> {
        child(self.0)
    }
}

fn loop_names(node: SyntaxNode<'_>) -> impl Iterator<Item = SyntaxToken<'_>> {
    tokens(node)
        .skip_while(|token| token.kind() != TokenKind::ForKw)
        .take_while(|token| token.kind() != TokenKind::InKw)
        .filter(is_name)
}

choice! {
    /// An expression.
    Expr {
        /// An integer, float, byte sequence, path, `true`, `false`, `none` or `absent`.
        Literal(Literal),
        /// A string.
        Str(Str),
        /// An identifier.
        Name(Name),
        /// A symbol word such as `compiler@19:static`.
        Symbol(Symbol),
        /// `self`.
        SelfExpr(SelfExpr),
        /// `[items]`.
        List(List),
        /// `[for x in xs -> value]`.
        ListComp(ListComp),
        /// `{ key = value }`.
        Map(Map),
        /// `{for x in xs -> key = value}`.
        MapComp(MapComp),
        /// `Type { key = value }`.
        StructLit(StructLit),
        /// `base with { key = value }`.
        With(WithExpr),
        /// `(expression)`.
        Paren(Paren),
        /// `callee(arguments)`.
        Call(Call),
        /// `base.field` or `base?.field`.
        Field(FieldExpr),
        /// `base[index]`.
        Index(IndexExpr),
        /// `lhs op rhs`.
        Binary(BinaryExpr),
        /// `!operand` or `-operand`.
        Unary(UnaryExpr),
        /// `try operand`.
        Try(TryExpr),
        /// `if condition { value } else { value }`.
        If(IfExpr),
        /// `match scrutinee { arms }`.
        Match(MatchExpr),
        /// `let bindings in body`.
        Let(LetExpr),
        /// `fn(params) = body`.
        Lambda(Lambda),
        /// `part { body }`.
        Part(PartExpr),
    }
}

node! {
    /// An integer, float, byte sequence, path, `true`, `false`, `none` or `absent`.
    Literal = Literal
}

/// The kind of a [`Literal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LiteralKind {
    /// An integer such as `42` or `0x1f`.
    Int,
    /// A float such as `0.5`.
    Float,
    /// A sequence of bytes in either literal form.
    Bytes,
    /// A relative path such as `./fix.patch`.
    Path,
    /// `true`.
    True,
    /// `false`.
    False,
    /// `none`.
    None,
    /// `absent`, which deletes a map entry.
    Absent,
}

impl<'a> Literal<'a> {
    /// Returns the literal token.
    pub fn token(self) -> Option<SyntaxToken<'a>> {
        tokens(self.0).next()
    }

    /// Returns what kind of literal this is.
    pub fn kind(self) -> Option<LiteralKind> {
        Some(match self.token()?.kind() {
            TokenKind::Int => LiteralKind::Int,
            TokenKind::Float => LiteralKind::Float,
            TokenKind::Bytes => LiteralKind::Bytes,
            TokenKind::Path => LiteralKind::Path,
            TokenKind::TrueKw => LiteralKind::True,
            TokenKind::FalseKw => LiteralKind::False,
            TokenKind::NoneKw => LiteralKind::None,
            TokenKind::AbsentKw => LiteralKind::Absent,
            _ => return None,
        })
    }
}

node! {
    /// A string in any of its forms.
    Str = Str
}

/// The form of a [`Str`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StrKind {
    /// `"..."`, with escapes and interpolation.
    Plain,
    /// `"""..."""` across lines, with interpolation.
    Multi,
    /// `r"..."`, without escapes or interpolation.
    Raw,
    /// `r"""..."""` across lines, without escapes or interpolation.
    RawMulti,
}

/// A part of the value of a [`Str`].
#[derive(Debug, Clone, Copy)]
pub enum StrPart<'a> {
    /// Literal text, taken exactly as written.
    Text(SyntaxToken<'a>),
    /// An escape that stands for one character.
    Escape(SyntaxToken<'a>),
    /// `#{ expression }`.
    Interp(Interp<'a>),
}

impl<'a> Str<'a> {
    /// Returns the form of the string.
    pub fn kind(self) -> Option<StrKind> {
        Some(match tokens(self.0).next()?.kind() {
            TokenKind::StrStart => StrKind::Plain,
            TokenKind::MStrStart => StrKind::Multi,
            TokenKind::RawStrStart => StrKind::Raw,
            TokenKind::RawMStrStart => StrKind::RawMulti,
            _ => return None,
        })
    }

    /// Returns the parts that make up the value, in order. The delimiters
    /// and the indentation of multi-line strings are left out.
    pub fn parts(self) -> impl Iterator<Item = StrPart<'a>> {
        self.0
            .children_with_tokens()
            .filter_map(|element| match element {
                SyntaxElement::Token(token) => match token.kind() {
                    TokenKind::StrText => Some(StrPart::Text(token)),
                    TokenKind::StrEscape => Some(StrPart::Escape(token)),
                    _ => None,
                },
                SyntaxElement::Node(node) => Interp::cast(node).map(StrPart::Interp),
            })
    }

    /// Returns the value of a string without interpolation. Returns `None`
    /// when the string interpolates or contains an invalid escape.
    pub fn value(self) -> Option<String> {
        self.content().map(Cow::into_owned)
    }

    /// Returns what [`Str::value`] does, without a copy when the value is
    /// written as it is.
    pub(crate) fn content(self) -> Option<Cow<'a, str>> {
        let mut value = Cow::Borrowed("");
        for part in self.parts() {
            match part {
                StrPart::Text(token) if value.is_empty() => value = Cow::Borrowed(token.text()),
                StrPart::Text(token) => value.to_mut().push_str(token.text()),
                StrPart::Escape(token) => value.to_mut().push(unescape(token.text())?),
                StrPart::Interp(_) => return None,
            }
        }
        Some(value)
    }
}

/// Returns the character an escape such as `\n` or `\u{1F600}` stands for.
pub(crate) fn unescape(escape: &str) -> Option<char> {
    let rest = escape.strip_prefix('\\')?;
    if let Some(hex) = rest.strip_prefix("u{") {
        let digits = hex.strip_suffix('}')?;
        if digits.is_empty() || digits.len() > 6 {
            return None;
        }
        return u32::from_str_radix(digits, 16)
            .ok()
            .and_then(char::from_u32);
    }
    let mut chars = rest.chars();
    let c = match chars.next()? {
        '\\' => '\\',
        '"' => '"',
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        '0' => '\0',
        '#' => '#',
        _ => return None,
    };
    chars.next().is_none().then_some(c)
}

node! {
    /// `#{ expression }` inside a string.
    Interp = Interp
}

impl<'a> Interp<'a> {
    /// Returns the interpolated expression.
    pub fn expr(self) -> Option<Expr<'a>> {
        child(self.0)
    }
}

node! {
    /// An identifier in expression position. What it refers to is decided
    /// by name resolution: a binding, a variant, a symbol or a reference.
    Name = Name
}

impl<'a> Name<'a> {
    /// Returns the identifier token.
    pub fn token(self) -> Option<SyntaxToken<'a>> {
        tokens(self.0).next()
    }
}

node! {
    /// A symbol word such as `compiler@19.1:static`, a compact literal of a
    /// host symbol type.
    Symbol = Symbol
}

impl<'a> Symbol<'a> {
    /// Returns the symbol word token.
    pub fn token(self) -> Option<SyntaxToken<'a>> {
        tokens(self.0).next()
    }

    /// Returns the identifier before the version and variant parts.
    pub fn name(self) -> &'a str {
        let text = self.text();
        text.find(['@', ':']).map_or(text, |end| &text[..end])
    }

    /// Returns the version part after `@`, when there is one.
    pub fn version(self) -> Option<&'a str> {
        let text = self.text();
        let start = text.find('@')? + 1;
        let end = text[start..]
            .find(':')
            .map_or(text.len(), |end| start + end);
        Some(&text[start..end])
    }

    /// Returns the variant part after `:`, when there is one.
    pub fn variant(self) -> Option<&'a str> {
        let text = self.text();
        text.find(':').map(|colon| &text[colon + 1..])
    }

    fn text(self) -> &'a str {
        self.token().map_or("", SyntaxToken::text)
    }
}

node! {
    /// `self`, the merged value of an enclosing block.
    SelfExpr = SelfExpr
}

node! {
    /// `[items]`.
    List = List
}

impl<'a> List<'a> {
    /// Returns the items in order.
    pub fn items(self) -> impl Iterator<Item = Expr<'a>> {
        children(self.0)
    }
}

node! {
    /// `[for x in xs if guard -> value]`.
    ListComp = ListComp
}

impl<'a> ListComp<'a> {
    /// Returns the one or two names bound for each element.
    pub fn names(self) -> impl Iterator<Item = SyntaxToken<'a>> {
        loop_names(self.0)
    }

    /// Returns the collection iterated over.
    pub fn source(self) -> Option<Expr<'a>> {
        child_after(
            self.0,
            TokenKind::InKw,
            &[TokenKind::IfKw, TokenKind::Arrow],
        )
    }

    /// Returns the condition after `if`, when there is one.
    pub fn guard(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::IfKw, &[TokenKind::Arrow])
    }

    /// Returns the value produced for each element.
    pub fn value(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Arrow, &[])
    }
}

node! {
    /// `{ key = value }`: a map literal, or a struct literal whose type comes
    /// from the expected type.
    Map = Map
}

impl<'a> Map<'a> {
    /// Returns the entries in order.
    pub fn entries(self) -> impl Iterator<Item = MapEntry<'a>> {
        children(self.0)
    }
}

node! {
    /// `key = value` inside a map or struct literal, or a bare `name` in a
    /// struct literal, which sets the field `name` to the value of `name`.
    MapEntry = MapEntry
}

impl<'a> MapEntry<'a> {
    /// Returns the key.
    pub fn key(self) -> Option<Key<'a>> {
        first_key(self.0.children_with_tokens())
    }

    /// Returns the value, which for a bare `name` is the name itself.
    pub fn value(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Eq, &[]).or_else(|| child(self.0))
    }
}

node! {
    /// `{for x in xs if guard -> key = value}`.
    MapComp = MapComp
}

impl<'a> MapComp<'a> {
    /// Returns the one or two names bound for each element.
    pub fn names(self) -> impl Iterator<Item = SyntaxToken<'a>> {
        loop_names(self.0)
    }

    /// Returns the collection iterated over.
    pub fn source(self) -> Option<Expr<'a>> {
        child_after(
            self.0,
            TokenKind::InKw,
            &[TokenKind::IfKw, TokenKind::Arrow],
        )
    }

    /// Returns the condition after `if`, when there is one.
    pub fn guard(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::IfKw, &[TokenKind::Arrow])
    }

    /// Returns the key produced for each element.
    pub fn key(self) -> Option<Key<'a>> {
        first_key(
            self.0
                .children_with_tokens()
                .skip_while(|element| {
                    !matches!(element, SyntaxElement::Token(t) if t.kind() == TokenKind::Arrow)
                })
                .skip(1),
        )
    }

    /// Returns the value produced for each element.
    pub fn value(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Eq, &[])
    }
}

node! {
    /// `Type { key = value }`.
    StructLit = StructLit
}

node! {
    /// `base with { key = value }`, a copy of a struct with some fields
    /// replaced.
    WithExpr = WithExpr
}

impl<'a> WithExpr<'a> {
    /// Returns the expression that is copied.
    pub fn base(self) -> Option<Expr<'a>> {
        child(self.0)
    }

    /// Returns the field values that replace the ones of the base.
    ///
    /// A base that is itself a map literal is a `Map` node too, so this is
    /// the last `Map` child, which is always the update's own braces.
    pub fn fields(self) -> Option<Map<'a>> {
        children(self.0).last()
    }
}

impl<'a> StructLit<'a> {
    /// Returns the name of the struct type.
    pub fn type_path(self) -> Option<TypePath<'a>> {
        child(self.0)
    }

    /// Returns the fields between the braces.
    pub(crate) fn fields(self) -> Option<Map<'a>> {
        child(self.0)
    }

    /// Returns the field values in order.
    pub fn entries(self) -> impl Iterator<Item = MapEntry<'a>> {
        self.fields().into_iter().flat_map(Map::entries)
    }
}

node! {
    /// `(expression)`.
    Paren = Paren
}

impl<'a> Paren<'a> {
    /// Returns the expression in the parentheses.
    pub fn expr(self) -> Option<Expr<'a>> {
        child(self.0)
    }
}

node! {
    /// `callee(arguments)`. Priority markers such as `force(x)` are calls
    /// too.
    Call = Call
}

impl<'a> Call<'a> {
    /// Returns the called expression.
    pub fn callee(self) -> Option<Expr<'a>> {
        child(self.0)
    }

    /// Returns the argument list.
    pub fn args(self) -> Option<ArgList<'a>> {
        child(self.0)
    }
}

node! {
    /// The parenthesized arguments of a call or a predicate.
    ArgList = ArgList
}

impl<'a> ArgList<'a> {
    /// Returns the arguments in order.
    pub fn args(self) -> impl Iterator<Item = Arg<'a>> {
        children(self.0)
    }
}

node! {
    /// An argument: `value` or `name = value`.
    Arg = Arg
}

impl<'a> Arg<'a> {
    /// Returns the name of a named argument.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        token(self.0, TokenKind::Eq).and_then(|_| names(self.0).next())
    }

    /// Returns the value of the argument.
    pub fn value(self) -> Option<Expr<'a>> {
        child(self.0)
    }
}

node! {
    /// `base.field` or `base?.field`.
    FieldExpr = FieldExpr
}

impl<'a> FieldExpr<'a> {
    /// Returns the expression whose field is read.
    pub fn base(self) -> Option<Expr<'a>> {
        child(self.0)
    }

    /// Returns the name of the field.
    pub fn field(self) -> Option<SyntaxToken<'a>> {
        names(self.0).next()
    }

    /// Returns whether the access is `?.`, which yields `none` when the base
    /// is `none`.
    pub fn is_optional(self) -> bool {
        token(self.0, TokenKind::QuestionDot).is_some()
    }
}

node! {
    /// `base[index]`, or a slice `base[start..end]` where either bound
    /// may be left out.
    IndexExpr = IndexExpr
}

impl<'a> IndexExpr<'a> {
    /// Returns the indexed expression.
    pub fn base(self) -> Option<Expr<'a>> {
        child(self.0)
    }

    /// Returns the index, or the start bound when the expression is a slice.
    pub fn index(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::LBracket, &[TokenKind::DotDot])
    }

    /// Returns the start and the end of a slice, each left out as `None`,
    /// when the index is a slice.
    pub fn slice(self) -> Option<(Option<Expr<'a>>, Option<Expr<'a>>)> {
        token(self.0, TokenKind::DotDot)?;
        Some((self.index(), child_after(self.0, TokenKind::DotDot, &[])))
    }
}

node! {
    /// `lhs op rhs`.
    BinaryExpr = BinaryExpr
}

/// A binary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    /// `??`
    Coalesce,
    /// `||`
    Or,
    /// `&&`
    And,
    /// `==`
    Eq,
    /// `!=`
    NotEq,
    /// `<`
    Lt,
    /// `<=`
    LtEq,
    /// `>`
    Gt,
    /// `>=`
    GtEq,
    /// `+`
    Add,
    /// `-`
    Sub,
    /// `++`
    Concat,
    /// `*`
    Mul,
    /// `/`
    Div,
    /// `%`
    Rem,
}

impl BinaryOp {
    fn from_token(kind: TokenKind) -> Option<Self> {
        Some(match kind {
            TokenKind::QuestionQuestion => Self::Coalesce,
            TokenKind::OrOr => Self::Or,
            TokenKind::AndAnd => Self::And,
            TokenKind::EqEq => Self::Eq,
            TokenKind::NotEq => Self::NotEq,
            TokenKind::Lt => Self::Lt,
            TokenKind::LtEq => Self::LtEq,
            TokenKind::Gt => Self::Gt,
            TokenKind::GtEq => Self::GtEq,
            TokenKind::Plus => Self::Add,
            TokenKind::Minus => Self::Sub,
            TokenKind::PlusPlus => Self::Concat,
            TokenKind::Star => Self::Mul,
            TokenKind::Slash => Self::Div,
            TokenKind::Percent => Self::Rem,
            _ => return None,
        })
    }
}

impl<'a> BinaryExpr<'a> {
    /// Returns the left operand.
    pub fn lhs(self) -> Option<Expr<'a>> {
        child(self.0)
    }

    /// Returns the operator token.
    pub fn op_token(self) -> Option<SyntaxToken<'a>> {
        tokens(self.0).find(|token| BinaryOp::from_token(token.kind()).is_some())
    }

    /// Returns the operator.
    pub fn op(self) -> Option<BinaryOp> {
        BinaryOp::from_token(self.op_token()?.kind())
    }

    /// Returns the right operand.
    pub fn rhs(self) -> Option<Expr<'a>> {
        let op = self.op_token()?.kind();
        child_after(self.0, op, &[])
    }

    /// Returns the operator with its token and both operands, in one pass over
    /// the children.
    pub(crate) fn parts(self) -> Option<(BinaryOp, SyntaxToken<'a>, Expr<'a>, Expr<'a>)> {
        let mut operator = None;
        let mut lhs = None;
        for (from, kinds, child) in self.0.children_after_tokens() {
            if operator.is_none() {
                let mut kinds = kinds.iter().enumerate();
                operator =
                    kinds.find_map(|(i, &kind)| Some((BinaryOp::from_token(kind)?, from + i)));
            }
            let Some(operand) = Expr::cast(child) else {
                continue;
            };
            let first = *lhs.get_or_insert(operand);
            if let Some((op, index)) = operator {
                return Some((op, self.0.tree().token(index)?, first, operand));
            }
        }
        None
    }
}

node! {
    /// `!operand` or `-operand`.
    UnaryExpr = UnaryExpr
}

/// A unary operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    /// `!`
    Not,
    /// `-`
    Neg,
}

impl<'a> UnaryExpr<'a> {
    /// Returns the operator.
    pub fn op(self) -> Option<UnaryOp> {
        match tokens(self.0).next()?.kind() {
            TokenKind::Bang => Some(UnaryOp::Not),
            TokenKind::Minus => Some(UnaryOp::Neg),
            _ => None,
        }
    }

    /// Returns the operand.
    pub fn operand(self) -> Option<Expr<'a>> {
        child(self.0)
    }
}

node! {
    /// `try operand`.
    TryExpr = TryExpr
}

impl<'a> TryExpr<'a> {
    /// Returns the operand.
    pub fn operand(self) -> Option<Expr<'a>> {
        child(self.0)
    }
}

node! {
    /// `if condition { value } else { value }` as an expression.
    IfExpr = IfExpr
}

impl<'a> IfExpr<'a> {
    /// Returns the condition.
    pub fn condition(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::IfKw, &[TokenKind::LBrace])
    }

    /// Returns the value when the condition holds.
    pub fn then_branch(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::LBrace, &[TokenKind::RBrace])
    }

    /// Returns the value otherwise: the expression in the `else` braces, or
    /// a nested `if` expression.
    pub fn else_branch(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::ElseKw, &[])
    }
}

node! {
    /// `match scrutinee { arms }`.
    MatchExpr = MatchExpr
}

impl<'a> MatchExpr<'a> {
    /// Returns the matched expression.
    pub fn scrutinee(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::MatchKw, &[TokenKind::LBrace])
    }

    /// Returns the arms in order.
    pub fn arms(self) -> impl Iterator<Item = MatchArm<'a>> {
        children(self.0)
    }
}

node! {
    /// `pattern if guard => value`.
    MatchArm = MatchArm
}

impl<'a> MatchArm<'a> {
    /// Returns the pattern.
    pub fn pattern(self) -> Option<Pattern<'a>> {
        child(self.0)
    }

    /// Returns the condition after `if`, when there is one.
    pub fn guard(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::IfKw, &[TokenKind::FatArrow])
    }

    /// Returns the value of the arm.
    pub fn value(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::FatArrow, &[])
    }
}

node! {
    /// `let bindings in body`.
    LetExpr = LetExpr
}

impl<'a> LetExpr<'a> {
    /// Returns the bindings in order.
    pub fn bindings(self) -> impl Iterator<Item = Binding<'a>> {
        children(self.0)
    }

    /// Returns the expression after `in`.
    pub fn body(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::InKw, &[])
    }
}

node! {
    /// `name: Type = value` inside a `let ... in` expression.
    Binding = Binding
}

impl<'a> Binding<'a> {
    /// Returns the bound name.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        binding_name(self.0)
    }

    /// Returns the type annotation, when there is one.
    pub fn ty(self) -> Option<Type<'a>> {
        child(self.0)
    }

    /// Returns the bound value.
    pub fn value(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Eq, &[])
    }
}

node! {
    /// `fn(params) -> Type = body`, with an optional return type.
    Lambda = Lambda
}

impl<'a> Lambda<'a> {
    /// Returns the parameters.
    pub fn params(self) -> Option<ParamList<'a>> {
        child(self.0)
    }

    /// Returns the declared return type, when there is one.
    pub fn return_type(self) -> Option<Type<'a>> {
        child_after(self.0, TokenKind::Arrow, &[])
    }

    /// Returns the expression the lambda evaluates to.
    pub fn body(self) -> Option<Expr<'a>> {
        child_after(self.0, TokenKind::Eq, &[])
    }
}

node! {
    /// `part { body }`.
    PartExpr = PartExpr
}

impl<'a> PartExpr<'a> {
    /// Returns the body of the part.
    pub fn body(self) -> Option<Body<'a>> {
        child(self.0)
    }
}

choice! {
    /// A type.
    Type {
        /// A type name with optional arguments, such as `Map<Str, Int>`.
        Named(NamedType),
        /// `Fn(types) -> Type`.
        Fn(FnType),
        /// `Type where predicate`.
        Refined(RefinedType),
    }
}

node! {
    /// The name of a type, such as `Str` or `alias.Type`.
    TypePath = TypePath
}

impl<'a> TypePath<'a> {
    /// Returns the segments of the name in order.
    pub fn segments(self) -> impl Iterator<Item = SyntaxToken<'a>> {
        names(self.0)
    }

    /// Returns the last segment, the name of the type itself.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        self.segments().last()
    }
}

node! {
    /// A type name with optional type arguments, such as `List<Str>`.
    NamedType = NamedType
}

impl<'a> NamedType<'a> {
    /// Returns the name of the type.
    pub fn path(self) -> Option<TypePath<'a>> {
        child(self.0)
    }

    /// Returns the type arguments in order.
    pub fn args(self) -> impl Iterator<Item = Type<'a>> {
        self.0
            .children()
            .find(|node| node.kind() == NodeKind::TypeArgList)
            .into_iter()
            .flat_map(children)
    }
}

node! {
    /// `Fn(types) -> Type`.
    FnType = FnType
}

impl<'a> FnType<'a> {
    /// Returns the parameter types in order.
    pub fn params(self) -> impl Iterator<Item = Type<'a>> {
        self.0
            .children_with_tokens()
            .take_while(|element| {
                !matches!(element, SyntaxElement::Token(t) if t.kind() == TokenKind::Arrow)
            })
            .filter_map(|element| match element {
                SyntaxElement::Node(node) => Type::cast(node),
                SyntaxElement::Token(_) => None,
            })
    }

    /// Returns the return type.
    pub fn return_type(self) -> Option<Type<'a>> {
        child_after(self.0, TokenKind::Arrow, &[])
    }
}

node! {
    /// `Type where predicate && predicate`.
    RefinedType = RefinedType
}

impl<'a> RefinedType<'a> {
    /// Returns the refined type.
    pub fn base(self) -> Option<Type<'a>> {
        child(self.0)
    }

    /// Returns the predicates in order.
    pub fn predicates(self) -> impl Iterator<Item = Predicate<'a>> {
        children(self.0)
    }
}

choice! {
    /// A predicate of a refinement type.
    Predicate {
        /// A range such as `1..=16`.
        Range(RangePredicate),
        /// A named predicate such as `nonEmpty` or `matches(r"...")`.
        Named(NamedPredicate),
    }
}

node! {
    /// A range predicate such as `1..=16`, `..5` or `0..`.
    RangePredicate = RangePredicate
}

impl<'a> RangePredicate<'a> {
    /// Returns the lower bound, when there is one.
    pub fn start(self) -> Option<Expr<'a>> {
        self.0
            .children_with_tokens()
            .take_while(|element| !matches!(element, SyntaxElement::Token(t) if is_range_op(t)))
            .find_map(|element| match element {
                SyntaxElement::Node(node) => Expr::cast(node),
                SyntaxElement::Token(_) => None,
            })
    }

    /// Returns the upper bound, when there is one.
    pub fn end(self) -> Option<Expr<'a>> {
        self.0
            .children_with_tokens()
            .skip_while(|element| !matches!(element, SyntaxElement::Token(t) if is_range_op(t)))
            .find_map(|element| match element {
                SyntaxElement::Node(node) => Expr::cast(node),
                SyntaxElement::Token(_) => None,
            })
    }

    /// Returns whether the range includes its upper bound, as `..=` does.
    pub fn is_inclusive(self) -> bool {
        token(self.0, TokenKind::DotDotEq).is_some()
    }
}

fn is_range_op(token: &SyntaxToken<'_>) -> bool {
    matches!(token.kind(), TokenKind::DotDot | TokenKind::DotDotEq)
}

node! {
    /// A named predicate such as `nonEmpty` or `matches(r"...")`.
    NamedPredicate = NamedPredicate
}

impl<'a> NamedPredicate<'a> {
    /// Returns the segments of the predicate name in order.
    pub fn segments(self) -> impl Iterator<Item = SyntaxToken<'a>> {
        names(self.0)
    }

    /// Returns the extra arguments, when the predicate has parentheses.
    pub fn args(self) -> Option<ArgList<'a>> {
        child(self.0)
    }
}

choice! {
    /// A pattern of a `match` arm.
    Pattern {
        /// `_`.
        Wildcard(WildcardPat),
        /// An integer, string, `true`, `false` or `none`.
        Literal(LiteralPat),
        /// A binder or a nullary variant.
        Name(NamePat),
        /// A variant with field patterns.
        Variant(VariantPat),
        /// Alternatives separated by `|`.
        Or(OrPat),
    }
}

node! {
    /// `_`, which matches anything.
    WildcardPat = WildcardPat
}

node! {
    /// A literal pattern: an integer, possibly negative, a string, `true`,
    /// `false` or `none`.
    LiteralPat = LiteralPat
}

impl<'a> LiteralPat<'a> {
    /// Returns the literal as an expression: a [`Literal`], a [`Str`], or a
    /// [`UnaryExpr`] negating an integer.
    pub fn expr(self) -> Option<Expr<'a>> {
        child(self.0)
    }
}

node! {
    /// A name pattern, optionally qualified. It matches a variant when the
    /// scrutinee's type has one of that name, and binds the value otherwise.
    NamePat = NamePat
}

impl<'a> NamePat<'a> {
    /// Returns the segments of the name in order.
    pub fn segments(self) -> impl Iterator<Item = SyntaxToken<'a>> {
        names(self.0)
    }
}

node! {
    /// A variant pattern with field patterns, such as `check(cmd, ..)`.
    VariantPat = VariantPat
}

impl<'a> VariantPat<'a> {
    /// Returns the segments of the variant name in order.
    pub fn segments(self) -> impl Iterator<Item = SyntaxToken<'a>> {
        names(self.0)
    }

    /// Returns the field patterns in order.
    pub fn fields(self) -> impl Iterator<Item = FieldPat<'a>> {
        children(self.0)
    }

    /// Returns whether the pattern ends with `..`, which ignores the fields
    /// it does not mention.
    pub fn has_rest(self) -> bool {
        token(self.0, TokenKind::DotDot).is_some()
    }
}

node! {
    /// `field` or `field = pattern` inside a variant pattern.
    FieldPat = FieldPat
}

impl<'a> FieldPat<'a> {
    /// Returns the name of the payload field.
    pub fn name(self) -> Option<SyntaxToken<'a>> {
        names(self.0).next()
    }

    /// Returns the nested pattern. Without one, the field is bound to a
    /// variable of the same name.
    pub fn pattern(self) -> Option<Pattern<'a>> {
        child(self.0)
    }
}

node! {
    /// Alternatives separated by `|`.
    OrPat = OrPat
}

impl<'a> OrPat<'a> {
    /// Returns the alternatives in order.
    pub fn alternatives(self) -> impl Iterator<Item = Pattern<'a>> {
        children(self.0)
    }
}

#[cfg(test)]
#[path = "ast_tests.rs"]
mod tests;
