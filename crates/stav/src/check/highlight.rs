//! What each token of a checked file is, for an editor to color.

use std::collections::{HashMap, HashSet};

use super::Checked;
use super::decls::{BUILTIN_TYPE_NAMES, GlobalKind, TypeItem, UNRESERVED_TYPE_NAMES};
use super::model::{Callee, Fact, LetFact, Meaning, PatternFact, Step, Unit};
use super::types::GlobalId;
use crate::{FileId, NodeKind, Span, SyntaxElement, SyntaxNode, SyntaxToken, TokenKind};

/// A token of a file and what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Highlight {
    /// The bytes of the token.
    pub span: Span,
    /// What the token is.
    pub kind: HighlightKind,
    /// Whether the token is the name a declaration declares.
    pub declaration: bool,
    /// Whether the token names something the language or the host
    /// provides, such as `Int`, `max` or a host function.
    pub builtin: bool,
}

/// What a token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HighlightKind {
    /// A keyword, including `self`, `true`, `false`, `none` and `absent`.
    Keyword,
    /// A `#` comment.
    Comment,
    /// A `##` doc comment.
    DocComment,
    /// A string, byte or path literal, including the tokens of a string.
    String,
    /// An integer or a float.
    Number,
    /// An operator, including `=`, `->` and `|`.
    Operator,
    /// An imported module.
    Module,
    /// A struct.
    Struct,
    /// A sum type.
    Sum,
    /// A type that is neither a struct nor a sum type: a built-in type, an
    /// alias, a symbol type or an opaque type.
    Type,
    /// A variant of a sum type, or a literal of a symbol type.
    Variant,
    /// A function: a top-level `fn`, a built-in or a host function.
    Function,
    /// A parameter of a function or a lambda.
    Parameter,
    /// A `let` binding or another local name.
    Variable,
    /// A field of a struct or of a variant's payload, or a block kind.
    Field,
}

impl Checked {
    /// Returns what each token of `file` is, in source order. Whitespace,
    /// punctuation and names the checker could not resolve are left out.
    ///
    /// Names are classified by what the checker resolved them to, so a
    /// variant, a field and a binding spelled alike are told apart. A file
    /// that does not parse is classified as far as the parser recovered it.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{HighlightKind, Host, ImportRoot, MemoryLoader, RootSpec, analyze};
    ///
    /// let source = "type Level = debug | info\nstruct Root { level: Level = info }\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = analyze(&host, &root);
    /// let file = checked.files().next().unwrap().0;
    /// let kinds: Vec<(&str, HighlightKind)> = checked
    ///     .highlight(file)
    ///     .iter()
    ///     .map(|h| (&source[h.span.range()], h.kind))
    ///     .collect();
    /// assert!(kinds.contains(&("info", HighlightKind::Variant)));
    /// assert!(kinds.contains(&("level", HighlightKind::Field)));
    /// ```
    pub fn highlight(&self, file: FileId) -> Vec<Highlight> {
        let Some(root) = self.syntax(file) else {
            return Vec::new();
        };
        let mut context = Context {
            checked: self,
            file,
            type_refs: self
                .type_refs
                .iter()
                .filter(|(f, _, _)| *f == file)
                .map(|(_, index, item)| (*index, *item))
                .collect(),
            units: self.units.iter().filter(|unit| unit.file == file).collect(),
            sums: self
                .types
                .sums
                .iter()
                .filter(|def| !def.builtin && def.file == file)
                .map(|def| def.node)
                .collect(),
            params: HashSet::new(),
        };
        let mut tokens = Vec::new();
        let mut stack = vec![SyntaxElement::Node(root)];
        while let Some(element) = stack.pop() {
            match element {
                SyntaxElement::Node(node) => {
                    if node.kind() == NodeKind::Param
                        && let Some(name) = words(node).first()
                    {
                        context.params.insert(name.span().start);
                    }
                    let children: Vec<_> = node.children_with_tokens().collect();
                    stack.extend(children.into_iter().rev());
                }
                SyntaxElement::Token(token) => tokens.push(token),
            }
        }
        tokens
            .into_iter()
            .filter_map(|token| context.token(token))
            .collect()
    }
}

