//! The outline of a document: its declarations, imports, top-level `let`
//! bindings and blocks.

use serde_json::{Value, json};
use stav::{NodeKind, SyntaxElement, SyntaxNode, SyntaxToken, TokenKind};

use crate::position::LineIndex;

const MODULE: u8 = 2;
const FIELD: u8 = 8;
const ENUM: u8 = 10;
const INTERFACE: u8 = 11;
const FUNCTION: u8 = 12;
const VARIABLE: u8 = 13;
const OBJECT: u8 = 19;
const ENUM_MEMBER: u8 = 22;
const STRUCT: u8 = 23;

/// Returns the document symbols of the file whose tree is `root`.
pub(crate) fn outline(root: SyntaxNode<'_>, index: &LineIndex<'_>) -> Vec<Value> {
    root.children()
        .filter_map(|node| symbol(node, index))
        .collect()
}

fn symbol(node: SyntaxNode<'_>, index: &LineIndex<'_>) -> Option<Value> {
    let (name, kind, children) = match node.kind() {
        NodeKind::Struct => (
            first_word(node)?,
            STRUCT,
            members(node, NodeKind::Field, FIELD, index),
        ),
        NodeKind::TypeDecl => {
            let variants = members(node, NodeKind::Variant, ENUM_MEMBER, index);
            let kind = if variants.is_empty() { INTERFACE } else { ENUM };
            (first_word(node)?, kind, variants)
        }
        NodeKind::FnDecl => (first_word(node)?, FUNCTION, Vec::new()),
        NodeKind::Let => (first_word(node)?, VARIABLE, Vec::new()),
        NodeKind::Import => (words(node).last()?, MODULE, Vec::new()),
        NodeKind::Block => {
            let kind = first_word(node)?;
            let label = node
                .children_with_tokens()
                .filter_map(|element| match element {
                    SyntaxElement::Token(token) if is_word(token) => Some(token.text()),
                    SyntaxElement::Node(child) if child.kind() == NodeKind::Str => {
                        Some(child.text())
                    }
                    _ => None,
                })
                .nth(1);
            let name = match label {
                Some(label) => format!("{} {label}", kind.text()),
                None => kind.text().to_owned(),
            };
            return Some(entry(&name, OBJECT, node, kind, Vec::new(), index));
        }
        _ => return None,
    };
    Some(entry(name.text(), kind, node, name, children, index))
}

fn members(node: SyntaxNode<'_>, kind: NodeKind, symbol: u8, index: &LineIndex<'_>) -> Vec<Value> {
    let mut found = Vec::new();
    let mut stack: Vec<SyntaxNode<'_>> = node.children().collect();
    stack.reverse();
    while let Some(child) = stack.pop() {
        if child.kind() == kind {
            if let Some(name) = first_word(child) {
                found.push(entry(name.text(), symbol, child, name, Vec::new(), index));
            }
        } else if !matches!(child.kind(), NodeKind::Struct | NodeKind::TypeDecl) {
            let mut nested: Vec<SyntaxNode<'_>> = child.children().collect();
            nested.reverse();
            stack.extend(nested);
        }
    }
    found
}

fn entry(
    name: &str,
    kind: u8,
    node: SyntaxNode<'_>,
    selection: SyntaxToken<'_>,
    children: Vec<Value>,
    index: &LineIndex<'_>,
) -> Value {
    let range = |start: usize, end: usize| {
        let (sl, sc) = index.position(start);
        let (el, ec) = index.position(end);
        json!({"start": {"line": sl, "character": sc}, "end": {"line": el, "character": ec}})
    };
    let mut symbol = json!({
        "name": name,
        "kind": kind,
        "range": range(node.span().start, node.span().end),
        "selectionRange": range(selection.span().start, selection.span().end),
    });
    if !children.is_empty() {
        symbol["children"] = Value::Array(children);
    }
    symbol
}

fn is_word(token: SyntaxToken<'_>) -> bool {
    matches!(token.kind(), TokenKind::Ident | TokenKind::TypeIdent)
}

fn words(node: SyntaxNode<'_>) -> impl Iterator<Item = SyntaxToken<'_>> {
    node.children_with_tokens()
        .filter_map(|element| match element {
            SyntaxElement::Token(token) if is_word(token) => Some(token),
            _ => None,
        })
}

fn first_word(node: SyntaxNode<'_>) -> Option<SyntaxToken<'_>> {
    words(node).next()
}
