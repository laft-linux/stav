//! The Stav language server.
//!
//! It speaks the Language Server Protocol over a pair of streams, usually
//! standard input and output, and gives an editor the diagnostics of every
//! open document, hover with the type and doc comment of a name, go to
//! definition, completion, formatting and the outline of a document. The
//! `stav lsp` command runs it.
//!
//! The server checks package manifests and locks against their data schemas.
//! A program that declares a struct named `Root` is checked as the entry
//! of a configuration root, and evaluated for its evaluation errors. Any
//! other plain program is checked as a library. The document's directory is the
//! import root, its `stav.pkg.stav` enables packages, and the open documents are
//! read from the editor while every other file is read from disk.
//!
//! A program that names a host interface is checked against it instead, with the
//! root of its repository as the import root, and validated for the evaluation
//! errors that no application can avoid. A document with errors that another
//! file includes or imports is checked through that file.
//!
//! # Examples
//!
//! ```
//! use serde_json::json;
//! use stav_lsp::{Options, Server};
//!
//! let mut server = Server::new(Options::default());
//! let replies = server.handle(&json!({
//!     "jsonrpc": "2.0",
//!     "id": 1,
//!     "method": "initialize",
//!     "params": {"capabilities": {}},
//! }));
//! assert_eq!(replies[0]["result"]["capabilities"]["hoverProvider"], true);
//! ```

#![forbid(unsafe_code)]

pub mod interface;
mod position;
mod server;
mod symbols;
mod transport;
mod uri;

use std::io::{self, BufRead, Write};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

pub use server::{Options, Server};
use transport::{Incoming, Reader, write_message};

/// How long the server waits after the last change of a document before it
/// publishes diagnostics, so that typing does not re-check every keystroke.
/// Other messages do not delay the publication.
pub const DEBOUNCE: Duration = Duration::from_millis(150);

/// Serves the editor on `input` and `output` until it sends `exit` or
/// closes the input. Returns whether the editor asked the server to shut
/// down before it exited, which is a clean exit.
///
/// A thread reads the input, so that the server can publish diagnostics
/// [`DEBOUNCE`] after the last change while no message arrives.
///
/// # Errors
///
/// Returns an error when the output cannot be written.
pub fn run(
    input: impl BufRead + Send + 'static,
    mut output: impl Write,
    options: Options,
) -> io::Result<bool> {
    let (sender, messages) = mpsc::channel();
    let fetched = sender.clone();
    thread::spawn(move || {
        let mut reader = Reader::new(input);
        while let Ok(Some(incoming)) = reader.next() {
            if sender.send(incoming).is_err() {
                return;
            }
        }
        // The server holds a sender for its downloads, so the end of this
        // thread alone does not close the channel.
        let _ = sender.send(Incoming::Closed);
    });
    let mut server = Server::new(options);
    let mut deadline: Option<Instant> = None;
    loop {
        let incoming = match deadline {
            Some(at) => match messages.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Ok(incoming) => Some(incoming),
                Err(RecvTimeoutError::Timeout) => {
                    for message in server.diagnostics() {
                        write_message(&mut output, &message)?;
                    }
                    deadline = None;
                    dispatch(&mut server, &mut output, &fetched)?;
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => None,
            },
            None => messages.recv().ok(),
        };
        let message = match incoming {
            Some(Incoming::Message(message)) => message,
            Some(Incoming::Malformed) => {
                write_message(&mut output, &parse_error("the message is not JSON"))?;
                continue;
            }
            Some(Incoming::Framing(reason)) => {
                write_message(&mut output, &parse_error(reason))?;
                continue;
            }
            Some(Incoming::Fetched(url, result)) => {
                server.fetched(&url, result);
                if server.has_stale_diagnostics() && deadline.is_none() {
                    deadline = Some(Instant::now() + DEBOUNCE);
                }
                continue;
            }
            Some(Incoming::Closed) | None => return Ok(false),
        };
        if message["method"] == "exit" {
            return Ok(server.is_shut_down());
        }
        for reply in server.handle(&message) {
            write_message(&mut output, &reply)?;
        }
        dispatch(&mut server, &mut output, &fetched)?;
        let change = message["method"]
            .as_str()
            .is_some_and(|method| CHANGES.contains(&method));
        if server.has_stale_diagnostics() && (change || deadline.is_none()) {
            deadline = Some(Instant::now() + DEBOUNCE);
        }
    }
}

/// Sends the server's requests to the editor, and starts a thread for each
/// download of an interface that the server wants, which reports its end
/// through `fetched`.
fn dispatch(
    server: &mut Server,
    output: &mut impl Write,
    fetched: &mpsc::Sender<Incoming>,
) -> io::Result<()> {
    for request in server.requests() {
        write_message(output, &request)?;
    }
    for url in server.fetches() {
        let Some(store) = server.store().cloned() else {
            continue;
        };
        let fetched = fetched.clone();
        thread::spawn(move || {
            let result = store.refresh(&url);
            let _ = fetched.send(Incoming::Fetched(url, result));
        });
    }
    Ok(())
}

/// The notifications that change what the server checks, after which it
/// waits [`DEBOUNCE`] again before it publishes diagnostics.
const CHANGES: [&str; 5] = [
    "textDocument/didOpen",
    "textDocument/didChange",
    "textDocument/didClose",
    "textDocument/didSave",
    "workspace/didChangeWatchedFiles",
];

/// Returns the error response to input that is not a message.
fn parse_error(reason: &str) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": null,
        "error": {"code": -32700, "message": reason},
    })
}
