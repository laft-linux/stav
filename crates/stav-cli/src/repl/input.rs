//! What the user types, read a line at a time and put together to whole
//! constructs.

use std::io::{self, BufRead};

use stav::{Ending, MAX_SOURCE_LEN, ending};

use super::program::BINDING;

/// The words that a declaration starts with. An `include` is one that a
/// session refuses.
const DECLARATIONS: [&str; 6] = ["struct", "type", "fn", "import", "include", "let"];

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

/// Reads inputs from a stream of lines.
pub(super) struct Reader<R> {
    lines: R,
}

impl<R: BufRead> Reader<R> {
    /// Returns a reader of `lines`.
    pub(super) fn new(lines: R) -> Self {
        Self { lines }
    }

    /// Returns the next input, or `None` at the end of the stream. `prompt`
    /// runs before each line, and is told whether the line goes on with an
    /// input.
    ///
    /// A blank line ends an unfinished input outside a multi-line string, and
    /// the end of the stream ends every one.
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
        loop {
            prompt(!text.is_empty())?;
            let mut line = Vec::new();
            if self.lines.read_until(b'\n', &mut line)? == 0 {
                if text.is_empty() {
                    return Ok(None);
                }
                break;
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
            if !text.is_empty() && blank && state != Ending::InString {
                break;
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
        Ok(Some(match invalid {
            Some((line, column)) => Input::Invalid(line, column),
            None if let Some(at) = expression => Input::Type(text, at),
            None if text.starts_with(':') => Input::Command(text),
            None if is_declaration(&text) => Input::Declaration(text),
            None => Input::Expression(text),
        }))
    }
}

/// Returns how `text` ends as the kind of input that it is.
fn end_of(text: &str) -> Ending {
    if let Some(at) = typed_expression(text) {
        ending(&format!("{BINDING}{}", &text[at..]))
    } else if text.starts_with(':') {
        Ending::Complete
    } else if is_declaration(text) {
        ending(text)
    } else {
        ending(&format!("{BINDING}{text}"))
    }
}

/// Returns whether `text` is a declaration rather than an expression.
fn is_declaration(text: &str) -> bool {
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
