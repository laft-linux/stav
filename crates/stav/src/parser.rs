//! Parsing source text into a lossless syntax tree.
//!
//! The parser is a recursive descent parser over the tokens of the lexer.
//! It never fails: text that does not fit the grammar ends up in
//! [`NodeKind::Error`] nodes or leaves a node incomplete, and a diagnostic
//! explains it.
//!
//! # Line feeds
//!
//! Line feeds separate statements, entries and arms, so the lexer keeps
//! them as tokens. A line feed is ignored:
//!
//! - inside `( )` and inside `#{ }`, unless a nested `{ }` or `[ ]` makes
//!   line feeds significant again,
//! - after a token that cannot end an expression, such as `=`, `,`, `{`,
//!   `->`, a binary operator other than `>`, or one of the keywords `in`,
//!   `else`, `where`, `import`, `include` and `as`,
//! - before a token that cannot start a statement: `.`, `?.`, `??`, `&&`,
//!   `||`, `++`, `|`, `=>` and `else`.
//!
//! A line feed after `>`, `..` or `..=` is kept, because a type such as
//! `Option<Str>` or a refinement such as `Int where 1..` can end a line.
//! Some constructs also skip line feeds where nothing else could follow:
//! inside `< >` of type arguments, before the `in` of a `let` expression,
//! between the parts of a comprehension, and before the closing `}` of an
//! `if` expression branch or the closing `]` of an index.
//!
//! # Errors
//!
//! After an error, the parser reports nothing more until it passes the next
//! separator (a line feed or a `,`), so that one mistake produces one
//! diagnostic. Unclosed delimiters are reported at the opening delimiter.
//! Nesting deeper than [`MAX_DEPTH`] levels is reported once and the nested
//! text is skipped, so that deeply nested input cannot overflow the stack.

mod expressions;
mod items;

use crate::ast::SourceFile;
use crate::diagnostic::{Diagnostic, Proposal};
use crate::edition::Edition;
use crate::lexer::{lex_file, lex_fragment, needs_double_quotes, readable};
use crate::span::Span;
use crate::syntax::{Builder, Checkpoint, NodeKind, SyntaxTree};
use crate::token::{TokenKind, Tokens};
use crate::watch::{Stopped, Watch};

/// The deepest nesting the parser accepts. Each nested expression,
/// statement, type or pattern is a level, and so is each operator of a
/// chain such as `a + b + c` or `a.b.c`, because each one nests the tree
/// one level deeper.
pub const MAX_DEPTH: usize = 256;

/// The syntax tree and all errors of one source text.
#[derive(Debug, Clone)]
pub struct Parsed {
    /// The lossless syntax tree. It reproduces the source text exactly,
    /// whether or not there were errors.
    pub tree: SyntaxTree,
    /// The lexical and syntax errors, ordered by the start of their span.
    pub diagnostics: Vec<Diagnostic>,
}

impl Parsed {
    /// Returns the typed view of the root of the tree.
    pub fn file(&self) -> SourceFile<'_> {
        SourceFile::from_root(self.tree.root())
    }
}

/// Parses `source` into a lossless syntax tree.
///
/// Parsing never fails and never panics. Every byte of the source ends up in
/// the tree, and every lexical and syntax error comes back as a diagnostic.
/// The grammar accepts everything that any kind of file may contain. Use
/// [`SourceFile::validate`] to check the items allowed in a particular kind
/// of file.
///
/// The text is parsed under the edition that its `#! edition` directive
/// declares, as [`lex`](crate::lex) reads it. When the directive cannot be
/// read, the diagnostics are the errors of its directives alone.
///
/// # Examples
///
/// ```
/// use stav::ast::{Item, Stmt};
///
/// let source = "port = 8080\nservice web { exec = [\"/bin/web\"] }\n";
/// let parsed = stav::parse(source);
/// assert!(parsed.diagnostics.is_empty());
/// assert_eq!(parsed.tree.root().text(), source);
///
/// let items: Vec<Item> = parsed.file().items().collect();
/// let Item::Stmt(Stmt::Block(block)) = items[1] else {
///     panic!("expected a block");
/// };
/// assert_eq!(block.kind().map(|t| t.text()), Some("service"));
/// ```
pub fn parse(source: &str) -> Parsed {
    let (parsed, _) = parse_watched(source, &Watch::never()).expect("nothing stops this parser");
    parsed
}

/// Parses `source` as [`parse`] does, and returns the edits proposed for its
/// errors too.
///
/// # Errors
///
/// Returns [`Stopped`] when `watch` stopped the parser.
pub(crate) fn parse_watched(
    source: &str,
    watch: &Watch<'_>,
) -> Result<(Parsed, Vec<Proposal>), Stopped> {
    let (source, too_large) = readable(source);
    let (tokens, mut diagnostics, edition) = lex_file(source, watch);
    diagnostics.extend(too_large);
    parse_tokens(source, (tokens, diagnostics, edition), watch, |parser| {
        parser.file()
    })
}

/// A part of the grammar that a text can hold alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fragment {
    /// One expression.
    Expression,
    /// One type.
    Type,
}

