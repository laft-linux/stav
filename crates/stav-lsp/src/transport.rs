//! The base protocol: messages framed by a `Content-Length` header.

use std::io::{self, BufRead, Read, Write};

use serde_json::Value;

/// The largest message body read, so that a wrong header cannot make the
/// server allocate without bound.
const MAX_BODY: usize = 64 << 20;

/// What the next frame of the input held.
#[derive(Debug)]
pub(crate) enum Incoming {
    /// A message.
    Message(Value),
    /// A body that is not JSON.
    Malformed,
    /// Input that is not a valid frame, which was skipped up to the next
    /// `Content-Length` header.
    Framing(&'static str),
    /// The download of a host interface ended, with whether the copy
    /// changed or why it failed.
    Fetched(String, Result<bool, String>),
    /// The input ended or cannot be read, so no message follows.
    Closed,
}

/// Reads framed messages, and skips to the next frame after a bad one.
pub(crate) struct Reader<R> {
    input: R,
    /// A header found at the end of the input that a bad frame left, which
    /// starts the next frame.
    carried: Option<String>,
}

impl<R: BufRead> Reader<R> {
    pub(crate) fn new(input: R) -> Self {
        Self {
            input,
            carried: None,
        }
    }

    /// Reads the next frame, or returns `None` at the end of the input.
    ///
    /// A frame without a valid `Content-Length` header, one whose header
    /// is not UTF-8, and one whose body is larger than 64 MiB are reported
    /// as [`Incoming::Framing`]. The input is skipped up to the next line
    /// that holds a `Content-Length` header, even one glued to the end of a
    /// body that had no line break, and reading goes on from there.
    ///
    /// # Errors
    ///
    /// Returns an error when the input cannot be read.
    pub(crate) fn next(&mut self) -> io::Result<Option<Incoming>> {
        let mut length = None;
        let mut lost = None;
        loop {
            let line = match self.carried.take() {
                Some(line) => line,
                None => {
                    let mut bytes = Vec::new();
                    if self.input.read_until(b'\n', &mut bytes)? == 0 {
                        return Ok(None);
                    }
                    match String::from_utf8(bytes) {
                        Ok(line) => line,
                        Err(_) => {
                            lost.get_or_insert("a header is not UTF-8");
                            length = None;
                            continue;
                        }
                    }
                }
            };
            let header = line.trim_end_matches(['\r', '\n']);
            if header.is_empty() {
                match (length, lost) {
                    (Some(_), None) => break,
                    _ => continue,
                }
            }
            match header.to_ascii_lowercase().find("content-length:") {
                Some(at) if lost.is_some() || at > 0 => {
                    self.carried = Some(header[at..].to_owned());
                    return Ok(Some(Incoming::Framing(
                        lost.unwrap_or("a frame has no Content-Length header"),
                    )));
                }
                Some(at) => match header[at + "content-length:".len()..]
                    .trim()
                    .parse::<usize>()
                {
                    Ok(value) => length = Some(value),
                    Err(_) => lost = Some("the Content-Length header is not a number"),
                },
                None if is_header(header) => {}
                None => {
                    lost.get_or_insert("a frame has no Content-Length header");
                }
            }
        }
        let length = length.unwrap_or_default();
        if length > MAX_BODY {
            io::copy(&mut (&mut self.input).take(length as u64), &mut io::sink())?;
            return Ok(Some(Incoming::Framing("the message is larger than 64 MiB")));
        }
        let mut body = vec![0; length];
        self.input.read_exact(&mut body)?;
        Ok(Some(match serde_json::from_slice(&body) {
            Ok(value) => Incoming::Message(value),
            Err(_) => Incoming::Malformed,
        }))
    }
}

/// Returns whether `line` has the form of a header, a name and a value.
fn is_header(line: &str) -> bool {
    line.split_once(':').is_some_and(|(name, _)| {
        !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Writes one message with its header and flushes the output.
///
/// # Errors
///
/// Returns an error when the output cannot be written.
pub(crate) fn write_message(output: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = message.to_string();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    output.flush()
}

#[cfg(test)]
#[path = "transport_tests.rs"]
mod tests;
