//! A server on `127.0.0.1` for the HTTP tests, and the helpers that read
//! what a client sent it.
//!
//! Every test that needs a network works against this server, so none of
//! them reaches another machine.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::http::{Request, Response};

/// A server on `127.0.0.1` that answers one connection per response.
pub(crate) struct Server {
    pub(crate) origin: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Server {
    /// Starts a server whose answers are the raw `responses`, in order.
    pub(crate) fn new(responses: &[&str]) -> Self {
        Self::with(responses.iter().map(|s| s.as_bytes().to_vec()).collect())
    }

    /// Starts a server whose answers are the raw `responses` bytes, in
    /// order, for a body that is not UTF-8.
    pub(crate) fn new_bytes(responses: &[&[u8]]) -> Self {
        Self::with(responses.iter().map(|response| response.to_vec()).collect())
    }

    /// Starts a server whose answers are `responses`, with `Connection:
    /// close` added, so that a client never reuses a connection.
    pub(crate) fn with(mut responses: Vec<Vec<u8>>) -> Self {
        for response in &mut responses {
            *response = close(response);
        }
        let listener = TcpListener::bind("127.0.0.1:0").expect("the port is free");
        listener
            .set_nonblocking(true)
            .expect("the listener is non-blocking");
        let port = listener.local_addr().expect("the address is known").port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let requests = requests.clone();
            let stop = stop.clone();
            thread::spawn(move || {
                for response in responses {
                    let stream = loop {
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(1));
                            }
                            Err(error) => panic!("the server accepts: {error}"),
                        }
                    };
                    answer(stream, &response, &requests);
                }
            })
        };
        Self {
            origin: format!("http://127.0.0.1:{port}"),
            requests,
            stop,
            thread,
        }
    }

    /// Stops the server and returns the request heads it answered.
    pub(crate) fn finish(self) -> Vec<String> {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().expect("the server finished");
        let requests = self.requests.lock().expect("the requests are shared");
        requests.clone()
    }
}

/// Answers one request on `stream` with `response`, and records its head.
fn answer(mut stream: TcpStream, response: &[u8], requests: &Arc<Mutex<Vec<String>>>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("the timeout is set");
    let mut reader = BufReader::new(stream.try_clone().expect("the stream is shared"));
    let mut head = String::new();
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some(value) = line
            .to_ascii_lowercase()
            .strip_prefix("content-length:")
            .map(|value| value.trim().to_owned())
        {
            length = value.parse().unwrap_or(0);
        }
        head.push_str(&line);
    }
    let mut body = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut body).expect("the body arrives");
    }
    requests
        .lock()
        .expect("the requests are shared")
        .push(head.clone());
    let _ = stream.write_all(response);
    let _ = stream.flush();
}

/// Returns `response` with `Connection: close` in its headers.
fn close(response: &[u8]) -> Vec<u8> {
    let end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .unwrap_or(response.len());
    let mut closed = response[..end].to_vec();
    closed.extend_from_slice(b"\r\nConnection: close");
    closed.extend_from_slice(&response[end..]);
    closed
}

/// Returns the header `name` of the recorded `head`, or `None`.
pub(crate) fn header(head: &str, name: &str) -> Option<String> {
    head.lines()
        .find(|line| line.to_ascii_lowercase().starts_with(&format!("{name}:")))
        .map(|line| {
            line.split_once(':')
                .map(|(_, value)| value.trim().to_owned())
        })
        .unwrap_or_default()
}

/// Returns a request with the fields these tests vary.
pub(crate) fn request(method: &str, url: &str) -> Request {
    Request {
        id: "request".to_owned(),
        method: method.to_owned(),
        url: url.to_owned(),
        headers: BTreeMap::new(),
        body: String::new(),
        idempotency_key: None,
    }
}

/// Returns the error of a response that is not `ok`.
pub(crate) fn error(response: &Response) -> String {
    match response {
        Response::Ok { .. } => panic!("the response is ok: {response:?}"),
        Response::Failed { error, .. } | Response::Unknown { error, .. } => error.clone(),
    }
}