struct Context<'a> {
    checked: &'a Checked,
    file: FileId,
    type_refs: HashMap<usize, TypeItem>,
    units: Vec<&'a Unit>,
    /// The node indexes of the sum type declarations of the file.
    sums: HashSet<usize>,
    /// The starts of the names of the parameters of the file.
    params: HashSet<usize>,
}

/// Returns the names written directly in `node`, not in its children.
fn words(node: SyntaxNode<'_>) -> Vec<SyntaxToken<'_>> {
    node.children_with_tokens()
        .filter_map(|element| match element {
            SyntaxElement::Token(t)
                if matches!(t.kind(), TokenKind::Ident | TokenKind::TypeIdent) =>
            {
                Some(t)
            }
            _ => None,
        })
        .collect()
}

/// Returns whether `token` comes after a token of `kind` written directly
/// in its parent.
fn after(token: SyntaxToken<'_>, kind: TokenKind) -> bool {
    token.parent().children_with_tokens().any(|element| {
        matches!(element, SyntaxElement::Token(t)
            if t.kind() == kind && t.span().start < token.span().start)
    })
}

/// What a name is, before it becomes a [`Highlight`].
#[derive(Clone, Copy)]
struct Class {
    kind: HighlightKind,
    builtin: bool,
}

impl Class {
    fn of(kind: HighlightKind) -> Self {
        Self {
            kind,
            builtin: false,
        }
    }

    fn builtin(kind: HighlightKind) -> Self {
        Self {
            kind,
            builtin: true,
        }
    }
}

impl Highlight {
    /// Classifies a token by its spelling alone, without resolving names.
    pub(crate) fn lexical(kind: TokenKind, span: Span) -> Option<Self> {
        let plain = |kind| Highlight {
            span,
            kind,
            declaration: false,
            builtin: false,
        };
        let kind = match kind {
            TokenKind::Comment => HighlightKind::Comment,
            TokenKind::DocComment => HighlightKind::DocComment,
            TokenKind::Int | TokenKind::Float => HighlightKind::Number,
            TokenKind::Bytes
            | TokenKind::Path
            | TokenKind::StrStart
            | TokenKind::MStrStart
            | TokenKind::RawStrStart
            | TokenKind::RawMStrStart
            | TokenKind::StrText
            | TokenKind::StrEscape
            | TokenKind::StrEnd
            | TokenKind::MStrEnd => HighlightKind::String,
            TokenKind::SymWord => HighlightKind::Variant,
            TokenKind::LetKw
            | TokenKind::FnKw
            | TokenKind::StructKw
            | TokenKind::TypeKw
            | TokenKind::MatchKw
            | TokenKind::TryKw
            | TokenKind::IfKw
            | TokenKind::ElseKw
            | TokenKind::ForKw
            | TokenKind::InKw
            | TokenKind::ImportKw
            | TokenKind::IncludeKw
            | TokenKind::AsKw
            | TokenKind::PartKw
            | TokenKind::SelfKw
            | TokenKind::TrueKw
            | TokenKind::FalseKw
            | TokenKind::NoneKw
            | TokenKind::AbsentKw
            | TokenKind::WhereKw
            | TokenKind::BlockKw => HighlightKind::Keyword,
            TokenKind::Eq
            | TokenKind::QuestionDot
            | TokenKind::QuestionQuestion
            | TokenKind::Arrow
            | TokenKind::FatArrow
            | TokenKind::DotDot
            | TokenKind::DotDotEq
            | TokenKind::Pipe
            | TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Star
            | TokenKind::Slash
            | TokenKind::Percent
            | TokenKind::PlusPlus
            | TokenKind::EqEq
            | TokenKind::NotEq
            | TokenKind::Lt
            | TokenKind::LtEq
            | TokenKind::Gt
            | TokenKind::GtEq
            | TokenKind::AndAnd
            | TokenKind::OrOr
            | TokenKind::Bang => HighlightKind::Operator,
            _ => return None,
        };
        Some(plain(kind))
    }
}

impl Context<'_> {
    fn token(&self, token: SyntaxToken<'_>) -> Option<Highlight> {
        match token.kind() {
            TokenKind::Ident | TokenKind::TypeIdent => self.name(token),
            kind => Highlight::lexical(kind, token.span()),
        }
    }

    fn name(&self, token: SyntaxToken<'_>) -> Option<Highlight> {
        let parent = token.parent();
        let declared = |kind| Some((Class::of(kind), true));
        let keyword = || Some((Class::of(HighlightKind::Keyword), false));
        let (class, declaration) = match parent.kind() {
            NodeKind::Struct => declared(HighlightKind::Struct)?,
            NodeKind::Field if token.text() == "hidden" && !after(token, TokenKind::Colon) => {
                let named = words(parent)
                    .iter()
                    .filter(|w| !after(**w, TokenKind::Colon))
                    .count();
                match named {
                    2.. if words(parent)
                        .first()
                        .is_some_and(|w| w.span() == token.span()) =>
                    {
                        keyword()?
                    }
                    _ => declared(HighlightKind::Field)?,
                }
            }
            NodeKind::Field => declared(HighlightKind::Field)?,
            NodeKind::TypeDecl => match self.sums.contains(&parent.index()) {
                true => declared(HighlightKind::Sum)?,
                false => declared(HighlightKind::Type)?,
            },
            NodeKind::Variant => declared(HighlightKind::Variant)?,
            NodeKind::FnDecl => declared(HighlightKind::Function)?,
            NodeKind::Param if parent.ancestors().any(|a| a.kind() == NodeKind::Variant) => {
                declared(HighlightKind::Field)?
            }
            NodeKind::Param => declared(HighlightKind::Parameter)?,
            NodeKind::NamePat | NodeKind::VariantPat
                if !words(parent)
                    .last()
                    .is_some_and(|w| w.span() == token.span()) =>
            {
                (self.qualifier(token), false)
            }
            NodeKind::NamePat => self.name_pattern(parent),
            NodeKind::Let | NodeKind::LetExpr | NodeKind::Binding => {
                declared(HighlightKind::Variable)?
            }
            NodeKind::MapComp if after(token, TokenKind::Arrow) => (self.comp_key(parent), false),
            NodeKind::ForStmt | NodeKind::ListComp | NodeKind::MapComp => {
                declared(HighlightKind::Variable)?
            }
            NodeKind::Import => declared(HighlightKind::Module)?,
            NodeKind::TypeParamList => declared(HighlightKind::Type)?,
            NodeKind::StructCheck | NodeKind::WithExpr => keyword()?,
            NodeKind::FnType => (Class::builtin(HighlightKind::Type), false),
            NodeKind::NamedPredicate => (Class::builtin(HighlightKind::Function), false),
            NodeKind::Arg => (Class::of(HighlightKind::Parameter), false),
            NodeKind::AttrPath => (self.attr_step(parent, token), false),
            NodeKind::FieldPat => (Class::of(HighlightKind::Field), false),
            NodeKind::Block => (self.block_word(parent, token), false),
            NodeKind::MapEntry => (self.entry(parent)?, false),
            NodeKind::VariantPat | NodeKind::Symbol => (Class::of(HighlightKind::Variant), false),
            NodeKind::TypePath => (self.type_path(parent, token)?, false),
            NodeKind::Name => (self.use_of(parent)?, false),
            NodeKind::FieldExpr => (self.member(parent)?, false),
            _ => return None,
        };
        Some(Highlight {
            span: token.span(),
            kind: class.kind,
            declaration,
            builtin: class.builtin,
        })
    }

    /// Classifies a word before the last of a qualified pattern: an
    /// imported module or the sum type.
    fn qualifier(&self, token: SyntaxToken<'_>) -> Class {
        match self.is_module(token.text()) {
            true => Class::of(HighlightKind::Module),
            false => Class::of(HighlightKind::Sum),
        }
    }

    fn is_module(&self, alias: &str) -> bool {
        self.checked
            .program
            .file(self.file)
            .imports
            .iter()
            .any(|link| link.alias == alias)
    }

    /// Classifies the key of a map comprehension as the checker read it.
    fn comp_key(&self, comp: SyntaxNode<'_>) -> Class {
        let key = match self.fact(comp) {
            Some((unit, Fact::Expr(expr))) => match &expr.meaning {
                Meaning::MapCompKey { key, .. } => self.meaning(unit, key),
                _ => None,
            },
            _ => None,
        };
        key.unwrap_or(Class::of(HighlightKind::String))
    }

    /// Classifies a word of an attribute path by the step the checker
    /// took there: a field, or a map key.
    fn attr_step(&self, path: SyntaxNode<'_>, token: SyntaxToken<'_>) -> Class {
        let step =
            path.parent()
                .and_then(|attr| self.fact(attr))
                .and_then(|(_, fact)| match fact {
                    Fact::Attr(attr) => {
                        let at = words(path).iter().position(|w| w.span() == token.span())?;
                        attr.steps.get(at)
                    }
                    _ => None,
                });
        match step {
            Some(Step::Key(_)) => Class::of(HighlightKind::String),
            _ => Class::of(HighlightKind::Field),
        }
    }

    fn fact(&self, node: SyntaxNode<'_>) -> Option<(&Unit, &Fact)> {
        self.units
            .iter()
            .find_map(|unit| match unit.facts.get(node.index()) {
                Some(fact) if !matches!(fact, Fact::None) => Some((*unit, fact)),
                _ => None,
            })
    }

    /// Classifies a name of a type path: the module of a qualified path,
    /// or the type it names.
    fn type_path(&self, path: SyntaxNode<'_>, token: SyntaxToken<'_>) -> Option<Class> {
        let last = path
            .children_with_tokens()
            .filter_map(|element| match element {
                SyntaxElement::Token(t)
                    if matches!(t.kind(), TokenKind::Ident | TokenKind::TypeIdent) =>
                {
                    Some(t)
                }
                _ => None,
            })
            .last()?;
        if last.span() != token.span() {
            return Some(Class::of(HighlightKind::Module));
        }
        match self.type_refs.get(&path.index()) {
            Some(TypeItem::Struct(_)) => Some(Class::of(HighlightKind::Struct)),
            Some(TypeItem::Sum(sum)) => Some(match self.checked.types.sum(*sum).builtin {
                true => Class::builtin(HighlightKind::Sum),
                false => Class::of(HighlightKind::Sum),
            }),
            Some(TypeItem::Symbol(_) | TypeItem::Opaque(_)) => {
                Some(Class::builtin(HighlightKind::Type))
            }
            Some(_) => Some(Class::of(HighlightKind::Type)),
            None if BUILTIN_TYPE_NAMES.contains(&token.text())
                || UNRESERVED_TYPE_NAMES.contains(&token.text()) =>
            {
                Some(Class::builtin(HighlightKind::Type))
            }
            None if path
                .parent()
                .is_some_and(|p| p.kind() == NodeKind::StructLit) =>
            {
                Some(Class::of(HighlightKind::Struct))
            }
            None => Some(Class::of(HighlightKind::Type)),
        }
    }

    /// Classifies a name pattern: a variant or a symbol it compares with,
    /// or a new binding.
    fn name_pattern(&self, pattern: SyntaxNode<'_>) -> (Class, bool) {
        match self.fact(pattern) {
            Some((_, Fact::Pattern(PatternFact::Variant { .. } | PatternFact::Literal))) => {
                (Class::of(HighlightKind::Variant), false)
            }
            _ => (Class::of(HighlightKind::Variable), true),
        }
    }

    /// Classifies a word of a block statement: the first is the block
    /// kind, a field, and a later one is the label, which is a variant
    /// where the checker read it as one and a map key otherwise.
    fn block_word(&self, block: SyntaxNode<'_>, token: SyntaxToken<'_>) -> Class {
        if words(block)
            .first()
            .is_some_and(|w| w.span() == token.span())
        {
            return Class::of(HighlightKind::Field);
        }
        match self.fact(block) {
            Some((_, Fact::Block(fact))) if fact.label_variant => Class::of(HighlightKind::Variant),
            _ => Class::of(HighlightKind::String),
        }
    }

    /// Classifies the key of a map entry: a field when the literal is a
    /// struct value, a string key otherwise.
    fn entry(&self, entry: SyntaxNode<'_>) -> Option<Class> {
        let literal = entry
            .ancestors()
            .skip(1)
            .find_map(|parent| self.fact(parent))?;
        let Fact::Expr(expr) = literal.1 else {
            return None;
        };
        let types = &self.checked.types;
        let inner = types.unwrap_option(expr.ty).unwrap_or(expr.ty);
        match types.as_struct(inner) {
            Some(_) => Some(Class::of(HighlightKind::Field)),
            None => Some(Class::of(HighlightKind::String)),
        }
    }

    /// Classifies a name used as an expression.
    fn use_of(&self, name: SyntaxNode<'_>) -> Option<Class> {
        if let Some(class) = self.callee(name) {
            return Some(class);
        }
        if let Some((unit, fact)) = self.fact(name) {
            return match fact {
                Fact::Expr(expr) => self.meaning(unit, &expr.meaning),
                Fact::Pattern(PatternFact::Binder(_)) => Some(Class::of(HighlightKind::Variable)),
                Fact::Let(LetFact::Local(_)) => Some(Class::of(HighlightKind::Variable)),
                Fact::Let(LetFact::Global(global)) => Some(self.global(*global)),
                _ => None,
            };
        }
        self.is_module(name.text())
            .then(|| Class::of(HighlightKind::Module))
    }

    /// Classifies the member of a field access.
    fn member(&self, access: SyntaxNode<'_>) -> Option<Class> {
        if let Some(class) = self.callee(access) {
            return Some(class);
        }
        let (unit, fact) = self.fact(access)?;
        match fact {
            Fact::Expr(expr) => self.meaning(unit, &expr.meaning),
            _ => None,
        }
    }

    /// Classifies `node` by the call it is the callee of, if any.
    fn callee(&self, node: SyntaxNode<'_>) -> Option<Class> {
        let call = node.parent().filter(|p| p.kind() == NodeKind::Call)?;
        if call.children().next().map(|first| first.index()) != Some(node.index()) {
            return None;
        }
        let (_, Fact::Expr(expr)) = self.fact(call)? else {
            return None;
        };
        let Meaning::Call(call) = &expr.meaning else {
            return None;
        };
        Some(match &call.callee {
            Callee::Global(global) => self.global(*global),
            Callee::Builtin(_) | Callee::Host(_) => Class::builtin(HighlightKind::Function),
            Callee::Constructor(_) => Class::builtin(HighlightKind::Function),
            Callee::Variant { .. } => Class::of(HighlightKind::Variant),
            Callee::Value => return None,
        })
    }

    fn meaning(&self, unit: &Unit, meaning: &Meaning) -> Option<Class> {
        Some(match meaning {
            Meaning::Local(local) => {
                let def = unit.locals.get(local.index())?;
                match self.is_parameter(def.span) {
                    true => Class::of(HighlightKind::Parameter),
                    false => Class::of(HighlightKind::Variable),
                }
            }
            Meaning::Global(global) | Meaning::FnName(global) => self.global(*global),
            Meaning::Host(_) => Class::builtin(HighlightKind::Function),
            Meaning::Variant { .. } | Meaning::Symbol(_) => Class::of(HighlightKind::Variant),
            Meaning::RefLabel(_) => Class::of(HighlightKind::String),
            Meaning::Struct(_) => Class::of(HighlightKind::Struct),
            Meaning::Field { .. } | Meaning::SelfField(_) => Class::of(HighlightKind::Field),
            _ => return None,
        })
    }

    fn global(&self, global: GlobalId) -> Class {
        match self.checked.globals.get(global.index()).map(|g| &g.kind) {
            Some(GlobalKind::Fn(_)) => Class::of(HighlightKind::Function),
            _ => Class::of(HighlightKind::Variable),
        }
    }

    /// Returns whether the name bound at `span` of this file is a
    /// parameter of a function or a lambda.
    fn is_parameter(&self, span: Span) -> bool {
        self.params.contains(&span.start)
    }
}
