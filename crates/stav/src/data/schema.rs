//! What a data document may hold, prepared from a checked program.
//!
//! A schema owns everything that the reader needs: names as a document spells
//! them, the types they lead to, compiled refinements and the text of the
//! defaults. Preparing one evaluates nothing. It refuses every declaration
//! that only an evaluation can judge, with `E0808` at the declaration.

use std::collections::HashMap;

use super::read;
use crate::check::decls::{GlobalKind, TypeItem};
use crate::check::types::{
    FieldDef, Number, ParamDef, Predicate, StructId, SumId, Type, TypeId, range_text,
};
use crate::check::{Checked, FileId};
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic};
use crate::edition::Edition;
use crate::regular_expression::{Charge, Pattern};
use crate::render::stav::{directive, field_key, takes_exact};
use crate::span::{SourceSpan, Span};
use crate::token::TokenKind;

#[derive(Debug)]
pub(super) struct Schema {
    pub(super) edition: Edition,
    /// The text that every document starts with, empty for the first edition.
    pub(super) directive: String,
    /// The types of the schema. Each comes after the types it holds, and the
    /// root is the last.
    pub(super) nodes: Vec<Node>,
    /// The most rules that one value is checked against.
    pub(super) rules: u64,
    /// What compiling all patterns costs.
    pub(super) patterns: Charge,
    /// The largest width of a pattern.
    pub(super) width: u64,
}

/// How large a value is, or a bound of it.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Extent {
    /// The number of values, with the ones inside it.
    pub(super) parts: u64,
    /// The bytes of its text, and of the names of its types and fields.
    pub(super) text: u64,
    /// How deeply it nests.
    pub(super) depth: u64,
}

impl Extent {
    /// Returns the extent of two values beside each other.
    pub(super) fn and(self, other: Self) -> Self {
        Self {
            parts: self.parts.saturating_add(other.parts),
            text: self.text.saturating_add(other.text),
            depth: self.depth.max(other.depth),
        }
    }

    /// Returns the extent of a value when each part of it brings `added`.
    fn with(self, added: Self) -> Self {
        let text = self.parts.saturating_mul(added.text);
        Self {
            parts: self.parts.saturating_mul(added.parts.saturating_add(1)),
            text: self.text.saturating_add(text),
            depth: self.depth.saturating_add(added.depth),
        }
    }

    fn max(self, other: Self) -> Self {
        Self {
            parts: self.parts.max(other.parts),
            text: self.text.max(other.text),
            depth: self.depth.max(other.depth),
        }
    }
}

/// A type, without the names of its aliases.
#[derive(Debug)]
pub(super) struct Node {
    /// Whether the value may be `none`, which no rule applies to.
    pub(super) optional: bool,
    pub(super) rules: Vec<Rule>,
    pub(super) kind: Kind,
    /// A bound of what one value of the type, or inside it, has beside the
    /// parts that a text gives it: the names of its type and fields, and the
    /// defaults of all fields.
    pub(super) added: Extent,
}

/// The shape of a type. Other types are named by their index in
/// [`Schema::nodes`].
#[derive(Debug)]
pub(super) enum Kind {
    Bool,
    Int,
    Float,
    Str,
    Bytes,
    List(usize),
    Set(usize),
    /// A map, whose keys are strings, or the variants of the type at the
    /// first index.
    Map(Option<usize>, usize),
    Struct(Vec<Field>),
    Sum(Vec<Variant>),
}

/// A predicate of a refinement.
#[derive(Debug)]
pub(super) enum Rule {
    /// A range of a number, or of the length of any other value.
    Range {
        start: Option<Number>,
        end: Option<Number>,
        inclusive: bool,
    },
    NotEmpty,
    Matches(Pattern),
}

impl Rule {
    /// Returns what is wrong with a number, or with a value of that length.
    pub(super) fn refuse(&self, number: Number, measured: &str) -> Option<String> {
        match self {
            Self::Range {
                start,
                end,
                inclusive,
            } => number.is_outside(*start, *end, *inclusive).then(|| {
                let range = range_text(*start, *end, *inclusive);
                format!("{measured}{number} is not in {range}")
            }),
            Self::NotEmpty => (number == Number::Int(0)).then(|| "the value is empty".to_owned()),
            Self::Matches(_) => None,
        }
    }

    fn pattern(&self) -> Option<&Pattern> {
        match self {
            Self::Matches(pattern) => Some(pattern),
            _ => None,
        }
    }
}

