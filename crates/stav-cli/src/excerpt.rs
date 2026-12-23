//! Cutting long lines down to the text around the spans of a diagnostic.
//!
//! The renderer writes every line that a label touches in full, so a file
//! with thousands of errors on one line would be written thousands of times.
//! It is given [`Excerpts`] instead of the files: the lines it asks for, each
//! cut down to one window when it is long, and labels that point into them.

use std::collections::BTreeMap;
use std::ops::Range;

use codespan_reporting::diagnostic::Label;
use codespan_reporting::files::{Error, Files};
use codespan_reporting::term::Config;
use unicode_width::UnicodeWidthChar;

use crate::report::{Shown, Sources};

/// The most display columns of a line that are shown, [`CUT`] included.
const WIDTH: usize = 160;

/// The columns that a cut line keeps on each side of a span, when it has
/// room for them.
const AROUND: usize = 40;

/// What stands for the text that is left out.
const CUT: &str = "...";

/// The columns between two tab stops of the renderer.
const TAB: usize = 4;

/// The columns of a line that is cut at both ends.
const ROOM: usize = WIDTH - 2 * CUT.len();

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

/// The part of one line that is kept.
struct Part {
    /// The index of the line in the file.
    line: usize,
    /// Where the part starts in the excerpt.
    at: usize,
    /// The bytes of the file that it holds.
    from: Range<usize>,
}

/// The parts of the lines of one file that are kept, by the index of the
/// line.
type Windows = BTreeMap<usize, Range<usize>>;

