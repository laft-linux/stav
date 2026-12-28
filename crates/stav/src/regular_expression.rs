//! Regular expressions that match whole strings, and what they cost.
//!
//! A short pattern can need much work and memory, because it repeats its
//! parts and because one class can stand for hundreds of ranges. So a pattern
//! is measured on its syntax, before a class is expanded and before anything
//! is compiled. The weights are fixed and do not follow the tables of Unicode,
//! so a program costs the same with every version of them.

use std::fmt;

use regex_automata::nfa::thompson::{NFA, WhichCaptures};
use regex_automata::util::primitives::PatternID;
use regex_syntax::ast::{
    Ast, ClassPerlKind, ClassSet, ClassSetItem, Flag, GroupKind, RepetitionKind, RepetitionRange,
    parse::Parser,
};
use regex_syntax::hir::{Hir, Look, translate::Translator};

use self::automaton::Automaton;
pub(crate) use self::matcher::Scratch;
use crate::watch::Stopped;

mod automaton;
mod matcher;

/// The most bytes the text of a pattern may have.
const MAX_TEXT: usize = 128 * 1024;

/// The largest size a pattern may have when nothing in it is repeated.
const MAX_WRITTEN: u64 = 500_000;

/// The most memory the compiled form of a pattern may take, in bytes.
const MAX_COMPILED: usize = 1 << 20;

/// The most steps that compiling one pattern costs. A larger pattern is
/// refused by the size of its compiled form.
const MAX_STEPS: u64 = 500_000;

/// The bytes that every pattern counts.
const PATTERN_BYTES: u64 = 4096;

/// The bytes that a pattern counts for each step of its compilation.
const STEP_BYTES: u64 = 32;

/// The bytes that one group counts for each unit of the width of a pattern.
const GROUP_BYTES: u64 = 32;

/// The size of an item of a class that stands for a property of Unicode,
/// which grows where case is ignored.
const PROPERTY: u64 = 3_000;
const PROPERTY_IGNORING_CASE: u64 = 20_000;

/// Why a text is no pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Invalid {
    /// The syntax is wrong, in the way the text says.
    Syntax(String),
    /// The pattern crosses the limit that the text names.
    Limit(&'static str),
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(reason) => f.write_str(reason),
            Self::Limit(limit) => f.write_str(limit),
        }
    }
}

/// The steps and bytes that a piece of work counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Charge {
    /// The steps, which count toward `Limits::steps`.
    pub(crate) steps: u64,
    /// The bytes, which count toward `Limits::value_bytes`.
    pub(crate) bytes: u64,
}

/// A pattern whose syntax is right and which is measured, but not compiled.
#[derive(Debug)]
pub(crate) struct Parsed<'t> {
    text: &'t str,
    ast: Ast,
    measure: Measure,
}

impl<'t> Parsed<'t> {
    /// Reads the syntax of `text` and measures it.
    ///
    /// # Errors
    ///
    /// Returns what is wrong with the syntax, or the limit that the length
    /// or the written size crosses.
    pub(crate) fn new(text: &'t str) -> Result<Self, Invalid> {
        if text.len() > MAX_TEXT {
            return Err(Invalid::Limit("its text is longer than 128 KiB"));
        }
        let ast = Parser::new()
            .parse(text)
            .map_err(|error| Invalid::Syntax(error.kind().to_string()))?;
        let measure = crate::eval::grow(|| Measure::of(&ast, &mut false));
        if measure.written > MAX_WRITTEN {
            return Err(Invalid::Limit("its written size is larger than 500000"));
        }
        Ok(Self { text, ast, measure })
    }

    /// Returns what compiling the pattern costs, the reading of its text
    /// included.
    pub(crate) fn charge(&self) -> Charge {
        let read = read_charge(self.text);
        let steps = self.measure.size.max(read.steps).min(MAX_STEPS);
        Charge {
            steps,
            bytes: read.bytes + STEP_BYTES * steps,
        }
    }

    /// Compiles the pattern.
    ///
    /// # Errors
    ///
    /// Returns what is wrong with a class of the pattern, or the limit that
    /// its compiled form crosses.
    pub(crate) fn compile(self) -> Result<Pattern, Invalid> {
        let pattern = Translator::new()
            .translate(self.text, &self.ast)
            .map_err(|error| Invalid::Syntax(error.kind().to_string()))?;
        let whole = Hir::concat(vec![Hir::look(Look::Start), pattern, Hir::look(Look::End)]);
        let config = NFA::config()
            .nfa_size_limit(Some(MAX_COMPILED))
            .which_captures(WhichCaptures::All);
        let nfa = NFA::compiler()
            .configure(config)
            .build_from_hir(&whole)
            .map_err(|error| match error.size_limit() {
                Some(_) => Invalid::Limit("its compiled form is larger than 1 MiB"),
                None => Invalid::Syntax(error.to_string()),
            })?;
        Ok(Pattern {
            text: self.text.into(),
            charge: self.charge(),
            width: self.measure.width,
            groups: self.measure.groups,
            nfa,
            automaton: Automaton::default(),
        })
    }
}