/// Parses `source` as one `fragment` of the edition `edition`, whatever its
/// comments say. The root of the tree is a file whose only child is the node
/// of the fragment.
///
/// # Errors
///
/// Returns [`Stopped`] when `watch` stopped the parser.
pub(crate) fn parse_fragment(
    source: &str,
    fragment: Fragment,
    edition: Edition,
    watch: &Watch<'_>,
) -> Result<Parsed, Stopped> {
    let (source, too_large) = readable(source);
    let (tokens, mut diagnostics) = lex_fragment(source, edition, watch);
    diagnostics.extend(too_large);
    let lexed = (tokens, diagnostics, Some(edition));
    let (parsed, _) = parse_tokens(source, lexed, watch, |parser| parser.fragment(fragment))?;
    Ok(parsed)
}

/// Builds the tree of the tokens of `source` with the production `root`.
fn parse_tokens(
    source: &str,
    (tokens, mut diagnostics, edition): (Tokens, Vec<Diagnostic>, Option<Edition>),
    watch: &Watch<'_>,
    root: impl FnOnce(&mut Parser<'_>),
) -> Result<(Parsed, Vec<Proposal>), Stopped> {
    watch.finished()?;
    let mut parser = Parser::new(source, tokens, watch);
    root(&mut parser);
    watch.finished()?;
    parser.drop_hints_for_bound_words();
    let Parser {
        mut tokens,
        builder,
        diagnostics: syntax_diagnostics,
        mut proposals,
        lexical_help,
        ..
    } = parser;
    tokens.drop_eof();
    let tree = builder.finish(source, tokens, edition);
    for diagnostic in &mut diagnostics {
        let start = diagnostic.span.start;
        if let Ok(i) = lexical_help.binary_search_by_key(&start, |(at, _)| *at) {
            let hint = lexical_help[i].1.clone();
            proposals.extend(hint.proposal(diagnostic));
            diagnostic.help = Some(hint.help);
        } else if let Some(help) = &diagnostic.help
            && diagnostic.code == "E0113"
            && needs_double_quotes(&source[diagnostic.span.range()])
        {
            let Span { start, end } = diagnostic.span;
            let quote = |start| {
                (
                    Span {
                        start,
                        end: start + 1,
                    },
                    "\"".to_owned(),
                )
            };
            let edits = vec![quote(start), quote(end - 1)];
            proposals.push(Proposal::new(diagnostic, help.clone(), edits));
        }
    }
    if edition.is_some() {
        diagnostics.extend(syntax_diagnostics);
    }
    diagnostics.sort_by_key(|d| d.span.start);
    Ok((Parsed { tree, diagnostics }, proposals))
}

/// A help, with the edits that carry it out when it says all of what to
/// write.
#[derive(Clone)]
struct Hint {
    help: String,
    edits: Vec<(Span, String)>,
}

impl Hint {
    fn proposal(&self, diagnostic: &Diagnostic) -> Option<Proposal> {
        (!self.edits.is_empty())
            .then(|| Proposal::new(diagnostic, self.help.clone(), self.edits.clone()))
    }
}

impl From<&str> for Hint {
    fn from(help: &str) -> Self {
        help.to_owned().into()
    }
}

impl From<String> for Hint {
    fn from(help: String) -> Self {
        Self {
            help,
            edits: Vec::new(),
        }
    }
}

/// What can follow the last line of a text, as [`ending`] finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// The text is complete, or it has an error that no further line can
    /// repair.
    Complete,
    /// The text has an error at its end, and further lines can make it one
    /// without a syntax error: a delimiter is open, an operator has no right
    /// side, or an `if` expression has no `else`.
    Open,
    /// The text ends inside a multi-line string, where a blank line is a
    /// part of the value.
    InString,
}

/// The tokens that the layout reads between two looks whether to stop.
const PIECE: usize = 4096;

/// Tokens that continue an expression or another construct on the next line,
/// where the line feed before them is ignored.
const CONTINUATIONS: [&str; 16] = [
    "}", "]", ">", ",", "else", "in", "if", "->", "=>", "|", ".", "?.", "??", "&&", "||", "++",
];

/// Returns whether `source`, a text of whole lines, is unfinished, for a tool
/// that reads a program line by line.
///
/// A complete text may still go on: after `true`, a next line `&& false` would
/// belong to it in a file.
///
/// # Examples
///
/// ```
/// use stav::{Ending, ending};
///
/// assert_eq!(ending("let n = 1 +"), Ending::Open);
/// assert_eq!(ending("let n = 1 +\n  2"), Ending::Complete);
/// assert_eq!(ending("let n = 1 + )"), Ending::Complete);
/// assert_eq!(ending("let text = \"\"\"\n  # a line"), Ending::InString);
/// ```
pub fn ending(source: &str) -> Ending {
    let text = format!("{source}\n");
    unrefuted(&text, &Watch::never()).map_or(Ending::Complete, |parser| parser.ending(&text))
}

