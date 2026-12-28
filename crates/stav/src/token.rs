//! Tokens produced by the lexer.

use crate::edition::Edition;
use crate::span::Span;

/// One token of source text: its kind and the exact bytes it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token {
    /// What the token is.
    pub kind: TokenKind,
    /// The bytes of the source text the token covers.
    pub span: Span,
}

impl Token {
    /// Returns the text of the token.
    ///
    /// # Panics
    ///
    /// Panics if `source` is not the text the token was lexed from and the
    /// span is out of bounds or splits a character there.
    pub fn text(self, source: &str) -> &str {
        &source[self.span.range()]
    }
}

/// The tokens of one text in source order. Each one ends where the next one
/// starts, so only the starts are kept. They fit 32 bits, because no text is
/// longer than [`MAX_SOURCE_LIMIT`](crate::MAX_SOURCE_LIMIT).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tokens {
    kinds: Vec<TokenKind>,
    /// The start of every token and, once the list is ended, the end of the
    /// last one.
    starts: Vec<u32>,
}

impl Tokens {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        Self {
            kinds: Vec::with_capacity(capacity),
            starts: Vec::with_capacity(capacity),
        }
    }

    #[inline]
    pub(crate) fn push(&mut self, kind: TokenKind, start: usize) {
        self.kinds.push(kind);
        self.starts.push(start as u32);
    }

    /// Adds the [`TokenKind::Eof`] of a text of `len` bytes, after which the
    /// spans can be read.
    pub(crate) fn end(&mut self, len: usize) {
        self.push(TokenKind::Eof, len);
        self.starts.push(len as u32);
    }

    /// Removes the [`TokenKind::Eof`] that [`Tokens::end`] added.
    pub(crate) fn drop_eof(&mut self) {
        self.kinds.pop();
        self.starts.pop();
    }

    pub(crate) fn len(&self) -> usize {
        self.kinds.len()
    }

    pub(crate) fn kinds(&self) -> &[TokenKind] {
        &self.kinds
    }

    #[inline]
    pub(crate) fn kind(&self, index: usize) -> TokenKind {
        self.kinds[index]
    }

    #[inline]
    pub(crate) fn start(&self, index: usize) -> usize {
        self.starts[index] as usize
    }

    pub(crate) fn span(&self, index: usize) -> Span {
        Span {
            start: self.start(index),
            end: self.start(index + 1),
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Token> {
        let mut end = 0;
        self.kinds.iter().enumerate().map(move |(index, &kind)| {
            let start = end;
            end = self.start(index + 1);
            Token {
                kind,
                span: Span { start, end },
            }
        })
    }
}

/// The kind of a [`Token`].
///
/// A kind describes the shape of the text. A token with the right shape but
/// an invalid value, such as an integer that does not fit in a signed 64-bit
/// integer, keeps
/// its kind and comes with a diagnostic. Text that forms no token at all is
/// a [`TokenKind::Error`] token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// A run of spaces and tabs.
    Whitespace,
    /// A comment from `#` up to the end of the line, excluding the line feed.
    Comment,
    /// A comment starting with `##` followed by a space or the end of the
    /// line. It documents the declaration or field that follows it.
    DocComment,
    /// A single line feed. Consecutive line feeds, with whitespace and
    /// comments between them, are separate tokens.
    Newline,

    /// An identifier such as `name`, `app-utils` or `ciphers1.1`.
    ///
    /// Identifiers are ASCII. A `-` belongs to an identifier when a letter,
    /// digit or `_` follows it directly, and a `.` belongs to it when a digit
    /// follows it directly. `a-b` is therefore one identifier and `a - b` is
    /// a subtraction.
    ///
    /// An identifier is at most 255 bytes long. A longer one keeps its kind
    /// and comes with a diagnostic.
    Ident,
    /// An identifier that starts with an uppercase ASCII letter, such as
    /// `Str` or `Apache-2.0`.
    TypeIdent,
    /// An identifier directly followed by a version part, a variant part
    /// or an option-constraint group, or by any combination, such as
    /// `name@1.2`, `name:static`, `name@1.2:static` or `name{a,!b=c}`.
    ///
    /// The version part is `@` followed by letters, digits, `.`, `_` and `~`.
    /// The variant part is `:` followed by a lowercase letter and then
    /// lowercase letters, digits and `_`. A `:` followed by anything else,
    /// for example a space, is a [`TokenKind::Colon`]. The constraint
    /// group is a flat `{...}` on the same line whose braces and `#`
    /// stay unquoted and whose `"` literals may hold either.
    SymWord,
    /// An integer such as `42`, `0x1f`, `0o755`, `0b1010` or `1_000`.
    ///
    /// A `_` may separate two digits. Anywhere else it makes the literal an
    /// [`TokenKind::Error`] token.
    Int,
    /// A float such as `0.5`, `1.0e-3` or `2e10`.
    ///
    /// A `_` may separate two digits, as in a [`TokenKind::Int`].
    Float,
    /// A byte literal in escaped ASCII or padded base64 form.
    Bytes,
    /// A relative path such as `./fix.patch` or `../files/a.conf`.
    ///
    /// After `./` or `../`, a path continues with ASCII letters, digits and
    /// `.`, `_`, `-`, `+`, `@` and `/`. It ends at any other character, so
    /// `[./a,./b]` holds two paths.
    Path,

    /// `"`, opening a single-line string.
    StrStart,
    /// `"""`, opening a multi-line string.
    MStrStart,
    /// `r"`, opening a raw single-line string.
    RawStrStart,
    /// `r"""`, opening a raw multi-line string.
    RawMStrStart,
    /// Literal text inside a string. Its bytes are part of the string value
    /// exactly as written.
    StrText,
    /// A backslash escape inside a string, such as `\n` or `\u{1F600}`. It
    /// stands for the one character it denotes. In multi-line strings that
    /// are not raw, the only escape is `\#` directly before `{`, standing for
    /// `#`. Raw strings have no escapes.
    StrEscape,
    /// Layout of a multi-line string that is not part of its value: the line
    /// feed after the opening delimiter, the common indentation at the start
    /// of each line, and the whitespace of lines that hold only whitespace.
    StrLayout,
    /// `#{`, starting an interpolated expression inside a string.
    InterpStart,
    /// `}`, ending an interpolated expression.
    InterpEnd,
    /// `"`, closing a single-line or raw single-line string.
    StrEnd,
    /// `"""`, closing a multi-line or raw multi-line string.
    MStrEnd,

    /// The keyword `let`.
    LetKw,
    /// The keyword `fn`.
    FnKw,
    /// The keyword `struct`.
    StructKw,
    /// The keyword `type`.
    TypeKw,
    /// The keyword `match`.
    MatchKw,
    /// The keyword `try`.
    TryKw,
    /// The keyword `if`.
    IfKw,
    /// The keyword `else`.
    ElseKw,
    /// The keyword `for`.
    ForKw,
    /// The keyword `in`.
    InKw,
    /// The keyword `import`.
    ImportKw,
    /// The keyword `include`.
    IncludeKw,
    /// The keyword `as`.
    AsKw,
    /// The keyword `part`.
    PartKw,
    /// The keyword `self`.
    SelfKw,
    /// The keyword `true`.
    TrueKw,
    /// The keyword `false`.
    FalseKw,
    /// The keyword `none`.
    NoneKw,
    /// The keyword `absent`.
    AbsentKw,
    /// The keyword `where`.
    WhereKw,
    /// The keyword `block`.
    BlockKw,
    /// The keyword `probe`, which only the files of the probe edition of
    /// the unit tests reserve.
    #[cfg(test)]
    ProbeKw,

    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `[`
    LBracket,
    /// `]`
    RBracket,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `,`
    Comma,
    /// `=`
    Eq,
    /// `.`
    Dot,
    /// `?.`
    QuestionDot,
    /// `??`
    QuestionQuestion,
    /// `:`
    Colon,
    /// `->`
    Arrow,
    /// `=>`
    FatArrow,
    /// `..`
    DotDot,
    /// `..=`
    DotDotEq,
    /// `|`
    Pipe,
    /// `+`
    Plus,
    /// `-`
    Minus,
    /// `*`
    Star,
    /// `/`
    Slash,
    /// `%`
    Percent,
    /// `++`
    PlusPlus,
    /// `==`
    EqEq,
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
    /// `&&`
    AndAnd,
    /// `||`
    OrOr,
    /// `!`
    Bang,

    /// Text that forms no valid token.
    ///
    /// A diagnostic covers every error token, with one exception: a file
    /// gets a single diagnostic for all of its carriage returns, at the
    /// first one.
    Error,
    /// The end of the source. It is always the last token and covers no text.
    Eof,
}

