//! What a node of a checked program stands for, for tools such as an
//! editor: the type of an expression, the declaration a name resolves to,
//! and the doc comment of that declaration.

use crate::ast;
use crate::check::decls::{AliasDef, GlobalKind, LetState, TypeItem};
use crate::check::model::{
    Callee, Fact, FieldRef, LetFact, LocalId, Meaning, PatternFact, Target, Unit,
};
use crate::check::types::{AliasId, GlobalId, HostId, StructId, SumId, SymbolId, TypeId};
use crate::span::{SourceSpan, Span};
use crate::syntax::{NodeKind, SyntaxElement, SyntaxNode};

use super::Checked;
use super::load::FileId;

/// What a name or an expression of a checked program stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Description {
    /// The declaration as it would be written, or the type of the value
    /// where no declaration is named: `fn add(a: Int, b: Int) -> Int`,
    /// `let base: Int`, `version: Str where nonEmpty`, `struct Source`,
    /// `type Build`, or `Int`.
    pub detail: String,
    /// The doc comment of the declaration, without the `##` markers.
    pub doc: Option<String>,
    /// The declared name, for a name that resolves to a declaration. An
    /// `import` or an `include` resolves to a file, and its span is empty
    /// and starts at the first byte of that file.
    pub definition: Option<SourceSpan>,
}