/// Returns how `source` ends when none of its lines that start at `from` or
/// later finishes it, and `None` when one may. [`ending`] of `source` up to
/// the end of such a line is then never [`Ending::Complete`], and it is
/// [`Ending::InString`] wherever the line is blank.
///
/// A tool that reads a long unfinished program asks once for many lines this
/// way. The last line of `source` stands without its line feed, because the
/// text after a line feed is a line as well. `from` is the start of a line.
///
/// # Examples
///
/// ```
/// use stav::{Ending, unfinished_since};
///
/// assert_eq!(unfinished_since("let xs = [\n  1,\n  2,", 11), Some(Ending::Open));
/// assert_eq!(unfinished_since("let xs = [\n  1,\n]", 11), None);
/// assert_eq!(unfinished_since("let xs = [\n  1,\n\n  2,", 11), None);
/// ```
pub fn unfinished_since(source: &str, from: usize) -> Option<Ending> {
    let text = format!("{source}\n");
    let watch = Watch::never();
    let parser = unrefuted(&text, &watch)?;
    let ending = parser.ending(&text);
    let opened = parser.tokens.start(parser.layout.outermost?);
    if ending == Ending::Complete || opened >= from {
        return None;
    }
    let mut start = from;
    let mut tokens = parser.tokens.iter();
    let mut token = tokens.next()?;
    for line in text.get(from..)?.split_inclusive('\n') {
        if line.trim().is_empty() {
            while token.span.end <= start {
                token = tokens.next()?;
            }
            if !is_string_content(token.kind) {
                return None;
            }
        }
        start += line.len();
    }
    Some(ending)
}

/// Returns whether `kind` is a part of the text of a string, which the parts
/// of an interpolation are not.
fn is_string_content(kind: TokenKind) -> bool {
    use TokenKind as T;
    matches!(kind, T::StrText | T::StrEscape | T::StrLayout)
}

/// Parses `source` and returns the parser, unless it found an error that no
/// further text can repair.
fn unrefuted<'s>(source: &'s str, watch: &'s Watch<'s>) -> Option<Parser<'s>> {
    let (tokens, diagnostics, edition) = lex_file(source, watch);
    let mut parser = Parser::new(source, tokens, watch);
    // An open string is an error of the lexer, but the end of it can follow.
    if edition.is_none() || diagnostics.len() != parser.layout.open_strings {
        return None;
    }
    parser.file();
    match parser.failure {
        Some(Failure::Final) => None,
        _ => Some(parser),
    }
}

/// The first syntax error of a text.
#[derive(Debug, Clone, Copy)]
enum Failure {
    /// The token at this index does not fit, and another one could.
    At(usize),
    /// Tokens that are read already are wrong.
    Final,
}

pub(crate) struct Parser<'s> {
    source: &'s str,
    watch: &'s Watch<'s>,
    /// The tokens of the lexer, ending with [`TokenKind::Eof`].
    tokens: Tokens,
    layout: Layout,
    /// The index of the first token not yet in the tree. Only
    /// [`Parser::seek`] moves it, apart from [`Parser::flush`].
    pos: usize,
    /// The index of the first token at or after `pos` that the grammar sees.
    next: usize,
    /// The kind of the token at `next`, or [`TokenKind::Eof`] at the limit.
    current: TokenKind,
    /// Tokens at this index and later are hidden, so that the contents of
    /// an interpolation cannot run past its end.
    limit: usize,
    builder: Builder,
    diagnostics: Vec<Diagnostic>,
    /// The edits proposed for the diagnostics.
    proposals: Vec<Proposal>,
    /// The first error, whether it was reported or not.
    failure: Option<Failure>,
    /// Whether an error was reported since the last separator.
    recovering: bool,
    depth: usize,
    /// The token indexes of the open `(`, `[` and `{`, innermost last.
    delims: Vec<usize>,
    /// Whether the file has had an item other than `import`.
    past_imports: bool,
    /// The index one past the last token of the operand or operation parsed
    /// last.
    operand_end: Option<usize>,
    /// The index of the first token of the whole expression parsed last, and
    /// the index one past its last token.
    last_expr: Option<(usize, usize)>,
    /// The index one past the name `not`, when it was the last expression
    /// without operators.
    bare_not: Option<usize>,
    /// Whether the file binds each of [`OPERATOR_WORDS`].
    bound_words: [bool; OPERATOR_WORDS.len()],
    /// The help that the parser found for errors of the lexer, by where the
    /// error starts, in source order.
    lexical_help: Vec<(usize, Hint)>,
}

const MINIMUM_INT_HELP: &str =
    "replace the minus sign and the number by `(-9223372036854775807 - 1)`";

/// Words written as operators, with the operator and the hint for each. The
/// parser gives no other help with these texts.
const OPERATOR_WORDS: [(&str, &str, &str); 3] = [
    ("and", "&&", "write `&&`"),
    ("or", "||", "write `||`"),
    ("not", "!", "write `!`"),
];

impl<'s> Parser<'s> {
    fn new(source: &'s str, tokens: Tokens, watch: &'s Watch<'s>) -> Self {
        let layout = Layout::new(tokens.kinds(), watch);
        let limit = tokens.len() - 1;
        let mut parser = Self {
            source,
            watch,
            builder: Builder::new(tokens.len()),
            tokens,
            layout,
            pos: 0,
            next: 0,
            current: TokenKind::Eof,
            limit,
            diagnostics: Vec::new(),
            proposals: Vec::new(),
            failure: None,
            recovering: false,
            depth: 0,
            delims: Vec::new(),
            past_imports: false,
            operand_end: None,
            last_expr: None,
            bare_not: None,
            bound_words: [false; OPERATOR_WORDS.len()],
            lexical_help: Vec::new(),
        };
        parser.seek(0);
        parser
    }

    /// Moves to the token at `pos`, and reads the current token again, which
    /// a change of the limit needs as well.
    fn seek(&mut self, pos: usize) {
        self.pos = pos;
        self.next = self.next_index(pos);
        self.current = if self.next >= self.limit {
            TokenKind::Eof
        } else {
            self.tokens.kind(self.next)
        };
    }