/// A field of a struct or a payload field of a variant.
#[derive(Debug)]
pub(super) struct Field {
    pub(super) name: Box<str>,
    /// The name as a document writes it, or `None` where the edition has no
    /// way to write it.
    pub(super) written: Option<Box<str>>,
    /// The name in the result, or `None` for a hidden field.
    pub(super) key: Option<Box<str>>,
    pub(super) node: usize,
    pub(super) omitted: Omitted,
    /// Whether a document writes the value inside `exact(...)`.
    pub(super) exact: bool,
}

/// What stands for a field that a document omits.
#[derive(Debug)]
pub(super) enum Omitted {
    Required,
    None,
    /// The text of the declared default. It is read again wherever it is
    /// needed, so that it follows the rules of the document.
    Default(Box<str>, Extent),
}

/// A variant of a sum type.
#[derive(Debug)]
pub(super) struct Variant {
    pub(super) name: Box<str>,
    /// Whether the edition has no way to write the variant.
    pub(super) unwritable: bool,
    /// The type name that a document writes before the name, for a variant
    /// that is the whole value of a root field.
    pub(super) attribute_type: Option<Box<str>>,
    /// The type name that a document writes before the name anywhere else.
    pub(super) nested_type: Option<Box<str>>,
    pub(super) params: Option<Vec<Field>>,
}

/// A declaration that the reader does not support.
struct Unsupported {
    at: Option<SourceSpan>,
    message: String,
    help: &'static str,
}

type Prepare<T> = Result<T, Unsupported>;

fn refuse<T>(
    at: impl Into<Option<SourceSpan>>,
    message: impl Into<String>,
    help: &'static str,
) -> Prepare<T> {
    Err(Unsupported {
        at: at.into(),
        message: message.into(),
        help,
    })
}

impl Schema {
    /// Prepares the root of `checked` for documents of `edition`. The program
    /// has no errors, and accepts the edition.
    pub(super) fn new(checked: &Checked, edition: Edition) -> Result<Self, Diagnostics> {
        let mut builder = Builder {
            checked,
            edition,
            nodes: Vec::new(),
            known: HashMap::new(),
        };
        builder.program().map_err(|refused| {
            let span = refused.at.map_or(Span { start: 0, end: 0 }, |at| at.span);
            checked.diagnostics([FileDiagnostic {
                file: refused.at.map(|at| at.file),
                diagnostic: Diagnostic::error("E0808", span, refused.message)
                    .with_help(refused.help),
            }])
        })?;
        let patterns = || {
            let rules = builder.nodes.iter().flat_map(|n| &n.rules);
            rules.filter_map(Rule::pattern)
        };
        Ok(Self {
            edition,
            directive: directive(edition),
            rules: builder
                .nodes
                .iter()
                .map(|n| n.rules.len() as u64)
                .max()
                .unwrap_or(0),
            patterns: patterns().map(Pattern::charge).fold(
                Charge { steps: 0, bytes: 0 },
                |sum, one| Charge {
                    steps: sum.steps.saturating_add(one.steps),
                    bytes: sum.bytes.saturating_add(one.bytes),
                },
            ),
            width: patterns().map(Pattern::width).max().unwrap_or(0),
            nodes: builder.nodes,
        })
    }
}

struct Builder<'c> {
    checked: &'c Checked,
    edition: Edition,
    nodes: Vec<Node>,
    /// The node of every type that was visited, or `None` while the types
    /// inside it are.
    known: HashMap<TypeId, Option<usize>>,
}