impl<'a> Excerpts<'a> {
    /// Returns the lines that a renderer with `config` writes for `labels`,
    /// and points the labels into them.
    ///
    /// A long line is cut around the first label on it. A later label outside
    /// of that window is taken out of `labels`, and a note with its position
    /// is added to `left_out`.
    pub(crate) fn cut(
        sources: &'a Sources<'a>,
        labels: &mut Vec<Label<usize>>,
        config: &Config,
        left_out: &mut Vec<String>,
    ) -> Self {
        let mut wanted: BTreeMap<usize, Windows> = BTreeMap::new();
        labels.retain_mut(|label| {
            let Some(shown) = sources.0.get(&label.file_id) else {
                return true;
            };
            let text = *shown.file.source();
            label.range = boundary(text, label.range.start)..boundary(text, label.range.end);
            let windows = wanted.entry(label.file_id).or_default();
            if show(shown, windows, &mut label.range) {
                return true;
            }
            let (line, column) = shown.marks.line_column(label.range.start);
            left_out.push(format!(
                "note: {} ({}:{}:{column})",
                label.message,
                shown.file.name(),
                shown.lines_before + line,
            ));
            false
        });
        for label in &*labels {
            let Some(shown) = sources.0.get(&label.file_id) else {
                continue;
            };
            let first = line_of(shown, label.range.start);
            let last = line_of(shown, label.range.end);
            let windows = wanted.entry(label.file_id).or_default();
            // The renderer also fills a gap of one line between two lines.
            let top = first..=last.min(first + config.start_context_lines) + 1;
            let bottom = first.max(last.saturating_sub(config.end_context_lines + 1))..=last + 1;
            for line in top.chain(bottom) {
                if let Ok(range) = shown.file.line_range((), line) {
                    let start = range.start..range.start;
                    windows
                        .entry(line)
                        .or_insert_with(|| window(shown.file.source(), range, start));
                }
            }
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
    /// Returns the excerpt of `file` with `windows`.
    fn new(file: &Shown<'_>, windows: Windows) -> Self {
        let text = *file.file.source();
        let mut excerpt = Self::default();
        for (line, from) in windows {
            let Ok(range) = file.file.line_range((), line) else {
                continue;
            };
            let start = excerpt.text.len();
            if from.start > range.start {
                excerpt.text.push_str(CUT);
            }
            let at = excerpt.text.len();
            excerpt.text.push_str(&text[from.clone()]);
            if from.end < range.end {
                excerpt.text.push_str(CUT);
                excerpt.text.push('\n');
            }
            excerpt.parts.push(Part { line, at, from });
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

/// Adds the windows that `span` needs to `windows`, and cuts it down to its
/// window when it is on one line. Returns false, and changes nothing, when a
/// line of it has a window already that does not show it.
fn show(shown: &Shown<'_>, windows: &mut Windows, span: &mut Range<usize>) -> bool {
    let text = *shown.file.source();
    let line = |index: usize| {
        let range = shown.file.line_range((), index);
        range.unwrap_or(text.len()..text.len())
    };
    let first = line_of(shown, span.start);
    let last = line_of(shown, span.end);
    if first == last {
        let range = line(first);
        let kept = windows
            .entry(first)
            .or_insert_with(|| window(text, range.clone(), span.clone()));
        if !holds(kept, &range, span.start) && (span.start >= kept.end || span.end <= kept.start) {
            return false;
        }
        *span = span.start.max(kept.start)..span.end.min(kept.end);
        return true;
    }
    let ends = [(first, span.start), (last, span.end)];
    let hidden = |&(index, offset): &(usize, usize)| {
        let kept = windows.get(&index);
        kept.is_some_and(|kept| !holds(kept, &line(index), offset))
    };
    if ends.iter().any(hidden) {
        return false;
    }
    for (index, offset) in ends {
        windows
            .entry(index)
            .or_insert_with(|| window(text, line(index), offset..offset));
    }
    true
}

/// Returns whether the part `kept` of the line at `range` shows `offset`,
/// which may be the end of the line.
fn holds(kept: &Range<usize>, range: &Range<usize>, offset: usize) -> bool {
    kept.contains(&offset) || (offset == kept.end && kept.end == range.end)
}

/// Returns the part to show of the line at `range`: all of it when it fits in
/// [`WIDTH`], or else `span`, as much of it as fits, and what is around it.
fn window(text: &str, range: Range<usize>, span: Range<usize>) -> Range<usize> {
    let line = text[range.clone()].trim_end_matches(['\n', '\r']);
    if fits(line, 0, WIDTH) {
        return range;
    }
    let content = range.start..range.start + line.len();
    let span = span.start.min(content.end)..span.end.min(content.end);
    let mut long = 0;
    for c in text[span.clone()].chars() {
        long += widest(c);
        if long >= ROOM {
            long = ROOM;
            break;
        }
    }
    let around = AROUND.min((ROOM - long) / 2);
    let before = text[content.start..span.start].char_indices().rev();
    let start = within(before, around).map_or(span.start, |(i, _)| content.start + i);
    // A gap that is no longer than its mark is shown.
    let (start, mut column) = match fits(&text[content.start..start], 0, CUT.len()) {
        true => (content.start, 0),
        false => (start, CUT.len()),
    };
    let after = text[span.end..content.end].char_indices();
    let end = within(after, around).map_or(span.end, |(i, c)| span.end + i + c.len_utf8());
    let mut kept = start..start;
    for c in text[start..end].chars() {
        column = advance(column, c);
        if column > WIDTH - CUT.len() {
            break;
        }
        kept.end += c.len_utf8();
    }
    if fits(&text[kept.end..content.end], 0, CUT.len()) {
        kept.end = range.end;
    }
    kept
}

/// Returns the last of `chars` that is within `columns` of their start.
fn within(chars: impl Iterator<Item = (usize, char)>, columns: usize) -> Option<(usize, char)> {
    let mut column = 0;
    let near = chars.take_while(|(_, c)| {
        column += widest(*c);
        column <= columns
    });
    near.last()
}

/// Returns whether `text`, which starts at `column`, ends within `columns`.
fn fits(text: &str, mut column: usize, columns: usize) -> bool {
    text.chars().all(|c| {
        column = advance(column, c);
        column <= columns
    })
}

/// Returns the column after `c`, which starts at `column`, as the renderer
/// counts it. A character without a width counts as one column, so that a
/// window holds a bounded number of them.
fn advance(column: usize, c: char) -> usize {
    match c {
        '\t' => (column / TAB + 1) * TAB,
        _ => column + c.width().unwrap_or(0).max(1),
    }
}

/// Returns the most columns that `c` takes wherever it starts.
fn widest(c: char) -> usize {
    advance(0, c)
}
