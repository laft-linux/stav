//! Conversion between byte offsets and the line and character positions
//! of the protocol.

/// How the protocol counts the characters of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Encoding {
    /// UTF-8 code units, which are bytes.
    Utf8,
    /// UTF-16 code units, the protocol's default.
    Utf16,
}

impl Encoding {
    /// Returns the name the protocol gives the encoding.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16 => "utf-16",
        }
    }
}

/// The starts of the lines of a text, for converting positions.
pub(crate) struct LineIndex<'a> {
    text: &'a str,
    starts: Vec<usize>,
    encoding: Encoding,
}

impl<'a> LineIndex<'a> {
    /// Indexes `text`, whose positions count characters in `encoding`. A
    /// line ends at `\n`, `\r\n` or a lone `\r`, as the protocol counts
    /// lines, although the language refuses a lone `\r`.
    pub(crate) fn new(text: &'a str, encoding: Encoding) -> Self {
        let bytes = text.as_bytes();
        let starts = std::iter::once(0)
            .chain(bytes.iter().enumerate().filter_map(|(i, b)| match b {
                b'\n' => Some(i + 1),
                b'\r' if bytes.get(i + 1) != Some(&b'\n') => Some(i + 1),
                _ => None,
            }))
            .collect();
        Self {
            text,
            starts,
            encoding,
        }
    }

    /// Returns the line and character of the byte `offset`, which is
    /// clamped to the text and moved back to a character boundary.
    pub(crate) fn position(&self, offset: usize) -> (u32, u32) {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.starts.partition_point(|&start| start <= offset) - 1;
        let prefix = &self.text[self.starts[line]..offset];
        let character = match self.encoding {
            Encoding::Utf8 => prefix.len(),
            Encoding::Utf16 => prefix.chars().map(char::len_utf16).sum(),
        };
        (to_u32(line), to_u32(character))
    }

    fn line_of(&self, offset: usize) -> usize {
        self.starts.partition_point(|&start| start <= offset) - 1
    }

    fn count(&self, text: &str) -> u32 {
        match self.encoding {
            Encoding::Utf8 => to_u32(text.len()),
            Encoding::Utf16 => to_u32(text.chars().map(char::len_utf16).sum()),
        }
    }

    /// Returns the byte offset of a line and character. A line past the
    /// end gives the end of the text, and a character past the end of its
    /// line gives the end of the line.
    pub(crate) fn offset(&self, line: u32, character: u32) -> usize {
        let Some(&start) = self.starts.get(line as usize) else {
            return self.text.len();
        };
        let end = self
            .starts
            .get(line as usize + 1)
            .map_or(self.text.len(), |next| next - 1);
        let mut counted = 0;
        for (index, c) in self.text[start..end].char_indices() {
            if counted >= character as usize {
                return start + index;
            }
            counted += match self.encoding {
                Encoding::Utf8 => c.len_utf8(),
                Encoding::Utf16 => c.len_utf16(),
            };
        }
        end
    }
}

fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

#[cfg(test)]
#[path = "position_tests.rs"]
mod tests;

/// Converts byte offsets that do not decrease into positions, counting
/// each line's characters once rather than from the line start each time.
pub(crate) struct Cursor<'i, 'a> {
    index: &'i LineIndex<'a>,
    offset: usize,
    line: usize,
    character: u32,
}

impl<'i, 'a> Cursor<'i, 'a> {
    /// Starts a cursor at the start of the text of `index`.
    pub(crate) fn new(index: &'i LineIndex<'a>) -> Self {
        Self {
            index,
            offset: 0,
            line: 0,
            character: 0,
        }
    }

    /// Returns the line and character of the byte `offset`, as
    /// [`LineIndex::position`] does. An offset before the previous one is
    /// counted from the start of its line.
    pub(crate) fn position(&mut self, offset: usize) -> (u32, u32) {
        let text = self.index.text;
        let mut offset = offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        let line = self.index.line_of(offset);
        if line != self.line || offset < self.offset {
            self.line = line;
            self.offset = self.index.starts[line];
            self.character = 0;
        }
        self.character += self.index.count(&text[self.offset..offset]);
        self.offset = offset;
        (to_u32(self.line), self.character)
    }
}