impl Builder<'_> {
    fn program(&mut self) -> Prepare<()> {
        let checked = self.checked;
        let (Some(id), Some(ty)) = (checked.root, checked.root_ty) else {
            return refuse(
                None,
                "a data reader needs a root struct, and this program has none",
                "name the root struct in the `RootSpec`",
            );
        };
        if !checked.program.implicit_parts.is_empty() {
            return refuse(
                None,
                "a data reader cannot apply the implicit parts of the host",
                "check the schema with a host that has no implicit parts",
            );
        }
        if !checked.spec.opaque.is_empty() {
            return refuse(
                None,
                "a data reader does not support opaque fields",
                "check the schema with a `RootSpec` that marks no field opaque",
            );
        }
        let at = self.structure_span(id);
        if !checked.prelude_declares_root(id) {
            return refuse(
                at,
                format!(
                    "the root `{}` is not declared in the prelude",
                    checked.root_name(id)
                ),
                "declare the root in the prelude",
            );
        }
        self.lets()?;
        self.node(ty, at)?;
        self.root_fields(id);
        Ok(())
    }

    fn structure_span(&self, id: StructId) -> SourceSpan {
        let def = self.checked.types.structure(id);
        SourceSpan {
            file: def.file,
            span: def.span,
        }
    }

    /// Refuses a top-level `let` in the prelude, which cannot import modules.
    /// An evaluation runs each one, even when nothing reads it.
    fn lets(&self) -> Prepare<()> {
        let prelude = &self.checked.program.prelude;
        let mut globals = self.checked.globals.iter();
        match globals.find(|g| matches!(g.kind, GlobalKind::Let(_)) && prelude.contains(&g.file)) {
            Some(global) => refuse(
                SourceSpan {
                    file: global.file,
                    span: global.span,
                },
                format!(
                    "a data reader does not evaluate the top-level `let` of `{}`",
                    global.name
                ),
                "write the value where it is used, or move the `let` out of the schema",
            ),
            None => Ok(()),
        }
    }

    /// Marks the root fields that a document writes with `exact(...)`.
    fn root_fields(&mut self, id: StructId) {
        let types = &self.checked.types;
        let Some(Kind::Struct(fields)) = self.nodes.last_mut().map(|node| &mut node.kind) else {
            return;
        };
        for (field, def) in fields.iter_mut().zip(&types.structure(id).fields) {
            let ty = types
                .unwrap_option(def.ty)
                .unwrap_or_else(|| types.peel(def.ty));
            field.exact = takes_exact(types, types.get(ty));
        }
    }

    /// Returns the node of the type `ty`, which the declaration at `at` uses.
    fn node(&mut self, ty: TypeId, at: SourceSpan) -> Prepare<usize> {
        match self.known.get(&ty) {
            Some(Some(node)) => return Ok(*node),
            Some(None) => {
                return refuse(
                    at,
                    "a data reader does not support a type that contains itself",
                    "limit the nesting with a type for each level",
                );
            }
            None => {}
        }
        self.known.insert(ty, None);
        let node = crate::eval::grow(|| self.new_node(ty, at))?;
        self.nodes.push(node);
        let index = self.nodes.len() - 1;
        self.known.insert(ty, Some(index));
        Ok(index)
    }

    fn new_node(&mut self, declared: TypeId, at: SourceSpan) -> Prepare<Node> {
        let types = &self.checked.types;
        let mut ty = declared;
        let mut optional = false;
        let mut refinements = Vec::new();
        let base = loop {
            match types.get(ty) {
                Type::Refined(inner, id) => {
                    refinements.push(*id);
                    ty = *inner;
                }
                Type::Option(_) if optional => {
                    return refuse(
                        at,
                        "a data reader does not support an `Option` directly inside an `Option`",
                        "use one `Option`, or a sum type that tells the cases apart",
                    );
                }
                Type::Option(inner) => {
                    optional = true;
                    ty = *inner;
                }
                base => break base,
            }
        };
        let mut names = 0;
        let kind = match base {
            Type::Bool => Kind::Bool,
            Type::Int => Kind::Int,
            Type::Float => Kind::Float,
            Type::Str => Kind::Str,
            Type::Bytes => Kind::Bytes,
            Type::List(item) => Kind::List(self.node(*item, at)?),
            Type::Set(item) => Kind::Set(self.set_item(*item, at)?),
            Type::Map(key, value) => Kind::Map(self.map_key(*key, at)?, self.node(*value, at)?),
            Type::Struct(id) => {
                names = types.struct_text(*id);
                Kind::Struct(self.structure(*id)?)
            }
            Type::Sum(id) => {
                let variants = 0..types.sum(*id).variants.len() as u32;
                names = variants
                    .map(|i| types.variant_text(*id, i))
                    .max()
                    .unwrap_or(0);
                Kind::Sum(self.sum(*id, at)?)
            }
            _ => {
                return refuse(
                    at,
                    format!(
                        "a data reader does not support the type `{}`",
                        types.show(ty)
                    ),
                    "use a type whose values are plain data",
                );
            }
        };
        let mut rules = Vec::new();
        for id in refinements {
            let refinement = &types.refinements[id.index()];
            let at = SourceSpan {
                file: refinement.file,
                span: refinement.span,
            };
            for predicate in &refinement.predicates {
                rules.push(rule(predicate, &kind, at)?);
            }
        }
        Ok(Node {
            optional,
            rules,
            added: self.added(&kind, names),
            kind,
        })
    }

    /// Returns [`Node::added`] for a type of `kind` whose names have `names`
    /// bytes.
    fn added(&self, kind: &Kind, names: u64) -> Extent {
        let fields = |fields: &[Field]| {
            let mut own = Extent {
                text: names,
                ..Extent::default()
            };
            let mut inside = Extent::default();
            for field in fields {
                let added = self.nodes[field.node].added;
                inside = inside.max(added);
                own = own.and(match field.omitted {
                    Omitted::Required => Extent::default(),
                    Omitted::None => Extent {
                        parts: 1,
                        ..Extent::default()
                    },
                    Omitted::Default(_, extent) => extent.with(added),
                });
            }
            own.max(inside)
        };
        match kind {
            Kind::List(node) | Kind::Set(node) | Kind::Map(None, node) => self.nodes[*node].added,
            Kind::Map(Some(keys), node) => self.nodes[*keys].added.max(self.nodes[*node].added),
            Kind::Struct(all) => fields(all),
            Kind::Sum(variants) => {
                let payloads = variants.iter().map(|v| v.params.as_deref().unwrap_or(&[]));
                payloads.map(fields).fold(Extent::default(), Extent::max)
            }
            _ => Extent::default(),
        }
    }

    fn set_item(&mut self, item: TypeId, at: SourceSpan) -> Prepare<usize> {
        let node = self.node(item, at)?;
        let Node { optional, kind, .. } = &self.nodes[node];
        let ordered = matches!(kind, Kind::Bool | Kind::Int | Kind::Str) || is_nullary(kind);
        match ordered && !optional {
            true => Ok(node),
            false => refuse(
                at,
                "a data reader does not support a set of this type",
                "use a set of strings, integers, booleans or variants without payload",
            ),
        }
    }

    fn map_key(&mut self, key: TypeId, at: SourceSpan) -> Prepare<Option<usize>> {
        let types = &self.checked.types;
        if matches!(types.get(key), Type::Refined(..)) {
            return refuse(
                at,
                "a data reader does not support a refinement of the keys of a map",
                "move the refinement into the values, or remove it",
            );
        }
        let node = self.node(key, at)?;
        let Node { optional, kind, .. } = &self.nodes[node];
        match kind {
            Kind::Str if !optional => Ok(None),
            kind if is_nullary(kind) && !optional => Ok(Some(node)),
            _ => refuse(
                at,
                "a data reader does not support a map with keys of this type",
                "use strings or variants without payload as keys",
            ),
        }
    }

    fn structure(&mut self, id: StructId) -> Prepare<Vec<Field>> {
        let def = self.checked.types.structure(id);
        if let Some(check) = def.checks.first() {
            return refuse(
                SourceSpan {
                    file: def.file,
                    span: check.span,
                },
                format!(
                    "a data reader cannot evaluate the `check` of `{}`",
                    def.name.show()
                ),
                "express the condition with a refinement of ranges, `nonEmpty` or `matches`, or check it in the application",
            );
        }
        let field = |field| self.field(def.file, &def.name, field);
        def.fields.iter().map(field).collect()
    }

    fn field(&mut self, file: FileId, owner: &str, def: &FieldDef) -> Prepare<Field> {
        let at = SourceSpan {
            file,
            span: def.span,
        };
        let name = format!("{owner}.{}", def.name);
        let node = self.node(def.ty, at)?;
        let omitted = self.omitted(&name, node, def.default, at)?;
        if def.hidden && def.is_required(&self.checked.types) {
            return refuse(
                at,
                format!(
                    "the hidden field `{name}` has no default, so no data document can be valid"
                ),
                "give the field a default",
            );
        }
        Ok(Field {
            name: def.name.as_str().into(),
            written: Some(field_key(&def.name, self.edition).into()),
            key: def.output_key().map(Into::into),
            node,
            omitted,
            exact: false,
        })
    }

    fn sum(&mut self, id: SumId, at: SourceSpan) -> Prepare<Vec<Variant>> {
        let types = &self.checked.types;
        let def = types.sum(id);
        let declared = types.sum(def.decl.unwrap_or(id));
        // The built-in sum has no declaration to point at.
        let at = |span| match declared.builtin {
            true => at,
            false => SourceSpan {
                file: def.file,
                span,
            },
        };
        let mut variants = Vec::new();
        for variant in &def.variants {
            let written_type = |attribute| {
                if !self.checked.qualifies_variant(variant, attribute) {
                    return Ok(None);
                }
                match self.document_type_name(id) {
                    Some(name) => Ok(Some(name.into())),
                    None => refuse(
                        at(variant.span),
                        format!(
                            "a data document cannot write the variant `{}`, because its name and the name `{}` both mean something else there",
                            variant.name,
                            declared.name.show()
                        ),
                        "rename the declaration that takes the name of the type or of the variant",
                    ),
                }
            };
            let (attribute_type, nested_type) = (written_type(true)?, written_type(false)?);
            let params = match &variant.fields {
                Some(params) => {
                    let param = |param: &ParamDef| self.param(&variant.name, param, at(param.span));
                    Some(params.iter().map(param).collect::<Prepare<_>>()?)
                }
                None => None,
            };
            variants.push(Variant {
                name: variant.name.as_str().into(),
                unwritable: self.is_keyword(&variant.name),
                attribute_type,
                nested_type,
                params,
            });
        }
        Ok(variants)
    }

    fn param(&mut self, variant: &str, def: &ParamDef, at: SourceSpan) -> Prepare<Field> {
        let node = self.node(def.ty, at)?;
        let omitted = self.omitted(&format!("{variant}.{}", def.name), node, def.default, at)?;
        let name: Box<str> = def.name.as_str().into();
        Ok(Field {
            written: (!self.is_keyword(&name)).then(|| name.clone()),
            key: Some(name.clone()),
            name,
            node,
            omitted,
            exact: false,
        })
    }

    fn is_keyword(&self, name: &str) -> bool {
        TokenKind::keyword(name, self.edition).is_some()
    }

    /// Returns the name of the sum type `id` when a document can write it
    /// before the name of a variant.
    fn document_type_name(&self, id: SumId) -> Option<&str> {
        let checked = self.checked;
        let types = &checked.types;
        let declaration = |id: SumId| types.sum(id).decl.unwrap_or(id);
        let name = &*types.sum(declaration(id)).name;
        let found =
            match checked.prelude.types.get(name) {
                Some(TypeItem::Sum(found)) => Some(*found),
                Some(TypeItem::Alias(alias)) => checked.aliases[alias.index()].ty.and_then(|ty| {
                    match types.get(types.peel(ty)) {
                        Type::Sum(found) => Some(*found),
                        _ => None,
                    }
                }),
                None if name == "Result" => Some(types.result_sum),
                _ => None,
            };
        let same = found.is_some_and(|found| declaration(found) == declaration(id));
        (same && !checked.prelude.values.contains_key(name)).then_some(name)
    }

    /// Prepares what stands for the field `name` when a document omits it.
    ///
    /// A default stands in the prelude, where a name means what it means in a
    /// document, so its text can be read as one.
    fn omitted(
        &self,
        name: &str,
        node: usize,
        default: Option<usize>,
        at: SourceSpan,
    ) -> Prepare<Omitted> {
        let Some(default) = default else {
            return Ok(match self.nodes[node].optional {
                true => Omitted::None,
                false => Omitted::Required,
            });
        };
        let tree = &self.checked.program.file(at.file).parsed.tree;
        let text = tree.node(default).map_or("", |expr| expr.text());
        match read::check_default(&self.nodes, node, self.edition, text) {
            Ok(extent) => Ok(Omitted::Default(text.into(), extent)),
            Err(error) => refuse(
                at,
                format!(
                    "a data reader cannot use the default of `{name}`: {}",
                    error.message()
                ),
                "write the default as `render_stav` writes a value, and give the fields it omits a default",
            ),
        }
    }
}

