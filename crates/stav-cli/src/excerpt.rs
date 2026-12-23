//! Cutting long lines down to the text around the spans of a diagnostic.
//!
//! The renderer writes every line that a label touches in full, so a file
//! with thousands of errors on one line would be written thousands of times.
//! It is given [`Excerpts`] instead of the files: the lines it asks for, with
//! the long ones cut, and labels that point into them.

use std::collections::BTreeMap;
use std::ops::Range;

use codespan_reporting::diagnostic::Label;
use codespan_reporting::files::{Error, Files};
use codespan_reporting::term::Config;

use crate::report::{Shown, Sources};

/// The characters that a long line keeps on each side of the start and of
/// the end of a span.
const AROUND: usize = 40;

/// The most characters of a line that is shown in full, which is what one
/// span at most keeps of a longer line. Cutting a shorter line could only
/// hide text that fits.
const FULL: usize = 4 * AROUND;

/// What stands for the text that is left out.
const CUT: &str = "...";

/// The lines around the labels of one diagnostic.
pub(crate) struct Excerpts<'a> {
    sources: &'a Sources<'a>,
    files: BTreeMap<usize, Excerpt>,
}

/// The lines of one file that the renderer writes.
#[derive(Default)]
struct Excerpt {
    text: String,
    /// The range in `text` of each line, by its index in the file.
    lines: BTreeMap<usize, Range<usize>>,
    /// The parts of the file in `text`, in order.
    parts: Vec<Part>,
}

/// A part of one line that is kept.
struct Part {
    /// The index of the line in the file.
    line: usize,
    /// Where the part starts in the excerpt.
    at: usize,
    /// The bytes of the file that it holds.
    from: Range<usize>,
}

impl<'a> Excerpts<'a> {
    /// Returns the lines that a renderer with `config` writes for `labels`,
    /// and points the labels into them.
    pub(crate) fn cut(
        sources: &'a Sources<'a>,
        labels: &mut [Label<usize>],
        config: &Config,
    ) -> Self {
        // The offsets to show of each line, by file and line.
        let mut wanted: BTreeMap<usize, BTreeMap<usize, Vec<usize>>> = BTreeMap::new();
        for label in &mut *labels {
            let Some(shown) = sources.0.get(&label.file_id) else {
                continue;
            };
            let text = *shown.file.source();
            label.range = boundary(text, label.range.start)..boundary(text, label.range.end);
            let first = line_of(shown, label.range.start);
            let last = line_of(shown, label.range.end);
            let lines = wanted.entry(label.file_id).or_default();
            // The renderer also fills a gap of one line between two lines.
            let top = first..=last.min(first + config.start_context_lines) + 1;
            let bottom = first.max(last.saturating_sub(config.end_context_lines + 1))..=last + 1;
            for line in top.chain(bottom) {
                lines.entry(line).or_default();
            }
            lines.entry(first).or_default().push(label.range.start);
            lines.entry(last).or_default().push(label.range.end);
        }
        let files = wanted
            .into_iter()
            .filter_map(|(file, lines)| Some((file, Excerpt::new(sources.0.get(&file)?, lines))))
            .collect::<BTreeMap<_, _>>();
        for label in labels {
            if let Some(excerpt) = files.get(&label.file_id) {
                label.range = excerpt.place(label.range.start)..excerpt.place(label.range.end);
            }
        }
        Self { sources, files }
    }

    fn shown(&self, id: usize) -> Result<&'a Shown<'a>, Error> {
        self.sources.0.get(&id).ok_or(Error::FileMissing)
    }

    fn excerpt(&self, id: usize) -> Result<&Excerpt, Error> {
        self.files.get(&id).ok_or(Error::FileMissing)
    }
}

