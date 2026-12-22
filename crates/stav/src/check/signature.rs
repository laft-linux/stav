//! What a call calls and which parameter the argument at a position binds
//! to, for an editor to show while a call is written.

use super::Checked;
use super::decls::GlobalKind;
use super::load::FileId;
use super::model::{Callee, Fact, Meaning, Unit};
use super::types::{ParamDef, Type, TypeId};
use crate::ast::{self, Expr};
use crate::span::Span;
use crate::syntax::{NodeKind, SyntaxElement, SyntaxNode};
use crate::token::TokenKind;

/// The signature of a called function, and the parameter being filled.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SignatureHelp {
    /// The function as it would be declared, such as
    /// `fn add(a: Int, b: Int = 1) -> Int`. A function value has no names,
    /// so its label is its type, such as `Fn(Int, Int) -> Int`.
    pub label: String,
    /// The bytes of `label` that show each parameter, in order.
    pub parameters: Vec<Span>,
    /// The parameter that the argument at the position binds to, as an index
    /// into `parameters`. `None` when it binds to none, such as one argument
    /// too many or a name that no parameter has.
    pub active: Option<usize>,
    /// The doc comment of the declaration, without the `##` markers.
    pub doc: Option<String>,
}

impl Checked {
    /// Returns the signature of the innermost call of `file` whose
    /// parentheses contain the byte `offset`.
    ///
    /// The base of a method call is the first argument, so the first
    /// argument in the parentheses binds to the second parameter. A call
    /// that is still being written has a signature as soon as its opening
    /// parenthesis is there. Returns `None` outside the parentheses of a
    /// call, and for a call of a built-in function or of a name that does
    /// not resolve, which have no signature.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec, analyze};
    ///
    /// let source = "fn add(a: Int, b: Int = 1) -> Int = a + b\n\
    ///               struct Root { sum: Int = add(2, 3) }\n";
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", source));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = analyze(&host, &root);
    /// let file = checked.files().next().unwrap().0;
    /// let found = checked.signature(file, source.find("3)").unwrap()).unwrap();
    /// assert_eq!(found.label, "fn add(a: Int, b: Int = 1) -> Int");
    /// let active = found.parameters[found.active.unwrap()];
    /// assert_eq!(&found.label[active.range()], "b: Int = 1");
    /// ```
    pub fn signature(&self, file: FileId, offset: usize) -> Option<SignatureHelp> {
        let tree = &self.program.files.get(file.index())?.parsed.tree;
        let list = (0..tree.node_count())
            .filter_map(|index| tree.node(index))
            .filter(|node| node.kind() == NodeKind::ArgList && encloses(*node, offset))
            .max_by_key(|node| node.span().start)?;
        let call = list.parent().filter(|node| node.kind() == NodeKind::Call)?;
        let callee = ast::Call::cast(call)?.callee()?;
        let (mut signature, names, first) = self
            .units
            .iter()
            .filter(|unit| unit.file == file)
            .find_map(|unit| self.called(unit, call, callee))?;
        let position = argument_at(list, offset);
        signature.active = match position {
            Argument::Position(index) => Some(index + first),
            Argument::Name(name) => names.iter().position(|n| *n == name),
            Argument::Unbound => None,
        }
        .filter(|index| *index < signature.parameters.len());
        Some(signature)
    }

    /// Returns the signature of what `call` calls in the role of `unit`, the
    /// names of the parameters, which are empty when an argument cannot be
    /// named, and the parameter that the first argument in the parentheses
    /// binds to.
    fn called(
        &self,
        unit: &Unit,
        call: SyntaxNode<'_>,
        callee: Expr<'_>,
    ) -> Option<(SignatureHelp, Vec<&str>, usize)> {
        let Some(Fact::Expr(expr)) = unit.facts.get(call.index()) else {
            return None;
        };
        let Meaning::Call(fact) = &expr.meaning else {
            return None;
        };
        let base = match callee {
            Expr::Field(field) => field.base().map(|base| base.syntax().index()),
            _ => None,
        };
        let method = base.is_some() && fact.args.first() == Some(&base);
        let (signature, names) = match fact.callee {
            Callee::Global(global) => {
                let def = &self.globals[global.index()];
                let GlobalKind::Fn(sig) = &def.kind else {
                    return None;
                };
                let params = self.parameters(def.file, &sig.params, false);
                let node = self.program.file(def.file).parsed.tree.node(def.node)?;
                let generics = ast::FnDecl::cast(node).and_then(ast::FnDecl::type_params);
                let generics = generics.map_or("", |list| list.syntax().text());
                let head = format!("fn {}{generics}", def.name);
                let ret = Some(self.types.render(sig.ret));
                (
                    labeled(&head, &params, ret, ast::doc_comment(node)),
                    names(&sig.params),
                )
            }
            Callee::Variant { sum, variant } => {
                let def = self.types.sum(sum);
                let variant = def.variants.get(variant)?;
                let fields = variant.fields.as_deref()?;
                let params = self.parameters(def.file, fields, def.decl.is_some());
                (
                    labeled(&variant.name, &params, None, variant.doc.clone()),
                    names(fields),
                )
            }
            Callee::Host(host) => {
                let function = self.host_fns.function(host);
                let head = format!("fn {}", function.name);
                let ret = Some(self.types.render(function.result));
                let params = self.rendered(&function.params);
                (
                    labeled(&head, &params, ret, function.doc.clone()),
                    Vec::new(),
                )
            }
            Callee::Constructor(symbol) => {
                let def = &self.types.symbols[symbol.index()];
                let head = format!("fn {}", def.constructor);
                let params = self.rendered(&[TypeId::STR]);
                (
                    labeled(&head, &params, Some(def.name.clone()), None),
                    Vec::new(),
                )
            }
            Callee::Value => {
                let Some(Fact::Expr(value)) = unit.facts.get(callee.syntax().index()) else {
                    return None;
                };
                let Type::Fn(params, ret) = self.types.get(self.types.peel(value.ty)) else {
                    return None;
                };
                let ret = Some(self.types.render(*ret));
                (labeled("Fn", &self.rendered(params), ret, None), Vec::new())
            }
            Callee::Builtin(_) => return None,
        };
        Some((signature, names, usize::from(method)))
    }

