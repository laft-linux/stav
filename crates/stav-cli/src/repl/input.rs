//! What the user types, read a line at a time and put together to whole
//! constructs.

use std::borrow::Cow;
use std::io::{self, BufRead, BufReader, Read};

use stav::{Ending, MAX_SOURCE_LEN, ending, unfinished_since};

use super::program::BINDING;

/// The words that a declaration starts with. An `include` is one that a
/// session refuses.
const DECLARATIONS: [&str; 6] = ["struct", "type", "fn", "import", "include", "let"];

/// The bytes of a byte order mark.
const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();

/// One thing that the user typed. Its lines are as they were typed, without
/// the last line end.
pub(super) enum Input {
    /// A command, with its colon.
    Command(String),
    /// The command that prints the type of an expression, which starts at
    /// this offset.
    Type(String, usize),
    /// A declaration for the session.
    Declaration(String),
    /// An expression to evaluate.
    Expression(String),
    /// Text that is not UTF-8, by the line and the column of the first wrong
    /// byte.
    Invalid(usize, usize),
}

#[cfg(unix)]
impl Input {
    /// Returns the lines that the user typed, unless they are not UTF-8.
    pub(super) fn text(&self) -> Option<&str> {
        match self {
            Self::Command(text)
            | Self::Type(text, _)
            | Self::Declaration(text)
            | Self::Expression(text) => Some(text),
            Self::Invalid(..) => None,
        }
    }
}

/// Reads inputs from a stream of lines.
pub(super) struct Reader<R> {
    lines: BufReader<R>,
    /// Whether nothing is read yet, so that a byte order mark may come.
    at_start: bool,
    /// Whether the stream ended inside the last input.
    cut_off: bool,
}

impl<R: Read> Reader<R> {
    /// Returns a reader of the lines of `stream`.
    pub(super) fn new(stream: R) -> Self {
        Self {
            lines: BufReader::with_capacity(MAX_SOURCE_LEN, stream),
            at_start: true,
            cut_off: false,
        }
    }

    /// Returns whether the stream ended before the last input was finished.
    #[cfg(unix)]
    pub(super) fn cut_off(&self) -> bool {
        self.cut_off
    }

    /// Returns the next input, or `None` at the end of the stream. `prompt`
    /// runs before each line, and is told whether the line goes on with an
    /// input.
    ///
    /// A blank line ends an unfinished input outside a multi-line string, and
    /// the end of the stream ends every one. A byte order mark at the start
    /// of the stream is left out.
    ///
    /// # Errors
    ///
    /// Returns an error when the stream cannot be read or `prompt` fails.
    pub(super) fn next(
        &mut self,
        mut prompt: impl FnMut(bool) -> io::Result<()>,
    ) -> io::Result<Option<Input>> {
        let mut text = String::new();
        let mut state = Ending::Complete;
        let mut invalid = None;
        let mut count = 1;
        loop {
            prompt(!text.is_empty())?;
            let mut line = Vec::new();
            if self.lines.read_until(b'\n', &mut line)? == 0 {
                if text.is_empty() {
                    return Ok(None);
                }
                self.cut_off = true;
                break;
            }
            if std::mem::take(&mut self.at_start) && line.starts_with(BYTE_ORDER_MARK) {
                line.drain(..BYTE_ORDER_MARK.len());
            }
            if line.ends_with(b"\r\n") {
                line.truncate(line.len() - 2);
                line.push(b'\n');
            }
            if let Err(error) = std::str::from_utf8(&line) {
                let before = String::from_utf8_lossy(&line[..error.valid_up_to()]);
                let place = (text.lines().count() + 1, before.chars().count() + 1);
                invalid.get_or_insert(place);
            }
            let line = String::from_utf8_lossy(&line);
            let blank = line.trim().is_empty();
            if text.is_empty() && (blank || line.trim_start().starts_with('#')) {
                match invalid {
                    Some((line, column)) => return Ok(Some(Input::Invalid(line, column))),
                    None => continue,
                }
            }
            if !text.is_empty() {
                if let Some(ending) = self.take_unfinished(&mut text, &line, &mut count) {
                    state = ending;
                    continue;
                }
                if blank && state != Ending::InString {
                    break;
                }
            }
            text.push_str(&line);
            state = end_of(&text);
            // A longer text is no source file, whatever follows.
            if state == Ending::Complete || text.len() > MAX_SOURCE_LEN {
                break;
            }
        }
        if text.ends_with('\n') {
            text.pop();
        }
        let expression = typed_expression(&text);
        Ok(Some(match (invalid, expression) {
            (Some((line, column)), _) => Input::Invalid(line, column),
            (None, Some(at)) => Input::Type(text, at),
            (None, None) if text.starts_with(':') => Input::Command(text),
            (None, None) if is_declaration(&text) => Input::Declaration(text),
            (None, None) => Input::Expression(text),
        }))
    }