/// Returns what reading the syntax of `text` costs, whether it is right or
/// not.
pub(crate) fn read_charge(text: &str) -> Charge {
    let len = text.len() as u64;
    Charge {
        steps: len,
        bytes: PATTERN_BYTES + len,
    }
}

/// A compiled regular expression that matches whole strings.
///
/// The checker validates literal patterns, the evaluator compiles computed
/// ones and a data reader prepares the patterns of its schema with this one
/// type, so all of them accept the same patterns.
#[derive(Debug)]
pub(crate) struct Pattern {
    text: Box<str>,
    charge: Charge,
    width: u64,
    groups: u64,
    nfa: NFA,
    automaton: Automaton,
}

impl Pattern {
    /// Compiles `text`.
    ///
    /// # Errors
    ///
    /// Returns what is wrong with the syntax, or the limit that the pattern
    /// crosses.
    pub(crate) fn new(text: &str) -> Result<Self, Invalid> {
        Parsed::new(text)?.compile()
    }

    /// Returns the pattern as it is written.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    /// Returns what compiling the pattern cost.
    pub(crate) fn charge(&self) -> Charge {
        self.charge
    }

    /// Returns how many places of the pattern can read a byte at once.
    pub(crate) fn width(&self) -> u64 {
        self.width
    }

    /// Returns the steps of a match against `text`.
    pub(crate) fn match_steps(&self, text: &str) -> u64 {
        (text.len() as u64).saturating_mul(self.width).div_ceil(16)
    }

    /// Returns the steps of a match against `text` that finds the groups,
    /// and the bytes that it needs while it runs.
    pub(crate) fn captures_charge(&self, text: &str) -> Charge {
        let steps = self.match_steps(text);
        Charge {
            steps: steps.saturating_add(steps.saturating_mul(self.groups).div_ceil(16)),
            bytes: self
                .width
                .saturating_mul(self.groups)
                .saturating_mul(GROUP_BYTES),
        }
    }

    /// Returns whether the pattern matches the whole of `text`. Asks `stop`
    /// before it starts, and between two states each time it has visited 4096
    /// more, whether to end without an answer.
    ///
    /// # Errors
    ///
    /// Returns [`Stopped`] when `stop` said so.
    pub(crate) fn matches(
        &self,
        text: &str,
        scratch: &mut Scratch,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<bool, Stopped> {
        let (text, steps) = (text.as_bytes(), &mut scratch.steps);
        if let Some(answer) = self.automaton.is_match(&self.nfa, text, steps, stop)? {
            return Ok(answer);
        }
        let found = matcher::run(&self.nfa, text, 0, scratch, stop)?;
        Ok(found.is_some())
    }

    /// Returns the text of every group when the pattern matches the whole of
    /// `text`, which is empty for a group that took no part. Asks `stop` as
    /// [`Pattern::matches`] does.
    ///
    /// # Errors
    ///
    /// Returns [`Stopped`] when `stop` said so.
    pub(crate) fn captures<'t>(
        &self,
        text: &'t str,
        scratch: &mut Scratch,
        stop: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Vec<&'t str>>, Stopped> {
        // The first group is the whole pattern. A group that is repeated zero
        // times is in the text and not in the automaton.
        let groups = self.nfa.group_info().group_len(PatternID::ZERO) - 1;
        let found = matcher::run(&self.nfa, text.as_bytes(), groups, scratch, stop)?;
        Ok(found.map(|groups| {
            let text = |group: Option<_>| group.and_then(|range| text.get(range)).unwrap_or("");
            groups.into_iter().map(text).collect()
        }))
    }
}

impl Scratch {
    /// Returns whether `pattern` matches the whole of `text`, in a match that
    /// nothing ends early.
    pub(crate) fn is_match(&mut self, pattern: &Pattern, text: &str) -> bool {
        pattern.matches(text, self, &mut || false) == Ok(true)
    }
}

/// How much work and memory a part of a pattern needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Measure {
    /// The parts that compiling builds.
    size: u64,
    /// The size with every repetition written once.
    written: u64,
    /// The places that can read a byte at once.
    width: u64,
    /// The groups that are written.
    groups: u64,
}

impl Measure {
    fn new(size: u64, width: u64) -> Self {
        Self {
            size,
            written: size,
            width,
            groups: 0,
        }
    }