    /// Returns the index of the first token at or after `from` that the
    /// grammar sees. An index at or past the limit stands for the end.
    fn next_index(&self, from: usize) -> usize {
        let mut index = from;
        while index < self.limit && self.layout.skipped[index] {
            index += 1;
        }
        index
    }

    /// Returns where the string or interpolation that starts at `start` ends,
    /// capped at the limit. For a string start, that is the index one past
    /// its last token. For `#{`, it is the index of its `}`, or of the token
    /// that cut it off at the end of the line or file.
    fn end_of_string(&self, start: usize) -> usize {
        (self.layout.ends[start] as usize)
            .max(start + 1)
            .min(self.limit)
    }

    fn nth_index(&self, n: usize) -> usize {
        let mut index = self.next;
        for _ in 0..n {
            if index >= self.limit {
                break;
            }
            index = self.next_index(index + 1);
        }
        index
    }

    /// Returns the kind of the `n`th token ahead that the grammar sees.
    fn nth(&self, n: usize) -> TokenKind {
        let index = self.nth_index(n);
        if index >= self.limit {
            TokenKind::Eof
        } else {
            self.tokens.kind(index)
        }
    }

    fn current(&self) -> TokenKind {
        self.current
    }

    fn at(&self, kind: TokenKind) -> bool {
        self.current() == kind
    }