impl Excerpt {
    /// Returns the excerpt of `file` with `lines`, each cut around its
    /// offsets when it is long.
    fn new(file: &Shown<'_>, lines: BTreeMap<usize, Vec<usize>>) -> Self {
        let text = *file.file.source();
        let mut excerpt = Self::default();
        for (line, offsets) in lines {
            let Ok(range) = file.file.line_range((), line) else {
                continue;
            };
            let start = excerpt.text.len();
            for from in kept(text, range.clone(), offsets) {
                let last = excerpt.parts.last().filter(|part| part.line == line);
                if from.start > last.map_or(range.start, |part| part.from.end) {
                    excerpt.text.push_str(CUT);
                }
                let at = excerpt.text.len();
                excerpt.text.push_str(&text[from.clone()]);
                excerpt.parts.push(Part { line, at, from });
            }
            let end = excerpt.parts.last().map_or(range.end, |part| part.from.end);
            if end < range.end {
                excerpt.text.push_str(CUT);
                excerpt.text.push('\n');
            }
            excerpt.lines.insert(line, start..excerpt.text.len());
        }
        excerpt
    }

    /// Returns where the excerpt holds `offset` of the file, an end of a
    /// label.
    fn place(&self, offset: usize) -> usize {
        let after = self.parts.partition_point(|part| part.from.start <= offset);
        let part = after.checked_sub(1).and_then(|i| self.parts.get(i));
        part.map_or(0, |part| part.at + (offset - part.from.start))
    }

    /// Returns the part of the file that `offset` of the excerpt is in.
    fn part(&self, offset: usize) -> Option<&Part> {
        let after = self.parts.partition_point(|part| part.at <= offset);
        self.parts.get(after.checked_sub(1)?)
    }
}

impl<'f> Files<'f> for Excerpts<'_> {
    type FileId = usize;
    type Name = &'f str;
    type Source = &'f str;

    fn name(&'f self, id: usize) -> Result<&'f str, Error> {
        Ok(self.shown(id)?.file.name())
    }

    fn source(&'f self, id: usize) -> Result<&'f str, Error> {
        Ok(&self.excerpt(id)?.text)
    }

    fn line_index(&'f self, id: usize, offset: usize) -> Result<usize, Error> {
        Ok(self.excerpt(id)?.part(offset).map_or(0, |part| part.line))
    }

    fn line_number(&'f self, id: usize, line: usize) -> Result<usize, Error> {
        Ok(self.shown(id)?.lines_before + line + 1)
    }

    fn column_number(&'f self, id: usize, _: usize, offset: usize) -> Result<usize, Error> {
        let offset = self
            .excerpt(id)?
            .part(offset)
            .map_or(0, |part| part.from.start + (offset - part.at));
        Ok(self.shown(id)?.marks.line_column(offset).1)
    }

    /// Returns where the excerpt holds a line, which is nowhere for a line
    /// that the renderer passes over.
    fn line_range(&'f self, id: usize, line: usize) -> Result<Range<usize>, Error> {
        Ok(self.excerpt(id)?.lines.get(&line).cloned().unwrap_or(0..0))
    }
}

/// Returns the last boundary between characters of `text` up to `offset`.
fn boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn line_of(shown: &Shown<'_>, offset: usize) -> usize {
    shown.marks.line_column(offset).0 - 1
}

/// Returns the parts to show of the line at `range`: all of it, or what is
/// around `offsets` when it is long. A line inside a span has no offsets and
/// shows its start.
fn kept(text: &str, range: Range<usize>, mut offsets: Vec<usize>) -> Vec<Range<usize>> {
    let line = text[range.clone()].trim_end_matches(['\n', '\r']);
    if line.chars().nth(FULL).is_none() {
        return vec![range];
    }
    if offsets.is_empty() {
        offsets.push(range.start);
    }
    offsets.sort_unstable();
    let mut parts: Vec<Range<usize>> = Vec::new();
    for offset in offsets {
        let before = text[range.start..offset].char_indices();
        let start = before.rev().nth(AROUND - 1);
        let start = start.map_or(range.start, |(i, _)| range.start + i);
        let after = text[offset..range.end].char_indices().nth(AROUND);
        let end = after.map_or(range.end, |(i, _)| offset + i);
        // A gap that is no longer than its mark is shown.
        let fits = |gap: Range<usize>| text[gap].chars().nth(CUT.len()).is_none();
        let end = if fits(end..range.end) { range.end } else { end };
        match parts.last_mut() {
            Some(part) if start <= part.end || fits(part.end..start) => {
                part.end = part.end.max(end)
            }
            None if fits(range.start..start) => parts.push(range.start..end),
            _ => parts.push(start..end),
        }
    }
    parts
}