    fn rendered(&self, types: &[TypeId]) -> Vec<String> {
        types.iter().map(|ty| self.types.render(*ty)).collect()
    }

    /// Returns the declared parameters of `file` with their types and
    /// defaults. A default that spans lines is shown as `...`.
    fn parameters(&self, file: FileId, params: &[ParamDef], instantiated: bool) -> Vec<String> {
        let tree = &self.program.file(file).parsed.tree;
        params
            .iter()
            .map(|param| {
                let field = (param.name.as_str(), param.span, param.ty, param.ty_span);
                let declared = self.declared_field(file, field, &None, instantiated).detail;
                match param.default.and_then(|node| tree.node(node)) {
                    Some(default) if default.text().contains('\n') => format!("{declared} = ..."),
                    Some(default) => format!("{declared} = {}", default.text()),
                    None => declared,
                }
            })
            .collect()
    }
}

fn names(params: &[ParamDef]) -> Vec<&str> {
    params.iter().map(|param| param.name.as_str()).collect()
}

fn labeled(
    head: &str,
    params: &[String],
    ret: Option<String>,
    doc: Option<String>,
) -> SignatureHelp {
    let mut label = format!("{head}(");
    let mut parameters = Vec::with_capacity(params.len());
    for (index, param) in params.iter().enumerate() {
        if index > 0 {
            label.push_str(", ");
        }
        let start = label.len();
        label.push_str(param);
        parameters.push(Span {
            start,
            end: label.len(),
        });
    }
    label.push(')');
    if let Some(ret) = ret {
        label.push_str(" -> ");
        label.push_str(&ret);
    }
    SignatureHelp {
        label,
        parameters,
        active: None,
        doc,
    }
}

/// Returns the span of the first token of `kind` written directly in `node`.
fn token(node: SyntaxNode<'_>, kind: TokenKind) -> Option<Span> {
    node.children_with_tokens()
        .find_map(|element| match element {
            SyntaxElement::Token(token) if token.kind() == kind => Some(token.span()),
            _ => None,
        })
}

/// Returns whether `offset` is between the parentheses of `list`. A list
/// that is not closed yet reaches over the blanks after it.
fn encloses(list: SyntaxNode<'_>, offset: usize) -> bool {
    let Some(open) = token(list, TokenKind::LParen) else {
        return false;
    };
    if offset < open.end {
        return false;
    }
    match token(list, TokenKind::RParen) {
        Some(close) => offset <= close.start,
        None => {
            let end = list.span().end;
            let source = list.ancestors().last().map_or("", SyntaxNode::text);
            offset <= end
                || source
                    .get(end..offset)
                    .is_some_and(|between| between.trim().is_empty())
        }
    }
}

/// What decides the parameter that an argument binds to.
enum Argument<'a> {
    /// Its position among the arguments in the parentheses.
    Position(usize),
    /// The name before its `=`.
    Name(&'a str),
    /// Nothing: a positional argument cannot follow a named one.
    Unbound,
}

/// Returns what decides the parameter of the argument at `offset` of
/// `list`, which may not be written yet. When `list` is not closed, the
/// parser reads the statements on the next lines as arguments, so one that
/// starts on a later line than `offset` does not count.
fn argument_at(list: SyntaxNode<'_>, offset: usize) -> Argument<'_> {
    let closed = token(list, TokenKind::RParen).is_some();
    let source = list.ancestors().last().map_or("", SyntaxNode::text);
    let follows = |arg: SyntaxNode<'_>| {
        let between = source.get(offset..arg.span().start);
        !closed && between.is_some_and(|text| text.contains('\n'))
    };
    let mut index = 0;
    let mut current = None;
    let mut named = false;
    for element in list.children_with_tokens() {
        match element {
            SyntaxElement::Token(token) if token.kind() == TokenKind::Comma => {
                if token.span().start >= offset {
                    break;
                }
                index += 1;
                named |= matches!(current, Some(Some(_)));
                current = None;
            }
            SyntaxElement::Node(node) => {
                if let Some(arg) = ast::Arg::cast(node).filter(|_| !follows(node)) {
                    current = Some(arg.name().map(|name| name.text()));
                }
            }
            SyntaxElement::Token(_) => {}
        }
    }
    match current {
        Some(Some(name)) => Argument::Name(name),
        _ if named => Argument::Unbound,
        _ => Argument::Position(index),
    }
}