    fn current_text(&self) -> &'s str {
        self.text(self.next)
    }

    fn text(&self, index: usize) -> &'s str {
        self.source
            .get(self.tokens.span(index).range())
            .unwrap_or_default()
    }

    fn current_span(&self) -> Span {
        self.tokens.span(self.next)
    }

    /// Adds the skipped tokens before the next visible token to the tree.
    fn flush(&mut self) {
        self.pos = self.next;
    }

    /// Adds the next visible token to the tree. A string start adds the
    /// whole string, so that its parts never reach the grammar.
    fn bump(&mut self) {
        let end = if self.next >= self.limit {
            self.next
        } else if is_string_start(self.current) {
            self.end_of_string(self.next)
        } else {
            self.next + 1
        };
        self.seek(end);
    }

    /// Adds the token at `pos` to the tree, whatever its kind.
    fn bump_raw(&mut self) {
        if self.pos < self.limit {
            self.seek(self.pos + 1);
        }
    }

    fn eat(&mut self, kind: TokenKind) -> bool {
        let found = self.at(kind);
        if found {
            self.bump();
        }
        found
    }

    fn start_node(&mut self, kind: NodeKind) {
        self.flush();
        self.builder.start_node(kind, self.pos);
    }

    fn checkpoint(&mut self) -> Checkpoint {
        self.flush();
        self.builder.checkpoint(self.pos)
    }

    fn start_node_at(&mut self, checkpoint: Checkpoint, kind: NodeKind) {
        self.builder.start_node_at(checkpoint, kind);
    }

    /// Ends the file here when the parser is stopped, so that every loop over
    /// its tokens ends too.
    #[inline]
    fn stop(&mut self) {
        if self.watch.stopped() {
            self.limit = self.pos;
            self.seek(self.pos);
        }
    }

    fn finish_node(&mut self) {
        self.builder.finish_node(self.pos);
        self.stop();
    }

    /// Bumps the opening delimiter at the current position and returns its
    /// token index.
    fn open(&mut self) -> usize {
        let index = self.next;
        self.bump();
        self.delims.push(index);
        index
    }

    /// Bumps the closing delimiter for the opener at `opener`, or reports
    /// the opener as unclosed.
    fn close(&mut self, opener: usize, closer: TokenKind) {
        if !self.eat(closer) {
            let (open, kind) = (self.tokens.span(opener), self.tokens.kind(opener));
            let close = closer_text(closer);
            if self.at(TokenKind::Eof) || self.closes_outer(self.current()) {
                self.error(
                    "E0210",
                    open,
                    format!("unclosed `{}`", opener_text(kind)),
                    Some(format!("add `{close}` to close it")),
                );
            } else {
                self.expected(&format!("`{close}`"));
            }
        }
        if self.delims.last() == Some(&opener) {
            self.delims.pop();
        }
    }

    /// Returns whether `kind` closes a delimiter that encloses the innermost
    /// open one.
    fn closes_outer(&self, kind: TokenKind) -> bool {
        let Some(opener) = opener_of(kind) else {
            return false;
        };
        let outer = self.delims.len().saturating_sub(1);
        self.delims[..outer]
            .iter()
            .any(|&index| self.tokens.kind(index) == opener)
    }

    /// Enters one level of nesting. Returns `false`, after reporting the
    /// nesting and skipping the nested text, when the limit is reached.
    fn enter(&mut self) -> bool {
        if self.depth >= MAX_DEPTH {
            self.too_deep();
            return false;
        }
        self.depth += 1;
        true
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn too_deep(&mut self) {
        self.failure.get_or_insert(Failure::Final);
        self.error(
            "E0211",
            self.current_span(),
            format!("nesting is deeper than the limit of {MAX_DEPTH} levels"),
            Some("split the code into smaller parts with `let` bindings".to_owned()),
        );
        self.skip_to_separator();
    }

    /// Skips tokens up to the next separator or closing delimiter that is
    /// not nested in the skipped text, and wraps them in an error node.
    fn skip_to_separator(&mut self) {
        use TokenKind as T;
        let mut balance = 0usize;
        let mut started = false;
        loop {
            match self.current() {
                T::Eof => break,
                T::LBrace | T::LBracket | T::LParen => balance += 1,
                T::RBrace | T::RBracket | T::RParen => {
                    if balance == 0 {
                        break;
                    }
                    balance -= 1;
                }
                T::Newline | T::Comma if balance == 0 => break,
                _ => {}
            }
            if !started {
                self.start_node(NodeKind::Error);
                started = true;
            }
            self.bump();
            self.stop();
        }
        if started {
            self.finish_node();
        }
    }

    /// Wraps the current token in an error node.
    fn bump_error(&mut self) {
        if self.at(TokenKind::Eof) {
            return;
        }
        self.start_node(NodeKind::Error);
        self.bump();
        self.finish_node();
    }

    /// Parses the elements of a `{ }` or `[ ]` sequence after its opener,
    /// separated by line feeds and commas, and then its closer.
    fn sequence(
        &mut self,
        opener: usize,
        closer: TokenKind,
        what: &str,
        mut element: impl FnMut(&mut Self),
    ) {
        let mut after_element = false;
        loop {
            self.separators(after_element, what);
            let kind = self.current();
            if kind == closer || kind == TokenKind::Eof || self.closes_outer(kind) {
                break;
            }
            after_element = true;
            if is_closer(kind) {
                self.expected(what);
                self.bump_error();
                continue;
            }
            self.element(&mut element);
            let kind = self.current();
            let separated = matches!(kind, TokenKind::Newline | TokenKind::Comma | TokenKind::Eof);
            if !separated && kind != closer && !self.closes_outer(kind) {
                self.expected(&format!("a line break, `,` or `{}`", closer_text(closer)));
                self.skip_to_separator();
            }
        }
        self.close(opener, closer);
    }

    /// Parses the elements of a `( )` list after its opener, separated by
    /// single commas, and then its closer.
    fn comma_list(
        &mut self,
        opener: usize,
        closer: TokenKind,
        what: &str,
        mut element: impl FnMut(&mut Self),
    ) {
        loop {
            let kind = self.current();
            if kind == closer || kind == TokenKind::Eof || self.closes_outer(kind) {
                break;
            }
            if is_closer(kind) || kind == TokenKind::Comma {
                self.expected(what);
                self.bump_error();
                continue;
            }
            self.element(&mut element);
            let kind = self.current();
            if kind == TokenKind::Comma {
                self.bump();
                self.recovering = false;
            } else if kind != closer && kind != TokenKind::Eof && !self.closes_outer(kind) {
                self.expected(&format!("`,` or `{}`", closer_text(closer)));
                self.skip_to_separator();
            }
        }
        self.close(opener, closer);
    }

    /// Parses one element of a sequence, and skips a token when the element
    /// consumed nothing, so that every sequence makes progress.
    fn element(&mut self, element: &mut impl FnMut(&mut Self)) {
        let start = self.next;
        element(self);
        if self.next == start {
            self.bump_error();
        }
    }

    /// Bumps the line feeds and the single `,` that separate elements.
    /// Passing one ends error recovery. A `,` before the first element, or
    /// a second `,` in a row, is reported as a missing `what`.
    fn separators(&mut self, after_element: bool, what: &str) {
        let mut comma = !after_element;
        loop {
            match self.current() {
                TokenKind::Comma if comma => {
                    self.expected(what);
                    self.bump_error();
                }
                TokenKind::Newline | TokenKind::Comma => {
                    comma |= self.at(TokenKind::Comma);
                    self.bump();
                    self.recovering = false;
                }
                _ => break,
            }
        }
    }

    /// Bumps line feeds when the first token after them is one of `kinds`.
    fn skip_newlines_before(&mut self, kinds: &[TokenKind]) {
        let mut index = self.next;
        let mut count = 0;
        while index < self.limit && self.tokens.kind(index) == TokenKind::Newline {
            index = self.next_index(index + 1);
            count += 1;
        }
        if count > 0 && index < self.limit && kinds.contains(&self.tokens.kind(index)) {
            for _ in 0..count {
                self.bump();
            }
        }
    }

    /// Reports an error that leaves the parser unsure of the structure.
    /// Errors are suppressed until the next separator.
    fn error(&mut self, code: &'static str, span: Span, message: String, help: Option<String>) {
        let found = self.real_next();
        self.failure.get_or_insert(Failure::At(found));
        if !self.recovering {
            self.diagnostics
                .push(Diagnostic::error(code, span, message).with_optional_help(help));
        }
        self.recovering = true;
    }

    /// Reports an error after which parsing continues as if the text were
    /// valid.
    fn soft_error(
        &mut self,
        code: &'static str,
        span: Span,
        message: String,
        help: Option<String>,
    ) {
        self.failure.get_or_insert(Failure::Final);
        if !self.recovering {
            self.diagnostics
                .push(Diagnostic::error(code, span, message).with_optional_help(help));
        }
    }

    /// Reports that `what` was expected at the current token.
    fn expected(&mut self, what: &str) {
        self.expected_with(what, self.operator_hint());
    }

    fn expected_with(&mut self, what: &str, help: Option<Hint>) {
        self.unexpected(
            "E0210",
            |found| format!("expected {what}, found {found}"),
            help,
        );
    }

    /// Returns a hint when an operand ends before the current token and the
    /// two tokens around that place read as an operator written as a word.
    fn operator_hint(&self) -> Option<Hint> {
        let end = self.operand_end.filter(|&end| end == self.pos)?;
        let current = self.current_text();
        let (word, place) = if matches!(current, "and" | "or") && self.nth(1).starts_expression() {
            (current, self.current_span())
        } else if self.bare_not == Some(end) && self.current().starts_expression() {
            let place = Span {
                start: self.tokens.start(end - 1),
                end: self.current_span().start,
            };
            ("not", place)
        } else {
            return None;
        };
        let (_, operator, help) = OPERATOR_WORDS.iter().find(|(name, ..)| *name == word)?;
        let (help, operator) = ((*help).to_owned(), (*operator).to_owned());
        let between = &self.source[self.tokens.span(end - 1).end..self.current_span().start];
        let edits = match between.trim().is_empty() {
            true => vec![(place, operator)],
            false => Vec::new(),
        };
        Some(Hint { help, edits })
    }

    /// Removes the hints about words written as operators when the file
    /// binds the word, because the word is a name there.
    fn drop_hints_for_bound_words(&mut self) {
        for ((.., hint), bound) in OPERATOR_WORDS.into_iter().zip(self.bound_words) {
            if bound {
                self.proposals.retain(|proposal| proposal.title != hint);
                for diagnostic in &mut self.diagnostics {
                    if diagnostic.help.as_deref() == Some(hint) {
                        diagnostic.help = None;
                    }
                }
            }
        }
    }

    /// Notes that the file binds the name at the current token, when the
    /// name is a word that others write as an operator.
    fn note_binding(&mut self) {
        let name = self.current_text();
        if let Some(i) = OPERATOR_WORDS.iter().position(|(word, ..)| *word == name) {
            self.bound_words[i] = true;
        }
    }

    /// Returns what to write in place of the conditional `a ? b : c` whose
    /// `?` is the current token. The hint has the whole expression when each
    /// of its three parts is one token and nothing else belongs to them.
    fn conditional_hint(&self) -> Option<Hint> {
        use TokenKind as T;
        let (start, end) = self.last_expr.filter(|&(_, end)| end == self.pos)?;
        let first = self.nth(1);
        // `x? {` and `x? [` read as a postfix operator, not as a
        // conditional.
        if !first.starts_expression() || matches!(first, T::LBrace | T::LBracket) {
            return None;
        }
        let single = |kind| {
            matches!(
                kind,
                T::Ident
                    | T::Int
                    | T::Float
                    | T::Bytes
                    | T::Path
                    | T::TrueKw
                    | T::FalseKw
                    | T::NoneKw
            )
        };
        let whole = end - start == 1
            && matches!(self.tokens.kind(start), T::Ident | T::TrueKw | T::FalseKw)
            && single(first)
            && self.nth(2) == T::Colon
            && single(self.nth(3))
            && matches!(
                self.nth(4),
                T::Newline | T::Eof | T::Comma | T::RParen | T::RBracket | T::RBrace
            );
        if !whole {
            return Some("write `if ... { ... } else { ... }`".into());
        }
        let (then, other) = (self.nth_index(1), self.nth_index(3));
        let help = format!(
            "write `if {} {{ {} }} else {{ {} }}`",
            self.text(start),
            self.text(then),
            self.text(other)
        );
        let [condition, then, other] = [start, then, other].map(|index| self.tokens.span(index));
        let gap = |from: usize, to: usize| Span {
            start: from,
            end: to,
        };
        let edits = vec![
            (gap(condition.start, condition.start), "if ".to_owned()),
            (gap(condition.end, then.start), " { ".to_owned()),
            (gap(then.end, other.start), " } else { ".to_owned()),
            (gap(other.end, other.end), " }".to_owned()),
        ];
        // A comment between the parts would be lost.
        let kept = |(span, _): &(Span, String)| !self.source[span.range()].contains('#');
        Some(match edits.iter().all(kept) {
            true => Hint { help, edits },
            false => help.into(),
        })
    }

    /// Reports the current token with a message built from its description.
    /// A lexical error token has its own diagnostic already, so it only
    /// starts error recovery.
    fn unexpected(
        &mut self,
        code: &'static str,
        message: impl FnOnce(String) -> String,
        help: Option<Hint>,
    ) {
        let index = self.real_next();
        let span = self.tokens.span(index);
        if self.tokens.kind(index) == TokenKind::Error {
            if !self.recovering
                && self.text(index) == "?"
                && let Some(help) = self.conditional_hint()
            {
                self.lexical_help.push((span.start, help));
            }
            self.recovering = true;
            return;
        }
        let found = self.describe(index);
        let hint = help.filter(|_| !self.recovering);
        self.error(
            code,
            span,
            message(found),
            hint.as_ref().map(|hint| hint.help.clone()),
        );
        if let Some(hint) = hint
            && let Some(diagnostic) = self.diagnostics.last()
        {
            self.proposals.extend(hint.proposal(diagnostic));
        }
    }

    /// Bumps a name, or reports that `what` was expected.
    fn name(&mut self, what: &str) {
        if is_name(self.current()) {
            self.bump();
        } else {
            self.expected(what);
        }
    }

    /// Returns how `text`, which this parser read, ends.
    fn ending(&self, text: &str) -> Ending {
        let Some(Failure::At(index)) = self.failure else {
            return match self.layout.open_strings {
                0 => Ending::Complete,
                _ => self.open_ending(),
            };
        };
        let continues = |token: &&str| {
            let text = format!("{text}{token}");
            let watch = Watch::never();
            unrefuted(&text, &watch).is_some_and(|parser| match parser.failure {
                Some(Failure::At(index)) => parser.tokens.kind(index) == TokenKind::Eof,
                _ => true,
            })
        };
        match self.tokens.kind(index) {
            TokenKind::Eof => self.open_ending(),
            TokenKind::Newline if CONTINUATIONS.iter().any(continues) => Ending::Open,
            _ => Ending::Complete,
        }
    }

    /// Returns how the text ends when more of it is missing.
    fn open_ending(&self) -> Ending {
        match self.layout.in_string {
            true => Ending::InString,
            false => Ending::Open,
        }
    }

    /// Returns the index of the next token the grammar would see without
    /// the limit, for describing what was found.
    fn real_next(&self) -> usize {
        let last = self.tokens.len() - 1;
        let mut index = self.next;
        while index < last && self.layout.skipped[index] {
            index += 1;
        }
        index.min(last)
    }

    fn describe(&self, index: usize) -> String {
        use TokenKind as T;
        match self.tokens.kind(index) {
            T::Newline => "a line break".to_owned(),
            T::Eof => "the end of the file".to_owned(),
            T::StrStart | T::MStrStart | T::RawStrStart | T::RawMStrStart => "a string".to_owned(),
            T::InterpEnd => "`}`".to_owned(),
            _ => format!("`{}`", self.text(index)),
        }
    }
}