    /// Moves `line` and further lines that are read already to the end of
    /// `text`, as long as `text` is unfinished after each of them, and
    /// returns how it ends then. Asking the parser about many lines at once
    /// keeps the time for a long input from growing with the square of its
    /// length. `count` is the number of lines to try first, and is kept for
    /// the next call.
    fn take_unfinished(
        &mut self,
        text: &mut String,
        line: &str,
        count: &mut usize,
    ) -> Option<Ending> {
        let mut found = None;
        let mut growing = true;
        loop {
            let first = if found.is_none() { line } else { "" };
            let buffer = self.lines.buffer();
            let (mut len, mut taken) = (0, 0);
            for line in buffer.split_inclusive(|&byte| byte == b'\n').take(*count) {
                if line.ends_with(b"\n") {
                    len += line.len();
                    taken += 1;
                }
            }
            if taken == 0 {
                return found;
            }
            let longer = std::str::from_utf8(&buffer[..len])
                .ok()
                .map(|lines| format!("{text}{first}{}", lines.replace("\r\n", "\n")))
                .filter(|longer| longer.len() <= MAX_SOURCE_LEN);
            let ending = longer.as_deref().and_then(|longer| {
                let (source, added) = source_of(longer.strip_suffix('\n')?)?;
                unfinished_since(&source, text.len() + added)
            });
            growing &= ending.is_some();
            if let (Some(longer), Some(_)) = (longer, ending) {
                *text = longer;
                found = ending;
                self.lines.consume(len);
            }
            *count = if growing { taken * 2 } else { taken / 2 };
            if *count == 0 {
                *count = 1;
                return found;
            }
        }
    }
}

/// Returns how `text` ends as the kind of input that it is.
fn end_of(text: &str) -> Ending {
    source_of(text).map_or(Ending::Complete, |(source, _)| ending(&source))
}

/// Returns the program text that shows how `text` ends, and how much longer
/// that is, unless `text` is a command of one line.
fn source_of(text: &str) -> Option<(Cow<'_, str>, usize)> {
    if let Some(at) = typed_expression(text) {
        let blank = " ".repeat(at);
        let source = format!("{blank}{BINDING}{}", &text[at..]);
        Some((source.into(), BINDING.len()))
    } else if text.starts_with(':') {
        None
    } else if is_declaration(text) {
        Some((text.into(), 0))
    } else {
        Some((format!("{BINDING}{text}").into(), BINDING.len()))
    }
}

/// Returns whether `text` is a declaration rather than an expression.
pub(super) fn is_declaration(text: &str) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    DECLARATIONS.contains(&first)
}

/// Returns where the expression after the command `:type` starts, if there
/// is one.
fn typed_expression(text: &str) -> Option<usize> {
    let rest = text.strip_prefix(":type")?;
    let found = rest.starts_with(char::is_whitespace) && !rest.trim().is_empty();
    found.then_some(text.len() - rest.len())
}
