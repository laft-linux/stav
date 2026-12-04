//! The base protocol: messages framed by a `Content-Length` header.

use std::io::{self, BufRead, Write};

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
}

/// Reads the next message, or `None` at the end of the input.
///
/// # Errors
///
/// Returns an error when the input cannot be read, or when a frame has no
/// valid `Content-Length` header or a body larger than 64 MiB.
pub(crate) fn read_message(input: &mut impl BufRead) -> io::Result<Option<Incoming>> {
    let mut length = None;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return match length {
                None => Ok(None),
                Some(_) => Err(invalid("the input ends inside a header")),
            };
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            let value: usize = value
                .trim()
                .parse()
                .map_err(|_| invalid("the Content-Length header is not a number"))?;
            if value > MAX_BODY {
                return Err(invalid("the message is larger than 64 MiB"));
            }
            length = Some(value);
        }
    }
    let mut body = vec![0; length.unwrap_or_default()];
    input.read_exact(&mut body)?;
    Ok(Some(match serde_json::from_slice(&body) {
        Ok(value) => Incoming::Message(value),
        Err(_) => Incoming::Malformed,
    }))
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

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}