/// Facts about the token stream that depend on more than one token: which
/// line feeds the grammar ignores, and where strings and interpolations
/// end.
struct Layout {
    /// Whether the grammar does not see each token: whitespace, comments and
    /// the line feeds that it ignores.
    skipped: Vec<bool>,
    /// For the start of a string, the index one past its last token. For
    /// `#{`, the index of its `}`, or of the token before which it was cut
    /// off by the end of the line or file.
    ends: Vec<u32>,
    /// The number of strings that are open at the end of the text.
    open_strings: usize,
    /// Whether the end of the text is a part of the innermost of them, and
    /// not of an interpolation.
    in_string: bool,
    /// The index of the token that opened the outermost bracket, string or
    /// interpolation that is open at the end of the text.
    outermost: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    Paren,
    Brace,
    Bracket,
    Interp(usize),
    Str { start: usize, single_line: bool },
}

impl Open {
    fn bracket_slot(self) -> Option<usize> {
        match self {
            Self::Paren => Some(0),
            Self::Brace => Some(1),
            Self::Bracket => Some(2),
            _ => None,
        }
    }
}

impl Layout {
    fn new(kinds: &[TokenKind], watch: &Watch<'_>) -> Self {
        use TokenKind as T;
        let mut layout = Self {
            skipped: vec![false; kinds.len()],
            ends: vec![0; kinds.len()],
            open_strings: 0,
            in_string: false,
            outermost: None,
        };
        // Each entry counts the open brackets of each kind from the nearest
        // string or interpolation up to and including it, so that a closer
        // finds its opener in constant time and never crosses a string.
        let mut stack: Vec<(Open, [usize; 3])> = Vec::new();
        let mut single_line_strings = 0usize;
        let mut previous: Option<TokenKind> = None;
        let mut pending: Vec<usize> = Vec::new();
        let mut outermost = 0;

        for (index, &kind) in kinds.iter().enumerate() {
            if index % PIECE == 0 && watch.stopped_now() {
                break;
            }
            if kind.is_trivia() {
                layout.skipped[index] = true;
                continue;
            }
            if pending.is_empty() && !shapes(kind) {
                previous = Some(kind);
                continue;
            }
            if kind == T::Newline {
                while single_line_strings > 0 {
                    layout.pop(&mut stack, &mut single_line_strings, index);
                }
                let in_parens = matches!(stack.last(), Some((Open::Paren | Open::Interp(_), _)));
                if in_parens || previous.is_some_and(continues_after) {
                    layout.skipped[index] = true;
                } else {
                    pending.push(index);
                }
                continue;
            }
            if continues_before(kind) {
                for &newline in &pending {
                    layout.skipped[newline] = true;
                }
            }
            pending.clear();
            let mut push = |stack: &mut Vec<(Open, [usize; 3])>, open: Open| {
                if stack.is_empty() {
                    outermost = index;
                }
                let mut counts = match (open, stack.last()) {
                    (Open::Interp(_) | Open::Str { .. }, _) | (_, None) => [0; 3],
                    (_, Some(&(_, counts))) => counts,
                };
                if let Some(slot) = open.bracket_slot() {
                    counts[slot] += 1;
                }
                stack.push((open, counts));
            };
            match kind {
                T::LParen => push(&mut stack, Open::Paren),
                T::LBrace => push(&mut stack, Open::Brace),
                T::LBracket => push(&mut stack, Open::Bracket),
                T::RParen | T::RBrace | T::RBracket => {
                    let slot = match kind {
                        T::RParen => 0,
                        T::RBrace => 1,
                        _ => 2,
                    };
                    if stack.last().is_some_and(|&(_, counts)| counts[slot] > 0) {
                        while let Some((open, _)) = stack.pop() {
                            if open.bracket_slot() == Some(slot) {
                                break;
                            }
                        }
                    }
                }
                T::InterpStart => push(&mut stack, Open::Interp(index)),
                T::InterpEnd => {
                    if stack
                        .iter()
                        .any(|&(open, _)| matches!(open, Open::Interp(_)))
                    {
                        while let Some(open) =
                            layout.pop(&mut stack, &mut single_line_strings, index)
                        {
                            if matches!(open, Open::Interp(_)) {
                                break;
                            }
                        }
                    }
                }
                T::StrStart | T::RawStrStart => {
                    single_line_strings += 1;
                    push(
                        &mut stack,
                        Open::Str {
                            start: index,
                            single_line: true,
                        },
                    );
                }
                T::MStrStart | T::RawMStrStart => push(
                    &mut stack,
                    Open::Str {
                        start: index,
                        single_line: false,
                    },
                ),
                T::StrEnd | T::MStrEnd => {
                    if stack
                        .iter()
                        .any(|&(open, _)| matches!(open, Open::Str { .. }))
                    {
                        while let Some(open) =
                            layout.pop(&mut stack, &mut single_line_strings, index + 1)
                        {
                            if matches!(open, Open::Str { .. }) {
                                break;
                            }
                        }
                    }
                }
                T::Eof => {
                    let is_string = |(open, _): &_| matches!(open, Open::Str { .. });
                    layout.open_strings = stack.iter().filter(|open| is_string(open)).count();
                    layout.in_string = stack.last().is_some_and(is_string);
                    layout.outermost = (!stack.is_empty()).then_some(outermost);
                    while layout
                        .pop(&mut stack, &mut single_line_strings, index)
                        .is_some()
                    {}
                }
                _ => {}
            }
            previous = Some(kind);
        }
        layout
    }