    /// Measures `ast`, where `ignores_case` says whether the flag is set. A
    /// flag that the pattern sets holds until the group around it ends.
    fn of(ast: &Ast, ignores_case: &mut bool) -> Self {
        match ast {
            Ast::Empty(_) | Ast::Assertion(_) => Self::new(1, 1),
            Ast::Flags(set) => {
                if let Some(on) = set.flags.flag_state(Flag::CaseInsensitive) {
                    *ignores_case = on;
                }
                Self::new(1, 1)
            }
            Ast::Literal(literal) => {
                let weight = if folds_out_of_ascii(literal.c, *ignores_case) {
                    4
                } else {
                    1
                };
                Self::new(weight, weight)
            }
            Ast::Dot(_) => Self::new(40, 4),
            Ast::ClassPerl(class) => Self::new(perl_size(&class.kind), 4),
            Ast::ClassUnicode(_) => Self::new(property_size(*ignores_case), 4),
            Ast::ClassBracketed(class) => {
                let mut items = Items {
                    size: 0,
                    beyond_ascii: class.negated,
                };
                items.add_set(&class.kind, *ignores_case);
                if items.beyond_ascii {
                    Self::new(items.size.saturating_add(40), 4)
                } else {
                    Self::new(items.size.max(1), 1)
                }
            }
            Ast::Group(group) => {
                let mut inside = *ignores_case;
                if let GroupKind::NonCapturing(flags) = &group.kind
                    && let Some(on) = flags.flag_state(Flag::CaseInsensitive)
                {
                    inside = on;
                }
                let content = Self::of(&group.ast, &mut inside);
                Self {
                    size: content.size.saturating_add(2),
                    written: content.written.saturating_add(2),
                    width: content.width.saturating_add(1),
                    groups: content.groups + u64::from(group.is_capturing()),
                }
            }
            Ast::Repetition(repetition) => {
                let content = Self::of(&repetition.ast, ignores_case);
                let times = match &repetition.op.kind {
                    RepetitionKind::ZeroOrOne
                    | RepetitionKind::ZeroOrMore
                    | RepetitionKind::OneOrMore => 1,
                    RepetitionKind::Range(
                        RepetitionRange::Exactly(times)
                        | RepetitionRange::AtLeast(times)
                        | RepetitionRange::Bounded(_, times),
                    ) => u64::from(*times).max(1),
                };
                Self {
                    size: content.size.saturating_add(1).saturating_mul(times),
                    written: content.written.saturating_add(1),
                    width: content.width.saturating_mul(times),
                    groups: content.groups,
                }
            }
            Ast::Alternation(alternation) => Self::sum(&alternation.asts, ignores_case),
            Ast::Concat(concat) => Self::sum(&concat.asts, ignores_case),
        }
    }

    fn sum(parts: &[Ast], ignores_case: &mut bool) -> Self {
        parts.iter().fold(Self::new(1, 0), |sum, part| {
            let part = Self::of(part, ignores_case);
            Self {
                size: sum.size.saturating_add(part.size),
                written: sum.written.saturating_add(part.written),
                width: sum.width.saturating_add(part.width),
                groups: sum.groups + part.groups,
            }
        })
    }
}

/// The items of a class in brackets.
struct Items {
    size: u64,
    /// Whether the class can hold a character outside ASCII.
    beyond_ascii: bool,
}

impl Items {
    fn add_set(&mut self, set: &ClassSet, ignores_case: bool) {
        match set {
            ClassSet::BinaryOp(operation) => {
                self.add_set(&operation.lhs, ignores_case);
                self.add_set(&operation.rhs, ignores_case);
            }
            ClassSet::Item(item) => self.add(item, ignores_case),
        }
    }

    fn add(&mut self, item: &ClassSetItem, ignores_case: bool) {
        let (size, beyond_ascii) = match item {
            ClassSetItem::Empty(_) => (0, false),
            ClassSetItem::Literal(literal) => (1, folds_out_of_ascii(literal.c, ignores_case)),
            ClassSetItem::Range(range) => {
                let (start, end) = (range.start.c, range.end.c);
                if !end.is_ascii() && ignores_case {
                    let span = u64::from(end).saturating_sub(u64::from(start));
                    (PROPERTY + span / 10, true)
                } else {
                    let letters = start <= 'z' && end >= 'A';
                    (1, !end.is_ascii() || (ignores_case && letters))
                }
            }
            ClassSetItem::Ascii(class) => (1, class.negated || ignores_case),
            ClassSetItem::Unicode(_) => (property_size(ignores_case), true),
            ClassSetItem::Perl(class) => (perl_size(&class.kind), true),
            ClassSetItem::Bracketed(class) => {
                self.add_set(&class.kind, ignores_case);
                (1, class.negated)
            }
            ClassSetItem::Union(union) => {
                for item in &union.items {
                    self.add(item, ignores_case);
                }
                (0, false)
            }
        };
        self.size = self.size.saturating_add(size);
        self.beyond_ascii |= beyond_ascii;
    }
}

/// Returns whether matching `c` can read a character outside ASCII. Some
/// letters equal one there where case is ignored.
fn folds_out_of_ascii(c: char, ignores_case: bool) -> bool {
    !c.is_ascii() || (ignores_case && c.is_ascii_alphabetic())
}

fn property_size(ignores_case: bool) -> u64 {
    if ignores_case {
        PROPERTY_IGNORING_CASE
    } else {
        PROPERTY
    }
}

fn perl_size(kind: &ClassPerlKind) -> u64 {
    match kind {
        ClassPerlKind::Digit => 600,
        ClassPerlKind::Space => 40,
        ClassPerlKind::Word => 6_400,
    }
}

#[cfg(test)]
#[path = "regular_expression_tests.rs"]
mod tests;