fn is_nullary(kind: &Kind) -> bool {
    matches!(kind, Kind::Sum(variants) if variants.iter().all(|v| v.params.is_none()))
}

/// Prepares one predicate of a refinement of a value of `kind`.
fn rule(predicate: &Predicate, kind: &Kind, at: SourceSpan) -> Prepare<Rule> {
    let number = matches!(kind, Kind::Int | Kind::Float);
    let measured = matches!(
        kind,
        Kind::Str | Kind::List(_) | Kind::Set(_) | Kind::Map(..)
    );
    match predicate {
        Predicate::Range {
            start,
            end,
            inclusive,
            length,
        } if (number && !length) || (measured && *length) => Ok(Rule::Range {
            start: *start,
            end: *end,
            inclusive: *inclusive,
        }),
        Predicate::NonEmpty if measured => Ok(Rule::NotEmpty),
        Predicate::Matches(pattern) if matches!(kind, Kind::Str) => match Pattern::new(pattern) {
            Ok(pattern) => Ok(Rule::Matches(pattern)),
            Err(why) => refuse(
                at,
                format!("the pattern of the refinement is invalid: {why}"),
                "correct the pattern",
            ),
        },
        _ => refuse(
            at,
            "a data reader cannot evaluate this refinement",
            "use ranges, `nonEmpty` and `matches`, or check the condition in the application",
        ),
    }
}