    /// Pops the innermost open construct. A string or interpolation popped
    /// here ends at `end`.
    fn pop(
        &mut self,
        stack: &mut Vec<(Open, [usize; 3])>,
        single_line_strings: &mut usize,
        end: usize,
    ) -> Option<Open> {
        let (open, _) = stack.pop()?;
        match open {
            Open::Interp(start) => self.ends[start] = end as u32,
            Open::Str { start, single_line } => {
                self.ends[start] = end as u32;
                if single_line {
                    *single_line_strings -= 1;
                }
            }
            _ => {}
        }
        Some(open)
    }
}

/// Returns whether a line feed after `kind` is ignored, because an
/// expression cannot end with it.
pub(crate) fn continues_after(kind: TokenKind) -> bool {
    use TokenKind as T;
    matches!(
        kind,
        T::LBrace
            | T::LBracket
            | T::LParen
            | T::Comma
            | T::Eq
            | T::Dot
            | T::QuestionDot
            | T::QuestionQuestion
            | T::Colon
            | T::Arrow
            | T::FatArrow
            | T::Pipe
            | T::Plus
            | T::Minus
            | T::Star
            | T::Slash
            | T::Percent
            | T::PlusPlus
            | T::EqEq
            | T::NotEq
            | T::Lt
            | T::LtEq
            | T::GtEq
            | T::AndAnd
            | T::OrOr
            | T::Bang
            | T::TryKw
            | T::InKw
            | T::ElseKw
            | T::WhereKw
            | T::ImportKw
            | T::IncludeKw
            | T::AsKw
    )
}