impl Checked {
    /// Returns the syntax tree of `file`.
    ///
    /// [`SyntaxNode::cover`] finds the node at a byte offset of it, and
    /// [`Checked::describe`] says what a node stands for.
    pub fn syntax(&self, file: FileId) -> Option<SyntaxNode<'_>> {
        self.program
            .files
            .get(file.index())
            .map(|file| file.parsed.tree.root())
    }

    /// Returns what `node` stands for: the declaration it names, with its
    /// doc comment and where it is declared, or else its type.
    ///
    /// The node comes from [`Checked::syntax`]. When the node itself has no
    /// meaning, the nearest ancestor that has one is described, so the dot
    /// of a field access describes that access. A declaration describes
    /// what it declares, as a use of its name does, so the name of a
    /// struct, field, type, variant or function shows its declaration and
    /// doc comment. A file that does not parse is described as far as the
    /// parser recovered it, and the search for an ancestor stops at the
    /// text the parser skipped, which describes nothing.
    ///
    /// A part file included in several places is described as at its first
    /// include.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec, analyze};
    ///
    /// let source = "struct Root {\n  ## Where it comes from.\n  url: Str = \"\"\n}\n\
    ///               let same = Root { url = \"u\" }\n";
    /// let loader = MemoryLoader::new().with_file("app/main.stav", source);
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let analyzed = analyze(&Host::new(loader), &root);
    /// let file = analyzed.files().next().unwrap().0;
    /// let entry = source.find("url = \"u\"").unwrap();
    /// let node = analyzed.syntax(file).unwrap().cover(entry).unwrap();
    /// let found = analyzed.describe(node).unwrap();
    /// assert_eq!(found.detail, "url: Str");
    /// assert_eq!(found.doc.as_deref(), Some("Where it comes from."));
    /// assert_eq!(found.definition.unwrap().span.start, 42);
    /// ```
    pub fn describe(&self, node: SyntaxNode<'_>) -> Option<Description> {
        let file = self
            .program
            .files
            .iter()
            .enumerate()
            .find(|(_, file)| node.belongs_to(&file.parsed.tree))
            .map(|(index, _)| FileId::new(index))?;
        node.ancestors()
            .take_while(|node| node.kind() != NodeKind::Error)
            .find_map(|node| self.describe_node(file, node))
    }

    fn describe_node(&self, file: FileId, node: SyntaxNode<'_>) -> Option<Description> {
        let index = node.index();
        let link = match node.kind() {
            NodeKind::Import | NodeKind::Include => Some(node),
            // The path of an import or an include names the file.
            NodeKind::Str => node
                .parent()
                .filter(|parent| matches!(parent.kind(), NodeKind::Import | NodeKind::Include)),
            _ => None,
        };
        if let Some(found) = link.and_then(|link| self.describe_link(file, link)) {
            return Some(found);
        }
        if let Some(found) = self.describe_type_name(file, index) {
            return Some(found);
        }
        match self.fact_of(file, index) {
            Some((unit, fact)) => self.describe_fact(unit, &fact),
            None => match node.kind() {
                NodeKind::AttrPath => self.describe_attr_path(file, index),
                NodeKind::MapEntry => self.describe_entry(file, node),
                NodeKind::Name => self.describe_qualifier(file, node),
                NodeKind::Struct
                | NodeKind::Field
                | NodeKind::TypeDecl
                | NodeKind::Variant
                | NodeKind::FnDecl => self.describe_declaration(file, node),
                _ => None,
            },
        }
    }

    /// Returns the first fact the checker gave the node `index` of `file`.
    pub(super) fn fact_of(&self, file: FileId, index: usize) -> Option<(&Unit, Fact)> {
        self.units
            .iter()
            .filter(|unit| unit.file == file)
            .find_map(|unit| match unit.facts.get(index) {
                Some(fact) if !matches!(fact, Fact::None) => Some((unit, fact.clone())),
                _ => None,
            })
    }

    fn written(&self, file: FileId, ty: TypeId, span: Span) -> String {
        self.source(file)
            .and_then(|source| source.get(span.range()))
            .filter(|text| !text.is_empty())
            .map_or_else(|| self.types.render(ty), str::to_owned)
    }

    fn ty_only(&self, ty: TypeId) -> Description {
        Description {
            detail: self.types.render(ty),
            doc: None,
            definition: None,
        }
    }

    fn declared(
        &self,
        keyword: &str,
        name: &str,
        doc: &Option<String>,
        file: FileId,
        span: Span,
    ) -> Description {
        Description {
            detail: format!("{keyword} {name}"),
            doc: doc.clone(),
            definition: Some(SourceSpan { file, span }),
        }
    }

    /// Describes a struct, a sum type, an alias, a symbol type or an
    /// opaque type named by the type path at `index`.
    fn describe_type_name(&self, file: FileId, index: usize) -> Option<Description> {
        let item = self
            .type_refs
            .iter()
            .find(|(f, i, _)| *f == file && *i == index)
            .map(|(_, _, item)| *item)?;
        self.describe_type_item(item)
    }

    /// Describes a struct, a sum type, an alias, a symbol type or an
    /// opaque type.
    pub(super) fn describe_type_item(&self, item: TypeItem) -> Option<Description> {
        match item {
            TypeItem::Struct(s) => {
                let def = self.types.structure(s);
                Some(self.declared("struct", &def.name, &def.doc, def.file, def.span))
            }
            TypeItem::Sum(s) => {
                let def = self.types.sum(s);
                Some(self.declared("type", &def.name, &def.doc, def.file, def.span))
            }
            TypeItem::Alias(a) => {
                let alias: &AliasDef = &self.aliases[a.index()];
                let ty = alias.ty.map(|ty| format!(" = {}", self.types.render(ty)));
                Some(Description {
                    detail: format!("type {}{}", alias.name, ty.unwrap_or_default()),
                    doc: alias.doc.clone(),
                    definition: Some(SourceSpan {
                        file: alias.file,
                        span: alias.span,
                    }),
                })
            }
            TypeItem::Symbol(s) => Some(self.describe_symbol(s)),
            TypeItem::Opaque(o) => {
                let def = &self.types.opaques[o.index()];
                Some(Description {
                    detail: format!("opaque {}", def.name),
                    doc: def.doc.clone(),
                    definition: def
                        .file
                        .zip(def.span)
                        .map(|(file, span)| SourceSpan { file, span }),
                })
            }
        }
    }

    /// Describes the struct, field, type, variant or function that the
    /// declaration `node` of `file` declares, as a use of its name would.
    fn describe_declaration(&self, file: FileId, node: SyntaxNode<'_>) -> Option<Description> {
        let within = |outer: SyntaxNode<'_>, span: Span| {
            let outer = outer.span();
            outer.start <= span.start && span.end <= outer.end
        };
        let structure = |node: SyntaxNode<'_>| {
            self.types
                .structs
                .iter()
                .position(|def| def.file == file && def.decl.is_none() && within(node, def.span))
                .map(StructId::new)
        };
        let sum = |node: SyntaxNode<'_>| {
            self.types
                .sums
                .iter()
                .position(|def| {
                    !def.builtin
                        && def.file == file
                        && def.decl.is_none()
                        && def.node == node.index()
                })
                .map(SumId::new)
        };
        match node.kind() {
            NodeKind::Struct => self.describe_type_item(TypeItem::Struct(structure(node)?)),
            NodeKind::Field => {
                let owner = structure(node.parent()?)?;
                let index = self
                    .types
                    .structure(owner)
                    .fields
                    .iter()
                    .position(|field| within(node, field.span))?;
                self.describe_field(owner, index)
            }
            NodeKind::TypeDecl => match sum(node) {
                Some(sum) => self.describe_type_item(TypeItem::Sum(sum)),
                None => self
                    .aliases
                    .iter()
                    .position(|alias| alias.file == file && within(node, alias.span))
                    .and_then(|alias| {
                        self.describe_type_item(TypeItem::Alias(AliasId::new(alias)))
                    }),
            },
            NodeKind::Variant => {
                let owner = node.ancestors().find_map(sum)?;
                let variant = self
                    .types
                    .sum(owner)
                    .variants
                    .iter()
                    .position(|variant| within(node, variant.span))?;
                self.describe_variant(owner, variant)
            }
            NodeKind::FnDecl => self
                .globals
                .iter()
                .position(|global| global.file == file && global.node == node.index())
                .and_then(|global| self.describe_global(GlobalId::new(global))),
            _ => None,
        }
    }

    /// Returns the symbol type `symbol` names.
    fn describe_symbol(&self, symbol: SymbolId) -> Description {
        Description {
            detail: format!("symbol {}", self.types.symbols[symbol.index()].name),
            doc: None,
            definition: None,
        }
    }

    /// Describes an `import` or an `include` statement, which names a file.
    fn describe_link(&self, file: FileId, node: SyntaxNode<'_>) -> Option<Description> {
        let file = self.program.file(file);
        let start = |file: &FileId| SourceSpan {
            file: *file,
            span: Span { start: 0, end: 0 },
        };
        if node.kind() == NodeKind::Import {
            return file
                .imports
                .iter()
                .find(|link| node.span().range().contains(&link.alias_span.start))
                .map(|link| self.describe_import(link));
        }
        file.includes.get(&node.index()).map(|target| Description {
            detail: "part file".to_owned(),
            doc: None,
            definition: Some(start(target)),
        })
    }

    /// Describes the field the attribute path at `index` ends at, as the
    /// checker resolved it.
    fn describe_attr_path(&self, file: FileId, index: usize) -> Option<Description> {
        let found = self
            .field_refs
            .iter()
            .find(|(f, i, _)| *f == file && *i == index)
            .map(|(_, _, found)| *found)?;
        match found {
            FieldRef::Struct(structure, index) => self.describe_field(structure, index),
            FieldRef::Payload {
                sum,
                variant,
                index,
            } => {
                let def = self.types.sum(sum);
                let variant = def.variants.get(variant)?;
                let field = variant.fields.as_ref()?.get(index)?;
                Some(self.declared_field(
                    def.file,
                    (&field.name, field.span, field.ty, field.ty_span),
                    &None,
                    def.decl.is_some(),
                ))
            }
        }
    }

    /// Describes the field an entry of a struct literal sets, from the
    /// type of the literal the entry is written in.
    fn describe_entry(&self, file: FileId, node: SyntaxNode<'_>) -> Option<Description> {
        let key = node
            .children_with_tokens()
            .find_map(|element| match element {
                SyntaxElement::Token(token) => Some(token.text()),
                SyntaxElement::Node(_) => None,
            })?;
        let literal = node
            .ancestors()
            .skip(1)
            .find_map(|parent| self.fact_of(file, parent.index()))?;
        let Fact::Expr(expr) = &literal.1 else {
            return None;
        };
        let inner = self.types.unwrap_option(expr.ty).unwrap_or(expr.ty);
        let structure = self.types.as_struct(inner)?;
        let (index, _) = self.types.structure(structure).field(key)?;
        self.describe_field(structure, index)
    }

    /// Describes the module a qualifier names, as the `lib` of `lib.add`.
    fn describe_qualifier(&self, file: FileId, node: SyntaxNode<'_>) -> Option<Description> {
        let receives = |parent: SyntaxNode<'_>| {
            parent.kind() == NodeKind::FieldExpr
                && parent
                    .children()
                    .next()
                    .is_some_and(|child| child.index() == node.index())
        };
        if !node.parent().is_some_and(receives) {
            return None;
        }
        let alias = node.text();
        let link = self
            .program
            .file(file)
            .imports
            .iter()
            .find(|link| link.alias == alias)?;
        Some(self.describe_import(link))
    }

    /// Describes an imported module.
    fn describe_import(&self, link: &super::load::ImportLink) -> Description {
        Description {
            detail: format!("module {}", link.alias),
            doc: None,
            definition: link.target.map(|target| SourceSpan {
                file: target,
                span: Span { start: 0, end: 0 },
            }),
        }
    }

    fn describe_fact(&self, unit: &Unit, fact: &Fact) -> Option<Description> {
        match fact {
            Fact::Expr(expr) => self.describe_meaning(unit, &expr.meaning, expr.ty),
            Fact::Attr(attr) => Some(self.ty_only(attr.ty)),
            Fact::Block(block) => self.describe_target(&block.target),
            Fact::Let(LetFact::Local(local)) | Fact::Pattern(PatternFact::Binder(local)) => {
                self.describe_local(unit, *local)
            }
            Fact::Let(LetFact::Global(global)) => self.describe_global(*global),
            _ => None,
        }
    }

    fn describe_target(&self, target: &Target) -> Option<Description> {
        match target {
            Target::Struct(s) => {
                let def = self.types.structure(*s);
                Some(self.declared("struct", &def.name, &def.doc, def.file, def.span))
            }
            Target::Variant { sum, variant } => self.describe_variant(*sum, *variant),
            Target::Map { key, value } => Some(Description {
                detail: format!(
                    "Map<{}, {}>",
                    self.types.render(*key),
                    self.types.render(*value)
                ),
                doc: None,
                definition: None,
            }),
        }
    }

    fn describe_meaning(&self, unit: &Unit, meaning: &Meaning, ty: TypeId) -> Option<Description> {
        match meaning {
            Meaning::Local(local) => self.describe_local(unit, *local),
            Meaning::Global(g) | Meaning::FnName(g) => self.describe_global(*g),
            Meaning::Host(h) => Some(self.describe_host(*h)),
            Meaning::Variant { sum, variant } => self.describe_variant(*sum, *variant),
            Meaning::Symbol(symbol) => Some(self.describe_symbol(*symbol)),
            Meaning::RefLabel(s) | Meaning::Struct(s) => {
                let def = self.types.structure(*s);
                Some(self.declared("struct", &def.name, &def.doc, def.file, def.span))
            }
            Meaning::Field {
                index, structure, ..
            } => self.describe_field(*structure, *index),
            Meaning::SelfField(read) => self.describe_field(read.structure, read.field),
            Meaning::Call(call) => match &call.callee {
                Callee::Global(g) => self.describe_global(*g),
                Callee::Variant { sum, variant } => self.describe_variant(*sum, *variant),
                Callee::Constructor(symbol) => Some(self.describe_symbol(*symbol)),
                _ => Some(self.ty_only(call.ret)),
            },
            _ => Some(self.ty_only(ty)),
        }
    }

    /// Describes a host function.
    pub(super) fn describe_host(&self, host: HostId) -> Description {
        let f = self.host_fns.function(host);
        let params = f
            .params
            .iter()
            .map(|t| self.types.render(*t))
            .collect::<Vec<_>>()
            .join(", ");
        Description {
            detail: format!("fn {}({params}) -> {}", f.name, self.types.render(f.result)),
            doc: f.doc.clone(),
            definition: f.definition,
        }
    }

    /// Describes a local binding.
    pub(super) fn describe_local(&self, unit: &Unit, local: LocalId) -> Option<Description> {
        let def = unit.locals.get(local.index())?;
        Some(Description {
            detail: format!("{}: {}", def.name, self.types.render(def.ty)),
            doc: None,
            definition: Some(SourceSpan {
                file: unit.file,
                span: def.span,
            }),
        })
    }

    /// Describes a struct field.
    pub(super) fn describe_field(&self, structure: StructId, index: usize) -> Option<Description> {
        let def = self.types.structure(structure);
        let field = def.fields.get(index)?;
        Some(self.declared_field(
            def.file,
            (&field.name, field.span, field.ty, field.ty_span),
            &field.doc,
            def.decl.is_some(),
        ))
    }

    /// Returns the description of the declared field `(name, span, type,
    /// type span)` of `file`. Its type is quoted from the source,
    /// refinements included, unless the declaration is an instantiation of
    /// a generic one, whose text still names the type parameters: that
    /// type is rendered.
    pub(super) fn declared_field(
        &self,
        file: FileId,
        field: (&str, Span, TypeId, Span),
        doc: &Option<String>,
        instantiated: bool,
    ) -> Description {
        let (name, span, ty, ty_span) = field;
        let ty = match instantiated {
            true => self.types.render(ty),
            false => self.written(file, ty, ty_span),
        };
        Description {
            detail: format!("{name}: {ty}"),
            doc: doc.clone(),
            definition: Some(SourceSpan { file, span }),
        }
    }

    pub(super) fn describe_variant(&self, sum: SumId, variant: usize) -> Option<Description> {
        let def = self.types.sum(sum);
        let variant = def.variants.get(variant)?;
        let payload = variant.fields.as_ref().map(|fields| {
            fields
                .iter()
                .map(|f| {
                    self.declared_field(
                        def.file,
                        (&f.name, f.span, f.ty, f.ty_span),
                        &None,
                        def.decl.is_some(),
                    )
                    .detail
                })
                .collect::<Vec<_>>()
                .join(", ")
        });
        Some(Description {
            detail: match payload {
                Some(payload) => format!("{}({payload})", variant.name),
                None => variant.name.clone(),
            },
            doc: variant.doc.clone(),
            definition: (variant.span.start != variant.span.end).then_some(SourceSpan {
                file: def.file,
                span: variant.span,
            }),
        })
    }

    pub(crate) fn describe_global(&self, global: GlobalId) -> Option<Description> {
        let def = self.globals.get(global.index())?;
        let node = self.program.file(def.file).parsed.tree.node(def.node)?;
        let render = |ty: TypeId| self.types.render(ty);
        let detail = match &def.kind {
            GlobalKind::Fn(sig) => format!(
                "fn {}({}) -> {}",
                def.name,
                sig.params
                    .iter()
                    .map(|p| format!("{}: {}", p.name, self.written(def.file, p.ty, p.ty_span)))
                    .collect::<Vec<_>>()
                    .join(", "),
                render(sig.ret)
            ),
            GlobalKind::Let(state) => match &state.state {
                LetState::Done { ty, .. } => format!("let {}: {}", def.name, render(*ty)),
                _ => format!("let {}", def.name),
            },
        };
        Some(Description {
            detail,
            doc: ast::doc_comment(node),
            definition: Some(SourceSpan {
                file: def.file,
                span: def.span,
            }),
        })
    }
}
