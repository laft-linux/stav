//! Moving a source file to the next edition.
//!
//! [`Checked::fix`] edits the lossless syntax tree of a file with the
//! rewrite rules of the edition after its own. Each rule follows from what
//! that edition changes: a name that becomes a keyword is quoted where the
//! grammar takes a string in its place, and a change that no rewrite can
//! keep, such as another rounding of `/`, is reported as `E0733`.

use crate::check::{Checked, FileId};
use crate::diagnostic::{Diagnostic, Diagnostics, FileDiagnostic};
use crate::edition::{self, Edition};
use crate::lexer::lex_as;
use crate::span::Span;
use crate::syntax::{NodeKind, SyntaxElement, SyntaxNode, SyntaxToken, SyntaxTree};
use crate::token::TokenKind;
use crate::value::string_literal;

impl Checked {
    /// Returns the text of `file` moved to the edition after its own.
    ///
    /// Every construct whose meaning the next edition changes is rewritten
    /// into text that means the same there, and every other byte of the
    /// file is kept, comments and layout included. A name that the next
    /// edition reads as a keyword becomes a string where the grammar takes
    /// one in its place: an attribute key, a map or struct literal key, or
    /// the label of a block. The `#! edition` directive of the file is
    /// rewritten in place, or written as the first line of a file without
    /// one. When the file was laid out as [`format`](crate::format) lays it
    /// out, the moved text is laid out the same way, so a rewritten key
    /// keeps its run of attributes aligned. A file of the newest edition
    /// that this release reads is returned unchanged.
    ///
    /// The rules keep the value by their design. A host that keeps a moved
    /// file should still check the program with it, evaluate it, and
    /// compare the canonical JSON of the values before and after.
    ///
    /// # Errors
    ///
    /// Returns the errors of a program that does not check. Returns `E0733`
    /// for every construct of the file that no rule can move, such as a
    /// name that the next edition reserves where the grammar takes no
    /// string, or an operator whose result the next edition changes, and
    /// then no text at all, so a file is never moved halfway. The help of
    /// each one names a form that means the same in both editions. Returns
    /// an empty list of diagnostics for a `FileId` of another program.
    ///
    /// # Examples
    ///
    /// ```
    /// use stav::{Host, ImportRoot, MemoryLoader, RootSpec};
    ///
    /// let host = Host::new(MemoryLoader::new().with_file("app/main.stav", "struct Root { port: Int }\nport = 80\n"));
    /// let root = RootSpec::new("Root", vec!["app/main.stav".into()], vec![ImportRoot::new("app")]);
    /// let checked = stav::check(&host, &root)?;
    /// let (main, _) = checked.files().next().unwrap();
    /// assert_eq!(checked.fix(main)?, "struct Root { port: Int }\nport = 80\n");
    /// # Ok::<(), stav::Diagnostics>(())
    /// ```
    pub fn fix(&self, file: FileId) -> Result<String, Diagnostics> {
        if let Some(errors) = self.errors() {
            return Err(errors.clone());
        }
        let Some(tree) = self.program.files.get(file.index()).map(|f| &f.parsed.tree) else {
            return Err(self.diagnostics([]));
        };
        let text = tree.root().text();
        let Some(from) = tree.edition() else {
            return Err(self.diagnostics([]));
        };
        let Some(to) = from.next() else {
            return Ok(text.to_owned());
        };
        let mut moving = Moving {
            from,
            to,
            edits: Vec::new(),
            errors: Vec::new(),
        };
        moving.keywords(tree);
        if from.floors_division() != to.floors_division() {
            moving.divisions(tree, |op| self.int_divisions.contains(&(file, op)));
        }
        if !moving.errors.is_empty() {
            moving.errors.sort_by_key(|d| (d.span.start, d.span.end));
            let errors = moving.errors.into_iter().map(|diagnostic| FileDiagnostic {
                file: Some(file),
                diagnostic,
            });
            return Err(self.diagnostics(errors));
        }
        moving.directive(text);
        let moved = moving.apply(text);
        let formatted = crate::format(text).is_ok_and(|f| f == text);
        Ok(match formatted {
            true => crate::format(&moved).unwrap_or(moved),
            false => moved,
        })
    }
}

/// The edits and errors of moving one file from `from` to `to`.
struct Moving {
    from: Edition,
    to: Edition,
    /// The replacements of the move, each with the span it replaces.
    edits: Vec<(Span, String)>,
    errors: Vec<Diagnostic>,
}