/// Returns whether a line feed before `kind` is ignored, because a
/// statement cannot start with it.
pub(crate) fn continues_before(kind: TokenKind) -> bool {
    use TokenKind as T;
    matches!(
        kind,
        T::Dot
            | T::QuestionDot
            | T::QuestionQuestion
            | T::AndAnd
            | T::OrOr
            | T::PlusPlus
            | T::ElseKw
            | T::Pipe
            | T::FatArrow
    )
}

/// Returns whether `kind` is a line feed, starts or ends a bracket, a string or
/// an interpolation, or ends the file.
fn shapes(kind: TokenKind) -> bool {
    use TokenKind as T;
    matches!(
        kind,
        T::Newline
            | T::LParen
            | T::LBrace
            | T::LBracket
            | T::RParen
            | T::RBrace
            | T::RBracket
            | T::InterpStart
            | T::InterpEnd
            | T::StrStart
            | T::RawStrStart
            | T::MStrStart
            | T::RawMStrStart
            | T::StrEnd
            | T::MStrEnd
            | T::Eof
    )
}

fn is_string_start(kind: TokenKind) -> bool {
    use TokenKind as T;
    matches!(
        kind,
        T::StrStart | T::MStrStart | T::RawStrStart | T::RawMStrStart
    )
}

/// Returns whether `kind` is an identifier, which the grammar accepts as a
/// name whatever its case.
fn is_name(kind: TokenKind) -> bool {
    matches!(kind, TokenKind::Ident | TokenKind::TypeIdent)
}

fn opener_of(closer: TokenKind) -> Option<TokenKind> {
    use TokenKind as T;
    match closer {
        T::RParen => Some(T::LParen),
        T::RBracket => Some(T::LBracket),
        T::RBrace => Some(T::LBrace),
        _ => None,
    }
}

fn is_closer(kind: TokenKind) -> bool {
    opener_of(kind).is_some()
}

fn opener_text(kind: TokenKind) -> &'static str {
    use TokenKind as T;
    match kind {
        T::LParen => "(",
        T::LBracket => "[",
        _ => "{",
    }
}

fn closer_text(kind: TokenKind) -> &'static str {
    use TokenKind as T;
    match kind {
        T::RParen => ")",
        T::RBracket => "]",
        _ => "}",
    }
}

#[cfg(test)]
#[path = "parser_tests.rs"]
mod tests;