impl TokenKind {
    /// Returns whether the token carries no meaning for the parser and only
    /// matters for reproducing the source: whitespace and comments.
    ///
    /// Line feeds are not trivia, because they separate statements and
    /// entries.
    pub fn is_trivia(self) -> bool {
        matches!(self, Self::Whitespace | Self::Comment | Self::DocComment)
    }

    /// Returns whether an expression can start with the token.
    pub(crate) fn starts_expression(self) -> bool {
        use TokenKind as T;
        matches!(
            self,
            T::Ident
                | T::TypeIdent
                | T::SymWord
                | T::Int
                | T::Float
                | T::Bytes
                | T::Path
                | T::StrStart
                | T::MStrStart
                | T::RawStrStart
                | T::RawMStrStart
                | T::TrueKw
                | T::FalseKw
                | T::NoneKw
                | T::AbsentKw
                | T::SelfKw
                | T::LBracket
                | T::LBrace
                | T::LParen
                | T::LetKw
                | T::FnKw
                | T::IfKw
                | T::MatchKw
                | T::PartKw
                | T::Bang
                | T::Minus
                | T::TryKw
        )
    }

    /// Returns the keyword that `word` is in the files of `edition`, or
    /// `None` when it is a name there.
    pub(crate) fn keyword(word: &str, edition: Edition) -> Option<Self> {
        let keyword = match word {
            "let" => Self::LetKw,
            "fn" => Self::FnKw,
            "struct" => Self::StructKw,
            "type" => Self::TypeKw,
            "match" => Self::MatchKw,
            "try" => Self::TryKw,
            "if" => Self::IfKw,
            "else" => Self::ElseKw,
            "for" => Self::ForKw,
            "in" => Self::InKw,
            "import" => Self::ImportKw,
            "include" => Self::IncludeKw,
            "as" => Self::AsKw,
            "part" => Self::PartKw,
            "self" => Self::SelfKw,
            "true" => Self::TrueKw,
            "false" => Self::FalseKw,
            "none" => Self::NoneKw,
            "absent" => Self::AbsentKw,
            "where" => Self::WhereKw,
            "block" => Self::BlockKw,
            #[cfg(test)]
            "probe" => Self::ProbeKw,
            _ => return None,
        };
        (keyword.reserved_since() <= edition).then_some(keyword)
    }

    /// Returns the first edition whose files read the keyword as one.
    fn reserved_since(self) -> Edition {
        #[cfg(test)]
        if self == Self::ProbeKw {
            return Edition::PROBE;
        }
        Edition::FIRST
    }
}