impl Moving {
    /// Quotes the names that `to` reads as keywords where the grammar takes
    /// a string instead, and reports every other word that `to` lexes
    /// differently.
    fn keywords(&mut self, tree: &SyntaxTree) {
        for token in tree.tokens() {
            if !matches!(
                token.kind(),
                TokenKind::Ident | TokenKind::TypeIdent | TokenKind::SymWord
            ) {
                continue;
            }
            let word = token.text();
            let now = lex_as(word, self.to);
            if lex_as(word, self.from) == now {
                continue;
            }
            if token.kind() == TokenKind::Ident && quotable(token) {
                self.edits.push((token.span(), string_literal(word)));
                continue;
            }
            let keyword = now.iter().next().map_or(word, |t| t.text(word));
            let help = match token.kind() {
                TokenKind::SymWord => format!(
                    "write the symbol with the constructor of its type, or as a string where its type takes one, so that edition {} reads it as edition {} does",
                    self.to.number(),
                    self.from.number()
                ),
                _ => format!(
                    "rename `{keyword}` in edition {} first, to a name that edition {} does not reserve",
                    self.from.number(),
                    self.to.number()
                ),
            };
            self.errors.push(
                Diagnostic::error(
                    "E0733",
                    token.span(),
                    format!("`{keyword}` is a keyword in edition {}", self.to.number()),
                )
                .with_help(help),
            );
        }
    }

    /// Reports every `/` of two `Int`s whose quotient `to` rounds another
    /// way, unless both operands are integer literals without a minus,
    /// whose quotient every rounding gives. `int_division` says whether the
    /// operator at an offset divides two `Int`s.
    fn divisions(&mut self, tree: &SyntaxTree, int_division: impl Fn(usize) -> bool) {
        for node in (0..tree.node_count()).filter_map(|i| tree.node(i)) {
            if node.kind() != NodeKind::BinaryExpr {
                continue;
            }
            let Some(op) = direct_tokens(node).find(|t| t.kind() == TokenKind::Slash) else {
                continue;
            };
            if !int_division(op.span().start) || node.children().all(natural_literal) {
                continue;
            }
            self.errors.push(
                Diagnostic::error(
                    "E0733",
                    node.span(),
                    format!(
                        "`/` of two `Int`s rounds toward {} in edition {}, and toward {} in edition {}",
                        rounding(self.from),
                        self.from.number(),
                        rounding(self.to),
                        self.to.number()
                    ),
                )
                .with_help(format!(
                    "both editions give the same quotient when no operand is negative, so write the operands as integer literals without a minus in edition {} first, or move the file by hand once you know that no operand can be negative",
                    self.from.number()
                )),
            );
        }
    }

    /// Writes the directive of `to` over the edition number of the
    /// directive of `text`, or as a first line when it has none.
    fn directive(&mut self, text: &str) {
        let number = self.to.number().to_string();
        match edition::header(text).directive {
            Some(line) => {
                let directive = text[line.range()].trim_end();
                let start = directive.rfind(char::is_whitespace).map_or(0, |i| i + 1);
                let span = Span {
                    start: line.start + start,
                    end: line.start + directive.len(),
                };
                self.edits.push((span, number));
            }
            None => self
                .edits
                .push((Span { start: 0, end: 0 }, format!("#! edition {number}\n"))),
        }
    }

    /// Returns `text` with the edits applied.
    fn apply(mut self, text: &str) -> String {
        self.edits.sort_by_key(|(span, _)| (span.start, span.end));
        let mut moved = String::with_capacity(text.len() + 16);
        let mut at = 0;
        for (span, replacement) in self.edits {
            moved.push_str(&text[at..span.start]);
            moved.push_str(&replacement);
            at = span.end;
        }
        moved.push_str(&text[at..]);
        moved
    }
}

/// Returns whether the name `token` stands where the grammar also takes a
/// string with the same meaning: a key of an attribute path, the key of an
/// entry of a map or struct literal, or the label of a block, which follows
/// the kind of the block.
fn quotable(token: SyntaxToken<'_>) -> bool {
    let parent = token.parent();
    match parent.kind() {
        NodeKind::AttrPath | NodeKind::MapEntry => true,
        NodeKind::Block => direct_tokens(parent)
            .find(|t| !t.kind().is_trivia() && t.kind() != TokenKind::Newline)
            .is_some_and(|kind| kind.span() != token.span()),
        _ => false,
    }
}

/// Returns the tokens that are children of `node` itself.
fn direct_tokens(node: SyntaxNode<'_>) -> impl Iterator<Item = SyntaxToken<'_>> {
    node.children_with_tokens()
        .filter_map(|element| match element {
            SyntaxElement::Token(token) => Some(token),
            SyntaxElement::Node(_) => None,
        })
}

/// Returns whether `node` is an integer literal, which has no minus.
fn natural_literal(node: SyntaxNode<'_>) -> bool {
    node.kind() == NodeKind::Literal && direct_tokens(node).any(|t| t.kind() == TokenKind::Int)
}

/// Names the direction in which `/` of two `Int`s rounds in `edition`.
fn rounding(edition: Edition) -> &'static str {
    match edition.floors_division() {
        true => "negative infinity",
        false => "zero",
    }
}

#[cfg(test)]
#[path = "fix_tests.rs"]
mod tests;
