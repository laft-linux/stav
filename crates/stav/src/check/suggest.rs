//! "Did you mean" suggestions for misspelled names.

use crate::diagnostic::{Diagnostic, Proposal};
use crate::span::Span;
use crate::syntax::SyntaxToken;

/// The help of a diagnostic, with the text that takes the place of the
/// wrong one when the help leaves no choice.
pub(super) struct Suggestion {
    help: String,
    replacement: Option<String>,
}

impl Suggestion {
    /// Returns a suggestion of the candidates closest to `name`, or `None`
    /// when none is close.
    pub(super) fn closest<'a>(
        name: &str,
        candidates: impl IntoIterator<Item = &'a str>,
    ) -> Option<Self> {
        let close = closest(name, candidates);
        let replacement = match close.as_slice() {
            [one] => Some((*one).to_owned()),
            _ => None,
        };
        help_line(&close).map(|help| Self { help, replacement })
    }

    /// Returns the help `help`, which asks for `replacement` in place of
    /// the wrong text.
    pub(super) fn replace(help: impl Into<String>, replacement: impl Into<String>) -> Self {
        Self {
            help: help.into(),
            replacement: Some(replacement.into()),
        }
    }

    /// Returns a help that names no replacement.
    pub(super) fn only_help(help: impl Into<String>) -> Self {
        Self {
            help: help.into(),
            replacement: None,
        }
    }

    /// Returns the text of the help.
    pub(super) fn into_help(self) -> String {
        self.help
    }
}

impl super::Checker<'_> {
    /// Reports `diagnostic` with the help of `suggestion`, whose
    /// replacement takes the place of the text at `place`.
    pub(super) fn suggest(
        &mut self,
        file: super::FileId,
        diagnostic: Diagnostic,
        place: Span,
        suggestion: Option<Suggestion>,
    ) {
        let Some(Suggestion { help, replacement }) = suggestion else {
            return self.error(file, diagnostic);
        };
        let diagnostic = diagnostic.with_help(help);
        if let Some(new) = replacement {
            let title = format!("write `{new}`");
            let proposal = Proposal::new(&diagnostic, title, vec![(place, new)]);
            self.proposals.push((file, proposal));
        }
        self.error(file, diagnostic);
    }

    /// Returns the span of the text between the quotes of the string at
    /// `span`, or `span` when no string is there.
    pub(super) fn unquoted(&self, file: super::FileId, span: Span) -> Span {
        let text = self.program.file(file).parsed.tree.root().text();
        let text = text.get(span.range()).unwrap_or_default();
        match text.len() > 1 && text.starts_with('"') && text.ends_with('"') {
            true => Span {
                start: span.start + 1,
                end: span.end - 1,
            },
            false => span,
        }
    }
}

/// Returns the span of the last of the names of a path, or `path` for a
/// path without names.
pub(super) fn last_span(names: &[SyntaxToken<'_>], path: Span) -> Span {
    names.last().map_or(path, |name| name.span())
}

/// Returns a help line suggesting the candidates closest to `name`, or
/// `None` when none is close.
pub(crate) fn did_you_mean<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    help_line(&closest(name, candidates))
}

/// Returns a help line suggesting `close`, or `None` when it is empty.
fn help_line(close: &[&str]) -> Option<String> {
    let names: Vec<String> = close.iter().map(|c| format!("`{c}`")).collect();
    match names.as_slice() {
        [] => None,
        [one] => Some(format!("did you mean {one}?")),
        [rest @ .., last] => Some(format!("did you mean {} or {last}?", rest.join(", "))),
    }
}

/// Returns the candidates close to `name`, at most three, the closest
/// first and in alphabetical order on ties.
///
/// A candidate is close when its optimal string alignment distance to
/// `name` is at most a third of the length of `name`, and at least one.
/// That distance counts insertions, deletions, substitutions and
/// transpositions of adjacent characters, and edits no substring twice.
/// Lengths and edits are counted in Unicode scalar values.
pub(crate) fn closest<'a>(
    name: &str,
    candidates: impl IntoIterator<Item = &'a str>,
) -> Vec<&'a str> {
    let limit = (name.chars().count() / 3).max(1);
    let mut found: Vec<(usize, &str)> = candidates
        .into_iter()
        .filter(|c| *c != name)
        .filter_map(|c| distance(name, c, limit).map(|d| (d, c)))
        .collect();
    found.sort_unstable();
    found.dedup();
    found.truncate(3);
    found.into_iter().map(|(_, c)| c).collect()
}

/// Returns the distance between `a` and `b`, or `None` when it exceeds
/// `limit`.
fn distance(a: &str, b: &str, limit: usize) -> Option<usize> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > limit {
        return None;
    }
    let width = b.len() + 1;
    let mut rows = vec![vec![0usize; width]; 3];
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        let (cur, prev, prev2) = (i % 3, (i + 2) % 3, (i + 1) % 3);
        rows[cur][0] = i;
        let mut best = i;
        for j in 1..width {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (rows[prev][j] + 1)
                .min(rows[cur][j - 1] + 1)
                .min(rows[prev][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(rows[prev2][j - 2] + 1);
            }
            rows[cur][j] = d;
            best = best.min(d);
        }
        if best > limit {
            return None;
        }
    }
    let d = rows[a.len() % 3][b.len()];
    (d <= limit).then_some(d)
}

#[cfg(test)]
#[path = "suggest_tests.rs"]
mod tests;
